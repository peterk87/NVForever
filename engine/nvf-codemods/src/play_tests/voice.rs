use bevy::prelude::*;
use fnv_sim::FormId;
use fnv_voice::VoiceBank;
use nvf_play::{
    player::Player,
    script::ScriptState,
    sfx::{ActorSound, Panned, PcmSound, PlaySound},
    voice::{MOUTH_HEIGHT, VoicePlugin, VoiceState, voice_gain},
};

fn run_voice_play_distance_case(
    distance: f32,
    through: bool,
    with_audio_mod: bool,
) -> (f32, [f32; 2], f32, u64, u64) {
    use crate::codemod_audio_live::{AudioLiveBridge, CodemodAudioLivePlugin};
    use crate::codemods::{Session, m3b_tests};
    use fnv_game::game::{LineLook, Speech};
    use fnv_install::EngineHome;
    use fnv_sim::forms::{ActorBase, BaseData, BaseForm};
    use nvf_play::audio_decide::AudioPipeline;
    use nvf_play::music::LayeredMusic;
    use nvf_play::radio::RadioSound;
    use std::sync::Arc;

    const CELL: FormId = FormId(0x100);
    const SPEAKER_BASE: u32 = 0x300;
    const SPEAKER_REF: u32 = 0x200;
    const ACTIVATOR_BASE: u32 = 0x301;
    const ACTIVATOR_REF: u32 = 0x201;
    const TOPIC: FormId = FormId(0x400);
    const QUEST: u32 = 0x401;
    const VTYP: u32 = 0x402;
    const INFO: u32 = 0x0001_0001;

    let temp = tempfile::tempdir().unwrap();
    let data_dir = temp.path().join("data");
    let voice_dir = data_dir
        .join("sound")
        .join("voice")
        .join("falloutnv.esm")
        .join("maleadult01default");
    std::fs::create_dir_all(&voice_dir).unwrap();

    let pcm = vec![0u8; 4410];
    let mut wav = Vec::with_capacity(44 + pcm.len());
    wav.extend(b"RIFF");
    wav.extend(((36 + pcm.len()) as u32).to_le_bytes());
    wav.extend(b"WAVEfmt ");
    wav.extend(16u32.to_le_bytes());
    wav.extend(1u16.to_le_bytes());
    wav.extend(1u16.to_le_bytes());
    wav.extend(22050u32.to_le_bytes());
    wav.extend(44100u32.to_le_bytes());
    wav.extend(2u16.to_le_bytes());
    wav.extend(16u16.to_le_bytes());
    wav.extend(b"data");
    wav.extend((pcm.len() as u32).to_le_bytes());
    wav.extend(pcm);
    std::fs::write(voice_dir.join("testq_testt_00010001_1.wav"), wav).unwrap();

    let vfs = Arc::new(fnv_vfs::Vfs::open(&data_dir, &[]).unwrap());
    let mut ix = fnv_voice::VoiceIndex {
        plugins: vec!["FalloutNV.esm".into()],
        ..Default::default()
    };
    ix.lines.insert(
        INFO,
        fnv_voice::Line {
            quest: Some(QUEST),
            topic: Some(TOPIC.0),
            speaker: None,
            responses: vec![fnv_voice::Response {
                number: 1,
                ..Default::default()
            }],
        },
    );
    ix.edids.insert(QUEST, "TestQ".into());
    ix.edids.insert(TOPIC.0, "TestT".into());
    ix.voice_types.insert(VTYP, "MaleAdult01Default".into());
    ix.speakers.insert(SPEAKER_BASE, VTYP);
    let bank = Arc::new(VoiceBank::new(ix, vfs));

    let bases = vec![
        BaseForm {
            id: FormId(SPEAKER_BASE),
            sig: *b"NPC_",
            edid: Some("Speaker".into()),
            name: None,
            script: None,
            prompt: None,
            voice_filter: false,
            data: BaseData::Actor(ActorBase {
                entries: Vec::new(),
                attributes: None,
            }),
        },
        BaseForm {
            id: FormId(ACTIVATOR_BASE),
            sig: *b"TACT",
            edid: Some("Intercom".into()),
            name: None,
            script: None,
            prompt: None,
            voice_filter: false,
            data: BaseData::Activator,
        },
    ];
    let mut player_ref =
        nvf_play::sim::test_world::placed(FormId::PLAYER_REF.0, FormId::PLAYER_BASE.0);
    player_ref.cell = Some(CELL);
    player_ref.pos = [0.0, 0.0, 0.0];

    let mut speaker_ref = nvf_play::sim::test_world::placed(SPEAKER_REF, SPEAKER_BASE);
    speaker_ref.cell = Some(CELL);
    speaker_ref.pos = if through {
        [0.0, 0.0, 0.0]
    } else {
        [0.0, distance, 0.0]
    };

    let mut activator_ref = nvf_play::sim::test_world::placed(ACTIVATOR_REF, ACTIVATOR_BASE);
    activator_ref.cell = Some(CELL);
    activator_ref.pos = [0.0, distance, 0.0];

    let mut sim =
        nvf_play::sim::test_world::sim(bases, vec![player_ref, speaker_ref, activator_ref]);
    sim.world.get(FormId::PLAYER_REF).unwrap();
    sim.world.get(FormId(SPEAKER_REF)).unwrap();
    sim.world.get(FormId(ACTIVATOR_REF)).unwrap();
    let player = Player {
        heading: 0.0,
        pitch: 0.0,
        eye_height: MOUTH_HEIGHT,
        feet: [0.0, 0.0, 0.0],
        body_eye: None,
        body_view: None,
        placed: None,
    };

    let mut script = ScriptState::over_no_plugins();
    let bridge = AudioLiveBridge::new();
    if with_audio_mod {
        let home_dir = temp.path().join("home");
        std::fs::create_dir_all(&home_dir).unwrap();
        let home = EngineHome::new(&home_dir);
        let mod_dir = home.root.join("codemods").join("voice-gain-probe");
        std::fs::create_dir_all(&mod_dir).unwrap();
        std::fs::write(
            mod_dir.join("codemod.toml"),
            r#"
id = "voice-gain-probe"
name = "Voice gain probe"
version = "0.1.0"
api = "0.3.1"
runtime = "luau"
scripts = ["main.luau"]
authors = ["Test"]
license = "MIT"
description = "Voice metadata probe"
permissions = ["audio.control"]
function-prefix = "VoiceProbe_"
"#,
        )
        .unwrap();
        std::fs::write(
            mod_dir.join("main.luau"),
            r#"
function on_init()
    audio_live.register_sound_hook({ "voice" })
end
function on_sounds_start(items)
    local out = {}
    for i, item in ipairs(items) do
        local d = item.built_in
        d.level_db = item.info.distance_gain * -10.0
        out[i] = d
    end
    return out
end
"#,
        )
        .unwrap();
        let mut launch = m3b_tests::discover(&home);
        launch
            .set_enabled("voice-gain-probe", Some("audio.control"))
            .unwrap();
        launch.set_audio_live_bridge(bridge.clone());
        let rt = script.rt.as_mut().unwrap();
        let session = Session::start(Some(&launch), Default::default(), &mut rt.game);
        // These tests check what the mod's hook does, not its time: every parallel test
        // advances the one codemod engine's epoch, so a busy runner ran the hook past its
        // wall-clock limit (`AUDIO_EPOCHS`) and the sound came out unchanged (#8394). The
        // limit has its own tests in fnv-codemod.
        if let Some(host) = session.as_deref().and_then(|s| s.host.clone()) {
            host.lock().unwrap().lift_audio_time_limit();
        }
        rt.codemods = session.map(|s| s as Box<dyn nvf_play::codemod_hooks::CodemodSession>);
    }

    let speech = Speech {
        speaker: FormId(SPEAKER_REF),
        target: None,
        topic: TOPIC,
        info: FormId(INFO),
        remaining: 1.0,
        say_to: false,
        greeting: false,
        farewell: false,
        conversation: None,
        earlier_topics: Vec::new(),
        hello: false,
        look: LineLook::Both,
        response: 0,
        force_subtitles: false,
        two_d: false,
        end_ran: false,
        remote: false,
        leads_on: false,
        through: through.then_some(FormId(ACTIVATOR_REF)),
        speaks_as: None,
    };

    let mut app = App::new();
    app.add_plugins((
        MinimalPlugins,
        bevy::asset::AssetPlugin::default(),
        VoicePlugin,
        CodemodAudioLivePlugin,
    ))
    .insert_resource(script)
    .insert_resource(bridge)
    .insert_resource(sim)
    .insert_resource(player)
    .insert_resource(nvf_play::pause::Paused(false))
    .init_resource::<bevy::audio::GlobalVolume>()
    .init_resource::<nvf_play::audio_out::SoundSpeed>()
    .init_resource::<nvf_play::audio_out::SoundStops>()
    .init_resource::<AudioPipeline>()
    .init_resource::<Assets<AudioSource>>()
    .init_resource::<Assets<PcmSound>>()
    .init_resource::<Assets<Panned<LayeredMusic>>>()
    .init_resource::<Assets<Panned<RadioSound>>>()
    .add_message::<PlaySound>()
    .add_message::<ActorSound>()
    .init_resource::<VoiceState>();
    app.world_mut().resource_mut::<VoiceState>().bank = Some(bank);

    app.update();
    app.world_mut()
        .resource_mut::<ScriptState>()
        .rt
        .as_mut()
        .unwrap()
        .game
        .speech
        .push(speech);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        app.update();
        if app.world().resource::<VoiceState>().started >= 1 {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for async voice load"
        );
        std::thread::sleep(std::time::Duration::from_millis(1));
    }

    let snap = app
        .world()
        .resource::<AudioPipeline>()
        .snapshot_active_sounds();
    assert_eq!(snap.len(), 1, "expected one started voice sound");
    let reported_gain = snap[0].distance_gain;

    // The line's samples, unpacked where its file was read, or the file itself.
    let world = app.world();
    let samples = world
        .resource::<Assets<Panned<PcmSound>>>()
        .iter()
        .next()
        .map(|(_, asset)| &asset.pan);
    let file = world
        .resource::<Assets<Panned<AudioSource>>>()
        .iter()
        .next()
        .map(|(_, asset)| &asset.pan);
    let pan = samples
        .or(file)
        .expect("expected spawned panned voice asset");
    let pan_gains = pan.get();
    let mod_db = pan.gain_db_eased().0;

    let vs = app.world().resource::<VoiceState>();
    (reported_gain, pan_gains, mod_db, vs.started, vs.unheard)
}
#[test]
fn talking_activator_say_at_5000_units_reports_full_distance_gain_to_audio_mod() {
    let (reported_gain, pan_gains, mod_db, started, unheard) =
        run_voice_play_distance_case(5000.0, true, true);
    assert_eq!(started, 1);
    assert_eq!(unheard, 0);
    assert_eq!(reported_gain, 1.0);
    assert_eq!(mod_db, -10.0, "audio mod must receive distance_gain == 1.0");
    assert!((pan_gains[0] - 1.0).abs() < 1e-5 && (pan_gains[1] - 1.0).abs() < 1e-5);
}

