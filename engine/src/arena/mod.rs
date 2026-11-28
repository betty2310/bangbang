//! The battle arena of one match (`BattleArena` in `server/battle_runtime.py`).
//!
//! The arena owns all the state of a battle: the tanks, the map objects, the buffs, the
//! projectiles, the timed events and the score. It has no clock: the caller gives the
//! time in each call. Each function follows the Python function of the same name, and
//! keeps the order of its operations, because the packets must be equal byte for byte.
//!
//! The arena has the rules of these rooms only: the maps of `SUPPORTED_MAPS`, and
//! players and bots with the tanks of `tanks::ALL`. The bots have the policy
//! `legacy` (`bots.rs`) or `elite_v1` (`elite.rs`). `Arena::new` gives
//! `ArenaError::Unsupported` for all other rooms, and the server then uses the Python
//! engine for that room.

mod actor;
pub mod bots;
pub mod bot_kits;
mod dict;
mod combat;
mod elite;
mod entry;
mod map_objects;
mod pk_rules;
mod pro_navigation;
#[cfg(feature = "python")]
pub mod py;
pub mod tanks;
mod teamwork;

use std::collections::HashMap;
use std::sync::Arc;

use crate::combat_math::{MathError, School, Shield};
use crate::decimal::{Context, Decimal, DecimalError, Rounding};
use crate::events::EventQueue;
use crate::geometry::{py_round, BattleMap, MapDefinition, Point, Rect};
use crate::navigation::Navigation;
use crate::protocol::{Packet, ProtocolError};
use crate::rng::{Rng, RngError};
use crate::tables::{Row, TableError, Tables};

use dict::Dict;

/// The ID of a tank, a map object, a projectile, a buff or a dropped item.
pub type Id = u32;
/// Time in milliseconds on the clock of the match.
pub type Ms = i64;
/// The end time of a buff that does not end (`2**63-1` in Python).
pub const FOREVER: Ms = i64::MAX;

pub const GUNDAM: i64 = 10_000_019;
/// Maps that have only walls, ordinary obstacles, repair boxes and air drops.
pub const SUPPORTED_MAPS: [u32; 2] = [4, 34];

/// The decimal context of the battle code outside `combat_math.py`.
pub(crate) const CTX: Context = Context::DEFAULT;

#[derive(Debug)]
pub enum ArenaError {
    /// A room or a rule that this engine does not have. The Python engine has it.
    Unsupported(String),
    /// An error that the Python code also raises, or damaged input.
    Failure(String),
}

pub type R<T> = Result<T, ArenaError>;

macro_rules! failure_from {
    ($($type:ty),*) => {$(
        impl From<$type> for ArenaError {
            fn from(error: $type) -> Self {
                ArenaError::Failure(format!("{error:?}"))
            }
        }
    )*};
}
failure_from!(DecimalError, MathError, ProtocolError, TableError, RngError);

pub(crate) fn unsupported<T>(what: impl Into<String>) -> R<T> {
    Err(ArenaError::Unsupported(what.into()))
}

pub(crate) fn dec(text: &str) -> Decimal {
    Decimal::literal(text)
}

/// `round(value)` for a `Decimal`.
pub(crate) fn round_decimal(value: &Decimal) -> R<i64> {
    Ok(value.to_integral_value(Rounding::HalfEven).to_i64()?)
}

/// `math.ceil(value)` for a `Decimal`.
pub(crate) fn ceil_decimal(value: &Decimal) -> R<i64> {
    Ok(value.to_integral_value(Rounding::Ceiling).to_i64()?)
}

/// `round(value)` for a float.
pub(crate) fn round_float(value: f64) -> i64 {
    py_round(value) as i64
}

pub(crate) fn round_point(point: Point) -> Point {
    (py_round(point.0), py_round(point.1))
}

/// The builtin `sum(values)` of Python 3.12 and later for floats, which adds with the
/// compensation of Neumaier.
pub(crate) fn sum_floats(values: &[f64]) -> f64 {
    let Some((first, rest)) = values.split_first() else {
        return 0.0;
    };
    let mut total = 0.0 + first;
    let mut compensation = 0.0;
    for &x in rest {
        let t = total + x;
        if total.abs() >= x.abs() {
            compensation += (total - t) + x;
        } else {
            compensation += (x - t) + total;
        }
        total = t;
    }
    if compensation != 0.0 && compensation.is_finite() {
        total += compensation;
    }
    total
}

/// A packet with its recipients (`TargetedPacket` in `battle_participants.py`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Out {
    pub id: u16,
    pub body: Vec<u8>,
    /// The only actors that get the packet. `None`: all actors.
    pub viewers: Option<Vec<Id>>,
    /// Actors that do not get the packet.
    pub exclude: Vec<Id>,
}

impl Out {
    pub fn new(id: u16, body: Vec<u8>) -> Self {
        Out {
            id,
            body,
            viewers: None,
            exclude: Vec::new(),
        }
    }

    /// `private(actor, packet)`.
    pub fn private(mut self, actor: Id) -> Self {
        self.viewers = Some(vec![actor]);
        self.exclude.clear();
        self
    }

    /// `other_viewers(actor, packet)`.
    pub fn others(mut self, actor: Id) -> Self {
        self.viewers = None;
        self.exclude = vec![actor];
        self
    }
}

impl From<Packet> for Out {
    fn from(packet: Packet) -> Self {
        Out::new(packet.id, packet.body)
    }
}

