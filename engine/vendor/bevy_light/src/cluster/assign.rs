//! Assigning objects to clusters.

use bevy_camera::{
    primitives::{Aabb, Frustum, Sphere},
    visibility::{RenderLayers, ViewVisibility},
    Camera,
};
use bevy_ecs::{
    entity::Entity,
    query::{Has, Or, With},
    system::{Local, Query, Res},
};
use bevy_math::{
    ops::{self, sin_cos},
    Mat4, UVec3, Vec2, Vec3, Vec3A, Vec3Swizzles as _, Vec4, Vec4Swizzles as _,
};
use bevy_shape::HalfSpace;
use bevy_transform::components::GlobalTransform;
use tracing::{error, warn};

use super::nvf_bits::{
    nvf_cluster_bits, nvf_less_cpu_stats, AssignStats, NvfClusterKind, NvfLampUnseen, ViewInputs,
};
use super::{ClusterConfig, ClusterFarZMode, ClusteredDecal, Clusters, GlobalClusterSettings};
use crate::{
    cluster::ClusterableObjects, EnvironmentMapLight, IrradianceVolume, LightProbe, PointLight,
    RectLight, SpotLight, VolumetricLight,
};

const NDC_MIN: Vec2 = Vec2::NEG_ONE;
const NDC_MAX: Vec2 = Vec2::ONE;

const VEC2_HALF: Vec2 = Vec2::splat(0.5);
const VEC2_HALF_NEGATIVE_Y: Vec2 = Vec2::new(0.5, -0.5);

/// The depth of the farthest cluster that we use for the first frame if
/// [`ClusterFarZMode::MaxClusterableObjectRange`] is in use.
///
/// We use this arbitrary value because, on the first frame, we have no
/// clustering from the previous frame to refer to.
const DEFAULT_FAR_DEPTH: f32 = 1000.0;

/// Data required for assigning objects to clusters.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ClusterableObjectAssignmentData {
    entity: Entity,
    // TODO: We currently ignore the scale on the transform. This is confusing.
    // Replace with an `Isometry3d`.
    transform: GlobalTransform,
    range: f32,
    object_type: ClusterableObjectType,
    render_layers: RenderLayers,
}

impl ClusterableObjectAssignmentData {
    pub fn sphere(&self) -> Sphere {
        Sphere {
            center: self.transform.translation_vec3a(),
            radius: self.range,
        }
    }
}

/// Data needed to assign objects to clusters that's specific to the type of
/// clusterable object.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ClusterableObjectType {
    /// Data needed to assign point lights to clusters.
    PointLight {
        /// Whether shadows are enabled for this point light.
        ///
        /// This is used for sorting the light list.
        shadow_maps_enabled: bool,

        /// Whether this light interacts with volumetrics.
        ///
        /// This is used for sorting the light list.
        volumetric: bool,
    },

    /// Data needed to assign spot lights to clusters.
    SpotLight {
        /// Whether shadows are enabled for this spot light.
        ///
        /// This is used for sorting the light list.
        shadow_maps_enabled: bool,

        /// Whether this light interacts with volumetrics.
        ///
        /// This is used for sorting the light list.
        volumetric: bool,

        /// The outer angle of the light cone in radians.
        outer_angle: f32,
    },

    /// Marks that the clusterable object is a rectangle light.
    RectLight,

    /// Marks that the clusterable object is a reflection probe.
    ReflectionProbe,

    /// Marks that the clusterable object is an irradiance volume.
    IrradianceVolume,

    /// Marks that the clusterable object is a decal.
    Decal,
}

impl ClusterableObjectType {
    /// Returns a tuple that can be sorted to obtain the order in which indices
    /// to clusterable objects must be stored in the cluster offsets and counts
    /// list.
    ///
    /// Generally, we sort first by type, then, for lights, by whether shadows
    /// are enabled (enabled before disabled), and then whether volumetrics are
    /// enabled (enabled before disabled).
    pub fn ordering(&self) -> (u8, bool, bool) {
        match *self {
            ClusterableObjectType::PointLight {
                shadow_maps_enabled,
                volumetric,
            } => (0, !shadow_maps_enabled, !volumetric),
            ClusterableObjectType::SpotLight {
                shadow_maps_enabled,
                volumetric,
                ..
            } => (1, !shadow_maps_enabled, !volumetric),
            ClusterableObjectType::RectLight => (2, false, false),
            ClusterableObjectType::ReflectionProbe => (3, false, false),
            ClusterableObjectType::IrradianceVolume => (4, false, false),
            ClusterableObjectType::Decal => (5, false, false),
        }
    }
}

/// Bounding spheres for spotlight cone tests depend on the view-space grid
/// alone. Retain one grid in place of the old scratch vector. Only a spotlight
/// that reaches a view can initialise it or displace the previous grid.
#[derive(Default)]
pub(crate) struct SpotGrid {
    last: Option<GridInputs>,
    spheres: Vec<Option<Sphere>>,
}

#[derive(PartialEq, Eq)]
struct GridInputs {
    screen: bevy_math::UVec2,
    tile: bevy_math::UVec2,
    dimensions: UVec3,
    near: u32,
    far: u32,
    orthographic: bool,
    view_from_clip: [u32; 16],
}

impl SpotGrid {
    fn prepare(&mut self, inputs: GridInputs, count: usize) {
        if self.last.as_ref() == Some(&inputs) && self.spheres.len() == count {
            return;
        }
        self.spheres.clear();
        self.spheres.resize(count, None);
        self.last = Some(inputs);
    }
}

// NVForever spawns a room probe before its first cube reaches the GPU.
// Until a lighting component arrives, extraction has no index for it.
// Counting the empty probe as an irradiance volume would also leave the
// cluster header one index longer than the payload.
type ReadyLightProbe = (
    With<LightProbe>,
    Or<(With<EnvironmentMapLight>, With<IrradianceVolume>)>,
);

/// NVForever: the objects as they were gathered last frame, and which gathering that was
/// (`nvf_bits.rs`): a view keeps its bits while nothing changes.
#[derive(Default)]
pub(crate) struct NvfGathered {
    last: Vec<ClusterableObjectAssignmentData>,
    gathering: u64,
    stats: AssignStats,
}

