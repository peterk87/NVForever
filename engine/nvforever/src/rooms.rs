//! Room and portal culling in interiors (docs/spec-notes/level-design.md §3.1;
//! docs/design/frame-rate-audit.md §3): with the camera in a room, only the rooms seen
//! through its portals, and through theirs, are drawn.
//!
//! The rule [documented: level-design.md §3.1, the editor's Optimization and Occlusion
//! pages]: room markers are boxes; portals join two rooms; the space outside every room
//! (the unbounded space) acts as one more room; a portal in view makes the room behind it
//! visible, seen through a narrower frustum (the portal's projection), and the step repeats
//! from there. What is done here [engineering choices, each a simplification of that rule]:
//! - **Data**: room markers are references of base `0x1F` with a box `XPRM` (half
//!   extents); portals are references of base `0x20` with an `XPRM` one unit thick and
//!   `XPOD` naming the two rooms, a null entry the unbounded space [observed:
//!   level-design.md §3.1 "Data"].
//! - **Membership**: room membership is not stored per object (level-design.md §3.1), so
//!   a placed object's mesh belongs to every room whose box, grown by [`MARGIN`], its
//!   bounds touch, and to the unbounded space when no one of those boxes holds it whole
//!   (it touches none, or reaches out of them: #4485). A mesh is drawn when
//!   one of its rooms is. Walls and floors on a room's edge belong to both sides. Only the
//!   meshes of placed objects and items are culled: actors, the player's body, dropped
//!   items, lights, particles and effects are always drawn (actors walk between rooms;
//!   the editor's pages say objects moved by Havok are drawn while they move).
//! - **Linked rooms** (`XLRM` on a room marker, with its count in `XRMR`) [documented:
//!   xEdit's record definitions name them "Linked Rooms Count" and "Linked Room";
//!   observed: Fallout 3's masters as Tale of Two Wastelands loads them have them (320 in
//!   Fallout3.esm), the New Vegas masters none; hypothesis for the rule]: two linked
//!   rooms are seen together with no portal between them, as if they were one room, so a
//!   room in view makes its linked rooms visible through the same rectangle. Links are
//!   taken both ways (the data names them both ways). Vault 101 needs them: the room
//!   just outside the G.O.A.T. classroom (0x060ABBF5) has no portal but the classroom
//!   door and is linked to the corridor (0x060ABBF6); without links the corridor was
//!   culled from there (owner report 2026-11-08).
//! - **The narrower frustum** is a screen rectangle: a portal's corners projected, their
//!   bounding rectangle cut by the rectangle the room was seen through. A portal with a
//!   corner behind the camera passes the whole rectangle on (the camera is in or near it).
//! - **Overlapping rooms**: with the camera in the boxes of several rooms (boxes that
//!   overlap, as REPCONN's basement hall 0008D54B and the catwalk 000CD148 above it do),
//!   it is in all of them: each is seen whole and the portals of each are followed
//!   [design, #6938: from the hall's box alone the catwalk's portals were never followed,
//!   and the rooms past the catwalk showed the fog colour].
//! - **No room**: with the camera in no room (outside the boxes, in a cell without rooms,
//!   or with no player camera), everything is drawn: never the void.
//! - **Occlusion planes** (§3.2, `occlusion.rs`), in interiors (outdoors only with
//!   `--occlusion-planes-outdoors`, see `occlusion.rs`): a mesh
//!   wholly in the volume a plane hides from the eye is hidden too, and a portal wholly
//!   in it is not followed. Multibounds are not used: each mesh is tested by its own
//!   bounds (which references are multibounds in New Vegas is open, §13).
//!
//! A culled mesh is moved to render layer [`CULL_LAYER`], which no camera or light sees;
//! the meshes this module hides are marked [`RoomHidden`] with the layers they had and get
//! them back when their room is in view again: none for a placed object's mesh (it has no
//! layers of its own), its place's twin layers in a seamless doors place of slot B or C
//! (`place_layers.rs`). Only the current place is culled: a staged place's meshes get no
//! rooms, and a crossing gives every hidden mesh back and reads the new place's rooms
//! [design, #5771]. `--no-room-culling` turns rooms and portals off, `--no-occlusion-planes`
//! the planes; the test aids
//! `NVF_PLAY_TEST_ROOM_CULLING_CYCLE=<seconds>` turns it off and on again every that many
//! seconds of real time (`rooms: culling off|on (test aid)`), and
//! `NVF_PLAY_TEST_OCCLUSION_CYCLE=<seconds>` the planes likewise (`occlusion: planes
//! off|on (test aid)`), to compare frame times in one run.
//!
//! What it costs [design]: which rooms are in view is worked out every frame; the meshes are
//! gone through only when that changed or a plane is in front. Between two such frames only
//! the new meshes, those that moved and those whose layers another system changed can need
//! another answer, and only they are looked at ([`cull`]'s quick pass; every
//! [`WHOLE_EVERY`] frames the others are too, and what the quick pass missed is logged as a
//! warning). `NVF_ROOM_QUICK=0`: every mesh in every frame. The lamps whose light reaches
//! nothing in view are left out of the lighting: `rooms/lamps.rs`, `NVF_ROOM_LAMPS=0`.
//! `NVF_LESS_CPU_STATS=1` logs what both save (`less cpu, rooms: …`, `less cpu, lamps: …`).
//!
//! Logged: `rooms: <cell>: <n> rooms, <p> portals` when an interior with rooms loads, and
//! `rooms: <cell>: camera in room <id>, <v> of <n> rooms in view, <h> meshes hidden` (and
//! `, camera also in room <id>[, <id>…]` when the camera is in overlapping rooms) when that
//! changes (at most a line a second), and at the exit
//! `rooms summary: …` with the frames culled and the most meshes hidden. For the planes:
//! `occlusion: <cell>: <n> planes` when an interior with planes loads, `occlusion: <n>
//! planes in the loaded cells` outdoors when that changes, `occlusion: <n> planes in
//! front, <h> of <m> meshes hidden by planes, <q> portals not followed` when that changes (at
//! most a line a second), and at the exit `occlusion summary: …`.

use crate::draw_distance::DrawClass;
use crate::occlusion::{Plane, Shadow};
use crate::place_layers::{self, PlaceLayered, PlaceRoot, PlaceSlots, Slot};
use crate::world::{bevy_to_game, Streamer, WorldData};
use bevy::camera::primitives::Aabb;
use bevy::camera::visibility::RenderLayers;
use bevy::ecs::query::QueryData;
use bevy::light::cluster::nvf_bits::nvf_less_cpu_stats;
use bevy::prelude::*;
use fnv_world::fields::{formid_of, global, num, winner, Fields};
use fnv_world::placed::placement;
use fnv_world::transform::ref_rotation;
use nvf_play::RefVisual;
use bevy::platform::collections::{HashMap, HashSet};
use std::collections::VecDeque;
use std::time::Instant;

mod lamps;

/// The render layer culled meshes are moved to: seen by no camera or light.
pub const CULL_LAYER: usize = 29;
/// Room boxes are grown by this much for membership, game units [engineering choice: a
/// wall's thickness, so the walls and floors on a room's edge count on both sides].
pub const MARGIN: f32 = 32.0;
/// Base forms of room markers and portals [observed: level-design.md §3.1].
pub const ROOM_MARKER: u32 = 0x1F;
pub const PORTAL: u32 = 0x20;
/// Rooms followed at most per frame (a guard against a loop of portals).
const MAX_STEPS: usize = 4096;
/// Every mesh is looked at at least every this many frames (module notes) [engineering
/// choice: a net under the quick pass, which should never find anything].
const WHOLE_EVERY: u32 = 240;

/// A room box: centre, rotation (game space, `v' = M v`) and half extents.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RoomBox {
    pub id: u32,
    pub center: Vec3,
    pub rot: Mat3,
    pub half: Vec3,
}

impl RoomBox {
    /// Whether `p` (game space) is inside, the box grown by `grow`.
    pub fn contains(&self, p: Vec3, grow: f32) -> bool {
        let l = self.rot.transpose() * (p - self.center);
        l.x.abs() <= self.half.x + grow && l.y.abs() <= self.half.y + grow && l.z.abs() <= self.half.z + grow
    }

