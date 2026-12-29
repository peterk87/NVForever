//! Radios play their station (docs/spec-notes/radio.md): receivers in the world, actors
//! made radios by SetNPCRadio, and the Pip-Boy radio.
//!
//! - **Receivers** are placed activators whose base names a radio station
//!   (`fnv_world::radio`). One plays while it is switched on (`fnv_game::radio`: a default
//!   activation switches it, the "StartOn" scripts activate their radio once on load),
//!   is enabled and is not destroyed (SetDestroyed: Goodsprings' broken radio). A
//!   receiver whose base has neither a script nor a name (the Tops performers'
//!   `marker_audio.nif` speakers, one Gomorrah speaker) starts switched on [hypothesis:
//!   nothing could switch them on otherwise; the player cannot activate an unnamed
//!   activator].
//! - **Actors made radios** (SetNPCRadio: Lily's recording, EDE) play like a receiver
//!   at the actor's position, heard by the station's radio template. The filter the game
//!   puts on lines the actor is not the speaker of is not built.
//! - **The Pip-Boy radio** (`fnv_game::radio::PipBoyRadio`, scripts' PipBoyRadio and
//!   PipBoyRadioOff) plays its station at the listener, with no falloff and the song's
//!   own (stereo) file, not the `_mono` copy [documented: GECK wiki Creating Radio
//!   Stations: the mono file "will be what is played out of speakers and radios"]. It
//!   receives the stations whose base is a radio station without the Non-Pipboy flag,
//!   whose placed reference is enabled and in range ([`fnv_world::radio::reception`]),
//!   any one of them when it has several (`clearest`, #9937);
//!   a script may tune it to any enabled station in range [documented: GECK wiki
//!   PipBoyRadio: a disabled or out-of-range station "cannot be selected"; observed:
//!   Repcon's launch script tunes the Pip-Boy to its Non-Pipboy station]. There is no
//!   Pip-Boy screen yet: `]` tunes to the next station received (off → first → … → last
//!   → off) and `[` to the previous, unless a script has turned the Pip-Boy off
//!   (DisablePlayerControls) [design]. Turned on without a station it takes the first
//!   one received [design]. Out of range it falls silent until the station is received
//!   again [design]. In a Radius station's static band the station fades into the
//!   `UIRadioStaticLP` loop [hypothesis: the static sound by its name; GECK wiki
//!   Reference: "plays static over this percentage of the radius"].
//! - **The station's programme** is dialogue: its placed reference says the lines of its
//!   radio quests one after another (`Game::radio_next`, begin and end result scripts
//!   run, so the quests' "last played" variables rotate the songs) while it broadcasts
//!   (SetBroadcastState, else the Continuous Broadcast flag). One programme per station,
//!   shared by everything playing it: what starts hearing it mid-line joins at the point
//!   the line has reached [design]. A station's programme starts when it is first heard
//!   and runs on from then, heard or not [design: a station nobody has heard yet runs no
//!   scripts]. A station that stops broadcasting finishes the line it is saying [design].
//! - **The poker table** ([`TableStation`]): its casino's station plays at the listener,
//!   flat, with the song's own file as the Pip-Boy plays it; while it does, nothing else
//!   plays a station [design].
//! - **StartRadioConversation** (`Game::take_radio_conversations`): the conversation
//!   starts at once, heard or not, interrupting the programme's line (whose end script
//!   then does not run) [documented: GECK wiki StartRadioConversation, "interrupt the
//!   broadcast with the new conversation"]; it follows the lines' links until one links
//!   nowhere, and the station then goes back to its programme or, not broadcasting, falls
//!   silent [documented]. A call while the station is still saying a conversation's
//!   line is not taken [design: the NCR Emergency Radio's quest asks every ten seconds],
//!   nor one on a disabled station ([`Radio::takes_conversation`]).
//! - **Silence and static**: what plays a station that is saying nothing plays the
//!   station's own looping sound (TACT `SNAM`; Hanlon's recording has `OBJRadioStaticLP`)
//!   [hypothesis: GECK wiki SetBroadcastState, off, "the station will play static except
//!   when playing scripted conversations"]; the Pip-Boy plays `UIRadioStaticLP` then.
//! - **What a line plays**: a response with a sound form plays that sound's file — for a
//!   song from a receiver its `_mono.ogg` beside the `.mp3` the record names [documented:
//!   GECK wiki "Creating Radio Stations"; observed: all 48 songs have one in
//!   `Fallout - Sound.bsa`], and the sound wins over a voice file [documented: GECK wiki
//!   Radio Stations]; otherwise the response's voice file in the voice type of the
//!   line's fixed speaker when it names one, else the station's [observed: Black
//!   Mountain Radio's segment lines name Tabitha or Raul Tejada and their files are in
//!   those voice types' folders; the station has no voice type; documented: GECK wiki
//!   SetNPCRadio, a radio plays lines whose speaker is someone else]; with neither, the
//!   line lasts its fitted length in silence.
//! - **Loudness** [design]: the sound's static attenuation (songs, loops), DJ lines at
//!   full level; by distance from a receiver or actor the radio template's (the station's
//!   `INAM`, else the receiver's) minimum and maximum distance and attenuation curve as
//!   `crate::sfx::distance_gain` uses them; without either template 150 and 1800 units
//!   (the AMLRadio template's). Receivers and actors are panned as the sound effects are
//!   (`crate::sfx::Panned`, `SoundAt`, its gains eased over `crate::sfx::PAN_EASE`); the
//!   Pip-Boy plays flat, at the listener. A
//!   receiver is heard only within that maximum distance.
//! - **Play Music off** [design: #8455]: with the player's Play Music switch off
//!   (`crate::music::MusicSettings::play`) a song (a response with a sound form) is
//!   played at no level by every receiver, actor, the poker table and the Pip-Boy; talk
//!   (voice files), the stations' loops and static are as before ([`heard_part`]). The
//!   programme runs on unheard, as the place's music does, so switching it on in the
//!   middle of a song is heard from where the station has got to.
//! - **No subtitles**: a station's talk lines are heard, never subtitled (owner, list 5
//!   item 27).
//! - The Esc pause menu and a loading screen hold the radios and the programmes, as for
//!   the placed loops (`crate::ambient`), but for the Pip-Boy's own:
//! - **The Pip-Boy radio goes on through a travel's loading screen** (a door, fast travel,
//!   a script moving the player; `Loading::moves_player`) while its station is received
//!   [hypothesis: the original does, by a player's memory (#8039); observer check
//!   8039-pipboy-radio-through-loading-screens]. The line, song or static playing is not
//!   touched, in the new place either. The radios' clock runs with it to the end of that
//!   line and no further ([`Radio::run_through_travel`]): the line's end script, what the
//!   station says next and conversations scripts asked for wait for the screen to come
//!   down, as every script does, so a line that ends behind it is followed by silence
//!   until then [design]. Every other station's programme stands still meanwhile, and
//!   placed radios are held as before; those on the Pip-Boy's station stop and join it
//!   again after the screen. A save loading, the return to the main menu and the start's
//!   screen hold the Pip-Boy too.
//! - **Co-op** (`crate::coop_audio`): the host's game says the programmes, a guest's
//!   stations say the lines the host sends, joined where they have got to, and run no
//!   line scripts of their own; a guest's script conversations are left to the host's
//!   game, and its stations play no static loop between lines [design]. The other
//!   players' Pip-Boys are heard from their bodies, unless this Pip-Boy plays the same
//!   station.
//! - Test aid: `NVF_PLAY_TEST_RADIO=<seconds>:<next|previous|on|off|tune=<station>>[,...]`
//!   presses `]` or `[`, turns the Pip-Boy radio on or off, or tunes it as a script's
//!   `PipBoyRadio 1 <station>` does (a placed station or its base, by Editor ID or hex
//!   FormID). Seconds from the first frame the scripts run, less pauses and loading
//!   screens (the Pip-Boy's going on through one does not count).
//! - **A radio's sound stopped** (another place, a track replaced, a receiver no longer
//!   wanted) fades out over `audio_out::DECLICK_FADE` (#2217) [design], not cut
//!   mid-waveform (`audio_out::stop_sound`, counted as radio stops in `sfx declicks:
//!   …`), panned or not; the station's clock and what plays next are not changed by it.
//! - Log: `radio: <who> tuned to <station> playing <file>` when something starts a
//!   response or a loop, `radio: <station> says <topic> <info>: …`, `pipboy radio: …`,
//!   and at the end `radio summary: …` and `pipboy radio summary: …`.

use fnv_extender::traits::*;
use crate::control::ControlLocks;
use crate::music::{Opening, Space, Stem};
use crate::pause::Paused;
use crate::player::Player;
use crate::script::{with_world, ScriptState};
use crate::sfx::{heard_distance, heard_gain, static_gain, Panned, SecondListener, Sfx, SfxSettings, SoundAt};
use crate::sim::SimState;
use crate::voice::VoiceState;
use crate::{Location, PlayState, PlayWorld};
use bevy::audio::{AudioSinkPlayback, ChannelCount, Decodable, Sample, SampleRate, Source};
use crate::audio_out::{stop_sound, AddAudioSource, Retiring, SoundCategory, StopReason};
use bevy::prelude::*;
use bevy::tasks::{futures::check_ready, IoTaskPool, Task, TaskPool};
use fnv_combat::fx::Sound;
use fnv_sim::FormId;
use fnv_world::radio::{self, Broadcast, Listener, RadioForms, Receiver};
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::io::Cursor;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Minimum and maximum distance without a radio template [design: AMLRadio's values].
const DEFAULT_MIN: f32 = 150.0;
const DEFAULT_MAX: f32 = 1800.0;
/// A receiver stops once the player is this many times its maximum distance away.
const LEAVE: f32 = 1.05;
/// Seconds a station with nothing to say waits before it asks again.
const RETRY: f64 = 5.0;
/// Silence between two lines, seconds [design].
const GAP: f64 = 0.5;
/// Something joining a response later than this many seconds into it seeks to there.
const JOIN: f64 = 0.25;
/// Seconds the Pip-Boy radio still counts as playing for the music after its station's
/// last line or song stopped being heard: the gaps between lines (`GAP`), a file still
/// being read, a station asking again (`RETRY`) [design: #3311].
pub const MUSIC_HOLD: f64 = 8.0;
/// The keys of the Pip-Boy and its static among the receivers.
const PIPBOY: u32 = u32::MAX;
const PIPBOY_STATIC: u32 = u32::MAX - 1;
const TABLE: u32 = u32::MAX - 2;
/// Another co-op player's Pip-Boy: this less the player's id (`crate::coop_audio`).
const MATE_PIPBOY: u32 = u32::MAX - 16;

/// A station heard at the listener, flat, wherever the player is: the casino's music at
/// NVForever's poker table (`nvf_minigames::poker`, docs/design/poker.md §4). While it is set
/// the world's receivers, actors and the Pip-Boy are not heard [design: the player is
/// at the table, away from them].
#[derive(Resource, Default, Debug, Clone, Copy, PartialEq)]
pub struct TableStation(pub Option<u32>);
/// The Radiation Causes Radio Static tweak: rads a second that bring the most static,
/// and that most, as a share (ours) [design: docs/design/tweaks.md].
const RADS_FOR_FULL_STATIC: f64 = 10.0;
const MAX_RAD_STATIC: f32 = 0.8;

/// The Pip-Boy's static (see the module notes).
const STATIC_SOUND: &str = "UIRadioStaticLP";

// ---- playback -------------------------------------------------------------------------

/// A panic opening a broken file (a WAV of rate 0) is that file's failure, not the game's
/// (nvf_assets::guard); one of a rate or channels the mixer cannot take is not opened
/// (crate::sfx::format_ok).
fn open(bytes: &Arc<[u8]>) -> Option<Stem> {
    open_decoder(bytes, true)
}

fn open_decoder(bytes: &Arc<[u8]>, seekable: bool) -> Option<Stem> {
    // with_byte_len enables seeking, so set the probe's choice last.
    nvf_assets::guard::guarded(|| Ok(rodio::Decoder::builder()
        .with_byte_len(bytes.len() as u64)
        .with_seekable(seekable)
        .with_data(Cursor::new(bytes.clone()))
        .build().ok()))
        .ok()
        .flatten()
        .filter(|d| crate::sfx::format_ok(d.channels().get(), d.sample_rate().get()).is_ok())
}

/// [`open`] with the decoder put `start` into the file.
fn open_at(bytes: &Arc<[u8]>, start: Duration) -> Option<Stem> {
    let mut stem = open(bytes)?;
    if !start.is_zero() && stem.try_seek(start).is_err() {
        // Decode and drop up to the point instead.
        let n = (start.as_secs_f64() * stem.sample_rate().get() as f64) as usize * stem.channels().get() as usize;
        for _ in 0..n {
            if stem.next().is_none() {
                break;
            }
        }
    }
    Some(stem)
}

/// Seconds the file `bytes` lasts: from the Ogg or WAV headers, else by decoding it.
fn seconds_of(path: &str, bytes: &Arc<[u8]>) -> Option<f64> {
    if let Ok(i) = fnv_voice::sound_info(bytes) {
        return Some(i.seconds);
    }
    // A non-seekable MP3 probe keeps a tagged frame count but skips
    // Symphonia's extrapolation from the opening frames (#10087).
    let d = open_decoder(bytes, !mp3_path(path))?;
    Some(radio_file_seconds(path, bytes.len(), d.total_duration(), || {
        let (ch, rate) = (d.channels().get() as f64, d.sample_rate().get() as f64);
        d.count() as f64 / (ch * rate)
    }))
}

/// One file played from a point in it (or round and round), at a level changed while it
/// plays.
#[derive(Asset, TypePath, Clone)]
pub struct RadioSound {
    bytes: Arc<[u8]>,
    /// The file's decoder at `start` as it was opened off the main thread, for the first
    /// playing.
    first: Arc<Mutex<Option<Stem>>>,
    start: Duration,
    looping: bool,
    level: Arc<AtomicU32>,
    /// How loud the file is where it plays (the root mean square of its last samples,
    /// before the level), for the Pip-Boy's waveform panel.
    meter: Arc<AtomicU32>,
    channels: ChannelCount,
    rate: SampleRate,
}

/// Samples the meter of a playing file is measured over.
const METER_SAMPLES: u32 = 2048;

impl RadioSound {
    #[cfg(any(test, feature = "test-support"))]
    pub fn test_tone() -> Self {
        // Mono 8 kHz PCM WAV with two samples, opened through the real radio decoder.
        let wav = b"RIFF\x28\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x40\x1f\0\0\x80\x3e\0\0\x02\0\x10\0data\x04\0\0\0\x01\0\xff\xff";
        Self::new(Arc::from(&wav[..]), 0.0, false).unwrap().0
    }

    #[cfg(any(test, feature = "test-support"))]
    fn new(bytes: Arc<[u8]>, start: f64, looping: bool) -> Option<(RadioSound, Arc<AtomicU32>)> {
        let start = Duration::from_secs_f64(start.max(0.0));
        let d = open_at(&bytes, start)?;
        Some(RadioSound::opened(bytes, d, start, looping))
    }

    /// `bytes` played from `start`, where its decoder `d` is ([`open_at`]).
    fn opened(bytes: Arc<[u8]>, d: Stem, start: Duration, looping: bool) -> (RadioSound, Arc<AtomicU32>) {
        let level = Arc::new(AtomicU32::new(0));
        let (channels, rate) = (d.channels(), d.sample_rate());
        let first = Arc::new(Mutex::new(Some(d)));
        (RadioSound { bytes, first, start, looping, level: level.clone(), meter: Arc::default(), channels, rate }, level)
    }
}

pub struct RadioDecoder {
    stem: Option<Stem>,
    bytes: Arc<[u8]>,
    looping: bool,
    level: Arc<AtomicU32>,
    meter: Arc<AtomicU32>,
    /// The squares summed and the samples counted towards the next meter reading.
    squares: f32,
    counted: u32,
    channels: ChannelCount,
    rate: SampleRate,
}

impl Iterator for RadioDecoder {
    type Item = Sample;

    fn next(&mut self) -> Option<Sample> {
        let s = match self.stem.as_mut()?.next() {
            Some(s) => s,
            None if self.looping => {
                self.stem = open(&self.bytes);
                self.stem.as_mut()?.next()?
            }
            None => return None,
        };
        self.squares += s * s;
        self.counted += 1;
        if self.counted == METER_SAMPLES {
            self.meter.store((self.squares / METER_SAMPLES as f32).sqrt().to_bits(), Ordering::Relaxed);
            (self.squares, self.counted) = (0.0, 0);
        }
        Some(s * f32::from_bits(self.level.load(Ordering::Relaxed)))
    }
}

impl Source for RadioDecoder {
    fn current_span_len(&self) -> Option<usize> {
        None
    }

    fn channels(&self) -> ChannelCount {
        self.channels
    }

    fn sample_rate(&self) -> SampleRate {
        self.rate
    }

    fn total_duration(&self) -> Option<Duration> {
        None
    }
}

impl Decodable for RadioSound {
    type Decoder = RadioDecoder;

    fn decoder(&self) -> RadioDecoder {
        let first = self.first.lock().unwrap_or_else(|e| e.into_inner()).take();
        let stem = first.or_else(|| open_at(&self.bytes, self.start));
        RadioDecoder { stem, bytes: self.bytes.clone(), looping: self.looping, level: self.level.clone(), meter: self.meter.clone(), squares: 0.0, counted: 0, channels: self.channels, rate: self.rate }
    }
}

// ---- the data -----------------------------------------------------------------------------

/// A placed station: its base, whether it starts disabled, and where it broadcasts from.
#[derive(Debug, Clone)]
pub struct Site {
    pub base: u32,
    pub initially_disabled: bool,
    pub broadcast: Option<Broadcast>,
}

/// The radio forms and the placed receivers by space; the placed stations.
#[derive(Resource, Default)]
pub struct RadioPlaces {
    pub forms: RadioForms,
    pub receivers: HashMap<Space, Vec<Receiver>>,
    /// Station base → its placed references, its transmitters, in FormID order. Mostly
    /// one; Galaxy News Radio has two and a script swaps them (#9937).
    pub transmitters: HashMap<u32, Vec<u32>>,
    /// Every placed station by reference.
    pub sites: HashMap<u32, Site>,
}

impl RadioPlaces {
    /// The station base of a placed station.
    fn base_of(&self, station_ref: u32) -> Option<u32> {
        self.sites.get(&station_ref).map(|s| s.base)
    }

    /// The transmitters of the station `base`.
    fn transmitters_of(&self, base: u32) -> &[u32] {
        self.transmitters.get(&base).map_or(&[], Vec::as_slice)
    }

    /// The first transmitter of the station `base`: what the Pip-Boy is tuned to when a
    /// station is picked. The next frame moves it to the one received best ([`clearest`]).
    pub fn first_transmitter(&self, base: u32) -> Option<u32> {
        self.transmitters_of(base).first().copied()
    }

    /// Whether receivers of `base` start switched on (see the module notes).
    fn starts_on(&self, base: u32) -> bool {
        self.forms.receivers.get(&base).is_some_and(|b| b.script.is_none() && b.name.is_none())
    }
}

fn init(mut commands: Commands, d: Res<PlayWorld>) {
    let d = d.0;
    crate::start_read::start(&mut commands, "nvf-radio-read", move || read_places(d));
}

/// [`RadioPlaces`] from the plugins, on its own thread (`crate::start_read`).
fn read_places(d: crate::PlayData) -> RadioPlaces {
    let t = std::time::Instant::now();
    let forms = RadioForms::build(d.lo, d.schema);
    let (stations, receivers) = radio::placed(d.lo, d.schema, d.index, &forms, d.index.cells.keys().copied());
    let space = |cell: u32| d.index.cells.get(&cell).and_then(|c| c.world).map_or(Space::Interior(cell), Space::World);
    let mut places = RadioPlaces { forms, ..Default::default() };
    for s in &stations {
        // `placed` gives them in FormID order.
        places.transmitters.entry(s.base).or_default().push(s.ref_id);
        let broadcast = radio::broadcast(d.lo, d.schema, d.index, s);
        places.sites.insert(s.ref_id, Site { base: s.base, initially_disabled: s.initially_disabled, broadcast });
    }
    let n = receivers.len();
    for r in receivers {
        places.receivers.entry(space(r.cell)).or_default().push(r);
    }
    info!(
        "radio: {} stations ({} placed, {} on the Pip-Boy), {} receiver forms, {n} receivers read in {:.0} ms",
        places.forms.stations.values().filter(|s| s.is_radio()).count(),
        places.transmitters.len(),
        places.transmitters.keys().filter(|b| places.forms.stations.get(b).is_some_and(|s| s.on_pipboy())).count(),
        places.forms.receivers.len(),
        t.elapsed().as_secs_f64() * 1000.0
    );
    places
}

// ---- the programmes -----------------------------------------------------------------------

/// One response of a line on the air.
#[derive(Debug, Clone)]
struct Part {
    response: usize,
    /// The file a receiver plays (a song's `_mono` copy when there is one).
    path: Option<String>,
    /// The file the Pip-Boy plays (the song's own file).
    stereo: Option<String>,
    seconds: f64,
    song: bool,
    gain: f32,
}

#[derive(Debug, Clone)]
struct OnAir {
    info: FormId,
    parts: Vec<Part>,
    part: usize,
    /// Radio clock at which the current part started.
    started: f64,
}

/// A line on the air put at its end at radio clock `now`: on its last part, that part's
/// time just run out.
fn skip_to_end(on: &mut OnAir, now: f64) {
    let Some(last) = on.parts.len().checked_sub(1) else { return };
    on.part = last;
    on.started = now - on.parts[last].seconds;
}

/// The radio clock at which a line picked at `now` starts: when the pause after the line
/// before ended (`wait_until`), a second back at most, so frames and pauses do not add up.
/// A station that has said nothing yet starts at `now`: it has no line to follow, and
/// `wait_until` is 0 then, which cost its first line the first second.
fn line_start(spoke_before: bool, wait_until: f64, now: f64) -> f64 {
    if spoke_before { wait_until.max(now - 1.0).min(now) } else { now }
}

/// A line a station is about to say, while its songs are read and its sounds measured on
/// the IO pool: how long each lasts has to be known before the line goes on the air, and
/// reading a song whole in that frame held it up by some milliseconds (a song without an
/// Ogg file, which a mod's may be, had to be decoded to its end for it).
struct Coming {
    topic: FormId,
    info: FormId,
    /// Radio clock it goes on the air at, had its sounds been known.
    start: f64,
    reading: Task<Vec<Measured>>,
}

/// A song's file, its bytes and the seconds it lasts.
type Measured = (String, Option<Arc<[u8]>>, Option<f64>);

#[derive(Default)]
struct Programme {
    on_air: Option<OnAir>,
    /// The line chosen that is not on the air yet.
    coming: Option<Coming>,
    last: Option<FormId>,
    /// Radio clock before which the station does not look for a line.
    wait_until: f64,
    /// Saying a conversation a script started.
    conversation: bool,
    /// A conversation asked for (the topic named), not yet started.
    pending: Option<Option<FormId>>,
    /// Saying nothing, in no conversation and not broadcasting: its loop (static) plays.
    quiet: bool,
}

impl Programme {
    fn follow_quiet(&mut self, quiet: bool) {
        self.quiet = quiet;
        if quiet {
            self.on_air = None;
        }
    }
}

/// What something plays.
#[derive(Debug, Clone, PartialEq)]
enum Track {
    Line { info: FormId, part: usize },
    Loop(String),
    Injected { seq: u64, path: String },
}

/// An ITR-injected audio file currently playing on the Pip-Boy radio (`PlayRadioFile` /
/// `QueueRadioTrack`, `SetRadioQueueLoop`, `ChangeRadioTrack`) [design].
#[derive(Debug, Clone, PartialEq)]
struct ItrInjected {
    station: u32,
    raw_path: String,
    vfs_path: String,
    seq: u64,
    started: f64,
    duration: Option<f64>,
}

/// Something about to sound: the track, the point it starts at in its file (seconds), the
/// file and its decoder.
type OpeningTrack = (Track, f64, Arc<[u8]>, Opening);

/// Something sounding.
struct Playing {
    entity: Entity,
    file: String,
    level: Arc<AtomicU32>,
    meter: Arc<AtomicU32>,
    track: Track,
    /// A song (a response with a sound form), not talk or a loop.
    song: bool,
    /// Whether this audio came from ITR's injected track queue.
    injected: bool,
    /// The station (base) it plays.
    station: u32,
}

#[derive(Component)]
struct RadioEntity;

/// A Pip-Boy radio control: a key or the test aid.
#[derive(Debug, Clone, PartialEq)]
pub enum RadioAid {
    Next,
    Previous,
    On,
    Off,
    Tune(String),
}

/// `NVF_PLAY_TEST_RADIO`: `<seconds>:<next|previous|on|off|tune=<station>>` items
/// separated by commas, in time order.
pub fn parse_aids(v: &str) -> Result<Vec<(f32, RadioAid)>, String> {
    let mut out = v
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|item| {
            let (t, what) = item.split_once(':').ok_or_else(|| format!("{item:?}: expected <seconds>:<what>"))?;
            let at: f32 = t.trim().parse().map_err(|_| format!("{item:?}: bad seconds {t:?}"))?;
            let aid = match what.trim() {
                "next" => RadioAid::Next,
                "previous" => RadioAid::Previous,
                "on" => RadioAid::On,
                "off" => RadioAid::Off,
                w => match w.strip_prefix("tune=") {
                    Some(s) if !s.trim().is_empty() => RadioAid::Tune(s.trim().to_string()),
                    _ => return Err(format!("{item:?}: expected next, previous, on, off or tune=<station>")),
                },
            };
            Ok((at, aid))
        })
        .collect::<Result<Vec<_>, String>>()?;
    out.sort_by(|a, b| a.0.total_cmp(&b.0));
    Ok(out)
}

