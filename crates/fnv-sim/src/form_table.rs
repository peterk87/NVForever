//! [`FormTable`]: what is known of each of many forms, walked in FormID order as a
//! [`BTreeMap`] is and quick to ask for one.
//!
//! The runtime tables (the extras of every reference, the quests, the AI's actors) are
//! asked for one record thousands of times a frame and gone over whole now and then. With
//! thousands of records a tree takes four steps to find one, each a guess the processor
//! gets wrong [measured: 2026-12-24, 5% of the game's main thread went into those steps].
//! Here a record is one step away, and the order is kept beside it. A record stays where
//! it is while others come and go, so a growing table never copies them.

use crate::form::{FormId, FormMap};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::{btree_set, hash_map, BTreeMap, BTreeSet};

#[derive(Clone)]
pub struct FormTable<T> {
    /// Holds a record for each of `ids`, and for no other.
    records: FormMap<Box<T>>,
    ids: BTreeSet<FormId>,
}

impl<T> Default for FormTable<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T: std::fmt::Debug> std::fmt::Debug for FormTable<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_map().entries(self).finish()
    }
}

impl<T: PartialEq> PartialEq for FormTable<T> {
    fn eq(&self, other: &Self) -> bool {
        self.records == other.records
    }
}

impl<T> FormTable<T> {
    pub fn new() -> Self {
        Self { records: FormMap::default(), ids: BTreeSet::new() }
    }

    #[inline]
    pub fn get(&self, id: &FormId) -> Option<&T> {
        self.records.get(id).map(|record| &**record)
    }

    #[inline]
    pub fn get_mut(&mut self, id: &FormId) -> Option<&mut T> {
        self.records.get_mut(id).map(|record| &mut **record)
    }

    #[inline]
    pub fn contains_key(&self, id: &FormId) -> bool {
        self.records.contains_key(id)
    }

    pub fn len(&self) -> usize {
        self.records.len()
    }

    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    pub fn insert(&mut self, id: FormId, record: T) -> Option<T> {
        match self.records.entry(id) {
            hash_map::Entry::Occupied(mut there) => Some(std::mem::replace(&mut **there.get_mut(), record)),
            hash_map::Entry::Vacant(free) => {
                self.ids.insert(id);
                free.insert(Box::new(record));
                None
            }
        }
    }

    pub fn remove(&mut self, id: &FormId) -> Option<T> {
        let record = self.records.remove(id)?;
        self.ids.remove(id);
        Some(*record)
    }

    pub fn clear(&mut self) {
        self.records.clear();
        self.ids.clear();
    }

    /// Asks about them in FormID order.
    pub fn retain(&mut self, mut keep: impl FnMut(&FormId, &mut T) -> bool) {
        let records = &mut self.records;
        self.ids.retain(|id| {
            let stays = records.get_mut(id).is_some_and(|record| keep(id, record));
            if !stays {
                records.remove(id);
            }
            stays
        });
    }

    pub fn entry(&mut self, id: FormId) -> Entry<'_, T> {
        match self.records.entry(id) {
            hash_map::Entry::Occupied(there) => Entry::Occupied(OccupiedEntry(there)),
            hash_map::Entry::Vacant(free) => Entry::Vacant(VacantEntry { free, ids: &mut self.ids }),
        }
    }

    /// The IDs, in order.
    pub fn ids(&self) -> &BTreeSet<FormId> {
        &self.ids
    }

    pub fn keys(&self) -> btree_set::Iter<'_, FormId> {
        self.ids.iter()
    }

    pub fn iter(&self) -> Iter<'_, T> {
        Iter { ids: self.ids.iter(), records: &self.records }
    }

    pub fn values(&self) -> impl DoubleEndedIterator<Item = &T> + ExactSizeIterator + Clone + '_ {
        self.iter().map(|(_, record)| record)
    }

    /// In FormID order too, which takes sorting them: not for every frame of a big table.
    pub fn iter_mut(&mut self) -> std::vec::IntoIter<(&FormId, &mut T)> {
        let mut all: Vec<(&FormId, &mut T)> = self.records.iter_mut().map(|(id, record)| (id, &mut **record)).collect();
        all.sort_unstable_by_key(|(id, _)| **id);
        all.into_iter()
    }

    /// As [`FormTable::iter_mut`].
    pub fn values_mut(&mut self) -> impl DoubleEndedIterator<Item = &mut T> + ExactSizeIterator + '_ {
        self.iter_mut().map(|(_, record)| record)
    }

    pub fn to_map(&self) -> BTreeMap<FormId, T>
    where
        T: Clone,
    {
        self.iter().map(|(&id, record)| (id, record.clone())).collect()
    }
}

