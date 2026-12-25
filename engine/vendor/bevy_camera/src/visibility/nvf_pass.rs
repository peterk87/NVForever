//! NVForever: the visibility loops over every object of the world, as one pass of one thread.
//!
//! Bevy walks all objects four times a frame, each time on the compute pool: the reset of
//! [`ViewVisibility`], the distance ranges, the test against each camera, and the search for what
//! has just been hidden. On a processor with few cores the threads take longer to wake than two of
//! the loops take, and the main thread, once it waits for the pool, may be handed the render
//! thread's queued work and come back a millisecond later.
//!
//! Here the reset and the search are plain loops over bytes, and the ranges and the cameras are
//! done together ([`NvfPass::run`]): sixteen neighbours at a time where they stand still and are
//! all in view or all out of it ([`super::nvf_groups`]), else object by object. What the cameras
//! list, what is marked visible, what is marked changed and the table of ranges are the same.

use super::nvf_order::NvfOrder;
use super::nvf_groups::{Group, Groups, NvfStill, NvfTicks, Planes, Rows, Sight, GROUP, ROUNDING};
use super::*;
use bevy_ecs::change_detection::{ContiguousRef, Tick};
use bevy_ecs::nvf_share::share;
use bevy_math::Vec3A;
use std::{sync::Mutex, time::Instant};

fn env_is(name: &str, value: &str) -> bool {
    std::env::var(name).is_ok_and(|v| v.trim() == value)
}

/// NVForever: switches the visibility loops to one pass of one thread, and says what they cost.
/// Without this resource, or with `on` false, the original systems run.
#[derive(Resource, Debug, Default)]
pub struct NvfVisibilityPass {
    /// Use the single pass.
    pub on: bool,
    /// Time the loops into `stats`, whichever are used.
    pub measure: bool,
    /// What they cost since somebody last took this.
    pub stats: NvfVisibilityStats,
    /// [`check_visibility_ranges`] did the cameras' part of this frame as well.
    done: bool,
    /// Without the groups ([`Self::ask_each_object`]), for one frame.
    each: bool,
    /// Without the groups, always.
    pub no_groups: bool,
    /// Rows that a thread takes at a time ([`Self::piece_of`]), a multiple of 64. 0: as many as
    /// is good. `usize::MAX`: one thread does it all.
    pub piece: usize,
    groups: Groups,
}

/// NVForever: time spent in the visibility loops on the thread that runs the systems.
#[derive(Debug, Default)]
pub struct NvfVisibilityStats {
    /// Frames counted here.
    pub frames: u32,
    /// The reset of [`ViewVisibility`], in nanoseconds.
    pub reset_ns: u64,
    /// The distance ranges and the cameras.
    pub check_ns: u64,
    /// The search for what has just been hidden.
    pub hidden_ns: u64,
    /// The most that all of them took in one frame.
    pub worst_ns: u64,
    /// Objects gone past, whatever the outcome.
    pub objects: u64,
    /// Tests of one object against one camera.
    pub tested: u64,
    /// Objects that a group's answer spared such a test.
    pub spared: u64,
    /// The parts in which threads took the objects.
    pub pieces: u64,
    frame_ns: u64,
}

impl NvfVisibilityPass {
    /// On, unless `NVF_VISIBILITY_PASS=0`; `NVF_VISIBILITY_GROUPS=0` asks object by object,
    /// `NVF_VISIBILITY_SHARE=0` has one thread do it all.
    /// `NVF_LESS_CPU_STATS=1` measures.
    pub fn from_env() -> Self {
        Self {
            on: !env_is("NVF_VISIBILITY_PASS", "0"),
            no_groups: env_is("NVF_VISIBILITY_GROUPS", "0"),
            piece: if env_is("NVF_VISIBILITY_SHARE", "0") { usize::MAX } else { 0 },
            measure: env_is("NVF_LESS_CPU_STATS", "1"),
            ..Default::default()
        }
    }

    /// For whoever writes a [`VisibilityRange`], an [`Aabb`] or a [`GlobalTransform`] for this
    /// frame's culling alone, past change detection: the next walk trusts nothing it knows of
    /// the last.
    pub fn ask_each_object(&mut self) {
        self.each = true;
    }

