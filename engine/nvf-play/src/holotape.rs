//! Holotapes in the game (docs/spec-notes/holotapes.md): a Sound or Voice note picked in
//! the Pip-Boy's Notes list (DATA page, Misc tab) plays.
//!
//! - **One at a time.** Picking a note that plays ([`Holotape::picks`], from the DATA
//!   page's use of the row: a click, Enter, or the test aid's `key=use` / `note=`)
//!   starts it from its beginning and stops the one playing; picking the one playing
//!   pauses it, and again goes on [owner 2026-10-27: holotapes.md §3].
//! - **Its progress**: the seconds played and the whole length (the responses' lengths
//!   added up), for the Notes tab's meter ([`Holotape::progress`]); the clock stands
//!   while it is paused or held.
//! - **A Voice note** plays its line (`fnv_game::holotapes::tape`) in its speaker's voice:
//!   each response's file in turn (`fnv_voice::VoiceBank::file` with the speaker's base,
//!   the voice type's folder), one after another, at full volume and not placed, in the
//!   Voice category. It goes on while the Pip-Boy is put away [owner 2026-10-27] and is
//!   held by the pause menu. A response without a file is skipped (logged).
//! - **Off the main thread.** A response's file is read, checked and, up to
//!   [`UNPACK_SECONDS`], unpacked to samples on `IoTaskPool` ([`sound_of`]): the first one's
//!   as the note is picked, each later one's while the one before it plays, so it starts on
//!   time. The clock stands while a response waits for its file. `NVF_HOLOTAPE_AHEAD=0`
//!   reads each file on the main thread in the frame it starts, as before.
//! - **A Sound note** plays its sound once at the listener (`crate::sfx::PlaySound`); it
//!   cannot be stopped [hypothesis: no Sound note of the masters names a sound,
//!   holotapes.md §2].
//!
//! Log lines: `holotape: <note> plays <line> said by <speaker>, <n> responses`, then
//! `holotape: playing <path> (<seconds> s) response <k>/<n>` per response, `holotape:
//! paused <note>` / `holotape: <note> goes on` and `holotape: <note> is over`.
//!
//! A response stopped before its end (the tape stopped by a script, or another note
//! picked) fades out as every stopped sound does (`crate::audio_out::stop_sound`, #2217,
//! counted as a holotape stop in `sfx declicks: …`); the tape no longer holds it, so its
//! pause leaves it alone while the fade plays out.

use fnv_extender::traits::*;
use crate::audio_out::{stop_sound, Retiring, SoundCategory, StopReason};
use crate::script::ScriptState;
use crate::sfx::{PcmSound, PlaySound};
use crate::voice::{VoiceSettings, VoiceState};
use crate::PlaySet;
use bevy::audio::Volume;
use bevy::prelude::*;
use bevy::tasks::{futures::check_ready, IoTaskPool, Task, TaskPool};
use fnv_game::holotapes::Tape;
use fnv_sim::FormId;
use fnv_voice::VoiceBank;
use std::sync::{Arc, OnceLock};

/// `NVF_HOLOTAPE_AHEAD=0`: a response's file is read and opened on the main thread in the
/// frame it starts, as before (to time the two).
fn read_ahead() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("NVF_HOLOTAPE_AHEAD").map_or(true, |v| v.trim() != "0"))
}

/// A response up to this long is unpacked whole before it plays, seconds; a longer one plays
/// from its file's bytes, which the output unpacks as it goes [design: 1.9 MB of samples for
/// the voice files' format, mono at 24,000 Hz, docs/spec-notes/voice.md §4].
const UNPACK_SECONDS: f64 = 20.0;

/// A response's sound, read and checked: its samples, or a long one's file.
enum Sound {
    Samples(PcmSound),
    File(AudioSource),
}

/// Read, check and, when it is not too long, unpack the file at `path`; `None` when it cannot
/// be played (it is then silent for its length). Runs on `IoTaskPool`.
fn sound_of(bank: &VoiceBank, path: &str) -> Option<Sound> {
    let bytes = bank.read(path).and_then(|b| crate::sfx::checked(path, b))?;
    if bank.seconds(path).is_some_and(|s| s <= UNPACK_SECONDS) {
        // One that does not unpack whole plays from its bytes, as a long one does.
        if let Ok(samples) = nvf_assets::guard::guarded(|| PcmSound::from_encoded(bytes.clone())) {
            return Some(Sound::Samples(samples));
        }
    }
    Some(Sound::File(AudioSource { bytes: bytes.into() }))
}

