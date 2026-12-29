//! HUD places, visibility and texts beside the current drawing [design: ui-tile-tree.md §6.2].

use crate::game::Game;
use fnv_ui::{TileId, TraitWriteSerial, Ui, Value};

mod copies;
mod timelines;
pub use copies::{build, build_named, CompassMark, Enemy, MarkKind, Frame, Prompt};
pub use timelines::{Animation, AnimationFrame, XpFrame};

/// What the engine's HUD currently shows; no drawing or engine types here [design].
/// The pieces' `visible` does not follow these; the children it is observed on do
/// (`write`), the rest wait for their captures [observed: hud.md §14.1].
#[derive(Clone, Copy, Debug, Default)]
pub struct Shown {
    pub root: bool,
    /// Block held with a gun, the view zooming to its Sight FOV.
    pub aiming: bool,
    pub corners: bool,
    pub sneak: bool,
    pub reticle: bool,
    pub enemy: bool,
    pub quests: bool,
    pub messages: bool,
    pub subtitles: bool,
    pub info: bool,
    pub location: bool,
    pub xp: bool,
    pub radiation: bool,
    pub breath: bool,
    pub limbs: bool,
    pub needs: bool,
    pub ammo_label: bool,
    pub condition: bool,
}

/// Texts from the current drawing, without engine types [design: ui-tile-tree.md §6.2].
/// Optional texts keep their last value when absent [observed: hud.md §14.2].
#[derive(Clone, Debug)]
pub struct Texts {
    pub radiation_word: String,
    pub radiation_value: String,
    pub xp_label: String,
    pub xp_level_up: String,
    /// Dehydration, hunger, sleep, radiation and limbs, in file order [documented:
    /// hud_main_menu.xml, HardcoreMode; hud.md §13].
    pub needs: [String; 5],
    pub sneak: Option<String>,
    /// The sneak word is a warning (`[CAUTION]`, `[DANGER]`): drawn in the HUD's
    /// alternative colour, the calm words in its own [observed: hud.md §9]. Written with
    /// [`Texts::sneak`], ignored when that is absent.
    pub sneak_warning: bool,
    pub prompt_key: Option<String>,
    pub prompt_verb: Option<String>,
    /// The thing under the crosshair is another's: taking it is a crime (the verb is
    /// "Steal"). The prompt box and the crosshair draw in the HUD's alternative colour
    /// then [documented: GECK wiki IsCrimeOrEnemy, "the red color of the crosshair or the
    /// activation prompt"; reticle.md §6]. Read with the prompt strings for the box, and
    /// beside [`Frame::aim_hostile`] for the crosshair, which reddens for either.
    pub target_crime: bool,
    /// Code-made tiles' changing inputs; defaults need no engine types [design].
    pub frame: Frame,
}

/// The need words' game settings and the words used without them, in [`Texts::needs`]
/// order [documented: hud_main_menu.xml, HardcoreMode; observed: hud.md §14.2, H20 ends in
/// a zero] (the engine's `hud_needs` draws the same).
pub const NEED_WORDS: [(&str, &str); 5] = [("sStatsH20Abbrev", "H20"), ("sStatsFODAbbrev", "FOD"), ("sStatsSLPAbbrev", "SLP"), ("sStatsRADAbbrev", "RAD"), ("sStatsLMBAbbrev", "LMB")];

/// `HitPoints`' place in interface units, from the view's top left [observed: hud.md §14,
/// the pieces' place table].
pub const HIT_POINTS_AT: (f64, f64) = (40.0, 803.0);
/// `HardcoreMode`'s place, the need words' piece [observed: hud.md §14, the pieces' place
/// table; private job hud_hardcore2, hc0-hc11, the same in every mode].
pub const HARDCORE_MODE_AT: (f64, f64) = (190.0, 803.0);

/// Whether what the HUD's part of a frame works out is kept for the next, as long as what it was
/// worked out from stays the same (`NVF_HUD_KEPT=0`: worked out in every frame, for a
/// comparison).
pub fn keeps() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("NVF_HUD_KEPT").map_or(true, |v| v.trim() != "0"))
}

