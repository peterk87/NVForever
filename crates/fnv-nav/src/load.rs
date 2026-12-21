//! Every NAVM and NAVI record of a load order, the last definition of each navmesh
//! winning (as for every other record; docs/spec-notes/navmesh.md §2).

use crate::record::{read_navi, read_navm, NavInfoMap, NavMeshRecord};
use fnv_esm::raw::{group_type, visit_records};
use fnv_esm::{GroupHeader, LoadOrder, Record};
use rayon::prelude::*;
use std::collections::BTreeMap;

/// The navmesh records of a load order.
#[derive(Debug, Default)]
pub struct NavRecords {
    /// Winning definition of every navmesh, by load-order FormID. Deleted winners are
    /// left out (and counted).
    pub navmeshes: BTreeMap<u32, NavMeshRecord>,
    /// The cell whose children group stores each navmesh's winning definition.
    pub stored_in: BTreeMap<u32, u32>,
    /// NAVI records, in load order.
    pub info_maps: Vec<NavInfoMap>,
    /// How many NAVM definitions each plugin holds (index = load-order index).
    pub definitions: Vec<usize>,
    /// Winning definitions with the Deleted flag.
    pub deleted: usize,
    /// Records that could not be read (FormID, message).
    pub errors: Vec<(u32, String)>,
}

/// Resolve the cell owning a NAVM's innermost cell subgroup.
pub fn navm_containing_cell(lo: &LoadOrder, plugin: usize, stack: &[&GroupHeader]) -> Option<u32> {
    stack
        .iter()
        .rev()
        .find(|group| {
            matches!(
                group.group_type,
                group_type::CELL_PERSISTENT_CHILDREN
                    | group_type::CELL_TEMPORARY_CHILDREN
                    | group_type::CELL_VISIBLE_DISTANT_CHILDREN
            )
        })
        .and_then(|group| lo.to_global(plugin, group.label_u32()))
}

impl NavRecords {
    /// Read every NAVM and NAVI record of the load order (in parallel; deterministic).
    pub fn read(lo: &LoadOrder) -> NavRecords {
        // (plugin, record, the cell group it is in)
        let mut found: Vec<(usize, &Record, Option<u32>)> = Vec::new();
        let mut navi: Vec<(usize, &Record)> = Vec::new();
        for (pi, p) in lo.plugins.iter().enumerate() {
            visit_records(&p.nodes[1..], &mut |r, stack: &[&GroupHeader]| match &r.header.sig {
                b"NAVM" => {
                    let cell = navm_containing_cell(lo, pi, stack);
                    found.push((pi, r, cell));
                }
                b"NAVI" => navi.push((pi, r)),
                _ => {}
            });
        }
        let mut out = NavRecords { definitions: vec![0; lo.plugins.len()], ..Default::default() };
        for &(pi, _, _) in &found {
            out.definitions[pi] += 1;
        }
        // The winner of each FormID: the last definition in load order.
        let mut winner: BTreeMap<u32, usize> = BTreeMap::new();
        for (i, &(pi, r, _)) in found.iter().enumerate() {
            if let Some(g) = lo.to_global(pi, r.header.form_id) {
                winner.insert(g, i);
            }
        }
        let read: Vec<(u32, Option<u32>, Result<NavMeshRecord, String>)> = winner
            .par_iter()
            .map(|(&g, &i)| {
                let (pi, r, cell) = found[i];
                (g, cell, read_navm(lo, pi, r))
            })
            .collect();
        for (g, cell, res) in read {
            match res {
                Ok(m) if m.deleted() => out.deleted += 1,
                Ok(m) => {
                    if let Some(c) = cell {
                        out.stored_in.insert(g, c);
                    }
                    out.navmeshes.insert(g, m);
                }
                Err(e) => out.errors.push((g, e)),
            }
        }
        for (pi, r) in navi {
            match read_navi(lo, pi, r) {
                Ok(m) => out.info_maps.push(m),
                Err(e) => out.errors.push((lo.to_global(pi, r.header.form_id).unwrap_or(0), e)),
            }
        }
        out
    }
}

/// A placed reference, its cell and its base.
pub(crate) type Placed = (u32, u32, u32);

