//! NVForever cluster bits (engine/vendor/README.md, bevy_light "Cluster bits"): which objects
//! reach a cluster, as one bit an object, in place of a list of entities for each of up to
//! 4,096 clusters.
//!
//! Upstream pushes every object into the list of every cluster it reaches: indoors tens of
//! thousands of pushes a frame, each into another allocation, then looks each of them up again
//! to extract it and once more to number it for the GPU. An object reaches a run of
//! neighbouring clusters in a row, so with bits a row is a few words written side by side, and
//! each object is looked up once. The lists the GPU reads are written from the bits
//! ([`NvfClusterBits::encode`]) and are upstream's to the byte: the same clusters, objects and
//! order, so no shader knows of it.
//!
//! What was worked out is kept: a view whose camera and objects are as they were keeps its bits,
//! and nothing is copied or uploaded for it.
//!
//! `NVF_CLUSTER_BITS=0`: upstream's lists. `NVF_LESS_CPU_STATS=1`: what both cost, in the log.

use core::sync::atomic::{AtomicU64, AtomicU8, Ordering};
use std::sync::OnceLock;

use bevy_camera::visibility::RenderLayers;
use bevy_ecs::{component::Component, entity::Entity};
use bevy_math::{uvec4, Affine3A, Mat4, UVec2, UVec3, UVec4, Vec3};
use bevy_platform::time::Instant;
use bevy_shape::HalfSpace;
use tracing::info;

use super::{assign::ClusterableObjectType, GlobalClusterSettings};

/// Set by the game on a lamp whose light reaches nothing that can be on screen this frame
/// (nvforever rooms/lamps.rs): it goes into no cluster. Its shadow maps, its place in the light
/// buffer and everything else that reads it are as without the mark. It holds for the place and
/// range it names, so a lamp that moved since is lit.
#[derive(Component, Clone, Copy, Debug, Default, PartialEq)]
pub struct NvfLampUnseen(pub Option<(Vec3, f32)>);

impl NvfLampUnseen {
    pub(crate) fn holds(&self, at: Vec3, range: f32) -> bool {
        self.0 == Some((at, range))
    }
}

/// The kinds of object, in the order the lists hold them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum NvfClusterKind {
    /// A point light.
    PointLight,
    /// A spot light.
    SpotLight,
    /// A rectangle light.
    RectLight,
    /// A reflection probe.
    ReflectionProbe,
    /// An irradiance volume.
    IrradianceVolume,
    /// A decal.
    Decal,
}

/// How many kinds of object there are.
const KINDS: usize = 6;

impl From<&ClusterableObjectType> for NvfClusterKind {
    fn from(object_type: &ClusterableObjectType) -> Self {
        match object_type {
            ClusterableObjectType::PointLight { .. } => Self::PointLight,
            ClusterableObjectType::SpotLight { .. } => Self::SpotLight,
            ClusterableObjectType::RectLight => Self::RectLight,
            ClusterableObjectType::ReflectionProbe => Self::ReflectionProbe,
            ClusterableObjectType::IrradianceVolume => Self::IrradianceVolume,
            ClusterableObjectType::Decal => Self::Decal,
        }
    }
}

/// Everything about a view that decides which clusters its objects reach. Floats are compared
/// as numbers: a NaN is never equal, and works the view out again.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ViewInputs {
    pub world_from_view: Affine3A,
    pub clip_from_view: Mat4,
    pub frustum: [HalfSpace; 6],
    pub layers: RenderLayers,
    pub screen: UVec2,
    pub dimensions: UVec3,
    pub near: f32,
    pub far: f32,
    /// Which gathering of the objects: a new number whenever one of them changed.
    pub objects: u64,
}

