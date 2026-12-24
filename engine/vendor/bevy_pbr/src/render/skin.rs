use core::mem::{self, size_of};
use core::sync::atomic::{AtomicU8, Ordering};

use bevy_asset::{prelude::AssetChanged, AssetId, Assets};
use bevy_camera::visibility::ViewVisibility;
use bevy_ecs::entity::{EntityHashMap, EntityHashSet};
use bevy_ecs::prelude::*;
use bevy_ecs::system::SystemParam;
use bevy_math::{Affine3A, Mat3A, Mat4, Vec3A};
use bevy_mesh::skinning::{SkinnedMesh, SkinnedMeshInverseBindposes};
use bevy_render::render_resource::{Buffer, BufferDescriptor};
use bevy_render::settings::WgpuLimits;
use bevy_render::sync_world::{MainEntity, MainEntityHashMap};
use bevy_render::{
    batching::NoAutomaticBatching,
    render_resource::BufferUsages,
    renderer::{RenderDevice, RenderQueue},
    Extract,
};
use bevy_transform::components::TransformTreeChanged;
use bevy_transform::prelude::{GlobalTransform, StaticTransformOptimizations};
use offset_allocator::{Allocation, Allocator};
use tracing::{error, info};

fn env_is_off(name: &str) -> bool {
    std::env::var(name)
        .ok()
        .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "false" | "off" | "no"))
}

/// Env switch `NVF_ANIM_LOD` (default ON; `=0` disables dirty-range skin uploads and
/// per-skeleton unchanged fast paths in `extract_skins` / `prepare_skins`).
fn nvf_anim_lod() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| !env_is_off("NVF_ANIM_LOD"))
}

/// NVForever: 0 not read yet, 1 on, 2 off.
static NVF_ROOT_POSES: AtomicU8 = AtomicU8::new(0);

/// NVForever: whether the skin matrices are kept relative to the skinned mesh
/// (`NVF_ROOT_POSES`, on by default; `=0` keeps Bevy's world-space matrices).
///
/// World-space matrices all change when an actor takes a step, though no bone moved against
/// the others. Relative to the mesh they change only with the pose, and the vertex shader
/// multiplies them by the mesh's place, this frame's and last frame's, which it is given
/// anyway (`skinning.wesl`, `NVF_SKIN_RELATIVE`). The pipelines read this when they are made
/// and the skin table when the renderer starts, so it is one for the process.
pub fn nvf_root_poses() -> bool {
    match NVF_ROOT_POSES.load(Ordering::Relaxed) {
        1 => true,
        2 => false,
        _ => {
            let on = !env_is_off("NVF_ROOT_POSES");
            NVF_ROOT_POSES.store(if on { 1 } else { 2 }, Ordering::Relaxed);
            on
        }
    }
}

/// NVForever: sets [`nvf_root_poses`], for a test that draws both ways. Before the app is
/// built: pipelines and tables made earlier keep what they were made with.
pub fn nvf_set_root_poses(on: bool) {
    NVF_ROOT_POSES.store(if on { 1 } else { 2 }, Ordering::Relaxed);
}

/// `NVF_LESS_CPU_STATS=1`: a line every few seconds on what the skin table did.
fn nvf_less_cpu_stats() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("NVF_LESS_CPU_STATS").is_ok_and(|v| v.trim() == "1"))
}

/// Coalesce dirty skin matrix ranges separated by at most this many matrices (1 KiB).
const DIRTY_RANGE_COALESCE_GAP: usize = 16;

/// Sort and coalesce `[start, end)` ranges clamped to `limit`.
fn coalesce_dirty_ranges(
    a: &[(usize, usize)],
    b: &[(usize, usize)],
    limit: usize,
    out: &mut Vec<(usize, usize)>,
) {
    out.clear();
    if limit == 0 {
        return;
    }
    for &(s, e) in a.iter().chain(b.iter()) {
        let s = s.min(limit);
        let e = e.min(limit);
        if s < e {
            out.push((s, e));
        }
    }
    if out.len() <= 1 {
        return;
    }
    out.sort_unstable_by_key(|&(s, _)| s);
    let mut write = 0;
    for read in 1..out.len() {
        let (s, e) = out[read];
        if s <= out[write].1.saturating_add(DIRTY_RANGE_COALESCE_GAP) {
            out[write].1 = out[write].1.max(e);
        } else {
            write += 1;
            out[write] = (s, e);
        }
    }
    out.truncate(write + 1);
}

/// Deduplicated joint entities shared by all active skins under one skeleton parent entity.
struct SkeletonGroup {
    skin_count: usize,
    joints: Vec<MainEntity>,
}

/// Maximum number of joints supported for skinned meshes.
///
/// It is used to allocate buffers.
/// The correctness of the value depends on the GPU/platform.
/// The current value is chosen because it is guaranteed to work everywhere.
/// To allow for bigger values, a check must be made for the limits
/// of the GPU at runtime, which would mean not using consts anymore.
pub const MAX_JOINTS: usize = 256;

/// The total number of joints we support.
///
/// This is 256 GiB worth of joint matrices, which we will never hit under any
/// reasonable circumstances.
const MAX_TOTAL_JOINTS: u32 = 1024 * 1024 * 1024;

/// The number of joints that we allocate at a time.
///
/// Some hardware requires that uniforms be allocated on 256-byte boundaries, so
/// we need to allocate 4 64-byte matrices at a time to satisfy alignment
/// requirements.
const JOINTS_PER_ALLOCATION_UNIT: u32 = (256 / size_of::<Mat4>()) as u32;

/// The location of the first joint matrix in the skin uniform buffer.
#[derive(Clone, Copy)]
pub struct SkinByteOffset {
    /// The byte offset of the first joint matrix.
    pub byte_offset: u32,
}

impl SkinByteOffset {
    /// Index to be in address space based on the size of a skin uniform.
    const fn from_index(index: usize) -> Self {
        SkinByteOffset {
            byte_offset: (index * size_of::<Mat4>()) as u32,
        }
    }

    /// Returns this skin index in elements (not bytes).
    ///
    /// Each element is a 4x4 matrix.
    pub fn index(&self) -> u32 {
        self.byte_offset / size_of::<Mat4>() as u32
    }
}

/// The GPU buffers containing joint matrices for all skinned meshes.
///
/// This is double-buffered: we store the joint matrices of each mesh for the
/// previous frame in addition to those of each mesh for the current frame. This
/// is for motion vector calculation. Every frame, we swap buffers and overwrite
/// the joint matrix buffer from two frames ago with the data for the current
/// frame.
///
/// Notes on implementation: see comment on top of the `extract_skins` system.
#[derive(Resource)]
pub struct SkinUniforms {
    /// The CPU-side buffer that stores the joint matrices for skinned meshes in
    /// the current frame.
    pub current_staging_buffer: Vec<Mat4>,
    /// The GPU-side buffer that stores the joint matrices for skinned meshes in
    /// the current frame.
    pub current_buffer: Buffer,
    /// The GPU-side buffer that stores the joint matrices for skinned meshes in
    /// the previous frame.
    pub prev_buffer: Buffer,
    /// NVForever: where each skin is and what was written, apart from the GPU buffers so
    /// that tests can drive it without a GPU.
    table: SkinTable,
}

