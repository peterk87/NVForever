//! Far trees as one card each. A shrub at the edge of the full detail is some 30 pixels high
//! and was still hundreds of leaf cards and a few hundred triangles of wood, in the depth and
//! in the main pass; it is one square here, with a picture of the tree itself.
//!
//! **The picture** is worked out from the tree's own geometry on a read thread when the tree is
//! first built: [`HEADINGS`] views around the trunk, level with the ground, side by side in one
//! sheet, with a second sheet for the normals so the sun lights the card as it does the tree.
//! Each level of the sheet is drawn at its own size and not shrunk from the one above: a texel
//! takes what a pixel would where the tree is that small on the screen, with the thinned and
//! grown leaf cards tree.wesl draws there (`card_keep`), so the crown is as dense.
//!
//! **The card** (tree.wesl `TREE_FAR`) stands on the tree's own axis, turned to the eye. It is cut
//! into [`PIECES`] by [`PIECES`] pieces, and each passes from one heading's view to the next at
//! an angle of its own, so a tree never changes as a whole. It rocks in the wind as the tree does.
//!
//! **When:** the picture is at most [`TAKEN`] pixels on the screen (so a scope keeps the
//! geometry), the tree is at least [`NEAREST`] units away and casts no shadow (shadow_rate.rs
//! `far_trees_cast_no_shadow`: the shadow pass needs the geometry), and it is not seen from far
//! above. The leaves' entity takes the card's mesh and material, the wood's is hidden.
//!
//! `NVF_TREE_CARDS=0`: always the geometry. Off too with Physical lighting on, whose leaves take
//! light from behind. `NVF_LESS_CPU_STATS=1`: a line every few seconds (`far tree cards: …`).

use crate::tree::{card_hash, LeafCards, LeafMaterial, LeafOrder, THIN_MIN, THIN_NEAR};
use bevy::image::{ImageSampler, ImageSamplerDescriptor};
use bevy::light::NotShadowCaster;
use bevy::prelude::*;
use bevy::render::render_resource::TextureFormat;
use bevy::tasks::{futures::check_ready, Task};
use std::f32::consts::TAU;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

/// Views around the trunk (tree.wesl `FAR_HEADINGS`).
pub const HEADINGS: usize = 16;
/// Views in a row of the sheet, and rows (tree.wesl `FAR_ACROSS`).
const ACROSS: usize = 4;
/// Texels a view is wide and high in the largest level.
const SIDE: usize = 64;
/// 64, 32, 16 and 8 texels.
const LEVELS: usize = 4;
/// The card's pieces along each side.
const PIECES: usize = 4;
/// Pixels the picture is high (or wide) when the card is taken, and when it is left.
const TAKEN: f32 = 44.0;
const LEFT: f32 = 50.0;
/// Units from the eye inside which a tree always keeps its geometry.
const NEAREST: f32 = 5120.0;
/// The eye's height over the tree as a share of the distance, above which it keeps its
/// geometry: the pictures are taken level with the ground.
const STEEP: f32 = 0.45;
/// Frames a new card's sheets and pipeline have to reach the graphics card before it is used.
const SETTLE: u32 = 60;
/// Pixels a unit covers at a distance of one unit, 1440 lines and the game's 75 degrees: how
/// far away a level's trees stand, which decides how many leaf cards they have there.
const PIXELS_AT_ONE: f32 = 1273.0;
/// The leaf material's cutoff.
const CUTOFF: f32 = 0.5;

pub fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("NVF_TREE_CARDS").map_or(true, |v| v.trim() != "0")) && !nvf_assets::authored::physical_pbr()
}

/// A tree's wood in tree space.
#[derive(Default, Clone)]
pub struct Wood {
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub uvs: Vec<[f32; 2]>,
    /// Empty: white.
    pub colours: Vec<[f32; 4]>,
    pub indices: Vec<u32>,
}