/// Clusters point lights, spot lights, light probes, and decals.
///
/// NOTE: Run this before `update_point_light_frusta`!
pub(crate) fn assign_objects_to_clusters(
    mut views: Query<(
        &GlobalTransform,
        &Camera,
        &Frustum,
        Option<&ClusterConfig>,
        &mut Clusters,
        Option<&RenderLayers>,
    )>,
    point_lights_query: Query<(
        Entity,
        &GlobalTransform,
        &ViewVisibility,
        &PointLight,
        Option<&RenderLayers>,
        Option<&VolumetricLight>,
        Option<&NvfLampUnseen>,
    )>,
    spot_lights_query: Query<(
        Entity,
        &GlobalTransform,
        &ViewVisibility,
        &SpotLight,
        Option<&RenderLayers>,
        Option<&VolumetricLight>,
        Option<&NvfLampUnseen>,
    )>,
    rect_lights_query: Query<(
        Entity,
        &GlobalTransform,
        &ViewVisibility,
        &RectLight,
        Option<&RenderLayers>,
    )>,
    light_probes_query: Query<
        (
            Entity,
            &GlobalTransform,
            &ViewVisibility,
            Has<EnvironmentMapLight>,
        ),
        ReadyLightProbe,
    >,
    decals_query: Query<(Entity, &GlobalTransform, &ViewVisibility), With<ClusteredDecal>>,
    mut clusterable_objects: Local<Vec<ClusterableObjectAssignmentData>>,
    mut spot_grid: Local<SpotGrid>,
    mut nvf: Local<NvfGathered>,
    mut max_clusterable_objects_warning_emitted: Local<bool>,
    global_cluster_settings: Option<Res<GlobalClusterSettings>>,
) {
    let Some(global_cluster_settings) = global_cluster_settings else {
        return;
    };

    let room_box = probe_clip_mode();
    // NVForever: last frame's objects are kept to compare with, and their vector is used again.
    let nvf = &mut *nvf;
    let nvf_start = bevy_platform::time::Instant::now();
    let nvf_bits = nvf_cluster_bits(&global_cluster_settings);
    // A lamp whose light reaches nothing in view goes into no cluster, unless it casts shadows.
    let mut nvf_unseen = 0;
    let mut nvf_lit = |unseen: Option<&NvfLampUnseen>, at: Vec3, range: f32, shadows: bool| {
        let lit = shadows || !unseen.is_some_and(|u| u.holds(at, range));
        nvf_unseen += usize::from(!lit);
        lit
    };
    core::mem::swap(&mut *clusterable_objects, &mut nvf.last);
    clusterable_objects.clear();

    // Collect clusterable objects if GPU clustering is disabled.
    if global_cluster_settings.gpu_clustering.is_none() {
        // collect just the relevant query data into a persisted vec to avoid reallocating each frame
        clusterable_objects.extend(point_lights_query.iter().filter_map(
            |(entity, transform, view_visibility, point_light, maybe_layers, volumetric, unseen)| {
                if view_visibility.get()
                    && nvf_lit(
                        unseen,
                        transform.translation(),
                        point_light.range,
                        point_light.shadow_maps_enabled,
                    )
                {
                    Some(ClusterableObjectAssignmentData {
                        entity,
                        transform: GlobalTransform::from_translation(transform.translation()),
                        range: point_light.range,
                        object_type: ClusterableObjectType::PointLight {
                            shadow_maps_enabled: point_light.shadow_maps_enabled,
                            volumetric: volumetric.is_some(),
                        },
                        render_layers: maybe_layers.unwrap_or_default().clone(),
                    })
                } else {
                    None
                }
            },
        ));
        clusterable_objects.extend(spot_lights_query.iter().filter_map(
            |(entity, transform, view_visibility, spot_light, maybe_layers, volumetric, unseen)| {
                if view_visibility.get()
                    && nvf_lit(
                        unseen,
                        transform.translation(),
                        spot_light.range,
                        spot_light.shadow_maps_enabled,
                    )
                {
                    Some(ClusterableObjectAssignmentData {
                        entity,
                        transform: *transform,
                        range: spot_light.range,
                        object_type: ClusterableObjectType::SpotLight {
                            outer_angle: spot_light.outer_angle,
                            shadow_maps_enabled: spot_light.shadow_maps_enabled,
                            volumetric: volumetric.is_some(),
                        },
                        render_layers: maybe_layers.unwrap_or_default().clone(),
                    })
                } else {
                    None
                }
            },
        ));

        // Gather up rect lights if we're clustering them.
        if global_cluster_settings.supports_storage_buffers {
            clusterable_objects.extend(rect_lights_query.iter().filter_map(
                |(entity, transform, view_visibility, rect_light, maybe_layers)| {
                    if view_visibility.get() {
                        Some(ClusterableObjectAssignmentData {
                            entity,
                            transform: *transform,
                            range: rect_light.range,
                            object_type: ClusterableObjectType::RectLight,
                            render_layers: maybe_layers.unwrap_or_default().clone(),
                        })
                    } else {
                        None
                    }
                },
            ));
        }

        // Gather up light probes, but only if we're clustering them.
        //
        // UBOs aren't large enough to hold indices for light probes, so we can't
        // cluster light probes on such platforms (mainly WebGL 2). Besides, those
        // platforms typically lack bindless textures, so multiple light probes
        // wouldn't be supported anyhow.
        if global_cluster_settings.supports_storage_buffers {
            clusterable_objects.extend(light_probes_query.iter().filter_map(
                |(entity, transform, view_visibility, is_reflection_probe)| {
                    if view_visibility.get() {
                        Some(ClusterableObjectAssignmentData {
                            entity,
                            transform: *transform,
                            range: transform.radius_vec3a(Vec3A::ONE),
                            object_type: if is_reflection_probe {
                                ClusterableObjectType::ReflectionProbe
                            } else {
                                ClusterableObjectType::IrradianceVolume
                            },
                            render_layers: RenderLayers::default(),
                        })
                    } else {
                        None
                    }
                },
            ));
        }

        // Add decals if the current platform supports them.
        if global_cluster_settings.clustered_decals_are_usable {
            clusterable_objects.extend(decals_query.iter().filter_map(
                |(entity, transform, view_visibility)| {
                    if view_visibility.get() {
                        Some(ClusterableObjectAssignmentData {
                            entity,
                            transform: *transform,
                            range: transform.scale().length(),
                            object_type: ClusterableObjectType::Decal,
                            render_layers: RenderLayers::default(),
                        })
                    } else {
                        None
                    }
                },
            ));
        }

        if clusterable_objects.len()
            > global_cluster_settings.max_uniform_buffer_clusterable_objects
            && !global_cluster_settings.supports_storage_buffers
        {
            clusterable_objects.sort_by_cached_key(|clusterable_object| {
                (
                    clusterable_object.object_type.ordering(),
                    clusterable_object.entity,
                )
            });

            if clusterable_objects.len()
                > global_cluster_settings.max_uniform_buffer_clusterable_objects
                && !*max_clusterable_objects_warning_emitted
            {
                warn!(
                    "max_uniform_buffer_clusterable_objects ({}) exceeded",
                    global_cluster_settings.max_uniform_buffer_clusterable_objects
                );
                *max_clusterable_objects_warning_emitted = true;
            }

            clusterable_objects
                .truncate(global_cluster_settings.max_uniform_buffer_clusterable_objects);
        }
    }

    // NVForever: another number for other objects.
    if *clusterable_objects != nvf.last {
        nvf.gathering += 1;
    }
    nvf.stats.unseen += nvf_unseen;

    for (camera_transform, camera, frustum, config, clusters, maybe_layers) in &mut views {
        let view_layers = maybe_layers.unwrap_or_default();
        let clusters = clusters.into_inner();
        let config = config.copied().unwrap_or_default();

        if matches!(config, ClusterConfig::None) {
            clusters.clear(&global_cluster_settings);
            continue;
        }

        let screen_size = match camera.physical_viewport_size() {
            Some(screen_size) if screen_size.x != 0 && screen_size.y != 0 => screen_size,
            _ => {
                clusters.clear(&global_cluster_settings);
                continue;
            }
        };

        let mut requested_cluster_dimensions = config.dimensions_for_screen_size(screen_size);

        let world_from_view = camera_transform.affine();
        let view_from_world_scale = camera_transform.compute_transform().scale.recip();
        let view_from_world_scale_max = view_from_world_scale.abs().max_element();
        let view_from_world = Mat4::from(world_from_view.inverse());
        let is_orthographic = camera.clip_from_view().w_axis.w == 1.0;

        let far_z = match config.far_z_mode() {
            ClusterFarZMode::MaxClusterableObjectRange => {
                clusters.last_frame_farthest_z.unwrap_or(DEFAULT_FAR_DEPTH)
            }
            ClusterFarZMode::Constant(far) => far,
        };
        let first_slice_depth = match (is_orthographic, requested_cluster_dimensions.z) {
            (true, _) => {
                // NOTE: Based on glam's Mat4::orthographic_rh(), as used to calculate the orthographic projection
                // matrix, we can calculate the projection's view-space near plane as follows:
                // component 3,2 = r * near and 2,2 = r where r = 1.0 / (near - far)
                // There is a caveat here that when calculating the projection matrix, near and far were swapped to give
                // reversed z, consistent with the perspective projection. So,
                // 3,2 = r * far and 2,2 = r where r = 1.0 / (far - near)
                // rearranging r = 1.0 / (far - near), r * (far - near) = 1.0, r * far - 1.0 = r * near, near = (r * far - 1.0) / r
                // = (3,2 - 1.0) / 2,2
                (camera.clip_from_view().w_axis.z - 1.0) / camera.clip_from_view().z_axis.z
            }
            (false, 1) => config.first_slice_depth().max(far_z),
            _ => config.first_slice_depth(),
        };
        let first_slice_depth = first_slice_depth * view_from_world_scale.z;

        // NOTE: Ensure the far_z is at least as far as the first_depth_slice to avoid clustering problems.
        let far_z = far_z.max(first_slice_depth);
        let cluster_factors = calculate_cluster_factors(
            first_slice_depth,
            far_z,
            requested_cluster_dimensions.z as f32,
            is_orthographic,
        );

        // If the dynamic resizing feature is on, use the last frame's cluster
        // index count to determine the new number of clusters.
        // We don’t need to do this if storage buffers are available, because we have plenty of space in that case.
        if config.dynamic_resizing()
            && !global_cluster_settings.supports_storage_buffers
            && let Some(last_frame_cluster_index_count) =
                clusters.last_frame_total_cluster_index_count
            && last_frame_cluster_index_count
                > global_cluster_settings.view_cluster_bindings_max_indices
        {
            // scale x and y cluster count to be able to fit all our indices

            // we take the ratio of the actual indices over the index estimate.
            // this is not guaranteed to be small enough due to overlapped tiles, but
            // the conservative estimate is more than sufficient to cover the
            // difference
            let index_ratio = global_cluster_settings.view_cluster_bindings_max_indices as f32
                / last_frame_cluster_index_count as f32;
            let xy_ratio = index_ratio.sqrt();

            requested_cluster_dimensions.x =
                ((requested_cluster_dimensions.x as f32 * xy_ratio).floor() as u32).max(1);
            requested_cluster_dimensions.y =
                ((requested_cluster_dimensions.y as f32 * xy_ratio).floor() as u32).max(1);
        }

        clusters.update(screen_size, requested_cluster_dimensions);
        clusters.near = first_slice_depth;
        clusters.far = far_z;

        // NOTE: Maximum 4096 clusters due to uniform buffer size constraints
        debug_assert!(
            clusters.dimensions.x * clusters.dimensions.y * clusters.dimensions.z <= 4096
        );

        let view_from_clip = camera.clip_from_view().inverse();

        let cluster_count =
            (clusters.dimensions.x * clusters.dimensions.y * clusters.dimensions.z) as usize;
        // NVForever: with the bits the lists stay empty; and with the same camera, clusters and
        // objects as last frame, the bits, the farthest depth and the count stay as they are.
        clusters.reset_for_new_frame(
            if nvf_bits { 0 } else { cluster_count },
            &global_cluster_settings,
        );
        if nvf_bits {
            let inputs = ViewInputs {
                world_from_view,
                clip_from_view: camera.clip_from_view(),
                frustum: frustum.half_spaces,
                layers: view_layers.clone(),
                screen: screen_size,
                dimensions: clusters.dimensions,
                near: first_slice_depth,
                far: far_z,
                objects: nvf.gathering,
            };
            if clusters.nvf_bits.live && clusters.nvf_bits.inputs.as_ref() == Some(&inputs) {
                nvf.stats.kept += 1;
                nvf.stats
                    .view(clusters.nvf_bits.objects.len(), clusters.nvf_bits.indices);
                continue;
            }
            clusters.nvf_bits.start(clusters.dimensions, Some(inputs));
        } else {
            clusters.nvf_bits.live = false;
        }
        let mut nvf_objects = 0;

        let (mut total_cluster_index_count, mut farthest_z) = (0, 0.0f32);
        let view_from_world_row_2 = view_from_world.row(2);

        if matches!(clusters.clusterable_objects, ClusterableObjects::Cpu(..)) {
            let mut grid_ready = false;

            // Calculate the x/y/z cluster frustum planes in view space
            let mut x_planes = Vec::with_capacity(clusters.dimensions.x as usize + 1);
            let mut y_planes = Vec::with_capacity(clusters.dimensions.y as usize + 1);
            let mut z_planes = Vec::with_capacity(clusters.dimensions.z as usize + 1);

            if is_orthographic {
                let x_slices = clusters.dimensions.x as f32;
                for x in 0..=clusters.dimensions.x {
                    let x_proportion = x as f32 / x_slices;
                    let x_pos = x_proportion * 2.0 - 1.0;
                    let view_x = clip_to_view(view_from_clip, Vec4::new(x_pos, 0.0, 1.0, 1.0)).x;
                    let normal = Vec3::X;
                    let d = view_x * normal.x;
                    x_planes.push(HalfSpace::new(normal.extend(d)));
                }

                let y_slices = clusters.dimensions.y as f32;
                for y in 0..=clusters.dimensions.y {
                    let y_proportion = 1.0 - y as f32 / y_slices;
                    let y_pos = y_proportion * 2.0 - 1.0;
                    let view_y = clip_to_view(view_from_clip, Vec4::new(0.0, y_pos, 1.0, 1.0)).y;
                    let normal = Vec3::Y;
                    let d = view_y * normal.y;
                    y_planes.push(HalfSpace::new(normal.extend(d)));
                }
            } else {
                let x_slices = clusters.dimensions.x as f32;
                for x in 0..=clusters.dimensions.x {
                    let x_proportion = x as f32 / x_slices;
                    let x_pos = x_proportion * 2.0 - 1.0;
                    let nb = clip_to_view(view_from_clip, Vec4::new(x_pos, -1.0, 1.0, 1.0)).xyz();
                    let nt = clip_to_view(view_from_clip, Vec4::new(x_pos, 1.0, 1.0, 1.0)).xyz();
                    let normal = nb.cross(nt);
                    let d = nb.dot(normal);
                    x_planes.push(HalfSpace::new(normal.extend(d)));
                }

                let y_slices = clusters.dimensions.y as f32;
                for y in 0..=clusters.dimensions.y {
                    let y_proportion = 1.0 - y as f32 / y_slices;
                    let y_pos = y_proportion * 2.0 - 1.0;
                    let nl = clip_to_view(view_from_clip, Vec4::new(-1.0, y_pos, 1.0, 1.0)).xyz();
                    let nr = clip_to_view(view_from_clip, Vec4::new(1.0, y_pos, 1.0, 1.0)).xyz();
                    let normal = nr.cross(nl);
                    let d = nr.dot(normal);
                    y_planes.push(HalfSpace::new(normal.extend(d)));
                }
            }

            let z_slices = clusters.dimensions.z;
            for z in 0..=z_slices {
                let view_z =
                    z_slice_to_view_z(first_slice_depth, far_z, z_slices, z, is_orthographic);
                let normal = -Vec3::Z;
                let d = view_z * normal.z;
                z_planes.push(HalfSpace::new(normal.extend(d)));
            }

            for clusterable_object in &clusterable_objects {
                // check if the clusterable light layers overlap the view layers
                if !view_layers.intersects(&clusterable_object.render_layers) {
                    continue;
                }

                let clusterable_object_sphere = clusterable_object.sphere();

                // Check if the clusterable object is within the view frustum
                if !frustum.intersects_sphere(&clusterable_object_sphere, true) {
                    continue;
                }

                // note: caching seems to be slower than calling twice for this aabb calculation
                let (
                    clusterable_object_aabb_xy_ndc_z_view_min,
                    clusterable_object_aabb_xy_ndc_z_view_max,
                ) = cluster_space_clusterable_object_aabb(
                    view_from_world,
                    view_from_world_scale,
                    camera.clip_from_view(),
                    &clusterable_object_sphere,
                );

                let min_cluster = ndc_position_to_cluster(
                    clusters.dimensions,
                    cluster_factors,
                    is_orthographic,
                    clusterable_object_aabb_xy_ndc_z_view_min,
                    clusterable_object_aabb_xy_ndc_z_view_min.z,
                );
                let max_cluster = ndc_position_to_cluster(
                    clusters.dimensions,
                    cluster_factors,
                    is_orthographic,
                    clusterable_object_aabb_xy_ndc_z_view_max,
                    clusterable_object_aabb_xy_ndc_z_view_max.z,
                );
                let (min_cluster, max_cluster) =
                    (min_cluster.min(max_cluster), min_cluster.max(max_cluster));

                // If we're doing GPU clustering, then all we have to do is
                // to push the Z range we computed. Otherwise, proceed to
                // assign to individual clusters.
                let clusterable_objects = match clusters.clusterable_objects {
                    ClusterableObjects::Gpu => {
                        error!(
                            "We shouldn't be clustering objects on CPU if we're in GPU clustering \
                             mode"
                        );
                        return;
                    }
                    ClusterableObjects::Cpu(ref mut clusterable_objects_cpu) => {
                        clusterable_objects_cpu
                    }
                };

                // What follows is the Iterative Sphere Refinement algorithm from Just Cause 3
                // Persson et al, Practical Clustered Shading
                // http://newq.net/dl/pub/s2015_practical.pdf
                // NOTE: A sphere under perspective projection is no longer a sphere. It gets
                // stretched and warped, which prevents simpler algorithms from being correct
                // as they often assume that the widest part of the sphere under projection is the
                // center point on the axis of interest plus the radius, and that is not true!
                let view_clusterable_object_sphere = Sphere {
                    center: Vec3A::from_vec4(
                        view_from_world * clusterable_object_sphere.center.extend(1.0),
                    ),
                    radius: clusterable_object_sphere.radius * view_from_world_scale_max,
                };

                nvf_objects += 1;
                if nvf_bits {
                    clusters.nvf_bits.object(
                        clusterable_object.entity,
                        NvfClusterKind::from(&clusterable_object.object_type),
                    );
                }

                let this_object_far_z = -view_from_world_row_2
                    .dot(clusterable_object.transform.translation().extend(1.0))
                    + clusterable_object.range * view_from_world_scale.z;
                farthest_z = farthest_z.max(this_object_far_z);

                let spot_light_dir_sin_cos = match clusterable_object.object_type {
                    ClusterableObjectType::SpotLight { outer_angle, .. } => {
                        if !grid_ready {
                            // Match all inputs to compute_aabb_for_cluster except
                            // the index itself. Compare float bits, including signed zero.
                            spot_grid.prepare(
                                GridInputs {
                                    screen: screen_size,
                                    tile: clusters.tile_size,
                                    dimensions: clusters.dimensions,
                                    near: first_slice_depth.to_bits(),
                                    far: far_z.to_bits(),
                                    orthographic: is_orthographic,
                                    view_from_clip: view_from_clip
                                        .to_cols_array()
                                        .map(f32::to_bits),
                                },
                                cluster_count,
                            );
                            grid_ready = true;
                        }
                        let (angle_sin, angle_cos) = sin_cos(outer_angle);
                        Some((
                            (view_from_world * clusterable_object.transform.back().extend(0.0))
                                .truncate()
                                .normalize(),
                            angle_sin,
                            angle_cos,
                        ))
                    }
                    ClusterableObjectType::Decal => {
                        // TODO: cull via a frustum
                        None
                    }
                    ClusterableObjectType::PointLight { .. }
                    | ClusterableObjectType::RectLight
                    | ClusterableObjectType::ReflectionProbe
                    | ClusterableObjectType::IrradianceVolume => None,
                };
                let clusterable_object_center_clip =
                    camera.clip_from_view() * view_clusterable_object_sphere.center.extend(1.0);
                let object_center_ndc =
                    clusterable_object_center_clip.xyz() / clusterable_object_center_clip.w;
                let cluster_coordinates = ndc_position_to_cluster(
                    clusters.dimensions,
                    cluster_factors,
                    is_orthographic,
                    object_center_ndc,
                    view_clusterable_object_sphere.center.z,
                );
                let z_center = if object_center_ndc.z <= 1.0 {
                    Some(cluster_coordinates.z)
                } else {
                    None
                };
                let y_center = if object_center_ndc.y > 1.0 {
                    None
                } else if object_center_ndc.y < -1.0 {
                    Some(clusters.dimensions.y + 1)
                } else {
                    Some(cluster_coordinates.y)
                };
                // Clip only reflection probes. Keep Bevy's sphere refinement and
                // original depth history for lights, probes, decals and spot grids.
                let (clip_low, clip_high) = if room_box > 0
                    && !is_orthographic
                    && matches!(clusterable_object.object_type, ClusterableObjectType::ReflectionProbe)
                {
                    probe_bounds(
                        view_from_world * clusterable_object.transform.to_matrix(),
                        camera.clip_from_view(),
                        cluster_factors,
                        clusters.dimensions,
                        room_box,
                        min_cluster,
                        max_cluster,
                    )
                } else {
                    (min_cluster, max_cluster)
                };
                for z in clip_low.z..=clip_high.z {
                    let mut depths = None;
                    let mut z_object = view_clusterable_object_sphere;
                    if z_center.is_none() || z != z_center.unwrap() {
                        // The z plane closer to the clusterable object has the
                        // larger radius circle where the light sphere
                        // intersects the z plane.
                        let z_plane = if z_center.is_some() && z < z_center.unwrap() {
                            z_planes[(z + 1) as usize]
                        } else {
                            z_planes[z as usize]
                        };
                        // Project the sphere to this z plane and use its radius as the radius of a
                        // new, refined sphere.
                        if let Some(projected) = project_to_plane_z(z_object, z_plane) {
                            z_object = projected;
                        } else {
                            continue;
                        }
                    }
                    for y in clip_low.y..=clip_high.y {
                        let mut y_object = z_object;
                        if y_center.is_none() || y != y_center.unwrap() {
                            // The y plane closer to the clusterable object has
                            // the larger radius circle where the light sphere
                            // intersects the y plane.
                            let y_plane = if y_center.is_some() && y < y_center.unwrap() {
                                y_planes[(y + 1) as usize]
                            } else {
                                y_planes[y as usize]
                            };
                            // Project the refined sphere to this y plane and use its radius as the
                            // radius of a new, even more refined sphere.
                            if let Some(projected) =
                                project_to_plane_y(y_object, y_plane, is_orthographic)
                            {
                                y_object = projected;
                            } else {
                                continue;
                            }
                        }
                        // Loop from the left to find the first affected cluster
                        let mut min_x = min_cluster.x;
                        loop {
                            if min_x >= max_cluster.x
                                || -get_distance_x(
                                    x_planes[(min_x + 1) as usize],
                                    y_object.center,
                                    is_orthographic,
                                ) + y_object.radius
                                    > 0.0
                            {
                                break;
                            }
                            min_x += 1;
                        }
                        // Loop from the right to find the last affected cluster
                        let mut max_x = max_cluster.x;
                        loop {
                            if max_x <= min_x
                                || get_distance_x(
                                    x_planes[max_x as usize],
                                    y_object.center,
                                    is_orthographic,
                                ) + y_object.radius
                                    > 0.0
                            {
                                break;
                            }
                            max_x -= 1;
                        }
                        let mut cluster_index = ((y * clusters.dimensions.x + min_x)
                            * clusters.dimensions.z
                            + z) as usize;

                        // NVForever: what follows for the kinds that take the whole row, as bits.
                        if nvf_bits && spot_light_dir_sin_cos.is_none() {
                            let (first, last) = match clusterable_object.object_type {
                                ClusterableObjectType::ReflectionProbe => {
                                    (min_x.max(clip_low.x), max_x.min(clip_high.x))
                                }
                                _ => (min_x, max_x),
                            };
                            if first <= last {
                                clusters.nvf_bits.add(first, last, y, z);
                            }
                            continue;
                        }

                        match clusterable_object.object_type {
                            ClusterableObjectType::SpotLight { .. } => {
                                let (view_light_direction, angle_sin, angle_cos) =
                                    spot_light_dir_sin_cos.unwrap();
                                for x in min_x..=max_x {
                                    // further culling for spot lights
                                    // get or initialize cluster bounding sphere
                                    let cluster_aabb_sphere = &mut spot_grid.spheres[cluster_index];
                                    let cluster_aabb_sphere =
                                        if let Some(sphere) = cluster_aabb_sphere {
                                            &*sphere
                                        } else {
                                            let aabb = compute_aabb_for_cluster(
                                                first_slice_depth,
                                                far_z,
                                                clusters.tile_size.as_vec2(),
                                                screen_size.as_vec2(),
                                                view_from_clip,
                                                is_orthographic,
                                                clusters.dimensions,
                                                UVec3::new(x, y, z),
                                                if is_orthographic {
                                                    (0.0, 0.0)
                                                } else {
                                                    *depths.get_or_insert_with(|| {
                                                        cell_depths(
                                                            first_slice_depth,
                                                            far_z,
                                                            clusters.dimensions,
                                                            z as f32,
                                                        )
                                                    })
                                                },
                                            );
                                            let sphere = Sphere {
                                                center: aabb.center,
                                                radius: aabb.half_extents.length(),
                                            };
                                            *cluster_aabb_sphere = Some(sphere);
                                            cluster_aabb_sphere.as_ref().unwrap()
                                        };

                                    // test -- based on https://bartwronski.com/2017/04/13/cull-that-cone/
                                    let spot_light_offset = Vec3::from(
                                        view_clusterable_object_sphere.center
                                            - cluster_aabb_sphere.center,
                                    );
                                    let spot_light_dist_sq = spot_light_offset.length_squared();
                                    let v1_len = spot_light_offset.dot(view_light_direction);

                                    let distance_closest_point = (angle_cos
                                        * (spot_light_dist_sq - v1_len * v1_len).sqrt())
                                        - v1_len * angle_sin;
                                    let angle_cull =
                                        distance_closest_point > cluster_aabb_sphere.radius;

                                    let front_cull = v1_len
                                        > cluster_aabb_sphere.radius
                                            + clusterable_object.range * view_from_world_scale_max;
                                    let back_cull = v1_len < -cluster_aabb_sphere.radius;

                                    if !angle_cull && !front_cull && !back_cull {
                                        // this cluster is affected by the spot light
                                        if nvf_bits {
                                            clusters.nvf_bits.add(x, x, y, z);
                                        } else {
                                            clusterable_objects[cluster_index]
                                                .add_spot_light(clusterable_object.entity);
                                            total_cluster_index_count += 1;
                                        }
                                    }
                                    cluster_index += clusters.dimensions.z as usize;
                                }
                            }

                            ClusterableObjectType::PointLight { .. } => {
                                for _ in min_x..=max_x {
                                    // all clusters within range are affected by point lights
                                    clusterable_objects[cluster_index]
                                        .add_point_light(clusterable_object.entity);
                                    cluster_index += clusters.dimensions.z as usize;
                                }
                                total_cluster_index_count += (max_x - min_x + 1) as usize;
                            }

                            ClusterableObjectType::RectLight => {
                                // This might be worth refining to cull clusters behind the light
                                for _ in min_x..=max_x {
                                    clusterable_objects[cluster_index]
                                        .add_rect_light(clusterable_object.entity);
                                    cluster_index += clusters.dimensions.z as usize;
                                }
                                total_cluster_index_count += (max_x - min_x + 1) as usize;
                            }

                            ClusterableObjectType::ReflectionProbe => {
                                // Intersect after refinement. Starting Bevy's search
                                // inside the clipped row could add its last cell by default.
                                let first = min_x.max(clip_low.x);
                                let max_x = max_x.min(clip_high.x);
                                if first > max_x {
                                    continue;
                                }
                                cluster_index += ((first - min_x) * clusters.dimensions.z) as usize;
                                let min_x = first;
                                for _ in min_x..=max_x {
                                    clusterable_objects[cluster_index]
                                        .add_reflection_probe(clusterable_object.entity);
                                    cluster_index += clusters.dimensions.z as usize;
                                }
                                total_cluster_index_count += (max_x - min_x + 1) as usize;
                            }

                            ClusterableObjectType::IrradianceVolume => {
                                // Irradiance volumes currently affect all
                                // clusters in their bounding sphere.
                                //
                                // TODO: Cull more aggressively based on the
                                // probe's OBB.
                                for _ in min_x..=max_x {
                                    clusterable_objects[cluster_index]
                                        .add_irradiance_volume(clusterable_object.entity);
                                    cluster_index += clusters.dimensions.z as usize;
                                }
                                total_cluster_index_count += (max_x - min_x + 1) as usize;
                            }

                            ClusterableObjectType::Decal => {
                                // Decals currently affect all clusters in their
                                // bounding sphere.
                                //
                                // TODO: Cull more aggressively based on the
                                // decal's OBB.
                                for _ in min_x..=max_x {
                                    clusterable_objects[cluster_index]
                                        .add_decal(clusterable_object.entity);
                                    cluster_index += clusters.dimensions.z as usize;
                                }
                                total_cluster_index_count += (max_x - min_x + 1) as usize;
                            }
                        }
                    }
                }
            }
        }

        if nvf_bits {
            total_cluster_index_count = clusters.nvf_bits.indices;
        }
        nvf.stats.view(nvf_objects, total_cluster_index_count);

        // Save statistics for this frame so that the `dynamic_resizing` and
        // `ClusterFarZMode::MaxClusterableObjectRange` features can use them as
        // heuristics on the next frame.
        clusters.last_frame_total_cluster_index_count = Some(total_cluster_index_count);
        clusters.last_frame_farthest_z = Some(farthest_z);
    }

    if nvf_less_cpu_stats() {
        nvf.stats.frame(nvf_start, nvf_bits);
    }
}