/// The HUD tiles [`write`] asked for last, over a hundred paths in each frame.
///
/// A path leads to the same tile, or to none, as long as the HUD menu has the same tiles
/// ([`Ui::root_topology`]; an id is never used again), so its answer is kept. A tile made or
/// unloaded, by a script or by the writer itself, has everything looked for anew. The writes
/// are made in every frame as ever: what a script or a mod reads, and whose a trait is
/// ([`Ui::trait_write_serial`]), does not change.
#[derive(Default)]
pub(crate) struct Paths {
    /// The HUD menu, and its tiles' revision when these were found.
    root: Option<TileId>,
    instance: u64,
    topology: u64,
    /// Under which tile, which path, what was there: in the order asked, a path asked for twice
    /// in one frame twice.
    asked: Vec<(TileId, &'static str, Option<TileId>)>,
    /// Where the next question is looked for: the frames ask in nearly the same order.
    at: usize,
    /// All is asked anew in this frame: nothing to look for.
    anew: bool,
    /// The paths walked, for the tests.
    #[cfg(test)]
    walked: usize,
}

impl Paths {
    /// A frame's questions begin, all of them under the HUD menu `root`.
    fn start(&mut self, ui: &Ui, root: TileId) {
        self.at = 0;
        self.anew = self.root != Some(root) || self.instance != ui.instance_id();
        self.instance = ui.instance_id();
        if self.anew {
            self.root = Some(root);
            self.asked.clear();
        }
    }

    /// [`Ui::find_child_path`].
    fn find(&mut self, ui: &Ui, parent: TileId, path: &'static str) -> Option<TileId> {
        let topology = self.root.map_or(0, |root| ui.root_topology(root));
        if self.topology != topology || !keeps() {
            self.topology = topology;
            self.asked.clear();
            self.anew = true;
        }
        let known = if self.anew {
            None
        } else {
            (self.at..self.asked.len()).chain(0..self.at).find(|&i| self.asked[i].0 == parent && self.asked[i].1 == path)
        };
        let i = known.unwrap_or_else(|| {
            #[cfg(test)]
            {
                self.walked += 1;
            }
            self.asked.push((parent, path, ui.find_child_path(parent, path)));
            self.asked.len() - 1
        });
        self.at = i + 1;
        self.asked[i].2
    }

    /// [`copies::find_under`]: a tile our code made.
    fn find_copy(&mut self, ui: &Ui, parent: TileId, path: &'static str) -> Option<TileId> {
        self.find(ui, parent, path).filter(|id| copies::is_copy(ui, *id))
    }