    /// What this frame's walk knows of the objects of a table, all of `entities`. None if it does
    /// not know any.
    pub fn still(&self, entities: &[Entity]) -> Option<NvfStill<'_>> {
        self.groups.still(entities).filter(|_| self.on && !self.no_groups)
    }

    /// How many rows a thread takes at a time, if there are `objects` in all: a multiple of 64.
    pub fn piece_of(&self, objects: usize) -> usize {
        let piece = if self.piece == 0 { PIECE } else { self.piece };
        if objects / FEW < piece { objects.next_multiple_of(TOGETHER).max(TOGETHER) } else { piece }
    }

    /// Takes back the mark that this frame's cameras are done.
    pub(super) fn take_done(&mut self) -> bool {
        core::mem::take(&mut self.done)
    }
}

/// The time now, if somebody measures.
pub(super) fn clock(pass: Option<&NvfVisibilityPass>) -> Option<Instant> {
    pass.filter(|pass| pass.measure).map(|_| Instant::now())
}

/// Adds the time since `started` to one part of the stats.
pub(super) fn add_time(
    pass: Option<&mut NvfVisibilityPass>,
    started: Option<Instant>,
    part: impl FnOnce(&mut NvfVisibilityStats) -> &mut u64,
) {
    if let (Some(pass), Some(started)) = (pass, started) {
        let ns = started.elapsed().as_nanos() as u64;
        *part(&mut pass.stats) += ns;
        pass.stats.frame_ns += ns;
    }
}

/// The last loop of a frame is done.
pub(super) fn end_frame(pass: Option<&mut NvfVisibilityPass>) {
    if let Some(stats) = pass.filter(|pass| pass.measure).map(|pass| &mut pass.stats) {
        stats.frames += 1;
        stats.worst_ns = stats.worst_ns.max(core::mem::take(&mut stats.frame_ns));
    }
}

/// The rows of a table that are looked at together.
const TOGETHER: usize = 64;

/// A bit for each of up to [`TOGETHER`] rows.
#[inline(always)]
fn bits<T>(rows: &[T], is: impl Fn(&T) -> bool) -> u64 {
    let (eights, rest) = rows.as_chunks::<8>();
    // Eight bytes of 0 or 1: the product has the first in bit 56, the last in bit 63.
    let eight = |rows: &[T; 8]| {
        let mut bytes = [0; 8];
        for (byte, row) in bytes.iter_mut().zip(rows) {
            *byte = u8::from(is(row));
        }
        u64::from_le_bytes(bytes).wrapping_mul(0x0102_0408_1020_4080) >> 56
    };
    let bits = eights.iter().enumerate().fold(0, |bits, (nth, rows)| bits | (eight(rows) << (nth * 8)));
    let first = eights.len() * 8;
    rest.iter().enumerate().fold(bits, |bits, (nth, row)| bits | (u64::from(is(row)) << (first + nth)))
}

/// A bit for each row of a group.
const ALL: u64 = (1 << GROUP) - 1;

/// [`reset_view_visibility`] on this thread: a loop over bytes, a table at a time. False if the
/// world does not keep them in tables.
pub(super) fn reset(query: &mut Query<&mut ViewVisibility, Without<NoCpuCulling>>) -> bool {
    let Ok(tables) = query.contiguous_iter_mut() else {
        return false;
    };
    for mut table in tables {
        for view_visibility in table.bypass_change_detection() {
            view_visibility.update();
        }
    }
    true
}

/// [`mark_newly_hidden_entities_invisible`] on this thread. Most frames hide a handful of
/// objects, so [`TOGETHER`] of them are asked at a time whether there is one among them.
pub(super) fn hide(query: &mut Query<&mut ViewVisibility, Without<NoCpuCulling>>) -> bool {
    let Ok(tables) = query.contiguous_iter_mut() else {
        return false;
    };
    for mut table in tables {
        let rows = table.as_ref().len();
        for start in (0..rows).step_by(TOGETHER) {
            let end = (start + TOGETHER).min(rows);
            let any = table.as_ref()[start..end]
                .iter()
                .fold(false, |any, v| any | v.was_visible_now_hidden());
            if !any {
                continue;
            }
            for row in start..end {
                if table.as_ref()[row].was_visible_now_hidden() {
                    table.bypass_change_detection()[row] = ViewVisibility::HIDDEN;
                    table.mark_changed(row);
                }
            }
        }
    }
    true
}

