//! The extender's input functions' side in the engine (task D6;
//! docs/spec-notes/ext-input.md): each frame, right after Bevy reads the devices, the
//! keys and mouse buttons held and the controls' bindings go to the script runtime
//! (`fnv_game::script_input`), the keys scripts disabled go to [`ScriptBlocked`] (which
//! `bindings::ControlInput` leaves out, so the player's controls ignore them), and the
//! keys scripts tapped are pressed for one frame.
//!
//! The bindings are turned into the extender's codes when they change, not every frame, and
//! [`Bindings`] is written only for a script's SetControl: a write tells everything that keeps
//! something made from the bindings to make it again. The controller's buttons are looked up for
//! the controls scripts closed only while a script closes something. `NVF_INPUT_KEPT=0` does all of
//! it every frame, to compare.

use fnv_extender::traits::*;
use crate::bindings::{dik_key, Binding, Bindings, Control, ControlInput, GAME_CONTROLS, GAME_INI_CONTROLS};
use bevy::prelude::*;
use bevy::input::mouse::MouseWheel;
use bevy::window::PrimaryWindow;
use fnv_sim::FormId;
use fnv_game::script_input::{KeyCodeWords, MOUSE_BASE};

pub struct ScriptInputPlugin;

/// Physical script input observes acknowledged cursor state before callbacks.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct ScriptInputSet;

#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct ScriptPadBlockSet;

impl Plugin for ScriptInputPlugin {
    fn build(&self, app: &mut App) {
        crate::ScriptStep::Handover.configure(app);
        crate::player::MoveStep::Scripts.configure(app);
        crate::os_key_layout::capture_main_thread();
        app.init_resource::<ScriptBlocked>()
            .init_resource::<ScriptPadBlock>()
            .init_resource::<MenuPadButtons>()
            .add_message::<MouseWheel>()
            .configure_sets(PreUpdate, ScriptInputSet.after(bevy::input::InputSystems).after(crate::codemod_hooks::FrameBegin).before(crate::pipboy::TouchPointerSet))
            // [design, #2200] Scripts see consumed switching presses as absent too.
            // Order `sync_script_pad_block` before every filtered ActionPads consumer in PreUpdate
            // (menu translation, binding resolver, ask-hold settling, pointer follow, and ScriptInputSet)
            // without membership in ScriptInputSet (which would create a transitive set cycle).
            .add_systems(
                PreUpdate,
                sync_script_pad_block
                    .in_set(ScriptPadBlockSet)
                    .after(crate::codemod_hooks::FrameBegin)
                    .after(crate::script_draw::collect_refreshes)
                    .before(ScriptInputSet)
                    .before(crate::pad::menu_keys)
                    .before(crate::pad::resolver::resolve)
                    .before(crate::bindings::settle_ask_hold)
                    .before(crate::pad::pointer::follow),
            )
            .add_systems(PreUpdate, script_input.in_set(ScriptInputSet).after(crate::pad::device::automatic).after(crate::pad::update_stick_buttons))
            .add_systems(PreUpdate, publish_virtual_controls.run_if(resource_exists::<Bindings>).after(script_input).before(crate::pipboy::TouchPointerSet).after(crate::pad::PlatformInputSystems::Remember).before(bevy::ui::UiSystems::Focus))
            // The player's state the scripts read (sights up, for the HUD bars' aiming
            // condition) is handed over after combat has updated it this frame and before
            // the scripts run [design]; so is the magazine's count (GetPlayerCurrentAmmoRounds
            // reads this frame's, after a shot, #7899).
            .add_systems(Update, tell_player_state.in_set(crate::ScriptStep::Handover).after(crate::PlaySet::Activation))
            // The mod-file roots are in place, and `tell_magazine` applies the scripts' pending
            // ammo writes (SetPlayerCurrentAmmoRounds), which must reach combat before it
            // steps: first in the frame, before any system of `Update` reads the script
            // runtime or the magazine (#7899).
            .add_systems(First, (mod_file_roots, tell_magazine).chain())
            // The scripts' moves (SetPlayerMovementFlags, Jump, SetAutoMove, SetVelEx) go on
            // the controls once they are read and before the player's body steps on them;
            // after the step, the next frame's controls would overwrite them (#7899).
            .add_systems(Update, script_moves.in_set(crate::player::MoveStep::Scripts).after(crate::PlaySet::Input).before(crate::PlaySet::Physics));
        #[cfg(target_os = "windows")]
        app.configure_sets(PreUpdate, ScriptPadBlockSet.after(crate::script_cursor::refresh));
        #[cfg(not(target_os = "windows"))]
        app.configure_sets(PreUpdate, ScriptPadBlockSet.after(crate::script_switches::refresh_cursor));
    }
}

/// The keys and mouse buttons scripts disabled (DisableKey, DisableControl), and on a
/// controller the controls DisableControl disabled and the buttons DisableButton did
/// (#8723): DisableControl, with JIP, "also covers a controller" [documented:
/// DisableControl; EnableControl; docs/spec-notes/ext-input.md §3], DisableButton takes
/// the controller button bits [documented: DisableButton; ext-input.md §3a].
#[derive(Resource, Default)]
pub struct ScriptBlocked {
    pub keys: Vec<KeyCode>,
    pub mouse: Vec<MouseButton>,
    /// The controls DisableControl disabled, closed on the controller too.
    pub controls: Vec<Control>,
    /// The controller buttons DisableButton disabled, as the extender's bits.
    pub pad_buttons: u32,
    /// The controller triggers DisableTrigger disabled (`[left, right]`).
    pub pad_triggers: [bool; 2],
    /// The controller sticks SetStickDisabled disabled (`[left, right]`).
    pub pad_sticks: [bool; 2],
    /// Controls whose controller press began, or went on, while scripts closed them: closed
    /// until the button is let go, the frame it comes up included [design, #8723]. As a
    /// disabled key's press never acts once the key is enabled again, a press acted on at
    /// its release (a press sharing a hold, `crate::pad::resolver`) does not act when the
    /// script's block was lifted before the release.
    pub pad_latched: Vec<Control>,
}

impl ScriptBlocked {
    /// Whether controller button `b` is closed by DisableButton or DisableTrigger.
    pub fn pad_button(&self, b: GamepadButton) -> bool {
        (pad_bit(b) & self.pad_buttons != 0)
            || (b == GamepadButton::LeftTrigger2 && self.pad_triggers[0])
            || (b == GamepadButton::RightTrigger2 && self.pad_triggers[1])
    }
}

/// Controller triggers (`DisableTrigger`/`EnableTrigger`) and sticks (`SetStickDisabled`)
/// currently suppressed by scripts, read by [`crate::pad::ActionPads`] without conflicting
/// with `ResMut<ScriptBlocked>`.
#[derive(Resource, Default, Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScriptPadBlock {
    pub triggers: [bool; 2],
    pub sticks: [bool; 2],
}

fn sync_script_pad_block(
    script: Option<Res<crate::script::ScriptState>>,
    mut block: ResMut<ScriptPadBlock>,
) {
    if let Some(rt) = script.as_deref().and_then(|s| s.rt.as_ref()) {
        block.triggers = rt.game.jip2.told.pad.disabled_triggers;
        block.sticks = rt.game.jip2.told.pad.disabled_sticks;
    } else {
        *block = ScriptPadBlock::default();
    }
}

/// The controller buttons the open menu has for its own keys this frame, which the
/// controller functions read as up (`crate::pad::menu_taken_buttons`) [hypothesis, #9216];
/// once the World Map closes, also its A until release [design, #10087].
#[derive(Resource, Default, Debug)]
pub struct MenuPadButtons(pub Vec<GamepadButton>);

/// The extender's bit of a controller button ([`PAD_BITS`]); 0 for one it has none for.
pub(crate) fn pad_bit(b: GamepadButton) -> u32 {
    PAD_BITS.iter().find(|(p, _)| *p == b).map_or(0, |(_, m)| *m)
}

/// The actual non-key movement view used by IsControlPressed, without inventing
/// physical keys. Both the publisher and App regression use this central admission.
pub fn admitted_virtual_controls(input: &ControlInput) -> std::collections::BTreeSet<u8> {
    GAME_CONTROLS[..GAME_INI_CONTROLS].iter().enumerate().filter_map(|(i,(c,_,_))|
        (matches!(c,Control::Forward|Control::Back|Control::SlideLeft|Control::SlideRight) && input.touch_movement_pressed(*c)).then_some(i as u8)).collect()
}
fn publish_virtual_controls(
    input: ControlInput,
    play: Option<Res<State<crate::PlayState>>>,
    windows: Query<&Window, With<PrimaryWindow>>,
    console: Option<Res<crate::console::Console>>,
    switching: Option<Res<crate::pad::SwitchingInput>>,
    mut script: Option<ResMut<crate::script::ScriptState>>,
) {
    if let Some(rt) = script.as_mut().and_then(|s| s.rt.as_mut()) {
        rt.game.input.virtual_controls = admitted_virtual_controls(&input);
        if play.is_some_and(|s| *s.get() != crate::PlayState::Playing) {
            // The pause screen and console can leave Game::menu empty. The first
            // mod enabled here can already poll input in its init callback.
            rt.game.senses.any_prompt_shown = Some(false);
            rt.game.input.played_controls = Some(Default::default());
            return;
        }
        // A continuing script hold is already in the event mask. Read the hardware
        // buttons directly so a mod can still see a control it consumed.
        rt.game.input.played_controls = rt.codemods.as_ref().and_then(|mods| {
            if !mods.is_host_active() {
                return None;
            }
            if input.suppressed() || windows.single().is_ok_and(|w| !w.focused) {
                return Some(Default::default());
            }
            let snapshot = &rt.game.input;
            let mut mask = fnv_game::script_input::PlayedControls {
                pad: snapshot.pad_controls,
                ..Default::default()
            };
            if let Some(blocked) = input.blocked.as_deref().filter(|b| !b.pad_latched.is_empty()) {
                for (i, (control, ..)) in GAME_CONTROLS[..GAME_INI_CONTROLS].iter().enumerate() {
                    if blocked.pad_latched.contains(control) {
                        mask.pad &= !(1 << i);
                    }
                }
            }
            if input.bindings.device == crate::bindings::InputDevice::Controller
                && !crate::bindings::keys_with_pad()
            {
                return Some(mask);
            }
            // Standalone apps without the selector have only the pre-tap snapshot.
            let admitted = |code: u16| {
                !snapshot.key_disabled(code)
                    && (switching.is_some()
                        || (snapshot.held.contains(&code) && !snapshot.script_held.contains(&code)))
            };
            for (i, &(key, mouse)) in snapshot.bindings.iter().enumerate() {
                let down = key.filter(|&k| admitted(k)).and_then(|k| dik_key(k as u8));
                let button = mouse.filter(|&m| admitted(m)).and_then(mouse_of);
                if down.is_some_and(|k| {
                    input.keys.physical_pressed(k)
                        && !console.as_ref().is_some_and(|c| c.captures_key(k))
                }) {
                    mask.keys |= 1 << i;
                }
                if button.is_some_and(|m| input.mouse.physical_pressed(m)) {
                    mask.mouse |= 1 << i;
                }
            }
            Some(mask)
        });
    }
}

/// The extender's code of a mouse button: 256 left, 257 right, 258 middle, then the extra
/// buttons [documented: Template:DirectX Scancodes].
fn mouse_code(b: MouseButton) -> Option<u16> {
    Some(MOUSE_BASE
        + match b {
            MouseButton::Left => 0,
            MouseButton::Right => 1,
            MouseButton::Middle => 2,
            MouseButton::Back => 3,
            MouseButton::Forward => 4,
            MouseButton::Other(n) if n < 8 => n,
            MouseButton::Other(_) => return None,
        })
}

fn mouse_of(code: u16) -> Option<MouseButton> {
    [MouseButton::Left, MouseButton::Right, MouseButton::Middle, MouseButton::Back, MouseButton::Forward, MouseButton::Other(5), MouseButton::Other(6), MouseButton::Other(7)]
        .into_iter()
        .find(|&b| mouse_code(b) == Some(code))
}

fn key_code(k: KeyCode) -> Option<u16> {
    if !keeps() {
        return (0u8..=255).find(|&c| dik_key(c) == Some(k)).map(u16::from);
    }
    // `dik_key` the other way round, made once: the first code that gives the key.
    static CODES: std::sync::OnceLock<bevy::platform::collections::HashMap<KeyCode, u16>> = std::sync::OnceLock::new();
    CODES
        .get_or_init(|| {
            let mut codes = bevy::platform::collections::HashMap::default();
            for c in 0u8..=255 {
                if let Some(k) = dik_key(c) {
                    codes.entry(k).or_insert(u16::from(c));
                }
            }
            codes
        })
        .get(&k)
        .copied()
}

/// `NVF_INPUT_KEPT=0`: the bindings' codes and the closed controls worked out every frame,
/// as before (module notes).
fn keeps() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("NVF_INPUT_KEPT").map_or(true, |v| v.trim() != "0"))
}

/// What [`script_input`] keeps from frame to frame beside its taps.
#[derive(Default)]
struct KeptInput {
    cursors: PhysicalCursors,
    /// The first 28 controls' key and mouse button as the extender's codes; empty until they
    /// are asked for after the bindings changed.
    codes: Vec<(Option<u16>, Option<u16>)>,
}

