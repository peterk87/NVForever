//! A placed reference and the base object it places.

use crate::fields::{global, num, vec3, winner, Fields};
use fnv_esm::{LoadOrder, Schema};

/// Record header flags of references [documented: xEdit wbDefinitionsFNV.pas REFR].
pub mod ref_flags {
    pub const DELETED: u32 = 0x20;
    pub const PERSISTENT: u32 = 0x400;
    pub const INITIALLY_DISABLED: u32 = 0x800;
    pub const VISIBLE_WHEN_DISTANT: u32 = 0x8000;
}

/// Record header flags of base objects (STAT, SCOL and the other placeable types).
pub mod base_flags {
    /// "Visible When Distant": the base's references go into generated object LOD when a
    /// LOD model (`<model>_lod.nif`, the same folder) exists [documented: GECK wiki
    /// "Static", Flags; "World LOD", LOD Object Generation; form flag bit 15 = 32768:
    /// GECK wiki "SetFlagsLow"].
    pub const VISIBLE_WHEN_DISTANT: u32 = 0x8000;
}

/// Whether any definition of the record `fid` in the load order (the winning one or one
/// it overrides) carries the header flag `flag`. Reads only the record headers: no
/// subrecord is decoded, so it is cheap on a worker thread.
pub fn any_version_flag(lo: &LoadOrder, fid: u32, flag: u32) -> bool {
    lo.index.get(&fid).is_some_and(|defs| defs.iter().any(|d| lo.records[d.plugin as usize][d.ordinal as usize].header.flags & flag != 0))
}

/// Whether a reference is "visible when distant" in any plugin's version of it or of its
/// base: the reference's own flag ([`ref_flags::VISIBLE_WHEN_DISTANT`]) or the base's
/// ([`base_flags::VISIBLE_WHEN_DISTANT`]), in the winning record or in any record it
/// overrides. Object LOD blocks are generated for one load order by tools that may read
/// either flag from any plugin (a LOD plugin flags bases another plugin's version leaves
/// plain), so a renderer asking "may a block hold this reference" asks this
/// [design, #3014: the conservative answer, never "no" when some version says yes].
pub fn visible_when_distant(lo: &LoadOrder, reference: u32, base: Option<u32>) -> bool {
    any_version_flag(lo, reference, ref_flags::VISIBLE_WHEN_DISTANT) || base.is_some_and(|b| any_version_flag(lo, b, base_flags::VISIBLE_WHEN_DISTANT))
}

/// [`visible_when_distant`] for a placement, also counting its own (winning) header flag,
/// which a placement built by hand carries without a load order.
pub fn placement_visible_when_distant(lo: &LoadOrder, p: &Placement) -> bool {
    p.flags & ref_flags::VISIBLE_WHEN_DISTANT != 0 || visible_when_distant(lo, p.form_id, p.base)
}

/// XSRF bit 1, "Imposter" [documented: xEdit wbDefinitionsFNV.pas REFR]. The other bits
/// of the stored value vary from reference to reference (0x0A080002, 0x30002, ...) with no
/// pattern [observed: the 301 references with XSRF in FalloutNV.esm].
const IMPOSTER: u32 = 0x2;

#[derive(Debug, Clone, PartialEq)]
pub struct Placement {
    pub form_id: u32,
    pub sig: [u8; 4],
    pub flags: u32,
    pub base: Option<u32>,
    pub position: [f32; 3],
    /// Euler angles in radians, as stored (convention: [`crate::transform`]).
    pub rotation: [f32; 3],
    pub scale: f32,
    /// XESP: the reference whose enabled state this one follows, and whether it is the
    /// opposite of the parent's.
    pub enable_parent: Option<(u32, bool)>,
    /// ONAM "Open by Default" (doors) [documented: xEdit wbDefinitionsFNV.pas REFR].
    pub open_by_default: bool,
    /// XTEL present: a door that leads elsewhere (a teleport door) rather than one that
    /// opens in place [documented: xEdit wbDefinitionsFNV.pas REFR "Teleport Destination"].
    pub teleport: bool,
    /// XEMI "Emittance": a region (REGN) or light (LIGH) whose colour drives the
    /// reference's externally emitted light [documented: xEdit wbDefinitionsFNV.pas REFR;
    /// see crate::lighting::emittance].
    pub emittance: Option<u32>,
    /// XSRF "Special Rendering Flags" bit 1, Imposter: drawn while the player is in a
    /// region whose imposter list names it, at any distance, rather than with its cell
    /// [documented: xEdit wbDefinitionsFNV.pas REFR; GECK wiki "Reference"]; see
    /// [`crate::imposter`].
    pub imposter: bool,
    /// XPRM present: the reference is a primitive (a box, sphere or plane drawn only in
    /// the editor) rather than an object, a trigger volume when its base is an activator
    /// (docs/spec-notes/level-design.md §4.1). Such a reference shows nothing and offers
    /// nothing in game, whatever model its base names ([`Self::draws_base_model`]).
    pub primitive: bool,
}

