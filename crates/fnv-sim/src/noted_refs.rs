//! The world's changed references behind one door, so that a save can be copied ahead.
//!
//! A save copies every changed reference in one frame: 22,000 of them late in a game, 8 to
//! 9 ms. [`NotedRefs::copy_chunk`] makes that copy a few hundred at a time in the frames
//! before, and at the save only what was written since is copied again [design].
//!
//! That is only right if no write goes unnoticed, so the compiler is made to see to it. The
//! map is a private field of a module that holds nothing else: `world.rs`, its parent, can
//! read it (`Deref`) and has no `&mut` to it but through the methods here, and each of them
//! notes the reference before it hands it out. There is no `DerefMut`. The `&mut RefState`
//! they give borrows the whole map, so no chunk can be copied between the note and the end
//! of the write. A [`RefState`] has no cell that could change behind a `&`
//! ([`_NOTHING_CHANGES_BEHIND_A_SHARED_BORROW`]).
//!
//! Do not add a method that gives out `&mut` without noting it.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::{Bound, Deref};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use super::RefState;
use crate::form::{FormId, FormMap};

/// Once the whole table has been visited, references written since are copied again ahead of
/// the save only when there are more than this: the people walking about are written every
/// frame, and copying them again each frame would be work for nothing.
const WRITTEN_MOST: usize = 2048;

/// A `Cell` or `RefCell` in a [`RefState`] would let it change with no `&mut`, unnoticed
/// here. Neither is `RefUnwindSafe`, so adding one stops the build at this line.
const _NOTHING_CHANGES_BEHIND_A_SHARED_BORROW: fn() = || {
    fn no_cell<T: std::panic::RefUnwindSafe>() {}
    no_cell::<RefState>();
};

/// A created reference that was deleted: a save keeps its FormID and base form only (as in
/// [`super::World::snapshot`]).
fn gone(id: FormId, s: &RefState) -> bool {
    id.is_dynamic() && s.deleted()
}

#[derive(Default)]
pub(super) struct NotedRefs {
    map: FormMap<RefState>,
    /// The copy being prepared for the next save, if one is.
    ahead: Mutex<Option<Ahead>>,
    /// How the last save's copy was made, when some of it was prepared.
    report: Mutex<Option<CopyReport>>,
}

/// A save's copy in the making.
#[derive(Default)]
struct Ahead {
    copy: BTreeMap<FormId, RefState>,
    /// Every reference up to here, in FormID order, has been visited.
    upto: Option<FormId>,
    /// Of the visited ones, those reached for writing, made or taken away since: their
    /// copies are old.
    written: BTreeSet<FormId>,
    check: bool,
    chunks: u32,
    visited: usize,
    longest: Duration,
}

/// How a save's copy of the changed references came about ([`super::World::take_copy_report`]).
#[derive(Debug, Default)]
pub struct CopyReport {
    /// Chunks copied in the frames before the save, the references in them and the longest.
    pub chunks: u32,
    pub ahead: usize,
    pub longest_chunk: Duration,
    /// Copied at the save: those no chunk had reached, and those written since theirs.
    pub unreached: usize,
    pub written: usize,
    /// What finishing the prepared copy took at the save, and, when both were made, the
    /// full copy.
    pub at_save: Duration,
    pub full: Option<Duration>,
    /// References in the save.
    pub refs: usize,
    /// The prepared copy did not hold as many references as the world has to save: the full
    /// one was saved.
    pub miscounted: bool,
    /// The prepared copy and the full one, when both were made.
    both: Option<Box<[BTreeMap<FormId, RefState>; 2]>>,
}

impl CopyReport {
    /// Whether the prepared copy is written byte for byte as the full one: how many bytes
    /// they are, or where they first differ. `None` when only one was made. It writes both
    /// as a save does, some tens of ms: not for the main thread.
    pub fn compare(&self) -> Option<Result<usize, String>> {
        let [prepared, full] = &**self.both.as_ref()?;
        Some(same_bytes(prepared, full))
    }
}

fn same_bytes(prepared: &BTreeMap<FormId, RefState>, full: &BTreeMap<FormId, RefState>) -> Result<usize, String> {
    let mut bytes = 0;
    if let Some(id) = prepared.keys().find(|id| !full.contains_key(id)) {
        return Err(format!("{id} is in the prepared copy only"));
    }
    for (id, f) in full {
        let Some(p) = prepared.get(id) else { return Err(format!("{id} is in the full copy only")) };
        let (p, f) = (serde_json::to_string(p), serde_json::to_string(f));
        match (p, f) {
            (Ok(p), Ok(f)) if p == f => bytes += f.len(),
            (Ok(p), Ok(f)) => return Err(format!("{id} is {p} in the prepared copy and {f} in the full one")),
            (p, f) => return Err(format!("{id} cannot be written: {:?} {:?}", p.err(), f.err())),
        }
    }
    Ok(bytes)
}