/// Where each skin's matrices are in [`SkinUniforms::current_staging_buffer`], and which of
/// them were written.
struct SkinTable {
    /// The offset allocator that manages the placement of the joints within the
    /// [`SkinUniforms::current_buffer`].
    allocator: Allocator,
    /// Allocation information that we keep about each skin.
    skin_uniform_info: MainEntityHashMap<SkinUniformInfo>,
    /// The total number of joints in the scene.
    ///
    /// We use this as part of our heuristic to decide whether to use
    /// fine-grained change detection.
    total_joints: usize,
    /// Matrix index ranges `[start, end)` updated during this frame's `extract_skins`.
    dirty_this_frame: Vec<(usize, usize)>,
    /// Matrix index ranges updated during the previous frame (must also be uploaded to the
    /// newly swapped `current_buffer` so `current_buffer` and `prev_buffer` stay in sync
    /// for motion vectors).
    dirty_last_frame: Vec<(usize, usize)>,
    /// Reusable buffer for coalesced upload ranges in `prepare_skins`.
    upload_ranges: Vec<(usize, usize)>,
    /// Per-skeleton deduplicated joint lists for skipping unchanged multi-skin actors in
    /// `extract_skins`, rebuilt lazily whenever skins are added or removed.
    skeleton_groups: MainEntityHashMap<SkeletonGroup>,
    skeleton_groups_dirty: bool,
    /// NVForever: the matrices are relative to each skin's mesh ([`nvf_root_poses`]).
    relative: bool,
    /// The skins with an anchor ([`SkinUniformInfo::anchor`]), by anchor.
    pose_groups: MainEntityHashMap<PoseGroup>,
    /// The anchors of the groups whose skins came or went, to be put together again.
    stale_groups: Vec<MainEntity>,
    /// The skins with joints and no anchor: written whenever the mesh or a joint moved.
    loose: Vec<MainEntity>,
    /// The skins added in this extraction: their matrices are this frame's already.
    fresh: Vec<MainEntity>,
    /// The anchors of the groups whose ways up are to be looked up again.
    repath: Vec<MainEntity>,
    scratch: PathScratch,
    stats: PoseStats,
}

/// The skins that hang under one anchor (an actor's skeleton root, as a rule): one answer a
/// frame to "did a bone move against the mesh" serves them all.
#[derive(Default)]
struct PoseGroup {
    skins: Vec<MainEntity>,
    /// The anchor's children on the ways to the meshes and joints, each once.
    tops: Vec<MainEntity>,
    /// The meshes and joints, each once.
    members: Vec<MainEntity>,
    stale: bool,
}

/// What a frame did to a [`PoseGroup`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Verdict {
    /// Nothing moved.
    Unchanged,
    /// The anchor moved and took all of it along: the relative matrices stand.
    Rigid,
    /// Something below the anchor moved against it.
    Dirty,
    /// A mesh or joint is somewhere else and nothing above says why (somebody wrote its
    /// `GlobalTransform`, or the hierarchy is not the one looked up): written again like
    /// `Dirty`, and the ways up are looked up again.
    Odd,
}

/// What the skin table did, for `NVF_LESS_CPU_STATS=1`.
#[derive(Default)]
struct PoseStats {
    frames: u32,
    /// Skins in the table, summed over frames.
    skins: u64,
    /// Skins with a matrix written, and the matrices.
    rewritten: u64,
    joints_written: u64,
    /// Skins whose anchor moved with the pose as it was, and their matrices: what world-space
    /// matrices would have written and uploaded.
    moved_only: u64,
    joints_saved: u64,
    /// Skins of a `Verdict::Rigid` group whose matrices did not fit after all.
    misfits: u64,
    uploaded_bytes: u64,
    since: Option<std::time::Instant>,
}

/// Reused while a skin's ways up are looked up ([`SkinTable::find_path`]).
#[derive(Default)]
struct PathScratch {
    /// The mesh's ancestors, nearest first.
    above: Vec<Entity>,
    /// Entities passed on the way up from a joint: which of `above` the way reaches and the
    /// last entity before it.
    seen: EntityHashMap<(u32, Option<Entity>)>,
    walked: Vec<Entity>,
    guard: EntityHashSet,
}

/// The longest way up looked at; a hierarchy this deep has no anchor.
const MAX_WAY_UP: usize = 64;

/// What a skin's matrices are read from, in the main world.
struct PoseWorld<'a, 'w, 's> {
    globals: &'a Query<'w, 's, &'static GlobalTransform>,
    moved: &'a Query<'w, 's, (Entity, &'static GlobalTransform), Changed<GlobalTransform>>,
    parents: &'a Query<'w, 's, &'static ChildOf>,
    trees: &'a Query<'w, 's, Ref<'static, TransformTreeChanged>>,
    /// Whether `mark_dirty_trees` keeps [`TransformTreeChanged`] up to date
    /// ([`StaticTransformOptimizations`]).
    tree_flags: bool,
}

/// The way from the world into a skinned mesh's own space.
struct MeshInverse {
    linear: Mat3A,
    at: Vec3A,
    usable: bool,
}

impl MeshInverse {
    fn of(mesh: Option<&GlobalTransform>) -> Self {
        let Some(mesh) = mesh else {
            return Self { linear: Mat3A::IDENTITY, at: Vec3A::ZERO, usable: false };
        };
        let world = mesh.affine();
        let linear = world.matrix3.inverse();
        // A mesh scaled to nothing has no way back. It is drawn as nothing either way.
        let usable = linear.is_finite() && world.translation.is_finite();
        Self { linear, at: world.translation, usable }
    }

    /// `joint` as seen from the mesh. The two places are subtracted before anything is
    /// multiplied: far from the world's origin they are two large numbers a little apart,
    /// and their difference is exact where the products' would not be.
    fn relative(&self, joint: &GlobalTransform) -> Mat4 {
        if !self.usable {
            return Mat4::IDENTITY;
        }
        let joint = joint.affine();
        Mat4::from(Affine3A {
            matrix3: self.linear * joint.matrix3,
            translation: self.linear * (joint.translation - self.at),
        })
    }
}

/// Whether `now` is `was` but for the rounding of two world-space transforms about `reach`
/// from the origin.
fn fits(now: &Mat4, was: &Mat4, reach: f32) -> bool {
    let (now, was) = (now.to_cols_array(), was.to_cols_array());
    let size = was.iter().fold(1.0f32, |m, v| m.max(v.abs()));
    let slack = 1e-4 * size + 32.0 * f32::EPSILON * reach;
    now.iter().zip(&was).all(|(a, b)| (a - b).abs() <= slack)
}