/// The key of one attack. The rolls of a critical hit and the map ammunition use it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum AttackKey {
    /// `(owner, order)`: a timed event that is not a projectile.
    Event(Id, u64),
    /// `(actor, new_id)`: damage outside an event of the actor.
    Fresh(Id, u32),
    /// `(actor, generation, template, attack_id)`: a projectile or a command.
    Attack(Id, u32, i64, u32),
}

impl AttackKey {
    pub(crate) fn owner(&self) -> Id {
        match self {
            AttackKey::Event(owner, _) | AttackKey::Fresh(owner, _) | AttackKey::Attack(owner, ..) => *owner,
        }
    }
}

/// A buff value of a player: `[attribute, kind, value]` of a crystal or a military rank.
#[derive(Clone, Debug)]
pub struct Attribute {
    pub attr: i64,
    pub kind: i64,
    pub value: Decimal,
}

#[derive(Clone, Debug)]
pub struct Info {
    pub acct_id: u32,
    pub name: String,
    pub tank_id: i64,
    pub tank_level: i64,
    pub tank_strength: i64,
    pub human: bool,
    pub in_room: bool,
    pub spawn_index: usize,
    pub npc_template: Option<i64>,
    pub map_object: bool,
    /// `info['map_turret']`: a map object that shoots.
    pub map_turret: bool,
    /// `info['owner']`: the tank that made this summon.
    pub owner: Option<Id>,
    pub military: Vec<Attribute>,
    pub crystals: Vec<Attribute>,
    /// The level of a bot. A player and a map object have `Normal`.
    pub difficulty: bots::Difficulty,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Motion {
    pub start: Point,
    pub dest: Point,
    pub begin: Ms,
    pub end: Ms,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LastAttack {
    pub begin: Ms,
    pub template: i64,
    pub id: u32,
}

#[derive(Clone, Debug)]
pub struct MapAmmo {
    pub template: i64,
    pub remaining: i64,
}

/// The kind of a projectile or a moving hit (`flight['kind']`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlightKind {
    Bullet,
    Dash,
    /// Another kind of `_launch(kind, ...)`.
    Other(&'static str),
}

/// The set of actors that a projectile hit (`flight['hits']`). Projectiles of one
/// cast can share one set (`shared_hits`); a shared set is in `Arena::hit_sets`.
#[derive(Clone, Debug)]
pub enum HitSet {
    Own(Vec<Id>),
    Shared(u32),
    /// A set of `(target.id, target.generation)` (`melee_common.piercing_step`).
    Keys(Vec<(Id, u32)>),
}

/// A projectile (the `flight` dictionary).
#[derive(Clone, Debug)]
pub struct Flight {
    pub kind: FlightKind,
    pub id: u32,
    pub start: Point,
    pub end: Point,
    pub begin: Ms,
    pub finish: Ms,
    pub previous: Ms,
    pub raw: Decimal,
    pub school: School,
    pub basic: bool,
    /// The skill of the projectile; 0 when the dictionary has no `template`.
    pub template: i64,
    pub proc: bool,
    pub source_generation: u32,
    pub target: Option<Id>,
    pub target_generation: Option<u32>,
    pub pos: Point,
    pub speed: i64,
    /// `None` when the dictionary has no `attacker_ap`.
    pub attacker_ap: Option<Decimal>,
    pub lifesteal: Decimal,
    pub reflected: bool,
    pub power: Decimal,
    pub hits: HitSet,
    pub through_walls: bool,
    pub critical_display: bool,
    /// `hp_fraction`: the damage is this part of the maximum HP of the target.
    pub hp_fraction: Option<Decimal>,
    /// `None` when the dictionary has no `attack_key`.
    pub attack_key: Option<AttackKey>,
    /// `context`: shared cast state of a kit.
    pub context: Option<Box<dyn tanks::TankState>>,
    /// Other keys that a kit adds.
    pub extra: Option<Box<dyn tanks::TankState>>,
}

impl Flight {
    /// The dictionary of `actor._launch(kind, ident, start, dest, duration, raw, now)`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        kind: FlightKind,
        id: u32,
        start: Point,
        dest: Point,
        now: Ms,
        duration: Ms,
        raw: Decimal,
        source_generation: u32,
    ) -> Flight {
        Flight {
            kind,
            id,
            start,
            end: dest,
            begin: now,
            finish: now + duration,
            previous: now,
            raw,
            school: School::Physical,
            basic: false,
            template: 0,
            proc: false,
            source_generation,
            target: None,
            target_generation: None,
            pos: start,
            speed: 0,
            attacker_ap: None,
            lifesteal: Decimal::zero(),
            reflected: false,
            power: Decimal::zero(),
            hits: HitSet::Own(Vec::new()),
            through_walls: false,
            critical_display: false,
            hp_fraction: None,
            attack_key: None,
            context: None,
            extra: None,
        }
    }

    /// The times of the dictionary that `restore_arena` moves (`TIMES`).
    pub(crate) fn rebase(&mut self, shift: &dyn Fn(&mut Ms)) {
        shift(&mut self.begin);
        shift(&mut self.finish);
        shift(&mut self.previous);
        if let Some(context) = &mut self.context {
            context.rebase(shift);
        }
        if let Some(extra) = &mut self.extra {
            extra.rebase(shift);
        }
    }

    /// `flight.get('attack_key', (owner, order))` of `BattleArena.tick`.
    pub(crate) fn key_or(&self, owner: Id, order: u64) -> AttackKey {
        self.attack_key.clone().unwrap_or(AttackKey::Event(owner, order))
    }
}

/// The repair that a repair box does on one tank.
#[derive(Clone, Debug)]
pub struct Repair {
    /// Python compares the identity of the repair dictionary; this number replaces it.
    pub token: u64,
    pub target: Id,
    pub generation: u32,
    pub begin: Ms,
    pub end: Ms,
    pub amount: Decimal,
}

/// The state of a map object (`map_objects.MapObject`).
#[derive(Clone, Debug)]
pub struct MapObject {
    pub map_rect: Rect,
    pub repair_box: bool,
    pub repair: Option<Repair>,
    pub ordinary_obstacle: bool,
}

#[derive(Clone, Debug)]
pub enum Kit {
    Tank(Box<dyn tanks::TankState>),
    MapObject(MapObject),
}

/// The state of a hostage of Cao Cao (`caocao_hostage`).
#[derive(Clone, Debug)]
pub struct Hostage {
    pub end: Ms,
    pub owner: Id,
    pub generation: u32,
}

/// The shield grant of Athena on a target (`athena_shield`).
#[derive(Clone, Debug)]
pub struct AthenaGrant {
    pub owner: Id,
    pub generation: u32,
    pub absorbed: Decimal,
    pub step: Decimal,
}

/// The key of a stat loan (a key of `stat_loans`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoanKey {
    /// `(groot.id, groot.generation, target.id, target.generation)`.
    Groot(Id, u32, Id, u32),
    /// `('dracula', dracula.id, token)`.
    Dracula(Id, u32),
}

