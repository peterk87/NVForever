//! Components that control the visibility of entities.
//!
//! ## What is the difference between visibility components
//!
//! There are three components that indicate various kinds
//! of visibility modes of an entity:
//! - [`Visibility`]
//! - [`InheritedVisibility`]
//! - [`ViewVisibility`]
//!
//! [`Visibility`] is the user-defined visibility.
//! It is the only component that users should typically add to an entity[^1],
//! the other two are then added automatically.
//!
//! [`InheritedVisibility`] is computed by propagation through the entity hierarchy.
//! Entities with [`Visibility::Inherited`] copy the visibility
//! of their parent entities. If they have no [`ChildOf`] component, they are visible.
//! The propagation is done in `visibility_propagate_system`, which runs
//! in the [`PostUpdate`] schedule.
//!
//! [`ViewVisibility`] indicates whether the entity should be
//! extracted for rendering. This component is recomputed in every frame
//! in the [`PostUpdate`] schedule.
//!
//! [^1]: If at all -- most components that go together with [`Visibility`]
//! already [require](bevy_ecs::component::Component#required-components) it,
//! so users only need to explicitly add it if they wish to override
//! the default value of [`Visibility::Inherited`].

mod nvf_pass;
#[cfg(test)]
mod nvf_pass_tests;
mod range;
mod render_layers;

use core::any::TypeId;

use bevy_ecs::entity::EntityHashMap;
use bevy_ecs::lifecycle::HookContext;
use bevy_ecs::world::DeferredWorld;
use bevy_mesh::skinning::{
    entity_aabb_from_skinned_mesh_bounds, SkinnedMesh, SkinnedMeshInverseBindposes,
};
use derive_more::derive::{Deref, DerefMut};
pub use nvf_pass::{
    NvfPass, NvfStillSkins, NvfStillSkinsStats, NvfVisibilityPass, NvfVisibilityStats,
};
pub use range::*;
pub use render_layers::*;

use bevy_app::{Plugin, PostUpdate, ValidateParentHasComponentPlugin};
use bevy_asset::prelude::AssetChanged;
use bevy_asset::{AssetEvent, AssetEventSystems, AssetId, Assets};
use bevy_ecs::prelude::*;
use bevy_reflect::{std_traits::ReflectDefault, Reflect};
use bevy_transform::{components::GlobalTransform, TransformSystems};
use bevy_utils::{Parallel, TypeIdHashMap};
use smallvec::SmallVec;

use crate::{
    camera::Camera,
    primitives::{Aabb, Frustum, MeshAabb, Sphere},
    Projection,
};
use bevy_mesh::{mark_3d_meshes_as_changed_if_their_assets_changed, Mesh, Mesh2d, Mesh3d};

/// Use this component to opt-out of the built-in CPU frustum culling, see
/// [`Frustum`]. This can be attached to a [`Camera`] or to individual entities.
///
/// It can be used for example:
/// - disabling CPU culling completely for a [`Camera`], using only GPU culling.
/// - when overwriting a [`Mesh`]'s transform on the GPU side (e.g. overwriting `MeshInputUniform`'s
///   `world_from_local`), resulting in stale CPU-side positions.
#[derive(Component, Default)]
pub struct NoCpuCulling;

/// User indication of whether an entity is visible. Propagates down the entity hierarchy.
///
/// If an entity is hidden in this way, all [`Children`] (and all of their children and so on) who
/// are set to [`Inherited`](Self::Inherited) will also be hidden.
///
/// Users should set this component if they wish to change the visibility of an entity.
///
/// To read the visibility of an entity, query for its [`InheritedVisibility`] instead.
/// For more information, see [module level documentation](self#what-is-the-difference-between-visibility-components).
#[derive(Component, Clone, Copy, Reflect, Debug, PartialEq, Eq, Default)]
#[reflect(Component, Default, Debug, PartialEq, Clone)]
#[require(InheritedVisibility, ViewVisibility)]
pub enum Visibility {
    /// An entity with `Visibility::Inherited` will inherit the Visibility of its [`ChildOf`] target.
    ///
    /// A root-level entity that is set to `Inherited` will be visible.
    #[default]
    Inherited,
    /// An entity with `Visibility::Hidden` will be unconditionally hidden.
    Hidden,
    /// An entity with `Visibility::Visible` will be unconditionally visible.
    ///
    /// Note that an entity with `Visibility::Visible` will be visible regardless of whether the
    /// [`ChildOf`] target entity is hidden.
    Visible,
}

impl Visibility {
    /// Toggles between `Visibility::Inherited` and `Visibility::Visible`.
    /// If the value is `Visibility::Hidden`, it remains unaffected.
    #[inline]
    pub fn toggle_inherited_visible(&mut self) {
        *self = match *self {
            Visibility::Inherited => Visibility::Visible,
            Visibility::Visible => Visibility::Inherited,
            _ => *self,
        };
    }
    /// Toggles between `Visibility::Inherited` and `Visibility::Hidden`.
    /// If the value is `Visibility::Visible`, it remains unaffected.
    #[inline]
    pub fn toggle_inherited_hidden(&mut self) {
        *self = match *self {
            Visibility::Inherited => Visibility::Hidden,
            Visibility::Hidden => Visibility::Inherited,
            _ => *self,
        };
    }
    /// Toggles between `Visibility::Visible` and `Visibility::Hidden`.
    /// If the value is `Visibility::Inherited`, it remains unaffected.
    #[inline]
    pub fn toggle_visible_hidden(&mut self) {
        *self = match *self {
            Visibility::Visible => Visibility::Hidden,
            Visibility::Hidden => Visibility::Visible,
            _ => *self,
        };
    }
}

// Allows `&Visibility == Visibility`
impl PartialEq<Visibility> for &Visibility {
    #[inline]
    fn eq(&self, other: &Visibility) -> bool {
        // Use the base Visibility == Visibility implementation.
        <Visibility as PartialEq<Visibility>>::eq(*self, other)
    }
}

// Allows `Visibility == &Visibility`
impl PartialEq<&Visibility> for Visibility {
    #[inline]
    fn eq(&self, other: &&Visibility) -> bool {
        // Use the base Visibility == Visibility implementation.
        <Visibility as PartialEq<Visibility>>::eq(self, *other)
    }
}

/// Whether or not an entity is visible in the hierarchy.
///
/// This is a computed component that users should not change manually.
/// To set the visibility of an entity, use [`Visibility`] instead.
/// For more information, see [module level documentation](self#what-is-the-difference-between-visibility-components).
///
/// This property is updated in [`VisibilityPropagate`] in the [`PostUpdate`] schedule.
/// Until then, it is not up to date with [`Visibility`] if it was changed
/// in the same frame.
///
/// If this is false, then [`ViewVisibility`] should also be false.
///
/// [`VisibilityPropagate`]: VisibilitySystems::VisibilityPropagate
#[derive(Component, Deref, Debug, Default, Clone, Copy, Reflect, PartialEq, Eq)]
#[reflect(Component, Default, Debug, PartialEq, Clone)]
pub struct InheritedVisibility(bool);

impl InheritedVisibility {
    /// An entity that is invisible in the hierarchy.
    pub const HIDDEN: Self = Self(false);
    /// An entity that is visible in the hierarchy.
    pub const VISIBLE: Self = Self(true);

    /// Returns `true` if the entity is visible in the hierarchy.
    /// Otherwise, returns `false`.
    #[inline]
    pub fn get(self) -> bool {
        self.0
    }
}

/// A bucket into which we group entities for the purposes of visibility.
///
/// Bevy's various rendering subsystems (3D, 2D, etc.) want to be able to
/// quickly winnow the set of entities to only those that the subsystem is
/// tasked with rendering, to avoid spending time examining irrelevant entities.
/// At the same time, Bevy wants the [`check_visibility_cpu_culling`] system to
/// determine all entities' visibilities at the same time, regardless of what
/// rendering subsystem is responsible for drawing them. Additionally, your
/// application may want to add more types of renderable objects that Bevy
/// determines visibility for just as it does for Bevy's built-in objects.
///
/// The solution to this problem is *visibility classes*. A visibility class is
/// a type, typically the type of a component, that represents the subsystem
/// that renders it: for example, `Mesh3d`, `Mesh2d`, and `Sprite`. The
/// [`VisibilityClass`] component stores the visibility class or classes that
/// the entity belongs to. (Generally, an object will belong to only one
/// visibility class, but in rare cases it may belong to multiple.)
///
/// When adding a new renderable component, you'll typically want to write an
/// add-component hook that adds the type ID of that component to the
/// [`VisibilityClass`] array. See `custom_phase_item` for an example.
///
/// `VisibilityClass` is automatically added by a hook on the `Mesh3d` and
/// `Mesh2d` components. To avoid duplicating the `VisibilityClass` and
/// causing issues when cloning, we use `#[component(clone_behavior=Ignore)]`
//
// Note: This can't be a `ComponentId` because the visibility classes are copied
// into the render world, and component IDs are per-world.
#[derive(Clone, Component, Default, Reflect, Deref, DerefMut)]
#[reflect(Component, Default, Clone)]
#[component(clone_behavior=Ignore)]
pub struct VisibilityClass(pub SmallVec<[TypeId; 1]>);

