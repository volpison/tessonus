// SPDX-FileCopyrightText: 2026 Nick Volpison (aka Nelson Volpiano Neto) and contributors
// SPDX-License-Identifier: MIT

//! The mixing engine: one transport clock, tracks made of clips, and a `render()` that fills
//! the next block of audio. Single-threaded and allocation-free once warmed up, so the live
//! audio callback of the app crate can own it and receive edits over a lock-free queue.
//!
//! Compared with PyTrack: sources are `Arc<Vec<Frame>>`, i.e. immutable and shared, so the
//! "non-destructive by design" rule is enforced by the *type system* (there is no way to get
//! a `&mut` to the audio), and cloning a `Track` for undo costs a pointer copy, not a decode.

use std::sync::Arc;

use crate::clips::{next_id, replace_clip, Clip};
use crate::history::{Executor, Kind};
use crate::meter::TimeSignature;

pub type Frame = [f32; 2];
const METER_DECAY: f32 = 0.90; // per render call (~10 ms at 512 frames)

#[derive(Clone)]
pub struct Track {
    pub id: u64,
    pub name: String,
    pub source: Arc<Vec<Frame>>,
    pub clips: Vec<Clip>,
    pub gain: f32,
    pub pan: f32,
    pub muted: bool,
    pub solo: bool,
    /// Peak meter (L, R), written by `render`.
    pub meter: [f32; 2],
}

impl Track {
    pub fn new(name: impl Into<String>, source: Arc<Vec<Frame>>) -> Track {
        let clips = vec![Clip::full(source.len(), 0)];
        Track { id: next_id(), name: name.into(), source, clips, gain: 1.0, pan: 0.0, muted: false, solo: false, meter: [0.0; 2] }
    }

    /// Constant-power pan: 0 dB at centre, +3 dB on the hard-panned side.
    pub fn gains(&self) -> (f32, f32) {
        let p = self.pan.clamp(-1.0, 1.0);
        (self.gain * (1.0 - p).sqrt(), self.gain * (1.0 + p).sqrt())
    }

    pub fn end_frame(&self) -> usize {
        self.clips.iter().map(Clip::end).max().unwrap_or(0)
    }
}

pub struct Engine {
    pub rate: u32,
    tracks: Vec<Track>,
    position: usize,
    playing: bool,
    loop_enabled: bool,
    loop_region: Option<(usize, usize)>,
    master_gain: f32,
    bpm: f32,
    metronome: bool,
    signature: TimeSignature,
    pub master_meter: [f32; 2],
    pub master_clipped: bool,
    click_hi: Vec<f32>,
    click_lo: Vec<f32>,
    peak_scratch: Vec<[f32; 2]>,
    click_scratch: Vec<Frame>,
}

fn make_click(rate: u32, freq: f32, gain: f32) -> Vec<f32> {
    let n = (rate as f32 * 0.030) as usize;
    (0..n)
        .map(|i| {
            let t = i as f32 / rate as f32;
            (2.0 * std::f32::consts::PI * freq * t).sin() * (-t * 150.0).exp() * gain
        })
        .collect()
}

impl Engine {
    pub fn new(rate: u32) -> Engine {
        Engine {
            rate,
            tracks: Vec::new(),
            position: 0,
            playing: false,
            loop_enabled: false,
            loop_region: None,
            master_gain: 1.0,
            bpm: 120.0,
            metronome: false,
            signature: TimeSignature::default(),
            master_meter: [0.0; 2],
            master_clipped: false,
            click_hi: make_click(rate, 1600.0, 0.5),
            click_lo: make_click(rate, 1000.0, 0.35),
            peak_scratch: Vec::new(),
            click_scratch: Vec::new(),
        }
    }