/// A stat loan of Groot or Dracula (`stat_loans` values).
#[derive(Clone, Debug)]
pub struct Loan {
    pub end: Ms,
    pub armor_buff: i64,
    pub attack_buff: i64,
    /// `values`: the signed flat change of each stat field.
    pub values: Vec<(&'static str, Decimal)>,
}

/// A water wall (`water_wall`): the centers of its blocks.
#[derive(Clone, Debug)]
pub struct WaterWall {
    pub end: Ms,
    pub blocks: Vec<Point>,
}

/// The attributes that other kits set on an actor and that the core reads. In Python
/// they are attributes of the actor that are missing until a kit sets them.
#[derive(Clone, Debug, Default)]
pub struct Ext {
    pub noel_box: Option<Id>,
    pub dora_travel: bool,
    pub dracula_ritual: bool,
    pub caocao_hostage: Option<Hostage>,
    pub athena_shield: Option<AthenaGrant>,
    pub stat_loans: Dict<LoanKey, Loan>,
    pub speed_lock: Option<u32>,
    pub water_wall: Option<WaterWall>,
    pub mp: i64,
    /// `skill_damage_multiplier`, as the text of `str(value)`, when it is not 1.
    pub skill_damage_multiplier: Option<String>,
    /// `info['untargetable']`.
    pub untargetable: bool,
    /// `info['damage_immune']`.
    pub damage_immune: bool,
    /// The kit wrote `info['untargetable']` and `info['damage_immune']` with a value, also
    /// False (Star-Lord). A kit that pops the keys (Edwina, Wukong) leaves this false: then a
    /// false value is a key that the dictionary does not have (`Arena::info_flags`).
    pub info_written: bool,
    /// `info['death_floor']`.
    pub death_floor: Option<Decimal>,
    /// `freeze_consumed_version` (Thuy Tinh): the version of the freeze 353205 that the
    /// R of a Thuy Tinh used.
    pub freeze_consumed_version: Option<u32>,
    /// `water_motion_reclip` (Thuy Tinh): a water wall cut the forced motion of the actor.
    pub water_motion_reclip: Option<WaterReclip>,
}

/// The record of a motion that a new water wall cut (`water_motion_reclip`).
#[derive(Clone, Debug)]
pub struct WaterReclip {
    pub generation: u32,
    /// `origin['motion']`: the motion before the first cut.
    pub origin: Option<Motion>,
    /// `motion`: the motion after the cut.
    pub motion: Option<Motion>,
}

/// A tank or a map object (`battle_runtime.TankActions`).
#[derive(Clone, Debug)]
pub struct Actor {
    pub id: Id,
    pub camp: u8,
    pub info: Info,
    pub stats: Row,
    pub position: Point,
    pub spawn: Point,
    pub motion: Option<Motion>,
    pub motion_kind: u8,
    pub hp: Decimal,
    pub max_hp: Decimal,
    pub generation: u32,
    pub forced_until: Ms,
    /// The end of the cooldown of each skill slot, in the order of the Python dict.
    pub cooldowns: Vec<(u8, Ms)>,
    pub last_speed: i64,
    pub buff_started: Dict<i64, Ms>,
    pub buff_stacks: Dict<i64, i64>,
    pub buff_versions: Dict<i64, u32>,
    pub buff_sources: Dict<i64, Id>,
    pub shields: Vec<Shield>,
    pub last_interval: i64,
    pub last_attack: Option<LastAttack>,
    pub crystal_crits: HashMap<AttackKey, bool>,
    pub crystal_heal_at: Ms,
    pub pk_safe_until: Ms,
    pub respawn_at: Ms,
    pub repair_ready_at: Ms,
    pub map_ammo: Option<MapAmmo>,
    pub map_shield_hits: i64,
    pub map_ammo_shot: Option<AttackKey>,
    pub damage_credit: Option<(Id, u32)>,
    pub ext: Ext,
    pub rules: &'static tanks::TankRules,
    pub kit: Kit,
}

impl Actor {
    /// `self.alive`.
    pub fn alive(&self) -> bool {
        !self.hp.is_zero() && !self.hp.is_sign_negative() && self.info.in_room
    }