// NVForever room probes affect only the local cube [-0.5, 0.5]^3.
// The fallback sphere is intentionally unchanged for the visibility test
// and the next frame's far plane. This narrows only the index write loops.
fn probe_clip_mode() -> u8 {
    static MODE: std::sync::OnceLock<u8> = std::sync::OnceLock::new();
    *MODE.get_or_init(|| match std::env::var("NVF_PROBE_BOUNDS").as_deref() {
        Ok("1") => 1, // depth interval only
        Ok("2") => 2, // depth and screen rectangle
        _ => 0,
    })
}

fn probe_bounds(
    view_from_probe: Mat4,
    clip_from_view: Mat4,
    factors: Vec2,
    dims: UVec3,
    mode: u8,
    mut lo: UVec3,
    mut hi: UVec3,
) -> (UVec3, UVec3) {
    // The caller handles only perspective views. Any non-finite input keeps
    // the existing range. Include a margin for quantisation and matrix inversion.
    if !view_from_probe.is_finite()
        || !clip_from_view.is_finite()
        || !factors.is_finite()
        || factors.x <= 0.
        || dims.min_element() == 0
    {
        return (lo, hi);
    }
    let z = view_from_probe.row(2);
    let half = z.truncate().abs().element_sum() * 0.502 + 2.0;
    let first = -z.w - half;
    let end = -z.w + half;
    if !first.is_finite() || !end.is_finite() {
        return (lo, hi);
    }
    if first > 0. {
        lo.z = lo.z.max(view_z_to_z_slice(factors, dims.z, -first, false));
    }
    if end > 0. {
        hi.z = hi.z.min(view_z_to_z_slice(factors, dims.z, -end, false));
    }
    if mode > 1 {
        // For each screen boundary, project its homogeneous plane into
        // probe space. On the unit cube the interval of dot(p,[xyz,1])
        // has centre p.w and half-width (|px| + |py| + |pz|)/2. Avoid a
        // perspective divide for boxes which straddle the eye. Include one
        // adjacent tile on each side for jitter and integer tile edges.
        let clip = clip_from_view * view_from_probe;
        let w = clip.row(3);
        if clip.is_finite() {
            (lo.x, hi.x) = probe_axis(clip.row(0), w, dims.x, lo.x, hi.x);
            (lo.y, hi.y) = probe_axis(-clip.row(1), w, dims.y, lo.y, hi.y);
        }
    }
    (lo, hi)
}