/// Have the response at `path` read on `IoTaskPool`.
fn ask(bank: &Arc<VoiceBank>, path: &str) -> Task<Option<Sound>> {
    let (bank, path) = (bank.clone(), path.to_string());
    IoTaskPool::get_or_init(TaskPool::default).spawn(async move { sound_of(&bank, &path) })
}

/// The holotape that plays, and the picks waiting to be taken.
#[derive(Resource, Default)]
pub struct Holotape {
    /// Notes picked in the Notes list (Sound and Voice notes), taken next frame.
    pub picks: Vec<FormId>,
    /// The note playing (also while paused).
    pub playing: Option<FormId>,
    /// Paused by the player (picked again while it plays).
    pub paused: bool,
    /// Seconds played of the note, and its whole length.
    elapsed: f64,
    total: f64,
    /// The responses still to play, the next one last: path and seconds.
    queue: Vec<(String, f64)>,
    /// The next one's sound, being read; `None` before it was asked for.
    coming: Option<Task<Option<Sound>>>,
    count: usize,
    entity: Option<Entity>,
    ends_at: f64,
    held: bool,
    /// The next response is due and its file is still being read: the clock stands.
    waiting: bool,
    /// Responses started so far.
    pub started: u64,
    /// True while `playing` refers to a Code Mods 0.2 audio note.
    codemod_playing: bool,
    /// The result scripts of Voice notes' lines due (note, 0 begin / 1 end), run by
    /// [`run_scripts`] with the world at hand.
    scripts: Vec<(FormId, usize)>,
}

/// Marks a holotape's audio entity.
#[derive(Component)]
pub struct HolotapeSound;

impl Holotape {
    fn stop(&mut self, commands: &mut Commands) {
        if let Some(e) = self.entity.take() {
            // Faded out, not cut (#2217); gone at once if it has made no sound yet.
            stop_sound(commands, e, StopReason::Holotape);
        }
        self.playing = None;
        self.codemod_playing = false;
        self.queue.clear();
        self.coming = None;
        self.held = false;
        self.waiting = false;
        self.paused = false;
        (self.elapsed, self.total) = (0.0, 0.0);
    }

    /// The note playing (or paused): its seconds still to play and the share played.
    pub fn progress(&self) -> Option<(FormId, f64, f32)> {
        let note = self.playing?;
        let share = if self.total > 0.0 { (self.elapsed / self.total).clamp(0.0, 1.0) as f32 } else { 0.0 };
        Some((note, (self.total - self.elapsed).max(0.0), share))
    }
}

fn is_codemod_note(form: u32) -> bool {
    (crate::codemod_hooks::consts::CODEMOD_NOTE_FORM_BASE..crate::codemod_hooks::consts::CODEMOD_NOTE_FORM_END).contains(&form)
}