impl Placement {
    pub fn deleted(&self) -> bool {
        self.flags & ref_flags::DELETED != 0
    }
    pub fn initially_disabled(&self) -> bool {
        self.flags & ref_flags::INITIALLY_DISABLED != 0
    }
    /// Whether the base object's model is drawn, collides and can be aimed at for this
    /// reference: not for a primitive. A trigger made by copying an activator keeps the
    /// copied model: 68 references with XPRM in the base game and DLC have a base with a
    /// model, all activators, 66 naming `WaterTowerPipes01.NIF` and 2 a vault control panel
    /// [observed: survey of the six ESMs], and primitives show only with marker viewing on [documented: GECK wiki
    /// Creating Primitives; ToggleAllPrimitives] (level-design.md §4.1).
    pub fn draws_base_model(&self) -> bool {
        !self.primitive
    }
}

/// Recognize the exact schema, including every member name and order.
/// A different type, renamed member, optional field or extension stays
/// with the full decoder. Additional subrecords always use that decoder.
fn plain_layout(schema: &Schema) -> bool {
    use fnv_esm::schema::{Prim, TypeDef};
    let ty = |sig| schema.lookup(b"REFR", sig).map(|d| schema.resolve(&d.ty));
    if !matches!(ty(b"NAME"), Some(TypeDef::Prim(Prim::FormId)))
        || !matches!(ty(b"XSCL"), Some(TypeDef::Prim(Prim::F32)))
    {
        return false;
    }
    let Some(TypeDef::Struct(pose)) = ty(b"DATA") else { return false };
    pose.len() == 2 && pose.iter().zip(["position", "rotation_radians"]).all(|(part, name)| {
        let TypeDef::Struct(xyz) = schema.resolve(&part.ty) else { return false };
        !part.optional && part.name == name && xyz.len() == 3
            && xyz.iter().zip(["x", "y", "z"]).all(|(axis, name)| {
                !axis.optional && axis.name == name && matches!(schema.resolve(&axis.ty), TypeDef::Prim(Prim::F32))
            })
    })
}

/// Resolve the schema once for a batch of REFRs. Unrecognized layouts,
/// duplicate common fields and nonfinite poses retain the full decoder.
pub struct PlacementDecoder<'a> {
    schema: &'a Schema,
    typed: bool,
}

/// The common subrecords, plus all other fields in their original order.
pub struct PlacementData<'a> {
    pub base: u32,
    pub position: [f32; 3],
    pub rotation: [f32; 3],
    pub scale: Option<f32>,
    pub other: Fields<'a>,
}

impl<'a> PlacementDecoder<'a> {
    pub fn new(schema: &'a Schema) -> Self {
        Self { schema, typed: plain_layout(schema) }
    }

