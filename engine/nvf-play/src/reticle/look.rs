//! The crosshair's customisation (#6663, owner 2026-12-07: "better crosshair customization
//! in general", then the options of a dynamic crosshair mod's menu the owner showed, built
//! here in NVForever's own words): what the crosshair shows in each situation (hip, down
//! the sights, through a scope, without a gun, first or third person), what the drawn
//! crosshair is made of, how the spread moves it, the settings rows that pick all this and
//! the preview the settings page shows beside a crosshair row's note
//! (docs/spec-notes/reticle.md §8).
//!
//! The drawn styles (Cross, Dot, Cross and dot) are solid shapes the engine draws itself; no
//! picture of the game's is read for them [design: owner 2026-12-07, #5369]. Arrows is the
//! original's `glow_crosshair.dds` (§2), which only the colour row changes.

use super::{CrosshairStyle, DynamicCrosshair};
use crate::interface::{tint, u};
use bevy::prelude::*;

/// A piece of the drawn crosshair: one of the cross's four bars, pointing in from its
/// direction, the dot in the middle, or one of the circle's four arcs, on its side.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Piece {
    Bar(Vec2),
    Dot,
    Arc(Vec2),
}

const SIDES: [Vec2; 4] = [Vec2::new(0.0, -1.0), Vec2::new(0.0, 1.0), Vec2::new(-1.0, 0.0), Vec2::new(1.0, 0.0)];

/// Every piece: the bars top, bottom, left and right, the dot, the arcs.
pub const PIECES: [Piece; 9] = [
    Piece::Bar(SIDES[0]),
    Piece::Bar(SIDES[1]),
    Piece::Bar(SIDES[2]),
    Piece::Bar(SIDES[3]),
    Piece::Dot,
    Piece::Arc(SIDES[0]),
    Piece::Arc(SIDES[1]),
    Piece::Arc(SIDES[2]),
    Piece::Arc(SIDES[3]),
];

/// The circle's radius at rest by Size, to the middle of its line [design], and the half
/// of each arc's angle: four arcs of 60° with gaps of 30° on the diagonals [design: the
/// owner's screenshot of a split-circle crosshair, 2026-12-07].
const CIRCLE_RADIUS: [f32; 3] = [7.0, 11.0, 16.0];
const ARC_HALF: f32 = std::f32::consts::FRAC_PI_6;

// --- The rows' choices (each row keeps its choice by name) -----------------------------
//
// Lengths are in the interface's units (960 to the view's height) [design].

/// Size: a bar's length and the Dot style's dot across.
pub const SIZES: [&str; 3] = ["Small", "Medium", "Large"];
const BAR_LONG: [f32; 3] = [8.0, 14.0, 20.0];
const DOT_SIDE: [f32; 3] = [2.0, 3.0, 5.0];
/// The aiming and scope rows' "Big dot" across.
const BIG_DOT: f32 = 8.0;
/// Thickness: a bar's width and the Cross and dot style's dot across [Medium is the 2 units
/// of #5369].
pub const THICKNESSES: [&str; 3] = ["Thin", "Medium", "Thick"];
const BAR_WIDE: [f32; 3] = [1.0, 2.0, 3.0];
/// Gap: how near the middle the bars' inner ends stand at rest [Normal is the 4 units of
/// the owner's 2026-10-27 cross].
pub const GAPS: [&str; 3] = ["Tight", "Normal", "Wide"];
const GAP: [f32; 3] = [2.0, 4.0, 8.0];
/// Colour: the HUD's own colour (the HUD colour row), or one of these. No red: red is the
/// crosshair over a hostile.
pub const COLOURS: [(&str, Option<[u8; 3]>); 6] =
    [("HUD colour", None), ("White", Some([240, 240, 240])), ("Green", Some([60, 255, 90])), ("Cyan", Some([40, 230, 255])), ("Yellow", Some([255, 235, 40])), ("Pink", Some([255, 110, 200]))];
const COLOUR_NAMES: [&str; 6] = [COLOURS[0].0, COLOURS[1].0, COLOURS[2].0, COLOURS[3].0, COLOURS[4].0, COLOURS[5].0];
/// Opacity, with Own opacity on: the crosshair's own, apart from the HUD's.
pub const OPACITIES: [&str; 6] = ["25%", "40%", "55%", "70%", "85%", "100%"];
const OPACITY: [f32; 6] = [0.25, 0.4, 0.55, 0.7, 0.85, 1.0];
/// The outline's width and colour.
const OUTLINE_WIDE: f32 = 1.0;
const OUTLINE: Color = Color::srgba(0.0, 0.0, 0.0, 0.85);
/// Spread shows as: the pieces moving apart, the pieces growing, or both.
pub const SPREAD_SHOWS: [&str; 3] = ["Gap", "Size", "Gap and size"];
/// In first person / In third person, with a gun drawn at the hip: the style parting with
/// the spread, the style standing still, the original's arrows standing still, nothing.
pub const VIEW_MODES: [&str; 4] = ["Dynamic", "Fixed", "Arrows", "Hidden"];
/// Down the sights in first person [Hidden is the owner's 2026-10-20 true iron sights].
pub const AIM_FIRST: [&str; 4] = ["Hidden", "Same as hip", "Dot", "Big dot"];
/// Aiming in third person [Same as hip is the crosshair as before #6663].
pub const AIM_THIRD: [&str; 4] = ["Same as hip", "Dot", "Big dot", "Hidden"];
/// Through a scope [Nothing: the scope's own reticle, docs/spec-notes/weapon-scopes.md §2].
pub const SCOPED: [&str; 3] = ["Nothing", "Dot", "Big dot"];
/// Without a gun drawn (holstered, melee, unarmed): the original's arrows, the chosen style
/// standing still, a dot, nothing.
pub const NO_GUN: [&str; 4] = ["Arrows", "Style", "Dot", "Hidden"];
/// Shotguns: the pellets' cone, or the aim's alone (`fnv_combat::spread::aim_cone_deg`).
pub const SHOTGUNS: [&str; 2] = ["Pellets", "Aim"];
/// Shotgun style: the style for a weapon of several projectiles a shot, or the same as the
/// others' (Crosshair style). In [`CrosshairStyle::ALL`]'s names after Same.
pub const SHOTGUN_STYLES: [&str; 6] = ["Same", "Cross", "Dot", "Cross and dot", "Circle", "Arrows"];
/// Widest spread: how far from the middle the spread can take the pieces [Wide is the
/// 240 units of §6].
pub const SPREAD_LIMITS: [&str; 4] = ["Narrow", "Medium", "Wide", "Unlimited"];
const SPREAD_LIMIT: [f32; 4] = [80.0, 160.0, 240.0, 480.0];
/// Spread speed: the share of the way the spread moves each 60th of a second [Normal is
/// hud_main_menu.xml's `_SpreadChangeSpeed`, 0.125, §6].
pub const SPREAD_SPEEDS: [&str; 4] = ["Slow", "Normal", "Fast", "Instant"];
const SPREAD_SPEED: [f32; 4] = [0.06, 0.125, 0.3, 1.0];
/// Spread scale: the spread on the screen times this, before the limit [100% is §6's
/// cone where it meets the screen].
pub const SPREAD_SCALES: [&str; 7] = ["50%", "75%", "100%", "150%", "200%", "250%", "300%"];
const SPREAD_SCALE: [f32; 7] = [0.5, 0.75, 1.0, 1.5, 2.0, 2.5, 3.0];

