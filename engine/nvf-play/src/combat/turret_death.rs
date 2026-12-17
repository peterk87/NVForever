//! A dead turret blows up and is removed (docs/spec-notes/turret-death.md, #8149): the game
//! asks at the death (`CombatRequest::BlowUp`, `fnv_game::turret_death`); here its
//! explosion goes off and its debris flies from the middle of its body, then it is removed
//! (`Game::remove_blown_up`), so no ragdoll is built and no corpse is left. The explosion
//! and debris are its body part data's explodable torso's, else the robots'
//! (`fnv_combat::dismember::death_blast`).
//!
//! Log: `turret death: <name> <id> blew up: explosion <id>, <n> pieces of debris <id> (from
//! its body part data | the robot kind); removed`.

use super::*;
use crate::hitvol::ActorParts;
use crate::script::Runtime;
use fnv_combat::dismember::{death_blast, BlastSource};

/// Where a turret's explosion goes off: the middle of its drawn body parts (a ceiling
/// turret hangs below its reference's spot), else its reference's spot [design].
pub(super) fn blast_point(parts: &ActorParts, sim: &SimState, actor: FormId) -> Option<V3> {
    if let Some(p) = parts.by_ref.get(&actor.0).filter(|p| !p.segments.is_empty()) {
        let n = p.segments.len() as f32;
        let sum = p.segments.iter().fold([0.0f32; 3], |s, g| [s[0] + (g.a[0] + g.b[0]) * 0.5, s[1] + (g.a[1] + g.b[1]) * 0.5, s[2] + (g.a[2] + g.b[2]) * 0.5]);
        return Some([sum[0] / n, sum[1] / n, sum[2] / n]);
    }
    sim.world.peek(actor).map(|s| s.pos)
}

/// The body part data of `actor`: the drawn one, else its base creature's (CREA `PNAM`).
fn body_parts_of(c: &Combat, parts: &ActorParts, sim: &SimState, actor: FormId) -> Option<FormId> {
    parts.data_of(actor.0).or_else(|| sim.base_of(actor.0).and_then(|b| c.forms.creature_body_parts.get(&b).copied()))
}

/// `CombatRequest::BlowUp`: set off the turret's explosion, throw its debris, remove it.
/// Returns whether it was removed.
pub(super) fn blow_up(c: &mut Combat, parts: &ActorParts, sim: &mut SimState, rt: &mut Runtime, actor: FormId) -> bool {
    let name = sim.ref_name(Some(&rt.game), actor.0).map_or_else(|| actor.to_string(), |n| n.into_owned());
    if !rt.game.is_dead(actor) {
        info!("turret death: {name} {actor} is alive again: not blown up");
        return false;
    }
    let at = blast_point(parts, sim, actor);
    let data = body_parts_of(c, parts, sim, actor);
    let blast = death_blast(data.and_then(|d| c.forms.body_parts.get(&d)), &c.forms);
    let what = match (blast, at) {
        (Some(b), Some(at)) => {
            if let Some(x) = b.explosion {
                c.boom.push(QueuedBlast { id: x, at, cause: None, normal: None, source: Some(actor), emitter: None });
            }
            if let Some(d) = b.debris.filter(|_| b.count > 0) {
                c.debris.push(ObjectDebris { reference: actor, at, debris: d, count: b.count as i32, outlives: true });
            }
            let from = match b.from {
                BlastSource::BodyPart => "from its body part data",
                BlastSource::RobotKind => "the robot kind",
            };
            let id = |f: Option<FormId>| f.map_or_else(|| "none".to_string(), |f| f.to_string());
            format!("explosion {}, {} pieces of debris {} ({from})", id(b.explosion), b.count, id(b.debris))
        }
        (None, _) => "no explosion or debris in the load order".to_string(),
        (_, None) => "nowhere in the world to explode".to_string(),
    };
    let removed = with_world(rt, sim, |rt| rt.game.remove_blown_up(actor));
    info!("turret death: {name} {actor} blew up: {what}; {}", if removed { "removed" } else { "already gone" });
    removed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hitvol::{PartSegment, PosedParts};
    use crate::script::ScriptState;
    use fnv_combat::data::Limb;
    use fnv_sim::{SimConfig, World as SimWorld};

    /// A turret's blast goes off at the middle of its drawn body parts (a ceiling turret
    /// hangs below its reference's spot), not at the spot itself.
    #[test]
    fn the_blast_goes_off_at_the_middle_of_the_drawn_body() {
        let script = ScriptState::over_no_plugins();
        let (forms, refs) = {
            let game = &script.rt.as_ref().unwrap().game;
            (game.world.forms, game.world.placed)
        };
        let sim = SimState { forms, refs, world: SimWorld::new(forms, refs, SimConfig::default()) };
        let turret = FormId(0x1001);
        let mut parts = ActorParts::default();
        assert_eq!(blast_point(&parts, &sim, turret), None, "not drawn and not in the world");
        parts.by_ref.insert(
            turret.0,
            PosedParts {
                data: FormId(0x900),
                segments: vec![
                    PartSegment { part: 0, limb: Limb::Torso, a: [0.0, 0.0, 100.0], b: [0.0, 0.0, 60.0], radius: None },
                    PartSegment { part: 1, limb: Limb::Torso, a: [20.0, 0.0, 60.0], b: [20.0, 0.0, 20.0], radius: None },
                ],
                weapon: None,
            },
        );
        assert_eq!(blast_point(&parts, &sim, turret), Some([10.0, 0.0, 60.0]));
    }
}