/// Algorithmically computed indication of whether an entity is visible and should be extracted for
/// rendering.
///
/// Not to be confused with [`Visibility`] and [`InheritedVisibility`].
/// For more information, see [module level documentation](self#what-is-the-difference-between-visibility-components).
///
/// If you wish to add a custom visibility system that sets this value, be sure to add it to the
/// [`CheckVisibility`] set.
///
/// [`VisibilityPropagate`]: VisibilitySystems::VisibilityPropagate
/// [`CheckVisibility`]: VisibilitySystems::CheckVisibility
#[derive(Component, Debug, Default, Clone, Copy, Reflect, PartialEq, Eq)]
#[reflect(Component, Default, Debug, PartialEq, Clone)]
pub struct ViewVisibility(
    /// Bit packed booleans to track current and previous view visibility state.
    ///
    /// Previous visibility is used as a scratch space to ensure that [`ViewVisibility`] is only
    /// mutated (triggering change detection) when necessary.
    ///
    /// This is needed because an entity might be seen by many views (cameras, lights that cast
    /// shadows, etc.), so it is easy to know if an entity is visible to something, but hard to know
    /// if it is *globally* non-visible to any view. To solve this, we track the visibility from the
    /// previous frame. Then, during the [`VisibilitySystems::CheckVisibility`] system set, systems
    /// call [`SetViewVisibility::set_visible`] to mark entities as visible.
    ///
    /// Finally, we can look for entities that were previously visible but are no longer visible
    /// and set their current state to hidden, ensuring that we have only triggered change detection
    /// when necessary.
    u8,
);

impl ViewVisibility {
    /// An entity that cannot be seen from any views.
    pub const HIDDEN: Self = Self(0b00);

    /// An entity that is visible and was visible last frame.
    ///
    /// Entities that have opted out of CPU culling, if not hidden due to
    /// inherited visibility, will have their [`ViewVisibility`] set to this
    /// value.
    pub const VISIBLE: Self = Self(0b11);

    /// Returns `true` if the entity is visible in any view.
    /// Otherwise, returns `false`.
    #[inline]
    pub fn get(self) -> bool {
        self.0 & 1 != 0
    }

    /// Returns `true` if this entity was visible in the previous frame but is now hidden.
    #[inline]
    fn was_visible_now_hidden(self) -> bool {
        // The first bit is false (current), and the second bit is true (previous).
        (self.0 & 0b11) == 0b10
    }

    #[inline]
    fn update(&mut self) {
        // Copy the first bit (current) to the second bit position (previous)
        // and clear the first bit (current).
        self.0 = (self.0 & 1) << 1;
    }
}

pub trait SetViewVisibility {
    /// Sets the visibility to `true` if not already visible, triggering change detection only when
    /// needed. This should not be considered reversible for a given frame, as this component tracks
    /// if the entity is visible in _any_ view.
    ///
    /// You should only manually set this if you are defining a custom visibility system,
    /// in which case the system should be placed in the [`CheckVisibility`] set.
    /// For normal user-defined entity visibility, see [`Visibility`].
    ///
    /// [`CheckVisibility`]: VisibilitySystems::CheckVisibility
    fn set_visible(&mut self);
}

impl<'a> SetViewVisibility for Mut<'a, ViewVisibility> {
    #[inline]
    fn set_visible(&mut self) {
        // Only update if it's not already visible.
        // This is important because `set_visible` may be called multiple times per frame.
        if self.0 & 1 == 0 {
            if self.0 & 2 != 0 {
                // If it was already visible last frame, we don't want to trigger change detection
                // because it's still visible this frame.
                self.bypass_change_detection().0 |= 1;
            } else {
                // If it was NOT visible last frame, this is a transition from hidden to visible.
                // We want to trigger change detection here.
                self.0 |= 1;
            }
        }
    }
}

/// Use this component to opt-out of built-in frustum culling for entities, see
/// [`Frustum`].
///
/// It can be used for example:
/// - when a [`Mesh`] is updated but its [`Aabb`] is not, which might happen with animations,
/// - when using some light effects, like wanting a [`Mesh`] out of the [`Frustum`]
///   to appear in the reflection of a [`Mesh`] within.
#[derive(Debug, Component, Default, Reflect, Clone, PartialEq)]
#[reflect(Component, Default, Debug)]
pub struct NoFrustumCulling;

/// Use this component to enable dynamic skinned mesh bounds. The [`Aabb`]
/// component of the skinned mesh will be automatically updated each frame based
/// on the current joint transforms.
///
/// `DynamicSkinnedMeshBounds` depends on data from `Mesh::skinned_mesh_bounds`
/// and `SkinnedMesh`. The resulting `Aabb` will reliably enclose meshes where
/// vertex positions are only affected by skinning. But the `Aabb` may be larger
/// than is optimal, and doesn't account for morph targets, vertex shaders, and
/// anything else that modifies vertex positions.
#[derive(Debug, Component, Default, Reflect)]
#[reflect(Component, Default, Debug)]
pub struct DynamicSkinnedMeshBounds;

/// Collection of entities visible from the current view.
///
/// This component contains all entities which are visible from the currently
/// rendered view. The collection is updated automatically by the [`VisibilitySystems::CheckVisibility`]
/// system set. Renderers can use the equivalent `RenderVisibleEntities` to optimize rendering of
/// a particular view, to prevent drawing items not visible from that view.
///
/// This component is intended to be attached to the same entity as the [`Camera`] and
/// the [`Frustum`] defining the view.
#[derive(Clone, Component, Debug, Reflect)]
#[reflect(Component, Default, Debug, Clone)]
pub struct VisibleEntities {
    #[reflect(ignore, clone)]
    pub entities: TypeIdHashMap<Vec<Entity>>,
}

impl Default for VisibleEntities {
    fn default() -> VisibleEntities {
        // Pre-populate with `Mesh3d`.
        // Otherwise, if all meshes happen to be tagged with `NoCpuCulling`,
        // then they won't appear at all, because the extraction systems won't
        // see any `Mesh3d` entities.
        // We could handle this case in the `DirtySpecializations` methods
        // instead, but that would complicate what are already some very
        // complicated method signatures. So it's simpler to just do this.
        let mut entities = TypeIdHashMap::default();
        entities.insert(TypeId::of::<Mesh3d>(), vec![]);
        VisibleEntities { entities }
    }
}

impl VisibleEntities {
    pub fn get(&self, type_id: TypeId) -> &[Entity] {
        match self.entities.get(&type_id) {
            Some(entities) => &entities[..],
            None => &[],
        }
    }

    pub fn get_mut(&mut self, type_id: TypeId) -> &mut Vec<Entity> {
        self.entities.entry(type_id).or_default()
    }

    pub fn iter(&self, type_id: TypeId) -> impl DoubleEndedIterator<Item = &Entity> {
        self.get(type_id).iter()
    }

    pub fn len(&self, type_id: TypeId) -> usize {
        self.get(type_id).len()
    }

    pub fn is_empty(&self, type_id: TypeId) -> bool {
        self.get(type_id).is_empty()
    }

    pub fn clear(&mut self, type_id: TypeId) {
        self.get_mut(type_id).clear();
    }

    pub fn clear_all(&mut self) {
        // Don't just nuke the hash table; we want to reuse allocations.
        for entities in self.entities.values_mut() {
            entities.clear();
        }
    }

    pub fn push(&mut self, entity: Entity, type_id: TypeId) {
        self.get_mut(type_id).push(entity);
    }
}

/// Collection of mesh entities visible for 3D lighting.
///
/// This component contains all mesh entities visible from the current light view.
/// The collection is updated automatically by `bevy_pbr::SimulationLightSystems`.
#[derive(Component, Clone, Debug, Default, Reflect)]
#[reflect(Component, Debug, Default, Clone)]
pub struct VisibleMeshEntities {
    #[reflect(ignore, clone)]
    pub entities: Vec<Entity>,
}