#[cfg(test)]
#[test]
fn console_tab_stays_hidden_from_script_polling_and_handlers_until_release() {
    use bevy::input::{ButtonState, InputPlugin, keyboard::{Key, KeyboardInput}};
    use crate::{console::{Console, ReadFocusModifiers, capture_tab}, script::ScriptState};
    use fnv_game::game::RunCtx;
    use fnv_script::vm::XVal;

    let mut app = App::new();
    app.add_plugins(InputPlugin)
        .add_message::<bevy::window::WindowFocused>()
        .init_resource::<Console>()
        .init_resource::<ReadFocusModifiers>()
        .init_resource::<ScriptBlocked>()
        .insert_resource(ScriptState::over_no_plugins())
        .add_systems(PreUpdate, (capture_tab, script_input).chain().after(bevy::input::InputSystems))
        .add_systems(Update, |mut state: ResMut<ScriptState>| state.rt.as_mut().unwrap().game.tick());
    app.world_mut().resource_mut::<Console>().open = true;
    let code = key_code(KeyCode::Tab).unwrap();
    {
        let mut state = app.world_mut().resource_mut::<ScriptState>();
        let game = &mut state.rt.as_mut().unwrap().game;
        let files = fnv_ui::MemSource::default().with("keys.xml", r#"<menu name="HUDMainMenu"><_Downs>0</_Downs></menu>"#);
        game.ui_tree.load_menu(&files, "keys.xml").unwrap();
        let setup = format!(
            "Begin Function {{}}\nSetFunctionValue (SetOnKeyDownEventHandler (Begin Function {{int key}}\n\
             SetUIFloat \"HUDMainMenu/_Downs\" ((GetUIFloat \"HUDMainMenu/_Downs\") + 1)\nEnd) 1 {code})\nEnd"
        );
        assert_eq!(game.run_query(&setup, RunCtx::default()).unwrap(), XVal::Num(1.0));
    }
    let send_tab = |app: &mut App, state, repeat| {
        app.world_mut().write_message(KeyboardInput {
            key_code: KeyCode::Tab, logical_key: Key::Tab, state, text: None, repeat, window: Entity::PLACEHOLDER,
        });
    };
    let check = |app: &mut App, pressed, downs| {
        app.update();
        let mut state = app.world_mut().resource_mut::<ScriptState>();
        let game = &mut state.rt.as_mut().unwrap().game;
        let value = fnv_extender::nvse::call(game, &RunCtx::default(), "iskeypressed", None, &[XVal::Num(f64::from(code))]).unwrap().unwrap();
        assert_eq!(value, XVal::Num(pressed));
        assert_eq!(game.ui_tree.get_float("HUDMainMenu/_Downs"), Some(downs));
    };

    send_tab(&mut app, ButtonState::Pressed, false);
    check(&mut app, 0.0, 0.0);
    send_tab(&mut app, ButtonState::Released, false);
    check(&mut app, 0.0, 0.0);
    app.world_mut().resource_mut::<Console>().open = false;
    send_tab(&mut app, ButtonState::Pressed, false);
    check(&mut app, 1.0, 1.0);
    send_tab(&mut app, ButtonState::Released, false);
    check(&mut app, 0.0, 1.0);

    app.world_mut().resource_mut::<Console>().open = true;
    send_tab(&mut app, ButtonState::Pressed, false);
    check(&mut app, 0.0, 1.0);
    app.world_mut().resource_mut::<Console>().open = false;
    send_tab(&mut app, ButtonState::Pressed, true);
    check(&mut app, 0.0, 1.0);
    send_tab(&mut app, ButtonState::Released, false);
    send_tab(&mut app, ButtonState::Pressed, false);
    check(&mut app, 1.0, 2.0);
    check(&mut app, 1.0, 2.0);
}

/// Let go of a key or mouse button the scripts pressed.
fn release(c: u16, keys: &mut ButtonInput<KeyCode>, mouse: &mut ButtonInput<MouseButton>) {
    match c.checked_sub(MOUSE_BASE) {
        Some(_) => mouse_of(c).into_iter().for_each(|b| mouse.release(b)),
        None => dik_key(c as u8).into_iter().for_each(|k| keys.release(k)),
    }
}

/// This frame's physical key and mouse-button messages, read beside Bevy's own input
/// systems; absent in apps without the input plugin.
type PhysicalMessages<'w> = (
    Option<Res<'w, Messages<bevy::input::keyboard::KeyboardInput>>>,
    Option<Res<'w, Messages<bevy::input::mouse::MouseButtonInput>>>,
);

#[derive(Default)]
struct PhysicalCursors(
    bevy::ecs::message::MessageCursor<bevy::input::keyboard::KeyboardInput>,
    bevy::ecs::message::MessageCursor<bevy::input::mouse::MouseButtonInput>,
);

/// The key and mouse codes whose last physical message since the previous run was a
/// press: the player pressed them again while a script's tap held them down, so ending the
/// tap must not let them go.
fn physical_downs(physical: &PhysicalMessages, cursors: &mut PhysicalCursors) -> std::collections::BTreeSet<u16> {
    use bevy::input::ButtonState;
    let mut last = std::collections::BTreeMap::new();
    if let Some(m) = physical.0.as_deref() {
        for e in cursors.0.read(m) {
            if let Some(c) = key_code(e.key_code) {
                last.insert(c, e.state == ButtonState::Pressed);
            }
        }
    }
    if let Some(m) = physical.1.as_deref() {
        for e in cursors.1.read(m) {
            if let Some(c) = mouse_code(e.button) {
                last.insert(c, e.state == ButtonState::Pressed);
            }
        }
    }
    last.into_iter().filter_map(|(c, down)| down.then_some(c)).collect()
}

/// Menu state, the buttons hidden from tell_player_state and this game's map confirmation latch.
type MenuNow<'w, 's> = (
    Option<Res<'w, State<crate::PlayState>>>, Option<Res<'w, crate::pause::Paused>>, crate::pad::MenuPages<'w>,
    Option<ResMut<'w, MenuPadButtons>>, Local<'s, Vec<Entity>>,
);

/// The words of the key codes in the texts scripts are handed (`&sUActnVats;`), those the
/// screen shows by the same bindings (`crate::lockpick::help::expand_keys`, #11134).
pub(crate) fn key_words(bindings: &Bindings) -> KeyCodeWords {
    let bindings = bindings.clone();
    KeyCodeWords::new(move |text| crate::lockpick::help::expand_keys(text, &bindings))
}

#[allow(clippy::too_many_arguments)]
fn script_input(
    mut script: Option<ResMut<crate::script::ScriptState>>,
    mut bindings: Option<ResMut<Bindings>>,
    mut keys: ResMut<ButtonInput<KeyCode>>,
    mut mouse: ResMut<ButtonInput<MouseButton>>,
    mut wheel: MessageReader<MouseWheel>,
    primary: Query<Entity, With<PrimaryWindow>>,
    mut blocked: ResMut<ScriptBlocked>,
    switching: Option<Res<crate::pad::SwitchingInput>>,
    pads: crate::pad::ActionPads,
    (sticks, resolver): (Option<Res<crate::pad::StickButtons>>, Option<Res<crate::pad::resolver::PadResolver>>),
    mut tapped: Local<Vec<u16>>,
    mut script_held: Local<Vec<u16>>,
    console: Option<Res<crate::console::Console>>,
    physical: PhysicalMessages,
    mut kept: Local<KeptInput>,
    (play, paused, pages, mut menu_pad, mut map_confirm): MenuNow,
) {
    // Last frame's taps end, except where the player's own press holds the input now
    // [design, #7548]: a tap of a key the player already held never joins `tapped` (below),
    // and a real press of a tapped key in the frame since keeps it down until the real
    // key-up, which Bevy applies itself.
    let down = physical_downs(&physical, &mut kept.cursors);
    for c in tapped.drain(..).filter(|c| !down.contains(c)) {
        release(c, &mut keys, &mut mouse);
    }
    // Wheel directions are physical pulses, not MouseButton::Other aliases. Drain
    // current messages even without a runtime/window so they cannot replay later.
    let window = primary.single().ok();
    let mut wheel_codes = [false; 2];
    for event in wheel.read() {
        if Some(event.window) != window || !event.y.is_finite() { continue; }
        if event.y > 0.0 { wheel_codes[0] = true; }
        else if event.y < 0.0 { wheel_codes[1] = true; }
    }
    // Before the return below: a change made while no game runs is only told in this frame.
    if bindings.as_ref().is_some_and(|b| b.is_changed()) {
        kept.codes.clear();
    }
    let Some(rt) = script.as_deref_mut().and_then(|s| s.rt.as_mut()) else { return };
    let top_menu = rt.game.top_menu();
    let input = &mut rt.game.input;
    input.key_layout.get_or_insert_with(crate::os_key_layout::query);
    // Keys scripts held last frame and no longer hold (ReleaseKey, ReleaseControl) are let go.
    for c in script_held.drain(..).filter(|c| !input.script_held.contains(c)) {
        release(c, &mut keys, &mut mouse);
    }
    // SetControl's changes reach the player's controls first. Without one the bindings are
    // only read: taking them to write would mark them changed in every frame.
    if let Some(b) = bindings.as_mut().filter(|_| !input.rebinds.is_empty() || !keeps()) {
        kept.codes.clear();
        if !keeps() {
            b.set_changed();
        }
        for (c, mouse, code) in std::mem::take(&mut input.rebinds) {
            let Some(&(control, _, _)) = GAME_CONTROLS.get(c) else { continue };
            let old = b.get(control);
            let new = if mouse {
                Binding { mouse: code.and_then(mouse_of), ..old }
            } else {
                Binding { key: code.and_then(|k| u8::try_from(k).ok()).and_then(dik_key), ..old }
            };
            b.set(control, new);
        }
    }
    let action_keys = switching.as_ref().map_or_else(|| std::borrow::Cow::Borrowed(&*keys), |s| s.filter(&keys));
    let action_mouse = switching.as_ref().map_or_else(|| std::borrow::Cow::Borrowed(&*mouse), |s| s.filter(&mouse));
    // This snapshot drives polling, bound controls, and script key edges.
    input.held = action_keys.get_pressed()
        .filter(|&&k| !console.as_ref().is_some_and(|c| c.captures_key(k)))
        .filter_map(|&k| key_code(k)).chain(action_mouse.get_pressed().filter_map(|&b| mouse_code(b))).collect();
    drop((action_keys, action_mouse));
    // 264/265 are the documented up/down wheel codes. Rebuilding held each frame
    // releases a direction immediately when that frame has no matching message.
    input.held.extend(wheel_codes.into_iter().zip([MOUSE_BASE + 8, MOUSE_BASE + 9])
        .filter_map(|(pressed, code)| pressed.then_some(code)));
    if let Some(b) = bindings.as_deref() {
        // The engine's controls are the extender's 0–27, in the same order.
        if kept.codes.is_empty() {
            kept.codes = GAME_CONTROLS[..GAME_INI_CONTROLS].iter().map(|(c, _, _)| {
                let bind = b.get(*c);
                (bind.key.and_then(key_code), bind.mouse.and_then(mouse_code))
            }).collect();
            // The names of the keys carry a copy of the bindings: made anew with the codes.
            input.key_words = None;
        }
        // Compared, not only copied after a change: a new or loaded game has none yet, and
        // SetControl writes the script's side itself.
        if input.bindings != kept.codes {
            input.bindings.clone_from(&kept.codes);
        }
        if input.key_words.is_none() {
            input.key_words = Some(key_words(b));
        }
    }
    // Before taps/holds below alter engine keys: use the published input snapshot,
    // selected device and the same controller binding reader as ControlInput.
    // DisableControl blocks gameplay, not these documented event transitions.
    // An open menu's buttons are its keys (`crate::pad::menu_keys`), not the game controls
    // bound to them: the Pip-Boy's LT pages it and is no Aim to the scripts, and its own
    // buttons read as up to the controller functions [hypothesis, #9216].
    let controller = bindings.as_deref().is_some_and(|b| b.device == crate::bindings::InputDevice::Controller);
    let menu = crate::pad::menu_open_at(play.as_deref(), paused.as_deref(), top_menu, &pages).filter(|_| controller);
    let (mut taken, mut own) = menu.map_or_else(Default::default, |at| crate::pad::menu_taken_buttons(at, pages.wasd()));
    // The World Map takes A for Enter. While it is open scripts read the button as in §3b.
    // When play resumes that same press must not become their button or Activate
    // [design, #10087, ext-input.md §3c].
    // Keep this local to each game's input system. The menu still sees the real pad.
    let world_map = menu.is_some_and(|at| at.code == Some(fnv_game::game::menus::MAP) && at.tab == crate::pipboy::data::WORLD);
    let a = GamepadButton::South;
    if !controller {
        map_confirm.clear();
    } else if world_map || !map_confirm.is_empty() {
        // Release, disconnect or a fresh edge ends this pad's previous press.
        map_confirm.retain(|&id| pads.iter().any(|g| g.entity() == id && g.pressed(a) && !g.just_pressed(a)));
        let mut other_down = false;
        for g in pads.iter().filter(|g| g.pressed(a)) {
            if world_map && g.just_pressed(a) {
                map_confirm.push(g.entity());
            } else if !map_confirm.contains(&g.entity()) {
                other_down = true;
            }
        }
        // Scripts see one shared A bit. Never hide another pad's independent A.
        // An open menu's own `taken` list already blocks Activate.
        if menu.is_none() && !map_confirm.is_empty() && !other_down {
            if !taken.contains(&a) { taken.push(a); }
            if !own.contains(&a) { own.push(a); }
        }
    }
    let mut pad_controls = 0u32;
    input.event_controls = bindings.as_deref().map(|b| {
        let keys = !controller || crate::bindings::keys_with_pad();
        GAME_CONTROLS.iter().take(fnv_game::script_input::CONTROLS).enumerate().fold(0, |mask, (c, (control, _, _))| {
            let keyboard = keys && input.bindings.get(c).is_some_and(|(k, m)| [*k, *m].into_iter().flatten().any(|code| input.held.contains(&code)));
            let menu_has = taken.iter().any(|x| crate::bindings::pad_buttons_of(b, *control).1.contains(x));
            let pad = controller && !menu_has && crate::bindings::pad_control_held(b, *control, resolver.as_deref(), &pads, sticks.as_deref());
            pad_controls |= u32::from(pad) << c;
            mask | (u32::from(keyboard || pad) << c)
        })
    });
    // IsControlPressed reads the controller too [documented: ext-input.md §2; #9280].
    input.pad_controls = pad_controls;
    let codes = input.blocked();
    blocked.keys = codes.iter().filter(|&&c| c < MOUSE_BASE).filter_map(|&c| dik_key(c as u8)).collect();
    blocked.mouse = codes.iter().filter_map(|&c| mouse_of(c)).collect();
    // On a controller DisableControl closes the control itself, DisableButton its buttons
    // (`ControlInput`'s pad path reads them) [documented: ext-input.md §3, §3a; #8723].
    blocked.controls = input.disabled_controls.iter().filter_map(|&c| GAME_CONTROLS[..GAME_INI_CONTROLS].get(usize::from(c)).map(|(c, _, _)| *c)).collect();
    blocked.pad_buttons = rt.game.jip2.told.pad.disabled_buttons;
    blocked.pad_triggers = rt.game.jip2.told.pad.disabled_triggers;
    blocked.pad_sticks = rt.game.jip2.told.pad.disabled_sticks;
    // With nothing closed no control is, whatever its buttons: they are not looked up.
    let closes = !keeps() || !blocked.controls.is_empty() || blocked.pad_buttons != 0 || blocked.pad_triggers.contains(&true);
    input.pad_closed = bindings.as_deref().filter(|_| closes).map_or(0, |b| {
        GAME_CONTROLS.iter().take(fnv_game::script_input::CONTROLS).enumerate()
            .fold(0, |mask, (c, (control, _, _))| mask | (u32::from(crate::bindings::script_closes_pad(b, &blocked, *control)) << c))
    });
    if let Some(b) = bindings.as_deref().filter(|_| closes || !blocked.pad_latched.is_empty()) {
        let down = |x: GamepadButton| pads.iter_without_script_block().any(|g| g.pressed(x) || g.just_released(x));
        let latched = std::mem::take(&mut blocked.pad_latched);
        blocked.pad_latched = GAME_CONTROLS.iter().map(|(c, _, _)| *c).filter(|&c| {
            let (_, buttons) = crate::bindings::pad_buttons_of(b, c);
            buttons.iter().any(|&x| down(x)) && (latched.contains(&c) || crate::bindings::script_closes_pad(b, &blocked, c))
        }).collect();
    } else {
        blocked.pad_latched.clear();
    }
    for c in std::mem::take(&mut input.taps).into_iter().chain(input.script_held.iter().copied()) {
        // Down already (the player's hold, or a script's): this tap is no press of its own
        // and so has nothing to let go of next frame [design, #7548].
        let already = match c.checked_sub(MOUSE_BASE) {
            Some(_) => mouse_of(c).is_some_and(|b| mouse.pressed(b)),
            None => dik_key(c as u8).is_some_and(|k| keys.pressed(k)),
        };
        match c.checked_sub(MOUSE_BASE) {
            Some(_) => mouse_of(c).into_iter().for_each(|b| mouse.press(b)),
            None => dik_key(c as u8).into_iter().for_each(|k| keys.press(k)),
        }
        if !already && !input.script_held.contains(&c) {
            tapped.push(c);
        }
    }
    script_held.extend(input.script_held.iter().copied());
    sync_pad_state(&mut rt.game, &pads, &own);
    if let Some(m) = menu_pad.as_deref_mut() {
        m.0 = own;
    }
}

