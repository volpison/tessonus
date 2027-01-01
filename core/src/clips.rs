// SPDX-FileCopyrightText: 2026 Nick Volpison (aka Nelson Volpiano Neto) and contributors
// SPDX-License-Identifier: MIT

//! Clips: a clip is a *region of a source file* placed on the timeline.
//!
//! ```text
//! source  |--------------------------------------------|
//!                offset  length
//!                |<----->|
//! timeline:      start ... end = start + length
//! ```
//! `Clip` is `Copy` and every edit returns a *new* clip. In Rust that is the natural
//! way to get what PyTrack needed `frozen=True` for: the audio thread can never see a
//! half-edited clip, and undo is just "put the old Vec<Clip> back".

use std::sync::atomic::{AtomicU64, Ordering};

/// Shortest clip we allow, in frames (1 ms at 48 kHz).
pub const MIN_LEN: usize = 48;

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

/// Unique, stable identity (kept across edits like move/trim/fade; `split` makes a new one).
pub fn next_id() -> u64 {
    NEXT_ID.fetch_add(1, Ordering::Relaxed)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Clip {
    pub id: u64,
    /// First used frame inside the source.
    pub offset: usize,
    /// Frames used.
    pub length: usize,
    /// Position on the timeline (frames).
    pub start: usize,
    /// Linear fades, in frames.
    pub fade_in: usize,
    pub fade_out: usize,
}

impl Clip {
    pub fn full(source_len: usize, start: usize) -> Clip {
        Clip { id: next_id(), offset: 0, length: source_len, start, fade_in: 0, fade_out: 0 }
    }

    pub fn end(&self) -> usize {
        self.start + self.length
    }

    fn fit_fades(mut self) -> Clip {
        self.fade_in = self.fade_in.min(self.length);
        self.fade_out = self.fade_out.min(self.length - self.fade_in);
        self
    }

    pub fn moved(self, new_start: usize) -> Clip {
        Clip { start: new_start, ..self }
    }

    /// Cut at a timeline frame. `None` if either piece would be shorter than `MIN_LEN`.
    pub fn split(self, frame: usize) -> Option<(Clip, Clip)> {
        if frame < self.start + MIN_LEN || frame + MIN_LEN > self.end() {
            return None;
        }
        let left = Clip { length: frame - self.start, fade_out: 0, ..self }.fit_fades();
        let right = Clip {
            id: next_id(),
            offset: self.offset + (frame - self.start),
            length: self.end() - frame,
            start: frame,
            fade_in: 0,
            fade_out: self.fade_out,
        }
        .fit_fades();
        Some((left, right))
    }

    /// Drag the left edge. Cannot reveal audio before the source start, go before timeline 0,
    /// or shrink below `MIN_LEN`.
    pub fn trim_start(self, new_start: usize) -> Clip {
        if self.length <= MIN_LEN {
            return self;
        }
        let mut delta = new_start as i64 - self.start as i64;
        delta = delta.max(-(self.offset as i64)).max(-(self.start as i64));
        delta = delta.min(self.length as i64 - MIN_LEN as i64);
        Clip {
            offset: (self.offset as i64 + delta) as usize,
            length: (self.length as i64 - delta) as usize,
            start: (self.start as i64 + delta) as usize,
            ..self
        }
        .fit_fades()
    }

    /// Drag the right edge. Cannot reveal audio past the end of the source.
    pub fn trim_end(self, new_end: usize, source_len: usize) -> Clip {
        let max_len = source_len.saturating_sub(self.offset).max(1);
        let wanted = new_end.saturating_sub(self.start);
        let length = wanted.clamp(MIN_LEN.min(max_len), max_len);
        Clip { length, ..self }.fit_fades()
    }

    pub fn with_fade_in(self, frames: usize) -> Clip {
        Clip { fade_in: frames.min(self.length - self.fade_out), ..self }
    }

    pub fn with_fade_out(self, frames: usize) -> Clip {
        Clip { fade_out: frames.min(self.length - self.fade_in), ..self }
    }

    /// Fade gain at clip-relative frame `i` (1.0 when no fade touches it).
    #[inline]
    pub fn gain_at(&self, i: usize) -> f32 {
        let mut g = 1.0f32;
        if self.fade_in > 0 && i < self.fade_in {
            g = g.min(i as f32 / self.fade_in as f32);
        }
        if self.fade_out > 0 && i + self.fade_out > self.length {
            g = g.min((self.length - i) as f32 / self.fade_out as f32);
        }
        g
    }

    /// True if any frame in clip-relative `[i0, i1)` is inside a fade (lets the mixer skip the
    /// per-sample gain in the common case).
    #[inline]
    pub fn touches_fade(&self, i0: usize, i1: usize) -> bool {
        (self.fade_in > 0 && i0 < self.fade_in) || (self.fade_out > 0 && i1 + self.fade_out > self.length)
    }
}

/// Replace the clip with `id` by zero or more clips (zero = delete); result sorted by start.
pub fn replace_clip(clips: &[Clip], id: u64, new: &[Clip]) -> Vec<Clip> {
    let mut out = Vec::with_capacity(clips.len() + new.len());
    for c in clips {
        if c.id == id {
            out.extend_from_slice(new);
        } else {
            out.push(*c);
        }
    }
    out.sort_by_key(|c| (c.start, c.id));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clip(offset: usize, length: usize, start: usize) -> Clip {
        Clip { id: next_id(), offset, length, start, fade_in: 0, fade_out: 0 }
    }

    #[test]
    fn split_pieces_tile_the_original() {
        let c = Clip { fade_in: 50, fade_out: 70, ..clip(100, 1000, 500) };
        let (l, r) = c.split(800).unwrap();
        assert_eq!((l.offset, l.start, l.length, l.fade_in, l.fade_out), (100, 500, 300, 50, 0));
        assert_eq!((r.offset, r.start, r.length, r.fade_in, r.fade_out), (400, 800, 700, 0, 70));
        assert_eq!((l.end(), r.end()), (800, c.end()));
        assert_ne!(l.id, r.id);
    }

    #[test]
    fn split_too_close_to_an_edge_is_refused() {
        let c = clip(0, 1000, 0);
        assert!(c.split(10).is_none());
        assert!(c.split(995).is_none());
        assert!(c.split(500).is_some());
    }

    #[test]
    fn trim_limits() {
        let c = clip(300, 1000, 500);
        let t = c.trim_start(0);
        assert_eq!((t.offset, t.start), (0, 200)); // reveals source, stops at its start
        assert_eq!(c.trim_start(5000).length, MIN_LEN); // cannot invert
        assert_eq!(c.trim_end(99_999, 2000).length, 1700); // cannot pass the source end
        assert_eq!(c.trim_end(0, 2000).length, MIN_LEN);
        assert_eq!(clip(900, 100, 40).trim_start(0).start, 0); // nor before timeline 0
    }

    #[test]
    fn fades_never_exceed_clip() {
        let c = clip(0, 1000, 0).with_fade_in(700).with_fade_out(700);
        assert_eq!((c.fade_in, c.fade_out), (700, 300));
        let s = c.trim_end(400, 5000);
        assert!(s.fade_in + s.fade_out <= s.length);
    }

    #[test]
    fn replace_and_delete_keep_order() {
        let (a, b) = (clip(0, 100, 0), clip(0, 100, 500));
        assert_eq!(replace_clip(&[a, b], a.id, &[]).len(), 1);
        let moved = replace_clip(&[a, b], a.id, &[a.moved(900)]);
        assert_eq!(moved.iter().map(|c| c.start).collect::<Vec<_>>(), vec![500, 900]);
    }

    #[test]
    fn gain_ramps() {
        let c = Clip { fade_in: 100, fade_out: 200, ..clip(0, 1000, 0) };
        assert_eq!(c.gain_at(0), 0.0);
        assert!((c.gain_at(50) - 0.5).abs() < 1e-6);
        assert_eq!(c.gain_at(500), 1.0);
        assert!((c.gain_at(900) - 0.5).abs() < 1e-6);
        assert!(!c.touches_fade(200, 700));
        assert!(c.touches_fade(50, 150));
    }
}