impl VisibleMeshEntities {
    /// Resizes the entity vector so that its capacity isn't too much higher
    /// than its size.
    pub fn shrink(&mut self) {
        // Check that visible entities capacity() is no more than two times greater than len()
        let capacity = self.entities.capacity();
        let reserved = capacity
            .checked_div(self.entities.len())
            .map_or(0, |reserve| {
                if reserve > 2 {
                    capacity / (reserve / 2)
                } else {
                    capacity
                }
            });

        self.entities.shrink_to(reserved);
    }
}

#[derive(Component, Clone, Debug, Default, Reflect)]
#[reflect(Component, Debug, Default, Clone)]
pub struct CubemapVisibleEntities {
    #[reflect(ignore, clone)]
    data: [VisibleMeshEntities; 6],
}

impl CubemapVisibleEntities {
    pub fn get(&self, i: usize) -> &VisibleMeshEntities {
        &self.data[i]
    }

    pub fn get_mut(&mut self, i: usize) -> &mut VisibleMeshEntities {
        &mut self.data[i]
    }

    pub fn iter(&self) -> impl DoubleEndedIterator<Item = &VisibleMeshEntities> {
        self.data.iter()
    }

    pub fn iter_mut(&mut self) -> impl DoubleEndedIterator<Item = &mut VisibleMeshEntities> {
        self.data.iter_mut()
    }
}

#[derive(Component, Clone, Debug, Default, Reflect)]
#[reflect(Component, Default, Clone)]
pub struct CascadesVisibleEntities {
    /// Map of view entity to the visible entities for each cascade frustum.
    #[reflect(ignore, clone)]
    pub entities: EntityHashMap<Vec<VisibleMeshEntities>>,
}

#[derive(Debug, Hash, PartialEq, Eq, Clone, SystemSet)]
pub enum VisibilitySystems {
    /// Label for the [`calculate_bounds`], `calculate_bounds_2d` and `calculate_bounds_text2d` systems,
    /// calculating and inserting an [`Aabb`] to relevant entities.
    CalculateBounds,
    /// Label for [`update_frusta`] in [`CameraProjectionPlugin`](crate::CameraProjectionPlugin).
    UpdateFrusta,
    /// Label for the system propagating the [`InheritedVisibility`] in a
    /// [`ChildOf`] / [`Children`] hierarchy.
    VisibilityPropagate,
    /// Label for the [`check_visibility_cpu_culling`] and
    /// [`check_visibility_gpu_culling`] systems updating [`ViewVisibility`] of
    /// each entity and the [`VisibleEntities`] of each view.
    ///
    /// System order ambiguities between systems in this set are ignored: the
    /// order of systems within this set is irrelevant, as
    /// [`check_visibility_cpu_culling`] assumes that its operations are
    /// irreversible during the frame.
    CheckVisibility,
    /// Label for the `mark_newly_hidden_entities_invisible` system, which sets
    /// [`ViewVisibility`] to [`ViewVisibility::HIDDEN`] for entities that no
    /// view has marked as visible.
    MarkNewlyHiddenEntitiesInvisible,
}

pub struct VisibilityPlugin;

impl Plugin for VisibilityPlugin {
    fn build(&self, app: &mut bevy_app::App) {
        use VisibilitySystems::*;

        app.add_plugins(ValidateParentHasComponentPlugin::<InheritedVisibility>::default())
            .register_required_components::<Mesh3d, Visibility>()
            .register_required_components::<Mesh3d, VisibilityClass>()
            .register_required_components::<Mesh2d, Visibility>()
            .register_required_components::<Mesh2d, VisibilityClass>()
            .configure_sets(
                PostUpdate,
                (UpdateFrusta, VisibilityPropagate)
                    .before(CheckVisibility)
                    .after(TransformSystems::Propagate),
            )
            .configure_sets(
                PostUpdate,
                MarkNewlyHiddenEntitiesInvisible.after(CheckVisibility),
            )
            .configure_sets(
                PostUpdate,
                (CalculateBounds)
                    .before(CheckVisibility)
                    .after(TransformSystems::Propagate)
                    .after(AssetEventSystems)
                    .ambiguous_with(CalculateBounds)
                    .ambiguous_with(mark_3d_meshes_as_changed_if_their_assets_changed),
            )
            .add_systems(
                PostUpdate,
                (
                    (calculate_bounds, update_skinned_mesh_bounds)
                        .chain()
                        .in_set(CalculateBounds),
                    (visibility_propagate_system, reset_view_visibility)
                        .in_set(VisibilityPropagate),
                    (check_visibility_cpu_culling, check_visibility_gpu_culling)
                        .in_set(CheckVisibility),
                    mark_newly_hidden_entities_invisible.in_set(MarkNewlyHiddenEntitiesInvisible),
                ),
            );
        // NVForever: one pass on one thread, and no box worked out again for a still skin.
        app.insert_resource(NvfVisibilityPass::from_env())
            .insert_resource(NvfStillSkins::from_env());
        app.world_mut()
            .register_component_hooks::<Mesh3d>()
            .on_add(add_visibility_class::<Mesh3d>);
        app.world_mut()
            .register_component_hooks::<Mesh2d>()
            .on_add(add_visibility_class::<Mesh2d>);
    }
}

/// Add this component to an entity to prevent its `AABB` from being automatically recomputed.
///
/// This is useful if entities are already spawned with a correct `Aabb` component, or you have
/// many entities and want to avoid the cost of table scans searching for entities that need to have
/// their AABB recomputed.
#[derive(Component, Clone, Debug, Default, Reflect)]
pub struct NoAutoAabb;

/// Optional NVForever reverse mesh index, maintained by MeshAssetSyncPlugin.
/// The plugin publishes a change tick on each completed indexing pass.
#[derive(Resource, Default)]
pub struct NvfMeshOwners {
    pub initialized: bool,
    /// Prefer the original parallel query during a large replacement.
    pub many_changes: bool,
    entity_mesh: EntityHashMap<AssetId<Mesh>>,
    pub by_mesh: bevy_platform::collections::HashMap<AssetId<Mesh>, Vec<Entity>>,
}

impl NvfMeshOwners {
    fn remove_from_mesh(&mut self, mesh_id: AssetId<Mesh>, entity: Entity) {
        if let Some(list) = self.by_mesh.get_mut(&mesh_id) {
            if let Some(pos) = list.iter().position(|&e| e == entity) {
                list.swap_remove(pos);
            }
            if list.is_empty() {
                self.by_mesh.remove(&mesh_id);
            }
        }
    }

    pub fn upsert(&mut self, entity: Entity, mesh_id: AssetId<Mesh>) {
        if let Some(&old) = self.entity_mesh.get(&entity) {
            if old == mesh_id {
                return;
            }
            self.remove_from_mesh(old, entity);
        }
        self.entity_mesh.insert(entity, mesh_id);
        self.by_mesh.entry(mesh_id).or_default().push(entity);
    }

    pub fn remove(&mut self, entity: Entity) {
        if let Some(old) = self.entity_mesh.remove(&entity) {
            self.remove_from_mesh(old, entity);
        }
    }
}

/// Select candidates with the same change window as calculate_bounds. The
/// owner snapshot covers all handles at one point since our preceding run.
/// A handle written after that point is covered by Changed<Mesh3d>. Check
/// every candidate with the original filter, including stale entity IDs.
#[derive(bevy_ecs::system::SystemParam)]
pub struct NvfBoundsCandidates<'w, 's> {
    owners: Option<Res<'w, NvfMeshOwners>>,
    events: Option<Res<'w, Messages<AssetEvent<Mesh>>>>,
    cursor: Local<'s, bevy_ecs::message::MessageCursor<AssetEvent<Mesh>>>,
    dirty: Query<'w, 's, Entity, (
        Changed<Mesh3d>, With<Aabb>, Without<NoFrustumCulling>, Without<NoAutoAabb>,
    )>,
    todo: Local<'s, Vec<Entity>>,
}