#[test]
fn ordinary_3d_say_at_5000_units_still_attenuates_to_zero() {
    let (reported_gain, pan_gains, mod_db, started, unheard) =
        run_voice_play_distance_case(5000.0, false, true);
    assert_eq!(started, 1);
    assert_eq!(unheard, 1);
    assert_eq!(reported_gain, 0.0);
    assert_eq!(mod_db, 0.0, "audio mod must receive distance_gain == 0.0");
    assert_eq!(pan_gains, [0.0, 0.0]);
}

#[test]
fn nearby_3d_say_controls_keep_expected_distance_gain() {
    let (near_gain, near_pan, near_db, _, near_unheard) =
        run_voice_play_distance_case(300.0, false, true);
    assert_eq!(near_unheard, 0);
    assert_eq!(near_gain, 1.0);
    assert_eq!(near_db, -10.0);
    assert!((near_pan[0] - 1.0).abs() < 1e-5 && (near_pan[1] - 1.0).abs() < 1e-5);

    let expected_mid = voice_gain(1300.0);
    let (mid_gain, mid_pan, mid_db, _, mid_unheard) =
        run_voice_play_distance_case(1300.0, false, true);
    assert_eq!(mid_unheard, 0);
    assert!((mid_gain - expected_mid).abs() < 1e-6);
    assert!((mid_db - expected_mid * -10.0).abs() < 1e-4);
    assert!((mid_pan[0] - expected_mid).abs() < 1e-5 && (mid_pan[1] - expected_mid).abs() < 1e-5);
}

#[test]
fn default_playback_without_audio_mods_is_unchanged() {
    let (through_gain, through_pan, through_db, through_started, through_unheard) =
        run_voice_play_distance_case(5000.0, true, false);
    assert_eq!(through_started, 1);
    assert_eq!(through_unheard, 0);
    assert_eq!(through_gain, 1.0);
    assert_eq!(through_db, 0.0);
    assert!((through_pan[0] - 1.0).abs() < 1e-5 && (through_pan[1] - 1.0).abs() < 1e-5);

    let (plain_gain, plain_pan, plain_db, plain_started, plain_unheard) =
        run_voice_play_distance_case(5000.0, false, false);
    assert_eq!(plain_started, 1);
    assert_eq!(plain_unheard, 1);
    assert_eq!(plain_gain, 0.0);
    assert_eq!(plain_db, 0.0);
    assert_eq!(plain_pan, [0.0, 0.0]);
}
