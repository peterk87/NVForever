//! The `ResourceMetadata` type.

use alloc::vec::Vec;

use bit_vec::BitVec;
use wgt::strict_assert;

/// A set of resources, holding a `Arc<T>` and epoch for each member.
///
/// Testing for membership is fast, and iterating over members is
/// reasonably fast in practice. Storage consumption is proportional
/// to the largest id index of any member, not to the number of
/// members, but a bit vector tracks occupancy, so iteration touches
/// only occupied elements.
#[derive(Debug)]
pub(super) struct ResourceMetadata<T: Clone> {
    /// If the resource with index `i` is a member, `owned[i]` is `true`.
    owned: BitVec<usize>,

    /// A vector holding clones of members' `T`s.
    resources: Vec<Option<T>>,
}

impl<T: Clone> ResourceMetadata<T> {
    pub(super) fn new() -> Self {
        Self {
            owned: BitVec::default(),
            resources: Vec::new(),
        }
    }

    pub(super) fn set_size(&mut self, size: usize) {
        self.resources.resize(size, None);
        resize_bitvec(&mut self.owned, size);
    }

    pub(super) fn clear(&mut self) {
        // Only occupied slots can hold a resource. Empty them in index order,
        // keeping the cleared None slots for the next pooled usage scope.
        // remove() already clears the slot when it clears the corresponding bit.
        if self.owned.all() {
            self.resources.clear();
        } else {
            for index in iterate_bitvec_indices(&self.owned) {
                self.resources[index] = None;
            }
        }
        self.owned.fill(false);
    }

    /// Ensures a given index is in bounds for all arrays and does
    /// sanity checks of the presence of a refcount.
    ///
    /// In release mode this function is completely empty and is removed.
    pub(super) fn tracker_assert_in_bounds(&self, index: usize) {
        strict_assert!(index < self.owned.len());
        strict_assert!(index < self.resources.len());
        strict_assert!(if self.contains(index) {
            self.resources[index].is_some()
        } else {
            true
        });
    }

    /// Returns true if the tracker owns no resources.
    ///
    /// This is a O(n) operation.
    pub(super) fn is_empty(&self) -> bool {
        !self.owned.any()
    }

    /// Returns true if the set contains the resource with the given index.
    pub(super) fn contains(&self, index: usize) -> bool {
        self.owned.get(index).unwrap_or(false)
    }

    /// Returns true if the set contains the resource with the given index.
    ///
    /// # Safety
    ///
    /// The given `index` must be in bounds for this `ResourceMetadata`'s
    /// existing tables. See `tracker_assert_in_bounds`.
    #[inline(always)]
    pub(super) unsafe fn contains_unchecked(&self, index: usize) -> bool {
        unsafe { self.owned.get(index).unwrap_unchecked() }
    }

    /// Insert a resource into the set.
    ///
    /// Add the resource with the given index, epoch, and reference count to the
    /// set.
    ///
    /// Returns a reference to the newly inserted resource.
    /// (This allows avoiding a clone/reference count increase in many cases.)
    ///
    /// # Safety
    ///
    /// The given `index` must be in bounds for this `ResourceMetadata`'s
    /// existing tables. See `tracker_assert_in_bounds`.
    #[inline(always)]
    pub(super) unsafe fn insert(&mut self, index: usize, resource: T) -> &T {
        self.owned.set(index, true);
        let resource_dst = unsafe { self.resources.get_unchecked_mut(index) };
        resource_dst.insert(resource)
    }

    /// Get the resource with the given index.
    ///
    /// # Safety
    ///
    /// The given `index` must be in bounds for this `ResourceMetadata`'s
    /// existing tables. See `tracker_assert_in_bounds`.
    #[inline(always)]
    pub(super) unsafe fn get_resource_unchecked(&self, index: usize) -> &T {
        unsafe {
            self.resources
                .get_unchecked(index)
                .as_ref()
                .unwrap_unchecked()
        }
    }

    /// Returns an iterator over the resources owned by `self`.
    pub(super) fn owned_resources(&self) -> impl Iterator<Item = &T> + '_ {
        if !self.owned.is_empty() {
            self.tracker_assert_in_bounds(self.owned.len() - 1)
        };
        iterate_bitvec_indices(&self.owned).map(move |index| {
            let resource = unsafe { self.resources.get_unchecked(index) };
            resource.as_ref().unwrap()
        })
    }

    /// Returns an iterator over the indices of all resources owned by `self`.
    pub(super) fn owned_indices(&self) -> impl Iterator<Item = usize> + '_ {
        if !self.owned.is_empty() {
            self.tracker_assert_in_bounds(self.owned.len() - 1)
        };
        iterate_bitvec_indices(&self.owned)
    }

    /// Remove the resource with the given index from the set.
    pub(super) unsafe fn remove(&mut self, index: usize) {
        unsafe {
            *self.resources.get_unchecked_mut(index) = None;
        }
        self.owned.set(index, false);
    }
}

