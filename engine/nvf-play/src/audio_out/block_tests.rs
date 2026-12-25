//! Sounds worked out in blocks (`Source::fill`) are the sounds worked out a sample at a time
//! ([`BLOCKS_AID`]), to the last bit: each decoder alone, and whole mixes through the output.

use super::*;
use crate::music::LayeredMusic;
use crate::reverb::{RoomSend, PRESETS};
use crate::sfx::{Pan, Panned, PcmSound};

/// Numbers that look random and are the same in every run.
pub(crate) struct Dice(pub u64);

impl Dice {
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let z = (self.0 ^ (self.0 >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        let z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    pub fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    pub fn part(&mut self) -> f32 {
        self.below(1001) as f32 / 1000.0
    }

    pub fn noise(&mut self, n: usize) -> Vec<f32> {
        (0..n).map(|_| self.next() as i32 as f32 / 2_147_483_648.0).collect()
    }
}

/// A 16-bit WAV file of noise.
pub(crate) fn wav(dice: &mut Dice, channels: u16, rate: u32, frames: usize) -> Arc<[u8]> {
    let data: Vec<u8> = (0..frames * channels as usize).flat_map(|_| ((dice.next() as i16) / 4).to_le_bytes()).collect();
    let mut file = Vec::new();
    file.extend(b"RIFF");
    file.extend((36 + data.len() as u32).to_le_bytes());
    file.extend(b"WAVEfmt ");
    file.extend(16u32.to_le_bytes());
    file.extend(1u16.to_le_bytes());
    file.extend(channels.to_le_bytes());
    file.extend(rate.to_le_bytes());
    file.extend((rate * channels as u32 * 2).to_le_bytes());
    file.extend((channels * 2).to_le_bytes());
    file.extend(16u16.to_le_bytes());
    file.extend(b"data");
    file.extend((data.len() as u32).to_le_bytes());
    file.extend(data);
    file.into()
}

/// The source `make` makes gives the same samples in blocks of any length, mixed with single
/// ones, as one by one, up to its end or `most` samples. `turn` changes its controls between
/// blocks (called with the same numbers for both).
pub(crate) fn fills_as_it_goes<S: Source>(what: &str, most: usize, make: impl Fn() -> S, turn: impl Fn(&mut Dice)) {
    let run = |blocks: bool| {
        let mut source = make();
        let mut dice = Dice(what.len() as u64);
        let mut out = Vec::new();
        loop {
            turn(&mut dice);
            let asked = 1 + dice.below([4, 300, 3000][out.len() % 3]);
            let mut block = vec![0.0; asked];
            // Thrown in both runs, so that both turn the same controls.
            let at_once = dice.below(5) > 0;
            let got = if blocks && at_once { source.fill(&mut block) } else { rodio::source::fill_by_samples(&mut source, &mut block) };
            out.extend(&block[..got]);
            if got < asked || out.len() >= most {
                return out;
            }
        }
    };
    same(what, &run(false), &run(true));
}

fn same(what: &str, one_by_one: &[f32], blocks: &[f32]) {
    assert_eq!(one_by_one.len(), blocks.len(), "{what}: the lengths");
    for (i, (a, b)) in one_by_one.iter().zip(blocks).enumerate() {
        // Silence of either sign is silence.
        assert!(a.to_bits() == b.to_bits() || (*a == 0.0 && *b == 0.0), "{what}: sample {i}: {a} one by one, {b} in blocks");
    }
}

/// Turns one of a placed sound's controls.
fn turn(pan: &Pan, dice: &mut Dice) {
    let ease = [0, 5, 150, 400][dice.below(4)];
    match dice.below(12) {
        0 | 1 => pan.set([dice.part(), dice.part()]),
        2 => pan.set_muffle(dice.part()),
        3 => pan.set_muffle_eased([0.0, dice.part()][dice.below(2)], ease),
        4 => pan.set_send(Some(dice.part()), ease),
        5 => pan.set_send(None, 0),
        6 => pan.set_gain_db(dice.part() * 20.0 - 14.0, ease),
        7 => pan.set_gain_db(0.0, ease),
        8 => pan.set_lowpass_hz(Some(200.0 + 9000.0 * dice.part()), ease),
        9 => pan.set_lowpass_hz(None, 0),
        _ => {}
    }
}

fn room(dice: &mut Dice) -> Option<RoomSend> {
    let preset = &PRESETS[dice.below(PRESETS.len())];
    (dice.below(3) > 0).then(|| RoomSend { send: dice.part(), cut_at_end: dice.below(4) == 0, ..RoomSend::full(preset) })
}

const RATES: [u32; 5] = [11_025, 22_050, 32_000, 44_100, 48_000];

fn pcm(dice: &mut Dice, pan: Option<Pan>, looped: bool) -> PcmSound {
    let channels = 1 + dice.below(2) as u16;
    let frames = 200 + dice.below(9000);
    let samples = dice.noise(frames * channels as usize);
    let sound = PcmSound::from_samples(samples, channels, RATES[dice.below(5)]);
    let room = room(dice);
    sound.with_controls(pan, room, looped)
}

fn layered(dice: &mut Dice, looping: bool) -> LayeredMusic {
    let (channels, rate, frames) = (1 + dice.below(2) as u16, RATES[dice.below(5)], 300 + dice.below(9000));
    let (music, levels) = LayeredMusic::single(wav(dice, channels, rate, frames), looping).expect("the file opens");
    levels[0].store(dice.part().to_bits(), Ordering::Relaxed);
    music
}

#[test]
fn placed_sounds_fill_as_they_go() {
    for seed in 0..60 {
        let mut dice = Dice(seed);
        let pan = Pan::new([0.8, 0.3]);
        let fade = dice.below(4) == 0;
        let turned = |pan: &Pan, d: &mut Dice| {
            turn(pan, d);
            if fade && d.below(30) == 0 {
                pan.trigger_fade_stop(40);
            }
        };
        // Both runs start from controls of their own, turned the same way.
        let sound = pcm(&mut dice, None, seed % 3 == 0);
        let what = format!("PCM sound {seed}");
        let now = std::cell::RefCell::new(pan.clone());
        fills_as_it_goes(
            &what,
            60_000,
            || {
                let fresh = Pan::new([0.8, 0.3]);
                *now.borrow_mut() = fresh.clone();
                sound.with_controls((seed % 4 > 0).then_some(fresh), sound.reverb().cloned(), seed % 3 == 0).decoder()
            },
            |d| turned(&now.borrow(), d),
        );
        let bytes = wav(&mut dice, 1 + (seed % 2) as u16, RATES[seed as usize % 5], 5000);
        let reverb = room(&mut dice);
        fills_as_it_goes(
            &format!("placed loop {seed}"),
            60_000,
            || {
                let fresh = Pan::new([0.8, 0.3]);
                *now.borrow_mut() = fresh.clone();
                let (inner, levels) = LayeredMusic::single(bytes.clone(), seed % 3 == 0).expect("the file opens");
                levels[0].store(0.7f32.to_bits(), Ordering::Relaxed);
                Panned { inner, pan: fresh, reverb: reverb.clone(), voice_filter: seed % 5 == 0, intercom_eq: seed % 5 == 1 }.decoder()
            },
            |d| turned(&now.borrow(), d),
        );
    }
}

/// A sound of parts with their own numbers of channels, and what is left of it.
#[derive(Clone, bevy::reflect::TypePath)]
struct Parts(std::collections::VecDeque<(u16, std::collections::VecDeque<f32>)>);

impl Iterator for Parts {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        let sample = self.0.front_mut()?.1.pop_front();
        if self.0[0].1.is_empty() {
            self.0.pop_front();
        }
        sample
    }
}

impl Source for Parts {
    fn current_span_len(&self) -> Option<usize> {
        Some(self.0.front().map_or(0, |part| part.1.len()))
    }

