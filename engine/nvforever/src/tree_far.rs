//! Far trees drawn as one card each: a flat square with a picture of the tree, in place of
//! hundreds of leaf cards and triangles of wood on a few dozen pixels.
//!
//! **The picture** is worked out on a read thread from the tree's own meshes, once for each kind of
//! tree when it is first built ([`Pictures`]): [`HEADINGS`] views from around the trunk, level with
//! the ground, side by side in one texture. A second texture holds the normals, so the sun lights
//! the card as it does the tree. The smaller mip levels are not shrunk from the larger ones: each
//! is drawn at its own size, with the leaf cards that tree.wesl `card_keep` leaves and enlarges
//! where the tree is that small on the screen, so the crown is as dense as the one it replaces.
//!
//! **The card** (tree.wesl `TREE_FAR`) stands on the trunk's axis and turns to the camera. It is cut
//! into [`PIECES`] by [`PIECES`] pieces, and each passes from one view to the next at an angle of
//! its own, so a tree never changes as a whole. It rocks in the wind as the tree does.
//!
//! **When** a tree is drawn so: [`wants_card`]. How it replaces the leaves and the wood: far_plants.rs
//! `draw_far_leaves`.

use crate::far_plants::card_keep;
use crate::tree::{LeafCards, LeafMaterial, PLAIN_BARK};
use bevy::image::{ImageSampler, ImageSamplerDescriptor};
use bevy::mesh::{Indices, MeshVertexAttribute, VertexAttributeValues};
use bevy::prelude::*;
use bevy::render::render_resource::TextureFormat;
use bevy::tasks::{futures::check_ready, Task};
use std::f32::consts::TAU;
use std::sync::{Arc, OnceLock};
use std::time::Instant;

/// Views around the trunk (tree.wesl `FAR_HEADINGS`).
const HEADINGS: usize = 16;
/// Views in a row of the texture, and rows (tree.wesl `FAR_ACROSS`).
const ACROSS: usize = 4;
/// Texels a view is wide and high in the largest mip level.
const SIDE: usize = 64;
/// Mip levels: views of 64, 32, 16 and 8 texels.
const LEVELS: usize = 4;
/// The card's pieces along each side.
const PIECES: usize = 4;
/// Pixels the picture is high (or wide, if that is more) when the card is taken, and when it is
/// left again: a little less than a view has texels, so the picture is never enlarged.
const TAKEN: f32 = 44.0;
const LEFT: f32 = 50.0;
/// Game units from the camera within which a tree is never a card.
const NEAREST: f32 = 5120.0;
/// How far above the tree the camera may be, as a share of its distance: the views are level with
/// the ground.
const STEEP: f32 = 0.45;
/// Pixels that a game unit covers at a distance of one, with 1440 lines and the game's 75 degrees.
/// It says how far away a tree of a mip level's size stands, and so which leaf cards it has there.
const PIXELS_AT_ONE: f32 = 1251.0;
/// The leaf material's cutoff.
const CUTOFF: f32 = 0.5;
const WHITE: [f32; 4] = [1.0; 4];

/// A mesh's vertices in the tree's own space.
#[derive(Default)]
struct Vertices {
    positions: Vec<[f32; 3]>,
    normals: Vec<[f32; 3]>,
    uvs: Vec<[f32; 2]>,
    /// Empty: white.
    colours: Vec<[f32; 4]>,
}

impl Vertices {
    fn of(mesh: &Mesh) -> Vertices {
        let three = |a: MeshVertexAttribute| match mesh.attribute(a) {
            Some(VertexAttributeValues::Float32x3(v)) => v.clone(),
            _ => Vec::new(),
        };
        let colours = match mesh.attribute(Mesh::ATTRIBUTE_COLOR) {
            Some(VertexAttributeValues::Float32x4(v)) => v.clone(),
            _ => Vec::new(),
        };
        Vertices { positions: three(Mesh::ATTRIBUTE_POSITION), normals: three(Mesh::ATTRIBUTE_NORMAL), uvs: pairs(mesh, Mesh::ATTRIBUTE_UV_0), colours }
    }

    fn colour(&self, vertex: usize) -> [f32; 4] {
        self.colours.get(vertex).copied().unwrap_or(WHITE)
    }
}