/// The crosshair's look apart from its style ([`CrosshairStyle`]): each row's choice by its
/// place in the row's list.
#[derive(Resource, Clone, Copy, Debug, PartialEq, Eq)]
pub struct CrosshairLook {
    pub size: usize,
    pub thickness: usize,
    pub gap: usize,
    pub colour: usize,
    pub outline: bool,
    /// The crosshair's own opacity ([`CrosshairLook::opacity`]) in place of the HUD's.
    pub own_opacity: bool,
    pub opacity: usize,
    pub spread_shows: usize,
    pub first_person: usize,
    pub third_person: usize,
    pub aim_first: usize,
    pub aim_third: usize,
    /// The first-person aiming row also for a gun without sights to line up (no sighting
    /// node: the laser rifle, the minigun), whose aim keeps the hip crosshair otherwise.
    pub aim_no_sights: bool,
    pub scoped: usize,
    pub no_gun: usize,
    pub shotgun: usize,
    pub shotgun_style: usize,
    pub spread_limit: usize,
    pub spread_speed: usize,
    pub spread_scale: usize,
}

impl Default for CrosshairLook {
    fn default() -> Self {
        CrosshairLook {
            size: 1,
            thickness: 1,
            gap: 1,
            colour: 0,
            outline: false,
            own_opacity: false,
            opacity: 5,
            spread_shows: 0,
            first_person: 0,
            third_person: 0,
            aim_first: 0,
            aim_third: 0,
            aim_no_sights: false,
            scoped: 0,
            no_gun: 0,
            shotgun: 0,
            shotgun_style: 0,
            spread_limit: 2,
            spread_speed: 1,
            spread_scale: 2,
        }
    }
}

fn pick<T: Copy>(table: &[T], i: usize) -> T {
    table[i.min(table.len() - 1)]
}

impl CrosshairLook {
    pub fn bar_long(&self) -> f32 {
        pick(&BAR_LONG, self.size)
    }

    pub fn bar_wide(&self) -> f32 {
        pick(&BAR_WIDE, self.thickness)
    }

    /// The bars' inner ends stand at least this far from the middle.
    pub fn rest(&self) -> f32 {
        pick(&GAP, self.gap)
    }

    /// The Dot style's dot across.
    pub fn dot_side(&self) -> f32 {
        pick(&DOT_SIDE, self.size)
    }

    /// The circle's radius at rest.
    pub fn circle_radius(&self) -> f32 {
        pick(&CIRCLE_RADIUS, self.size)
    }

    /// The crosshair's colour when nothing hostile is under it.
    pub fn colour(&self) -> Color {
        match COLOURS.get(self.colour).and_then(|c| c.1) {
            Some(rgb) => tint(rgb, 255.0),
            None => crate::interface::amber(255.0),
        }
    }

    /// The crosshair's opacity: its own with Own opacity on, else the HUD's.
    pub fn alpha(&self) -> f32 {
        if self.own_opacity { pick(&OPACITY, self.opacity) } else { hud_opacity() }
    }

    /// `c` at the crosshair's opacity.
    pub fn faded(&self, c: Color) -> Color {
        c.with_alpha(c.alpha() * self.alpha())
    }

    pub fn outline(&self) -> Outline {
        Outline::new(u(if self.outline { OUTLINE_WIDE } else { 0.0 }), Val::ZERO, if self.outline { self.faded(OUTLINE) } else { Color::NONE })
    }

    /// How far the spread takes the pieces at most.
    pub fn spread_limit(&self) -> f32 {
        pick(&SPREAD_LIMIT, self.spread_limit)
    }

    /// The share of the way the spread moves each 60th of a second.
    pub fn spread_speed(&self) -> f32 {
        pick(&SPREAD_SPEED, self.spread_speed)
    }

    pub fn spread_scale(&self) -> f32 {
        pick(&SPREAD_SCALE, self.spread_scale)
    }

    /// The spread on the screen for `raw` units where the cone meets it: scaled, then held
    /// to the limit.
    pub fn spread_on_screen(&self, raw: f32) -> f32 {
        (raw * self.spread_scale()).clamp(0.0, self.spread_limit())
    }

    /// Whether the crosshair shows a shotgun's aim alone.
    pub fn shotgun_aim(&self) -> bool {
        self.shotgun == 1
    }
}

/// The HUD's opacity, which the crosshair follows with Own opacity off. NVForever has no
/// HUD opacity setting yet (docs/spec-notes/hud.md §7 lists the original's as not done), so
/// the HUD is drawn whole; when one comes, the crosshair follows it from here.
pub fn hud_opacity() -> f32 {
    1.0
}

// --- What shows when ---------------------------------------------------------------

/// What the plain crosshair is now.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Shown {
    /// No plain crosshair (the filled one still shows over something to use).
    Hidden,
    /// The original's arrows, parting with the spread or not.
    Arrows { spread: bool },
    /// The drawn pieces: the bars or not, a dot of this side or not, the circle or not.
    Drawn { bars: bool, dot: Option<f32>, ring: bool, spread: bool },
}