    fn channels(&self) -> rodio::ChannelCount {
        self.0.front().and_then(|part| rodio::ChannelCount::new(part.0)).unwrap_or(rodio::ChannelCount::MIN)
    }

    fn sample_rate(&self) -> rodio::SampleRate {
        rodio::SampleRate::new(44_100).unwrap()
    }

    fn total_duration(&self) -> Option<Duration> {
        None
    }
}

impl Decodable for Parts {
    type Decoder = Parts;

    fn decoder(&self) -> Parts {
        self.clone()
    }
}

#[test]
fn a_placed_sound_may_change_its_channels() {
    for seed in 0..20 {
        let mut dice = Dice(300 + seed);
        let parts = Parts(
            (0..12)
                .map(|_| {
                    let (channels, frames) = (1 + dice.below(3) as u16, 1 + dice.below(700));
                    (channels, dice.noise(frames * channels as usize).into())
                })
                .collect(),
        );
        let reverb = room(&mut dice);
        fills_as_it_goes(
            &format!("a sound of parts {seed}"),
            60_000,
            || Panned { inner: parts.clone(), pan: Pan::new([0.8, 0.3]), reverb: reverb.clone(), voice_filter: false, intercom_eq: false }.decoder(),
            |_| {},
        );
    }
}

/// An output with every kind of sound starting, turned, slowed, paused, stopped and ending
/// in it, `pulls` pulls of it.
struct Mix {
    out: AudioOut,
    volumes: SoundVolumes,
    playing: Vec<(Player, StopControl, Option<Pan>)>,
    blocks: bool,
}

impl Mix {
    fn new(blocks: bool) -> Mix {
        let volumes = SoundVolumes::default();
        let (out, _) = AudioOut::new(&volumes);
        out.bus.lock().unwrap().blocks = blocks;
        Mix { out, volumes, playing: Vec::new(), blocks }
    }