/// One Zero-ESP Code Mods 0.4 station visible in Pip-Boy `DATA -> Radio`.
#[derive(Clone, Debug, PartialEq)]
pub struct CodemodPipboyStation {
    pub handle: crate::codemod_hooks::HandleId,
    pub key: String,
    pub name: String,
    pub signal_strength: f32,
}

#[derive(Resource, Default)]
pub struct Radio {
    /// Seconds the programmes have run (stands still while held, but for the Pip-Boy's
    /// line behind a travel's loading screen: [`Radio::run_through_travel`]).
    clock: f64,
    /// Seconds played with nothing held, for the test aid's times.
    aid_clock: f64,
    /// The Pip-Boy goes on behind the loading screen that is up, for the log.
    through_travel: bool,
    programmes: HashMap<u32, Programme>,
    /// The topic of the line each station says last put on the air (co-op).
    topics: HashMap<u32, u32>,
    /// The host's line each station last took (co-op guests).
    adopted: HashMap<u32, crate::coop_audio::HostLine>,
    /// The last gain step logged for each other player's Pip-Boy (hundredths), for the log.
    mate_gain_logged: HashMap<u8, i32>,
    playing: HashMap<u32, Playing>,
    pub files: crate::file_bytes::FileBytes,
    /// Seconds each song's file lasts; `None`: not to be read or decoded.
    lengths: HashMap<String, Option<f64>>,
    /// Files a script injected ([`Radio::itr_track_length`]) that are being measured.
    measuring: HashMap<String, Task<Option<f64>>>,
    /// The decoders being opened for what is about to be heard, by who plays it.
    opening: HashMap<u32, OpeningTrack>,
    reported: HashSet<String>,
    space: Option<Space>,
    /// Times each receiver was switched, as last seen.
    switched: HashMap<u32, u32>,
    /// Destroyed receivers already reported.
    silent: HashSet<u32>,
    /// The listener's worldspace and position when last outdoors.
    outdoors: Option<(u32, [f32; 3])>,
    /// The Pip-Boy's stations received now (bases, in the list's order), and as logged.
    /// Under the player's Select Unavailable Radios tweak it also holds the stations it
    /// has received before ([`Radio::received_once`]) that are out of range now.
    pub pipboy_list: Vec<u32>,
    /// Active Zero-ESP Code Mods 0.4 stations in range (or all when `select_unavailable_radios`).
    pub codemod_stations: Vec<CodemodPipboyStation>,
    /// Currently tuned Zero-ESP Code Mods 0.4 station handle, if any.
    pub tuned_codemod_station: Option<crate::codemod_hooks::HandleId>,
    /// Collision-checked bijective map between full 64-bit Code Mod station handles and
    /// unique Pip-Boy UI station IDs (guaranteed disjoint from all loaded vanilla FormIDs).
    codemod_synthetic_ids: std::collections::BTreeMap<crate::codemod_hooks::HandleId, u32>,
    synthetic_to_codemod: std::collections::BTreeMap<u32, crate::codemod_hooks::HandleId>,
    next_codemod_synthetic: u32,
    /// Live Bevy audio entity playing the tuned Zero-ESP station `(handle, asset, entity, levels)`.
    codemod_playing: Option<(
        crate::codemod_hooks::HandleId,
        String,
        Entity,
        Arc<[std::sync::atomic::AtomicU32; 3]>,
    )>,
    /// The Pip-Boy's stations (bases) it has ever received, kept with the save
    /// ([`RECEIVED_SAVE_HOOK`]) [design: docs/design/tweaks.md].
    pub received_once: BTreeSet<u32>,
    /// Which transmitters were enabled at the last frame, for the log ([`transmitters_switched`]).
    transmitting: HashMap<u32, bool>,
    /// Stations asked for a conversation while disabled, logged ([`Radio::takes_conversation`]).
    asked_disabled: BTreeSet<u32>,
    logged_list: Option<Vec<u32>>,
    /// The Pip-Boy radio as last logged: on, the station, received.
    logged_pipboy: Option<(bool, Option<FormId>, bool)>,
    /// Stations whose sounds start again at their line's point (a co-op guest's copy moved).
    reseek: HashSet<u32>,
    aids: VecDeque<(f32, RadioAid)>,
    static_sound: Option<Option<Sound>>,
    /// The Pip-Boy's played loudness (RMS after its gain), summed per frame, and the
    /// frames counted: songs, then talk (#1077).
    loudness: [(f64, u64); 2],
    pub heard: BTreeSet<u32>,
    pub npc_heard: BTreeSet<u32>,
    /// Actors whose SetNPCRadio station fell silent at their death, logged once (#8292).
    pub npc_silent: BTreeSet<u32>,
    pub songs: u32,
    pub dj_lines: u32,
    pub silent_lines: u32,
    pub missing: u32,
    pub loops: u32,
    pub pipboy_parts: u32,
    pub tunes: u32,
    pub script_tunes: u32,
    pub refused: u32,
    pub conversations: u32,
    pub conversations_ignored: u32,
    /// The Pip-Boy radio plays a station now ([`pipboy_holds_music`]). The place's music is
    /// turned down while it does (`crate::music`, #3311).
    pub pipboy_playing: bool,
    /// The station (placed reference) the Pip-Boy last made one of its lines or songs
    /// heard on, and when (the radios' clock); cleared on retuning, switching off and a
    /// muted line ([`pipboy_line_seen`]).
    pipboy_line_at: Option<(FormId, f64)>,
    /// The Skip Radio Song key was pressed (`crate::tweaks`): the Pip-Boy's station ends
    /// the line it is saying now [design: docs/design/tweaks.md].
    pub skip: bool,
    /// Active ITR-injected track playing on the Pip-Boy radio, if any [design].
    itr_injected: Option<ItrInjected>,
    /// Monotonic sequence id so repeated playback of the same injected path starts fresh.
    itr_seq: u64,
    /// Play Music was off at the last frame, so songs were silent ([`heard_part`]); for
    /// the log line when it changes.
    songs_silent: bool,
    /// Songs (responses with a sound form) begun at no level because Play Music was off.
    pub songs_unheard: u32,
}

impl Radio {
    /// Drop the host's programmes when this game returns to local authority. A copied
    /// line must not finish through the local station's result-script path.
    fn release_host_lines(&mut self) {
        for (station, _) in self.adopted.drain() {
            self.programmes.remove(&station);
            self.topics.remove(&station);
            self.reseek.insert(station);
        }
    }

    /// Run the clock `dt` seconds on for the line station `base` (the Pip-Boy's) is saying
    /// behind a travel's loading screen, to that line's end at most: ending it runs scripts,
    /// which wait for the screen to come down, and the clock then goes on from there, so
    /// nothing of the next line is skipped. Not at all while it says nothing. The other
    /// stations' times move with the clock: they stand still.
    fn run_through_travel(&mut self, base: u32, dt: f64) {
        let Some(on) = self.programmes.get(&base).and_then(|p| p.on_air.as_ref()) else { return };
        let end = on.started + on.parts[on.part..].iter().map(|p| p.seconds).sum::<f64>();
        let step = dt.min(end - self.clock).max(0.0);
        self.clock += step;
        for (&station, p) in &mut self.programmes {
            if station != base {
                p.wait_until += step;
                if let Some(on) = p.on_air.as_mut() {
                    on.started += step;
                }
            } else if let Some(on) = p.on_air.as_mut() {
                while on.part + 1 < on.parts.len() && self.clock >= on.started + on.parts[on.part].seconds {
                    on.started += on.parts[on.part].seconds;
                    on.part += 1;
                }
            }
        }
    }

    /// Whether `sound` is one of the Pip-Boy's: its station, its static or a Code Mod's
    /// station.
    fn is_pipboys(&self, sound: Entity) -> bool {
        [PIPBOY, PIPBOY_STATIC].iter().any(|k| self.playing.get(k).is_some_and(|p| p.entity == sound)) || self.codemod_playing.as_ref().is_some_and(|c| c.2 == sound)
    }

    /// How loud the Pip-Boy radio's sound is now (its station, else its static; 0 while
    /// it plays nothing), for the waveform panel.
    pub fn pipboy_loudness(&self) -> f32 {
        self.playing.get(&PIPBOY).or_else(|| self.playing.get(&PIPBOY_STATIC)).map_or(0.0, |p| f32::from_bits(p.meter.load(Ordering::Relaxed)))
    }

    /// A file to play, read off the main thread (#1993): `Got::Pending` until it is in.
    fn fetch(&mut self, vfs: &Arc<fnv_vfs::Vfs>, path: &str) -> crate::file_bytes::Got {
        self.files.fetch(path, vfs, "radio")
    }

    /// A file read at once, for its length when a station's broadcast is laid out: one
    /// [`measure`] did not read before.
    fn bytes(&mut self, vfs: &fnv_vfs::Vfs, path: &str) -> Option<Arc<[u8]>> {
        self.files.get_or_read(path, || match vfs.read(path) {
            Some(Ok(b)) => Some(b.into()),
            Some(Err(e)) => {
                warn!("radio: {path}: {e}");
                None
            }
            None => None,
        })
    }

    /// Seconds a file lasts ([`seconds_of`]).
    fn length(&mut self, vfs: &fnv_vfs::Vfs, path: &str) -> Option<f64> {
        if let Some(&s) = self.lengths.get(path) {
            return s;
        }
        let secs = self.bytes(vfs, path).and_then(|b| seconds_of(path, &b));
        self.lengths.insert(path.to_string(), secs);
        secs
    }

    /// Keep what a line's songs were found to be ([`measure`]).
    fn keep(&mut self, songs: Vec<Measured>) {
        for (path, bytes, secs) in songs {
            self.lengths.insert(path.clone(), secs);
            self.files.get_or_read(&path, || bytes);
        }
    }
}

fn mp3_path(path: &str) -> bool {
    path.rsplit_once('.').is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("mp3"))
}

/// Use the MP3 length probe's nonzero duration if a file of `bytes` can last that long,
/// else count samples [design, #10087, docs/spec-notes/radio.md §6].
fn radio_file_seconds(
    path: &str,
    bytes: usize,
    duration: Option<Duration>,
    count_seconds: impl FnOnce() -> f64,
) -> f64 {
    if mp3_path(path) {
        // The lowest MP3 bitrate, 8 kbit/s, takes 1,000 bytes a second.
        let longest = bytes as f64 / 1_000.0;
        if let Some(d) = duration.map(|d| d.as_secs_f64()).filter(|&d| d > 0.0 && d <= longest) {
            return d;
        }
    }
    count_seconds()
}