fn probe_axis(axis: Vec4, w: Vec4, count: u32, lo: u32, hi: u32) -> (u32, u32) {
    let step = 2.0 / count as f32;
    let plane = |edge: u32| {
        let p = axis - w * (edge as f32 * step - 1.0);
        (p.w, p.truncate().abs().element_sum() * 0.502 + 2.0)
    };
    let (mut l, mut h) = (lo, hi);
    while l < h {
        let (c, r) = plane(l + 1);
        if !c.is_finite() || c - r <= 0.0 {
            break;
        }
        l += 1;
    }
    while h > l {
        let (c, r) = plane(h);
        if !c.is_finite() || c + r >= 0.0 {
            break;
        }
        h -= 1;
    }
    (lo.max(l.saturating_sub(1)), hi.min(h + 1))
}

#[cfg(test)]
mod probe_bounds_tests {
    use super::*;
    use bevy_math::Quat;

    #[test]
    fn both_screen_edges_and_boxes_straddling_the_eye_are_conservative() {
        let dims = UVec3::new(17, 9, 24);
        let factors = calculate_cluster_factors(5., 4000., 24., false);
        let clip = bevy_math::proj::perspective_infinite_reverse(1.03, 16. / 9., 4.);
        for x in [-240., 0., 240.] {
            let m = Mat4::from_scale_rotation_translation(
                Vec3::splat(40.),
                Quat::IDENTITY,
                Vec3::new(x, 0., -300.),
            );
            let (lo, hi) = probe_bounds(m, clip, factors, dims, 2, UVec3::ZERO, dims - UVec3::ONE);
            if x < 0. {
                assert_eq!(lo.x, 0);
                assert!(hi.x < dims.x / 2);
            }
            if x > 0. {
                assert!(lo.x > dims.x / 2);
                assert_eq!(hi.x, dims.x - 1);
            }
            assert!(lo.z > 0 && hi.z < dims.z - 1);
        }
        let eye = Mat4::from_scale(Vec3::splat(300.));
        let (lo, hi) = probe_bounds(eye, clip, factors, dims, 2, UVec3::ZERO, dims - UVec3::ONE);
        assert_eq!(lo, UVec3::ZERO);
        assert_eq!((hi.x, hi.y), (16, 8));
        let bad = Mat4::from_scale(Vec3::splat(f32::NAN));
        let all = (UVec3::ZERO, dims - UVec3::ONE);
        assert_eq!(probe_bounds(bad, clip, factors, dims, 2, all.0, all.1), all);
        assert_eq!(
            probe_bounds(eye, clip, Vec2::NAN, dims, 2, all.0, all.1),
            all
        );
    }

