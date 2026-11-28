//! The score, the time limit and the result of a match (`server/pk_rules.py`).

use crate::decimal::Decimal;
use crate::protocol::Writer;

use super::actor::pack_i16;
use super::dict::Dict;
use super::{round_decimal, Arena, Contribution, Id, Ms, Out, CTX, R, TANK_BASE_TABLE};

/// `MULTI_KILL_WINDOW_MS`: the longest time between two kills of one kill chain.
const MULTI_KILL_WINDOW_MS: Ms = 8000;
/// The kills that end a match before its time limit.
const KILL_LIMIT: i64 = 25;

/// `initialize(arena, now)`.
pub(crate) fn initialize(arena: &mut Arena, now: Ms) {
    let seconds = if arena.map_id == 18 || arena.map_id == 34 {
        210
    } else {
        240
    };
    arena.pk.begin = now;
    arena.pk.end = now + seconds * 1000;
    arena.pk.finished = false;
    arena.pk.winner = 0;
    arena.pk.scores = [0, 0];
    arena.pk.stats = Dict::new();
    for actor in arena.actors.iter().filter(|actor| !actor.is_npc()) {
        arena.pk.stats.insert(actor.id, [0; 21]);
    }
}

/// `record_hp(arena, target, before, now)`: the damage statistics of a hit.
pub(crate) fn record_hp(arena: &mut Arena, target: usize, before: &Decimal, now: Ms) -> R<()> {
    let victim = &arena.actors[target];
    if arena.pk.finished || !arena.pk.stats.contains(&victim.id) {
        return Ok(());
    }
    let loss = before.sub(&victim.hp, &CTX)?;
    if loss <= Decimal::zero() {
        return Ok(());
    }
    let loss = round_decimal(&loss)?;
    let (victim_id, victim_camp, victim_generation, credit) =
        (victim.id, victim.camp, victim.generation, victim.damage_credit);
    if let Some(stats) = arena.pk.stats.get_mut(&victim_id) {
        stats[13] += loss;
    }
    let Some((source_id, credit_generation)) = credit else {
        return Ok(());
    };
    let Some(source) = arena.find(source_id).map(|position| &arena.actors[position]) else {
        return Ok(());
    };
    if source.camp == victim_camp || source.generation != credit_generation {
        return Ok(());
    }
    let generation = source.generation;
    let Some(stats) = arena.pk.stats.get_mut(&source_id) else {
        return Ok(());
    };
    stats[6] += loss;
    if !arena.pk.contributors.contains(&victim_id) {
        arena.pk.contributors.insert(victim_id, Dict::new());
    }
    if let Some(records) = arena.pk.contributors.get_mut(&victim_id) {
        records.insert(
            source_id,
            Contribution {
                generation,
                victim_generation,
                hit_at: now,
            },
        );
    }
    Ok(())
}

/// `score_packets(arena)`: packet 1710 with the kills of the camps and packet 1561
/// with the statistics of the tanks.
pub(crate) fn score_packets(arena: &Arena) -> R<Vec<Out>> {
    let mut rows = Writer::new();
    rows.u16(arena.pk.stats.len() as u16);
    for (id, stats) in arena.pk.stats.iter() {
        let actor = &arena.actors[arena.must_find(*id)?];
        rows.u32(actor.info.acct_id).u16(21);
        for value in stats {
            rows.i32(*value as i32);
        }
        rows.u8(actor.info.tank_level as u8);
    }
    let mut scores = Writer::new();
    scores.u32(arena.pk.scores[0] as u32).u32(arena.pk.scores[1] as u32);
    Ok(vec![Out::new(1710, scores.finish()), Out::new(1561, rows.finish())])
}

