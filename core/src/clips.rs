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
    /// Linear fade ramps, in frames. A ramp is measured from the edge it was made on. After a
    /// split inside a fade, a piece keeps the whole ramp, so it can be longer than the piece.
    pub fade_in: usize,
    pub fade_out: usize,
    /// Frames of the fade-in ramp that lie before this clip starts (0 unless this piece came
    /// from a split inside the fade).
    pub fade_in_skip: usize,
    /// Frames of the fade-out ramp that lie after this clip ends (same idea).
    pub fade_out_skip: usize,
}

impl Clip {
    pub fn full(source_len: usize, start: usize) -> Clip {
        Clip { id: next_id(), offset: 0, length: source_len, start, fade_in: 0, fade_out: 0, fade_in_skip: 0, fade_out_skip: 0 }
    }

    pub fn end(&self) -> usize {
        self.start + self.length
    }

    /// Frames of the fade-in ramp inside this clip.
    pub fn fade_in_len(&self) -> usize {
        self.fade_in.saturating_sub(self.fade_in_skip).min(self.length)
    }

    /// Frames of the fade-out ramp inside this clip.
    pub fn fade_out_len(&self) -> usize {
        self.fade_out.saturating_sub(self.fade_out_skip).min(self.length)
    }

    /// Make the fade-in a plain ramp from this clip's own start edge, at most `max` frames.
    fn fade_in_from_edge(mut self, frames: usize, max: usize) -> Clip {
        self.fade_in = frames.min(max);
        self.fade_in_skip = 0;
        self
    }

    /// Make the fade-out a plain ramp ending at this clip's own end edge, at most `max` frames.
    fn fade_out_from_edge(mut self, frames: usize, max: usize) -> Clip {
        self.fade_out = frames.min(max);
        self.fade_out_skip = 0;
        self
    }

    pub fn moved(self, new_start: usize) -> Clip {
        Clip { start: new_start, ..self }
    }

    /// Cut at a timeline frame. `None` if either piece would be shorter than `MIN_LEN`.
    ///
    /// The two pieces sound exactly like the original: a fade that the cut falls inside
    /// continues across both pieces.
    pub fn split(self, frame: usize) -> Option<(Clip, Clip)> {
        if frame < self.start + MIN_LEN || frame + MIN_LEN > self.end() {
            return None;
        }
        let k = frame - self.start; // frames in the left piece
        let rest = self.length - k;
        let mut left = Clip { length: k, fade_out: 0, fade_out_skip: 0, ..self };
        let mut right = Clip {
            id: next_id(),
            offset: self.offset + k,
            length: rest,
            start: frame,
            fade_in: 0,
            fade_in_skip: 0,
            ..self
        };
        // Fade-in ramp: the left piece keeps it as is; the right piece gets what is left of it.
        if self.fade_in_skip + k < self.fade_in {
            right.fade_in = self.fade_in;
            right.fade_in_skip = self.fade_in_skip + k;
        }
        // Fade-out ramp: the right piece keeps it as is; the left piece gets what is left of it.
        if self.fade_out_skip + rest < self.fade_out {
            left.fade_out = self.fade_out;
            left.fade_out_skip = self.fade_out_skip + rest;
        }
        Some((left, right))
    }

    /// Drag the left edge. Cannot reveal audio before the source start, go before timeline 0,
    /// or shrink below `MIN_LEN`.
    pub fn trim_start(self, new_start: usize) -> Clip {
        let mut delta = new_start as i64 - self.start as i64;
        delta = delta.max(-(self.offset as i64)).max(-(self.start as i64));
        delta = delta.min(self.length.saturating_sub(MIN_LEN) as i64);
        let fade_in = self.fade_in_len();
        let c = Clip {
            offset: (self.offset as i64 + delta) as usize,
            length: (self.length as i64 - delta) as usize,
            start: (self.start as i64 + delta) as usize,
            ..self
        };
        // The fade-in follows the edge that moved; the fade-out keeps its place at the end.
        let c = c.fade_in_from_edge(fade_in, c.length);
        c.keep_fades_apart_from_start()
    }

    /// Drag the right edge. Cannot reveal audio past the end of the source.
    pub fn trim_end(self, new_end: usize, source_len: usize) -> Clip {
        let max_len = source_len.saturating_sub(self.offset);
        let wanted = new_end.saturating_sub(self.start);
        let length = wanted.clamp(MIN_LEN.min(max_len), max_len);
        let fade_out = self.fade_out_len();
        let c = Clip { length, ..self };
        // The fade-out follows the edge that moved; the fade-in keeps its place at the start.
        let c = c.fade_out_from_edge(fade_out, c.length);
        c.keep_fades_apart_from_end()
    }

    /// After the start edge moved: the end fade gives way if the two fades would overlap.
    fn keep_fades_apart_from_start(self) -> Clip {
        let room = self.length.saturating_sub(self.fade_in_len());
        if self.fade_out_len() > room {
            self.fade_out_from_edge(room, room)
        } else {
            self
        }
    }