/// The objects of a view's clusters, a bit each.
#[derive(Clone, Debug, Default)]
pub struct NvfClusterBits {
    /// Whether the view's clusters are here, and not in
    /// [`ClusterableObjects`](super::ClusterableObjects).
    pub live: bool,
    /// Another number each time the bits are worked out, and never the same for two views.
    pub version: u64,
    /// The clusters along the screen's width, its height and the depth.
    pub dimensions: UVec3,
    /// The objects in the view, in the order they were found: the lists' order.
    pub objects: Vec<(Entity, NvfClusterKind)>,
    /// Bit `i % 64` of word `[i / 64][z][y][x]`: object `i` reaches that cluster.
    pub words: Vec<u64>,
    /// For each 64 objects, the bits of each kind.
    kinds: Vec<[u64; KINDS]>,
    /// How many indices all the lists have together.
    pub indices: usize,
    /// Of the object being added: its bit, and where the words of its 64 begin.
    bit: u64,
    base: usize,
    pub(crate) inputs: Option<ViewInputs>,
}

static VERSIONS: AtomicU64 = AtomicU64::new(1);

impl NvfClusterBits {
    /// Starts the view anew, with no objects.
    pub(crate) fn start(&mut self, dimensions: UVec3, inputs: Option<ViewInputs>) {
        self.live = true;
        self.version = VERSIONS.fetch_add(1, Ordering::Relaxed);
        self.dimensions = dimensions;
        self.objects.clear();
        self.words.clear();
        self.kinds.clear();
        self.indices = 0;
        self.inputs = inputs;
    }

    /// A view with no clusters at all; not a new version while it stays that.
    pub(crate) fn start_empty(&mut self) {
        if !self.live || self.dimensions != UVec3::ZERO || self.inputs.is_some() {
            self.start(UVec3::ZERO, None);
        }
    }

    /// Takes what the render world needs of `from`, into the memory already here.
    pub fn copy_from(&mut self, from: &Self) {
        self.live = from.live;
        self.version = from.version;
        self.dimensions = from.dimensions;
        self.indices = from.indices;
        self.objects.clone_from(&from.objects);
        self.words.clone_from(&from.words);
        self.kinds.clone_from(&from.kinds);
    }

    /// How many clusters there are.
    pub fn clusters(&self) -> usize {
        (self.dimensions.x * self.dimensions.y * self.dimensions.z) as usize
    }

    /// The next object; [`Self::add`] is about it from here on.
    pub(crate) fn object(&mut self, entity: Entity, kind: NvfClusterKind) {
        let i = self.objects.len();
        self.objects.push((entity, kind));
        if i % 64 == 0 {
            self.base = self.words.len();
            self.words.resize(self.base + self.clusters(), 0);
            self.kinds.push([0; KINDS]);
        }
        self.bit = 1 << (i % 64);
        self.kinds[i / 64][kind as usize] |= self.bit;
    }

    /// The object reaches the clusters `x` to `last` of row `y` in slice `z`.
    #[inline]
    pub(crate) fn add(&mut self, x: u32, last: u32, y: u32, z: u32) {
        let row = self.base + ((z * self.dimensions.y + y) * self.dimensions.x) as usize;
        for word in &mut self.words[row + x as usize..=row + last as usize] {
            *word |= self.bit;
        }
        self.indices += (last - x + 1) as usize;
    }

