// SPDX-FileCopyrightText: 2026 Nick Volpison (aka Nelson Volpiano Neto) and contributors
// SPDX-License-Identifier: MIT

//! Time signature: how many beats are in a bar and how long a beat is.
//!
//! **Tempo is counted in quarter notes per minute**, whatever the signature. A beat is one
//! `1/denominator` note, so in 6/8 at 120 bpm a beat (an eighth note) lasts 0.25 s and a bar
//! of six beats lasts 1.5 s. In x/4 the beat is the quarter note and nothing changes.

use std::fmt;

/// Most beats a bar may have.
pub const MAX_NUMERATOR: u8 = 16;

/// A valid time signature. The fields are private so a value can never have a zero or
/// unusual denominator; make one with [`TimeSignature::new`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimeSignature {
    numerator: u8,
    denominator: u8,
}

impl TimeSignature {
    pub const COMMON: TimeSignature = TimeSignature { numerator: 4, denominator: 4 };

    /// `numerator` is 1 to 16; `denominator` is 1, 2, 4, 8 or 16.
    pub fn new(numerator: u8, denominator: u8) -> Option<TimeSignature> {
        let valid = (1..=MAX_NUMERATOR).contains(&numerator) && matches!(denominator, 1 | 2 | 4 | 8 | 16);
        valid.then_some(TimeSignature { numerator, denominator })
    }

    pub fn numerator(self) -> u8 {
        self.numerator
    }

    pub fn denominator(self) -> u8 {
        self.denominator
    }

    pub fn beats_per_bar(self) -> usize {
        self.numerator as usize
    }

    /// Length of one beat in seconds at `bpm` quarter notes per minute.
    pub fn seconds_per_beat(self, bpm: f64) -> f64 {
        60.0 / bpm * 4.0 / self.denominator as f64
    }

    pub fn seconds_per_bar(self, bpm: f64) -> f64 {
        self.seconds_per_beat(bpm) * self.beats_per_bar() as f64
    }

    /// 1-based (bar, beat) at a time position.
    pub fn bar_beat(self, seconds: f64, bpm: f64) -> (usize, usize) {
        let beats = (seconds.max(0.0) / self.seconds_per_beat(bpm) + 1e-9) as usize;
        let per_bar = self.beats_per_bar();
        (beats / per_bar + 1, beats % per_bar + 1)
    }
}

impl Default for TimeSignature {
    fn default() -> Self {
        TimeSignature::COMMON
    }
}

impl fmt::Display for TimeSignature {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.numerator, self.denominator)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sig(n: u8, d: u8) -> TimeSignature {
        TimeSignature::new(n, d).unwrap()
    }

    #[test]
    fn only_sensible_signatures_can_be_made() {
        assert!(TimeSignature::new(4, 4).is_some() && TimeSignature::new(1, 1).is_some() && TimeSignature::new(16, 16).is_some());
        for (n, d) in [(0, 4), (4, 0), (4, 3), (17, 4), (4, 32)] {
            assert!(TimeSignature::new(n, d).is_none(), "{n}/{d} should be refused");
        }
        assert_eq!(TimeSignature::default(), sig(4, 4));
        assert_eq!(sig(6, 8).to_string(), "6/8");
    }

    #[test]
    fn beat_length_follows_the_denominator() {
        assert!((sig(4, 4).seconds_per_beat(120.0) - 0.5).abs() < 1e-12);
        assert!((sig(3, 4).seconds_per_beat(120.0) - 0.5).abs() < 1e-12);
        assert!((sig(6, 8).seconds_per_beat(120.0) - 0.25).abs() < 1e-12); // an eighth note
        assert!((sig(2, 2).seconds_per_beat(120.0) - 1.0).abs() < 1e-12); // a half note
        assert!((sig(6, 8).seconds_per_bar(120.0) - 1.5).abs() < 1e-12);
    }

    #[test]
    fn bar_and_beat_counting() {
        assert_eq!(sig(4, 4).bar_beat(0.0, 120.0), (1, 1));
        assert_eq!(sig(4, 4).bar_beat(2.0, 120.0), (2, 1));
        assert_eq!(sig(4, 4).bar_beat(2.5, 120.0), (2, 2));
        // 1.5 s is three beats: the start of bar 2 in 3/4 (this was reported as bar 1, beat 4).
        assert_eq!(sig(3, 4).bar_beat(1.5, 120.0), (2, 1));
        assert_eq!(sig(6, 8).bar_beat(1.25, 120.0), (1, 6));
        assert_eq!(sig(6, 8).bar_beat(1.5, 120.0), (2, 1));
        assert_eq!(sig(3, 4).bar_beat(-1.0, 120.0), (1, 1));
    }
}
