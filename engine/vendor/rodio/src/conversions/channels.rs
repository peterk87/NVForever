use super::FillSamples;
use crate::common::ChannelCount;
use crate::Sample;

/// The most frames of a mono input taken at once.
const MONO_BLOCK: usize = 256;

/// Iterator that converts from a certain channel count to another.
#[derive(Clone, Debug)]
pub struct ChannelCountConverter<I>
where
    I: Iterator<Item = Sample>,
{
    input: I,
    from: ChannelCount,
    to: ChannelCount,
    sample_repeat: Option<Sample>,
    next_output_sample_pos: u16,
}

impl<I> ChannelCountConverter<I>
where
    I: Iterator<Item = Sample>,
{
    /// Initializes the iterator.
    ///
    /// # Panic
    ///
    /// Panics if `from` or `to` are equal to 0.
    ///
    #[inline]
    pub fn new(input: I, from: ChannelCount, to: ChannelCount) -> ChannelCountConverter<I> {
        ChannelCountConverter {
            input,
            from,
            to,
            sample_repeat: None,
            next_output_sample_pos: 0,
        }
    }

    /// Destroys this iterator and returns the underlying iterator.
    #[inline]
    pub fn into_inner(self) -> I {
        self.input
    }

    /// Get mutable access to the iterator
    #[inline]
    pub fn inner_mut(&mut self) -> &mut I {
        &mut self.input
    }
}

impl<I> Iterator for ChannelCountConverter<I>
where
    I: Iterator<Item = Sample>,
{
    type Item = I::Item;

    fn next(&mut self) -> Option<Self::Item> {
        let result = match self.next_output_sample_pos {
            0 => {
                // save first sample for mono -> stereo conversion
                let value = self.input.next();
                self.sample_repeat = value;
                value
            }
            x if x < self.from.get() => self.input.next(),
            1 => self.sample_repeat,
            _ => Some(0.0),
        };

        if result.is_some() {
            self.next_output_sample_pos += 1;
        }

        if self.next_output_sample_pos == self.to.get() {
            self.next_output_sample_pos = 0;

            if self.from > self.to {
                for _ in self.to.get()..self.from.get() {
                    self.input.next(); // discarding extra input
                }
            }
        }

        result
    }

    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        let (min, max) = self.input.size_hint();

        let consumed = std::cmp::min(self.from.get(), self.next_output_sample_pos) as usize;

        let min = ((min + consumed) / self.from.get() as usize * self.to.get() as usize)
            .saturating_sub(self.next_output_sample_pos as usize);

        let max = max.map(|max| {
            ((max + consumed) / self.from.get() as usize * self.to.get() as usize)
                .saturating_sub(self.next_output_sample_pos as usize)
        });

        (min, max)
    }
}

impl<I> FillSamples for ChannelCountConverter<I>
where
    I: FillSamples,
{
    fn fill(&mut self, out: &mut [Sample]) -> usize {
        // The rest of a frame begun.
        let mut n = 0;
        while self.next_output_sample_pos != 0 && n < out.len() {
            match self.next() {
                Some(s) => out[n] = s,
                None => return n,
            }
            n += 1;
        }
        let (from, to) = (self.from.get(), self.to.get());
        if from == to {
            let left = &mut out[n..];
            let got = self.input.fill(left);
            self.next_output_sample_pos = (got % usize::from(to)) as u16;
            return n + got;
        }
        if from == 1 && to == 2 {
            while out.len() - n >= 2 {
                let left = &mut out[n..];
                let frames = (left.len() / 2).min(MONO_BLOCK);
                let mut mono = [0.0; MONO_BLOCK];
                let got = self.input.fill(&mut mono[..frames]);
                for (pair, s) in left.chunks_exact_mut(2).zip(&mono[..got]) {
                    pair[0] = *s;
                    pair[1] = *s;
                }
                n += 2 * got;
                if got < frames {
                    return n;
                }
            }
        }
        for (k, o) in out[n..].iter_mut().enumerate() {
            match self.next() {
                Some(s) => *o = s,
                None => return n + k,
            }
        }
        out.len()
    }
}

impl<I> ExactSizeIterator for ChannelCountConverter<I> where I: ExactSizeIterator<Item = Sample> {}

#[cfg(test)]
mod test {
    use super::ChannelCountConverter;
    use crate::common::ChannelCount;
    use crate::math::nz;
    use crate::Sample;

    #[test]
    fn remove_channels() {
        let input = vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0];
        let output =
            ChannelCountConverter::new(input.into_iter(), nz!(3), nz!(2)).collect::<Vec<_>>();
        assert_eq!(output, [1.0, 2.0, 4.0, 5.0]);

        let input = vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0];
        let output =
            ChannelCountConverter::new(input.into_iter(), nz!(4), nz!(1)).collect::<Vec<_>>();
        assert_eq!(output, [1.0, 5.0]);
    }

    #[test]
    fn add_channels() {
        let input = vec![1.0, 2.0, 3.0, 4.0];
        let output =
            ChannelCountConverter::new(input.into_iter(), nz!(1), nz!(2)).collect::<Vec<_>>();
        assert_eq!(output, [1.0, 1.0, 2.0, 2.0, 3.0, 3.0, 4.0, 4.0]);

        let input = vec![1.0, 2.0];
        let output =
            ChannelCountConverter::new(input.into_iter(), nz!(1), nz!(4)).collect::<Vec<_>>();
        assert_eq!(output, [1.0, 1.0, 0.0, 0.0, 2.0, 2.0, 0.0, 0.0]);

        let input = vec![1.0, 2.0, 3.0, 4.0];
        let output =
            ChannelCountConverter::new(input.into_iter(), nz!(2), nz!(4)).collect::<Vec<_>>();
        assert_eq!(output, [1.0, 2.0, 0.0, 0.0, 3.0, 4.0, 0.0, 0.0]);
    }

    #[test]
    fn size_hint() {
        fn test(input: &[Sample], from: ChannelCount, to: ChannelCount) {
            let mut converter = ChannelCountConverter::new(input.iter().copied(), from, to);
            let count = converter.clone().count();
            for left_in_iter in (0..=count).rev() {
                println!("left_in_iter = {left_in_iter}");
                assert_eq!(converter.size_hint(), (left_in_iter, Some(left_in_iter)));
                converter.next();
            }
            assert_eq!(converter.size_hint(), (0, Some(0)));
        }

        test(&[1.0, 2.0, 3.0], nz!(1), nz!(2));
        test(&[1.0, 2.0, 3.0, 4.0], nz!(2), nz!(4));
        test(&[1.0, 2.0, 3.0, 4.0], nz!(4), nz!(2));
        test(&[1.0, 2.0, 3.0, 4.0, 5.0, 6.0], nz!(3), nz!(8));
        test(&[1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0], nz!(4), nz!(1));
    }

    #[test]
    fn len_more() {
        let input = vec![1.0, 2.0, 3.0, 4.0];
        let output = ChannelCountConverter::new(input.into_iter(), nz!(2), nz!(3));
        assert_eq!(output.len(), 6);
    }

    #[test]
    fn len_less() {
        let input = vec![1.0, 2.0, 3.0, 4.0];
        let output = ChannelCountConverter::new(input.into_iter(), nz!(2), nz!(1));
        assert_eq!(output.len(), 2);
    }
}
