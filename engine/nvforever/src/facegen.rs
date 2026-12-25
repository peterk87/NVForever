//! FaceGen in the game (workstream 5 part C, docs/spec-notes/actors.md §4): an NPC's
//! FGGS/FGGA coefficients plus its race's morph every part that has an `.egm` (beside its
//! model: head, eyes, mouth, beards, hats, …; or one per shape: the hair models), and its
//! FGTS coefficients plus its race's add the `.egt` colour offset to the face and skin
//! textures. The combination rules are [hypothesis] (fnv_actor::facegen,
//! docs/spec-notes/actors.md §4.2, §4.3).
//!
//! The tint is added in the material's shader (nvf-assets `nif_material.rs`, "FaceGen
//! tint"): per NPC only the `.egt` offset image is made (the face's 256 × 256, the body's
//! and hands' 32 × 32) and given to its face and skin materials; the shader adds it to
//! the diffuse texture as `fnv_actor::facegen::add_offset` adds it to the texture's bytes.
//! Making a tinted copy of each texture per NPC on the CPU was most of the hitch when NPCs
//! came into view [observed: CPU profile of the towns tour, 2026-10-22,
//! docs/design/streaming-hitches.md]; an offset image takes well under a millisecond.
//! Offset images are reused by what they are made of while anything draws them.

use bevy::mesh::VertexAttributeValues;
use bevy::prelude::*;
use bevy::render::render_resource::TextureFormat;
use fnv_actor::facegen::{Egm, Egt};
use fnv_actor::records::FaceGen;
use nvf_assets::actor::{ActorCtx, PreparedPart};
use nvf_assets::{GameData, NifMaterial};
use bevy::platform::collections::HashMap;
use std::sync::Arc;

/// What an offset image is made of: the `.egt` (archive path) and the texture
/// coefficients' bits.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct OffsetKey {
    pub egt: String,
    fgts: Vec<u64>,
}

impl OffsetKey {
    pub fn new(egt: String, fgts: &[f64]) -> OffsetKey {
        OffsetKey { egt, fgts: fgts.iter().map(|v| v.to_bits()).collect() }
    }

    pub fn fgts(&self) -> Vec<f64> {
        self.fgts.iter().map(|&b| f64::from_bits(b)).collect()
    }
}

/// Seconds an offset image made ahead (`readahead.rs`) is kept for its NPC: as long as
/// a part read ahead waits for its actor (`nvf_assets::actor`'s `FETCHED_KEEP_SECS`)
/// [engineering choice].
const AHEAD_KEEP_SECS: f64 = 30.0;

/// Make the offset image of `egt` for the texture coefficients `fgts`: on a worker
/// thread for the read-ahead ([`FaceGenCache::offer_offset`]), or when an NPC is drawn.
pub fn make_offset(egt: &Egt, fgts: &[f64]) -> Result<Image, String> {
    offset_image(egt.columns, egt.rows, &offset_planes(egt, fgts))
}

/// Parsed FaceGen files and the offset images made from them; `None` remembers that a
/// file is absent or unreadable.
#[derive(Default)]
pub struct FaceGenCache {
    egm: HashMap<String, Option<Arc<Egm>>>,
    egt: HashMap<String, Option<Arc<Egt>>>,
    /// Offset images made, while something holds them.
    made: HashMap<OffsetKey, AssetId<Image>>,
    /// Offset images made ahead on a worker thread (`readahead.rs`), held until their
    /// NPC is drawn or for [`AHEAD_KEEP_SECS`] (seconds of game time when made); and
    /// those that could not be made (a broken `.egt`: made again when drawn, which says
    /// why).
    ahead: HashMap<OffsetKey, (Handle<Image>, f64)>,
    ahead_failed: bevy::platform::collections::HashSet<OffsetKey>,
    /// Offset images made ahead on a worker thread, and of them those an NPC was drawn with.
    pub offsets_ahead: usize,
    pub offsets_ahead_used: usize,
    pub morphed_shapes: usize,
    /// Face offset images made for a drawn NPC (on the main thread, or ahead and taken).
    pub faces_tinted: usize,
    /// Body and hand skin offset images made for a drawn NPC (the race's body and hand
    /// `.egt`), likewise.
    pub skins_tinted: usize,
    /// Materials given an offset image.
    pub shapes_tinted: usize,
    /// Time spent making offset images (on the main thread).
    pub offset_time: std::time::Duration,
    /// Time spent reading and parsing `.egt` files (on the main thread).
    pub egt_time: std::time::Duration,
    /// EGMs whose vertex count does not cover the shape they sit beside.
    pub mismatched: usize,
    /// Copies of materials made the game's own for good (#2981, [`Self::role_legacy`]), by
    /// source, while both exist (weak: the ids only).
    legacy_copies: HashMap<AssetId<NifMaterial>, AssetId<NifMaterial>>,
    /// Copies of head materials drawn from both sides in the shadow maps
    /// ([`Self::shadow_closed`]), likewise.
    shadow_copies: HashMap<AssetId<NifMaterial>, AssetId<NifMaterial>>,
}

