//! NVForever, kinds that nobody touched (engine/vendor/README.md): the systems that each kind of
//! material has, left out in the frames in which there is nothing for them.
//!
//! [`MaterialPlugin`] adds seven systems for every kind of material, and the game has sixteen
//! kinds. In most frames a few of them have a mesh or a material that changed. The other ones'
//! systems find that out one by one, each with code of its own. Here one question is asked for
//! the two in `PostUpdate` and one for those of the extraction; [`extract_mesh_materials`] has
//! its own, since meshes come into view and leave it all the time.
//!
//! The question is put when the first system of the kind is due, so nothing is seen later than
//! the systems themselves would. `NVF_QUIET_KINDS=0`: they run in every frame.
//!
//! [`MaterialPlugin`]: super::MaterialPlugin
//! [`extract_mesh_materials`]: super::extract_mesh_materials

use super::{Material, MaterialGate, MeshMaterial3d};
use alloc::sync::Arc;
use bevy_asset::AssetEvent;
use bevy_camera::visibility::{NvfMeshOwners, ViewVisibility};
use bevy_ecs::{
    component::ComponentId,
    lifecycle::RemovedComponentEntity,
    message::{MessageCursor, Messages},
    nvf_watch::NvfWatch,
    prelude::*,
};
use bevy_mesh::{Mesh, Mesh3d};
use bevy_render::{
    nvf_quiet::{nvf_quiet_kinds, NvfAssetNews},
    MainWorld,
};
use core::{
    any::TypeId,
    sync::atomic::{AtomicBool, Ordering::Relaxed},
};

/// The systems in `PostUpdate` for one kind of material.
#[derive(SystemSet, Clone, PartialEq, Eq, Debug, Hash)]
pub(super) struct KindChanges(pub TypeId);

/// Whether the systems in `PostUpdate` left something in their lists, for the extraction to take
/// and for themselves to clear in the next frame.
#[derive(Clone, Default)]
pub(super) struct Left(Arc<AtomicBool>);

impl Left {
    pub(super) fn set(&self, left: bool) {
        self.0.store(left, Relaxed);
    }

    fn get(&self) -> bool {
        self.0.load(Relaxed)
    }
}

/// The three run conditions of one kind.
pub(super) struct Conditions<A, B, C> {
    /// For [`KindChanges`].
    pub changes: A,
    /// For [`extract_mesh_materials`](super::extract_mesh_materials).
    pub shown: B,
    /// For the other systems of the extraction.
    pub extraction: C,
}

/// `main` is the main world. While `gate` is closed all three say no.
pub(super) fn conditions<M: Material>(
    main: &mut World,
    gate: Option<MaterialGate>,
    left: Left,
) -> Conditions<
    impl FnMut(&World) -> bool + Send + Sync + 'static + use<M>,
    impl FnMut(Res<MainWorld>) -> bool + Send + Sync + 'static + use<M>,
    impl FnMut(Res<MainWorld>) -> bool + Send + Sync + 'static + use<M>,
> {
    let material = main.register_component::<MeshMaterial3d<M>>();
    let mesh = main.register_component::<Mesh3d>();
    let view = main.register_component::<ViewVisibility>();
    let gone = NvfWatch::default().removed(material);
    Conditions {
        changes: changes(
            material,
            mesh,
            NvfAssetNews::new::<M>(
                main,
                NvfWatch::written(material, [material, mesh]).removed(material),
            ),
            gate.clone(),
            left.clone(),
        ),
        shown: shown(NvfWatch::written(material, [material, view]), gate.clone()),
        extraction: extraction(NvfAssetNews::new::<M>(main, gone), gate, left),
    }
}

fn closed(gate: &Option<MaterialGate>) -> bool {
    gate.as_ref().is_some_and(|gate| !gate.is_open())
}

fn changes(
    material: ComponentId,
    mesh: ComponentId,
    mut news: NvfAssetNews,
    gate: Option<MaterialGate>,
    left: Left,
) -> impl FnMut(&World) -> bool + Send + Sync + 'static {
    let always = !nvf_quiet_kinds();
    let mut meshes = MeshNews {
        material,
        mesh,
        assets: MessageCursor::default(),
        gone: MessageCursor::default(),
    };
    move |world: &World| {
        if closed(&gate) {
            news.forget();
            return false;
        }
        // Each of them takes note of what it has seen, so all are asked.
        always | news.look(world) | meshes.look(world) | left.get()
    }
}

fn shown(
    mut watch: NvfWatch,
    gate: Option<MaterialGate>,
) -> impl FnMut(Res<MainWorld>) -> bool + Send + Sync + 'static {
    let always = !nvf_quiet_kinds();
    move |main: Res<MainWorld>| {
        if closed(&gate) {
            watch.forget();
            return false;
        }
        always || watch.look(&main)
    }
}

fn extraction(
    mut news: NvfAssetNews,
    gate: Option<MaterialGate>,
    left: Left,
) -> impl FnMut(Res<MainWorld>) -> bool + Send + Sync + 'static {
    let always = !nvf_quiet_kinds();
    let mut before = false;
    move |main: Res<MainWorld>| {
        if closed(&gate) {
            news.forget();
            return false;
        }
        let now = always | news.look(&main) | left.get();
        // Once more after each time: a run clears the lists that the one before it filled.
        core::mem::replace(&mut before, now) | now
    }
}

/// So many events are looked through one by one, for each kind.
const FEW: usize = 16;

/// What happened to meshes without a write to any of their components.
struct MeshNews {
    material: ComponentId,
    mesh: ComponentId,
    assets: MessageCursor<AssetEvent<Mesh>>,
    gone: MessageCursor<RemovedComponentEntity>,
}

impl MeshNews {
    /// Whether any of it happened to a mesh with this kind of material since the last look.
    fn look(&mut self, world: &World) -> bool {
        let concerns = |entity: Entity| {
            world
                .get_entity(entity)
                .is_ok_and(|entity| entity.contains_id(self.material))
        };
        let mut any = false;
        if let Some(gone) = world.removed_components().get(self.mesh) {
            if self.gone.len(gone) > FEW || self.gone.missed_messages(gone) != 0 {
                self.gone.clear(gone);
                any = true;
            }
            // One that lost its material as well, or that was despawned, is news of the
            // material's.
            for entity in self.gone.read(gone) {
                any |= concerns(entity.clone().into());
            }
        }
        if let Some(assets) = world.get_resource::<Messages<AssetEvent<Mesh>>>() {
            let owners = world
                .get_resource::<NvfMeshOwners>()
                .filter(|owners| owners.initialized);
            if self.assets.len(assets) > FEW || self.assets.missed_messages(assets) != 0 {
                self.assets.clear(assets);
                any = true;
            }
            for event in self.assets.read(assets) {
                any |= match event {
                    AssetEvent::Unused { .. } => false,
                    AssetEvent::Added { id }
                    // Those that have it were marked as changed, but for one written late.
                    | AssetEvent::Modified { id }
                    | AssetEvent::Removed { id }
                    | AssetEvent::LoadedWithDependencies { id } => owners.is_none_or(|owners| {
                        let owners = owners.by_mesh.get(id);
                        owners.is_some_and(|owners| owners.iter().any(|&e| concerns(e)))
                    }),
                };
            }
        }
        any
    }
}

#[cfg(test)]
#[path = "nvf_quiet_kinds_tests.rs"]
mod tests;