    pub fn is_npc(&self) -> bool {
        self.info.npc_template.is_some()
    }

    /// `human(actor)`.
    pub fn human(&self) -> bool {
        !self.is_npc() && self.info.human
    }

    pub fn cooldown(&self, slot: u8) -> Option<Ms> {
        self.cooldowns.iter().find(|(s, _)| *s == slot).map(|(_, end)| *end)
    }

    pub fn set_cooldown(&mut self, slot: u8, end: Ms) {
        match self.cooldowns.iter_mut().find(|(s, _)| *s == slot) {
            Some(item) => item.1 = end,
            None => self.cooldowns.push((slot, end)),
        }
    }

    pub fn stat_int(&self, field: &str) -> R<i64> {
        Ok(self.stats.int(field)?)
    }

    pub fn stat_decimal(&self, field: &str) -> R<Decimal> {
        Ok(self.stats.decimal(field)?)
    }

    pub fn map_object(&self) -> Option<&MapObject> {
        match &self.kit {
            Kit::MapObject(state) => Some(state),
            Kit::Tank(_) => None,
        }
    }

    pub fn map_object_mut(&mut self) -> Option<&mut MapObject> {
        match &mut self.kit {
            Kit::MapObject(state) => Some(state),
            Kit::Tank(_) => None,
        }
    }
}

/// An event of one actor (`TankActions._event(now, kind, data)`).
#[derive(Clone, Debug)]
pub enum ActorEvent {
    Flight(Box<Flight>),
    Respawn(u32),
    Unbuff {
        key: (Id, i64),
        ident: u32,
    },
    /// `('damage', generation, raw, buff_id, version[, target[, source_generation]])`.
    Damage {
        generation: u32,
        raw: Decimal,
        buff_id: i64,
        version: u32,
        target: Option<Id>,
        source_generation: Option<u32>,
    },
    ObjectExpire(u32),
    MapAmmoShot(Box<Flight>),
    MapRepair {
        token: u64,
        count: u8,
    },
    /// An event of the kit of the actor.
    Kit(Box<dyn tanks::TankState>),
}

/// The callback of a timed event.
#[derive(Clone, Debug)]
pub enum Callback {
    MapTick,
    PkTick,
    OnSpawn(Id),
    Actor(Id, ActorEvent),
}

#[derive(Clone, Debug)]
pub struct Drop {
    pub id: u32,
    pub template: i64,
    pub pos: Point,
}

#[derive(Clone, Debug)]
pub struct Contribution {
    pub generation: u32,
    pub victim_generation: u32,
    pub hit_at: Ms,
}

/// The score and the time of the match (`arena.pk`).
#[derive(Clone, Debug)]
pub struct Pk {
    pub begin: Ms,
    pub end: Ms,
    pub finished: bool,
    pub winner: u8,
    /// The kills of camp 1 and of camp 2.
    pub scores: [i64; 2],
    pub stats: Dict<Id, [i64; 21]>,
    pub intro_until: Ms,
    pub intro_buffs: Option<Vec<(Id, [u32; 3])>>,
    pub air_drop_due_at: Ms,
    pub drops: Dict<u32, Drop>,
    pub contributors: Dict<Id, Dict<Id, Contribution>>,
    pub streaks: Dict<Id, i64>,
    /// The count and the time of the last kill of a kill chain.
    pub multi: Dict<Id, (i64, Ms)>,
    pub first_blood: bool,
    pub elapsed: Option<i64>,
}

#[derive(Clone, Debug)]
pub struct PlayerSpec {
    pub object_id: Id,
    pub camp: u8,
    pub acct_id: u32,
    pub name: String,
    pub tank_id: i64,
    pub tank_level: i64,
    pub tank_strength: i64,
    pub in_room: bool,
    pub military: Vec<Attribute>,
    pub crystals: Vec<Attribute>,
}

/// A bot of the room (an item of `room_bots(state)`). A bot has no crystals, no
/// military rank and no guild build in this engine.
#[derive(Clone, Debug)]
pub struct BotSpec {
    pub object_id: Id,
    pub camp: u8,
    pub acct_id: u32,
    pub name: String,
    pub tank_id: i64,
    pub tank_level: i64,
    pub tank_strength: i64,
}

#[derive(Clone, Debug)]
pub struct NpcSpec {
    pub instance: u32,
    pub template: i64,
    pub x: f64,
    pub y: f64,
    pub camp: u8,
    pub hp: i64,
}

/// All the data of a room at its start.
#[derive(Clone, Debug)]
pub struct ArenaSpec {
    pub scene_id: u32,
    pub map_id: u32,
    pub width: f64,
    pub height: f64,
    pub bounds: (f64, f64, f64, f64),
    pub walls: Vec<Rect>,
    pub movement_walls: Vec<Rect>,
    pub npcs: Vec<NpcSpec>,
    /// The start points of camp 1 and of camp 2.
    pub spawns: [Vec<Point>; 2],
    pub respawns: [Vec<Point>; 2],
    pub air_drops: Vec<Point>,
    /// The players in the order of `multiplayer_players`. The owner of the room has
    /// the object ID 1.
    pub players: Vec<PlayerSpec>,
    /// The bots in the order of `room_bots(state)`.
    pub bots: Vec<BotSpec>,
    /// The level of the bots of camp 1 and of camp 2 (`bot_difficulty_camps`).
    pub bot_difficulty: [bots::Difficulty; 2],
    /// The AI of the bots of camp 1 and of camp 2 (`bot_policy.policy_for`).
    pub bot_policy: [bots::Policy; 2],
    /// The seed of the random generator, as hexadecimal text.
    pub seed_hex: String,
    /// The clock of the match at the start.
    pub now: Ms,
    /// `match_uuid`: the text at the end of the result packet.
    pub uid: String,
    pub ranked: bool,
}

pub struct Arena {
    pub(crate) tables: Arc<Tables>,
    pub(crate) scene_id: u32,
    pub(crate) map_id: u32,
    pub(crate) map: BattleMap,
    pub(crate) npcs: Vec<NpcSpec>,
    pub(crate) spawns: [Vec<Point>; 2],
    pub(crate) respawns: [Vec<Point>; 2],
    pub(crate) air_drops: Vec<Point>,
    pub(crate) rng: Rng,
    pub(crate) serial: u32,
    pub(crate) event_serial: u64,
    pub(crate) pending: EventQueue<Callback>,
    pub(crate) active_buffs: Dict<(Id, i64), (u32, Ms)>,
    pub(crate) actors: Vec<Actor>,
    pub(crate) index: HashMap<Id, usize>,
    pub(crate) pk: Pk,
    /// The last time that the caller gave (`arena.clock()`).
    pub(crate) clock: Ms,
    pub(crate) damage_context: Option<AttackKey>,
    /// The projectile of the event in progress (`arena.current_flight`).
    pub(crate) current_flight: Option<Box<Flight>>,
    /// The time of the event in progress (`arena.event_now`).
    pub(crate) event_now: Option<Ms>,
    /// `arena.current_slot`: the slot of the cast in progress.
    pub(crate) current_slot: Option<u8>,
    /// `arena.forced_basic_actor`.
    pub(crate) forced_basic_actor: Option<Id>,
    /// `arena.objects`: the scene objects of the kits, for reconnect snapshots.
    pub(crate) objects: Dict<u32, Vec<u8>>,
    /// The shared hit sets of projectiles (`shared_hits`).
    #[allow(dead_code)]
    pub(crate) hit_sets: HashMap<u32, Vec<Id>>,
    #[allow(dead_code)]
    pub(crate) hit_set_serial: u32,
    pub(crate) repair_serial: u64,
    pub(crate) uid: String,
    pub(crate) ranked: bool,
    /// `(account, old rating, new rating, section)` for the result packet. The server
    /// calculates the ratings after the match ends.
    pub(crate) rank_result: Vec<(u32, i64, i64, i64)>,
    /// `arena.bot_brains`: the memory of each bot, in the order in which the bots got it.
    pub(crate) bot_brains: Dict<Id, bots::Brain>,
    /// `arena.navigation`: the caches of the walk grid, for the routes of the bots.
    pub(crate) nav: Navigation,
    pub(crate) bot_caches: bots::Caches,
    /// The count of `rebuild_geometry` calls: a bot that destroys an obstacle in its
    /// own decision plans its route again, as the other bots do.
    pub(crate) geometry_version: u64,
    /// The policy of the bots of each camp, and the plans of the teams of Bot V3 bots.
    pub(crate) elite: elite::State,
}

const BUFF_TABLE: &str = "BuffTemplate_table.xml";
const SKILL_TABLE: &str = "SkillTemplate_table.xml";
const EFFECT_TABLE: &str = "EffectTemplate_table.xml";
const NPC_TABLE: &str = "NpcTemplate_table.xml";
const TANK_BASE_TABLE: &str = "TankBaseTemplate_table.xml";

impl Arena {
    /// `BattleArena(state, clock, rng, bot_attacks=True)` for a shared room.
    pub fn new(tables: Arc<Tables>, spec: ArenaSpec) -> R<Arena> {
        if !SUPPORTED_MAPS.contains(&spec.map_id) {
            return unsupported(format!("map {}", spec.map_id));
        }
        let Some(host) = spec.players.first() else {
            return unsupported("a room without players");
        };
        if host.object_id != 1 {
            return unsupported("the owner of the room is not object 1");
        }
        for player in &spec.players {
            if tanks::rules_for(player.tank_id).is_none() {
                return unsupported(format!("tank {}", player.tank_id));
            }
            if !(1..=2).contains(&player.camp) {
                return unsupported("a player without a camp");
            }
        }
        if spec.spawns.iter().chain(&spec.respawns).any(Vec::is_empty) || spec.air_drops.is_empty() {
            return unsupported("a map without start points or air drop points");
        }
        let Some(rng) = Rng::from_seed_hex(&spec.seed_hex) else {
            return Err(ArenaError::Failure("the seed is not a hexadecimal number".into()));
        };
        let mut objects = Vec::new();
        for npc in &spec.npcs {
            let row = tables.row_by_id(NPC_TABLE, "nTemplateId", npc.template)?;
            let kind = row.int("iType")?;
            if kind != 1 && kind != 6 {
                return unsupported(format!("map object type {kind}"));
            }
            if kind == 1 && !map_objects::ORDINARY_TEMPLATES.contains(&npc.template) {
                return unsupported(format!("map object template {}", npc.template));
            }
            if npc.hp <= 0 {
                return unsupported("a map object without HP");
            }
            let (w, h) = (row.int_or("iWidth", 0)? as f64, row.int_or("iHeight", 0)? as f64);
            if w != 0.0 && h != 0.0 {
                objects.push(Rect::new(
                    npc.x - w / 2.0,
                    npc.y - h / 2.0,
                    npc.x + w / 2.0,
                    npc.y + h / 2.0,
                ));
            }
        }
        let map = BattleMap::new(MapDefinition {
            id: spec.map_id,
            width: spec.width,
            height: spec.height,
            bounds: spec.bounds,
            walls: spec.walls.clone(),
            movement_walls: spec.movement_walls.clone(),
            objects,
        });
        let now = spec.now;
        let mut arena = Arena {
            tables,
            scene_id: spec.scene_id,
            map_id: spec.map_id,
            map,
            npcs: spec.npcs.clone(),
            spawns: spec.spawns.clone(),
            respawns: spec.respawns.clone(),
            air_drops: spec.air_drops.clone(),
            rng,
            serial: 0,
            event_serial: 0,
            pending: EventQueue::new(),
            active_buffs: Dict::new(),
            actors: Vec::new(),
            index: HashMap::new(),
            pk: Pk {
                begin: now,
                end: now,
                finished: false,
                winner: 0,
                scores: [0, 0],
                stats: Dict::new(),
                intro_until: 0,
                intro_buffs: None,
                air_drop_due_at: 0,
                drops: Dict::new(),
                contributors: Dict::new(),
                streaks: Dict::new(),
                multi: Dict::new(),
                first_blood: false,
                elapsed: None,
            },
            clock: now,
            damage_context: None,
            current_flight: None,
            event_now: None,
            current_slot: None,
            forced_basic_actor: None,
            objects: Dict::new(),
            hit_sets: HashMap::new(),
            hit_set_serial: 0,
            repair_serial: 0,
            uid: spec.uid.clone(),
            ranked: spec.ranked,
            rank_result: Vec::new(),
            bot_brains: Dict::new(),
            nav: Navigation::new(),
            bot_caches: bots::Caches::default(),
            geometry_version: 0,
            elite: elite::State::new(spec.bot_policy),
        };
        // The owner has the first start point of its camp.
        let mut indices = [0usize; 2];
        indices[usize::from(host.camp) - 1] = 1;
        for (position, player) in spec.players.iter().enumerate() {
            let spawn_index = if position == 0 {
                0
            } else {
                if player.object_id == 1 || arena.index.contains_key(&player.object_id) {
                    return unsupported("two players with one object ID");
                }
                let side = usize::from(player.camp) - 1;
                indices[side] += 1;
                indices[side] - 1
            };
            let spawn = arena.spawn(player.camp, spawn_index, false);
            let actor = arena.new_tank(player, spawn, spawn_index, now)?;
            arena.add_actor(actor);
        }
        // The bots get the next start points of their camps, after the players.
        for bot in &spec.bots {
            if tanks::rules_for(bot.tank_id).is_none() {
                return unsupported(format!("tank {}", bot.tank_id));
            }
            // The Space of a Black Panther writes `info['damage_immune']` before
            // `info['untargetable']`; the adapter adds the keys of a bot in the other order.
            if bot.tank_id == tanks::panther::TANK {
                return unsupported("a bot Black Panther");
            }
            if !(1..=2).contains(&bot.camp) {
                return unsupported("a bot without a camp");
            }
            // `bot_difficulty._roster_bot`: the bots of a room have the objects 2 to 10.
            if !(2..=10).contains(&bot.object_id) || arena.index.contains_key(&bot.object_id) {
                return unsupported("a bot with the object ID of another tank");
            }
            let side = usize::from(bot.camp) - 1;
            let spawn_index = indices[side];
            indices[side] += 1;
            let spawn = arena.spawn(bot.camp, spawn_index, false);
            let actor = arena.new_bot(bot, spec.bot_difficulty[side], spawn, spawn_index, now)?;
            arena.add_actor(actor);
        }
        // Bot V3 reads the kits of all tanks of the room; the engine has the Gundam part only.
        let gundams = spec.players.iter().map(|p| p.tank_id).chain(spec.bots.iter().map(|b| b.tank_id));
        let elite_bots = spec.bots.iter().any(|bot| spec.bot_policy[usize::from(bot.camp) - 1] == bots::Policy::Elite);
        if elite_bots {
            if let Some(tank) = gundams.into_iter().find(|&tank| tank != 10000019) {
                return unsupported(format!("Bot V3 bots with the tank {tank}"));
            }
        }
        // `self.bot=next(a for a in self.actors.values() if a.camp!=camp)`.
        if arena.actors.iter().all(|actor| actor.camp == host.camp) {
            return unsupported("a room with one camp");
        }
        pk_rules::initialize(&mut arena, now);
        arena.pk.intro_until = now + 3000;
        let mut intro = Vec::new();
        for position in 0..arena.actors.len() {
            if !arena.actors[position].is_npc() {
                let ids = [arena.new_id(6), arena.new_id(6), arena.new_id(6)];
                intro.push((arena.actors[position].id, ids));
            }
        }
        arena.pk.intro_buffs = Some(intro);
        map_objects::install(&mut arena, now)?;
        arena.pk.air_drop_due_at = arena.pk.begin + 60000;
        let ready = arena.pk.intro_until;
        arena.queue(ready, Callback::MapTick);
        for position in 0..arena.actors.len() {
            let id = arena.actors[position].id;
            arena.queue(ready, Callback::OnSpawn(id));
        }
        arena.queue(ready + 200, Callback::PkTick);
        Ok(arena)
    }