    pub fn read(&self, lo: &LoadOrder, pi: usize, r: &fnv_esm::Record) -> Option<PlacementData<'a>> {
        if !self.typed || &r.header.sig != b"REFR" {
            return None;
        }
        let data = r.payload().ok()?;
        let (mut base, mut pose, mut scale) = (None, None, None);
        let mut extra = false;
        let mut valid = true;
        // Always check the complete subrecord envelope, including the tail.
        fnv_esm::raw::visit_subrecords(&data, |sig, bytes| match sig {
            b"NAME" if bytes.len() == 4 && base.is_none() => {
                base = Some(u32::from_le_bytes(bytes.try_into().unwrap()));
            }
            b"DATA" if bytes.len() == 24 && pose.is_none() => {
                let words = bytes.as_chunks::<4>().0;
                let values: [f32; 6] = std::array::from_fn(|i| f32::from_le_bytes(words[i]));
                valid &= values.iter().all(|x| x.is_finite());
                pose = Some(values);
            }
            b"XSCL" if bytes.len() == 4 && scale.is_none() => {
                let s = f32::from_le_bytes(bytes.try_into().unwrap());
                valid &= s.is_finite();
                scale = Some(s);
            }
            b"NAME" | b"DATA" | b"XSCL" => valid = false,
            _ => extra = true,
        }).ok()?;
        if !valid {
            return None;
        }
        let base = global(lo, pi, base?)?;
        let [x, y, z, rx, ry, rz] = pose?;
        // Most placements have no other fields. For the rest, keep all
        // metadata and reuse the same payload even on compressed records.
        let mut subs = Vec::new();
        if extra {
            subs = fnv_esm::raw::parse_subrecords(&data).ok()?;
            subs.retain(|s| !matches!(&s.sig, b"NAME" | b"DATA" | b"XSCL"));
        }
        let other = Fields::from_subrecords(r, pi, self.schema, subs);
        Some(PlacementData { base, position: [x, y, z], rotation: [rx, ry, rz], scale, other })
    }
}

/// The winning definition of a placed reference.
pub fn placement(lo: &LoadOrder, schema: &Schema, fid: u32) -> Option<Placement> {
    let (pi, r) = winner(lo, fid)?;
    let (f, base, position, rotation, scale) = if let Some(p) = PlacementDecoder::new(schema).read(lo, pi, r) {
        (p.other, Some(p.base), p.position, p.rotation, p.scale.unwrap_or(1.0))
    } else {
        let f = Fields::new(r, pi, schema).ok()?;
        let base = f.formid(b"NAME", lo);
        let (position, rotation) = match f.get(b"DATA") {
            Some(d) => (
                d.get("position").and_then(vec3).unwrap_or_default(),
                d.get("rotation_radians").and_then(vec3).unwrap_or_default(),
            ),
            None => ([0.0; 3], [0.0; 3]),
        };
        let scale = f.get(b"XSCL").and_then(|v| v.as_f64()).map_or(1.0, |v| v as f32);
        (f, base, position, rotation, scale)
    };
    let enable_parent = f.get(b"XESP").and_then(|v| {
        let parent = global(lo, pi, crate::fields::formid_of(v.get("reference")?)?)?;
        let opposite = v.get("flags").and_then(|f| num(f, "value")).is_some_and(|b| b as u32 & 1 != 0);
        Some((parent, opposite))
    });
    let open_by_default = f.get(b"ONAM").is_some();
    let teleport = f.raw(b"XTEL").is_some();
    let emittance = f.formid(b"XEMI", lo).filter(|&e| e != 0);
    let imposter = f.get(b"XSRF").and_then(|v| num(&v, "value")).is_some_and(|b| b as u32 & IMPOSTER != 0);
    let primitive = f.raw(b"XPRM").is_some();
    Some(Placement {
        form_id: fid,
        sig: r.header.sig,
        flags: r.header.flags,
        base,
        position,
        rotation,
        scale,
        enable_parent,
        open_by_default,
        teleport,
        emittance,
        imposter,
        primitive,
    })
}

/// The winning definition of a placed reference, with any matching [`crate::bos::BosTable`]
/// base-object swap applied to [`Placement::base`]. When `bos` is empty this behaves
/// identically to [`placement`].
pub fn placement_with_bos(lo: &LoadOrder, schema: &Schema, bos: &crate::bos::BosTable, fid: u32) -> Option<Placement> {
    let mut p = placement(lo, schema, fid)?;
    if !bos.is_empty() {
        if let Some(base) = p.base {
            p.base = Some(bos.resolve(fid, base));
        }
    }
    Some(p)
}

#[derive(Debug, Clone, PartialEq)]
pub struct BaseObject {
    pub form_id: u32,
    pub sig: [u8; 4],
    pub edid: Option<String>,
    /// MODL as stored: relative to `meshes\`.
    pub model: Option<String>,
    /// The item's own world model as stored, when its record names one: ARMO MOD2, WEAP
    /// MOD4 ([`world_model_sub`]).
    pub world_model: Option<String>,
    /// Alternate textures of the model [`Self::world_model_path`] names: MODS for MODL,
    /// MO2S for ARMO MOD2, MO4S for WEAP MOD4 (`crate::alt_textures`).
    pub world_alt_textures: Vec<crate::alt_textures::AltTexture>,
    /// Armour that is only ever worn: an ARMO with no world model (MOD2) and the BMDT
    /// general flag Non-Playable ([`worn_only`]). It has no look of its own lying in the
    /// world: [`Self::world_model_path`] gives none.
    pub worn_only: bool,
    /// The winning record's header flags ([`base_flags`]).
    pub flags: u32,
    /// OBND "Object Bounds", in the model's space (min, max) [documented: xEdit
    /// wbDefinitionsCommon.pas wbObjectBounds; schemas/fnv common.json].
    pub bounds: Option<([f32; 3], [f32; 3])>,
}