    #[test]
    fn fragments_inside_transformed_probe_boxes_survive_each_axis() {
        let mut seed = 87u32;
        let mut f = || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            (seed >> 8) as f32 / 16777216.0
        };
        let mut verified = 0;
        for i in 0..2048 {
            let dims = match i % 4 {
                0 => UVec3::new(17, 9, 24),
                1 => UVec3::new(4, 5, 8),
                2 => UVec3::new(1, 1, 16),
                _ => UVec3::new(32, 8, 16),
            };
            let factors = calculate_cluster_factors(5., 2500. + 1200. * f(), dims.z as f32, false);
            let mut clip =
                bevy_math::proj::perspective_infinite_reverse(0.5 + 1.4 * f(), 0.45 + f() * 2., 2.);
            clip.z_axis.x = 0.12 * (f() - 0.5);
            clip.z_axis.y = 0.12 * (f() - 0.5);
            let scale = Vec3::new(
                (10. + 1500. * f()) * if i % 2 == 0 { 1. } else { -1. },
                20. + 750. * f(),
                10. + 4000. * f(),
            );
            let rot = Quat::from_rotation_z(f() * 5.)
                * Quat::from_rotation_y(f() * 5.)
                * Quat::from_rotation_x(f() * 5.);
            let pos = Vec3::new((f() - 0.5) * 2500., (f() - 0.5) * 1500., 300. - 5000. * f());
            let mut model = Mat4::from_scale_rotation_translation(scale, rot, pos);
            model.x_axis.y += f() * 50.;
            let (lo, hi) = probe_bounds(
                model,
                clip,
                factors,
                dims,
                2,
                UVec3::ZERO,
                dims - UVec3::ONE,
            );
            let (depth_lo, depth_hi) = probe_bounds(
                model,
                clip,
                factors,
                dims,
                1,
                UVec3::ZERO,
                dims - UVec3::ONE,
            );
            assert_eq!((lo.z, hi.z), (depth_lo.z, depth_hi.z));
            for k in 0..64 {
                let pt = if k < 8 {
                    Vec3::new((k & 1) as f32, ((k >> 1) & 1) as f32, ((k >> 2) & 1) as f32)
                } else {
                    Vec3::new(f(), f(), f())
                } - Vec3::splat(0.5);
                let view = model * pt.extend(1.);
                if view.z >= -2. {
                    continue;
                }
                let q = clip * view;
                let ndc = q.truncate() / q.w;
                if ndc.x.abs() > 1. || ndc.y.abs() > 1. {
                    continue;
                }
                let cell = ndc_position_to_cluster(dims, factors, false, ndc, view.z);
                assert!(
                    cell.cmpge(lo).all() && cell.cmple(hi).all(),
                    "{cell:?} outside {lo:?}..{hi:?}"
                );
                verified += 1;
            }
        }
        assert!(verified > 45000);
    }
}