fn pairs(mesh: &Mesh, attribute: MeshVertexAttribute) -> Vec<[f32; 2]> {
    match mesh.attribute(attribute) {
        Some(VertexAttributeValues::Float32x2(v)) => v.clone(),
        _ => Vec::new(),
    }
}

/// What a picture is made of.
pub struct Model {
    wood: Vertices,
    /// The wood's triangles.
    triangles: Vec<[usize; 3]>,
    /// The leaf cards as the leaf mesh has them (tree.rs `build`): four vertices each, bottom left,
    /// bottom right, top right, top left, all at the card's place.
    leaves: Vertices,
    /// Where each of those vertices lies on its card, from that place.
    corners: Vec<[f32; 2]>,
    /// Game units per unit of the tree's own.
    scale: f32,
}

/// A texture's mip levels, each its width, height and texels: linear colour and alpha.
struct Sheet(Vec<(usize, usize, Vec<[f32; 4]>)>);

impl Sheet {
    fn read(dds: &[u8]) -> Option<Sheet> {
        let image = nvf_assets::texture::dds_image(dds, true, false).ok()?;
        if image.texture_descriptor.format != TextureFormat::Rgba8UnormSrgb {
            return None;
        }
        let (w, h) = (image.width() as usize, image.height() as usize);
        let mut data = image.data.as_deref()?;
        let mut levels = Vec::new();
        for m in 0..image.texture_descriptor.mip_level_count {
            let (w, h) = ((w >> m).max(1), (h >> m).max(1));
            let (level, rest) = data.split_at_checked(4 * w * h)?;
            data = rest;
            let texel = |p: &[u8; 4]| {
                let c = LinearRgba::from(Srgba::from_u8_array(*p));
                [c.red, c.green, c.blue, c.alpha]
            };
            levels.push((w, h, level.as_chunks::<4>().0.iter().map(texel).collect()));
        }
        (!levels.is_empty()).then_some(Sheet(levels))
    }

    /// The colour at `uv` where a pixel covers `texels` of the largest level, filtered as the
    /// graphics card does: linear in and between the levels, repeating.
    fn at(&self, uv: [f32; 2], texels: f32) -> [f32; 4] {
        let lod = texels.max(1.0).log2().min(self.0.len() as f32 - 1.0);
        let (a, t) = (lod.floor() as usize, lod.fract());
        let near = self.level(a, uv);
        if t == 0.0 {
            return near;
        }
        let far = self.level(a + 1, uv);
        std::array::from_fn(|i| near[i] + (far[i] - near[i]) * t)
    }

    fn level(&self, m: usize, uv: [f32; 2]) -> [f32; 4] {
        let (w, h, texels) = &self.0[m];
        let (x, y) = (uv[0] * *w as f32 - 0.5, uv[1] * *h as f32 - 0.5);
        let (fx, fy) = (x - x.floor(), y - y.floor());
        let get = |i: f32, j: f32| texels[(j as i64).rem_euclid(*h as i64) as usize * w + (i as i64).rem_euclid(*w as i64) as usize];
        let (x, y) = (x.floor(), y.floor());
        let (a, b, c, d) = (get(x, y), get(x + 1.0, y), get(x, y + 1.0), get(x + 1.0, y + 1.0));
        std::array::from_fn(|i| (a[i] * (1.0 - fx) + b[i] * fx) * (1.0 - fy) + (c[i] * (1.0 - fx) + d[i] * fx) * fy)
    }
}

/// The part of the tree a picture shows, in tree space: `half` to each side of the trunk's axis,
/// and from `low` to `high`.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Frame {
    half: f32,
    low: f32,
    high: f32,
}

impl Frame {
    fn size(&self) -> f32 {
        (2.0 * self.half).max(self.high - self.low)
    }
}

/// One view at one size: a colour (linear; alpha 0 or 1) and a normal for each texel, from the
/// top left on.
struct View {
    colours: Vec<[f32; 4]>,
    normals: Vec<Vec3>,
}