/// The file a song plays from a receiver: the `_mono.ogg` beside the named file when the
/// archives have it, else the named file (see the module notes).
pub fn receiver_file(named: &str, exists: impl Fn(&str) -> bool) -> String {
    if let Some(stem) = named.strip_suffix(".mp3").or_else(|| named.strip_suffix(".wav")) {
        let mono = format!("{stem}_mono.ogg");
        if exists(&mono) {
            return mono;
        }
    }
    named.to_string()
}

/// A sound form's file as an archive path.
fn sound_path(s: &Sound) -> Option<String> {
    s.file.as_deref().map(|f| fnv_vfs::normalize(&format!("sound\\{}", f.trim_start_matches(['\\', '/']))))
}

/// The template a station is heard by from a receiver of base `receiver_base` (or an
/// actor): the station's, the receiver's, or the default [documented: GECK wiki
/// Activator: the template "must be applied to Talking Activator to have proper effect"].
fn template(places: &RadioPlaces, sfx: &Sfx, station: u32, receiver_base: Option<u32>) -> Sound {
    let base = receiver_base.and_then(|b| places.forms.receivers.get(&b));
    let id = places.forms.stations.get(&station).and_then(|s| s.template).or_else(|| base.and_then(|b| b.template));
    let found = id.and_then(|id| sfx.forms.sounds.get(&FormId(id))).filter(|s| s.max_distance > 0.0);
    found.cloned().unwrap_or(Sound { min_distance: DEFAULT_MIN, max_distance: DEFAULT_MAX, ..Sound::default() })
}

fn name(places: &RadioPlaces, station: u32) -> String {
    places.forms.stations.get(&station).and_then(|s| s.edid.clone()).unwrap_or_else(|| format!("{station:08X}"))
}

/// The level a song a line plays (a response's sound form) is played at: full, its sound
/// record's static attenuation left out (#1077). [hypothesis, from the data: the radio
/// songs' records take 12.33 dB off, but four (MUSNVStreetsOfNewReno, New Vegas Valley,
/// Home on the Wastes, Cobwebs and Rainbows) take none, while every song file is about as
/// loud as the others (-30 to -34 dB mean, ffmpeg volumedetect); applied, those four would
/// play 12 dB above the rest. Applied, the music also sat about 26 dB under the DJ lines
/// on the Pip-Boy (RMS 0.004 against 0.080), the owner's "too quiet"; without it, about 13
/// dB under, which is the files' own difference.]
pub const SONG_GAIN: f32 = 1.0;

/// The part of its level a station's line is heard at for the player's Play Music switch
/// (`music_on`: `crate::music::MusicSettings::play`): a song (`song`: the response names
/// a sound form, [`Part::song`]) is silent with the switch off; talk (a voice file) is
/// heard either way. Only what the player hears: the programme, its lengths and what the
/// world makes of the sound are as with the switch on, so a song goes on unheard and is
/// joined where it has got to when the switch comes on [design: #8455, as the place's
/// music, `crate::music`].
pub fn heard_part(song: bool, music_on: bool) -> f32 {
    if song && !music_on {
        0.0
    } else {
        1.0
    }
}

/// Read the songs of the line `info` that are not known yet and measure what it says, on
/// the IO pool; `None` when nothing is left to read.
fn measure(radio: &Radio, g: &fnv_game::Game, sfx: &Sfx, bank: &Arc<fnv_voice::VoiceBank>, vfs: &Arc<fnv_vfs::Vfs>, base: u32, info: FormId) -> Option<Task<Vec<Measured>>> {
    let def = g.data.infos.get(&info)?;
    let voice = def.speaker.map_or(base, |s| s.0);
    let (mut songs, mut voices) = (Vec::new(), Vec::new());
    for r in def.response_order() {
        if let Some(s) = def.responses[r].sound.and_then(|id| sfx.forms.sounds.get(&id)) {
            let Some(path) = sound_path(s).map(|n| receiver_file(&n, |p| vfs.exists(p))) else { continue };
            if !radio.lengths.contains_key(&path) {
                songs.push((path.clone(), radio.files.peek(&path)));
            }
            if radio.lengths.get(&path).is_none_or(Option::is_some) {
                continue;
            }
        }
        voices.extend(bank.file(info.0, r, voice));
    }
    if songs.is_empty() && voices.is_empty() {
        return None;
    }
    let (bank, vfs) = (bank.clone(), vfs.clone());
    Some(IoTaskPool::get_or_init(TaskPool::default).spawn(async move {
        for path in &voices {
            // Kept by the bank.
            bank.seconds(path);
        }
        let read = |path: &str| match vfs.read(path)? {
            Ok(b) => Some(Arc::<[u8]>::from(b)),
            Err(e) => {
                warn!("radio: {path}: {e}");
                None
            }
        };
        songs
            .into_iter()
            .map(|(path, kept)| {
                let bytes = kept.unwrap_or_else(|| read(&path));
                let secs = bytes.as_ref().and_then(|b| seconds_of(&path, b));
                (path, bytes, secs)
            })
            .collect()
    }))
}

/// The parts of a line: per response in the order said, its files and length.
#[allow(clippy::too_many_arguments)]
fn parts(radio: &mut Radio, g: &fnv_game::Game, sfx: &Sfx, bank: &fnv_voice::VoiceBank, vfs: &fnv_vfs::Vfs, base: u32, info: FormId) -> Vec<Part> {
    let Some(def) = g.data.infos.get(&info) else { return Vec::new() };
    let mut out = Vec::new();
    for r in def.response_order() {
        let resp = &def.responses[r];
        if let Some(s) = resp.sound.and_then(|id| sfx.forms.sounds.get(&id)) {
            let named = sound_path(s);
            let path = named.as_deref().map(|n| receiver_file(n, |p| vfs.exists(p)));
            let seconds = path.as_deref().and_then(|p| radio.length(vfs, p));
            match (path, seconds) {
                (Some(p), Some(secs)) => {
                    let stereo = named.filter(|n| vfs.exists(n)).or_else(|| Some(p.clone()));
                    out.push(Part { response: r, path: Some(p), stereo, seconds: secs, song: true, gain: SONG_GAIN });
                    continue;
                }
                (p, _) => {
                    radio.missing += 1;
                    let what = p.unwrap_or_else(|| format!("{:?}", s.edid));
                    if radio.reported.insert(what.clone()) {
                        warn!("radio: {info}: the sound's file {what} is not in the archives");
                    }
                }
            }
        }
        let voice = def.speaker.map_or(base, |s| s.0);
        let path = bank.file(info.0, r, voice);
        let seconds = path.as_deref().and_then(|p| bank.seconds(p)).unwrap_or_else(|| g.response_seconds_as(Some(FormId(voice)), info, r));
        out.push(Part { response: r, stereo: path.clone(), path, seconds, song: false, gain: 1.0 });
    }
    out
}

/// Have station `st` say `info` from radio clock `start`: at once when how long its
/// sounds last is known, else as soon as it is ([`Coming`]).
#[allow(clippy::too_many_arguments)]
fn say(radio: &mut Radio, places: &RadioPlaces, g: &fnv_game::Game, sfx: &Sfx, bank: &Arc<fnv_voice::VoiceBank>, vfs: &Arc<fnv_vfs::Vfs>, st: u32, topic: FormId, info: FormId, start: f64) {
    match measure(radio, g, sfx, bank, vfs, st, info) {
        Some(reading) => radio.programmes.entry(st).or_default().coming = Some(Coming { topic, info, start, reading }),
        None => put_on_air(radio, places, g, sfx, bank, vfs, st, topic, info, start),
    }
}

/// Put `info` on the air on station `st` from radio clock `start`, with its log line.
#[allow(clippy::too_many_arguments)]
fn put_on_air(radio: &mut Radio, places: &RadioPlaces, g: &fnv_game::Game, sfx: &Sfx, bank: &fnv_voice::VoiceBank, vfs: &fnv_vfs::Vfs, st: u32, topic: FormId, info: FormId, start: f64) {
    let parts = parts(radio, g, sfx, bank, vfs, st, info);
    let topic_name = g.data.topic_defs.get(&topic).and_then(|t| t.edid.clone()).unwrap_or_default();
    for part in &parts {
        match (&part.path, part.song) {
            (Some(_), true) => radio.songs += 1,
            (Some(_), false) => radio.dj_lines += 1,
            (None, _) => radio.silent_lines += 1,
        }
    }
    info!(
        "radio: {} says {topic_name} {info}: {}",
        name(places, st),
        parts
            .iter()
            .map(|p| format!("{} {:.1} s", p.path.as_deref().unwrap_or(if p.song { "(no file)" } else { "(no voice file)" }), p.seconds))
            .collect::<Vec<_>>()
            .join(", ")
    );
    let now = radio.clock;
    radio.topics.insert(st, topic.0);
    let p = radio.programmes.entry(st).or_default();
    p.last = Some(info);
    p.on_air = if parts.is_empty() { None } else { Some(OnAir { info, parts, part: 0, started: start }) };
    if p.on_air.is_none() {
        p.wait_until = now + GAP;
    }
}

/// Whether the placed station `station_ref` is enabled now.
///
/// In a co-op session a guest takes the host's world for it (`host`: the placed stations the
/// host has enabled), so a station a script enabled there can be tuned to here. Synthetic
/// Code Mods 0.4 station IDs live outside placed-reference space and never query `sim.world`.
fn enabled(sim: &SimState, places: &RadioPlaces, host: Option<&BTreeSet<u32>>, station_ref: u32) -> bool {
    if is_codemod_radio_synth_id(station_ref) {
        return false;
    }
    if let Some(on) = host_says(host, station_ref) {
        return on;
    }
    let initially = places.sites.get(&station_ref).is_some_and(|s| s.initially_disabled);
    sim.world.is_enabled(FormId(station_ref)).unwrap_or(!initially)
}

/// What the host's world says of the placed station `station_ref`: `None` when this game
/// has no say from the host (alone, or the host not heard yet).
fn host_says(host: Option<&BTreeSet<u32>>, station_ref: u32) -> Option<bool> {
    host.map(|h| h.contains(&station_ref))
}

/// How far (s) a guest's own copy of a line is from the host's point, when more than
/// [`crate::coop_audio::RESYNC`]: `started` is when its copy began, `now - into` is
/// when the host's began, here.
fn line_skew(started: f64, now: f64, into: f64) -> Option<f64> {
    let d = (now - into) - started;
    (d.abs() > crate::coop_audio::RESYNC).then_some(d)
}

/// The station this player's Pip-Boy tells the others it plays: only one it receives here
/// (a station out of range or off is silent for this player, so it is not played from their
/// stand-in either).
fn shared_pipboy(station: Option<u32>, received: bool) -> Option<u32> {
    station.filter(|_| received)
}

/// What a guest does with the line the host says a station is on.
#[derive(Debug, PartialEq)]
enum Take {
    /// Its own copy of the line is this far (s) from the host's point: move it.
    Resync(f64),
    /// Nothing to do: its copy is at the host's point, or the line was taken and is over.
    Keep,
    /// A line it is not playing and has not taken: put it on the air at the host's point.
    Put,
}

/// Decides [`Take`]: `seen` is whether this very line was taken before, `same` whether the
/// station is playing it, `started` when its copy began, `into` how far in the host's is.
/// A taken line still on the air is checked against the host's point every time, not only
/// when first taken.
fn take_line(seen: bool, same: bool, started: Option<f64>, now: f64, into: f64) -> Take {
    if same {
        return started.and_then(|s| line_skew(s, now, into)).map_or(Take::Keep, Take::Resync);
    }
    if seen {
        Take::Keep
    } else {
        Take::Put
    }
}

/// The static share at which `station_ref` is received by `l`, `None` when it is not
/// (disabled or out of range).
fn received(sim: &SimState, places: &RadioPlaces, host: Option<&BTreeSet<u32>>, station_ref: u32, l: &Listener) -> Option<f32> {
    if !enabled(sim, places, host, station_ref) {
        return None;
    }
    places.sites.get(&station_ref)?.broadcast.as_ref().and_then(|b| radio::reception(b, l))
}

/// The transmitter the station `base` is received from at `l`, and the static then: of
/// those switched on and in range the one with the least static, so one with a radius does
/// not decide for one that reaches everywhere (#9937); of equals `tuned`, else the lowest
/// FormID [design]. `None`: the station is not received.
fn clearest(sim: &SimState, places: &RadioPlaces, host: Option<&BTreeSet<u32>>, base: u32, tuned: Option<u32>, l: &Listener) -> Option<(u32, f32)> {
    let heard = places.transmitters_of(base).iter().filter_map(|&r| Some((r, received(sim, places, host, r, l)?)));
    heard.min_by(|a, b| a.1.total_cmp(&b.1).then((Some(a.0) != tuned).cmp(&(Some(b.0) != tuned))))
}

/// The placed reference the station `base` speaks by: its lowest enabled transmitter, its
/// lowest when all are disabled (a receiver plays such a station too) [design].
fn speaker(sim: &SimState, places: &RadioPlaces, host: Option<&BTreeSet<u32>>, base: u32) -> Option<u32> {
    let all = places.transmitters_of(base);
    all.iter().copied().find(|&r| enabled(sim, places, host, r)).or_else(|| all.first().copied())
}

impl Radio {
    /// Whether a script's StartRadioConversation on the station `base` is taken: not while
    /// every transmitter of it is disabled, so none of its lines' result scripts run
    /// (#10215) [hypothesis: as a disabled actor starts no conversation (documented: GECK
    /// wiki StartConversation) and a disabled station cannot be tuned to (documented:
    /// PipBoyRadio); docs/spec-notes/radio.md §5]. The call is not kept for later. Refusals
    /// are logged once until the station is enabled, as some quests ask every few seconds.
    fn takes_conversation(&mut self, sim: &SimState, places: &RadioPlaces, base: u32) -> bool {
        if places.transmitters_of(base).iter().any(|&r| enabled(sim, places, None, r)) {
            self.asked_disabled.remove(&base);
            return true;
        }
        if self.asked_disabled.insert(base) {
            info!("radio: {} is disabled: StartRadioConversation not taken", name(places, base));
        }
        false
    }
}

/// How far the transmitter `station_ref` reaches, for the log.
fn reach(places: &RadioPlaces, station_ref: u32) -> String {
    match places.sites.get(&station_ref).and_then(|s| s.broadcast.as_ref()) {
        Some(b) if b.range == radio::BroadcastRange::Radius => format!("{station_ref:08X} (radius {:.0})", b.radius),
        Some(b) => format!("{station_ref:08X} ({:?})", b.range),
        None => format!("{station_ref:08X} (no range)"),
    }
}

/// Note which transmitters are enabled now in `was`; the stations where that changed since
/// the last call, with the transmitters they have now (none the first time).
fn transmitters_switched(sim: &SimState, places: &RadioPlaces, host: Option<&BTreeSet<u32>>, was: &mut HashMap<u32, bool>) -> Vec<(u32, Vec<u32>)> {
    let mut changed = BTreeSet::new();
    for (&r, site) in places.sites.iter().filter(|(_, s)| s.broadcast.is_some()) {
        let on = enabled(sim, places, host, r);
        if was.insert(r, on).is_some_and(|w| w != on) {
            changed.insert(site.base);
        }
    }
    changed.into_iter().map(|b| (b, places.transmitters_of(b).iter().copied().filter(|&r| enabled(sim, places, host, r)).collect())).collect()
}

/// The Pip-Boy's list: radio stations without the Non-Pipboy flag received at `l`, by
/// name; with `also` (the Select Unavailable Radios tweak) the stations it holds as well
/// while they are enabled, received here or not.
fn pipboy_list(sim: &SimState, places: &RadioPlaces, host: Option<&BTreeSet<u32>>, l: &Listener, also: Option<&BTreeSet<u32>>) -> Vec<u32> {
    let mut list: Vec<(String, u32)> = places
        .transmitters
        .iter()
        .filter(|(b, _)| places.forms.stations.get(b).is_some_and(|s| s.on_pipboy()))
        .filter(|(b, refs)| clearest(sim, places, host, **b, None, l).is_some() || (also.is_some_and(|a| a.contains(b)) && refs.iter().any(|&r| enabled(sim, places, host, r))))
        .map(|(&b, _)| {
            let s = &places.forms.stations[&b];
            (s.name.clone().or_else(|| s.edid.clone()).unwrap_or_default().to_ascii_lowercase(), b)
        })
        .collect();
    list.sort();
    list.into_iter().map(|(_, b)| b).collect()
}