/// Whether an ARMO is only ever worn: no world model (MOD2) and flagged Non-Playable
/// (BMDT general flags bit 6 [documented: xEdit `wbDefinitionsFNV.pas` ARMO BMDT]). Its
/// MODL is the biped model, skinned to the wearer's bones and authored at body height,
/// so drawn on its own at a placed reference it hangs in the air: the Fort's two
/// NVSlaveBackpack references (0x0013732C, 0x0013732D) sit 565 and 913 units above the
/// ground, with nothing under them, and showed as two packs floating in the sky (#2439).
/// The player can never hold a Non-Playable item, so it never needs a look on the ground
/// [design, #2439; whether the original draws such a reference at all is observer check
/// 142]. Playable armour without MOD2 still lies in the world as its MODL.
pub fn worn_only(sig: &[u8; 4], has_world_model: bool, general_flags: Option<u64>) -> bool {
    const NON_PLAYABLE: u64 = 1 << 6;
    sig == b"ARMO" && !has_world_model && general_flags.is_some_and(|f| f & NON_PLAYABLE != 0)
}

/// The subrecord naming the model an item shows lying in the world, for the record types
/// whose MODL is something else (docs/spec-notes/simulation.md §3 "Item models"):
/// - ARMO: MODL is the worn (biped) model, MOD2 the "Male world model" [documented: xEdit
///   `wbDefinitionsFNV.pas` ARMO], usually a `...GO.NIF` ground object; armour on the
///   ground shows MOD2 [observed in game, male player].
/// - WEAP: MODL is the model in the hand, MOD4 the "World Model" (MOD2 is the "Shell
///   Casing Model", MOD3 the "Scope Model") [documented: xEdit `wbDefinitionsFNV.pas`
///   WEAP]; where MOD4 differs from MODL it is a `...GO.NIF` or `...WorldObject.NIF`, and
///   eight fist weapons have it and no MODL [observed in the records]. That the game
///   draws it for a weapon on the ground is not captured [hypothesis].
///
/// Every other item type has MODL only [observed].
pub fn world_model_sub(sig: &[u8; 4]) -> Option<&'static [u8; 4]> {
    match sig {
        b"ARMO" => Some(b"MOD2"),
        b"WEAP" => Some(b"MOD4"),
        _ => None,
    }
}

/// Archive path of a model stored relative to `meshes\`, lower case: `meshes\...`, except
/// SpeedTree models (`.spt`, used by TREE), which live under `trees\` [observed: all ten
/// `.spt` files in the archives are in `trees\`, and TREE MODL values name them without a
/// folder].
pub fn archive_path(stored: &str) -> Option<String> {
    let m = stored.trim();
    if m.is_empty() {
        return None;
    }
    // TREE models are stored with a leading separator, e.g. "\WastelandShrub01.spt"
    // [observed]; the file is trees\wastelandshrub01.spt.
    let m = m.replace('/', "\\").to_ascii_lowercase();
    let m = m.trim_start_matches('\\');
    let root = if m.ends_with(".spt") { "trees\\" } else { "meshes\\" };
    Some(if m.starts_with(root) { m.to_string() } else { format!("{root}{m}") })
}

impl BaseObject {
    /// Archive path of MODL ([`archive_path`]).
    pub fn model_path(&self) -> Option<String> {
        archive_path(self.model.as_deref()?)
    }

    /// Archive path of the model the object shows (and collides with) in the world,
    /// placed or dropped: an item's world model when its record names one
    /// ([`world_model_sub`]), else MODL; none for armour that is only ever worn
    /// ([`worn_only`]).
    pub fn world_model_path(&self) -> Option<String> {
        if self.worn_only {
            return None;
        }
        self.world_model.as_deref().and_then(archive_path).or_else(|| self.model_path())
    }

