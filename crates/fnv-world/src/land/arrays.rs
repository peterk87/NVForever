//! Read the dense LAND arrays directly into their destination vectors [design].
//! The loaded schema supplies all strides and offsets. Accept only the scalar
//! and array shapes below, with no optional members and exact consumption.
//! The caller keeps the general JSON decoder for every other layout or size.

use super::{heights_from_vhgt, SIDE};
use fnv_esm::schema::{Prim, TypeDef};
use fnv_esm::{Schema, Subrecord};

fn item<'a>(schema: &'a Schema, ty: &'a TypeDef, len: Option<usize>) -> Option<&'a TypeDef> {
    match schema.resolve(ty) {
        TypeDef::Array { elem, count, prefix: None } if *count == len => Some(schema.resolve(elem)),
        _ => None,
    }
}

fn grid_item<'a>(schema: &'a Schema, ty: &'a TypeDef) -> Option<&'a TypeDef> {
    item(schema, item(schema, ty, Some(SIDE))?, Some(SIDE))
}

#[derive(Clone, Copy)]
enum Column {
    Number(Prim),
    Steps,
}

impl Column {
    fn width(self, schema: &Schema, ty: &TypeDef) -> Option<usize> {
        match self {
            Self::Number(p) => match schema.resolve(ty) {
                TypeDef::Prim(actual) if *actual == p => p.size(),
                _ => None,
            },
            Self::Steps => matches!(grid_item(schema, ty)?, TypeDef::Prim(Prim::I8)).then_some(SIDE * SIDE),
        }
    }
}

/// Named, required columns in any order, plus fixed byte padding. Every
/// accepted column consumes at least one byte. No partial reads or unions.
fn layout<const N: usize>(
    schema: &Schema,
    ty: &TypeDef,
    columns: [(&str, Column); N],
) -> Option<(usize, [usize; N])> {
    let TypeDef::Struct(fields) = schema.resolve(ty) else { return None };
    let mut offsets = [None; N];
    let mut stride = 0usize;
    for field in fields {
        if field.optional {
            return None;
        }
        let width = if let Some(i) = columns.iter().position(|(name, _)| *name == field.name) {
            if offsets[i].replace(stride).is_some() {
                return None;
            }
            columns[i].1.width(schema, &field.ty)?
        } else {
            let TypeDef::Array { elem, count: Some(n), prefix: None } = schema.resolve(&field.ty) else { return None };
            if !matches!(schema.resolve(elem), TypeDef::Prim(Prim::U8)) {
                return None;
            }
            *n
        };
        stride = stride.checked_add(width)?;
    }
    offsets.iter().all(Option::is_some).then(|| (stride, offsets.map(Option::unwrap)))
}

fn float(bytes: &[u8], offset: usize) -> Option<f32> {
    // A non-finite number becomes JSON null, so it fails crate::fields::num.
    let v = f32::from_le_bytes(bytes.get(offset..)?.first_chunk().copied()?);
    v.is_finite().then_some(v)
}

pub(super) fn heights(schema: &Schema, record: &[u8; 4], sub: &Subrecord) -> Option<Vec<f32>> {
    let ty = &schema.lookup(record, &sub.sig)?.ty;
    let (stride, [offset, steps]) = layout(schema, ty, [("offset", Column::Number(Prim::F32)), ("height_data", Column::Steps)])?;
    if sub.data.len() != stride {
        return None;
    }
    let offset = float(&sub.data, offset)?;
    let steps = sub.data[steps..steps + SIDE * SIDE].iter().map(|&v| v as i8).collect::<Vec<_>>();
    Some(heights_from_vhgt(offset, &steps))
}

pub(super) fn triples<T>(
    schema: &Schema,
    record: &[u8; 4],
    sub: &Subrecord,
    names: [&str; 3],
    mut convert: impl FnMut([u8; 3]) -> T,
) -> Option<Vec<T>> {
    let ty = grid_item(schema, &schema.lookup(record, &sub.sig)?.ty)?;
    let (stride, indices) = layout(schema, ty, names.map(|n| (n, Column::Number(Prim::U8))))?;
    if sub.data.len() != stride.checked_mul(SIDE * SIDE)? {
        return None;
    }
    Some(sub.data.chunks_exact(stride).map(|row| convert(indices.map(|i| row[i]))).collect())
}