/// The Pip-Boy's controls: `]` and `[` while playing (unless scripts turned the Pip-Boy
/// off), and the test aid.
#[allow(clippy::too_many_arguments)]
fn pipboy_controls(
    keys: crate::pad::ActionButtons<KeyCode>,
    state: Res<State<PlayState>>,
    locks: Option<Res<ControlLocks>>,
    mut radio: ResMut<Radio>,
    places: Option<Res<RadioPlaces>>,
    mut script: ResMut<ScriptState>,
    (capture, live_tool): (Option<Res<crate::bindings::KeyboardCapture>>, Option<Res<crate::live_tool::LiveTool>>),
) {
    let keys = keys.snapshot();
    let (Some(places), Some(rt)) = (places, script.rt.as_mut()) else { return };
    // The placed stations, for scripts' GetAvailableRadios (`fnv_extender::nvse_gaps`).
    if rt.game.gaps.radio_sites.is_none() {
        let mut sites: Vec<_> = places
            .sites
            .iter()
            .filter_map(|(&r, s)| {
                Some(fnv_extender::nvse_gaps::RadioSite {
                    station: FormId(r),
                    initially_disabled: s.initially_disabled,
                    on_pipboy: places.forms.stations.get(&s.base).is_some_and(|f| f.on_pipboy()),
                    broadcast: s.broadcast.clone()?,
                })
            })
            .collect();
        sites.sort_by_key(|s| s.station);
        rt.game.gaps.radio_sites = Some(sites);
    }
    let radio = &mut *radio;
    let mut steps: Vec<(RadioAid, &str)> = Vec::new();
    // Not while a text field has the keys or a live tool holds the controls.
    let held = capture.is_some_and(|c| c.0) || live_tool.is_some_and(|t| t.holds());
    if *state.get() == PlayState::Playing && !locks.is_some_and(|l| l.pipboy) && !held {
        if keys.just_pressed(KeyCode::BracketRight) {
            steps.push((RadioAid::Next, "key"));
        }
        if keys.just_pressed(KeyCode::BracketLeft) {
            steps.push((RadioAid::Previous, "key"));
        }
    }
    while let Some((t, _)) = radio.aids.front() {
        if *t as f64 > radio.aid_clock {
            break;
        }
        if let Some((_, aid)) = radio.aids.pop_front() {
            steps.push((aid, "test aid"));
        }
    }
    for (aid, by) in steps {
        info!("pipboy radio: {aid:?} ({by})");
        let p = &mut rt.game.radio.pipboy;
        let list = &radio.pipboy_list;
        let at = p.station.and_then(|s| places.base_of(s.0)).and_then(|b| list.iter().position(|&x| x == b)).filter(|_| p.on);
        let pick = |i: usize| places.first_transmitter(list[i]).map(FormId);
        match aid {
            RadioAid::Next | RadioAid::Previous if list.is_empty() => info!("pipboy radio: no station is received here"),
            RadioAid::Next => {
                match at {
                    Some(i) if i + 1 >= list.len() => p.on = false,
                    Some(i) => p.station = pick(i + 1),
                    None => (p.on, p.station) = (true, pick(0)),
                }
                radio.tunes += 1;
            }
            RadioAid::Previous => {
                match at {
                    Some(0) => p.on = false,
                    Some(i) => p.station = pick(i - 1),
                    None => (p.on, p.station) = (true, pick(list.len() - 1)),
                }
                radio.tunes += 1;
            }
            RadioAid::On => p.on = true,
            RadioAid::Off => p.on = false,
            RadioAid::Tune(name) => {
                let id = match u32::from_str_radix(name.trim_start_matches("0x"), 16) {
                    Ok(id) => Some(id),
                    Err(_) => rt.game.data.by_edid(&name).map(|f| f.0),
                };
                // A base names its placed station.
                let station = id.map(|i| places.first_transmitter(i).unwrap_or(i));
                match station.filter(|s| places.sites.contains_key(s)) {
                    Some(s) => (p.on, p.tune) = (true, Some(FormId(s))),
                    None => warn!("NVF_PLAY_TEST_RADIO: {name:?} is not a placed station"),
                }
            }
        }
    }
}