/// The rounds in the player's magazine for GetPlayerCurrentAmmoRounds, and remembered
/// per-weapon ammo types (`Combat::chosen_ammo`) for VHeyes `GetStoredAmmoType`.
fn tell_magazine(mut combat: Option<ResMut<crate::combat::Combat>>, mut script: Option<ResMut<crate::script::ScriptState>>) {
    let Some(rt) = script.as_deref_mut().and_then(|s| s.rt.as_mut()) else { return };
    // SetPlayerCurrentAmmoRounds: the rounds go in the weapon in hand.
    if let (Some(n), Some(c)) = (rt.game.other.set_magazine.take(), combat.as_deref_mut()) {
        if let Some((w, _)) = c.magazine_for_save() {
            c.restore_magazine((w, n), None);
        }
    }
    rt.game.player_magazine = combat.as_deref().and_then(|c| c.magazine_for_save()).map(|m| m.1);
    rt.game.player_loaded = combat.as_deref().and_then(|c| c.loaded_ammo());
    if let Some(c) = combat.as_deref() {
        rt.game.sync_stored_ammo_types(c.chosen_ammo());
    }
}

/// The player's speed resources script_moves reads back for GetRunSpeed.
type PlayerSpeeds<'w> = (Option<Res<'w, crate::player::MoveSpeeds>>, Option<Res<'w, crate::player::StatSpeed>>, Option<Res<'w, crate::player::PerkSpeed>>);

/// What scripts ask of the player's and actors' moves (`fnv_extender::nvse_jg9`: Jump,
/// SetAutoMove, SetPlayerMovementFlags, SetVelEx), after the controls are read so this
/// frame's moves carry them; and what those functions read back: the player's run speed,
/// spread, grenade hold and view.
#[allow(clippy::too_many_arguments)]
fn script_moves(
    mut script: Option<ResMut<crate::script::ScriptState>>,
    mut control: Option<ResMut<crate::control::PlayerControl>>,
    mut intent: Option<ResMut<crate::player::MoveIntent>>,
    mut phys: Option<ResMut<crate::phys::PhysState>>,
    mut knocks: Option<ResMut<Messages<crate::combat::Knockback>>>,
    combat: Option<Res<crate::combat::Combat>>,
    speeds: PlayerSpeeds,
) {
    let Some(rt) = script.as_deref_mut().and_then(|s| s.rt.as_mut()) else { return };
    let st = &mut rt.game.other.jg9;
    for who in std::mem::take(&mut st.jumps) {
        if who == FormId::PLAYER_REF {
            if let Some(i) = intent.as_deref_mut() {
                i.jump = true;
            }
        } else if let Some(b) = phys.as_deref_mut().and_then(|p| p.npcs.get_mut(&who.0)) {
            b.jump = true;
        }
        info!("script moves: {who} jumps");
    }
    if let (Some(on), Some(c)) = (st.auto_move.take(), control.as_deref_mut()) {
        c.auto_move = on;
        info!("script moves: auto move {}", if on { "on" } else { "off" });
    }
    // The flags as the keys: forward and back, left and right, walking, running and
    // sneaking, jumping (SetPlayerMovementFlags' page lists them).
    if let (Some(f), Some(i)) = (st.move_flags.take(), intent.as_deref_mut()) {
        i.analog_scale = 1.0; // An explicit script movement request owns its native pace.
        let axis = |plus: u32, minus: u32| f32::from(u8::from(f & plus != 0)) - f32::from(u8::from(f & minus != 0));
        i.forward = axis(1, 2);
        i.right = axis(8, 4);
        if f & (256 | 512) != 0 {
            i.walk = f & 256 != 0 && f & 512 == 0;
        }
        i.sneak = f & 1024 != 0;
        i.jump |= f & 4096 != 0;
    }
    for (who, v) in std::mem::take(&mut st.velocities) {
        let line = set_vel_ex(who, v, phys.as_deref_mut(), knocks.as_deref_mut());
        info!("script moves: {line}");
    }
    let (moves, stat, perk) = speeds;
    if let Some(m) = moves {
        let factor = stat.map_or(1.0, |s| s.0) * perk.map_or(1.0, |p| p.0);
        st.run_speeds.insert(FormId::PLAYER_REF, m.run * factor);
    }
    if let Some(c) = combat {
        if let Some(s) = c.player_spread {
            st.spreads.insert(FormId::PLAYER_REF, s);
        }
        st.grenade_hold = c.grenade_hold;
    }
    st.third_person = control.as_deref().is_some_and(|c| c.pov != crate::control::Pov::First);
    // Request a gait after movement input, before aiming and encumbrance restrict it.
    if let Some(mut i) = intent.filter(|_| rt.game.force_run(FormId::PLAYER_REF)) {
        i.walk = false;
        i.walk_by_push = false;
    }
}

/// SetVelEx's velocity on `who`: "Same as SetVel but accepts all three axes at once"
/// [documented: GECK wiki SetVelEx], so a character goes up or down at z and is pushed
/// along the ground at (x, y) as the console's SetVel pushes it (`crate::console::set_vel`,
/// one push along the two axes together); a loose object's bodies take all three. It is
/// not `SetActorVelocity`'s one-frame override (`PhysState::apply_script_velocity`): no
/// documented source says SetVelEx holds for one frame only. Speeds are clamped to
/// `fnv_phys::MAX_CHAR_SPEED` as SetVel's are [design]; non-finite ones never arrive
/// (`fnv_extender::nvse_jg9` drops them).
fn set_vel_ex(who: FormId, v: [f32; 3], phys: Option<&mut crate::phys::PhysState>, knocks: Option<&mut Messages<crate::combat::Knockback>>) -> String {
    let Some(p) = phys else { return "SetVelEx: no physics in this run".into() };
    let id = who.0;
    let c = v.map(|x| fnv_phys::clamp_char_axis(x).unwrap_or(0.0));
    let ch = if who == FormId::PLAYER_REF { p.player.as_mut() } else { p.npcs.get_mut(&id).map(|n| &mut n.ch) };
    let Some(ch) = ch else {
        let n: usize = (0..3).map(|axis| p.world.set_ref_velocity(id, axis, c[axis])).max().unwrap_or(0);
        return format!("SetVelEx: {who} at ({:.0}, {:.0}, {:.0}) units/s ({n} bodies)", c[0], c[1], c[2]);
    };
    if c[2] != 0.0 {
        ch.vertical_speed = c[2];
        ch.grounded = false;
    }
    let [hx, hy] = fnv_phys::clamp_char_horizontal([c[0], c[1]]);
    let along = hx.hypot(hy);
    if let (true, Some(k)) = (along > 0.0, knocks) {
        let dir = [hx / along, hy / along];
        k.write(crate::combat::Knockback { form_id: id, dir, speed: along, secs: crate::console::SET_VEL_SECS, attacker: 0, blow: 0, power: false });
    }
    format!("SetVelEx: {who} {:.0} units/s up, pushed {along:.0} units/s along the ground", c[2])
}

#[cfg(test)]
mod set_vel_ex_tests {
    use super::*;

    /// SetVelEx pushes as SetVel does (a `SET_VEL_SECS` knockback along the ground, the
    /// vertical speed set at once), not a one-frame override; made-up values.
    #[test]
    fn set_vel_ex_pushes_like_set_vel_and_sets_no_one_frame_override() {
        let mut phys = crate::phys::PhysState::default();
        let mut ch = phys.world.add_character(0x14, fnv_phys::CharacterParams::default(), [0.0; 3]);
        ch.grounded = true;
        phys.player = Some(ch);
        let mut knocks = Messages::<crate::combat::Knockback>::default();

        let line = set_vel_ex(FormId::PLAYER_REF, [30.0, 40.0, 120.0], Some(&mut phys), Some(&mut knocks));
        assert!(line.contains("120 units/s up, pushed 50 units/s along the ground"), "{line}");
        let pushed: Vec<_> = knocks.drain().collect();
        assert_eq!(pushed.len(), 1);
        assert_eq!(pushed[0].form_id, 0x14);
        assert!((pushed[0].dir[0] - 0.6).abs() < 1e-6 && (pushed[0].dir[1] - 0.8).abs() < 1e-6);
        assert_eq!(pushed[0].speed, 50.0);
        assert_eq!(pushed[0].secs, crate::console::SET_VEL_SECS);
        let ch = phys.player.as_ref().unwrap();
        assert_eq!(ch.vertical_speed, 120.0);
        assert!(!ch.grounded);
        assert_eq!(phys.player_script_vel, crate::phys::ScriptVelocity::default(), "SetVelEx sets no one-frame override");

        // Huge finite speeds are clamped as SetVel clamps them.
        set_vel_ex(FormId::PLAYER_REF, [90_000.0, 0.0, 90_000.0], Some(&mut phys), Some(&mut knocks));
        let pushed: Vec<_> = knocks.drain().collect();
        assert_eq!(pushed.len(), 1);
        assert_eq!(pushed[0].speed, fnv_phys::MAX_CHAR_SPEED);
        assert_eq!(phys.player.as_ref().unwrap().vertical_speed, fnv_phys::MAX_CHAR_SPEED);
    }
}

/// The pad's buttons as the extender's controller functions number them
/// (`fnv_extender::nvse_jip2::Pad`).
const PAD_BITS: [(GamepadButton, u32); 14] = [
    (GamepadButton::DPadUp, 0x1),
    (GamepadButton::DPadDown, 0x2),
    (GamepadButton::DPadLeft, 0x4),
    (GamepadButton::DPadRight, 0x8),
    (GamepadButton::Start, 0x10),
    (GamepadButton::Select, 0x20),
    (GamepadButton::LeftThumb, 0x40),
    (GamepadButton::RightThumb, 0x80),
    (GamepadButton::LeftTrigger, 0x100),
    (GamepadButton::RightTrigger, 0x200),
    (GamepadButton::South, 0x1000),
    (GamepadButton::East, 0x2000),
    (GamepadButton::West, 0x4000),
    (GamepadButton::North, 0x8000),
];

/// Whether a physics character is airborne (`!grounded && !swimming`, matching
/// `crate::pipboy::data::travel` and `crate::combat`) [design].
fn character_in_air(c: &fnv_phys::Character) -> bool {
    !c.grounded && !c.swimming
}

/// How much of a character's height is under the water it is in, 0 to 1 [design: measured
/// from the feet; `Motion::immersion`].
fn immersion(world: &fnv_phys::PhysWorld, c: &fnv_phys::Character) -> f32 {
    let height = c.params.height;
    match world.water_surface_for(c.feet) {
        Some(surface) if height > 0.0 => ((surface - c.feet[2]) / height).clamp(0.0, 1.0),
        _ => 0.0,
    }
}

/// Tell the scripts how deep in water the player and the actors are (IsInWater,
/// GetWaterImmersionPerc). Runs with [`sync_motion_in_air`], every frame.
fn sync_motion_immersion(game: &mut fnv_game::game::Game, phys: Option<&crate::phys::PhysState>) {
    let depth = |id: FormId| {
        phys.and_then(|p| {
            let ch = if id == FormId::PLAYER_REF { p.player.as_ref()? } else { &p.npcs.get(&id.0)?.ch };
            Some(immersion(&p.world, ch))
        })
        .unwrap_or(0.0)
    };
    for (&id, motion) in &mut game.senses.motion {
        motion.immersion = depth(id);
    }
    let Some(p) = phys else { return };
    // Those in water the engine has measured no movement of yet.
    let known = |id: &FormId| game.senses.motion.contains_key(id);
    let new: Vec<(FormId, f32)> = p.player.iter().map(|_| FormId::PLAYER_REF).chain(p.npcs.keys().map(|&id| FormId(id))).filter(|id| !known(id)).map(|id| (id, depth(id))).filter(|&(_, d)| d > 0.0).collect();
    for (id, immersion) in new {
        // From here on `Game::is_sneaking` reads the motion: what it answered without one.
        let sneaking = game.sneaks(id);
        game.set_motion(id, fnv_game::functions::senses::Motion { immersion, sneaking, ..Default::default() });
    }
}

/// Sync `Motion::in_air` for the player and every loaded physics NPC before scripts run,
/// preserving other `Motion` fields and clearing stale `in_air` flags when `PhysState` or
/// an actor's character is absent [design].
fn sync_motion_in_air(game: &mut fnv_game::game::Game, phys: Option<&crate::phys::PhysState>) {
    for (&id, motion) in &mut game.senses.motion {
        let ch = phys.and_then(|p| {
            if id == FormId::PLAYER_REF {
                p.player.as_ref()
            } else {
                p.npcs.get(&id.0).map(|n| &n.ch)
            }
        });
        motion.in_air = ch.is_some_and(character_in_air);
    }
    let Some(p) = phys else { return };
    if p.player.as_ref().is_some_and(character_in_air) && !game.motion(FormId::PLAYER_REF).in_air {
        let mut motion = game.motion(FormId::PLAYER_REF);
        motion.in_air = true;
        game.set_motion(FormId::PLAYER_REF, motion);
    }
    for (&id, npc) in &p.npcs {
        if character_in_air(&npc.ch) {
            let fid = FormId(id);
            if !game.motion(fid).in_air {
                let sneaking = game.senses.motion.get(&fid).map_or_else(|| game.sneaks(fid), |m| m.sneaking);
                let motion = fnv_game::functions::senses::Motion { in_air: true, sneaking, ..game.motion(fid) };
                game.set_motion(fid, motion);
            }
        }
    }
}

/// Read one trigger's live analog value (`0.0..=1.0`) from an action-filtered pad,
/// falling back to `1.0` when a digital-only controller reports `pressed` with a zero/absent
/// analog reading [design: preserves `#2200` switching suppression because `ActionPad::get`
/// returns `Some(0.0)` and `ActionPad::pressed` returns `false` on consumed switching presses].
fn pad_trigger_value(pad: &crate::pad::device::ActionPad<'_>, button: GamepadButton) -> f32 {
    let analog = pad.get(button).filter(|v| v.is_finite()).map_or(0.0, |v| v.clamp(0.0, 1.0));
    if analog == 0.0 && pad.pressed(button) {
        1.0
    } else {
        analog
    }
}