fn wav_duration_secs(bytes: &[u8]) -> Option<f64> {
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return None;
    }
    let mut offset = 12usize;
    let mut byte_rate: Option<u32> = None;
    let mut data_size: Option<u32> = None;
    while offset + 8 <= bytes.len() {
        let id = &bytes[offset..offset + 4];
        let size = u32::from_le_bytes(bytes[offset + 4..offset + 8].try_into().ok()?);
        let payload_start = offset + 8;
        let payload_end = payload_start.saturating_add(size as usize).min(bytes.len());
        if id == b"fmt " && payload_end >= payload_start + 12 {
            byte_rate = Some(u32::from_le_bytes(bytes[payload_start + 8..payload_start + 12].try_into().ok()?));
        } else if id == b"data" {
            data_size = Some(size);
        }
        if byte_rate.is_some() && data_size.is_some() {
            break;
        }
        offset = payload_start.saturating_add((size as usize).saturating_add(size as usize & 1));
    }
    let rate = byte_rate.filter(|&r| r > 0)? as f64;
    let size = data_size? as f64;
    Some((size / rate).clamp(0.1, 3600.0))
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn play(
    mut commands: Commands,
    time: Res<Time<Real>>,
    settings: Res<VoiceSettings>,
    voice: Res<VoiceState>,
    mut tape_state: ResMut<Holotape>,
    mut script: ResMut<ScriptState>,
    paused: Res<crate::pause::Paused>,
    (mut sounds, mut unpacked): (Option<ResMut<Assets<AudioSource>>>, Option<ResMut<Assets<PcmSound>>>),
    sinks: Query<&AudioSink, (With<HolotapeSound>, Without<Retiring>)>,
    mut effects: MessageWriter<PlaySound>,
    world_hooks: Option<Res<crate::codemod_hooks::CodemodWorldHooks>>,
) {
    let st = &mut *tape_state;
    // If a codemod note was retired or unloaded while playing, stop its sound immediately.
    if st.codemod_playing {
        let still_live = st
            .playing
            .is_some_and(|n| world_hooks.as_deref().and_then(|b| b.0.note_by_form(n.0)).is_some());
        if !still_live {
            info!("holotape: stopping retired codemod audio note");
            st.stop(&mut commands);
        }
    }
    let Some(rt) = script.rt.as_mut() else { return };
    // PlayHolotape and StopHolotape (`fnv_extender::nvse_jg9`): a note is played as one
    // picked, but picking the one playing goes on with it rather than pausing it; a stop
    // ends the tape as its end does, without its end script [hypothesis: the page says
    // only that it stops].
    for r in rt.game.take_holotape_requests() {
        match r {
            fnv_extender::nvse_jg9::HolotapeRequest::Play(note) if st.playing == Some(note) => {
                if st.paused {
                    st.paused = false;
                    info!("holotape: a script goes on with {}", rt.game.data.name(note));
                }
            }
            fnv_extender::nvse_jg9::HolotapeRequest::Play(note) => {
                info!("holotape: a script plays {}", rt.game.data.name(note));
                st.picks.push(note);
            }
            fnv_extender::nvse_jg9::HolotapeRequest::Stop => {
                st.picks.clear();
                if let Some(note) = st.playing {
                    info!("holotape: a script stops {}", rt.game.data.name(note));
                    st.stop(&mut commands);
                }
            }
        }
    }
    let g = &rt.game;
    let now = time.elapsed_secs_f64();
    let picks = std::mem::take(&mut st.picks);
    for (i, note) in picks.iter().enumerate() {
        if st.playing == Some(*note) {
            st.paused = !st.paused;
            if st.paused {
                info!("holotape: paused {}", g.data.name(*note));
            } else {
                info!("holotape: {} goes on", g.data.name(*note));
            }
            continue;
        }
        if is_codemod_note(note.0) {
            let Some(cm_note) = world_hooks.as_deref().and_then(|b| b.0.note_by_form(note.0)) else {
                info!("holotape: codemod note {} is no longer registered", FormId(note.0));
                continue;
            };
            let Some(audio_path) = cm_note.audio_asset.as_deref() else {
                info!("holotape: codemod note {} has no audio asset", cm_note.title);
                continue;
            };
            let raw = match world_hooks
                .as_deref()
                .ok_or_else(|| "CodemodWorldHooks unavailable".to_string())
                .and_then(|b| b.0.read_mod_asset(&cm_note.owner_mod_id, audio_path, &[".wav", ".ogg"], 16 * 1024 * 1024))
            {
                Ok(b) => b,
                Err(e) => {
                    warn!("holotape: failed to load codemod audio {} for {}: {e}", audio_path, cm_note.title);
                    continue;
                }
            };
            let Some(bytes) = crate::sfx::checked(audio_path, raw) else {
                warn!("holotape: codemod audio {} failed audio validation", audio_path);
                continue;
            };
            let seconds = wav_duration_secs(&bytes).unwrap_or(5.0);
            st.stop(&mut commands);
            st.entity = match (settings.play, sounds.as_mut()) {
                (true, Some(assets)) => {
                    let source = AudioSource { bytes: bytes.into() };
                    let playback = PlaybackSettings::DESPAWN.with_volume(Volume::Linear(settings.volume.max(0.0)));
                    Some(commands.spawn((AudioPlayer::new(assets.add(source)), playback, HolotapeSound, SoundCategory::Voice)).id())
                }
                _ => None,
            };
            st.playing = Some(*note);
            st.codemod_playing = true;
            st.total = seconds;
            st.elapsed = 0.0;
            st.ends_at = now + seconds;
            st.started += 1;
            info!("holotape: codemod note {} plays {} ({seconds:.2} s)", cm_note.title, audio_path);
            continue;
        }
        match g.note_tape(*note) {
            Some(Tape::Sound(sound)) => {
                if st.playing.is_some() {
                    st.stop(&mut commands);
                }
                effects.write(PlaySound { sound, at: None });
                info!("holotape: {} plays its sound {}", g.data.name(*note), g.data.name(sound));
            }
            Some(Tape::Voice { speaker, info }) => {
                // The voice index is built on its own thread at the start: the pick waits.
                let Some(bank) = voice.bank.as_ref() else {
                    st.picks.extend_from_slice(&picks[i..]);
                    break;
                };
                st.stop(&mut commands);
                let n = g.data.infos.get(&info).map_or(0, |d| d.responses.len());
                st.queue = (0..n)
                    .filter_map(|k| match bank.recording_file(info.0, k, speaker.0) {
                        Some(path) => {
                            // Without a length from the file (a broken header): the text's fitted length.
                            let seconds = bank.seconds(&path).unwrap_or_else(|| g.response_seconds_as(Some(speaker), info, k));
                            Some((path, seconds))
                        }
                        None => {
                            info!("holotape: no file for {} line {} response {}", g.data.name(speaker), g.data.name(info), k + 1);
                            None
                        }
                    })
                    .collect();
                st.queue.reverse();
                st.count = st.queue.len();
                st.total = st.queue.iter().map(|q| q.1).sum();
                st.playing = Some(*note);
                st.ends_at = now;
                st.scripts.push((*note, 0));
                info!("holotape: {} plays {} said by {}, {} responses", g.data.name(*note), g.data.name(info), g.data.name(speaker), n);
            }
            None => info!("holotape: {} has nothing to play", g.data.name(*note)),
        }
    }
    let Some(note) = st.playing else { return };
    // The pause menu or the player holds it: the sound's end moves on by the time held.
    let hold = paused.0 || st.paused;
    if hold {
        st.ends_at += time.delta_secs_f64();
    } else if !st.waiting {
        st.elapsed = (st.elapsed + time.delta_secs_f64()).min(st.total);
    }
    if hold != st.held {
        st.held = hold;
        if let Some(sink) = st.entity.and_then(|e| sinks.get(e).ok()) {
            if st.held {
                sink.pause();
            } else {
                sink.play();
            }
        }
    }
    if st.held || now < st.ends_at {
        return;
    }
    st.entity = None;
    let bank = voice.bank.as_ref();
    let mut sound = None;
    if let (Some((next, _)), Some(bank), true) = (st.queue.last(), bank, settings.play) {
        if read_ahead() {
            let Some(read) = check_ready(st.coming.get_or_insert_with(|| ask(bank, next))) else {
                st.waiting = true;
                return;
            };
            sound = read;
        } else {
            sound = bank.read(next).and_then(|b| crate::sfx::checked(next, b)).map(|bytes| Sound::File(AudioSource { bytes: bytes.into() }));
        }
    }
    (st.coming, st.waiting) = (None, false);
    let Some((path, seconds)) = st.queue.pop() else {
        let was_codemod = st.codemod_playing;
        st.stop(&mut commands);
        if !was_codemod {
            st.scripts.push((note, 1));
        }
        info!("holotape: {} is over", g.data.name(note));
        return;
    };
    let k = st.count - st.queue.len();
    // The one after it is read while this one plays.
    if let (Some((after, _)), Some(bank), true) = (st.queue.last(), bank, settings.play && read_ahead()) {
        st.coming = Some(ask(bank, after));
    }
    let playback = PlaybackSettings::DESPAWN.with_volume(Volume::Linear(settings.volume.max(0.0)));
    st.entity = match (sound, sounds.as_mut(), unpacked.as_mut()) {
        (Some(Sound::File(source)), Some(assets), _) => Some(commands.spawn((AudioPlayer::new(assets.add(source)), playback, HolotapeSound, SoundCategory::Voice)).id()),
        (Some(Sound::Samples(samples)), _, Some(assets)) => {
            Some(commands.spawn((AudioPlayer::<PcmSound>(assets.add(samples)), playback, HolotapeSound, SoundCategory::Voice)).id())
        }
        _ => None,
    };
    st.started += 1;
    st.ends_at = now + seconds;
    let silent = if st.entity.is_none() { " [silent: voice playback is off]" } else { "" };
    info!("holotape: playing {path} ({seconds:.2} s) response {k}/{}{silent}", st.count);
}