    /// [`find_info`].
    fn info(&mut self, ui: &Ui, root: TileId) -> Option<TileId> {
        self.find(ui, root, "Info").or_else(|| self.find(ui, root, "InfoWrap/Info"))
    }
}

/// Called after menu lifetime sync, before scripts [design: ui-tile-tree.md §4.1].
pub fn write(ui: &mut Ui, shown: Shown, texts: &Texts) {
    write_with(ui, &mut Paths::default(), shown, texts);
}

/// [`write`], with the tiles found in the frames before.
fn write_with(ui: &mut Ui, paths: &mut Paths, shown: Shown, texts: &Texts) {
    let Some(root) = ui.find_tile("HUDMainMenu") else { return };
    paths.start(ui, root);
    // Most HUD traits are written each frame (`set_trait`), so a script's SetUIFloat lasts
    // until the next frame's write [hypothesis: menu-xml.md §6, ui-tile-tree.md §4.2;
    // original overwrite frequency unobserved]. `Info`, `InfoWrap`, and `ReticleCenter`
    // `x`/`y` are seeded at build time and written only on change (`write_changed`,
    // hud.md §14.3) so script relocations persist across steady frames [design].
    // Root shown 1 [observed: hud.md §14], hidden 0 [hypothesis].
    ui.set_trait(root, "visible", Value::Num(f64::from(shown.root)));
    // Leave root code values alone pending hud.md §14 "Open" captures [design].
    let screen = ui.tile(ui.screen());
    let size = screen.get("width").zip(screen.get("height")).map(|(w, h)| (w.num(), h.num()));
    if let Some((width, height)) = size.filter(|(w, h)| w.is_finite() && h.is_finite() && *w > 0.0 && *h > 0.0) {
        // The view is 960 units high [documented: hud.md §2/§14]; at a UI scale other
        // than 1 it is 960 / scale units high, the pieces as far from their edges [design:
        // #1631]. The scale is the run's (`Frame::ui_scale`), at least a tenth.
        let scale = if texts.frame.ui_scale.is_finite() { texts.frame.ui_scale.max(0.1) } else { 1.0 };
        let view = 960.0 / scale;
        let w = view * width / height;
        // How much further down a piece kept to the view's middle (0.5) or bottom (1)
        // stands: nothing at 1 [design].
        let down = |anchor: f64| anchor * (view - 960.0);
        // Truncate W and W/2 before offsets [hypothesis: hud.md §14: at 16:9,
        // W - 386 = 1320.67 reads 1320; truncating the middle before the half-unit
        // offset also reproduces the child's 820.5. Nearest would give 1321].
        let (right, middle) = (w.floor(), (w / 2.0).floor());
        // Every place below [observed: hud.md §14, every piece's place table]. The edge
        // each keeps to as the scale changes is the hand-built HUD's (0 top, 0.5 middle,
        // 1 bottom) [design: #1631].
        for (name, x, y, anchor) in [
            ("HitPoints", HIT_POINTS_AT.0, HIT_POINTS_AT.1, 1.0),
            ("ActionPoints", right - 386.0, 803.0, 1.0),
            ("HardcoreMode", HARDCORE_MODE_AT.0, HARDCORE_MODE_AT.1, 1.0),
            ("SneakMeter", middle, 30.0, 0.0),
            ("ReticleCenter", middle - 34.5, 439.5, 0.5),
            ("EnemyHealth", middle - 175.0, 843.0, 1.0),
            ("QuestReminder", 45.0, 200.0, 0.0),
            ("Messages", 25.0, 55.0, 0.0),
            ("Info", middle - 160.0, 820.0, 0.5),
            ("Hokeys", right - 371.0, 483.0, 0.5),
            ("Region_Location", 45.0, 728.0, 1.0),
            ("XPMeter", right - 420.0, 650.0, 1.0),
            ("RadiationMeter", right - 417.0, 30.0, 0.0),
            ("BreathMeter", middle, 110.0, 0.0),
            ("Explosive_positioning_rect", middle, 480.0, 0.5),
            ("crippled_limb_indicator", right - 230.0, 130.0, 0.0),
            ("DDTIcon", 414.0, 852.0, 1.0),
            ("DDTIconEnemy", middle - 207.0, 846.0, 1.0),
            ("DDTIconEnemyAP", middle - 207.0, 846.0, 1.0),
            ("AmmoTypeLabel", right - 236.0, 883.0, 1.0),
            ("CNDArrows", right - 253.0, 886.0, 1.0),
        ] {
            if let Some(tile) = paths.find(ui, root, name) {
                // `Info` and `ReticleCenter` coordinates only rewrite when the computed
                // screen-anchored position changes (resolution or UI scale change) so
                // one-shot mod overrides such as `SetUIFloatMultiple "HUDMainMenu/Info"
                // "x" -5000` or centered-mode crosshair hiding persist across frames
                // [design: matches `HardcoreMode` `write_changed` below].
                // `Messages` too: a mod that shows the messages itself moves it off the
                // screen once, at the game's load [hypothesis: Smooth Notifications writes
                // its `y` -2000 in its script's last lines, in the Forever-Sunset author's
                // modlist files, 2026-12-13; exact mod version, file, and reader tool not recorded here]; written each frame the original's came back over the mod's.
                if matches!(name, "Info" | "ReticleCenter" | "Messages") {
                    ui.write_changed(tile, "x", Value::Num(x));
                    ui.write_changed(tile, "y", Value::Num(y + down(anchor)));
                } else {
                    ui.set_trait(tile, "x", Value::Num(x));
                    ui.set_trait(tile, "y", Value::Num(y + down(anchor)));
                }
            }
        }
        if let Some(tile) = paths.find(ui, root, "Subtitles") {
            ui.set_trait(tile, "x", Value::Num(middle - 400.0));
        }
    }
    if let Some(tile) = paths.find(ui, root, "CNDArrows") {
        ui.set_trait(tile, "height", Value::Num(20.0)); // [observed: hud.md §14].
    }
    // A piece's visible keeps its value whether or not the piece shows: SneakMeter,
    // Info and RadiationMeter kept theirs out of sneaking, with no prompt and out of
    // radiation, as BreathMeter, XPMeter and the limb indicator when not shown. Only
    // aiming changed one: ReticleCenter 0, EnemyHealth 8 [observed: hud.md §14.1].
    // The corners, AmmoTypeLabel and CNDArrows were seen shown only [hypothesis: the
    // same]. With the root hidden they read 0 [observed: hud.md §14.3]. Pieces we do
    // not draw keep the file's visible [design]. The corner pieces (the two corners,
    // the radiation meter, the ammo label and the condition arrows) also read 0 while
    // `shown.corners` is off (movement lock, portrait, held camera, weapon wheel), as
    // the hand-built HUD hides them then (#980) [design; not captured in the original].
    let reticle = if shown.reticle && !shown.aiming { 64.0 } else { 0.0 };
    let enemy = if shown.aiming { 8.0 } else { 1.0 };
    for (name, value, corner) in [
        ("ActionPoints", 1.0, true),
        ("HitPoints", 2.0, true),
        ("RadiationMeter", 4.0, true),
        ("QuestReminder", 16.0, false),
        ("Region_Location", 32.0, false),
        ("ReticleCenter", reticle, false),
        ("SneakMeter", 128.0, false),
        ("Messages", 256.0, false),
        ("Info", 512.0, false),
        ("Subtitles", 1024.0, false),
        ("XPMeter", 4096.0, false),
        ("BreathMeter", 8192.0, false),
        ("crippled_limb_indicator", 32768.0, false),
        ("HardcoreMode", 65536.0, false),
        ("EnemyHealth", enemy, false),
        ("AmmoTypeLabel", 1.0, true),
        ("CNDArrows", 1.0, true),
    ] {
        if let Some(tile) = paths.find(ui, root, name) {
            let on = shown.root && (!corner || shown.corners);
            ui.set_trait(tile, "visible", Value::Num(if on { value } else { 0.0 }));
        }
    }
    // What shows is the children's alpha: the sneak word while sneaking, the radiation
    // meter's four pieces in radiation, 255 shown and 0 not [observed: hud.md §14.1].
    for (path, on) in [
        ("SneakMeter/sneak_nif", shown.sneak),
        ("RadiationMeter/radiation_text", shown.radiation),
        ("RadiationMeter/radiation_text_value", shown.radiation),
        ("RadiationMeter/radiation_pointer", shown.radiation),
        ("RadiationMeter/radiation_bracket", shown.radiation),
    ] {
        if let Some(tile) = paths.find(ui, root, path) {
            ui.set_trait(tile, "alpha", Value::Num(if on { 255.0 } else { 0.0 }));
        }
    }
    // Every path and string below [observed: hud.md §14.2]. Radiation and XP words
    // and the needs are written even when hidden; absent sneak/prompt texts keep
    // their last value, as observed after standing or losing the target.
    for (path, value) in [
        ("RadiationMeter/radiation_text", Some(texts.radiation_word.as_str())),
        ("RadiationMeter/radiation_text_value", Some(texts.radiation_value.as_str())),
        ("XPMeter/XPLabel", Some(texts.xp_label.as_str())),
        ("XPMeter/XPLevelUp", Some(texts.xp_level_up.as_str())),
        ("SneakMeter/sneak_nif", texts.sneak.as_deref()),
    ] {
        if let Some(value) = value {
            if let Some(tile) = paths.find(ui, root, path) {
                ui.set_trait_str(tile, "string", value);
            }
        }
    }
    // The sneak word's colour goes with its string: `systemcolor` 2 (`&hudalt;`) for the
    // warnings, 1 (`&hudmain;`) for the calm words, as the original draws them [observed:
    // hud.md §9, the colours]. That the original does it through this trait is NVForever's
    // reading: the trait's value while a warning shows was not captured [hypothesis:
    // docs/handoff/observer-checks/9054-sneak-word-systemcolor.md].
    if texts.sneak.is_some() {
        if let Some(tile) = paths.find(ui, root, "SneakMeter/sneak_nif") {
            ui.set_trait(tile, "systemcolor", Value::Num(if texts.sneak_warning { 2.0 } else { 1.0 }));
        }
    }
    if let Some(info) = paths.info(ui, root) {
        for (path, value) in [
            ("justify_center_hotrect/PCShortcutLabel", texts.prompt_key.as_deref()),
            ("justify_center_hotrect", texts.prompt_verb.as_deref()),
            ("justify_center_hotrect/button_text", texts.prompt_verb.as_deref()),
        ] {
            if let Some(value) = value {
                if let Some(tile) = paths.find(ui, info, path) {
                    ui.set_trait_str(tile, "string", value);
                }
            }
        }
        // The prompt's colour goes with its strings: over something another owns the box
        // is the crime colour, `systemcolor` 2 (`&hudalt;`), else 1 (`&hudmain;`)
        // [documented: GECK wiki IsCrimeOrEnemy, "the red color of the crosshair or the
        // activation prompt"; reticle.md §6]. The hand-built prompt draws the key, the
        // verb, the name, the figures and the divider in one colour
        // (`reticle::spawn_texts`), so every tile of the box takes it [design: #9093].
        // That the original says it in this trait, rather than in a colour outside the
        // traits, is NVForever's reading [hypothesis:
        // docs/handoff/observer-checks/9093-steal-prompt-systemcolor.md]. Written only
        // while a prompt shows, so the tiles keep their last colour once it goes, as the
        // strings above keep their last value.
        // The cost, the one #9086 accepts for the sneak word: writing 1 for a prompt that
        // is no crime sets a trait a mod's own tile may have set otherwise, so a HUD mod
        // that colours these three file tiles itself (its own `systemcolor`, or
        // `&nosystemcolor;` with `red`/`green`/`blue`) loses that choice while a prompt is
        // up. The reported HUDs leave them on `&hudmain;`, where writing 1 changes nothing;
        // leaving 1 unwritten instead would strand the box red after the first Steal
        // prompt [design, #9093].
        if texts.prompt_verb.is_some() {
            let colour = if texts.target_crime { 2.0 } else { 1.0 };
            for path in ["justify_center_hotrect", "justify_center_hotrect/button_text", "justify_center_hotrect/PCShortcutLabel"] {
                if let Some(tile) = paths.find(ui, info, path) {
                    ui.set_trait(tile, "systemcolor", Value::Num(colour));
                }
            }
        }
    }
    // The need words are written when their text changes, not every frame: a script's
    // SetUIString on one lasts until the HUD's own word changes [observed: the jip-probes
    // set gaps1, "NVF one" then "NVF 2" read back in later steps, "H20" only after the
    // probe wrote it; hypothesis: written on change, the stage changes not yet probed].
    if let Some(hc) = paths.find(ui, root, "HardcoreMode") {
        for (name, word) in ["Dehydration", "Hunger", "Sleep", "Rads", "LMBs"].into_iter().zip(&texts.needs) {
            if let Some(tile) = paths.find(ui, hc, name) {
                ui.write_changed(tile, "string", Value::Str(word.clone()));
            }
        }
    }
    copies::write_under(ui, paths, root, shown, texts);
    // The rest of the prompt box is code-made (§14.6): our own copies only, the paths
    // `copies::write_prompt` fills. Coloured after `write_under`, so a copy made this
    // frame draws in the prompt's colour from its first frame [design: maintainer's
    // review of #9118].
    if texts.prompt_verb.is_some() {
        if let Some(info) = paths.info(ui, root) {
            let colour = if texts.target_crime { 2.0 } else { 1.0 };
            for path in [
                "info_seperator",
                "justify_left_text:0",
                "justify_right_text:0",
                "justify_left_text:1",
                "justify_right_text:1",
                "justify_center_text:0",
                "justify_center_text:1",
                "justify_center_text:2",
            ] {
                if let Some(tile) = paths.find_copy(ui, info, path) {
                    ui.set_trait(tile, "systemcolor", Value::Num(colour));
                }
            }
        }
    }
}

/// Measures a text: font number (0 when absent) and string to its width in interface
/// units, as [`write_text_widths`] takes it. The engine's fonts behind it, owned, so the
/// game holds no engine types [design].
pub type Measure = std::sync::Arc<dyn Fn(f64, &str) -> f64 + Send + Sync>;

/// A frame's HUD writes kept back by [`defer`]: what [`write`] and [`write_text_widths`]
/// would have made.
pub struct Pending {
    pub shown: Shown,
    pub texts: Texts,
    /// The text widths' measure, `None` when the frame would have written no widths (no
    /// game fonts) [design].
    pub widths: Option<Measure>,
}

/// Keeps this frame's writes for [`flush`] instead of making them, for a frame where
/// nothing reads the HUD's traits (no tile-drawn HUD, no mod tiles, no script has called
/// a UI function on the HUD): such a frame does no tree work [design: maintainer's review
/// of #902]. The widths are kept as their measure: they are measured from the strings
/// [`write`] puts in the tree, which are not there yet.
pub fn defer(game: &mut Game, shown: Shown, texts: Texts, widths: Option<Measure>) {
    game.ui_hud_pending = Some(Box::new(Pending { shown, texts, widths }));
}

/// Write the ordinary HUD immediately, replacing any deferred frame.
pub fn write_game(game: &mut Game, shown: Shown, texts: &Texts) {
    game.ui_hud_pending = None;
    write_with(&mut game.ui_tree, &mut game.ui_hud_paths, shown, texts);
    // A prompt takes ownership of both strings by writing them. With no
    // prompt, roll back only the strings that still belong to the preview.
    std::mem::take(&mut game.ui_hud_item_preview).restore(&mut game.ui_tree);
}

/// Makes the writes [`defer`] kept, before a UI function reads or changes the HUD, in a
/// frame's order (the strings, then the widths measured from them), so a script reads
/// this frame's values as it would had they been written [design].
pub fn flush(game: &mut Game) {
    if let Some(pending) = game.ui_hud_pending.take() {
        let Pending { shown, texts, widths } = *pending;
        write_game(game, shown, &texts);
        if let Some(measure) = widths {
            write_text_widths(&mut game.ui_tree, &*measure);
        }
    }
}

/// Prompt strings previewed onto `HUDMainMenu/Info` (or `HUDMainMenu/InfoWrap/Info`)
/// immediately before `OnCrosshairOn` fires so crosshair callbacks observe the new
/// target's name, verb, shortcut key, lock text, and (for items) value/weight on the
/// first frame; rolled back cleanly when the prompt is suppressed before `write_game`
/// runs [design: generalizes #5901].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CrosshairPromptPreview {
    pub name: String,
    pub verb: String,
    pub key: String,
    pub lock_text: String,
    /// Formatted `[weight, value]` when the target is a takeable item; `None` leaves
    /// `justify_right_text:0/1` untouched for non-items.
    pub figures: Option<[String; 2]>,
}