impl NvfBoundsCandidates<'_, '_> {
    fn prepare(&mut self) -> Option<&[Entity]> {
        let events = self.events.as_deref()?;
        // Large streaming bursts favour the original parallel query.
        const MAX: usize = 384;
        if !self.owners.as_ref().is_some_and(|v| v.initialized && !v.many_changes && v.is_changed())
            || self.cursor.missed_messages(events) != 0
            || self.cursor.len(events) > 48
        {
            self.cursor.clear(events);
            return None;
        }
        let owners = self.owners.as_deref()?;
        let list = &mut *self.todo;
        list.clear();
        let mut overflow = false;
        for ev in self.cursor.read(events) {
            match ev {
                AssetEvent::Added { id }
                | AssetEvent::Modified { id }
                | AssetEvent::LoadedWithDependencies { id } => {
                    if let Some(users) = owners.by_mesh.get(id) {
                        if list.len() + users.len() > MAX {
                            // Keep consuming messages when we take the full path.
                            overflow = true;
                            break;
                        }
                        list.extend_from_slice(users);
                    }
                }
                AssetEvent::Unused { .. } | AssetEvent::Removed { .. } => (),
            }
        }
        if overflow {
            self.cursor.clear(events);
            return None;
        }
        // QueryIter::fold runs each matching table directly. Keep the
        // scratch allocation bounded on unusually large replacement frames.
        self.dirty.iter().for_each(|entity| {
            if list.len() <= MAX {
                list.push(entity);
            }
        });
        if list.len() > MAX {
            return None;
        }
        // Several events may refer to the same handle. Do not write twice.
        list.sort_unstable();
        list.dedup();
        Some(list)
    }
}

fn nvf_indexed_bounds() -> bool {
    static INDEX: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *INDEX.get_or_init(|| std::env::var("NVF_INDEX_BOUNDS").ok().is_none_or(|v| v.trim() == "1"))
}

/// Computes and adds an [`Aabb`] component to entities with a
/// [`Mesh3d`] component and without a [`NoFrustumCulling`] component.
///
/// This system is used in system set [`VisibilitySystems::CalculateBounds`].
pub fn calculate_bounds(
    mut commands: Commands,
    meshes: Res<Assets<Mesh>>,
    new_aabb: Query<
        (Entity, &Mesh3d),
        (
            Without<Aabb>,
            Without<NoFrustumCulling>,
            Without<NoAutoAabb>,
        ),
    >,
    mut shortlist: NvfBoundsCandidates,
    mut update_aabb: Query<
        (&Mesh3d, &mut Aabb),
        (
            Or<(AssetChanged<Mesh3d>, Changed<Mesh3d>)>,
            Without<NoFrustumCulling>,
            Without<NoAutoAabb>,
        ),
    >,
) {
    for (entity, mesh_handle) in &new_aabb {
        if let Some(mesh) = meshes.get(mesh_handle)
            && let Some(aabb) = mesh.get_aabb()
        {
            commands.entity(entity).try_insert(aabb);
        }
    }

    if nvf_indexed_bounds() && let Some(list) = shortlist.prepare() {
        for &entity in list {
            if let Ok((mesh_handle, mut old_aabb)) = update_aabb.get_mut(entity)
                && let Some(aabb) = meshes.get(mesh_handle).and_then(MeshAabb::get_aabb)
            {
                *old_aabb = aabb;
            }
        }
        return;
    }

    update_aabb
        .par_iter_mut()
        .for_each(|(mesh_handle, mut old_aabb)| {
            if let Some(aabb) = meshes.get(mesh_handle).and_then(MeshAabb::get_aabb) {
                *old_aabb = aabb;
            }
        });
}

/// Updates the [`Aabb`] of all skinned mesh entities with a [`DynamicSkinnedMeshBounds`]
/// component.
///
/// NVForever: only of those of which something that goes into the box has changed since the last
/// run, going by the change ticks: the [`GlobalTransform`] of a joint that has vertices, of the
/// mesh itself, the mesh, the skin, their assets, or the box, if somebody else wrote it. Ticks of
/// the joints and not of a common root, because a joint need not be below the rig's root (a
/// weapon is hung on another bone), and because everything that moves a bone in the end writes its
/// `GlobalTransform`: animation, ragdolls, the head's look, scale. The box is written when it is
/// different: a change of it sends the mesh to the renderer again.
///
/// An asset edited after `AssetEventSystems` in the same frame counts from the next frame on.
fn update_skinned_mesh_bounds(
    inverse_bindposes_assets: Res<Assets<SkinnedMeshInverseBindposes>>,
    mesh_assets: Res<Assets<Mesh>>,
    mut mesh_entities: Query<(
        &mut Aabb,
        Ref<Mesh3d>,
        Ref<SkinnedMesh>,
        Ref<DynamicSkinnedMeshBounds>,
        Option<Ref<GlobalTransform>>,
    )>,
    joint_entities: Query<&GlobalTransform>,
    joint_changes: Query<Ref<GlobalTransform>>,
    edited: Query<
        Entity,
        (
            With<DynamicSkinnedMeshBounds>,
            Or<(AssetChanged<Mesh3d>, AssetChanged<SkinnedMesh>)>,
        ),
    >,
    mut still: Option<ResMut<NvfStillSkins>>,
) {
    let started = still.as_ref().filter(|still| still.measure).map(|_| std::time::Instant::now());
    let on = still.as_ref().is_some_and(|still| still.on);
    let last = still.as_ref().map_or(0, |still| still.last);
    let worked_out = core::sync::atomic::AtomicU32::new(0);

    if on {
        // Marked changed even if the new asset gives the same box: the skin gets a new place in
        // the renderer's buffer then, and the mesh has to be sent again to learn it.
        for entity in &edited {
            if let Ok((mut aabb, ..)) = mesh_entities.get_mut(entity) {
                aabb.set_changed();
            }
        }
    }

    let update = |(mut aabb, mesh, skinned_mesh, dynamic, world_from_entity): (
        Mut<Aabb>,
        Ref<Mesh3d>,
        Ref<SkinnedMesh>,
        Ref<DynamicSkinnedMeshBounds>,
        Option<Ref<GlobalTransform>>,
    )| {
        let Some(mesh_asset) = mesh_assets.get(&mesh.0) else {
            return;
        };
        if on
            && !aabb.is_changed()
            && !mesh.is_changed()
            && !skinned_mesh.is_changed()
            && !dynamic.is_changed()
            && !world_from_entity.as_ref().is_some_and(DetectChanges::is_changed)
            && !nvf_pass::joints_changed(mesh_asset, &skinned_mesh, &joint_changes)
        {
            return;
        }
        worked_out.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
        if let Some(inverse_bindposes_asset) =
            inverse_bindposes_assets.get(&skinned_mesh.inverse_bindposes)
            && let Ok(skinned_aabb) = entity_aabb_from_skinned_mesh_bounds(
                &joint_entities,
                mesh_asset,
                &skinned_mesh,
                inverse_bindposes_asset,
                world_from_entity.as_deref(),
            )
        {
            if on {
                aabb.set_if_neq(skinned_aabb.into());
            } else {
                *aabb = skinned_aabb.into();
            }
        }
    };
    if on && last <= nvf_pass::FEW_SKINS {
        mesh_entities.iter_mut().for_each(update);
    } else {
        mesh_entities.par_iter_mut().for_each(update);
    }

    if let Some(still) = &mut still {
        still.last = worked_out.into_inner();
        if let Some(started) = started {
            let ns = started.elapsed().as_nanos() as u64;
            let last = still.last;
            let stats = &mut still.stats;
            stats.frames += 1;
            stats.skins += mesh_entities.iter().len() as u64;
            stats.worked_out += u64::from(last);
            stats.ns += ns;
            stats.worst_ns = stats.worst_ns.max(ns);
        }
    }
}

/// Updates [`Frustum`].
///
/// This system is used in [`CameraProjectionPlugin`](crate::CameraProjectionPlugin).
pub fn update_frusta(
    mut views: Query<
        (&GlobalTransform, &Projection, &mut Frustum),
        Or<(Changed<GlobalTransform>, Changed<Projection>)>,
    >,
) {
    for (transform, projection, mut frustum) in &mut views {
        *frustum = projection.compute_frustum(transform);
    }
}