    pub fn is_speedtree(&self) -> bool {
        self.model_path().is_some_and(|m| m.ends_with(".spt"))
    }

    /// The winning record is flagged "visible when distant" ([`base_flags`]); for the
    /// question over every plugin's version, [`visible_when_distant`].
    pub fn visible_when_distant(&self) -> bool {
        self.flags & base_flags::VISIBLE_WHEN_DISTANT != 0
    }

    /// Half the diagonal of the object bounds (OBND), unscaled: the radius of a sphere
    /// round their centre holding them; `None` without bounds or with empty ones.
    pub fn bound_radius(&self) -> Option<f32> {
        let (lo, hi) = self.bounds?;
        let d = [hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2]];
        let r = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt() * 0.5;
        (r > 0.0).then_some(r)
    }
}

/// OBND as (min, max) corners from a record's fields.
fn object_bounds(f: &Fields) -> Option<([f32; 3], [f32; 3])> {
    let corner = |v: &serde_json::Value, k: &str| -> Option<[f32; 3]> {
        let c = v.get(k)?;
        Some([num(c, "x")? as f32, num(c, "y")? as f32, num(c, "z")? as f32])
    };
    f.get(b"OBND").and_then(|b| Some((corner(&b, "min")?, corner(&b, "max")?)))
}

