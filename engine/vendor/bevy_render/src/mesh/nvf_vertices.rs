//! NVForever: vertices written where they already lie.
//!
//! A mesh written through `Assets::get_mut` counts as a changed asset. For a waving flag or a
//! talking face, whose vertices move and whose size, layout and indices stay, that means every
//! frame: the whole mesh is cloned for the render world and prepared as if it were new, every
//! entity drawing it is looked at again for its pipeline and its bounds, and only then are the
//! same few kilobytes written to the same place in the same buffer.
//!
//! So whoever moves only vertices writes the mesh with `Assets::get_mut_untracked` and puts its
//! id into [`NvfMovedVertices`]. At the next extraction [`write_moved_vertices`] packs the
//! vertices as the allocator does and writes them over the old ones; the renderer notices
//! nothing else. A mesh whose vertices are not on the GPU, or lie there with another size or
//! count (it is still waiting for its upload, or its attributes are compressed), is handed back
//! and marked as changed in the next frame, the way of any other mesh ([`hand_back`]).
//!
//! The bounds are the writer's business: without an asset event `calculate_bounds` does not run
//! for the mesh.

use super::{allocator::MeshAllocator, Mesh, RenderMesh};
use crate::{
    render_asset::{AssetExtractionSystems, RenderAssets},
    renderer::RenderQueue,
    Extract, ExtractSchedule, RenderApp,
};
use bevy_app::{App, First, Plugin};
use bevy_asset::{AssetId, Assets};
use bevy_camera::primitives::MeshAabb;
use bevy_ecs::prelude::*;
use core::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::{Mutex, PoisonError};
use wgpu::WriteOnly;

/// The meshes whose vertices, and nothing else, moved since the last extraction.
#[derive(Resource, Default)]
pub struct NvfMovedVertices {
    moved: Mutex<Vec<AssetId<Mesh>>>,
    /// Those the renderer could not write in place.
    back: Mutex<Vec<AssetId<Mesh>>>,
}

fn locked(list: &Mutex<Vec<AssetId<Mesh>>>) -> std::sync::MutexGuard<'_, Vec<AssetId<Mesh>>> {
    list.lock().unwrap_or_else(PoisonError::into_inner)
}

impl NvfMovedVertices {
    /// `mesh` was written with `Assets::get_mut_untracked`: the same number of vertices with the
    /// same attributes as before.
    pub fn push(&self, mesh: AssetId<Mesh>) {
        locked(&self.moved).push(mesh);
    }
}

/// Meshes written in place and handed back, since the start.
static WRITTEN: AtomicU32 = AtomicU32::new(0);
static HANDED_BACK: AtomicU32 = AtomicU32::new(0);

/// (Written in place, handed back) since the start.
pub fn nvf_moved_vertices() -> (u32, u32) {
    (WRITTEN.load(Relaxed), HANDED_BACK.load(Relaxed))
}

pub(crate) struct NvfVerticesPlugin;

impl Plugin for NvfVerticesPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<NvfMovedVertices>().add_systems(First, hand_back);
        if let Some(render_app) = app.get_sub_app_mut(RenderApp) {
            render_app.add_systems(ExtractSchedule, write_moved_vertices.after(AssetExtractionSystems));
        }
    }
}

/// Main world: what could not be written in place counts as a changed mesh this frame.
fn hand_back(vertices: Res<NvfMovedVertices>, meshes: Option<ResMut<Assets<Mesh>>>) {
    let mut back = locked(&vertices.back);
    if back.is_empty() {
        return;
    }
    let Some(mut meshes) = meshes else { return };
    for id in back.drain(..) {
        if let Some(mesh) = meshes.get_mut(id) {
            mesh.into_inner();
        }
    }
}

