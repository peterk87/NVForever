//! The lamps whose light reaches nothing in view (rooms.rs has the rooms in view): they are
//! left out of the lighting in the same frame, on the processor (the light clusters go through
//! fewer lamps) and on the graphics card (a pixel does too).
//!
//! What is drawn does not change [design]: a lamp adds nothing at its range or farther
//! (lights/display_shader.rs), so it is left out only when, with the ball of its range,
//! - it touches no room in view, its box grown by [`MARGIN`] (actors, items on the floor and the
//!   air are there), and with the unbounded space in view it lies wholly inside one room;
//! - it touches the bounds of no mesh that is drawn for a room in view: a wall or floor that
//!   reaches from a room in view into the lamp's own keeps the lamp's light.
//!
//! So a lamp has rooms as a mesh has: those it touches, and those of every mesh it touches. They
//! are worked out when the lamp comes or moves and added to when a mesh comes or moves, never
//! taken away for a mesh that goes (a lamp too many only costs time).
//!
//! Always lit: lamps that cast shadows, lamps that keep moving (more than [`MOVES`] times: one
//! that hangs from a model's moving part), lights that are not placed lamps, and every lamp
//! while no room is known for the camera. A lamp that moves after it was marked is lit until it
//! is looked at again. The mark is read by the light clusters alone
//! (bevy_light, `NvfLampUnseen`): layers and visibility stay, which the bounce light, the
//! shadows, the reflections and the sneaking rules read.
//!
//! `NVF_ROOM_LAMPS=0`: every lamp is lit. `NVF_LESS_CPU_STATS=1`: how many are not.

use super::{GameBounds, InRooms, RoomBox, Rooms, MARGIN};
use crate::light_shadows::CastingLight;
use crate::lights::SessionLight;
use crate::place_layers::{self, PlaceLayered, PlaceRoot, PlaceSlots};
use crate::world::bevy_to_game;
use bevy::light::cluster::nvf_bits::{nvf_less_cpu_stats, NvfLampUnseen};
use bevy::prelude::*;
use std::time::Instant;

/// A lamp that moved this often is always lit [engineering choice: its rooms are worked out
/// again for each move, which costs more than its light].
const MOVES: u8 = 8;

/// `NVF_ROOM_LAMPS=0`: every lamp is lit.
#[derive(Resource, Default)]
pub(super) struct RoomLamps {
    pub off: bool,
}

pub(super) fn plugin(app: &mut App) {
    let off = std::env::var("NVF_ROOM_LAMPS").is_ok_and(|v| v.trim() == "0");
    if off {
        info!("rooms: NVF_ROOM_LAMPS=0: lamps out of view are lit too");
    }
    app.insert_resource(RoomLamps { off });
}

/// On a placed lamp in a place with rooms: the ball of its light, and the spaces it is in.
#[derive(Component, Debug, Clone)]
pub(super) struct LampRooms {
    /// Game space.
    at: Vec3,
    range: f32,
    spaces: InRooms,
    moves: u8,
    /// [`Rooms::read`] when the spaces were worked out.
    read: u32,
    /// Lit whatever is in view (module notes), when last looked at.
    always: bool,
}

impl RoomBox {
    /// Whether a ball touches the box grown by `grow`.
    fn touches_ball(&self, at: Vec3, radius: f32, grow: f32) -> bool {
        let l = self.rot.transpose() * (at - self.center);
        (l.abs() - (self.half + Vec3::splat(grow))).max(Vec3::ZERO).length_squared() <= radius * radius
    }

    /// Whether a ball lies wholly inside the box.
    fn holds_ball(&self, at: Vec3, radius: f32) -> bool {
        let l = (self.rot.transpose() * (at - self.center)).abs() + Vec3::splat(radius);
        l.cmple(self.half).all()
    }
}

impl LampRooms {
    /// The spaces the ball itself is in; [`Self::take`] adds those of the meshes.
    fn new(rooms: &[RoomBox], at: Vec3, range: f32, moves: u8, read: u32) -> Self {
        let touched = rooms.iter().enumerate().filter(|(_, r)| r.touches_ball(at, range, MARGIN)).map(|(i, _)| i).collect();
        Self { at, range, spaces: InRooms(touched, !rooms.iter().any(|r| r.holds_ball(at, range))), moves, read, always: false }
    }

