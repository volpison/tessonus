// SPDX-FileCopyrightText: 2026 Nick Volpison (aka Nelson Volpiano Neto) and contributors
// SPDX-License-Identifier: MIT

//! Tessonus core: a toy DAW engine in dependency-free Rust.
//!
//! * [`clips`]    clip model: split / trim / fade math
//! * [`engine`]   transport, mixing, meters, metronome, loop, bounce
//! * [`meter`]    time signature maths
//! * [`offline`]  a silent sound card: play an engine in blocks and keep the audio
//! * [`peaks`]    zoomable waveform pyramid
//! * [`queue`]    a lock-free, allocation-free queue between two threads
//! * [`history`]  undo/redo of data commands
//! * [`timeline`] zoom / scroll / grid / snap math for a future GUI
//! * [`wav`]      WAV import/export
//! * [`ffmpeg`]   decode any other format through the `ffmpeg` program
//!
//! [`Session`] bundles an engine with its undo history, which is what an app (or the CLI) uses.

pub mod clips;
pub mod engine;
pub mod ffmpeg;
pub mod history;
pub mod meter;
pub mod offline;
pub mod peaks;
pub mod queue;
pub mod timeline;
pub mod wav;

use std::sync::Arc;

use clips::Clip;
use engine::{Engine, Frame};
use history::{Kind, UndoStack};
use meter::TimeSignature;

pub struct Session {
    pub engine: Engine,
    pub history: UndoStack,
}

impl Session {
    pub fn new(rate: u32) -> Session {
        Session { engine: Engine::new(rate), history: UndoStack::new() }
    }

    /// Add a track (undoable). Returns its id.
    pub fn add_track(&mut self, name: &str, source: Arc<Vec<Frame>>) -> u64 {
        let track = engine::Track::new(name, source);
        let id = track.id;
        let index = self.engine.tracks().len();
        self.history.push(&mut self.engine, format!("Add {name}"), Kind::AddTrack { track, index }, true);
        id
    }

    pub fn remove_track(&mut self, id: u64) {
        if let Some(pos) = self.engine.tracks().iter().position(|t| t.id == id) {
            let track = self.engine.tracks()[pos].clone();
            let label = format!("Remove {}", track.name);
            self.history.push(&mut self.engine, label, Kind::RemoveTrack { track, index: pos }, true);
        }
    }

    pub fn rename(&mut self, id: u64, new: &str) {
        if let Some(t) = self.engine.track(id) {
            let old = t.name.clone();
            if old == new {
                return;
            }
            self.history.push(&mut self.engine, "Rename track", Kind::Rename { id, old, new: new.into() }, true);
        }
    }

    /// Master volume as one undo step.
    pub fn set_master_gain(&mut self, new: f32) {
        let new = Engine::clamp_master_gain(new);
        let old = self.engine.master_gain();
        if old == new {
            return;
        }
        self.history.push(&mut self.engine, "Master volume", Kind::Master { old, new }, true);
    }

    pub fn set_volume(&mut self, id: u64, new: f32) {
        if let Some(t) = self.engine.track(id) {
            let old = t.gain;
            if old == new {
                return;
            }
            self.history.push(&mut self.engine, "Volume", Kind::Volume { id, old, new }, true);
        }
    }

    pub fn set_pan(&mut self, id: u64, new: f32) {
        if let Some(t) = self.engine.track(id) {
            let old = t.pan;
            if old == new {
                return;
            }
            self.history.push(&mut self.engine, "Pan", Kind::Pan { id, old, new }, true);
        }
    }

    pub fn set_tempo(&mut self, new: f32) {
        let old = self.engine.bpm();
        let new = Engine::clamp_bpm(new);
        if old == new {
            return;
        }
        self.history.push(&mut self.engine, "Change tempo", Kind::Tempo { old, new }, true);
    }

    pub fn set_time_signature(&mut self, new: TimeSignature) {
        let old = self.engine.time_signature();
        if old != new {
            self.history.push(&mut self.engine, "Time signature", Kind::Meter { old, new }, true);
        }
    }

    pub fn set_loop_region(&mut self, new: Option<(usize, usize)>) {
        let old = self.engine.loop_region();
        let new = Engine::normalized_loop_region(new);
        if old == new {
            return;
        }
        self.history.push(&mut self.engine, "Loop region", Kind::LoopRegion { old, new }, true);
    }

    /// Replace a track's clips (the one primitive behind split/trim/move/fade/delete).
    pub fn edit_clips(&mut self, id: u64, label: &str, new: Vec<Clip>) {
        if let Some(t) = self.engine.track(id) {
            let old = t.clips.clone();
            if old == new {
                return;
            }
            self.history.push(&mut self.engine, label, Kind::Clips { id, old, new }, true);
        }
    }

    /// Move a clip, but only if it is still exactly as it was when the move began (`expected`).
    /// A drag in the window takes its copy of the clip when the mouse goes down; if the clip was
    /// split, trimmed or deleted meanwhile, moving that old copy would bring back audio that was
    /// cut away. Returns false, changing nothing, when the clip is no longer as expected.
    pub fn move_clip(&mut self, track: u64, expected: Clip, new_start: usize) -> bool {
        let Some(t) = self.engine.track(track) else { return false };
        if !t.clips.iter().any(|c| *c == expected) {
            return false;
        }
        let clips = clips::replace_clip(&t.clips, expected.id, &[expected.moved(new_start)]);
        self.edit_clips(track, "Move clip", clips);
        true
    }

