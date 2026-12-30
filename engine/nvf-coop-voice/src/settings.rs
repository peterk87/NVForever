//! The voice chat rows of the settings page (Gameplay > Co-op, `settings_layout::SECTIONS`)
//! and the microphone list. The pause menu's Lobby page works the same settings
//! (`nvf_play::lobby`).

use bevy::prelude::*;
use fnv_util::words::{tr, trf};
use std::thread::JoinHandle;

use super::talk::TalkMode;
use super::{VoiceChat, VoiceStatus};
use nvf_play::settings::{add_choice_list, add_setting, set_note_now, ChoiceList, Setting, Slider};

pub const GROUP: &str = nvf_play::pause::GROUP_MENUS;

/// How often the list of microphones is read again (seconds) while the game runs [design].
const REFRESH_SECS: f32 = 10.0;

/// The words of the choice list for a missing microphone.
const NONE: &str = "No microphone found";

fn names_of(devices: &[String]) -> Vec<String> {
    if devices.is_empty() {
        vec![NONE.to_string()]
    } else {
        devices.to_vec()
    }
}

/// The choice a saved microphone name stands for among `devices`: the name if listed, else
/// the first (the default).
pub fn chosen(device: &str, devices: &[String]) -> String {
    names_of(devices).into_iter().nth(super::capture::pick_index(device, devices)).unwrap_or_default()
}

fn take_device(w: &mut World, name: &str) -> bool {
    let mut chat = w.resource_mut::<VoiceChat>();
    let Some(i) = chat.devices.iter().position(|d| d == name) else { return false };
    // The first listed is the system's default: kept as "the default", so a new default
    // follows.
    chat.device = if i == 0 { String::new() } else { name.to_string() };
    info!("co-op voice: input device {}", if i == 0 { "the default".to_string() } else { name.to_string() });
    true
}

fn take_mode(w: &mut World, name: &str) -> bool {
    let Some(m) = TalkMode::ALL.iter().find(|m| m.name() == name) else { return false };
    info!("co-op voice: talk mode {}", m.name());
    w.resource_mut::<VoiceChat>().mode = *m;
    true
}

fn percent(v: f32) -> String {
    format!("{:.0}%", v * 100.0)
}

/// The note of the Input Device row while a microphone is open: the level meter.
fn level_note(w: &World) -> Option<String> {
    let status = w.get_resource::<VoiceStatus>()?;
    let chat = w.get_resource::<VoiceChat>()?;
    if !chat.enabled {
        return None;
    }
    if let Some(e) = &status.error {
        return Some(trf("No microphone: {why}", &[("why", e)]));
    }
    status.device.as_ref()?;
    let n = (status.meter.clamp(0.0, 1.0) * 20.0).round() as usize;
    let bar = format!("{}{}", "|".repeat(n), ".".repeat(20 - n));
    let sending = if status.sending { format!(" {}", tr("Sending")) } else { String::new() };
    Some(format!("{} [{}]{}", tr("Level"), bar, sending))
}