pub(crate) fn find_info(ui: &Ui, root: TileId) -> Option<TileId> {
    ui.find_child_path(root, "Info").or_else(|| ui.find_child_path(root, "InfoWrap/Info"))
}

/// The prompt's name tile, the code-made `Info/justify_center_text:2` (or under
/// `InfoWrap/Info`) that [`Frame::prompt`]'s name and height are written into
/// [observed: hud.md §14.2, `Info/*:7` the name]. The engine measures the name at this
/// tile's own `font` and `wrapwidth` for [`Prompt::height`] (#6229).
pub fn prompt_name_tile(ui: &Ui) -> Option<TileId> {
    let root = ui.find_tile("HUDMainMenu")?;
    copies::find_under(ui, find_info(ui, root)?, "justify_center_text:2")
}

struct ItemString {
    tile: TileId,
    retained: Option<Value>,
    published: TraitWriteSerial,
}

#[derive(Default)]
pub(crate) struct ItemPreview([Option<ItemString>; 7]);

impl ItemPreview {
    fn restore(self, ui: &mut Ui) {
        for ItemString { tile, retained, published } in self.0.into_iter().flatten() {
            // A script can explicitly write the same text we just published.
            // Honour that write too, and never restore into a rebuilt tile.
            if ui.trait_write_serial(tile, "string") == Some(published) {
                if let Some(value) = retained {
                    ui.set_trait(tile, "string", value);
                } else {
                    ui.remove_trait(tile, "string");
                }
            }
        }
    }
}