    pub(crate) fn add_actor(&mut self, actor: Actor) {
        self.index.insert(actor.id, self.actors.len());
        self.actors.push(actor);
    }

    /// `arena.actors.pop(ident)`: the positions of the actors after it move.
    pub(crate) fn remove_actor(&mut self, id: Id) {
        if let Some(position) = self.find(id) {
            self.actors.remove(position);
            self.index = self.actors.iter().enumerate().map(|(position, actor)| (actor.id, position)).collect();
        }
    }

    /// The position of the actor in `self.actors` (`arena.actors.get(ident)`).
    pub(crate) fn find(&self, id: Id) -> Option<usize> {
        self.index.get(&id).copied()
    }

    /// `arena.actors[ident]`.
    pub(crate) fn must_find(&self, id: Id) -> R<usize> {
        self.find(id)
            .ok_or_else(|| ArenaError::Failure(format!("no actor {id}")))
    }

    /// `geometry.spawn(camp, index, respawn=...)`.
    pub(crate) fn spawn(&self, camp: u8, index: usize, respawn: bool) -> Point {
        let points = if respawn { &self.respawns } else { &self.spawns };
        let points = &points[usize::from(camp) - 1];
        points[index % points.len()]
    }

    /// `arena.new_id(object_type)`.
    pub(crate) fn new_id(&mut self, object_type: u32) -> u32 {
        self.serial += 1;
        (object_type << 26) | self.serial
    }

