//! NVForever: the lists of what a camera sees, in the order of [`Entity`].
//!
//! The renderer compares each list with the last frame's in one walk over both, so they have
//! to be in order. Their entities are taken from one narrow range of indices, so they are put
//! in order without comparing any: a bit for each index, one block of bits for each
//! generation, read out from the lowest. [measured: 7,000 entities 16 to 19 µs on a test machine;
//! counting them into place took 25 to 68, by how many generations there were]

use bevy_ecs::entity::Entity;
use core::mem::take;

/// Indices one block has a bit for.
const INDICES: usize = 1 << 17;
const WORDS: usize = INDICES / 64;
const INDEX_BITS: u64 = INDICES as u64 - 1;
/// Bits of the index that have to be the same for all.
const COMMON: u64 = 0xffff_ffff & !INDEX_BITS;
/// Generations with a block. The later ones are few, and are sorted.
const GENERATIONS: usize = 64;
/// Shorter lists are sorted.
const SHORT: usize = 64;

/// The entities of one generation.
struct Block {
    words: [u64; WORDS],
    /// Which of `words` have a bit.
    used: [u64; WORDS / 64],
}

/// NVForever: puts lists of entities in order; see the module. The bits are all zero between two lists.
pub struct NvfOrder {
    blocks: [Option<Box<Block>>; GENERATIONS],
    /// Of a generation without a block.
    late: Vec<Entity>,
    /// Entities the list has more than once, each time after the first.
    again: Vec<Entity>,
}

impl Default for NvfOrder {
    fn default() -> Self {
        Self {
            blocks: [const { None }; GENERATIONS],
            late: Vec::new(),
            again: Vec::new(),
        }
    }
}

impl NvfOrder {
    /// `entities.sort_unstable()`.
    pub fn sort(&mut self, entities: &mut [Entity]) {
        if entities.len() < SHORT {
            entities.sort_unstable();
            return;
        }
        let common = entities[0].to_bits() & COMMON;
        let mut other = 0;
        let mut used = 0u64;
        // The tables give runs of near indices, so the bits of one word are gathered first.
        // `place` is all of an entity's bits but those of its place in the word.
        let mut place = entities[0].to_bits() & !63;
        let mut word = 0u64;
        for &entity in entities.iter() {
            let bits = entity.to_bits();
            let bit = 1 << (bits % 64);
            if bits & !63 != place {
                used |= self.put(place, word);
                other |= (place & COMMON) ^ common;
                (place, word) = (bits & !63, 0);
            } else if word & bit != 0 {
                self.again.push(entity);
            }
            word |= bit;
        }
        used |= self.put(place, word);
        other |= (place & COMMON) ^ common;

        // Read out, which leaves the bits zero, also when the list has to be sorted after all.
        let narrow = other == 0;
        let mut at = 0;
        while used != 0 {
            let generation = used.trailing_zeros();
            used &= used - 1;
            let Some(block) = &mut self.blocks[generation as usize] else {
                continue;
            };
            for (nth, words) in block.used.iter_mut().enumerate() {
                let mut words = take(words);
                while words != 0 {
                    let word = nth * 64 + words.trailing_zeros() as usize;
                    words &= words - 1;
                    let mut rest = take(&mut block.words[word]);
                    if !narrow {
                        continue;
                    }
                    let first = (u64::from(generation) << 32) | common | (word as u64 * 64);
                    let many = rest.count_ones() as usize;
                    for entity in &mut entities[at..at + many] {
                        *entity = Entity::from_bits(first | u64::from(rest.trailing_zeros()));
                        rest &= rest - 1;
                    }
                    at += many;
                }
            }
        }
        if narrow {
            // The late generations come after all others.
            self.late.sort_unstable();
            entities[at..at + self.late.len()].copy_from_slice(&self.late);
            entities[at + self.late.len()..].copy_from_slice(&self.again);
        }
        if !narrow || !self.again.is_empty() {
            entities.sort_unstable();
        }
        self.late.clear();
        self.again.clear();
    }

    /// Notes the entities `word` of the 64 at `place`, and gives the bit of their generation.
    #[inline]
    fn put(&mut self, place: u64, word: u64) -> u64 {
        let generation = (place >> 32) as usize;
        if generation >= GENERATIONS {
            push(&mut self.late, place, word);
            return 0;
        }
        let block = self.blocks[generation].get_or_insert_with(|| {
            Box::new(Block { words: [0; WORDS], used: [0; WORDS / 64] })
        });
        let nth = (place & INDEX_BITS) as usize / 64;
        let before = block.words[nth];
        if before & word != 0 {
            push(&mut self.again, place, before & word);
        }
        block.words[nth] = before | word;
        block.used[nth / 64] |= 1 << (nth % 64);
        1 << generation
    }
}

#[cold]
fn push(list: &mut Vec<Entity>, place: u64, mut word: u64) {
    while word != 0 {
        list.push(Entity::from_bits(place | u64::from(word.trailing_zeros())));
        word &= word - 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy_ecs::entity::{EntityGeneration, EntityIndex};

    fn entity(index: u32, generation: u32) -> Entity {
        Entity::from_index_and_generation(
            EntityIndex::from_raw_u32(index).unwrap(),
            EntityGeneration::from_bits(generation),
        )
    }

    struct Dice(u64);
    impl Dice {
        fn next(&mut self, below: u64) -> u64 {
            self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (self.0 >> 33) % below
        }
    }

    #[test]
    fn the_order_is_that_of_sorting() {
        let mut order = NvfOrder::default();
        let mut dice = Dice(5);
        for n in [0, 1, 63, 64, 500, 4097, 12_999, 65_536] {
            // Indices up to, generations up to, one of how many is there twice.
            for (indices, generations, twice) in [
                (65_536, 1, 0),
                (65_536, 64, 0),
                (131_072, 72, 29),
                (131_072, 12, 0),
                (131_073, 3, 0),
                (4_000_000, 3, 7),
                (90_000, u64::from(u32::MAX), 0),
                (300, 2, 0),
            ] {
                let mut list = Vec::new();
                for i in 0..n {
                    list.push(if twice != 0 && i % twice == twice - 1 {
                        list[dice.next(i) as usize]
                    } else {
                        entity(dice.next(indices) as u32, dice.next(generations) as u32)
                    });
                }
                let mut expected = list.clone();
                expected.sort_unstable();
                order.sort(&mut list);
                assert!(list == expected, "{n} {indices} {generations}");
                list.reverse();
                order.sort(&mut list);
                assert!(list == expected, "{n} {indices} {generations}");
            }
        }
    }
}
