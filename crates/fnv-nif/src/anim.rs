//! KF animation: controller sequences and transform tracks that can be sampled at any
//! time (docs/spec-notes/nif.md §6). Built on the schema-decoded blocks.

use crate::scene::Decoded;
use crate::value::{Struct, Value};
use std::sync::OnceLock;

/// Use hemisphere-aligned `nlerp` and fast normalization instead of trig `slerp` for
/// quaternion keyframe sampling (`NVF_ANIM_NLERP`, default ON; `=0` restores exact
/// `slerp` and overflow-guarded `normalize`).
pub fn nvf_anim_nlerp() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| {
        !std::env::var("NVF_ANIM_NLERP")
            .ok()
            .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "false" | "off" | "no"))
    })
}

/// Reusable per-track keyframe bracket cursors for O(1) sequential sampling across frames
/// [design].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TrackCursor {
    pub trans: u32,
    pub rot: u32,
    pub scale: u32,
    pub euler: [u32; 3],
}

/// Interpolation of a key group (nif.xml KeyType).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyKind {
    Linear,
    /// Hermite with stored tangents: `backward` leaves the key, `forward` arrives at it.
    Quadratic,
    /// Kochanek–Bartels (tension, bias, continuity).
    Tbc,
    /// Rotation as three independent float key groups (Euler X, Y, Z).
    XyzRotation,
    /// Step: hold each key's value until the next key.
    Constant,
}

impl KeyKind {
    pub fn from_raw(v: i64) -> Option<KeyKind> {
        Some(match v {
            1 => KeyKind::Linear,
            2 => KeyKind::Quadratic,
            3 => KeyKind::Tbc,
            4 => KeyKind::XyzRotation,
            5 => KeyKind::Constant,
            _ => return None,
        })
    }
}

/// One key: time, value and (for quadratic keys) tangents; TBC parameters for TBC keys.
/// Despite the nif.xml names, `forward` is the tangent arriving at the key and
/// `backward` the one leaving it [observed: docs/spec-notes/nif.md §5].
#[derive(Debug, Clone, PartialEq)]
pub struct Key<const N: usize> {
    pub time: f32,
    pub value: [f32; N],
    pub forward: [f32; N],
    pub backward: [f32; N],
    pub tbc: [f32; 3],
}

#[derive(Debug, Clone, PartialEq)]
pub struct Keys<const N: usize> {
    pub kind: KeyKind,
    pub keys: Vec<Key<N>>,
}

fn arr<const N: usize>(v: Option<&Value>) -> Option<[f32; N]> {
    match v? {
        Value::Float(f) if N == 1 => Some([*f; N]),
        Value::Floats(f) => f.as_slice().try_into().ok(),
        _ => None,
    }
}

impl<const N: usize> Keys<N> {
    /// From a KeyGroup struct (num_keys, interpolation, keys).
    pub fn from_group(g: &Struct) -> Option<Keys<N>> {
        let kind = KeyKind::from_raw(g.int("interpolation").unwrap_or(1))?;
        let keys = g.list("keys").unwrap_or_default();
        Self::from_list(kind, keys)
    }

    pub fn from_list(kind: KeyKind, keys: &[Value]) -> Option<Keys<N>> {
        let mut out = Vec::with_capacity(keys.len());
        for k in keys {
            let Value::Struct(k) = k else { return None };
            let value = arr::<N>(k.get("value"))?;
            let tbc = k
                .strukt("tbc")
                .map(|t| [t.float("tension").unwrap_or(0.0), t.float("bias").unwrap_or(0.0), t.float("continuity").unwrap_or(0.0)])
                .unwrap_or([0.0; 3]);
            out.push(Key {
                time: k.float("time").unwrap_or(0.0),
                value,
                forward: arr::<N>(k.get("forward")).unwrap_or([0.0; N]),
                backward: arr::<N>(k.get("backward")).unwrap_or([0.0; N]),
                tbc,
            });
        }
        Some(Keys { kind, keys: out })
    }

    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    /// Value at time `t`, clamped to the first/last key, using `cursor` to accelerate
    /// sequential playback to O(1) while matching [`Self::sample`] bit-for-bit [design].
    #[inline]
    pub fn sample_with_cursor(&self, t: f32, cursor: &mut u32) -> Option<[f32; N]> {
        let ks = &self.keys;
        let first = ks.first()?;
        if ks.len() == 1 || t <= first.time {
            *cursor = 0;
            return Some(first.value);
        }
        let last = ks.last().unwrap();
        if t >= last.time {
            *cursor = (ks.len() - 2) as u32;
            return Some(last.value);
        }
        let last_bracket = ks.len() - 2;
        let c = *cursor as usize;
        let i = if c <= last_bracket && ks[c].time <= t && t < ks[c + 1].time {
            c
        } else if c + 1 <= last_bracket && ks[c + 1].time <= t && t < ks[c + 2].time {
            *cursor = (c + 1) as u32;
            c + 1
        } else {
            let idx = ks.partition_point(|k| k.time <= t).saturating_sub(1).min(last_bracket);
            *cursor = idx as u32;
            idx
        };
        Some(self.sample_bracket(t, i))
    }

    /// Value at time `t`, clamped to the first/last key. Quaternions (N = 4) are
    /// interpolated component-wise and normalised by the caller.
    pub fn sample(&self, t: f32) -> Option<[f32; N]> {
        let ks = &self.keys;
        let first = ks.first()?;
        if ks.len() == 1 || t <= first.time {
            return Some(first.value);
        }
        let last = ks.last().unwrap();
        if t >= last.time {
            return Some(last.value);
        }
        let i = match ks.as_slice() {
            [_, _] => 0, // The clamped partition index is always zero.
            [first, second, third, last] if first.time.is_finite() && last.time.is_finite()
                && first.time <= second.time && second.time <= third.time && third.time <= last.time && t.is_finite() =>
            {
                usize::from(second.time <= t) + usize::from(third.time <= t)
            }
            _ => ks.partition_point(|k| k.time <= t).saturating_sub(1).min(ks.len() - 2),
        };
        Some(self.sample_bracket(t, i))
    }

    #[inline]
    fn sample_bracket(&self, t: f32, i: usize) -> [f32; N] {
        let ks = &self.keys;
        let (a, b) = (&ks[i], &ks[i + 1]);
        let span = b.time - a.time;
        let u = if span > 0.0 { (t - a.time) / span } else { 0.0 };
        match self.kind {
            KeyKind::Constant => a.value,
            KeyKind::Linear | KeyKind::XyzRotation => lerp(a.value, b.value, u),
            KeyKind::Quadratic => hermite(a.value, a.backward, b.value, b.forward, u),
            KeyKind::Tbc => {
                let prev = if i > 0 { &ks[i - 1] } else { a };
                let next = if i + 2 < ks.len() { &ks[i + 2] } else { b };
                let out_a = tbc_tangent(prev, a, b, true);
                let in_b = tbc_tangent(a, b, next, false);
                hermite(a.value, out_a, b.value, in_b, u)
            }
        }
    }
}

#[cfg(test)]
#[test]
fn short_key_brackets_match_partition_sampling_bit_for_bit() {
    fn reference(track: &Keys<1>, t: f32) -> Option<[f32; 1]> {
        let keys = &track.keys;
        let first = keys.first()?;
        if keys.len() == 1 || t <= first.time {
            return Some(first.value);
        }
        if t >= keys.last().unwrap().time {
            return Some(keys.last().unwrap().value);
        }
        let i = keys.partition_point(|key| key.time <= t).saturating_sub(1).min(keys.len() - 2);
        Some(track.sample_bracket(t, i))
    }

    for times in [
        &[][..], &[0.0], &[0.0, 2.0], &[0.0, 1.0, 2.0],
        &[-0.0, 0.0, 2.0], &[0.0, 2.0, 2.0], &[0.0, 5.0, 2.0],
        &[0.0, f32::NAN, 2.0], &[f32::NAN, 2.0], &[f32::NEG_INFINITY, 1.0, f32::INFINITY],
        &[0.0, 1.0, 2.0, 3.0], &[-0.0, 0.0, 1.0, 3.0], &[0.0, 1.0, 1.0, 3.0],
        &[0.0, 1.0, 3.0, 3.0], &[1.0, 1.0, 1.0, 1.0], &[0.0, 2.0, 1.0, 3.0],
        &[0.0, f32::NAN, 2.0, 3.0], &[0.0, 1.0, f32::INFINITY, 3.0],
        &[f32::NEG_INFINITY, 1.0, 2.0, 3.0], &[0.0, 1.0, 2.0, f32::NAN],
    ] {
        for kind in [KeyKind::Constant, KeyKind::Linear, KeyKind::XyzRotation, KeyKind::Quadratic, KeyKind::Tbc] {
            let track = Keys {
                kind,
                keys: times.iter().enumerate().map(|(i, &time)| Key {
                    time, value: [i as f32 * 17.0], forward: [-1.0], backward: [0.5], tbc: [0.2, -0.1, 0.3],
                }).collect(),
            };
            for t in [f32::NEG_INFINITY, -0.0, 0.0, 0.9, 1.0, 1.1, 1.9, 2.0, 2.1, 2.9, 3.0, 3.1, f32::INFINITY, f32::NAN] {
                let bits = |sample: Option<[f32; 1]>| sample.map(|v| v.map(f32::to_bits));
                assert_eq!(bits(track.sample(t)), bits(reference(&track, t)), "{kind:?} at {t} in {times:?}");
            }
        }
    }
}

#[cfg(test)]
#[test]
fn cursor_sampling_matches_binary_search_bit_for_bit() {
    for times in [
        &[][..],
        &[0.0],
        &[0.0, 2.0],
        &[0.0, 1.0, 2.0, 3.0, 4.0, 5.0],
        &[0.0, 1.0, 1.0, 2.5, 2.5, 4.0],
    ] {
        for kind in [KeyKind::Constant, KeyKind::Linear, KeyKind::XyzRotation, KeyKind::Quadratic, KeyKind::Tbc] {
            let track = Keys {
                kind,
                keys: times
                    .iter()
                    .enumerate()
                    .map(|(i, &time)| Key {
                        time,
                        value: [i as f32 * 3.5 - 2.0],
                        forward: [-0.5],
                        backward: [0.75],
                        tbc: [0.1, -0.2, 0.3],
                    })
                    .collect(),
            };
            let mut cursor = 0u32;
            // Forward, backward, loop wrap, and out-of-range queries.
            let probe = [-1.0, 0.0, 0.25, 0.99, 1.0, 1.5, 2.5, 3.25, 4.9, 5.0, 6.0, 0.1, 2.4, 1.0, 0.0, f32::NAN];
            for &t in &probe {
                let bits = |sample: Option<[f32; 1]>| sample.map(|v| v.map(f32::to_bits));
                assert_eq!(
                    bits(track.sample_with_cursor(t, &mut cursor)),
                    bits(track.sample(t)),
                    "cursor mismatch for {kind:?} at {t} in {times:?}"
                );
            }
        }
    }
}

#[cfg(test)]
#[test]
fn nlerp_matches_slerp_within_tolerance_and_takes_shortest_arc() {
    let a = [1.0f32, 0.0, 0.0, 0.0];
    // 30 deg rotation around Z, plus negated antipodal copy (must still take short arc).
    let half = 30.0f32.to_radians() * 0.5;
    let b = [half.cos(), 0.0, 0.0, half.sin()];
    let b_neg = b.map(|x| -x);
    for step in 0..=20 {
        let u = step as f32 / 20.0;
        let s = slerp(a, b, u);
        let n = nlerp(a, b, u);
        let n_neg = nlerp(a, b_neg, u);
        let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2] + n[3] * n[3]).sqrt();
        assert!((len - 1.0).abs() < 1e-5, "unit length {len}");
        let dot = (s[0] * n[0] + s[1] * n[1] + s[2] * n[2] + s[3] * n[3]).abs();
        let angle_err = 2.0 * dot.clamp(0.0, 1.0).acos();
        assert!(angle_err < 0.01, "nlerp vs slerp err {angle_err} rad at u={u}");
        let dot_neg = (n[0] * n_neg[0] + n[1] * n_neg[1] + n[2] * n_neg[2] + n[3] * n_neg[3]).abs();
        assert!(dot_neg > 0.99999, "antipodal shortest arc failed at u={u}");
    }
}

fn lerp<const N: usize>(a: [f32; N], b: [f32; N], u: f32) -> [f32; N] {
    std::array::from_fn(|k| a[k] + (b[k] - a[k]) * u)
}

/// Cubic Hermite between p0 and p1 with tangents m0 (leaving p0) and m1 (arriving at p1),
/// tangents expressed per key interval [documented: standard Hermite basis].
fn hermite<const N: usize>(p0: [f32; N], m0: [f32; N], p1: [f32; N], m1: [f32; N], u: f32) -> [f32; N] {
    let u2 = u * u;
    let u3 = u2 * u;
    let h00 = 2.0 * u3 - 3.0 * u2 + 1.0;
    let h10 = u3 - 2.0 * u2 + u;
    let h01 = -2.0 * u3 + 3.0 * u2;
    let h11 = u3 - u2;
    std::array::from_fn(|k| h00 * p0[k] + h10 * m0[k] + h01 * p1[k] + h11 * m1[k])
}

/// Kochanek–Bartels tangent at `cur` (outgoing when `outgoing`, else incoming)
/// [documented: Kochanek & Bartels 1984, "Interpolating splines with local tension,
/// continuity, and bias control"].
fn tbc_tangent<const N: usize>(prev: &Key<N>, cur: &Key<N>, next: &Key<N>, outgoing: bool) -> [f32; N] {
    let [t, b, c] = cur.tbc;
    let (fa, fb) = if outgoing {
        ((1.0 - t) * (1.0 + b) * (1.0 - c) / 2.0, (1.0 - t) * (1.0 - b) * (1.0 + c) / 2.0)
    } else {
        ((1.0 - t) * (1.0 + b) * (1.0 + c) / 2.0, (1.0 - t) * (1.0 - b) * (1.0 - c) / 2.0)
    };
    std::array::from_fn(|k| fa * (cur.value[k] - prev.value[k]) + fb * (next.value[k] - cur.value[k]))
}