/// `meshes\a\b.nif` → `meshes\a\b.<ext>`.
pub fn sibling(model: &str, ext: &str) -> String {
    match model.rsplit_once('.') {
        Some((stem, _)) => format!("{stem}.{ext}"),
        None => format!("{model}.{ext}"),
    }
}

/// The FaceGen file of one shape of a model: `meshes\a\hairbun.nif`, shape `NoHat` →
/// `meshes\a\hairbunnohat.<ext>` [observed: the hair models, actors.md §4.3].
pub fn shape_sibling(model: &str, shape: &str, ext: &str) -> String {
    let stem = model.rsplit_once('.').map_or(model, |(stem, _)| stem);
    format!("{stem}{}.{ext}", shape.to_ascii_lowercase())
}

/// A FaceGen file read and parsed, for [`FaceGenCache::offer`].
pub enum FaceGenFile {
    Egm(Option<Arc<Egm>>),
    Egt(Option<Arc<Egt>>),
}

/// Read and parse the `.egm` at `path`; `None` when it is absent or unreadable.
fn read_egm(data: &GameData, path: &str) -> Option<Arc<Egm>> {
    read_parsed(data, path, |b| Egm::parse(b).map_err(|e| e.to_string()))
}

/// Read and parse the `.egt` at `path`; `None` when it is absent or unreadable.
fn read_egt(data: &GameData, path: &str) -> Option<Arc<Egt>> {
    read_parsed(data, path, |b| Egt::parse(b).map_err(|e| e.to_string()))
}

/// The file at `path` parsed by `parse`, under a guard: a broken file (an error or a
/// panic) is logged and counts as absent. The caches keep the result per path, so each
/// is logged once.
fn read_parsed<T>(data: &GameData, path: &str, parse: impl FnOnce(&[u8]) -> Result<T, String>) -> Option<Arc<T>> {
    let b = data.vfs.exists(path).then(|| data.read(path)).flatten()?;
    match nvf_assets::guard::guarded(|| parse(&b)) {
        Ok(v) => Some(Arc::new(v)),
        Err(e) => {
            warn!("facegen file {path} not used: {e}");
            None
        }
    }
}

/// Read and parse the FaceGen file at `path` (an `.egm` or `.egt`), on a worker thread
/// (`readahead.rs`).
pub fn read_file(data: &GameData, path: &str) -> FaceGenFile {
    if path.ends_with(".egt") {
        FaceGenFile::Egt(read_egt(data, path))
    } else {
        FaceGenFile::Egm(read_egm(data, path))
    }
}

impl FaceGenCache {
    pub(crate) fn egm(&mut self, data: &GameData, path: &str) -> Option<Arc<Egm>> {
        self.egm.entry(path.to_string()).or_insert_with(|| read_egm(data, path)).clone()
    }

    /// Whether the FaceGen file at `path` has been read (or found absent).
    pub fn has(&self, path: &str) -> bool {
        self.egm.contains_key(path) || self.egt.contains_key(path)
    }

    /// `morph` tries shape-specific files only after the whole model's EGM is known
    /// absent [design: `morph`]. Read-ahead discovers those names from prepared parts.
    pub fn needs_shape_egms(&self, model: &str) -> bool {
        matches!(self.egm.get(&sibling(model, "egm")), Some(None))
    }

    /// A FaceGen file read ahead on a worker thread ([`read_file`]); kept unless it has
    /// been read here meanwhile.
    pub fn offer(&mut self, path: String, file: FaceGenFile) {
        match file {
            FaceGenFile::Egm(f) => {
                self.egm.entry(path).or_insert(f);
            }
            FaceGenFile::Egt(f) => {
                self.egt.entry(path).or_insert(f);
            }
        }
    }