    /// Whether the box grown by `grow` touches the world box `min`–`max` (game space):
    /// the oriented box against the axis-aligned one, by their separating axes along
    /// the world's and the box's own axes [a conservative test: boxes it calls touching
    /// may not, never the other way].
    pub fn touches(&self, min: Vec3, max: Vec3, grow: f32) -> bool {
        let half = self.half + Vec3::splat(grow);
        let c2 = (min + max) / 2.0;
        let h2 = (max - min) / 2.0;
        let d = c2 - self.center;
        let axes = [self.rot.x_axis, self.rot.y_axis, self.rot.z_axis];
        // The world's axes.
        for i in 0..3 {
            let r1: f32 = (0..3).map(|k| half[k] * axes[k][i].abs()).sum();
            if d[i].abs() > r1 + h2[i] {
                return false;
            }
        }
        // The box's axes.
        for (k, a) in axes.iter().enumerate() {
            let r2 = h2.x * a.x.abs() + h2.y * a.y.abs() + h2.z * a.z.abs();
            if d.dot(*a).abs() > half[k] + r2 {
                return false;
            }
        }
        true
    }
}

/// A portal: its corners (game space) and the two rooms it joins (indices into the
/// rooms; `None` the unbounded space).
#[derive(Debug, Clone, PartialEq)]
pub struct Portal {
    pub id: u32,
    pub corners: Vec<Vec3>,
    pub rooms: [Option<usize>; 2],
}

/// A space a portal leads to: a room, or the unbounded space.
type Space = Option<usize>;

/// The rooms and portals of the interior drawn now.
#[derive(Resource, Default)]
pub struct Rooms {
    pub off: bool,
    /// `NVF_PLAY_TEST_ROOM_CULLING_CYCLE`: seconds on, then as many off.
    cycle: Option<f32>,
    cycled_off: bool,
    pub cell: Option<u32>,
    pub rooms: Vec<RoomBox>,
    pub portals: Vec<Portal>,
    /// Linked rooms (indices into `rooms`), each pair once (module notes).
    pub links: Vec<[usize; 2]>,
    /// The spaces in view this frame (`None` in it: the unbounded space); `None`: all.
    pub visible: Option<HashSet<Space>>,
    /// The first room whose box holds the camera (others may too: module notes).
    pub camera_room: Option<usize>,
    last_log: f32,
    logged: Option<(Vec<usize>, usize, usize)>,
    pub frames_culled: u64,
    pub most_hidden: usize,
    /// `--no-occlusion-planes`.
    pub planes_off: bool,
    /// `--occlusion-planes-outdoors`.
    pub planes_outdoors: bool,
    /// `NVF_PLAY_TEST_OCCLUSION_CYCLE`: seconds on, then as many off.
    planes_cycle: Option<f32>,
    planes_cycled_off: bool,
    /// The occlusion planes of the interior, or of the loaded exterior cells.
    pub planes: Vec<Plane>,
    /// Outdoors: the planes of each exterior cell read so far, and the loaded cells the
    /// planes were gathered for.
    plane_cells: HashMap<(i32, i32), Vec<Plane>>,
    plane_grid: Vec<(i32, i32)>,
    /// Meshes this module hides now (by rooms or planes).
    hidden_now: usize,
    planes_last_log: f32,
    planes_logged: Option<(usize, usize, usize)>,
    pub frames_planes: u64,
    pub most_plane_hidden: usize,
    pub most_portals_blocked: usize,
    /// `NVF_ROOM_QUICK=0`: every mesh is looked at in every frame.
    quick_off: bool,
    /// The last frame looked at the meshes with no plane in front, so its answers hold for
    /// every mesh that has not changed while `visible` stays as it is.
    settled: bool,
    /// Frames since every mesh was looked at.
    since_whole: u32,
    /// The meshes with rooms, as counted then and kept up since.
    total: usize,
    /// Meshes given their rooms by [`assign`] this frame.
    fresh: Vec<Entity>,
    /// Meshes given rooms, or others, since the lamps were looked at (`lamps.rs`).
    placed: Vec<Entity>,
    /// Another number each time the rooms are read, and each time those in view change.
    read: u32,
    sight: u32,
}

impl Rooms {
    /// Forget the rooms, portals and planes read (another interior, or a seamless door
    /// crossing).
    fn forget(&mut self) {
        self.rooms.clear();
        self.portals.clear();
        self.links.clear();
        self.planes.clear();
        self.plane_cells.clear();
        self.plane_grid.clear();
        self.visible = None;
        self.logged = None;
        self.planes_logged = None;
        self.settled = false;
        self.fresh.clear();
        self.placed.clear();
        self.read += 1;
        self.sight += 1;
    }
}

/// The spaces a mesh belongs to ([`MARGIN`]): the rooms it touches, and whether it is also
/// in the unbounded space (it touches none, or it reaches out of every room it touches).
#[derive(Component, Debug, Clone, Default)]
pub struct InRooms(pub Vec<usize>, pub bool);

impl InRooms {
    /// The spaces of a mesh with game-space bounds `min`–`max` among `rooms`. A mesh is in
    /// the unbounded space too when no one room's grown box holds it whole [design, #4485:
    /// past a doorway into the unbounded space (HELIOS One's tower, 0017B450; REPCONN's
    /// basement), corridor pieces that also reach a corner of a neighbouring room's box
    /// were that room's only, and were hidden while seen through the doorway, the fog
    /// showing where the corridor should be].
    pub fn of(rooms: &[RoomBox], min: Vec3, max: Vec3) -> InRooms {
        let touched: Vec<usize> = rooms.iter().enumerate().filter(|(_, r)| r.touches(min, max, MARGIN)).map(|(i, _)| i).collect();
        let corners = (0..8).map(|i| Vec3::new(if i & 1 == 0 { min.x } else { max.x }, if i & 2 == 0 { min.y } else { max.y }, if i & 4 == 0 { min.z } else { max.z }));
        let held = touched.iter().any(|&i| corners.clone().all(|c| rooms[i].contains(c, MARGIN)));
        InRooms(touched, !held)
    }

    /// Whether the mesh is in one of the spaces `visible` holds (`None`: the unbounded).
    pub fn seen_in(&self, visible: &HashSet<Option<usize>>) -> bool {
        (self.1 && visible.contains(&None)) || self.0.iter().any(|i| visible.contains(&Some(*i)))
    }
}

/// Reuse the flag array across frames. Most meshes need just one indexed read.
/// A mesh or link left over during a transition can name a room outside this
/// cell. Keep the original answer for those indices without growing the array.
struct SeenSpaces<'a> {
    visible: &'a HashSet<Space>,
    rooms: &'a [bool],
    unbounded: bool,
}

impl<'a> SeenSpaces<'a> {
    fn new(visible: &'a HashSet<Space>, count: usize, flags: &'a mut Vec<bool>) -> Self {
        flags.clear();
        flags.resize(count, false);
        for &index in visible.iter().flatten() {
            if let Some(flag) = flags.get_mut(index) {
                *flag = true;
            }
        }
        Self { visible, rooms: flags, unbounded: visible.contains(&None) }
    }

    fn sees(&self, mesh: &InRooms) -> bool {
        (mesh.1 && self.unbounded)
            || mesh.0.iter().any(|&index| self.rooms.get(index).copied().unwrap_or_else(|| self.visible.contains(&Some(index))))
    }
}

/// A mesh's bounds in game space (axis-aligned), kept up as it moves.
#[derive(Component, Debug, Clone, Copy)]
pub struct GameBounds(pub Vec3, pub Vec3);

/// A placed reference's mesh that is never culled (an actor's, a dropped item's).
#[derive(Component)]
pub struct Unroomed;

/// A mesh this module moved to [`CULL_LAYER`], with the layers it had (`None`: none of its
/// own), which it gets back when shown.
#[derive(Component)]
pub struct RoomHidden(pub Option<RenderLayers>);

pub struct RoomsPlugin {
    pub off: bool,
    /// `--no-occlusion-planes`.
    pub planes_off: bool,
    /// `--occlusion-planes-outdoors`: the planes of exterior cells are used too.
    pub planes_outdoors: bool,
}