/// What the single pass needs beside the parameters of [`check_visibility_ranges`].
#[derive(bevy_ecs::system::SystemParam)]
pub struct NvfPass<'w, 's> {
    pub(super) state: Option<ResMut<'w, NvfVisibilityPass>>,
    views: Query<
        'w,
        's,
        (
            Entity,
            &'static mut VisibleEntities,
            &'static Frustum,
            Option<&'static RenderLayers>,
            &'static Camera,
            Has<NoCpuCulling>,
        ),
    >,
    objects: Query<
        'w,
        's,
        (
            Entity,
            &'static InheritedVisibility,
            &'static mut ViewVisibility,
            Option<Ref<'static, VisibilityClass>>,
            Option<&'static RenderLayers>,
            Option<Ref<'static, Aabb>>,
            Option<&'static Sphere>,
            Ref<'static, GlobalTransform>,
            Has<NoFrustumCulling>,
            Option<Ref<'static, VisibilityRange>>,
        ),
        Without<NoCpuCulling>,
    >,
    /// Objects with a range that `objects` leaves out.
    others: Query<
        'w,
        's,
        (Entity, &'static GlobalTransform, Option<&'static Aabb>, &'static VisibilityRange),
        (Without<NoCpuCulling>, Or<(Without<ViewVisibility>, Without<InheritedVisibility>)>),
    >,
    /// Every class but `Mesh3d` that was ever visible: each view keeps a list of it.
    classes: Local<'s, Vec<TypeId>>,
    order: Local<'s, NvfOrder>,
    found: Local<'s, Vec<Found>>,
}

/// What a camera goes by, for the threads that look at objects.
struct Eye<'a> {
    frustum: &'a Frustum,
    planes: Planes,
    layers: &'a RenderLayers,
    /// Whether `layers` has the one of the objects that name none.
    default_layer: bool,
    range_mask: u32,
    no_culling: bool,
}

/// An active camera, resolved once for all objects.
pub(super) struct View<'a> {
    eye: Eye<'a>,
    entities: Mut<'a, VisibleEntities>,
    /// The list of `Mesh3d` out of `entities`: nearly everything goes there.
    meshes: Vec<Entity>,
}

impl<'a> View<'a> {
    pub(super) fn new(
        frustum: &'a Frustum,
        layers: &'a RenderLayers,
        range_mask: u32,
        no_culling: bool,
        mut entities: Mut<'a, VisibleEntities>,
    ) -> Self {
        entities.clear_all();
        let meshes = core::mem::take(entities.get_mut(TypeId::of::<Mesh3d>()));
        let default_layer = layers.intersects(<&RenderLayers>::default());
        let eye = Eye { frustum, planes: Planes::new(frustum), layers, default_layer, range_mask, no_culling };
        Self { eye, entities, meshes }
    }

    #[cfg(test)]
    pub(super) fn sees_box(&self, aabb: &Aabb, transform: &GlobalTransform) -> bool {
        self.eye.sees_box(aabb, transform)
    }
}

impl Eye<'_> {
    /// [`camera_accepts_box`], decided from the distances to all planes at once where that is
    /// clear, which is nearly always.
    #[inline]
    fn sees_box(&self, aabb: &Aabb, transform: &GlobalTransform) -> bool {
        let affine = transform.affine();
        let center = affine.transform_point3a(aabb.center);
        let [x, y, z, d] = self.planes.four;
        let four = x * center.x + y * center.y + z * center.z + d;
        let near = self.planes.near.dot(center.extend(1.0));
        let nearest = four.min_element().min(near);
        // The sum of four products is off by a few times 6e-8 of what goes into it: these normals
        // have length 1. An answer closer than a hundred times that is left to the exact test.
        let size = center.abs().element_sum() + self.planes.reach;
        let unsure = size * ROUNDING;
        if nearest > unsure && aabb.half_extents.cmpge(Vec3A::ZERO).all() {
            // The centre is inside: no radius can put the box outside.
            return true;
        }
        if nearest + transform.radius_vec3a(aabb.half_extents) < -unsure {
            return false;
        }
        camera_accepts_box(self.frustum, aabb, transform)
    }
}