pub fn register(app: &mut App) {
    add_setting(
        app,
        Setting {
            key: "coop-voice",
            group: GROUP,
            label: "Voice chat",
            note: "Talk to the other players by microphone, heard from your character and fading with distance. Off until you choose.",
            switches: "",
            get: |w| w.resource::<VoiceChat>().enabled,
            // The microphones are listed by `refresh_devices`, which sees it switched on.
            set: |w, on| {
                info!("co-op voice: {}", if on { "on" } else { "off" });
                w.resource_mut::<VoiceChat>().enabled = on;
            },
            slider: None,
        },
    );
    add_choice_list(
        app,
        Setting {
            key: "coop-voice-input",
            group: GROUP,
            label: "Input device",
            note: "The microphone voice chat uses. The meter shows what it hears while voice chat is on in a co-op game.",
            switches: "",
            get: |_| false,
            set: |_, _| {},
            slider: None,
        },
        ChoiceList {
            names: |w| names_of(&w.resource::<VoiceChat>().devices),
            chosen: |w| {
                let c = w.resource::<VoiceChat>();
                chosen(&c.device, &c.devices)
            },
            pick: take_device,
            save: |w| w.resource::<VoiceChat>().device.clone(),
            // A saved name no longer listed is kept, and falls back to the default when opened.
            load: |w, text| {
                w.resource_mut::<VoiceChat>().device = text.to_string();
                true
            },
            ask_keep: false,
        },
    );
    set_note_now(app, "coop-voice-input", level_note);
    add_choice_list(
        app,
        Setting {
            key: "coop-voice-mode",
            group: GROUP,
            label: "Talk mode",
            note: "Push to Talk sends while its control is held (B at first; rebind Voice: Push to Talk in Controls). Open Mic sends while you speak.",
            switches: "",
            get: |_| false,
            set: |_, _| {},
            slider: None,
        },
        ChoiceList {
            names: |_| TalkMode::ALL.iter().map(|m| m.name().to_string()).collect(),
            chosen: |w| w.resource::<VoiceChat>().mode.name().to_string(),
            pick: take_mode,
            save: |w| w.resource::<VoiceChat>().mode.name().to_string(),
            load: take_mode,
            ask_keep: false,
        },
    );
    let slider = |get: fn(&World) -> f32, set: fn(&mut World, f32), shown: Option<fn(f32) -> String>| Slider { get, set, min: 0.0, step: 0.05, shown };
    add_setting(
        app,
        Setting::slider(
            "coop-voice-threshold",
            GROUP,
            "Open mic threshold",
            "How loud you must be for Open Mic to send, on the level meter's scale. Sending carries on a moment after you stop.",
            slider(|w| w.resource::<VoiceChat>().threshold, |w, v| w.resource_mut::<VoiceChat>().threshold = v, None),
        ),
    );
    add_setting(
        app,
        Setting::slider(
            "coop-voice-mic",
            GROUP,
            "Mic volume",
            "How loud your voice is sent: half is the microphone as it is, full is twice that.",
            slider(|w| w.resource::<VoiceChat>().mic_volume, |w, v| w.resource_mut::<VoiceChat>().mic_volume = v, Some(percent)),
        ),
    );
    add_setting(
        app,
        Setting::slider(
            "coop-voice-volume",
            GROUP,
            "Voice volume",
            "How loud the other players' voices are, before their distance. Dialogue has its own Voice volume in Sound.",
            slider(|w| w.resource::<VoiceChat>().voice_volume, |w, v| w.resource_mut::<VoiceChat>().voice_volume = v, None),
        ),
    );
    app.add_systems(Update, refresh_devices);
}