/// A B-spline channel: `dim` components, control points already decompressed.
#[derive(Debug, Clone, PartialEq)]
pub struct BSplineChannel {
    pub dim: usize,
    /// `n` control points × `dim` floats.
    pub points: Vec<f32>,
}

/// Degree of the B-splines [hypothesis: cubic; nif.xml's description of the basis
/// ("frames plus degree minus one") does not fix the value; checked indirectly in
/// docs/spec-notes/nif.md §6].
pub const BSPLINE_DEGREE: usize = 3;

/// The span index `s` with `knot(s) <= x < knot(s+1)` of an open uniform knot vector over
/// `n` points of degree `d` (`d >= 1`), clamped at the end: the interior knots are 1, 2, …
/// so it is `d + floor(x)`, at most `n - 1`, with no walk over the knots (#1994). A NaN `x`
/// gives `d`, as the walk did.
#[inline]
fn span(x: f32, n: usize, d: usize) -> usize {
    let whole = if x >= 1.0 { x.floor() as usize } else { 0 };
    (d + whole).min(n - 1)
}

const BSPLINE_STEPS: usize = BSPLINE_DEGREE * (BSPLINE_DEGREE + 1) / 2;

/// Knot span start and de Boor interpolation weights `(1 - alpha, alpha)` for cubic
/// (`n >= 4`) open uniform B-splines, computed once per channel sample and applied to
/// every component in de Boor's exact operation order (#3487).
#[inline]
fn cubic_weights(n: usize, u: f32) -> (usize, [(f32, f32); BSPLINE_STEPS]) {
    const _: () = assert!(BSPLINE_DEGREE == 3);
    // Open uniform knot vector: 4 zeros, uniform interior knots, 4 maxima.
    let max_knot = (n - 3) as f32;
    let x = u.clamp(0.0, 1.0) * max_knot;
    let s = span(x, n, 3);
    let base = s - 3;
    // De Boor's algorithm [documented: de Boor 1972]: every component of the channel
    // shares the same span and step weights. On interior spans (with exact integer knots
    // in f32), denominators are exact 3.0, 2.0 and 1.0.
    let steps = if s >= 5 && s + 3 <= n && n <= (1 << 24) {
        let k2 = (s - 3) as f32;
        let k1 = (s - 4) as f32;
        let k0 = (s - 5) as f32;
        let a0 = (x - k2) / 3.0;
        let a1 = (x - k1) / 3.0;
        let a2 = (x - k0) / 3.0;
        let a3 = (x - k2) / 2.0;
        let a4 = (x - k1) / 2.0;
        let a5 = x - k2;
        [
            (1.0 - a0, a0), // r = 1, j = 3, i = s
            (1.0 - a1, a1), // r = 1, j = 2, i = s - 1
            (1.0 - a2, a2), // r = 1, j = 1, i = s - 2
            (1.0 - a3, a3), // r = 2, j = 3, i = s
            (1.0 - a4, a4), // r = 2, j = 2, i = s - 1
            (1.0 - a5, a5), // r = 3, j = 3, i = s
        ]
    } else {
        let knot = |i: usize| -> f32 {
            if i <= 3 {
                0.0
            } else if i >= n {
                max_knot
            } else {
                (i - 3) as f32
            }
        };
        let step = |lo: f32, hi: f32| -> (f32, f32) {
            let denom = hi - lo;
            let alpha = if denom > 0.0 { (x - lo) / denom } else { 0.0 };
            (1.0 - alpha, alpha)
        };
        let k0 = knot(s - 2);
        let k1 = knot(s - 1);
        let k2 = knot(s);
        let k3 = knot(s + 1);
        let k4 = knot(s + 2);
        let k5 = knot(s + 3);
        [
            step(k2, k5), // r = 1, j = 3, i = s
            step(k1, k4), // r = 1, j = 2, i = s - 1
            step(k0, k3), // r = 1, j = 1, i = s - 2
            step(k2, k4), // r = 2, j = 3, i = s
            step(k1, k3), // r = 2, j = 2, i = s - 1
            step(k2, k3), // r = 3, j = 3, i = s
        ]
    };
    (base, steps)
}

#[inline(always)]
fn blend_array<const N: usize>(a: [f32; N], b: [f32; N], (w0, w1): (f32, f32)) -> [f32; N] {
    std::array::from_fn(|k| w0 * a[k] + w1 * b[k])
}

impl BSplineChannel {
    pub fn count(&self) -> usize {
        self.points.len() / self.dim.max(1)
    }

    /// Evaluate the open uniform B-spline at normalised time `u` in [0, 1].
    pub fn eval(&self, u: f32) -> Vec<f32> {
        let dim = self.dim;
        if dim == 0 {
            return Vec::new();
        }
        let n = self.count();
        match n {
            0 => vec![0.0; dim],
            1 => self.points[..dim].to_vec(),
            2 => {
                let x = u.clamp(0.0, 1.0);
                let (w0, w1) = (1.0 - x, x);
                (0..dim).map(|c| w0 * self.points[c] + w1 * self.points[dim + c]).collect()
            }
            3 => {
                let x = u.clamp(0.0, 1.0);
                let (w0, w1) = (1.0 - x, x);
                (0..dim)
                    .map(|c| {
                        let p0 = self.points[c];
                        let p1 = self.points[dim + c];
                        let p2 = self.points[2 * dim + c];
                        let q2 = w0 * p1 + w1 * p2;
                        let q1 = w0 * p0 + w1 * p1;
                        w0 * q1 + w1 * q2
                    })
                    .collect()
            }
            _ => {
                let (base, steps) = cubic_weights(n, u);
                let row0 = base * dim;
                let row1 = row0 + dim;
                let row2 = row1 + dim;
                let row3 = row2 + dim;
                (0..dim)
                    .map(|c| {
                        let p0 = self.points[row0 + c];
                        let mut p1 = self.points[row1 + c];
                        let mut p2 = self.points[row2 + c];
                        let mut p3 = self.points[row3 + c];
                        p3 = steps[0].0 * p2 + steps[0].1 * p3;
                        p2 = steps[1].0 * p1 + steps[1].1 * p2;
                        p1 = steps[2].0 * p0 + steps[2].1 * p1;
                        p3 = steps[3].0 * p2 + steps[3].1 * p3;
                        p2 = steps[4].0 * p1 + steps[4].1 * p2;
                        steps[5].0 * p2 + steps[5].1 * p3
                    })
                    .collect()
            }
        }
    }

    /// [`Self::eval`] for an `N`-component channel without allocating (animation runs
    /// every frame); `None` when the channel does not have `N` components.
    #[inline]
    pub fn eval_array<const N: usize>(&self, u: f32) -> Option<[f32; N]> {
        if self.dim != N {
            return None;
        }
        if N == 0 {
            return Some([0.0; N]);
        }
        let (chunks, _) = self.points.as_chunks::<N>();
        let n = chunks.len();
        if n >= 4 {
            let (base, steps) = cubic_weights(n, u);
            let [p0, mut p1, mut p2, mut p3] = [chunks[base], chunks[base + 1], chunks[base + 2], chunks[base + 3]];
            p3 = blend_array(p2, p3, steps[0]);
            p2 = blend_array(p1, p2, steps[1]);
            p1 = blend_array(p0, p1, steps[2]);
            p3 = blend_array(p2, p3, steps[3]);
            p2 = blend_array(p1, p2, steps[4]);
            p3 = blend_array(p2, p3, steps[5]);
            return Some(p3);
        }
        match *chunks {
            [] => Some([0.0; N]),
            [p0] => Some(p0),
            [p0, p1] => {
                let x = u.clamp(0.0, 1.0);
                Some(blend_array(p0, p1, (1.0 - x, x)))
            }
            [p0, p1, p2] => {
                let x = u.clamp(0.0, 1.0);
                let w = (1.0 - x, x);
                let p2 = blend_array(p1, p2, w);
                let p1 = blend_array(p0, p1, w);
                Some(blend_array(p1, p2, w))
            }
            _ => unreachable!(),
        }
    }
}

/// One animated property of a transform.
#[derive(Debug, Clone, PartialEq)]
pub enum Channel<const N: usize> {
    /// Not animated by this track: use the interpolator's static pose (if any).
    Static(Option<[f32; N]>),
    Keys(Keys<N>),
    BSpline { start: f32, stop: f32, spline: BSplineChannel },
    /// A place on a curve (`NiPathInterpolator`).
    Path(Box<PathChannel>),
}

/// A `NiPathInterpolator`'s place: a curve (`NiPosData` keys) and how far along it the
/// node is over time (`NiFloatData`, 0 at the curve's first key and 1 at its last)
/// [documented: nif.xml NiPathInterpolator "Path Data", "Percent Data"; PathFlags].
/// With the flag `constant_velocity` the share is of the curve's length, else of its
/// key times [hypothesis: the flag's name; `fxdustwhirlwind01.nif` sets it, with path
/// keys at 0, 0.5 and 1 whose two spans differ in length]. The flags `follow` and
/// `bank` (turning the node along the curve) are not read: the three ambient files with
/// a path set neither [observed, docs/spec-notes/particles.md §6.8].
#[derive(Debug, Clone, PartialEq)]
pub struct PathChannel {
    pub path: Keys<3>,
    pub percent: Keys<1>,
    /// With constant velocity: the path's key time at each [`PATH_LENGTH_STEPS`]th of
    /// its length.
    pub by_length: Option<Vec<f32>>,
}

/// How finely a constant-velocity path is measured.
pub const PATH_LENGTH_STEPS: usize = 64;

impl PathChannel {
    pub fn new(path: Keys<3>, percent: Keys<1>, constant_velocity: bool) -> PathChannel {
        let by_length = constant_velocity.then(|| Self::length_table(&path)).flatten();
        PathChannel { path, percent, by_length }
    }

    /// Key times at equal steps of the curve's length (`None` for a curve of no length).
    fn length_table(path: &Keys<3>) -> Option<Vec<f32>> {
        let (t0, t1) = (path.keys.first()?.time, path.keys.last()?.time);
        const SAMPLES: usize = 512;
        let at = |k: usize| t0 + (t1 - t0) * k as f32 / SAMPLES as f32;
        let mut lengths = vec![0.0f32; SAMPLES + 1];
        let mut prev = path.sample(t0)?;
        for k in 1..=SAMPLES {
            let p = path.sample(at(k))?;
            let d = ((p[0] - prev[0]).powi(2) + (p[1] - prev[1]).powi(2) + (p[2] - prev[2]).powi(2)).sqrt();
            lengths[k] = lengths[k - 1] + d;
            prev = p;
        }
        let total = lengths[SAMPLES];
        if total <= 0.0 || !total.is_finite() {
            return None;
        }
        let mut table = Vec::with_capacity(PATH_LENGTH_STEPS + 1);
        let mut k = 0;
        for step in 0..=PATH_LENGTH_STEPS {
            let want = total * step as f32 / PATH_LENGTH_STEPS as f32;
            while k < SAMPLES && lengths[k + 1] < want {
                k += 1;
            }
            let k1 = (k + 1).min(SAMPLES);
            let span = lengths[k1] - lengths[k];
            let u = if span > 0.0 { ((want - lengths[k]) / span).clamp(0.0, 1.0) } else { 0.0 };
            table.push(at(k) + (at(k1) - at(k)) * u);
        }
        Some(table)
    }

    /// The place at time `t`.
    pub fn sample(&self, t: f32) -> Option<[f32; 3]> {
        let share = self.percent.sample(t)?[0];
        let share = if share.is_finite() { share.clamp(0.0, 1.0) } else { 0.0 };
        let u = match &self.by_length {
            Some(table) => {
                let x = share * (table.len() - 1) as f32;
                let i = (x.floor() as usize).min(table.len() - 2);
                table[i] + (table[i + 1] - table[i]) * (x - i as f32)
            }
            None => {
                let (t0, t1) = (self.path.keys.first()?.time, self.path.keys.last()?.time);
                t0 + (t1 - t0) * share
            }
        };
        self.path.sample(u)
    }
}

/// Whether every component is a finite number.
fn finite<const N: usize>(v: &[f32; N]) -> bool {
    v.iter().all(|x| x.is_finite())
}

impl<const N: usize> Channel<N> {
    /// Cursor-accelerated version of [`Self::sample`], matching it bit-for-bit for
    /// [`Channel::Keys`] and delegating other variants [design].
    #[inline]
    pub fn sample_with_cursor(&self, t: f32, cursor: &mut u32) -> Option<[f32; N]> {
        let raw = match self {
            Channel::Static(v) => *v,
            Channel::Keys(k) => k.sample_with_cursor(t, cursor),
            Channel::BSpline { start, stop, spline } => {
                let span = stop - start;
                let u = if span > 0.0 { (t - start) / span } else { 0.0 };
                spline.eval_array(u)
            }
            Channel::Path(p) => {
                let v = p.sample(t)?;
                Some(std::array::from_fn(|k| v.get(k).copied().unwrap_or(0.0)))
            }
        };
        raw.filter(finite)
    }

    /// The value at `t`; `None` where it is not a finite number (a broken file's keys,
    /// or finite keys whose interpolation overflows), so the caller keeps its rest value
    /// rather than passing NaN on to a transform.
    pub fn sample(&self, t: f32) -> Option<[f32; N]> {
        self.sample_raw(t).filter(finite)
    }