impl Deref for NotedRefs {
    type Target = FormMap<RefState>;
    fn deref(&self) -> &FormMap<RefState> {
        &self.map
    }
}

impl FromIterator<(FormId, RefState)> for NotedRefs {
    fn from_iter<T: IntoIterator<Item = (FormId, RefState)>>(refs: T) -> Self {
        NotedRefs { map: refs.into_iter().collect(), ..Default::default() }
    }
}

impl NotedRefs {
    /// `id` is about to be written, made or taken away. One no chunk has reached yet needs no
    /// note: the chunk that reaches it, or the save, reads it as it is then.
    fn note(&mut self, id: FormId) {
        if let Some(a) = self.ahead.get_mut().unwrap_or_else(|e| e.into_inner()) {
            if a.upto.is_some_and(|upto| id <= upto) {
                a.written.insert(id);
            }
        }
    }

    pub(super) fn get_mut(&mut self, id: &FormId) -> Option<&mut RefState> {
        self.note(*id);
        self.map.get_mut(id)
    }

    pub(super) fn insert(&mut self, id: FormId, s: RefState) {
        self.note(id);
        self.map.insert(id, s);
    }

    pub(super) fn remove(&mut self, id: &FormId) {
        self.note(*id);
        self.map.remove(id);
    }

    /// Every reference for writing: what was prepared is thrown away.
    pub(super) fn all_mut(&mut self) -> impl Iterator<Item = (&FormId, &mut RefState)> {
        self.forget_ahead();
        self.map.iter_mut()
    }

    pub(super) fn forget_ahead(&mut self) {
        *self.ahead.get_mut().unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// Copy up to `most` more references for the next save, in the order of `order` (every
    /// FormID in the map). With `check` the save makes the full copy too, saves that one and
    /// keeps both for [`CopyReport::compare`].
    pub(super) fn copy_chunk(&mut self, order: &BTreeSet<FormId>, most: usize, check: bool) {
        let start = Instant::now();
        let NotedRefs { map, ahead, .. } = self;
        let a = ahead.get_mut().unwrap_or_else(|e| e.into_inner()).get_or_insert_default();
        a.check = check;
        let mut n = a.advance(map, order, most);
        if n == 0 && a.written.len() > WRITTEN_MOST {
            while n < most {
                let Some(id) = a.written.pop_first() else { break };
                a.copy_again(map, id);
                n += 1;
            }
        }
        if n > 0 {
            a.chunks += 1;
            a.visited += n;
            a.longest = a.longest.max(start.elapsed());
        }
    }

    /// The references a save holds, as they are now: all but those of `transient` and the
    /// created ones that are gone. What was prepared is used up; `left_out` counts those of
    /// the map that are in neither, when something was.
    pub(super) fn for_save(&self, order: &BTreeSet<FormId>, transient: &BTreeSet<FormId>, left_out: impl FnOnce() -> usize) -> BTreeMap<FormId, RefState> {
        let ahead = self.ahead.lock().unwrap_or_else(|e| e.into_inner()).take();
        let mut report = None;
        let refs = match ahead {
            None => self.full_copy(order, transient),
            Some(mut a) => {
                let start = Instant::now();
                let unreached = a.advance(&self.map, order, usize::MAX);
                let written = std::mem::take(&mut a.written);
                for &id in &written {
                    a.copy_again(&self.map, id);
                }
                for id in transient {
                    a.copy.remove(id);
                }
                let prepared = a.copy;
                let at_save = start.elapsed();
                // Cheap, and always looked at: a copy that lost or kept one too many is
                // never saved.
                let left_out = left_out();
                let miscounted = prepared.len() + left_out != self.map.len();
                if miscounted {
                    tracing::error!("save: the copy prepared ahead holds {} references, {} of {} were to be saved: a full copy is saved instead", prepared.len(), self.map.len().saturating_sub(left_out), self.map.len());
                }
                let mut r = CopyReport { chunks: a.chunks, ahead: a.visited, longest_chunk: a.longest, unreached, written: written.len(), at_save, refs: prepared.len(), miscounted, ..Default::default() };
                let refs = if a.check || miscounted {
                    let start = Instant::now();
                    let full = self.full_copy(order, transient);
                    r.full = Some(start.elapsed());
                    r.both = a.check.then(|| Box::new([prepared, full.clone()]));
                    full
                } else {
                    prepared
                };
                report = Some(r);
                refs
            }
        };
        *self.report.lock().unwrap_or_else(|e| e.into_inner()) = report;
        refs
    }

    pub(super) fn take_report(&mut self) -> Option<CopyReport> {
        self.report.get_mut().unwrap_or_else(|e| e.into_inner()).take()
    }

    /// The copy made in one go.
    fn full_copy(&self, order: &BTreeSet<FormId>, transient: &BTreeSet<FormId>) -> BTreeMap<FormId, RefState> {
        // `order` is sorted already: let BTreeMap bulk-load it instead of sorting large,
        // cloned RefStates. Leaving some out loses the iterator's exact size hint.
        let mut refs = Vec::with_capacity(self.map.len());
        refs.extend(order.iter().map(|&id| (id, &self.map[&id])).filter(|(id, s)| !transient.contains(id) && !gone(*id, s)).map(|(id, s)| (id, s.clone())));
        refs.into_iter().collect()
    }
}

impl Ahead {
    /// Copy the next `most` references of `order`; how many there were.
    fn advance(&mut self, map: &FormMap<RefState>, order: &BTreeSet<FormId>, most: usize) -> usize {
        let from = self.upto.map_or(Bound::Unbounded, Bound::Excluded);
        let mut n = 0;
        for &id in order.range((from, Bound::Unbounded)).take(most) {
            self.copy_again(map, id);
            self.upto = Some(id);
            n += 1;
        }
        n
    }