impl Model {
    /// `wood`: none on a tree of leaves alone. `leaves`: its leaf mesh; the indices are not read.
    pub fn new(wood: Option<&Mesh>, leaves: &Mesh, scale: f32) -> Model {
        let vertices: Vec<usize> = wood.and_then(Mesh::indices).map(|i| i.iter().collect()).unwrap_or_default();
        Model {
            wood: wood.map(Vertices::of).unwrap_or_default(),
            triangles: vertices.as_chunks::<3>().0.to_vec(),
            leaves: Vertices::of(leaves),
            corners: pairs(leaves, Mesh::ATTRIBUTE_UV_1),
            scale,
        }
    }

    /// The leaf cards' first vertices.
    fn cards(&self) -> impl Iterator<Item = usize> + '_ {
        (0..self.leaves.positions.len() / 4).map(|i| 4 * i)
    }

    /// The part that holds the tree as seen near, and with the enlarged leaf cards it has where it is
    /// 16 pixels high.
    fn frame(&self) -> Option<Frame> {
        let bounds = |d: f32| {
            let (mut half, mut low, mut high) = (0.0f32, f32::MAX, f32::MIN);
            for p in &self.wood.positions {
                (half, low, high) = (half.max(p[0].hypot(p[1])), low.min(p[2]), high.max(p[2]));
            }
            for f in self.cards() {
                let p = Vec3::from_array(self.leaves.positions[f]);
                let keep = card_keep(p, d);
                if keep <= 0.0 {
                    continue;
                }
                for c in &self.corners[f..f + 4] {
                    half = half.max(p.truncate().length() + keep * c[0].abs());
                    (low, high) = (low.min(p.z + keep * c[1]), high.max(p.z + keep * c[1]));
                }
            }
            Frame { half, low, high }
        };
        let near = bounds(1.0);
        if !(near.size() > 1e-6 && near.half > 0.0 && near.high > near.low) {
            return None;
        }
        let far = bounds(self.distance(&near, SIDE >> 2));
        Some(Frame { half: near.half.max(far.half), low: near.low.min(far.low), high: near.high.max(far.high) })
    }

    /// How far away the picture is `side` pixels high.
    fn distance(&self, frame: &Frame, side: usize) -> f32 {
        frame.size() * self.scale * PIXELS_AT_ONE / side as f32
    }

    /// The tree from heading `k`, `side` texels wide and high.
    fn view(&self, frame: &Frame, k: usize, side: usize, bark: Option<&Sheet>, leaf: &Sheet) -> View {
        let (sin, cos) = (TAU * k as f32 / HEADINGS as f32).sin_cos();
        // Towards the eye, and to its right.
        let (dir, right) = (Vec3::new(cos, sin, 0.0), Vec3::new(-sin, cos, 0.0));
        let n = side as f32;
        let (sx, sy) = (n / (2.0 * frame.half), n / (frame.high - frame.low));
        let place = |p: Vec3| Vec3::new((p.dot(right) + frame.half) * sx, (frame.high - p.z) * sy, p.dot(dir));
        let mut out = View { colours: vec![[0.0; 4]; side * side], normals: vec![Vec3::ZERO; side * side] };
        let mut depth = vec![f32::MIN; side * side];
        // The outermost texels stay clear: the next view lies beside them.
        let texels = |lo: f32, hi: f32| ((lo - 0.5).ceil().max(1.0) as usize)..=((hi - 0.5).floor().min(n - 2.0).max(0.0) as usize);

        let w = &self.wood;
        let plain = PLAIN_BARK.to_linear().to_f32_array();
        for &i in &self.triangles {
            let p = i.map(|i| place(Vec3::from_array(w.positions[i])));
            let area = (p[1] - p[0]).truncate().perp_dot((p[2] - p[0]).truncate());
            if area.abs() < 1e-9 {
                continue;
            }
            let uv = i.map(|i| Vec2::from_array(w.uvs[i]));
            // Texels of the bark a pixel covers: the root of the two areas' ratio.
            let covers = bark.map_or(1.0, |b| ((uv[1] - uv[0]).perp_dot(uv[2] - uv[0]) / area).abs().sqrt() * ((b.0[0].0 * b.0[0].1) as f32).sqrt());
            let (lo, hi) = (p[0].min(p[1]).min(p[2]), p[0].max(p[1]).max(p[2]));
            for y in texels(lo.y, hi.y) {
                for x in texels(lo.x, hi.x) {
                    let at = Vec2::new(x as f32 + 0.5, y as f32 + 0.5);
                    let b1 = (at - p[0].truncate()).perp_dot((p[2] - p[0]).truncate()) / area;
                    let b2 = (p[1] - p[0]).truncate().perp_dot(at - p[0].truncate()) / area;
                    let b = [1.0 - b1 - b2, b1, b2];
                    if b.iter().any(|b| *b < 0.0) {
                        continue;
                    }
                    let z = b[0] * p[0].z + b[1] * p[1].z + b[2] * p[2].z;
                    let o = y * side + x;
                    if z <= depth[o] {
                        continue;
                    }
                    depth[o] = z;
                    let c = match bark {
                        Some(s) => s.at((uv[0] * b[0] + uv[1] * b[1] + uv[2] * b[2]).to_array(), covers),
                        None => plain,
                    };
                    let tint = |j: usize| (0..3).map(|v| b[v] * w.colour(i[v])[j]).sum::<f32>();
                    out.colours[o] = [c[0] * tint(0), c[1] * tint(1), c[2] * tint(2), 1.0];
                    out.normals[o] = (0..3).map(|v| b[v] * Vec3::from_array(w.normals[i[v]])).sum::<Vec3>().normalize_or(Vec3::Z);
                }
            }
        }

        let l = &self.leaves;
        let (tw, th) = (leaf.0[0].0 as f32, leaf.0[0].1 as f32);
        let d = self.distance(frame, side);
        for f in self.cards() {
            let at = Vec3::from_array(l.positions[f]);
            let keep = card_keep(at, d);
            if keep <= 0.0 {
                continue;
            }
            let p = place(at);
            let ([left, bottom], [end, top]) = (self.corners[f], self.corners[f + 2]);
            let (x0, x1) = (p.x + keep * left * sx, p.x + keep * end * sx);
            let (y0, y1) = (p.y - keep * top * sy, p.y - keep * bottom * sy);
            if !(x1 > x0 && y1 > y0) {
                continue;
            }
            let (bl, br, tl) = (Vec2::from_array(l.uvs[f]), Vec2::from_array(l.uvs[f + 1]), Vec2::from_array(l.uvs[f + 3]));
            let size = Vec2::new(tw, th);
            let covers = (((br - bl) * size).length() / (x1 - x0)).max(((tl - bl) * size).length() / (y1 - y0));
            for y in texels(y0, y1) {
                for x in texels(x0, x1) {
                    let o = y * side + x;
                    if p.z <= depth[o] {
                        continue;
                    }
                    let (s, t) = ((x as f32 + 0.5 - x0) / (x1 - x0), (y1 - y as f32 - 0.5) / (y1 - y0));
                    let c = leaf.at((bl + (br - bl) * s + (tl - bl) * t).to_array(), covers);
                    if c[3] < CUTOFF {
                        continue;
                    }
                    depth[o] = p.z;
                    let tint = l.colour(f);
                    out.colours[o] = [c[0] * tint[0], c[1] * tint[1], c[2] * tint[2], 1.0];
                    out.normals[o] = Vec3::from_array(l.normals[f]).normalize_or(Vec3::Z);
                }
            }
        }
        out.fill(side);
        out
    }

    /// Every view at every size.
    fn picture(&self, bark: Option<&Sheet>, leaf: &Sheet) -> Option<Picture> {
        let frame = self.frame()?;
        let (mut colours, mut normals) = (Vec::new(), Vec::new());
        for m in 0..LEVELS {
            let side = SIDE >> m;
            let row = ACROSS * side;
            let (mut c, mut n) = (vec![0u8; 4 * row * row], vec![0u8; 4 * row * row]);
            for k in 0..HEADINGS {
                let view = self.view(&frame, k, side, bark, leaf);
                // A sparse crown can miss every texel at this heading or size, and nothing but the
                // picture itself says so: its tree would be drawn as nothing.
                if !view.colours.iter().any(|c| c[3] > 0.0) {
                    return None;
                }
                let (x0, y0) = (k % ACROSS * side, k / ACROSS * side);
                for (i, (colour, normal)) in view.colours.iter().zip(&view.normals).enumerate() {
                    let o = 4 * ((y0 + i / side) * row + x0 + i % side);
                    let [r, g, b, a] = *colour;
                    c[o..o + 4].copy_from_slice(&Srgba::from(LinearRgba::new(r, g, b, a)).to_u8_array());
                    let v = (*normal * 0.5 + 0.5) * 255.0;
                    n[o..o + 4].copy_from_slice(&[v.x.round() as u8, v.y.round() as u8, v.z.round() as u8, 255]);
                }
            }
            colours.append(&mut c);
            normals.append(&mut n);
        }
        Some(Picture { frame, colours, normals })
    }
}

