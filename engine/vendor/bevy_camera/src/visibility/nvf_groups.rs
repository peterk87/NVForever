//! NVForever: what is known about sixteen neighbouring objects of a table until one of them
//! changes, so that a camera or a distance can be answered for all of them at once.
//!
//! Most of the world stands still, and what was streamed in together lies together: of the
//! objects in one place all are behind the camera, or all in front of it. [`Group::check`]
//! finds out by the change ticks whether the rows are the ones of the last frame, untouched.
//! A group that is partly in view has its objects' boxes side by side ([`Each`]), for one plane
//! and all of them in a step. The answers leave a margin for rounding, and where they are not
//! clear the object itself is asked, so the outcome is the exact tests'.

use super::*;
use bevy_ecs::change_detection::{ContiguousRef, Tick};
use bevy_math::{Affine3A, Vec3A, Vec4};
use core::ops::Range;

/// The rows of a table that share their boxes.
pub(super) const GROUP: usize = 16;

/// A coordinate that is no place in a world. [design: far below where squares overflow]
const FAR: f32 = 1.0e15;

/// Rounding, as a share of the numbers that went in: a hundred times what the sums here are off
/// by, a few times 6e-8.
pub(super) const ROUNDING: f32 = 1.0e-5;

/// A box along the world's axes.
#[derive(Clone, Copy, Default)]
struct Span {
    center: Vec3A,
    half: Vec3A,
}

/// Collects the corners of a [`Span`].
struct Corners {
    min: Vec3A,
    max: Vec3A,
}

impl Corners {
    const NONE: Self = Self { min: Vec3A::INFINITY, max: Vec3A::NEG_INFINITY };

    fn add(&mut self, center: Vec3A, half: Vec3A) {
        self.min = self.min.min(center - half);
        self.max = self.max.max(center + half);
    }

    fn span(&self) -> Span {
        Span { center: (self.min + self.max) * 0.5, half: (self.max - self.min) * 0.5 }
    }
}

/// A number of each object.
type Row = [f32; GROUP];

/// The objects of a group one by one, a coordinate of all of them in each [`Row`]: what is
/// left of their transforms, boxes and ranges for the tests.
#[derive(Clone)]
#[repr(align(64))]
struct Each {
    /// The box around each, along the world's axes: its middle and its half size.
    center: [Row; 3],
    half: [Row; 3],
    /// Where the distance is measured from.
    place: [Row; 3],
    /// The distances at which it comes into range and leaves it.
    start: Row,
    end: Row,
    /// The root of [`nvf_radius_sq`].
    radius: Row,
}

impl Each {
    const NONE: Self = Self {
        center: [[0.0; GROUP]; 3],
        half: [[0.0; GROUP]; 3],
        place: [[0.0; GROUP]; 3],
        start: [0.0; GROUP],
        end: [0.0; GROUP],
        radius: [0.0; GROUP],
    };

    fn put(of: &mut [Row; 3], row: usize, v: Vec3A) {
        for (of, v) in of.iter_mut().zip(v.to_array()) {
            of[row] = v;
        }
    }
}

/// The smaller one, by the one comparison that a processor does for several at once.
#[inline(always)]
fn less(a: f32, b: f32) -> f32 {
    if a < b { a } else { b }
}

/// A bit for each row of a group.
#[inline(always)]
fn mask(is: impl Fn(usize) -> bool) -> u32 {
    (0..GROUP).fold(0, |bits, row| bits | (u32::from(is(row)) << row))
}

/// The columns that [`Group`] stands for, one row range of a table.
#[derive(Clone)]
pub(super) struct Rows<'a> {
    pub entities: &'a [Entity],
    pub transforms: &'a [GlobalTransform],
    pub aabbs: &'a [Aabb],
    pub ranges: Option<&'a [VisibilityRange]>,
    pub classes: Option<&'a [VisibilityClass]>,
    /// The change ticks of all of these, for the whole table.
    pub ticks: &'a [Option<NvfTicks<'a>>; 4],
}

/// NVForever: when the values of a table's column changed.
#[derive(Clone, Copy)]
pub struct NvfTicks<'a> {
    each: &'a [Tick],
    /// The newest of them, or newer.
    newest: Option<Tick>,
}

impl<'a> NvfTicks<'a> {
    /// Those of a column.
    #[inline]
    pub fn of<T>(column: &ContiguousRef<'a, T>) -> Self {
        Self { each: column.changed_ticks_slice(), newest: column.summary_tick() }
    }