/// The columns of a table that are only read.
struct Table<'a> {
    entities: &'a [Entity],
    inherited: &'a [InheritedVisibility],
    classes: Option<&'a [VisibilityClass]>,
    layers: Option<&'a [RenderLayers]>,
    aabbs: Option<&'a [Aabb]>,
    spheres: Option<&'a [Sphere]>,
    transforms: &'a [GlobalTransform],
    ranges: Option<&'a [VisibilityRange]>,
    no_frustum_culling: bool,
    ticks: [Option<NvfTicks<'a>>; 4],
    now: Tick,
}

/// Rows of one table, for one thread.
struct Stretch<'a> {
    table: usize,
    /// The first of them, a multiple of [`TOGETHER`].
    first: usize,
    seen: &'a mut [ViewVisibility],
    /// None, if groups do not answer for this table.
    groups: &'a mut [Group],
}

/// As many rows go to a thread at a time: some 15 µs. [design]
const PIECE: usize = 16 * TOGETHER;
/// With less than this many pieces to do, nobody is woken for them. [design]
const FEW: usize = 8;

/// What a thread found in the rows of a piece, in their order.
#[derive(Default)]
struct Found {
    /// The `Mesh3d` that each view sees.
    meshes: SmallVec<[Vec<Entity>; 4]>,
    /// What views see of other classes, with the number of the view.
    others: Vec<(usize, TypeId, Entity)>,
    /// Visible now and not in the last frame: table and row.
    changed: Vec<(usize, usize)>,
    /// In range of these views, and not in the part of the table that threads can share.
    ranges: Vec<(Entity, u32)>,
    tested: u32,
    spared: u32,
}

impl NvfPass<'_, '_> {
    pub(super) fn on(&self) -> bool {
        // A component that keeps entities out of queries and lies in a sparse set leaves no
        // table that could be gone over as a whole.
        self.state.as_ref().is_some_and(|state| state.on) && self.objects.contiguous_iter().is_ok()
    }