/// Reads the list of microphones at the start, when voice chat is switched on and every
/// [`REFRESH_SECS`], on a thread of its own: the system may take long to list its devices, and
/// a frame that waited for it stood still [observed 2026-12-24: 1.0 s for the first list, on
/// the main thread].
fn refresh_devices(time: Res<Time<Real>>, mut chat: ResMut<VoiceChat>, mut next: Local<f32>, mut reading: Local<Option<JoinHandle<Vec<String>>>>, mut was_on: Local<bool>) {
    if reading.as_ref().is_some_and(JoinHandle::is_finished) {
        // One that panicked leaves the list as it was.
        if let Some(listed) = reading.take().and_then(|r| r.join().ok()) {
            if chat.devices != listed {
                chat.devices = listed;
            }
        }
    }
    // Just switched on (by the player, or by the settings kept from the last game): what is
    // listed may be old, so it is read now. One being read already is new enough.
    let switched_on = chat.enabled && !*was_on;
    *was_on = chat.enabled;
    let now = time.elapsed_secs();
    if (now < *next && !switched_on) || reading.is_some() {
        return;
    }
    *next = now + REFRESH_SECS;
    // Only while voice chat is on or its list has never been read: listing the devices
    // for nothing is not done [design].
    if !chat.enabled && !chat.devices.is_empty() {
        return;
    }
    *reading = std::thread::Builder::new()
        .name("nvf-voice-list".into())
        .spawn(|| {
            super::capture::input_devices()
        })
        .ok();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_chosen_microphone_is_the_saved_one_else_the_default() {
        let devices = vec!["Default".to_string(), "Headset".to_string()];
        assert_eq!(chosen("Headset", &devices), "Headset");
        assert_eq!(chosen("", &devices), "Default");
        assert_eq!(chosen("Gone", &devices), "Default");
        assert_eq!(chosen("x", &[]), NONE);
    }

    /// The list is read beside the frames, one reading at a time, and taken when it is there.
    #[test]
    fn the_microphones_are_listed_on_a_thread_of_their_own() {
        let mut app = App::new();
        app.init_resource::<Time<Real>>().insert_resource(VoiceChat { devices: vec!["left by another run".into()], enabled: true, ..default() });
        app.add_systems(Update, refresh_devices);
        app.update();
        let wanted = super::super::capture::input_devices();
        for _ in 0..2_000 {
            app.update();
            if app.world().resource::<VoiceChat>().devices == wanted {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panic!("not taken: {:?}, wanted {wanted:?}", app.world().resource::<VoiceChat>().devices);
    }

    /// Switching voice chat on does not wait for the system's list: the switch leaves the
    /// list as it is, and it is read again at once beside the frames.
    #[test]
    fn switching_voice_chat_on_lists_the_microphones_beside_the_frames() {
        let old = vec!["left by another run".to_string()];
        let mut app = App::new();
        // No time passes, so nothing is read because its turn has come.
        app.init_resource::<Time<Real>>().insert_resource(VoiceChat { devices: old.clone(), ..default() });
        register(&mut app);
        for _ in 0..3 {
            app.update();
        }
        assert_eq!(app.world().resource::<VoiceChat>().devices, old, "off: not read again");
        let row = app.world().resource::<nvf_play::settings::Settings>().list().iter().find(|s| s.key == "coop-voice").copied().expect("the switch");
        (row.set)(app.world_mut(), true);
        let chat = app.world().resource::<VoiceChat>();
        assert!(chat.enabled);
        assert_eq!(chat.devices, old, "the switch itself lists nothing");
        let wanted = super::super::capture::input_devices();
        for _ in 0..2_000 {
            app.update();
            if app.world().resource::<VoiceChat>().devices == wanted {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panic!("not taken: {:?}, wanted {wanted:?}", app.world().resource::<VoiceChat>().devices);
    }

    #[test]
    fn picking_the_first_microphone_keeps_the_default() {
        let mut w = World::new();
        w.insert_resource(VoiceChat { devices: vec!["Default".into(), "Headset".into()], device: "Headset".into(), ..default() });
        assert!(take_device(&mut w, "Default"));
        assert_eq!(w.resource::<VoiceChat>().device, "");
        assert!(take_device(&mut w, "Headset"));
        assert_eq!(w.resource::<VoiceChat>().device, "Headset");
        assert!(!take_device(&mut w, "Unknown"));
    }

    #[test]
    fn modes_are_taken_by_name_only() {
        let mut w = World::new();
        w.insert_resource(VoiceChat::default());
        assert!(take_mode(&mut w, "Open Mic"));
        assert_eq!(w.resource::<VoiceChat>().mode, TalkMode::OpenMic);
        assert!(!take_mode(&mut w, "Shout"));
    }

    #[test]
    fn the_level_note_says_nothing_while_voice_chat_is_off() {
        let mut w = World::new();
        w.insert_resource(VoiceChat::default());
        w.insert_resource(VoiceStatus { device: Some("Mic".into()), meter: 0.5, ..default() });
        assert_eq!(level_note(&w), None);
        w.resource_mut::<VoiceChat>().enabled = true;
        let note = level_note(&w).expect("a meter");
        assert!(note.contains("||||||||||"), "{note}");
        w.resource_mut::<VoiceStatus>().error = Some("none".into());
        assert!(level_note(&w).unwrap().contains("none"));
    }
}