impl Shown {
    fn of_style(style: CrosshairStyle, look: &CrosshairLook, spread: bool) -> Shown {
        match style {
            CrosshairStyle::Arrows => Shown::Arrows { spread },
            CrosshairStyle::Cross => Shown::Drawn { bars: true, dot: None, ring: false, spread },
            CrosshairStyle::Dot => Shown::Drawn { bars: false, dot: Some(look.dot_side()), ring: false, spread },
            CrosshairStyle::CrossAndDot => Shown::Drawn { bars: true, dot: Some(look.bar_wide()), ring: false, spread },
            CrosshairStyle::Circle => Shown::Drawn { bars: false, dot: None, ring: true, spread },
        }
    }

    fn dot(side: f32) -> Shown {
        Shown::Drawn { bars: false, dot: Some(side), ring: false, spread: false }
    }

    pub fn spreads(self) -> bool {
        matches!(self, Shown::Arrows { spread: true } | Shown::Drawn { spread: true, .. })
    }
}

/// Where the player is now, for [`shown`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Situation {
    /// A weapon with a firing cycle drawn and ready (`Combat::crosshair_cone`).
    pub gun: bool,
    /// That weapon fires several projectiles a shot (`Combat::crosshair_aim_cone`).
    pub shotgun: bool,
    pub third_person: bool,
    /// Down true iron sights (`crate::aim_zoom::TrueSights`).
    pub sights: bool,
    /// Aiming (Block held with a gun: `crate::aim_zoom::AimZoom::aimed`).
    pub aiming: bool,
    /// Through a scope.
    pub scoped: bool,
    /// The player's tweak keeps the crosshair down the iron sights (docs/design/tweaks.md).
    pub keep_down_sights: bool,
}

/// What the crosshair shows in `s`, with Dynamic crosshair `dynamic`, the style and the
/// look (docs/spec-notes/reticle.md §8). With Dynamic crosshair off, the original's arrows
/// standing still, except where the sights or a scope hide them as before.
pub fn shown(dynamic: bool, style: CrosshairStyle, look: &CrosshairLook, s: Situation) -> Shown {
    let style = match look.shotgun_style {
        n if s.shotgun && n > 0 => CrosshairStyle::by_name(pick(&SHOTGUN_STYLES, n)).unwrap_or(style),
        _ => style,
    };
    if s.scoped {
        return match look.scoped.min(2) {
            1 if dynamic => Shown::dot(look.dot_side().max(DOT_SIDE[1])),
            2 if dynamic => Shown::dot(BIG_DOT),
            _ => Shown::Hidden,
        };
    }
    let aim_row = if s.third_person {
        (s.aiming && s.gun).then_some(match look.aim_third.min(3) {
            0 => None,
            1 => Some(Shown::dot(DOT_SIDE[1])),
            2 => Some(Shown::dot(BIG_DOT)),
            _ => Some(Shown::Hidden),
        })
    } else if s.sights || (look.aim_no_sights && s.aiming && s.gun) {
        Some(match look.aim_first.min(3) {
            _ if s.keep_down_sights => None,
            0 => Some(Shown::Hidden),
            1 => None,
            2 => Some(Shown::dot(DOT_SIDE[1])),
            _ => Some(Shown::dot(BIG_DOT)),
        })
    } else {
        None
    };
    match aim_row {
        // The sights hide it with Dynamic crosshair off too, as before #6663.
        Some(Some(Shown::Hidden)) => return Shown::Hidden,
        Some(Some(other)) if dynamic => return other,
        _ => {}
    }
    if !dynamic {
        return Shown::Arrows { spread: false };
    }
    if !s.gun {
        return match look.no_gun.min(3) {
            0 => Shown::Arrows { spread: false },
            1 => Shown::of_style(style, look, false),
            2 => Shown::dot(look.dot_side()),
            _ => Shown::Hidden,
        };
    }
    match (if s.third_person { look.third_person } else { look.first_person }).min(3) {
        0 => Shown::of_style(style, look, true),
        1 => Shown::of_style(style, look, false),
        2 => Shown::Arrows { spread: false },
        _ => Shown::Hidden,
    }
}

/// The log's words for what shows. The lines of §7 stay as they were for the cross at the
/// hip with a gun.
pub fn words(shown: Shown, style: CrosshairStyle, gun: bool) -> String {
    match shown {
        Shown::Hidden => "no crosshair".to_string(),
        Shown::Arrows { .. } => "arrows".to_string(),
        Shown::Drawn { ring: true, spread, .. } => {
            let what = if gun { "gun circle (four arcs)" } else { "circle" };
            if spread { what.to_string() } else { format!("{what}, fixed") }
        }
        Shown::Drawn { bars, dot, spread, .. } => {
            let what = match (bars, dot.is_some(), gun && style != CrosshairStyle::Arrows) {
                (true, false, true) => "gun cross (four bars)",
                (true, true, true) => "gun cross and dot",
                (false, true, true) if style == CrosshairStyle::Dot && spread => "gun dot",
                (true, false, false) => "cross",
                (true, true, false) => "cross and dot",
                _ => "dot",
            };
            if spread || !bars { what.to_string() } else { format!("{what}, fixed") }
        }
    }
}

// --- The pieces' layout ------------------------------------------------------------

/// A piece's top left corner and size from the view's middle while `shown` with `spread`
/// units of spread on the screen. Spread shows as a gap: each bar's inner end `spread` from
/// the middle (never nearer than [`CrosshairLook::rest`]); as size: the bars longer by half
/// the spread and the dot wider by a quarter. Bars are centred on the cross's middle line,
/// the dot on the middle. `None` while `shown` has no such piece.
pub fn piece_rect(piece: Piece, shown: Shown, look: &CrosshairLook, spread: f32) -> Option<Rect> {
    let Shown::Drawn { bars, dot, ring, spread: moves } = shown else { return None };
    let spread = if moves { spread.max(0.0) } else { 0.0 };
    let (gap_by, grow_by) = match look.spread_shows.min(2) {
        0 => (spread, 0.0),
        1 => (0.0, spread),
        _ => (spread, spread / 2.0),
    };
    let half = look.bar_wide() / 2.0;
    let (min, size) = match piece {
        Piece::Dot => {
            let side = dot? + grow_by / 4.0;
            (Vec2::splat(-side / 2.0), Vec2::splat(side))
        }
        Piece::Arc(_) if !ring => return None,
        Piece::Arc(dir) => {
            let (x0, x1, y0, y1) = arc_box(dir, look.circle_radius() + spread, look.bar_wide());
            (Vec2::new(x0, y0), Vec2::new(x1 - x0, y1 - y0))
        }
        Piece::Bar(_) if !bars => return None,
        Piece::Bar(dir) => {
            let (long, wide) = (look.bar_long() + grow_by / 2.0, look.bar_wide());
            let gap = gap_by.max(look.rest());
            match (dir.x as i32, dir.y as i32) {
                (0, -1) => (Vec2::new(-half, -gap - long), Vec2::new(wide, long)),
                (0, _) => (Vec2::new(-half, gap), Vec2::new(wide, long)),
                (-1, _) => (Vec2::new(-gap - long, -half), Vec2::new(long, wide)),
                _ => (Vec2::new(gap, -half), Vec2::new(long, wide)),
            }
        }
    };
    Some(Rect::from_corners(min, min + size))
}