/// What something plays this frame.
struct Want {
    key: u32,
    station: u32,
    track: Track,
    path: String,
    level: f32,
    into: f64,
    /// A line's response: the line, the response, a song.
    response: Option<(FormId, usize, bool)>,
    /// Where it is, for panning; `None`: flat (the Pip-Boy).
    at: Option<[f32; 3]>,
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn play(
    mut commands: Commands,
    time: Res<Time<Real>>,
    settings: Res<SfxSettings>,
    mut radio: ResMut<Radio>,
    places: Option<Res<RadioPlaces>>,
    sfx: Option<Res<Sfx>>,
    voice: Res<VoiceState>,
    mut script: ResMut<ScriptState>,
    mut sim: ResMut<SimState>,
    (loc, state, paused, pw, table, loading): (Res<Location>, Res<State<PlayState>>, Res<Paused>, Res<PlayWorld>, Res<TableStation>, Option<Res<crate::loading::Loading>>),
    (player, intro, mut cover, volumes): (Option<Res<Player>>, Option<Res<crate::intro::Intro>>, Option<ResMut<crate::sound_cover::SoundCover>>, Option<Res<crate::audio_out::SoundVolumes>>),
    data: Option<Res<nvf_assets::GameData>>,
    (mut assets, mut panned): (ResMut<Assets<RadioSound>>, ResMut<Assets<Panned<RadioSound>>>),
    // The sinks held with the radios: not those fading out after a stop (audio_out).
    (sinks, mut placed): (Query<(Entity, &AudioSink), (With<RadioEntity>, Without<Retiring>)>, Query<&mut SoundAt, With<RadioEntity>>),
    (tweaks, second, music): (Option<Res<crate::tweaks::TweakSettings>>, Option<Res<SecondListener>>, Option<Res<crate::music::MusicSettings>>),
    (mut shared, mates, mut pipeline): (Option<ResMut<crate::coop_audio::SharedAudio>>, Option<Res<crate::coop_mates::SocialMates>>, Option<ResMut<crate::audio_decide::AudioPipeline>>),
) {
    let second = second.as_deref();
    // The player's tweak turns the radio down in a conversation [design: docs/design/tweaks.md].
    let talk = if *state.get() == PlayState::Dialogue { tweaks.as_ref().map_or(1.0, |t| t.dialogue_radio_volume) } else { 1.0 };
    let (Some(places), Some(sfx), Some(player), Some(data)) = (places, sfx, player, data) else { return };
    let Some(bank) = voice.bank.clone() else { return };
    let Some(rt) = script.rt.as_mut() else { return };
    let radio = &mut *radio;
    // A film with `muteAudio 0` leaves the world's radios playing (`crate::intro`).
    let film_keeps = intro.as_deref().and_then(|i| i.film_keeps_world_sound());
    let menu_held = crate::intro::world_sound_held(paused.0, film_keeps);
    let held = menu_held || *state.get() == PlayState::Loading;
    if !held {
        radio.clock += time.delta_secs_f64();
        radio.aid_clock += time.delta_secs_f64();
    }
    // Held by a travel's loading screen alone: the Pip-Boy's own sounds go on.
    let travelling = held && !menu_held && loading.as_ref().is_some_and(|l| l.moves_player());
    let eye = player.eye();
    let space = Space::of(&loc);
    if radio.space != Some(space) {
        // The Pip-Boy goes with the player.
        for (_, p) in radio.playing.extract_if(|&k, _| k != PIPBOY && k != PIPBOY_STATIC) {
            stop_sound(&mut commands, p.entity, StopReason::Radio);
        }
        radio.space = Some(space);
    }
    // Received at the player's place, not at the body's eye: that is still the place left's
    // in the frame a travel arrives, and a station would be lost for it.
    let here = [player.feet[0], player.feet[1], player.feet[2] + player.eye_height];
    if loc.interior.is_none() {
        radio.outdoors = Some((loc.world, here));
    }
    let listener = Listener {
        world: loc.world,
        interior: loc.interior,
        position: radio.outdoors.filter(|(w, _)| *w == loc.world).map_or(here, |(_, p)| p),
        // Tale of Two Wastelands' radio fix: a child worldspace hears its parent's stations.
        parent: rt.game.small.ttw_radio_fix.then(|| pw.index.worldspaces.get(&loc.world).and_then(|w| w.parent)).flatten(),
    };
    let volume = settings.volume.max(0.0) * talk;
    // Play Music off: the stations' songs are silent, their talk is not (#8455).
    let music_on = music.as_ref().is_none_or(|m| m.play);
    if radio.songs_silent == music_on {
        radio.songs_silent = !music_on;
        let songs = radio.playing.values().filter(|p| p.song).count();
        if music_on {
            info!("radio: Play Music on: the stations' songs are heard again ({songs} playing now)");
        } else {
            info!("radio: Play Music off: the stations' songs are silent and go on unheard, their talk is heard ({songs} playing now)");
        }
    }
    let static_sound = radio.static_sound.get_or_insert_with(|| sfx.forms.sounds.values().find(|s| s.edid.as_deref() == Some(STATIC_SOUND)).cloned()).clone();

    // Receivers of this place switched on or off since the last frame.
    for r in places.receivers.get(&space).map_or(&[][..], Vec::as_slice) {
        let n = rt.game.radio_switches(FormId(r.ref_id));
        if radio.switched.get(&r.ref_id).copied().unwrap_or(0) != n {
            radio.switched.insert(r.ref_id, n);
            let on = rt.game.radio_on(FormId(r.ref_id)) != places.starts_on(r.base);
            info!("radio: {:08X} ({}) switched {}", r.ref_id, name(&places, r.station), if on { "on" } else { "off" });
        }
    }

    let follows = shared.as_deref().is_some_and(|s| s.follows_host());
    if !follows {
        radio.release_host_lines();
    }
    // Conversations scripts started.
    for (station_ref, topic) in rt.game.take_radio_conversations() {
        if follows {
            info!("radio: StartRadioConversation on {station_ref} left to the host's game (co-op)");
            continue;
        }
        let Some(base) = places.base_of(station_ref.0) else {
            warn!("radio: StartRadioConversation on {station_ref}, which is not a placed station");
            continue;
        };
        if radio.takes_conversation(&sim, &places, base) {
            radio.programmes.entry(base).or_default().pending = Some(topic);
        }
    }

    // A guest's stations are enabled as the host's world has them.
    let host_stations: Option<BTreeSet<u32>> = shared.as_deref().filter(|s| s.follows_host()).and_then(|s| s.host_stations.clone());
    let host_enabled = host_stations.as_ref();

    // Transmitters scripts switched since the last frame.
    for (base, now) in transmitters_switched(&sim, &places, host_enabled, &mut radio.transmitting) {
        let from: Vec<String> = now.iter().map(|&r| reach(&places, r)).collect();
        info!("radio: {} broadcasts from {} now", name(&places, base), if from.is_empty() { "no transmitter".into() } else { from.join(", ") });
    }

    // The Pip-Boy: its list, a script's tuning, and its station.
    if let Some(sh) = shared.as_deref_mut().filter(|s| s.on && s.host) {
        sh.stations_out = Some(places.transmitters.values().flatten().copied().filter(|&r| enabled(&sim, &places, None, r)).collect());
    }
    let received_now = pipboy_list(&sim, &places, host_enabled, &listener, None);
    radio.received_once.extend(received_now.iter().copied());
    // Turned on without a station: the first received here (not one only kept on the list).
    let first_received = received_now.first().copied();
    radio.pipboy_list = if rt.game.tweaks.select_unavailable_radios { pipboy_list(&sim, &places, host_enabled, &listener, Some(&radio.received_once)) } else { received_now };
    if radio.logged_list.as_ref() != Some(&radio.pipboy_list) {
        info!("pipboy radio: stations received: {}", radio.pipboy_list.iter().map(|&b| name(&places, b)).collect::<Vec<_>>().join(", "));
        radio.logged_list = Some(radio.pipboy_list.clone());
    }
    // The player's tweak: radiation taken now brings static into the Pip-Boy's radio,
    // whole at `RADS_FOR_FULL_STATIC` a second, never all of it [design: docs/design/tweaks.md].
    let rad_static = if rt.game.tweaks.radiation_radio_static { (rt.game.radiation().rate / RADS_FOR_FULL_STATIC).clamp(0.0, 1.0) as f32 * MAX_RAD_STATIC } else { 0.0 };
    let pip = &mut rt.game.radio.pipboy;
    // Defensive guard: a synthetic Code Mods 0.4 station ID is UI-only and must never
    // remain in vanilla Pip-Boy state or reach `sim.world` / save persistence.
    if pip.station.is_some_and(|s| is_codemod_radio_synth_id(s.0)) {
        pip.station = None;
    }
    if let Some(t) = pip.tune.take() {
        if !is_codemod_radio_synth_id(t.0) && received(&sim, &places, host_enabled, t.0, &listener).is_some() {
            pip.station = Some(t);
            radio.script_tunes += 1;
        } else {
            radio.refused += 1;
            info!("pipboy radio: {} cannot be tuned to here (disabled or out of range)", places.base_of(t.0).map_or(t.to_string(), |b| name(&places, b)));
        }
    }
    if pip.on && pip.station.is_none() {
        pip.station = first_received.and_then(|b| places.first_transmitter(b)).map(FormId);
    }
    // A station is a base; the Pip-Boy follows it from one transmitter to another (#9937).
    if let Some(s) = pip.station {
        let best = places.base_of(s.0).and_then(|b| clearest(&sim, &places, host_enabled, b, Some(s.0), &listener));
        pip.station = Some(best.map_or(s, |(r, _)| FormId(r)));
    }
    let pip_station = pip.station.filter(|_| pip.on).and_then(|s| Some((s, places.base_of(s.0)?)));
    let pip_share = pip_station.and_then(|(s, _)| received(&sim, &places, host_enabled, s.0, &listener)).map(|share| share.max(rad_static));
    let logged = (pip.on, pip.station, pip_share.is_some());
    if radio.logged_pipboy != Some(logged) {
        match pip_station {
            None => info!("pipboy radio: off"),
            Some((_, b)) if pip_share.is_some() => {
                info!("pipboy radio: on, tuned to {} (static {:.0} %)", name(&places, b), pip_share.unwrap_or(0.0) * 100.0)
            }
            Some((_, b)) => info!("pipboy radio: on, tuned to {}, which is not received here: silent", name(&places, b)),
        }
        radio.logged_pipboy = Some(logged);
    }
    // The station the Pip-Boy goes on with behind a travel's loading screen.
    let carried = pip_station.filter(|_| travelling && settings.play && table.0.is_none() && pip_share.is_some()).map(|(_, base)| base);
    if let Some(base) = carried {
        radio.run_through_travel(base, time.delta_secs_f64());
    }
    if radio.through_travel != carried.is_some() {
        radio.through_travel = carried.is_some();
        if let Some(base) = carried {
            info!("pipboy radio: {} goes on through the loading screen", name(&places, base));
        }
    }
    let now = radio.clock;

    // Everything that plays a station now: (key, station base, gain by distance, Pip-Boy,
    // where it is: `None` for the Pip-Boy, which is not panned).
    let mut heard: Vec<(u32, u32, f32, bool, Option<[f32; 3]>)> = Vec::new();
    // At the poker table only its station is heard.
    let table = table.0.filter(|_| settings.play);
    if let Some(base) = table {
        if places.transmitters.contains_key(&base) {
            heard.push((TABLE, base, 1.0, false, None));
        } else if radio.reported.insert(format!("table {base:08X}")) {
            warn!("radio: the poker table's station {base:08X} is not a placed station: silent");
        }
    }
    let receivers = if settings.play && table.is_none() { places.receivers.get(&space).map_or(&[][..], Vec::as_slice) } else { &[] };
    for r in receivers {
        let t = template(&places, &sfx, r.station, Some(r.base));
        // The nearer listener's distance (split screen's player 2 too).
        let d = heard_distance(eye, second, r.position);
        let playing = radio.playing.contains_key(&r.ref_id);
        if d >= t.max_distance * if playing { LEAVE } else { 1.0 } {
            continue;
        }
        let id = FormId(r.ref_id);
        let g = &rt.game;
        if g.extra.get(&id).is_some_and(|e| e.destroyed) {
            if radio.silent.insert(r.ref_id) {
                info!("radio: {:08X} ({}) is destroyed: silent", r.ref_id, name(&places, r.station));
            }
            continue;
        }
        let on = g.radio_on(id) != places.starts_on(r.base);
        if !on || !sim.world.is_enabled(id).unwrap_or(!r.initially_disabled) || !places.transmitters.contains_key(&r.station) {
            continue;
        }
        heard.push((r.ref_id, r.station, heard_gain(&t, eye, second, r.position), false, Some(r.position)));
    }
    if settings.play && table.is_none() {
        for (&actor, &station_ref) in &rt.game.radio.npc_radios {
            let Some(base) = places.base_of(station_ref.0) else { continue };
            let Some(s) = sim.world.peek(actor) else { continue };
            // A dead actor broadcasts nothing (#8292): the Enclave eyebots' radio is an
            // ability (EnclaveBroadcastEffectSCRIPT) that starts it while not dead and
            // stops it only when the effect ends, which a death does not do here
            // [hypothesis: the original's eyebots fall silent; docs/spec-notes/radio.md].
            if rt.game.is_dead(actor) {
                if radio.npc_silent.insert(actor.0) {
                    info!("radio: {actor} is dead: its {} (SetNPCRadio) is silent", name(&places, base));
                }
                continue;
            }
            let here = match (space, s.cell) {
                (Space::Interior(c), Some(cell)) => c == cell.0,
                (Space::World(w), Some(cell)) => pw.index.cells.get(&cell.0).and_then(|c| c.world) == Some(w),
                _ => false,
            };
            let t = template(&places, &sfx, base, None);
            let d = heard_distance(eye, second, s.pos);
            if !here || !s.enabled() || d >= t.max_distance {
                continue;
            }
            if radio.npc_heard.insert(actor.0) {
                info!("radio: {actor} plays {} (SetNPCRadio)", name(&places, base));
            }
            heard.push((actor.0, base, heard_gain(&t, eye, second, s.pos), false, Some(s.pos)));
        }
        if let (Some((_, base)), Some(share)) = (pip_station, pip_share) {
            heard.push((PIPBOY, base, 1.0 - share, true, None));
        }
        // The other co-op players' Pip-Boys, from their bodies (`crate::coop_audio`); not
        // one tuned to the station this Pip-Boy plays.
        let own = pip_station.filter(|_| pip_share.is_some()).map(|(_, b)| b);
        if let (Some(sh), Some(m)) = (shared.as_deref(), mates.as_deref()) {
            for mate in m.mates.iter().filter(|m| m.here && !m.lost) {
                let Some(&base) = sh.pipboys.get(&mate.id) else { continue };
                if Some(base) == own || !places.transmitters.contains_key(&base) {
                    continue;
                }
                let at = [mate.feet[0], mate.feet[1], mate.feet[2] + crate::coop_audio::PIPBOY_HEIGHT];
                let dist = crate::combat::distance(at, eye);
                let gain = crate::coop_audio::pipboy_gain(dist);
                // Logged when the gain moves by a tenth, so a walk out and back reads in the log.
                let step = (gain * 10.0).round() as i32;
                if radio.mate_gain_logged.insert(mate.id, step) != Some(step) {
                    info!("co-op radio: player {}'s Pip-Boy heard at {dist:.0} units, gain {gain:.2}", u16::from(mate.id) + 1);
                }
                if gain > 0.0 {
                    heard.push((MATE_PIPBOY - u32::from(mate.id), base, gain, false, Some(at)));
                }
            }
        }
    }
    if let Some(sh) = shared.as_deref_mut() {
        sh.heard = heard.iter().map(|h| h.1).collect();
        sh.pipboy = shared_pipboy(pip_station.map(|(_, b)| b), pip_share.is_some());
    }
    // Heard at all: on, tuned to a station received here, sound on, not at the poker table.
    let pip_heard = settings.play && settings.volume > 0.0 && table.is_none() && pip_station.is_some() && pip_share.is_some();
    let radio_volume = volumes.as_ref().map_or(1.0, |v| v.get(SoundCategory::Radio));

    // The Skip Radio Song key: the Pip-Boy's station, received, ends its line now, so the
    // line's end script runs and the station's own order picks the next. Not a
    // conversation a script started (quests wait on those) [design: docs/design/tweaks.md].
    if std::mem::take(&mut radio.skip) {
        match pip_station.filter(|_| pip_share.is_some()) {
            Some((_, base)) => {
                if radio.itr_injected.as_ref().is_some_and(|inj| inj.station == base) {
                    rt.game.other.itr.radio_skips = rt.game.other.itr.radio_skips.saturating_add(1);
                } else {
                    let p = radio.programmes.entry(base).or_default();
                    let conversation = p.conversation;
                    match p.on_air.as_mut().filter(|_| !conversation) {
                        Some(on) => {
                            skip_to_end(on, now);
                            info!("pipboy radio: {} skips {} (Skip Radio Song)", name(&places, base), on.info);
                        }
                        None => info!("pipboy radio: nothing to skip on {}", name(&places, base)),
                    }
                }
            }
            None => info!("pipboy radio: nothing to skip (off or not received)"),
        }
    }

    // Drain ITR's ChangeRadioTrack skip counter, PlayRadioFile immediate playback,
    // QueueRadioTrack queue, and SetRadioQueueLoop switch [design].
    if follows {
        // On a co-op guest the Pip-Boy follows the host's station, so clear any active
        // injected track and drop guest-side queue/skip state [design].
        radio.itr_injected = None;
        rt.game.other.itr.radio_skips = 0;
        rt.game.other.itr.radio_play_now = None;
        rt.game.other.itr.radio_queue.clear();
    } else if !held {
        let pip_base = pip_station.filter(|_| pip_share.is_some()).map(|(_, b)| b);
        let vfs = &data.vfs;
        step_itr_radio(radio, &mut rt.game, pip_base, now, |r, path| r.itr_track_length(vfs, path));
    }

    // The programmes move on: of the stations heard, of every station heard before, and
    // of those a script started a conversation on.
    let mut stations: BTreeSet<u32> = heard.iter().map(|h| h.1).collect();
    stations.extend(radio.programmes.keys().copied());
    if let Some(sh) = shared.as_deref().filter(|s| s.on && s.host) {
        stations.extend(sh.asked.keys().copied().filter(|b| places.transmitters.contains_key(b)));
    }
    // A guest takes the line of every station the host says one for, heard here yet or not.
    if let Some(sh) = shared.as_deref().filter(|s| s.follows_host()) {
        stations.extend(sh.lines.keys().copied().filter(|b| places.transmitters.contains_key(b)));
    }
    // A guest's stations say the host's lines (`crate::coop_audio`).
    let host_now = shared.as_deref().and_then(|s| s.now(time.elapsed_secs_f64()));
    if let (true, Some(sh), Some(host_now)) = (follows, shared.as_deref(), host_now) {
        if !held {
            for &st in &stations {
                let Some(line) = sh.lines.get(&st).copied() else { continue };
                // Each line the host sends is taken once; one already over is not. A copy
                // of it that is still on the air keeps being held to the host's point, as a
                // pause, a loading screen or a clock resync moves the two apart after it
                // was first taken.
                let seen = radio.adopted.get(&st) == Some(&line);
                radio.adopted.insert(st, line);
                let into = host_now - line.started;
                let p = radio.programmes.entry(st).or_default();
                // A pending local choice cannot replace the host’s programme.
                p.coming = None;
                let same = p.on_air.as_ref().is_some_and(|on| on.info.0 == line.info && on.part == usize::from(line.part));
                match take_line(seen, same, p.on_air.as_ref().map(|on| on.started), now, into) {
                    Take::Resync(d) => {
                        // The guest's own copy of the line (started before the host's clock was
                        // known, or on its own) moves to the host's point, and what plays it
                        // starts again there.
                        if let Some(on) = p.on_air.as_mut() {
                            info!("co-op radio: {} moved {d:+.1} s to the host's point", name(&places, st));
                            on.started = now - into;
                            radio.reseek.insert(st);
                        }
                        continue;
                    }
                    Take::Keep => continue,
                    Take::Put => {}
                }
                put_on_air(radio, &places, &rt.game, &sfx, &bank, &data.vfs, st, FormId(line.topic), FormId(line.info), now - into);
                let p = radio.programmes.entry(st).or_default();
                if let Some(on) = p.on_air.as_mut() {
                    on.part = usize::from(line.part).min(on.parts.len() - 1);
                    if into >= on.parts[on.part].seconds {
                        // Over already here: the host's next line comes.
                        p.on_air = None;
                        continue;
                    }
                }
                info!("co-op radio: {} from the host: {} part {} at {into:.1} s", name(&places, st), FormId(line.info), line.part);
            }
        }
    }
    if !held && follows {
        // The host's line plays out; the next comes from the host.
        for &st in &stations {
            let p = radio.programmes.entry(st).or_default();
            if let Some(on) = p.on_air.as_mut() {
                let secs = on.parts[on.part].seconds;
                if now >= on.started + secs {
                    if on.part + 1 < on.parts.len() {
                        on.started += secs;
                        on.part += 1;
                    } else {
                        p.on_air = None;
                    }
                }
            }
            // A host skip can end a line well before this copy would finish.
            p.follow_quiet(shared.as_deref().is_some_and(|s| s.quiet.contains(&st)));
        }
    }
    if !held && !follows {
        for &st in &stations {
            let Some(sref) = speaker(&sim, &places, host_enabled, st) else { continue };
            let station_ref = FormId(sref);
            let broadcasting = with_world(rt, &mut sim, |rt| rt.game.broadcasting(station_ref));
            for _ in 0..8 {
                let p = radio.programmes.entry(st).or_default();
                if let Some(topic) = p.pending.take() {
                    if p.conversation && (p.on_air.is_some() || p.coming.is_some()) {
                        radio.conversations_ignored += 1;
                        info!("radio: {} is still saying a conversation: StartRadioConversation not taken", name(&places, st));
                    } else {
                        let coming = p.coming.take().map(|c| c.info);
                        if let Some(info) = p.on_air.take().map(|on| on.info).or(coming) {
                            info!("radio: {} interrupted at {info} for a conversation", name(&places, st));
                        }
                        let next = with_world(rt, &mut sim, |rt| {
                            let n = rt.game.radio_start(station_ref, topic);
                            if let Some((_, info)) = n {
                                rt.game.radio_line_begins(station_ref, info);
                            }
                            n
                        });
                        match next {
                            Some((topic, info)) => {
                                radio.conversations += 1;
                                info!("radio: {} starts a conversation (StartRadioConversation)", name(&places, st));
                                radio.programmes.entry(st).or_default().conversation = true;
                                say(radio, &places, &rt.game, &sfx, &bank, &data.vfs, st, topic, info, now);
                                continue;
                            }
                            None => info!("radio: {} has nothing to say for StartRadioConversation", name(&places, st)),
                        }
                    }
                }
                let p = radio.programmes.entry(st).or_default();
                if let Some(coming) = p.coming.as_mut() {
                    let Some(songs) = check_ready(&mut coming.reading) else { break };
                    let (topic, info) = (coming.topic, coming.info);
                    // Heard from its first sound, however long its files took.
                    let start = if now - coming.start > JOIN { now } else { coming.start };
                    p.coming = None;
                    radio.keep(songs);
                    put_on_air(radio, &places, &rt.game, &sfx, &bank, &data.vfs, st, topic, info, start);
                    continue;
                }
                if let Some(on) = p.on_air.as_mut() {
                    let secs = on.parts[on.part].seconds;
                    if now < on.started + secs {
                        break;
                    }
                    if on.part + 1 < on.parts.len() {
                        on.started += secs;
                        on.part += 1;
                        continue;
                    }
                    let (info, ended) = (on.info, on.started + secs);
                    p.on_air = None;
                    p.wait_until = ended + GAP;
                    with_world(rt, &mut sim, |rt| rt.game.radio_line_ends(station_ref, info));
                    continue;
                }
                if now < p.wait_until {
                    break;
                }
                let (last, conversation) = (p.last, p.conversation);
                let (next, ended) = with_world(rt, &mut sim, |rt| {
                    let mut n = None;
                    if conversation {
                        n = last.and_then(|l| rt.game.radio_follow(station_ref, l));
                    }
                    let ended = conversation && n.is_none();
                    if n.is_none() && broadcasting {
                        n = rt.game.radio_next(station_ref, if conversation { None } else { last });
                    }
                    if let Some((_, info)) = n {
                        rt.game.radio_line_begins(station_ref, info);
                    }
                    (n, ended)
                });
                let p = radio.programmes.entry(st).or_default();
                if ended {
                    p.conversation = false;
                    info!("radio: {} ends its conversation{}", name(&places, st), if broadcasting { "" } else { ": silent" });
                }
                let Some((topic, info)) = next else {
                    p.wait_until = now + if broadcasting { RETRY } else { GAP };
                    break;
                };
                let start = line_start(last.is_some(), p.wait_until, now);
                say(radio, &places, &rt.game, &sfx, &bank, &data.vfs, st, topic, info, start);
            }
            let p = radio.programmes.entry(st).or_default();
            p.quiet = !broadcasting && !p.conversation && p.on_air.is_none() && p.coming.is_none();
        }
        // The host's lines, for the guests (`crate::coop_audio`).
        if let (Some(sh), Some(host_now)) = (shared.as_deref_mut().filter(|s| s.on && s.host), host_now) {
            for (&st, p) in &radio.programmes {
                if let Some(on) = p.on_air.as_ref().filter(|_| !p.quiet) {
                    let topic = radio.topics.get(&st).copied().unwrap_or(0);
                    let line = crate::coop_audio::HostLine { topic, info: on.info.0, part: on.part as u8, started: host_now - (now - on.started) };
                    sh.lines_out.push((st, line));
                }
            }
            sh.quiet_out = Some(radio.programmes.iter().filter(|(_, p)| p.quiet).map(|(&st, _)| st).collect());
        }
    }

    // What each plays: the station's part, joining it where it has got to, else the
    // station's loop (the Pip-Boy: static).
    let mut wants: Vec<Want> = Vec::new();
    let loop_of = |st: u32| places.forms.stations.get(&st).and_then(|s| s.looping).and_then(|id| sfx.forms.sounds.get(&FormId(id))).cloned();
    for &(key, st, dgain, pipboy, at) in &heard {
        // The station runs on behind the loading screen, a held receiver of it does not: it
        // stops, and joins the station again where that has got to.
        if carried == Some(st) && !pipboy {
            continue;
        }
        if pipboy {
            if let Some(inj) = radio.itr_injected.as_ref().filter(|inj| inj.station == st) {
                wants.push(Want {
                    key,
                    station: st,
                    track: Track::Injected { seq: inj.seq, path: inj.vfs_path.clone() },
                    path: inj.vfs_path.clone(),
                    level: dgain * tweaks.as_ref().map_or(1.0, |t| t.radio_music_volume),
                    into: (now - inj.started).max(0.0),
                    response: None,
                    at,
                });
                continue;
            }
        }
        let p = radio.programmes.get(&st);
        match p.and_then(|p| p.on_air.as_ref()) {
            Some(on) => {
                let part = &on.parts[on.part];
                // The Pip-Boy and the table play the song's own (stereo) file.
                let Some(path) = (if pipboy || key == TABLE { part.stereo.clone() } else { part.path.clone() }) else { continue };
                wants.push(Want {
                    key,
                    station: st,
                    track: Track::Line { info: on.info, part: on.part },
                    path,
                    // The player's tweak sets songs and talk apart [design: docs/design/tweaks.md].
                    level: part.gain * dgain * tweaks.as_ref().map_or(1.0, |t| if part.song { t.radio_music_volume } else { t.radio_talk_volume }),
                    into: now - on.started,
                    response: Some((on.info, part.response, part.song)),
                    at,
                });
            }
            None if p.is_some_and(|p| p.quiet) => {
                let s = if pipboy { static_sound.clone() } else { loop_of(st) };
                let Some(s) = s else { continue };
                let Some(path) = sound_path(&s) else { continue };
                wants.push(Want { key, station: st, track: Track::Loop(path.clone()), path, level: static_gain(&s) * dgain, into: 0.0, response: None, at });
            }
            // Between two lines.
            None => {}
        }
    }
    if let (Some((_, base)), Some(share), Some(s)) = (pip_station, pip_share.filter(|&x| x > 0.0 && settings.play && table.is_none()), static_sound.as_ref()) {
        if let Some(path) = sound_path(s) {
            wants.push(Want { key: PIPBOY_STATIC, station: base, track: Track::Loop(path.clone()), path, level: static_gain(s) * share, into: 0.0, response: None, at: None });
        }
    }

    let reseek = std::mem::take(&mut radio.reseek);
    let mut sounding: HashSet<u32> = HashSet::new();
    let cover_now = std::time::Instant::now();
    for w in &mut wants {
        let injected = matches!(w.track, Track::Injected { .. });
        let song = w.response.is_some_and(|(_, _, song)| song) || injected;
        let gain = w.level * volume * heard_part(song, music_on);
        sounding.insert(w.key);
        // A radio at a place, heard at the listener (`crate::sound_cover`).
        if let (Some(at), Some(cover), true) = (w.at, cover.as_deref_mut(), settings.play) {
            let eye = player.eye();
            let d = ((at[0] - eye[0]).powi(2) + (at[1] - eye[1]).powi(2) + (at[2] - eye[2]).powi(2)).sqrt();
            cover.note(Some(crate::sound_cover::SoundCover::key(crate::sound_cover::RADIO_KIND, u64::from(w.key))), w.level, d, crate::sound_cover::LOOP_HOLD, cover_now);
        }
        if let Some(p) = radio.playing.get(&w.key) {
            if p.track == w.track && !reseek.contains(&w.station) {
                p.level.store(gain.to_bits(), Ordering::Relaxed);
                // An actor playing a station moves.
                if let (Some(at), Ok(mut s)) = (w.at, placed.get_mut(p.entity)) {
                    if s.at != at {
                        s.at = at;
                    }
                }
                continue;
            }
            stop_sound(&mut commands, p.entity, StopReason::Radio);
            radio.playing.remove(&w.key);
        }
        if held && !(carried.is_some() && matches!(w.key, PIPBOY | PIPBOY_STATIC)) {
            continue;
        }
        let looping = matches!(w.track, Track::Loop(_));
        // Tried again next frame while the file is being read.
        let crate::file_bytes::Got::Ready(Some(bytes)) = radio.fetch(&data.vfs, &w.path) else { continue };
        // Open and seek on the IO pool. A resync invalidates the previous seek.
        let opening = radio.opening.get_mut(&w.key).filter(|o| !reseek.contains(&w.station) && o.0 == w.track && Arc::ptr_eq(&o.2, &bytes));
        let Some((_, from, _, opening)) = opening else {
            let from = if w.into > JOIN { w.into } else { 0.0 };
            let (file, start) = (bytes.clone(), Duration::from_secs_f64(from));
            radio.opening.insert(w.key, (w.track.clone(), from, bytes, Opening::by(move || open_at(&file, start))));
            continue;
        };
        let Some(opened) = opening.ready() else { continue };
        let from = *from;
        radio.opening.remove(&w.key);
        let Some((sound, level)) = opened.map(|d| RadioSound::opened(bytes, d, Duration::from_secs_f64(from), looping)) else {
            if radio.reported.insert(w.path.clone()) {
                warn!("radio: {}: not decoded", w.path);
            }
            radio.files.mark_broken(w.path.clone());
            continue;
        };
        level.store(gain.to_bits(), Ordering::Relaxed);
        let meter = sound.meter.clone();
        let sound_id = crate::audio_decide::next_sound_id();
        let radio_info = crate::audio_decide::SoundInfo {
            id: sound_id,
            form: Some(fnv_sim::FormId(w.station)),
            path: w.path.clone(),
            category: "radio".to_string(),
            source: None,
            position: w.at,
            looping,
            reverb_control: 100,
            min_distance: 0.0,
            max_distance: 1500.0,
            distance_gain: gain,
        };
        let radio_params = crate::audio_decide::decide(
            &radio_info,
            &crate::audio_decide::DecideCtx {
                room_preset: sfx.room_reverb.clone(),
                room_wet_scale: sfx.room_reverb_wet_scale,
                reverb_enabled: settings.reverb,
                voice_reverb_enabled: false,
                occlusion_muffle: 0.0,
                is_voice: false,
                is_placed: w.at.is_some(),
                skip_reverb: true,
                initial_decision: None,
                category_rules: pipeline.as_deref().map(|p| &p.category_rules),
            },
        );
        let entity = match w.at {
            // Panned where the receiver or actor is (`crate::sfx`).
            Some(at) => {
                let at = SoundAt::new(at, Some(&player), second);
                let ctrl = at.pan.clone();
                let handle = panned.add(Panned {
                    reverb: radio_params.reverb.clone(),
                    ..Panned::new(sound, ctrl.clone())
                });
                let e = commands.spawn((AudioPlayer::<Panned<RadioSound>>(handle), PlaybackSettings::DESPAWN, at, RadioEntity, SoundCategory::Radio, crate::audio_decide::SoundEntityId(sound_id))).id();
                if let Some(pipe) = pipeline.as_deref_mut() {
                    pipe.register_started(e, radio_info, ctrl, &radio_params, false);
                }
                e
            }
            None => commands.spawn((AudioPlayer::<RadioSound>(assets.add(sound)), PlaybackSettings::DESPAWN, RadioEntity, SoundCategory::Radio, crate::audio_decide::SoundEntityId(sound_id))).id(),
        };
        let who = match w.key {
            PIPBOY => "the Pip-Boy".to_string(),
            PIPBOY_STATIC => "the Pip-Boy's static".to_string(),
            TABLE => "the poker table".to_string(),
            k if k <= MATE_PIPBOY && k > MATE_PIPBOY - 256 => format!("player {}'s Pip-Boy", MATE_PIPBOY - k + 1),
            k => format!("{k:08X}"),
        };
        let what = match (&w.track, w.response) {
            (Track::Line { .. }, Some((_, r, _))) => format!("response {r}"),
            _ => "loop".to_string(),
        };
        info!(
            "radio: {who} tuned to {} playing {}{} ({what}, gain {gain:.3})",
            name(&places, w.station),
            w.path,
            if from > 0.0 { format!(" from {from:.1} s") } else { String::new() },
        );
        match w.key {
            PIPBOY => radio.pipboy_parts += 1,
            PIPBOY_STATIC | TABLE => {}
            k if k <= MATE_PIPBOY && k > MATE_PIPBOY - 256 => {}
            k if rt.game.radio.npc_radios.contains_key(&FormId(k)) => {}
            k => {
                radio.heard.insert(k);
            }
        }
        if song && !music_on {
            radio.songs_unheard += 1;
        }
        if looping {
            radio.loops += 1;
        }
        radio.playing.insert(w.key, Playing {
            entity, level, meter, file: std::mem::take(&mut w.path), track: w.track.clone(),
            song, injected, station: w.station,
        });
    }
    // The Pip-Boy station's loudness as played, for the exit summary (#1077).
    if let Some((song, loud)) = radio.playing.get(&PIPBOY).map(|p| (p.song, f32::from_bits(p.meter.load(Ordering::Relaxed)) * f32::from_bits(p.level.load(Ordering::Relaxed)))).filter(|(_, l)| *l > 0.0) {
        let slot = &mut radio.loudness[usize::from(!song)];
        slot.0 += f64::from(loud);
        slot.1 += 1;
    }
    radio.opening.retain(|r, _| sounding.contains(r));
    radio.playing.retain(|r, p| {
        let keep = sounding.contains(r);
        if !keep {
            stop_sound(&mut commands, p.entity, StopReason::Radio);
        }
        keep
    });
    // The Pip-Boy plays its station for the music while one of that station's lines or
    // songs is heard (not static alone, not a line without a file, not one at no level),
    // bridged over the gaps; not while it is held (the Esc menu, a loading screen it does
    // not go on through), its clock standing still. Read after what no longer sounds was
    // let go, so a line of the station tuned away from is not credited to the new one.
    let tuned = pip_station.filter(|_| pip_heard);
    // Muted outright even between lines: no sound, the Radio volume or the conversation
    // tweak at 0, or the station all static.
    let muted = volume <= 0.0 || radio_volume <= 0.0 || pip_share.is_some_and(|s| s >= 1.0);
    let line_gain = pipboy_line_gain(&radio.playing, tuned, radio_volume);
    if !held {
        let active_tuning = tuned.filter(|_| !muted && table.is_none());
        let track = if settings.play && volume > 0.0 {
            active_radio_track(&rt.game, active_tuning, |base| speaker(&sim, &places, host_enabled, base), &wants, &radio.playing, radio_volume, music_on)
        } else {
            None
        };
        with_world(rt, &mut sim, |rt| {
            let next_track = track.map(|(station, form, file, _)| ((form != FormId(0)).then_some(form), file, Some(station)));
            let unchanged = match (&rt.game.other.itr.radio_playing, next_track) {
                (None, None) => true,
                (Some(cur), Some((t, f, s))) => cur.track == t && cur.station == s && cur.file == f,
                _ => false,
            };
            if !unchanged {
                rt.game.set_radio_playing(next_track.map(|(t, f, s)| fnv_extender::nvse_itr1::RadioPlaying {
                    track: t,
                    file: f.to_owned(),
                    station: s,
                }));
            }
            rt.game.report_itr_radio_track(track);
        });
    }
    radio.pipboy_line_at = pipboy_line_seen(radio.pipboy_line_at, tuned.map(|(s, _)| s), line_gain, muted, now);
    radio.pipboy_playing = pipboy_holds_music(tuned.map(|(s, _)| s), held && carried.is_none(), radio_volume, radio.pipboy_line_at, now);
    for (e, sink) in &sinks {
        match (held && !(travelling && radio.is_pipboys(e)), sink.is_paused()) {
            (true, false) => sink.pause(),
            (false, true) => sink.play(),
            _ => {}
        }
    }
}

/// Normalize an ITR radio file path (relative to `Data\Sound\`) to a VFS path under `sound\` [design].
fn itr_radio_vfs_path(raw: &str) -> String {
    let norm = raw.trim().trim_start_matches(['\\', '/']).replace('/', "\\");
    if norm.get(..6).is_some_and(|prefix| prefix.eq_ignore_ascii_case("sound\\")) {
        norm
    } else {
        format!("sound\\{norm}")
    }
}

/// Outcome of probing an ITR-injected audio file's duration in the VFS [design].
#[derive(Debug, Clone, Copy, PartialEq)]
enum ItrTrackLength {
    /// Decoded duration in seconds.
    Ready(f64),
    /// Its read or its measuring is still in flight.
    Pending,
    /// Asset is missing from VFS or could not be decoded.
    Missing,
}

impl Radio {
    /// Drop any active ITR-injected track (called on save load so a track from before
    /// the load does not keep playing) [design].
    pub(crate) fn clear_itr_injected(&mut self) {
        self.itr_injected = None;
    }