/// Apply any earlier deferred HUD snapshot before previewing the new crosshair target's
/// prompt caption strings onto `HUDMainMenu/Info` (or `InfoWrap/Info`).
pub(crate) fn publish_prompt_preview(game: &mut Game, preview: &CrosshairPromptPreview) {
    flush(game);
    let ui = &mut game.ui_tree;
    std::mem::take(&mut game.ui_hud_item_preview).restore(ui);
    let Some(root) = ui.find_tile("HUDMainMenu") else { return };
    let Some(info) = find_info(ui, root) else { return };

    let tiles = [
        copies::find_under(ui, info, "justify_right_text:0"),
        copies::find_under(ui, info, "justify_right_text:1"),
        copies::find_under(ui, info, "justify_center_text:2"),
        copies::find_under(ui, info, "justify_center_text:1"),
        ui.find_child_path(info, "justify_center_hotrect"),
        ui.find_child_path(info, "justify_center_hotrect/button_text"),
        ui.find_child_path(info, "justify_center_hotrect/PCShortcutLabel"),
    ];
    let mut preview_one = |tile: Option<TileId>, text: Option<&str>| -> Option<ItemString> {
        let tile = tile?;
        let text = text?;
        let retained = ui.tile(tile).get("string").cloned();
        ui.set_trait_str(tile, "string", text);
        let published = ui.trait_write_serial(tile, "string")?;
        Some(ItemString { tile, retained, published })
    };

    let (weight, value) = match preview.figures.as_ref() {
        Some([w, v]) => (Some(w.as_str()), Some(v.as_str())),
        None => (None, None),
    };
    let name = (!preview.name.is_empty()).then_some(preview.name.as_str());
    let lock_text = (!preview.lock_text.is_empty()).then_some(preview.lock_text.as_str());
    let verb = (!preview.verb.is_empty()).then_some(preview.verb.as_str());
    let key = (!preview.key.is_empty()).then_some(preview.key.as_str());

    game.ui_hud_item_preview = ItemPreview([
        preview_one(tiles[0], value),
        preview_one(tiles[1], weight),
        preview_one(tiles[2], name),
        preview_one(tiles[3], lock_text),
        preview_one(tiles[4], verb),
        preview_one(tiles[5], verb),
        preview_one(tiles[6], key),
    ]);
}