    // ---- tracks
    pub fn tracks(&self) -> &[Track] {
        &self.tracks
    }
    pub fn track(&self, id: u64) -> Option<&Track> {
        self.tracks.iter().find(|t| t.id == id)
    }
    pub fn track_mut(&mut self, id: u64) -> Option<&mut Track> {
        self.tracks.iter_mut().find(|t| t.id == id)
    }
    pub fn add_track(&mut self, name: impl Into<String>, source: Arc<Vec<Frame>>) -> u64 {
        let t = Track::new(name, source);
        let id = t.id;
        self.tracks.push(t);
        id
    }
    pub fn insert_track(&mut self, index: usize, track: Track) {
        if self.track(track.id).is_none() {
            let i = index.min(self.tracks.len());
            self.tracks.insert(i, track);
        }
    }
    /// Removes a track and returns it with its former index (so undo can put it back).
    pub fn remove_track(&mut self, id: u64) -> Option<(usize, Track)> {
        let i = self.tracks.iter().position(|t| t.id == id)?;
        Some((i, self.tracks.remove(i)))
    }
    pub fn set_clips(&mut self, id: u64, clips: Vec<Clip>) {
        if let Some(t) = self.track_mut(id) {
            t.clips = clips;
        }
    }
    /// Split every clip of the track that contains `frame` strictly inside it.
    pub fn split_track_at(&self, id: u64, frame: usize) -> Option<Vec<Clip>> {
        let t = self.track(id)?;
        let mut clips = t.clips.clone();
        let mut changed = false;
        for c in &t.clips {
            if let Some((l, r)) = c.split(frame) {
                clips = replace_clip(&clips, c.id, &[l, r]);
                changed = true;
            }
        }
        changed.then_some(clips)
    }

    // ---- project-level settings
    pub fn total_frames(&self) -> usize {
        self.tracks.iter().map(Track::end_frame).max().unwrap_or(0)
    }
    pub fn duration_secs(&self) -> f64 {
        self.total_frames() as f64 / self.rate as f64
    }
    pub fn master_gain(&self) -> f32 {
        self.master_gain
    }
    /// The master volume as the engine will keep it (0 to 2).
    pub fn clamp_master_gain(g: f32) -> f32 {
        g.clamp(0.0, 2.0)
    }
    pub fn set_master_gain(&mut self, g: f32) {
        self.master_gain = Self::clamp_master_gain(g);
    }
    pub fn bpm(&self) -> f32 {
        self.bpm
    }
    /// The tempo as the engine will keep it (between 20 and 300 quarter notes a minute).
    pub fn clamp_bpm(bpm: f32) -> f32 {
        bpm.clamp(20.0, 300.0)
    }
    pub fn set_bpm(&mut self, bpm: f32) {
        self.bpm = Self::clamp_bpm(bpm);
    }
    pub fn frames_per_beat(&self) -> f64 {
        self.signature.seconds_per_beat(self.bpm as f64) * self.rate as f64
    }
    pub fn frames_per_bar(&self) -> f64 {
        self.frames_per_beat() * self.signature.beats_per_bar() as f64
    }
    pub fn metronome(&self) -> bool {
        self.metronome
    }
    pub fn set_metronome(&mut self, on: bool) {
        self.metronome = on;
    }
    pub fn time_signature(&self) -> TimeSignature {
        self.signature
    }
    pub fn set_time_signature(&mut self, signature: TimeSignature) {
        self.signature = signature;
    }
    pub fn set_loop(&mut self, on: bool) {
        self.loop_enabled = on;
    }
    pub fn loop_enabled(&self) -> bool {
        self.loop_enabled
    }
    pub fn loop_region(&self) -> Option<(usize, usize)> {
        self.loop_region
    }
    /// The region as the engine will keep it: ends in order, and `None` if it is empty.
    pub fn normalized_loop_region(region: Option<(usize, usize)>) -> Option<(usize, usize)> {
        region.and_then(|(a, b)| {
            let (a, b) = if a <= b { (a, b) } else { (b, a) };
            (b > a).then_some((a, b))
        })
    }
    pub fn set_loop_region(&mut self, region: Option<(usize, usize)>) {
        self.loop_region = Self::normalized_loop_region(region);
    }

    // ---- transport
    pub fn is_playing(&self) -> bool {
        self.playing
    }
    pub fn position(&self) -> usize {
        self.position
    }
    pub fn seek(&mut self, frame: usize) {
        self.position = frame;
    }
    pub fn play(&mut self) -> Result<(), String> {
        let total = self.total_frames();
        if total == 0 {
            return Err("Add at least one audio file before playback.".into());
        }
        let looping_region = self.loop_enabled && self.loop_region.is_some();
        if self.position >= total && !looping_region {
            self.position = 0;
        }
        self.playing = true;
        Ok(())
    }
    pub fn pause(&mut self) {
        self.playing = false;
    }
    pub fn stop(&mut self) {
        self.playing = false;
        self.position = 0;
    }