// TODO: this probably shouldn't return a Vec2 and should probably be named better.
#[expect(missing_docs, reason = "TODO")]
pub fn calculate_cluster_factors(
    near: f32,
    far: f32,
    z_slices: f32,
    is_orthographic: bool,
) -> Vec2 {
    if is_orthographic {
        Vec2::new(-near, z_slices / (-far - -near))
    } else {
        let z_slices_of_ln_zfar_over_znear = (z_slices - 1.0) / ops::ln(far / near);
        Vec2::new(
            z_slices_of_ln_zfar_over_znear,
            ops::ln(near) * z_slices_of_ln_zfar_over_znear,
        )
    }
}

/// For perspective lights, each cell in the same z slice has the same
/// two planes. Calculate them once, on the first sphere cache miss in the slice.
fn cell_depths(z_near: f32, z_far: f32, cluster_dimensions: UVec3, z: f32) -> (f32, f32) {
    let z_far_over_z_near = -z_far / -z_near;
    let cluster_near = if z == 0.0 {
        0.0
    } else {
        -z_near
            * ops::powf(
                z_far_over_z_near,
                (z - 1.0) / (cluster_dimensions.z - 1) as f32,
            )
    };
    let cluster_far = if cluster_dimensions.z == 1 {
        -z_far
    } else {
        -z_near * ops::powf(z_far_over_z_near, z / (cluster_dimensions.z - 1) as f32)
    };
    (cluster_near, cluster_far)
}