impl Plugin for RoomsPlugin {
    fn build(&self, app: &mut App) {
        if self.off {
            info!("rooms: --no-room-culling: every room of an interior is drawn");
        }
        let cycle = std::env::var("NVF_PLAY_TEST_ROOM_CULLING_CYCLE").ok().and_then(|v| v.trim().parse::<f32>().ok()).filter(|s| *s > 0.0);
        if let Some(c) = cycle {
            info!("test aid NVF_PLAY_TEST_ROOM_CULLING_CYCLE: room culling off and on every {c} s");
        }
        if self.planes_off {
            info!("occlusion: --no-occlusion-planes: occlusion planes hide nothing");
        }
        let planes_cycle = std::env::var("NVF_PLAY_TEST_OCCLUSION_CYCLE").ok().and_then(|v| v.trim().parse::<f32>().ok()).filter(|s| *s > 0.0);
        if let Some(c) = planes_cycle {
            info!("test aid NVF_PLAY_TEST_OCCLUSION_CYCLE: occlusion planes off and on every {c} s");
        }
        if self.planes_outdoors && !self.planes_off {
            info!("occlusion: --occlusion-planes-outdoors: the planes of exterior cells hide meshes too");
        }
        let quick_off = std::env::var("NVF_ROOM_QUICK").is_ok_and(|v| v.trim() == "0");
        if quick_off {
            info!("rooms: NVF_ROOM_QUICK=0: every mesh is looked at in every frame");
        }
        app.add_plugins(lamps::plugin);
        app.insert_resource(Rooms { off: self.off, cycle, planes_off: self.planes_off, planes_outdoors: self.planes_outdoors, planes_cycle, quick_off, ..default() }).add_systems(Update, (swapped, load, assign, cull, lamps::leave_out).chain().after(crate::draw_distance::apply_ranges)).add_systems(Last, report.in_set(nvf_assets::ExitReportSet));
    }
}

/// A portal's corners from its centre, rotation and half extents: the box's corners on
/// its two widest axes, at the middle of the thin one.
pub fn portal_corners(center: Vec3, rot: Mat3, half: Vec3) -> Vec<Vec3> {
    let mut axes = [(half.x, rot.x_axis), (half.y, rot.y_axis), (half.z, rot.z_axis)];
    axes.sort_by(|a, b| b.0.total_cmp(&a.0));
    let (a, b) = (axes[0].1 * axes[0].0, axes[1].1 * axes[1].0);
    vec![center + a + b, center + a - b, center - a - b, center - a + b]
}

/// Read the rooms and portals of interior `cell` (module notes).
fn read(world: &WorldData, cell: u32) -> (Vec<RoomBox>, Vec<Portal>, Vec<[usize; 2]>) {
    let Some(c) = world.index.cells.get(&cell) else { return (Vec::new(), Vec::new(), Vec::new()) };
    let mut rooms = Vec::new();
    let mut raw_portals = Vec::new();
    let mut raw_links: Vec<(u32, u32)> = Vec::new();
    for &r in &c.refs {
        let Some(p) = placement(world.lo, world.schema, r) else { continue };
        let base = p.base.map(|b| b & 0x00FF_FFFF);
        if base != Some(ROOM_MARKER) && base != Some(PORTAL) {
            continue;
        }
        let Some((pi, rec)) = winner(world.lo, r) else { continue };
        let Ok(f) = Fields::new(rec, pi, world.schema) else { continue };
        let Some(bounds) = f.get(b"XPRM").and_then(|v| v.get("bounds").cloned()) else { continue };
        let Some(half) = (|| Some(Vec3::new(num(&bounds, "x")? as f32, num(&bounds, "y")? as f32, num(&bounds, "z")? as f32).abs()))() else { continue };
        let center = Vec3::from_array(p.position);
        let rot = Mat3::from_cols_array(&ref_rotation(p.rotation)).transpose();
        if base == Some(ROOM_MARKER) {
            rooms.push(RoomBox { id: r, center, rot, half });
            for link in f.subs.iter().filter(|s| &s.sig == b"XLRM").filter_map(|s| f.decode(s)) {
                if let Some(to) = formid_of(&link).and_then(|l| global(world.lo, pi, l)) {
                    raw_links.push((r, to));
                }
            }
        } else {
            let pair: Vec<Option<u32>> = f
                .get(b"XPOD")
                .and_then(|v| v.as_array().cloned())
                .map(|a| a.iter().map(|x| formid_of(x).and_then(|l| global(world.lo, pi, l))).collect())
                .unwrap_or_default();
            raw_portals.push((r, portal_corners(center, rot, half), pair));
        }
    }
    let index: HashMap<u32, usize> = rooms.iter().enumerate().map(|(i, r)| (r.id, i)).collect();
    let portals = raw_portals
        .into_iter()
        .filter_map(|(id, corners, pair)| {
            if pair.len() != 2 {
                return None;
            }
            // A null entry is the unbounded space; a room not among the cell's markers
            // cannot be followed (the portal is dropped).
            let to = |x: &Option<u32>| -> Option<Space> {
                match x {
                    None => Some(None),
                    Some(r) => index.get(r).map(|i| Some(*i)),
                }
            };
            Some(Portal { id, corners, rooms: [to(&pair[0])?, to(&pair[1])?] })
        })
        .collect();
    let links = linked_pairs(&rooms, &raw_links);
    (rooms, portals, links)
}

/// Linked rooms as pairs of room indices, each pair once whichever way the data names it;
/// a link to a room not among the cell's markers is dropped.
fn linked_pairs(rooms: &[RoomBox], links: &[(u32, u32)]) -> Vec<[usize; 2]> {
    let index: HashMap<u32, usize> = rooms.iter().enumerate().map(|(i, r)| (r.id, i)).collect();
    let mut out: Vec<[usize; 2]> = links
        .iter()
        .filter_map(|(a, b)| {
            let (a, b) = (*index.get(a)?, *index.get(b)?);
            (a != b).then_some([a.min(b), a.max(b)])
        })
        .collect();
    out.sort_unstable();
    out.dedup();
    out
}

fn load(mut rooms: ResMut<Rooms>, streamer: Option<Res<Streamer>>, world: Option<Res<WorldData>>) {
    let interior = streamer.as_ref().and_then(|s| s.interior);
    if rooms.cell != interior {
        rooms.cell = interior;
        rooms.forget();
        if let (Some(cell), Some(world)) = (interior, world.as_ref()) {
            let (r, p, l) = read(world, cell);
            if !r.is_empty() {
                info!("rooms: {cell:08X}: {} rooms, {} portals, {} linked pairs", r.len(), p.len(), l.len());
            }
            rooms.rooms = r;
            rooms.portals = p;
            rooms.links = l;
            let planes = world.index.cells.get(&cell).map(|c| crate::occlusion::read(world, c.refs.iter().copied())).unwrap_or_default();
            if !planes.is_empty() {
                info!("occlusion: {cell:08X}: {} planes", planes.len());
            }
            rooms.planes = planes;
        }
        return;
    }
    // Outdoors, with `--occlusion-planes-outdoors`: the planes of the loaded cells (and
    // of the persistent references standing in them), read once per cell.
    let (Some(s), Some(world), None, true) = (streamer, world, interior, rooms.planes_outdoors) else { return };
    let mut grid: Vec<(i32, i32)> = s.loaded.keys().copied().collect();
    grid.sort_unstable();
    if grid == rooms.plane_grid {
        return;
    }
    let rooms = &mut *rooms;
    for g in &grid {
        rooms.plane_cells.entry(*g).or_insert_with(|| {
            let refs = world.grid_cell(*g).map(|c| c.refs.as_slice()).unwrap_or_default().iter().chain(world.persistent_by_grid.get(g).into_iter().flatten());
            crate::occlusion::read(&world, refs.copied())
        });
    }
    let planes: Vec<Plane> = grid.iter().filter_map(|g| rooms.plane_cells.get(g)).flatten().cloned().collect();
    if planes.len() != rooms.planes.len() {
        let ids: Vec<String> = planes.iter().map(|p| format!("{:08X}", p.id)).collect();
        info!("occlusion: {} planes in the loaded cells{}{}", planes.len(), if ids.is_empty() { "" } else { ": " }, ids.join(", "));
    }
    rooms.planes = planes;
    rooms.plane_grid = grid;
}

/// Give new meshes of placed objects and items in the current place their rooms (a seamless
/// door's staged place is not culled; `place_layers::in_current`).
#[allow(clippy::type_complexity)]
fn assign(
    mut commands: Commands,
    mut rooms: ResMut<Rooms>,
    slots: Option<Res<PlaceSlots>>,
    (parents, roots): (Query<&ChildOf>, Query<&PlaceRoot>),
    new: Query<(Entity, &DrawClass, &GlobalTransform, &Aabb, Option<&PlaceLayered>), (With<RefVisual>, Without<InRooms>, Without<Unroomed>)>,
) {
    if rooms.rooms.is_empty() && rooms.planes.is_empty() {
        return;
    }
    let slots = slots.as_deref().copied().unwrap_or_default();
    for (e, class, gt, aabb, placed) in &new {
        if !matches!(class, DrawClass::Object | DrawClass::Item) {
            commands.entity(e).insert(Unroomed);
            continue;
        }
        if !place_layers::in_current(e, placed, &slots, &parents, &roots) {
            continue;
        }
        let (min, max) = game_bounds(gt, aabb);
        commands.entity(e).insert((InRooms::of(&rooms.rooms, min, max), GameBounds(min, max)));
        rooms.fresh.push(e);
        rooms.placed.push(e);
    }
}