/// A source of resource metadata.
///
/// This is used to abstract over the various places
/// trackers can get new resource metadata from.
pub(super) enum ResourceMetadataProvider<'a, T: Clone> {
    /// Comes directly from explicit values.
    Direct { resource: &'a T },
    /// Comes from another metadata tracker.
    Indirect { metadata: &'a ResourceMetadata<T> },
}
impl<T: Clone> ResourceMetadataProvider<'_, T> {
    /// Get a reference to the resource from this.
    ///
    /// # Safety
    ///
    /// - The index must be in bounds of the metadata tracker if this uses an indirect source.
    #[inline(always)]
    pub(super) unsafe fn get(&self, index: usize) -> &T {
        match self {
            ResourceMetadataProvider::Direct { resource } => resource,
            ResourceMetadataProvider::Indirect { metadata } => {
                metadata.tracker_assert_in_bounds(index);
                {
                    let resource = unsafe { metadata.resources.get_unchecked(index) }.as_ref();
                    unsafe { resource.unwrap_unchecked() }
                }
            }
        }
    }
}

/// Resizes the given bitvec to the given size. I'm not sure why this is hard to do but it is.
fn resize_bitvec<B: bit_vec::BitBlock>(vec: &mut BitVec<B>, size: usize) {
    let owned_size_to_grow = size.checked_sub(vec.len());
    if let Some(delta) = owned_size_to_grow {
        if delta != 0 {
            vec.grow(delta, false);
        }
    } else {
        vec.truncate(size);
    }
}

/// Produces an iterator that yields the indexes of all bits that are set in the bitvec.
///
/// Will skip entire usize's worth of bits if they are all false.
fn iterate_bitvec_indices(ownership: &BitVec<usize>) -> impl Iterator<Item = usize> + '_ {
    const BITS_PER_BLOCK: usize = usize::BITS as usize;

    let size = ownership.len();

    ownership
        .blocks()
        .enumerate()
        .filter(|&(_, word)| word != 0)
        .flat_map(move |(word_index, mut word)| {
            let bit_start = word_index * BITS_PER_BLOCK;
            // Visit only set bits, from low to high. Keep the logical length
            // check for the final partial block even when its padding is zero.
            core::iter::from_fn(move || {
                if word == 0 {
                    return None;
                }
                let index = bit_start + word.trailing_zeros() as usize;
                word &= word - 1;
                (index < size).then_some(index)
            })
        })
}

#[cfg(test)]
mod sparse_metadata_tests {
    use super::*;
    use alloc::sync::Arc;
    use alloc::vec;

    #[test]
    fn owned_bits_are_visited_in_order_after_growing_and_truncating() {
        let width = usize::BITS as usize;
        let mut bits = BitVec::<usize>::default();
        for size in [0, 1, width - 1, width, width + 1, 4 * width + 3, 2, 0, width] {
            resize_bitvec(&mut bits, size);
            for step in [1, 3, 7, width, width + 1] {
                bits.fill(false);
                for index in (0..size).step_by(step) {
                    bits.set(index, true);
                }
                assert!(iterate_bitvec_indices(&bits).eq((0..size).step_by(step)));
            }
        }
    }

    #[test]
    fn recycling_releases_removed_and_remaining_references_once() {
        let width = usize::BITS as usize;
        let mut metadata = ResourceMetadata::new();
        let held = Arc::new(17);
        let other = Arc::new(42);
        metadata.set_size(3 * width + 1);
        // SAFETY: all indices fit the table and are inserted before removal.
        unsafe {
            metadata.insert(width - 1, held.clone());
            metadata.insert(width, other.clone());
            metadata.insert(3 * width, held.clone());
            metadata.remove(width);
        }
        assert_eq!(Arc::strong_count(&other), 1);
        assert_eq!(metadata.owned_indices().collect::<Vec<_>>(), vec![width - 1, 3 * width]);
        assert_eq!(Arc::strong_count(&held), 3);
        metadata.clear();
        assert_eq!(Arc::strong_count(&held), 1);
        assert!(metadata.is_empty());
        for size in [0, width, 3 * width + 1] {
            metadata.set_size(size);
            assert_eq!(metadata.owned_resources().count(), 0);
            assert!(metadata.resources.iter().all(Option::is_none));
        }
        // SAFETY: the last set_size restored this index.
        unsafe { metadata.insert(width - 1, other.clone()) };
        assert!(metadata.owned_resources().map(|r| **r).eq([42]));
        metadata.clear();
        metadata.clear();
        assert_eq!(Arc::strong_count(&other), 1);
    }
}
