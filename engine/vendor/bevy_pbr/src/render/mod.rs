mod fog;
mod gpu_preprocess;
mod light;
pub(crate) mod mesh;
mod mesh_bindings;
mod mesh_view_bindings;
mod morph;
mod nvf_cull_stats;
mod nvf_hidden;
pub(crate) mod skin;

pub use fog::*;
pub use nvf_hidden::*;
pub use gpu_preprocess::*;
pub use light::*;
pub use mesh::*;
pub use mesh_bindings::MeshLayouts;
pub use mesh_view_bindings::*;
pub use morph::*;
pub use skin::{extract_skins, prepare_skins, skins_use_uniform_buffers, SkinUniforms, MAX_JOINTS};
// NVForever: the switch of the mesh-relative skin matrices and a skin table without a GPU, for
// the tests that draw and compare both ways.
pub use skin::{nvf_root_poses, nvf_set_root_poses, NvfSkinProbe, NvfSkinWorld};

pub const CORE_3D_SHADOW_MAP_FORMAT: wgpu_types::TextureFormat =
    wgpu_types::TextureFormat::Depth32Float;