    /// A mesh the light touches is lit wherever the mesh is seen from. Whether that added a space.
    fn take(&mut self, mesh: &InRooms, bounds: &GameBounds) -> bool {
        if self.at.distance_squared(self.at.clamp(bounds.0, bounds.1)) > self.range * self.range {
            return false;
        }
        let mut added = mesh.1 && !self.spaces.1;
        self.spaces.1 |= mesh.1;
        for &room in &mesh.0 {
            if !self.spaces.0.contains(&room) {
                self.spaces.0.push(room);
                added = true;
            }
        }
        added
    }
}

/// What the lamps were last looked at for, and the counts for the log.
#[derive(Default)]
pub(super) struct Kept {
    /// [`Rooms::sight`] then.
    sight: Option<u32>,
    /// Some lamp may be left out now.
    any: bool,
    /// The lamps whose rooms are worked out this frame.
    new: Vec<(Entity, LampRooms)>,
    since: Option<Instant>,
    frames: u32,
    nanoseconds: u128,
    lamps: usize,
    unseen: usize,
    steady: usize,
}

/// The ball of a lamp's light, in game space.
fn ball(gt: &GlobalTransform, point: Option<&PointLight>, spot: Option<&SpotLight>) -> (Vec3, f32) {
    let range = point.map_or(0.0, |p| p.range).max(spot.map_or(0.0, |s| s.range));
    (bevy_to_game(gt.translation()), range)
}