    fn itr_track_length(&mut self, vfs: &Arc<fnv_vfs::Vfs>, path: &str) -> ItrTrackLength {
        if let Some(&secs) = self.lengths.get(path) {
            return secs.map_or(ItrTrackLength::Missing, ItrTrackLength::Ready);
        }
        match self.fetch(vfs, path) {
            crate::file_bytes::Got::Pending => ItrTrackLength::Pending,
            crate::file_bytes::Got::Ready(None) => ItrTrackLength::Missing,
            crate::file_bytes::Got::Ready(Some(bytes)) => {
                // Measured on the IO pool, as a station's songs are ([`measure`]).
                let measuring = self.measuring.entry(path.to_string()).or_insert_with(|| {
                    let path = path.to_string();
                    IoTaskPool::get_or_init(TaskPool::default).spawn(async move { seconds_of(&path, &bytes) })
                });
                let Some(secs) = check_ready(measuring) else { return ItrTrackLength::Pending };
                self.measuring.remove(path);
                self.lengths.insert(path.to_string(), secs);
                match secs {
                    Some(secs) if secs.is_finite() && secs > 0.0 => ItrTrackLength::Ready(secs),
                    _ => ItrTrackLength::Missing,
                }
            }
        }
    }
}

/// Drain ITR's `ChangeRadioTrack` skip counter, `PlayRadioFile` immediate start,
/// `QueueRadioTrack` queue, and `SetRadioQueueLoop` switch on the Pip-Boy radio [design].
fn step_itr_radio(
    radio: &mut Radio,
    game: &mut fnv_game::Game,
    pip_base: Option<u32>,
    now: f64,
    mut length_of: impl FnMut(&mut Radio, &str) -> ItrTrackLength,
) {
    let mut skips = std::mem::take(&mut game.other.itr.radio_skips);
    let play_now = game.other.itr.radio_play_now.take();
    let Some(base) = pip_base else {
        radio.itr_injected = None;
        return;
    };
    if radio.itr_injected.as_ref().is_some_and(|inj| inj.station != base) {
        radio.itr_injected = None;
    }

    let try_start = |radio: &mut Radio, raw: String, length_of: &mut dyn FnMut(&mut Radio, &str) -> ItrTrackLength| -> bool {
        let vfs_path = itr_radio_vfs_path(&raw);
        let duration = match length_of(radio, &vfs_path) {
            ItrTrackLength::Ready(d) => Some(d),
            ItrTrackLength::Pending => None,
            ItrTrackLength::Missing => {
                if radio.reported.insert(vfs_path.clone()) {
                    warn!("radio: ITR injected track {vfs_path}: missing or undecodable, skipping");
                }
                return false;
            }
        };
        radio.itr_seq = radio.itr_seq.wrapping_add(1);
        radio.itr_injected = Some(ItrInjected {
            station: base,
            raw_path: raw,
            vfs_path,
            seq: radio.itr_seq,
            started: now,
            duration,
        });
        true
    };

    if let Some(raw) = play_now {
        if game.other.itr.radio_queue.front().is_some_and(|f| f == &raw) {
            game.other.itr.radio_queue.pop_front();
        }
        if try_start(radio, raw, &mut length_of) {
            return;
        }
        // Missing PlayRadioFile target: fall through to advance to the next valid queued track.
        radio.itr_injected = None;
    }

    let mut ended_injected = false;
    let had_injected = radio.itr_injected.is_some();
    if let Some(mut inj) = radio.itr_injected.take() {
        let mut dropped_missing = false;
        if inj.duration.is_none() {
            match length_of(radio, &inj.vfs_path) {
                ItrTrackLength::Ready(d) => inj.duration = Some(d),
                ItrTrackLength::Pending => {}
                ItrTrackLength::Missing => {
                    if radio.reported.insert(inj.vfs_path.clone()) {
                        warn!("radio: ITR injected track {}: missing or undecodable, dropping", inj.vfs_path);
                    }
                    dropped_missing = true;
                    ended_injected = true;
                }
            }
        }
        if !dropped_missing {
            let expired = inj.duration.is_some_and(|d| now >= inj.started + d);
            if expired || skips > 0 {
                if game.other.itr.radio_loop && game.other.itr.radio_queue.len() < 8 {
                    game.other.itr.radio_queue.push_back(inj.raw_path);
                }
                skips = skips.saturating_sub(1);
                ended_injected = true;
            } else {
                radio.itr_injected = Some(inj);
                return;
            }
        }
    }

    let in_conversation = radio.programmes.get(&base).is_some_and(|p| p.conversation);

    // Apply remaining ChangeRadioTrack skips: when no injected track was playing, end
    // the station's active non-conversation line first so queued tracks start next
    // instead of being discarded; only extra skips advance past queued entries [design].
    let mut skipped_station = false;
    if skips > 0 && !in_conversation {
        if !had_injected {
            let p = radio.programmes.entry(base).or_default();
            if let Some(on) = p.on_air.as_mut() {
                let running = on.part + 1 < on.parts.len() || now < on.started + on.parts[on.part].seconds;
                if running {
                    skip_to_end(on, now);
                    skips -= 1;
                    skipped_station = true;
                }
            }
        }
        if skips > 0 {
            let q = &mut game.other.itr.radio_queue;
            let steps = (skips as usize).min(q.len());
            for _ in 0..steps {
                if let Some(front) = q.pop_front() {
                    if game.other.itr.radio_loop {
                        q.push_back(front);
                    }
                }
            }
        }
    }

    // Start the next valid queued injected track at a track boundary (leaving
    // script-started conversations undisturbed), skipping any missing or undecodable
    // entries cleanly without stalling or infinite-looping [design].
    let at_boundary = ended_injected
        || skipped_station
        || radio.programmes.get(&base).is_none_or(|p| {
            p.on_air.as_ref().is_none_or(|on| {
                on.part + 1 >= on.parts.len() && now >= on.started + on.parts[on.part].seconds
            })
        });
    if !in_conversation && at_boundary {
        let budget = game.other.itr.radio_queue.len();
        for _ in 0..budget {
            let Some(raw) = game.other.itr.radio_queue.pop_front() else { break };
            if try_start(radio, raw, &mut length_of) {
                break;
            }
        }
    }
}

/// Prefer the Pip-Boy's audible programme, then the table radio, then the
/// lowest audible receiver ID. Ignore the Pip-Boy's separate static channel.
/// A muted Radio category silences every receiver; Play Music off (`music_on` false)
/// silences the songs ([`heard_part`]), so no song is the audible programme then.
fn active_radio_track<'a>(
    game: &fnv_game::Game,
    tuned: Option<(FormId, u32)>,
    speaker: impl Fn(u32) -> Option<u32>,
    wants: &[Want],
    playing: &'a HashMap<u32, Playing>,
    radio_volume: f32,
    music_on: bool,
) -> Option<(FormId, FormId, &'a str, bool)> {
    if radio_volume <= 0.0 {
        return None;
    }
    let (want, station, played) = wants.iter().filter_map(|w| {
        let played = playing.get(&w.key)?;
        if w.level * heard_part(played.song, music_on) <= 0.0 || w.key == PIPBOY_STATIC || played.track != w.track {
            return None;
        }
        let station = if w.key == PIPBOY {
            tuned.filter(|&(_, base)| base == w.station && (w.response.is_some() || played.injected))?.0
        } else {
            FormId(speaker(w.station)?)
        };
        Some((w, station, played))
    }).min_by_key(|(w, _, _)| (w.key != PIPBOY, w.key != TABLE, w.key))?;
    let form = want.response.map_or(FormId(0), |(info, response, song)| {
        if song {
            game.data.infos.get(&info).and_then(|d| d.responses.get(response)).and_then(|r| r.sound).unwrap_or(info)
        } else {
            info
        }
    });
    Some((station, form, played.file.as_str(), played.injected))
}

/// The level the Pip-Boy plays a line or song of the station it is tuned to (`tuned`:
/// placed reference and base) at now, after the volumes, the conversation tweak,
/// reception's static and the player's Radio volume: `None` when it plays none of that
/// station's (between lines, static, a line still being read, or one of a station tuned
/// away from).
fn pipboy_line_gain(playing: &HashMap<u32, Playing>, tuned: Option<(FormId, u32)>, radio_volume: f32) -> Option<f32> {
    let (_, base) = tuned?;
    let p = playing.get(&PIPBOY).filter(|p| p.station == base && matches!(p.track, Track::Line { .. } | Track::Injected { .. }))?;
    Some(f32::from_bits(p.level.load(Ordering::Relaxed)) * radio_volume)
}

/// The last line or song the Pip-Boy made heard (station, radios' clock), this frame:
/// `tuned` the station it plays now (`None`: off, not received, sound off or at the poker
/// table), `line_gain` the level its line or song is played at now ([`pipboy_line_gain`];
/// `None`: none plays), `muted` the programme silenced outright (sound or a volume at 0,
/// the station all static). A line heard (gain above 0) is noted; one at no level, or
/// muting even between lines, clears it, as switching off does; a line seen on another
/// station (a retune, a save restored onto another station) does not count [design:
/// #3311].
pub fn pipboy_line_seen(last: Option<(FormId, f64)>, tuned: Option<FormId>, line_gain: Option<f32>, muted: bool, now: f64) -> Option<(FormId, f64)> {
    let st = tuned?;
    if muted {
        return None;
    }
    match line_gain {
        Some(g) if g > 0.0 => Some((st, now)),
        Some(_) => None,
        None => last.filter(|(s, _)| *s == st),
    }
}

/// Whether the Pip-Boy radio counts as playing for the music (#3311): tuned to a station
/// it plays (`tuned`, as for [`pipboy_line_seen`]), the Pip-Boy not held (`held`: the Esc
/// menu, a loading screen but a travel's), the player's Radio volume above 0, and a line
/// or song of that station heard within [`MUSIC_HOLD`] seconds (`line`, on the radios'
/// clock `now`).
/// Static alone and a station with nothing to play leave the music alone [design].
pub fn pipboy_holds_music(tuned: Option<FormId>, held: bool, radio_volume: f32, line: Option<(FormId, f64)>, now: f64) -> bool {
    !held && radio_volume > 0.0 && tuned.is_some_and(|st| line.is_some_and(|(s, t)| s == st && now - t < MUSIC_HOLD))
}

fn report(mut exit: MessageReader<AppExit>, radio: Res<Radio>, script: Res<ScriptState>, places: Option<Res<RadioPlaces>>) {
    if exit.read().last().is_some() {
        let (mut switches, mut on, mut start_on) = (0, 0, 0);
        let mut pipboy = "off".to_string();
        let (mut script_calls, mut npc_radios, mut forced) = (0, 0, 0);
        if let (Some(rt), Some(places)) = (script.rt.as_ref(), places.as_ref()) {
            for r in places.receivers.values().flatten() {
                let n = rt.game.radio_switches(FormId(r.ref_id));
                switches += n;
                let is_on = rt.game.radio_on(FormId(r.ref_id)) != places.starts_on(r.base);
                if n > 0 {
                    on += is_on as u32;
                } else {
                    start_on += is_on as u32;
                }
            }
            let p = &rt.game.radio.pipboy;
            if let Some(b) = p.station.filter(|_| p.on).and_then(|s| places.base_of(s.0)) {
                pipboy = format!("on ({})", name(places, b));
            }
            (script_calls, npc_radios, forced) = (p.script_calls, rt.game.radio.npc_radios.len(), rt.game.radio.force_updates);
        }
        let mean = |(sum, n): (f64, u64)| if n > 0 { format!("{:.3}", sum / n as f64) } else { "-".into() };
        info!("pipboy radio loudness (RMS as played, before the Radio and master volumes): songs {}, talk {}", mean(radio.loudness[0]), mean(radio.loudness[1]));
        info!(
            "radio summary: {} receivers heard, {} songs started, {} DJ lines, {} lines without a file; receivers switched {switches} times, {on} on at exit ({start_on} more start on); {} sound files missing",
            radio.heard.len(),
            radio.songs,
            radio.dj_lines,
            radio.silent_lines,
            radio.missing
        );
        if radio.songs_unheard > 0 || radio.songs_silent {
            info!("radio: Play Music {} at exit; {} songs begun unheard with it off", if radio.songs_silent { "off" } else { "on" }, radio.songs_unheard);
        }
        info!(
            "pipboy radio summary: {pipboy} at exit, {} stations received; tuned {} times by next/previous, {} by tune requests of scripts or the test aid ({} refused), {script_calls} script calls; {} responses played; {} conversations started by scripts ({} not taken); {} actors played as radios ({npc_radios} at exit); {} loops started; {forced} ForceRadioStationUpdate calls",
            radio.pipboy_list.len(),
            radio.tunes,
            radio.script_tunes,
            radio.refused,
            radio.pipboy_parts,
            radio.conversations,
            radio.conversations_ignored,
            radio.npc_heard.len(),
            radio.loops
        );
    }
}

fn load_aids(mut radio: ResMut<Radio>) {
    if let Ok(v) = std::env::var("NVF_PLAY_TEST_RADIO") {
        match parse_aids(&v) {
            Ok(a) => radio.aids = a.into(),
            Err(e) => warn!("NVF_PLAY_TEST_RADIO: {e}"),
        }
    }
}