    fn sample_raw(&self, t: f32) -> Option<[f32; N]> {
        match self {
            Channel::Static(v) => *v,
            Channel::Keys(k) => k.sample(t),
            Channel::BSpline { start, stop, spline } => {
                let span = stop - start;
                let u = if span > 0.0 { (t - start) / span } else { 0.0 };
                spline.eval_array(u)
            }
            Channel::Path(p) => {
                let v = p.sample(t)?;
                Some(std::array::from_fn(|k| v.get(k).copied().unwrap_or(0.0)))
            }
        }
    }

    pub fn is_animated(&self) -> bool {
        !matches!(self, Channel::Static(_))
    }
}

/// Translation, rotation (quaternion w, x, y, z) and uniform scale over time.
#[derive(Debug, Clone, PartialEq)]
pub struct TransformTrack {
    pub translation: Channel<3>,
    pub rotation: Channel<4>,
    /// Euler XYZ rotation keys (radians), used instead of `rotation` when present.
    pub euler: Option<[Keys<1>; 3]>,
    pub scale: Channel<1>,
    /// The turn one cycle of a `BSRotAccumTransfInterpolator` adds to the next (w, x, y,
    /// z): its last rotation key relative to its first, `conj(first) · last`; `None` for
    /// every other interpolator. See [`TransformTrack::rotation_after`].
    pub per_cycle: Option<[f32; 4]>,
}

impl TransformTrack {
    /// Cursor-accelerated version of [`Self::rotation_at`]: uses `cursor` for O(1)
    /// sequential bracket lookup and, when `NVF_ANIM_NLERP` is enabled, hemisphere-aligned
    /// [`nlerp`] + fast normalization [design].
    #[inline]
    pub fn rotation_at_with_cursor(&self, t: f32, cursor: &mut TrackCursor) -> Option<[f32; 4]> {
        if let Some(e) = &self.euler {
            let a: [f32; 3] = std::array::from_fn(|k| e[k].sample_with_cursor(t, &mut cursor.euler[k]).map_or(0.0, |v| v[0]));
            return Some(euler_xyz_to_quat(a)).filter(finite);
        }
        let fast = nvf_anim_nlerp();
        match &self.rotation {
            Channel::Keys(k) => {
                let q = sample_quat_keys_with_cursor_mode(k, t, &mut cursor.rot, fast)?;
                if fast {
                    Some(q).filter(finite)
                } else {
                    Some(normalize(q)).filter(finite)
                }
            }
            other => {
                let q = other.sample_with_cursor(t, &mut cursor.rot)?;
                let n = if fast { normalize_fast(q) } else { normalize(q) };
                Some(n).filter(finite)
            }
        }
    }

    /// Cursor-accelerated version of [`Self::rotation_after`] [design].
    #[inline]
    pub fn rotation_after_with_cursor(&self, t: f32, cycles: i64, cursor: &mut TrackCursor) -> Option<[f32; 4]> {
        let q = self.rotation_at_with_cursor(t, cursor)?;
        match self.per_cycle {
            Some(d) if cycles != 0 => {
                let p = quat_mul(q, quat_pow(d, cycles));
                let n = if nvf_anim_nlerp() { normalize_fast(p) } else { normalize(p) };
                Some(n).filter(finite)
            }
            _ => Some(q),
        }
    }

    /// Rotation at `t` as a normalised quaternion (w, x, y, z); `None` where it is not
    /// a finite number.
    pub fn rotation_at(&self, t: f32) -> Option<[f32; 4]> {
        if let Some(e) = &self.euler {
            let a: [f32; 3] = std::array::from_fn(|k| e[k].sample(t).map_or(0.0, |v| v[0]));
            return Some(euler_xyz_to_quat(a)).filter(finite);
        }
        let fast = nvf_anim_nlerp();
        let q = match &self.rotation {
            Channel::Keys(k) => {
                let q = sample_quat_keys_mode(k, t, fast)?;
                return if fast { Some(q).filter(finite) } else { Some(normalize(q)).filter(finite) };
            }
            other => other.sample(t)?,
        };
        let n = if fast { normalize_fast(q) } else { normalize(q) };
        Some(n).filter(finite)
    }

    /// Rotation at `t` after `cycles` whole cycles of a looping clip: for a track with a
    /// [`Self::per_cycle`] turn, the keyed rotation followed by that turn `cycles` times,
    /// so each loop goes on from where the last one ended instead of jumping back to the
    /// first key (a wheel that keeps rolling); for any other track [`Self::rotation_at`].
    ///
    /// [documented: nif.xml `BSRotAccumTransfInterpolator`, an NiTransformInterpolator
    /// with no fields of its own; observed: the Securitron's `locomotion\mtforward.kf`
    /// keys `Bip01 Wheel` as its first key times a turn about the node's own X axis,
    /// 661° over the 2.67 s cycle, so its last key is 59° on from its first
    /// (docs/spec-notes/animation.md §9.12); hypothesis: the rotation adds up from cycle
    /// to cycle, from the name and from the keys, which end where a further cycle would
    /// go on from without a seam.]
    pub fn rotation_after(&self, t: f32, cycles: i64) -> Option<[f32; 4]> {
        let q = self.rotation_at(t)?;
        match self.per_cycle {
            Some(d) if cycles != 0 => Some(normalize(quat_mul(q, quat_pow(d, cycles)))).filter(finite),
            _ => Some(q),
        }
    }
}

/// Hamilton product `a · b` of quaternions (w, x, y, z).
fn quat_mul(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    let [aw, ax, ay, az] = a;
    let [bw, bx, by, bz] = b;
    [
        aw * bw - ax * bx - ay * by - az * bz,
        aw * bx + ax * bw + ay * bz - az * by,
        aw * by - ax * bz + ay * bw + az * bx,
        aw * bz + ax * by - ay * bx + az * bw,
    ]
}

/// The unit quaternion `d` (w, x, y, z) taken `n` times: the same axis, `n` times the
/// angle. The angle is worked in f64 and brought into one turn of the half angle, so a
/// clip looping for years of play (the wheel's 2.67 s cycle, 2^31 cycles in 180 years)
/// still turns by the right amount.
fn quat_pow(d: [f32; 4], n: i64) -> [f32; 4] {
    let [w, x, y, z] = d.map(f64::from);
    let s = (x * x + y * y + z * z).sqrt();
    if s == 0.0 {
        return [1.0, 0.0, 0.0, 0.0];
    }
    let half = (s.atan2(w) * n as f64).rem_euclid(std::f64::consts::TAU);
    let (sn, cs) = half.sin_cos();
    [cs as f32, (x / s * sn) as f32, (y / s * sn) as f32, (z / s * sn) as f32]
}

/// `q` at unit length; the identity for a zero or overflowing one. Divided by its largest
/// component first, so that the squares of large but finite keys do not overflow.
fn normalize(q: [f32; 4]) -> [f32; 4] {
    let m = q.iter().fold(0.0f32, |m, x| m.max(x.abs()));
    if !(m > 0.0 && m.is_finite()) {
        return [1.0, 0.0, 0.0, 0.0];
    }
    let q = q.map(|x| x / m);
    let len = (q.iter().map(|x| x * x).sum::<f32>()).sqrt();
    q.map(|x| x / len)
}

/// Fast unit normalization for normal finite quaternions, falling back to overflow-safe
/// [`normalize`] for tiny/huge/non-finite inputs [design].
#[inline]
fn normalize_fast(q: [f32; 4]) -> [f32; 4] {
    let len2 = q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3];
    if len2 > 1e-12 && len2.is_finite() {
        let inv = 1.0 / len2.sqrt();
        [q[0] * inv, q[1] * inv, q[2] * inv, q[3] * inv]
    } else {
        normalize(q)
    }
}

/// Hemisphere-aligned normalised linear interpolation along the shorter arc: avoids trig
/// (`acos`/`sin`) of [`slerp`] while staying within ~0.001 rad for typical animation
/// keyframe spacing [design].
#[inline]
pub fn nlerp(a: [f32; 4], b: [f32; 4], u: f32) -> [f32; 4] {
    let dot = a[0] * b[0] + a[1] * b[1] + a[2] * b[2] + a[3] * b[3];
    let sign = if dot < 0.0 { -1.0 } else { 1.0 };
    normalize_fast([
        a[0] + (sign * b[0] - a[0]) * u,
        a[1] + (sign * b[1] - a[1]) * u,
        a[2] + (sign * b[2] - a[2]) * u,
        a[3] + (sign * b[3] - a[3]) * u,
    ])
}

/// Spherical linear interpolation along the shorter arc [documented: Shoemake 1985,
/// "Animating rotation with quaternion curves"].
pub fn slerp(a: [f32; 4], b: [f32; 4], u: f32) -> [f32; 4] {
    let mut dot: f32 = a.iter().zip(&b).map(|(x, y)| x * y).sum();
    let b = if dot < 0.0 {
        dot = -dot;
        b.map(|x| -x)
    } else {
        b
    };
    if dot > 0.9995 {
        return normalize(std::array::from_fn(|k| a[k] + (b[k] - a[k]) * u));
    }
    let theta = dot.clamp(-1.0, 1.0).acos();
    let s = theta.sin();
    let (wa, wb) = (((1.0 - u) * theta).sin() / s, (u * theta).sin() / s);
    std::array::from_fn(|k| wa * a[k] + wb * b[k])
}

#[inline]
fn sample_quat_keys_mode(k: &Keys<4>, t: f32, use_nlerp: bool) -> Option<[f32; 4]> {
    let ks = &k.keys;
    let first = ks.first()?;
    if ks.len() == 1 || t <= first.time {
        return Some(if use_nlerp { normalize_fast(first.value) } else { first.value });
    }
    let last = ks.last().unwrap();
    if t >= last.time {
        return Some(if use_nlerp { normalize_fast(last.value) } else { last.value });
    }
    let i = ks.partition_point(|x| x.time <= t).saturating_sub(1).min(ks.len() - 2);
    let (a, b) = (&ks[i], &ks[i + 1]);
    if k.kind == KeyKind::Constant {
        return Some(if use_nlerp { normalize_fast(a.value) } else { a.value });
    }
    let span = b.time - a.time;
    let u = if span > 0.0 { (t - a.time) / span } else { 0.0 };
    Some(if use_nlerp { nlerp(a.value, b.value, u) } else { slerp(a.value, b.value, u) })
}

#[inline]
fn sample_quat_keys_with_cursor_mode(k: &Keys<4>, t: f32, cursor: &mut u32, use_nlerp: bool) -> Option<[f32; 4]> {
    let ks = &k.keys;
    let first = ks.first()?;
    if ks.len() == 1 || t <= first.time {
        *cursor = 0;
        return Some(if use_nlerp { normalize_fast(first.value) } else { first.value });
    }
    let last = ks.last().unwrap();
    if t >= last.time {
        *cursor = (ks.len() - 2) as u32;
        return Some(if use_nlerp { normalize_fast(last.value) } else { last.value });
    }
    let last_bracket = ks.len() - 2;
    let c = *cursor as usize;
    let i = if c <= last_bracket && ks[c].time <= t && t < ks[c + 1].time {
        c
    } else if c + 1 <= last_bracket && ks[c + 1].time <= t && t < ks[c + 2].time {
        *cursor = (c + 1) as u32;
        c + 1
    } else {
        let idx = ks.partition_point(|x| x.time <= t).saturating_sub(1).min(last_bracket);
        *cursor = idx as u32;
        idx
    };
    let (a, b) = (&ks[i], &ks[i + 1]);
    if k.kind == KeyKind::Constant {
        return Some(if use_nlerp { normalize_fast(a.value) } else { a.value });
    }
    let span = b.time - a.time;
    let u = if span > 0.0 { (t - a.time) / span } else { 0.0 };
    Some(if use_nlerp { nlerp(a.value, b.value, u) } else { slerp(a.value, b.value, u) })
}

/// Cursor-accelerated quaternion key sampling (`nlerp` when `NVF_ANIM_NLERP` is enabled,
/// `slerp` otherwise) [design].
#[inline]
pub fn sample_quat_keys_with_cursor(k: &Keys<4>, t: f32, cursor: &mut u32) -> Option<[f32; 4]> {
    sample_quat_keys_with_cursor_mode(k, t, cursor, nvf_anim_nlerp())
}

/// Quaternion keys: step for constant keys, slerp otherwise. Quadratic and TBC rotation
/// keys are approximated by slerp between neighbouring keys [hypothesis: the original
/// uses a smoother quaternion spline; 180 of 213,701 transform tracks use TBC rotation
/// keys and none use quadratic ones, observed].
pub fn sample_quat_keys(k: &Keys<4>, t: f32) -> Option<[f32; 4]> {
    sample_quat_keys_mode(k, t, false)
}

/// Rotation applying X, then Y, then Z about fixed axes [hypothesis: the order used by
/// nif.xml XYZ_ROTATION_KEY data; only a handful of files use it].
pub fn euler_xyz_to_quat(a: [f32; 3]) -> [f32; 4] {
    let (sx, cx) = (a[0] / 2.0).sin_cos();
    let (sy, cy) = (a[1] / 2.0).sin_cos();
    let (sz, cz) = (a[2] / 2.0).sin_cos();
    // q = qz * qy * qx
    [
        cz * cy * cx + sz * sy * sx,
        cz * cy * sx - sz * sy * cx,
        cz * sy * cx + sz * cy * sx,
        sz * cy * cx - cz * sy * sx,
    ]
}