    /// Per shape of `part` (model `model`), a mesh morphed by `fg`'s FGGS and FGGA
    /// (`Appearance::shape_facegen`) where an `.egm` covers the shape's vertices. With an
    /// `.egm` beside the model: a one-shape part, or a shape with exactly the EGM's
    /// vertex count. Without one: a shape with an `.egm` of its own ([`shape_sibling`])
    /// of exactly its vertex count.
    pub fn morph(&mut self, ctx: &mut ActorCtx, part: &PreparedPart, model: &str, fg: &FaceGen) -> Vec<Option<Handle<Mesh>>> {
        let mut out = vec![None; part.shapes.len()];
        let whole = self.egm(&ctx.models.data, &sibling(model, "egm"));
        for (i, s) in part.shapes.iter().enumerate() {
            let n = s.cpu.count_vertices();
            let (egm, fits) = match (&whole, s.name.as_deref()) {
                (Some(egm), _) => (egm.clone(), n <= egm.vertices && (part.shapes.len() == 1 || n == egm.vertices)),
                (None, Some(name)) => match self.egm(&ctx.models.data, &shape_sibling(model, name, "egm")) {
                    Some(egm) => (egm.clone(), n == egm.vertices),
                    None => continue,
                },
                (None, None) => continue,
            };
            if !fits {
                self.mismatched += 1;
                continue;
            }
            let mut mesh = (*s.cpu).clone();
            let Some(VertexAttributeValues::Float32x3(p)) = mesh.attribute_mut(Mesh::ATTRIBUTE_POSITION) else { continue };
            egm.apply(p, &fg.fggs, &fg.fgga);
            out[i] = Some(ctx.models.meshes.add(mesh));
            self.morphed_shapes += 1;
        }
        out
    }

    fn egt(&mut self, data: &GameData, path: &str) -> Option<Arc<Egt>> {
        let time = &mut self.egt_time;
        self.egt
            .entry(path.to_string())
            .or_insert_with(|| {
                let start = std::time::Instant::now();
                let egt = read_egt(data, path);
                *time += start.elapsed();
                egt
            })
            .clone()
    }

    /// The face offset of an NPC: the `.egt` beside `model` for the texture coefficients
    /// `fgts` (`Appearance::skin_fgts`), added to the head's texture in the shader. Put on
    /// a material with [`Self::tinted`].
    pub fn face_offset(&mut self, ctx: &mut ActorCtx, model: &str, fgts: &[f64]) -> Option<Handle<Image>> {
        self.offset(ctx, false, sibling(model, "egt"), fgts)
    }

    /// An NPC's body skin offset: the race's "Upper Body Texture" `.egt` (`egt`, archive
    /// path) for the texture coefficients `fgts`, combined as for the face [hypothesis,
    /// actors.md §4.1]; the hands' likewise.
    pub fn skin_offset(&mut self, ctx: &mut ActorCtx, egt: &str, fgts: &[f64]) -> Option<Handle<Image>> {
        self.offset(ctx, true, egt.to_string(), fgts)
    }

    /// The offset image of `egt` for `fgts`: the one made already, else a new one.
    /// `None`: the `.egt` is missing or unreadable.
    fn offset(&mut self, ctx: &mut ActorCtx, skin: bool, egt: String, fgts: &[f64]) -> Option<Handle<Image>> {
        let key = OffsetKey::new(egt, fgts);
        // Made ahead: the NPC's material holds it from here on.
        if let Some((image, _)) = self.ahead.remove(&key) {
            self.offsets_ahead_used += 1;
            *(if skin { &mut self.skins_tinted } else { &mut self.faces_tinted }) += 1;
            return Some(image);
        }
        if let Some(image) = self.made.get(&key).and_then(|id| ctx.models.images.get_strong_handle(*id)) {
            return Some(image);
        }
        let file = self.egt(&ctx.models.data, &key.egt)?;
        let start = std::time::Instant::now();
        let image = make_offset(&file, fgts);
        self.offset_time += start.elapsed();
        let image = match image {
            Ok(i) => i,
            Err(e) => {
                warn!("facegen offset of {} not used: {e}", key.egt);
                return None;
            }
        };
        let images = &mut ctx.models.images;
        let image = images.add(image);
        self.made.retain(|_, id| images.contains(*id));
        self.made.insert(key, image.id());
        *(if skin { &mut self.skins_tinted } else { &mut self.faces_tinted }) += 1;
        Some(image)
    }