/// `death(arena, victim, now)` for a tank.
pub(crate) fn death(arena: &mut Arena, victim: usize, now: Ms) -> R<Vec<Out>> {
    // A summon or a map object scores nothing.
    if arena.pk.finished || arena.actors[victim].is_npc() {
        return Ok(Vec::new());
    }
    let (victim_id, victim_camp, victim_generation, credit) = {
        let actor = &arena.actors[victim];
        (actor.id, actor.camp, actor.generation, actor.damage_credit)
    };
    // The killer must be in the life in which it made the hit.
    let killer = credit.and_then(|(id, generation)| {
        arena
            .find(id)
            .filter(|position| arena.actors[*position].generation == generation)
    });
    let camp = 3 - victim_camp;
    arena.pk.scores[usize::from(camp) - 1] += 1;
    if let Some(stats) = arena.pk.stats.get_mut(&victim_id) {
        stats[0] += 1;
    }
    let killer = killer.map(|position| (position, arena.actors[position].id, arena.actors[position].camp));
    let scoring_killer = killer.filter(|(_, id, _)| arena.pk.stats.contains(id));
    if let Some((_, id, _)) = scoring_killer.filter(|(_, _, killer_camp)| *killer_camp == camp) {
        if let Some(stats) = arena.pk.stats.get_mut(&id) {
            stats[1] += 1;
            stats[2] += 1;
        }
    }
    let mut packets = Vec::new();
    let dead_streak = arena.pk.streaks.remove(&victim_id).unwrap_or(0);
    let mut assistants = Vec::new();
    let (mut multi, mut streak, mut first) = (0, 0, 0u8);
    let records = arena.pk.contributors.remove(&victim_id).unwrap_or_default();
    for (id, hit) in records.iter() {
        let Some(actor) = arena.find(*id).map(|position| &arena.actors[position]) else {
            continue;
        };
        if killer.is_none_or(|(_, killer_id, _)| killer_id != *id)
            && actor.camp == camp
            && actor.generation == hit.generation
            && hit.victim_generation == victim_generation
            && now - hit.hit_at <= 5000
        {
            assistants.push(*id);
            if let Some(stats) = arena.pk.stats.get_mut(id) {
                stats[3] += 1;
            }
        }
    }
    if let Some((_, id, _)) = scoring_killer {
        streak = arena.pk.streaks.get(&id).copied().unwrap_or(0) + 1;
        arena.pk.streaks.insert(id, streak);
        let (count, kill_at) = arena.pk.multi.get(&id).copied().unwrap_or((0, 0));
        multi = if now - kill_at <= MULTI_KILL_WINDOW_MS {
            count + 1
        } else {
            1
        };
        arena.pk.multi.insert(id, (multi, now));
        first = u8::from(!arena.pk.first_blood);
        arena.pk.first_blood = true;
    }
    arena.pk.multi.remove(&victim_id);
    if let Some((position, id, _)) = killer.filter(|(_, _, killer_camp)| *killer_camp == camp) {
        // An attack that is not a projectile shows the basic attack of the killer.
        let skill = match arena.current_flight.as_ref().map(|flight| flight.template) {
            Some(template) if template != 0 => template,
            _ => arena
                .tables
                .row_by_id(TANK_BASE_TABLE, "nTankId", arena.actors[position].info.tank_id)?
                .int("nBullet")?,
        };
        assistants.sort_unstable();
        let mut writer = Writer::new();
        writer
            .u32(id)
            .u32(victim_id)
            .u32(skill as u32)
            .position(arena.position_at(victim, now))?
            .u8(multi.min(255) as u8)
            .u8(streak.min(255) as u8)
            .u8(dead_streak.min(255) as u8)
            .u8(first)
            .u16(assistants.len() as u16);
        for assistant in &assistants {
            writer.u32(*assistant);
        }
        packets.push(Out::new(1566, writer.finish()));
    }
    packets.extend(score_packets(arena)?);
    if arena.pk.scores.iter().any(|score| *score >= KILL_LIMIT) {
        packets.extend(finish(arena, now)?);
    }
    Ok(packets)
}

/// `finish(arena, now)`: the match ends, and all movement and all events stop.
pub(crate) fn finish(arena: &mut Arena, now: Ms) -> R<Vec<Out>> {
    if arena.pk.finished {
        return Ok(Vec::new());
    }
    let pk = &mut arena.pk;
    pk.finished = true;
    let limit = (pk.end - pk.begin).div_euclid(1000);
    pk.elapsed = Some(limit.min((now - pk.begin).div_euclid(1000)).max(0));
    let [a, b] = pk.scores;
    pk.winner = match a.cmp(&b) {
        std::cmp::Ordering::Greater => 1,
        std::cmp::Ordering::Less => 2,
        std::cmp::Ordering::Equal => 0,
    };
    for position in 0..arena.actors.len() {
        let point = arena.position_at(position, now);
        arena.actors[position].position = point;
        arena.actors[position].motion = None;
    }
    arena.pending.clear();
    Ok(vec![settlement(arena)?])
}