fn visibility_propagate_system(
    changed: Query<
        (Entity, &Visibility, Option<&ChildOf>, Option<&Children>),
        (
            With<InheritedVisibility>,
            Or<(Changed<Visibility>, Changed<ChildOf>)>,
        ),
    >,
    mut visibility_query: Query<(&Visibility, &mut InheritedVisibility)>,
    children_query: Query<&Children, (With<Visibility>, With<InheritedVisibility>)>,
    mut removed_child_of: RemovedComponents<ChildOf>,
) {
    changed.iter().for_each(|(entity, visibility, child_of, children)| {
        let is_visible = match visibility {
            Visibility::Visible => true,
            Visibility::Hidden => false,
            // fall back to true if no parent is found or parent lacks components
            Visibility::Inherited => child_of
                .and_then(|c| visibility_query.get(c.parent()).ok())
                .is_none_or(|(_, x)| x.get()),
        };
        let (_, mut inherited_visibility) = visibility_query
            .get_mut(entity)
            .expect("With<InheritedVisibility> ensures this query will return a value");

        // Only update the visibility if it has changed.
        // This will also prevent the visibility from propagating multiple times in the same frame
        // if this entity's visibility has been updated recursively by its parent.
        if inherited_visibility.get() != is_visible {
            inherited_visibility.0 = is_visible;

            // Recursively update the visibility of each child.
            for &child in children.into_iter().flatten() {
                let _ =
                    propagate_recursive(is_visible, child, &mut visibility_query, &children_query);
            }
        }
    });

    // Previous loop did not consider entities who just had their ChildOf component removed.
    for entity in removed_child_of.read() {
        let Ok((visibility, mut inherited_visibility)) = visibility_query.get_mut(entity) else {
            continue;
        };

        let is_visible = match visibility {
            // If an entity has no parent, fall back to true
            Visibility::Visible | Visibility::Inherited => true,
            Visibility::Hidden => false,
        };

        if inherited_visibility.get() != is_visible {
            inherited_visibility.0 = is_visible;

            for &child in children_query.get(entity).ok().into_iter().flatten() {
                let _ =
                    propagate_recursive(is_visible, child, &mut visibility_query, &children_query);
            }
        }
    }
}

fn propagate_recursive(
    parent_is_visible: bool,
    entity: Entity,
    visibility_query: &mut Query<(&Visibility, &mut InheritedVisibility)>,
    children_query: &Query<&Children, (With<Visibility>, With<InheritedVisibility>)>,
    // BLOCKED: https://github.com/rust-lang/rust/issues/31436
    // We use a result here to use the `?` operator. Ideally we'd use a try block instead
) -> Result<(), ()> {
    // Get the visibility components for the current entity.
    // If the entity does not have the required components, just return early.
    let (visibility, mut inherited_visibility) = visibility_query.get_mut(entity).map_err(drop)?;

    let is_visible = match visibility {
        Visibility::Visible => true,
        Visibility::Hidden => false,
        Visibility::Inherited => parent_is_visible,
    };

    // Only update the visibility if it has changed.
    if inherited_visibility.get() != is_visible {
        inherited_visibility.0 = is_visible;

        // Recursively update the visibility of each child.
        for &child in children_query.get(entity).ok().into_iter().flatten() {
            let _ = propagate_recursive(is_visible, child, visibility_query, children_query);
        }
    }

    Ok(())
}

/// Track entities that were visible last frame, used to granularly update
/// [`ViewVisibility`] this frame without spurious `Change` detecation.
fn reset_view_visibility(
    mut reset_query: Query<&mut ViewVisibility, Without<NoCpuCulling>>,
    mut nvf_pass: Option<ResMut<NvfVisibilityPass>>,
) {
    let started = nvf_pass::clock(nvf_pass.as_deref());
    // NVForever: on this thread, a byte an object (`nvf_pass`).
    if !(nvf_pass.as_ref().is_some_and(|pass| pass.on) && nvf_pass::reset(&mut reset_query)) {
        reset_query.par_iter_mut().for_each(|mut view_visibility| {
            view_visibility.bypass_change_detection().update();
        });
    }
    nvf_pass::add_time(nvf_pass.as_deref_mut(), started, |stats| &mut stats.reset_ns);
}

// Entity::Ord in Bevy 0.20 compares the complete to_bits() value. A counting
// pass is useful when the range is narrow enough, as in exterior camera lists.
fn order_visible(entities: &mut [Entity], scratch: &mut Vec<Entity>) {
    if entities.len() < 768 || entities.len() > usize::from(u16::MAX) {
        entities.sort_unstable();
        return;
    }
    const BUCKETS: usize = 2048;
    let low = |bits: u64| (bits as usize) & (BUCKETS - 1);
    let high = |bits: u64| {
        let generation = bits >> 32;
        let prefix = (generation << 5) | ((bits >> 11) & 31);
        prefix.min((BUCKETS - 1) as u64) as usize
    };
    let mut first = [0u16; BUCKETS];
    let mut second = [0u16; BUCKETS];
    let start = entities[0].to_bits();
    // Only omit constant bits of the index. Use Bevy's regular sort for
    // wide worlds or a list dominated by very large generation numbers.
    if entities.iter().any(|e| (e.to_bits() ^ start) & 0xffff_0000 != 0)
        || (start >> 32 >= 64 && entities[entities.len() / 2].to_bits() >> 32 >= 64)
    {
        entities.sort_unstable();
        return;
    }
    for entity in entities.iter() {
        let bits = entity.to_bits();
        first[low(bits)] += 1;
        second[high(bits)] += 1;
    }
    let (mut a, mut b) = (0, 0);
    for (left, right) in first.iter_mut().zip(&mut second) {
        let left_end = a + *left;
        let right_end = b + *right;
        *left = a;
        *right = b;
        (a, b) = (left_end, right_end);
    }
    let tail = usize::from(second[BUCKETS - 1]);
    scratch.resize(entities.len(), Entity::PLACEHOLDER);
    for &entity in entities.iter() {
        let slot = &mut first[low(entity.to_bits())];
        scratch[usize::from(*slot)] = entity;
        *slot += 1;
    }
    for &entity in scratch.iter() {
        let slot = &mut second[high(entity.to_bits())];
        entities[usize::from(*slot)] = entity;
        *slot += 1;
    }
    // Generations >= 64 share the final bucket with generation 63's
    // final index block. Restore the full order inside that bucket.
    entities[tail..].sort_unstable();
}

/// System updating the visibility of entities, other than those that have opted
/// out of CPU culling, each frame.
///
/// The system is part of the [`VisibilitySystems::CheckVisibility`] set. Each
/// frame, it updates the [`ViewVisibility`] of all entities, and for each view
/// also compute the [`VisibleEntities`] for that view.
///
/// To ensure that an entity is checked for visibility, make sure that it has a
/// [`VisibilityClass`] component and that that component is nonempty.
pub fn check_visibility_cpu_culling(
    mut thread_queues: Local<Parallel<(TypeIdHashMap<Vec<Entity>>, Vec<Entity>)>>,
    mut scratch: Local<Vec<Entity>>,
    mut view_query: Query<(
        Entity,
        &mut VisibleEntities,
        &Frustum,
        Option<&RenderLayers>,
        &Camera,
        Has<NoCpuCulling>,
    )>,
    mut visible_aabb_query: Query<
        (
            Entity,
            &InheritedVisibility,
            &mut ViewVisibility,
            Option<&VisibilityClass>,
            Option<&RenderLayers>,
            Option<&Aabb>,
            Option<&Sphere>,
            &GlobalTransform,
            Has<NoFrustumCulling>,
            Has<VisibilityRange>,
        ),
        Without<NoCpuCulling>,
    >,
    visible_entity_ranges: Option<Res<VisibleEntityRanges>>,
    mut nvf_pass: Option<ResMut<NvfVisibilityPass>>,
) {
    // NVForever: `check_visibility_ranges` has done this frame's cameras already (`nvf_pass`).
    if nvf_pass.as_mut().is_some_and(|pass| pass.take_done()) {
        return;
    }
    let started = nvf_pass::clock(nvf_pass.as_deref());
    let visible_entity_ranges = visible_entity_ranges.as_deref();

    for (view, mut visible_entities, frustum, maybe_view_mask, camera, no_cpu_culling_camera) in
        &mut view_query
    {
        if !camera.is_active {
            continue;
        }

        let view_mask = maybe_view_mask.unwrap_or_default();

        // NVForever resolves the view once, outside the per-entity loop.
        let range_mask = visible_entity_ranges.map(|ranges| (ranges, ranges.view_mask(view)));
        visible_aabb_query.par_iter_mut().for_each_init(
            || thread_queues.borrow_local_mut(),
            |queue, query_item| {
                let (
                    entity,
                    inherited_visibility,
                    mut view_visibility,
                    visibility_class,
                    maybe_entity_mask,
                    maybe_model_aabb,
                    maybe_model_sphere,
                    transform,
                    no_frustum_culling,
                    has_visibility_range,
                ) = query_item;

                // Skip computing visibility for entities that are configured to be hidden.
                // ViewVisibility has already been reset in `reset_view_visibility`.
                if !inherited_visibility.get() {
                    return;
                }

                let entity_mask = maybe_entity_mask.unwrap_or_default();
                if !view_mask.intersects(entity_mask) {
                    return;
                }

                // If outside of the visibility range, cull.
                if has_visibility_range
                    && range_mask.is_some_and(|(ranges, mask)| !ranges.entity_in_mask(entity, mask))
                {
                    return;
                }

                // If we have an aabb or a bounding sphere, do frustum culling
                if !no_frustum_culling && !no_cpu_culling_camera {
                    if let Some(model_aabb) = maybe_model_aabb {
                        if !camera_accepts_box(frustum, model_aabb, transform) {
                            return;
                        }
                    } else if let Some(model_sphere) = maybe_model_sphere
                        && !frustum.intersects_sphere(model_sphere, false)
                    {
                        // Do sphere-based frustum culling in this case
                        return;
                    }
                }

                view_visibility.set_visible();

                // The visibility class may be None here because AABB gizmos can be enabled via
                // config without a renderable component being added to the entity. This workaround
                // allows view visibility to be set for entities without a renderable component, but
                // still need to render gizmos.
                if let Some(visibility_class) = visibility_class {
                    // Add the entity to the queue for all visibility classes the entity is in.
                    for visibility_class_id in visibility_class.iter() {
                        // 3D meshes normally account for the entire camera list.
                        // Retain the per-class map for all other renderables.
                        if *visibility_class_id == TypeId::of::<Mesh3d>() {
                            queue.1.push(entity);
                        } else {
                            queue.0.entry(*visibility_class_id).or_default().push(entity);
                        }
                    }
                }
            },
        );

        visible_entities.clear_all();

        // Drain all the thread queues into the `visible_entities` list.
        for (class_queues, meshes) in thread_queues.iter_mut() {
            visible_entities.get_mut(TypeId::of::<Mesh3d>()).append(meshes);
            for (class, entities) in class_queues {
                visible_entities.get_mut(*class).append(entities);
            }
        }

        // The list must be sorted in order for the O(n) diffing algorithm that
        // visibility determination uses to work, so do that now.
        for visible_entities in visible_entities.entities.values_mut() {
            order_visible(visible_entities, &mut scratch);
        }
    }
    nvf_pass::add_time(nvf_pass.as_deref_mut(), started, |stats| &mut stats.check_ns);
}