    fn play<S: Source + Send + 'static>(&mut self, decoder: S, category: SoundCategory, speed: f32, pan: Option<Pan>) {
        let player = Player::connect_new(self.out.category_mixer(category));
        let control = StopControl::new(speed);
        append_declicked(&player, GuardedSource { blocks: self.blocks, ..GuardedSource::new(decoder) }, &control);
        player.set_speed(speed);
        self.playing.push((player, control, pan));
    }

    fn start(&mut self, dice: &mut Dice) {
        let category = SoundCategory::ALL[dice.below(5)];
        let speed = [1.0, 1.0, 0.97, 1.31][dice.below(4)];
        let pan = Pan::new([dice.part(), dice.part()]);
        match dice.below(4) {
            0 => {
                let placed = dice.below(3) > 0;
                let looped = dice.below(3) == 0;
                let sound = pcm(dice, placed.then(|| pan.clone()), looped);
                self.play(sound.decoder(), category, speed, placed.then_some(pan));
            }
            1 => {
                let music = layered(dice, true);
                self.play(music.decoder(), category, speed, None);
            }
            _ => {
                let sound = Panned { reverb: room(dice), voice_filter: dice.below(5) == 0, ..Panned::new(layered(dice, true), pan.clone()) };
                self.play(sound.decoder(), category, speed, Some(pan));
            }
        }
    }

    fn event(&mut self, dice: &mut Dice) {
        if self.playing.is_empty() || dice.below(3) == 0 {
            return self.start(dice);
        }
        let k = dice.below(self.playing.len());
        let (player, control, pan) = &self.playing[k];
        match dice.below(12) {
            0 => player.pause(),
            1 | 2 => player.play(),
            3 => player.set_volume(dice.part()),
            4 => control.stop(),
            5 => {
                self.playing.swap_remove(k);
            }
            6 => self.volumes.set(SoundCategory::ALL[dice.below(5)], dice.part()),
            7 => self.volumes.set_duck(dice.part()),
            _ => {
                if let Some(pan) = pan {
                    turn(pan, dice);
                }
            }
        }
    }
}

