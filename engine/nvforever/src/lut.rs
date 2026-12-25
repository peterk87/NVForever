//! Optional `.cube` 3D LUT support for visual presets (`docs/design/tonemapping-presets.md`
//! stage 3) [design].
//!
//! - Parses Adobe `.cube` 3D LUT files (`LUT_3D_SIZE`, optional `DOMAIN_MIN` /
//!   `DOMAIN_MAX` defaulting to `0..1`, `N^3` RGB triples ordered R fastest, then G, then B
//!   [documented: Adobe Cube LUT Specification 1.0]) with strict path sandboxing inside
//!   `<NVForever home>\Tonemapping\`. Ours, not the specification's [design]: sizes 2..=65
//!   only, the size before the table, the 32 MiB cap, the narrowest domain, output values
//!   held to 0..1, and `LUT_3D_INPUT_RANGE lo hi` read as one domain for all three
//!   channels (a line some grading tools write in place of the DOMAIN pair [hypothesis]).
//! - Uploads active LUTs as filterable `Rgba16Float` 3D textures and applies them in a
//!   fullscreen post-tonemap pass (`lut.wesl`) immediately before `ImageSpaceGrade`, leaving
//!   Pip-Boy screen pixels (`SCREEN_MARK = 0.25`), fades, VATS and letterbox bars to it. With
//!   HDR output a channel above 1.0 is held to 1 for the lookup (the LUT is read at 1 on that
//!   axis) and the part above 1 is added back unchanged: a LUT that maps white to off-white
//!   tints highlights as well. The result is continuous at 1.0, and like
//!   `ImageSpaceGrade` the LUT works on the picture held to 1 (with SDR output nothing is
//!   above 1).
//! - On `Default`, bypassed presets, creator studio, or any preset with no LUT / strength 0,
//!   the render pass returns immediately before opening a render pass (zero GPU cost and
//!   bit-identical output). The loaded LUT and its texture stay across the A/B toggle and the
//!   studio, so turning the pass back on costs no file read, parse or upload.

use bevy::asset::RenderAssetUsages;
use bevy::core_pipeline::tonemapping::tonemapping;
use bevy::core_pipeline::{Core3d, Core3dSystems, FullscreenShader};
use bevy::image::{ImageAddressMode, ImageFilterMode, ImageSampler, ImageSamplerDescriptor};
use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use bevy::render::extract_component::ExtractComponent;
use bevy::render::render_asset::RenderAssets;
use bevy::render::render_resource::binding_types::{sampler, texture_2d, texture_3d, uniform_buffer_sized};
use bevy::render::render_resource::{
    AddressMode, BindGroupEntries, BindGroupLayoutDescriptor, BindGroupLayoutEntries, Buffer, BufferDescriptor, BufferUsages,
    CachedRenderPipelineId, ColorTargetState, ColorWrites, Extent3d, FilterMode, FragmentState, Operations, PipelineCache,
    RenderPassColorAttachment, RenderPassDescriptor, RenderPipelineDescriptor, Sampler, SamplerBindingType, SamplerDescriptor,
    ShaderStages, TextureDimension, TextureFormat, TextureSampleType,
};
use bevy::render::renderer::{RenderContext, RenderDevice, RenderQueue, ViewQuery};
use bevy::render::texture::GpuImage;
use bevy::render::view::{ExtractedView, ViewTarget};
use bevy::render::{Render, RenderApp, RenderStartup, RenderSystems};
use half::f16;
use std::io::Read;
use std::path::Path;
use std::time::SystemTime;

use crate::FlyCam;
use crate::imagespace::{blur_pass, grade_pass};
use crate::tone_presets::{presets_dir, TonePresets};

/// Minimum and maximum supported 3D LUT cube edge sizes (`N` in `N x N x N`) [design].
pub const MIN_LUT_SIZE: u32 = 2;
pub const MAX_LUT_SIZE: u32 = 65;

/// The narrowest `DOMAIN_MAX - DOMAIN_MIN` taken per channel [design]: 1/1024, about one code
/// value of a 10-bit encoding of the shader's `0..1` input. A narrower domain would spread less
/// than one such step over the whole cube, which only a broken file does, and the bound keeps
/// the shader's `1 / span` at most 1024, finite, so `(x - DOMAIN_MIN) / span` is never `0 * inf`
/// (NaN) for black pixels.
pub const MIN_DOMAIN_SPAN: f32 = 1.0 / 1024.0;

/// Safety cap on `.cube` file size so an accidental large file never stalls startup [design].
const MAX_CUBE_BYTES: u64 = 32 * 1024 * 1024;

/// Parsed Adobe `.cube` 3D LUT data.
#[derive(Clone, Debug, PartialEq)]
pub struct CubeLut {
    pub title: Option<String>,
    pub size: u32,
    pub domain_min: [f32; 3],
    pub domain_max: [f32; 3],
    /// `size^3` RGB entries in `.cube` order (R varies fastest, then G, then B).
    pub entries: Vec<[f32; 3]>,
}

impl CubeLut {
    /// Parse an Adobe `.cube` 3D LUT from text ([documented: Adobe Cube LUT Specification 1.0]:
    /// R varies fastest, then G, then B; default domain is `0..1`).
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut title = None;
        let mut size: Option<u32> = None;
        let mut domain_min = [0.0f32; 3];
        let mut domain_max = [1.0f32; 3];
        let mut entries: Vec<[f32; 3]> = Vec::new();