    /// The ranges and [`check_visibility_cpu_culling`] in one walk over the objects. `eyes` are
    /// the places the ranges are measured from, with the bits of the views there.
    ///
    /// This thread begins at the first table; pool threads that have time take some of the rows
    /// ([`bevy_ecs::nvf_share`]). What each found is put together in the order of the rows.
    pub(super) fn run(&mut self, ranges: &mut VisibleEntityRanges, eyes: &[(Vec3A, u32)]) {
        let mut views: SmallVec<[View; 4]> = SmallVec::new();
        for (view, entities, frustum, layers, camera, no_culling) in &mut self.views {
            if !camera.is_active {
                continue;
            }
            views.push(View::new(
                frustum,
                layers.unwrap_or_default(),
                ranges.view_mask(view),
                no_culling,
                entities,
            ));
        }

        for (entity, transform, aabb, range) in &self.others {
            let near = range_bits(eyes, transform, aabb, range);
            if near != 0 {
                ranges.set(entity, near);
            }
        }
        let (each, measure, mut groups_of) = self.state.as_mut().map_or_else(Default::default, |state| {
            let each = core::mem::take(&mut state.each) || state.no_groups;
            (each, state.measure, core::mem::take(&mut state.groups))
        });
        groups_of.begin();
        let mut objects = 0;
        let (mut tables, mut seens, mut groups) = (Vec::new(), Vec::new(), Vec::new());
        let columns = self.objects.contiguous_iter_mut();
        for (
            entities,
            inherited,
            seen,
            classes,
            layers,
            aabbs,
            spheres,
            transforms,
            no_frustum_culling,
            object_ranges,
        ) in columns.expect("all of these are kept in tables")
        {
            objects += entities.len();
            // Groups answer for what has a box, and either is culled by it or has a range.
            let grouped = aabbs.is_some() && !each && (!no_frustum_culling || object_ranges.is_some());
            groups.push(grouped.then(|| groups_of.take(entities, object_ranges.is_some())));
            tables.push(Table {
                entities,
                inherited,
                layers,
                spheres,
                no_frustum_culling,
                now: seen.this_run_tick(),
                ticks: [
                    Some(NvfTicks::of(&transforms)),
                    aabbs.as_ref().map(NvfTicks::of),
                    object_ranges.as_ref().map(NvfTicks::of),
                    classes.as_ref().map(NvfTicks::of),
                ],
                transforms: transforms.into_inner(),
                classes: classes.map(ContiguousRef::into_inner),
                aabbs: aabbs.map(ContiguousRef::into_inner),
                ranges: object_ranges.map(ContiguousRef::into_inner),
            });
            seens.push(seen);
        }

        let piece = self.state.as_ref().map_or(PIECE, |state| state.piece_of(objects));
        let mut stretches = Vec::with_capacity(tables.len() + objects / piece);
        for (table, (seen, groups)) in seens.iter_mut().zip(&mut groups).enumerate() {
            let mut groups = groups.as_mut().map_or(&mut [][..], |(_, groups)| groups).chunks_mut(piece / GROUP);
            for (nth, seen) in seen.bypass_change_detection().chunks_mut(piece).enumerate() {
                stretches.push(Stretch { table, first: nth * piece, seen, groups: groups.next().unwrap_or_default() });
            }
        }
        let many = (objects / piece).max(1);
        if self.found.len() < many {
            self.found.resize_with(many, Default::default);
        }
        let found = &mut self.found[..many];
        for found in found.iter_mut() {
            found.meshes.resize_with(views.len().max(found.meshes.len()), Vec::new);
        }
        {
            let seers: SmallVec<[&Eye; 4]> = views.iter().map(|view| &view.eye).collect();
            let (tables, ranges) = (&tables[..], &*ranges);
            let walk = |stretches: &mut [Stretch], found: &mut Found| {
                for stretch in stretches {
                    look(&tables[stretch.table], stretch, &seers, eyes, ranges, found);
                }
            };
            if let [found] = found {
                walk(&mut stretches, found);
            } else {
                // Whole stretches, until a piece has its share of the rows.
                let mut pieces = Vec::with_capacity(many);
                let (mut rest, mut rows_left) = (&mut stretches[..], objects);
                for (nth, found) in found.iter_mut().enumerate() {
                    let share = rows_left.div_ceil(many - nth);
                    let (mut count, mut rows) = (0, 0);
                    while rows < share && count < rest.len() {
                        rows += rest[count].seen.len();
                        count += 1;
                    }
                    rows_left -= rows;
                    let these;
                    (these, rest) = rest.split_at_mut(count);
                    pieces.push(Mutex::new((these, found)));
                }
                share(many, |nth| {
                    // Each is taken once: nobody waits here.
                    let (stretches, found) = &mut *pieces[nth].lock().unwrap();
                    walk(stretches, found);
                });
            }
        }

        let (mut tested, mut spared) = (0, 0);
        for found in found {
            for (view, meshes) in views.iter_mut().zip(&mut found.meshes) {
                view.meshes.append(meshes);
            }
            for (view, class, entity) in found.others.drain(..) {
                views[view].entities.push(entity, class);
                if !self.classes.contains(&class) {
                    self.classes.push(class);
                }
            }
            for (table, row) in found.changed.drain(..) {
                seens[table].mark_changed(row);
            }
            for (entity, near) in found.ranges.drain(..) {
                ranges.set(entity, near);
            }
            tested += core::mem::take(&mut found.tested);
            spared += core::mem::take(&mut found.spared);
        }
        for (at, groups) in groups.into_iter().flatten() {
            groups_of.give(at, groups);
        }

        for mut view in views {
            *view.entities.get_mut(TypeId::of::<Mesh3d>()) = view.meshes;
            for &class in self.classes.iter() {
                view.entities.get_mut(class);
            }
            // The renderer compares each list with the last frame's, in order.
            for list in view.entities.entities.values_mut() {
                self.order.sort(list);
            }
        }
        if let Some(state) = &mut self.state {
            state.done = true;
            state.groups = groups_of;
            if measure {
                state.stats.objects += objects as u64;
                state.stats.pieces += many as u64;
                state.stats.tested += u64::from(tested);
                state.stats.spared += u64::from(spared);
            }
        }
    }
}