    /// Whether one of the `rows` is newer than `at`, seen from `now`. Nearly always the column
    /// has nothing newer at all, and its ticks need not be read.
    #[inline(always)]
    fn newer(&self, rows: Range<usize>, at: Tick, now: Tick) -> bool {
        self.newest.is_none_or(|newest| any_newer(&[newest], at, now)) && any_newer(&self.each[rows], at, now)
    }
}

/// Sixteen rows, or what a table has left at its end.
#[derive(Clone)]
#[repr(align(64))]
pub(super) struct Group {
    entities: [Entity; GROUP],
    /// Around the objects' centres.
    centers: Span,
    /// Around the objects.
    whole: Span,
    /// Around the places their distances are measured from.
    places: Span,
    /// The smallest and the largest distance at which one of them comes into range.
    starts: [f32; 2],
    /// The smallest and the largest at which one leaves it.
    ends: [f32; 2],
    /// Nothing had changed at this tick.
    at: Tick,
    /// How many of `entities` count. None: nothing is known.
    rows: u8,
    /// The boxes are those of the rows.
    known: bool,
    /// One of the rows has numbers that the quick answers do not hold for.
    odd: bool,
    /// Every object is a `Mesh3d` and of no other class.
    pub meshes: bool,
    /// The largest [`nvf_radius_sq`].
    largest: f32,
    each: Each,
}

impl Default for Group {
    fn default() -> Self {
        Self {
            entities: [Entity::PLACEHOLDER; GROUP],
            centers: Span::default(),
            whole: Span::default(),
            places: Span::default(),
            starts: [0.0; 2],
            ends: [0.0; 2],
            at: Tick::new(0),
            rows: 0,
            known: false,
            odd: false,
            meshes: false,
            largest: 0.0,
            each: Each::NONE,
        }
    }
}

/// Whether one of the ticks is newer than `at`, seen from `now`.
#[inline]
fn any_newer(ticks: &[Tick], at: Tick, now: Tick) -> bool {
    let age = |tick: Tick| now.get().wrapping_sub(tick.get());
    ticks.iter().fold(u32::MAX, |youngest, &tick| youngest.min(age(tick))) < age(at)
}

impl Group {
    /// The group, if its rows are those it was last asked about and nothing of them has changed
    /// since. Boxes are only worked out in the second such frame: what moves all the time has
    /// none made for it.
    #[inline]
    pub(super) fn check(&mut self, rows: Rows, first: usize, now: Tick) -> Option<&Self> {
        let count = rows.entities.len();
        let same = self.same(rows.entities, rows.ticks.iter().flatten(), first, now);
        self.at = now;
        if !same {
            self.entities[..count].copy_from_slice(rows.entities);
            self.rows = count as u8;
            self.known = false;
            return None;
        }
        if !self.known {
            self.look(rows);
        }
        (!self.odd).then_some(&*self)
    }

