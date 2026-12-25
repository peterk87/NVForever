//! A line of bitmap letters drawn by one node.
//!
//! A letter drawn as a node of its own is laid out, clipped, stacked and extracted by itself:
//! a menu of two dozen rows is a thousand such nodes. Here one node holds the line's letters.
//! Each comes out as the picture its own child node would have been: an absolute, unrounded,
//! stretched [`ImageNode`] at the same place.

use crate::{stack_z_offsets, ExtractedUiItem, ExtractedUiNode, ExtractedUiNodes, UiCameraMap};
use bevy_asset::Handle;
use bevy_camera::visibility::InheritedVisibility;
use bevy_color::{Alpha, Color};
use bevy_ecs::prelude::*;
use bevy_image::{Image, TRANSPARENT_IMAGE_HANDLE};
use bevy_math::{Affine2, Rect, Vec2};
use bevy_render::Extract;
use bevy_ui::{
    CalculatedClip, ComputedNode, ComputedStackIndex, ComputedUiRenderTargetInfo,
    ComputedUiTargetCamera, UiGlobalTransform,
};

/// Letters of one picture and one colour, drawn in order over the node they are on.
#[derive(Component, Clone, Debug, PartialEq)]
pub struct NvfGlyphRun {
    pub image: Handle<Image>,
    pub color: Color,
    pub letters: Vec<NvfLetter>,
}

/// One letter of a [`NvfGlyphRun`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NvfLetter {
    /// Left, top, width and height from the node's top left corner, in hundredths of the
    /// viewport's height, the same unit as Val::Vh.
    pub place: [f32; 4],
    /// Its part of the picture, in texels.
    pub rect: Rect,
}

/// A letter ready for the vertex buffers.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NvfPlacedLetter {
    /// Its middle from the middle of the node, in physical pixels.
    pub center: Vec2,
    /// Its part of the picture times `atlas_scaling`, so as large as it is drawn.
    pub rect: Rect,
    pub atlas_scaling: Vec2,
}

impl NvfLetter {
    /// Where the layout and `extract_uinode_images` put a child node with this place and rect,
    /// under a node of `parent_size`; none for one they leave out. The same steps on the same
    /// numbers, so the same bits.
    fn placed(&self, viewport_height: f32, parent_size: Vec2) -> Option<NvfPlacedLetter> {
        let [left, top, width, height] = self.place.map(|vh| viewport_height * vh / 100.);
        let size = Vec2::new(width, height).max(Vec2::ZERO);
        if size.cmple(Vec2::ZERO).any() {
            return None;
        }
        let atlas_scaling = size / self.rect.size();
        Some(NvfPlacedLetter {
            center: Vec2::new(left, top) + 0.5 * (size - parent_size),
            rect: Rect {
                min: self.rect.min * atlas_scaling,
                max: self.rect.max * atlas_scaling,
            },
            atlas_scaling,
        })
    }
}

pub fn extract_nvf_glyph_runs(
    mut commands: Commands,
    extracted_uinodes: ResMut<ExtractedUiNodes>,
    runs: Extract<
        Query<(
            Entity,
            &ComputedNode,
            &ComputedStackIndex,
            &UiGlobalTransform,
            &InheritedVisibility,
            Option<&CalculatedClip>,
            &ComputedUiTargetCamera,
            &ComputedUiRenderTargetInfo,
            &NvfGlyphRun,
        )>,
    >,
    camera_map: Extract<UiCameraMap>,
) {
    let extracted_uinodes = extracted_uinodes.into_inner();
    let mut camera_mapper = camera_map.get_mapper();

    for (entity, uinode, stack_index, transform, visibility, clip, camera, target, run) in
        extracted_uinodes
            .changed
            .iter()
            .flat_map(|main_entity| runs.get(main_entity.entity()).ok())
    {
        if !visibility.get()
            || run.color.is_fully_transparent()
            || run.image.id() == TRANSPARENT_IMAGE_HANDLE.id()
        {
            continue;
        }
        let height = target.physical_size().as_vec2().y;
        let letters: Vec<_> = run
            .letters
            .iter()
            .filter_map(|letter| letter.placed(height, uinode.size()))
            .collect();
        if letters.is_empty() {
            continue;
        }
        let Some(extracted_camera_entity) = camera_mapper.map(camera) else {
            continue;
        };
        extracted_uinodes
            .uinodes
            .entry(entity.into())
            .or_insert_with(|| (extracted_camera_entity, Default::default()))
            .1
            .insert(
                commands.spawn_empty().id(),
                ExtractedUiNode {
                    z_order: stack_index.0 as f32 + stack_z_offsets::IMAGE,
                    clip: clip.cloned(),
                    image: run.image.id(),
                    transform: Affine2::from(*transform),
                    item: ExtractedUiItem::NvfLetters { color: run.color.into(), letters },
                },
            );
    }
}