    /// `arena.queue(due, callback, *args)`.
    pub(crate) fn queue(&mut self, due: Ms, callback: Callback) {
        self.event_serial += 1;
        self.pending.push(due as f64, self.event_serial, callback);
    }

    /// `actor._queue(due, kind, *data)`.
    pub(crate) fn queue_actor(&mut self, actor: Id, due: Ms, event: ActorEvent) {
        self.queue(due, Callback::Actor(actor, event));
    }

    pub(crate) fn buff_row(&self, template: i64) -> R<&Row> {
        Ok(self.tables.row_by_id(BUFF_TABLE, "nBuffId", template)?)
    }

    pub(crate) fn skill_row(&self, skill: i64) -> R<&Row> {
        Ok(self.tables.row_by_id(SKILL_TABLE, "nId", skill)?)
    }

    pub(crate) fn effect_row(&self, effect: i64) -> R<&Row> {
        Ok(self.tables.row_by_id(EFFECT_TABLE, "nId", effect)?)
    }

    /// `arena.tick(now)` of a shared room.
    pub fn tick(&mut self, now: Ms) -> R<Vec<Out>> {
        self.clock = now;
        if now < self.pk.intro_until || self.pk.finished {
            return Ok(Vec::new());
        }
        let deadline = self.pk.end;
        let now = now.min(deadline);
        let mut packets = Vec::new();
        while !self.pk.finished && self.pending.peek().is_some_and(|event| event.due <= now as f64) {
            let Some(event) = self.pending.pop() else { break };
            let due = event.due as Ms;
            let owner = match &event.payload {
                Callback::MapTick | Callback::PkTick => 0,
                Callback::OnSpawn(id) | Callback::Actor(id, _) => *id,
            };
            let flight = match &event.payload {
                Callback::Actor(_, ActorEvent::Flight(flight)) => Some(flight.clone()),
                _ => None,
            };
            self.damage_context = Some(match &flight {
                Some(flight) => flight.key_or(owner, event.order),
                None => AttackKey::Event(owner, event.order),
            });
            self.current_flight = flight.clone();
            self.event_now = Some(due);
            let result = self.dispatch_event(due, owner, flight.as_deref(), event.payload);
            self.damage_context = None;
            self.current_flight = None;
            self.event_now = None;
            packets.extend(result?);
        }
        if self.pk.finished {
            return Ok(packets);
        }
        for position in 0..self.actors.len() {
            packets.extend(self.update(position, now)?);
        }
        if now >= deadline {
            packets.extend(pk_rules::finish(self, deadline)?);
        }
        Ok(packets)
    }