/// The same five planes and two inclusive rejection tests used by the camera.
/// With nonnegative half extents, both radii are nonnegative. A plane whose
/// centre distance is positive cannot reject the box. Only compute the radii
/// at a plane that could still reject. Keep both tests, including the sphere
/// test for scaled and sheared input where the radii need not agree.
#[inline]
fn camera_accepts_box(frustum: &Frustum, aabb: &Aabb, transform: &GlobalTransform) -> bool {
    let world_from_local = transform.affine();
    let center = world_from_local.transform_point3a(aabb.center);
    if !aabb.half_extents.cmpge(bevy_math::Vec3A::ZERO).all() {
        // Preserve the old behavior for nonstandard input.
        let sphere = Sphere {
            center,
            radius: transform.radius_vec3a(aabb.half_extents),
        };
        return frustum.intersects_sphere(&sphere, false)
            && frustum.intersects_obb(aabb, &world_from_local, true, false);
    }

    let center = center.extend(1.0);
    // Camera culling includes the near plane and omits the far plane.
    for plane in &frustum.half_spaces[..5] {
        let d = plane.normal_d().dot(center);
        if d <= 0.0
            && (d + transform.radius_vec3a(aabb.half_extents) <= 0.0
                || d + aabb.relative_radius(&plane.normal(), &world_from_local.matrix3) <= 0.0)
        {
            return false;
        }
    }
    true
}

/// Updates the visibility of entities marked with [`NoCpuCulling`].
///
/// In this case, the [`ViewVisibility`] of each such mesh simply becomes equal
/// to its [`InheritedVisibility`], as the CPU has been instructed to perform no
/// other checks. For performance, we avoid examining any entity that hasn't
/// changed its inherited visibility.
pub fn check_visibility_gpu_culling(
    mut query: Query<
        (&mut ViewVisibility, &InheritedVisibility),
        (
            With<NoCpuCulling>,
            Or<(Changed<InheritedVisibility>, Added<NoCpuCulling>)>,
        ),
    >,
) {
    query
        .par_iter_mut()
        .for_each(|(mut view_visibility, inherited_visibility)| {
            let new_view_visibility = if inherited_visibility.0 {
                ViewVisibility::VISIBLE
            } else {
                ViewVisibility::HIDDEN
            };
            view_visibility.set_if_neq(new_view_visibility);
        });
}

/// The last step in the visibility pipeline. Looks at entities that were visible last frame but not
/// marked as visible this frame and marks them as hidden by setting the [`ViewVisibility`]. This
/// process is needed to ensure we only trigger change detection on [`ViewVisibility`] when needed.
fn mark_newly_hidden_entities_invisible(
    mut view_visibilities: Query<&mut ViewVisibility, Without<NoCpuCulling>>,
    mut nvf_pass: Option<ResMut<NvfVisibilityPass>>,
) {
    let started = nvf_pass::clock(nvf_pass.as_deref());
    // NVForever: on this thread, a byte an object (`nvf_pass`). It stays the last step: lights
    // mark what throws their shadows after the cameras are done.
    if !(nvf_pass.as_ref().is_some_and(|pass| pass.on) && nvf_pass::hide(&mut view_visibilities)) {
        view_visibilities
            .par_iter_mut()
            .for_each(|mut view_visibility| {
                if view_visibility.as_ref().was_visible_now_hidden() {
                    *view_visibility = ViewVisibility::HIDDEN;
                }
            });
    }
    nvf_pass::add_time(nvf_pass.as_deref_mut(), started, |stats| &mut stats.hidden_ns);
    nvf_pass::end_frame(nvf_pass.as_deref_mut());
}

/// A generic component add hook that automatically adds the appropriate
/// [`VisibilityClass`] to an entity.
///
/// This can be handy when creating custom renderable components. To use this
/// hook, add it to your renderable component like this:
///
/// ```ignore
/// #[derive(Component)]
/// #[component(on_add = add_visibility_class::<MyComponent>)]
/// struct MyComponent {
///     ...
/// }
/// ```
pub fn add_visibility_class<C>(
    mut world: DeferredWorld<'_>,
    HookContext { entity, .. }: HookContext,
) where
    C: 'static,
{
    if let Some(mut visibility_class) = world.get_mut::<VisibilityClass>(entity) {
        visibility_class.push(TypeId::of::<C>());
    }
}

#[cfg(test)]
mod test {
    use super::*;
    use bevy_app::prelude::*;

    #[test]
    fn lazy_radii_preserve_the_sphere_and_box_boundaries() {
        use bevy_math::{Mat4, Vec3A, Vec4};
        use bevy_shape::{HalfSpace, ViewFrustum};

        let equations = [
            Vec4::new(1.0, 0.0, 0.0, 4.0),
            Vec4::new(-1.0, 0.0, 0.0, 4.0),
            Vec4::new(0.0, 1.0, 0.0, 3.0),
            Vec4::new(0.0, -1.0, 0.0, 3.0),
            Vec4::new(0.0, 0.0, -1.0, 1.0),
            Vec4::new(0.0, 0.0, 1.0, 1.0),
        ];
        let frustum = Frustum(ViewFrustum { half_spaces: equations.map(HalfSpace::new) });
        for x in [-5.00001, -5.0, -4.99999, -4.0, 0.0, 4.0, 4.99999, 5.0, 5.00001] {
            for z in [-100.0, 0.0, 1.0, 2.0, 2.00001] {
                for skew in [-1.0, 0.0, 0.75] {
                    let t = GlobalTransform::from(Mat4::from_cols(
                        Vec4::X, Vec4::new(skew, 1.0, 0.0, 0.0), -Vec4::Z, Vec4::new(x, 0.0, z, 1.0),
                    ));
                    for h in [Vec3A::ONE, Vec3A::ZERO, Vec3A::new(-1.0, 1.0, 1.0)] {
                        let aabb = Aabb { center: Vec3A::ZERO, half_extents: h };
                        let m = t.affine();
                        let sphere = Sphere { center: m.transform_point3a(aabb.center), radius: t.radius_vec3a(h) };
                        let previous = frustum.intersects_sphere(&sphere, false)
                            && frustum.intersects_obb(&aabb, &m, true, false);
                        assert_eq!(camera_accepts_box(&frustum, &aabb, &t), previous);
                    }
                }
            }
        }
    }