/// After a seamless door crossing (`nvf_play::seamless::PlaceSwap`) the current place is
/// another. Seen here as a change of the current slot ([`PlaceSlots`]): every crossing
/// changes it (two live places never share a slot), the render side writes it in the system
/// that trades the world roots and the streamers, so nothing here runs ahead of them, and it
/// needs no play mode. The place left is culled no more: its hidden meshes get their layers
/// back and lose their rooms (the left interior's), and the new place's rooms are read
/// ([`load`]) and given ([`assign`]) anew [design, #5771].
fn swapped(
    mut commands: Commands,
    mut rooms: ResMut<Rooms>,
    slots: Option<Res<PlaceSlots>>,
    mut seen: Local<Option<Slot>>,
    hidden: Query<(Entity, &RoomHidden, Option<&PlaceLayered>)>,
    roomed: Query<Entity, With<InRooms>>,
) {
    let Some(current) = slots.map(|s| s.current) else { return };
    if seen.replace(current).is_none_or(|was| was == current) {
        return;
    }
    for (e, h, placed) in &hidden {
        unhide(&mut commands, e, h, placed);
    }
    for e in &roomed {
        commands.entity(e).try_remove::<(InRooms, GameBounds)>();
    }
    rooms.forget();
    rooms.cell = None;
    rooms.camera_room = None;
    rooms.hidden_now = 0;
}

/// Give a mesh this module hid its layers back, as its place's slot wants them now
/// (`place_layers::restored`).
fn unhide(commands: &mut Commands, e: Entity, hidden: &RoomHidden, placed: Option<&PlaceLayered>) {
    let mut c = commands.entity(e);
    match place_layers::restored(placed, hidden.0.as_ref()) {
        Some(layers) => c.try_insert(layers).try_remove::<RoomHidden>(),
        None => c.try_remove::<(RenderLayers, RoomHidden)>(),
    };
}

/// A mesh's bounds in game space (axis-aligned).
fn game_bounds(gt: &GlobalTransform, aabb: &Aabb) -> (Vec3, Vec3) {
    let c = Vec3::from(aabb.center);
    let h = Vec3::from(aabb.half_extents);
    let m = gt.affine();
    let mut min = Vec3::splat(f32::INFINITY);
    let mut max = Vec3::splat(f32::NEG_INFINITY);
    for i in 0..8 {
        let s = Vec3::new(if i & 1 == 0 { -1.0 } else { 1.0 }, if i & 2 == 0 { -1.0 } else { 1.0 }, if i & 4 == 0 { -1.0 } else { 1.0 });
        let p = bevy_to_game(m.transform_point3(c + h * s));
        min = min.min(p);
        max = max.max(p);
    }
    (min, max)
}

/// A screen rectangle in normalised device coordinates: (min x, min y, max x, max y).
type Rect2 = [f32; 4];
const FULL: Rect2 = [-1.0, -1.0, 1.0, 1.0];

fn cut(a: Rect2, b: Rect2) -> Option<Rect2> {
    let r = [a[0].max(b[0]), a[1].max(b[1]), a[2].min(b[2]), a[3].min(b[3])];
    (r[0] < r[2] && r[1] < r[3]).then_some(r)
}

fn covers(a: Rect2, b: Rect2) -> bool {
    a[0] <= b[0] && a[1] <= b[1] && a[2] >= b[2] && a[3] >= b[3]
}

fn union(a: Rect2, b: Rect2) -> Rect2 {
    [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]
}

/// The screen rectangle of a portal's corners (game space) through `clip_from_game`; the
/// whole screen when a corner is behind the camera; `None` when all are.
fn portal_rect(corners: &[Vec3], clip_from_game: &Mat4) -> Option<Rect2> {
    let mut r = [f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY];
    let mut behind = 0;
    for c in corners {
        let p = *clip_from_game * c.extend(1.0);
        if p.w <= 1e-3 {
            behind += 1;
            continue;
        }
        let (x, y) = (p.x / p.w, p.y / p.w);
        r = [r[0].min(x), r[1].min(y), r[2].max(x), r[3].max(y)];
    }
    match behind {
        0 => Some(r),
        n if n == corners.len() => None,
        _ => Some(FULL),
    }
}

/// The spaces seen from the `starts` (the spaces the camera is in, each seen whole)
/// through the portals and linked rooms (module notes); a portal wholly in one of the
/// planes' `shadows` is not followed (counted in `blocked`).
pub fn visible_spaces(portals: &[Portal], links: &[[usize; 2]], starts: &[Space], clip_from_game: &Mat4, shadows: &[Shadow], blocked: &mut usize) -> HashSet<Space> {
    let hidden: Vec<bool> = portals.iter().map(|p| shadows.iter().any(|s| s.hides_points(&p.corners))).collect();
    *blocked = hidden.iter().filter(|h| **h).count();
    let mut seen: HashMap<Space, Rect2> = starts.iter().map(|s| (*s, FULL)).collect();
    let mut queue: VecDeque<(Space, Rect2)> = seen.iter().map(|(s, r)| (*s, *r)).collect();
    let mut steps = 0;
    while let Some((space, rect)) = queue.pop_front() {
        steps += 1;
        if steps > MAX_STEPS {
            break;
        }
        // A linked room is seen through the same rectangle as this one.
        if let Some(here) = space {
            for l in links.iter().filter(|l| l.contains(&here)) {
                let other = Some(if l[0] == here { l[1] } else { l[0] });
                match seen.get_mut(&other) {
                    Some(had) if covers(*had, rect) => {}
                    Some(had) => {
                        *had = union(*had, rect);
                        queue.push_back((other, rect));
                    }
                    None => {
                        seen.insert(other, rect);
                        queue.push_back((other, rect));
                    }
                }
            }
        }
        for (p, _) in portals.iter().zip(&hidden).filter(|(_, h)| !**h) {
            let other = if p.rooms[0] == space {
                p.rooms[1]
            } else if p.rooms[1] == space {
                p.rooms[0]
            } else {
                continue;
            };
            let Some(pr) = portal_rect(&p.corners, clip_from_game) else { continue };
            let Some(through) = cut(pr, rect) else { continue };
            match seen.get_mut(&other) {
                Some(had) if covers(*had, through) => {}
                Some(had) => {
                    *had = union(*had, through);
                    queue.push_back((other, through));
                }
                None => {
                    seen.insert(other, through);
                    queue.push_back((other, through));
                }
            }
        }
    }
    seen.into_keys().collect()
}

/// What [`cull`] reads and writes of a mesh.
#[derive(QueryData)]
#[query_data(mutable)]
struct RoomMesh {
    entity: Entity,
    in_rooms: &'static mut InRooms,
    bounds: &'static mut GameBounds,
    gt: Ref<'static, GlobalTransform>,
    aabb: &'static Aabb,
    hidden: Option<&'static RoomHidden>,
    layers: Option<&'static RenderLayers>,
    placed: Option<&'static PlaceLayered>,
}

/// What a mesh is tested against this frame.
struct Sight<'a> {
    boxes: &'a [RoomBox],
    visible: Option<&'a HashSet<Space>>,
    /// The same with `NVF_ROOM_FLAGS=1`.
    flags: Option<SeenSpaces<'a>>,
    shadows: &'a [Shadow],
}

/// What was found for a mesh.
struct Found {
    /// Whether its rooms as they were are in view, and whether it is drawn now.
    was: bool,
    show: bool,
    behind_plane: bool,
    /// It was hidden or shown just now.
    acted: bool,
}