/// Publish live gamepad state across all connected pads so controller queries,
/// `OnButtonDown`/`OnButtonUp`, and `SetOnTriggerDownEventHandler`/
/// `SetOnTriggerUpEventHandler` (via `Game::jip_keys` in `Game::tick` / `Game::page_tick`)
/// see current-frame input regardless of controller enumeration order [design].
///
/// Uses [`crate::pad::ActionPads::iter_without_script_block`] so platform and
/// device-switching filters stay active while `DisableTrigger` [documented: DisableTrigger]
/// and `SetStickDisabled` [design] only suppress gameplay input.
///
/// The buttons an open menu has for its own (`menu_own`) read as up [hypothesis, #9216].
fn sync_pad_state(game: &mut fnv_game::game::Game, pads: &crate::pad::ActionPads, menu_own: &[GamepadButton]) {
    let mut connected = false;
    let mut buttons = 0u32;
    let mut triggers = [0.0f32; 2];
    let mut left_stick = Vec2::ZERO;
    let mut right_stick = Vec2::ZERO;
    for g in pads.iter_without_script_block() {
        connected = true;
        for &(b, mask) in &PAD_BITS {
            if g.pressed(b) && !menu_own.contains(&b) {
                buttons |= mask;
            }
        }
        for (t, b) in [GamepadButton::LeftTrigger2, GamepadButton::RightTrigger2].into_iter().enumerate() {
            if !menu_own.contains(&b) {
                triggers[t] = triggers[t].max(pad_trigger_value(&g, b));
            }
        }
        let (l, r) = (g.left_stick(), g.right_stick());
        if l.length_squared() > left_stick.length_squared() {
            left_stick = l;
        }
        if r.length_squared() > right_stick.length_squared() {
            right_stick = r;
        }
    }
    let pad = &mut game.jip2.told.pad;
    pad.connected = connected;
    pad.buttons = buttons;
    pad.sticks = [left_stick.x, left_stick.y, right_stick.x, right_stick.y];
    game.publish_pad_triggers(triggers[0], triggers[1]);
}

/// Tell the scripts the player's auto-move, aiming, kill-camera, actors' airborne state
/// (player and physics NPCs), and connected pads (GetAutoMove,
/// GetPCUsingScope/IronSights, IsInKillCam, IsInAir, the controller functions), and
/// whether the sights are up (`Combat::player_sights_up`: not while blocking with a melee
/// weapon or while a reload holds them down), for SUP's HUD bars' aiming condition.
#[allow(clippy::too_many_arguments)]
pub(crate) fn tell_player_state(
    control: Option<Res<crate::control::PlayerControl>>,
    combat: Option<Res<crate::combat::Combat>>,
    anim: Option<Res<crate::combat::WeaponAnim>>,
    kill_cam: Option<Res<crate::camera_hooks::KillCamState>>,
    vats: Option<Res<crate::vats_mode::VatsMode>>,
    phys: Option<Res<crate::phys::PhysState>>,
    (pads, menu_pad): (crate::pad::ActionPads, Option<Res<MenuPadButtons>>),
    mut script: Option<ResMut<crate::script::ScriptState>>,
) {
    let Some(rt) = script.as_deref_mut().and_then(|s| s.rt.as_mut()) else { return };
    sync_motion_in_air(&mut rt.game, phys.as_deref());
    sync_motion_immersion(&mut rt.game, phys.as_deref());
    let classic_vats = vats.as_deref().is_some_and(crate::vats_mode::VatsMode::classic_holds_aim);
    let told = &mut rt.game.jip2.told;
    if let Some(c) = control {
        told.auto_move = c.auto_move;
        told.aiming = c.aiming && c.weapon_out && !c.cinematic && !classic_vats;
        told.sights_up = match (combat.as_deref(), anim.as_deref()) {
            (Some(cb), Some(a)) => cb.player_sights_up(a, told.aiming),
            _ => false,
        };
    }
    told.kill_cam = kill_cam.is_some_and(|k| k.kill_playing());
    sync_pad_state(&mut rt.game, &pads, menu_pad.as_deref().map_or(&[], |m| &m.0));
    // The rounds left after this frame's shots, as `tell_magazine` told them before combat.
    if let Some(c) = combat.as_deref() {
        rt.game.player_magazine = c.magazine_for_save().map(|m| m.1);
        rt.game.player_loaded = c.loaded_ammo();
    }
}

/// Marker inserted once [`init_mod_file_roots`] has populated `fnv_game::mod_files` for
/// this `App` (either early during `PlayPlugin::build` or on the first `Update`).
#[derive(Resource)]
pub(crate) struct ModFileRootsReady;

/// Populate `fnv_game::mod_files` read roots, archive list, and VFS hooks from `data`:
/// NVForever's overwrite folder first (matches `r.write`), then the legacy mods layer
/// fallback (for existing player files under `<home>/mods/Config/` and `GameRoot/`), then
/// any mounted loose layers highest-precedence first, with the game's `Data` folder last
/// (so `mod_files::data_dir` remains `Data`).
pub(crate) fn init_mod_file_roots(d: &nvf_assets::GameData) {
    let home = fnv_install::EngineHome::default_root().map(fnv_install::EngineHome::new);
    init_mod_file_roots_with_home(d, home.as_ref());
}

fn init_mod_file_roots_with_home(d: &nvf_assets::GameData, home: Option<&fnv_install::EngineHome>) {
    let vfs = d.vfs.clone();
    let reader_vfs = d.vfs.clone();
    let data_dir = vfs.data_dir().to_path_buf();
    let mut read_roots: Vec<std::path::PathBuf> = Vec::new();
    // Overwrite comes first (highest priority, where runtime writes go), then the legacy
    // `<home>/mods/` layer so existing player files stay readable. Everything after them
    // (the VFS's loose roots) is answered via the VFS index (`Roots::hosted_from`).
    if let Some(h) = home {
        read_roots.push(h.overwrite());
        read_roots.push(h.mods());
    }
    let hosted_from = read_roots.len();
    for root in vfs.loose_roots().iter().rev() {
        if !read_roots.iter().any(|existing| existing == root) {
            read_roots.push(root.clone());
        }
    }
    if read_roots.last() != Some(&data_dir) {
        read_roots.retain(|existing| existing != &data_dir);
        read_roots.push(data_dir);
    }
    let archives: Vec<String> = vfs.archives().map(str::to_string).collect();
    // With a Mod Organizer 2 profile merged over Data (`--mo2`) the mods' loose files are in
    // the VFS's index, not under Data on disk: the file readers ask it (`reader`, `lookup`) and
    // the folder listings list it (`list`), so a mod's own `Config` files and folders are found
    // as the merge has them [observed: Nuclear Sunset's MAPMO reads its colours from
    // `Config\Main And Pause Menus Overhaul - Presets.ini` in its mod folder; read as missing,
    // the HUD and Pip-Boy were coloured 0 0 0, black]. (Walking the 1,665 mod folders on disk
    // instead was tried: every lookup then walked them, and the start never finished.)
    let list_vfs = d.vfs.clone();
    // The archives' paths, for the listings that take them in (kNVSE's animation folders,
    // `mod_files::files_under_with_archives`).
    let paths_vfs = d.vfs.clone();
    fnv_game::mod_files::set_archive_paths(Some(std::sync::Arc::new(move |keep: &dyn Fn(&str) -> bool| paths_vfs.paths(keep))));
    let legacy = home.map(fnv_install::EngineHome::mods);
    fnv_game::mod_files::update_roots(move |r| {
        r.legacy = legacy;
        r.list = Some(std::sync::Arc::new(move |prefix: &str| {
            let pre = prefix.to_ascii_lowercase();
            list_vfs.loose_paths_under(&pre)
        }));
        r.read = read_roots;
        r.hosted_from = Some(hosted_from);
        r.archives = archives;
        r.reader = Some(std::sync::Arc::new(move |p: &str| reader_vfs.read(p).and_then(Result::ok)));
        r.lookup = Some(std::sync::Arc::new(move |p: &str| {
            if vfs.loose_path(p).is_some() {
                1
            } else if vfs.exists(p) {
                2
            } else {
                0
            }
        }));
    });
}

/// Once the game's Data is open: mods' files are read from NVForever's overwrite folder
/// (with legacy `<home>/mods/` fallback), then mounted loose layers, then the game's Data,
/// and the archives answer FileExists (fnv_game::mod_files). Also reloads
/// `kNVSE.ini` (`[Anim Fixes] sLegacyAnimTimePaths`) because `Game::new` can run before
/// VFS roots are populated here.
fn mod_file_roots(
    data: Option<Res<nvf_assets::GameData>>,
    ready: Option<Res<ModFileRootsReady>>,
    mut script: Option<ResMut<crate::script::ScriptState>>,
    mut done: Local<bool>,
) {
    if ready.is_some() || *done {
        return;
    }
    let Some(d) = data else { return };
    *done = true;
    init_mod_file_roots(&d);
    if let Some(rt) = script.as_deref_mut().and_then(|s| s.rt.as_mut()) {
        rt.game.reload_knvse_ini();
        // The AnimGroupOverride folders, read meanwhile on a thread of their own.
        rt.game.prefetch_anim_folders();
    }
}

#[cfg(test)]
#[path = "script_input_page_key_tests.rs"]
mod page_key_tests;

#[cfg(test)]
#[path = "script_input_wheel_tests.rs"]
mod wheel_tests;

#[cfg(test)]
#[path = "script_input_tap_hold_tests.rs"]
mod tap_hold_tests;
#[cfg(test)]
#[path = "script_input_pad_block_tests.rs"]
mod pad_block_tests;

#[cfg(test)]
#[path = "script_input_mcm_page_tests.rs"]
mod mcm_page_tests;

#[cfg(test)]
mod kill_cam_state_tests {
    use super::*;
    use crate::camera_hooks::KillCamState as KillCam;
    use crate::script::ScriptState;
    use fnv_game::game::RunCtx;
    use fnv_script::vm::XVal;

    fn is_in_kill_cam(app: &mut App) -> XVal {
        let mut state = app.world_mut().resource_mut::<ScriptState>();
        let game = &mut state.rt.as_mut().unwrap().game;
        fnv_extender::nvse::call(game, &RunCtx::default(), "isinkillcam", None, &[])
            .expect("IsInKillCam handler")
            .expect("IsInKillCam result")
    }

    #[test]
    fn tell_player_state_tracks_kill_cam_and_excludes_classic_attack_cam() {
        let mut app = App::new();
        app.insert_resource(ScriptState::over_no_plugins())
            .init_resource::<KillCam>()
            .add_systems(Update, tell_player_state);

        // Inactive by default.
        app.update();
        assert_eq!(is_in_kill_cam(&mut app), XVal::Num(0.0));

        // Active kill camera reports 1.
        app.insert_resource(KillCam::test_with_kill_show());
        app.update();
        assert_eq!(is_in_kill_cam(&mut app), XVal::Num(1.0));

        // Classic VATS attack camera (non-kill) reports 0.
        app.insert_resource(KillCam::test_with_attack_show());
        app.update();
        assert_eq!(is_in_kill_cam(&mut app), XVal::Num(0.0));

        // Back to active kill camera, then removed resource resets to 0 (no stale true).
        app.insert_resource(KillCam::test_with_kill_show());
        app.update();
        assert_eq!(is_in_kill_cam(&mut app), XVal::Num(1.0));

        app.world_mut().remove_resource::<KillCam>();
        app.update();
        assert_eq!(is_in_kill_cam(&mut app), XVal::Num(0.0));
    }

    fn is_in_air(app: &mut App, subject: Option<FormId>) -> XVal {
        let mut state = app.world_mut().resource_mut::<ScriptState>();
        let game = &mut state.rt.as_mut().unwrap().game;
        fnv_extender::nvse::call(game, &RunCtx::default(), "isinair", subject, &[])
            .expect("IsInAir handler")
            .expect("IsInAir result")
    }

    /// Bug report: a script heard of water only from a swimmer; one wading read dry.
    #[test]
    fn tell_player_state_tells_how_deep_in_water_an_actor_stands() {
        let mut app = App::new();
        app.insert_resource(ScriptState::over_no_plugins()).add_systems(Update, tell_player_state);
        let npc = FormId(0x1234);
        let mut phys = crate::phys::PhysState::default();
        phys.world.set_water(fnv_phys::WaterArea::Interior, Some(0.0));
        let params = fnv_phys::CharacterParams::default();
        let height = params.height;
        phys.player = Some(phys.world.add_character(FormId::PLAYER_REF.0, params, [0.0, 0.0, -height / 4.0]));
        app.insert_resource(phys);
        let read = |app: &mut App, name: &str, who: FormId| {
            let mut state = app.world_mut().resource_mut::<ScriptState>();
            let game = &mut state.rt.as_mut().unwrap().game;
            fnv_extender::nvse::call(game, &RunCtx::default(), name, Some(who), &[]).unwrap().unwrap()
        };
        app.update();
        assert_eq!(read(&mut app, "isinwater", FormId::PLAYER_REF), XVal::Num(1.0), "wading");
        assert_eq!(read(&mut app, "getwaterimmersionperc", FormId::PLAYER_REF), XVal::Num(0.25));
        assert_eq!(read(&mut app, "isinwater", npc), XVal::Num(0.0), "no such actor");
        for (z, share) in [(-2.0 * height, 1.0), (1.0, 0.0)] {
            app.world_mut().resource_mut::<crate::phys::PhysState>().player.as_mut().unwrap().feet[2] = z;
            app.update();
            assert_eq!(read(&mut app, "getwaterimmersionperc", FormId::PLAYER_REF), XVal::Num(share), "feet at {z}");
            assert_eq!(read(&mut app, "isinwater", FormId::PLAYER_REF), XVal::Num(f64::from(u8::from(share > 0.0))));
        }
    }