/// The rows of a stretch against all cameras and all ranges.
fn look(
    table: &Table,
    stretch: &mut Stretch,
    views: &[&Eye],
    eyes: &[(Vec3A, u32)],
    ranges: &VisibleEntityRanges,
    found: &mut Found,
) {
    let &Table { entities, inherited, classes, layers, aabbs, spheres, transforms, ranges: object_ranges, .. } = table;
    let mut groups = stretch.groups.chunks_mut(TOGETHER / GROUP);
    let end = stretch.first + stretch.seen.len();
    for start in (stretch.first..end).step_by(TOGETHER) {
        let rows = start..(start + TOGETHER).min(end);
        let groups = groups.next().unwrap_or_default();
        // A bit for each row that a camera may still see.
        let mut left = bits(&inherited[rows.clone()], |v| v.get());
        // The table of ranges covers hidden objects too, and views that are not active.
        if left == 0 && object_ranges.is_none() {
            groups.iter_mut().for_each(Group::forget);
            continue;
        }
        let mut known = [None; TOGETHER / GROUP];
        if let Some(aabbs) = aabbs {
            for ((known, group), start) in known.iter_mut().zip(groups).zip(rows.clone().step_by(GROUP)) {
                let rows = start..(start + GROUP).min(rows.end);
                let these = Rows {
                    entities: &entities[rows.clone()],
                    transforms: &transforms[rows.clone()],
                    aabbs: &aabbs[rows.clone()],
                    ranges: object_ranges.map(|ranges| &ranges[rows.clone()]),
                    classes: classes.map(|classes| &classes[rows.clone()]),
                    ticks: &table.ticks,
                };
                *known = group.check(these, start, table.now);
            }
        }
        // The views each object is in range of; the same for a whole group where that says so.
        let mut near = [0; TOGETHER];
        let mut near_all = [None; TOGETHER / GROUP];
        if let Some(object_ranges) = object_ranges {
            let mut in_range = 0;
            for (nth, near) in near.as_chunks_mut::<GROUP>().0.iter_mut().enumerate() {
                let first = start + nth * GROUP;
                if first >= rows.end {
                    break;
                }
                let these = first..(first + GROUP).min(rows.end);
                let ask = |row: usize| {
                    let aabb = aabbs.map(|aabbs| &aabbs[row]);
                    range_bits(eyes, &transforms[row], aabb, &object_ranges[row])
                };
                if let Some(group) = known[nth] {
                    near_all[nth] = group.range_bits(eyes);
                    if let Some(all) = near_all[nth] {
                        if all != 0 {
                            near.fill(all);
                            in_range |= (ALL >> (GROUP - these.len())) << (nth * GROUP);
                        }
                        continue;
                    }
                    let mut unclear = group.range_bits_each(eyes, near);
                    while unclear != 0 {
                        let at = unclear.trailing_zeros() as usize;
                        unclear &= unclear - 1;
                        if at < these.len() {
                            near[at] = ask(first + at);
                        }
                    }
                } else {
                    for (row, near) in these.clone().zip(near.iter_mut()) {
                        *near = ask(row);
                    }
                }
                in_range |= bits(&near[..these.len()], |&near| near != 0) << (nth * GROUP);
            }
            left &= in_range;
            while in_range != 0 {
                let at = in_range.trailing_zeros() as usize;
                in_range &= in_range - 1;
                if !ranges.set_shared(entities[start + at], near[at]) {
                    found.ranges.push((entities[start + at], near[at]));
                }
            }
            if left == 0 {
                continue;
            }
        }

        let mut visible = 0_u64;
        for (nth_view, view) in views.iter().enumerate() {
            let meshes = &mut found.meshes[nth_view];
            let mut rest = left;
            if object_ranges.is_some() {
                let mask = view.range_mask;
                for (nth, (near, all)) in near.as_chunks::<GROUP>().0.iter().zip(near_all).enumerate() {
                    let within = match all {
                        Some(all) => if all & mask != 0 { ALL } else { 0 },
                        None => bits(near, |&near| near & mask != 0),
                    };
                    rest &= !((!within & ALL) << (nth * GROUP));
                }
            }
            if let Some(layers) = layers {
                rest &= bits(&layers[rows.clone()], |layers| view.layers.intersects(layers));
            } else if !view.default_layer {
                continue;
            }
            if !table.no_frustum_culling && !view.no_culling {
                let mut ask = rest;
                for (nth, group) in known.iter().enumerate() {
                    let these = ALL << (nth * GROUP);
                    let Some(group) = group.filter(|_| ask & these != 0) else {
                        continue;
                    };
                    let (seen, unclear) = match view.planes.see(group) {
                        Sight::All => (ALL, 0),
                        Sight::Nothing => (0, 0),
                        Sight::Unclear => {
                            let (seen, unclear) = view.planes.see_each(group);
                            (u64::from(seen), u64::from(unclear))
                        }
                    };
                    let unclear = unclear << (nth * GROUP);
                    found.spared += (ask & these & !unclear).count_ones();
                    rest &= !these | (seen << (nth * GROUP)) | unclear;
                    ask &= !these | unclear;
                }
                found.tested += ask.count_ones();
                while ask != 0 {
                    let at = ask.trailing_zeros() as usize;
                    ask &= ask - 1;
                    let row = start + at;
                    let accepted = if let Some(aabbs) = aabbs {
                        view.sees_box(&aabbs[row], &transforms[row])
                    } else if let Some(spheres) = spheres {
                        view.frustum.intersects_sphere(&spheres[row], false)
                    } else {
                        true
                    };
                    rest &= !(u64::from(!accepted) << at);
                }
            }
            visible |= rest;
            let Some(classes) = classes else { continue };
            for (nth, group) in known.iter().enumerate() {
                let first = start + nth * GROUP;
                let mut these = rest >> (nth * GROUP) & ALL;
                if group.is_some_and(|group| group.meshes) {
                    if these == ALL {
                        meshes.extend_from_slice(&entities[first..first + GROUP]);
                        continue;
                    }
                    while these != 0 {
                        meshes.push(entities[first + these.trailing_zeros() as usize]);
                        these &= these - 1;
                    }
                    continue;
                }
                while these != 0 {
                    let row = first + these.trailing_zeros() as usize;
                    these &= these - 1;
                    for &class in classes[row].iter() {
                        if class == TypeId::of::<Mesh3d>() {
                            meshes.push(entities[row]);
                        } else {
                            found.others.push((nth_view, class, entities[row]));
                        }
                    }
                }
            }
        }

        // `SetViewVisibility::set_visible` for each of them. Most were visible in the last frame
        // too, and are not marked changed.
        while visible != 0 {
            let row = start + visible.trailing_zeros() as usize;
            visible &= visible - 1;
            let seen_now = &mut stretch.seen[row - stretch.first].0;
            let before = *seen_now;
            *seen_now |= 1;
            if before & 0b11 == 0 {
                found.changed.push((stretch.table, row));
            }
        }
    }
}