pub fn skin_uniforms_from_world(device: Res<RenderDevice>, mut commands: Commands) {
    let buffer_usages = (if skins_use_uniform_buffers(&device.limits()) {
        BufferUsages::UNIFORM
    } else {
        BufferUsages::STORAGE
    }) | BufferUsages::COPY_DST;

    // Create the current and previous buffer with the minimum sizes.
    //
    // These will be swapped every frame.
    let current_buffer = device.create_buffer(&BufferDescriptor {
        label: Some("skin uniform buffer"),
        size: MAX_JOINTS as u64 * size_of::<Mat4>() as u64,
        usage: buffer_usages,
        mapped_at_creation: false,
    });
    let prev_buffer = device.create_buffer(&BufferDescriptor {
        label: Some("skin uniform buffer"),
        size: MAX_JOINTS as u64 * size_of::<Mat4>() as u64,
        usage: buffer_usages,
        mapped_at_creation: false,
    });

    let res = SkinUniforms {
        current_staging_buffer: vec![],
        current_buffer,
        prev_buffer,
        table: SkinTable::new(nvf_root_poses()),
    };

    commands.insert_resource(res);
}

impl SkinUniforms {
    /// Returns the current offset in joints of the skin in the buffer.
    pub fn skin_index(&self, skin: MainEntity) -> Option<u32> {
        self.table
            .skin_uniform_info
            .get(&skin)
            .map(SkinUniformInfo::offset)
    }

    /// Returns the current offset in bytes of the skin in the buffer.
    pub fn skin_byte_offset(&self, skin: MainEntity) -> Option<SkinByteOffset> {
        self.table.skin_uniform_info.get(&skin).map(|skin_uniform_info| {
            SkinByteOffset::from_index(skin_uniform_info.offset() as usize)
        })
    }

    /// Returns an iterator over all skins in the scene.
    pub fn all_skins(&self) -> impl Iterator<Item = &MainEntity> {
        self.table.skin_uniform_info.keys()
    }
}

impl SkinTable {
    fn new(relative: bool) -> Self {
        Self {
            allocator: Allocator::new(MAX_TOTAL_JOINTS),
            skin_uniform_info: MainEntityHashMap::default(),
            total_joints: 0,
            dirty_this_frame: Vec::new(),
            dirty_last_frame: Vec::new(),
            upload_ranges: Vec::new(),
            skeleton_groups: MainEntityHashMap::default(),
            skeleton_groups_dirty: false,
            relative,
            pose_groups: MainEntityHashMap::default(),
            stale_groups: Vec::new(),
            loose: Vec::new(),
            fresh: Vec::new(),
            repath: Vec::new(),
            scratch: PathScratch::default(),
            stats: PoseStats::default(),
        }
    }

    #[inline]
    fn mark_dirty(&mut self, start: usize, end: usize) {
        if start < end {
            self.dirty_this_frame.push((start, end));
        }
    }

    fn rebuild_skeleton_groups(&mut self) {
        self.skeleton_groups.clear();
        for info in self.skin_uniform_info.values() {
            let Some(parent) = info.parent else {
                continue;
            };
            let group = self
                .skeleton_groups
                .entry(parent)
                .or_insert_with(|| SkeletonGroup {
                    skin_count: 0,
                    joints: Vec::new(),
                });
            group.skin_count += 1;
            group.joints.extend_from_slice(&info.joints);
        }
        for group in self.skeleton_groups.values_mut() {
            if group.skin_count > 1 {
                group.joints.sort_unstable();
                group.joints.dedup();
            } else {
                group.joints.clear();
            }
        }
        self.skeleton_groups_dirty = false;
    }

    /// NVForever: looks up what `skin`'s relative matrices hang on: its anchor, the lowest
    /// ancestor of the mesh that is also above every joint (or is the joint), and the
    /// anchor's children on the ways down to the mesh and the joints. A joint in another
    /// tree, or a mesh without a parent, leaves the skin without an anchor.
    fn find_path(&mut self, skin: MainEntity, info: &mut SkinUniformInfo, world: &PoseWorld) {
        info.anchor = None;
        info.tops.clear();
        let mesh = skin.id();
        // A shape skinned to itself (nvf-assets `skin_in_place`): identity, whatever moves.
        info.self_only = info.joints.iter().all(|joint| joint.id() == mesh);
        if info.self_only {
            return;
        }
        let PathScratch { above, seen, walked, guard } = &mut self.scratch;
        above.clear();
        seen.clear();
        guard.clear();
        let mut at = mesh;
        while let Ok(parent) = world.parents.get(at) {
            at = parent.parent();
            if above.len() >= MAX_WAY_UP || !guard.insert(at) {
                break;
            }
            above.push(at);
        }
        if above.is_empty() {
            return;
        }
        let mut highest = 0u32;
        for joint in &info.joints {
            let mut at = joint.id();
            // A joint that is nowhere is never written; it has no say.
            if at == mesh || !world.globals.contains(at) {
                continue;
            }
            walked.clear();
            let found = loop {
                if let Some(i) = above.iter().position(|a| *a == at) {
                    break Some((i as u32, walked.last().copied()));
                }
                if let Some(&known) = seen.get(&at) {
                    break Some(known);
                }
                if walked.len() >= MAX_WAY_UP {
                    break None;
                }
                walked.push(at);
                match world.parents.get(at) {
                    Ok(parent) => at = parent.parent(),
                    Err(_) => break None,
                }
            };
            let Some(found) = found else {
                return;
            };
            for passed in walked.drain(..) {
                seen.insert(passed, found);
            }
            highest = highest.max(found.0);
        }
        // The mesh's own way up, then each joint's that does not join it below the anchor.
        info.tops.push(MainEntity::from(match highest {
            0 => mesh,
            n => above[n as usize - 1],
        }));
        for joint in &info.joints {
            if let Some(&(reached, Some(top))) = seen.get(&joint.id()) {
                if reached == highest {
                    info.tops.push(MainEntity::from(top));
                }
            }
        }
        info.tops.sort_unstable();
        info.tops.dedup();
        info.anchor = Some(MainEntity::from(above[highest as usize]));
    }

    /// NVForever: puts `skin` where the frames look for it.
    fn enlist(&mut self, skin: MainEntity, info: &SkinUniformInfo) {
        match info.anchor {
            Some(anchor) => {
                let group = self.pose_groups.entry(anchor).or_default();
                group.skins.push(skin);
                if !group.stale {
                    group.stale = true;
                    self.stale_groups.push(anchor);
                }
            }
            None if !info.self_only => self.loose.push(skin),
            None => {}
        }
    }

    /// NVForever: undoes [`Self::enlist`].
    fn delist(&mut self, skin: MainEntity, info: &SkinUniformInfo) {
        match info.anchor {
            Some(anchor) => {
                let Some(group) = self.pose_groups.get_mut(&anchor) else {
                    return;
                };
                group.skins.retain(|s| *s != skin);
                if group.skins.is_empty() {
                    self.pose_groups.remove(&anchor);
                } else if !group.stale {
                    group.stale = true;
                    self.stale_groups.push(anchor);
                }
            }
            None if !info.self_only => {
                if let Some(i) = self.loose.iter().position(|s| *s == skin) {
                    self.loose.swap_remove(i);
                }
            }
            None => {}
        }
    }