    #[test]
    fn tell_player_state_tracks_player_and_npc_in_air_from_physics() {
        let mut app = App::new();
        app.insert_resource(ScriptState::over_no_plugins())
            .add_systems(Update, tell_player_state);

        let npc_id = 0x1234u32;
        let npc_ref = FormId(npc_id);

        // Preserve existing Motion fields (e.g. sneaking) while updating in_air.
        {
            let mut state = app.world_mut().resource_mut::<ScriptState>();
            let game = &mut state.rt.as_mut().unwrap().game;
            game.set_motion(
                FormId::PLAYER_REF,
                fnv_game::functions::senses::Motion { sneaking: true, ..Default::default() },
            );
        }

        // Absent PhysState reports 0 for player and NPC.
        app.update();
        assert_eq!(is_in_air(&mut app, None), XVal::Num(0.0));
        assert_eq!(is_in_air(&mut app, Some(npc_ref)), XVal::Num(0.0));

        // Grounded player and grounded NPC report 0.
        let mut phys = crate::phys::PhysState::default();
        let mut ch = phys.world.add_character(FormId::PLAYER_REF.0, fnv_phys::CharacterParams::default(), [0.0, 0.0, 0.0]);
        ch.grounded = true;
        ch.swimming = false;
        phys.player = Some(ch);
        let mut npc_ch = phys.world.add_character(npc_id, fnv_phys::CharacterParams::default(), [64.0, 0.0, 0.0]);
        npc_ch.grounded = true;
        npc_ch.swimming = false;
        phys.npcs.insert(
            npc_id,
            crate::phys::NpcBody {
                standing_height: npc_ch.params.height,
                ch: npc_ch,
                prev_feet: [64.0, 0.0, 0.0],
                velocity: [0.0, 0.0],
                script_vel: crate::phys::ScriptVelocity::default(),
                jump: false,
                sink: 0.0,
                lift: crate::phys::step_lift::StepLift::default(),
                sneak_crouch: false,
            },
        );
        app.insert_resource(phys);
        app.update();
        assert_eq!(is_in_air(&mut app, None), XVal::Num(0.0));
        assert_eq!(is_in_air(&mut app, Some(npc_ref)), XVal::Num(0.0));

        // Player airborne (not grounded, not swimming) reports 1 and preserves sneaking; NPC stays 0.
        app.world_mut().resource_mut::<crate::phys::PhysState>().player.as_mut().unwrap().grounded = false;
        app.update();
        assert_eq!(is_in_air(&mut app, None), XVal::Num(1.0));
        assert_eq!(is_in_air(&mut app, Some(npc_ref)), XVal::Num(0.0));
        assert!(app.world().resource::<ScriptState>().rt.as_ref().unwrap().game.motion(FormId::PLAYER_REF).sneaking);

        // Player swimming (not grounded, swimming) reports 0; NPC airborne reports 1.
        {
            let mut p = app.world_mut().resource_mut::<crate::phys::PhysState>();
            p.player.as_mut().unwrap().swimming = true;
            p.npcs.get_mut(&npc_id).unwrap().ch.grounded = false;
        }
        app.update();
        assert_eq!(is_in_air(&mut app, None), XVal::Num(0.0));
        assert_eq!(is_in_air(&mut app, Some(npc_ref)), XVal::Num(1.0));

        // Unloading the airborne NPC clears its in_air flag immediately (no stale true).
        app.world_mut().resource_mut::<crate::phys::PhysState>().npcs.remove(&npc_id);
        app.update();
        assert_eq!(is_in_air(&mut app, Some(npc_ref)), XVal::Num(0.0));

        // Player back airborne, then removing PhysState resets to 0 (no stale true).
        app.world_mut().resource_mut::<crate::phys::PhysState>().player.as_mut().unwrap().swimming = false;
        app.update();
        assert_eq!(is_in_air(&mut app, None), XVal::Num(1.0));

        app.world_mut().remove_resource::<crate::phys::PhysState>();
        app.update();
        assert_eq!(is_in_air(&mut app, None), XVal::Num(0.0));
    }

    #[test]
    fn mod_file_roots_reloads_knvse_ini_into_existing_script_runtime() {
        // Held past the Guard below, which puts the previous roots back (#5645).
        let _roots = crate::mod_roots_test_lock();
        let mut previous = None;
        fnv_game::mod_files::update_roots(|r| previous = Some(std::mem::take(r)));
        struct Guard {
            root: std::path::PathBuf,
            previous: Option<fnv_game::mod_files::Roots>,
        }
        impl Drop for Guard {
            fn drop(&mut self) {
                if let Some(prev) = self.previous.take() {
                    fnv_game::mod_files::set_roots(prev);
                }
                let _ = std::fs::remove_dir_all(&self.root);
            }
        }
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("nvf-mod-file-roots-knvse-ini-{}-{stamp}", std::process::id()));
        let plugins = root.join("NVSE").join("Plugins");
        std::fs::create_dir_all(&plugins).unwrap();
        let _guard = Guard { root: root.clone(), previous };

        std::fs::write(
            plugins.join("kNVSE.ini"),
            b"[Anim Fixes]\nsLegacyAnimTimePaths = B42Inject,B42Interact,B42Loot\n",
        )
        .unwrap();

        // Game::new runs BEFORE mod_file_roots populates VFS roots: defaults hold initially.
        let mut app = App::new();
        app.insert_resource(ScriptState::over_no_plugins())
            .add_systems(Update, mod_file_roots);
        {
            let game = &app.world().resource::<ScriptState>().rt.as_ref().unwrap().game;
            assert!(game.knvse_ini.legacy_anim_time_paths.is_empty());
        }

        // Once GameData opens, mod_file_roots updates roots and reloads kNVSE.ini immediately.
        let data = nvf_assets::GameData::new(
            std::sync::Arc::new(fnv_vfs::Vfs::open(&root, &[]).unwrap()),
            std::sync::Arc::new(fnv_nif::Schema::default()),
        );
        app.insert_resource(data);
        app.update();

        let game = &app.world().resource::<ScriptState>().rt.as_ref().unwrap().game;
        assert_eq!(game.knvse_ini.legacy_anim_time_paths, vec!["b42inject", "b42interact", "b42loot"]);
    }

    #[test]
    fn init_mod_file_roots_prefers_overwrite_and_keeps_legacy_mods_fallback() {
        let _roots = crate::mod_roots_test_lock();
        let mut previous = None;
        fnv_game::mod_files::update_roots(|r| previous = Some(std::mem::take(r)));
        struct Guard {
            root: std::path::PathBuf,
            previous: Option<fnv_game::mod_files::Roots>,
        }
        impl Drop for Guard {
            fn drop(&mut self) {
                if let Some(prev) = self.previous.take() {
                    fnv_game::mod_files::set_roots(prev);
                }
                let _ = std::fs::remove_dir_all(&self.root);
            }
        }
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("nvf-mod-file-roots-overwrite-{}-{stamp}", std::process::id()));
        let home_dir = root.join("home");
        let data_dir = root.join("Data");
        let home = fnv_install::EngineHome::new(&home_dir);
        std::fs::create_dir_all(home.overwrite().join("Config")).unwrap();
        std::fs::create_dir_all(home.mods().join("Config")).unwrap();
        std::fs::create_dir_all(home.mods().join("GameRoot/Data/NVSE")).unwrap();
        std::fs::create_dir_all(&data_dir).unwrap();
        let _guard = Guard { root: root.clone(), previous };

        std::fs::write(home.overwrite().join("Config/shared.ini"), b"overwrite").unwrap();
        std::fs::write(home.mods().join("Config/shared.ini"), b"mods").unwrap();
        std::fs::write(home.mods().join("Config/legacy.ini"), b"legacy").unwrap();
        std::fs::write(home.mods().join("GameRoot/legacy_root.txt"), b"legacy-root").unwrap();
        std::fs::write(home.mods().join("GameRoot/Data/NVSE/legacy_data.txt"), b"legacy-data").unwrap();

        let data = nvf_assets::GameData::new(
            std::sync::Arc::new(fnv_vfs::Vfs::open(&data_dir, &[]).unwrap()),
            std::sync::Arc::new(fnv_nif::Schema::default()),
        );
        init_mod_file_roots_with_home(&data, Some(&home));

        let mut r = None;
        fnv_game::mod_files::update_roots(|roots| r = Some(roots.clone()));
        let r = r.expect("roots initialized");
        assert_eq!(r.hosted_from, Some(2));
        assert_eq!(r.read.first(), Some(&home.overwrite()));
        assert_eq!(r.read.get(1), Some(&home.mods()));
        assert_eq!(r.legacy, Some(home.mods()));
        assert_eq!(r.read.last(), Some(&data_dir));
        assert_eq!(fnv_game::mod_files::read_loose_data_file("Config\\shared.ini").as_deref(), Some(&b"overwrite"[..]));
        assert_eq!(fnv_game::mod_files::read_loose_data_file("Config\\legacy.ini").as_deref(), Some(&b"legacy"[..]));
        let files = fnv_game::mod_files::ModFiles::default();
        assert_eq!(files.read_root_text("legacy_root.txt").as_deref(), Some("legacy-root"));
        assert_eq!(files.read_root_text("Data\\NVSE\\legacy_data.txt").as_deref(), Some("legacy-data"));
        let (len, disk) = files.root_file("legacy_root.txt").expect("legacy_root size");
        assert_eq!(len, b"legacy-root".len() as u64);
        assert_eq!(disk, Some(home.mods().join("GameRoot/legacy_root.txt")));
        let mut state = crate::script::ScriptState::over_no_plugins();
        let game = &mut state.rt.as_mut().unwrap().game;
        assert_eq!(
            game.run_query(
                "Begin Function {}\nSetFunctionValue (FileExists \"NVSE\\legacy_data.txt\")\nEnd",
                fnv_game::game::RunCtx::default(),
            ),
            Ok(fnv_script::vm::XVal::Num(1.0)),
        );
    }
}

#[cfg(any(test, feature = "test-support"))]
mod input_fixture {
    use super::*;
    use crate::script::ScriptState;
    use fnv_game::game::RunCtx;

    fn tick_game(mut state: ResMut<ScriptState>) {
        state.rt.as_mut().unwrap().game.tick();
    }

    pub(super) fn setup_app(with_switching: bool) -> App {
        let mut app = App::new();
        app.init_resource::<ButtonInput<KeyCode>>()
            .init_resource::<ButtonInput<MouseButton>>()
            .init_resource::<Bindings>()
            .init_resource::<ScriptBlocked>()
            .init_resource::<crate::pad::StickButtons>()
            .add_message::<MouseWheel>()
            .insert_resource(ScriptState::over_no_plugins());
        if with_switching {
            app.init_resource::<crate::pad::SwitchingInput>()
                .add_systems(PreUpdate, (crate::pad::device::automatic, script_input).chain());
        } else {
            app.add_systems(PreUpdate, script_input);
        }
        app.add_systems(Update, (tell_player_state, tick_game).chain());
        {
            let mut state = app.world_mut().resource_mut::<ScriptState>();
            let game = &mut state.rt.as_mut().unwrap().game;
            let files = fnv_ui::MemSource::default().with(
                "triggers.xml",
                r#"<menu name="HUDMainMenu"><rect name="Trig"><_ltDown>0</_ltDown><_rtDown>0</_rtDown><_ltUp>0</_ltUp><_rtUp>0</_rtUp><_pageRt>0</_pageRt></rect></menu>"#,
            );
            game.ui_tree.load_menu(&files, "triggers.xml").unwrap();
            game.ui_tree.update();
            let setup = "Begin Function {}\n\
                SetOnTriggerDownEventHandler (Begin Function {int iTrig}\n\
                  SetUIFloat \"HUDMainMenu/Trig/_ltDown\" ((GetUIFloat \"HUDMainMenu/Trig/_ltDown\") + 1)\n\
                End) 1 0\n\
                SetOnTriggerDownEventHandler (Begin Function {int iTrig}\n\
                  SetUIFloat \"HUDMainMenu/Trig/_rtDown\" ((GetUIFloat \"HUDMainMenu/Trig/_rtDown\") + 1)\n\
                  if MenuMode 1013\n\
                    SetUIFloat \"HUDMainMenu/Trig/_pageRt\" ((GetUIFloat \"HUDMainMenu/Trig/_pageRt\") + 1)\n\
                  endif\n\
                End) 1 1\n\
                SetOnTriggerUpEventHandler (Begin Function {int iTrig}\n\
                  SetUIFloat \"HUDMainMenu/Trig/_ltUp\" ((GetUIFloat \"HUDMainMenu/Trig/_ltUp\") + 1)\n\
                End) 1 0\n\
                SetOnTriggerUpEventHandler (Begin Function {int iTrig}\n\
                  SetUIFloat \"HUDMainMenu/Trig/_rtUp\" ((GetUIFloat \"HUDMainMenu/Trig/_rtUp\") + 1)\n\
                End) 1 1\n\
                End\n";
            game.run_query(setup, RunCtx::default()).unwrap();
        }
        app
    }
}

/// Drive the gameplay input snapshot with the same script tick as the trigger tests.
#[cfg(feature = "test-support")]
pub fn codemod_input_app(read_hardware: bool) -> App {
    let mut app = input_fixture::setup_app(false);
    if read_hardware {
        use bevy::input::keyboard::{KeyboardFocusLost, KeyboardInput};
        use bevy::input::mouse::MouseButtonInput;

        app.init_resource::<crate::pad::SwitchingInput>()
            .add_message::<KeyboardInput>()
            .add_message::<KeyboardFocusLost>()
            .add_message::<MouseButtonInput>()
            .add_systems(PreUpdate, crate::pad::device::read_keyboard.before(script_input));
    }
    app.add_systems(PreUpdate, publish_virtual_controls.after(script_input));
    app
}

#[cfg(test)]
mod pad_trigger_event_tests {
    use super::*;
    use super::input_fixture::setup_app;
    use crate::bindings::{Bindings, InputDevice};
    use crate::script::ScriptState;
    use crate::tiles::mods::{self, ModsPage};
    use fnv_game::game::{menus, RunCtx};
    use fnv_script::vm::XVal;

    fn count(app: &App, name: &str) -> f64 {
        app.world()
            .resource::<ScriptState>()
            .rt
            .as_ref()
            .unwrap()
            .game
            .ui_tree
            .get_float(&format!("HUDMainMenu/Trig/{name}"))
            .unwrap()
    }

    fn trigger_getter(app: &mut App, name: &str) -> f64 {
        let mut state = app.world_mut().resource_mut::<ScriptState>();
        let game = &mut state.rt.as_mut().unwrap().game;
        match fnv_extender::nvse::call(game, &RunCtx::default(), name, None, &[]).unwrap().unwrap() {
            XVal::Num(n) => n,
            v => panic!("{name}: {v:?}"),
        }
    }

    #[test]
    fn gamepad_triggers_fire_jip_handlers_across_analog_digital_multipad_and_disconnect() {
        let mut app = setup_app(false);
        let pad_idle = app.world_mut().spawn(Gamepad::default()).id();
        let pad_active = app.world_mut().spawn(Gamepad::default()).id();

        // Analog noise below 30/255 does not fire.
        app.world_mut().get_mut::<Gamepad>(pad_active).unwrap().analog_mut().set(GamepadButton::LeftTrigger2, 0.05);
        app.update();
        assert_eq!((count(&app, "_ltDown"), count(&app, "_rtDown")), (0.0, 0.0));

        // Analog LT above 30/255 (even below Bevy's 0.75 digital threshold) on second pad fires LT down once.
        app.world_mut().get_mut::<Gamepad>(pad_active).unwrap().analog_mut().set(GamepadButton::LeftTrigger2, 0.25);
        app.update();
        app.update();
        assert_eq!((count(&app, "_ltDown"), count(&app, "_rtDown")), (1.0, 0.0));
        assert!((trigger_getter(&mut app, "getlefttrigger") - 0.25).abs() < 1e-4);

        // Non-finite analog value on first pad is sanitized and does not poison active pad or fire RT.
        app.world_mut().get_mut::<Gamepad>(pad_idle).unwrap().analog_mut().set(GamepadButton::RightTrigger2, f32::NAN);
        app.update();
        assert_eq!((count(&app, "_ltDown"), count(&app, "_rtDown"), count(&app, "_ltUp")), (1.0, 0.0, 0.0));
        assert_eq!(trigger_getter(&mut app, "getrighttrigger"), 0.0);

        // Release LT -> fires LT up once.
        app.world_mut().get_mut::<Gamepad>(pad_active).unwrap().analog_mut().set(GamepadButton::LeftTrigger2, 0.0);
        app.update();
        assert_eq!((count(&app, "_ltUp"), count(&app, "_rtUp")), (1.0, 0.0));

        // Digital-only press on a pad with no analog reading fires LT down, then release fires LT up.
        let pad_digital = app.world_mut().spawn(Gamepad::default()).id();
        app.world_mut().get_mut::<Gamepad>(pad_digital).unwrap().digital_mut().press(GamepadButton::LeftTrigger2);
        app.update();
        assert_eq!(count(&app, "_ltDown"), 2.0);
        assert_eq!(trigger_getter(&mut app, "getlefttrigger"), 1.0);
        app.world_mut().get_mut::<Gamepad>(pad_digital).unwrap().digital_mut().release(GamepadButton::LeftTrigger2);
        app.update();
        assert_eq!(count(&app, "_ltUp"), 2.0);

        // Press RT on active pad, then despawn (disconnect) all pads -> fires RT down then RT up cleanly.
        app.world_mut().get_mut::<Gamepad>(pad_active).unwrap().analog_mut().set(GamepadButton::RightTrigger2, 0.9);
        app.update();
        assert_eq!((count(&app, "_rtDown"), count(&app, "_rtUp")), (1.0, 0.0));
        app.world_mut().despawn(pad_idle);
        app.world_mut().despawn(pad_active);
        app.world_mut().despawn(pad_digital);
        app.update();
        assert_eq!((count(&app, "_rtDown"), count(&app, "_rtUp")), (1.0, 1.0));
    }