/// What a controlled block drives.
// A track is read once when its sequence loads and its transform is then shared behind an
// `Arc` (`anim_play::Clip`), so the size of the transform variant costs nothing per frame.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq)]
pub enum TrackData {
    Transform(TransformTrack),
    /// An interpolator type the animation layer does not evaluate yet (its type name).
    Other(String),
    /// No interpolator (null reference).
    None,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Track {
    pub node_name: Option<String>,
    pub controller_type: Option<String>,
    pub priority: Option<i64>,
    pub data: TrackData,
    /// The on/off values of a `NiBoolInterpolator` (or `NiBoolTimelineInterpolator`)
    /// track (`data` is then `Other`): under a `NiVisController`, whether the node is
    /// shown.
    pub bools: Option<BoolTrack>,
    /// The controlled block's controller ID: which member of the target the controller
    /// drives, e.g. `SELF_ILLUM` under a `NiMaterialColorController`, `0-0-TT_TRANSLATE_U`
    /// under a `NiTextureTransformController` [observed: docs/spec-notes/activators.md §2].
    pub controller_id: Option<String>,
    /// The values of a `NiFloatInterpolator` or `NiPoint3Interpolator` track (`data` is
    /// then `Other`): a colour, a texture offset, a multiplier.
    pub values: Option<ValueTrack>,
    /// The controlled block's interpolator ID: which of the controller's interpolators
    /// the track feeds; under a `NiGeomMorpherController`, the morph's frame name
    /// [observed: `utilitypolewsmall01nv.nif`'s Idle names `Base`,
    /// `UtilityPoleWSmall01WireM01` and `…M02`, its morphs' frame names;
    /// docs/spec-notes/vertex-morphs.md §1].
    pub interpolator_id: Option<String>,
}

/// A `NiFloatInterpolator` or `NiPoint3Interpolator` evaluated: its keys (`NiFloatData`,
/// `NiPosData`), else its own value; or a compressed B-spline one.
#[derive(Debug, Clone, PartialEq)]
pub enum ValueTrack {
    Float(Channel<1>),
    Point3(Channel<3>),
}

impl ValueTrack {
    /// The value at `t`; a float track gives its value three times.
    pub fn at(&self, t: f32) -> Option<[f32; 3]> {
        match self {
            ValueTrack::Float(c) => c.sample(t).map(|[v]| [v, v, v]),
            ValueTrack::Point3(c) => c.sample(t),
        }
    }
}

/// The float or point3 interpolator at block `idx`, by its type name.
pub fn value_track(dec: &Decoded, idx: i32, type_name: &str) -> Option<ValueTrack> {
    let s = dec.get(idx)?;
    // nif.xml marks an unset value with -FLT_MAX [documented].
    let valid = |x: f32| x > -3.0e38;
    let group = s.block_ref("data").and_then(|r| dec.get(r)).and_then(|d| d.strukt("data"));
    match type_name {
        "NiFloatInterpolator" => {
            let keys = group.and_then(Keys::<1>::from_group).filter(|k| !k.is_empty());
            Some(ValueTrack::Float(match keys {
                Some(k) => Channel::Keys(k),
                None => Channel::Static(s.float("value").filter(|v| valid(*v)).map(|v| [v])),
            }))
        }
        "NiPoint3Interpolator" => {
            let keys = group.and_then(Keys::<3>::from_group).filter(|k| !k.is_empty());
            Some(ValueTrack::Point3(match keys {
                Some(k) => Channel::Keys(k),
                None => Channel::Static(s.floats("value").and_then(|v| <[f32; 3]>::try_from(v).ok()).filter(|v| v.iter().all(|x| valid(*x)))),
            }))
        }
        // Compressed B-spline values: the Securitron screens' glow in `mtidle.kf` and
        // `talking.kf` [observed; documented: nif.xml NiBSplineCompPoint3Interpolator
        // "position offset" and "half range", NiBSplineCompFloatInterpolator "float
        // offset" and "half range", decompressed as the transform ones are].
        "NiBSplineCompPoint3Interpolator" => {
            let (start, stop) = (s.float("start_time")?, s.float("stop_time")?);
            Some(ValueTrack::Point3(match bspline_channel(dec, s, "handle", 3, Some(("position_offset", "position_half_range"))) {
                Some(spline) => Channel::BSpline { start, stop, spline },
                None => Channel::Static(s.floats("value").and_then(|v| <[f32; 3]>::try_from(v).ok()).filter(|v| v.iter().all(|x| valid(*x)))),
            }))
        }
        "NiBSplineCompFloatInterpolator" => {
            let (start, stop) = (s.float("start_time")?, s.float("stop_time")?);
            Some(ValueTrack::Float(match bspline_channel(dec, s, "handle", 1, Some(("float_offset", "float_half_range"))) {
                Some(spline) => Channel::BSpline { start, stop, spline },
                None => Channel::Static(s.float("value").filter(|v| valid(*v)).map(|v| [v])),
            }))
        }
        _ => None,
    }
}

/// A `NiBoolInterpolator` evaluated: its own value, or the step keys of its `NiBoolData`
/// [observed: `2hhholster.kf` hides weapon parts with a keyless value, `2hhequip.kf`
/// with one key per frame; docs/spec-notes/animation.md §9.7].
#[derive(Debug, Clone, PartialEq, Default)]
pub struct BoolTrack {
    /// The interpolator's own value (the schema's `value` field; 2 there stands for none).
    pub value: Option<bool>,
    /// (time, value) keys, in time order.
    pub keys: Vec<(f32, bool)>,
}

impl BoolTrack {
    /// The value at time `t`: that of the last key at or before `t` (of the first key
    /// before them all) [hypothesis: keys step, they do not blend]; without keys, the
    /// interpolator's own value.
    pub fn at(&self, t: f32) -> Option<bool> {
        match self.keys.iter().rev().find(|(time, _)| *time <= t + 1e-4).or(self.keys.first()) {
            Some((_, v)) => Some(*v),
            None => self.value,
        }
    }
}

/// The `NiBoolInterpolator` at block `idx`.
pub fn bool_track(dec: &Decoded, idx: i32) -> Option<BoolTrack> {
    let s = dec.get(idx)?;
    let as_bool = |v: &Value| match v {
        Value::Bool(b) => Some(*b),
        Value::Int(0) => Some(false),
        Value::Int(1) => Some(true),
        _ => None,
    };
    let value = s.get("value").and_then(as_bool);
    let mut keys = Vec::new();
    if let Some(group) = s.block_ref("data").and_then(|r| dec.get(r)).and_then(|d| d.strukt("data")) {
        for k in group.list("keys").unwrap_or_default() {
            let Value::Struct(k) = k else { continue };
            if let (Some(t), Some(v)) = (k.float("time"), k.get("value").and_then(as_bool)) {
                keys.push((t, v));
            }
        }
    }
    Some(BoolTrack { value, keys })
}

#[derive(Debug, Clone, PartialEq)]
pub struct Sequence {
    pub block: usize,
    pub name: Option<String>,
    pub start_time: f32,
    pub stop_time: f32,
    pub frequency: f32,
    /// nif.xml CycleType: 0 loop, 1 reverse, 2 clamp.
    pub cycle_type: i64,
    pub accum_root_name: Option<String>,
    pub text_keys: Vec<(f32, String)>,
    pub tracks: Vec<Track>,
}

/// Text of a ControlledBlock string: the string itself (20.1.0.1+) or a string-palette
/// offset (older files).
fn cb_string(dec: &Decoded, cb: &Struct, name: &str) -> Option<String> {
    if let Some(t) = cb.text(name) {
        return Some(t.to_string());
    }
    let off = cb.int(&format!("{name}_offset"))?;
    if off < 0 || off == 0xFFFF_FFFF {
        return None;
    }
    let palette = dec.get(cb.block_ref("string_palette")?)?;
    // Offsets count bytes of the on-disk (Windows-1252) palette.
    let bytes = fnv_util::text::encode(palette.text("palette")?)?;
    let start = off as usize;
    if start > bytes.len() {
        return None;
    }
    let end = bytes[start..].iter().position(|&b| b == 0).map_or(bytes.len(), |p| start + p);
    Some(fnv_util::text::decode(&bytes[start..end]))
}

/// Static pose parts of an NiQuatTransform: translation, rotation, scale.
type StaticPose = (Option<[f32; 3]>, Option<[f32; 4]>, Option<[f32; 1]>);

fn quat_transform(s: Option<&Struct>) -> StaticPose {
    let Some(s) = s else { return (None, None, None) };
    // nif.xml marks unused parts of an NiQuatTransform with -FLT_MAX [documented].
    let valid = |x: f32| x > -3.0e38;
    let t = s.floats("translation").and_then(|v| <[f32; 3]>::try_from(v).ok()).filter(|v| v.iter().all(|x| valid(*x)));
    let r = s.floats("rotation").and_then(|v| <[f32; 4]>::try_from(v).ok()).filter(|v| v.iter().all(|x| valid(*x)));
    let sc = s.float("scale").filter(|x| valid(*x)).map(|x| [x]);
    (t, r, sc)
}

fn bspline_channel(
    dec: &Decoded,
    it: &Struct,
    handle: &str,
    dim: usize,
    compact: Option<(&str, &str)>,
) -> Option<BSplineChannel> {
    let h = it.int(handle)?;
    if h == 0xFFFF || h < 0 {
        return None;
    }
    let data = dec.get(it.block_ref("spline_data")?)?;
    // A broken file's negative or huge count gives no channel.
    let n = usize::try_from(dec.get(it.block_ref("basis_data")?)?.int("num_control_points")?).ok()?;
    let h = h as usize;
    let end = n.checked_mul(dim)?.checked_add(h)?;
    let points: Vec<f32> = match compact {
        Some((off, half)) => {
            let (o, r) = (it.float(off)?, it.float(half)?);
            let cps = data.ints("compact_control_points")?;
            cps.get(h..end)?.iter().map(|&c| o + (c as f32 / 32767.0) * r).collect()
        }
        None => data.floats("float_control_points")?.get(h..end)?.to_vec(),
    };
    Some(BSplineChannel { dim, points })
}

/// The turn a cycle of `track`'s rotation keys makes, `conj(first) · last`, for
/// [`TransformTrack::per_cycle`]; `None` without at least two keys or for a turn that is
/// not a finite number.
fn per_cycle_turn(track: &TransformTrack) -> Option<[f32; 4]> {
    let (from, to) = match (&track.euler, &track.rotation) {
        (Some(e), _) => {
            let times = e.iter().flat_map(|k| k.keys.iter().map(|x| x.time));
            (times.clone().fold(f32::INFINITY, f32::min), times.fold(f32::NEG_INFINITY, f32::max))
        }
        (None, Channel::Keys(k)) => (k.keys.first()?.time, k.keys.last()?.time),
        _ => return None,
    };
    // Keys over no time (or at no finite time) make no cycle.
    if to.partial_cmp(&from) != Some(std::cmp::Ordering::Greater) {
        return None;
    }
    let [w, x, y, z] = track.rotation_at(from)?;
    Some(normalize(quat_mul([w, -x, -y, -z], track.rotation_at(to)?))).filter(finite)
}

/// Build the transform track for an interpolator block, if it is a transform type.
pub fn transform_track(dec: &Decoded, idx: i32, type_name: &str) -> Option<TransformTrack> {
    let it = dec.get(idx)?;
    let (t0, r0, s0) = quat_transform(it.strukt("transform"));
    match type_name {
        // A `BSRotAccumTransfInterpolator` is an NiTransformInterpolator with no fields of
        // its own [documented: schemas/nif/anim.json, nif.xml], read as one, whose rotation
        // adds up from cycle to cycle ([`TransformTrack::rotation_after`]): the
        // Securitron's wheel in its walk, the first-person saw blade's spin
        // (docs/spec-notes/animation.md §9.12).
        "NiTransformInterpolator" | "BSRotAccumTransfInterpolator" => {
            let mut track = TransformTrack {
                translation: Channel::Static(t0),
                rotation: Channel::Static(r0),
                euler: None,
                scale: Channel::Static(s0),
                per_cycle: None,
            };
            if let Some(data) = it.block_ref("data").and_then(|d| dec.get(d)) {
                if let Some(g) = data.strukt("translations").and_then(Keys::<3>::from_group).filter(|k| !k.is_empty()) {
                    track.translation = Channel::Keys(g);
                }
                if let Some(g) = data.strukt("scales").and_then(Keys::<1>::from_group).filter(|k| !k.is_empty()) {
                    track.scale = Channel::Keys(g);
                }
                let kind = data.int("rotation_type").and_then(KeyKind::from_raw);
                match kind {
                    Some(KeyKind::XyzRotation) => {
                        if let Some(groups) = data.list("xyz_rotations") {
                            let g: Vec<Keys<1>> = groups
                                .iter()
                                .filter_map(|g| match g {
                                    Value::Struct(s) => Keys::<1>::from_group(s),
                                    _ => None,
                                })
                                .collect();
                            if let Ok(g) = <[Keys<1>; 3]>::try_from(g) {
                                track.euler = Some(g);
                            }
                        }
                    }
                    Some(k) => {
                        if let Some(keys) = data.list("quaternion_keys").and_then(|l| Keys::<4>::from_list(k, l)) {
                            if !keys.is_empty() {
                                track.rotation = Channel::Keys(keys);
                            }
                        }
                    }
                    None => {}
                }
            }
            if type_name == "BSRotAccumTransfInterpolator" {
                track.per_cycle = per_cycle_turn(&track);
            }
            Some(track)
        }
        // A node aimed at another (a camera at its target): its place comes from its
        // translation interpolator (an `NiPoint3Interpolator`); the aim is left to the
        // caller, who knows the target node (`look_at_name`) [documented: nif.xml
        // NiLookAtInterpolator; observed: `nv_roulette-table.nif`'s `Camera01` in its
        // `Spin_1`–`Spin_3` sequences, docs/spec-notes/roulette.md §6].
        "NiLookAtInterpolator" => {
            let place = it.block_ref("translation_interpolator").and_then(|r| value_track(dec, r, "NiPoint3Interpolator"));
            let translation = match place {
                Some(ValueTrack::Point3(c)) => c,
                _ => Channel::Static(t0),
            };
            Some(TransformTrack { translation, rotation: Channel::Static(None), euler: None, scale: Channel::Static(None), per_cycle: None })
        }
        // A node moved along a curve: the dust devils' and drifting dust's movers
        // (docs/spec-notes/particles.md §6.8). Its rotation and scale are the node's own.
        "NiPathInterpolator" => {
            let keys3 = |field: &str| it.block_ref(field).and_then(|r| dec.get(r)).and_then(|d| d.strukt("data")).and_then(Keys::<3>::from_group).filter(|k| !k.is_empty());
            let path = keys3("path_data")?;
            let percent = it.block_ref("percent_data").and_then(|r| dec.get(r)).and_then(|d| d.strukt("data")).and_then(Keys::<1>::from_group).filter(|k| !k.is_empty())?;
            let constant_velocity = it.int("flags").is_some_and(|f| f & (1 << 4) != 0);
            Some(TransformTrack {
                translation: Channel::Path(Box::new(PathChannel::new(path, percent, constant_velocity))),
                rotation: Channel::Static(None),
                euler: None,
                scale: Channel::Static(None),
                per_cycle: None,
            })
        }
        "NiBSplineCompTransformInterpolator" | "NiBSplineTransformInterpolator" => {
            let comp = type_name == "NiBSplineCompTransformInterpolator";
            let (start, stop) = (it.float("start_time")?, it.float("stop_time")?);
            let ch = |handle: &str, dim: usize, off: &'static str, half: &'static str| {
                bspline_channel(dec, it, handle, dim, comp.then_some((off, half)))
            };
            let wrap3 = |c: Option<BSplineChannel>, s: Option<[f32; 3]>| match c {
                Some(spline) => Channel::BSpline { start, stop, spline },
                None => Channel::Static(s),
            };
            Some(TransformTrack {
                translation: wrap3(ch("translation_handle", 3, "translation_offset", "translation_half_range"), t0),
                rotation: match ch("rotation_handle", 4, "rotation_offset", "rotation_half_range") {
                    Some(spline) => Channel::BSpline { start, stop, spline },
                    None => Channel::Static(r0),
                },
                euler: None,
                scale: match ch("scale_handle", 1, "scale_offset", "scale_half_range") {
                    Some(spline) => Channel::BSpline { start, stop, spline },
                    None => Channel::Static(s0),
                },
                per_cycle: None,
            })
        }
        _ => None,
    }
}

/// A `BSTreadTransfInterpolator` (under a `BSTreadTransfController`) as one transform
/// track per link it names: each link goes from its first transform to its second as its
/// `NiFloatData` goes from 0 to 1, translation in a straight line and rotation by slerp
/// [documented: nif.xml `BSTreadTransfInterpolator`, `BSTreadTransform` (a name and two
/// NiQuatTransforms) and a data ref; observed: the Ripper's `1hmidle.kf` (both rigs,
/// `sneak1hmidle.kf`), 36 links `##ripperTooth01`–`36` whose second transform is the
/// first of the link two on, and NiFloatData 0 → 1 linear over the 0.333 s looping Idle;
/// hypothesis: that the float blends the two transforms, from those places, which make
/// each loop end where the next begins (issue #5805)]. The tracks have a key at each
/// float key, so a linear float gives the blend exactly. A link without a usable
/// transform, or a block without float keys, gives no track.
pub fn tread_tracks(dec: &Decoded, idx: i32) -> Vec<(String, TransformTrack)> {
    let Some(it) = dec.get(idx) else { return Vec::new() };
    let Some(float) = it.block_ref("data").and_then(|r| dec.get(r)).and_then(|d| d.strukt("data")).and_then(Keys::<1>::from_group).filter(|k| !k.is_empty()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for link in it.list("tread_transforms").unwrap_or_default() {
        let Value::Struct(link) = link else { continue };
        let Some(name) = link.text("name").map(str::to_string) else { continue };
        let ((Some(t1), Some(r1), _), (Some(t2), Some(r2), _)) = (quat_transform(link.strukt("transform_1")), quat_transform(link.strukt("transform_2"))) else { continue };
        let translation = Keys { kind: KeyKind::Linear, keys: float.keys.iter().map(|k| linear_key(k.time, std::array::from_fn(|i| t1[i] + (t2[i] - t1[i]) * k.value[0]))).collect() };
        let rotation = Keys { kind: KeyKind::Linear, keys: float.keys.iter().map(|k| linear_key(k.time, slerp(r1, r2, k.value[0]))).collect() };
        out.push((name, TransformTrack { translation: Channel::Keys(translation), rotation: Channel::Keys(rotation), euler: None, scale: Channel::Static(None), per_cycle: None }));
    }
    out
}

/// A linear key at `time`.
fn linear_key<const N: usize>(time: f32, value: [f32; N]) -> Key<N> {
    Key { time, value, forward: [0.0; N], backward: [0.0; N], tbc: [0.0; 3] }
}

/// Every NiControllerSequence in a decoded file.
pub fn sequences(file: &crate::NifFile, dec: &Decoded) -> Vec<Sequence> {
    let mut out = Vec::new();
    for (i, b) in file.blocks.iter().enumerate() {
        if b.type_name != "NiControllerSequence" {
            continue;
        }
        let Ok(s) = &dec.blocks[i] else { continue };
        let mut text_keys = Vec::new();
        if let Some(tk) = s.block_ref("text_keys").and_then(|r| dec.get(r)) {
            for k in tk.list("text_keys").unwrap_or_default() {
                if let Value::Struct(k) = k {
                    text_keys.push((k.float("time").unwrap_or(0.0), k.text("value").unwrap_or_default().to_string()));
                }
            }
        }
        let mut tracks = Vec::new();
        for cb in s.list("controlled_blocks").unwrap_or_default() {
            let Value::Struct(cb) = cb else { continue };
            let interp = cb.block_ref("interpolator").unwrap_or(-1);
            // A chain's interpolator drives one node per link: a track for each.
            if usize::try_from(interp).ok().and_then(|x| file.blocks.get(x)).is_some_and(|b| b.type_name == "BSTreadTransfInterpolator") {
                tracks.extend(tread_tracks(dec, interp).into_iter().map(|(name, t)| Track {
                    node_name: Some(name),
                    controller_type: Some("NiTransformController".into()),
                    priority: cb.int("priority"),
                    data: TrackData::Transform(t),
                    bools: None,
                    controller_id: None,
                    values: None,
                    interpolator_id: None,
                }));
                continue;
            }
            let data = match usize::try_from(interp).ok().and_then(|x| file.blocks.get(x)) {
                None => TrackData::None,
                Some(ib) => match transform_track(dec, interp, &ib.type_name) {
                    Some(t) => TrackData::Transform(t),
                    None => TrackData::Other(ib.type_name.clone()),
                },
            };
            let bools = match &data {
                // NiBoolTimelineInterpolator is a NiBoolInterpolator with no fields of its
                // own [documented: nif.xml, schemas/nif/anim.json]: six tracks of the base
                // meshes' sequences use it.
                TrackData::Other(kind) if kind == "NiBoolInterpolator" || kind == "NiBoolTimelineInterpolator" => bool_track(dec, interp),
                _ => None,
            };
            let values = match &data {
                TrackData::Other(kind) => value_track(dec, interp, kind),
                _ => None,
            };
            tracks.push(Track {
                node_name: cb_string(dec, cb, "node_name"),
                controller_type: cb_string(dec, cb, "controller_type"),
                priority: cb.int("priority"),
                data,
                bools,
                controller_id: cb_string(dec, cb, "controller_id"),
                values,
                interpolator_id: cb_string(dec, cb, "interpolator_id"),
            });
        }
        out.push(Sequence {
            block: i,
            name: s.text("name").map(str::to_string),
            start_time: s.float("start_time").unwrap_or(0.0),
            stop_time: s.float("stop_time").unwrap_or(0.0),
            frequency: s.float("frequency").unwrap_or(1.0),
            cycle_type: s.int("cycle_type").unwrap_or(0),
            accum_root_name: s.text("accum_root_name").map(str::to_string),
            text_keys,
            tracks,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_places_follow_the_share_of_the_curve() {
        // Two straight spans: 100 units by time 0.5, then 300 more by time 1.
        let path = Keys { kind: KeyKind::Linear, keys: vec![key(0.0, [0.0, 0.0, 0.0]), key(0.5, [100.0, 0.0, 0.0]), key(1.0, [400.0, 0.0, 0.0])] };
        // Along the whole curve over 12 s, as fxdustwhirlwind01.nif's percent keys.
        let percent = Keys { kind: KeyKind::Linear, keys: vec![key(0.0, [0.0]), key(12.0, [1.0])] };
        let by_time = PathChannel::new(path.clone(), percent.clone(), false);
        let by_length = PathChannel::new(path, percent, true);
        // Halfway in time: the middle key by key time, half of the 400 units by length.
        assert!((by_time.sample(6.0).unwrap()[0] - 100.0).abs() < 1e-3);
        assert!((by_length.sample(6.0).unwrap()[0] - 200.0).abs() < 1.0, "{:?}", by_length.sample(6.0));
        // Held at the ends.
        assert_eq!(by_length.sample(0.0).unwrap()[0], 0.0);
        assert!((by_length.sample(20.0).unwrap()[0] - 400.0).abs() < 1e-3);
        let channel: Channel<3> = Channel::Path(Box::new(by_length));
        assert!(channel.is_animated() && (channel.sample(3.0).unwrap()[0] - 100.0).abs() < 1.0);
    }

    fn morph(name: &str, vectors: Vec<[f32; 3]>) -> MorphTarget {
        MorphTarget { name: Some(name.into()), vectors, weight: None, stored_weight: 0.0, interpolator_type: None }
    }

    #[test]
    fn morphs_add_weighted_offsets_to_the_base_and_take_an_idle_sequence() {
        // A wire of two vertices whose second sags by morph `M01` (relative targets).
        let mut g = GeomMorpher {
            controller: 7,
            target: 26,
            flags: 108,
            start_time: 0.0,
            stop_time: 10.0,
            frequency: 1.0,
            phase: 0.0,
            update_normals: false,
            relative: true,
            num_vertices: 2,
            morphs: vec![morph("Base", vec![[0.0; 3], [100.0, 0.0, 0.0]]), morph("M01", vec![[0.0; 3], [0.0, 0.0, -8.0]])],
        };
        assert!(!g.is_free() && !g.moves());
        let mut out = Vec::new();
        g.positions_at(5.0, &mut out);
        assert_eq!(out, vec![[0.0; 3], [100.0, 0.0, 0.0]]);
        let ramp = Keys { kind: KeyKind::Linear, keys: vec![key(0.0, [0.0]), key(4.0, [1.0])] };
        let cb = |id: &str, values: Option<ValueTrack>| Track {
            node_name: Some("Wire:0".into()),
            controller_type: Some("NiGeomMorpherController".into()),
            priority: Some(0),
            data: TrackData::Other("NiFloatInterpolator".into()),
            bools: None,
            controller_id: None,
            values,
            interpolator_id: Some(id.into()),
        };
        let seq = Sequence {
            block: 5,
            name: Some("Idle".into()),
            start_time: 0.0,
            stop_time: 4.0,
            frequency: 1.0,
            cycle_type: 0,
            accum_root_name: None,
            text_keys: Vec::new(),
            tracks: vec![cb("Base", Some(ValueTrack::Float(Channel::Static(Some([1.0]))))), cb("M01", Some(ValueTrack::Float(Channel::Keys(ramp))))],
        };
        assert_eq!(g.take_sequence(&seq, "Other:0"), 0);
        assert_eq!(g.take_sequence(&seq, "Wire:0"), 2);
        // The sequence's loop replaces the controller's clamp.
        assert_eq!(((g.flags >> 1) & 3, g.stop_time), (0, 4.0));
        assert!(g.moves());
        g.positions_at(2.0, &mut out);
        assert_eq!(out, vec![[0.0; 3], [100.0, 0.0, -4.0]]);
    }

    fn track(rotation: Channel<4>) -> TransformTrack {
        TransformTrack { translation: Channel::Static(None), rotation, euler: None, scale: Channel::Static(None), per_cycle: None }
    }

    #[test]
    fn broken_keys_sample_to_finite_values_or_none() {
        let times = [f32::NAN, f32::NEG_INFINITY, -1.0, 0.0, 0.25, 0.5, 1.0, 3.0, f32::INFINITY, f32::MAX];
        // No keys, keys out of order, three keys at one time, NaN and infinite values and
        // times, values whose interpolation overflows; under every kind of interpolation,
        // with tangents and TBC parameters that overflow too.
        let sets: Vec<Vec<Key<3>>> = vec![
            Vec::new(),
            vec![key(1.0, [1.0; 3]), key(0.0, [0.0; 3]), key(0.5, [2.0; 3])],
            vec![key(0.5, [1.0; 3]), key(0.5, [2.0; 3]), key(0.5, [3.0; 3])],
            vec![key(0.0, [f32::NAN; 3]), key(1.0, [0.0; 3])],
            vec![key(f32::NAN, [0.0; 3]), key(1.0, [f32::INFINITY; 3])],
            vec![key(0.0, [-3.0e38; 3]), key(1.0, [3.0e38; 3])],
        ];
        for kind in [KeyKind::Linear, KeyKind::Quadratic, KeyKind::Tbc, KeyKind::XyzRotation, KeyKind::Constant] {
            for ks in &sets {
                for wild in [false, true] {
                    let mut ks = ks.clone();
                    if wild {
                        for k in &mut ks {
                            k.forward = [1.0e38; 3];
                            k.backward = [-1.0e38; 3];
                            k.tbc = [5.0e18, -5.0e18, 1.0e19];
                        }
                    }
                    let c = Channel::Keys(Keys { kind, keys: ks });
                    for t in times {
                        assert!(c.sample(t).is_none_or(|v| finite(&v)), "{kind:?} at {t}");
                    }
                }
            }
        }
        assert_eq!(Channel::<3>::Keys(Keys { kind: KeyKind::Linear, keys: Vec::new() }).sample(0.0), None);
        assert_eq!(Channel::Static(Some([f32::NAN])).sample(0.0), None);
        // Good keys still sample.
        let good = Channel::Keys(Keys { kind: KeyKind::Linear, keys: vec![key(0.0, [0.0]), key(1.0, [2.0])] });
        assert_eq!(good.sample(0.5), Some([1.0]));
    }

    #[test]
    fn broken_rotations_are_unit_quaternions_or_none() {
        let quats = [[0.0; 4], [f32::NAN, 0.0, 0.0, 0.0], [f32::INFINITY, 0.0, 0.0, 0.0], [1.0e30, 1.0e30, 0.0, 0.0], [-3.0e38, 3.0e38, 3.0e38, 0.0], [1.0e-30, 0.0, 0.0, 0.0]];
        for kind in [KeyKind::Linear, KeyKind::Tbc, KeyKind::Constant] {
            for a in quats {
                for b in quats {
                    let t = track(Channel::Keys(Keys { kind, keys: vec![key(0.0, a), key(1.0, b)] }));
                    for time in [f32::NAN, 0.0, 0.3, 0.5, 1.0, f32::INFINITY] {
                        if let Some(q) = t.rotation_at(time) {
                            let len = q.iter().map(|x| x * x).sum::<f32>().sqrt();
                            assert!((len - 1.0).abs() < 1e-3, "{a:?} to {b:?} at {time}: {q:?}");
                        }
                    }
                }
            }
        }
        // Huge but finite values keep their direction (their squares overflowed to a
        // zero quaternion before).
        let q = track(Channel::Static(Some([1.0e30, 1.0e30, 0.0, 0.0]))).rotation_at(0.0).unwrap();
        assert!((q[0] - q[1]).abs() < 1e-6 && (q[0] - 0.5f32.sqrt()).abs() < 1e-4);
        // NaN Euler angles give no rotation.
        let e = |v: f32| Keys { kind: KeyKind::Linear, keys: vec![key(0.0, [v])] };
        let t = TransformTrack { euler: Some([e(0.0), e(f32::NAN), e(0.0)]), ..track(Channel::Static(None)) };
        assert_eq!(t.rotation_at(0.0), None);
    }

    #[test]
    fn broken_splines_and_paths_do_not_panic() {
        // No points, points not a multiple of the width, a width of zero, NaN points,
        // points whose blend overflows.
        let splines = [(3, vec![]), (3, vec![1.0; 7]), (0, vec![1.0; 4]), (3, vec![f32::NAN; 12]), (1, vec![3.0e38, -3.0e38, 3.0e38, -3.0e38, 3.0e38])];
        for (dim, points) in splines {
            let spline = BSplineChannel { dim, points };
            for (start, stop) in [(0.0, 1.0), (1.0, 1.0), (1.0, 0.0), (f32::NAN, 1.0), (0.0, f32::INFINITY)] {
                let c3 = Channel::<3>::BSpline { start, stop, spline: spline.clone() };
                let c1 = Channel::<1>::BSpline { start, stop, spline: spline.clone() };
                for t in [f32::NAN, -1.0, 0.0, 0.5, 1.0, 2.0, f32::INFINITY] {
                    assert!(c3.sample(t).is_none_or(|v| finite(&v)));
                    assert!(c1.sample(t).is_none_or(|v| finite(&v)));
                    let _ = spline.eval(t);
                }
            }
        }
        // A path of one key, a path standing at one place, a NaN percent.
        let one = Keys { kind: KeyKind::Linear, keys: vec![key(0.0, [1.0, 2.0, 3.0])] };
        let still = Keys { kind: KeyKind::Linear, keys: vec![key(0.0, [1.0; 3]), key(1.0, [1.0; 3])] };
        let nan = Keys { kind: KeyKind::Linear, keys: vec![key(0.0, [f32::NAN]), key(1.0, [f32::NAN])] };
        for path in [one, still] {
            for constant_velocity in [false, true] {
                let c = Channel::<3>::Path(Box::new(PathChannel::new(path.clone(), nan.clone(), constant_velocity)));
                for t in [f32::NAN, 0.0, 0.5, f32::INFINITY] {
                    assert!(c.sample(t).is_some_and(|v| finite(&v)));
                }
            }
        }
    }

    fn key<const N: usize>(time: f32, value: [f32; N]) -> Key<N> {
        Key { time, value, forward: [0.0; N], backward: [0.0; N], tbc: [0.0; 3] }
    }

    /// The turn of `deg` degrees about the unit axis `a`, (w, x, y, z).
    fn turn(a: [f32; 3], deg: f32) -> [f32; 4] {
        let (s, c) = (deg.to_radians() / 2.0).sin_cos();
        [c, a[0] * s, a[1] * s, a[2] * s]
    }

    /// Whether two quaternions give the same rotation (q and -q do).
    fn same_turn(a: [f32; 4], b: [f32; 4]) -> bool {
        a.iter().zip(&b).map(|(x, y)| x * y).sum::<f32>().abs() > 1.0 - 1e-5
    }

    /// A wheel's track as the Securitron's walk keys it: a slight fixed tilt, then a turn
    /// about the node's own X axis, 661° backwards over 81 keys in 2.67 s (its last key
    /// 59° on from the first).
    fn wheel() -> TransformTrack {
        let tilt = turn([0.0, 1.0, 0.0], 1.0);
        let keys = (0..=80).map(|k| key(k as f32 / 30.0, quat_mul(tilt, turn([1.0, 0.0, 0.0], -661.0 * k as f32 / 80.0)))).collect();
        let mut t = track(Channel::Keys(Keys { kind: KeyKind::Linear, keys }));
        t.per_cycle = per_cycle_turn(&t);
        t
    }

    #[test]
    fn an_accumulating_rotation_goes_on_from_where_the_last_cycle_ended() {
        let w = wheel();
        let (start, stop) = (0.0, 80.0 / 30.0);
        // One cycle's turn: the last key relative to the first, about X.
        assert!(same_turn(w.per_cycle.unwrap(), turn([1.0, 0.0, 0.0], -661.0)));
        // No seam: the end of cycle n is the start of cycle n + 1, either way round.
        for n in [-2, 0, 1, 7] {
            assert!(same_turn(w.rotation_after(stop, n).unwrap(), w.rotation_after(start, n + 1).unwrap()), "cycle {n}");
        }
        // Three cycles on, the wheel has turned three cycles' worth more.
        let t = 1.0;
        let tilt = turn([0.0, 1.0, 0.0], 1.0);
        let expect = quat_mul(tilt, turn([1.0, 0.0, 0.0], -661.0 * (t * 30.0 / 80.0) - 3.0 * 661.0));
        assert!(same_turn(w.rotation_after(t, 3).unwrap(), expect));
        // Cycle 0, and every other track, is the keyed rotation.
        assert_eq!(w.rotation_after(t, 0), w.rotation_at(t));
        let plain = TransformTrack { per_cycle: None, ..wheel() };
        assert_eq!(plain.rotation_after(t, 5), plain.rotation_at(t));
        // A wheel left rolling for days still turns by a finite, whole amount.
        assert!(w.rotation_after(t, 1 << 40).is_some_and(|q| finite(&q)));
        assert!(same_turn(quat_pow(turn([0.0, 0.0, 1.0], 90.0), 4), [1.0, 0.0, 0.0, 0.0]));
        // Many cycles on (a wheel rolling for a month), the right turn, not only a finite one.
        assert!(same_turn(quat_pow(turn([0.0, 0.0, 1.0], 90.0), 4_000_001), turn([0.0, 0.0, 1.0], 90.0)));
        // A tiny turn adds up too.
        assert!(same_turn(quat_pow(turn([1.0, 0.0, 0.0], 1e-4), 100_000), turn([1.0, 0.0, 0.0], 10.0)));
        assert!(same_turn(quat_pow(turn([0.0, 0.0, 1.0], 90.0), -1), turn([0.0, 0.0, 1.0], -90.0)));
    }

    #[test]
    fn a_turn_per_cycle_needs_two_keys() {
        let one = track(Channel::Keys(Keys { kind: KeyKind::Linear, keys: vec![key(0.0, [1.0, 0.0, 0.0, 0.0])] }));
        assert_eq!(per_cycle_turn(&one), None);
        assert_eq!(per_cycle_turn(&track(Channel::Static(Some([1.0, 0.0, 0.0, 0.0])))), None);
        // A NaN key (which `rotation_at` reads as no turn) never gives a NaN turn.
        let nan = track(Channel::Keys(Keys { kind: KeyKind::Linear, keys: vec![key(0.0, [1.0, 0.0, 0.0, 0.0]), key(1.0, [f32::NAN; 4])] }));
        assert!(per_cycle_turn(&nan).is_none_or(|q| finite(&q)));
    }

    #[test]
    fn bool_tracks_step() {
        let keyless = BoolTrack { value: Some(false), keys: Vec::new() };
        assert_eq!(keyless.at(0.5), Some(false));
        assert_eq!(BoolTrack::default().at(0.0), None);
        // 2hhequip.kf: hidden until the weapon is in the hand.
        let equip = BoolTrack { value: None, keys: vec![(0.0, false), (0.5, false), (0.533, true), (1.0, true)] };
        assert_eq!(equip.at(-1.0), Some(false));
        assert_eq!(equip.at(0.52), Some(false));
        assert_eq!(equip.at(0.533), Some(true));
        assert_eq!(equip.at(9.0), Some(true));
    }

    #[test]
    fn linear_and_constant_keys() {
        let mut k = Keys { kind: KeyKind::Linear, keys: vec![key(0.0, [0.0]), key(2.0, [10.0])] };
        assert_eq!(k.sample(1.0), Some([5.0]));
        assert_eq!(k.sample(-1.0), Some([0.0]));
        assert_eq!(k.sample(3.0), Some([10.0]));
        k.kind = KeyKind::Constant;
        assert_eq!(k.sample(1.9), Some([0.0]));
    }

    #[test]
    fn hermite_hits_endpoints_and_tbc_zero_is_catmull_rom() {
        let k = Keys {
            kind: KeyKind::Tbc,
            keys: vec![key(0.0, [0.0]), key(1.0, [1.0]), key(2.0, [4.0]), key(3.0, [9.0])],
        };
        assert_eq!(k.sample(1.0), Some([1.0]));
        assert_eq!(k.sample(2.0), Some([4.0]));
        // Catmull-Rom between 1 and 4 with tangents 2 and 4 at u=0.5:
        // 0.5·1 + 0.125·2 + 0.5·4 − 0.125·4 = 2.25.
        let v = k.sample(1.5).unwrap()[0];
        assert!((v - 2.25).abs() < 1e-5, "{v}");
    }

    #[test]
    fn bspline_array_matches_vec() {
        let pts: Vec<f32> = (0..21).map(|i| ((i * 7) % 5) as f32 - 0.5 * i as f32).collect();
        let c = BSplineChannel { dim: 3, points: pts };
        for i in 0..=16 {
            let u = i as f32 / 16.0;
            assert_eq!(c.eval_array::<3>(u).unwrap().to_vec(), c.eval(u));
        }
        assert_eq!(c.eval_array::<4>(0.5), None);
        let one = BSplineChannel { dim: 4, points: vec![1.0, 2.0, 3.0, 4.0] };
        assert_eq!(one.eval_array::<4>(0.7), Some([1.0, 2.0, 3.0, 4.0]));
    }

    #[test]
    fn quadratic_tangents_leave_backward_arrive_forward() {
        // The spinning windmill's blades: two turns in 7 s, the tangent leaving the first
        // key in `backward` and the one arriving at the last in `forward`; a steady spin.
        let turn = 4.0 * std::f32::consts::PI;
        let mut a = key(0.0, [0.0]);
        a.backward = [turn];
        let mut b = key(7.0, [turn]);
        b.forward = [turn];
        let k = Keys { kind: KeyKind::Quadratic, keys: vec![a, b] };
        for t in [1.0f32, 1.75, 3.5, 6.0] {
            let v = k.sample(t).unwrap()[0];
            assert!((v - turn * t / 7.0).abs() < 1e-4, "{t}: {v}");
        }
    }

    #[test]
    fn bspline_endpoints_and_constant() {
        let flat = BSplineChannel { dim: 1, points: vec![2.0; 6] };
        for u in [0.0, 0.3, 1.0] {
            assert!((flat.eval(u)[0] - 2.0).abs() < 1e-6);
        }
        // Open uniform splines interpolate their end control points.
        let ramp = BSplineChannel { dim: 2, points: vec![0.0, 5.0, 1.0, 5.0, 2.0, 5.0, 3.0, 5.0, 4.0, 5.0] };
        assert_eq!(ramp.eval(0.0), [0.0, 5.0]);
        let end = ramp.eval(1.0);
        assert!((end[0] - 4.0).abs() < 1e-6 && (end[1] - 5.0).abs() < 1e-6, "{end:?}");
        // A linear control polygon gives a monotone curve.
        let mut last = -1.0;
        for i in 0..=20 {
            let v = ramp.eval(i as f32 / 20.0)[0];
            assert!(v >= last);
            last = v;
        }
    }

    #[test]
    fn slerp_takes_short_arc() {
        let a = [1.0, 0.0, 0.0, 0.0];
        let b = [-1.0, 0.0, 0.0, 0.0]; // the same rotation, opposite sign
        let m = slerp(a, b, 0.5);
        let n: f32 = m.iter().map(|x| x * x).sum::<f32>().sqrt();
        assert!((n - 1.0).abs() < 1e-5);
        let half = std::f32::consts::FRAC_1_SQRT_2;
        let q90 = [half, 0.0, 0.0, half]; // 90° about z
        let q45 = slerp(a, q90, 0.5);
        assert!((q45[0] - (std::f32::consts::PI / 8.0).cos()).abs() < 1e-5, "{q45:?}");
    }

    #[test]
    fn euler_identity() {
        let q = euler_xyz_to_quat([0.0, 0.0, 0.0]);
        assert_eq!(q, [1.0, 0.0, 0.0, 0.0]);
        let q = euler_xyz_to_quat([0.0, 0.0, std::f32::consts::PI]);
        assert!((q[3] - 1.0).abs() < 1e-6);
    }
}

/// One morph target of a [`GeomMorpher`]: a vector per vertex of the shape
/// (docs/spec-notes/vertex-morphs.md §1).
#[derive(Debug, Clone, PartialEq)]
pub struct MorphTarget {
    /// The morph's frame name (`Morph.frame_name` [documented: nif.xml]).
    pub name: Option<String>,
    /// One vector per vertex (`Morph.vectors`).
    pub vectors: Vec<[f32; 3]>,
    /// Its weight over time: the interpolator of the controller's matching
    /// `MorphWeight` entry, evaluated (`None`: no interpolator or not a float one).
    pub weight: Option<ValueTrack>,
    /// The `MorphWeight.weight` stored beside that interpolator [documented: nif.xml].
    pub stored_weight: f32,
    /// The interpolator's type name, for surveys (`None`: null reference).
    pub interpolator_type: Option<String>,
}

/// A `NiGeomMorpherController` with its `NiMorphData` (docs/spec-notes/vertex-morphs.md):
/// what it drives, how it runs and its morph targets, morph `i` weighted by the
/// controller's `i`-th `MorphWeight` [documented: nif.xml NiGeomMorpherController,
/// NiMorphData, Morph, MorphWeight].
#[derive(Debug, Clone, PartialEq)]
pub struct GeomMorpher {
    /// Block index of the controller.
    pub controller: usize,
    /// Block index of the shape it drives (`target`), -1 for none.
    pub target: i32,
    /// NiTimeController flags (bit 3 Active, bit 5 manager controlled, bits 1-2 cycle
    /// type [documented: nif.xml TimeControllerFlags]).
    pub flags: i64,
    pub start_time: f32,
    pub stop_time: f32,
    pub frequency: f32,
    pub phase: f32,
    /// `morpher_flags` is UPDATE_NORMALS_ENABLED (1) [documented: nif.xml GeomMorpherFlags].
    pub update_normals: bool,
    /// `NiMorphData.relative_targets` is not 0 ("always 1 in all official files"
    /// [documented: nif.xml]).
    pub relative: bool,
    /// The vertex count `NiMorphData` states.
    pub num_vertices: usize,
    pub morphs: Vec<MorphTarget>,
}

impl GeomMorpher {
    /// Whether no sequence drives it and it runs by itself: Active and not manager
    /// controlled [documented: nif.xml TimeControllerFlags].
    pub fn is_free(&self) -> bool {
        self.flags & 0x8 != 0 && self.flags & 0x20 == 0
    }

    /// The weight of morph `i` at controller time `t`: its interpolator's value, else
    /// the stored weight.
    pub fn weight_at(&self, i: usize, t: f32) -> f32 {
        let m = &self.morphs[i];
        m.weight.as_ref().and_then(|w| w.at(t)).map_or(m.stored_weight, |v| v[0])
    }

    /// The vertex positions at controller time `t` into `out` (resized to
    /// `num_vertices`): with relative targets, morph 0 plus every later morph times its
    /// weight; without, the weighted sum of all morphs [hypothesis: nif.xml names the
    /// fields only; morph 0 equals the shape's stored vertices in every base-game file
    /// with free morphs and the later morphs are offsets of a few units,
    /// docs/spec-notes/vertex-morphs.md §2].
    pub fn positions_at(&self, t: f32, out: &mut Vec<[f32; 3]>) {
        out.clear();
        out.resize(self.num_vertices, [0.0; 3]);
        for (i, m) in self.morphs.iter().enumerate() {
            let w = if self.relative && i == 0 { 1.0 } else { self.weight_at(i, t) };
            if w == 0.0 {
                continue;
            }
            for (p, v) in out.iter_mut().zip(&m.vectors) {
                p[0] += w * v[0];
                p[1] += w * v[1];
                p[2] += w * v[2];
            }
        }
    }

    /// Feed the morphs from the tracks of `seq` that drive a `NiGeomMorpherController`
    /// on the shape named `shape`, matched by interpolator ID to the morph's frame name
    /// (docs/spec-notes/vertex-morphs.md §1), and take the sequence's timing (start,
    /// stop, frequency, cycle type) as the controller's. The number of morphs fed.
    pub fn take_sequence(&mut self, seq: &Sequence, shape: &str) -> usize {
        let mut fed = 0;
        for t in &seq.tracks {
            if t.controller_type.as_deref() != Some("NiGeomMorpherController") || t.node_name.as_deref() != Some(shape) {
                continue;
            }
            let (Some(id), Some(values)) = (&t.interpolator_id, &t.values) else { continue };
            if let Some(m) = self.morphs.iter_mut().find(|m| m.name.as_deref() == Some(id.as_str())) {
                m.weight = Some(values.clone());
                fed += 1;
            }
        }
        if fed > 0 {
            self.start_time = seq.start_time;
            self.stop_time = seq.stop_time;
            self.frequency = seq.frequency;
            self.phase = 0.0;
            self.flags = (self.flags & !0x6) | ((seq.cycle_type & 3) << 1);
        }
        fed
    }

    /// Whether any morph after the base has a weight that changes, or a constant
    /// non-zero weight on a non-zero morph: the shape moves or differs from morph 0.
    pub fn moves(&self) -> bool {
        let start = if self.relative { 1 } else { 0 };
        self.morphs.iter().enumerate().skip(start).any(|(i, m)| {
            if m.vectors.iter().all(|v| v.iter().all(|x| *x == 0.0)) {
                return false;
            }
            let span = (self.stop_time - self.start_time).max(0.0);
            let first = self.weight_at(i, self.start_time);
            (1..=32).any(|k| (self.weight_at(i, self.start_time + span * k as f32 / 32.0) - first).abs() > 1e-4)
        })
    }
}

/// Every `NiGeomMorpherController` of a file with a readable `NiMorphData`.
pub fn geom_morphers(file: &crate::NifFile, dec: &Decoded) -> Vec<GeomMorpher> {
    let mut out = Vec::new();
    for (i, b) in file.blocks.iter().enumerate() {
        if b.type_name != "NiGeomMorpherController" {
            continue;
        }
        let Some(c) = dec.get(i as i32) else { continue };
        let Some(data) = c.block_ref("data").and_then(|r| dec.get(r)) else { continue };
        // The stored count sizes `positions_at`'s output; a broken file's count (with no
        // morphs whose vectors bound it) is cut to the longest morph's.
        let stored_vertices = usize::try_from(data.int("num_vertices").unwrap_or(0)).unwrap_or(0);
        let weights: Vec<(i32, f32)> = c
            .list("interpolator_weights")
            .unwrap_or_default()
            .iter()
            .filter_map(|w| match w {
                Value::Struct(w) => Some((w.block_ref("interpolator").unwrap_or(-1), w.float("weight").unwrap_or(0.0))),
                _ => None,
            })
            .collect();
        let morphs = data
            .list("morphs")
            .unwrap_or_default()
            .iter()
            .enumerate()
            .filter_map(|(k, m)| {
                let Value::Struct(m) = m else { return None };
                let vectors = m.floats("vectors").map(|f| f.as_chunks::<3>().0.to_vec()).unwrap_or_default();
                let (interp, stored_weight) = weights.get(k).copied().unwrap_or((-1, 0.0));
                let interpolator_type = usize::try_from(interp).ok().and_then(|x| file.blocks.get(x)).map(|b| b.type_name.clone());
                let weight = interpolator_type.as_deref().and_then(|ty| value_track(dec, interp, ty));
                Some(MorphTarget { name: m.text("frame_name").map(str::to_string), vectors, weight, stored_weight, interpolator_type })
            })
            .collect::<Vec<MorphTarget>>();
        let num_vertices = stored_vertices.min(morphs.iter().map(|m| m.vectors.len()).max().unwrap_or(0));
        out.push(GeomMorpher {
            controller: i,
            target: c.block_ref("target").unwrap_or(-1),
            flags: c.int("flags").unwrap_or(0),
            start_time: c.float("start_time").unwrap_or(0.0),
            stop_time: c.float("stop_time").unwrap_or(0.0),
            frequency: c.float("frequency").unwrap_or(1.0),
            phase: c.float("phase").unwrap_or(0.0),
            update_normals: c.int("morpher_flags") == Some(1),
            relative: data.int("relative_targets").unwrap_or(1) != 0,
            num_vertices,
            morphs,
        });
    }
    out
}

#[cfg(test)]
mod span_tests {
    use super::*;

    /// The span as the knot walk found it before #1994.
    fn walk(x: f32, n: usize, d: usize) -> usize {
        let max_knot = (n - d) as f32;
        let knot = |i: usize| -> f32 {
            if i <= d {
                0.0
            } else if i >= n {
                max_knot
            } else {
                (i - d) as f32
            }
        };
        let mut s = d;
        while s < n - 1 && knot(s + 1) <= x {
            s += 1;
        }
        s
    }

    #[test]
    fn the_span_is_the_one_the_knot_walk_found() {
        for n in 2..40usize {
            for d in 1..=BSPLINE_DEGREE.min(n - 1) {
                let max_knot = (n - d) as f32;
                for k in 0..=400 {
                    let u = k as f32 / 400.0;
                    let x = u.clamp(0.0, 1.0) * max_knot;
                    assert_eq!(span(x, n, d), walk(x, n, d), "n {n} d {d} u {u}");
                }
                // The knots themselves, either side of each, and past the ends.
                for i in 0..=(n - d) {
                    for x in [i as f32, i as f32 - 1e-4, i as f32 + 1e-4, -1.0, max_knot + 5.0, f32::NAN] {
                        assert_eq!(span(x, n, d), walk(x, n, d), "n {n} d {d} x {x}");
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod bspline_weight_tests {
    use super::*;

    /// Reference per-component de Boor evaluator from before #3487.
    fn ref_eval_component(ch: &BSplineChannel, u: f32, c: usize) -> f32 {
        let n = ch.count();
        if n == 0 {
            return 0.0;
        }
        let d = BSPLINE_DEGREE.min(n - 1);
        if d == 0 {
            return ch.points[c];
        }
        let max_knot = (n - d) as f32;
        let knot = |i: usize| -> f32 {
            if i <= d {
                0.0
            } else if i >= n {
                max_knot
            } else {
                (i - d) as f32
            }
        };
        let x = u.clamp(0.0, 1.0) * max_knot;
        let s = span(x, n, d);
        let mut pts = [0.0f32; BSPLINE_DEGREE + 1];
        for (j, p) in pts.iter_mut().enumerate().take(d + 1) {
            *p = ch.points[(s - d + j) * ch.dim + c];
        }
        for r in 1..=d {
            for j in (r..=d).rev() {
                let i = s - d + j;
                let denom = knot(i + d + 1 - r) - knot(i);
                let alpha = if denom > 0.0 { (x - knot(i)) / denom } else { 0.0 };
                pts[j] = (1.0 - alpha) * pts[j - 1] + alpha * pts[j];
            }
        }
        pts[d]
    }

    fn make_points(n: usize, dim: usize, seed: u32) -> Vec<f32> {
        let mut state = seed.wrapping_mul(0x9E37_79B9) ^ 0xA5A5_5A5A;
        (0..n * dim)
            .map(|i| {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let frac = (state >> 8) as f32 / ((1u32 << 24) as f32);
                // Mix signs, small/large magnitudes, and -0.0 to catch any op-order drift.
                match i % 17 {
                    0 => -0.0,
                    7 => (frac - 0.5) * 1e-20,
                    13 => (frac - 0.5) * 1e4,
                    _ => (frac - 0.5) * 3.7,
                }
            })
            .collect()
    }

    fn sample_times_for(n: usize) -> Vec<f32> {
        let mut us = vec![
            f32::NEG_INFINITY,
            -10.0,
            -1.0,
            -1e-6,
            -0.0,
            0.0,
            f32::MIN_POSITIVE,
            1e-6,
            0.5,
            1.0 - 1e-6,
            1.0,
            1.0 + 1e-6,
            2.0,
            10.0,
            f32::INFINITY,
            f32::NAN,
        ];
        for k in 0..=128 {
            us.push(k as f32 / 128.0);
        }
        if n >= 2 {
            let d = BSPLINE_DEGREE.min(n - 1);
            let spans = n - d;
            for k in 0..=spans {
                let u = k as f32 / spans as f32;
                us.extend([u.next_down(), u, u.next_up(), u - 1e-5, u + 1e-5]);
            }
        }
        us
    }

    fn assert_bits_eq(got: f32, expected: f32, ctx: &str) {
        if got.is_nan() && expected.is_nan() {
            assert_eq!(got.to_bits(), expected.to_bits(), "NaN payload mismatch: {ctx}");
        } else {
            assert_eq!(got.to_bits(), expected.to_bits(), "{ctx}: got {got:?} ({:#010x}) != expected {expected:?} ({:#010x})", got.to_bits(), expected.to_bits());
        }
    }

    fn check_channel_exact<const N: usize>(ch: &BSplineChannel, times: &[f32]) {
        for &u in times {
            let got_arr = ch.eval_array::<N>(u).expect("matching dim");
            let got_vec = ch.eval(u);
            assert_eq!(got_vec.len(), N);
            for k in 0..N {
                let expected = ref_eval_component(ch, u, k);
                let ctx = format!("N={N} n={} len={} u={u:?} k={k}", ch.count(), ch.points.len());
                assert_bits_eq(got_arr[k], expected, &format!("eval_array {ctx}"));
                assert_bits_eq(got_vec[k], expected, &format!("eval {ctx}"));
            }
        }
    }

    #[test]
    fn shared_weights_match_reference_bit_for_bit() {
        for n in [0, 1, 2, 3, 4, 5, 6, 7, 10, 25, 40] {
            let times = sample_times_for(n);
            check_channel_exact::<1>(&BSplineChannel { dim: 1, points: make_points(n, 1, n as u32 + 1) }, &times);
            check_channel_exact::<2>(&BSplineChannel { dim: 2, points: make_points(n, 2, n as u32 + 2) }, &times);
            check_channel_exact::<3>(&BSplineChannel { dim: 3, points: make_points(n, 3, n as u32 + 3) }, &times);
            check_channel_exact::<4>(&BSplineChannel { dim: 4, points: make_points(n, 4, n as u32 + 4) }, &times);
        }
    }

    #[test]
    fn small_control_point_counts_and_clamped_endpoints() {
        // 0 control points: zero vector at every time.
        let c0 = BSplineChannel { dim: 3, points: Vec::new() };
        for u in [-2.0, 0.0, 0.5, 1.0, 3.0, f32::NAN] {
            assert_eq!(c0.eval_array::<3>(u), Some([0.0, 0.0, 0.0]));
            assert_eq!(c0.eval(u), vec![0.0, 0.0, 0.0]);
        }

        // 1 control point: constant value at every time.
        let c1 = BSplineChannel { dim: 4, points: vec![0.5, -0.5, 0.25, 0.75] };
        for u in [-5.0, 0.0, 0.37, 1.0, 9.0, f32::NAN] {
            assert_eq!(c1.eval_array::<4>(u), Some([0.5, -0.5, 0.25, 0.75]));
            assert_eq!(c1.eval(u), vec![0.5, -0.5, 0.25, 0.75]);
        }

        // 2 control points (degree 1): linear interpolation clamped at [0, 1].
        let c2 = BSplineChannel { dim: 3, points: vec![1.0, 2.0, 3.0, 5.0, -2.0, 11.0] };
        assert_eq!(c2.eval_array::<3>(-1.0), Some([1.0, 2.0, 3.0]));
        assert_eq!(c2.eval_array::<3>(0.0), Some([1.0, 2.0, 3.0]));
        assert_eq!(c2.eval_array::<3>(0.5), Some([3.0, 0.0, 7.0]));
        assert_eq!(c2.eval_array::<3>(1.0), Some([5.0, -2.0, 11.0]));
        assert_eq!(c2.eval_array::<3>(2.5), Some([5.0, -2.0, 11.0]));

        // 3 control points (degree 2): open uniform quadratic Bezier clamped at [0, 1].
        let c3 = BSplineChannel { dim: 2, points: vec![0.0, 10.0, 4.0, 2.0, 8.0, 18.0] };
        assert_eq!(c3.eval_array::<2>(-0.5), Some([0.0, 10.0]));
        assert_eq!(c3.eval_array::<2>(0.0), Some([0.0, 10.0]));
        // At u = 0.5: 0.25*p0 + 0.5*p1 + 0.25*p2 = (4.0, 8.0).
        assert_eq!(c3.eval_array::<2>(0.5), Some([4.0, 8.0]));
        assert_eq!(c3.eval_array::<2>(1.0), Some([8.0, 18.0]));
        assert_eq!(c3.eval_array::<2>(1.5), Some([8.0, 18.0]));

        // >= 4 control points (degree 3): clamped endpoints match first and last points.
        let c5 = BSplineChannel { dim: 3, points: make_points(5, 3, 99) };
        let first = [c5.points[0], c5.points[1], c5.points[2]];
        let last = [c5.points[12], c5.points[13], c5.points[14]];
        for u in [f32::NEG_INFINITY, -3.0, 0.0] {
            assert_eq!(c5.eval_array::<3>(u), Some(first));
        }
        for u in [1.0, 3.0, f32::INFINITY] {
            assert_eq!(c5.eval_array::<3>(u), Some(last));
        }
    }

    #[test]
    fn mismatched_component_counts_and_degenerate_slices() {
        for dim in 0..=5usize {
            let ch = BSplineChannel { dim, points: make_points(6, dim.max(1), dim as u32 + 7) };
            assert_eq!(ch.eval_array::<0>(0.35).is_some(), dim == 0);
            assert_eq!(ch.eval_array::<1>(0.35).is_some(), dim == 1);
            assert_eq!(ch.eval_array::<2>(0.35).is_some(), dim == 2);
            assert_eq!(ch.eval_array::<3>(0.35).is_some(), dim == 3);
            assert_eq!(ch.eval_array::<4>(0.35).is_some(), dim == 4);
            assert_eq!(ch.eval(0.35).len(), dim);
        }

        // Trailing partial control points (points.len() not a multiple of dim).
        let times = [-0.5, 0.0, 0.25, 0.5, 0.75, 1.0, 1.5, f32::NAN];
        for len in [0, 1, 2, 4, 5, 7, 10, 11, 13] {
            let ch3 = BSplineChannel { dim: 3, points: make_points(len, 1, len as u32 + 30) };
            check_channel_exact::<3>(&ch3, &times);
        }
        for len in [0, 1, 3, 5, 7, 11, 15, 17] {
            let ch4 = BSplineChannel { dim: 4, points: make_points(len, 1, len as u32 + 60) };
            check_channel_exact::<4>(&ch4, &times);
        }
        let zero_dim = BSplineChannel { dim: 0, points: vec![1.0, 2.0, 3.0, 4.0] };
        for &u in &times {
            assert_eq!(zero_dim.eval_array::<0>(u), Some([]));
            assert_eq!(zero_dim.eval_array::<3>(u), None);
            assert!(zero_dim.eval(u).is_empty());
        }
    }

    #[test]
    fn playback_sweeps_wrap_backward_held_and_crossfade_match_reference() {
        let trans_a = BSplineChannel { dim: 3, points: make_points(19, 3, 101) };
        let trans_b = BSplineChannel { dim: 3, points: make_points(11, 3, 202) };
        let rot_a = BSplineChannel { dim: 4, points: make_points(23, 4, 303) };
        let rot_b = BSplineChannel { dim: 4, points: make_points(9, 4, 404) };
        let scale_a = BSplineChannel { dim: 1, points: make_points(14, 1, 505) };

        let ref_channel = |start: f32, stop: f32, ch: &BSplineChannel, t: f32| -> Vec<f32> {
            let span = stop - start;
            let u = if span > 0.0 { (t - start) / span } else { 0.0 };
            (0..ch.dim).map(|c| ref_eval_component(ch, u, c)).collect()
        };

        let ch_ta = Channel::<3>::BSpline { start: 0.2, stop: 1.8, spline: trans_a.clone() };
        let ch_tb = Channel::<3>::BSpline { start: 0.0, stop: 1.2, spline: trans_b.clone() };
        let ch_ra = Channel::<4>::BSpline { start: 0.2, stop: 1.8, spline: rot_a.clone() };
        let ch_rb = Channel::<4>::BSpline { start: 0.0, stop: 1.2, spline: rot_b.clone() };
        let ch_sa = Channel::<1>::BSpline { start: 0.2, stop: 1.8, spline: scale_a.clone() };

        // Forward wrap, backward seek, held start/stop, and crossfade-paired sampling.
        let mut sweep = Vec::new();
        for step in 0..=100 {
            // Wrapping across 2.5 cycles.
            let wrapped = 0.2 + ((step as f32 * 0.04) % 1.6);
            sweep.push(wrapped);
        }
        for step in (0..=64).rev() {
            // Backward seek past both ends.
            sweep.push(-0.2 + step as f32 * 0.035);
        }
        sweep.extend([-1.0, 0.2, 0.2, 1.8, 1.8, 4.0]); // Held poses at/beyond endpoints.

        for (idx, &t) in sweep.iter().enumerate() {
            let ta = ch_ta.sample(t).unwrap();
            let ra = ch_ra.sample(t).unwrap();
            let sa = ch_sa.sample(t).unwrap();
            let exp_ta = ref_channel(0.2, 1.8, &trans_a, t);
            let exp_ra = ref_channel(0.2, 1.8, &rot_a, t);
            let exp_sa = ref_channel(0.2, 1.8, &scale_a, t);
            for k in 0..3 {
                assert_bits_eq(ta[k], exp_ta[k], &format!("trans_a step {idx} t={t} k={k}"));
            }
            for k in 0..4 {
                assert_bits_eq(ra[k], exp_ra[k], &format!("rot_a step {idx} t={t} k={k}"));
            }
            assert_bits_eq(sa[0], exp_sa[0], &format!("scale_a step {idx} t={t}"));

            // Crossfade pair: sample companion clip at offset phase and blend.
            let t_b = (idx as f32 * 0.03) % 1.2;
            let w = (idx % 11) as f32 / 10.0;
            let tb = ch_tb.sample(t_b).unwrap();
            let rb = ch_rb.sample(t_b).unwrap();
            let exp_tb = ref_channel(0.0, 1.2, &trans_b, t_b);
            let exp_rb = ref_channel(0.0, 1.2, &rot_b, t_b);
            for k in 0..3 {
                let got_blend = ta[k] + (tb[k] - ta[k]) * w;
                let exp_blend = exp_ta[k] + (exp_tb[k] - exp_ta[k]) * w;
                assert_bits_eq(got_blend, exp_blend, &format!("crossfade trans step {idx} k={k}"));
            }
            let got_q = slerp(normalize(ra), normalize(rb), w);
            let exp_q = slerp(
                normalize([exp_ra[0], exp_ra[1], exp_ra[2], exp_ra[3]]),
                normalize([exp_rb[0], exp_rb[1], exp_rb[2], exp_rb[3]]),
                w,
            );
            for k in 0..4 {
                assert_bits_eq(got_q[k], exp_q[k], &format!("crossfade quat step {idx} k={k}"));
            }
        }

        // Degenerate zero-span and inverted-span channels hold start (u = 0.0).
        for (start, stop) in [(1.0, 1.0), (2.0, 0.5)] {
            let ch = Channel::<4>::BSpline { start, stop, spline: rot_a.clone() };
            let got = ch.sample(1.25).unwrap();
            let exp = ref_channel(start, stop, &rot_a, 1.25);
            for k in 0..4 {
                assert_bits_eq(got[k], exp[k], &format!("degenerate span ({start}, {stop}) k={k}"));
            }
        }
    }
}

#[cfg(test)]
mod tread_tests {
    use super::*;
    use crate::value::Struct;
    use std::sync::Arc;

    fn st(fields: Vec<(&str, Value)>) -> Struct {
        Struct { fields: fields.into_iter().map(|(n, v)| (Arc::<str>::from(n), v)).collect() }
    }

    fn qt(t: [f32; 3], r: [f32; 4]) -> Value {
        Value::Struct(st(vec![("translation", Value::Floats(t.to_vec())), ("rotation", Value::Floats(r.to_vec())), ("scale", Value::Float(-f32::MAX))]))
    }

    /// Issue #5805: a chain's interpolator gives each link a track from its first
    /// transform to its second as the float goes 0 → 1 (the Ripper's teeth).
    #[test]
    fn a_tread_interpolator_moves_each_link_between_its_two_transforms() {
        let half = std::f32::consts::FRAC_1_SQRT_2;
        let link = |name: &str, a: [f32; 3], b: [f32; 3], rb: [f32; 4]| {
            Value::Struct(st(vec![("name", Value::Str { index: None, text: Some(name.into()) }), ("transform_1", qt(a, [1.0, 0.0, 0.0, 0.0])), ("transform_2", qt(b, rb))]))
        };
        let interp = st(vec![
            ("num_tread_transforms", Value::Int(2)),
            ("tread_transforms", Value::List(vec![link("##tooth01", [0.0, 0.0, 0.0], [0.0, 2.0, 0.0], [half, 0.0, 0.0, half]), link("##tooth02", [0.0, 1.0, 0.0], [0.0, 3.0, 0.0], [1.0, 0.0, 0.0, 0.0])])),
            ("data", Value::Ref(1)),
        ]);
        let key = |t: f32, v: f32| Value::Struct(st(vec![("time", Value::Float(t)), ("value", Value::Float(v))]));
        let float = st(vec![("data", Value::Struct(st(vec![("num_keys", Value::Int(2)), ("interpolation", Value::Int(1)), ("keys", Value::List(vec![key(0.0, 0.0), key(0.4, 1.0)]))])))]);
        let dec = Decoded { blocks: vec![Ok(interp), Ok(float)], lineage: vec![] };
        let tracks = tread_tracks(&dec, 0);
        assert_eq!(tracks.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>(), ["##tooth01", "##tooth02"]);
        let (_, t) = &tracks[0];
        let at = |t: &TransformTrack, s: f32| t.translation.sample(s).unwrap();
        assert_eq!(at(t, 0.0), [0.0, 0.0, 0.0]);
        assert!((at(t, 0.2)[1] - 1.0).abs() < 1e-5, "half way through the cycle, half way along");
        assert_eq!(at(t, 0.4), [0.0, 2.0, 0.0]);
        // Rotation by slerp: 45° about z half way.
        let q = t.rotation_at(0.2).unwrap();
        assert!((q[0] - (std::f32::consts::PI / 8.0).cos()).abs() < 1e-4, "{q:?}");
        // The unused scale (-FLT_MAX) leaves the node's own.
        assert_eq!(t.scale.sample(0.2), None);
        // No float keys: nothing.
        let empty = Decoded { blocks: vec![dec.blocks[0].clone(), Ok(st(vec![]))], lineage: vec![] };
        assert!(tread_tracks(&empty, 0).is_empty());
    }
}