/// An arc's box: the part of the circle of radius `r` (to the line's middle, the line `wide`
/// across) on the `dir` side, from the arc's ends to its outer edge: (left, right, top,
/// bottom) from the view's middle.
fn arc_box(dir: Vec2, r: f32, wide: f32) -> (f32, f32, f32, f32) {
    let (outer, inner) = (r + wide / 2.0, (r - wide / 2.0).max(0.0));
    let (s, c) = (outer * ARC_HALF.sin(), inner * ARC_HALF.cos());
    match (dir.x as i32, dir.y as i32) {
        (0, -1) => (-s, s, -outer, -c),
        (0, _) => (-s, s, c, outer),
        (-1, _) => (-outer, -c, -s, s),
        _ => (c, outer, -s, s),
    }
}

/// The ring an arc's box clips, from the box's top left corner: the whole circle, so the
/// box shows its arc of it.
pub fn ring_rect(piece: Piece, shown: Shown, look: &CrosshairLook, spread: f32) -> Option<Rect> {
    let Piece::Arc(_) = piece else { return None };
    let clip = piece_rect(piece, shown, look, spread)?;
    let moves = matches!(shown, Shown::Drawn { spread: true, .. });
    let outer = look.circle_radius() + if moves { spread.max(0.0) } else { 0.0 } + look.bar_wide() / 2.0;
    let min = Vec2::splat(-outer) - clip.min;
    Some(Rect::from_corners(min, min + Vec2::splat(2.0 * outer)))
}

/// The ring inside an arc's box (module notes).
#[derive(Component)]
pub struct Ring;