type Emitting = (With<SessionLight>, Or<(With<PointLight>, With<SpotLight>)>);
type Lamp = (Entity, Ref<'static, GlobalTransform>, Option<&'static PointLight>, Option<&'static SpotLight>, Has<CastingLight>, &'static mut LampRooms, &'static mut NvfLampUnseen);

/// Mark the lamps that light nothing in view (module notes). Runs after [`super::cull`], on the
/// rooms it found in view for this frame.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub(super) fn leave_out(
    mut commands: Commands,
    mut rooms: ResMut<Rooms>,
    switch: Option<Res<RoomLamps>>,
    slots: Option<Res<PlaceSlots>>,
    (parents, roots, layered): (Query<&ChildOf>, Query<&PlaceRoot>, Query<&PlaceLayered>),
    mut lamps: Query<Lamp, Emitting>,
    unknown: Query<(Entity, Ref<GlobalTransform>, Option<&PointLight>, Option<&SpotLight>), (Emitting, Without<LampRooms>)>,
    dark: Query<Entity, (With<LampRooms>, Without<PointLight>, Without<SpotLight>)>,
    meshes: Query<(&InRooms, &GameBounds)>,
    mut kept: Local<Kept>,
) {
    let rooms = &mut *rooms;
    let kept = &mut *kept;
    // One that a script turned off is new when it is lit again.
    for e in &dark {
        commands.entity(e).try_remove::<(LampRooms, NvfLampUnseen)>();
    }
    if switch.is_some_and(|s| s.off) || rooms.rooms.is_empty() {
        rooms.placed.clear();
        kept.sight = None;
        if std::mem::take(&mut kept.any) {
            lamps.iter_mut().for_each(|mut lamp| lamp.6 .0 = None);
        }
        return;
    }
    let started = Instant::now();
    let slots = slots.as_deref().copied().unwrap_or_default();
    let here = |e: Entity| place_layers::in_current(e, layered.get(e).ok(), &slots, &parents, &roots);
    let mut dirty = kept.sight.replace(rooms.sight) != Some(rooms.sight);

    // Lamps that came, moved or changed their reach, and all of them when the rooms are others.
    kept.new.clear();
    for (e, gt, point, spot) in &unknown {
        // One that came just now stands at the origin until the transforms are written.
        if !gt.is_added() && here(e) {
            let (at, range) = ball(&gt, point, spot);
            kept.new.push((e, LampRooms::new(&rooms.rooms, at, range, 0, rooms.read)));
        }
    }
    for (e, gt, point, spot, _, mut lamp, mut unseen) in &mut lamps {
        let (at, range) = ball(&gt, point, spot);
        if lamp.read != rooms.read && !here(e) {
            // Left behind by a seamless door: lit, and looked at again when it is back.
            unseen.0 = None;
            commands.entity(e).try_remove::<LampRooms>();
        } else if lamp.read != rooms.read || ((lamp.at, lamp.range) != (at, range) && lamp.moves < MOVES) {
            let moves = if lamp.read == rooms.read { lamp.moves + 1 } else { 0 };
            *lamp = LampRooms::new(&rooms.rooms, at, range, moves, rooms.read);
            kept.new.push((e, lamp.clone()));
        }
    }
    if !kept.new.is_empty() {
        dirty = true;
        for (mesh, bounds) in &meshes {
            for (_, lamp) in &mut kept.new {
                lamp.take(mesh, bounds);
            }
        }
        for (e, new) in kept.new.drain(..) {
            if let Ok(mut lamp) = lamps.get_mut(e) {
                *lamp.5 = new;
            } else {
                commands.entity(e).try_insert((new, NvfLampUnseen(None)));
                // Marked from the next frame on.
                kept.sight = None;
            }
        }
    }

    // Meshes that came or moved.
    for (mesh, bounds) in rooms.placed.iter().filter_map(|e| meshes.get(*e).ok()) {
        for mut lamp in &mut lamps {
            // Written only when it adds something.
            dirty |= lamp.5.bypass_change_detection().take(mesh, bounds);
        }
    }
    rooms.placed.clear();

    let stats = nvf_less_cpu_stats();
    let (mut total, mut left_out, mut steady) = (0, 0, 0);
    for (_, gt, .., casts, mut lamp, mut unseen) in &mut lamps {
        let always = casts || lamp.moves >= MOVES;
        if dirty || lamp.always != always {
            lamp.always = always;
            let out = !always && rooms.visible.as_ref().is_some_and(|v| !lamp.spaces.seen_in(v));
            unseen.0 = out.then(|| (gt.translation(), lamp.range));
            kept.any |= out;
        }
        total += 1;
        left_out += usize::from(unseen.0.is_some());
        steady += usize::from(always);
    }
    if !stats {
        return;
    }
    kept.frames += 1;
    kept.nanoseconds += started.elapsed().as_nanos();
    (kept.lamps, kept.unseen, kept.steady) = (kept.lamps + total, kept.unseen + left_out, kept.steady + steady);
    if kept.since.get_or_insert(started).elapsed().as_secs_f32() >= 5.0 {
        let each = |n: usize| n as f64 / f64::from(kept.frames);
        info!(
            "less cpu, lamps: {:.1} of {:.1} lamps left out a frame, {:.1} always lit, {:.1} us",
            each(kept.unseen),
            each(kept.lamps),
            each(kept.steady),
            kept.nanoseconds as f64 / 1000.0 / f64::from(kept.frames)
        );
        *kept = Kept { sight: kept.sight, any: kept.any, new: std::mem::take(&mut kept.new), since: Some(Instant::now()), ..default() };
    }
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use super::*;
    use bevy::platform::collections::HashSet;

    /// Numbers that repeat from run to run.
    struct Dice(u64);
    impl Dice {
        fn roll(&mut self) -> f32 {
            self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (self.0 >> 40) as f32 / (1u64 << 24) as f32
        }
        fn between(&mut self, a: f32, b: f32) -> f32 {
            a + (b - a) * self.roll()
        }
        fn point(&mut self, r: f32) -> Vec3 {
            Vec3::new(self.between(-r, r), self.between(-r, r), self.between(-r / 4.0, r / 4.0))
        }
    }

    fn some_rooms(dice: &mut Dice, n: u32) -> Vec<RoomBox> {
        (0..n).map(|id| RoomBox { id, center: dice.point(2000.0), rot: Mat3::from_rotation_z(dice.between(0.0, 3.0)), half: dice.point(500.0).abs() + Vec3::splat(100.0) }).collect()
    }

    /// Whatever the rooms, meshes and rooms in view: nothing that can be on screen is within
    /// the reach of a lamp left out, tried point by point.
    #[test]
    fn a_lamp_left_out_reaches_nothing_that_is_drawn() {
        let mut dice = Dice(7);
        let (mut out, mut lit) = (0, 0);
        for _ in 0..300 {
            let rooms = some_rooms(&mut dice, 8);
            let meshes: Vec<(InRooms, GameBounds)> = (0..40)
                .map(|_| {
                    let (c, h) = (dice.point(2200.0), dice.point(300.0).abs());
                    (InRooms::of(&rooms, c - h, c + h), GameBounds(c - h, c + h))
                })
                .collect();
            let visible: HashSet<Option<usize>> = (0..9).filter(|_| dice.roll() < 0.3).map(|i| (i < 8).then_some(i)).collect();
            for _ in 0..10 {
                let (at, range) = (dice.point(2000.0), dice.between(50.0, 700.0));
                let mut lamp = LampRooms::new(&rooms, at, range, 0, 0);
                meshes.iter().for_each(|(m, b)| _ = lamp.take(m, b));
                if lamp.spaces.seen_in(&visible) {
                    lit += 1;
                    continue;
                }
                out += 1;
                for _ in 0..200 {
                    let p = at + Vec3::new(dice.between(-1.0, 1.0), dice.between(-1.0, 1.0), dice.between(-1.0, 1.0)).clamp_length_max(1.0) * range;
                    assert!(!visible.iter().flatten().any(|i| rooms[*i].contains(p, MARGIN)), "in a room in view");
                    assert!(!visible.contains(&None) || rooms.iter().any(|r| r.contains(p, 0.01)), "in the unbounded space, in view");
                    let on_mesh = meshes.iter().any(|(m, b)| m.seen_in(&visible) && p.cmpge(b.0).all() && p.cmple(b.1).all());
                    assert!(!on_mesh, "on a mesh that is drawn");
                }
            }
        }
        assert!(out > 100 && lit > 100, "{out} left out, {lit} lit");
    }

    /// Two rooms side by side along x, the camera in the first; a portal to the second only
    /// when `open`.
    fn world(open: bool) -> (World, Schedule) {
        let mut world = World::new();
        world.insert_resource(Time::<Real>::default());
        let room = |id, x| RoomBox { id, center: Vec3::new(x, 0.0, 0.0), rot: Mat3::IDENTITY, half: Vec3::splat(500.0) };
        let corners = portal_corners(Vec3::new(700.0, 0.0, 0.0), Mat3::IDENTITY, Vec3::new(0.5, 50.0, 50.0));
        let portals = if open { vec![Portal { id: 9, corners, rooms: [Some(0), Some(1)] }] } else { Vec::new() };
        world.insert_resource(Rooms { cell: Some(1), rooms: vec![room(1, 0.0), room(2, 1400.0)], portals, ..default() });
        // Game +x is Bevy +x.
        world.spawn((nvf_play::PlayerCamera, Camera::default(), GlobalTransform::from(Transform::IDENTITY.looking_at(Vec3::X, Vec3::Y))));
        let mut schedule = Schedule::default();
        schedule.add_systems((assign, cull, leave_out).chain());
        (world, schedule)
    }

    fn lamp(world: &mut World, x: f32, range: f32) -> Entity {
        world.spawn((SessionLight::test_stub(), PointLight { range, shadow_maps_enabled: false, ..default() }, GlobalTransform::from_xyz(x, 0.0, 0.0))).id()
    }

    fn unseen(world: &World, e: Entity) -> bool {
        world.get::<NvfLampUnseen>(e).is_some_and(|u| u.0.is_some())
    }

    #[test]
    fn a_lamp_of_a_room_out_of_view_is_left_out_in_the_same_frame() {
        let (mut world, mut schedule) = world(false);
        let near = lamp(&mut world, 100.0, 300.0);
        let far = lamp(&mut world, 1400.0, 300.0);
        let through = lamp(&mut world, 1000.0, 600.0);
        let casts = lamp(&mut world, 1400.0, 300.0);
        world.entity_mut(casts).insert(CastingLight);
        let other = world.spawn((PointLight::default(), GlobalTransform::from_xyz(1400.0, 0.0, 0.0))).id();
        (0..4).for_each(|_| schedule.run(&mut world));
        assert!(unseen(&world, far));
        for (e, what) in [(near, "in the camera's room"), (through, "reaching into it"), (casts, "casting shadows"), (other, "no placed lamp")] {
            assert!(!unseen(&world, e), "{what}");
        }
        // It stops casting: left out. The other starts: lit.
        world.entity_mut(casts).remove::<CastingLight>();
        world.entity_mut(far).insert(CastingLight);
        schedule.run(&mut world);
        assert!(unseen(&world, casts) && !unseen(&world, far));
        world.entity_mut(far).remove::<CastingLight>();
        schedule.run(&mut world);
        assert!(unseen(&world, far));
        // The room comes into view: lit in that very frame.
        let door = portal_corners(Vec3::new(700.0, 0.0, 0.0), Mat3::IDENTITY, Vec3::new(0.5, 50.0, 50.0));
        world.resource_mut::<Rooms>().portals = vec![Portal { id: 9, corners: door, rooms: [Some(0), Some(1)] }];
        schedule.run(&mut world);
        assert!(world.resource::<Rooms>().visible.as_ref().unwrap().contains(&Some(1)));
        assert!(!unseen(&world, far) && !unseen(&world, casts));
        // And out of it again; then the camera is in no room, and everything is drawn.
        world.resource_mut::<Rooms>().portals.clear();
        schedule.run(&mut world);
        assert!(unseen(&world, far));
        world.resource_mut::<Rooms>().off = true;
        schedule.run(&mut world);
        assert!(!unseen(&world, far));
    }

    #[test]
    fn a_wall_that_reaches_into_the_lamps_room_keeps_its_light() {
        let (mut world, mut schedule) = world(false);
        let far = lamp(&mut world, 1400.0, 300.0);
        (0..4).for_each(|_| schedule.run(&mut world));
        assert!(unseen(&world, far));
        // From the camera's room to 1,200 along x: in the lamp's light.
        let shape = |min: f32, max: f32| (nvf_play::RefVisual(5), DrawClass::Object, GlobalTransform::IDENTITY, Aabb::from_min_max(Vec3::new(min, -10.0, -10.0), Vec3::new(max, 10.0, 10.0)));
        let wall = world.spawn(shape(400.0, 1200.0)).id();
        schedule.run(&mut world);
        assert!(world.get::<RoomHidden>(wall).is_none() && !unseen(&world, far));
        // A new lamp finds the wall that is there.
        let late = lamp(&mut world, 1400.0, 300.0);
        (0..3).for_each(|_| schedule.run(&mut world));
        assert!(world.get::<LampRooms>(late).is_some() && !unseen(&world, late));
    }

    #[test]
    fn a_lamp_that_moves_is_followed_and_then_always_lit() {
        let (mut world, mut schedule) = world(false);
        let e = lamp(&mut world, 1400.0, 300.0);
        (0..4).for_each(|_| schedule.run(&mut world));
        assert!(unseen(&world, e));
        *world.get_mut::<GlobalTransform>(e).unwrap() = GlobalTransform::from_xyz(200.0, 0.0, 0.0);
        schedule.run(&mut world);
        assert!(!unseen(&world, e), "in the camera's room in the same frame");
        world.get_mut::<PointLight>(e).unwrap().range = 100.0;
        *world.get_mut::<GlobalTransform>(e).unwrap() = GlobalTransform::from_xyz(1400.0, 0.0, 0.0);
        schedule.run(&mut world);
        assert!(unseen(&world, e));
        for i in 0..20 {
            *world.get_mut::<GlobalTransform>(e).unwrap() = GlobalTransform::from_xyz(1400.0 + i as f32, 0.0, 0.0);
            schedule.run(&mut world);
        }
        assert!(!unseen(&world, e), "always moving: always lit");
    }

    #[test]
    fn leaving_the_rooms_or_the_switch_lights_every_lamp() {
        let (mut world, mut schedule) = world(false);
        let e = lamp(&mut world, 1400.0, 300.0);
        (0..4).for_each(|_| schedule.run(&mut world));
        assert!(unseen(&world, e));
        world.insert_resource(RoomLamps { off: true });
        schedule.run(&mut world);
        assert!(!unseen(&world, e));
        world.insert_resource(RoomLamps { off: false });
        schedule.run(&mut world);
        assert!(unseen(&world, e));
        // Turned off by a script while out of view, and lit again in another place.
        world.entity_mut(e).remove::<PointLight>();
        schedule.run(&mut world);
        world.resource_mut::<Rooms>().forget();
        world.entity_mut(e).insert(PointLight { range: 300.0, ..default() });
        schedule.run(&mut world);
        assert!(!unseen(&world, e));
    }
}