    #[test]
    fn switching_frame_suppresses_trigger_edge_until_next_frame_and_mods_page_receives_triggers() {
        let mut app = setup_app(true);
        app.world_mut().resource_mut::<Bindings>().device = InputDevice::KeyboardMouse;
        app.world_mut().resource_mut::<Bindings>().automatic_input_switching = true;
        let pad = app.world_mut().spawn(Gamepad::default()).id();
        app.update();

        // Pull LT past switching threshold: device switches to Controller, switching frame is suppressed, next frame fires LT down.
        app.world_mut().get_mut::<Gamepad>(pad).unwrap().analog_mut().set(GamepadButton::LeftTrigger2, 0.8);
        app.update();
        assert_eq!(app.world().resource::<Bindings>().device, InputDevice::Controller);
        assert_eq!(count(&app, "_ltDown"), 0.0, "consumed switching press must not fire on switching frame");
        app.update();
        assert_eq!(count(&app, "_ltDown"), 1.0, "held trigger fires once controller is active");

        // Under ModsPage (`page_tick(menus::START)`), pulling RT fires inside MenuMode 1013 and does not replay on tick().
        let mut page_app = App::new();
        page_app
            .init_resource::<ButtonInput<KeyCode>>()
            .init_resource::<ButtonInput<MouseButton>>()
            .init_resource::<ScriptBlocked>()
            .init_resource::<ModsPage>()
            .add_message::<MouseWheel>()
            .insert_resource(ScriptState::over_no_plugins())
            .add_systems(PreUpdate, script_input)
            .add_systems(Update, (tell_player_state, |mut s: ResMut<ScriptState>, mut p: ResMut<ModsPage>| mods::tick(&mut s.rt.as_mut().unwrap().game, &mut p)).chain());
        {
            let mut state = page_app.world_mut().resource_mut::<ScriptState>();
            let game = &mut state.rt.as_mut().unwrap().game;
            let files = fnv_ui::MemSource::default().with(
                "triggers.xml",
                r#"<menu name="HUDMainMenu"><rect name="Trig"><_ltDown>0</_ltDown><_rtDown>0</_rtDown><_ltUp>0</_ltUp><_rtUp>0</_rtUp><_pageRt>0</_pageRt></rect></menu>"#,
            );
            game.ui_tree.load_menu(&files, "triggers.xml").unwrap();
            game.run_query(
                "Begin Function {}\n\
                 SetOnTriggerDownEventHandler (Begin Function {int iTrig}\n\
                   SetUIFloat \"HUDMainMenu/Trig/_rtDown\" ((GetUIFloat \"HUDMainMenu/Trig/_rtDown\") + 1)\n\
                   if MenuMode 1013\n\
                     SetUIFloat \"HUDMainMenu/Trig/_pageRt\" ((GetUIFloat \"HUDMainMenu/Trig/_pageRt\") + 1)\n\
                   endif\n\
                 End) 1 1\n\
                 End\n",
                RunCtx::default(),
            )
            .unwrap();
        }
        let page_pad = page_app.world_mut().spawn(Gamepad::default()).id();
        page_app.world_mut().get_mut::<Gamepad>(page_pad).unwrap().analog_mut().set(GamepadButton::RightTrigger2, 0.85);
        page_app.update();
        assert_eq!((count(&page_app, "_rtDown"), count(&page_app, "_pageRt")), (1.0, 1.0));
        // Subsequent regular tick must not replay the already-consumed RT press.
        page_app.world_mut().resource_mut::<ScriptState>().rt.as_mut().unwrap().game.tick();
        assert_eq!((count(&page_app, "_rtDown"), count(&page_app, "_pageRt")), (1.0, 1.0));
        assert!(!page_app.world().resource::<ScriptState>().rt.as_ref().unwrap().game.menu_open(menus::START));
    }

    /// #9216: the Pip-Boy's LT pages it; scripts see no Aim (Block, control 6) and no LT
    /// while it is open, and both again once it is closed. The pause menu takes LT too
    /// (no Aim), but its Mods page leaves the trigger itself to the mods' menus.
    #[test]
    fn pipboy_lt_paging_is_no_aim_to_scripts_and_aim_without_a_menu_is_as_before() {
        use crate::pad::{binding::PadBinding, PadInput};
        let mut app = setup_app(false);
        app.insert_resource(State::new(crate::PlayState::Playing)).init_resource::<MenuPadButtons>();
        {
            let mut b = app.world_mut().resource_mut::<Bindings>();
            b.device = InputDevice::Controller;
            b.automatic_input_switching = false;
            b.set_pad_binding(Control::Block, Some(PadBinding::Press(PadInput::Button(GamepadButton::LeftTrigger2))));
        }
        let aim = GAME_CONTROLS.iter().position(|(c, _, _)| *c == Control::Block).unwrap();
        assert_eq!(aim, 6);
        let aim_held = |app: &App| app.world().resource::<ScriptState>().rt.as_ref().unwrap().game.input.event_controls.unwrap() & (1 << aim) != 0;
        let pad = app.world_mut().spawn(Gamepad::default()).id();
        let set_lt = |app: &mut App, v: f32| {
            let mut g = app.world_mut().get_mut::<Gamepad>(pad).unwrap();
            g.analog_mut().set(GamepadButton::LeftTrigger2, v);
            if v > 0.5 { g.digital_mut().press(GamepadButton::LeftTrigger2) } else { g.digital_mut().release(GamepadButton::LeftTrigger2) }
        };
        let pipboy = |app: &mut App, open: bool| {
            app.insert_resource(State::new(if open { crate::PlayState::Menu } else { crate::PlayState::Playing }));
            let mut state = app.world_mut().resource_mut::<ScriptState>();
            let game = &mut state.rt.as_mut().unwrap().game;
            if open { game.open_menu(menus::INVENTORY) } else { game.menu = None }
        };
        app.update();

        // No menu: LT is Aim to the scripts and fires the trigger handler, as before.
        set_lt(&mut app, 1.0);
        app.update();
        assert!(aim_held(&app));
        assert_eq!(count(&app, "_ltDown"), 1.0);
        assert_eq!(trigger_getter(&mut app, "getlefttrigger"), 1.0);
        set_lt(&mut app, 0.0);
        app.update();
        assert!(!aim_held(&app));

        // The Pip-Boy open (ITEMS): LT held pages it, and is neither Aim nor a trigger.
        pipboy(&mut app, true);
        app.update();
        set_lt(&mut app, 1.0);
        for _ in 0..3 {
            app.update();
            assert!(!aim_held(&app), "LT paging the Pip-Boy is no Aim");
        }
        assert_eq!(count(&app, "_ltDown"), 1.0, "no trigger press while the Pip-Boy has LT");
        assert_eq!(trigger_getter(&mut app, "getlefttrigger"), 0.0);
        assert!(app.world().resource::<MenuPadButtons>().0.contains(&GamepadButton::LeftTrigger2));

        // Closed with LT still down: Aim and the trigger are the player's again.
        pipboy(&mut app, false);
        app.update();
        assert!(aim_held(&app));
        assert_eq!(count(&app, "_ltDown"), 2.0);
        assert!(app.world().resource::<MenuPadButtons>().0.is_empty());

        // The pause menu takes LT for its tabs: no Aim, but the trigger still reads (Mods page).
        set_lt(&mut app, 0.0);
        app.update();
        app.insert_resource(crate::pause::Paused(true));
        set_lt(&mut app, 1.0);
        app.update();
        assert!(!aim_held(&app));
        assert_eq!(count(&app, "_ltDown"), 3.0);

        // On the keyboard and mouse nothing of the menu touches the pad's reads.
        app.insert_resource(crate::pause::Paused(false));
        pipboy(&mut app, true);
        app.world_mut().resource_mut::<Bindings>().device = InputDevice::KeyboardMouse;
        app.update();
        assert!(app.world().resource::<MenuPadButtons>().0.is_empty());
        assert_eq!(trigger_getter(&mut app, "getlefttrigger"), 1.0);
    }

    /// #10087: cover both paths a vehicle script can poll, without a vehicle mod.
    #[test]
    fn world_map_confirm_does_not_become_activate_when_play_resumes() {
        use crate::pad::{binding::PadBinding, PadInput};
        use crate::pipboy::{data::WORLD, Page, PipBoy, PipBoyInput};
        let a = GamepadButton::South;
        let player = || {
            let mut app = setup_app(false);
            app.insert_resource(State::new(crate::PlayState::Playing)).init_resource::<MenuPadButtons>();
            let mut b = app.world_mut().resource_mut::<Bindings>();
            b.device = InputDevice::Controller;
            b.automatic_input_switching = false;
            b.set_pad_binding(Control::Activate, Some(PadBinding::Press(PadInput::Button(a))));
            let pad = app.world_mut().spawn(Gamepad::default()).id();
            app.update();
            (app, pad)
        };
        let check = |app: &mut App, button: bool, activate: bool| {
            let mut state = app.world_mut().resource_mut::<ScriptState>();
            let game = &mut state.rt.as_mut().unwrap().game;
            for (query, down) in [("IsButtonPressed 4096", button), ("IsControlPressed 5", activate)] {
                let body = format!("Begin Function {{}}\nSetFunctionValue ({query})\nEnd");
                let expected = XVal::Num(if down { 1.0 } else { 0.0 });
                assert_eq!(game.run_query(&body, RunCtx::default()).unwrap(), expected, "{query}");
            }
            assert_eq!(game.input.event_controls.unwrap() & (1 << 5) != 0, activate);
        };
        let (mut app, pad) = player();
        let mut pip = PipBoy::default();
        pip.apply(PipBoyInput::Page(Page::Data));
        pip.apply(PipBoyInput::Tab(WORLD));
        app.insert_resource(pip).insert_resource(State::new(crate::PlayState::Menu));
        app.world_mut().resource_mut::<ScriptState>().rt.as_mut().unwrap().game.open_menu(menus::MAP);
        app.world_mut().get_mut::<Gamepad>(pad).unwrap().digital_mut().press(a);
        app.update();
        // A mod may read the button on the open map, but it is no Activate there.
        check(&mut app, true, false);

        // Clear the press edge but keep A down as the map closes.
        app.world_mut().get_mut::<Gamepad>(pad).unwrap().digital_mut().clear();
        app.insert_resource(State::new(crate::PlayState::Playing));
        app.world_mut().resource_mut::<ScriptState>().rt.as_mut().unwrap().game.menu = None;
        for _ in 0..3 {
            app.update();
            check(&mut app, false, false);
        }

        let (mut other, other_pad) = player();
        other.world_mut().get_mut::<Gamepad>(other_pad).unwrap().digital_mut().press(a);
        other.update();
        check(&mut other, true, true);

        app.world_mut().get_mut::<Gamepad>(pad).unwrap().digital_mut().release(a);
        app.update();
        check(&mut app, false, false);
        app.world_mut().get_mut::<Gamepad>(pad).unwrap().digital_mut().press(a);
        app.update();
        check(&mut app, true, true);
    }

    // Two physical pads in the same game exercise the shared script mask.
    fn map_with_two_pads(tab: usize) -> (App, Entity, Entity) {
        use crate::pad::{binding::PadBinding, PadInput};
        use crate::pipboy::{Page, PipBoy, PipBoyInput};
        let mut app = setup_app(false);
        app.init_resource::<MenuPadButtons>().init_resource::<crate::pad::MenuKeys>()
            .add_systems(PreUpdate, crate::pad::menu_keys.after(script_input));
        {
            let mut b = app.world_mut().resource_mut::<Bindings>();
            b.device = InputDevice::Controller;
            b.automatic_input_switching = false;
            b.set_pad_binding(Control::Activate, Some(PadBinding::Press(PadInput::Button(GamepadButton::South))));
        }
        let first = app.world_mut().spawn(Gamepad::default()).id();
        let second = app.world_mut().spawn(Gamepad::default()).id();
        let mut pip = PipBoy::default();
        pip.apply(PipBoyInput::Page(Page::Data));
        pip.apply(PipBoyInput::Tab(tab));
        app.insert_resource(pip).insert_resource(State::new(crate::PlayState::Menu));
        app.world_mut().resource_mut::<ScriptState>().rt.as_mut().unwrap().game.open_menu(menus::MAP);
        app.update();
        (app, first, second)
    }

    fn leave_map(app: &mut App) {
        app.insert_resource(State::new(crate::PlayState::Playing));
        app.world_mut().resource_mut::<ScriptState>().rt.as_mut().unwrap().game.menu = None;
    }

    fn check_map_input(app: &mut App, button: bool, activate: bool) {
        app.update();
        let mut state = app.world_mut().resource_mut::<ScriptState>();
        let game = &mut state.rt.as_mut().unwrap().game;
        for (query, down) in [("IsButtonPressed 4096", button), ("IsControlPressed 5", activate)] {
            let body = format!("Begin Function {{}}\nSetFunctionValue ({query})\nEnd");
            let expected = XVal::Num(if down { 1.0 } else { 0.0 });
            assert_eq!(game.run_query(&body, RunCtx::default()).unwrap(), expected, "{query}");
        }
        assert_eq!(game.input.event_controls.unwrap() & (1 << 5) != 0, activate);
    }