    /// After the end edge moved: the start fade gives way if the two fades would overlap.
    fn keep_fades_apart_from_end(self) -> Clip {
        let room = self.length.saturating_sub(self.fade_out_len());
        if self.fade_in_len() > room {
            self.fade_in_from_edge(room, room)
        } else {
            self
        }
    }

    pub fn with_fade_in(self, frames: usize) -> Clip {
        let room = self.length.saturating_sub(self.fade_out_len());
        self.fade_in_from_edge(frames, room)
    }

    pub fn with_fade_out(self, frames: usize) -> Clip {
        let room = self.length.saturating_sub(self.fade_in_len());
        self.fade_out_from_edge(frames, room)
    }

    /// Fade gain at clip-relative frame `i` (1.0 when no fade touches it).
    #[inline]
    pub fn gain_at(&self, i: usize) -> f32 {
        let mut g = 1.0f32;
        if self.fade_in > 0 && i + self.fade_in_skip < self.fade_in {
            g = g.min((i + self.fade_in_skip) as f32 / self.fade_in as f32);
        }
        if self.fade_out > 0 && i + self.fade_out > self.length + self.fade_out_skip {
            g = g.min((self.length - i + self.fade_out_skip) as f32 / self.fade_out as f32);
        }
        g
    }

    /// True if any frame in clip-relative `[i0, i1)` is inside a fade (lets the mixer skip the
    /// per-sample gain in the common case).
    #[inline]
    pub fn touches_fade(&self, i0: usize, i1: usize) -> bool {
        (self.fade_in > 0 && i0 + self.fade_in_skip < self.fade_in)
            || (self.fade_out > 0 && i1 + self.fade_out > self.length + self.fade_out_skip)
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
        Clip { id: next_id(), offset, length, start, fade_in: 0, fade_out: 0, fade_in_skip: 0, fade_out_skip: 0 }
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

    /// Every frame of the two pieces must have the gain the original clip had there.
    fn assert_split_keeps_gain(c: Clip, at: usize) {
        let (l, r) = c.split(at).unwrap();
        let k = at - c.start;
        for i in 0..c.length {
            let piece = if i < k { l.gain_at(i) } else { r.gain_at(i - k) };
            assert!((piece - c.gain_at(i)).abs() < 1e-6, "frame {i}: {piece} vs {}", c.gain_at(i));
        }
        // Whenever the original has a fade at a frame, the pieces must report it too.
        for i in 0..c.length - 1 {
            let (p, j) = if i < k { (&l, i) } else { (&r, i - k) };
            if c.touches_fade(i, i + 1) {
                assert!(p.touches_fade(j, j + 1), "frame {i} lost its fade");
            }
        }
    }

    #[test]
    fn splitting_inside_a_fade_in_does_not_change_the_sound() {
        let c = clip(0, 2000, 0).with_fade_in(1000);
        assert_split_keeps_gain(c, 500); // inside the fade
        assert_split_keeps_gain(c, 1000); // exactly at its end
        assert_split_keeps_gain(c, 1500); // after it
        let (_, r) = c.split(500).unwrap();
        assert!((r.gain_at(0) - 0.5).abs() < 1e-6); // the right piece starts half way up the ramp
    }

    #[test]
    fn splitting_inside_a_fade_out_does_not_change_the_sound() {
        let c = clip(0, 2000, 0).with_fade_out(1000);
        assert_split_keeps_gain(c, 1500);
        assert_split_keeps_gain(c, 1000);
        assert_split_keeps_gain(c, 500);
    }

    #[test]
    fn splitting_twice_and_with_both_fades_keeps_the_sound() {
        let c = clip(0, 3000, 0).with_fade_in(1200).with_fade_out(1200);
        let (l, r) = c.split(400).unwrap();
        let (r1, r2) = r.split(2100).unwrap(); // 2100 is inside the fade-out
        for i in 0..3000usize {
            let got = if i < 400 {
                l.gain_at(i)
            } else if i < 2100 {
                r1.gain_at(i - 400)
            } else {
                r2.gain_at(i - 2100)
            };
            assert!((got - c.gain_at(i)).abs() < 1e-6, "frame {i}");
        }
    }

    #[test]
    fn trimming_a_split_piece_attaches_the_fade_to_the_moved_edge() {
        let (l, r) = clip(0, 2000, 0).with_fade_in(1000).split(500).unwrap();
        // Trimming the end of the left piece leaves its start fade exactly as it was.
        let t = l.trim_end(300, 5000);
        assert!((t.gain_at(150) - 0.15).abs() < 1e-6);
        // Trimming the start of the right piece makes a fresh ramp from the new edge.
        let t = r.trim_start(r.start + 100);
        assert_eq!(t.gain_at(0), 0.0);
    }

    #[test]
    fn trimming_outward_from_the_shortest_length_works() {
        let c = clip(0, 1000, 0).trim_start(952);
        assert_eq!(c.length, MIN_LEN);
        let back = c.trim_start(900);
        assert_eq!((back.start, back.length), (900, 100));
    }

    #[test]
    fn an_empty_source_stays_empty() {
        assert_eq!(Clip::full(0, 0).trim_end(0, 0).length, 0);
    }
}