impl Sight<'_> {
    fn sees(&self, in_rooms: &InRooms) -> bool {
        match &self.flags {
            Some(s) => s.sees(in_rooms),
            None => self.visible.is_none_or(|v| in_rooms.seen_in(v)),
        }
    }

    /// Give a mesh that moved its rooms, and hide or show it; `placed` takes it when it got
    /// other rooms.
    fn look(&self, commands: &mut Commands, mesh: &mut RoomMeshItem, placed: &mut Vec<Entity>) -> Found {
        let e = mesh.entity;
        let mut was = None;
        if mesh.gt.is_changed() {
            let (min, max) = game_bounds(&mesh.gt, mesh.aabb);
            *mesh.bounds = GameBounds(min, max);
            if !self.boxes.is_empty() {
                was = Some(self.sees(&mesh.in_rooms));
                *mesh.in_rooms = InRooms::of(self.boxes, min, max);
                placed.push(e);
            }
        }
        let in_view = self.sees(&mesh.in_rooms);
        let behind_plane = in_view && self.shadows.iter().any(|s| s.hides_box(mesh.bounds.0, mesh.bounds.1));
        let show = in_view && !behind_plane;
        let acted = match (show, mesh.hidden) {
            // Only a mesh with no layers of its own (its place's twin of the world's layer aside).
            (false, None) if place_layers::plain(mesh.placed, mesh.layers) => {
                commands.entity(e).insert((RenderLayers::layer(CULL_LAYER), RoomHidden(mesh.layers.cloned())));
                true
            }
            (true, Some(h)) => {
                unhide(commands, e, h, mesh.placed);
                true
            }
            _ => false,
        };
        Found { was: was.unwrap_or(in_view), show, behind_plane, acted }
    }
}