    /// NVForever: writes the relative matrices of the skins a bone of which moved against
    /// its mesh this frame, and of no others.
    ///
    /// Whether one did is asked of the anchor's children on the ways down
    /// ([`TransformTreeChanged`], which `mark_dirty_trees` sets on every ancestor of a changed
    /// `Transform` before the propagation that moves the bones): a few entities an actor, not
    /// its bones. An actor that only walks is found by its anchor having moved with none of
    /// that, and nothing is written for it.
    fn extract_relative(
        &mut self,
        staging: &mut [Mat4],
        binds: &Assets<SkinnedMeshInverseBindposes>,
        world: &PoseWorld,
    ) {
        for anchor in self.stale_groups.drain(..) {
            if let Some(group) = self.pose_groups.get_mut(&anchor) {
                group.gather(&self.skin_uniform_info);
            }
        }
        let SkinTable {
            pose_groups,
            skin_uniform_info,
            dirty_this_frame,
            stats,
            repath,
            loose,
            ..
        } = self;
        for (&anchor, group) in pose_groups.iter() {
            let verdict = group.verdict(anchor, world);
            if verdict == Verdict::Unchanged {
                continue;
            }
            if verdict == Verdict::Odd {
                repath.push(anchor);
            }
            for &skin in &group.skins {
                let Some(info) = skin_uniform_info.get_mut(&skin) else {
                    continue;
                };
                if info.fresh {
                    continue;
                }
                let mut all = false;
                match verdict {
                    // A joint of it was placed by hand before: the propagation that moves
                    // the anchor puts that joint back where its `Transform` has it.
                    Verdict::Rigid if info.by_hand => {
                        info.by_hand = false;
                        all = true;
                    }
                    Verdict::Rigid => {
                        if info.still_fits(skin, staging, binds, world) {
                            stats.moved_only += 1;
                            stats.joints_saved += info.joints.len() as u64;
                            continue;
                        }
                        stats.misfits += 1;
                        repath.push(anchor);
                        info.by_hand = true;
                        all = true;
                    }
                    Verdict::Odd => info.by_hand = true,
                    Verdict::Dirty | Verdict::Unchanged => {}
                }
                info.rewrite(skin, all, staging, binds, world, dirty_this_frame, stats);
            }
        }
        for &skin in loose.iter() {
            if let Some(info) = skin_uniform_info.get(&skin).filter(|info| !info.fresh) {
                info.rewrite(skin, false, staging, binds, world, dirty_this_frame, stats);
            }
        }
        // Seldom: the hierarchy of these is not the one that was looked up.
        while let Some(anchor) = self.repath.pop() {
            let Some(skins) = self.pose_groups.get(&anchor).map(|group| group.skins.clone()) else {
                continue;
            };
            for skin in skins {
                self.repath_skin(skin, world);
            }
        }
    }

    /// NVForever: looks up again what `skin` hangs on.
    fn repath_skin(&mut self, skin: MainEntity, world: &PoseWorld) {
        let Some(mut info) = self.skin_uniform_info.remove(&skin) else {
            return;
        };
        self.delist(skin, &info);
        self.find_path(skin, &mut info, world);
        self.enlist(skin, &info);
        self.skin_uniform_info.insert(skin, info);
    }

    /// The end of an extraction: the skins added in it are like the others from now on.
    fn end_frame(&mut self) {
        for skin in self.fresh.drain(..) {
            if let Some(info) = self.skin_uniform_info.get_mut(&skin) {
                info.fresh = false;
            }
        }
    }
}

impl PoseGroup {
    /// Puts the group's lists together again from its skins.
    fn gather(&mut self, skins: &MainEntityHashMap<SkinUniformInfo>) {
        self.stale = false;
        self.tops.clear();
        self.members.clear();
        for skin in &self.skins {
            let Some(info) = skins.get(skin) else {
                continue;
            };
            self.tops.extend_from_slice(&info.tops);
            self.members.push(*skin);
            self.members.extend_from_slice(&info.joints);
        }
        self.tops.sort_unstable();
        self.tops.dedup();
        self.members.sort_unstable();
        self.members.dedup();
    }

    fn verdict(&self, anchor: MainEntity, world: &PoseWorld) -> Verdict {
        let moved = |entity: &MainEntity| world.moved.contains(entity.id());
        if !world.tree_flags {
            // No word on what moved against what: whatever moved is written, as Bevy does.
            return if self.members.iter().any(moved) { Verdict::Dirty } else { Verdict::Unchanged };
        }
        let mut lost = false;
        for top in &self.tops {
            match world.trees.get(top.id()) {
                Ok(tree) if tree.is_changed() => return Verdict::Dirty,
                Ok(_) => {}
                Err(_) => lost = true,
            }
        }
        if lost {
            return Verdict::Odd;
        }
        if moved(&anchor) {
            return Verdict::Rigid;
        }
        if self.members.iter().any(moved) {
            return Verdict::Odd;
        }
        Verdict::Unchanged
    }
}

/// Allocation information about each skin.
struct SkinUniformInfo {
    /// The allocation of the joints within the [`SkinUniforms::current_buffer`].
    allocation: Allocation,
    /// The entities that comprise the joints.
    joints: Vec<MainEntity>,
    /// Optional skeleton parent entity (`ChildOf::parent`) shared across parts of one actor.
    parent: Option<MainEntity>,
    /// NVForever: the skin's inverse bind poses.
    inverse_bindposes: AssetId<SkinnedMeshInverseBindposes>,
    /// NVForever, relative matrices: the lowest ancestor of the mesh that is above every
    /// joint. While nothing below it moves against it, the matrices stand.
    anchor: Option<MainEntity>,
    /// The anchor's children on the ways down to the mesh and the joints.
    tops: Vec<MainEntity>,
    /// Every joint is the mesh itself.
    self_only: bool,
    /// Added in this extraction.
    fresh: bool,
    /// A joint or the mesh was somewhere its hierarchy does not put it (`Verdict::Odd`, or a
    /// misfit): the next time the anchor moves, every matrix is written, not trusted.
    by_hand: bool,
}

impl SkinUniformInfo {
    /// The offset in joints within the [`SkinUniforms::current_staging_buffer`].
    fn offset(&self) -> u32 {
        self.allocation.offset * JOINTS_PER_ALLOCATION_UNIT
    }

