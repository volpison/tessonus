// SPDX-FileCopyrightText: 2026 Nick Volpison (aka Nelson Volpiano Neto) and contributors
// SPDX-License-Identifier: MIT

//! Timeline geometry: zoom, scroll, musical grid, snapping (the part every DAW widget shares).
//! No GUI types here, so it is unit-tested and ready for whichever toolkit comes next.

use crate::meter::TimeSignature;

pub const MIN_PPS: f64 = 2.0;
pub const MAX_PPS: f64 = 3000.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TickKind {
    Bar,
    Beat,
    Sub,
}

#[derive(Clone, Copy, Debug)]
pub struct Tick {
    pub time: f64,
    pub kind: TickKind,
    pub bar: usize,
}

#[derive(Clone, Copy, Debug)]
pub struct Grid {
    pub unit: f64, // seconds between drawn grid lines
    pub beats_visible: bool,
    pub subdivisions_visible: bool,
}

pub struct TimelineModel {
    pub pps: f64,    // pixels per second
    pub scroll: f64, // seconds at the left edge
    pub width: f64,  // visible pixels
    pub bpm: f64,
    pub signature: TimeSignature,
    pub snap: bool,
}

impl Default for TimelineModel {
    fn default() -> Self {
        TimelineModel {
            pps: 60.0,
            scroll: 0.0,
            width: 800.0,
            bpm: 120.0,
            signature: TimeSignature::default(),
            snap: true,
        }
    }
}

impl TimelineModel {
    pub fn time_to_x(&self, t: f64) -> f64 {
        (t - self.scroll) * self.pps
    }
    pub fn x_to_time(&self, x: f64) -> f64 {
        x / self.pps + self.scroll
    }
    pub fn set_scroll(&mut self, s: f64) {
        self.scroll = s.max(0.0);
    }
    /// Change zoom keeping the time under `anchor_x` fixed (Ctrl+wheel behaviour).
    pub fn set_zoom(&mut self, pps: f64, anchor_x: f64) {
        let pps = pps.clamp(MIN_PPS, MAX_PPS);
        let anchor_t = self.x_to_time(anchor_x);
        self.pps = pps;
        self.scroll = (anchor_t - anchor_x / pps).max(0.0);
    }
    pub fn fit(&mut self, duration: f64) {
        self.pps = ((self.width - 24.0) / duration.max(1.0)).clamp(MIN_PPS, MAX_PPS);
        self.scroll = 0.0;
    }
    pub fn seconds_per_beat(&self) -> f64 {
        self.signature.seconds_per_beat(self.bpm)
    }

    /// How fine the grid is at the current zoom: the finer the zoom, the more subdivisions show.
    pub fn grid(&self) -> Grid {
        let spb = self.seconds_per_beat();
        let beat_px = spb * self.pps;
        let subs = beat_px >= 80.0;
        let beats = beat_px >= 14.0;
        let bpb = self.signature.beats_per_bar() as f64;
        let mut n = 1.0;
        while n * bpb * beat_px < 44.0 {
            n *= 2.0;
        }
        let unit = if subs { spb / 4.0 } else if beats { spb } else { n * bpb * spb };
        Grid { unit, beats_visible: beats, subdivisions_visible: subs }
    }

    pub fn snap_time(&self, t: f64, force: Option<bool>) -> f64 {
        if !force.unwrap_or(self.snap) {
            return t.max(0.0);
        }
        let u = self.grid().unit;
        ((t / u).round() * u).max(0.0)
    }

    pub fn grid_ticks(&self, t0: f64, t1: f64) -> Vec<Tick> {
        let g = self.grid();
        let bpb = self.signature.beats_per_bar();
        let bar_len = bpb as f64 * self.seconds_per_beat();
        let first = (t0 / g.unit).floor().max(0.0) as usize;
        let last = ((t1 / g.unit).ceil() as usize).min(first + 4000);
        (first..=last)
            .map(|k| {
                let kind = if g.subdivisions_visible {
                    if k % (4 * bpb) == 0 { TickKind::Bar } else if k % 4 == 0 { TickKind::Beat } else { TickKind::Sub }
                } else if g.beats_visible {
                    if k % bpb == 0 { TickKind::Bar } else { TickKind::Beat }
                } else {
                    TickKind::Bar
                };
                let time = k as f64 * g.unit;
                Tick { time, kind, bar: (time / bar_len + 1e-9).floor() as usize + 1 }
            })
            .collect()
    }
}

