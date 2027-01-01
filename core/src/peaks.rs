// SPDX-FileCopyrightText: 2026 Nick Volpison (aka Nelson Volpiano Neto) and contributors
// SPDX-License-Identifier: MIT

//! Multi-resolution min/max waveform pyramid (what a DAW draws when you zoom).
//!
//! Level 0 holds one (min, max) pair per 64 frames, every further level is 4x coarser.
//! `query` picks the coarsest level that is still finer than one screen pixel, so drawing cost
//! depends on the window width, never on the file length.

use std::sync::Arc;

use crate::engine::Frame;

const BASE_BLOCK: usize = 64;
const FACTOR: usize = 4;
const LEVELS: usize = 6;

struct Level {
    block: usize,
    lo: Vec<f32>,
    hi: Vec<f32>,
}

pub struct Pyramid {
    source: Arc<Vec<Frame>>,
    levels: Vec<Level>,
}

impl Pyramid {
    pub fn build(source: Arc<Vec<Frame>>) -> Pyramid {
        let mut levels = Vec::new();
        let samples: &[Frame] = &source;
        if samples.is_empty() {
            return Pyramid { source: source.clone(), levels };
        }
        let (mut lo, mut hi) = (Vec::new(), Vec::new());
        for chunk in samples.chunks(BASE_BLOCK) {
            let (mut mn, mut mx) = (f32::INFINITY, f32::NEG_INFINITY);
            for f in chunk {
                mn = mn.min(f[0]).min(f[1]);
                mx = mx.max(f[0]).max(f[1]);
            }
            lo.push(mn);
            hi.push(mx);
        }
        let mut block = BASE_BLOCK;
        for _ in 0..LEVELS {
            let done = lo.len() <= 1;
            let next = if done {
                None
            } else {
                let l: Vec<f32> = lo.chunks(FACTOR).map(|c| c.iter().copied().fold(f32::INFINITY, f32::min)).collect();
                let h: Vec<f32> = hi.chunks(FACTOR).map(|c| c.iter().copied().fold(f32::NEG_INFINITY, f32::max)).collect();
                Some((l, h))
            };
            levels.push(Level { block, lo, hi });
            match next {
                Some((l, h)) => {
                    lo = l;
                    hi = h;
                    block *= FACTOR;
                }
                None => break,
            }
        }
        Pyramid { source: source.clone(), levels }
    }

    /// `(lo, hi)` for `n_px` consecutive pixel columns. `start_frame` is the (possibly fractional,
    /// possibly negative) source frame under the first column. Columns outside the audio are 0.
    pub fn query(&self, start_frame: f64, frames_per_px: f64, n_px: usize) -> (Vec<f32>, Vec<f32>) {
        let samples: &[Frame] = &self.source;
        let mut lo_out = vec![0.0f32; n_px];
        let mut hi_out = vec![0.0f32; n_px];
        let n = samples.len() as i64;
        if n == 0 || n_px == 0 {
            return (lo_out, hi_out);
        }
        let level = self.levels.iter().rev().find(|l| l.block as f64 <= frames_per_px);
        for i in 0..n_px {
            let e0 = (start_frame + i as f64 * frames_per_px).floor() as i64;
            let e1 = ((start_frame + (i + 1) as f64 * frames_per_px).floor() as i64).max(e0 + 1);
            if e1 <= 0 || e0 >= n {
                continue;
            }
            let (e0, e1) = (e0.max(0) as usize, (e1.min(n)) as usize);
            let (mut mn, mut mx) = (f32::INFINITY, f32::NEG_INFINITY);
            match level {
                Some(l) => {
                    let a = e0 / l.block;
                    let b = e1.div_ceil(l.block).min(l.lo.len());
                    for k in a..b {
                        mn = mn.min(l.lo[k]);
                        mx = mx.max(l.hi[k]);
                    }
                }
                None => {
                    for f in &samples[e0..e1] {
                        mn = mn.min(f[0]).min(f[1]);
                        mx = mx.max(f[0]).max(f[1]);
                    }
                }
            }
            lo_out[i] = mn;
            hi_out[i] = mx;
        }
        (lo_out, hi_out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Tiny deterministic noise so the test needs no `rand` crate.
    fn noise(n: usize) -> Vec<Frame> {
        let mut x: u32 = 12345;
        (0..n)
            .map(|_| {
                let mut next = || {
                    x ^= x << 13;
                    x ^= x >> 17;
                    x ^= x << 5;
                    (x as f32 / u32::MAX as f32) * 2.0 - 1.0
                };
                [next() * 0.3, next() * 0.3]
            })
            .collect()
    }

    fn brute(s: &[Frame], start: f64, fpp: f64, n_px: usize) -> (Vec<f32>, Vec<f32>) {
        let (mut lo, mut hi) = (vec![0.0; n_px], vec![0.0; n_px]);
        for i in 0..n_px {
            let a = (start + i as f64 * fpp).floor() as i64;
            let b = ((start + (i + 1) as f64 * fpp).floor() as i64).max(a + 1);
            let (a, b) = (a.max(0), b.min(s.len() as i64));
            if a < b {
                let slice = &s[a as usize..b as usize];
                lo[i] = slice.iter().flat_map(|f| f.iter()).copied().fold(f32::INFINITY, f32::min);
                hi[i] = slice.iter().flat_map(|f| f.iter()).copied().fold(f32::NEG_INFINITY, f32::max);
            }
        }
        (lo, hi)
    }

    #[test]
    fn never_under_covers_and_is_exact_when_zoomed_in() {
        let s = noise(50_000);
        let p = Pyramid::build(Arc::new(s.clone()));
        for fpp in [1.0, 7.3, 40.0, 64.0, 250.0, 1000.0, 5000.0] {
            let (lo, hi) = p.query(0.0, fpp, 200);
            let (blo, bhi) = brute(&s, 0.0, fpp, 200);
            for i in 0..200 {
                assert!(lo[i] <= blo[i] + 1e-6 && hi[i] >= bhi[i] - 1e-6, "fpp {fpp} px {i}");
                if fpp < 64.0 {
                    assert_eq!((lo[i], hi[i]), (blo[i], bhi[i]));
                }
            }
        }
    }

    #[test]
    fn outside_the_audio_is_silent() {
        let s = noise(50_000);
        let p = Pyramid::build(Arc::new(s.clone()));
        let (lo, hi) = p.query(-1000.0, 10.0, 150);
        assert!(lo[..100].iter().chain(&hi[..100]).all(|v| *v == 0.0));
        assert!(hi[149] > 0.0);
        let (lo, hi) = p.query(60_000.0, 10.0, 20);
        assert!(lo.iter().chain(&hi).all(|v| *v == 0.0));
    }

    #[test]
    fn empty_and_spike() {
        let empty: Vec<Frame> = vec![];
        let (lo, hi) = Pyramid::build(Arc::new(empty)).query(0.0, 10.0, 5);
        assert!(lo.iter().chain(&hi).all(|v| *v == 0.0));
        let mut s = vec![[0.0f32; 2]; 200_000];
        s[123_457] = [1.0, 1.0];
        let (_, hi) = Pyramid::build(Arc::new(s)).query(0.0, 2000.0, 100);
        assert_eq!(hi.iter().copied().fold(0.0, f32::max), 1.0); // a spike survives zooming out
    }
}