/// What the quick pass looks for among the meshes with rooms.
#[derive(bevy::ecs::system::SystemParam)]
struct Changes<'w, 's> {
    /// All of them, for the ticks of their transforms.
    transforms: Query<'w, 's, (Entity, Ref<'static, GlobalTransform>), With<InRooms>>,
    /// Those not hidden here whose layers changed: they may be free to hide now. (A hidden one
    /// is shown for its rooms alone, whatever its layers.)
    #[allow(clippy::type_complexity)]
    layered: Query<'w, 's, Entity, (With<InRooms>, Without<RoomHidden>, Or<(Changed<RenderLayers>, Changed<PlaceLayered>)>)>,
    stripped: RemovedComponents<'w, 's, RenderLayers>,
    /// The hidden ones among the entities that are gone.
    unhidden: RemovedComponents<'w, 's, RoomHidden>,
}

impl Changes<'_, '_> {
    fn skip(&mut self) {
        self.stripped.clear();
        self.unhidden.clear();
    }
}

/// What the passes cost (`NVF_LESS_CPU_STATS=1`).
#[derive(Default)]
struct CullStats {
    since: Option<Instant>,
    /// Frames, meshes looked at and nanoseconds, of the quick and of the whole passes.
    quick: (u32, usize, u128),
    whole: (u32, usize, u128),
    missed: usize,
}

impl CullStats {
    fn frame(&mut self, start: Instant, quick: bool, looked: usize, missed: usize, total: usize) {
        let of = if quick { &mut self.quick } else { &mut self.whole };
        of.0 += 1;
        of.1 += looked;
        of.2 += start.elapsed().as_nanos();
        self.missed += missed;
        if self.since.get_or_insert(start).elapsed().as_secs_f32() < 5.0 {
            return;
        }
        let each = |v: (u32, usize, u128)| (v.1 as f64 / f64::from(v.0.max(1)), v.2 as f64 / 1000.0 / f64::from(v.0.max(1)));
        let ((quick_looked, quick_us), (_, whole_us)) = (each(self.quick), each(self.whole));
        info!(
            "less cpu, rooms: {} of {} frames quick, {quick_looked:.1} of {total} meshes looked at in {quick_us:.1} us, {whole_us:.1} us in a whole frame, {} missed",
            self.quick.0,
            self.quick.0 + self.whole.0,
            self.missed
        );
        *self = Self { since: Some(Instant::now()), ..default() };
    }
}

#[allow(clippy::too_many_arguments)]
fn cull(
    mut commands: Commands,
    time: Res<Time<Real>>,
    mut rooms: ResMut<Rooms>,
    camera: Query<(&Camera, &GlobalTransform), With<nvf_play::PlayerCamera>>,
    (mut flags, mut acted, mut stats): (Local<Vec<bool>>, Local<Vec<Entity>>, Local<CullStats>),
    mut meshes: Query<RoomMesh>,
    mut changes: Changes,
) {
    let rooms = &mut *rooms;
    if rooms.rooms.is_empty() && rooms.planes.is_empty() && rooms.hidden_now == 0 {
        rooms.settled = false;
        rooms.fresh.clear();
        changes.skip();
        return;
    }
    let started = Instant::now();
    let now = time.elapsed_secs();
    if let Some(c) = rooms.cycle {
        let off = (now / c) as u64 % 2 == 1;
        if off != rooms.cycled_off {
            rooms.cycled_off = off;
            info!("rooms: culling {} (test aid)", if off { "off" } else { "on" });
        }
    }
    if let Some(c) = rooms.planes_cycle {
        let off = (now / c) as u64 % 2 == 1;
        if off != rooms.planes_cycled_off {
            rooms.planes_cycled_off = off;
            info!("occlusion: planes {} (test aid)", if off { "off" } else { "on" });
        }
    }
    let cam = camera.iter().find(|(c, _)| c.is_active);
    let eye = cam.map(|(_, gt)| bevy_to_game(gt.translation()));
    // The volumes the planes hide from the eye.
    let shadows: Vec<Shadow> = match eye {
        Some(eye) if !rooms.planes_off && !rooms.planes_cycled_off => rooms.planes.iter().filter_map(|p| p.shadow_from(eye)).collect(),
        _ => Vec::new(),
    };
    // Every room whose box holds the eye: boxes may overlap (module notes).
    let starts: Vec<usize> = eye.map(|p| rooms.rooms.iter().enumerate().filter(|(_, r)| r.contains(p, 0.0)).map(|(i, _)| i).collect()).unwrap_or_default();
    let start = starts.first().copied();
    let mut blocked = 0;
    let visible = match (rooms.off || rooms.cycled_off, cam, start) {
        (false, Some((c, gt)), Some(_)) => {
            // Game space → Bevy world space is the world root's rotation (world.rs
            // `game_to_bevy`; an interior's cell entity sits at the origin).
            let bevy_from_game = crate::world::game_to_bevy().to_matrix();
            let clip_from_game = c.clip_from_view() * gt.to_matrix().inverse() * bevy_from_game;
            let spaces: Vec<Space> = starts.iter().map(|i| Some(*i)).collect();
            Some(visible_spaces(&rooms.portals, &rooms.links, &spaces, &clip_from_game, &shadows, &mut blocked))
        }
        _ => None,
    };
    let same = visible == rooms.visible;
    if !same {
        rooms.sight += 1;
    }
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let use_flags = *ENABLED.get_or_init(|| std::env::var("NVF_ROOM_FLAGS").is_ok_and(|v| v.trim() == "1"));
    let sight = Sight {
        boxes: &rooms.rooms,
        visible: visible.as_ref(),
        flags: visible.as_ref().filter(|_| use_flags).map(|v| SeenSpaces::new(v, rooms.rooms.len(), &mut flags)),
        shadows: &shadows,
    };
    // Nothing but a mesh's own changes can have changed its answer.
    let quick = !rooms.quick_off && rooms.settled && same && shadows.is_empty();
    let whole = !quick || rooms.since_whole >= WHOLE_EVERY;
    let mut hidden = 0usize;
    let mut by_planes = 0usize;
    let mut looked = 0usize;
    let mut missed = 0usize;
    acted.clear();
    if quick {
        let mut look = |e: Entity, new: bool| {
            let Ok(mut mesh) = meshes.get_mut(e) else { return };
            looked += 1;
            let found = sight.look(&mut commands, &mut mesh, &mut rooms.placed);
            if new {
                rooms.total += 1;
                rooms.hidden_now += usize::from(!found.show);
            } else {
                rooms.hidden_now = (rooms.hidden_now + usize::from(found.was)).saturating_sub(usize::from(found.show));
            }
            if found.acted && whole {
                acted.push(e);
            }
        };
        for &e in &rooms.fresh {
            look(e, true);
        }
        match changes.transforms.contiguous_iter() {
            Ok(tables) => {
                for (entities, gt) in tables {
                    let (last, this) = (gt.last_run_tick(), gt.this_run_tick());
                    for (e, _) in entities.iter().zip(gt.changed_ticks_slice()).filter(|(_, t)| t.is_newer_than(last, this)) {
                        look(*e, false);
                    }
                }
            }
            Err(_) => changes.transforms.iter().filter(|(_, gt)| gt.is_changed()).for_each(|(e, _)| look(e, false)),
        }
        changes.layered.iter().for_each(|e| look(e, false));
        changes.stripped.read().for_each(|e| look(e, false));
        for e in changes.unhidden.read() {
            if !meshes.contains(e) {
                rooms.hidden_now = rooms.hidden_now.saturating_sub(1);
                rooms.total = rooms.total.saturating_sub(1);
            }
        }
    } else {
        changes.skip();
    }
    if whole {
        looked = 0;
        for mut mesh in &mut meshes {
            looked += 1;
            // What the quick pass just hid or showed is not yet written.
            if quick && acted.contains(&mesh.entity) {
                hidden += usize::from(mesh.hidden.is_none());
                continue;
            }
            let found = sight.look(&mut commands, &mut mesh, &mut rooms.placed);
            hidden += usize::from(!found.show);
            by_planes += usize::from(found.behind_plane);
            missed += usize::from(quick && found.acted);
        }
        if missed > 0 {
            warn!("rooms: {missed} meshes hidden or shown late: the quick pass missed what changed for them");
        }
        rooms.total = looked;
        rooms.hidden_now = hidden;
        rooms.since_whole = 0;
    } else {
        rooms.since_whole += 1;
    }
    rooms.fresh.clear();
    rooms.settled = shadows.is_empty();
    let (hidden, total) = (rooms.hidden_now, rooms.total);
    if nvf_less_cpu_stats() {
        stats.frame(started, !whole, looked, missed, total);
    }
    rooms.camera_room = start;
    if visible.is_some() {
        rooms.frames_culled += 1;
        rooms.most_hidden = rooms.most_hidden.max(hidden);
    }
    if !shadows.is_empty() {
        rooms.frames_planes += 1;
        rooms.most_plane_hidden = rooms.most_plane_hidden.max(by_planes);
        rooms.most_portals_blocked = rooms.most_portals_blocked.max(blocked);
    }
    let plane_state = (shadows.len(), by_planes, blocked);
    if !rooms.planes.is_empty() && rooms.planes_logged != Some(plane_state) && now - rooms.planes_last_log >= 1.0 {
        rooms.planes_logged = Some(plane_state);
        rooms.planes_last_log = now;
        info!("occlusion: {} planes in front, {by_planes} of {} meshes hidden by planes, {blocked} portals not followed", shadows.len(), total);
    }
    if rooms.rooms.is_empty() {
        rooms.visible = visible;
        return;
    }
    let state = (starts.clone(), visible.as_ref().map_or(rooms.rooms.len() + 1, |v| v.len()), hidden);
    if rooms.logged.as_ref() != Some(&state) && now - rooms.last_log >= 1.0 {
        rooms.logged = Some(state);
        rooms.last_log = now;
        let cell = rooms.cell.unwrap_or(0);
        match (visible.as_ref(), start) {
            (Some(v), Some(s)) => {
                let also: Vec<String> = starts[1..].iter().map(|i| format!("{:08X}", rooms.rooms[*i].id)).collect();
                info!(
                    "rooms: {cell:08X}: camera in room {:08X}, {} of {} rooms in view{}, {hidden} meshes hidden{}{}",
                    rooms.rooms[s].id,
                    v.iter().filter(|x| x.is_some()).count(),
                    rooms.rooms.len(),
                    if v.contains(&None) { " and the unbounded space" } else { "" },
                    if also.is_empty() { "" } else { ", camera also in room " },
                    also.join(", ")
                )
            }
            _ => info!("rooms: {cell:08X}: camera in no room, every room drawn"),
        }
    }
    rooms.visible = visible;
}

fn report(mut exit: MessageReader<AppExit>, rooms: Res<Rooms>) {
    if exit.read().last().is_none() {
        return;
    }
    if rooms.frames_culled > 0 {
        info!("rooms summary: {} frames culled by rooms and portals, at most {} meshes hidden", rooms.frames_culled, rooms.most_hidden);
    }
    if rooms.frames_planes > 0 {
        info!(
            "occlusion summary: {} frames with occlusion planes in front, at most {} meshes hidden by planes, at most {} portals not followed",
            rooms.frames_planes, rooms.most_plane_hidden, rooms.most_portals_blocked
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn room(id: u32, center: [f32; 3], half: [f32; 3]) -> RoomBox {
        RoomBox { id, center: Vec3::from_array(center), rot: Mat3::IDENTITY, half: Vec3::from_array(half) }
    }

    #[test]
    fn rooms_contain_and_touch() {
        let r = room(1, [0.0, 0.0, 0.0], [100.0, 50.0, 20.0]);
        assert!(r.contains(Vec3::new(99.0, -49.0, 0.0), 0.0));
        assert!(!r.contains(Vec3::new(101.0, 0.0, 0.0), 0.0));
        assert!(r.contains(Vec3::new(101.0, 0.0, 0.0), 2.0));
        assert!(r.touches(Vec3::new(90.0, 0.0, 0.0), Vec3::new(130.0, 10.0, 10.0), 0.0));
        assert!(!r.touches(Vec3::new(140.0, 0.0, 0.0), Vec3::new(150.0, 10.0, 10.0), 32.0));
        assert!(r.touches(Vec3::new(120.0, 0.0, 0.0), Vec3::new(150.0, 10.0, 10.0), 32.0), "within the margin");
        // A box turned a quarter: its long side along y.
        let t = RoomBox { rot: Mat3::from_rotation_z(std::f32::consts::FRAC_PI_2), ..r };
        assert!(t.contains(Vec3::new(0.0, 99.0, 0.0), 0.0) && !t.contains(Vec3::new(99.0, 0.0, 0.0), 0.0));
        assert!(!t.touches(Vec3::new(60.0, 0.0, 0.0), Vec3::new(70.0, 1.0, 1.0), 0.0));
    }

    #[test]
    fn reused_room_flags_match_the_visible_set_across_cell_changes() {
        let spaces = [Some(0), Some(1), Some(63), Some(64), Some(65), Some(usize::MAX), None];
        let mut flags = Vec::new();
        for count in [66, 0, 3, 64, 65] {
            for subset in 0..1usize << spaces.len() {
                let visible: HashSet<_> = spaces.iter().enumerate().filter_map(|(i, s)| (subset & (1 << i) != 0).then_some(*s)).collect();
                let seen = SeenSpaces::new(&visible, count, &mut flags);
                assert_eq!(seen.rooms.len(), count);
                for touched in 0..1usize << spaces.len() {
                    let rooms: Vec<_> = spaces.iter().enumerate().filter_map(|(i, s)| if touched & (1 << i) != 0 { *s } else { None }).collect();
                    let mesh = InRooms(rooms, touched & (1 << (spaces.len() - 1)) != 0);
                    assert_eq!(seen.sees(&mesh), mesh.seen_in(&visible), "{visible:?} {mesh:?} of {count}");
                }
            }
        }
    }

    #[test]
    fn portals_span_their_two_widest_axes() {
        let c = portal_corners(Vec3::ZERO, Mat3::IDENTITY, Vec3::new(64.0, 0.5, 96.0));
        assert_eq!(c.len(), 4);
        assert!(c.iter().all(|p| p.y == 0.0 && p.x.abs() == 64.0 && p.z.abs() == 96.0));
    }

    /// A camera at the origin looking along +x (game space), 90° wide.
    fn camera() -> Mat4 {
        let proj = bevy::math::proj::perspective(std::f32::consts::FRAC_PI_2, 1.0, 1.0, 10_000.0);
        // View: game +x forward, +z up.
        let view = Mat4::from_quat(Transform::IDENTITY.looking_at(Vec3::X, Vec3::Z).rotation).inverse();
        proj * view
    }

    #[test]
    fn rooms_are_seen_through_portals_in_view() {
        // Room 0 around the camera; room 1 beyond a portal ahead; room 2 beyond a portal
        // behind the camera's back, far off; room 3 behind room 1's far portal.
        let p = |id, x: f32, a, b| Portal { id, corners: portal_corners(Vec3::new(x, 0.0, 0.0), Mat3::IDENTITY, Vec3::new(0.5, 50.0, 50.0)), rooms: [a, b] };
        let portals = vec![p(10, 200.0, Some(0), Some(1)), p(11, -300.0, Some(0), Some(2)), p(12, 600.0, Some(1), Some(3)), p(13, 900.0, Some(3), None)];
        let v = visible_spaces(&portals, &[], &[Some(0)], &camera(), &[], &mut 0);
        assert!(v.contains(&Some(0)) && v.contains(&Some(1)) && v.contains(&Some(3)) && v.contains(&None));
        assert!(!v.contains(&Some(2)), "the room behind the camera is not seen");
        // A portal off to the side, outside the first portal's rectangle, is not followed.
        let side = vec![p(10, 200.0, Some(0), Some(1)), Portal { id: 14, corners: portal_corners(Vec3::new(600.0, 2000.0, 0.0), Mat3::IDENTITY, Vec3::new(0.5, 50.0, 50.0)), rooms: [Some(1), Some(4)] }];
        let v = visible_spaces(&side, &[], &[Some(0)], &camera(), &[], &mut 0);
        assert!(v.contains(&Some(1)) && !v.contains(&Some(4)));
    }

    /// Vault 101 outside the G.O.A.T. classroom: the camera's room (0) has a portal only
    /// behind it, but is linked to the corridor (1), which has a portal ahead to room 2
    /// and a link to room 3. The linked rooms are seen without a portal, and what lies
    /// through the linked room's portals too.
    #[test]
    fn linked_rooms_are_seen_together() {
        let p = |id, x: f32, a, b| Portal { id, corners: portal_corners(Vec3::new(x, 0.0, 0.0), Mat3::IDENTITY, Vec3::new(0.5, 50.0, 50.0)), rooms: [a, b] };
        let portals = vec![p(10, -300.0, Some(0), Some(4)), p(11, 600.0, Some(1), Some(2))];
        let v = visible_spaces(&portals, &[[0, 1], [1, 3]], &[Some(0)], &camera(), &[], &mut 0);
        assert!(v.contains(&Some(1)) && v.contains(&Some(3)), "linked rooms: {v:?}");
        assert!(v.contains(&Some(2)), "through the linked room's portal: {v:?}");
        assert!(!v.contains(&Some(4)), "the portal behind the camera");
        // Without links only the camera's room.
        let v = visible_spaces(&portals, &[], &[Some(0)], &camera(), &[], &mut 0);
        assert_eq!(v, HashSet::from([Some(0)]));
    }

    /// REPCONN's basement (#6938): the camera stands where the hall's box (0) and the
    /// catwalk's (1) overlap. The hall has a portal only behind the camera; the catwalk one
    /// ahead to room 2. From both starts the room past the catwalk is seen.
    #[test]
    fn a_camera_in_overlapping_rooms_follows_the_portals_of_each() {
        let p = |id, x: f32, a, b| Portal { id, corners: portal_corners(Vec3::new(x, 0.0, 0.0), Mat3::IDENTITY, Vec3::new(0.5, 50.0, 50.0)), rooms: [a, b] };
        let portals = vec![p(10, -300.0, Some(0), None), p(11, 400.0, Some(1), Some(2))];
        let v = visible_spaces(&portals, &[], &[Some(0)], &camera(), &[], &mut 0);
        assert_eq!(v, HashSet::from([Some(0)]), "from the hall's box alone");
        let v = visible_spaces(&portals, &[], &[Some(0), Some(1)], &camera(), &[], &mut 0);
        assert_eq!(v, HashSet::from([Some(0), Some(1), Some(2)]));
    }

    #[test]
    fn links_are_pairs_of_rooms_taken_once() {
        let rooms = vec![room(5, [0.0; 3], [1.0; 3]), room(6, [0.0; 3], [1.0; 3]), room(7, [0.0; 3], [1.0; 3])];
        // Named both ways, a link to a room of another cell, and one to itself.
        let links = [(5, 6), (6, 5), (6, 7), (7, 99), (5, 5)];
        assert_eq!(linked_pairs(&rooms, &links), vec![[0, 1], [1, 2]]);
    }

    #[test]
    fn a_portal_behind_an_occlusion_plane_is_not_followed() {
        let p = |id, x: f32, a, b| Portal { id, corners: portal_corners(Vec3::new(x, 0.0, 0.0), Mat3::IDENTITY, Vec3::new(0.5, 50.0, 50.0)), rooms: [a, b] };
        let portals = vec![p(10, 200.0, Some(0), Some(1)), p(12, 600.0, Some(1), Some(3))];
        // A wall plane between the two portals, wider than the far one's shadow.
        let wall = Plane::new(1, Vec3::new(400.0, 0.0, 0.0), Mat3::IDENTITY, Vec3::new(0.5, 200.0, 200.0));
        let shadows: Vec<Shadow> = wall.shadow_from(Vec3::ZERO).into_iter().collect();
        let mut blocked = 0;
        let v = visible_spaces(&portals, &[], &[Some(0)], &camera(), &shadows, &mut blocked);
        assert!(v.contains(&Some(1)) && !v.contains(&Some(3)));
        assert_eq!(blocked, 1);
    }

    #[test]
    fn a_portal_the_camera_stands_in_passes_the_whole_view() {
        let corners = vec![Vec3::new(-10.0, -50.0, -50.0), Vec3::new(10.0, 50.0, -50.0), Vec3::new(10.0, 50.0, 50.0), Vec3::new(-10.0, -50.0, 50.0)];
        assert_eq!(portal_rect(&corners, &camera()), Some(FULL));
        let behind: Vec<Vec3> = corners.iter().map(|c| Vec3::new(-100.0 - c.x.abs(), c.y, c.z)).collect();
        assert_eq!(portal_rect(&behind, &camera()), None);
    }
    #[test]
    fn a_mesh_reaching_out_of_its_rooms_is_in_the_unbounded_space_too() {
        let room = RoomBox { id: 1, center: Vec3::ZERO, rot: Mat3::IDENTITY, half: Vec3::splat(100.0) };
        // Inside the room: the room's only.
        let inside = InRooms::of(&[room], Vec3::splat(-50.0), Vec3::splat(50.0));
        assert_eq!((inside.0.as_slice(), inside.1), (&[0usize][..], false));
        // Touching the room's corner, most of it out past a doorway (#4485): both.
        let out = InRooms::of(&[room], Vec3::new(110.0, -50.0, -50.0), Vec3::new(600.0, 50.0, 50.0));
        assert_eq!((out.0.as_slice(), out.1), (&[0usize][..], true));
        let mut v = HashSet::new();
        v.insert(None);
        assert!(out.seen_in(&v) && !inside.seen_in(&v), "seen through a portal to the unbounded space");
        // Touching no room: the unbounded space's only.
        let far = InRooms::of(&[room], Vec3::splat(500.0), Vec3::splat(600.0));
        assert!(far.0.is_empty() && far.1);
    }

    /// A seamless door crossing (#5771) gives the place left every mesh the rooms hid, on its
    /// slot's layers, and drops their rooms and the interior's, so the new place is read anew.
    #[test]
    fn a_crossing_gives_back_what_rooms_hid_and_reads_the_new_place() {
        let mut world = World::new();
        world.insert_resource(Rooms { cell: Some(0x42), rooms: vec![room(1, [0.0; 3], [100.0; 3])], hidden_now: 2, ..default() });
        world.insert_resource(PlaceSlots { current: Slot::B, staged: Some(Slot::A) });
        let mut schedule = Schedule::default();
        schedule.add_systems(swapped);
        let hidden = |world: &mut World, before: Option<RenderLayers>, placed: Option<PlaceLayered>| {
            let mut e = world.spawn((RenderLayers::layer(CULL_LAYER), RoomHidden(before), InRooms(vec![0], false), GameBounds(Vec3::ZERO, Vec3::ONE)));
            if let Some(p) = placed {
                e.insert(p);
            }
            e.id()
        };
        let twin = hidden(&mut world, Some(RenderLayers::layer(5)), Some(PlaceLayered(Slot::B)));
        let plain = hidden(&mut world, None, None);
        schedule.run(&mut world);
        assert!(world.get::<RoomHidden>(twin).is_some(), "no crossing yet");
        world.insert_resource(PlaceSlots { current: Slot::A, staged: Some(Slot::B) });
        schedule.run(&mut world);
        assert_eq!(world.get::<RenderLayers>(twin), Some(&RenderLayers::layer(5)));
        assert_eq!(world.get::<RenderLayers>(plain), None);
        for e in [twin, plain] {
            assert!(world.get::<RoomHidden>(e).is_none() && world.get::<InRooms>(e).is_none() && world.get::<GameBounds>(e).is_none());
        }
        let rooms = world.resource::<Rooms>();
        assert!(rooms.cell.is_none() && rooms.rooms.is_empty() && rooms.hidden_now == 0);
    }

    /// Regression test: interior meshes spawn with `Aabb` already present while `GlobalTransform`
    /// is still `IDENTITY` until `TransformSystems::Propagate` runs in `PostUpdate`. `assign`
    /// initially classifies them at `(0,0,0)` (unbounded); once `GlobalTransform` propagates into
    /// their actual room on the next frame, `cull` must recompute `InRooms` instead of hiding the
    /// entire interior into a void.
    #[test]
    fn cull_recomputes_in_rooms_after_initial_global_transform_propagation() {
        let mut world = World::new();
        world.insert_resource(Time::<Real>::default());
        // Room centered far from origin, at game-space (3500, 4200, 1200).
        let room_center = [3500.0, 4200.0, 1200.0];
        world.insert_resource(Rooms {
            cell: Some(0x0602_798D),
            rooms: vec![room(1, room_center, [500.0, 500.0, 300.0])],
            ..default()
        });
        // Active camera standing inside room 0 (converted to Bevy space: (x, z, -y)).
        let cam_bevy = Vec3::new(3500.0, 1200.0, -4200.0);
        world.spawn((
            nvf_play::PlayerCamera,
            Camera::default(),
            GlobalTransform::from_translation(cam_bevy),
        ));
        // Mesh spawned at (0,0,0) GlobalTransform::IDENTITY (pre-propagation), like `world.rs`.
        let mesh = world
            .spawn((
                nvf_play::RefVisual(0x1234),
                DrawClass::Object,
                GlobalTransform::IDENTITY,
                Aabb::from_min_max(Vec3::splat(-20.0), Vec3::splat(20.0)),
            ))
            .id();

        let mut schedule = Schedule::default();
        schedule.add_systems((assign, cull).chain());

        // Frame 1: `assign` sees IDENTITY -> classifies mesh as unbounded ([], true).
        schedule.run(&mut world);
        let assigned = world.get::<InRooms>(mesh).expect("assign inserted InRooms");
        assert!(assigned.0.is_empty() && assigned.1, "initially unbounded at IDENTITY");

        // PostUpdate propagates GlobalTransform to the mesh's real room-0 Bevy position.
        *world.get_mut::<GlobalTransform>(mesh).unwrap() =
            GlobalTransform::from_translation(Vec3::new(3520.0, 1180.0, -4210.0));

        // Frame 2: `cull` sees `gt.is_changed()`, recomputes `InRooms` -> mesh is in room 0 and visible!
        schedule.run(&mut world);
        let updated = world.get::<InRooms>(mesh).unwrap();
        assert_eq!(updated.0, vec![0], "mesh must be reassigned to room 0 after propagation");
        assert!(!updated.1, "mesh fully inside room 0 is no longer unbounded");
        assert!(
            world.get::<RoomHidden>(mesh).is_none(),
            "mesh inside camera's room must not be culled"
        );
        assert_eq!(world.resource::<Rooms>().hidden_now, 0);
    }

    /// The quick pass against the whole one: the same meshes hidden, with the same layers and
    /// rooms, whatever comes, goes, moves or is given other layers from frame to frame; and it
    /// looks at the changed meshes only.
    #[test]
    fn the_quick_pass_hides_what_the_whole_one_hides() {
        let mut seed = 11u64;
        let mut roll = move |n: usize| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) as usize % n
        };
        let place = |x: usize, y: usize| GlobalTransform::from_xyz(x as f32 * 40.0 - 400.0, 0.0, y as f32 * 40.0 - 400.0);
        let mut both = [false, true].map(|quick_off| {
            let mut world = World::new();
            world.insert_resource(Time::<Real>::default());
            // Four rooms in a row; the camera looks along them, through a portal to each next.
            let boxes: Vec<RoomBox> = (0..4).map(|i| room(i, [i as f32 * 600.0, 0.0, 0.0], [300.0, 300.0, 300.0])).collect();
            let portals = (0..3).map(|i| Portal { id: 10 + i as u32, corners: portal_corners(Vec3::new(300.0 + i as f32 * 600.0, 0.0, 0.0), Mat3::IDENTITY, Vec3::new(0.5, 50.0, 50.0)), rooms: [Some(i), Some(i + 1)] }).collect();
            world.insert_resource(Rooms { cell: Some(1), rooms: boxes, portals, quick_off, ..default() });
            let camera = world.spawn((nvf_play::PlayerCamera, Camera::default(), GlobalTransform::IDENTITY)).id();
            let mut schedule = Schedule::default();
            schedule.add_systems((assign, cull).chain());
            (world, schedule, camera, Vec::<Entity>::new())
        });
        let (mut hides, mut quick_frames) = (0, 0);
        for frame in 0..900 {
            // The same changes in both.
            let ops: Vec<[usize; 4]> = (0..roll(4)).map(|_| [roll(9), roll(1000), roll(60), roll(20)]).collect();
            let look = (frame % 37 == 0).then(|| (roll(4), roll(4)));
            let plane = (frame % 200 == 150).then_some(true).or((frame % 200 == 170).then_some(false));
            for (world, schedule, camera, all) in &mut both {
                for &[op, which, x, y] in &ops {
                    let e = (!all.is_empty()).then(|| all[which % all.len()]);
                    match (op, e) {
                        (0 | 1, _) | (_, None) => all.push(world.spawn((nvf_play::RefVisual(1), if op == 0 { DrawClass::Object } else { DrawClass::Item }, place(x, y), Aabb::from_min_max(Vec3::splat(-60.0), Vec3::splat(60.0)))).id()),
                        (2 | 3, Some(e)) => *world.get_mut::<GlobalTransform>(e).unwrap() = place(x, y),
                        // Another system's layers, or its place's; and taken away again.
                        (4, Some(e)) => _ = world.entity_mut(e).insert(RenderLayers::layer(7)),
                        (5, Some(e)) => _ = world.entity_mut(e).insert((RenderLayers::layer(5), PlaceLayered(Slot::B))),
                        (6, Some(e)) if world.get::<RoomHidden>(e).is_none() => _ = world.entity_mut(e).remove::<RenderLayers>(),
                        (7, Some(e)) if world.get::<RoomHidden>(e).is_none() => _ = world.entity_mut(e).remove::<PlaceLayered>(),
                        (8, Some(e)) if world.get::<RoomHidden>(e).is_some() => {
                            world.despawn(e);
                            all.swap_remove(which % all.len());
                        }
                        _ => {}
                    }
                }
                if let Some((from, to)) = look {
                    let (from, to) = (Vec3::new(from as f32 * 600.0, 0.0, 0.0), Vec3::new(to as f32 * 600.0 + 100.0, 0.0, 0.0));
                    *world.get_mut::<GlobalTransform>(*camera).unwrap() = Transform::from_translation(from).looking_at(to, Vec3::Y).into();
                }
                if let Some(on) = plane {
                    world.resource_mut::<Rooms>().planes = if on { vec![Plane::new(1, Vec3::new(900.0, 0.0, 0.0), Mat3::IDENTITY, Vec3::new(0.5, 200.0, 200.0))] } else { Vec::new() };
                }
                schedule.run(world);
            }
            let [(new, _, _, ours), (old, _, _, theirs)] = &both;
            assert_eq!(ours.len(), theirs.len());
            for (a, b) in ours.iter().zip(theirs) {
                assert_eq!(new.get::<RenderLayers>(*a), old.get::<RenderLayers>(*b), "frame {frame}");
                assert_eq!(new.get::<RoomHidden>(*a).map(|h| &h.0), old.get::<RoomHidden>(*b).map(|h| &h.0), "frame {frame}");
                assert_eq!(new.get::<InRooms>(*a).map(|r| (&r.0, r.1)), old.get::<InRooms>(*b).map(|r| (&r.0, r.1)), "frame {frame}");
                hides += usize::from(new.get::<RoomHidden>(*a).is_some());
            }
            let (new, old) = (new.resource::<Rooms>(), old.resource::<Rooms>());
            assert_eq!((new.hidden_now, new.total, &new.visible), (old.hidden_now, old.total, &old.visible), "frame {frame}");
            assert_eq!(old.since_whole, 0);
            quick_frames += usize::from(new.since_whole > 0);
        }
        assert!(hides > 1000 && quick_frames > 500, "{hides} hidden, {quick_frames} quick");
    }
}