        let text = text.strip_prefix('\u{FEFF}').unwrap_or(text);
        for (idx, raw_line) in text.lines().enumerate() {
            let line_no = idx + 1;
            let trimmed_raw = raw_line.trim();
            if trimmed_raw.is_empty() || trimmed_raw.starts_with('#') {
                continue;
            }
            // Handle TITLE before stripping `#` so titles like `TITLE "Film #1"` keep `#1`.
            if let Some(rest) = trimmed_raw.strip_prefix("TITLE") {
                if rest.is_empty() || rest.starts_with(char::is_whitespace) {
                    let rest = rest.trim();
                    let t = if let Some(after_open) = rest.strip_prefix('"') {
                        after_open.split('"').next().unwrap_or("").trim()
                    } else {
                        rest.split('#').next().unwrap_or("").trim()
                    };
                    if !t.is_empty() {
                        title = Some(t.to_string());
                    }
                    continue;
                }
            }
            let line = trimmed_raw.split('#').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            if line.starts_with("LUT_1D_SIZE") {
                return Err("1D .cube LUTs are not supported; expected LUT_3D_SIZE".into());
            }
            if let Some(rest) = line.strip_prefix("LUT_3D_SIZE") {
                if rest.starts_with(char::is_whitespace) {
                    if size.is_some() {
                        return Err(format!("line {line_no}: duplicate LUT_3D_SIZE"));
                    }
                    let n: u32 = rest.trim().parse().map_err(|_| format!("line {line_no}: invalid LUT_3D_SIZE"))?;
                    if !(MIN_LUT_SIZE..=MAX_LUT_SIZE).contains(&n) {
                        return Err(format!("line {line_no}: LUT_3D_SIZE {n} out of range ({MIN_LUT_SIZE}..={MAX_LUT_SIZE})"));
                    }
                    size = Some(n);
                    entries.reserve((n as usize).pow(3));
                    continue;
                }
            }
            if let Some(rest) = line.strip_prefix("DOMAIN_MIN") {
                if rest.starts_with(char::is_whitespace) {
                    domain_min = parse_triple(rest, line_no, "DOMAIN_MIN")?;
                    continue;
                }
            }
            if let Some(rest) = line.strip_prefix("DOMAIN_MAX") {
                if rest.starts_with(char::is_whitespace) {
                    domain_max = parse_triple(rest, line_no, "DOMAIN_MAX")?;
                    continue;
                }
            }
            if line.starts_with("LUT_1D_INPUT_RANGE") {
                return Err("1D .cube LUTs are not supported; expected LUT_3D_SIZE".into());
            }
            if let Some(rest) = line.strip_prefix("LUT_3D_INPUT_RANGE") {
                if rest.starts_with(char::is_whitespace) {
                    let [lo, hi] = parse_pair(rest, line_no, "LUT_3D_INPUT_RANGE")?;
                    domain_min = [lo; 3];
                    domain_max = [hi; 3];
                    continue;
                }
            }
            // The table follows the size [design]: a file is refused at its first line past
            // the size^3 entries, not read to its end first (a 32 MiB file of spare lines).
            let Some(n) = size else {
                return Err(format!("line {line_no}: LUT data before LUT_3D_SIZE"));
            };
            let expected = (n as usize).pow(3);
            if entries.len() >= expected {
                return Err(format!("line {line_no}: more than the expected {expected} RGB entries for LUT_3D_SIZE {n}"));
            }
            let rgb = parse_triple(line, line_no, "LUT entry")?;
            entries.push([rgb[0].clamp(0.0, 1.0), rgb[1].clamp(0.0, 1.0), rgb[2].clamp(0.0, 1.0)]);
        }

        let Some(size) = size else {
            return Err("missing LUT_3D_SIZE".into());
        };
        for i in 0..3 {
            let (lo, hi) = (domain_min[i], domain_max[i]);
            let span = hi - lo;
            if !lo.is_finite() || !hi.is_finite() || !span.is_finite() || !(1.0 / span).is_finite() {
                return Err(format!("DOMAIN_MIN[{i}] {lo} / DOMAIN_MAX[{i}] {hi}: not a finite range"));
            }
            if span < MIN_DOMAIN_SPAN {
                return Err(format!(
                    "DOMAIN_MAX[{i}] ({hi}) must be at least {MIN_DOMAIN_SPAN} above DOMAIN_MIN[{i}] ({lo})"
                ));
            }
        }
        let expected = (size as usize).pow(3);
        if entries.len() != expected {
            return Err(format!("expected {expected} RGB entries for LUT_3D_SIZE {size}, found {}", entries.len()));
        }
        Ok(Self { title, size, domain_min, domain_max, entries })
    }

    /// Encode this 3D LUT as a filterable `Rgba16Float` Bevy 3D [`Image`].
    pub fn to_image(&self) -> Image {
        let mut bytes = Vec::with_capacity(self.entries.len() * 8);
        let one = f16::from_f32(1.0).to_le_bytes();
        for &[r, g, b] in &self.entries {
            bytes.extend_from_slice(&f16::from_f32(r).to_le_bytes());
            bytes.extend_from_slice(&f16::from_f32(g).to_le_bytes());
            bytes.extend_from_slice(&f16::from_f32(b).to_le_bytes());
            bytes.extend_from_slice(&one);
        }
        let mut img = Image::new(
            Extent3d { width: self.size, height: self.size, depth_or_array_layers: self.size },
            TextureDimension::D3,
            bytes,
            TextureFormat::Rgba16Float,
            RenderAssetUsages::RENDER_WORLD,
        );
        img.sampler = ImageSampler::Descriptor(ImageSamplerDescriptor {
            mag_filter: ImageFilterMode::Linear,
            min_filter: ImageFilterMode::Linear,
            address_mode_u: ImageAddressMode::ClampToEdge,
            address_mode_v: ImageAddressMode::ClampToEdge,
            address_mode_w: ImageAddressMode::ClampToEdge,
            ..default()
        });
        img
    }

    pub fn domain_inv_span(&self) -> [f32; 3] {
        [
            1.0 / (self.domain_max[0] - self.domain_min[0]),
            1.0 / (self.domain_max[1] - self.domain_min[1]),
            1.0 / (self.domain_max[2] - self.domain_min[2]),
        ]
    }
}