impl View {
    /// Clear texels take the colour and normal of the covered ones around them, those farther
    /// off the view's mean: the graphics card mixes neighbouring texels, clear ones too.
    fn fill(&mut self, side: usize) {
        let mean = |v: &View| {
            let covered: Vec<usize> = (0..side * side).filter(|o| v.colours[*o][3] > 0.0).collect();
            let n = covered.len().max(1) as f32;
            let c: [f32; 3] = std::array::from_fn(|i| covered.iter().map(|o| v.colours[*o][i]).sum::<f32>() / n);
            (c, covered.iter().map(|o| v.normals[*o]).sum::<Vec3>().normalize_or(Vec3::Z))
        };
        let (colour, normal) = mean(self);
        let covered: Vec<bool> = self.colours.iter().map(|c| c[3] > 0.0).collect();
        for y in 0..side {
            for x in 0..side {
                let o = y * side + x;
                if covered[o] {
                    continue;
                }
                let (mut c, mut nv, mut n) = ([0.0f32; 3], Vec3::ZERO, 0.0f32);
                for j in y.saturating_sub(1)..=(y + 1).min(side - 1) {
                    for i in x.saturating_sub(1)..=(x + 1).min(side - 1) {
                        let q = j * side + i;
                        if covered[q] {
                            (0..3).for_each(|v| c[v] += self.colours[q][v]);
                            nv += self.normals[q];
                            n += 1.0;
                        }
                    }
                }
                let c = if n > 0.0 { c.map(|v| v / n) } else { colour };
                self.colours[o] = [c[0], c[1], c[2], 0.0];
                self.normals[o] = if n > 0.0 { nv.normalize_or(normal) } else { normal };
            }
        }
    }
}