#[test]
fn whole_mixes_sound_the_same_in_blocks() {
    for seed in 0..40 {
        let run = |blocks: bool| {
            let mut dice = Dice(1000 + seed);
            let mut mix = Mix::new(blocks);
            let mut all = Vec::new();
            for _ in 0..60 {
                mix.event(&mut dice);
                // The device's blocks, and pulls of other lengths.
                let samples = [512, 512, 960, 2 * (1 + dice.below(700)), 1 + dice.below(99)][dice.below(5)];
                all.extend(mix.out.drain_samples(samples));
            }
            let meters = SoundCategory::ALL.map(|c| {
                let m = &mix.volumes.0.meters;
                (m.heard[c.index()].load(Ordering::Relaxed), m.audible[c.index()].load(Ordering::Relaxed))
            });
            (all, meters, mix.out.stats.mix(), mix.playing.iter().map(|p| (p.0.empty(), p.0.get_pos())).collect::<Vec<_>>())
        };
        let (a, b) = (run(false), run(true));
        same(&format!("mix {seed}"), &a.0, &b.0);
        assert!(a.0.iter().any(|s| s.abs() > 0.01), "mix {seed} is heard");
        assert_eq!((a.1, a.2, a.3), (b.1, b.2, b.3), "mix {seed}: the meters, the ended sounds and the positions");
    }
}

/// `cargo test --release -p nvf-play --lib -- --ignored --nocapture sound_thread_cost`: what a
/// second of sound costs the audio thread, one by one and in blocks.
#[test]
#[ignore = "a measurement"]
fn sound_thread_cost() {
    let room = |k: usize| Some(RoomSend { send: 0.5, cut_at_end: false, ..RoomSend::full(&PRESETS[5 + k % 8]) });
    let loops = |mix: &mut Mix, n: usize, reverb: bool| {
        let mut dice = Dice(5);
        for k in 0..n {
            let (inner, levels) = LayeredMusic::single(wav(&mut dice, 2 - (k % 2) as u16, 44_100, 400_000), true).unwrap();
            levels[0].store(0.5f32.to_bits(), Ordering::Relaxed);
            let pan = Pan::new([0.4, 0.6]);
            let sound = Panned { reverb: room(k).filter(|_| reverb), ..Panned::new(inner, pan.clone()) };
            mix.play(sound.decoder(), SoundCategory::Effects, 1.0, Some(pan));
        }
    };
    let shots = |mix: &mut Mix, n: usize| {
        let mut dice = Dice(6);
        for k in 0..n {
            let pan = Pan::new([0.4, 0.6]);
            let sound = PcmSound::from_samples(dice.noise(200_000), 1, 44_100).with_controls(Some(pan.clone()), room(k), true);
            mix.play(sound.decoder(), SoundCategory::Effects, 1.0, Some(pan));
        }
    };
    type Scene<'a> = (&'a str, &'a dyn Fn(&mut Mix));
    let scenes: [Scene; 5] = [
        ("nothing plays", &|_| {}),
        ("10 loops", &|m| loops(m, 10, false)),
        ("10 loops with reverb", &|m| loops(m, 10, true)),
        ("10 effects with reverb", &|m| shots(m, 10)),
        ("20 loops, 10 effects, reverb", &|m| {
            loops(m, 20, true);
            shots(m, 10);
        }),
    ];
    for (what, fill) in scenes {
        let ms = [false, true].map(|blocks| {
            let mut mix = Mix::new(blocks);
            fill(&mut mix);
            mix.out.drain(4 * BLOCK);
            (0..5)
                .map(|_| {
                    let t = Instant::now();
                    for _ in 0..94 {
                        mix.out.drain(BLOCK);
                    }
                    t.elapsed().as_secs_f64() * 1000.0 * RATE as f64 / (94 * BLOCK / 2) as f64
                })
                .fold(f64::MAX, f64::min)
        });
        println!("{what}: {:.2} ms a second of sound one by one, {:.2} ms in blocks", ms[0], ms[1]);
    }
}