    /// These are the rows it was last asked about, and nothing of them has changed since.
    #[inline]
    fn same<'a>(
        &self,
        entities: &[Entity],
        mut ticks: impl Iterator<Item = &'a NvfTicks<'a>>,
        first: usize,
        now: Tick,
    ) -> bool {
        let others = |others, (a, b): (&Entity, &Entity)| others | (a.to_bits() ^ b.to_bits());
        usize::from(self.rows) == entities.len()
            && self.entities.iter().zip(entities).fold(0, others) == 0
            && !ticks.any(|ticks| ticks.newer(first..first + entities.len(), self.at, now))
    }

    /// Not asked this frame. Ticks can only be compared for some hours, so nothing is kept.
    #[inline]
    pub(super) fn forget(&mut self) {
        if self.rows != 0 {
            self.rows = 0;
        }
    }

    #[cold]
    #[inline(never)]
    fn look(&mut self, rows: Rows) {
        let [mut centers, mut whole, mut places] = [Corners::NONE; 3];
        let (mut starts, mut ends) = ([f32::INFINITY, f32::NEG_INFINITY], [f32::INFINITY, f32::NEG_INFINITY]);
        let widen = |[low, high]: &mut [f32; 2], v: f32| (*low, *high) = (low.min(v), high.max(v));
        (self.odd, self.largest) = (false, 0.0);
        for (row, (transform, aabb)) in rows.transforms.iter().zip(rows.aabbs).enumerate() {
            let affine = transform.affine();
            let (center, extents) = (affine.transform_point3a(aabb.center), aabb.half_extents);
            let axes = affine.matrix3;
            let half = axes.x_axis.abs() * extents.x + axes.y_axis.abs() * extents.y + axes.z_axis.abs() * extents.z;
            centers.add(center, Vec3A::ZERO);
            whole.add(center, half);
            let place = match rows.ranges.map(|ranges| &ranges[row]) {
                Some(range) => {
                    widen(&mut starts, range.start_margin.start);
                    widen(&mut ends, range.end_margin.end);
                    self.odd |= range.start_margin.start.is_nan() || range.end_margin.end.is_nan();
                    if range.use_aabb { center } else { affine.translation }
                }
                None => center,
            };
            places.add(place, Vec3A::ZERO);
            let radius_sq = nvf_radius_sq(&affine, extents);
            self.largest = self.largest.max(radius_sq);
            self.odd |= radius_sq.is_nan();
            Each::put(&mut self.each.center, row, center);
            Each::put(&mut self.each.half, row, half);
            Each::put(&mut self.each.place, row, place);
            self.each.radius[row] = radius_sq.sqrt();
            if let Some(range) = rows.ranges.map(|ranges| &ranges[row]) {
                (self.each.start[row], self.each.end[row]) = (range.start_margin.start, range.end_margin.end);
            }
            // Not a number is no less than something either.
            let near = |v: Vec3A| v.abs().cmplt(Vec3A::splat(FAR)).all();
            self.odd |= !(near(center) && near(half) && near(place) && extents.cmpge(Vec3A::ZERO).all());
        }
        self.meshes = rows.classes.is_some_and(|classes| {
            classes.iter().all(|classes| classes[..] == [TypeId::of::<Mesh3d>()])
        });
        (self.centers, self.whole, self.places) = (centers.span(), whole.span(), places.span());
        (self.starts, self.ends) = (starts, ends);
        self.known = true;
    }

    /// What [`range::range_bits`] says of each of them, if it is the same for all.
    #[inline]
    pub(super) fn range_bits(&self, eyes: &[(Vec3A, u32)]) -> Option<u32> {
        let mut near = 0;
        for &(eye, bits) in eyes {
            let Span { center, half } = self.places;
            let off = (eye - center).abs();
            let unsure = (eye.abs() + center.abs() + half).element_sum() * ROUNDING;
            let least = (off - half).max(Vec3A::ZERO).length() - unsure;
            let most = (off + half).length() + unsure;
            if least >= self.starts[1] && most < self.ends[0] {
                near |= bits;
            } else if !(most < self.starts[0] || least >= self.ends[1]) {
                return None;
            }
        }
        Some(near)
    }

    /// What [`range::range_bits`] says of each of them, into `near`, and a bit for each of which
    /// it is not clear.
    #[inline]
    pub(super) fn range_bits_each(&self, eyes: &[(Vec3A, u32)], near: &mut [u32; GROUP]) -> u32 {
        let mut unclear = 0;
        *near = [0; GROUP];
        let Each { place: [x, y, z], start, end, .. } = &self.each;
        for &(eye, bits) in eyes {
            let Span { center, half } = self.places;
            let unsure = (eye.abs() + center.abs() + half).element_sum() * ROUNDING;
            let mut far = [0.0; GROUP];
            for row in 0..GROUP {
                let (x, y, z) = (eye.x - x[row], eye.y - y[row], eye.z - z[row]);
                far[row] = (x * x + y * y + z * z).sqrt();
            }
            let within = mask(|row| (far[row] >= start[row] + unsure) & (far[row] < end[row] - unsure));
            let outside = mask(|row| (far[row] < start[row] - unsure) | (far[row] >= end[row] + unsure));
            for (row, near) in near.iter_mut().enumerate() {
                *near |= bits * (within >> row & 1);
            }
            unclear |= !(within | outside);
        }
        unclear & ((1 << GROUP) - 1)
    }
}

/// What a camera sees of a [`Group`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Sight {
    All,
    Nothing,
    /// Each has to be asked.
    Unclear,
}

/// The five planes a camera culls by, four of them side by side.
pub(super) struct Planes {
    /// The first four, one coordinate of all four in each.
    pub four: [Vec4; 4],
    /// The fifth, the near plane.
    pub near: Vec4,
    /// The longest distance of one of them from the origin.
    pub reach: f32,
}

impl Planes {
    pub(super) fn new(frustum: &Frustum) -> Self {
        let plane = |i: usize| frustum.half_spaces[i].normal_d();
        let side = |of: fn(Vec4) -> f32| Vec4::from_array([0, 1, 2, 3].map(|i| of(plane(i))));
        Self {
            four: [side(|p| p.x), side(|p| p.y), side(|p| p.z), side(|p| p.w)],
            near: plane(4),
            reach: (0..5).fold(0.0, |far: f32, i| far.max(plane(i).w.abs())),
        }
    }