/// The HUD's file text tiles whose `width` the original's code sets to the drawn text's
/// width [observed: hud.md §14.1: `sneak_nif` 106 with "[HIDDEN]", then 136; the prompt's
/// `button_text` 156 wide with the file's "Button Text" and 54 with "Talk" (its hotrect,
/// whose width the file works out from this child's, 176 and 74); `radiation_text_value`
/// 50 wide, then 49 ("+0", "+9", §14.2)].
pub const MEASURED_TEXTS: [&str; 3] = ["SneakMeter/sneak_nif", "Info/justify_center_hotrect/button_text", "RadiationMeter/radiation_text_value"];

/// [design] File texts with captured measurements plus the code-made prompt/enemy
/// texts and XP readouts (hud.md §14.8). Only engine-owned copies are added here.
pub fn measured_texts(ui: &Ui) -> Vec<fnv_ui::TileId> {
    let Some(hud) = ui.find_tile("HUDMainMenu") else { return Vec::new() };
    let mut tiles: Vec<_> = MEASURED_TEXTS.iter().filter_map(|p| ui.find_child_path(hud, p)).collect();
    for piece in ["Info", "EnemyHealth", "XPMeter"] {
        if let Some(root) = ui.find_child_path(hud, piece) {
            tiles.extend(ui.tile(root).children.iter().copied().filter(|id| {
                let tile = ui.tile(*id);
                tile.kind == "text" && (piece == "XPMeter" || tile.get("_NVFHudTemplate").is_some())
            }));
        }
    }
    tiles
}