    // ---- rendering
    /// The pure mixer: adds every audible clip overlapping `[pos, pos + buf.len())` into `buf`.
    /// Overlapping clips simply add, which is what makes crossfades work. Optionally reports
    /// per-track block peaks (indexed like `tracks`).
    fn mix_range(tracks: &[Track], buf: &mut [Frame], pos: usize, mut peaks: Option<&mut [[f32; 2]]>) {
        let any_solo = tracks.iter().any(|t| t.solo);
        let end_pos = pos + buf.len();
        for (ti, t) in tracks.iter().enumerate() {
            if t.muted || (any_solo && !t.solo) {
                continue;
            }
            let (lg, rg) = t.gains();
            for c in &t.clips {
                let s = pos.max(c.start);
                let mut e = end_pos.min(c.end());
                if e <= s {
                    continue;
                }
                let src_start = c.offset + (s - c.start);
                // Never trust a clip to stay inside its source on the audio thread.
                e = e.min(s + t.source.len().saturating_sub(src_start));
                if e <= s {
                    continue;
                }
                let src = &t.source[src_start..src_start + (e - s)];
                let out = &mut buf[s - pos..e - pos];
                let (i0, i1) = (s - c.start, e - c.start);
                let fade = c.touches_fade(i0, i1);
                let (mut pl, mut pr) = (0.0f32, 0.0f32);
                for (k, (o, x)) in out.iter_mut().zip(src).enumerate() {
                    let g = if fade { c.gain_at(i0 + k) } else { 1.0 };
                    let (l, r) = (x[0] * lg * g, x[1] * rg * g);
                    o[0] += l;
                    o[1] += r;
                    pl = pl.max(l.abs());
                    pr = pr.max(r.abs());
                }
                if let Some(p) = peaks.as_mut() {
                    p[ti][0] = p[ti][0].max(pl);
                    p[ti][1] = p[ti][1].max(pr);
                }
            }
            if let Some(p) = peaks.as_mut() {
                // Where clips of one track overlap (crossfades) their sum is what is heard.
                if Self::clips_overlap_in(t, pos, end_pos) {
                    p[ti] = Self::summed_peak(t, pos, end_pos, lg, rg);
                }
            }
        }
    }

    /// True if two clips of the track both sound somewhere in `[pos, end_pos)` at the same time.
    fn clips_overlap_in(t: &Track, pos: usize, end_pos: usize) -> bool {
        let inside = |c: &&Clip| c.start < end_pos && c.end() > pos;
        t.clips.iter().filter(inside).enumerate().any(|(i, a)| {
            t.clips.iter().filter(inside).skip(i + 1).any(|b| a.start < b.end() && b.start < a.end())
        })
    }

    /// Peak (left, right) of the track's own signal, clips added together, in `[pos, end_pos)`.
    fn summed_peak(t: &Track, pos: usize, end_pos: usize, lg: f32, rg: f32) -> [f32; 2] {
        let (mut pl, mut pr) = (0.0f32, 0.0f32);
        for f in pos..end_pos {
            let (mut l, mut r) = (0.0f32, 0.0f32);
            for c in &t.clips {
                if f < c.start || f >= c.end() {
                    continue;
                }
                let i = f - c.start;
                if let Some(x) = t.source.get(c.offset + i) {
                    let g = if c.touches_fade(i, i + 1) { c.gain_at(i) } else { 1.0 };
                    l += x[0] * lg * g;
                    r += x[1] * rg * g;
                }
            }
            pl = pl.max(l.abs());
            pr = pr.max(r.abs());
        }
        [pl, pr]
    }