/// A Voice note's line runs its begin script as the tape starts and its end script as it
/// plays out (`Game::holotape_script`, docs/spec-notes/holotapes.md: Dead Money's Dog
/// command tape is its quest's only way on) [hypothesis: a tape stopped before its end
/// runs no end script].
fn run_scripts(mut tape_state: ResMut<Holotape>, mut script: ResMut<ScriptState>, mut sim: ResMut<crate::sim::SimState>) {
    if tape_state.scripts.is_empty() {
        return;
    }
    let Some(rt) = script.rt.as_mut() else { return };
    for (note, which) in std::mem::take(&mut tape_state.scripts) {
        let info = crate::script::with_world(rt, &mut sim, |rt| rt.game.holotape_script(note, which));
        if let Some(info) = info {
            info!("holotape: {} ran the {} script of {}", rt.game.data.name(note), ["begin", "end"][which], rt.game.data.name(info));
        }
    }
}

pub struct HolotapePlugin;

impl Plugin for HolotapePlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Holotape>().add_systems(Update, (play, run_scripts).chain().in_set(PlaySet::Ui));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    const NOTE: FormId = FormId(0x0100_0001);

    /// `frames` frames of a wave, mono at 22,050 Hz.
    fn wav(frames: usize) -> Vec<u8> {
        let mut w = Vec::with_capacity(44 + 2 * frames);
        w.extend(b"RIFF");
        w.extend((36 + 2 * frames as u32).to_le_bytes());
        w.extend(b"WAVEfmt ");
        w.extend(16u32.to_le_bytes());
        w.extend([1u16, 1].map(u16::to_le_bytes).concat());
        w.extend([22_050u32, 44_100].map(u32::to_le_bytes).concat());
        w.extend([2u16, 16].map(u16::to_le_bytes).concat());
        w.extend(b"data");
        w.extend((2 * frames as u32).to_le_bytes());
        w.extend((0..frames).flat_map(|i| (((i as f32 * 0.07).sin() * 20_000.0) as i16).to_le_bytes()));
        w
    }

    /// A bank over the files `a.wav` (1 s), `b.wav` (0.5 s) and `long.wav` (21 s).
    fn bank(dir: &std::path::Path) -> Arc<VoiceBank> {
        let voice = dir.join("sound").join("voice");
        std::fs::create_dir_all(&voice).unwrap();
        for (name, frames) in [("a.wav", 22_050), ("b.wav", 11_025), ("long.wav", 21 * 22_050)] {
            std::fs::write(voice.join(name), wav(frames)).unwrap();
        }
        Arc::new(VoiceBank::new(fnv_voice::VoiceIndex::default(), Arc::new(fnv_vfs::Vfs::open(dir, &[]).unwrap())))
    }

    fn at(name: &str) -> String {
        format!("sound\\voice\\{name}")
    }

    fn step(app: &mut App, seconds: f64) {
        app.world_mut().resource_mut::<Time<Real>>().advance_by(Duration::from_secs_f64(seconds));
        app.update();
    }

    fn tape(app: &App) -> &Holotape {
        app.world().resource::<Holotape>()
    }

    /// The holotape's sounds so far: how many are samples, how many a file's bytes.
    fn sounds(app: &mut App) -> (usize, usize) {
        let world = app.world_mut();
        let samples = world.query_filtered::<(), (With<HolotapeSound>, With<AudioPlayer<PcmSound>>)>().iter(world).count();
        let files = world.query_filtered::<(), (With<HolotapeSound>, With<AudioPlayer<AudioSource>>)>().iter(world).count();
        (samples, files)
    }

    /// Frames in which no time passes, until `done`.
    fn until(app: &mut App, what: &str, done: impl Fn(&App) -> bool) {
        for _ in 0..5_000 {
            if done(app) {
                return;
            }
            std::thread::sleep(Duration::from_millis(2));
            step(app, 0.0);
        }
        panic!("never {what}");
    }

    /// A note's two responses: the first waits for its file with the clock standing, the
    /// second is read while the first plays and starts in the frame the first is over.
    #[test]
    fn a_response_is_read_while_the_one_before_it_plays() {
        let dir = tempfile::tempdir().unwrap();
        let bank = bank(dir.path());
        let mut app = App::new();
        app.init_resource::<Time<Real>>()
            .init_resource::<Holotape>()
            .init_resource::<VoiceSettings>()
            .init_resource::<VoiceState>()
            .insert_resource(crate::pause::Paused(false))
            .insert_resource(ScriptState::over_no_plugins())
            .insert_resource(Assets::<AudioSource>::default())
            .insert_resource(Assets::<PcmSound>::default())
            .add_message::<PlaySound>()
            .add_systems(Update, play);
        app.world_mut().resource_mut::<VoiceState>().bank = Some(bank.clone());
        {
            let mut tape = app.world_mut().resource_mut::<Holotape>();
            let response = |name: &str| (at(name), bank.seconds(&at(name)).unwrap());
            tape.queue = vec![response("b.wav"), response("a.wav")];
            tape.count = 2;
            tape.total = 1.5;
            tape.playing = Some(NOTE);
        }
        step(&mut app, 0.0);
        until(&mut app, "started", |a| tape(a).started == 1);
        assert_eq!(sounds(&mut app), (1, 0), "a short file is unpacked");
        assert!(tape(&app).coming.is_some(), "the next is asked for as the first starts");
        until(&mut app, "read", |a| tape(a).coming.as_ref().is_some_and(Task::is_finished));
        step(&mut app, 0.75);
        assert_eq!(tape(&app).started, 1, "not before its turn");
        step(&mut app, 0.5);
        assert_eq!((tape(&app).started, tape(&app).waiting), (2, false), "in the frame the first is over");
        assert_eq!(sounds(&mut app), (2, 0));
        assert!((tape(&app).elapsed - 1.25).abs() < 1e-6);
        step(&mut app, 1.0);
        assert_eq!(tape(&app).playing, None, "the note is over");
        assert_eq!(tape(&app).scripts, [(NOTE, 1)], "and its end script due");
    }

    /// While a file is still being read, the note's clock stands.
    #[test]
    fn the_clock_stands_while_a_file_is_read() {
        let mut app = App::new();
        app.init_resource::<Time<Real>>()
            .init_resource::<Holotape>()
            .init_resource::<VoiceSettings>()
            .init_resource::<VoiceState>()
            .insert_resource(crate::pause::Paused(false))
            .insert_resource(ScriptState::over_no_plugins())
            .add_message::<PlaySound>()
            .add_systems(Update, play);
        let dir = tempfile::tempdir().unwrap();
        app.world_mut().resource_mut::<VoiceState>().bank = Some(bank(dir.path()));
        {
            let mut tape = app.world_mut().resource_mut::<Holotape>();
            // A read that never ends.
            tape.coming = Some(IoTaskPool::get_or_init(TaskPool::default).spawn(std::future::pending()));
            tape.queue = vec![(at("a.wav"), 1.0)];
            tape.count = 1;
            tape.total = 1.0;
            tape.playing = Some(NOTE);
        }
        step(&mut app, 0.0);
        for _ in 0..4 {
            step(&mut app, 0.5);
        }
        let t = tape(&app);
        assert_eq!((t.started, t.elapsed, t.waiting), (0, 0.0, true));
        assert_eq!(t.progress().map(|(note, ..)| note), Some(NOTE), "it still counts as playing");
    }

    /// A short file is handed over as the samples its decoder gives, a long one as its bytes,
    /// one that is not there as nothing.
    #[test]
    fn a_short_response_is_unpacked_and_a_long_one_is_not() {
        use bevy::audio::Decodable as _;
        let dir = tempfile::tempdir().unwrap();
        let bank = bank(dir.path());
        let Some(Sound::Samples(samples)) = sound_of(&bank, &at("a.wav")) else { panic!("a short file is unpacked") };
        let file = AudioSource { bytes: wav(22_050).into() };
        assert!(samples.decoder().map(f32::to_bits).eq(file.decoder().map(f32::to_bits)));
        let Some(Sound::File(long)) = sound_of(&bank, &at("long.wav")) else { panic!("a long file keeps its bytes") };
        assert_eq!(long.bytes[..], wav(21 * 22_050)[..]);
        assert!(sound_of(&bank, &at("none.wav")).is_none());
    }
}