    #[test]
    fn camera_order_matches_entity_ord_with_recycled_and_wide_ids() {
        use bevy_ecs::entity::{EntityGeneration, EntityIndex};
        let mut scratch = Vec::new();
        let mut state = 0x8765_0123u32;
        for n in [0, 1, 767, 768, 4097, 12_999, 65_535, 65_536] {
            for (max_index, max_generation) in [
                (65535, 0),
                (65535, 63),
                (65535, 71),
                (131071, 11),
                (65535, u32::MAX),
            ] {
                let mut list = Vec::new();
                for i in 0..n {
                    state = state.wrapping_mul(1664525).wrapping_add(1013904223);
                    let index = EntityIndex::from_raw_u32((state >> 7) & max_index).unwrap();
                    let generation = if max_generation == u32::MAX {
                        state
                    } else {
                        (state >> 12) % (max_generation + 1)
                    };
                    let entity = Entity::from_index_and_generation(
                        index,
                        EntityGeneration::from_bits(generation),
                    );
                    if i > 0 && i % 29 == 0 {
                        list.push(list[i - 1]);
                    } else {
                        list.push(entity);
                    }
                }
                let mut expected = list.clone();
                expected.sort_unstable();
                order_visible(&mut list, &mut scratch);
                assert_eq!(list, expected);
                list.reverse();
                order_visible(&mut list, &mut scratch);
                assert_eq!(list, expected);
            }
        }
    }

    #[test]
    fn visibility_propagation() {
        let mut app = App::new();
        app.add_systems(Update, visibility_propagate_system);

        let root1 = app.world_mut().spawn(Visibility::Hidden).id();
        let root1_child1 = app.world_mut().spawn(Visibility::default()).id();
        let root1_child2 = app.world_mut().spawn(Visibility::Hidden).id();
        let root1_child1_grandchild1 = app.world_mut().spawn(Visibility::default()).id();
        let root1_child2_grandchild1 = app.world_mut().spawn(Visibility::default()).id();

        app.world_mut()
            .entity_mut(root1)
            .add_children(&[root1_child1, root1_child2]);
        app.world_mut()
            .entity_mut(root1_child1)
            .add_children(&[root1_child1_grandchild1]);
        app.world_mut()
            .entity_mut(root1_child2)
            .add_children(&[root1_child2_grandchild1]);

        let root2 = app.world_mut().spawn(Visibility::default()).id();
        let root2_child1 = app.world_mut().spawn(Visibility::default()).id();
        let root2_child2 = app.world_mut().spawn(Visibility::Hidden).id();
        let root2_child1_grandchild1 = app.world_mut().spawn(Visibility::default()).id();
        let root2_child2_grandchild1 = app.world_mut().spawn(Visibility::default()).id();

        app.world_mut()
            .entity_mut(root2)
            .add_children(&[root2_child1, root2_child2]);
        app.world_mut()
            .entity_mut(root2_child1)
            .add_children(&[root2_child1_grandchild1]);
        app.world_mut()
            .entity_mut(root2_child2)
            .add_children(&[root2_child2_grandchild1]);

        app.update();

        let is_visible = |e: Entity| {
            app.world()
                .entity(e)
                .get::<InheritedVisibility>()
                .unwrap()
                .get()
        };
        assert!(
            !is_visible(root1),
            "invisibility propagates down tree from root"
        );
        assert!(
            !is_visible(root1_child1),
            "invisibility propagates down tree from root"
        );
        assert!(
            !is_visible(root1_child2),
            "invisibility propagates down tree from root"
        );
        assert!(
            !is_visible(root1_child1_grandchild1),
            "invisibility propagates down tree from root"
        );
        assert!(
            !is_visible(root1_child2_grandchild1),
            "invisibility propagates down tree from root"
        );

        assert!(
            is_visible(root2),
            "visibility propagates down tree from root"
        );
        assert!(
            is_visible(root2_child1),
            "visibility propagates down tree from root"
        );
        assert!(
            !is_visible(root2_child2),
            "visibility propagates down tree from root, but local invisibility is preserved"
        );
        assert!(
            is_visible(root2_child1_grandchild1),
            "visibility propagates down tree from root"
        );
        assert!(
            !is_visible(root2_child2_grandchild1),
            "child's invisibility propagates down to grandchild"
        );
    }

    #[test]
    fn test_visibility_propagation_on_parent_change() {
        // Setup the world and schedule
        let mut app = App::new();

        app.add_systems(Update, visibility_propagate_system);

        // Create entities with visibility and hierarchy
        let parent1 = app.world_mut().spawn((Visibility::Hidden,)).id();
        let parent2 = app.world_mut().spawn((Visibility::Visible,)).id();
        let child1 = app.world_mut().spawn((Visibility::Inherited,)).id();
        let child2 = app.world_mut().spawn((Visibility::Inherited,)).id();

        // Build hierarchy
        app.world_mut()
            .entity_mut(parent1)
            .add_children(&[child1, child2]);

        // Run the system initially to set up visibility
        app.update();

        // Change parent visibility to Hidden
        app.world_mut()
            .entity_mut(parent2)
            .insert(Visibility::Visible);
        // Simulate a change in the parent component
        app.world_mut().entity_mut(child2).insert(ChildOf(parent2)); // example of changing parent

        // Run the system again to propagate changes
        app.update();

        let is_visible = |e: Entity| {
            app.world()
                .entity(e)
                .get::<InheritedVisibility>()
                .unwrap()
                .get()
        };

        // Retrieve and assert visibility

        assert!(
            !is_visible(child1),
            "Child1 should inherit visibility from parent"
        );

        assert!(
            is_visible(child2),
            "Child2 should inherit visibility from parent"
        );
    }

    #[test]
    fn test_visibility_propagation_on_parent_removed() {
        // Setup the world and schedule
        let mut app = App::new();

        app.add_systems(Update, visibility_propagate_system);

        // Create entities with visibility and hierarchy
        let parent = app.world_mut().spawn((Visibility::Hidden,)).id();
        let child = app.world_mut().spawn((Visibility::Inherited,)).id();

        // Build hierarchy
        app.world_mut().entity_mut(parent).add_children(&[child]);

        // Run the system initially to set up visibility
        app.update();

        let is_visible = |app: &App, e: Entity| {
            app.world()
                .entity(e)
                .get::<InheritedVisibility>()
                .unwrap()
                .get()
        };

        assert!(
            !is_visible(&app, child),
            "Child should inherit visibility from parent"
        );

        // Detach a child from the invisible parent
        app.world_mut().entity_mut(child).remove::<ChildOf>(); // example of changing parent

        // Run the system again to propagate changes
        app.update();

        // The child should now be visible as there is not parent to inherit
        // invisibility from.
        assert!(is_visible(&app, child), "Child should have become visible");
    }

    #[test]
    fn visibility_propagation_unconditional_visible() {
        use Visibility::{Hidden, Inherited, Visible};

        let mut app = App::new();
        app.add_systems(Update, visibility_propagate_system);

        let root1 = app.world_mut().spawn(Visible).id();
        let root1_child1 = app.world_mut().spawn(Inherited).id();
        let root1_child2 = app.world_mut().spawn(Hidden).id();
        let root1_child1_grandchild1 = app.world_mut().spawn(Visible).id();
        let root1_child2_grandchild1 = app.world_mut().spawn(Visible).id();

        let root2 = app.world_mut().spawn(Inherited).id();
        let root3 = app.world_mut().spawn(Hidden).id();

        app.world_mut()
            .entity_mut(root1)
            .add_children(&[root1_child1, root1_child2]);
        app.world_mut()
            .entity_mut(root1_child1)
            .add_children(&[root1_child1_grandchild1]);
        app.world_mut()
            .entity_mut(root1_child2)
            .add_children(&[root1_child2_grandchild1]);

        app.update();

        let is_visible = |e: Entity| {
            app.world()
                .entity(e)
                .get::<InheritedVisibility>()
                .unwrap()
                .get()
        };
        assert!(
            is_visible(root1),
            "an unconditionally visible root is visible"
        );
        assert!(
            is_visible(root1_child1),
            "an inheriting child of an unconditionally visible parent is visible"
        );
        assert!(
            !is_visible(root1_child2),
            "a hidden child on an unconditionally visible parent is hidden"
        );
        assert!(
            is_visible(root1_child1_grandchild1),
            "an unconditionally visible child of an inheriting parent is visible"
        );
        assert!(
            is_visible(root1_child2_grandchild1),
            "an unconditionally visible child of a hidden parent is visible"
        );
        assert!(is_visible(root2), "an inheriting root is visible");
        assert!(!is_visible(root3), "a hidden root is hidden");
    }