    /// NVForever: writes the relative matrices of the joints that moved, or of `all` (and of
    /// all when the mesh moved).
    #[allow(clippy::too_many_arguments)]
    fn rewrite(
        &self,
        skin: MainEntity,
        all: bool,
        staging: &mut [Mat4],
        binds: &Assets<SkinnedMeshInverseBindposes>,
        world: &PoseWorld,
        dirty: &mut Vec<(usize, usize)>,
        stats: &mut PoseStats,
    ) {
        let Some(binds) = binds.get(self.inverse_bindposes) else {
            return;
        };
        let all = all || world.moved.contains(skin.id());
        let offset = self.offset() as usize;
        let mut inverse: Option<MeshInverse> = None;
        let (mut first, mut last) = (usize::MAX, 0usize);
        for (index, (&joint, bind)) in self.joints.iter().zip(binds.iter()).enumerate() {
            // The mesh as its own joint is the identity, written when the skin was added.
            if joint == skin {
                continue;
            }
            let transform = if all {
                world.globals.get(joint.id()).ok()
            } else {
                world.moved.get(joint.id()).ok().map(|(_, transform)| transform)
            };
            let Some(transform) = transform else {
                continue;
            };
            let inverse = inverse
                .get_or_insert_with(|| MeshInverse::of(world.globals.get(skin.id()).ok()));
            staging[offset + index] = inverse.relative(transform) * *bind;
            first = first.min(index);
            last = last.max(index);
        }
        if first <= last {
            dirty.push((offset + first, offset + last + 1));
            stats.rewritten += 1;
            stats.joints_written += (last + 1 - first) as u64;
        }
    }

    /// NVForever: whether the matrices still hold after the anchor moved, asked of the first
    /// and the last joint. The flags say so already; this is for a mesh or joint that
    /// somebody placed by hand in the same frame.
    fn still_fits(
        &self,
        skin: MainEntity,
        staging: &[Mat4],
        binds: &Assets<SkinnedMeshInverseBindposes>,
        world: &PoseWorld,
    ) -> bool {
        let (Some(binds), Ok(mesh)) = (binds.get(self.inverse_bindposes), world.globals.get(skin.id())) else {
            return true;
        };
        let inverse = MeshInverse::of(Some(mesh));
        let offset = self.offset() as usize;
        let count = self.joints.len().min(binds.len());
        let fits_at = |index: usize| {
            let joint = self.joints[index];
            if joint == skin {
                return true;
            }
            let Ok(transform) = world.globals.get(joint.id()) else {
                return true;
            };
            let reach = mesh.translation().abs().max(transform.translation().abs()).max_element();
            fits(&(inverse.relative(transform) * binds[index]), &staging[offset + index], reach)
        };
        count == 0 || (fits_at(0) && fits_at(count - 1))
    }
}

/// Returns true if skinning must use uniforms (and dynamic offsets) because
/// storage buffers aren't supported on the current platform.
pub fn skins_use_uniform_buffers(limits: &WgpuLimits) -> bool {
    bevy_render::storage_buffers_are_unsupported(limits)
}

/// Uploads the buffers containing the joints to the GPU.
pub fn prepare_skins(
    render_device: Res<RenderDevice>,
    render_queue: Res<RenderQueue>,
    uniform: ResMut<SkinUniforms>,
) {
    let uniform = uniform.into_inner();

    if uniform.current_staging_buffer.is_empty() {
        return;
    }
    let table = &mut uniform.table;

    // Swap current and previous buffers.
    mem::swap(&mut uniform.current_buffer, &mut uniform.prev_buffer);

    // Resize the buffers if necessary. Include extra space equal to `MAX_JOINTS`
    // because we need to be able to bind a full uniform buffer's worth of data
    // if skins use uniform buffers on this platform.
    let needed_size = (uniform.current_staging_buffer.len() as u64 + MAX_JOINTS as u64)
        * size_of::<Mat4>() as u64;
    if uniform.current_buffer.size() < needed_size {
        let mut new_size = uniform.current_buffer.size();
        while new_size < needed_size {
            // 1.5× growth factor.
            new_size = (new_size + new_size / 2).next_multiple_of(4);
        }

        // Create the new buffers.
        let buffer_usages = if skins_use_uniform_buffers(&render_device.limits()) {
            BufferUsages::UNIFORM
        } else {
            BufferUsages::STORAGE
        } | BufferUsages::COPY_DST;
        uniform.current_buffer = render_device.create_buffer(&BufferDescriptor {
            label: Some("skin uniform buffer"),
            usage: buffer_usages,
            size: new_size,
            mapped_at_creation: false,
        });
        uniform.prev_buffer = render_device.create_buffer(&BufferDescriptor {
            label: Some("skin uniform buffer"),
            usage: buffer_usages,
            size: new_size,
            mapped_at_creation: false,
        });

        // We've created a new `prev_buffer` but we don't have the previous joint
        // data needed to fill it out correctly. Use the current joint data
        // instead.
        //
        // TODO: This is a bug - will cause motion blur to ignore joint movement
        // for one frame.
        render_queue.write_buffer(
            &uniform.prev_buffer,
            0,
            bytemuck::must_cast_slice(&uniform.current_staging_buffer[..]),
        );
        render_queue.write_buffer(
            &uniform.current_buffer,
            0,
            bytemuck::must_cast_slice(&uniform.current_staging_buffer[..]),
        );
        table.dirty_this_frame.clear();
        table.dirty_last_frame.clear();
        table.stats.frame(
            table.relative,
            table.skin_uniform_info.len(),
            2 * uniform.current_staging_buffer.len() * size_of::<Mat4>(),
        );
        return;
    }

    let mut uploaded = 0;
    if nvf_anim_lod() {
        let limit = uniform.current_staging_buffer.len();
        coalesce_dirty_ranges(
            &table.dirty_this_frame,
            &table.dirty_last_frame,
            limit,
            &mut table.upload_ranges,
        );
        for &(start, end) in &table.upload_ranges {
            render_queue.write_buffer(
                &uniform.current_buffer,
                (start * size_of::<Mat4>()) as u64,
                bytemuck::must_cast_slice(&uniform.current_staging_buffer[start..end]),
            );
            uploaded += (end - start) * size_of::<Mat4>();
        }
        mem::swap(&mut table.dirty_last_frame, &mut table.dirty_this_frame);
        table.dirty_this_frame.clear();
    } else {
        // Write the data from `uniform.current_staging_buffer` into
        // `uniform.current_buffer`.
        render_queue.write_buffer(
            &uniform.current_buffer,
            0,
            bytemuck::must_cast_slice(&uniform.current_staging_buffer[..]),
        );
        uploaded = uniform.current_staging_buffer.len() * size_of::<Mat4>();
        table.dirty_this_frame.clear();
        table.dirty_last_frame.clear();
    }
    table.stats.frame(table.relative, table.skin_uniform_info.len(), uploaded);

    // We don't need to write `uniform.prev_buffer` because we already wrote it
    // last frame, and the data should still be on the GPU.
}