pub struct Iter<'a, T> {
    ids: btree_set::Iter<'a, FormId>,
    records: &'a FormMap<Box<T>>,
}

impl<T> Clone for Iter<'_, T> {
    fn clone(&self) -> Self {
        Self { ids: self.ids.clone(), records: self.records }
    }
}

impl<'a, T> Iterator for Iter<'a, T> {
    type Item = (&'a FormId, &'a T);

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        self.ids.next().map(|id| (id, &*self.records[id]))
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.ids.size_hint()
    }
}

impl<T> DoubleEndedIterator for Iter<'_, T> {
    fn next_back(&mut self) -> Option<Self::Item> {
        self.ids.next_back().map(|id| (id, &*self.records[id]))
    }
}

impl<T> ExactSizeIterator for Iter<'_, T> {}

impl<'a, T> IntoIterator for &'a FormTable<T> {
    type Item = (&'a FormId, &'a T);
    type IntoIter = Iter<'a, T>;

    fn into_iter(self) -> Iter<'a, T> {
        self.iter()
    }
}

impl<'a, T> IntoIterator for &'a mut FormTable<T> {
    type Item = (&'a FormId, &'a mut T);
    type IntoIter = std::vec::IntoIter<(&'a FormId, &'a mut T)>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter_mut()
    }
}

impl<T> std::ops::Index<&FormId> for FormTable<T> {
    type Output = T;

    fn index(&self, id: &FormId) -> &T {
        &self.records[id]
    }
}

impl<T> Extend<(FormId, T)> for FormTable<T> {
    fn extend<I: IntoIterator<Item = (FormId, T)>>(&mut self, all: I) {
        for (id, record) in all {
            self.insert(id, record);
        }
    }
}

impl<T> FromIterator<(FormId, T)> for FormTable<T> {
    fn from_iter<I: IntoIterator<Item = (FormId, T)>>(all: I) -> Self {
        let mut table = Self::new();
        table.extend(all);
        table
    }
}

/// Written and read as a [`BTreeMap`] is.
impl<T: Serialize> Serialize for FormTable<T> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_map(self)
    }
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for FormTable<T> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        BTreeMap::deserialize(d).map(Self::from)
    }
}

impl<T> From<BTreeMap<FormId, T>> for FormTable<T> {
    fn from(map: BTreeMap<FormId, T>) -> Self {
        let ids = map.keys().copied().collect();
        Self { records: map.into_iter().map(|(id, record)| (id, Box::new(record))).collect(), ids }
    }
}

pub enum Entry<'a, T> {
    Occupied(OccupiedEntry<'a, T>),
    Vacant(VacantEntry<'a, T>),
}

pub struct OccupiedEntry<'a, T>(hash_map::OccupiedEntry<'a, FormId, Box<T>>);

pub struct VacantEntry<'a, T> {
    free: hash_map::VacantEntry<'a, FormId, Box<T>>,
    ids: &'a mut BTreeSet<FormId>,
}

impl<'a, T> OccupiedEntry<'a, T> {
    pub fn get(&self) -> &T {
        self.0.get()
    }

    pub fn get_mut(&mut self) -> &mut T {
        self.0.get_mut()
    }

    pub fn into_mut(self) -> &'a mut T {
        self.0.into_mut()
    }
}

impl<'a, T> VacantEntry<'a, T> {
    pub fn insert(self, record: T) -> &'a mut T {
        self.ids.insert(*self.free.key());
        self.free.insert(Box::new(record))
    }
}