    /// `material` made the game's own for good (#2981, `nvf_assets::authored::make_legacy`):
    /// for a shape whose role (race skin, a head's face, the hair model) is known only once
    /// its part is worn, and which takes no authored set, whether or not a tint follows. A
    /// material without a legacy look (it could never take a set) is returned as it is; the
    /// copy is shared by every actor wearing the same source.
    pub fn role_legacy(&mut self, materials: &mut Assets<NifMaterial>, material: &Handle<NifMaterial>) -> Handle<NifMaterial> {
        if !materials.get(material).is_some_and(|m| m.extension.legacy.is_some()) {
            return material.clone();
        }
        if let Some(h) = self.legacy_copies.get(&material.id()).and_then(|&id| materials.get_strong_handle(id)) {
            return h;
        }
        let Some(mut m) = materials.get(material).cloned() else { return material.clone() };
        nvf_assets::authored::make_legacy(&mut m);
        let h = materials.add(m);
        self.legacy_copies.retain(|source, copy| materials.contains(*source) && materials.contains(*copy));
        self.legacy_copies.insert(material.id(), h.id());
        h
    }

    /// `material` drawn from both sides in the shadow maps (`NifSurface::shadow_both_sides`):
    /// one copy per material, so the faces that take no tint still share it.
    pub fn shadow_closed(&mut self, materials: &mut Assets<NifMaterial>, material: &Handle<NifMaterial>) -> Handle<NifMaterial> {
        if materials.get(material).is_none_or(|m| m.extension.shadow_both_sides) {
            return material.clone();
        }
        if let Some(h) = self.shadow_copies.get(&material.id()).and_then(|&id| materials.get_strong_handle(id)) {
            return h;
        }
        let Some(mut m) = materials.get(material).cloned() else { return material.clone() };
        m.extension.shadow_both_sides = true;
        let h = materials.add(m);
        self.shadow_copies.retain(|source, copy| materials.contains(*source) && materials.contains(*copy));
        self.shadow_copies.insert(material.id(), h.id());
        h
    }

    /// The parsed `.egt` at `path` when it has been read (`None` also when it is absent).
    pub fn egt_read(&self, path: &str) -> Option<Arc<Egt>> {
        self.egt.get(path).cloned().flatten()
    }

    /// Whether drawing an NPC needs no offset image of `key` made on the main thread: made
    /// already (ahead or for another NPC), its `.egt` known absent, or failed ahead.
    pub fn offset_ready(&self, images: &Assets<Image>, key: &OffsetKey) -> bool {
        self.ahead.contains_key(key)
            || self.ahead_failed.contains(key)
            || matches!(self.egt.get(&key.egt), Some(None))
            || self.made.get(key).is_some_and(|id| images.contains(*id))
    }

    /// An offset image made ahead on a worker thread ([`make_offset`]), at game time
    /// `now`: held for its NPC ([`AHEAD_KEEP_SECS`]).
    pub fn offer_offset(&mut self, images: &mut Assets<Image>, key: OffsetKey, image: Result<Image, String>, now: f64) {
        if self.offset_ready(images, &key) {
            return;
        }
        match image {
            Ok(image) => {
                let image = images.add(image);
                self.made.retain(|_, id| images.contains(*id));
                self.made.insert(key.clone(), image.id());
                self.ahead.insert(key, (image, now));
                self.offsets_ahead += 1;
            }
            Err(_) => {
                self.ahead_failed.insert(key);
            }
        }
    }

    /// Let go of the offset images made ahead that no NPC took within [`AHEAD_KEEP_SECS`]
    /// of game time `now` (an NPC that left view before it was drawn).
    pub fn expire_ahead(&mut self, now: f64) {
        self.ahead.retain(|_, (_, made)| now - *made < AHEAD_KEEP_SECS);
    }

    /// A copy of `material` whose shader adds the FaceGen offset `offset` to its texture. A
    /// FaceGen tint target is skin, which takes no authored set (#2981): a part's shape
    /// found to be one only here (by the race's skin texture) goes back to the game's look.
    pub fn tinted(&mut self, materials: &mut Assets<NifMaterial>, material: &Handle<NifMaterial>, offset: &Handle<Image>) -> Option<Handle<NifMaterial>> {
        let mut m = materials.get(material)?.clone();
        nvf_assets::authored::make_legacy(&mut m);
        m.extension.facegen_offset = Some(offset.clone());
        self.shapes_tinted += 1;
        Some(materials.add(m))
    }
}

