//! Magic effects' sounds (docs/spec-notes/audio.md §15.2) [documented: xEdit MGEF DATA
//! "Effect Sound", "Hit Sound"].
//!
//! - **Hit Sound** [hypothesis]: an effect starting on an actor plays it once at the
//!   actor (at the listener for the player); one with the Loop flag goes round at the
//!   actor instead, while the effect lasts.
//! - **Effect Sound** [hypothesis: by the name; none in FalloutNV.esm]: goes round at the
//!   actor while the effect lasts.
//! - The effects already running when the game is first seen are taken as started
//!   before: their hit sounds are not played [design].
//! - Most effects are a perk's, an armour's or a creature's own and name no sound. They
//!   are looked up when the list of effects changes; in the frames between, only the ones
//!   that name a sound are looked at [design; `NVF_EFFECT_SOUNDS_CHANGED=0`: all of them
//!   in every frame, for comparison].
//!
//! An `effect sounds summary` line at the end.

use crate::player::Player;
use crate::script::ScriptState;
use crate::sfx::{ActorSound, PlaySound, Sfx, SoundSource};
use crate::sim::SimState;
use crate::PlaySet;
use bevy::prelude::*;
use fnv_game::game::ActiveEffect;
use fnv_sim::FormId;
use std::collections::HashSet;

/// The [`SoundSource::key`] kinds of an effect's looping hit sound and its effect sound.
const HIT_LOOP_KIND: u8 = 8;
const EFFECT_LOOP_KIND: u8 = 9;

#[derive(Resource, Default)]
struct EffectSounds {
    /// A replacement game brings its own effects, already running.
    owner: Option<(u64, u64)>,
    /// The effects seen so far, by their id; `None` before the first look.
    seen: Option<HashSet<u32>>,
    /// The effects at the last look at all of them, in their order (id, base effect), and
    /// which of them name a sound (by their place in that order).
    listed: Vec<(u32, FormId)>,
    sounding: Vec<usize>,
    /// One of them was on somebody with no place, so it does not count as seen: all are
    /// looked at again until it has one.
    unplaced: bool,
    /// Look at all of them in every frame (tests; `NVF_EFFECT_SOUNDS_CHANGED=0` in play).
    all: bool,
    /// How often all of them were looked at.
    looks: u32,
    hits: u32,
    hit_loops: HashSet<u32>,
    effect_loops: HashSet<u32>,
}

/// `NVF_EFFECT_SOUNDS_CHANGED=0`: every effect is looked at in every frame, as before.
fn when_changed_only() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("NVF_EFFECT_SOUNDS_CHANGED").map_or(true, |v| v.trim() != "0"))
}

/// Whether `effects` are those of the last look. A base effect's sounds never change, so
/// neither does which of them name one.
fn as_listed(listed: &[(u32, FormId)], effects: &[ActiveEffect]) -> bool {
    listed.len() == effects.len() && listed.iter().zip(effects).all(|(l, e)| *l == (e.id, e.effect))
}