pub fn format_time(seconds: f64) -> String {
    // Round to whole milliseconds first, so 59.9996 s reads 01:00.000 and never 00:60.000.
    let ms = (seconds.max(0.0) * 1000.0).round() as u64;
    format!("{:02}:{:02}.{:03}", ms / 60_000, ms / 1000 % 60, ms % 1000)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zoom_keeps_anchor_time_fixed_and_is_clamped() {
        let mut m = TimelineModel { scroll: 3.0, ..Default::default() };
        let t = m.x_to_time(250.0);
        m.set_zoom(m.pps * 2.0, 250.0);
        assert!((m.x_to_time(250.0) - t).abs() < 1e-9);
        m.set_zoom(1e9, 0.0);
        assert!(m.pps <= MAX_PPS);
        m.set_zoom(0.0, 0.0);
        assert!(m.pps >= MIN_PPS);
    }

    #[test]
    fn grid_gets_coarser_when_zoomed_out() {
        let mut m = TimelineModel { pps: 400.0, ..Default::default() };
        let fine = m.grid();
        m.pps = 5.0;
        let coarse = m.grid();
        assert!(fine.subdivisions_visible && fine.beats_visible);
        assert!(!coarse.beats_visible && coarse.unit > fine.unit);
    }

    #[test]
    fn snap_to_beat_and_bypass() {
        let m = TimelineModel { pps: 40.0, ..Default::default() }; // beat = 20 px
        assert!((m.snap_time(0.74, None) - 0.5).abs() < 1e-9);
        assert!((m.snap_time(0.76, None) - 1.0).abs() < 1e-9);
        assert!((m.snap_time(0.74, Some(false)) - 0.74).abs() < 1e-9);
    }

    #[test]
    fn ticks_classify_bars_and_beats() {
        let m = TimelineModel { pps: 40.0, ..Default::default() };
        let ticks = m.grid_ticks(0.0, 4.1);
        let kinds: Vec<_> = ticks.iter().take(9).map(|t| t.kind).collect();
        use TickKind::*;
        assert_eq!(kinds, vec![Bar, Beat, Beat, Beat, Bar, Beat, Beat, Beat, Bar]);
        let bars: Vec<_> = ticks.iter().filter(|t| t.kind == Bar).map(|t| t.bar).collect();
        assert_eq!(bars, vec![1, 2, 3]);
    }

    #[test]
    fn ticks_follow_the_time_signature() {
        use TickKind::*;
        let three = TimelineModel { pps: 40.0, signature: TimeSignature::new(3, 4).unwrap(), ..Default::default() }; // beat = 20 px
        let ticks = three.grid_ticks(0.0, 3.1);
        let kinds: Vec<_> = ticks.iter().take(7).map(|t| t.kind).collect();
        assert_eq!(kinds, vec![Bar, Beat, Beat, Bar, Beat, Beat, Bar]);
        let bars: Vec<_> = ticks.iter().filter(|t| t.kind == Bar).map(|t| t.bar).collect();
        assert_eq!(bars, vec![1, 2, 3]);

        // 6/8 at 120 bpm: a beat is 0.25 s (20 px at 80 px/s) and a bar is 1.5 s.
        let six = TimelineModel { pps: 80.0, signature: TimeSignature::new(6, 8).unwrap(), ..Default::default() };
        let ticks = six.grid_ticks(0.0, 3.1);
        assert!((ticks[1].time - 0.25).abs() < 1e-9);
        let kinds: Vec<_> = ticks.iter().take(13).map(|t| t.kind).collect();
        assert_eq!(kinds, vec![Bar, Beat, Beat, Beat, Beat, Beat, Bar, Beat, Beat, Beat, Beat, Beat, Bar]);
        let bars: Vec<_> = ticks.iter().filter(|t| t.kind == Bar).map(|t| t.bar).collect();
        assert_eq!(bars, vec![1, 2, 3]);
    }

    #[test]
    fn clocks() {
        assert_eq!(format_time(75.4), "01:15.400");
    }

    #[test]
    fn format_time_rolls_over_instead_of_showing_sixty_seconds() {
        assert_eq!(format_time(0.0), "00:00.000");
        assert_eq!(format_time(2.347), "00:02.347");
        assert_eq!(format_time(59.999), "00:59.999");
        assert_eq!(format_time(59.9996), "01:00.000");
        assert_eq!(format_time(119.9999), "02:00.000");
        assert_eq!(format_time(3725.5), "62:05.500");
        assert_eq!(format_time(-1.0), "00:00.000");
    }
}