/// `Egt::offset` for the symmetric coefficients `fgts`, one plane per colour: the same
/// sums, in an order the compiler can vectorise (a 256 × 256 face file has 50 modes).
fn offset_planes(egt: &Egt, fgts: &[f64]) -> [Vec<f32>; 3] {
    let n = egt.rows * egt.columns;
    let mut planes = [vec![0.0f32; n], vec![0.0f32; n], vec![0.0f32; n]];
    let weights: Vec<(usize, f32)> = egt
        .modes
        .iter()
        .enumerate()
        .take(egt.symmetric)
        .map(|(m, (scale, _))| (m, fgts.get(m).copied().unwrap_or(0.0) as f32 * scale))
        .filter(|(_, w)| *w != 0.0)
        .collect();
    let plane_of = |c: usize, plane: &mut Vec<f32>| {
        // Keep an output value in a register for four modes, in the same order
        // as Egt::offset. A 256 x 256 plane is 256 KiB and usually has 50 modes.
        let n = plane.len();
        for group in weights.chunks(4) {
            if let &[(m0, w0), (m1, w1), (m2, w2), (m3, w3)] = group {
                if let (Some(p0), Some(p1), Some(p2), Some(p3)) = (
                    egt.modes[m0].1[c].get(..n),
                    egt.modes[m1].1[c].get(..n),
                    egt.modes[m2].1[c].get(..n),
                    egt.modes[m3].1[c].get(..n),
                ) {
                    for i in 0..n {
                        let mut sum = plane[i];
                        sum += w0 * f32::from(p0[i]);
                        sum += w1 * f32::from(p1[i]);
                        sum += w2 * f32::from(p2[i]);
                        sum += w3 * f32::from(p3[i]);
                        plane[i] = sum;
                    }
                    continue;
                }
            }
            // Leftover modes, or a short channel in a hand-built Egt.
            for &(m, w) in group {
                for (o, &v) in plane.iter_mut().zip(&egt.modes[m].1[c]) {
                    *o += w * f32::from(v);
                }
            }
        }
    };
    // The three colour planes on three threads: ~50 modes x 3 planes x 256x256 multiply-adds
    // took ~8 ms on the main thread for each NPC drawn without its offset made ahead (round 10:
    // scripted spawns and battles).
    if n >= 16 * 1024 {
        let [p0, p1, p2] = &mut planes;
        std::thread::scope(|s| {
            s.spawn(|| plane_of(1, p1));
            s.spawn(|| plane_of(2, p2));
            plane_of(0, p0);
        });
    } else {
        for (c, plane) in planes.iter_mut().enumerate() {
            plane_of(c, plane);
        }
    }
    planes
}

/// Convert a colour plane in small contiguous slices so the half crate can
/// use its vector conversion. Keep the three converted blocks in L1 before
/// interleaving. The alpha channel of an offset image is always zero.
fn offset_bytes(n: usize, planes: &[Vec<f32>; 3]) -> Vec<u8> {
    use half::{f16, slice::HalfFloatSliceExt};

    const BLOCK: usize = 256;
    // As in the zipped scalar loop, stop at the shortest plane. The image
    // constructor below still rejects an incomplete texture.
    let len = n.min(planes[0].len()).min(planes[1].len()).min(planes[2].len());
    let mut data = vec![0u8; len * 8];
    let mut temp = [[f16::ZERO; BLOCK]; 3];
    for (i, dst) in data.chunks_mut(8 * BLOCK).enumerate() {
        let count = dst.len() / 8;
        for (channel, src) in temp.iter_mut().zip(planes) {
            channel[..count].convert_from_f32_slice(&src[i * BLOCK..][..count]);
        }
        let [r, g, b] = &temp;
        for (j, px) in dst.as_chunks_mut::<8>().0.iter_mut().enumerate() {
            let rgb = u64::from(r[j].to_bits()) | (u64::from(g[j].to_bits()) << 16) | (u64::from(b[j].to_bits()) << 32);
            px.copy_from_slice(&rgb.to_le_bytes());
        }
    }
    data
}