fn play(
    mut st: ResMut<EffectSounds>,
    script: Option<Res<ScriptState>>,
    sim: Res<SimState>,
    player: Option<Res<Player>>,
    sfx: Option<Res<Sfx>>,
    (mut sounds, mut on_actors, mut loops): (MessageWriter<PlaySound>, MessageWriter<ActorSound>, MessageWriter<SoundSource>),
) {
    let (Some(rt), Some(sfx)) = (script.as_deref().and_then(|s| s.rt.as_ref()), sfx) else { return };
    let game = &rt.game;
    let st = &mut *st;
    let owner = (rt.runtime_id, rt.session_epoch());
    if st.owner != Some(owner) {
        st.owner = Some(owner);
        st.seen = None;
    }
    let first = st.seen.is_none();
    let all = first || st.unplaced || st.all || !when_changed_only() || !as_listed(&st.listed, &game.effects);
    let seen = st.seen.get_or_insert_with(HashSet::new);
    if all {
        st.listed.clear();
        st.listed.extend(game.effects.iter().map(|e| (e.id, e.effect)));
        st.sounding.clear();
        st.unplaced = false;
        st.looks += 1;
    }
    let looked_at = if all { game.effects.len() } else { st.sounding.len() };
    for n in 0..looked_at {
        let i = if all { n } else { st.sounding[n] };
        let e = &game.effects[i];
        let Some(m) = game.data.magic_effects.get(&e.effect) else { continue };
        if all && (m.hit_sound.is_some() || m.effect_sound.is_some()) {
            st.sounding.push(i);
        }
        let at = if e.target == FormId::PLAYER_REF {
            player.as_deref().map(Player::eye)
        } else {
            sim.world.peek(e.target).map(|s| s.pos).or_else(|| sim.refs.get(e.target).map(|p| p.pos))
        };
        let Some(at) = at else {
            st.unplaced |= all;
            continue;
        };
        // Those of an unchanged list were all seen at the last look.
        let started = all && seen.insert(e.id) && !first;
        if let Some(hit) = m.hit_sound {
            if sfx.forms.sounds.get(&hit).is_some_and(|s| s.has("Loop")) {
                st.hit_loops.insert(e.id);
                loops.write(SoundSource { key: SoundSource::key(HIT_LOOP_KIND, e.id), sound: hit, at, looping: false });
            } else if started {
                st.hits += 1;
                debug!("effect sounds: {} on {}: hit sound {hit}", e.effect, e.target);
                if e.target == FormId::PLAYER_REF {
                    sounds.write(PlaySound { sound: hit, at: None });
                } else {
                    on_actors.write(ActorSound { sound: hit, at });
                }
            }
        }
        if let Some(sound) = m.effect_sound {
            st.effect_loops.insert(e.id);
            loops.write(SoundSource { key: SoundSource::key(EFFECT_LOOP_KIND, e.id), sound, at, looping: true });
        }
    }
    if all {
        let now: HashSet<u32> = st.listed.iter().map(|l| l.0).collect();
        seen.retain(|id| now.contains(id));
    }
}

fn report(mut exit: MessageReader<AppExit>, st: Res<EffectSounds>) {
    if exit.read().last().is_some() {
        info!("effect sounds summary: {} hit sounds played; {} effects with a looping hit sound, {} with an effect sound", st.hits, st.hit_loops.len(), st.effect_loops.len());
    }
}

pub struct EffectSoundsPlugin;