    /// The distances of a box's centre from the planes, and how far the box reaches towards each.
    #[inline]
    fn distances(&self, Span { center, half }: &Span) -> ([Vec4; 2], [f32; 2]) {
        let [x, y, z, d] = self.four;
        let four = x * center.x + y * center.y + z * center.z + d;
        let reach = x.abs() * half.x + y.abs() * half.y + z.abs() * half.z;
        let normal = Vec3A::from_vec4(self.near);
        ([four, reach], [normal.dot(*center) + self.near.w, normal.abs().dot(*half)])
    }

    /// [`camera_accepts_box`] for all of a group, where that is clear.
    #[inline]
    pub(super) fn see(&self, group: &Group) -> Sight {
        let unsure = ((group.whole.center.abs() + group.whole.half).element_sum() + self.reach) * ROUNDING;
        let ([four, reach], [near, near_reach]) = self.distances(&group.whole);
        if (four + reach).cmplt(Vec4::splat(-unsure)).any() || near + near_reach < -unsure {
            // One plane has them all behind it, corners and all.
            return Sight::Nothing;
        }
        let ([four, reach], [near, near_reach]) = self.distances(&group.centers);
        if (four - reach).cmpgt(Vec4::splat(unsure)).all() && near - near_reach > unsure {
            // Every centre is inside: no radius can put the object outside.
            return Sight::All;
        }
        Sight::Unclear
    }

    /// [`camera_accepts_box`] for each of a group: a bit for each that is seen, and one for each
    /// of which it is not clear.
    #[inline]
    pub(super) fn see_each(&self, group: &Group) -> (u32, u32) {
        let unsure = ((group.whole.center.abs() + group.whole.half).element_sum() + self.reach) * ROUNDING;
        let Each { center: [x, y, z], half: [a, b, c], .. } = &group.each;
        // The distance of each middle from the plane it is nearest to, or farthest behind; and
        // the same of the corner that reaches farthest in front of that plane.
        let (mut middle, mut corner) = ([f32::INFINITY; GROUP], [f32::INFINITY; GROUP]);
        let [px, py, pz, pd] = self.four.map(|four| four.to_array());
        let near = self.near.to_array();
        for plane in 0..5 {
            let [nx, ny, nz, d] = if plane < 4 { [px[plane], py[plane], pz[plane], pd[plane]] } else { near };
            for row in 0..GROUP {
                let far = nx * x[row] + ny * y[row] + nz * z[row] + d;
                let reach = nx.abs() * a[row] + ny.abs() * b[row] + nz.abs() * c[row];
                middle[row] = less(far, middle[row]);
                corner[row] = less(far + reach, corner[row]);
            }
        }
        let seen = mask(|row| middle[row] > unsure);
        let unseen = mask(|row| corner[row] < -unsure);
        (seen, !(seen | unseen) & ((1 << GROUP) - 1))
    }
}

/// NVForever: the square of the radius that the sun's shadows go by to leave out what is small.
#[inline]
pub fn nvf_radius_sq(affine: &Affine3A, half_extents: Vec3A) -> f32 {
    let axes = affine.matrix3;
    let scale_sq =
        axes.x_axis.length_squared().max(axes.y_axis.length_squared()).max(axes.z_axis.length_squared());
    half_extents.length_squared() * scale_sq
}

/// NVForever: what the visibility pass of this frame knows about a table's objects, for whoever
/// culls them after it ([`NvfVisibilityPass::still`]).
pub struct NvfStill<'a>(&'a [Group]);

/// NVForever: the box along the world's axes around some objects, and the largest of them.
#[derive(Clone, Copy)]
pub struct NvfAround<'a> {
    /// The middle of the box.
    pub center: Vec3A,
    /// Half its size.
    pub half: Vec3A,
    /// The largest [`nvf_radius_sq`] among the objects.
    pub largest_radius_sq: f32,
    each: &'a Each,
}