/// Validate before appending so fallback never sees a partial layer.
pub(super) fn alpha(schema: &Schema, record: &[u8; 4], sub: &Subrecord, out: &mut Vec<(u16, f32)>) -> Option<()> {
    if sub.data.is_empty() {
        return None;
    }
    let ty = item(schema, &schema.lookup(record, &sub.sig)?.ty, None)?;
    let (stride, [pos, opacity]) = layout(schema, ty, [("position", Column::Number(Prim::U16)), ("opacity", Column::Number(Prim::F32))])?;
    let rows = sub.data.chunks_exact(stride);
    if !rows.remainder().is_empty() {
        return None;
    }
    out.reserve(rows.len());
    out.extend(rows.filter_map(|row| {
        let p = u16::from_le_bytes(row[pos..].first_chunk().copied()?);
        Some((p, float(row, opacity)?))
    }));
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn schema() -> Schema {
        Schema::load_dir(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../schemas/fnv")).unwrap()
    }

    fn sub(sig: &[u8; 4], data: Vec<u8>) -> Subrecord {
        Subrecord { sig: *sig, data, extended: false }
    }

    #[test]
    fn height_steps_are_signed_and_exact_sizes_are_required() {
        let schema = schema();
        let mut data = 0.125f32.to_le_bytes().to_vec();
        let steps: Vec<_> = (0..SIDE * SIDE).map(|i| ((i % 13) as i8) - 6).collect();
        data.extend(steps.iter().map(|&x| x as u8));
        data.extend([7, 8, 9]);
        let mut h = sub(b"VHGT", data);
        assert_eq!(heights(&schema, b"LAND", &h), Some(heights_from_vhgt(0.125, &steps)));
        h.data.push(1);
        assert!(heights(&schema, b"LAND", &h).is_none());
        h.data.pop();
        h.data[..4].copy_from_slice(&f32::NAN.to_le_bytes());
        assert!(heights(&schema, b"LAND", &h).is_none());
        h.data[..4].copy_from_slice(&0.0f32.to_le_bytes());
        h.data.pop();
        assert!(heights(&schema, b"LAND", &h).is_none());
    }

    #[test]
    fn colors_and_signed_normals_follow_the_loaded_schema() {
        let mut schema = schema();
        let data = [7, 128, 255].repeat(SIDE * SIDE);
        let mut c = sub(b"VCLR", data.clone());
        let n = sub(b"VNML", data);
        let read = |s: &Schema, c: &Subrecord| triples(s, b"LAND", c, ["red", "green", "blue"], std::convert::identity);
        assert_eq!(read(&schema, &c).unwrap(), vec![[7, 128, 255]; SIDE * SIDE]);
        assert_eq!(triples(&schema, b"LAND", &n, ["x", "y", "z"], |v| v.map(|b| b as i8)).unwrap(), vec![[7, -128, -1]; SIDE * SIDE]);
        c.data.push(1);
        assert!(read(&schema, &c).is_none());
        c.data.pop();
        let TypeDef::Struct(fields) = schema.types.get_mut("RGB8").unwrap() else { panic!() };
        fields.reverse();
        assert_eq!(read(&schema, &c).unwrap(), vec![[255, 128, 7]; SIDE * SIDE]);
        let TypeDef::Struct(fields) = schema.types.get_mut("RGB8").unwrap() else { panic!() };
        fields.last_mut().unwrap().optional = true;
        schema.validate().unwrap();
        assert!(read(&schema, &c).is_none());
    }

    #[test]
    fn alpha_skips_nonfinite_values_and_never_appends_partial_rows() {
        let mut schema = schema();
        let mut a = sub(b"VTXT", Vec::new());
        let mut out = vec![(19, 0.25)];
        for (index, value) in [0.75f32, f32::INFINITY, f32::NAN, -0.0].into_iter().enumerate() {
            a.data.extend((256 + index as u16).to_le_bytes());
            a.data.extend([128, 255]);
            a.data.extend(value.to_le_bytes());
        }
        assert!(alpha(&schema, b"LAND", &a, &mut out).is_some());
        assert_eq!(out, [(19, 0.25), (256, 0.75), (259, -0.0)]);
        assert_eq!(out[2].1.to_bits(), (-0.0f32).to_bits());
        a.data.push(0);
        assert!(alpha(&schema, b"LAND", &a, &mut out).is_none());
        a.data.pop();
        let TypeDef::Struct(fields) = schema.types.get_mut("LandAlphaCell").unwrap() else { panic!() };
        fields[0].ty = TypeDef::Prim(Prim::I16);
        assert!(alpha(&schema, b"LAND", &a, &mut out).is_none());
        assert_eq!(out.len(), 3);
    }
}