/// NVForever: skinned meshes whose joints stayed where they were keep their box
/// ([`update_skinned_mesh_bounds`]). Without this resource, or with `on` false, every box is
/// worked out and written every frame.
#[derive(Resource, Debug, Default)]
pub struct NvfStillSkins {
    /// Leave the still ones alone.
    pub on: bool,
    /// Time the system into `stats`, whichever way it works.
    pub measure: bool,
    /// What it did since somebody last took this.
    pub stats: NvfStillSkinsStats,
    /// Boxes worked out in the last frame.
    pub(super) last: u32,
}

/// NVForever: what [`NvfStillSkins`] saved.
#[derive(Debug, Default)]
pub struct NvfStillSkinsStats {
    /// Frames counted here.
    pub frames: u32,
    /// Skinned meshes, summed over the frames.
    pub skins: u64,
    /// Boxes worked out.
    pub worked_out: u64,
    /// Time of the whole system, in nanoseconds.
    pub ns: u64,
    /// The most it took in one frame.
    pub worst_ns: u64,
}

/// With more boxes than this to work out (as many as in the last frame, that is), the pool is
/// asked to help.
pub(super) const FEW_SKINS: u32 = 64;

impl NvfStillSkins {
    /// On, unless `NVF_STILL_SKINS=0`. `NVF_LESS_CPU_STATS=1` measures.
    pub fn from_env() -> Self {
        Self {
            on: !env_is("NVF_STILL_SKINS", "0"),
            measure: env_is("NVF_LESS_CPU_STATS", "1"),
            ..Default::default()
        }
    }
}

/// Whether a joint that has vertices moved since the last run. A joint that is missing counts, so
/// that the box is worked out, and left as it is, as before.
pub(super) fn joints_changed(
    mesh: &Mesh,
    skinned_mesh: &SkinnedMesh,
    joints: &Query<Ref<GlobalTransform>>,
) -> bool {
    mesh.skinned_mesh_bounds().is_some_and(|bounds| {
        bounds
            .aabb_index_to_joint_index
            .iter()
            .filter_map(|joint| skinned_mesh.joints.get(joint.0 as usize))
            .any(|&joint| joints.get(joint).map_or(true, |at| at.is_changed()))
    })
}