impl PoseStats {
    /// Counts a frame, and says every few seconds what they came to
    /// (`NVF_LESS_CPU_STATS=1`).
    fn frame(&mut self, relative: bool, skins: usize, uploaded: usize) {
        self.frames += 1;
        self.skins += skins as u64;
        self.uploaded_bytes += uploaded as u64;
        if !nvf_less_cpu_stats() {
            return;
        }
        let since = *self.since.get_or_insert_with(std::time::Instant::now);
        if since.elapsed().as_secs() < 5 {
            return;
        }
        let a_frame = |sum: u64| sum as f64 / f64::from(self.frames.max(1));
        info!(
            "less cpu, poses: {}, {:.0} skins a frame, {:.1} rewritten ({:.0} matrices), {:.1} only moved ({:.0} matrices not rewritten), {} misfits, {:.1} KiB a frame uploaded",
            if relative { "on" } else { "off" },
            a_frame(self.skins),
            a_frame(self.rewritten),
            a_frame(self.joints_written),
            a_frame(self.moved_only),
            a_frame(self.joints_saved),
            self.misfits,
            a_frame(self.uploaded_bytes) / 1024.0,
        );
        *self = PoseStats { since: Some(std::time::Instant::now()), ..PoseStats::default() };
    }
}

// Notes on implementation:
// We define the uniform binding as an array<mat4x4<f32>, N> in the shader,
// where N is the maximum number of Mat4s we can fit in the uniform binding,
// which may be as little as 16kB or 64kB. But, we may not need all N.
// We may only need, for example, 10.
//
// If we used uniform buffers ‘normally’ then we would have to write a full
// binding of data for each dynamic offset binding, which is wasteful, makes
// the buffer much larger than it needs to be, and uses more memory bandwidth
// to transfer the data, which then costs frame time So @superdump came up
// with this design: just bind data at the specified offset and interpret
// the data at that offset as an array<T, N> regardless of what is there.
//
// So instead of writing N Mat4s when you only need 10, you write 10, and
// then pad up to the next dynamic offset alignment. Then write the next.
// And for the last dynamic offset binding, make sure there is a full binding
// of data after it so that the buffer is of size
// `last dynamic offset` + `array<mat4x4<f32>>`.
//
// Then when binding the first dynamic offset, the first 10 entries in the array
// are what you expect, but if you read the 11th you’re reading ‘invalid’ data
// which could be padding or could be from the next binding.
//
// In this way, we can pack ‘variable sized arrays’ into uniform buffer bindings
// which normally only support fixed size arrays. You just have to make sure
// in the shader that you only read the values that are valid for that binding.
#[allow(clippy::too_many_arguments)]
pub fn extract_skins(
    skin_uniforms: ResMut<SkinUniforms>,
    skinned_meshes: Extract<Query<(Entity, &SkinnedMesh, Option<&ChildOf>)>>,
    changed_skinned_meshes: Extract<
        Query<
            (Entity, &ViewVisibility, &SkinnedMesh, Option<&ChildOf>),
            Or<(
                Changed<ViewVisibility>,
                Changed<SkinnedMesh>,
                AssetChanged<SkinnedMesh>,
            )>,
        >,
    >,
    // NVForever: a mesh given another parent has another way up (`SkinTable::find_path`).
    reparented: Extract<Query<Entity, (With<SkinnedMesh>, Changed<ChildOf>)>>,
    skinned_mesh_inverse_bindposes: Extract<Res<Assets<SkinnedMeshInverseBindposes>>>,
    // NVForever: `'static` where Bevy leaves the lifetime out, so that the four can be handed
    // on together (`PoseWorld`).
    changed_transforms: Extract<Query<(Entity, &'static GlobalTransform), Changed<GlobalTransform>>>,
    joints: Extract<Query<&'static GlobalTransform>>,
    parents: Extract<Query<&'static ChildOf>>,
    trees: Extract<Query<Ref<'static, TransformTreeChanged>>>,
    static_trees: Extract<Option<Res<StaticTransformOptimizations>>>,
    mut removed_skinned_meshes_query: Extract<RemovedComponents<SkinnedMesh>>,
    mut skeleton_changed: Local<MainEntityHashMap<bool>>,
) {
    let SkinUniforms { current_staging_buffer, table, .. } = skin_uniforms.into_inner();
    let world = PoseWorld {
        globals: &joints,
        moved: &changed_transforms,
        parents: &parents,
        trees: &trees,
        tree_flags: static_trees.as_deref().is_some_and(StaticTransformOptimizations::is_enabled),
    };
    extract_skins_into(
        current_staging_buffer,
        table,
        // Every skinned mesh that changed one of (1) visibility; (2) joint entities (part of
        // `SkinnedMesh`); (3) the associated `SkinnedMeshInverseBindposes` asset.
        changed_skinned_meshes.iter().map(|(entity, visible, skin, parent)| {
            (entity, visible.get(), skin, parent.map(ChildOf::parent))
        }),
        reparented.iter(),
        // Only remove a skin if we didn't pick it up above. It's possible that a necessary
        // component was removed and re-added in the same frame.
        removed_skinned_meshes_query
            .read()
            .filter(|entity| !changed_skinned_meshes.contains(*entity)),
        &skinned_meshes,
        &skinned_mesh_inverse_bindposes,
        &world,
        &mut skeleton_changed,
    );
}

/// What [`extract_skins`] does, given what it reads.
#[allow(clippy::too_many_arguments)]
fn extract_skins_into<'m>(
    staging: &mut Vec<Mat4>,
    table: &mut SkinTable,
    changed: impl Iterator<Item = (Entity, bool, &'m SkinnedMesh, Option<Entity>)>,
    reparented: impl Iterator<Item = Entity>,
    gone: impl Iterator<Item = Entity>,
    skinned_meshes: &Query<(Entity, &SkinnedMesh, Option<&ChildOf>)>,
    skinned_mesh_inverse_bindposes: &Assets<SkinnedMeshInverseBindposes>,
    world: &PoseWorld,
    skeleton_changed: &mut MainEntityHashMap<bool>,
) {
    // Find skins that have become visible or invisible on this frame. Allocate,
    // reallocate, or free space for them as necessary.
    for (skinned_mesh_entity, visible, skinned_mesh, parent) in changed {
        // Remove the skin if it existed last frame.
        let skinned_mesh_entity = MainEntity::from(skinned_mesh_entity);
        table.remove_skin(skinned_mesh_entity);

        // If the skin is invisible, we're done.
        if !visible {
            continue;
        }

        // Initialize the skin.
        table.add_skin(
            staging,
            skinned_mesh_entity,
            skinned_mesh,
            parent.map(MainEntity::from),
            skinned_mesh_inverse_bindposes,
            world,
        );
    }

    if table.relative {
        // NVForever: relative to the meshes, only what a bone moved. A skin keeps its place
        // in the buffer when its mesh is given another parent (the mesh's instance data,
        // which names that place, is not extracted again for it).
        for mesh in reparented {
            table.repath_skin(MainEntity::from(mesh), world);
        }
        table.extract_relative(staging, skinned_mesh_inverse_bindposes, world);
    } else {
        extract_world_space(table, staging, skinned_meshes, skinned_mesh_inverse_bindposes, world, skeleton_changed);
    }

    // Delete skins that became invisible.
    for skinned_mesh_entity in gone {
        table.remove_skin(skinned_mesh_entity.into());
    }
    table.end_frame();
}

/// Bevy's world-space matrices (`NVF_ROOT_POSES=0`): extract the transforms for all joints
/// from the scene, and write them into the staging buffer at the appropriate spot.
fn extract_world_space(
    table: &mut SkinTable,
    staging: &mut [Mat4],
    skinned_meshes: &Query<(Entity, &SkinnedMesh, Option<&ChildOf>)>,
    skinned_mesh_inverse_bindposes: &Assets<SkinnedMeshInverseBindposes>,
    world: &PoseWorld,
    skeleton_changed: &mut MainEntityHashMap<bool>,
) {
    let use_lod = nvf_anim_lod();
    let changed_transforms = world.moved;
    if use_lod && changed_transforms.is_empty() {
        return;
    }
    if use_lod {
        if table.skeleton_groups_dirty {
            table.rebuild_skeleton_groups();
        }
        skeleton_changed.clear();
    }
    for (skin_entity, skin, parent) in skinned_meshes {
        if use_lod {
            if let Some(parent_entity) = parent.map(ChildOf::parent) {
                let parent_main = MainEntity::from(parent_entity);
                if let Some(group) = table.skeleton_groups.get(&parent_main) {
                    if group.skin_count > 1 {
                        let any_changed =
                            *skeleton_changed.entry(parent_main).or_insert_with(|| {
                                changed_transforms.contains(parent_entity)
                                    || group
                                        .joints
                                        .iter()
                                        .any(|&j| changed_transforms.contains(j.id()))
                            });
                        if !any_changed {
                            continue;
                        }
                    }
                }
            }
        }
        extract_joints_for_skin(
            skin_entity.into(),
            skin,
            table,
            staging,
            skinned_mesh_inverse_bindposes,
            changed_transforms,
        );
    }
}

/// Extracts all joints for a single skin and writes their transforms into the
/// CPU staging buffer.
fn extract_joints_for_skin(
    skin_entity: MainEntity,
    skin: &SkinnedMesh,
    table: &mut SkinTable,
    staging: &mut [Mat4],
    skinned_mesh_inverse_bindposes: &Assets<SkinnedMeshInverseBindposes>,
    changed_transforms: &Query<(Entity, &GlobalTransform), Changed<GlobalTransform>>,
) {
    // Fetch information about the skin.
    let Some(skin_uniform_info) = table.skin_uniform_info.get(&skin_entity) else {
        return;
    };
    // If we initialized the skin this frame, we already populated all
    // the joints, so there's no need to populate them again.
    if skin_uniform_info.fresh {
        return;
    }
    let Some(skinned_mesh_inverse_bindposes) =
        skinned_mesh_inverse_bindposes.get(&skin.inverse_bindposes)
    else {
        return;
    };

    let offset = skin_uniform_info.offset() as usize;
    let mut min_written = usize::MAX;
    let mut max_written = 0usize;

    // Calculate and write in the new joint matrices, if they changed this frame.
    for (joint_index, (&joint, skinned_mesh_inverse_bindpose)) in skin
        .joints
        .iter()
        .zip(skinned_mesh_inverse_bindposes.iter())
        .enumerate()
    {
        // Skip if the global transform for this joint didn't change.
        let Ok((_, joint_transform)) = changed_transforms.get(joint) else {
            continue;
        };

        let joint_matrix = joint_transform.affine() * *skinned_mesh_inverse_bindpose;
        staging[offset + joint_index] = joint_matrix;
        min_written = min_written.min(joint_index);
        max_written = max_written.max(joint_index);
    }

    if min_written <= max_written {
        table.mark_dirty(offset + min_written, offset + max_written + 1);
        table.stats.rewritten += 1;
        table.stats.joints_written += (max_written + 1 - min_written) as u64;
    }
}

impl SkinTable {
    /// Allocates space for a new skin in the buffers, and populates its joints.
    fn add_skin(
        &mut self,
        staging: &mut Vec<Mat4>,
        skinned_mesh_entity: MainEntity,
        skinned_mesh: &SkinnedMesh,
        parent: Option<MainEntity>,
        skinned_mesh_inverse_bindposes: &Assets<SkinnedMeshInverseBindposes>,
        world: &PoseWorld,
    ) {
        // Allocate space for the joints.
        let Some(allocation) = self.allocator.allocate(
            skinned_mesh
                .joints
                .len()
                .div_ceil(JOINTS_PER_ALLOCATION_UNIT as usize) as u32,
        ) else {
            error!(
                "Out of space for skin: {:?}. Tried to allocate space for {:?} joints.",
                skinned_mesh_entity,
                skinned_mesh.joints.len()
            );
            return;
        };

        // Store that allocation.
        let mut skin_uniform_info = SkinUniformInfo {
            allocation,
            joints: skinned_mesh
                .joints
                .iter()
                .map(|entity| MainEntity::from(*entity))
                .collect(),
            parent,
            inverse_bindposes: skinned_mesh.inverse_bindposes.id(),
            anchor: None,
            tops: Vec::new(),
            self_only: false,
            fresh: true,
            by_hand: false,
        };

        let skinned_mesh_inverse_bindposes =
            skinned_mesh_inverse_bindposes.get(&skinned_mesh.inverse_bindposes);

        // NVForever: relative to the mesh (`nvf_root_poses`).
        let inverse = self
            .relative
            .then(|| MeshInverse::of(world.globals.get(skinned_mesh_entity.id()).ok()));

        let offset = skin_uniform_info.offset() as usize;
        for (joint_index, &joint) in skinned_mesh.joints.iter().enumerate() {
            // Calculate the initial joint matrix.
            let skinned_mesh_inverse_bindpose =
                skinned_mesh_inverse_bindposes.and_then(|skinned_mesh_inverse_bindposes| {
                    skinned_mesh_inverse_bindposes.get(joint_index)
                });
            let joint_matrix = match (skinned_mesh_inverse_bindpose, world.globals.get(joint)) {
                (Some(skinned_mesh_inverse_bindpose), Ok(transform)) => match &inverse {
                    // The mesh as its own joint: the identity, with no rounding.
                    Some(_) if joint == skinned_mesh_entity.id() => *skinned_mesh_inverse_bindpose,
                    Some(inverse) => inverse.relative(transform) * *skinned_mesh_inverse_bindpose,
                    None => transform.affine() * *skinned_mesh_inverse_bindpose,
                },
                _ => Mat4::IDENTITY,
            };

            // Write in the new joint matrix, growing the staging buffer if
            // necessary.
            let buffer_index = offset + joint_index;
            if staging.len() < buffer_index + 1 {
                staging.resize(buffer_index + 1, Mat4::IDENTITY);
            }
            staging[buffer_index] = joint_matrix;
        }

        self.mark_dirty(offset, offset + skinned_mesh.joints.len());

        // Record the number of joints.
        self.total_joints += skinned_mesh.joints.len();

        if self.relative {
            self.find_path(skinned_mesh_entity, &mut skin_uniform_info, world);
            self.enlist(skinned_mesh_entity, &skin_uniform_info);
        }
        self.skin_uniform_info
            .insert(skinned_mesh_entity, skin_uniform_info);
        self.skeleton_groups_dirty = true;
        self.fresh.push(skinned_mesh_entity);
    }

    /// Deallocates a skin and removes it from the table.
    fn remove_skin(&mut self, skinned_mesh_entity: MainEntity) {
        let Some(old_skin_uniform_info) = self.skin_uniform_info.remove(&skinned_mesh_entity)
        else {
            return;
        };
        if self.relative {
            self.delist(skinned_mesh_entity, &old_skin_uniform_info);
        }

        // Free the allocation.
        self.allocator.free(old_skin_uniform_info.allocation);

        // Update the total number of joints.
        self.total_joints -= old_skin_uniform_info.joints.len();
        self.skeleton_groups_dirty = true;
    }
}

/// NVForever: a skin table without a GPU, so that a test outside this crate can hold the
/// matrices of the two ways ([`nvf_root_poses`]) to each other (nvf-assets
/// `actor/skin_matrix_tests.rs`; this crate's own tests do not build on their own). It is
/// fed by [`NvfSkinWorld::extract`] with what [`extract_skins`] reads, every skin taken as
/// visible.
pub struct NvfSkinProbe {
    staging: Vec<Mat4>,
    table: SkinTable,
}

impl NvfSkinProbe {
    pub fn new(relative: bool) -> Self {
        Self { staging: Vec::new(), table: SkinTable::new(relative) }
    }

    /// The matrices of `mesh` as the shader is given them.
    pub fn matrices(&self, mesh: Entity) -> Option<&[Mat4]> {
        let info = self.table.skin_uniform_info.get(&MainEntity::from(mesh))?;
        Some(&self.staging[info.offset() as usize..][..info.joints.len()])
    }

    /// Whether the last extraction wrote a matrix of any skin.
    pub fn wrote(&self) -> bool {
        !self.table.dirty_this_frame.is_empty()
    }

    /// What the matrices of `mesh` hang on: its anchor and the anchor's children on the ways
    /// down, in order of their ids.
    pub fn path(&self, mesh: Entity) -> Option<(Option<Entity>, Vec<Entity>)> {
        let info = self.table.skin_uniform_info.get(&MainEntity::from(mesh))?;
        Some((info.anchor.map(|a| a.id()), info.tops.iter().map(|t| t.id()).collect()))
    }

    /// Whether every joint of `mesh` is the mesh itself.
    pub fn self_only(&self, mesh: Entity) -> bool {
        self.table.skin_uniform_info.get(&MainEntity::from(mesh)).is_some_and(|info| info.self_only)
    }

    /// The skins with joints and no anchor.
    pub fn loose(&self) -> Vec<Entity> {
        self.table.loose.iter().map(|skin| skin.id()).collect()
    }

    /// Whether nothing is left of any skin.
    pub fn is_empty(&self) -> bool {
        self.table.skin_uniform_info.is_empty() && self.table.pose_groups.is_empty() && self.table.loose.is_empty()
    }

    /// Skins whose anchor moved with nothing written, their matrices, and the skins whose
    /// matrices did not fit after such a move, since the probe was made.
    pub fn counts(&self) -> (u64, u64, u64) {
        let stats = &self.table.stats;
        (stats.moved_only, stats.joints_saved, stats.misfits)
    }
}

/// NVForever: what [`extract_skins`] reads of the main world, as a parameter of a system
/// there ([`NvfSkinProbe`]).
#[derive(SystemParam)]
pub struct NvfSkinWorld<'w, 's> {
    changed: Query<'w, 's, (Entity, &'static SkinnedMesh, Option<&'static ChildOf>), Changed<SkinnedMesh>>,
    reparented: Query<'w, 's, Entity, (With<SkinnedMesh>, Changed<ChildOf>)>,
    skinned: Query<'w, 's, (Entity, &'static SkinnedMesh, Option<&'static ChildOf>)>,
    binds: Res<'w, Assets<SkinnedMeshInverseBindposes>>,
    moved: Query<'w, 's, (Entity, &'static GlobalTransform), Changed<GlobalTransform>>,
    globals: Query<'w, 's, &'static GlobalTransform>,
    parents: Query<'w, 's, &'static ChildOf>,
    trees: Query<'w, 's, Ref<'static, TransformTreeChanged>>,
    flags: Option<Res<'w, StaticTransformOptimizations>>,
    removed: RemovedComponents<'w, 's, SkinnedMesh>,
    scratch: Local<'s, MainEntityHashMap<bool>>,
}

impl NvfSkinWorld<'_, '_> {
    /// One extraction into each of `probes`.
    pub fn extract<'p>(&mut self, probes: impl IntoIterator<Item = &'p mut NvfSkinProbe>) {
        let world = PoseWorld {
            globals: &self.globals,
            moved: &self.moved,
            parents: &self.parents,
            trees: &self.trees,
            tree_flags: self.flags.as_deref().is_some_and(StaticTransformOptimizations::is_enabled),
        };
        let changed = &self.changed;
        let gone: Vec<Entity> = self.removed.read().filter(|entity| !changed.contains(*entity)).collect();
        for probe in probes {
            // What `prepare_skins` does with the ranges.
            probe.table.dirty_this_frame.clear();
            extract_skins_into(
                &mut probe.staging,
                &mut probe.table,
                changed.iter().map(|(entity, skin, parent)| (entity, true, skin, parent.map(ChildOf::parent))),
                self.reparented.iter(),
                gone.iter().copied(),
                &self.skinned,
                &self.binds,
                &world,
                &mut self.scratch,
            );
        }
    }
}

// NOTE: The skinned joints uniform buffer has to be bound at a dynamic offset per
// entity and so cannot currently be batched on WebGL 2.
pub fn no_automatic_skin_batching(
    mut commands: Commands,
    query: Query<Entity, (With<SkinnedMesh>, Without<NoAutomaticBatching>)>,
    render_device: Res<RenderDevice>,
) {
    if !skins_use_uniform_buffers(&render_device.limits()) {
        return;
    }

    for entity in &query {
        commands.entity(entity).try_insert(NoAutomaticBatching);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coalesce_dirty_ranges_merges_overlapping_and_nearby_ranges_and_clamps() {
        let mut out = Vec::new();
        coalesce_dirty_ranges(&[(40, 60), (0, 10)], &[(15, 25), (120, 200)], 150, &mut out);
        // [0, 10) and [15, 25) have gap 5 <= 16 -> [0, 25); [40, 60) has gap 15 <= 16 -> [0, 60).
        // [120, 200) clamps to [120, 150) and stays separate (gap 60 > 16).
        assert_eq!(out, vec![(0, 60), (120, 150)]);

        coalesce_dirty_ranges(&[], &[], 150, &mut out);
        assert!(out.is_empty());
    }
}