    /// The bits of the cluster `at` (`(z * height + y) * width + x`), 64 objects a word.
    fn at(&self, at: usize) -> impl Iterator<Item = u64> + '_ {
        self.words.iter().skip(at).step_by(self.clusters().max(1)).copied()
    }

    /// The objects of a cluster (indices into [`Self::objects`]), in the lists' order.
    pub fn cluster(&self, x: u32, y: u32, z: u32) -> impl Iterator<Item = usize> + '_ {
        let at = ((z * self.dimensions.y + y) * self.dimensions.x + x) as usize;
        self.at(at)
            .enumerate()
            .flat_map(|(n, word)| (0..64).filter(move |b| word >> b & 1 != 0).map(move |b| n * 64 + b))
    }

    /// Writes what the shaders read (bevy_pbr clustered_forward.wesl): for each cluster, in their
    /// order, where its list begins and how many objects of each kind it has, and the lists one
    /// after the other. `index` is each object's number on the GPU.
    pub fn encode(&self, index: &[u32], lists: &mut Vec<u32>, headers: &mut Vec<[UVec4; 2]>) {
        lists.clear();
        headers.clear();
        lists.reserve(self.indices);
        headers.reserve(self.clusters());
        let slice = (self.dimensions.x * self.dimensions.y) as usize;
        let step = self.clusters();
        let words = self.words.as_slice();
        for column in 0..slice {
            let mut before = None;
            for z in 0..self.dimensions.z as usize {
                let at = z * slice + column;
                // Slice after slice often holds the same objects.
                if before.is_some_and(|b: usize| {
                    (0..self.kinds.len()).all(|n| words[n * step + at] == words[n * step + b])
                }) {
                    let mut header = headers[headers.len() - 1];
                    let first = header[0].x as usize;
                    let end = lists.len();
                    lists.extend_from_within(first..end);
                    header[0].x = end as u32;
                    headers.push(header);
                    continue;
                }
                before = Some(at);
                let offset = lists.len() as u32;
                let mut counts = [0u32; KINDS];
                for (n, kinds) in self.kinds.iter().enumerate() {
                    let mut word = words[n * step + at];
                    if word == 0 {
                        continue;
                    }
                    for (count, kind) in counts.iter_mut().zip(kinds) {
                        if *kind != 0 {
                            *count += (word & kind).count_ones();
                        }
                    }
                    let index = &index[n * 64..];
                    while word != 0 {
                        lists.push(index[word.trailing_zeros() as usize]);
                        word &= word - 1;
                    }
                }
                let [point, spot, rect, reflection, irradiance, decal] = counts;
                headers.push([
                    uvec4(offset, point, spot, rect),
                    uvec4(reflection, irradiance, decal, 0),
                ]);
            }
        }
    }
}

/// 0: not read yet, 1: off, 2: on.
static SWITCH: AtomicU8 = AtomicU8::new(0);

/// Turns the bits on or off for the process, whatever `NVF_CLUSTER_BITS` says: for tests that
/// compare them with upstream's lists.
pub fn nvf_set_cluster_bits(on: bool) {
    SWITCH.store(1 + u8::from(on), Ordering::Relaxed);
}

/// Whether clusters are held as bits: on by default; off with `NVF_CLUSTER_BITS=0`, with Bevy's
/// GPU clustering, and where the lists go into uniform buffers, which cap their length.
pub fn nvf_cluster_bits(settings: &GlobalClusterSettings) -> bool {
    let mut on = SWITCH.load(Ordering::Relaxed);
    if on == 0 {
        on = 1 + u8::from(!std::env::var("NVF_CLUSTER_BITS").is_ok_and(|v| v.trim() == "0"));
        SWITCH.store(on, Ordering::Relaxed);
    }
    on == 2 && settings.supports_storage_buffers && settings.gpu_clustering.is_none()
}

/// `NVF_LESS_CPU_STATS=1`: log what the work saved, every few seconds.
pub fn nvf_less_cpu_stats() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("NVF_LESS_CPU_STATS").is_ok_and(|v| v.trim() == "1"))
}

/// Seconds between two lines of the log.
const EVERY: f32 = 5.0;

/// What the clusters cost, for the log (only with [`nvf_less_cpu_stats`]).
#[derive(Default)]
pub(crate) struct AssignStats {
    since: Option<Instant>,
    frames: u32,
    nanoseconds: u128,
    views: u32,
    pub kept: u32,
    objects: usize,
    indices: usize,
    pub unseen: usize,
}

impl AssignStats {
    /// The view `clusters` is done.
    pub fn view(&mut self, objects: usize, indices: usize) {
        self.views += 1;
        self.objects += objects;
        self.indices += indices;
    }