    /// Bring the copy of `id` in line with what it is now.
    fn copy_again(&mut self, map: &FormMap<RefState>, id: FormId) {
        match map.get(&id).filter(|s| !gone(id, s)) {
            Some(s) => self.copy.insert(id, s.clone()),
            None => self.copy.remove(&id),
        };
    }
}

/// Here, inside the door, a write can be made that nothing noted: what the checks do then.
#[cfg(test)]
mod tests {
    use super::*;
    use crate::{FormStore, RefTable, SimConfig, World};

    fn ten() -> (NotedRefs, BTreeSet<FormId>, BTreeSet<FormId>) {
        let (mut forms, placed) = (FormStore::default(), RefTable::default());
        let item = FormId(0x100);
        forms.sigs.insert(item, *b"MISC");
        let mut w = World::new(&forms, &placed, SimConfig::default());
        let refs: NotedRefs = (0..10).map(|i| {
            let id = w.place(item, None, [i as f32; 3], [0.0; 3], 1).unwrap();
            (id, w.peek(id).unwrap().clone())
        }).collect();
        let order = refs.keys().copied().collect();
        (refs, order, BTreeSet::new())
    }

    #[test]
    fn an_unnoticed_write_is_found_and_the_full_copy_is_saved() {
        let (mut refs, order, none) = ten();
        let id = *order.iter().nth(4).unwrap();
        refs.copy_chunk(&order, 100, true);
        refs.map.get_mut(&id).unwrap().pos = [77.0; 3];
        let saved = refs.for_save(&order, &none, || 0);
        assert_eq!(saved[&id].pos, [77.0; 3]);
        let wrong = refs.take_report().unwrap().compare().unwrap().unwrap_err();
        assert!(wrong.starts_with(&id.to_string()) && wrong.contains("77"), "{wrong}");
        // The same write by the door is copied again.
        refs.copy_chunk(&order, 100, true);
        refs.get_mut(&id).unwrap().pos = [78.0; 3];
        assert_eq!(refs.for_save(&order, &none, || 0)[&id].pos, [78.0; 3]);
        assert!(refs.take_report().unwrap().compare().unwrap().is_ok());
    }

    #[test]
    fn a_copy_of_the_wrong_size_is_never_saved() {
        let (mut refs, mut order, none) = ten();
        let id = *order.iter().nth(4).unwrap();
        refs.copy_chunk(&order, 100, false);
        refs.map.remove(&id);
        order.remove(&id);
        let saved = refs.for_save(&order, &none, || 0);
        assert!(saved.len() == 9 && !saved.contains_key(&id));
        assert!(refs.take_report().unwrap().miscounted);
    }
}