impl<'a, T> Entry<'a, T> {
    #[inline]
    pub fn or_insert_with(self, record: impl FnOnce() -> T) -> &'a mut T {
        match self {
            Self::Occupied(there) => there.into_mut(),
            Self::Vacant(free) => free.insert(record()),
        }
    }

    #[inline]
    pub fn or_insert(self, record: T) -> &'a mut T {
        self.or_insert_with(|| record)
    }

    #[inline]
    pub fn or_default(self) -> &'a mut T
    where
        T: Default,
    {
        self.or_insert_with(T::default)
    }

    pub fn and_modify(mut self, change: impl FnOnce(&mut T)) -> Self {
        if let Self::Occupied(there) = &mut self {
            change(there.get_mut());
        }
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 200,000 random steps on a table and on the tree it stands in for.
    #[test]
    fn it_does_what_a_tree_does() {
        let mut state = 0x9E37_79B9_7F4A_7C15_u64;
        let mut below = |n: u32| {
            state = state.wrapping_mul(0x5851_F42D_4C95_7F2D).wrapping_add(0x1405_7B7E_F767_814F);
            ((state >> 33) as u32) % n
        };
        let mut table: FormTable<u32> = FormTable::new();
        let mut tree: BTreeMap<FormId, u32> = BTreeMap::new();
        for step in 0..200_000_u32 {
            // The low bits say the plugin at times, and the player's own reference is one.
            let id = FormId(match below(3) {
                0 => below(300),
                1 => below(300) << 24 | 0x14,
                _ => 0xFF00_0000 | below(300),
            });
            match below(14) {
                0..=2 => assert_eq!(table.insert(id, step), tree.insert(id, step)),
                3..=4 => assert_eq!(table.remove(&id), tree.remove(&id)),
                5 => {
                    let (a, b) = (table.entry(id).or_default(), tree.entry(id).or_default());
                    assert_eq!(a, b);
                    (*a, *b) = (step, step);
                }
                6 => assert_eq!(table.entry(id).and_modify(|v| *v += 1).or_insert(step), tree.entry(id).and_modify(|v| *v += 1).or_insert(step)),
                7 => assert_eq!(table.get_mut(&id).map(|v| std::mem::replace(v, step)), tree.get_mut(&id).map(|v| std::mem::replace(v, step))),
                8 if step % 50 == 0 => {
                    let n = below(5) + 2;
                    let (mut a, mut b) = (Vec::new(), Vec::new());
                    table.retain(|id, v| { a.push((*id, *v)); *v += 1; id.0 % n != 0 });
                    tree.retain(|id, v| { b.push((*id, *v)); *v += 1; id.0 % n != 0 });
                    assert_eq!(a, b);
                }
                9 if step % 50 == 0 => {
                    assert!(table.iter_mut().map(|(id, v)| (*id, *v)).eq(tree.iter().map(|(id, v)| (*id, *v))));
                    table.values_mut().zip(tree.values_mut()).for_each(|(a, b)| { *a ^= step; *b ^= step; });
                }
                10 if step % 5000 == 0 => {
                    table.clear();
                    tree.clear();
                }
                11 if step % 200 == 0 => {
                    let again = FormTable::from(tree.clone());
                    assert!(again == table && table.clone() == again);
                    assert_eq!(format!("{again:?}"), format!("{tree:?}"));
                    let written = serde_json::to_string(&again).unwrap();
                    assert_eq!(written, serde_json::to_string(&tree).unwrap());
                    assert!(serde_json::from_str::<FormTable<u32>>(&written).unwrap() == table);
                    table = tree.iter().map(|(id, v)| (*id, *v)).collect();
                }
                _ => {}
            }
            assert_eq!(table.get(&id), tree.get(&id));
            assert_eq!((table.contains_key(&id), table.len(), table.is_empty()), (tree.contains_key(&id), tree.len(), tree.is_empty()));
            if step % 97 == 0 {
                assert!(table.iter().eq(&tree) && table.iter().rev().eq(tree.iter().rev()));
                assert!(table.keys().eq(tree.keys()) && table.values().eq(tree.values()));
                assert_eq!(table.iter().len(), tree.len());
                assert_eq!(table.to_map(), tree);
            }
        }
    }
}