/// Keeps a width-measured tile in the candidate list. The renderer uses the
/// trait's write serial to decide whether it still owns the width.
pub const MEASURED_MARK: &str = "_NVFMeasured";

/// The HUD's text tiles that mods add and that read their own size: every `text` under
/// HUDMainMenu not in [`measured_texts`] whose file gives no `width` of its own (or whose
/// width the engine wrote before, [`MEASURED_MARK`]), plus injected and template
/// text candidates for height. The renderer checks their current parent clipping
/// and trait ownership. The original measures every text
/// tile [hypothesis, menu-xml.md §3.1.2]; the vanilla pieces keep their own path (#4493).
pub fn unmeasured_texts(ui: &Ui) -> Vec<fnv_ui::TileId> {
    let Some(root) = ui.find_tile("HUDMainMenu") else { return Vec::new() };
    let known = measured_texts(ui);
    let mut out = Vec::new();
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        let tile = ui.tile(id);
        stack.extend(tile.children.iter().copied());
        if tile.kind != "text" || known.contains(&id) {
            continue;
        }
        if tile.get("width").is_none() || tile.get(MEASURED_MARK).is_some()
            || matches!(tile.origin, fnv_ui::Origin::Injected | fnv_ui::Origin::Template)
        {
            out.push(id);
        }
    }
    out
}