fn compute_aabb_for_cluster(
    z_near: f32,
    z_far: f32,
    tile_size: Vec2,
    screen_size: Vec2,
    view_from_clip: Mat4,
    is_orthographic: bool,
    cluster_dimensions: UVec3,
    ijk: UVec3,
    planes: (f32, f32),
) -> Aabb {
    let ijk = ijk.as_vec3();

    // Calculate the minimum and maximum points in screen space
    let p_min = ijk.xy() * tile_size;
    let p_max = p_min + tile_size;

    let (cluster_min, cluster_max) = if is_orthographic {
        // Use linear depth slicing for orthographic

        // Convert to view space at the cluster near and far planes
        // NOTE: 1.0 is the near plane due to using reverse z projections
        let mut p_min = screen_to_view(screen_size, view_from_clip, p_min, 0.0).xyz();
        let mut p_max = screen_to_view(screen_size, view_from_clip, p_max, 0.0).xyz();

        // calculate cluster depth using z_near and z_far
        p_min.z = -z_near + (z_near - z_far) * ijk.z / cluster_dimensions.z as f32;
        p_max.z = -z_near + (z_near - z_far) * (ijk.z + 1.0) / cluster_dimensions.z as f32;

        (p_min.min(p_max), p_min.max(p_max))
    } else {
        // Convert to view space at the near plane
        // NOTE: 1.0 is the near plane due to using reverse z projections
        let p_min = screen_to_view(screen_size, view_from_clip, p_min, 1.0);
        let p_max = screen_to_view(screen_size, view_from_clip, p_max, 1.0);

        let (cluster_near, cluster_far) = planes;

        // Calculate the four intersection points of the min and max points with the cluster near and far planes
        let p_min_near = line_intersection_to_z_plane(Vec3::ZERO, p_min.xyz(), cluster_near);
        let p_min_far = line_intersection_to_z_plane(Vec3::ZERO, p_min.xyz(), cluster_far);
        let p_max_near = line_intersection_to_z_plane(Vec3::ZERO, p_max.xyz(), cluster_near);
        let p_max_far = line_intersection_to_z_plane(Vec3::ZERO, p_max.xyz(), cluster_far);

        (
            p_min_near.min(p_min_far).min(p_max_near.min(p_max_far)),
            p_min_near.max(p_min_far).max(p_max_near.max(p_max_far)),
        )
    };

    Aabb::from_min_max(cluster_min, cluster_max)
}

// NOTE: Keep in sync as the inverse of view_z_to_z_slice above
fn z_slice_to_view_z(
    near: f32,
    far: f32,
    z_slices: u32,
    z_slice: u32,
    is_orthographic: bool,
) -> f32 {
    if is_orthographic {
        return -near - (far - near) * z_slice as f32 / z_slices as f32;
    }

    // Perspective
    if z_slice == 0 {
        0.0
    } else {
        -near * ops::powf(far / near, (z_slice - 1) as f32 / (z_slices - 1) as f32)
    }
}

fn ndc_position_to_cluster(
    cluster_dimensions: UVec3,
    cluster_factors: Vec2,
    is_orthographic: bool,
    ndc_p: Vec3,
    view_z: f32,
) -> UVec3 {
    let cluster_dimensions_f32 = cluster_dimensions.as_vec3();
    let frag_coord = (ndc_p.xy() * VEC2_HALF_NEGATIVE_Y + VEC2_HALF).clamp(Vec2::ZERO, Vec2::ONE);
    let xy = (frag_coord * cluster_dimensions_f32.xy()).floor();
    let z_slice = view_z_to_z_slice(
        cluster_factors,
        cluster_dimensions.z,
        view_z,
        is_orthographic,
    );
    xy.as_uvec2()
        .extend(z_slice)
        .clamp(UVec3::ZERO, cluster_dimensions - UVec3::ONE)
}

/// Calculate bounds for the clusterable object using a view space aabb.
///
/// Returns a `(Vec3, Vec3)` containing minimum and maximum with
///     `X` and `Y` in normalized device coordinates with range `[-1, 1]`
///     `Z` in view space, with range `[-inf, -f32::MIN_POSITIVE]`
fn cluster_space_clusterable_object_aabb(
    view_from_world: Mat4,
    view_from_world_scale: Vec3,
    clip_from_view: Mat4,
    clusterable_object_sphere: &Sphere,
) -> (Vec3, Vec3) {
    let clusterable_object_aabb_view = Aabb {
        center: Vec3A::from_vec4(view_from_world * clusterable_object_sphere.center.extend(1.0)),
        half_extents: Vec3A::from(clusterable_object_sphere.radius * view_from_world_scale.abs()),
    };
    let (mut clusterable_object_aabb_view_min, mut clusterable_object_aabb_view_max) = (
        clusterable_object_aabb_view.min(),
        clusterable_object_aabb_view.max(),
    );

    // Constrain view z to be negative - i.e. in front of the camera
    // When view z is >= 0.0 and we're using a perspective projection, bad things happen.
    // At view z == 0.0, ndc x,y are mathematically undefined. At view z > 0.0, i.e. behind the camera,
    // the perspective projection flips the directions of the axes. This breaks assumptions about
    // use of min/max operations as something that was to the left in view space is now returning a
    // coordinate that for view z in front of the camera would be on the right, but at view z behind the
    // camera is on the left. So, we just constrain view z to be < 0.0 and necessarily in front of the camera.
    clusterable_object_aabb_view_min.z = clusterable_object_aabb_view_min.z.min(-f32::MIN_POSITIVE);
    clusterable_object_aabb_view_max.z = clusterable_object_aabb_view_max.z.min(-f32::MIN_POSITIVE);

    // Is there a cheaper way to do this? The problem is that because of perspective
    // the point at max z but min xy may be less xy in screenspace, and similar. As
    // such, projecting the min and max xy at both the closer and further z and taking
    // the min and max of those projected points addresses this.
    let (
        clusterable_object_aabb_view_xymin_near,
        clusterable_object_aabb_view_xymin_far,
        clusterable_object_aabb_view_xymax_near,
        clusterable_object_aabb_view_xymax_far,
    ) = (
        clusterable_object_aabb_view_min,
        clusterable_object_aabb_view_min
            .xy()
            .extend(clusterable_object_aabb_view_max.z),
        clusterable_object_aabb_view_max
            .xy()
            .extend(clusterable_object_aabb_view_min.z),
        clusterable_object_aabb_view_max,
    );
    let (
        clusterable_object_aabb_clip_xymin_near,
        clusterable_object_aabb_clip_xymin_far,
        clusterable_object_aabb_clip_xymax_near,
        clusterable_object_aabb_clip_xymax_far,
    ) = (
        clip_from_view * clusterable_object_aabb_view_xymin_near.extend(1.0),
        clip_from_view * clusterable_object_aabb_view_xymin_far.extend(1.0),
        clip_from_view * clusterable_object_aabb_view_xymax_near.extend(1.0),
        clip_from_view * clusterable_object_aabb_view_xymax_far.extend(1.0),
    );
    let (
        clusterable_object_aabb_ndc_xymin_near,
        clusterable_object_aabb_ndc_xymin_far,
        clusterable_object_aabb_ndc_xymax_near,
        clusterable_object_aabb_ndc_xymax_far,
    ) = (
        clusterable_object_aabb_clip_xymin_near.xyz() / clusterable_object_aabb_clip_xymin_near.w,
        clusterable_object_aabb_clip_xymin_far.xyz() / clusterable_object_aabb_clip_xymin_far.w,
        clusterable_object_aabb_clip_xymax_near.xyz() / clusterable_object_aabb_clip_xymax_near.w,
        clusterable_object_aabb_clip_xymax_far.xyz() / clusterable_object_aabb_clip_xymax_far.w,
    );
    let (clusterable_object_aabb_ndc_min, clusterable_object_aabb_ndc_max) = (
        clusterable_object_aabb_ndc_xymin_near
            .min(clusterable_object_aabb_ndc_xymin_far)
            .min(clusterable_object_aabb_ndc_xymax_near)
            .min(clusterable_object_aabb_ndc_xymax_far),
        clusterable_object_aabb_ndc_xymin_near
            .max(clusterable_object_aabb_ndc_xymin_far)
            .max(clusterable_object_aabb_ndc_xymax_near)
            .max(clusterable_object_aabb_ndc_xymax_far),
    );

    // clamp to ndc coords without depth
    let (aabb_min_ndc, aabb_max_ndc) = (
        clusterable_object_aabb_ndc_min.xy().clamp(NDC_MIN, NDC_MAX),
        clusterable_object_aabb_ndc_max.xy().clamp(NDC_MIN, NDC_MAX),
    );

    // pack unadjusted z depth into the vecs
    (
        aabb_min_ndc.extend(clusterable_object_aabb_view_min.z),
        aabb_max_ndc.extend(clusterable_object_aabb_view_max.z),
    )
}