    /// The body of the loop of `BattleArena.tick` for one event: the water and
    /// Aquaman checks of a projectile, then the callback.
    fn dispatch_event(&mut self, due: Ms, owner: Id, flight: Option<&Flight>, callback: Callback) -> R<Vec<Out>> {
        let Some(flight) = flight else {
            return self.dispatch(due, callback);
        };
        let source = self.must_find(owner)?;
        if self.aquaman_absorbs(source, flight, due)? {
            return Ok(vec![actor::expired_bullet(flight.id)?]);
        }
        let wall_due = self.water_blocked_flight(flight, due);
        let mut packets = self.dispatch(wall_due.unwrap_or(due), callback)?;
        if wall_due.is_some() {
            // The rest of the path of this projectile ends at the water; other events stay.
            let before = self.pending.len();
            let ident = flight.id;
            self.pending.retain(|event| {
                !matches!(&event.payload, Callback::Actor(id, ActorEvent::Flight(other)) if *id == owner && other.id == ident)
            });
            if self.pending.len() != before {
                packets.push(actor::expired_bullet(ident)?);
            }
        }
        Ok(packets)
    }

    fn dispatch(&mut self, now: Ms, callback: Callback) -> R<Vec<Out>> {
        match callback {
            Callback::MapTick => self.map_tick(now),
            Callback::PkTick => self.pk_tick(now),
            Callback::OnSpawn(id) => {
                let position = self.must_find(id)?;
                (self.actors[position].rules.on_spawn)(self, position, now)
            }
            Callback::Actor(id, event) => {
                let position = self.must_find(id)?;
                self.actor_event(position, now, event)
            }
        }
    }