    fn click_range(&self, buf: &mut [Frame], pos: usize) {
        let spb = self.frames_per_beat();
        let clen = self.click_hi.len() as f64;
        let k0 = (((pos as f64 - clen + 1.0) / spb).ceil()).max(0.0) as usize;
        let k1 = ((pos + buf.len() - 1) as f64 / spb).floor() as usize;
        let bpb = self.signature.beats_per_bar();
        for k in k0..=k1 {
            let start = (k as f64 * spb).round() as usize;
            let (s, e) = (pos.max(start), (pos + buf.len()).min(start + self.click_hi.len()));
            if e <= s {
                continue;
            }
            let click = if k % bpb == 0 { &self.click_hi } else { &self.click_lo };
            for (o, c) in buf[s - pos..e - pos].iter_mut().zip(&click[s - start..e - start]) {
                o[0] += c;
                o[1] += c;
            }
        }
    }

    /// Fill `out` with the next block of audio and advance the transport.
    pub fn render(&mut self, out: &mut [Frame]) {
        out.iter_mut().for_each(|f| *f = [0.0; 2]);
        for t in &mut self.tracks {
            t.meter[0] *= METER_DECAY;
            t.meter[1] *= METER_DECAY;
        }
        self.master_meter[0] *= METER_DECAY;
        self.master_meter[1] *= METER_DECAY;
        let total = self.total_frames();
        if self.playing && total == 0 {
            // The last clip or track was removed while playing: there is nothing left to play.
            self.playing = false;
        }
        if !self.playing || out.is_empty() {
            return;
        }

        let frames = out.len();
        let (a, b) = self.loop_region.unwrap_or((0, total));
        let looping = self.loop_enabled && b > a;
        let mut peaks = std::mem::take(&mut self.peak_scratch);
        peaks.clear();
        peaks.resize(self.tracks.len(), [0.0; 2]);
        let mut click = std::mem::take(&mut self.click_scratch);
        if self.metronome {
            click.clear();
            click.resize(frames, [0.0; 2]);
        }

        let (mut pos, mut done) = (self.position, 0usize);
        while done < frames {
            let limit = if looping {
                if pos >= b {
                    pos = a;
                }
                b
            } else {
                if pos >= total {
                    self.playing = false;
                    break;
                }
                total
            };
            let n = (frames - done).min(limit - pos);
            Self::mix_range(&self.tracks, &mut out[done..done + n], pos, Some(peaks.as_mut_slice()));
            if self.metronome {
                self.click_range(&mut click[done..done + n], pos);
            }
            pos += n;
            done += n;
        }

        for (t, p) in self.tracks.iter_mut().zip(&peaks) {
            t.meter[0] = t.meter[0].max(p[0]);
            t.meter[1] = t.meter[1].max(p[1]);
        }
        let g = self.master_gain;
        let (mut pl, mut pr) = (0.0f32, 0.0f32);
        for f in out.iter_mut() {
            f[0] *= g;
            f[1] *= g;
            pl = pl.max(f[0].abs());
            pr = pr.max(f[1].abs());
        }
        self.master_meter[0] = self.master_meter[0].max(pl);
        self.master_meter[1] = self.master_meter[1].max(pr);
        if pl > 1.0 || pr > 1.0 {
            self.master_clipped = true;
        }
        if self.metronome {
            for (f, c) in out.iter_mut().zip(&click) {
                f[0] += c[0];
                f[1] += c[1];
            }
        }
        for f in out.iter_mut() {
            f[0] = f[0].clamp(-1.0, 1.0);
            f[1] = f[1].clamp(-1.0, 1.0);
        }
        self.position = pos;
        if !looping && pos >= total {
            self.playing = false; // the block ended exactly at the end of the project
        }
        self.peak_scratch = peaks;
        self.click_scratch = click;
    }

    /// Offline mixdown of the whole project (mute/solo/gain/pan/master/fades applied; no metronome).
    pub fn bounce(&self) -> Vec<Frame> {
        let total = self.total_frames();
        let mut out = vec![[0.0f32; 2]; total];
        for (i, chunk) in out.chunks_mut(1 << 16).enumerate() {
            Self::mix_range(&self.tracks, chunk, i << 16, None);
            for f in chunk.iter_mut() {
                f[0] = (f[0] * self.master_gain).clamp(-1.0, 1.0);
                f[1] = (f[1] * self.master_gain).clamp(-1.0, 1.0);
            }
        }
        out
    }
}

