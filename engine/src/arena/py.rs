//! The Python binding of the arena. `server/rust_arena.py` gives it the interface of
//! `BattleArena`.

use pyo3::create_exception;
use pyo3::exceptions::{PyException, PyKeyError, PyRuntimeError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::{PyBytes, PyDict};

use crate::geometry::{Point, Rect};
use crate::tables::py::PyTables;

use super::bots::{Difficulty, Policy};
use super::{
    entry, pk_rules, Arena, ArenaError, ArenaSpec, Attribute, BotSpec, Id, Ms, NpcSpec, Out, PlayerSpec,
};

create_exception!(
    bb_engine,
    Unsupported,
    PyException,
    "The Rust engine does not have a rule of this room. The Python engine has it."
);

fn error(error: ArenaError) -> PyErr {
    match error {
        ArenaError::Unsupported(what) => Unsupported::new_err(what),
        ArenaError::Failure(what) => PyRuntimeError::new_err(what),
    }
}

type RectTuple = (f64, f64, f64, f64);
/// `(attribute, kind, value)`; the value is the text of a decimal number.
type AttributeTuple = (i64, i64, String);
/// `(object_id, camp, acct_id, name, tank_id, tank_level, tank_strength, in_room,
/// military, crystals)`.
type PlayerTuple = (
    Id,
    u8,
    u32,
    String,
    i64,
    i64,
    i64,
    bool,
    Vec<AttributeTuple>,
    Vec<AttributeTuple>,
);
/// `(object_id, camp, acct_id, name, tank_id, tank_level, tank_strength)`.
type BotTuple = (Id, u8, u32, String, i64, i64, i64);
/// `(instance, template, x, y, camp, hp)`.
type NpcTuple = (u32, i64, f64, f64, u8, i64);
/// `(message, body, viewers, exclude)`.
type PyOut<'py> = (u16, Bound<'py, PyBytes>, Option<Vec<Id>>, Vec<Id>);
/// `(start, dest, begin, end)`.
type MotionTuple = (Point, Point, Ms, Ms);

fn rects(rectangles: Vec<RectTuple>) -> Vec<Rect> {
    rectangles
        .into_iter()
        .map(|(left, top, right, bottom)| Rect::new(left, top, right, bottom))
        .collect()
}

fn attributes(items: Vec<AttributeTuple>) -> PyResult<Vec<Attribute>> {
    items
        .into_iter()
        .map(|(attr, kind, value)| {
            let value = crate::decimal::py::parse(&value)?;
            Ok(Attribute { attr, kind, value })
        })
        .collect()
}

fn outs<'py>(py: Python<'py>, packets: Vec<Out>) -> Vec<PyOut<'py>> {
    packets
        .into_iter()
        .map(|packet| {
            (
                packet.id,
                PyBytes::new(py, &packet.body),
                packet.viewers,
                packet.exclude,
            )
        })
        .collect()
}

#[pyclass(name = "Arena", module = "bb_engine")]
struct PyArena {
    inner: Arena,
}

impl PyArena {
    fn position(&self, id: Id) -> PyResult<usize> {
        self.inner.find(id).ok_or_else(|| PyKeyError::new_err(id))
    }
}

