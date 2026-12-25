//! Typed extra data retained from the same NIF decode used to prepare a model.

use fnv_nif::{NifFile, Struct, scene::Decoded};
use bevy::platform::collections::HashMap;

#[derive(Debug, Clone, Default)]
pub struct NifExtraData {
    root: ExtraValues,
    nodes: HashMap<String, ExtraValues>,
}

#[derive(Debug, Clone, Default)]
struct ExtraValues {
    strings: HashMap<String, String>,
    floats: HashMap<String, f32>,
    ints: HashMap<String, i32>,
}

impl ExtraValues {
    fn read(&mut self, object: &Struct, decoded: &Decoded) {
        for &reference in object.refs("extra_data").unwrap_or_default() {
            let Some(extra) = decoded.get(reference) else {
                continue;
            };
            let Some(name) = extra.text("name") else {
                continue;
            };
            let block = reference as usize;
            if decoded.is_a(block, "NiStringExtraData") {
                if let Some(value) = extra.text("string_data") {
                    self.strings
                        .entry(name.to_owned())
                        .or_insert_with(|| value.to_owned());
                }
            } else if decoded.is_a(block, "NiFloatExtraData") {
                if let Some(value) = extra.float("float_data") {
                    self.floats.entry(name.to_owned()).or_insert(value);
                }
            } else if decoded.is_a(block, "NiIntegerExtraData") {
                if let Some(value) = extra.int("integer_data") {
                    // The schema stores a u32; the visual API exposes its signed bits.
                    self.ints.entry(name.to_owned()).or_insert(value as i32);
                }
            }
        }
    }
}

impl NifExtraData {
    /// Names match the file exactly. The first typed value for a name wins in
    /// block/reference order, or footer order when looking up file-level data.
    pub fn from_decoded(file: &NifFile, decoded: &Decoded) -> Self {
        let mut data = Self::default();
        for root in file.footer.roots.iter().filter_map(|&r| decoded.get(r)) {
            data.root.read(root, decoded);
        }
        for (index, block) in decoded.blocks.iter().enumerate() {
            let Ok(object) = block else { continue };
            if !decoded.is_a(index, "NiObjectNET")
                || object.refs("extra_data").is_none_or(<[_]>::is_empty)
            {
                continue;
            }
            if let Some(name) = object.text("name").filter(|n| !n.is_empty()) {
                data.nodes
                    .entry(name.to_owned())
                    .or_default()
                    .read(object, decoded);
            }
        }
        data
    }

    fn values(&self, node: Option<&str>) -> Option<&ExtraValues> {
        node.map_or(Some(&self.root), |name| self.nodes.get(name))
    }

    pub fn string_data(&self, node: Option<&str>, name: &str) -> Option<&str> {
        self.values(node)?.strings.get(name).map(String::as_str)
    }

    pub fn float_data(&self, node: Option<&str>, name: &str) -> Option<f32> {
        self.values(node)?.floats.get(name).copied()
    }

    pub fn int_data(&self, node: Option<&str>, name: &str) -> Option<i32> {
        self.values(node)?.ints.get(name).copied()
    }
}