fn pick<'a, T>(forward: bool, new: &'a T, old: &'a T) -> &'a T {
    if forward { new } else { old }
}

/// Applying (or reversing) an undo record to the engine.
impl Executor for Engine {
    fn execute(&mut self, kind: &mut Kind, forward: bool) {
        let adding_kind = matches!(kind, Kind::AddTrack { .. });
        match kind {
            Kind::AddTrack { track, index } | Kind::RemoveTrack { track, index } => {
                if adding_kind == forward {
                    self.insert_track(*index, track.clone());
                } else if let Some((at, live)) = self.remove_track(track.id) {
                    // Keep the track as it is now (mute, solo and so on), not as it was when the
                    // record was made, so that redoing or undoing puts back what the user had.
                    *track = live;
                    *index = at;
                }
            }
            Kind::Rename { id, old, new } => {
                if let Some(t) = self.track_mut(*id) {
                    t.name = pick(forward, new, old).clone();
                }
            }
            Kind::Volume { id, old, new } => {
                if let Some(t) = self.track_mut(*id) {
                    t.gain = *pick(forward, new, old);
                }
            }
            Kind::Pan { id, old, new } => {
                if let Some(t) = self.track_mut(*id) {
                    t.pan = *pick(forward, new, old);
                }
            }
            Kind::Master { old, new } => self.set_master_gain(*pick(forward, new, old)),
            Kind::Tempo { old, new } => self.set_bpm(*pick(forward, new, old)),
            Kind::Meter { old, new } => self.set_time_signature(*pick(forward, new, old)),
            Kind::LoopRegion { old, new } => self.set_loop_region(*pick(forward, new, old)),
            Kind::Clips { id, old, new } => self.set_clips(*id, pick(forward, new, old).clone()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn constant(v: f32, frames: usize) -> Arc<Vec<Frame>> {
        Arc::new(vec![[v, v]; frames])
    }
    fn ramp(frames: usize) -> Arc<Vec<Frame>> {
        Arc::new((0..frames).map(|i| [i as f32 / frames as f32; 2]).collect())
    }
    fn play_block(e: &mut Engine, frames: usize) -> Vec<Frame> {
        let mut out = vec![[0.0; 2]; frames];
        e.render(&mut out);
        out
    }
    fn engine_with(v: f32, frames: usize) -> (Engine, u64) {
        let mut e = Engine::new(48000);
        let id = e.add_track("t", constant(v, frames));
        (e, id)
    }

    #[test]
    fn constant_power_pan() {
        let (mut e, id) = engine_with(0.25, 100);
        e.play().unwrap();
        let out = play_block(&mut e, 64);
        assert!(out.iter().all(|f| (f[0] - 0.25).abs() < 1e-6 && (f[1] - 0.25).abs() < 1e-6)); // centre = unity
        e.seek(0);
        e.track_mut(id).unwrap().pan = -1.0;
        let out = play_block(&mut e, 64);
        assert!(out[0][0] > 0.3 && out[0][1].abs() < 1e-6); // hard left: louder on L, silent on R
    }

    #[test]
    fn mute_and_solo() {
        let mut e = Engine::new(48000);
        let a = e.add_track("a", constant(0.1, 100));
        e.add_track("b", constant(0.2, 100));
        e.play().unwrap();
        assert!((play_block(&mut e, 8)[0][0] - 0.3).abs() < 1e-6);
        e.seek(0);
        e.track_mut(a).unwrap().muted = true;
        assert!((play_block(&mut e, 8)[0][0] - 0.2).abs() < 1e-6);
        e.seek(0);
        let t = e.track_mut(a).unwrap();
        t.muted = false;
        t.solo = true;
        assert!((play_block(&mut e, 8)[0][0] - 0.1).abs() < 1e-6);
    }

    #[test]
    fn master_clip_is_latched_and_output_limited() {
        let mut e = Engine::new(48000);
        e.add_track("a", constant(0.9, 100));
        e.add_track("b", constant(0.9, 100));
        e.play().unwrap();
        let out = play_block(&mut e, 32);
        assert!(out.iter().all(|f| f[0].abs() <= 1.0));
        assert!(e.master_clipped);
    }

    #[test]
    fn meters_follow_signal_and_decay() {
        let (mut e, id) = engine_with(0.5, 100);
        e.play().unwrap();
        play_block(&mut e, 32);
        assert!((e.track(id).unwrap().meter[0] - 0.5).abs() < 1e-5);
        e.pause();
        play_block(&mut e, 32);
        assert!(e.track(id).unwrap().meter[0] < 0.5);
    }

    #[test]
    fn stops_at_end_without_loop() {
        let (mut e, _) = engine_with(0.25, 480);
        e.play().unwrap();
        let out = play_block(&mut e, 1000);
        assert!(!e.is_playing());
        assert_eq!(e.position(), 480);
        assert!(out[480..].iter().all(|f| *f == [0.0, 0.0]));
    }

    #[test]
    fn loop_whole_project_wraps_inside_one_block() {
        let (mut e, _) = engine_with(0.25, 480);
        e.set_loop(true);
        e.play().unwrap();
        let out = play_block(&mut e, 1000); // 480 + 480 + 40
        assert!(e.is_playing());
        assert_eq!(e.position(), 40);
        assert!(out.iter().all(|f| (f[0] - 0.25).abs() < 1e-6));
    }

    #[test]
    fn loop_region_plays_before_it_then_wraps() {
        let mut e = Engine::new(48000);
        e.add_track("r", ramp(1000));
        e.set_loop_region(Some((100, 200)));
        e.set_loop(true);
        e.seek(150);
        e.play().unwrap();
        let out = play_block(&mut e, 120); // 150..199 then 100..169
        assert!((out[0][0] - 0.150).abs() < 1e-6);
        assert!((out[49][0] - 0.199).abs() < 1e-6);
        assert!((out[50][0] - 0.100).abs() < 1e-6);
        assert_eq!(e.position(), 170);
    }

    #[test]
    fn degenerate_loop_region_is_ignored_and_swapped() {
        let mut e = Engine::new(48000);
        e.set_loop_region(Some((50, 50)));
        assert_eq!(e.loop_region(), None);
        e.set_loop_region(Some((300, 100)));
        assert_eq!(e.loop_region(), Some((100, 300)));
    }

    #[test]
    fn clip_offset_places_audio_on_timeline() {
        let (mut e, id) = engine_with(0.25, 4800);
        let c = e.track(id).unwrap().clips[0].moved(100);
        e.set_clips(id, vec![c]);
        e.play().unwrap();
        let out = play_block(&mut e, 300);
        assert!(out[..100].iter().all(|f| *f == [0.0, 0.0]));
        assert!(out[100..].iter().all(|f| (f[0] - 0.25).abs() < 1e-6));
    }

    #[test]
    fn split_is_inaudible() {
        let mut e = Engine::new(48000);
        let id = e.add_track("r", ramp(2000));
        e.play().unwrap();
        let whole = play_block(&mut e, 2000);
        let clips = e.split_track_at(id, 777).unwrap();
        assert_eq!(clips.len(), 2);
        e.set_clips(id, clips);
        e.stop();
        e.play().unwrap();
        assert_eq!(play_block(&mut e, 2000), whole);
        assert_eq!(e.total_frames(), 2000);
    }

    #[test]
    fn moving_a_piece_leaves_a_silent_gap() {
        let mut e = Engine::new(48000);
        let id = e.add_track("r", ramp(2000));
        let clips = e.split_track_at(id, 1000).unwrap();
        let moved = vec![clips[0], clips[1].moved(1500)];
        e.set_clips(id, moved);
        e.play().unwrap();
        let out = play_block(&mut e, 3000);
        assert!(out[1000..1500].iter().all(|f| *f == [0.0, 0.0]));
        assert!((out[1500][0] - 0.5).abs() < 1e-6); // right piece starts at source frame 1000
        assert_eq!(e.total_frames(), 2500);
    }

    #[test]
    fn trim_hides_audio_without_touching_the_source() {
        let mut e = Engine::new(48000);
        let id = e.add_track("r", ramp(1000));
        let before = e.track(id).unwrap().source.clone();
        let c = e.track(id).unwrap().clips[0].trim_start(200).trim_end(600, 1000);
        e.set_clips(id, vec![c]);
        e.play().unwrap();
        let out = play_block(&mut e, 1000);
        assert!(out[..200].iter().all(|f| *f == [0.0, 0.0]));
        assert!((out[200][0] - 0.2).abs() < 1e-6 && (out[599][0] - 0.599).abs() < 1e-6);
        assert!(out[600..].iter().all(|f| *f == [0.0, 0.0]));
        assert!(Arc::ptr_eq(&before, &e.track(id).unwrap().source)); // the very same, untouched audio
    }

    #[test]
    fn fades_ramp_gain_even_across_block_boundaries() {
        let (mut e, id) = engine_with(0.5, 4800);
        let c = e.track(id).unwrap().clips[0].with_fade_in(1000).with_fade_out(2000);
        e.set_clips(id, vec![c]);
        e.play().unwrap();
        let one = play_block(&mut e, 4800);
        assert!(one[0][0].abs() < 1e-6);
        assert!((one[500][0] - 0.25).abs() < 1e-3);
        assert!((one[1500][0] - 0.5).abs() < 1e-6);
        assert!((one[3800][0] - 0.25).abs() < 1e-3);
        assert!(one[4799][0] < 0.001);
        e.stop();
        e.play().unwrap();
        let mut pieces = Vec::new();
        for _ in 0..16 {
            pieces.extend(play_block(&mut e, 300));
        }
        assert_eq!(&pieces[..4800], &one[..]);
    }

    #[test]
    fn overlapping_clips_crossfade_to_a_constant_level() {
        let (mut e, id) = engine_with(0.5, 4800);
        let c = e.track(id).unwrap().clips[0];
        let (a, b) = c.split(2400).unwrap();
        let a = a.trim_end(2800, 4800).with_fade_out(800); // a fades out over 2000..2800
        let b = b.trim_start(2000).with_fade_in(800); // b fades in over the same span
        e.set_clips(id, vec![a, b]);
        e.play().unwrap();
        let out = play_block(&mut e, 4800);
        assert!(out[2000..2800].iter().all(|f| (f[0] - 0.5).abs() < 1e-3));
    }

    #[test]
    fn metronome_clicks_on_the_beat_even_across_blocks() {
        let (mut e, _) = engine_with(0.0, 96_000);
        e.set_bpm(120.0); // beat = 24000 frames
        e.set_metronome(true);
        e.play().unwrap();
        let first = play_block(&mut e, 2000);
        assert!(first[..200].iter().any(|f| f[0].abs() > 0.1)); // beat 1 at frame 0
        e.seek(10_000);
        assert!(play_block(&mut e, 2000).iter().all(|f| *f == [0.0, 0.0]));
        e.seek(24_000 - 100); // the click straddles the block boundary
        let s = play_block(&mut e, 2000);
        assert!(s[100..300].iter().any(|f| f[0].abs() > 0.05));
    }

    /// Peak of the first 600 frames of each beat, rendered in one go.
    fn click_peaks(e: &mut Engine, beat_frames: usize, beats: usize) -> Vec<f32> {
        let out = play_block(e, beat_frames * beats + 1000);
        (0..beats).map(|b| out[b * beat_frames..b * beat_frames + 600].iter().map(|f| f[0].abs()).fold(0.0, f32::max)).collect()
    }

    #[test]
    fn metronome_accents_the_first_beat_of_every_bar_in_three_four() {
        let mut e = Engine::new(48000);
        e.add_track("t", constant(0.0, 200_000));
        e.set_bpm(120.0); // beat = 24000 frames
        e.set_time_signature(TimeSignature::new(3, 4).unwrap());
        e.set_metronome(true);
        e.play().unwrap();
        let p = click_peaks(&mut e, 24_000, 7);
        assert!(p[0] > p[1] + 0.1 && (p[1] - p[2]).abs() < 1e-3, "{p:?}");
        assert!((p[3] - p[0]).abs() < 1e-3 && (p[6] - p[0]).abs() < 1e-3, "beats 4 and 7 accent like beat 1: {p:?}");
    }

    #[test]
    fn six_eight_has_eighth_note_beats() {
        let mut e = Engine::new(48000);
        e.add_track("t", constant(0.0, 200_000));
        e.set_bpm(120.0);
        e.set_time_signature(TimeSignature::new(6, 8).unwrap());
        e.set_metronome(true);
        assert_eq!(e.frames_per_beat(), 12_000.0); // an eighth note at 120 quarter notes per minute
        assert_eq!(e.frames_per_bar(), 72_000.0);
        e.play().unwrap();
        let p = click_peaks(&mut e, 12_000, 7);
        assert!(p[0] > p[1] + 0.1 && p[1..6].iter().all(|x| (x - p[1]).abs() < 1e-3), "{p:?}");
        assert!((p[6] - p[0]).abs() < 1e-3, "the seventh beat starts bar 2: {p:?}");
    }

    #[test]
    fn four_four_is_unchanged() {
        let e = Engine::new(48000);
        assert_eq!(e.time_signature(), TimeSignature::default());
        assert_eq!(e.frames_per_beat(), 24_000.0);
        assert_eq!(e.frames_per_bar(), 96_000.0);
    }

    #[test]
    fn bounce_matches_playback_and_respects_mute_and_master() {
        let mut e = Engine::new(48000);
        let a = e.add_track("a", constant(0.1, 2400));
        e.add_track("b", constant(0.2, 2400));
        e.track_mut(a).unwrap().muted = true;
        e.set_master_gain(0.5);
        let mix = e.bounce();
        assert_eq!(mix.len(), 2400);
        assert!(mix.iter().all(|f| (f[0] - 0.1).abs() < 1e-6));
        e.play().unwrap();
        assert_eq!(play_block(&mut e, 2400), mix);
    }

    #[test]
    fn corrupt_clip_cannot_panic_the_audio_thread() {
        let (mut e, id) = engine_with(0.5, 100);
        let mut c = e.track(id).unwrap().clips[0];
        c.length = 10_000; // claims far more audio than the source has
        e.set_clips(id, vec![c]);
        e.play().unwrap();
        let out = play_block(&mut e, 512);
        assert!((out[99][0] - 0.5).abs() < 1e-6 && out[100][0] == 0.0);
    }

    #[test]
    fn the_track_meter_shows_overlapping_clips_added_together() {
        let mut e = Engine::new(48000);
        let id = e.add_track("t", constant(0.4, 1000));
        let a = e.track(id).unwrap().clips[0];
        let b = Clip { id: crate::clips::next_id(), ..a }; // the same region again, on top
        e.set_clips(id, vec![a, b]);
        e.play().unwrap();
        let out = play_block(&mut e, 100);
        assert!((out[0][0] - 0.8).abs() < 1e-5); // what is heard
        assert!((e.track(id).unwrap().meter[0] - 0.8).abs() < 1e-5); // what the meter shows
    }

    #[test]
    fn a_single_clip_still_meters_as_before() {
        let (mut e, id) = engine_with(0.4, 1000);
        e.play().unwrap();
        play_block(&mut e, 100);
        assert!((e.track(id).unwrap().meter[0] - 0.4).abs() < 1e-5);
    }

    #[test]
    fn removing_the_last_track_while_playing_stops_the_transport() {
        let (mut e, id) = engine_with(0.25, 4800);
        e.play().unwrap();
        play_block(&mut e, 64);
        assert!(e.is_playing());
        e.remove_track(id);
        let out = play_block(&mut e, 64);
        assert!(!e.is_playing());
        assert!(out.iter().all(|f| *f == [0.0, 0.0]));
    }

    #[test]
    fn a_block_that_ends_exactly_at_the_end_stops_playback() {
        let (mut e, _) = engine_with(0.25, 480);
        e.play().unwrap();
        play_block(&mut e, 480);
        assert!(!e.is_playing());
        assert_eq!(e.position(), 480);
    }

    #[test]
    fn an_empty_buffer_changes_nothing() {
        let (mut e, _) = engine_with(0.25, 480);
        e.play().unwrap();
        play_block(&mut e, 0);
        assert!(e.is_playing());
        assert_eq!(e.position(), 0);
    }
}