/// The rings, apart from the pieces' own nodes.
pub type Rings<'w, 's> = Query<'w, 's, (&'static mut Node, &'static mut BorderColor, &'static mut Outline), With<Ring>>;

/// Spawns `piece`'s node (an arc's box with its ring inside), hidden; `marker` goes on it.
pub fn spawn_piece(parent: &mut ChildSpawnerCommands, piece: Piece, marker: impl Bundle) {
    let mut e = parent.spawn((marker, piece_node(piece), BackgroundColor(Color::NONE), Outline::new(Val::ZERO, Val::ZERO, Color::NONE), Visibility::Hidden, Pickable::IGNORE));
    if let Piece::Arc(_) = piece {
        e.insert(Node { overflow: Overflow::clip(), ..piece_node(piece) });
        e.with_children(|b| {
            b.spawn((Ring, Node { position_type: PositionType::Absolute, border_radius: BorderRadius::MAX, ..default() }, BorderColor::all(Color::NONE), Outline::new(Val::ZERO, Val::ZERO, Color::NONE), Pickable::IGNORE));
        });
    }
}

/// Puts `piece` where `shown` has it, in `colour` with `outline`: its node, or for an arc its
/// box and the ring in it. Whether it shows.
#[allow(clippy::too_many_arguments)]
pub fn apply(
    piece: Piece,
    shown: Shown,
    look: &CrosshairLook,
    spread: f32,
    colour: Color,
    (node, fill, edge): (&mut Mut<Node>, &mut Mut<BackgroundColor>, &mut Mut<Outline>),
    children: Option<&Children>,
    rings: &mut Rings,
) -> bool {
    let outline = look.outline();
    let Some(r) = piece_rect(piece, shown, look, spread) else { return false };
    place(node, r);
    let Some(ring) = ring_rect(piece, shown, look, spread) else {
        fill.set_if_neq(BackgroundColor(colour));
        if **edge != outline {
            **edge = outline;
        }
        return true;
    };
    fill.set_if_neq(BackgroundColor(Color::NONE));
    // The box only clips its ring: it never draws an edge of its own (a default `Outline`
    // is a white one).
    let none = Outline::new(Val::ZERO, Val::ZERO, Color::NONE);
    if **edge != none {
        **edge = none;
    }
    for child in children.iter().flat_map(|c| c.iter()) {
        if let Ok((mut n, mut b, mut o)) = rings.get_mut(child) {
            place(&mut n, ring);
            let border = UiRect::all(u(look.bar_wide()));
            if n.border != border {
                n.border = border;
            }
            b.set_if_neq(BorderColor::all(colour));
            if *o != outline {
                *o = outline;
            }
        }
    }
    true
}

/// The node's place and size for `r`, changed only where it differs.
/// Takes the `Mut` itself so an unchanged piece is not marked changed (which would
/// make the skipped UI layout pass run every frame, `SkipCleanUiLayoutPlugin`).
pub fn place(node: &mut Mut<Node>, r: Rect) {
    let want = [u(r.min.x), u(r.min.y), u(r.width()), u(r.height())];
    if [node.left, node.top, node.width, node.height] != want {
        [node.left, node.top, node.width, node.height] = want;
    }
}

/// A piece's node: the dot is round.
pub fn piece_node(piece: Piece) -> Node {
    Node {
        position_type: PositionType::Absolute,
        border_radius: if piece == Piece::Dot { BorderRadius::MAX } else { BorderRadius::ZERO },
        ..default()
    }
}

// --- The settings rows ---------------------------------------------------------------

/// The crosshair's rows, whose note the preview stands beside (`crate::pause`), in the
/// page's order (`nvf_settings_layout`'s Display > Crosshair).
pub const ROWS: [&str; 22] = [
    "dynamic-crosshair",
    "crosshair-style",
    "crosshair-size",
    "crosshair-thickness",
    "crosshair-gap",
    "crosshair-colour",
    "crosshair-own-opacity",
    "crosshair-opacity",
    "crosshair-first-person",
    "crosshair-third-person",
    "crosshair-aim-first-person",
    "crosshair-aim-third-person",
    "crosshair-scoped",
    "crosshair-no-gun",
    "crosshair-spread-shows",
    "crosshair-spread-limit",
    "crosshair-spread-speed",
    "crosshair-spread-scale",
    "crosshair-shotguns",
    "crosshair-shotgun-style",
    "crosshair-outline",
    "crosshair-aim-no-sights",
];

pub fn is_row(key: &str) -> bool {
    ROWS.contains(&key)
}

/// The preview's least height for the page to draw it, in the page's units.
pub const MIN_PREVIEW_UNITS: f32 = 60.0;

/// A list row of [`CrosshairLook`] whose field is `$field` and whose names are `$names`.
macro_rules! look_list {
    ($app:expr, $key:literal, $label:literal, $note:literal, $names:expr, $field:ident) => {{
        fn pick_name(w: &mut World, name: &str) -> bool {
            match $names.iter().position(|n| n.eq_ignore_ascii_case(name.trim())) {
                Some(i) => {
                    w.resource_mut::<CrosshairLook>().$field = i;
                    true
                }
                None => false,
            }
        }
        crate::settings::add_choice_list(
            $app,
            crate::settings::Setting { key: $key, group: crate::pause::GROUP_MENUS, label: $label, note: $note, switches: "", get: |_| false, set: |_, _| {}, slider: None },
            crate::settings::ChoiceList {
                names: |_| $names.iter().map(|n| n.to_string()).collect(),
                chosen: |w| $names[w.resource::<CrosshairLook>().$field.min($names.len() - 1)].to_string(),
                pick: pick_name,
                save: |w| $names[w.resource::<CrosshairLook>().$field.min($names.len() - 1)].to_string(),
                load: pick_name,
                ask_keep: false,
            },
        );
    }};
}

/// A switch of [`CrosshairLook`] whose field is `$field`.
macro_rules! look_switch {
    ($app:expr, $key:literal, $label:literal, $note:literal, $field:ident) => {
        crate::settings::add_setting(
            $app,
            crate::settings::Setting {
                key: $key,
                group: crate::pause::GROUP_MENUS,
                label: $label,
                note: $note,
                switches: "",
                get: |w| w.resource::<CrosshairLook>().$field,
                set: |w, on| w.resource_mut::<CrosshairLook>().$field = on,
                slider: None,
            },
        )
    };
}

/// The rows after Crosshair style (`super::ReticlePlugin` registers the first two).
pub fn add_rows(app: &mut App) {
    app.init_resource::<CrosshairLook>();
    look_list!(app, "crosshair-size", "Size", "How long the cross's bars are, and how big the Dot style's dot is.", SIZES, size);
    look_list!(app, "crosshair-thickness", "Thickness", "How wide the cross's bars are; also the size of the Cross and dot style's dot.", THICKNESSES, thickness);
    look_list!(app, "crosshair-gap", "Gap", "How far from the middle the cross's bars stand when your shots spread least.", GAPS, gap);
    look_list!(app, "crosshair-colour", "Colour", "The crosshair's colour; HUD colour follows the HUD. It still turns red over an enemy.", COLOUR_NAMES, colour);
    look_switch!(app, "crosshair-own-opacity", "Own opacity", "On: the crosshair takes the Opacity row below. Off: it follows the HUD's opacity, as the rest of the HUD does.", own_opacity);
    look_list!(app, "crosshair-opacity", "Opacity", "How solid the crosshair is drawn, with Own opacity on.", OPACITIES, opacity);
    look_list!(app, "crosshair-first-person", "In first person", "With a gun drawn in first person. Dynamic: the style opens with your spread. Fixed: it stays still. Arrows: the original's. Hidden: none.", VIEW_MODES, first_person);
    look_list!(app, "crosshair-third-person", "In third person", "With a gun drawn in third person. Dynamic: the style opens with your spread. Fixed: it stays still. Arrows: the original's. Hidden: none.", VIEW_MODES, third_person);
    look_list!(app, "crosshair-aim-first-person", "Down the sights", "What shows while you aim down a gun's sights in first person. Hidden: the sights are the aim. Same as hip: the crosshair stays.", AIM_FIRST, aim_first);
    look_list!(app, "crosshair-aim-third-person", "Aiming in third person", "What shows while you aim a gun in third person. Same as hip: the crosshair as it is at the hip.", AIM_THIRD, aim_third);
    look_list!(app, "crosshair-scoped", "Through a scope", "Nothing: only the scope's own reticle. Dot or Big dot: a dot over it as well.", SCOPED, scoped);
    look_list!(app, "crosshair-no-gun", "Without a gun", "Holstered, unarmed or with a melee weapon. Arrows: the original's. Style: the chosen style, standing still. Dot. Hidden: none.", NO_GUN, no_gun);
    look_list!(app, "crosshair-spread-shows", "Spread shows as", "Gap: the bars move apart as your shots spread. Size: the bars and the dot grow instead. Gap and size: both.", SPREAD_SHOWS, spread_shows);
    look_list!(app, "crosshair-spread-limit", "Widest spread", "How far from the middle the spread can take the crosshair.", SPREAD_LIMITS, spread_limit);
    look_list!(app, "crosshair-spread-speed", "Spread speed", "How quickly the crosshair follows your spread as it widens and narrows. Normal is the original HUD's pace.", SPREAD_SPEEDS, spread_speed);
    look_list!(app, "crosshair-spread-scale", "Spread scale", "How far the crosshair opens for a given spread. 100%: where your shots can land on the screen.", SPREAD_SCALES, spread_scale);
    look_list!(app, "crosshair-shotguns", "Shotguns", "Pellets: a shotgun's crosshair opens to the pellets' spread. Aim: only to your own aim's, the middle of the shot.", SHOTGUNS, shotgun);
    look_list!(app, "crosshair-shotgun-style", "Shotgun style", "The crosshair's style with a shotgun drawn; Same: Crosshair style's. Circle: four arcs that open with the spread.", SHOTGUN_STYLES, shotgun_style);
    look_switch!(app, "crosshair-outline", "Outline", "On: a thin dark edge round the drawn crosshair, to see it against bright ground.", outline);
    look_switch!(app, "crosshair-aim-no-sights", "Guns without sights too", "On: Down the sights also applies to guns with no sights to line up (laser rifle, minigun). Off: their crosshair stays.", aim_no_sights);
}

// --- The preview ---------------------------------------------------------------------

/// The settings page's crosshair preview (`crate::pause`).
#[derive(Component)]
pub struct Preview;

/// One piece in the preview.
#[derive(Component)]
pub struct PreviewPiece(Piece);

/// One of the preview's two arrow halves (`side` −1 left, 1 right).
#[derive(Component)]
pub struct PreviewArrow(f32);

/// The plain crosshair's picture, for the preview's Arrows (`super::draw` sets it once it
/// has read the picture).
#[derive(Resource, Default, Clone)]
pub struct ArrowPicture(pub Option<crate::interface::Picture>);

/// How far the preview opens and closes before the look's scale and limit, in the
/// interface's units, and how fast [design].
const PREVIEW_SWING: f32 = 12.0;
const PREVIEW_PERIOD: f32 = 2.5;

/// The sample spread the preview shows at `t` seconds: opening and closing over
/// [`PREVIEW_PERIOD`].
pub fn preview_spread(t: f32) -> f32 {
    let phase = (t / PREVIEW_PERIOD).fract() * std::f32::consts::TAU;
    PREVIEW_SWING * (0.5 - 0.5 * phase.cos())
}

/// The preview, in the note's room the page gives it (`node`): a dark square with the
/// crosshair in its middle as it shows with a gun at the hip, at its size in play.
pub fn preview(parent: &mut ChildSpawnerCommands, node: Node) {
    let edge = crate::interface::amber(110.0);
    parent.spawn((Preview, node, BackgroundColor(Color::srgba(0.02, 0.03, 0.02, 0.92)), BorderColor::all(edge), Pickable::IGNORE)).with_children(|p| {
        let middle = Node { position_type: PositionType::Absolute, left: Val::Percent(50.0), top: Val::Percent(50.0), width: Val::Px(0.0), height: Val::Px(0.0), ..default() };
        p.spawn((middle, Pickable::IGNORE)).with_children(|m| {
            for piece in PIECES {
                spawn_piece(m, piece, PreviewPiece(piece));
            }
            // Without the game's picture, the two small squares the game draws then;
            // [`update_preview`] puts the picture in once it is read.
            for side in [-1.0, 1.0] {
                m.spawn((PreviewArrow(side), crate::interface::at(if side < 0.0 { -5.0 } else { 2.0 }, -1.5, 3.0, 3.0), BackgroundColor(Color::NONE), Visibility::Hidden, Pickable::IGNORE));
            }
        });
    });
}

/// The log's words for what the preview shows.
pub fn describe(style: CrosshairStyle, look: &CrosshairLook, dynamic: bool) -> String {
    let shown = if dynamic { style.name() } else { "Arrows (Dynamic crosshair off)" };
    format!(
        "{shown}: size {}, thickness {}, gap {}, colour {}, opacity {}, outline {}, spread {} {} {} {}",
        pick(&SIZES, look.size),
        pick(&THICKNESSES, look.thickness),
        pick(&GAPS, look.gap),
        pick(&COLOUR_NAMES, look.colour),
        if look.own_opacity { pick(&OPACITIES, look.opacity) } else { "HUD" },
        if look.outline { "on" } else { "off" },
        pick(&SPREAD_SHOWS, look.spread_shows),
        pick(&SPREAD_SCALES, look.spread_scale),
        pick(&SPREAD_LIMITS, look.spread_limit),
        pick(&SPREAD_SPEEDS, look.spread_speed),
    )
}

/// Keeps the preview's pieces to the chosen look, as with a gun at the hip in first person,
/// the spread swinging while it parts with the spread.
#[allow(clippy::type_complexity, clippy::too_many_arguments)]
pub fn update_preview(
    mut commands: Commands,
    previews: Query<(), With<Preview>>,
    (style, look, dynamic, arrow_picture): (Option<Res<CrosshairStyle>>, Option<Res<CrosshairLook>>, Option<Res<DynamicCrosshair>>, Option<Res<ArrowPicture>>),
    time: Res<Time<Real>>,
    mut pieces: Query<(&PreviewPiece, &mut Visibility, &mut Node, &mut BackgroundColor, &mut Outline, Option<&Children>), (Without<PreviewArrow>, Without<Ring>)>,
    mut arrows: Query<(Entity, &PreviewArrow, &mut Visibility, &mut Node, Option<&mut ImageNode>, Option<&mut BackgroundColor>), (Without<PreviewPiece>, Without<Ring>)>,
    mut rings: Rings,
    mut logged: Local<Option<(CrosshairStyle, CrosshairLook, bool)>>,
    mut spread: Local<f32>,
) {
    if previews.is_empty() {
        *logged = None;
        return;
    }
    let _hud = crate::interface::hud_units();
    let style = style.map_or_else(CrosshairStyle::default, |s| *s);
    let look = look.map_or_else(CrosshairLook::default, |l| *l);
    let dynamic = dynamic.is_none_or(|d| d.0);
    if *logged != Some((style, look, dynamic)) {
        info!("settings: crosshair preview {}", describe(style, &look, dynamic));
        *logged = Some((style, look, dynamic));
    }
    let shown = shown(dynamic, style, &look, Situation { gun: true, ..default() });
    // The swing at the look's scale and limit, followed at the look's speed, as in play.
    let want = if shown.spreads() { look.spread_on_screen(preview_spread(time.elapsed_secs())) } else { 0.0 };
    *spread += (want - *spread) * (look.spread_speed() * time.delta_secs() * 60.0).min(1.0);
    let colour = look.faded(look.colour());
    for (p, mut v, mut node, mut fill, mut edge, children) in &mut pieces {
        let on = apply(p.0, shown, &look, *spread, colour, (&mut node, &mut fill, &mut edge), children, &mut rings);
        v.set_if_neq(if on { Visibility::Inherited } else { Visibility::Hidden });
    }
    let picture = arrow_picture.and_then(|a| a.0.clone());
    let arrows_on = matches!(shown, Shown::Arrows { .. });
    let shift = if shown.spreads() { (*spread - super::TIP).max(0.0) } else { 0.0 };
    let half = super::RETICLE / 2.0;
    for (e, a, mut v, mut node, image, fill) in &mut arrows {
        v.set_if_neq(if arrows_on { Visibility::Inherited } else { Visibility::Hidden });
        if let (None, Some((handle, rect))) = (&image, &picture) {
            commands.entity(e).remove::<BackgroundColor>().insert((
                crate::interface::at(if a.0 < 0.0 { -half } else { 0.0 }, -half, half, super::RETICLE),
                ImageNode { rect: Some(super::half_rect(*rect, a.0)), color: colour, image_mode: NodeImageMode::Stretch, ..ImageNode::new(handle.clone()) },
            ));
            continue;
        }
        let has_picture = image.is_some();
        if let Some(mut image) = image.filter(|i| i.color != colour) {
            image.color = colour;
        }
        if let Some(mut fill) = fill {
            fill.set_if_neq(BackgroundColor(colour));
        }
        if has_picture {
            let want = u(if a.0 < 0.0 { -half - shift } else { shift });
            if node.left != want {
                node.left = want;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HIP: Situation = Situation { gun: true, shotgun: false, third_person: false, sights: false, aiming: false, scoped: false, keep_down_sights: false };
    const CROSS: Shown = Shown::Drawn { bars: true, dot: None, ring: false, spread: true };

    fn cross_rect(look: &CrosshairLook, i: usize, spread: f32) -> Rect {
        piece_rect(PIECES[i], CROSS, look, spread).unwrap()
    }

    #[test]
    fn the_bars_inner_ends_stand_the_gap_from_the_middle_on_one_line() {
        let look = CrosshairLook::default();
        let gap = 10.0;
        let [top, bottom, left, right] = [0, 1, 2, 3].map(|i| cross_rect(&look, i, gap));
        assert_eq!((top.max.y, bottom.min.y, left.max.x, right.min.x), (-gap, gap, -gap, gap));
        assert_eq!((top.center().x, bottom.center().x, left.center().y, right.center().y), (0.0, 0.0, 0.0, 0.0));
        assert_eq!((top.size(), left.size()), (Vec2::new(look.bar_wide(), look.bar_long()), Vec2::new(look.bar_long(), look.bar_wide())));
    }

    #[test]
    fn the_bars_stand_no_nearer_than_the_chosen_gap() {
        for (gap, units) in GAP.iter().enumerate() {
            let look = CrosshairLook { gap, ..default() };
            assert_eq!(cross_rect(&look, 0, 0.0).max.y, -units);
        }
    }

    #[test]
    fn spread_as_size_grows_the_bars_where_they_stand() {
        let look = CrosshairLook { spread_shows: 1, ..default() };
        let top = cross_rect(&look, 0, 20.0);
        assert_eq!((top.max.y, top.height()), (-look.rest(), look.bar_long() + 10.0));
        let both = CrosshairLook { spread_shows: 2, ..default() };
        let top = cross_rect(&both, 0, 20.0);
        assert_eq!((top.max.y, top.height()), (-20.0, both.bar_long() + 5.0));
    }

    #[test]
    fn a_fixed_crosshair_ignores_the_spread() {
        let look = CrosshairLook::default();
        let fixed = Shown::Drawn { bars: true, dot: None, ring: false, spread: false };
        assert_eq!(piece_rect(PIECES[0], fixed, &look, 50.0).unwrap().max.y, -look.rest());
    }

    #[test]
    fn each_style_shows_its_own_pieces() {
        let look = CrosshairLook::default();
        let count = |style| {
            let s = shown(true, style, &look, HIP);
            PIECES.iter().filter(|p| piece_rect(**p, s, &look, 0.0).is_some()).count()
        };
        assert_eq!([count(CrosshairStyle::Cross), count(CrosshairStyle::Dot), count(CrosshairStyle::CrossAndDot), count(CrosshairStyle::Circle), count(CrosshairStyle::Arrows)], [4, 1, 5, 4, 0]);
    }

    #[test]
    fn the_dot_is_centred_sized_by_size_alone_and_by_thickness_beside_the_bars() {
        let look = CrosshairLook { size: 2, thickness: 0, ..default() };
        let dot = piece_rect(Piece::Dot, shown(true, CrosshairStyle::Dot, &look, HIP), &look, 0.0).unwrap();
        assert_eq!((dot.center(), dot.width(), dot.height()), (Vec2::ZERO, DOT_SIDE[2], DOT_SIDE[2]));
        let dot = piece_rect(Piece::Dot, shown(true, CrosshairStyle::CrossAndDot, &look, HIP), &look, 0.0).unwrap();
        assert_eq!((dot.center(), dot.width()), (Vec2::ZERO, BAR_WIDE[0]));
    }

    #[test]
    fn the_defaults_keep_the_crosshair_as_it_was() {
        let look = CrosshairLook::default();
        assert_eq!((look.bar_long(), look.bar_wide(), look.rest(), look.outline), (14.0, 2.0, 4.0, false));
        assert_eq!((look.spread_limit(), look.spread_speed(), look.spread_scale()), (240.0, 0.125, 1.0));
        assert_eq!(COLOURS[look.colour].0, "HUD colour");
        let style = CrosshairStyle::default();
        // Hip with a gun: the cross parting; down true sights or a scope: nothing; third
        // person aiming: as at the hip; no gun: the arrows still; switch off: the arrows.
        assert_eq!(shown(true, style, &look, HIP), CROSS);
        assert_eq!(shown(true, style, &look, Situation { sights: true, aiming: true, ..HIP }), Shown::Hidden);
        assert_eq!(shown(true, style, &look, Situation { scoped: true, aiming: true, ..HIP }), Shown::Hidden);
        assert_eq!(shown(true, style, &look, Situation { third_person: true, aiming: true, ..HIP }), CROSS);
        assert_eq!(shown(true, style, &look, Situation { aiming: true, ..HIP }), CROSS, "a gun without sights keeps its crosshair");
        assert_eq!(shown(true, style, &look, Situation { gun: false, ..HIP }), Shown::Arrows { spread: false });
        assert_eq!(shown(false, style, &look, HIP), Shown::Arrows { spread: false });
        assert_eq!(shown(false, style, &look, Situation { sights: true, ..HIP }), Shown::Hidden);
    }

    #[test]
    fn the_situation_rows_pick_what_shows() {
        let style = CrosshairStyle::Cross;
        let look = CrosshairLook { aim_first: 2, aim_third: 3, scoped: 2, no_gun: 2, first_person: 1, third_person: 2, aim_no_sights: true, ..default() };
        assert_eq!(shown(true, style, &look, Situation { sights: true, aiming: true, ..HIP }), Shown::dot(DOT_SIDE[1]));
        assert_eq!(shown(true, style, &look, Situation { aiming: true, ..HIP }), Shown::dot(DOT_SIDE[1]), "the no-sights switch");
        assert_eq!(shown(true, style, &look, Situation { third_person: true, aiming: true, ..HIP }), Shown::Hidden);
        assert_eq!(shown(true, style, &look, Situation { scoped: true, ..HIP }), Shown::dot(BIG_DOT));
        assert_eq!(shown(true, style, &look, Situation { gun: false, ..HIP }), Shown::dot(look.dot_side()));
        assert_eq!(shown(true, style, &look, HIP), Shown::Drawn { bars: true, dot: None, ring: false, spread: false });
        assert_eq!(shown(true, style, &look, Situation { third_person: true, ..HIP }), Shown::Arrows { spread: false });
        let hidden = CrosshairLook { first_person: 3, ..default() };
        assert_eq!(shown(true, style, &hidden, HIP), Shown::Hidden);
        // The tweak keeps the hip crosshair down the sights whatever the row.
        assert_eq!(shown(true, style, &look, Situation { sights: true, keep_down_sights: true, ..HIP }), Shown::Drawn { bars: true, dot: None, ring: false, spread: false });
    }

    #[test]
    fn the_circles_arcs_stand_on_the_radius_with_gaps_on_the_diagonals() {
        let look = CrosshairLook::default();
        let circle = Shown::Drawn { bars: false, dot: None, ring: true, spread: true };
        let spread = 9.0;
        let r = look.circle_radius() + spread;
        let outer = r + look.bar_wide() / 2.0;
        let top = piece_rect(Piece::Arc(SIDES[0]), circle, &look, spread).unwrap();
        let right = piece_rect(Piece::Arc(SIDES[3]), circle, &look, spread).unwrap();
        assert!((top.min.y + outer).abs() < 1e-4 && (right.max.x - outer).abs() < 1e-4);
        // Each arc's box is centred on its side and spans 60°: its ends stand short of the
        // diagonals (where x == y).
        assert!(top.center().x.abs() < 1e-4 && right.center().y.abs() < 1e-4);
        assert!(top.max.x < -top.max.y, "the top arc ends before the diagonal");
        // The ring it clips is the whole circle round the view's middle.
        let ring = ring_rect(Piece::Arc(SIDES[0]), circle, &look, spread).unwrap();
        assert_eq!((ring.min + top.min, ring.size()), (Vec2::splat(-outer), Vec2::splat(2.0 * outer)));
        assert!(ring_rect(Piece::Dot, circle, &look, spread).is_none());
    }

    #[test]
    fn a_shotgun_takes_its_own_style() {
        let look = CrosshairLook { shotgun_style: 4, ..default() };
        let gun = shown(true, CrosshairStyle::Cross, &look, HIP);
        let shotgun = shown(true, CrosshairStyle::Cross, &look, Situation { shotgun: true, ..HIP });
        assert_eq!(gun, CROSS);
        assert_eq!(shotgun, Shown::Drawn { bars: false, dot: None, ring: true, spread: true });
        assert_eq!(words(shotgun, CrosshairStyle::Circle, true), "gun circle (four arcs)");
        for n in &SHOTGUN_STYLES[1..] {
            assert!(CrosshairStyle::by_name(n).is_some(), "{n}");
        }
        let same = CrosshairLook::default();
        assert_eq!(shown(true, CrosshairStyle::Dot, &same, Situation { shotgun: true, ..HIP }), shown(true, CrosshairStyle::Dot, &same, HIP));
    }

    #[test]
    fn the_spread_is_scaled_then_held_to_the_limit() {
        let look = CrosshairLook { spread_scale: 6, spread_limit: 0, ..default() };
        assert_eq!(look.spread_on_screen(10.0), 30.0);
        assert_eq!(look.spread_on_screen(100.0), 80.0);
        assert_eq!(CrosshairLook::default().spread_on_screen(300.0), 240.0);
    }

    #[test]
    fn the_hip_lines_of_section_7_stay() {
        let look = CrosshairLook::default();
        assert_eq!(words(shown(true, CrosshairStyle::Cross, &look, HIP), CrosshairStyle::Cross, true), "gun cross (four bars)");
        assert_eq!(words(shown(true, CrosshairStyle::Dot, &look, HIP), CrosshairStyle::Dot, true), "gun dot");
        assert_eq!(words(shown(true, CrosshairStyle::CrossAndDot, &look, HIP), CrosshairStyle::CrossAndDot, true), "gun cross and dot");
        assert_eq!(words(Shown::Arrows { spread: true }, CrosshairStyle::Arrows, true), "arrows");
    }

    #[test]
    fn own_opacity_takes_the_row_else_the_hud() {
        let look = CrosshairLook { opacity: 0, ..default() };
        assert_eq!(look.alpha(), hud_opacity());
        let own = CrosshairLook { own_opacity: true, opacity: 0, ..default() };
        assert_eq!(own.alpha(), 0.25);
        assert!((own.faded(Color::WHITE).alpha() - 0.25).abs() < 1e-6);
    }

    #[test]
    fn no_colour_choice_is_the_hostile_red() {
        assert!(COLOURS.iter().all(|(n, _)| !n.eq_ignore_ascii_case("red")));
    }

    #[test]
    fn the_preview_swings() {
        assert_eq!(preview_spread(0.0), 0.0);
        assert!((preview_spread(PREVIEW_PERIOD / 2.0) - PREVIEW_SWING).abs() < 1e-3);
    }

    #[test]
    fn lists_have_seven_or_fewer_choices() {
        for n in [SIZES.len(), THICKNESSES.len(), GAPS.len(), COLOURS.len(), SPREAD_SHOWS.len(), VIEW_MODES.len(), AIM_FIRST.len(), AIM_THIRD.len(), SCOPED.len(), NO_GUN.len(), SHOTGUNS.len(), SHOTGUN_STYLES.len(), OPACITIES.len(), SPREAD_LIMITS.len(), SPREAD_SPEEDS.len(), SPREAD_SCALES.len()] {
            assert!((2..=7).contains(&n));
        }
    }
}