fn parse_pair(s: &str, line_no: usize, label: &str) -> Result<[f32; 2], String> {
    let mut parts = s.split_whitespace();
    let (Some(a), Some(b), None) = (parts.next(), parts.next(), parts.next()) else {
        return Err(format!("line {line_no}: expected 2 numbers for {label}"));
    };
    let parse_f = |tok: &str| -> Result<f32, String> {
        let v: f32 = tok.parse().map_err(|_| format!("line {line_no}: invalid number '{tok}' in {label}"))?;
        if !v.is_finite() {
            return Err(format!("line {line_no}: non-finite number in {label}"));
        }
        Ok(v)
    };
    Ok([parse_f(a)?, parse_f(b)?])
}

fn parse_triple(s: &str, line_no: usize, label: &str) -> Result<[f32; 3], String> {
    let mut parts = s.split_whitespace();
    let (Some(a), Some(b), Some(c), None) = (parts.next(), parts.next(), parts.next(), parts.next()) else {
        return Err(format!("line {line_no}: expected 3 numbers for {label}"));
    };
    let parse_f = |tok: &str| -> Result<f32, String> {
        let v: f32 = tok.parse().map_err(|_| format!("line {line_no}: invalid number '{tok}' in {label}"))?;
        if !v.is_finite() {
            return Err(format!("line {line_no}: non-finite number in {label}"));
        }
        Ok(v)
    };
    Ok([parse_f(a)?, parse_f(b)?, parse_f(c)?])
}

/// Validate a relative `.cube` path referenced from `[lut] file` in a preset file and return
/// it with `/` separators. Only the string is looked at, the same way on every platform
/// (no `Path` parsing, which differs between Windows and Unix), so a shared preset can only
/// name a file inside `<home>\Tonemapping\` [design]. Refused: an empty path, a leading
/// separator (root or UNC), any `:` (drive letters, NTFS alternate data streams), the
/// characters Windows refuses in names (`< > " | ? *`), control characters, empty, `.` and
/// `..` segments (with both `/` and `\` as separators), a segment ending in a dot or a space,
/// a segment whose stem is a Windows device name, and a name not ending in `.cube`.
pub fn validate_lut_rel_path(raw: &str) -> Result<String, String> {
    if raw.is_empty() {
        return Err("lut.file is empty".into());
    }
    if let Some(c) = raw.chars().find(|c| c.is_control()) {
        return Err(format!("lut.file holds a control character (U+{:04X})", u32::from(c)));
    }
    if raw.contains(':') {
        return Err("lut.file must not contain ':' (no drive letters or alternate data streams)".into());
    }
    if let Some(c) = raw.chars().find(|c| matches!(c, '<' | '>' | '"' | '|' | '?' | '*')) {
        return Err(format!("lut.file must not contain '{c}'"));
    }
    if raw.starts_with(['/', '\\']) {
        return Err("lut.file must be a relative path inside the Tonemapping folder (no leading separator)".into());
    }
    let segments: Vec<&str> = raw.split(['/', '\\']).collect();
    for seg in &segments {
        if seg.is_empty() {
            return Err("lut.file has an empty path segment".into());
        }
        if *seg == "." || *seg == ".." {
            return Err("lut.file must stay inside the Tonemapping folder (no '.' or '..' segments)".into());
        }
        if seg.ends_with('.') || seg.ends_with(' ') {
            return Err(format!("lut.file segment '{seg}' ends in a dot or a space"));
        }
        if is_windows_device_name(seg) {
            return Err(format!("lut.file segment '{seg}' is a reserved device name"));
        }
    }
    let name = segments.last().copied().unwrap_or_default();
    let ext_ok = name.rsplit_once('.').is_some_and(|(stem, ext)| !stem.is_empty() && ext.eq_ignore_ascii_case("cube"));
    if !ext_ok {
        return Err("lut.file must name a .cube file".into());
    }
    Ok(segments.join("/"))
}