/// `-ident` as the last key of a comparison: the lowest ID wins a tie.
fn best_by<K: PartialOrd>(candidates: impl Iterator<Item = (Id, K)>) -> Option<Id> {
    let mut best: Option<(Id, K)> = None;
    for (id, key) in candidates {
        let better = match &best {
            None => true,
            Some((best_id, best_key)) => key > *best_key || (key == *best_key && id < *best_id),
        };
        if better {
            best = Some((id, key));
        }
    }
    best.map(|(id, _)| id)
}

/// `settlement(arena)`: packet 1708 with the result of the match.
pub(crate) fn settlement(arena: &Arena) -> R<Out> {
    let pk = &arena.pk;
    let winner = pk.winner;
    let account = |id: Option<Id>| -> R<u32> {
        match id {
            Some(id) => Ok(arena.actors[arena.must_find(id)?].info.acct_id),
            None => Ok(0),
        }
    };
    let mut writer = Writer::new();
    let elapsed = pk.elapsed.unwrap_or((pk.end - pk.begin).div_euclid(1000));
    writer
        .u32(arena.scene_id)
        .u32(arena.map_id)
        .u32(elapsed as u32)
        .u8(if arena.ranked { 9 } else { 2 })
        .u8(winner)
        .u8(if winner == 0 { 4 } else { 1 })
        .i16(pack_i16(pk.scores[0])?)
        .i16(pack_i16(pk.scores[1])?)
        .u16(pk.stats.len() as u16);
    for (id, stats) in pk.stats.iter() {
        let actor = &arena.actors[arena.must_find(*id)?];
        let (old, new, section) = arena
            .rank_result
            .iter()
            .find(|(acct_id, ..)| *acct_id == actor.info.acct_id)
            .map_or((0, 0, 0), |(_, old, new, section)| (*old, *new, *section));
        let team = arena
            .actors
            .iter()
            .filter(|other| other.camp == actor.camp && !other.is_npc())
            .count();
        writer.u32(actor.info.acct_id).u32(actor.info.tank_id as u32).u16(21);
        for value in stats {
            writer.i32(*value as i32);
        }
        writer.i16(0).i16(pack_i16(old)?).i16(pack_i16(new)?).i16(0).i32(0);
        writer
            .u8(0)
            .u8(u8::from(winner == actor.camp))
            .u8(u8::from(!actor.info.human))
            .u8(section as u8)
            .u8(actor.info.tank_level as u8)
            .u8(team as u8)
            .u8(actor.camp);
        writer.u16(0).u16(0).u16(0).u16(0);
        writer.u8(0).u8(0).u8(0).u8(0).u8(0);
    }
    // `best(index)`: the most of one statistic, then the most damage.
    let best = |index: usize| {
        best_by(
            pk.stats
                .iter()
                .filter(|(_, stats)| stats[index] > 0)
                .map(|(id, stats)| (*id, (stats[index], stats[6]))),
        )
    };
    // The most valuable player: (kills + assists) / deaths, compared as fractions.
    let mut mvp: Option<(Id, (i128, i128), i64)> = None;
    for (id, stats) in pk.stats.iter() {
        if arena.actors[arena.must_find(*id)?].camp != winner {
            continue;
        }
        let ratio = (i128::from(stats[1] + stats[3]), i128::from(stats[0].max(1)));
        let better = match &mvp {
            None => true,
            Some((best_id, best_ratio, best_damage)) => {
                let (left, right) = (ratio.0 * best_ratio.1, best_ratio.0 * ratio.1);
                left > right
                    || (left == right && (stats[6] > *best_damage || (stats[6] == *best_damage && *id < *best_id)))
            }
        };
        if better {
            mvp = Some((*id, ratio, stats[6]));
        }
    }
    let mvp = account(mvp.map(|(id, ..)| id))?;
    writer.u16(0).f32(1.0)?.f32(1.0)?.u8(0);
    writer
        .u32(0)
        .u32(account(best(1))?)
        .u32(account(best(3))?)
        .u32(mvp)
        .u32(0)
        .u32(mvp)
        .u32(0);
    writer.pstr(&arena.uid)?;
    Ok(Out::new(1708, writer.finish()))
}