/// A tree's two textures (all mip levels; sRGB colours, and normals), and what they show.
struct Picture {
    frame: Frame,
    colours: Vec<u8>,
    normals: Vec<u8>,
}

impl Picture {
    fn image(data: Vec<u8>, format: TextureFormat) -> Option<Image> {
        let side = (ACROSS * SIDE) as u32;
        let mut image = nvf_assets::texture::checked_image(side, side, LEVELS as u32, format, data).ok()?;
        image.sampler = ImageSampler::Descriptor(ImageSamplerDescriptor::linear());
        Some(image)
    }
}

/// A card's mesh: [`PIECES`] by [`PIECES`] squares. UV_1 is a corner's place on the card (to the
/// right of the trunk's axis, and up; tree space), UV_0 its place in a view, x plus twice the
/// piece's number (tree.wesl `TREE_FAR`).
fn card_mesh(frame: &Frame) -> Mesh {
    let (mut pos, mut uv, mut place, mut indices) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for piece in 0..PIECES * PIECES {
        let (i, j) = (piece % PIECES, piece / PIECES);
        let first = pos.len() as u32;
        for (di, dj) in [(0, 1), (1, 1), (1, 0), (0, 0)] {
            let (u, v) = ((i + di) as f32 / PIECES as f32, (j + dj) as f32 / PIECES as f32);
            let (x, z) = ((2.0 * u - 1.0) * frame.half, frame.high + v * (frame.low - frame.high));
            pos.push([0.0, x, z]);
            uv.push([u + 2.0 * piece as f32, v]);
            place.push([x, z]);
        }
        indices.extend([0, 1, 2, 0, 2, 3].map(|k| first + k));
    }
    let normals = vec![[0.0, 0.0, 1.0]; pos.len()];
    Mesh::new(bevy::mesh::PrimitiveTopology::TriangleList, bevy::asset::RenderAssetUsages::RENDER_WORLD)
        .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, pos)
        .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, normals)
        .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, uv)
        .with_inserted_attribute(Mesh::ATTRIBUTE_UV_1, place)
        .with_inserted_indices(Indices::U32(indices))
}