    #[test]
    fn visibility_propagation_change_detection() {
        let mut world = World::new();
        let mut schedule = Schedule::default();
        schedule.add_systems(visibility_propagate_system);

        // Set up an entity hierarchy.

        let id1 = world.spawn(Visibility::default()).id();

        let id2 = world.spawn(Visibility::default()).id();
        world.entity_mut(id1).add_children(&[id2]);

        let id3 = world.spawn(Visibility::Hidden).id();
        world.entity_mut(id2).add_children(&[id3]);

        let id4 = world.spawn(Visibility::default()).id();
        world.entity_mut(id3).add_children(&[id4]);

        // Test the hierarchy.

        // Make sure the hierarchy is up-to-date.
        schedule.run(&mut world);
        world.clear_trackers();

        let mut q = world.query::<Ref<InheritedVisibility>>();

        assert!(!q.get(&world, id1).unwrap().is_changed());
        assert!(!q.get(&world, id2).unwrap().is_changed());
        assert!(!q.get(&world, id3).unwrap().is_changed());
        assert!(!q.get(&world, id4).unwrap().is_changed());

        world.clear_trackers();
        world.entity_mut(id1).insert(Visibility::Hidden);
        schedule.run(&mut world);

        assert!(q.get(&world, id1).unwrap().is_changed());
        assert!(q.get(&world, id2).unwrap().is_changed());
        assert!(!q.get(&world, id3).unwrap().is_changed());
        assert!(!q.get(&world, id4).unwrap().is_changed());

        world.clear_trackers();
        schedule.run(&mut world);

        assert!(!q.get(&world, id1).unwrap().is_changed());
        assert!(!q.get(&world, id2).unwrap().is_changed());
        assert!(!q.get(&world, id3).unwrap().is_changed());
        assert!(!q.get(&world, id4).unwrap().is_changed());

        world.clear_trackers();
        world.entity_mut(id3).insert(Visibility::Inherited);
        schedule.run(&mut world);

        assert!(!q.get(&world, id1).unwrap().is_changed());
        assert!(!q.get(&world, id2).unwrap().is_changed());
        assert!(!q.get(&world, id3).unwrap().is_changed());
        assert!(!q.get(&world, id4).unwrap().is_changed());

        world.clear_trackers();
        world.entity_mut(id2).insert(Visibility::Visible);
        schedule.run(&mut world);

        assert!(!q.get(&world, id1).unwrap().is_changed());
        assert!(q.get(&world, id2).unwrap().is_changed());
        assert!(q.get(&world, id3).unwrap().is_changed());
        assert!(q.get(&world, id4).unwrap().is_changed());

        world.clear_trackers();
        schedule.run(&mut world);

        assert!(!q.get(&world, id1).unwrap().is_changed());
        assert!(!q.get(&world, id2).unwrap().is_changed());
        assert!(!q.get(&world, id3).unwrap().is_changed());
        assert!(!q.get(&world, id4).unwrap().is_changed());
    }

    #[test]
    fn visibility_propagation_with_invalid_parent() {
        let mut world = World::new();
        let mut schedule = Schedule::default();
        schedule.add_systems(visibility_propagate_system);

        let parent = world.spawn(()).id();
        let child = world.spawn(Visibility::default()).id();
        world.entity_mut(parent).add_children(&[child]);

        schedule.run(&mut world);
        world.clear_trackers();

        let child_visible = world.entity(child).get::<InheritedVisibility>().unwrap().0;
        // defaults to same behavior of parent not found: visible = true
        assert!(child_visible);
    }

    #[test]
    fn ensure_visibility_enum_size() {
        assert_eq!(1, size_of::<Visibility>());
        assert_eq!(1, size_of::<Option<Visibility>>());
    }

    #[derive(Component, Default, Clone, Reflect)]
    #[require(VisibilityClass)]
    #[reflect(Component, Default, Clone)]
    #[component(on_add = add_visibility_class::<Self>)]
    struct TestVisibilityClassHook;

    #[test]
    fn test_add_visibility_class_hook() {
        let mut world = World::new();
        let entity = world.spawn(TestVisibilityClassHook).id();
        let entity_clone = world.spawn_empty().id();
        world
            .entity_mut(entity)
            .clone_with_opt_out(entity_clone, |_| {});

        let entity_visibility_class = world.entity(entity).get::<VisibilityClass>().unwrap();
        assert_eq!(entity_visibility_class.len(), 1);

        let entity_clone_visibility_class =
            world.entity(entity_clone).get::<VisibilityClass>().unwrap();
        assert_eq!(entity_clone_visibility_class.len(), 1);
    }

    #[test]
    fn view_visibility_lifecycle() {
        let mut app = App::new();
        app.add_plugins((
            TaskPoolPlugin::default(),
            bevy_asset::AssetPlugin::default(),
            bevy_mesh::MeshPlugin,
            bevy_transform::TransformPlugin,
            VisibilityPlugin,
        ));

        #[derive(Resource, Default)]
        struct ManualMark(bool);
        #[derive(Resource, Default)]
        struct ObservedChanged(bool);
        app.init_resource::<ManualMark>();
        app.init_resource::<ObservedChanged>();

        app.add_systems(
            PostUpdate,
            (
                (|mut q: Query<&mut ViewVisibility>, mark: Res<ManualMark>| {
                    if mark.0 {
                        for mut v in &mut q {
                            v.set_visible();
                        }
                    }
                })
                .in_set(VisibilitySystems::CheckVisibility),
                (|q: Query<(), Changed<ViewVisibility>>, mut observed: ResMut<ObservedChanged>| {
                    if !q.is_empty() {
                        observed.0 = true;
                    }
                })
                .after(VisibilitySystems::MarkNewlyHiddenEntitiesInvisible),
            ),
        );

        let entity = app.world_mut().spawn(ViewVisibility::HIDDEN).id();

        // Advance system ticks and clear spawn change
        app.update();
        app.world_mut().resource_mut::<ObservedChanged>().0 = false;

        // Frame 1: do nothing
        app.update();
        {
            assert!(
                !app.world()
                    .entity(entity)
                    .get::<ViewVisibility>()
                    .unwrap()
                    .get(),
                "Frame 1: should be hidden"
            );
            assert!(
                !app.world().resource::<ObservedChanged>().0,
                "Frame 1: should not be changed"
            );
        }

        // Frame 2: set entity as visible
        app.world_mut().resource_mut::<ManualMark>().0 = true;
        app.update();
        {
            assert!(
                app.world()
                    .entity(entity)
                    .get::<ViewVisibility>()
                    .unwrap()
                    .get(),
                "Frame 2: should be visible"
            );
            assert!(
                app.world().resource::<ObservedChanged>().0,
                "Frame 2: should be changed"
            );
        }

        // Frame 3: still visible
        app.world_mut().resource_mut::<ManualMark>().0 = true;
        app.world_mut().resource_mut::<ObservedChanged>().0 = false;
        app.update();
        {
            assert!(
                app.world()
                    .entity(entity)
                    .get::<ViewVisibility>()
                    .unwrap()
                    .get(),
                "Frame 3: should be visible"
            );
            assert!(
                !app.world().resource::<ObservedChanged>().0,
                "Frame 3: should NOT be changed"
            );
        }

        // Frame 4: do nothing (becomes hidden)
        app.world_mut().resource_mut::<ManualMark>().0 = false;
        app.world_mut().resource_mut::<ObservedChanged>().0 = false;
        app.update();
        {
            assert!(
                !app.world()
                    .entity(entity)
                    .get::<ViewVisibility>()
                    .unwrap()
                    .get(),
                "Frame 4: should be hidden"
            );
            assert!(
                app.world().resource::<ObservedChanged>().0,
                "Frame 4: should be changed"
            );
        }

        // Frame 5: do nothing
        app.world_mut().resource_mut::<ManualMark>().0 = false;
        app.world_mut().resource_mut::<ObservedChanged>().0 = false;
        app.update();
        {
            assert!(
                !app.world()
                    .entity(entity)
                    .get::<ViewVisibility>()
                    .unwrap()
                    .get(),
                "Frame 5: should be hidden"
            );
            assert!(
                !app.world().resource::<ObservedChanged>().0,
                "Frame 5: should NOT be changed"
            );
        }
    }
}