#[pymethods]
impl PyArena {
    #[new]
    #[pyo3(signature = (tables, *, scene_id, map_id, width, height, bounds, walls, movement_walls, npcs, spawns,
                        respawns, air_drops, players, seed_hex, now, uid, ranked, bots=Vec::new(),
                        bot_difficulty=(String::from("normal"), String::from("normal")),
                        bot_policy=(String::from("legacy"), String::from("legacy"))))]
    #[allow(clippy::too_many_arguments)]
    fn new(
        tables: PyRef<'_, PyTables>,
        scene_id: u32,
        map_id: u32,
        width: f64,
        height: f64,
        bounds: RectTuple,
        walls: Vec<RectTuple>,
        movement_walls: Vec<RectTuple>,
        npcs: Vec<NpcTuple>,
        spawns: (Vec<Point>, Vec<Point>),
        respawns: (Vec<Point>, Vec<Point>),
        air_drops: Vec<Point>,
        players: Vec<PlayerTuple>,
        seed_hex: &str,
        now: Ms,
        uid: String,
        ranked: bool,
        bots: Vec<BotTuple>,
        bot_difficulty: (String, String),
        bot_policy: (String, String),
    ) -> PyResult<Self> {
        let level = |name: &str| {
            Difficulty::from_name(name).ok_or_else(|| PyValueError::new_err(format!("bot difficulty {name:?}")))
        };
        let bot_difficulty = [level(&bot_difficulty.0)?, level(&bot_difficulty.1)?];
        let policy =
            |name: &str| Policy::from_name(name).ok_or_else(|| PyValueError::new_err(format!("bot policy {name:?}")));
        let bot_policy = [policy(&bot_policy.0)?, policy(&bot_policy.1)?];
        let mut specs = Vec::with_capacity(players.len());
        for (object_id, camp, acct_id, name, tank_id, tank_level, tank_strength, in_room, military, crystals) in players
        {
            specs.push(PlayerSpec {
                object_id,
                camp,
                acct_id,
                name,
                tank_id,
                tank_level,
                tank_strength,
                in_room,
                military: attributes(military)?,
                crystals: attributes(crystals)?,
            });
        }
        let spec = ArenaSpec {
            scene_id,
            map_id,
            width,
            height,
            bounds,
            walls: rects(walls),
            movement_walls: rects(movement_walls),
            npcs: npcs
                .into_iter()
                .map(|(instance, template, x, y, camp, hp)| NpcSpec {
                    instance,
                    template,
                    x,
                    y,
                    camp,
                    hp,
                })
                .collect(),
            spawns: [spawns.0, spawns.1],
            respawns: [respawns.0, respawns.1],
            air_drops,
            players: specs,
            bots: bots
                .into_iter()
                .map(
                    |(object_id, camp, acct_id, name, tank_id, tank_level, tank_strength)| BotSpec {
                        object_id,
                        camp,
                        acct_id,
                        name,
                        tank_id,
                        tank_level,
                        tank_strength,
                    },
                )
                .collect(),
            bot_difficulty,
            bot_policy,
            seed_hex: seed_hex.to_string(),
            now,
            uid,
            ranked,
        };
        Ok(PyArena {
            inner: Arena::new(tables.inner.clone(), spec).map_err(error)?,
        })
    }

    fn tick<'py>(&mut self, py: Python<'py>, now: Ms) -> PyResult<Vec<PyOut<'py>>> {
        Ok(outs(py, self.inner.tick(now).map_err(error)?))
    }

    fn handle_for<'py>(
        &mut self,
        py: Python<'py>,
        object_id: Id,
        message: u16,
        payload: &[u8],
        now: Ms,
    ) -> PyResult<Vec<PyOut<'py>>> {
        Ok(outs(
            py,
            self.inner.handle_for(object_id, message, payload, now).map_err(error)?,
        ))
    }

    /// `pk_rules.finish(arena, now)`.
    fn finish<'py>(&mut self, py: Python<'py>, now: Ms) -> PyResult<Vec<PyOut<'py>>> {
        Ok(outs(py, pk_rules::finish(&mut self.inner, now).map_err(error)?))
    }

    /// `pk_rules.settlement(arena)`. `ranks` is `(account, old, new, section)` for each
    /// account of `rank_result`.
    fn settlement<'py>(&mut self, py: Python<'py>, ranks: Vec<(u32, i64, i64, i64)>) -> PyResult<PyOut<'py>> {
        self.inner.rank_result = ranks;
        let packet = pk_rules::settlement(&self.inner).map_err(error)?;
        Ok((
            packet.id,
            PyBytes::new(py, &packet.body),
            packet.viewers,
            packet.exclude,
        ))
    }

    fn entry_packets<'py>(&self, py: Python<'py>, viewer: Id, wall_seconds: i64, now: Ms) -> PyResult<Vec<PyOut<'py>>> {
        let viewer = self.position(viewer)?;
        Ok(outs(
            py,
            entry::entry_packets(&self.inner, viewer, wall_seconds, now).map_err(error)?,
        ))
    }

    fn resume_packets<'py>(&self, py: Python<'py>, viewer: Id, now: Ms) -> PyResult<Vec<PyOut<'py>>> {
        let viewer = self.position(viewer)?;
        Ok(outs(
            py,
            entry::resume_packets(&self.inner, viewer, now).map_err(error)?,
        ))
    }

    /// `actor._cooldown(slot)`.
    fn cooldown<'py>(&self, py: Python<'py>, id: Id, slot: u8) -> PyResult<(u16, Bound<'py, PyBytes>)> {
        let position = self.position(id)?;
        let packet = (self.inner.actors[position].rules.cooldown_packet)(&self.inner, position, slot).map_err(error)?;
        Ok((packet.id, PyBytes::new(py, &packet.body)))
    }

    /// Moves all times by `delta` milliseconds, after the clock of the match changed.
    fn rebase(&mut self, delta: Ms) {
        self.inner.rebase(delta);
    }

    #[getter]
    fn clock(&self) -> Ms {
        self.inner.clock
    }

    /// The data of `arena.pk` that the server reads.
    fn pk<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyDict>> {
        let pk = &self.inner.pk;
        let result = PyDict::new(py);
        result.set_item("begin", pk.begin)?;
        result.set_item("end", pk.end)?;
        result.set_item("finished", pk.finished)?;
        result.set_item("winner", pk.winner)?;
        result.set_item("intro_until", pk.intro_until)?;
        let scores = PyDict::new(py);
        scores.set_item(1, pk.scores[0])?;
        scores.set_item(2, pk.scores[1])?;
        result.set_item("scores", scores)?;
        let stats = PyDict::new(py);
        for (id, values) in pk.stats.iter() {
            stats.set_item(*id, values.to_vec())?;
        }
        result.set_item("stats", stats)?;
        if let Some(elapsed) = pk.elapsed {
            result.set_item("elapsed", elapsed)?;
        }
        Ok(result)
    }

    fn finished(&self) -> bool {
        self.inner.pk.finished
    }

    /// The server sets the winner when a player gives up a ranked match.
    fn set_winner(&mut self, winner: u8) {
        self.inner.pk.winner = winner;
    }

    fn actor_ids(&self) -> Vec<Id> {
        self.inner.actors.iter().map(|actor| actor.id).collect()
    }

    fn has_actor(&self, id: Id) -> bool {
        self.inner.find(id).is_some()
    }

    /// `(camp, acct_id, name, tank_id, tank_level, human, npc_template, map_object)`:
    /// the data of an actor that does not change.
    #[allow(clippy::type_complexity)]
    fn actor_info(&self, id: Id) -> PyResult<(u8, u32, String, i64, i64, bool, Option<i64>, bool)> {
        let actor = &self.inner.actors[self.position(id)?];
        let info = &actor.info;
        Ok((
            actor.camp,
            info.acct_id,
            info.name.clone(),
            info.tank_id,
            info.tank_level,
            info.human,
            info.npc_template,
            info.map_object,
        ))
    }

    /// `(generation, position, motion, alive, in_room)`.
    fn actor_state(&self, id: Id) -> PyResult<(u32, Point, Option<MotionTuple>, bool, bool)> {
        let actor = &self.inner.actors[self.position(id)?];
        let motion = actor
            .motion
            .map(|motion| (motion.start, motion.dest, motion.begin, motion.end));
        Ok((
            actor.generation,
            actor.position,
            motion,
            actor.alive(),
            actor.info.in_room,
        ))
    }

    /// The memory of a bot as text, to compare it with `arena.bot_brains` of the
    /// Python engine when a replay is different.
    fn brain_text(&self, id: Id) -> Option<String> {
        self.inner.bot_brains.get(&id).map(|brain| format!("{brain:?}"))
    }

    /// `(id, spawn_index)` of each tank: the number of its start point in its camp.
    fn spawn_indices(&self) -> Vec<(Id, usize)> {
        let tanks = self.inner.actors.iter().filter(|actor| !actor.is_npc());
        tanks.map(|actor| (actor.id, actor.info.spawn_index)).collect()
    }

    /// `math.ceil(actor.hp)`: the value that the Python engine keeps in `info['hp']`.
    fn hp(&self, id: Id) -> PyResult<i64> {
        super::ceil_decimal(&self.inner.actors[self.position(id)?].hp).map_err(error)
    }

    /// The keys `untargetable` and `damage_immune` of `actor.info`, in the order in which the
    /// kit adds them, with `None` for a key that the dictionary does not have. The adapter
    /// copies them to the dictionary of a bot.
    fn info_flags(&self, id: Id) -> PyResult<Vec<(&'static str, Option<bool>)>> {
        let ext = &self.inner.actors[self.position(id)?].ext;
        let key = |value: bool| (ext.info_written || value).then_some(value);
        let mut keys = vec![("untargetable", key(ext.untargetable)), ("damage_immune", key(ext.damage_immune))];
        if ext.info_immune_first {
            keys.reverse();
        }
        Ok(keys)
    }

    fn position_at(&self, id: Id, now: Ms) -> PyResult<Point> {
        Ok(self.inner.position_at(self.position(id)?, now))
    }

    fn set_position(&mut self, id: Id, position: Point) -> PyResult<()> {
        let index = self.position(id)?;
        self.inner.actors[index].position = position;
        Ok(())
    }

    /// `actor.motion = None`.
    fn clear_motion(&mut self, id: Id) -> PyResult<()> {
        let index = self.position(id)?;
        self.inner.actors[index].motion = None;
        Ok(())
    }

    fn set_generation(&mut self, id: Id, generation: u32) -> PyResult<()> {
        let index = self.position(id)?;
        self.inner.actors[index].generation = generation;
        Ok(())
    }

    fn set_in_room(&mut self, id: Id, in_room: bool) -> PyResult<()> {
        let index = self.position(id)?;
        self.inner.actors[index].info.in_room = in_room;
        Ok(())
    }

    /// A short text of the state, for the checkpoint column of the database. The
    /// server does not start a match again from a checkpoint of a shared room.
    fn dump(&self) -> PyResult<String> {
        let arena = &self.inner;
        let mut tanks = Vec::new();
        for (index, actor) in arena.actors.iter().enumerate().filter(|(_, actor)| !actor.is_npc()) {
            let (x, y) = arena.position_at(index, arena.clock);
            tanks.push(format!(
                "[{},{},{},{},{}]",
                actor.id,
                super::ceil_decimal(&actor.hp).map_err(error)?,
                x,
                y,
                actor.generation
            ));
        }
        Ok(format!(
            "{{\"engine\":\"rust\",\"at\":{},\"serial\":{},\"event_serial\":{},\"events\":{},\"scores\":[{},{}],\"tanks\":[{}]}}",
            arena.clock,
            arena.serial,
            arena.event_serial,
            arena.pending.len(),
            arena.pk.scores[0],
            arena.pk.scores[1],
            tanks.join(",")
        ))
    }
}

pub fn register(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add("Unsupported", m.py().get_type::<Unsupported>())?;
    m.add("ARENA_MAPS", super::SUPPORTED_MAPS.to_vec())?;
    m.add("ARENA_TANKS", super::tanks::tank_ids())?;
    m.add_class::<PyArena>()
}