#[derive(Default)]
pub(crate) struct ObjectRefs {
    pub doors: Vec<Placed>,
    pub obstacles: Vec<Placed>,
}

// REFR.NAME is normally a FormID. Fields::formid reads the first NAME and
// accepts only a complete decode. Keep visiting even after finding all three
// fields so malformed tails reject a record just as Fields::new does.
fn ref_fields(rec: &Record) -> Option<(u32, bool, bool)> {
    let mut first = None;
    let mut teleport = false;
    let mut parent = false;
    rec.visit_subrecords(|sig, bytes| match sig {
        b"NAME" if first.is_none() => first = Some(<[u8; 4]>::try_from(bytes).ok()),
        b"XTEL" => teleport = true,
        b"XESP" => parent = true,
        _ => {}
    }).ok()?;
    Some((u32::from_le_bytes(first??), teleport, parent))
}

/// Both kinds of object need the same winner and NAME. Scan the references
/// in reference ID order for locality and keep that order in both lists.
pub(crate) fn object_refs(lo: &LoadOrder, schema: &fnv_esm::Schema, ix: &fnv_world::WorldIndex) -> ObjectRefs {
    use fnv_esm::schema::{Prim, TypeDef};
    use fnv_world::fields::{global, winner, Fields};
    use fnv_world::placed::ref_flags::{DELETED, INITIALLY_DISABLED};

    let formid = schema.lookup(b"REFR", b"NAME")
        .is_some_and(|d| matches!(schema.resolve(&d.ty), TypeDef::Prim(Prim::FormId)));
    let mut ids: Vec<_> = ix.refs.iter().filter(|(_, e)| &e.sig == b"REFR").map(|(&r, e)| (r, e.cell)).collect();
    ids.sort_unstable();
    let hits: Vec<_> = ids.par_iter().filter_map(|&(r, cell)| {
        let (pi, rec) = winner(lo, r)?;
        let (base, teleport, parent) = if formid && &rec.header.sig == b"REFR" {
            let (local, teleport, parent) = ref_fields(rec)?;
            (global(lo, pi, local)?, teleport, parent)
        } else {
            let f = Fields::new(rec, pi, schema).ok()?;
            (f.formid(b"NAME", lo)?, f.raw(b"XTEL").is_some(), f.raw(b"XESP").is_some())
        };
        let b = winner(lo, base)?.1;
        let door = &b.header.sig == b"DOOR" && !teleport;
        let obstacle = rec.header.flags & DELETED == 0
            && (rec.header.flags & INITIALLY_DISABLED != 0 || parent)
            && schema.header_flag(&b.header.sig, crate::obstacles::OBSTACLE_FLAG)
                .is_some_and(|m| b.header.flags & m != 0);
        (door || obstacle).then_some(((r, cell, base), door, obstacle))
    }).collect();

    let mut refs = ObjectRefs::default();
    for (placed, door, obstacle) in hits {
        if door {
            refs.doors.push(placed);
        }
        if obstacle {
            refs.obstacles.push(placed);
        }
    }
    refs
}

#[cfg(test)]
mod ref_tests {
    use super::*;
    use fnv_esm::RecordHeader;

    fn reference(raw: &[u8]) -> Record {
        Record {
            header: RecordHeader {
                sig: *b"REFR", data_size: raw.len() as u32, flags: 0, form_id: 3,
                vc_info: 0, form_version: 15, vc_info2: 0,
            },
            raw: raw.to_vec().into(),
            offset: 0,
        }
    }

    #[test]
    fn placed_object_filter_reads_first_name_and_requires_a_complete_record() {
        let valid = b"NAME\x04\0\x55\x44\x33\x22";
        assert_eq!(ref_fields(&reference(valid)), Some((0x22334455, false, false)));
        let both = b"XESP\0\0NAME\x04\0\x11\0\0\0NAME\0\0XTEL\0\0";
        assert_eq!(ref_fields(&reference(both)), Some((17, true, true)));
        for bad in [b"".as_slice(), b"NAME\0\0NAME\x04\0\x01\0\0\0", b"NAME\x05\0\x01\0\0\0\0",
                    b"NAME\x04\0\x11\0\0\0XTEL\0\0XESP\0\0!"] {
            assert_eq!(ref_fields(&reference(bad)), None);
        }
    }
}