/// Whether a path segment's stem (the part before its first dot, trailing spaces dropped) is
/// a Windows device name: CON, PRN, AUX, NUL, COM1-9, LPT1-9 in any case [documented:
/// Microsoft Learn, "Naming Files, Paths, and Namespaces"]. COM0/LPT0 and the superscript
/// digit forms are refused as well [design: stricter than needed costs nothing].
fn is_windows_device_name(segment: &str) -> bool {
    let stem = segment.split('.').next().unwrap_or(segment).trim_end_matches(' ');
    if ["CON", "PRN", "AUX", "NUL"].iter().any(|d| stem.eq_ignore_ascii_case(d)) {
        return true;
    }
    let (Some(prefix), Some(digit)) = (stem.get(..3), stem.get(3..)) else { return false };
    let mut digit = digit.chars();
    (prefix.eq_ignore_ascii_case("COM") || prefix.eq_ignore_ascii_case("LPT"))
        && matches!((digit.next(), digit.next()), (Some('0'..='9' | '\u{b9}' | '\u{b2}' | '\u{b3}'), None))
}

/// Read and parse a `.cube` file under `base_dir` (`<home>\Tonemapping\`). Fails closed: the
/// folder and the file must both resolve (`canonicalize`), the resolved file must lie inside
/// the resolved folder (so a link out of the folder is refused), and it is read through a
/// reader bounded at [`MAX_CUBE_BYTES`].
fn read_cube_under(base_dir: &Path, rel: &str) -> Result<CubeLut, String> {
    read_cube_capped(base_dir, rel, MAX_CUBE_BYTES)
}

fn read_cube_capped(base_dir: &Path, rel: &str, cap: u64) -> Result<CubeLut, String> {
    let clean = validate_lut_rel_path(rel)?;
    let canon_base = std::fs::canonicalize(base_dir)
        .map_err(|e| format!("{clean}: refused, the Tonemapping folder {} does not resolve ({e})", base_dir.display()))?;
    let canon_file = std::fs::canonicalize(base_dir.join(&clean)).map_err(|e| format!("{clean}: refused, it does not resolve ({e})"))?;
    if !canon_file.starts_with(&canon_base) {
        return Err(format!("{clean}: refused, it resolves outside the Tonemapping folder"));
    }
    if !std::fs::metadata(&canon_file).map_err(|e| format!("{clean}: {e}"))?.is_file() {
        return Err(format!("{clean}: not a file"));
    }
    let file = std::fs::File::open(canon_file).map_err(|e| format!("{clean}: {e}"))?;
    let mut bytes = Vec::new();
    file.take(cap.saturating_add(1)).read_to_end(&mut bytes).map_err(|e| format!("{clean}: {e}"))?;
    if bytes.len() as u64 > cap {
        return Err(format!("{clean}: refused, larger than the {cap}-byte limit"));
    }
    let text = String::from_utf8(bytes).map_err(|_| format!("{clean}: not UTF-8 text"))?;
    CubeLut::parse(&text).map_err(|e| format!("{clean}: {e}"))
}

/// World-camera component extracted into the render world for the optional 3D LUT pass.
#[derive(Component, Clone, Default, ExtractComponent)]
#[extract_app(bevy::render::RenderApp)]
pub struct PresetLut {
    pub image: Option<Handle<Image>>,
    pub domain_min: Vec3,
    pub domain_inv_span: Vec3,
    pub strength: f32,
    pub size: f32,
}

/// A loaded `.cube`'s texture and what the shader needs to address it.
struct LutTexture {
    handle: Handle<Image>,
    domain_min: Vec3,
    domain_inv_span: Vec3,
    size: f32,
}

/// The `.cube` last loaded. Kept while the A/B toggle, the creator studio or a preset without
/// a LUT turns the pass off, so turning it back on reads, parses and uploads nothing and the
/// first frame back is graded; replaced only when a different path or a new file stamp is
/// wanted (a texture of at most 65^3 x 8 bytes, about 2.2 MB, stays on the GPU meanwhile).
#[derive(Resource, Default)]
struct LutCache {
    /// Relative path and file stamp last read, whether or not it loaded.
    key: Option<(String, Option<(SystemTime, u64)>)>,
    /// The last good texture and its relative path; a failed reload of the same path keeps it.
    texture: Option<(String, LutTexture)>,
    /// Last logged failure `(rel, error)` so a broken `.cube` warns once until changed.
    last_error: Option<(String, String)>,
    /// Whether the active preset names a `.cube`, whose stamp is then checked every 0.5 s.
    watching: bool,
}

pub struct PresetLutPlugin;

impl Plugin for PresetLutPlugin {
    fn build(&self, app: &mut App) {
        bevy::asset::embedded_asset!(app, "lut.wesl");
        app.init_resource::<LutCache>()
            .add_plugins(crate::extract_on_change::ExtractInPlacePlugin::<PresetLut>::on_change())
            .add_systems(PostUpdate, sync_preset_lut.after(crate::tone_presets::apply_preset));
        let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
        render_app
            .add_systems(RenderStartup, init_lut_pipeline)
            .add_systems(Render, prepare_lut.in_set(RenderSystems::Prepare))
            .add_systems(
                Core3d,
                lut_pass
                    .in_set(Core3dSystems::PostProcess)
                    .after(tonemapping)
                    .after(blur_pass)
                    .before(grade_pass),
            );
    }
}