/// [design] Write measured text widths after [`write`], before scripts. `measure`
/// takes font number (0 when absent) and string, returning interface units. A missing
/// string keeps its old width [observed: hud.md §14.1, before the first sneak].
pub fn write_text_widths(ui: &mut Ui, measure: &dyn Fn(f64, &str) -> f64) {
    for tile in measured_texts(ui) {
        let t = ui.tile(tile);
        let Some(string) = t.get("string").map(Value::text) else { continue };
        let font = t.get("font").map_or(0.0, Value::num);
        ui.set_trait(tile, "width", Value::Num(measure(font, &string)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fnv_ui::MemSource;

    /// Some of the HUD's own tiles and templates, and one a mod could add later.
    const HUD: &str = r#"<menu name="HUDMainMenu">
        <template name="template_justify_center_text"><text name="justify_center_text"><string></string></text></template>
        <template name="late"><rect name="CNDArrows"/></template>
        <rect name="HitPoints"/>
        <rect name="SneakMeter"><text name="sneak_nif"><string></string></text></rect>
        <rect name="Info"><rect name="justify_center_hotrect"><text name="button_text"><string></string></text></rect></rect>
        <rect name="HardcoreMode"><text name="Dehydration"><string></string></text></rect>
        <rect name="Subtitles"/>
    </menu>"#;

    fn texts(prompt: Option<&str>) -> Texts {
        Texts {
            radiation_word: "RAD/SEC".into(),
            radiation_value: "+0".into(),
            xp_label: "XP".into(),
            xp_level_up: "LEVEL UP".into(),
            needs: ["H20", "FOD", "SLP", "RAD", "LMB"].map(String::from),
            sneak: Some("[HIDDEN]".into()),
            sneak_warning: false,
            prompt_key: prompt.map(|_| "E)".into()),
            prompt_verb: prompt.map(String::from),
            target_crime: false,
            frame: Frame {
                prompt: prompt.map(|name| Prompt {
                    name: name.into(),
                    weight: "1".into(),
                    value: "2".into(),
                    empty: false,
                    locked: false,
                    lock_text: String::new(),
                    item: true,
                    height: 42.0,
                }),
                ..Default::default()
            },
        }
    }

    /// Every trait under the HUD menu with its value.
    fn traits(ui: &Ui) -> Vec<String> {
        let mut stack = vec![ui.find_tile("HUDMainMenu").unwrap()];
        let mut out = Vec::new();
        while let Some(id) = stack.pop() {
            let tile = ui.tile(id);
            out.extend(tile.traits.iter().map(|t| format!("{} {} {:?}", ui.path_of(id), t.name, t.value)));
            stack.extend(tile.children.iter().copied());
        }
        out
    }

    /// The tiles found in the frames before take the same writes as tiles looked for in each
    /// frame, a prompt coming and going, a tile unloaded and one made between two frames; and a
    /// path is walked again only after such a change.
    #[test]
    fn a_path_is_walked_again_only_when_the_huds_tiles_changed() {
        let files = MemSource::default().with("hud.xml", HUD);
        let tree = || {
            let mut ui = Ui::new();
            ui.load_menu(&files, "hud.xml").unwrap();
            build(&mut ui);
            crate::ui_loading::ScreenView { width: 1706.0, height: 960.0, converter: 1.0 }.write(&mut ui);
            ui
        };
        let (mut kept, mut anew) = (tree(), tree());
        let mut paths = Paths::default();
        let shown = Shown { root: true, corners: true, sneak: true, info: true, ..Default::default() };
        // One frame of both; how many paths the first walked.
        let mut frame = |kept: &mut Ui, anew: &mut Ui, prompt: Option<&str>| {
            let before = paths.walked;
            write_with(kept, &mut paths, shown, &texts(prompt));
            write(anew, shown, &texts(prompt));
            assert_eq!(traits(kept), traits(anew));
            paths.walked - before
        };
        assert!(frame(&mut kept, &mut anew, None) > 30, "the first frame looks for all");
        assert_eq!(frame(&mut kept, &mut anew, None), 0);
        assert!(frame(&mut kept, &mut anew, Some("Take")) > 0, "a prompt has tiles of its own");
        assert_eq!(frame(&mut kept, &mut anew, Some("Open")), 0);
        assert_eq!(frame(&mut kept, &mut anew, None), 0);
        kept = tree();
        anew = tree();
        assert!(frame(&mut kept, &mut anew, None) > 30, "new tree with the same tile numbers");
        // A script unloads one of the tiles and makes another.
        for ui in [&mut kept, &mut anew] {
            let sneak = ui.find_tile("HUDMainMenu/SneakMeter/sneak_nif").unwrap();
            ui.unload_tile(sneak);
            assert!(ui.find_tile("HUDMainMenu/CNDArrows").is_none());
            ui.add_code_tile_from_template(&files, "HUDMainMenu", "late", Some("CNDArrows")).unwrap();
        }
        assert!(frame(&mut kept, &mut anew, None) > 30, "the tiles changed: all looked for anew");
        assert_eq!(kept.get_float("HUDMainMenu/CNDArrows/height"), Some(20.0));
        assert_eq!(frame(&mut kept, &mut anew, None), 0);
    }
}