impl Plugin for EffectSoundsPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<EffectSounds>().add_systems(Update, play.in_set(PlaySet::Sync)).add_systems(Last, report);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sim::test_world::{item_base, placed, sim};
    use bevy::ecs::message::Messages;
    use fnv_combat::fx::{FxForms, Sound};
    use fnv_game::data::MagicEffectDef;

    const BASE: u32 = 0x100;
    const NEAR: FormId = FormId(0x301);
    const FAR: FormId = FormId(0x302);
    /// Nobody is there.
    const NOWHERE: FormId = FormId(0x3FF);
    /// Base effects: without a sound, with a hit sound, with one that loops, with an
    /// effect sound.
    const QUIET: FormId = FormId(0x401);
    const HIT: FormId = FormId(0x402);
    const HIT_LOOP: FormId = FormId(0x403);
    const HUM: FormId = FormId(0x404);
    const THUD: FormId = FormId(0x501);
    const ROUND: FormId = FormId(0x502);
    const BUZZ: FormId = FormId(0x503);

    fn app(all: bool) -> App {
        let script = ScriptState::over_plugins_with(&[], |data| {
            data.magic_effects.insert(QUIET, MagicEffectDef::default());
            data.magic_effects.insert(HIT, MagicEffectDef { hit_sound: Some(THUD), ..default() });
            data.magic_effects.insert(HIT_LOOP, MagicEffectDef { hit_sound: Some(ROUND), ..default() });
            data.magic_effects.insert(HUM, MagicEffectDef { effect_sound: Some(BUZZ), ..default() });
        });
        let mut forms = FxForms::default();
        for (id, flags) in [(THUD, vec![]), (ROUND, vec!["Loop".to_string()]), (BUZZ, vec![])] {
            forms.sounds.insert(id, Sound { flags, ..Sound::default() });
        }
        let mut app = App::new();
        app.insert_resource(script)
            .insert_resource(sim(vec![item_base(BASE)], vec![placed(NEAR.0, BASE), placed(FAR.0, BASE)]))
            .insert_resource(Sfx::new(forms))
            .insert_resource(EffectSounds { all, ..default() })
            .add_message::<PlaySound>()
            .add_message::<ActorSound>()
            .add_message::<SoundSource>()
            .add_systems(Update, play);
        app
    }

    /// The active effects, to change them.
    fn running(app: &mut App) -> &mut Vec<ActiveEffect> {
        &mut app.world_mut().resource_mut::<ScriptState>().into_inner().rt.as_mut().unwrap().game.effects
    }

    fn start(app: &mut App, id: u32, effect: FormId, target: FormId) {
        running(app).push(ActiveEffect {
            id,
            target,
            source: FormId(0x600),
            effect,
            index: 0,
            magnitude: 1,
            duration: 10.0,
            elapsed: 0.0,
            permanent: false,
            caster: None,
            script: None,
            change: None,
            usage: 0.0,
            worn: None,
            inactive: false,
            scripted: false,
            flags: 0,
            aid_state: Default::default(),
        });
    }

    /// The hit sounds of a frame, and the keys of what goes round.
    type Heard = (Vec<FormId>, Vec<u64>);

    fn hear(app: &mut App) -> Heard {
        app.update();
        let world = app.world_mut();
        let hits = world.resource_mut::<Messages<ActorSound>>().drain().map(|m| m.sound).collect();
        let round = world.resource_mut::<Messages<SoundSource>>().drain().map(|m| m.key).collect();
        (hits, round)
    }

    /// The same effects started, ended and moved, all looked at in every frame or only
    /// when the list changed: what each frame sounds, and how often all were looked at.
    fn run(all: bool) -> (Vec<Heard>, u32) {
        let mut app = app(all);
        let mut heard = Vec::new();
        // Running already when the game is first seen.
        start(&mut app, 1, HIT, NEAR);
        start(&mut app, 2, QUIET, NEAR);
        heard.push(hear(&mut app));
        start(&mut app, 3, HIT, FAR);
        start(&mut app, 4, HIT_LOOP, NEAR);
        start(&mut app, 5, QUIET, FAR);
        start(&mut app, 6, HUM, FAR);
        for _ in 0..4 {
            heard.push(hear(&mut app));
        }
        // One ends, another takes its place.
        running(&mut app).retain(|e| e.id != 4);
        start(&mut app, 7, HIT_LOOP, FAR);
        for _ in 0..4 {
            heard.push(hear(&mut app));
        }
        // On somebody who comes a frame later: it starts then.
        start(&mut app, 8, HIT, NOWHERE);
        heard.push(hear(&mut app));
        running(&mut app).last_mut().unwrap().target = NEAR;
        for _ in 0..4 {
            heard.push(hear(&mut app));
        }
        (heard, app.world().resource::<EffectSounds>().looks)
    }

    #[test]
    fn a_restored_effect_does_not_play_its_hit_again() {
        let mut app = app(false);
        assert!(hear(&mut app).0.is_empty());
        app.world_mut().resource_mut::<ScriptState>().rt.as_mut().unwrap().session_epoch += 1;
        start(&mut app, 1, HIT, NEAR);
        start(&mut app, 2, HUM, NEAR);
        assert_eq!(hear(&mut app), (vec![], vec![SoundSource::key(EFFECT_LOOP_KIND, 2)]));
        start(&mut app, 3, HIT, NEAR);
        assert_eq!(hear(&mut app).0, vec![THUD]);
    }

    #[test]
    fn effects_are_looked_up_when_their_list_changes_and_sound_the_same() {
        let (heard, looks) = run(false);
        let (every, every_look) = run(true);
        assert_eq!(heard, every);
        let round = |kind, id| SoundSource::key(kind, id);
        assert_eq!(heard[0], (vec![], vec![]), "the hit sound of one that ran before is not played");
        assert_eq!(heard[1], (vec![THUD], vec![round(HIT_LOOP_KIND, 4), round(EFFECT_LOOP_KIND, 6)]));
        assert_eq!(heard[4], (vec![], vec![round(HIT_LOOP_KIND, 4), round(EFFECT_LOOP_KIND, 6)]), "once; what goes round goes on");
        assert_eq!(heard[8].1, vec![round(EFFECT_LOOP_KIND, 6), round(HIT_LOOP_KIND, 7)]);
        assert_eq!((heard[9].0.len(), heard[10].0.len(), heard[11].0.len()), (0, 1, 0));
        // At the first frame, at each of the three changes, and once more for the one
        // without a place.
        assert_eq!((looks, every_look), (5, heard.len() as u32));
    }
}