/// [engine choice] [`base_object`] kept for the run per load order, schema and base:
/// records do not change while a load order lives, and decoding one (inflating it, the
/// schema's fields) for every placed reference a streamed cell brings cost the main
/// thread 5-20 us a reference. Only for load orders that live for the run (`'static`),
/// so an address is never reused by another.
pub fn base_object_cached(lo: &'static LoadOrder<'static>, schema: &'static Schema, fid: u32) -> Option<BaseObject> {
    use std::collections::HashMap;
    use std::sync::{OnceLock, RwLock};
    type Key = (usize, usize, u32);
    static CACHE: OnceLock<RwLock<HashMap<Key, Option<BaseObject>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    let key = (lo as *const LoadOrder<'static> as usize, schema as *const Schema as usize, fid);
    if let Some(b) = cache.read().unwrap_or_else(std::sync::PoisonError::into_inner).get(&key) {
        return b.clone();
    }
    let b = base_object(lo, schema, fid);
    cache.write().unwrap_or_else(std::sync::PoisonError::into_inner).insert(key, b.clone());
    b
}

pub fn base_object(lo: &LoadOrder, schema: &Schema, fid: u32) -> Option<BaseObject> {
    let (pi, r) = winner(lo, fid)?;
    let f = Fields::new(r, pi, schema).ok()?;
    let world_sub = world_model_sub(&r.header.sig).filter(|s| f.string(s).as_deref().and_then(archive_path).is_some());
    let world_model = world_sub.and_then(|s| f.string(s));
    let world_alt_textures = crate::alt_textures::alt_textures(lo, schema, &f, world_sub.unwrap_or(b"MODL"));
    let general_flags = f.get(b"BMDT").and_then(|b| b.get("general_flags").and_then(|g| crate::fields::num(g, "value"))).map(|v| v as u64);
    let worn_only = worn_only(&r.header.sig, world_model.is_some(), general_flags);
    let bounds = object_bounds(&f);
    Some(BaseObject { form_id: fid, sig: r.header.sig, edid: f.string(b"EDID"), model: f.string(b"MODL"), world_model, world_alt_textures, worn_only, flags: r.header.flags, bounds })
}

/// A TREE's billboard: its size (TREE BNAM width, height) and texture,
/// `textures\trees\billboards\<model file name>.dds` [observed: one billboard per `.spt`
/// with the same stem].
pub fn tree_billboard(lo: &LoadOrder, schema: &Schema, fid: u32) -> Option<([f32; 2], String)> {
    let (pi, r) = winner(lo, fid)?;
    let f = Fields::new(r, pi, schema).ok()?;
    let b = f.get(b"BNAM")?;
    let size = [num(&b, "width")? as f32, num(&b, "height")? as f32];
    let model = f.string(b"MODL").as_deref().and_then(archive_path)?;
    let stem = model.rsplit('\\').next()?.strip_suffix(".spt")?;
    Some((size, format!("textures\\trees\\billboards\\{stem}.dds")))
}

/// What the renderer needs from a TREE record besides its `.spt` model
/// (docs/spec-notes/speedtree.md §6).
#[derive(Debug, Clone, PartialEq)]
pub struct TreeRecord {
    /// `.spt` archive path ([`BaseObject::model_path`]).
    pub model: String,
    /// Combined leaf texture, `textures\trees\leaves\<ICON>` lower case [observed].
    pub leaf_texture: Option<String>,
    /// Size of the finished tree: the larger of its width and height, taken from the
    /// billboard size (BNAM; the billboard is a square side view fitted to the tree
    /// [observed: the opaque part of WastelandShrub01's billboard spans 0.89 of its
    /// width and 0.62 of its height, WhiteOak01's 0.61 and 0.99]), else OBND max z.
    pub size: Option<f32>,
    /// CNAM leaf and branch dimming [documented: xEdit field names; meaning
    /// speedtree.md §6, hypothesis].
    pub leaf_dimming: Option<f32>,
    pub branch_dimming: Option<f32>,
    /// CNAM rock and rustle speeds [documented: xEdit field names; use: tree.rs, by eye].
    pub rock_speed: Option<f32>,
    pub rustle_speed: Option<f32>,
}

pub fn tree_record(lo: &LoadOrder, schema: &Schema, fid: u32) -> Option<TreeRecord> {
    let (pi, r) = winner(lo, fid)?;
    let f = Fields::new(r, pi, schema).ok()?;
    let model = f.string(b"MODL").as_deref().and_then(archive_path)?;
    let leaf_texture = f.string(b"ICON").map(|i| i.trim().replace('/', "\\").to_ascii_lowercase()).filter(|i| !i.is_empty());
    let leaf_texture = leaf_texture.map(|i| format!("textures\\trees\\leaves\\{}", i.trim_start_matches('\\')));
    let obnd = f.get(b"OBND").and_then(|b| num(b.get("max")?, "z")).map(|z| z as f32).filter(|&z| z > 0.0);
    let bnam = f.get(b"BNAM").and_then(|b| Some(num(&b, "width")?.max(num(&b, "height")?) as f32)).filter(|&s| s > 0.0);
    let cnam = f.get(b"CNAM");
    let dim = |k: &str| cnam.as_ref().and_then(|c| num(c, k)).map(|v| v as f32);
    Some(TreeRecord { model, leaf_texture, size: bnam.or(obnd), leaf_dimming: dim("leaf_dimming"), branch_dimming: dim("branch_dimming"),
        rock_speed: dim("rock_speed"), rustle_speed: dim("rustle_speed") })
}

/// DOOR FNAM flag bits [documented: xEdit wbDefinitionsFNV.pas DOOR; schemas/fnv
/// objects.json numbers them from bit 0].
pub mod door_flags {
    pub const AUTOMATIC: u8 = 0x02;
    pub const HIDDEN: u8 = 0x04;
    pub const MINIMAL_USE: u8 = 0x08;
    pub const SLIDING: u8 = 0x10;
}

/// What a DOOR record holds besides its model (docs/spec-notes/doors.md).
#[derive(Debug, Clone, PartialEq)]
pub struct DoorRecord {
    pub model: Option<String>,
    /// SNAM, ANAM, BNAM: open, close and looping sounds (SOUN).
    pub open_sound: Option<u32>,
    pub close_sound: Option<u32>,
    pub loop_sound: Option<u32>,
    /// FNAM ([`door_flags`]).
    pub flags: u8,
    /// OBND, in the model's space (min, max).
    pub bounds: Option<([f32; 3], [f32; 3])>,
}

pub fn door_record(lo: &LoadOrder, schema: &Schema, fid: u32) -> Option<DoorRecord> {
    let (pi, r) = winner(lo, fid)?;
    if &r.header.sig != b"DOOR" {
        return None;
    }
    let f = Fields::new(r, pi, schema).ok()?;
    let model = f.string(b"MODL").as_deref().and_then(archive_path);
    let sound = |s: &[u8; 4]| f.formid(s, lo).filter(|&v| v != 0);
    let flags = f.get(b"FNAM").and_then(|v| num(&v, "value")).map_or(0, |v| v as u8);
    let bounds = object_bounds(&f);
    Some(DoorRecord { model, open_sound: sound(b"SNAM"), close_sound: sound(b"ANAM"), loop_sound: sound(b"BNAM"), flags, bounds })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_paths() {
        let b = |m: &str| BaseObject { form_id: 1, sig: *b"STAT", edid: None, model: Some(m.into()), world_model: None, world_alt_textures: Vec::new(), worn_only: false, flags: 0, bounds: None };
        assert_eq!(b("Clutter\\Junk\\Can.NIF").model_path().unwrap(), "meshes\\clutter\\junk\\can.nif");
        assert_eq!(b("meshes/a.nif").model_path().unwrap(), "meshes\\a.nif");
        assert_eq!(b("  ").model_path(), None);
        assert_eq!(b("WastelandShrub01.spt").model_path().unwrap(), "trees\\wastelandshrub01.spt");
        assert_eq!(b("\\WastelandShrub01.spt").model_path().unwrap(), "trees\\wastelandshrub01.spt");
        assert!(b("WastelandShrub01.spt").is_speedtree() && !b("a.nif").is_speedtree());
    }

    /// #3014: the bound radius is half the OBND diagonal; none without bounds or with
    /// empty ones; the winning record's flag alone.
    #[test]
    fn bound_radius_and_own_flag() {
        let b = |bounds, flags| BaseObject { form_id: 1, sig: *b"STAT", edid: None, model: None, world_model: None, world_alt_textures: Vec::new(), worn_only: false, flags, bounds };
        let r = b(Some(([-3.0, -4.0, 0.0], [3.0, 4.0, 0.0])), 0).bound_radius().unwrap();
        assert!((r - 5.0).abs() < 1e-6, "{r}");
        assert_eq!(b(None, 0).bound_radius(), None);
        assert_eq!(b(Some(([1.0; 3], [1.0; 3])), 0).bound_radius(), None, "empty bounds");
        assert!(b(None, base_flags::VISIBLE_WHEN_DISTANT | 0x400).visible_when_distant());
        assert!(!b(None, 0x400).visible_when_distant());
    }

    #[test]
    fn primitives_draw_no_model() {
        // level-design.md §4.1: a trigger copied from an activator with a model.
        let p = |primitive| Placement {
            form_id: 1,
            sig: *b"REFR",
            flags: 0,
            base: Some(2),
            position: [0.0; 3],
            rotation: [0.0; 3],
            scale: 1.0,
            enable_parent: None,
            open_by_default: false,
            teleport: false,
            emittance: None,
            imposter: false,
            primitive,
        };
        assert!(p(false).draws_base_model());
        assert!(!p(true).draws_base_model());
    }

    #[test]
    fn world_model_paths() {
        let b = |sig: &[u8; 4], model: Option<&str>, world: Option<&str>| BaseObject {
            form_id: 1,
            sig: *sig,
            edid: None,
            model: model.map(Into::into),
            world_model: world.map(Into::into),
            world_alt_textures: Vec::new(),
            worn_only: false,
            flags: 0,
            bounds: None,
        };
        // Armour: the ground object, not the worn suit; MODL stays what `model_path` gives.
        let leather = b(b"ARMO", Some("Armor\\LeatherArmor\\M\\OutfitM.NIF"), Some("Armor\\LeatherArmor\\M\\GO.NIF"));
        assert_eq!(leather.world_model_path().unwrap(), "meshes\\armor\\leatherarmor\\m\\go.nif");
        assert_eq!(leather.model_path().unwrap(), "meshes\\armor\\leatherarmor\\m\\outfitm.nif");
        // A world model and no MODL (fist weapons).
        let knuckles = b(b"WEAP", None, Some("Weapons\\Hand2Hand\\BrassKnucklesWorldObject.NIF"));
        assert_eq!(knuckles.world_model_path().unwrap(), "meshes\\weapons\\hand2hand\\brassknucklesworldobject.nif");
        assert_eq!(knuckles.model_path(), None);
        // No world model, or an empty one: MODL.
        assert_eq!(b(b"WEAP", Some("Weapons\\2HandMelee\\BaseballBat.NIF"), None).world_model_path().unwrap(), "meshes\\weapons\\2handmelee\\baseballbat.nif");
        assert_eq!(b(b"ARMO", Some("a.nif"), Some(" ")).world_model_path().unwrap(), "meshes\\a.nif");
        assert_eq!(b(b"MISC", None, None).world_model_path(), None);
        assert_eq!((world_model_sub(b"ARMO"), world_model_sub(b"WEAP"), world_model_sub(b"MISC")), (Some(b"MOD2"), Some(b"MOD4"), None));
    }
}