fn file_stamp(path: &Path) -> Option<(SystemTime, u64)> {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

/// Sync the active preset's optional `.cube` 3D LUT onto the world camera (`FlyCam`).
/// Does no filesystem work while the active preset names no `.cube`; while the pass is off
/// (A/B bypass, creator studio) the loaded texture stays and only the strength drops to 0.
#[allow(clippy::too_many_arguments)]
fn sync_preset_lut(
    presets: Option<Res<TonePresets>>,
    creator: Option<Res<nvf_play::creator::CreatorMenu>>,
    mut cache: ResMut<LutCache>,
    mut images: ResMut<Assets<Image>>,
    mut cams: Query<(Entity, Option<&mut PresetLut>), With<FlyCam>>,
    mut commands: Commands,
    mut was_studio: Local<bool>,
    mut poll_elapsed: Local<f32>,
    time: Option<Res<Time<Real>>>,
) {
    let in_studio = creator.as_deref().is_some_and(nvf_play::creator::CreatorMenu::in_studio);
    let studio_changed = in_studio != *was_studio;
    *was_studio = in_studio;

    let Some(presets) = presets else { return };
    let poll_due = if cache.watching {
        *poll_elapsed += time.as_deref().map_or(0.0, Time::delta_secs);
        if *poll_elapsed >= 0.5 {
            *poll_elapsed = 0.0;
            true
        } else {
            false
        }
    } else {
        *poll_elapsed = 0.0;
        false
    };
    let any_missing = cams.iter().any(|(_, l)| l.is_none());
    if !presets.is_changed() && !studio_changed && !poll_due && !any_missing {
        return;
    }

    let active = presets.effective_lut(in_studio).is_some();
    let selected = presets.selected_lut().and_then(|l| Some((l.file.as_deref()?, l.strength)));
    cache.watching = selected.is_some();
    let want = match selected {
        Some((rel, strength)) => {
            refresh_cache(&mut cache, &mut images, rel, strength);
            match cache.texture.as_ref().filter(|(r, _)| r == rel) {
                Some((_, t)) => PresetLut {
                    image: Some(t.handle.clone()),
                    domain_min: t.domain_min,
                    domain_inv_span: t.domain_inv_span,
                    strength: if active { strength } else { 0.0 },
                    size: t.size,
                },
                None => PresetLut::default(),
            }
        }
        None => PresetLut::default(),
    };

    for (entity, existing) in &mut cams {
        match existing {
            Some(mut comp) => {
                if comp.image != want.image
                    || comp.domain_min != want.domain_min
                    || comp.domain_inv_span != want.domain_inv_span
                    || comp.strength != want.strength
                    || comp.size != want.size
                {
                    *comp = want.clone();
                }
            }
            None => {
                commands.entity(entity).insert(want.clone());
            }
        }
    }
}

/// Read, parse and upload `rel` when its path or file stamp differs from the last read (a new
/// file, a pick of a preset naming another file, or a save on disk). This runs on the main
/// thread. A failed read warns once per error and keeps the last good texture of the same
/// path on screen.
fn refresh_cache(cache: &mut LutCache, images: &mut Assets<Image>, rel: &str, strength: f32) {
    let Some(home) = fnv_install::EngineHome::default_root() else { return };
    let base = presets_dir(&home);
    let stamp = validate_lut_rel_path(rel).ok().and_then(|c| file_stamp(&base.join(c)));
    if cache.key.as_ref().is_some_and(|(r, s)| r == rel && *s == stamp) {
        return;
    }
    cache.key = Some((rel.to_string(), stamp));
    match read_cube_under(&base, rel) {
        Ok(parsed) => {
            info!(
                "visual preset LUT: loaded {} ({}x{}x{}, strength {:.0}%)",
                rel,
                parsed.size,
                parsed.size,
                parsed.size,
                strength * 100.0
            );
            let texture = LutTexture {
                domain_min: Vec3::from_array(parsed.domain_min),
                domain_inv_span: Vec3::from_array(parsed.domain_inv_span()),
                size: parsed.size as f32,
                handle: images.add(parsed.to_image()),
            };
            cache.texture = Some((rel.to_string(), texture));
            cache.last_error = None;
        }
        Err(err) => {
            let err_key = (rel.to_string(), err.clone());
            if cache.last_error.as_ref() != Some(&err_key) {
                warn!("visual preset LUT: could not load {rel}: {err}");
                cache.last_error = Some(err_key);
            }
            if cache.texture.as_ref().is_some_and(|(r, _)| r != rel) {
                cache.texture = None;
            }
        }
    }
}

// ---- Render world 3D LUT pass ----

#[derive(Resource)]
struct LutPipelines {
    layout: BindGroupLayoutDescriptor,
    screen_sampler: Sampler,
    lut_sampler: Sampler,
    base: RenderPipelineDescriptor,
    by_format: HashMap<TextureFormat, CachedRenderPipelineId>,
    uniform_buf: Buffer,
    last_uniform: [f32; 8],
}

#[derive(Component)]
struct LutPipelineId(CachedRenderPipelineId, TextureFormat);

fn init_lut_pipeline(mut commands: Commands, device: Res<RenderDevice>, assets: Res<AssetServer>, fullscreen: Res<FullscreenShader>) {
    let layout = BindGroupLayoutDescriptor::new(
        "preset_lut_layout",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::FRAGMENT,
            (
                texture_2d(TextureSampleType::Float { filterable: true }),
                sampler(SamplerBindingType::Filtering),
                texture_3d(TextureSampleType::Float { filterable: true }),
                sampler(SamplerBindingType::Filtering),
                uniform_buffer_sized(false, std::num::NonZeroU64::new(32)),
            ),
        ),
    );
    let screen_sampler = device.create_sampler(&SamplerDescriptor {
        mag_filter: FilterMode::Nearest,
        min_filter: FilterMode::Nearest,
        address_mode_u: AddressMode::ClampToEdge,
        address_mode_v: AddressMode::ClampToEdge,
        ..default()
    });
    let lut_sampler = device.create_sampler(&SamplerDescriptor {
        mag_filter: FilterMode::Linear,
        min_filter: FilterMode::Linear,
        address_mode_u: AddressMode::ClampToEdge,
        address_mode_v: AddressMode::ClampToEdge,
        address_mode_w: AddressMode::ClampToEdge,
        ..default()
    });
    let base = RenderPipelineDescriptor {
        label: Some("preset_lut_pipeline".into()),
        layout: vec![layout.clone()],
        vertex: fullscreen.to_vertex_state(),
        fragment: Some(FragmentState { shader: assets.load("embedded://nvforever/lut.wesl"), ..default() }),
        ..default()
    };
    let uniform_buf = device.create_buffer(&BufferDescriptor {
        label: Some("preset_lut_uniform"),
        size: 32,
        usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    commands.insert_resource(LutPipelines {
        layout,
        screen_sampler,
        lut_sampler,
        base,
        by_format: HashMap::default(),
        uniform_buf,
        last_uniform: [f32::NAN; 8],
    });
}

fn prepare_lut(
    mut commands: Commands,
    cache: Res<PipelineCache>,
    mut pipelines: ResMut<LutPipelines>,
    views: Query<(Entity, &ExtractedView, &PresetLut, Option<&LutPipelineId>)>,
) {
    // The strength is not looked at: a loaded LUT keeps its pipeline ready while the pass is
    // off (A/B bypass), so turning it back on draws on the first frame. `lut_pass` does no GPU
    // work at strength 0.
    for (entity, view, lut, have) in &views {
        if lut.image.is_none() || lut.size < MIN_LUT_SIZE as f32 {
            continue;
        }
        let format = view.target_format;
        let id = match pipelines.by_format.get(&format) {
            Some(id) => *id,
            None => {
                let mut d = pipelines.base.clone();
                if let Some(f) = d.fragment.as_mut() {
                    f.targets = vec![Some(ColorTargetState { format, blend: None, write_mask: ColorWrites::ALL })];
                }
                let id = cache.queue_render_pipeline(d);
                pipelines.by_format.insert(format, id);
                id
            }
        };
        if have.is_none_or(|h| h.0 != id || h.1 != format) {
            commands.entity(entity).insert(LutPipelineId(id, format));
        }
    }
}

fn lut_pass(
    view: ViewQuery<(&ViewTarget, &PresetLut, Option<&LutPipelineId>)>,
    mut pipelines: ResMut<LutPipelines>,
    cache: Res<PipelineCache>,
    gpu_images: Res<RenderAssets<GpuImage>>,
    device: Res<RenderDevice>,
    queue: Res<RenderQueue>,
    mut ctx: RenderContext,
) {
    let (target, lut, pid) = view.into_inner();
    if lut.strength <= 0.0 || lut.size < MIN_LUT_SIZE as f32 {
        return;
    }
    let Some(pid) = pid else { return };
    if !crate::ssao::format_matches(target, pid.1) {
        return;
    }
    let Some(gpu_lut) = lut.image.as_ref().and_then(|h| gpu_images.get(h)) else { return };
    let Some(pipeline) = cache.get_render_pipeline(pid.0) else { return };

    let data: [f32; 8] = [
        lut.domain_min.x,
        lut.domain_min.y,
        lut.domain_min.z,
        lut.strength.clamp(0.0, 1.0),
        lut.domain_inv_span.x,
        lut.domain_inv_span.y,
        lut.domain_inv_span.z,
        lut.size,
    ];
    if pipelines.last_uniform != data {
        let mut bytes = [0u8; 32];
        for (i, v) in data.iter().enumerate() {
            bytes[i * 4..(i + 1) * 4].copy_from_slice(&v.to_le_bytes());
        }
        queue.write_buffer(&pipelines.uniform_buf, 0, &bytes);
        pipelines.last_uniform = data;
    }

    static DRAWN: std::sync::Once = std::sync::Once::new();
    DRAWN.call_once(|| info!("visual preset LUT: the pass draws (first frame of this run)"));

    let layout = cache.get_bind_group_layout(&pipelines.layout);
    let post = target.post_process_write();
    let bind_group = device.create_bind_group(
        "preset_lut_bind_group",
        &layout,
        &BindGroupEntries::sequential((
            post.source,
            &pipelines.screen_sampler,
            &gpu_lut.texture_view,
            &pipelines.lut_sampler,
            pipelines.uniform_buf.as_entire_binding(),
        )),
    );
    let mut pass = ctx.command_encoder().begin_render_pass(&RenderPassDescriptor {
        label: Some("preset_lut_pass"),
        color_attachments: &[Some(RenderPassColorAttachment {
            view: post.destination,
            depth_slice: None,
            resolve_target: None,
            ops: Operations::default(),
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_pipeline(pipeline);
    pass.set_bind_group(0, &bind_group, &[]);
    pass.draw(0..3, 0..1);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity_2x2x2() -> String {
        "\
# Identity 2x2x2 cube LUT
TITLE \"Identity\"
DOMAIN_MIN 0.0 0.0 0.0
DOMAIN_MAX 1.0 1.0 1.0
LUT_3D_SIZE 2
0.0 0.0 0.0
1.0 0.0 0.0
0.0 1.0 0.0
1.0 1.0 0.0
0.0 0.0 1.0
1.0 0.0 1.0
0.0 1.0 1.0
1.0 1.0 1.0
"
        .into()
    }

    #[test]
    fn parses_valid_cube_lut_and_encodes_3d_image() {
        let lut = CubeLut::parse(&identity_2x2x2()).unwrap();
        assert_eq!(lut.title.as_deref(), Some("Identity"));
        assert_eq!(lut.size, 2);
        assert_eq!(lut.entries.len(), 8);
        assert_eq!(lut.entries[1], [1.0, 0.0, 0.0]);
        assert_eq!(lut.entries[7], [1.0, 1.0, 1.0]);
        let img = lut.to_image();
        assert_eq!(img.texture_descriptor.dimension, TextureDimension::D3);
        assert_eq!(img.texture_descriptor.size, Extent3d { width: 2, height: 2, depth_or_array_layers: 2 });
        assert_eq!(img.data.as_ref().unwrap().len(), 8 * 8);

        // UTF-8 BOM, `#` inside TITLE quotes, and Resolve `LUT_3D_INPUT_RANGE` all parse cleanly.
        let resolve = format!(
            "\u{FEFF}TITLE \"Film #1\"\nLUT_3D_INPUT_RANGE 0.1 0.9\nLUT_3D_SIZE 2\n{}",
            "0 0 0\n1 0 0\n0 1 0\n1 1 0\n0 0 1\n1 0 1\n0 1 1\n1 1 1\n"
        );
        let parsed = CubeLut::parse(&resolve).unwrap();
        assert_eq!(parsed.title.as_deref(), Some("Film #1"));
        assert_eq!(parsed.domain_min, [0.1; 3]);
        assert_eq!(parsed.domain_max, [0.9; 3]);
    }

    #[test]
    fn rejects_invalid_cube_luts() {
        assert!(CubeLut::parse("LUT_1D_SIZE 32\n0 0 0\n").unwrap_err().contains("1D"));
        assert!(CubeLut::parse("LUT_3D_SIZE 1\n0 0 0\n").unwrap_err().contains("out of range"));
        assert!(CubeLut::parse("LUT_3D_SIZE 66\n").unwrap_err().contains("out of range"));
        assert!(CubeLut::parse("LUT_3D_SIZE 2\n0 0 0\n").unwrap_err().contains("expected 8"));
        assert!(CubeLut::parse("0 0 0\nLUT_3D_SIZE 2\n").unwrap_err().contains("before LUT_3D_SIZE"));
        let nine = format!("LUT_3D_SIZE 2\n{}", "0 0 0\n".repeat(9));
        assert!(CubeLut::parse(&nine).unwrap_err().contains("line 10: more than the expected 8"));
        assert!(CubeLut::parse("DOMAIN_MIN 1 0 0\nDOMAIN_MAX 0 1 1\nLUT_3D_SIZE 2\n0 0 0\n1 0 0\n0 1 0\n1 1 0\n0 0 1\n1 0 1\n0 1 1\n1 1 1\n").is_err());
    }

    #[test]
    fn cube_domain_must_be_finite_and_wide_enough() {
        let body = "LUT_3D_SIZE 2\n0 0 0\n1 0 0\n0 1 0\n1 1 0\n0 0 1\n1 0 1\n0 1 1\n1 1 1\n";
        let with = |header: &str| CubeLut::parse(&format!("{header}{body}"));
        // A reversed or empty domain.
        assert!(with("DOMAIN_MIN 1 0 0\nDOMAIN_MAX 0 1 1\n").is_err());
        assert!(with("DOMAIN_MIN 0.5 0 0\nDOMAIN_MAX 0.5 1 1\n").is_err());
        // A span so small its inverse is infinite (1e-45 is a subnormal f32).
        assert!(with("DOMAIN_MAX 1e-45 1 1\n").is_err());
        assert!(with("LUT_3D_INPUT_RANGE 0 1e-45\n").is_err());
        // Narrower than the bound, finite inverse or not.
        assert!(with(&format!("DOMAIN_MAX {} 1 1\n", MIN_DOMAIN_SPAN * 0.5)).is_err());
        // A span that overflows f32, from two finite ends.
        assert!(with("DOMAIN_MIN -3e38 0 0\nDOMAIN_MAX 3e38 1 1\n").is_err());
        // Non-finite ends.
        assert!(with("DOMAIN_MAX inf 1 1\n").is_err());
        assert!(with("DOMAIN_MIN NaN 0 0\n").is_err());
        // At the bound, and a wide HDR-style domain, are taken, and the inverse is finite.
        let narrow = with(&format!("DOMAIN_MAX {MIN_DOMAIN_SPAN} 1 1\n")).unwrap();
        assert!(narrow.domain_inv_span().iter().all(|v| v.is_finite() && *v <= 1024.0 + 1e-3));
        let wide = with("DOMAIN_MIN -0.25 -0.25 -0.25\nDOMAIN_MAX 16 16 16\n").unwrap();
        assert!(wide.domain_inv_span().iter().all(|v| v.is_finite() && *v > 0.0));
    }

    #[test]
    fn lut_paths_are_checked_the_same_on_every_platform() {
        // Accepted, normalised to '/'.
        for (raw, clean) in [
            ("mojave.cube", "mojave.cube"),
            ("luts\\warm.CUBE", "luts/warm.CUBE"),
            ("a/b\\c.Cube", "a/b/c.Cube"),
            ("Film Looks/Warm v2.cube", "Film Looks/Warm v2.cube"),
            ("\u{fc}ber.cube", "\u{fc}ber.cube"),
            ("console.cube", "console.cube"),
            ("COM10.cube", "COM10.cube"),
            ("nul-ish.cube", "nul-ish.cube"),
            (".hidden/a.cube", ".hidden/a.cube"),
        ] {
            assert_eq!(validate_lut_rel_path(raw).as_deref(), Ok(clean), "{raw:?} should be accepted");
        }
        // Refused, one group per rule.
        let refused = [
            // Empty.
            "",
            // Leading separator: root, Windows root, UNC.
            "/etc/a.cube",
            "\\a.cube",
            "\\\\server\\share\\a.cube",
            // ':' anywhere: drive letters, drive-relative, alternate data streams.
            "C:\\Windows\\a.cube",
            "C:/a.cube",
            "C:a.cube",
            "ab:c.cube",
            "a.cube:stream",
            // Characters Windows refuses in names.
            "a?.cube",
            "a*.cube",
            "a|b.cube",
            "a<b>.cube",
            "a\"b.cube",
            // Control characters.
            "a\u{0}.cube",
            "a\tb.cube",
            "a\u{7f}.cube",
            "a\u{85}.cube",
            // Empty, '.' and '..' segments, with either separator.
            "a//b.cube",
            "a\\\\b.cube",
            "luts/",
            "./a.cube",
            "a/./b.cube",
            "../secret.cube",
            "a\\..\\..\\b.cube",
            "a/../b.cube",
            // A segment ending in a dot or a space.
            "dir./a.cube",
            "dir /a.cube",
            "a.cube.",
            "a.cube ",
            // Windows device names as a segment stem, any case.
            "NUL.cube",
            "con.cube",
            "Aux.CUBE",
            "prn.x.cube",
            "CON .cube",
            "luts/NUL/a.cube",
            "COM1.cube",
            "lpt9.cube",
            "com0.cube",
            "COM\u{b9}.cube",
            "LPT\u{b3}.cube",
            // Not a .cube file.
            "not_a_lut.toml",
            "a.cube.txt",
            "a.CUB",
            ".cube",
            "cube",
            "luts/a",
        ];
        for raw in refused {
            assert!(validate_lut_rel_path(raw).is_err(), "{raw:?} should be refused");
        }
    }

    /// A fresh, empty folder under the system temp folder for one test.
    fn scratch_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("nvf-lut-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn cube_reads_are_bounded_and_fail_closed() {
        let dir = scratch_dir("read");
        let base = dir.join("Tonemapping");
        std::fs::create_dir_all(base.join("luts")).unwrap();
        let text = identity_2x2x2();
        std::fs::write(base.join("luts").join("id.cube"), &text).unwrap();
        let len = text.len() as u64;

        // At the cap it reads; one byte over the cap it is refused.
        assert_eq!(read_cube_capped(&base, "luts/id.cube", len).unwrap().size, 2);
        assert!(read_cube_capped(&base, "luts\\id.cube", len).is_ok());
        assert!(read_cube_capped(&base, "luts/id.cube", len - 1).unwrap_err().contains("limit"));
        assert!(read_cube_under(&base, "luts/id.cube").is_ok());

        // A missing file or a missing folder does not resolve: refused, never read.
        assert!(read_cube_under(&base, "luts/missing.cube").unwrap_err().contains("does not resolve"));
        assert!(read_cube_under(&dir.join("absent"), "luts/id.cube").unwrap_err().contains("does not resolve"));
        // A folder named like a .cube is not a file.
        std::fs::create_dir_all(base.join("dir.cube")).unwrap();
        assert!(read_cube_under(&base, "dir.cube").unwrap_err().contains("not a file"));
        // A refused path is refused before the file system is asked.
        assert!(read_cube_under(&base, "../Tonemapping/luts/id.cube").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn cube_symlink_out_of_the_folder_is_refused() {
        let dir = scratch_dir("link");
        let base = dir.join("Tonemapping");
        std::fs::create_dir_all(&base).unwrap();
        std::fs::write(dir.join("outside.cube"), identity_2x2x2()).unwrap();
        std::fs::write(base.join("inside.cube"), identity_2x2x2()).unwrap();
        std::os::unix::fs::symlink(dir.join("outside.cube"), base.join("escape.cube")).unwrap();
        std::os::unix::fs::symlink(base.join("inside.cube"), base.join("alias.cube")).unwrap();
        assert!(read_cube_under(&base, "escape.cube").unwrap_err().contains("outside the Tonemapping folder"));
        assert!(read_cube_under(&base, "alias.cube").is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn lut_shader_composes_cleanly() {
        let modules = vec![
            (
                "embedded://bevy_core_pipeline/fullscreen_vertex_shader.wesl".into(),
                "struct FullscreenVertexOutput { @builtin(position) position: vec4<f32>, @location(0) uv: vec2<f32> }".into(),
            ),
            ("embedded://nvforever/lut.wesl".into(), include_str!("lut.wesl").into()),
        ];
        let wgsl = crate::mesh_blend_shader_tests::compose(&modules, "embedded://nvforever/lut.wesl", &[]);
        assert!(wgsl.contains("textureSampleLevel"), "composed lut.wesl missing textureSampleLevel");
    }
}