// Calculate the intersection of a ray from the eye through the view space position to a z plane
fn line_intersection_to_z_plane(origin: Vec3, p: Vec3, z: f32) -> Vec3 {
    let v = p - origin;
    let t = (z - Vec3::Z.dot(origin)) / Vec3::Z.dot(v);
    origin + t * v
}

// NOTE: Keep in sync with bevy_pbr/src/render/pbr.wgsl
fn view_z_to_z_slice(
    cluster_factors: Vec2,
    z_slices: u32,
    view_z: f32,
    is_orthographic: bool,
) -> u32 {
    let z_slice = if is_orthographic {
        // NOTE: view_z is correct in the orthographic case
        ((view_z - cluster_factors.x) * cluster_factors.y).floor() as u32
    } else {
        // NOTE: had to use -view_z to make it positive else log(negative) is nan
        (ops::ln(-view_z) * cluster_factors.x - cluster_factors.y + 1.0) as u32
    };
    // NOTE: We use min as we may limit the far z plane used for clustering to be closer than
    // the furthest thing being drawn. This means that we need to limit to the maximum cluster.
    z_slice.min(z_slices - 1)
}

fn clip_to_view(view_from_clip: Mat4, clip: Vec4) -> Vec4 {
    let view = view_from_clip * clip;
    view / view.w
}

fn screen_to_view(screen_size: Vec2, view_from_clip: Mat4, screen: Vec2, ndc_z: f32) -> Vec4 {
    let tex_coord = screen / screen_size;
    let clip = Vec4::new(
        tex_coord.x * 2.0 - 1.0,
        (1.0 - tex_coord.y) * 2.0 - 1.0,
        ndc_z,
        1.0,
    );
    clip_to_view(view_from_clip, clip)
}

// NOTE: This exploits the fact that a x-plane normal has only x and z components
fn get_distance_x(plane: HalfSpace, point: Vec3A, is_orthographic: bool) -> f32 {
    if is_orthographic {
        point.x - plane.d()
    } else {
        // Distance from a point to a plane:
        // signed distance to plane = (nx * px + ny * py + nz * pz + d) / n.length()
        // NOTE: For a x-plane, ny and d are 0 and we have a unit normal
        //                          = nx * px + nz * pz
        plane.normal_d().xz().dot(point.xz())
    }
}

// NOTE: This exploits the fact that a z-plane normal has only a z component
fn project_to_plane_z(z_object: Sphere, z_plane: HalfSpace) -> Option<Sphere> {
    // p = sphere center
    // n = plane normal
    // d = n.p if p is in the plane
    // NOTE: For a z-plane, nx and ny are both 0
    // d = px * nx + py * ny + pz * nz
    //   = pz * nz
    // => pz = d / nz
    let z = z_plane.d() / z_plane.normal_d().z;
    let distance_to_plane = z - z_object.center.z;
    if distance_to_plane.abs() > z_object.radius {
        return None;
    }
    Some(Sphere {
        center: Vec3A::from(z_object.center.xy().extend(z)),
        // hypotenuse length = radius
        // pythagoras = (distance to plane)^2 + b^2 = radius^2
        radius: (z_object.radius * z_object.radius - distance_to_plane * distance_to_plane).sqrt(),
    })
}

// NOTE: This exploits the fact that a y-plane normal has only y and z components
fn project_to_plane_y(
    y_object: Sphere,
    y_plane: HalfSpace,
    is_orthographic: bool,
) -> Option<Sphere> {
    let distance_to_plane = if is_orthographic {
        y_plane.d() - y_object.center.y
    } else {
        -y_object.center.yz().dot(y_plane.normal_d().yz())
    };

    if distance_to_plane.abs() > y_object.radius {
        return None;
    }
    Some(Sphere {
        center: y_object.center + distance_to_plane * y_plane.normal(),
        radius: (y_object.radius * y_object.radius - distance_to_plane * distance_to_plane).sqrt(),
    })
}

#[cfg(test)]
mod probe_tests {
    use super::*;
    use bevy_ecs::world::World;

    #[test]
    fn pending_room_probes_enter_the_cluster_query_when_lighting_arrives() {
        let mut world = World::new();
        let room = world.spawn(LightProbe::default()).id();
        let camera = world.spawn(EnvironmentMapLight::default()).id();
        let mut probes = world.query_filtered::<(Entity, Has<EnvironmentMapLight>), ReadyLightProbe>();
        assert_eq!(probes.iter(&world).count(), 0);
        world.entity_mut(room).insert(EnvironmentMapLight::default());
        assert_eq!(probes.single(&world).unwrap(), (room, true));
        world.entity_mut(room).remove::<EnvironmentMapLight>();
        assert_eq!(probes.iter(&world).count(), 0);
        world.entity_mut(room).insert(IrradianceVolume::default());
        assert_eq!(probes.single(&world).unwrap(), (room, false));
        world.entity_mut(room).remove::<LightProbe>();
        assert!(probes.get(&world, room).is_err());
        assert!(probes.get(&world, camera).is_err());
    }
}

#[cfg(test)]
mod spot_grid_tests {
    use super::*;

    fn example() -> GridInputs {
        GridInputs {
            screen: bevy_math::UVec2::new(1920, 1080),
            tile: bevy_math::UVec2::new(960, 1080),
            dimensions: UVec3::new(2, 1, 1),
            near: 4.0f32.to_bits(),
            far: 720.0f32.to_bits(),
            orthographic: false,
            view_from_clip: Mat4::IDENTITY.to_cols_array().map(f32::to_bits),
        }
    }

    #[test]
    fn spot_bounds_follow_the_grid_even_when_the_cell_count_stays_fixed() {
        let mut grid = SpotGrid::default();
        let mut matrix = example().view_from_clip;
        matrix[1] = (-0.0f32).to_bits();
        for altered in [
            GridInputs {
                tile: bevy_math::UVec2::new(961, 1080),
                ..example()
            },
            GridInputs {
                screen: bevy_math::UVec2::new(1919, 1080),
                ..example()
            },
            GridInputs {
                dimensions: UVec3::new(1, 1, 2),
                ..example()
            },
            GridInputs {
                near: 3.0f32.to_bits(),
                ..example()
            },
            GridInputs {
                far: 719.0f32.to_bits(),
                ..example()
            },
            GridInputs {
                orthographic: true,
                ..example()
            },
            GridInputs {
                view_from_clip: matrix,
                ..example()
            },
        ] {
            grid.prepare(example(), 2);
            grid.spheres[1] = Some(Sphere {
                center: Vec3A::ZERO,
                radius: 3.0,
            });
            grid.prepare(example(), 2);
            assert!(grid.spheres[1].is_some());
            grid.prepare(altered, 2);
            assert_eq!(grid.spheres.len(), 2);
            assert!(grid.spheres.iter().all(Option::is_none));
        }
    }
}
