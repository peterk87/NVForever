//! A station's next line: its songs are read, measured and opened off the main thread
//! ([`Coming`], [`Radio::opening`]).

use super::travel_tests::{app, clock, into, minute, until, OURS};
use super::*;
use fnv_game::data::{InfoDef, Response};

const TOPIC: FormId = FormId(0x700);
const INFO: FormId = FormId(0x701);
const SONG: FormId = FormId(0x702);
const LOST: FormId = FormId(0x703);

/// Have our station say the line of two songs and a word, nothing being on its air.
fn say_it(app: &mut App) {
    let script = ScriptState::over_plugins_with(&[], |d| {
        let response = |number, sound| Response { number, sound, ..Default::default() };
        let responses = vec![response(1, Some(SONG)), response(2, Some(LOST)), response(3, None)];
        d.infos.insert(INFO, InfoDef { topic: Some(TOPIC), response_chars: vec![0; 3], responses, ..Default::default() });
    });
    let w = app.world_mut();
    w.resource_scope(|w, mut radio: Mut<Radio>| {
        let start = radio.clock;
        radio.programmes.get_mut(&OURS.0).unwrap().on_air = None;
        let (places, sfx) = (w.resource::<RadioPlaces>(), w.resource::<Sfx>());
        let (bank, vfs) = (w.resource::<VoiceState>().bank.clone().unwrap(), &w.resource::<nvf_assets::GameData>().vfs);
        say(&mut radio, places, &script.rt.as_ref().unwrap().game, sfx, &bank, vfs, OURS.0, TOPIC, INFO, start);
    });
    // The line's data, for when it goes on the air; the Pip-Boy as it was.
    let old = std::mem::replace(&mut *w.resource_mut::<ScriptState>(), script);
    let pip = &old.rt.as_ref().unwrap().game.radio.pipboy;
    let (on, station) = (pip.on, pip.station);
    let new = &mut w.resource_mut::<ScriptState>().into_inner().rt.as_mut().unwrap().game.radio.pipboy;
    (new.on, new.station) = (on, station);
}

fn programme(w: &World) -> &Programme {
    &w.resource::<Radio>().programmes[&OURS.0]
}

fn station() -> (App, super::travel_tests::Files) {
    let (mut app, files) = app();
    std::fs::write(files.0.join("sound").join("song.wav"), minute()).unwrap();
    let vfs = Arc::new(fnv_vfs::Vfs::open(&files.0, &[]).unwrap());
    let schema = app.world().resource::<nvf_assets::GameData>().schema.clone();
    app.insert_resource(nvf_assets::GameData::new(vfs, schema));
    let sounds = &mut app.world_mut().resource_mut::<Sfx>().forms.sounds;
    for (id, file) in [(SONG, "song.wav"), (LOST, "lost.wav")] {
        sounds.insert(id, Sound { edid: Some(file.into()), file: Some(file.into()), ..Default::default() });
    }
    (app, files)
}

/// Its songs not known yet, a line waits off the air (the station is not taken for one
/// saying nothing), then starts from its beginning and is heard; known, it goes on the
/// air at once.
#[test]
fn a_line_goes_on_the_air_once_its_songs_are_measured() {
    let (mut app, _files) = station();
    say_it(&mut app);
    let p = programme(app.world());
    assert!(p.on_air.is_none() && p.coming.is_some());
    let asked = clock(&app);
    until(&mut app, "the line is on the air", |w| {
        let p = programme(w);
        assert!(!p.quiet);
        p.on_air.is_some()
    });
    let on = programme(app.world()).on_air.clone().unwrap();
    assert_eq!((on.info, on.parts.len(), on.started), (INFO, 3, asked));
    assert_eq!((on.parts[0].path.as_deref(), on.parts[0].seconds), (Some("sound\\song.wav"), 60.0));
    assert_eq!((on.parts[1].path.as_deref(), on.parts[1].song), (None, false), "a song that is not there is its text");
    until(&mut app, "the song is heard", |w| {
        let r = w.resource::<Radio>();
        r.playing.get(&PIPBOY).is_some_and(|p| p.track == Track::Line { info: INFO, part: 0 })
    });
    assert!(into(&app, OURS.0) < 1.0);
    assert!(app.world().resource::<Radio>().opening.is_empty());
    say_it(&mut app);
    assert!(programme(app.world()).on_air.is_some() && programme(app.world()).coming.is_none());
}

/// A conversation a script starts takes the place of a line that is not on the air yet.
#[test]
fn a_conversation_takes_a_coming_lines_place() {
    let (mut app, _files) = station();
    say_it(&mut app);
    app.world_mut().resource_mut::<Radio>().programmes.get_mut(&OURS.0).unwrap().pending = Some(None);
    app.update();
    let p = programme(app.world());
    assert!(p.coming.is_none() && p.on_air.is_none());
}

/// A file no decoder takes is not tried again each frame.
#[test]
fn a_song_that_does_not_open_is_remembered() {
    let (mut app, files) = station();
    std::fs::write(files.0.join("sound").join("one.wav"), b"no sound").unwrap();
    let w = app.world_mut();
    let mut radio = w.resource_mut::<Radio>();
    radio.files = Default::default();
    let e = radio.playing.remove(&PIPBOY).unwrap().entity;
    w.despawn(e);
    until(&mut app, "found broken", |w| matches!(w.resource::<Radio>().files.peek("sound\\one.wav"), Some(None)));
    for _ in 0..3 {
        app.update();
    }
    let r = app.world().resource::<Radio>();
    assert!(r.opening.is_empty() && !r.playing.contains_key(&PIPBOY));
}