/// A tree's leaf cards as its mesh has them (tree.rs `build`): four vertices each, bottom left,
/// bottom right, top right, top left.
#[derive(Default, Clone)]
pub struct Leaves {
    pub places: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub uvs: Vec<[f32; 2]>,
    pub corners: Vec<[f32; 2]>,
    pub colours: Vec<[f32; 4]>,
}

/// What a picture is made of.
pub struct Model {
    pub wood: Wood,
    /// The colour of wood without a texture (linear).
    pub plain: [f32; 3],
    pub leaves: Leaves,
    /// Game units per unit of the tree's own.
    pub scale: f32,
}

/// A texture's levels, decoded: linear colour and alpha.
pub struct Sheet(Vec<(usize, usize, Vec<[f32; 4]>)>);

impl Sheet {
    pub fn read(dds: &[u8]) -> Option<Sheet> {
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

    /// One colour all over.
    #[cfg(test)]
    fn plain(c: [f32; 4]) -> Sheet {
        Sheet(vec![(1, 1, vec![c])])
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
pub struct Frame {
    pub half: f32,
    pub low: f32,
    pub high: f32,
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

/// tree.wesl `card_keep` at `d` game units: how much larger a leaf card is drawn, 0 when dropped.
fn card_keep(place: Vec3, d: f32) -> f32 {
    let f = (THIN_NEAR / d.max(1.0)).clamp(THIN_MIN, 1.0);
    if f >= 1.0 {
        return 1.0;
    }
    ((f - card_hash(place)) / (0.2 * f)).clamp(0.0, 1.0) / f.sqrt()
}

impl Model {
    /// The leaf cards' first vertices.
    fn cards(&self) -> impl Iterator<Item = usize> + '_ {
        (0..self.leaves.places.len() / 4).map(|i| 4 * i)
    }

    /// Everything the views show: the cards as grown where the tree is 16 pixels high.
    fn frame(&self) -> Option<Frame> {
        let bounds = |d: f32| {
            let (mut half, mut low, mut high) = (0.0f32, f32::MAX, f32::MIN);
            for p in &self.wood.positions {
                (half, low, high) = (half.max(p[0].hypot(p[1])), low.min(p[2]), high.max(p[2]));
            }
            for f in self.cards() {
                let p = Vec3::from_array(self.leaves.places[f]);
                let keep = card_keep(p, d);
                if keep <= 0.0 {
                    continue;
                }
                for c in &self.leaves.corners[f..f + 4] {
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
        let white = [1.0; 4];
        for t in w.indices.as_chunks::<3>().0 {
            let i = t.map(|i| i as usize);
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
                        None => [self.plain[0], self.plain[1], self.plain[2], 1.0],
                    };
                    let tint = |j: usize| (0..3).map(|v| b[v] * w.colours.get(i[v]).unwrap_or(&white)[j]).sum::<f32>();
                    out.colours[o] = [c[0] * tint(0), c[1] * tint(1), c[2] * tint(2), 1.0];
                    out.normals[o] = (0..3).map(|v| b[v] * Vec3::from_array(w.normals[i[v]])).sum::<Vec3>().normalize_or(Vec3::Z);
                }
            }
        }

        let l = &self.leaves;
        let (tw, th) = (leaf.0[0].0 as f32, leaf.0[0].1 as f32);
        let d = self.distance(frame, side);
        for f in self.cards() {
            let at = Vec3::from_array(l.places[f]);
            let keep = card_keep(at, d);
            if keep <= 0.0 {
                continue;
            }
            let p = place(at);
            let ([left, bottom], [end, top]) = (l.corners[f], l.corners[f + 2]);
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
                    let tint = l.colours[f];
                    out.colours[o] = [c[0] * tint[0], c[1] * tint[1], c[2] * tint[2], 1.0];
                    out.normals[o] = Vec3::from_array(l.normals[f]).normalize_or(Vec3::Z);
                }
            }
        }
        out.fill(side);
        out
    }

    /// Every view at every size.
    pub fn picture(&self, bark: Option<&Sheet>, leaf: &Sheet) -> Option<Picture> {
        let frame = self.frame()?;
        let (mut colours, mut normals) = (Vec::new(), Vec::new());
        for m in 0..LEVELS {
            let side = SIDE >> m;
            let row = ACROSS * side;
            let (mut c, mut n) = (vec![0u8; 4 * row * row], vec![0u8; 4 * row * row]);
            for k in 0..HEADINGS {
                let view = self.view(&frame, k, side, bark, leaf);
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

/// A tree's two sheets (all levels, sRGB colours and normals) and what they show.
pub struct Picture {
    pub frame: Frame,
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

/// The card's mesh: [`PIECES`] by [`PIECES`] squares. UV_1 is a corner's place on the card (to the
/// right of the trunk's axis, and up; tree space), UV_0 its place in a view, x plus twice the
/// piece's number (tree.wesl `TREE_FAR`).
fn card(frame: &Frame) -> Mesh {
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
        .with_inserted_indices(bevy::mesh::Indices::U32(indices))
}

/// A tree species' card, once its picture is made.
#[derive(Clone)]
pub struct Card {
    pub mesh: Handle<Mesh>,
    pub material: Handle<LeafMaterial>,
    /// Game units the picture is high, or wide if that is more.
    size: f32,
    /// The frame from which it may be drawn ([`SETTLE`]).
    from: u32,
}

enum State {
    Working(Task<Option<Picture>>),
    Ready(Card),
    /// No picture could be made: the geometry stays.
    Never,
}

/// A species' card or the work on it.
pub struct Species {
    state: Mutex<State>,
    /// The leaves' own material, whose look and wind the card takes.
    near: Handle<LeafMaterial>,
    scale: f32,
}

impl Species {
    /// Start on the picture of `model` on a read thread. The textures are read there too.
    pub fn start(model: Model, data: nvf_assets::data::GameData, bark: Option<String>, leaf: String, near: Handle<LeafMaterial>) -> Arc<Species> {
        let scale = model.scale;
        let task = nvf_assets::read_pool::spawn_measured(async move {
            let t0 = Instant::now();
            let read = |path: &str| {
                let path = nvf_assets::texture::resolved_path(path, |p| data.vfs.exists(p));
                data.read(&path).and_then(|b| Sheet::read(&b))
            };
            // A broken file or a panic leaves the geometry.
            let made = nvf_assets::guard::guarded(|| {
                let sheet = read(&leaf).ok_or_else(|| format!("{leaf}: not decoded"))?;
                let wood = bark.as_deref().and_then(read);
                model.picture(wood.as_ref(), &sheet).ok_or_else(|| "nothing to show".to_string())
            });
            match made {
                Ok(p) => {
                    debug!("far tree card: {leaf}: {HEADINGS} views in {:.1} ms", t0.elapsed().as_secs_f64() * 1e3);
                    Some(p)
                }
                Err(e) => {
                    warn!("far tree card: {e}");
                    None
                }
            }
        });
        Arc::new(Species { state: Mutex::new(State::Working(task)), near, scale })
    }

    /// The card, if it is made.
    pub fn card(&self) -> Option<Card> {
        match &*self.state.lock().unwrap_or_else(|e| e.into_inner()) {
            State::Ready(c) => Some(c.clone()),
            _ => None,
        }
    }

    /// Take a finished picture into the assets. Whether there is nothing left to wait for.
    fn finish(&self, frame: u32, meshes: &mut Assets<Mesh>, images: &mut Assets<Image>, materials: &mut Assets<LeafMaterial>) -> bool {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let State::Working(task) = &mut *state else { return true };
        let Some(picture) = check_ready(task) else { return false };
        *state = State::Never;
        let Some(p) = picture else { return true };
        let (Some(near), Some(colours), Some(normals)) =
            (materials.get(&self.near).cloned(), Picture::image(p.colours, TextureFormat::Rgba8UnormSrgb), Picture::image(p.normals, TextureFormat::Rgba8Unorm))
        else {
            return true;
        };
        let material = materials.add(LeafMaterial {
            base: StandardMaterial { base_color_texture: Some(images.add(colours)), ..near.base },
            extension: LeafCards { wind: near.extension.wind, far_normals: Some(images.add(normals)) },
        });
        *state = State::Ready(Card { mesh: meshes.add(card(&p.frame)), material, size: p.frame.size() * self.scale, from: frame.wrapping_add(SETTLE) });
        true
    }
}

/// On a tree's leaves: its species' card, its wood, and whether the card is drawn now.
#[derive(Component)]
pub struct FarTree {
    pub species: Arc<Species>,
    pub wood: Option<Entity>,
    pub is_far: bool,
}

/// The species whose pictures are being made.
#[derive(Resource, Default)]
pub struct Working(pub Vec<Arc<Species>>);

/// Whether a tree takes the card: `pixels` high on the screen, `distance` units away, the eye
/// `up` units above it.
fn wants_card(pixels: f32, distance: f32, up: f32, now: bool) -> bool {
    let gap = if now { LEFT / TAKEN } else { 1.0 };
    pixels <= TAKEN * gap && distance * gap >= NEAREST && up <= STEEP * distance * gap
}

type Leaf = (&'static GlobalTransform, &'static mut FarTree, &'static mut LeafOrder, &'static mut Mesh3d, &'static mut MeshMaterial3d<LeafMaterial>, Has<NotShadowCaster>);

/// Finished pictures become cards, and every few frames each tree takes or leaves its own.
#[allow(clippy::too_many_arguments)]
pub fn take_cards(
    camera: Query<(&GlobalTransform, &Camera), With<nvf_play::PlayerCamera>>,
    frame: Res<bevy::diagnostic::FrameCount>,
    mut working: ResMut<Working>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut images: ResMut<Assets<Image>>,
    mut materials: ResMut<Assets<LeafMaterial>>,
    mut trees: Query<Leaf>,
    mut wood: Query<&mut Visibility>,
    mut told: Local<Option<Instant>>,
) {
    if !working.0.is_empty() {
        working.0.retain(|s| !s.finish(frame.0, &mut meshes, &mut images, &mut materials));
    }
    if !frame.0.is_multiple_of(8) || !on() {
        return;
    }
    let Ok((eye, camera)) = camera.single() else { return };
    let Some(size) = camera.physical_viewport_size() else { return };
    let eye = eye.translation();
    let pixels_at_one = 0.5 * size.y as f32 * camera.clip_from_view().y_axis.y.abs();
    let (mut all, mut far) = (0, 0);
    for (place, mut tree, mut order, mut mesh, mut material, no_shadow) in &mut trees {
        all += 1;
        far += usize::from(tree.is_far);
        let Some(card) = tree.species.card() else { continue };
        let at = place.translation();
        let d = at.distance(eye).max(1.0);
        let settled = tree.is_far || frame.0.wrapping_sub(card.from) < u32::MAX / 2;
        let wants = settled && no_shadow && wants_card(card.size * pixels_at_one / d, d, eye.y - at.y, tree.is_far);
        if wants == tree.is_far {
            continue;
        }
        tree.is_far = wants;
        order.card = wants;
        if wants {
            mesh.0 = card.mesh.clone();
            material.0 = card.material.clone();
        } else {
            mesh.0 = order.meshes.pick(order.tier, order.current).clone();
            material.0 = tree.species.near.clone();
        }
        if let Some(mut v) = tree.wood.and_then(|w| wood.get_mut(w).ok()) {
            *v = if wants { Visibility::Hidden } else { Visibility::Inherited };
        }
    }
    static STATS: OnceLock<bool> = OnceLock::new();
    if *STATS.get_or_init(|| std::env::var("NVF_LESS_CPU_STATS").is_ok_and(|v| v.trim() == "1")) && told.is_none_or(|t| t.elapsed().as_secs_f32() >= 5.0) {
        *told = Some(Instant::now());
        info!("far tree cards: {far} of {all} trees drawn as one card, {} pictures being made", working.0.len());
    }
}

#[cfg(test)]
#[path = "tree_far_tests.rs"]
mod tests;