    #[test]
    fn world_map_confirm_does_not_hide_another_pads_press() {
        let (mut app, first, second) = map_with_two_pads(crate::pipboy::data::WORLD);
        let a = GamepadButton::South;
        app.world_mut().get_mut::<Gamepad>(first).unwrap().digital_mut().press(a);
        check_map_input(&mut app, true, false);
        assert!(app.world().resource::<ButtonInput<KeyCode>>().just_pressed(KeyCode::Enter));
        app.world_mut().get_mut::<Gamepad>(first).unwrap().digital_mut().clear();
        leave_map(&mut app);
        check_map_input(&mut app, false, false);

        // Pad 1 still holds the confirmation. Pad 2 is free to act.
        app.world_mut().get_mut::<Gamepad>(second).unwrap().digital_mut().press(a);
        check_map_input(&mut app, true, true);
        app.world_mut().get_mut::<Gamepad>(second).unwrap().digital_mut().clear();
        app.world_mut().get_mut::<Gamepad>(second).unwrap().digital_mut().release(a);
        check_map_input(&mut app, false, false);
        app.world_mut().despawn(first);
        check_map_input(&mut app, false, false);
        app.world_mut().get_mut::<Gamepad>(second).unwrap().digital_mut().press(a);
        check_map_input(&mut app, true, true);
    }

    #[test]
    fn world_map_confirm_releases_each_pad_independently() {
        let (mut app, first, second) = map_with_two_pads(crate::pipboy::data::WORLD);
        let a = GamepadButton::South;
        for pad in [first, second] {
            app.world_mut().get_mut::<Gamepad>(pad).unwrap().digital_mut().press(a);
        }
        check_map_input(&mut app, true, false);
        for pad in [first, second] {
            app.world_mut().get_mut::<Gamepad>(pad).unwrap().digital_mut().clear();
        }
        leave_map(&mut app);
        app.world_mut().get_mut::<Gamepad>(first).unwrap().digital_mut().release(a);
        check_map_input(&mut app, false, false);
        // Pad 2's old hold must not swallow pad 1's fresh press.
        app.world_mut().get_mut::<Gamepad>(first).unwrap().digital_mut().press(a);
        check_map_input(&mut app, true, true);
        app.world_mut().get_mut::<Gamepad>(first).unwrap().digital_mut().clear();
        app.world_mut().get_mut::<Gamepad>(first).unwrap().digital_mut().release(a);
        check_map_input(&mut app, false, false);
    }

    #[test]
    fn world_map_confirm_leaves_prior_holds_and_local_map_alone() {
        use crate::pipboy::data::{LOCAL, WORLD};
        let a = GamepadButton::South;
        for tab in [LOCAL, WORLD] {
            let (mut app, first, second) = map_with_two_pads(tab);
            if tab == WORLD {
                // Pad 2 was already holding A before the map opened.
                let mut pad = app.world_mut().get_mut::<Gamepad>(second).unwrap();
                pad.digital_mut().press(a);
                pad.digital_mut().clear();
            }
            app.world_mut().get_mut::<Gamepad>(first).unwrap().digital_mut().press(a);
            check_map_input(&mut app, true, false);
            app.world_mut().get_mut::<Gamepad>(first).unwrap().digital_mut().clear();
            leave_map(&mut app);
            check_map_input(&mut app, true, true);
            if tab == WORLD {
                app.world_mut().get_mut::<Gamepad>(second).unwrap().digital_mut().release(a);
                check_map_input(&mut app, false, false);
            }
        }
    }

    /// #9280: a script polling IsControlPressed sees the controller's hold as the control
    /// events do: Aim on LT, not in a menu that has LT, not once closed.
    #[test]
    fn is_control_pressed_reads_the_controllers_controls() {
        use crate::pad::{binding::PadBinding, PadInput};
        let mut app = setup_app(false);
        app.insert_resource(State::new(crate::PlayState::Playing)).init_resource::<MenuPadButtons>();
        {
            let mut b = app.world_mut().resource_mut::<Bindings>();
            b.device = InputDevice::Controller;
            b.automatic_input_switching = false;
            b.set_pad_binding(Control::Block, Some(PadBinding::Press(PadInput::Button(GamepadButton::LeftTrigger2))));
        }
        let run = |app: &mut App, body: &str| {
            let mut state = app.world_mut().resource_mut::<ScriptState>();
            state.rt.as_mut().unwrap().game.run_query(&format!("Begin Function {{}}\n{body}\nEnd"), RunCtx::default()).unwrap()
        };
        let aim = |app: &mut App| run(app, "SetFunctionValue (IsControlPressed 6)") == XVal::Num(1.0);
        let pad = app.world_mut().spawn(Gamepad::default()).id();
        app.update();
        assert!(!aim(&mut app));
        app.world_mut().get_mut::<Gamepad>(pad).unwrap().digital_mut().press(GamepadButton::LeftTrigger2);
        app.update();
        assert!(aim(&mut app), "LT held is Aim held");
        assert_eq!(run(&mut app, "SetFunctionValue (IsControlPressed 5)"), XVal::Num(0.0));

        // DisableControl 6 closes Aim, for a plain query.
        run(&mut app, "DisableControl 6");
        app.update();
        assert!(!aim(&mut app));
        assert_eq!(run(&mut app, "SetFunctionValue (IsControlPressed 6 2)"), XVal::Num(1.0), "disabled ones asked for");
        run(&mut app, "EnableControl 6");
        app.update();
        assert!(aim(&mut app));

        // The Pip-Boy has LT for its pages (#9216).
        app.insert_resource(State::new(crate::PlayState::Menu));
        app.world_mut().resource_mut::<ScriptState>().rt.as_mut().unwrap().game.open_menu(menus::INVENTORY);
        app.update();
        assert!(!aim(&mut app), "paging the Pip-Boy is no Aim");
        app.insert_resource(State::new(crate::PlayState::Playing));
        app.world_mut().resource_mut::<ScriptState>().rt.as_mut().unwrap().game.menu = None;
        app.update();
        assert!(aim(&mut app));

        // On the keyboard and mouse the controller is not the selected device.
        app.world_mut().resource_mut::<Bindings>().device = InputDevice::KeyboardMouse;
        app.update();
        assert!(!aim(&mut app));
    }