    /// Delete the clip with `clip` id, if the track still has it.
    pub fn delete_clip(&mut self, track: u64, clip: u64) -> bool {
        let Some(t) = self.engine.track(track) else { return false };
        if !t.clips.iter().any(|c| c.id == clip) {
            return false;
        }
        let clips = clips::replace_clip(&t.clips, clip, &[]);
        self.edit_clips(track, "Delete clip", clips);
        true
    }

    /// Split the track's clip(s) under the playhead. Returns false if nothing could be split.
    pub fn split_at_playhead(&mut self, id: u64) -> bool {
        let frame = self.engine.position();
        match self.engine.split_track_at(id, frame) {
            Some(clips) => {
                self.edit_clips(id, "Split clip", clips);
                true
            }
            None => false,
        }
    }

    pub fn undo(&mut self) -> bool {
        self.history.undo(&mut self.engine)
    }
    pub fn redo(&mut self) -> bool {
        self.history.redo(&mut self.engine)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn src(v: f32, n: usize) -> Arc<Vec<Frame>> {
        Arc::new(vec![[v, v]; n])
    }

    #[test]
    fn everything_is_undoable_and_redoable() {
        let mut s = Session::new(48000);
        let a = s.add_track("a", src(0.5, 4800));
        s.engine.seek(2000);
        assert!(s.split_at_playhead(a));
        s.set_volume(a, 0.25);
        s.set_pan(a, -0.5);
        s.rename(a, "Lead");
        s.set_tempo(90.0);
        s.set_loop_region(Some((100, 900)));
        let b = s.add_track("b", src(0.1, 100));
        s.remove_track(b);
        assert_eq!(s.history.undo_label(), Some("Remove b"));

        let snapshot = |s: &Session| {
            let t = s.engine.track(a).unwrap();
            (t.name.clone(), t.gain, t.pan, t.clips.len(), s.engine.bpm(), s.engine.loop_region(), s.engine.tracks().len())
        };
        let end = snapshot(&s);
        assert_eq!(end, ("Lead".to_string(), 0.25, -0.5, 2, 90.0, Some((100, 900)), 1));

        while s.undo() {}
        assert_eq!(s.engine.tracks().len(), 0); // even "add track" is undone
        while s.redo() {}
        assert_eq!(snapshot(&s), end);
        assert!(s.engine.track(b).is_none());
    }

    #[test]
    fn undoing_a_removal_brings_back_the_same_audio_without_copying_it() {
        let mut s = Session::new(48000);
        let source = src(0.3, 1000);
        let id = s.add_track("a", source.clone());
        s.remove_track(id);
        assert!(s.engine.tracks().is_empty());
        s.undo();
        let back = s.engine.track(id).unwrap();
        assert!(Arc::ptr_eq(&back.source, &source));
    }

    #[test]
    fn time_signature_changes_are_undoable_and_idempotent() {
        let mut s = Session::new(48000);
        let sig = |n, d| TimeSignature::new(n, d).unwrap();
        s.set_time_signature(sig(4, 4)); // no change: nothing to undo
        assert!(!s.history.can_undo());
        s.set_time_signature(sig(3, 4));
        s.set_time_signature(sig(6, 8));
        assert_eq!(s.history.undo_label(), Some("Time signature"));
        assert_eq!(s.engine.time_signature(), sig(6, 8));
        assert!(s.undo());
        assert_eq!(s.engine.time_signature(), sig(3, 4));
        assert!(s.undo());
        assert_eq!(s.engine.time_signature(), sig(4, 4));
        assert!(s.redo() && s.redo());
        assert_eq!(s.engine.time_signature(), sig(6, 8));
    }

    #[test]
    fn a_new_edit_discards_the_redo_branch() {
        let mut s = Session::new(48000);
        let a = s.add_track("a", src(0.5, 100));
        s.set_volume(a, 0.1);
        s.undo();
        assert!(s.history.can_redo());
        s.set_volume(a, 0.9);
        assert!(!s.history.can_redo());
    }

    #[test]
    fn split_outside_a_clip_reports_false() {
        let mut s = Session::new(48000);
        let a = s.add_track("a", src(0.5, 1000));
        s.engine.seek(5000);
        assert!(!s.split_at_playhead(a));
        assert!(!s.history.undo_label().unwrap().contains("Split"));
    }

    #[test]
    fn undo_and_redo_of_a_track_keep_its_current_mute_and_solo() {
        let mut s = Session::new(48_000);
        let id = s.add_track("a", Arc::new(vec![[0.5, 0.5]; 1000]));
        // Mute and solo are set by the window without an undo step.
        s.engine.track_mut(id).unwrap().muted = true;
        s.engine.track_mut(id).unwrap().solo = true;
        assert!(s.undo()); // the track goes away
        assert!(s.engine.track(id).is_none());
        assert!(s.redo()); // and comes back as it was when it went away
        let t = s.engine.track(id).unwrap();
        assert!(t.muted && t.solo);

        // The same for a removal: undo puts back the state at the time of removal.
        s.engine.track_mut(id).unwrap().muted = false;
        s.remove_track(id);
        assert!(s.undo());
        assert!(!s.engine.track(id).unwrap().muted);
        s.engine.track_mut(id).unwrap().muted = true; // changed after the undo
        assert!(s.redo()); // removed again
        assert!(s.undo()); // and back: still muted
        assert!(s.engine.track(id).unwrap().muted);
    }

    #[test]
    fn setting_the_same_value_again_records_nothing_and_keeps_redo() {
        let mut s = Session::new(48_000);
        let id = s.add_track("a", src(0.3, 1000));
        s.set_volume(id, 0.5);
        assert!(s.undo()); // volume is back to 1.0 and a redo is waiting
        assert_eq!(s.history.redo_label(), Some("Volume"));

        // None of these change anything, so none may touch the redo.
        s.set_volume(id, 1.0);
        s.set_pan(id, 0.0);
        s.rename(id, "a");
        let bpm = s.engine.bpm();
        s.set_tempo(bpm);
        s.set_loop_region(None);
        s.set_loop_region(Some((100, 100))); // an empty region is the same as none
        let clips = s.engine.track(id).unwrap().clips.clone();
        s.edit_clips(id, "Nothing", clips);

        assert_eq!(s.history.redo_label(), Some("Volume"));
        assert!(s.redo());
        assert_eq!(s.engine.track(id).unwrap().gain, 0.5);
    }

    #[test]
    fn a_tempo_outside_the_limits_counts_as_the_limit() {
        let mut s = Session::new(48_000);
        let before = s.engine.bpm();
        s.set_tempo(1000.0);
        assert_eq!(s.engine.bpm(), 300.0);
        s.set_tempo(300.0); // already 300: no second record
        assert!(s.undo());
        assert_eq!(s.engine.bpm(), before);
        assert!(!s.undo());
    }

    #[test]
    fn a_loop_region_given_backwards_is_compared_in_order() {
        let mut s = Session::new(48_000);
        s.set_loop_region(Some((500, 100)));
        assert_eq!(s.engine.loop_region(), Some((100, 500)));
        s.set_loop_region(Some((100, 500))); // the same region
        assert!(s.undo());
        assert_eq!(s.engine.loop_region(), None);
        assert!(!s.undo());
    }

    #[test]
    fn a_move_that_started_before_a_split_is_refused() {
        let mut s = Session::new(48_000);
        let id = s.add_track("a", src(0.3, 4000));
        let grabbed = s.engine.track(id).unwrap().clips[0]; // what the mouse-down saw
        s.engine.seek(1000);
        assert!(s.split_at_playhead(id));
        let after_split = s.engine.track(id).unwrap().clips.clone();
        assert_eq!(after_split.len(), 2);

        // Dropping the old copy would put the whole clip back next to the right piece.
        assert!(!s.move_clip(id, grabbed, 500));
        assert_eq!(s.engine.track(id).unwrap().clips, after_split);
        assert_eq!(s.history.undo_label(), Some("Split clip")); // no extra undo step
    }

    #[test]
    fn a_move_of_an_unchanged_clip_works_and_is_one_undo_step() {
        let mut s = Session::new(48_000);
        let id = s.add_track("a", src(0.3, 4000));
        let c = s.engine.track(id).unwrap().clips[0];
        assert!(s.move_clip(id, c, 500));
        assert_eq!(s.engine.track(id).unwrap().clips[0].start, 500);
        assert!(s.undo());
        assert_eq!(s.engine.track(id).unwrap().clips[0].start, 0);
    }

    #[test]
    fn moving_or_deleting_a_clip_that_is_gone_does_nothing() {
        let mut s = Session::new(48_000);
        let id = s.add_track("a", src(0.3, 4000));
        let c = s.engine.track(id).unwrap().clips[0];
        assert!(s.delete_clip(id, c.id));
        assert!(s.engine.track(id).unwrap().clips.is_empty());
        assert!(!s.move_clip(id, c, 100));
        assert!(!s.delete_clip(id, c.id));
        assert!(s.engine.track(id).unwrap().clips.is_empty());
    }

    #[test]
    fn master_volume_is_one_undo_step_and_respects_the_limits() {
        let mut s = Session::new(48_000);
        s.set_master_gain(0.5);
        assert_eq!(s.engine.master_gain(), 0.5);
        s.set_master_gain(0.5); // nothing changed: no second step
        s.set_master_gain(5.0); // clamped to 2.0
        assert_eq!(s.engine.master_gain(), 2.0);
        s.set_master_gain(2.0); // already 2.0
        assert!(s.undo());
        assert_eq!(s.engine.master_gain(), 0.5);
        assert!(s.undo());
        assert_eq!(s.engine.master_gain(), 1.0);
        assert!(!s.undo());
        assert!(s.redo());
        assert_eq!(s.engine.master_gain(), 0.5);
    }
}