/// Render world: the moved vertices into the buffers they lie in. The frame before has been
/// submitted, and this write takes effect before the next submission: a mesh that is also
/// uploaded or moved to another slab this frame is written over with the same data after it.
fn write_moved_vertices(
    vertices: Extract<Option<Res<NvfMovedVertices>>>,
    meshes: Extract<Option<Res<Assets<Mesh>>>>,
    allocator: Option<Res<MeshAllocator>>,
    mut prepared: ResMut<RenderAssets<RenderMesh>>,
    queue: Option<Res<RenderQueue>>,
    mut packed: Local<Vec<u8>>,
) {
    let Some(vertices) = vertices.as_ref() else { return };
    let mut moved = locked(&vertices.moved);
    if moved.is_empty() {
        return;
    }
    let (Some(meshes), Some(allocator), Some(queue)) = (meshes.as_ref(), allocator, queue) else { return };
    moved.sort_unstable();
    moved.dedup();
    let (mut written, mut back) = (0, Vec::new());
    for id in moved.drain(..) {
        let Some(mesh) = meshes.get(id) else { continue };
        if write(id, mesh, &allocator, &mut prepared, &queue, &mut packed) {
            written += 1;
        } else {
            back.push(id);
        }
    }
    WRITTEN.fetch_add(written, Relaxed);
    if !back.is_empty() {
        HANDED_BACK.fetch_add(back.len() as u32, Relaxed);
        locked(&vertices.back).append(&mut back);
    }
}

fn write(id: AssetId<Mesh>, mesh: &Mesh, allocator: &MeshAllocator, prepared: &mut RenderAssets<RenderMesh>, queue: &RenderQueue, packed: &mut Vec<u8>) -> bool {
    let (Some(render), Some(place)) = (prepared.get_mut(id), allocator.mesh_vertex_slice(&id)) else {
        return false;
    };
    let (stride, count) = (mesh.get_vertex_size(), mesh.count_vertices());
    let size = stride as usize * count;
    if render.vertex_count as usize != count
        || place.range.len() != count
        || render.layout.0.layout().array_stride != stride
        // What `Queue::write_buffer` asks of a size and an offset.
        || size == 0
        || !size.is_multiple_of(4)
        || !(u64::from(place.range.start) * stride).is_multiple_of(4)
    {
        return false;
    }
    packed.clear();
    packed.resize(size, 0);
    mesh.write_packed_vertex_buffer_data(WriteOnly::from_mut(&mut packed[..]));
    queue.write_buffer(place.buffer, u64::from(place.range.start) * stride, packed);
    // By this the see-through ones are sorted (`RenderMesh::prepare_asset`).
    render.aabb_center = mesh.get_aabb().map_or(glam::Vec3::ZERO, |aabb| aabb.center.into());
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy_asset::{AssetEvent, RenderAssetUsages};
    use bevy_mesh::PrimitiveTopology;

    /// What the renderer hands back is a changed asset in the next frame, once; what it wrote is not.
    #[test]
    fn what_is_handed_back_counts_as_changed_once() {
        let mut app = App::new();
        app.add_plugins((bevy_app::TaskPoolPlugin::default(), bevy_asset::AssetPlugin::default()));
        bevy_asset::AssetApp::init_asset::<Mesh>(&mut app);
        app.init_resource::<NvfMovedVertices>().add_systems(First, hand_back);
        let mesh = Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::all());
        let handles = [mesh.clone(), mesh].map(|m| app.world_mut().resource_mut::<Assets<Mesh>>().add(m));
        app.update();
        app.update();
        let changed = |app: &mut App| {
            app.update();
            let events = app.world().resource::<bevy_ecs::message::Messages<AssetEvent<Mesh>>>();
            events.iter_current_update_messages().filter_map(|e| if let AssetEvent::Modified { id } = e { Some(*id) } else { None }).collect::<Vec<_>>()
        };
        assert!(changed(&mut app).is_empty());
        app.world().resource::<NvfMovedVertices>().push(handles[0].id());
        locked(&app.world().resource::<NvfMovedVertices>().back).push(handles[1].id());
        assert_eq!(changed(&mut app), [handles[1].id()]);
        assert!(changed(&mut app).is_empty());
    }
}
