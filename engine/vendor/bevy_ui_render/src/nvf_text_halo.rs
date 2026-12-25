//! Two rings under a single-line label, using its existing glyphs.

use bevy_color::{Alpha, LinearRgba};
use bevy_ecs::prelude::Component;
use bevy_math::Vec2;

/// Used only together with a black drop shadow. The labelled node is a
/// single line of text with left justification and no wrapping.
#[derive(Component, Clone, Copy, Debug)]
pub struct NvfTextHalo {
    /// Ring radius in ems and its opacity relative to the drop shadow.
    pub rings: [(f32, f32); 2],
    /// One em in hundredths of the viewport height, the same unit as Val::Vh.
    pub em_vh: f32,
}

impl NvfTextHalo {
    /// Same four absolute children and their four opposing shadows per ring.
    /// The existing drop transform already includes the offset of the drop.
    pub(crate) fn copies(
        &self,
        rounded: bool,
        viewport_height: f32,
        line_height: f32,
        drop_offset: Vec2,
        drop_alpha: f32,
    ) -> [(Vec2, LinearRgba); 16] {
        let mut out = [(Vec2::ZERO, LinearRgba::BLACK); 16];
        for (ring, (r, alpha)) in self.rings.iter().rev().copied().enumerate() {
            let d = r * core::f32::consts::FRAC_1_SQRT_2;
            let color = LinearRgba::BLACK.with_alpha(alpha * drop_alpha);
            for (j, at) in [Vec2::new(-r, 0.), Vec2::new(0., -r), Vec2::new(-d, -d), Vec2::new(d, -d)]
                .into_iter()
                .enumerate()
            {
                // Absolute child locations are rounded by the UI layout. Their
                // shadow offsets are fractional multiples of the line height.
                let raw = at * self.em_vh * viewport_height / 100.;
                let child = if rounded { raw.round() } else { raw } - drop_offset;
                out[ring * 8 + 2 * j] = (child - 2. * at * line_height, color);
                out[ring * 8 + 2 * j + 1] = (child, color);
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn halo_keeps_both_rings_and_cancels_the_drop_translation() {
        let halo = NvfTextHalo {
            rings: [(0.045, 0.26), (0.095, 0.16)],
            em_vh: 30. / 9.6,
        };
        for h in [720., 960., 1080., 1440., 2160.] {
            for ink in [0., 0.17, 0.5, 1.] {
                let em = h * 30. / 960.;
                let height = f32::round(em);
                let drop = Vec2::new(0.045, 0.065) * height;
                let offsets = halo.copies(true, h, height, drop, ink * 0.5);
                let mut count = 0;
                for (r, alpha) in [(0.095, 0.08), (0.045, 0.13)] {
                    let d = r * core::f32::consts::FRAC_1_SQRT_2;
                    for at in [Vec2::new(-r, 0.), Vec2::new(0., -r), Vec2::new(-d, -d), Vec2::new(d, -d)] {
                        let child = (at * em).round();
                        for expected in [child - 2. * at * height, child] {
                            let (offset, color) = offsets[count];
                            assert!((offset + drop - expected).length() < 0.00001);
                            assert_eq!(color, LinearRgba::BLACK.with_alpha(ink * alpha));
                            count += 1;
                        }
                    }
                }
                assert_eq!(count, offsets.len());
            }
        }
    }
}