/// The texture holding a FaceGen offset (`rows` × `columns` colour offsets per plane, the
/// file's first row first) for the shader, which reads it unfiltered: 16-bit floats,
/// which keep an offset of the observed −60…+20 units (actors.md §4) to 1/32 of a unit.
/// `Err`: sizes the GPU would refuse (a broken file).
fn offset_image(columns: usize, rows: usize, planes: &[Vec<f32>; 3]) -> Result<Image, String> {
    let data = offset_bytes(rows * columns, planes);
    let side = |v: usize| u32::try_from(v).unwrap_or(u32::MAX);
    nvf_assets::texture::checked_image(side(columns), side(rows), 1, TextureFormat::Rgba16Float, data)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #2981: a shape found to be skin, the face or the hair model is made the game's own for
    /// good, whether it wore a set or only kept a legacy look; one copy per source; a material
    /// that could never take a set is left as it is.
    #[test]
    fn role_legacy_drops_the_set_and_the_legacy_look_for_good() {
        use nvf_assets::authored::{is_authored, LegacyLook, AUTHORED_MARK};
        let mut images = Assets::<Image>::default();
        let mut materials = Assets::<NifMaterial>::default();
        let look = LegacyLook { normal: None, specular: None, roughness: 0.7, reflectance: 0.3, metallic: 0.0, tangents: false, specular_tint: Color::WHITE, parallax: Default::default(), scripted_tint: None };
        let mut authored = nvf_assets::nif_material(StandardMaterial::default());
        let orm = images.add(Image::default());
        authored.base.metallic_roughness_texture = Some(orm.clone());
        authored.base.occlusion_texture = Some(orm);
        authored.base.perceptual_roughness = 1.0;
        authored.extension.emissive_rule.w = AUTHORED_MARK;
        authored.extension.legacy = Some(look.clone());
        let mut eligible = nvf_assets::nif_material(StandardMaterial::default());
        eligible.extension.legacy = Some(look);
        let never = nvf_assets::nif_material(StandardMaterial::default());
        let (authored, eligible, never) = (materials.add(authored), materials.add(eligible), materials.add(never));
        let mut cache = FaceGenCache::default();
        let a = cache.role_legacy(&mut materials, &authored);
        let m = materials.get(&a).unwrap();
        assert!(a != authored && !is_authored(m) && m.base.metallic_roughness_texture.is_none() && m.extension.legacy.is_none());
        assert_eq!(m.base.perceptual_roughness, 0.7, "the legacy values are back");
        assert_eq!(cache.role_legacy(&mut materials, &authored), a, "one copy per source");
        let e = cache.role_legacy(&mut materials, &eligible);
        assert!(e != eligible && materials.get(&e).unwrap().extension.legacy.is_none(), "no later swap can give it a set");
        assert_eq!(cache.role_legacy(&mut materials, &never), never);
    }

    #[test]
    fn absent_whole_egm_discovers_shape_files_and_missing_files_finish_readiness() {
        let mut cache = FaceGenCache::default();
        assert!(!cache.needs_shape_egms("hair.nif"));
        cache.offer("hair.egm".into(), FaceGenFile::Egm(None));
        assert!(cache.has("hair.egm"));
        assert!(cache.needs_shape_egms("hair.nif"));
        let shape = shape_sibling("hair.nif", "NoHat", "egm");
        assert!(!cache.has(&shape));
        cache.offer(shape.clone(), FaceGenFile::Egm(None));
        assert!(cache.has(&shape));
        cache.offer("head.egt".into(), FaceGenFile::Egt(None));
        assert!(cache.has("head.egt"));
    }

    #[test]
    fn an_offset_made_ahead_is_held_for_its_npc_and_let_go_after_the_wait() {
        let mut cache = FaceGenCache::default();
        let mut images = Assets::<Image>::default();
        let key = OffsetKey::new("head.egt".into(), &[0.5, -1.0]);
        assert_eq!(key.fgts(), vec![0.5, -1.0]);
        assert!(!cache.offset_ready(&images, &key));
        let egt = Egt { rows: 2, columns: 2, symmetric: 1, asymmetric: 0, basis_version: 0, modes: vec![(1.0, [vec![1, 2, 3, 4], vec![0; 4], vec![-1; 4]])] };
        cache.offer_offset(&mut images, key.clone(), make_offset(&egt, &key.fgts()), 10.0);
        assert!(cache.offset_ready(&images, &key));
        assert_eq!((cache.offsets_ahead, cache.faces_tinted, cache.skins_tinted), (1, 0, 0), "textured counts the images drawn, not made ahead");
        // Offered again (a second read-ahead of the same NPC): not made twice.
        cache.offer_offset(&mut images, key.clone(), make_offset(&egt, &key.fgts()), 11.0);
        assert_eq!(cache.offsets_ahead, 1);
        cache.expire_ahead(10.0 + AHEAD_KEEP_SECS - 1.0);
        assert!(cache.ahead.contains_key(&key), "kept while its NPC may still come");
        cache.expire_ahead(10.0 + AHEAD_KEEP_SECS);
        assert!(!cache.ahead.contains_key(&key), "let go once its NPC did not come");
        // A broken file: nothing to wait for (drawing it makes it again and says why).
        let broken = OffsetKey::new("broken.egt".into(), &[1.0]);
        cache.offer_offset(&mut images, broken.clone(), Err("bad".into()), 12.0);
        assert!(cache.offset_ready(&images, &broken));
        // A missing `.egt`: no offset to make.
        let absent = OffsetKey::new("absent.egt".into(), &[1.0]);
        cache.offer("absent.egt".into(), FaceGenFile::Egt(None));
        assert!(cache.offset_ready(&images, &absent));
    }

    #[test]
    fn siblings() {
        assert_eq!(sibling(r"meshes\characters\head\headhuman.nif", "egm"), r"meshes\characters\head\headhuman.egm");
        assert_eq!(sibling("x", "egt"), "x.egt");
        assert_eq!(shape_sibling(r"meshes\characters\hair\hairbun.nif", "NoHat", "egm"), r"meshes\characters\hair\hairbunnohat.egm");
        assert_eq!(shape_sibling("x", "Hat", "egm"), "xhat.egm");
    }

    /// CPU mirror of the shader's `facegen_offset_at` (nif_material.wesl).
    fn offset_at(offset: &[[f32; 3]], rows: usize, columns: usize, u: f32, v: f32) -> [f32; 3] {
        let (u, v) = (u.rem_euclid(1.0), v.rem_euclid(1.0));
        let x = (u * columns as f32 - 0.5).clamp(0.0, (columns - 1) as f32);
        let y = ((1.0 - v) * rows as f32 - 0.5).clamp(0.0, (rows - 1) as f32);
        let (x0, y0) = (x.floor() as usize, y.floor() as usize);
        let (x1, y1) = ((x0 + 1).min(columns - 1), (y0 + 1).min(rows - 1));
        let (fx, fy) = (x - x0 as f32, y - y0 as f32);
        let at = |xx: usize, yy: usize| offset[yy * columns + xx];
        std::array::from_fn(|k| {
            let top = at(x0, y0)[k] + (at(x1, y0)[k] - at(x0, y0)[k]) * fx;
            let bottom = at(x0, y1)[k] + (at(x1, y1)[k] - at(x0, y1)[k]) * fx;
            top + (bottom - top) * fy
        })
    }

    fn srgb_to_linear(c: f32) -> f32 {
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    }

    fn linear_to_srgb(c: f32) -> f32 {
        if c <= 0.0031308 {
            c * 12.92
        } else {
            1.055 * c.powf(1.0 / 2.4) - 0.055
        }
    }

    /// CPU mirror of the shader's `facegen_tint`: a texel as sampled (linear) plus an
    /// offset in stored units, held to 0..255, linear again.
    fn tint_texel(texel: f32, offset: f32) -> f32 {
        let stored = linear_to_srgb(texel.clamp(0.0, 1.0)) * 255.0;
        srgb_to_linear((stored + offset).clamp(0.0, 255.0) / 255.0)
    }

    /// The shader's add, read at each texel's centre, gives what `add_offset` stores in
    /// that texel, to its rounding: same flip, same upsampling, same hold to 0..255.
    #[test]
    fn shader_add_matches_the_cpu_add() {
        let (w, h, rows, columns) = (64usize, 48usize, 8usize, 6usize);
        let px: Vec<u8> = (0..w * h * 4).map(|i| ((i * 37 + i / 7) % 256) as u8).collect();
        // Up to about ±90 units, rows and columns different, so a flip or a transpose shows.
        let offset: Vec<[f32; 3]> = (0..rows * columns)
            .map(|i| {
                let (r, c) = ((i / columns) as f32, (i % columns) as f32);
                [r * 12.0 - 40.0, c * 15.0 - 30.0, (r - c) * 9.0]
            })
            .collect();
        let mut cpu = px.clone();
        fnv_actor::facegen::add_offset(&mut cpu, w, h, &offset, rows, columns);
        let mut worst = 0.0f32;
        for y in 0..h {
            for x in 0..w {
                let (u, v) = ((x as f32 + 0.5) / w as f32, (y as f32 + 0.5) / h as f32);
                let o = offset_at(&offset, rows, columns, u, v);
                for k in 0..3 {
                    let texel = srgb_to_linear(f32::from(px[(y * w + x) * 4 + k]) / 255.0);
                    let shader = linear_to_srgb(tint_texel(texel, o[k])) * 255.0;
                    worst = worst.max((shader - f32::from(cpu[(y * w + x) * 4 + k])).abs());
                }
            }
        }
        assert!(worst <= 0.5 + 1e-3, "worst difference {worst} units");
    }

    /// The planes hold `Egt::offset`'s sums.
    #[test]
    fn planes_match_egt_offset() {
        let n = 12;
        let image = |seed: i32| -> [Vec<i8>; 3] { std::array::from_fn(|k| (0..n).map(|i| ((i * 7 + seed * 13 + k as i32 * 29) % 255 - 127) as i8).collect()) };
        let egt = Egt { rows: 3, columns: 4, symmetric: 3, asymmetric: 0, basis_version: 0, modes: vec![(0.5, image(1)), (0.25, image(2)), (1.5, image(3))] };
        let fgts = [1.0, -2.0, 0.75];
        let planes = offset_planes(&egt, &fgts);
        for (i, o) in egt.offset(&fgts, &[]).iter().enumerate() {
            for k in 0..3 {
                assert!((planes[k][i] - o[k]).abs() < 1e-4);
            }
        }
    }

    #[test]
    fn offset_planes_keep_the_sum_order_across_groups_and_a_tail() {
        for (rows, columns) in [(13, 7), (128, 128)] {
            let n = rows * columns;
            let modes = (0..13)
                .map(|m| {
                    let image = std::array::from_fn(|c| {
                        let len = if m == 5 && c == 1 { n - 3 } else { n };
                        (0..len).map(|i| ((i * 7 + m * 13 + c * 17) % 256) as i8).collect()
                    });
                    (0.17 * (m as f32 + 1.0), image)
                })
                .collect();
            let egt = Egt { rows, columns, symmetric: 12, asymmetric: 1, basis_version: 0, modes };
            let fgts = [0.1, -3.2, 0.0, -0.076, 1.2, 7.6, -1.9, 0.009, 0.75, 0.03, 0.0, -2.3];
            for used in [0, 3, 5, 7, 12] {
                let planes = offset_planes(&egt, &fgts[..used]);
                for (i, texel) in egt.offset(&fgts[..used], &[]).iter().enumerate() {
                    for k in 0..3 {
                        assert_eq!(planes[k][i].to_bits(), texel[k].to_bits());
                    }
                }
            }
        }
    }

    #[test]
    fn an_offset_block_and_a_partial_block_match_scalar_half_bytes() {
        let values = [-0.0, 0.0, -63.5, 1.0004883, 0.00003, 1e-9, 65504.0, f32::INFINITY, f32::NEG_INFINITY];
        for n in [0usize, 1, 7, 255, 256, 257, 511, 512, 513] {
            let mut planes: [Vec<f32>; 3] = std::array::from_fn(|c| (0..n).map(|j| values[(j + c * 3) % values.len()]).collect());
            for _ in 0..2 {
                let mut expected = Vec::new();
                for ((&r, &g), &b) in planes[0].iter().zip(&planes[1]).zip(&planes[2]).take(n) {
                    for v in [r, g, b, 0.0] {
                        expected.extend_from_slice(&half::f16::from_f32(v).to_le_bytes());
                    }
                }
                assert_eq!(offset_bytes(n, &planes), expected);
                planes[1].pop();
            }
        }
    }

    #[test]
    fn offset_texture_layout() {
        use bevy::render::render_resource::Extent3d;
        let img = offset_image(2, 3, &[vec![1.0; 6], vec![-2.0; 6], vec![0.5; 6]]).unwrap();
        assert_eq!(img.texture_descriptor.size, Extent3d { width: 2, height: 3, depth_or_array_layers: 1 });
        let data = img.data.as_ref().unwrap();
        assert_eq!(data.len(), 2 * 3 * 8);
        assert_eq!(half::f16::from_le_bytes([data[2], data[3]]).to_f32(), -2.0);
    }

    /// A broken file's sizes give no texture rather than one the GPU refuses.
    #[test]
    fn offset_texture_of_no_size_is_refused() {
        assert!(offset_image(0, 3, &[vec![], vec![], vec![]]).is_err());
        assert!(offset_image(2, 3, &[vec![1.0; 2], vec![1.0; 2], vec![1.0; 2]]).is_err());
    }
}