/// Dedicated engine-local UI-only ID window for Zero-ESP Code Mods 0.4 radio stations
/// (`0xFE7F_FE00..0xFE80_0000`, 512 slots) [design].
///
/// Strictly below `LAMBDA_BASE` (`0xFE80_0000`) and `FormId::FIRST_DYNAMIC` (`0xFF00_0000`,
/// created `PlaceAtMe` / co-op stand-in references), above `CODEMOD_SCULPT_COLLIDER_FORM_END`
/// (`0xFE7F_F000`) and the Cut 4C collider sub-windows (`0xFE7F_F000..0xFE7F_FE00`), and
/// disjoint from plugin indices `0x00..=0xFD` and internal receiver keys (`PIPBOY`/`TABLE`).
/// These IDs exist solely to identify code-mod station rows in the Pip-Boy UI; they never
/// enter `sim.world`, `PipBoyRadio.station`, or save hooks.
pub const CODEMOD_RADIO_SYNTH_START: u32 = 0xFE7F_FE00;
/// Exclusive upper bound of the Code Mods 0.4 synthetic radio station ID window.
pub const CODEMOD_RADIO_SYNTH_END: u32 = 0xFE80_0000;

const _: () = {
    assert!(CODEMOD_RADIO_SYNTH_START < CODEMOD_RADIO_SYNTH_END);
    assert!(CODEMOD_RADIO_SYNTH_START >= crate::codemod_hooks::consts::CODEMOD_SCULPT_COLLIDER_FORM_END);
    assert!(CODEMOD_RADIO_SYNTH_END <= fnv_game::game::LAMBDA_BASE);
    assert!(CODEMOD_RADIO_SYNTH_END <= FormId::FIRST_DYNAMIC.0);
    assert!(CODEMOD_RADIO_SYNTH_END <= TABLE);
};

/// Returns `true` when `id` belongs to the engine-local Code Mods 0.4 synthetic radio
/// station UI window (never a vanilla FormID, placed reference, or save-persisted station).
pub const fn is_codemod_radio_synth_id(id: u32) -> bool {
    id >= CODEMOD_RADIO_SYNTH_START && id < CODEMOD_RADIO_SYNTH_END
}

impl Radio {
    /// Allocate or return a collision-proof Pip-Boy UI station ID in
    /// `[CODEMOD_RADIO_SYNTH_START, CODEMOD_RADIO_SYNTH_END)` for a full 64-bit Code Mod
    /// `HandleToken`, skipping all loaded vanilla station FormIDs and already-allocated IDs.
    /// Returns `None` if every slot in the window is occupied.
    pub fn allocate_codemod_station_id(
        &mut self,
        handle: crate::codemod_hooks::HandleId,
        vanilla_used: impl Fn(u32) -> bool,
    ) -> Option<u32> {
        if let Some(&existing) = self.codemod_synthetic_ids.get(&handle) {
            return Some(existing);
        }
        let span = CODEMOD_RADIO_SYNTH_END - CODEMOD_RADIO_SYNTH_START;
        let start = if is_codemod_radio_synth_id(self.next_codemod_synthetic) {
            self.next_codemod_synthetic
        } else {
            CODEMOD_RADIO_SYNTH_START
        };
        for step in 0..span {
            let offset = (start - CODEMOD_RADIO_SYNTH_START + step) % span;
            let candidate = CODEMOD_RADIO_SYNTH_START + offset;
            if vanilla_used(candidate) || self.synthetic_to_codemod.contains_key(&candidate) {
                continue;
            }
            let next_offset = (offset + 1) % span;
            self.next_codemod_synthetic = CODEMOD_RADIO_SYNTH_START + next_offset;
            self.codemod_synthetic_ids.insert(handle, candidate);
            self.synthetic_to_codemod.insert(candidate, handle);
            return Some(candidate);
        }
        None
    }

    /// Return the allocated collision-proof Pip-Boy station ID for a Code Mod station handle.
    pub fn codemod_station_id(
        &self,
        handle: crate::codemod_hooks::HandleId,
    ) -> Option<u32> {
        self.codemod_synthetic_ids.get(&handle).copied()
    }

    /// Look up a currently active Code Mod 0.4 radio station by its collision-proof Pip-Boy ID.
    pub fn find_codemod_station_by_id(
        &self,
        id: u32,
    ) -> Option<crate::codemod_hooks::HandleId> {
        let handle = *self.synthetic_to_codemod.get(&id)?;
        self.codemod_stations
            .iter()
            .any(|st| st.handle == handle)
            .then_some(handle)
    }

    /// Tune the Pip-Boy to a Zero-ESP Code Mods 0.4 radio station (or `None` to untune).
    pub fn tune_codemod_station(
        &mut self,
        handle: Option<crate::codemod_hooks::HandleId>,
    ) {
        self.tuned_codemod_station = handle;
    }
}

/// Live consumer connecting `Phase4bBridge` Zero-ESP radio stations into `Radio`
/// (Pip-Boy station listing, `AnchoredDir`-confined `.ogg`/`.wav` playback, and
/// transmitter distance/static gain attenuation).
pub fn sync_codemod_radio_stations(
    mut commands: Commands,
    settings: Res<crate::sfx::SfxSettings>,
    mut radio: ResMut<Radio>,
    places: Option<Res<RadioPlaces>>,
    phase4b: Option<Res<crate::codemod_hooks::CodemodCombatHooks>>,
    mut layered_assets: ResMut<Assets<crate::music::LayeredMusic>>,
    tweaks: Option<Res<crate::tweaks::TweakSettings>>,
) {
    let Some(bridge) = phase4b else {
        return;
    };
    let allow_unavailable = tweaks
        .as_deref()
        .is_some_and(|t| t.game.select_unavailable_radios);
    let active_list = bridge.0.active_radio_stations();
    let live_handles: HashSet<_> = active_list.iter().map(|(h, _, _, _)| *h).collect();
    // Prune retired station handles from the bijective ID maps.
    let r = &mut *radio;
    r.codemod_synthetic_ids.retain(|h, id| {
        if live_handles.contains(h) {
            true
        } else {
            r.synthetic_to_codemod.remove(id);
            false
        }
    });
    if radio
        .tuned_codemod_station
        .is_some_and(|h| !live_handles.contains(&h))
    {
        radio.tuned_codemod_station = None;
    }
    for &(handle, _, _, _) in &active_list {
        let places_ref = places.as_deref();
        if radio
            .allocate_codemod_station_id(handle, |id| {
                places_ref.is_some_and(|p| p.forms.stations.contains_key(&id))
            })
            .is_none()
        {
            warn!("codemod_p4b[radio]: synthetic station ID window exhausted; skipping handle {}", handle.get());
        }
    }
    radio.codemod_stations = active_list
        .into_iter()
        .filter(|(_, _, _, sig)| allow_unavailable || *sig > 0.0)
        .map(|(handle, key, name, signal_strength)| CodemodPipboyStation {
            handle,
            key,
            name,
            signal_strength,
        })
        .collect();

    let desired = radio
        .tuned_codemod_station
        .and_then(|tok| bridge.0.active_radio_playback(tok).map(|pb| (tok, pb)));

    let Some((tok, (owner_mod_id, asset, signal))) = desired else {
        if let Some((_, _, entity, _)) = radio.codemod_playing.take() {
            commands.entity(entity).despawn();
        }
        return;
    };

    let gain = (signal * settings.volume.max(0.0)).clamp(0.0, 2.0);
    if let Some((cur_tok, cur_asset, entity, levels)) = &radio.codemod_playing {
        if *cur_tok == tok && *cur_asset == asset {
            levels[0].store(gain.to_bits(), std::sync::atomic::Ordering::Relaxed);
            if gain > 0.0 {
                radio.pipboy_playing = true;
            }
            return;
        }
        commands.entity(*entity).despawn();
        radio.codemod_playing = None;
    }

    match bridge.0.read_package_asset(&owner_mod_id, &asset) {
        Ok(bytes) => {
            let arc: Arc<[u8]> = Arc::from(bytes);
            if let Some((source, levels)) = crate::music::LayeredMusic::single(arc, false) {
                levels[0].store(gain.to_bits(), std::sync::atomic::Ordering::Relaxed);
                let handle = layered_assets.add(source);
                let entity = commands
                    .spawn((
                        AudioPlayer::<crate::music::LayeredMusic>(handle),
                        PlaybackSettings::DESPAWN,
                        RadioEntity,
                        SoundCategory::Radio,
                    ))
                    .id();
                radio.codemod_playing = Some((tok, asset, entity, levels));
                if gain > 0.0 {
                    radio.pipboy_playing = true;
                }
            }
        }
        Err(err) => {
            warn!("codemod_p4b[radio]: failed to load track {asset:?} for {owner_mod_id}: {err}");
        }
    }
}

pub struct RadioPlugin;

/// Let go of the radio's files nothing plays ([`crate::file_bytes`]).
fn release_files(real: Res<Time<Real>>, limits: Option<Res<nvf_assets::KeepLimits>>, x: Option<ResMut<Radio>>) {
    if let Some(mut x) = x {
        x.files.sweep(real.elapsed_secs_f64(), crate::file_bytes::limits(limits));
    }
}

impl Plugin for RadioPlugin {
    fn build(&self, app: &mut App) {
        crate::start_read::add_collect::<RadioPlaces>(app);
        app.init_resource::<Radio>()
            .init_resource::<TableStation>()
            .add_audio_source::<RadioSound>()
            .add_audio_source::<Panned<RadioSound>>()
            .add_systems(Startup, (init, load_aids))
            .add_systems(Update, (pipboy_controls, play, sync_codemod_radio_stations).chain().after(crate::PlaySet::Scripts))
            .add_systems(Last, (release_files, report));
        crate::save::add_save_hook(app, RECEIVED_SAVE_HOOK);
    }
}

/// The Pip-Boy's stations received once ([`Radio::received_once`]) in the save, by base
/// FormID; remapped to the current load order, those of a plugin no longer loaded
/// dropped. A save without them leaves none.
pub const RECEIVED_SAVE_HOOK: crate::save::SaveHook = crate::save::SaveHook {
    key: "radio_received",
    save: |w| {
        let list: Vec<u32> = w
            .get_resource::<Radio>()?
            .received_once
            .iter()
            .copied()
            .filter(|&id| !is_codemod_radio_synth_id(id))
            .collect();
        (!list.is_empty()).then(|| serde_json::Value::from(list))
    },
    load: |w, v| {
        if let Some(mut r) = w.get_resource_mut::<Radio>() {
            r.received_once = v
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|n| n.as_u64().map(|n| n as u32))
                .filter(|&id| !is_codemod_radio_synth_id(id))
                .collect();
        }
    },
    remap: Some(|v, r| {
        if let Some(list) = v.as_array_mut() {
            *list = list
                .iter()
                .filter_map(|n| n.as_u64().map(|n| n as u32))
                .filter(|&id| !is_codemod_radio_synth_id(id))
                .filter_map(|id| r.map(id))
                .map(serde_json::Value::from)
                .collect();
        }
    }),
};

#[cfg(test)]
mod tests {
    mod itr_track_tests;
    mod transmitter_tests;
    mod line_tests;
    mod travel_tests;

    use super::*;

    /// The first line of a station heard for the first time plays from its beginning; a
    /// later one starts where the pause before it ended.
    #[test]
    fn a_stations_first_line_starts_at_its_beginning() {
        let p = Programme::default();
        assert_eq!(line_start(p.last.is_some(), p.wait_until, 40.0), 40.0);
        // It had nothing to say at first and waited.
        assert_eq!(line_start(false, 39.9, 40.0), 40.0);
        assert_eq!(line_start(true, 39.9, 40.0), 39.9);
        assert_eq!(line_start(true, 12.0, 40.0), 39.0, "a second back at most");
        assert_eq!(line_start(true, 41.0, 40.0), 40.0);
    }

    /// A skipped line is put on its last part with that part's time run out at once.
    #[test]
    fn a_skipped_line_ends_now() {
        let part = |seconds| Part { response: 0, path: None, stereo: None, seconds, song: true, gain: 1.0 };
        let mut on = OnAir { info: FormId(7), parts: vec![part(3.0), part(180.0)], part: 0, started: 10.0 };
        skip_to_end(&mut on, 12.0);
        assert_eq!(on.part, 1);
        assert!(12.0 >= on.started + on.parts[1].seconds - 1e-9);
    }

    #[test]
    fn mp3_duration_skips_the_sample_count_only_when_available() {
        let known = Some(Duration::from_millis(1250));
        assert_eq!(radio_file_seconds("song.Mp3", 1_250, known, || panic!("counted a whole MP3")), 1.25);
        assert_eq!(radio_file_seconds("song.mp3", 1_250, None, || 2.0), 2.0);
        assert_eq!(radio_file_seconds("song.mp3", 1_250, Some(Duration::ZERO), || 3.0), 3.0);
        assert_eq!(radio_file_seconds("song.mp3.wav", 1_250, known, || 4.0), 4.0);
        // Longer than the file can hold, by a little and by a frame count of 0 that wrapped round.
        assert_eq!(radio_file_seconds("song.mp3", 1_249, known, || 5.0), 5.0);
        let wrapped = Some(Duration::from_secs(u64::MAX / 48_000));
        assert_eq!(radio_file_seconds("song.mp3", 5_000_000, wrapped, || 6.0), 6.0);
    }

    // MPEG-1 Layer III, mono, 48 kHz, no padding. The two frame sizes are
    // 32 and 128 kbit/s. Zero side information and data give silence (radio.md §6).
    fn silent_mp3_frame(low: bool) -> Vec<u8> {
        let mut frame = vec![0; if low { 96 } else { 384 }];
        frame[..4].copy_from_slice(&[0xff, 0xfb, if low { 0x14 } else { 0x94 }, 0xc0]);
        frame
    }

    fn check_mp3_length(bytes: Vec<u8>, tagged: bool) {
        let expected = 40.0 * 1152.0 / 48_000.0;
        let bytes: Arc<[u8]> = bytes.into();
        let probe = open_decoder(&bytes, false).unwrap();
        assert_eq!(probe.total_duration().is_some(), tagged);
        // Exercise the file lookup and cache, not just the duration selector.
        // The Vfs leaves out loose files at the top of the data folder.
        let folder = tempfile::tempdir().unwrap();
        let path = "sound\\sample.Mp3";
        std::fs::create_dir(folder.path().join("sound")).unwrap();
        std::fs::write(folder.path().join("sound").join("sample.Mp3"), bytes.as_ref()).unwrap();
        let vfs = fnv_vfs::Vfs::open(folder.path(), &[]).unwrap();
        let mut radio = Radio::default();
        let seconds = radio.length(&vfs, path).unwrap();
        assert!((seconds - expected).abs() < 1.0 / 48_000.0, "{seconds}");
        assert_eq!(radio.lengths.get(path), Some(&Some(seconds)));
    }

    #[test]
    fn mp3_length_without_a_tag_handles_constant_and_changing_bitrates() {
        for (first, last) in [(false, false), (true, false), (false, true)] {
            let mut bytes = silent_mp3_frame(first).repeat(20);
            bytes.extend(silent_mp3_frame(last).repeat(20));
            check_mp3_length(bytes, false);
        }
    }

    #[test]
    fn mp3_length_keeps_explicit_frame_counts() {
        let audio = silent_mp3_frame(false).repeat(40);
        for tag in [b"Xing", b"Info", b"VBRI"] {
            let mut frame = silent_mp3_frame(false);
            if tag == b"VBRI" {
                frame[36..40].copy_from_slice(tag);
                frame[40..42].copy_from_slice(&1u16.to_be_bytes());
                let size = (frame.len() + audio.len()) as u32;
                frame[46..50].copy_from_slice(&size.to_be_bytes());
                frame[50..54].copy_from_slice(&40u32.to_be_bytes());
            } else {
                // Four-byte header, 17 bytes of side information, then count flag and count.
                frame[21..25].copy_from_slice(tag);
                frame[25..29].copy_from_slice(&1u32.to_be_bytes());
                frame[29..33].copy_from_slice(&40u32.to_be_bytes());
            }
            frame.extend_from_slice(&audio);
            check_mp3_length(frame, true);
        }
        // A Xing tag with no frame-count flag gives no duration shortcut.
        let mut no_count = silent_mp3_frame(false);
        no_count[21..25].copy_from_slice(b"Xing");
        no_count.extend_from_slice(&audio);
        check_mp3_length(no_count, false);
    }

    #[test]
    fn mp3_length_counts_samples_when_the_tag_is_longer_than_the_file() {
        let mut bytes = silent_mp3_frame(false);
        bytes[21..25].copy_from_slice(b"Xing");
        bytes[25..29].copy_from_slice(&1u32.to_be_bytes());
        bytes[29..33].copy_from_slice(&u32::MAX.to_be_bytes());
        bytes.extend(silent_mp3_frame(false).repeat(40));
        check_mp3_length(bytes, true);
    }

    /// The stations received once go with the save and come back with it.
    #[test]
    fn received_stations_are_kept_with_the_save() {
        let mut w = World::new();
        w.init_resource::<Radio>();
        assert_eq!((RECEIVED_SAVE_HOOK.save)(&w), None, "none received, nothing saved");
        w.resource_mut::<Radio>().received_once.extend([0x0011_2233, 0x0001_0203]);
        let v = (RECEIVED_SAVE_HOOK.save)(&w).expect("saved");
        assert_eq!(v, serde_json::json!([0x0001_0203, 0x0011_2233]));
        let mut fresh = World::new();
        fresh.init_resource::<Radio>();
        (RECEIVED_SAVE_HOOK.load)(&mut fresh, &v);
        assert_eq!(fresh.resource::<Radio>().received_once, w.resource::<Radio>().received_once);
    }

    /// A guest's own copy of a line that began earlier or later than the host's moves to the
    /// host's point; one within a quarter second stays.
    #[test]
    fn a_guests_copy_of_a_line_moves_to_the_hosts_point() {
        // The host's line began 45 s ago (host `into` = 45 s); the guest's own copy began 1 s ago.
        let d = line_skew(99.0, 100.0, 45.0).expect("45 s apart");
        assert!((d - (-44.0)).abs() < 1e-9, "{d}");
        assert_eq!(line_skew(55.0, 100.0, 45.0), None, "the same point");
        assert_eq!(line_skew(55.2, 100.0, 45.0), None, "within the slack");
        assert!(line_skew(54.0, 100.0, 45.0).is_some(), "a second out");
    }