    /// The frame is done; `start` is when it began.
    pub fn frame(&mut self, start: Instant, bits: bool) {
        self.frames += 1;
        self.nanoseconds += start.elapsed().as_nanos();
        let since = *self.since.get_or_insert(start);
        if since.elapsed().as_secs_f32() < EVERY {
            return;
        }
        let frames = f64::from(self.frames);
        info!(
            "less cpu, light clusters: {} {:.1} us a frame on main, {} of {} views kept as they were; a frame {:.1} objects in view in {:.0} places, {:.1} lamps left out",
            if bits { "bits" } else { "lists" },
            self.nanoseconds as f64 / 1000.0 / frames,
            self.kept,
            self.views,
            self.objects as f64 / frames,
            self.indices as f64 / frames,
            self.unseen as f64 / frames,
        );
        *self = Self { since: Some(Instant::now()), ..Self::default() };
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use bevy_camera::{
        primitives::Frustum, visibility::ViewVisibility, Camera, CameraProjection,
        OrthographicProjection, PerspectiveProjection, Viewport,
    };
    use bevy_ecs::{schedule::Schedule, world::World};
    use bevy_math::{EulerRot, Quat};
    use bevy_transform::components::{GlobalTransform, Transform};

    use super::{
        super::{assign::assign_objects_to_clusters, ClusterableObjects, ClusteredDecal, Clusters},
        *,
    };
    use crate::{
        EnvironmentMapLight, IrradianceVolume, LightProbe, PointLight, RectLight, SpotLight,
    };

    /// The switch is the process's: one test at a time.
    static SWITCHED: Mutex<()> = Mutex::new(());

    /// Numbers that repeat from run to run.
    #[derive(Clone)]
    struct Dice(u64);
    impl Dice {
        fn roll(&mut self) -> f32 {
            self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (self.0 >> 40) as f32 / (1u64 << 24) as f32
        }
        fn between(&mut self, a: f32, b: f32) -> f32 {
            a + (b - a) * self.roll()
        }
        fn below(&mut self, n: usize) -> usize {
            (self.roll() * n as f32) as usize
        }
        fn place(&mut self, size: f32) -> Transform {
            Transform::from_xyz(
                self.between(-size, size),
                self.between(-size / 5.0, size / 5.0),
                self.between(-size, size),
            )
            .with_rotation(Quat::from_euler(
                EulerRot::YXZ,
                self.between(-3.0, 3.0),
                self.between(-1.5, 1.5),
                0.0,
            ))
        }
    }

    struct Grid {
        world: World,
        schedule: Schedule,
        camera: Entity,
        objects: Vec<Entity>,
        bits: bool,
    }

    impl Grid {
        fn new(bits: bool) -> Self {
            let mut world = World::new();
            world.insert_resource(GlobalClusterSettings {
                supports_storage_buffers: true,
                clustered_decals_are_usable: true,
                gpu_clustering: None,
                max_uniform_buffer_clusterable_objects: 204,
                view_cluster_bindings_max_indices: 16384,
            });
            let camera = world.spawn(Clusters::default()).id();
            let mut schedule = Schedule::default();
            schedule.add_systems(assign_objects_to_clusters);
            let mut grid = Self { world, schedule, camera, objects: Vec::new(), bits };
            grid.look(Transform::IDENTITY, UVec2::new(2560, 1440), false);
            grid
        }

        fn look(&mut self, from: Transform, size: UVec2, orthographic: bool) {
            let at = GlobalTransform::from(from);
            let (clip_from_view, frustum) = if orthographic {
                let mut p = OrthographicProjection::default_3d();
                p.update(900.0, 500.0);
                (p.get_clip_from_view(), p.compute_frustum(&at))
            } else {
                let mut p = PerspectiveProjection { fov: 1.0, near: 5.0, ..Default::default() };
                p.update(size.x as f32, size.y as f32);
                (p.get_clip_from_view(), p.compute_frustum(&at))
            };
            let mut camera = Camera {
                viewport: Some(Viewport { physical_size: size, ..Default::default() }),
                ..Default::default()
            };
            camera.computed.clip_from_view = clip_from_view;
            self.world.entity_mut(self.camera).insert((camera, at, Frustum(frustum.0)));
        }

        /// One more object of some kind.
        fn add(&mut self, dice: &mut Dice, size: f32) {
            let at = GlobalTransform::from(dice.place(size));
            let range = dice.between(20.0, 600.0);
            let seen = ViewVisibility::VISIBLE;
            let e = match dice.below(12) {
                0..=5 => self.world.spawn((PointLight { range, ..Default::default() }, at, seen)),
                6 | 7 => {
                    let outer_angle = dice.between(0.1, 1.5);
                    self.world
                        .spawn((SpotLight { range, outer_angle, ..Default::default() }, at, seen))
                }
                8 => self.world.spawn((RectLight { range, ..Default::default() }, at, seen)),
                9 => self.world.spawn((
                    (LightProbe::default(), EnvironmentMapLight::default(), seen),
                    at * Transform::from_scale(Vec3::splat(range)),
                )),
                10 => self.world.spawn((
                    (LightProbe::default(), IrradianceVolume::default(), seen),
                    at * Transform::from_scale(Vec3::splat(range)),
                )),
                _ => self.world.spawn((
                    (ClusteredDecal::default(), seen),
                    at * Transform::from_scale(Vec3::splat(range / 4.0)),
                )),
            };
            let e = e.id();
            self.objects.push(e);
        }

        fn run(&mut self) -> &Clusters {
            nvf_set_cluster_bits(self.bits);
            self.schedule.run(&mut self.world);
            self.world.get::<Clusters>(self.camera).unwrap()
        }
    }

    /// The lists and headers as bevy_pbr writes them for the GPU from upstream's lists.
    fn upstream(clusters: &Clusters, index: impl Fn(Entity) -> u32) -> (Vec<u32>, Vec<[UVec4; 2]>) {
        let ClusterableObjects::Cpu(objects) = &clusters.clusterable_objects else { panic!() };
        let (mut lists, mut headers) = (Vec::new(), Vec::new());
        for cluster in objects {
            let c = cluster.counts;
            headers.push([
                uvec4(lists.len() as u32, c.point_lights, c.spot_lights, c.rect_lights),
                uvec4(c.reflection_probes, c.irradiance_volumes, c.decals, 0),
            ]);
            lists.extend(cluster.iter().map(|e| index(*e)));
        }
        (lists, headers)
    }

    fn assert_same(lists: &Clusters, bits: &Clusters, what: &str) -> usize {
        let new = &bits.nvf_bits;
        assert!(new.live && !lists.nvf_bits.live, "{what}");
        assert_eq!(lists.dimensions, bits.dimensions, "{what}");
        assert_eq!(new.dimensions, bits.dimensions, "{what}");
        assert_eq!((lists.near, lists.far), (bits.near, bits.far), "{what}");
        assert_eq!(lists.last_frame_farthest_z, bits.last_frame_farthest_z, "{what}");
        let count = lists.last_frame_total_cluster_index_count;
        assert_eq!(count, bits.last_frame_total_cluster_index_count, "{what}");
        let ClusterableObjects::Cpu(old) = &lists.clusterable_objects else { panic!() };
        let d = new.dimensions;
        assert_eq!(old.len(), new.clusters(), "{what}");
        for (i, old) in old.iter().enumerate() {
            let (column, z) = (i as u32 / d.z, i as u32 % d.z);
            let new = new.cluster(column % d.x, column / d.x, z).map(|o| new.objects[o].0);
            assert!(new.eq(old.iter().copied()), "{what}: cluster {i}");
        }
        // And the bytes the shaders read, with an index for each object as the GPU has them.
        let number = |e: Entity| e.index_u32() * 7 + 3;
        let index: Vec<u32> = new.objects.iter().map(|(e, _)| number(*e)).collect();
        let (mut l, mut h) = (vec![5; 3], vec![[UVec4::ONE; 2]; 2]);
        new.encode(&index, &mut l, &mut h);
        assert!((l, h) == upstream(lists, number), "{what}: the GPU's lists");
        new.indices
    }

    /// Random lamps, probes and decals, some coming, going, moving or marked, under a camera
    /// that stands, turns, changes its size or its projection: at every point of the screen and
    /// depth the same objects in the same order as upstream's lists.
    #[test]
    fn bits_hold_what_the_lists_held() {
        let _one = SWITCHED.lock().unwrap_or_else(|e| e.into_inner());
        let (mut indices, mut kept) = (0, 0);
        for round in 0..12u64 {
            let mut grids = [Grid::new(false), Grid::new(true)];
            let mut dice = Dice(round * 977 + 1);
            // From none to more than two words of them.
            let first = [0, 5, 60, 64, 65, 150][round as usize % 6];
            for grid in &mut grids {
                let mut dice = dice.clone();
                (0..first).for_each(|_| grid.add(&mut dice, 900.0));
            }
            let mut version = 0;
            for frame in 0..40 {
                dice.roll();
                let (op, still) = (dice.below(9), frame % 4 == 3);
                for grid in &mut grids {
                    let mut dice = dice.clone();
                    if still {
                        break;
                    }
                    let which = dice.below(grid.objects.len().max(1));
                    let some = grid.objects.get(which).copied();
                    match (op, some) {
                        (0, _) => grid.add(&mut dice, 900.0),
                        (1, Some(e)) => {
                            grid.world.despawn(e);
                            grid.objects.remove(which);
                        }
                        (2, Some(e)) => {
                            let at = GlobalTransform::from(dice.place(900.0));
                            grid.world.entity_mut(e).insert(at);
                        }
                        (3, Some(e)) => {
                            let at = grid.world.get::<GlobalTransform>(e).unwrap().translation();
                            let range = grid.world.get::<PointLight>(e).map_or(0.0, |l| l.range);
                            let mark = (dice.roll() < 0.7).then_some((at, range));
                            grid.world.entity_mut(e).insert(NvfLampUnseen(mark));
                        }
                        (4, Some(e)) => {
                            grid.world.entity_mut(e).insert(ViewVisibility::HIDDEN);
                        }
                        (5, Some(e)) => {
                            grid.world.entity_mut(e).insert(RenderLayers::layer(3));
                        }
                        (6, _) => {
                            let size = [UVec2::new(1280, 720), UVec2::new(300, 900)];
                            grid.look(dice.place(600.0), size[dice.below(2)], false);
                        }
                        (7, _) => grid.look(dice.place(600.0), UVec2::new(2560, 1440), true),
                        _ => grid.look(dice.place(600.0), UVec2::new(2560, 1440), false),
                    }
                }
                let [old, new] = &mut grids;
                indices += assert_same(old.run(), new.run(), &format!("{round}, {frame}"));
                let now = new.world.get::<Clusters>(new.camera).unwrap().nvf_bits.version;
                kept += usize::from(now == version);
                version = now;
            }
        }
        assert!(indices > 100_000 && kept > 30, "{indices} places, {kept} frames kept");
    }

    #[test]
    fn a_view_is_worked_out_again_only_when_something_changed() {
        let _one = SWITCHED.lock().unwrap_or_else(|e| e.into_inner());
        let mut grid = Grid::new(true);
        let mut dice = Dice(5);
        (0..40).for_each(|_| grid.add(&mut dice, 500.0));
        // The far plane follows from the frame before: two frames until it rests.
        (0..3).for_each(|_| _ = grid.run());
        let version = grid.run().nvf_bits.version;
        assert_eq!(grid.run().nvf_bits.version, version);
        // Brighter: the same places.
        let lamp = grid.world.spawn((PointLight::default(), ViewVisibility::VISIBLE)).id();
        (0..3).for_each(|_| _ = grid.run());
        let version = grid.run().nvf_bits.version;
        grid.world.get_mut::<PointLight>(lamp).unwrap().intensity = 5.0;
        assert_eq!(grid.run().nvf_bits.version, version);
        grid.world.get_mut::<PointLight>(lamp).unwrap().range = 5.0;
        assert_ne!(grid.run().nvf_bits.version, version);
        // Switched off: upstream's lists; and on again: the bits, worked out anew.
        grid.bits = false;
        assert!(!grid.run().nvf_bits.live);
        grid.bits = true;
        assert!(grid.run().nvf_bits.live);
    }

    /// Only a lamp without shadow maps can be left out, and it is in no cluster then.
    #[test]
    fn a_lamp_marked_unseen_is_in_no_cluster() {
        let _one = SWITCHED.lock().unwrap_or_else(|e| e.into_inner());
        for bits in [false, true] {
            let mut grid = Grid::new(bits);
            let at = Vec3::new(0.0, 0.0, -300.0);
            let mut lamp = |shadow_maps_enabled, unseen| {
                let light = PointLight { range: 200.0, shadow_maps_enabled, ..Default::default() };
                let seen = (ViewVisibility::VISIBLE, NvfLampUnseen(unseen));
                grid.world.spawn((light, GlobalTransform::from_translation(at), seen)).id()
            };
            let (lit, _out) = (lamp(false, None), lamp(false, Some((at, 200.0))));
            let casts = lamp(true, Some((at, 200.0)));
            // The mark was for where it was, or for how far it reached.
            let moved = lamp(false, Some((at + Vec3::X, 200.0)));
            let grown = lamp(false, Some((at, 100.0)));
            let clusters = grid.run();
            let mut found: Vec<Entity> = match &clusters.clusterable_objects {
                ClusterableObjects::Cpu(lists) if !bits => {
                    lists.iter().flat_map(|c| c.iter().copied()).collect()
                }
                _ => clusters.nvf_bits.objects.iter().map(|(e, _)| *e).collect(),
            };
            found.sort();
            found.dedup();
            let mut expected = [lit, casts, moved, grown];
            expected.sort();
            assert_eq!(found, expected, "bits: {bits}");
        }
    }

    /// What both cost, for a room full of lamps and a camera that turns:
    /// `cargo test -p bevy_light --release --lib -- --ignored --nocapture cost_of`.
    #[test]
    #[ignore = "a measurement"]
    fn cost_of_bits_and_lists() {
        let _one = SWITCHED.lock().unwrap_or_else(|e| e.into_inner());
        for lamps in [30, 80, 200] {
            for bits in [false, true, false, true] {
                let mut grid = Grid::new(bits);
                let mut dice = Dice(3);
                for _ in 0..lamps {
                    let mut place = dice.place(1200.0);
                    place.translation.y = dice.between(-50.0, 150.0);
                    let range = dice.between(200.0, 600.0);
                    let light = PointLight { range, ..Default::default() };
                    let at = GlobalTransform::from(place);
                    grid.world.spawn((light, at, ViewVisibility::VISIBLE));
                }
                let (mut assign, mut encode, mut indices) = (0, 0, 0);
                let (mut l, mut h) = (Vec::new(), Vec::new());
                const FRAMES: u32 = 600;
                for frame in 0..FRAMES {
                    let turn = Quat::from_rotation_y(frame as f32 * 0.01);
                    let size = UVec2::new(2560, 1440);
                    grid.look(Transform::from_rotation(turn), size, false);
                    let start = Instant::now();
                    indices += grid.run().last_frame_total_cluster_index_count.unwrap();
                    assign += start.elapsed().as_nanos();
                    let clusters = grid.world.get::<Clusters>(grid.camera).unwrap();
                    if bits {
                        let index = vec![7; clusters.nvf_bits.objects.len()];
                        let start = Instant::now();
                        clusters.nvf_bits.encode(&index, &mut l, &mut h);
                        encode += start.elapsed().as_nanos();
                    }
                }
                let us = |ns: u128| ns as f64 / 1000.0 / f64::from(FRAMES);
                std::println!(
                    "{lamps} lamps, {}: {:.1} us to assign, {:.1} us to encode, {} places",
                    if bits { "bits " } else { "lists" },
                    us(assign),
                    us(encode),
                    indices / FRAMES as usize
                );
            }
        }
    }
}