/// The card of one kind of tree.
pub struct Card {
    pub mesh: Handle<Mesh>,
    pub material: Handle<LeafMaterial>,
    /// Game units the picture is high, or wide if that is more.
    pub size: f32,
}

/// The pictures being made. Only in a run that uses them (far_plants.rs).
#[derive(Resource, Default)]
pub struct Pictures(Vec<Job>);

struct Job {
    picture: Task<Option<Picture>>,
    card: Arc<OnceLock<Card>>,
    /// The leaves' own material, whose look and wind the card takes.
    leaves: Handle<LeafMaterial>,
    scale: f32,
}

impl Pictures {
    /// Start on the pictures of `model` on a read thread, where its textures `bark` and `leaf` are
    /// read again too: the game's own are on the graphics card only. The card is there once
    /// [`finish_pictures`] has them, or never, if they cannot be made.
    pub fn start(&mut self, model: Model, data: nvf_assets::data::GameData, bark: Option<String>, leaf: String, leaves: Handle<LeafMaterial>) -> Arc<OnceLock<Card>> {
        let scale = model.scale;
        let picture = nvf_assets::read_pool::spawn_measured(async move {
            let started = Instant::now();
            let read = |path: &str| {
                let path = nvf_assets::texture::resolved_path(path, |p| data.vfs.exists(p));
                data.read(&path).and_then(|b| Sheet::read(&b))
            };
            let made = nvf_assets::guard::guarded(|| {
                let leaf = read(&leaf).ok_or("its texture is not decoded")?;
                let bark = bark.as_deref().and_then(read);
                model.picture(bark.as_ref(), &leaf).ok_or_else(|| "it shows nothing".to_string())
            });
            match &made {
                Ok(_) => debug!("far tree card, {leaf}: {HEADINGS} views in {:.1} ms", started.elapsed().as_secs_f64() * 1e3),
                Err(e) => warn!("far tree card, {leaf}: {e}; these trees are always drawn in full"),
            }
            made.ok()
        });
        let card = Arc::new(OnceLock::new());
        self.0.push(Job { picture, card: card.clone(), leaves, scale });
        card
    }
}

/// Make the cards whose pictures are finished.
pub fn finish_pictures(mut pictures: ResMut<Pictures>, mut meshes: ResMut<Assets<Mesh>>, mut images: ResMut<Assets<Image>>, mut materials: ResMut<Assets<LeafMaterial>>) {
    if pictures.0.is_empty() {
        return;
    }
    pictures.0.retain_mut(|job| {
        let Some(picture) = check_ready(&mut job.picture) else { return true };
        let Some((picture, near)) = picture.zip(materials.get(&job.leaves).cloned()) else { return false };
        let size = picture.frame.size() * job.scale;
        let mesh = card_mesh(&picture.frame);
        let Some((colours, normals)) = Picture::image(picture.colours, TextureFormat::Rgba8UnormSrgb).zip(Picture::image(picture.normals, TextureFormat::Rgba8Unorm)) else { return false };
        let material = LeafMaterial {
            base: StandardMaterial { base_color_texture: Some(images.add(colours)), ..near.base },
            extension: LeafCards { far_normals: Some(images.add(normals)), ..near.extension },
        };
        // Set only here, once for each job.
        let _ = job.card.set(Card { mesh: meshes.add(mesh), material: materials.add(material), size });
        false
    });
}

/// Whether a tree is drawn as its card: `pixels` high on the screen, `distance` units away, the
/// camera `up` units above its foot. `now`: it is already, and small changes keep it so.
pub fn wants_card(pixels: f32, distance: f32, up: f32, now: bool) -> bool {
    let gap = if now { LEFT / TAKEN } else { 1.0 };
    pixels <= TAKEN * gap && distance * gap >= NEAREST && up <= STEEP * distance * gap
}

#[cfg(test)]
#[path = "tree_far_tests.rs"]
mod tests;
