/*!
This module contains functions that convert from one PCM format to another.

This includes conversion between sample formats, channels or sample rates.
*/

pub use self::channels::ChannelCountConverter;
pub use self::sample::SampleTypeConverter;
pub use self::sample_rate::SampleRateConverter;

use crate::Sample;

/// NVForever: what [`Source::fill`](crate::Source::fill) is, for the converters' inputs
/// (which are no `Source`).
pub(crate) trait FillSamples: Iterator<Item = Sample> {
    fn fill(&mut self, out: &mut [Sample]) -> usize;
}

mod channels;
mod sample;
mod sample_rate;