impl NvfAround<'_> {
    /// A bit for each of the objects of which every corner is farther than `far` from the plane
    /// `normal`, `d`, on whichever side.
    #[inline]
    pub fn farther(&self, normal: Vec3A, d: f32, far: f32) -> u32 {
        let Each { center: [x, y, z], half: [a, b, c], .. } = self.each;
        let ([nx, ny, nz], [ax, ay, az]) = (normal.to_array(), normal.abs().to_array());
        mask(|row| {
            let middle = nx * x[row] + ny * y[row] + nz * z[row] + d;
            let reach = ax * a[row] + ay * b[row] + az * c[row];
            middle.abs() > far + reach
        })
    }

    /// A bit for each of the objects whose middle is farther from `place` than `far` and the root
    /// of its [`nvf_radius_sq`].
    #[inline]
    pub fn beyond(&self, place: Vec3A, far: f32) -> u32 {
        let Each { center: [x, y, z], radius, .. } = self.each;
        let far = far + self.unsure(place.abs().element_sum() + far + self.largest_radius_sq.sqrt());
        mask(|row| {
            let (x, y, z) = (place.x - x[row], place.y - y[row], place.z - z[row]);
            (x * x + y * y + z * z).sqrt() > far + radius[row]
        })
    }

    /// More than what a sum of the box's numbers, `more` of the same size and factors no larger
    /// than 1 can be off by.
    #[inline]
    pub fn unsure(&self, more: f32) -> f32 {
        ((self.center.abs() + self.half).element_sum() + more) * ROUNDING
    }
}

impl NvfStill<'_> {
    /// So many neighbours are answered for together.
    pub const TOGETHER: usize = GROUP;

    /// What is around the rows from `first` on, a multiple of [`Self::TOGETHER`]; `entities` are
    /// those rows', `ticks` the table's for [`GlobalTransform`] and [`Aabb`]. None if the pass
    /// knows nothing of them, or something has changed since.
    #[inline]
    pub fn around(&self, first: usize, entities: &[Entity], ticks: &[NvfTicks; 2], now: Tick) -> Option<NvfAround<'_>> {
        let group = self.0.get(first / GROUP).filter(|group| group.known && !group.odd)?;
        group.same(entities, ticks.iter(), first, now).then_some(NvfAround {
            center: group.whole.center,
            half: group.whole.half,
            largest_radius_sq: group.largest,
            each: &group.each,
        })
    }
}

/// The groups of every table.
#[derive(Default)]
pub(super) struct Groups {
    /// By where the table keeps its entities. A table that grew, or another one in its place,
    /// finds groups that do not fit its rows, and they are made again.
    at: bevy_platform::collections::HashMap<usize, usize>,
    tables: Vec<Known>,
    pass: u32,
}

#[derive(Default)]
struct Known {
    groups: Vec<Group>,
    pass: u32,
    /// Whether the rows had a range.
    ranges: bool,
}

impl Groups {
    /// A new walk over all tables.
    pub(super) fn begin(&mut self) {
        self.pass = self.pass.wrapping_add(1);
        // Now and then the tables that are gone.
        if self.pass.is_multiple_of(1024) {
            let (pass, mut before) = (self.pass, core::mem::take(&mut self.tables));
            self.at.retain(|_, at| {
                let known = core::mem::take(&mut before[*at]);
                let used = pass.wrapping_sub(known.pass) <= 1;
                if used {
                    *at = self.tables.len();
                    self.tables.push(known);
                }
                used
            });
        }
    }

    /// The groups of the table whose entities these are, to be brought back with
    /// [`Self::give`] and the number that comes with them.
    pub(super) fn take(&mut self, entities: &[Entity], ranges: bool) -> (usize, Vec<Group>) {
        let at = *self.at.entry(entities.as_ptr() as usize).or_insert_with(|| {
            self.tables.push(Known::default());
            self.tables.len() - 1
        });
        let known = &mut self.tables[at];
        if known.pass != self.pass.wrapping_sub(1) || known.ranges != ranges {
            known.groups.iter_mut().for_each(Group::forget);
        }
        (known.pass, known.ranges) = (self.pass, ranges);
        known.groups.resize_with(entities.len().div_ceil(GROUP), Group::default);
        (at, core::mem::take(&mut known.groups))
    }

    /// Takes the groups of a table back.
    pub(super) fn give(&mut self, at: usize, groups: Vec<Group>) {
        self.tables[at].groups = groups;
    }

    /// What the last walk made of them.
    pub(super) fn still(&self, entities: &[Entity]) -> Option<NvfStill<'_>> {
        let known = &self.tables[*self.at.get(&(entities.as_ptr() as usize))?];
        (known.pass == self.pass).then_some(NvfStill(&known.groups))
    }
}

impl core::fmt::Debug for Groups {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "Groups({} tables)", self.tables.len())
    }
}