    /// A taken line that is still on the air is held to the host's point again; one taken and
    /// over is not put back, and a new one is put on the air.
    #[test]
    fn a_taken_line_is_still_held_to_the_hosts_point() {
        // Taken before, still on the air, and 5 s adrift (a pause): moves.
        assert_eq!(take_line(true, true, Some(50.0), 100.0, 45.0), Take::Resync(5.0), "drifted after the first take");
        assert_eq!(take_line(true, true, Some(55.0), 100.0, 45.0), Take::Keep, "at the point");
        assert_eq!(take_line(true, false, None, 100.0, 45.0), Take::Keep, "taken and over");
        assert_eq!(take_line(false, false, None, 100.0, 45.0), Take::Put, "a new line");
        assert_eq!(take_line(false, true, Some(99.0), 100.0, 45.0), Take::Resync(-44.0), "its own copy of a new line");
    }

    #[test]
    fn a_quiet_snapshot_interrupts_an_unfinished_line() {
        let part = Part { response: 0, path: None, stereo: None, seconds: 180.0, song: true, gain: 1.0 };
        let on = OnAir { info: FormId(7), parts: vec![part], part: 0, started: 10.0 };
        let mut p = Programme { on_air: Some(on), ..default() };
        p.follow_quiet(false);
        assert!(p.on_air.is_some());
        p.follow_quiet(true);
        assert!(p.quiet && p.on_air.is_none());
        p.follow_quiet(false);
        assert!(!p.quiet && p.on_air.is_none());
    }

    #[test]
    fn leaving_discards_host_lines_before_local_programmes_resume() {
        let mut radio = Radio::default();
        let info = FormId(0x30);
        radio.adopted.insert(1, crate::coop_audio::HostLine { topic: 0x20, info: info.0, part: 0, started: 10.0 });
        radio.topics.insert(1, 0x20);
        radio.programmes.insert(1, Programme { last: Some(info), ..default() });
        radio.programmes.insert(2, Programme::default());

        radio.release_host_lines();

        assert!(radio.adopted.is_empty());
        assert!(!radio.programmes.contains_key(&1));
        assert!(!radio.topics.contains_key(&1));
        assert!(radio.reseek.contains(&1));
        assert!(radio.programmes.contains_key(&2));
    }

    /// A station out of range or off is not shared as this player's Pip-Boy station.
    #[test]
    fn a_pipboy_station_not_received_is_not_shared() {
        assert_eq!(shared_pipboy(Some(0x1234), true), Some(0x1234));
        assert_eq!(shared_pipboy(Some(0x1234), false), None);
        assert_eq!(shared_pipboy(None, true), None);
    }

    /// A guest takes a station's availability from the host's world, not its own.
    #[test]
    fn the_hosts_stations_decide_what_a_guest_can_tune_to() {
        let host: BTreeSet<u32> = [0x10, 0x20].into_iter().collect();
        assert_eq!(host_says(None, 0x10), None, "alone: the game's own world says");
        assert_eq!(host_says(Some(&host), 0x20), Some(true), "the host enabled it");
        assert_eq!(host_says(Some(&host), 0x30), Some(false), "the host has it off");
    }

    /// A guest's Pip-Boy lists what the host's world has enabled, received where the guest
    /// stands (#6188). Its own world never hears of a station placed in a cell it does not
    /// enter: every reference here stays there as the plugin places it.
    #[test]
    fn a_guests_pipboy_lists_the_hosts_enabled_stations_in_its_own_range() {
        use fnv_world::radio::{station_flags, BroadcastRange, Station};
        // Base, placed reference, name, range, starts disabled.
        let (near, far) = ([1000.0, 0.0, 0.0], [90_000.0, 0.0, 0.0]);
        let world = 0x500;
        let rows = [
            (0x10, 0x110, "Always On", BroadcastRange::Everywhere, false),
            (0x20, 0x120, "Everywhere", BroadcastRange::Everywhere, true),
            (0x30, 0x130, "Short Range", BroadcastRange::Radius, true),
        ];
        let mut sim = SimState::over_placed(rows.map(|(base, r, ..)| crate::activate::tests::placed(r, base, 0x100)));
        let mut places = RadioPlaces::default();
        for (base, r, name, range, off) in rows {
            sim.world.set_enabled(FormId(r), !off).unwrap();
            places.transmitters.insert(base, vec![r]);
            // In an interior nobody here enters, heard from a point outdoors.
            let broadcast = Broadcast { range, radius: 5000.0, static_percent: 0.0, cell: 0x100, world: None, exterior: Some((world, [0.0; 3])) };
            places.sites.insert(r, Site { base, initially_disabled: off, broadcast: Some(broadcast) });
            places.forms.stations.insert(base, Station { form_id: base, name: Some(name.into()), flags: station_flags::RADIO_STATION, ..Default::default() });
        }
        let at = |position| Listener { world, interior: None, position, parent: None };
        let set = |refs: &[u32]| refs.iter().copied().collect::<BTreeSet<u32>>();

        assert_eq!(pipboy_list(&sim, &places, None, &at(near), None), [0x10], "its own world: as the plugins place them");
        assert!(pipboy_list(&sim, &places, Some(&set(&[])), &at(near), None).is_empty(), "the host has every station off");
        // The start of the game: the host has not enabled the others either.
        let start = set(&[0x110]);
        assert_eq!(pipboy_list(&sim, &places, Some(&start), &at(near), None), [0x10]);
        // The host's scripts enabled the other two.
        let later = set(&[0x110, 0x120, 0x130]);
        assert_eq!(pipboy_list(&sim, &places, Some(&later), &at(near), None), [0x10, 0x20, 0x30]);
        assert_eq!(pipboy_list(&sim, &places, Some(&later), &at(far), None), [0x10, 0x20], "the range is measured from the guest");
        // One the host's world has off is not listed, whatever this world says.
        assert_eq!(pipboy_list(&sim, &places, Some(&set(&[0x120])), &at(near), None), [0x20]);
    }

    /// #10215: a script's conversation on a station that is still disabled is not taken, nor
    /// kept for when it is enabled; one on an enabled station is, and on a station with
    /// several transmitters while any of them is enabled.
    #[test]
    fn a_disabled_station_takes_no_conversation() {
        use fnv_world::radio::{station_flags, Station};
        let (signal, relay) = (0x10, 0x20);
        let rows = [(signal, 0x110, true), (relay, 0x120, true), (relay, 0x121, false)];
        let mut sim = SimState::over_placed(rows.map(|(base, r, _)| crate::activate::tests::placed(r, base, 0x100)));
        let mut places = RadioPlaces::default();
        for (base, r, off) in rows {
            sim.world.set_enabled(FormId(r), !off).unwrap();
            places.transmitters.entry(base).or_default().push(r);
            places.sites.insert(r, Site { base, initially_disabled: off, broadcast: None });
            places.forms.stations.insert(base, Station { form_id: base, flags: station_flags::RADIO_STATION, ..Default::default() });
        }
        let mut radio = Radio::default();
        assert!(!radio.takes_conversation(&sim, &places, signal), "still disabled");
        assert!(!radio.takes_conversation(&sim, &places, signal), "asked again");
        assert!(radio.takes_conversation(&sim, &places, relay), "one of its transmitters is on");

        sim.world.set_enabled(FormId(0x110), true).unwrap();
        assert!(radio.takes_conversation(&sim, &places, signal), "enabled by the game");
        sim.world.set_enabled(FormId(0x110), false).unwrap();
        assert!(!radio.takes_conversation(&sim, &places, signal), "and off again");
    }

    /// Play Music off silences a station's songs and leaves its talk; on changes
    /// nothing (#8455).
    #[test]
    fn play_music_off_silences_songs_not_talk() {
        assert_eq!(heard_part(true, true), 1.0, "a song with Play Music on");
        assert_eq!(heard_part(false, true), 1.0, "talk with Play Music on");
        assert_eq!(heard_part(true, false), 0.0, "a song with Play Music off");
        assert_eq!(heard_part(false, false), 1.0, "talk with Play Music off");
        // The level a song and a DJ line are given, as `play` multiplies them.
        let level = |song: bool, music_on: bool| if song { SONG_GAIN } else { 1.0 } * 0.723 * heard_part(song, music_on);
        assert_eq!(level(true, false), 0.0);
        assert_eq!(level(false, false), 0.723);
        assert_eq!(level(true, true), level(false, true));
    }

    /// A radio song plays at full level whatever its record's static attenuation (#1077).
    #[test]
    fn songs_play_at_full_level() {
        assert_eq!(SONG_GAIN, 1.0);
        let song = Sound { static_attenuation_db: 12.33, ..Default::default() };
        assert!(static_gain(&song) < 0.25, "what the record alone would give");
    }

    #[test]
    fn a_song_plays_its_mono_file() {
        let have = |p: &str| p == "sound\\songs\\radionv\\mus_big_iron_mono.ogg";
        assert_eq!(receiver_file("sound\\songs\\radionv\\mus_big_iron.mp3", have), "sound\\songs\\radionv\\mus_big_iron_mono.ogg");
        // Without a mono file, the named file.
        assert_eq!(receiver_file("sound\\songs\\radio\\x.mp3", have), "sound\\songs\\radio\\x.mp3");
        assert_eq!(receiver_file("sound\\voice\\a.ogg", have), "sound\\voice\\a.ogg");
    }

    #[test]
    fn the_pipboy_holds_the_music_only_while_its_station_sounds() {
        let (a, b) = (Some(FormId(0xA)), Some(FormId(0xB)));
        let line = Some((FormId(0xA), 10.0));
        // A line heard now, or in the gap after one: the music is held.
        assert!(pipboy_holds_music(a, false, 0.5, line, 10.0));
        assert!(pipboy_holds_music(a, false, 0.5, line, 10.0 + MUSIC_HOLD - 0.1));
        // Nothing heard for longer than the hold, or nothing ever (static alone, a station
        // with no file to play): the music comes back.
        assert!(!pipboy_holds_music(a, false, 0.5, line, 10.0 + MUSIC_HOLD));
        assert!(!pipboy_holds_music(a, false, 0.5, None, 10.0));
        // The Radio volume at 0 (Music on, a station tuned and playing): the music stays.
        assert!(!pipboy_holds_music(a, false, 0.0, line, 10.0));
        // Off, out of range, at the poker table: never, whatever played.
        assert!(!pipboy_holds_music(None, false, 0.5, line, 10.0));
        // The Esc menu holds the radios and their clock: the music is let go meanwhile.
        assert!(!pipboy_holds_music(a, true, 0.5, line, 10.0));
        // Retuned to a quiet station: the last station's line does not hold it.
        assert!(!pipboy_holds_music(b, false, 0.5, line, 10.5));
    }

    #[test]
    fn a_line_counts_for_its_own_tuning_and_only_when_heard() {
        let (a, b) = (FormId(0xA), FormId(0xB));
        // A song heard on A is noted.
        assert_eq!(pipboy_line_seen(None, Some(a), Some(0.4), false, 10.0), Some((a, 10.0)));
        // Between lines on A it is kept...
        assert_eq!(pipboy_line_seen(Some((a, 10.0)), Some(a), None, false, 11.0), Some((a, 10.0)));
        // ...retuned to quiet B it is dropped, so B does not inherit A's hold.
        let after = pipboy_line_seen(Some((a, 10.0)), Some(b), None, false, 10.5);
        assert_eq!(after, None);
        assert!(!pipboy_holds_music(Some(b), false, 0.5, after, 10.5));
        // Switched off: dropped.
        assert_eq!(pipboy_line_seen(Some((a, 10.0)), None, None, false, 10.5), None);
        // A line played at no level (Radio While Talking 0 % in a conversation, the
        // station all static at the edge of its range) clears it at once.
        assert_eq!(pipboy_line_seen(Some((a, 10.0)), Some(a), Some(0.0), false, 10.5), None);
        assert!(!pipboy_holds_music(Some(a), false, 0.5, pipboy_line_seen(Some((a, 10.0)), Some(a), Some(0.0), false, 10.5), 10.5));
        // Muted in a gap between lines (Radio While Talking 0 % on entering a
        // conversation just after a song ended, the station gone all static): cleared too.
        assert_eq!(pipboy_line_seen(Some((a, 10.0)), Some(a), None, true, 10.5), None);
    }

    fn playing_line(station: u32, level: f32) -> Playing {
        Playing {
            entity: Entity::PLACEHOLDER,
            file: "radio/a.wav".into(),
            level: Arc::new(AtomicU32::new(level.to_bits())),
            meter: Arc::new(AtomicU32::new(0)),
            track: Track::Line { info: FormId(1), part: 0 },
            song: true,
            injected: false,
            station,
        }
    }

    /// Retuned to a received, broadcasting station with nothing to say yet: the line the
    /// Pip-Boy still holds from the station tuned away from is not that station's, so it
    /// neither holds the music nor carries the old hold over.
    #[test]
    fn a_line_of_the_station_tuned_away_from_is_not_credited() {
        let (a_ref, a, b_ref, b) = (FormId(0x10A), 0xA, FormId(0x10B), 0xB);
        let mut playing = HashMap::new();
        playing.insert(PIPBOY, playing_line(a, 0.4));
        // On A its song is heard.
        assert_eq!(pipboy_line_gain(&playing, Some((a_ref, a)), 0.5), Some(0.2));
        let last = pipboy_line_seen(None, Some(a_ref), pipboy_line_gain(&playing, Some((a_ref, a)), 0.5), false, 10.0);
        assert!(pipboy_holds_music(Some(a_ref), false, 0.5, last, 10.0));
        // Tuned to B, A's song still in the map: no gain for B, A's line dropped.
        assert_eq!(pipboy_line_gain(&playing, Some((b_ref, b)), 0.5), None);
        let after = pipboy_line_seen(last, Some(b_ref), pipboy_line_gain(&playing, Some((b_ref, b)), 0.5), false, 10.1);
        assert_eq!(after, None);
        assert!(!pipboy_holds_music(Some(b_ref), false, 0.5, after, 10.1));
        // Static under the Pip-Boy key is not a line either.
        playing.insert(PIPBOY, Playing { track: Track::Loop("static".into()), ..playing_line(b, 0.4) });
        assert_eq!(pipboy_line_gain(&playing, Some((b_ref, b)), 0.5), None);
    }

    #[test]
    fn radio_aids_parse() {
        let a = parse_aids("20:off, 3:next,10:tune=RNVTARef,12:previous,14:on").unwrap();
        assert_eq!(
            a,
            vec![
                (3.0, RadioAid::Next),
                (10.0, RadioAid::Tune("RNVTARef".into())),
                (12.0, RadioAid::Previous),
                (14.0, RadioAid::On),
                (20.0, RadioAid::Off)
            ]
        );
        assert!(parse_aids("3:louder").is_err());
        assert!(parse_aids("x:next").is_err());
        assert!(parse_aids("3:tune=").is_err());
    }

    #[test]
    fn codemod_station_ids_use_non_reference_window_and_never_hit_sim_world() {
        let mut radio = Radio::default();
        let tok_a = crate::codemod_hooks::HandleId::new(1).unwrap();
        let tok_b = crate::codemod_hooks::HandleId::new(2).unwrap();
        let id_a = radio.allocate_codemod_station_id(tok_a, |_| false).unwrap();
        let id_b = radio.allocate_codemod_station_id(tok_b, |_| false).unwrap();
        assert!(is_codemod_radio_synth_id(id_a));
        assert!(is_codemod_radio_synth_id(id_b));
        assert_ne!(id_a, id_b);
        assert!(id_a < FormId::FIRST_DYNAMIC.0, "must never overlap created-reference range 0xFF00_0000+");
        assert!(id_a < fnv_game::game::LAMBDA_BASE, "must stay below LAMBDA_BASE");

        // Even if sim.world and RadioPlaces somehow contained an enabled placed ref at `id_a`,
        // `enabled` and `received` refuse synthetic code-mod station IDs without querying sim.world,
        // while an identically placed vanilla station FormID is enabled and received.
        let vanilla_ref = 0x0010_0001u32;
        let mut sim = SimState::over_placed([
            crate::activate::tests::placed(id_a, id_a, 0x100),
            crate::activate::tests::placed(vanilla_ref, vanilla_ref, 0x100),
        ]);
        sim.world.set_enabled(FormId(id_a), true).unwrap();
        sim.world.set_enabled(FormId(vanilla_ref), true).unwrap();
        let mut places = RadioPlaces::default();
        let everywhere = Broadcast {
            range: fnv_world::radio::BroadcastRange::Everywhere,
            radius: 0.0,
            static_percent: 0.0,
            cell: 0x100,
            world: None,
            exterior: None,
        };
        places.sites.insert(
            id_a,
            Site { base: id_a, initially_disabled: false, broadcast: Some(everywhere.clone()) },
        );
        places.sites.insert(
            vanilla_ref,
            Site { base: vanilla_ref, initially_disabled: false, broadcast: Some(everywhere) },
        );
        let listener = Listener { world: 0, interior: None, position: [0.0; 3], parent: None };
        assert!(enabled(&sim, &places, None, vanilla_ref));
        assert_eq!(received(&sim, &places, None, vanilla_ref, &listener), Some(0.0));
        assert!(!enabled(&sim, &places, None, id_a));
        assert_eq!(received(&sim, &places, None, id_a, &listener), None);

        // Exhausting all slots in the window returns None cleanly instead of looping.
        let tok_full = crate::codemod_hooks::HandleId::new(999).unwrap();
        assert_eq!(radio.allocate_codemod_station_id(tok_full, |_| true), None);
    }

    #[test]
    fn codemod_station_ids_never_leak_into_save_hooks() {
        let mut w = World::new();
        w.init_resource::<Radio>();
        let tok = crate::codemod_hooks::HandleId::new(42).unwrap();
        let synth = w
            .resource_mut::<Radio>()
            .allocate_codemod_station_id(tok, |_| false)
            .unwrap();
        let vanilla = 0x0011_2233u32;
        w.resource_mut::<Radio>().received_once.extend([vanilla, synth]);

        let saved = (RECEIVED_SAVE_HOOK.save)(&w).expect("vanilla station saved");
        assert_eq!(saved, serde_json::json!([vanilla]));

        // A crafted save containing a synthetic ID is also stripped on load.
        let mut fresh = World::new();
        fresh.init_resource::<Radio>();
        let injected = serde_json::json!([vanilla, synth]);
        (RECEIVED_SAVE_HOOK.load)(&mut fresh, &injected);
        assert_eq!(fresh.resource::<Radio>().received_once, BTreeSet::from([vanilla]));
        assert!(!fresh.resource::<Radio>().received_once.contains(&synth));
    }
}