    /// #11134: a corner-message handler is given the key bound now, as the corner shows it:
    /// after a change of the player's, after a script's SetControl, and with a controller.
    #[test]
    fn a_corner_message_handler_is_given_the_keys_bound_now() {
        fn heard(app: &mut App) -> Vec<String> {
            app.update();
            let mut state = app.world_mut().resource_mut::<ScriptState>();
            let game = &mut state.rt.as_mut().unwrap().game;
            game.console_out.clear();
            game.notify_corner_message("Press &sUActnVats; now", "", 2.0);
            game.console_out.clone()
        }
        fn run(app: &mut App, source: &str) {
            let mut state = app.world_mut().resource_mut::<ScriptState>();
            state.rt.as_mut().unwrap().game.run_source(source, RunCtx::default()).unwrap();
        }
        let mut app = setup_app(false);
        run(
            &mut app,
            r#"SetShowOffOnCornerMessageEventHandler 1 (Begin Function {string_var text, int kind, string_var icon, string_var sound, float seconds}
PrintC "%z" text
End)"#,
        );
        assert_eq!(heard(&mut app), ["Press V now"]);
        app.world_mut().resource_mut::<Bindings>().set(Control::Vats, Binding { key: Some(KeyCode::KeyU), mouse: None });
        assert_eq!(heard(&mut app), ["Press U now"]);
        // V.A.T.S. is control 16, K scancode 37.
        run(&mut app, "SetControl 16 37");
        assert_eq!(heard(&mut app), ["Press K now"]);
        app.world_mut().resource_mut::<Bindings>().device = InputDevice::Controller;
        assert_eq!(heard(&mut app), ["Press RB now"]);
    }

    /// In how many frames a later system was told that the bindings changed.
    #[derive(Resource, Default)]
    struct Told(u32);

    fn bindings_app() -> App {
        let mut app = App::new();
        app.init_resource::<ButtonInput<KeyCode>>()
            .init_resource::<ButtonInput<MouseButton>>()
            .init_resource::<Bindings>()
            .init_resource::<ScriptBlocked>()
            .init_resource::<Told>()
            .add_message::<MouseWheel>()
            .insert_resource(ScriptState::over_no_plugins())
            .add_systems(PreUpdate, script_input)
            .add_systems(Update, |b: Res<Bindings>, mut told: ResMut<Told>| told.0 += u32::from(b.is_changed()));
        app
    }

    /// The keys the scripts read for controls 0 to 27, and those the bindings have now.
    fn script_keys(app: &App) -> (Vec<Option<u16>>, Vec<Option<u16>>) {
        let b = app.world().resource::<Bindings>();
        let input = &app.world().resource::<ScriptState>().rt.as_ref().unwrap().game.input;
        (
            input.bindings.iter().map(|x| x.0).collect(),
            GAME_CONTROLS[..GAME_INI_CONTROLS].iter().map(|(c, _, _)| b.get(*c).key.and_then(|k| (0u8..=255).find(|&n| dik_key(n) == Some(k))).map(u16::from)).collect(),
        )
    }

    #[test]
    fn bindings_nothing_changed_are_not_written_and_every_change_reaches_the_scripts() {
        let mut app = bindings_app();
        app.update();
        let (told, now) = script_keys(&app);
        assert_eq!(told, now);
        assert_eq!(told.len(), GAME_INI_CONTROLS);
        for _ in 0..3 {
            app.update();
        }
        assert_eq!(app.world().resource::<Told>().0, 1, "changed when they were put in, not since");

        // The player binds Activate anew.
        app.world_mut().resource_mut::<Bindings>().set(Control::Activate, Binding { key: Some(KeyCode::KeyG), mouse: None });
        app.update();
        let (told, now) = script_keys(&app);
        assert_eq!((told[5], &told), (Some(0x22), &now));

        // A script does (SetControl 5 48): the player's controls have it, and it is told.
        let before = app.world().resource::<Told>().0;
        {
            let mut state = app.world_mut().resource_mut::<ScriptState>();
            let game = &mut state.rt.as_mut().unwrap().game;
            fnv_game::script_input::call(&mut game.input, "setcontrol", &[XVal::Num(5.0), XVal::Num(48.0)]);
        }
        app.update();
        assert_eq!(app.world().resource::<Bindings>().get(Control::Activate).key, Some(KeyCode::KeyB));
        assert_eq!(script_keys(&app).0[5], Some(48));
        assert_eq!(app.world().resource::<Told>().0, before + 1);

        // A game loaded in its place starts without any.
        app.world_mut().resource_mut::<ScriptState>().rt.as_mut().unwrap().game.input.bindings.clear();
        app.update();
        let (told, now) = script_keys(&app);
        assert_eq!(told, now);
    }

    #[test]
    fn a_binding_changed_while_no_game_runs_reaches_the_game_that_starts_later() {
        let mut app = bindings_app();
        app.update();
        let rt = app.world_mut().resource_mut::<ScriptState>().rt.take();
        app.world_mut().resource_mut::<Bindings>().set(Control::Activate, Binding { key: Some(KeyCode::KeyG), mouse: None });
        app.update();
        app.update();
        app.world_mut().resource_mut::<ScriptState>().rt = rt;
        app.update();
        let (told, now) = script_keys(&app);
        assert_eq!((told[5], &told), (Some(0x22), &now));
    }

    #[test]
    fn a_key_s_code_is_the_first_that_gives_the_key() {
        for k in (0u8..=255).filter_map(dik_key) {
            assert_eq!(key_code(k), (0u8..=255).find(|&c| dik_key(c) == Some(k)).map(u16::from), "{k:?}");
        }
        assert_eq!(key_code(KeyCode::F24), None);
    }

    #[test]
    fn script_input_installs_os_key_layout_query() {
        let mut app = setup_app(false);
        assert!(app.world().resource::<ScriptState>().rt.as_ref().unwrap().game.input.key_layout.is_none());
        app.update();
        assert!(app.world().resource::<ScriptState>().rt.as_ref().unwrap().game.input.key_layout.is_some());
    }

    #[test]
    fn tell_player_state_suppresses_aiming_during_classic_playback_and_exit_frame() {
        use crate::vats_mode::{Phase, VatsMode};
        let mut app = App::new();
        app.insert_resource(ScriptState::over_no_plugins())
            .insert_resource(crate::control::PlayerControl { aiming: true, weapon_out: true, cinematic: false, ..Default::default() })
            .insert_resource(VatsMode::for_test_classic(Phase::Firing, None))
            .add_systems(Update, tell_player_state);

        // During Classic VATS playback (even before cinematic turns on): scripts see aiming = false.
        app.update();
        assert!(!app.world().resource::<ScriptState>().rt.as_ref().unwrap().game.jip2.told.aiming);

        // On the Firing -> Off exit frame (`classic_exit = true`): scripts still see aiming = false.
        *app.world_mut().resource_mut::<VatsMode>() = VatsMode::for_test_classic_exit();
        app.update();
        assert!(!app.world().resource::<ScriptState>().rt.as_ref().unwrap().game.jip2.told.aiming);

        // Once Classic has fully exited (`classic_exit = false`), normal player aiming reports true.
        *app.world_mut().resource_mut::<VatsMode>() = VatsMode::for_test_classic(Phase::Off, None);
        app.update();
        assert!(app.world().resource::<ScriptState>().rt.as_ref().unwrap().game.jip2.told.aiming);

        // Dead Eye first-person aiming still reports true when not cinematic.
        *app.world_mut().resource_mut::<VatsMode>() = VatsMode::for_test_dead_eye(Phase::Firing);
        app.update();
        assert!(app.world().resource::<ScriptState>().rt.as_ref().unwrap().game.jip2.told.aiming);
    }

    #[test]
    fn disable_trigger_and_stick_suppress_action_pad_input_and_restore() {
        use crate::pad::{binding::PadBinding, resolver::PadResolver, PadInput};
        #[derive(Resource, Default)]
        struct Seen {
            lt_pressed: bool,
            rt_pressed: bool,
            lt_val: f32,
            rt_val: f32,
            left_stick: Vec2,
            right_stick: Vec2,
            aim_control: bool,
            attack_control: bool,
        }
        fn observe(pads: crate::pad::ActionPads, input: ControlInput, mut seen: ResMut<Seen>) {
            *seen = Seen::default();
            if let Some(g) = pads.iter().next() {
                seen.lt_pressed = g.pressed(GamepadButton::LeftTrigger2);
                seen.rt_pressed = g.pressed(GamepadButton::RightTrigger2);
                seen.lt_val = g.get(GamepadButton::LeftTrigger2).unwrap_or(0.0);
                seen.rt_val = g.get(GamepadButton::RightTrigger2).unwrap_or(0.0);
                seen.left_stick = g.left_stick();
                seen.right_stick = g.right_stick();
            }
            seen.aim_control = input.pressed(Control::Block);
            seen.attack_control = input.pressed(Control::Use);
        }
        let mut app = App::new();
        app.add_plugins(ScriptInputPlugin)
            .init_resource::<ButtonInput<KeyCode>>()
            .init_resource::<ButtonInput<MouseButton>>()
            .init_resource::<Time<Real>>()
            .init_resource::<Bindings>()
            .init_resource::<crate::pad::StickButtons>()
            .init_resource::<crate::pad::MenuKeys>()
            .init_resource::<PadResolver>()
            .insert_resource(State::new(crate::PlayState::Playing))
            .insert_resource(ScriptState::over_no_plugins())
            .init_resource::<Seen>()
            .add_systems(
                PreUpdate,
                (
                    crate::pad::update_stick_buttons,
                    crate::pad::menu_keys.after(crate::pad::update_stick_buttons),
                    crate::pad::resolver::resolve.after(crate::pad::update_stick_buttons),
                ),
            )
            .add_systems(Update, observe);
        {
            let mut b = app.world_mut().resource_mut::<Bindings>();
            b.device = InputDevice::Controller;
            b.automatic_input_switching = false;
            b.set_pad_binding(Control::Block, Some(PadBinding::Press(PadInput::Button(GamepadButton::LeftTrigger2))));
            b.set_pad_binding(Control::Use, Some(PadBinding::Press(PadInput::Button(GamepadButton::RightTrigger2))));
        }
        let pad = app.world_mut().spawn(Gamepad::default()).id();
        {
            let mut g = app.world_mut().get_mut::<Gamepad>(pad).unwrap();
            g.digital_mut().press(GamepadButton::LeftTrigger2);
            g.digital_mut().press(GamepadButton::RightTrigger2);
            g.analog_mut().set(GamepadButton::LeftTrigger2, 0.9);
            g.analog_mut().set(GamepadButton::RightTrigger2, 0.8);
            g.analog_mut().set(GamepadAxis::LeftStickX, 0.7);
            g.analog_mut().set(GamepadAxis::RightStickY, -0.6);
        }

        // Baseline through real PreUpdate schedule: both triggers, bindings, and sticks pass through.
        app.update();
        let s = app.world().resource::<Seen>();
        assert!(s.lt_pressed && s.rt_pressed && s.aim_control && s.attack_control);
        assert!((s.lt_val - 0.9).abs() < 1e-4 && (s.rt_val - 0.8).abs() < 1e-4);
        assert!((s.left_stick.x - 0.7).abs() < 1e-4 && (s.right_stick.y + 0.6).abs() < 1e-4);

        // DisableTrigger 0 (left) + SetStickDisabled 0 1 (left) take effect in the SAME PreUpdate frame.
        {
            let mut st = app.world_mut().resource_mut::<ScriptState>();
            let game = &mut st.rt.as_mut().unwrap().game;
            game.run_query("Begin Function {}\nDisableTrigger 0\nSetStickDisabled 0 1\nEnd\n", fnv_game::game::RunCtx::default()).unwrap();
        }
        app.update();
        let s = app.world().resource::<Seen>();
        assert!(!s.lt_pressed && s.rt_pressed, "left trigger suppressed, right untouched");
        assert!(!s.aim_control && s.attack_control, "left trigger binding suppressed, right untouched");
        assert_eq!(s.lt_val, 0.0);
        assert!((s.rt_val - 0.8).abs() < 1e-4);
        assert_eq!(s.left_stick, Vec2::ZERO);
        assert!((s.right_stick.y + 0.6).abs() < 1e-4);

        // EnableTrigger 0 + SetStickDisabled 0 0 restore the raw trigger and left stick,
        // while Aim stays latched closed until the held trigger is released and pressed again
        // (ext-input.md §3, #8723).
        {
            let mut st = app.world_mut().resource_mut::<ScriptState>();
            let game = &mut st.rt.as_mut().unwrap().game;
            game.run_query("Begin Function {}\nEnableTrigger 0\nSetStickDisabled 0 0\nEnd\n", fnv_game::game::RunCtx::default()).unwrap();
        }
        app.update();
        let s = app.world().resource::<Seen>();
        assert!(s.lt_pressed && s.rt_pressed && !s.aim_control && s.attack_control, "held press stays closed after EnableTrigger until release");
        assert!((s.lt_val - 0.9).abs() < 1e-4);
        assert!((s.left_stick.x - 0.7).abs() < 1e-4);

        // Release LT, let the release frame clear pad_latched, then press LT again -> Aim activates.
        {
            let mut g = app.world_mut().get_mut::<Gamepad>(pad).unwrap();
            g.digital_mut().clear();
            g.digital_mut().release(GamepadButton::LeftTrigger2);
            g.analog_mut().set(GamepadButton::LeftTrigger2, 0.0);
        }
        app.update();
        assert!(!app.world().resource::<Seen>().aim_control);
        app.world_mut().get_mut::<Gamepad>(pad).unwrap().digital_mut().clear();
        app.update();
        assert!(!app.world().resource::<Seen>().aim_control);
        {
            let mut g = app.world_mut().get_mut::<Gamepad>(pad).unwrap();
            g.digital_mut().press(GamepadButton::LeftTrigger2);
            g.analog_mut().set(GamepadButton::LeftTrigger2, 0.9);
        }
        app.update();
        let s = app.world().resource::<Seen>();
        assert!(s.lt_pressed && s.rt_pressed && s.aim_control && s.attack_control, "fresh press after release restores Aim");
        assert!((s.lt_val - 0.9).abs() < 1e-4);
    }

    #[test]
    fn script_pad_disable_trigger_keeps_script_reads_and_avoids_false_reenable_edge() {
        use crate::pad::{binding::PadBinding, resolver::PadResolver, PadInput, PlatformInputGate};
        #[derive(Resource, Default)]
        struct GameplaySeen {
            lt_val: f32,
            left_stick: Vec2,
            aim_control: bool,
        }
        fn observe_and_tick(
            pads: crate::pad::ActionPads,
            input: ControlInput,
            mut seen: ResMut<GameplaySeen>,
            mut script: ResMut<ScriptState>,
        ) {
            *seen = GameplaySeen::default();
            if let Some(g) = pads.iter().next() {
                seen.lt_val = g.get(GamepadButton::LeftTrigger2).unwrap_or(0.0);
                seen.left_stick = g.left_stick();
            }
            seen.aim_control = input.pressed(Control::Block);
            script.rt.as_mut().unwrap().game.tick();
        }
        let mut app = App::new();
        app.add_plugins(ScriptInputPlugin)
            .init_resource::<ButtonInput<KeyCode>>()
            .init_resource::<ButtonInput<MouseButton>>()
            .init_resource::<Time<Real>>()
            .init_resource::<Bindings>()
            .init_resource::<crate::pad::StickButtons>()
            .init_resource::<crate::pad::MenuKeys>()
            .init_resource::<PadResolver>()
            .init_resource::<PlatformInputGate>()
            .insert_resource(State::new(crate::PlayState::Playing))
            .insert_resource(ScriptState::over_no_plugins())
            .init_resource::<GameplaySeen>()
            .add_systems(
                PreUpdate,
                (
                    crate::pad::update_stick_buttons,
                    crate::pad::menu_keys.after(crate::pad::update_stick_buttons),
                    crate::pad::resolver::resolve.after(crate::pad::update_stick_buttons),
                ),
            )
            .add_systems(Update, observe_and_tick);
        {
            let mut b = app.world_mut().resource_mut::<Bindings>();
            b.device = InputDevice::Controller;
            b.automatic_input_switching = false;
            b.set_pad_binding(Control::Block, Some(PadBinding::Press(PadInput::Button(GamepadButton::LeftTrigger2))));
        }
        let run = |app: &mut App, body: &str| {
            let mut st = app.world_mut().resource_mut::<ScriptState>();
            st.rt.as_mut().unwrap().game.run_query(&format!("Begin Function {{}}\n{body}\nEnd\n"), RunCtx::default()).unwrap()
        };
        let num = |app: &mut App, expr: &str| -> f64 {
            match run(app, &format!("SetFunctionValue ({expr})")) {
                XVal::Num(n) => n,
                other => panic!("expected numeric result for {expr}, got {other:?}"),
            }
        };
        run(
            &mut app,
            r#"
            SetOnTriggerDownEventHandler (Begin Function {int iTrig}
                PlayerREF.AuxVarSetFlt "*tr_dn" ((PlayerREF.AuxVarGetFlt "*tr_dn") + 1)
            End) 1 0
            SetOnTriggerUpEventHandler (Begin Function {int iTrig}
                PlayerREF.AuxVarSetFlt "*tr_up" ((PlayerREF.AuxVarGetFlt "*tr_up") + 1)
            End) 1 0
            "#,
        );
        let pad = app.world_mut().spawn(Gamepad::default()).id();
        {
            let mut g = app.world_mut().get_mut::<Gamepad>(pad).unwrap();
            g.digital_mut().press(GamepadButton::LeftTrigger2);
            g.analog_mut().set(GamepadButton::LeftTrigger2, 0.9);
            g.analog_mut().set(GamepadAxis::LeftStickX, 0.7);
        }

        // Frame 1: LT held -> gameplay sees 0.9 + Aim; script sees 0.9 + triggerdown once.
        app.update();
        assert!((app.world().resource::<GameplaySeen>().lt_val - 0.9).abs() < 1e-4);
        assert!(app.world().resource::<GameplaySeen>().aim_control);
        assert!((num(&mut app, "GetLeftTrigger") - 0.9).abs() < 1e-4);
        assert!((num(&mut app, "GetLeftStickX") - 0.7).abs() < 1e-4);
        assert_eq!(num(&mut app, r#"PlayerREF.AuxVarGetFlt "*tr_dn""#), 1.0);
        assert_eq!(num(&mut app, r#"PlayerREF.AuxVarGetFlt "*tr_up""#), 0.0);

        // Frame 2: DisableTrigger 0 + SetStickDisabled 0 1 while still holding LT/LS.
        // Gameplay ActionPads reads 0 / Vec2::ZERO; script getters and IsControlPressed with
        // ignoreStatus=2 still see live input; plain IsControlPressed reads 0; no false triggerup fires.
        run(&mut app, "DisableTrigger 0\nSetStickDisabled 0 1");
        app.update();
        assert_eq!(app.world().resource::<GameplaySeen>().lt_val, 0.0);
        assert_eq!(app.world().resource::<GameplaySeen>().left_stick, Vec2::ZERO);
        assert!(!app.world().resource::<GameplaySeen>().aim_control);
        assert_eq!(num(&mut app, "IsControlPressed 6"), 0.0);
        assert_eq!(num(&mut app, "IsControlPressed 6 2"), 1.0, "ignoreStatus=2 still sees a trigger closed by DisableTrigger");
        assert!((num(&mut app, "GetLeftTrigger") - 0.9).abs() < 1e-4);
        assert!((num(&mut app, "GetLeftStickX") - 0.7).abs() < 1e-4);
        assert_eq!(num(&mut app, r#"PlayerREF.AuxVarGetFlt "*tr_dn""#), 1.0);
        assert_eq!(num(&mut app, r#"PlayerREF.AuxVarGetFlt "*tr_up""#), 0.0);

        // Frame 3: EnableTrigger 0 + SetStickDisabled 0 0 while still holding LT/LS.
        // Raw trigger/stick resume, Aim stays latched closed until release + new press,
        // and NO duplicate triggerdown fires on re-enable.
        run(&mut app, "EnableTrigger 0\nSetStickDisabled 0 0");
        app.update();
        assert!((app.world().resource::<GameplaySeen>().lt_val - 0.9).abs() < 1e-4);
        assert!((app.world().resource::<GameplaySeen>().left_stick.x - 0.7).abs() < 1e-4);
        assert!(!app.world().resource::<GameplaySeen>().aim_control, "held press stays closed after EnableTrigger until release");
        assert!((num(&mut app, "GetLeftTrigger") - 0.9).abs() < 1e-4);
        assert_eq!(num(&mut app, r#"PlayerREF.AuxVarGetFlt "*tr_dn""#), 1.0);
        assert_eq!(num(&mut app, r#"PlayerREF.AuxVarGetFlt "*tr_up""#), 0.0);

        // Frame 3b: Release LT, let pad_latched clear, then press LT again -> Aim activates.
        {
            let mut g = app.world_mut().get_mut::<Gamepad>(pad).unwrap();
            g.digital_mut().clear();
            g.digital_mut().release(GamepadButton::LeftTrigger2);
            g.analog_mut().set(GamepadButton::LeftTrigger2, 0.0);
        }
        app.update();
        assert!(!app.world().resource::<GameplaySeen>().aim_control);
        assert_eq!(num(&mut app, r#"PlayerREF.AuxVarGetFlt "*tr_up""#), 1.0);
        app.world_mut().get_mut::<Gamepad>(pad).unwrap().digital_mut().clear();
        app.update();
        assert!(!app.world().resource::<GameplaySeen>().aim_control);
        {
            let mut g = app.world_mut().get_mut::<Gamepad>(pad).unwrap();
            g.digital_mut().press(GamepadButton::LeftTrigger2);
            g.analog_mut().set(GamepadButton::LeftTrigger2, 0.9);
        }
        app.update();
        assert!(app.world().resource::<GameplaySeen>().aim_control, "fresh press after release activates Aim");
        assert_eq!(num(&mut app, r#"PlayerREF.AuxVarGetFlt "*tr_dn""#), 2.0);
        assert_eq!(num(&mut app, r#"PlayerREF.AuxVarGetFlt "*tr_up""#), 1.0);

        // Frame 4-5: While disabled, releasing and re-pressing LT still fires script
        // triggerup/triggerdown while gameplay ActionPads stays at 0.0.
        run(&mut app, "DisableTrigger 0");
        {
            let mut g = app.world_mut().get_mut::<Gamepad>(pad).unwrap();
            g.digital_mut().clear();
            g.digital_mut().release(GamepadButton::LeftTrigger2);
            g.analog_mut().set(GamepadButton::LeftTrigger2, 0.0);
        }
        app.update();
        assert_eq!(app.world().resource::<GameplaySeen>().lt_val, 0.0);
        assert_eq!(num(&mut app, "GetLeftTrigger"), 0.0);
        assert_eq!(num(&mut app, r#"PlayerREF.AuxVarGetFlt "*tr_dn""#), 2.0);
        assert_eq!(num(&mut app, r#"PlayerREF.AuxVarGetFlt "*tr_up""#), 2.0);

        {
            let mut g = app.world_mut().get_mut::<Gamepad>(pad).unwrap();
            g.digital_mut().clear();
            g.digital_mut().press(GamepadButton::LeftTrigger2);
            g.analog_mut().set(GamepadButton::LeftTrigger2, 0.9);
        }
        app.update();
        assert_eq!(app.world().resource::<GameplaySeen>().lt_val, 0.0);
        assert!((num(&mut app, "GetLeftTrigger") - 0.9).abs() < 1e-4);
        assert_eq!(num(&mut app, "IsControlPressed 6"), 0.0);
        assert_eq!(num(&mut app, "IsControlPressed 6 2"), 1.0);
        assert_eq!(num(&mut app, r#"PlayerREF.AuxVarGetFlt "*tr_dn""#), 3.0);
        assert_eq!(num(&mut app, r#"PlayerREF.AuxVarGetFlt "*tr_up""#), 2.0);

        // Frame 6: PlatformInputGate still blocks script pad reads too.
        app.world_mut().resource_mut::<PlatformInputGate>().set_blocked(true);
        app.update();
        assert_eq!(num(&mut app, "GetLeftTrigger"), 0.0);
        assert_eq!(num(&mut app, "GetLeftStickX"), 0.0);
    }
}
