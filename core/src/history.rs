// SPDX-FileCopyrightText: 2026 Nick Volpison (aka Nelson Volpiano Neto) and contributors
// SPDX-License-Identifier: MIT

//! Undo/redo as a stack of *data* commands (same idea as PyTrack's persistent history).
//!
//! A `Kind` says what changed (with old and new values); one `Executor` knows how to apply it
//! forward or backward. Because commands are plain data, they can later be saved with the
//! project. Tracks inside commands are cheap to keep: their audio is an `Arc`, shared, not copied.

use crate::clips::Clip;
use crate::engine::Track;
use crate::meter::TimeSignature;

pub const MAX_DEPTH: usize = 200;

#[derive(Clone)]
pub enum Kind {
    AddTrack { track: Track, index: usize },
    RemoveTrack { track: Track, index: usize },
    Rename { id: u64, old: String, new: String },
    Volume { id: u64, old: f32, new: f32 },
    Pan { id: u64, old: f32, new: f32 },
    Master { old: f32, new: f32 },
    Tempo { old: f32, new: f32 },
    Meter { old: TimeSignature, new: TimeSignature },
    LoopRegion { old: Option<(usize, usize)>, new: Option<(usize, usize)> },
    /// Any clip edit (split, trim, move, fade, delete): the whole clip list before and after.
    Clips { id: u64, old: Vec<Clip>, new: Vec<Clip> },
}

#[derive(Clone)]
pub struct Command {
    pub label: String,
    pub kind: Kind,
}

pub trait Executor {
    /// Apply `kind` forward (do / redo) or backward (undo). It may update `kind` so that the
    /// record matches what was really removed, for example a track's state at removal time.
    fn execute(&mut self, kind: &mut Kind, forward: bool);
}

#[derive(Default)]
pub struct UndoStack {
    done: Vec<Command>,
    undone: Vec<Command>, // last item = next redo
}

impl UndoStack {
    pub fn new() -> UndoStack {
        UndoStack::default()
    }

    /// Record a command. Pass `execute = false` if the change was already applied (e.g. a drag).
    pub fn push(&mut self, ex: &mut impl Executor, label: impl Into<String>, mut kind: Kind, execute: bool) {
        if execute {
            ex.execute(&mut kind, true);
        }
        self.done.push(Command { label: label.into(), kind });
        if self.done.len() > MAX_DEPTH {
            self.done.remove(0);
        }
        self.undone.clear();
    }

    pub fn undo(&mut self, ex: &mut impl Executor) -> bool {
        match self.done.pop() {
            Some(mut cmd) => {
                ex.execute(&mut cmd.kind, false);
                self.undone.push(cmd);
                true
            }
            None => false,
        }
    }

    pub fn redo(&mut self, ex: &mut impl Executor) -> bool {
        match self.undone.pop() {
            Some(mut cmd) => {
                ex.execute(&mut cmd.kind, true);
                self.done.push(cmd);
                true
            }
            None => false,
        }
    }

    pub fn can_undo(&self) -> bool {
        !self.done.is_empty()
    }
    pub fn can_redo(&self) -> bool {
        !self.undone.is_empty()
    }
    pub fn undo_label(&self) -> Option<&str> {
        self.done.last().map(|c| c.label.as_str())
    }
    pub fn redo_label(&self) -> Option<&str> {
        self.undone.last().map(|c| c.label.as_str())
    }
    pub fn clear(&mut self) {
        self.done.clear();
        self.undone.clear();
    }
}