    /// `arena._pk_tick(now)`: the bots think.
    fn pk_tick(&mut self, now: Ms) -> R<Vec<Out>> {
        let packets = bots::tick(self, now)?;
        if !self.pk.finished {
            self.queue(now + 50, Callback::PkTick);
        }
        Ok(packets)
    }

    /// `arena._map_tick(now)`.
    fn map_tick(&mut self, now: Ms) -> R<Vec<Out>> {
        let mut packets = Vec::new();
        for (actor, ids) in self.pk.intro_buffs.take().unwrap_or_default() {
            for ident in ids {
                packets.push(actor::buff_removed(actor, ident));
            }
        }
        packets.extend(map_objects::tick(self, now)?);
        if !self.pk.finished {
            for position in 0..self.actors.len() {
                packets.extend(map_objects::apply_bonuses(self, position, now)?);
            }
            packets.extend(map_objects::air_drop_tick(self, now)?);
        }
        if !self.pk.finished {
            self.queue(now + 50, Callback::MapTick);
        }
        Ok(packets)
    }

    /// `arena.input_open(now, actor)`.
    fn input_open(&self, now: Ms) -> bool {
        !(self.pk.finished || now < self.pk.intro_until)
    }

    /// `arena.handle_for(object_id, message, payload)` of a shared room, in which
    /// `tick` is a separate call.
    pub fn handle_for(&mut self, object_id: Id, message: u16, payload: &[u8], now: Ms) -> R<Vec<Out>> {
        self.clock = now;
        let Some(position) = self.find(object_id) else {
            return Ok(Vec::new());
        };
        if !self.actors[position].human() || !self.input_open(now) {
            return Ok(Vec::new());
        }
        self.handle(position, message, payload, now)
    }

    /// The changes of `_rebase_clock`: all times move by `delta`.
    pub fn rebase(&mut self, delta: Ms) {
        let shift = |value: &mut Ms| {
            if *value != 0 && *value != FOREVER {
                *value += delta;
            }
        };
        self.clock += delta;
        for actor in &mut self.actors {
            shift(&mut actor.forced_until);
            shift(&mut actor.crystal_heal_at);
            shift(&mut actor.pk_safe_until);
            shift(&mut actor.respawn_at);
            shift(&mut actor.repair_ready_at);
            if let Some(motion) = &mut actor.motion {
                shift(&mut motion.begin);
                shift(&mut motion.end);
            }
            for (_, end) in &mut actor.cooldowns {
                shift(end);
            }
            for started in actor.buff_started.values_mut() {
                shift(started);
            }
            for shield in &mut actor.shields {
                shift(&mut shield.expires_ms);
            }
            if let Some(attack) = &mut actor.last_attack {
                shift(&mut attack.begin);
            }
            if let Some(hostage) = &mut actor.ext.caocao_hostage {
                shift(&mut hostage.end);
            }
            for loan in actor.ext.stat_loans.values_mut() {
                shift(&mut loan.end);
            }
            if let Some(wall) = &mut actor.ext.water_wall {
                shift(&mut wall.end);
            }
            if let Some(record) = &mut actor.ext.water_motion_reclip {
                for motion in [&mut record.origin, &mut record.motion].into_iter().flatten() {
                    shift(&mut motion.begin);
                    shift(&mut motion.end);
                }
            }
            match &mut actor.kit {
                Kit::Tank(state) => state.rebase(&shift),
                Kit::MapObject(state) => {
                    if let Some(repair) = &mut state.repair {
                        shift(&mut repair.begin);
                        shift(&mut repair.end);
                    }
                }
            }
        }
        for (_, end) in self.active_buffs.values_mut() {
            shift(end);
        }
        for brain in self.bot_brains.values_mut() {
            brain.rebase(shift);
            // The Python engine makes the arena again from a checkpoint, and that ends
            // with `rebuild_geometry`: each bot plans its route again.
            brain.repath_at = 0;
            brain.path.clear();
        }
        self.elite.rebase(shift);
        let pk = &mut self.pk;
        shift(&mut pk.begin);
        shift(&mut pk.end);
        shift(&mut pk.intro_until);
        shift(&mut pk.air_drop_due_at);
        for records in pk.contributors.values_mut() {
            for record in records.values_mut() {
                shift(&mut record.hit_at);
            }
        }
        for (_, kill_at) in pk.multi.values_mut() {
            shift(kill_at);
        }
        // The order of the events does not change, so the positions in the heap stay.
        let events = std::mem::take(&mut self.pending);
        let mut moved = Vec::with_capacity(events.len());
        for event in events.events() {
            let mut event = event.clone();
            event.due += delta as f64;
            match &mut event.payload {
                Callback::Actor(_, ActorEvent::Flight(flight) | ActorEvent::MapAmmoShot(flight)) => {
                    flight.rebase(&shift);
                }
                Callback::Actor(_, ActorEvent::Kit(state)) => state.rebase(&shift),
                _ => {}
            }
            moved.push(event);
        }
        self.pending = EventQueue::from_events(moved);
    }
}
