// SPDX-FileCopyrightText: 2026 Nick Volpison (aka Nelson Volpiano Neto) and contributors
// SPDX-License-Identifier: MIT

//! Tessonus GUI: egui window + live audio. Build with `cd gui && cargo run --release`.
//!
//! Pattern per frame: (1) snapshot the session under a short lock, (2) draw from the snapshot while
//! collecting `Action`s, (3) apply the actions under a short lock. The audio thread is never kept
//! waiting by drawing code.
//!
//! Mouse: click ruler = seek, shift+drag ruler = loop region, drag a clip = move (snaps, hold Shift
//! to bypass), click clip = select, Ctrl+wheel = zoom, wheel sideways = scroll.
//! Keys: Space play/pause, S split selected track at playhead, Delete removes selected clip,
//! Ctrl+Z / Ctrl+Shift+Z undo / redo. Drop WAV files on the window to add tracks.

// Hide the console window on Windows in release builds.
// In debug builds the console stays visible (useful for println! / panics).
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod audio_out;
mod decode;
mod loader;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use eframe::egui::{self, Align, Align2, Color32, FontId, Key, Layout, Pos2, Rect, Sense, Stroke, Vec2};
use tessonus_core::clips::Clip;
use tessonus_core::engine::Frame;
use tessonus_core::meter::TimeSignature;
use tessonus_core::peaks::Pyramid;
use tessonus_core::timeline::{format_time, TickKind, TimelineModel};
use tessonus_core::Session;

const HEADER_W: f32 = 220.0;
const ROW_H: f32 = 88.0;
const RULER_H: f32 = 26.0;
const PALETTE: [Color32; 6] = [
    Color32::from_rgb(86, 156, 214),
    Color32::from_rgb(214, 130, 86),
    Color32::from_rgb(120, 190, 120),
    Color32::from_rgb(190, 120, 200),
    Color32::from_rgb(210, 190, 90),
    Color32::from_rgb(90, 190, 190),
];

// ------------------------------------------------------------------ snapshot
struct TrackView {
    id: u64,
    name: String,
    source: Arc<Vec<Frame>>,
    clips: Vec<Clip>,
    gain: f32,
    pan: f32,
    muted: bool,
    solo: bool,
    meter: [f32; 2],
}

struct View {
    tracks: Vec<TrackView>,
    rate: u32,
    pos: usize,
    playing: bool,
    looping: bool,
    loop_region: Option<(usize, usize)>,
    metronome: bool,
    signature: TimeSignature,
    bpm: f32,
    master: f32,
    master_meter: [f32; 2],
    clipped: bool,
    undo: Option<String>,
    redo: Option<String>,
}

fn snapshot(s: &Session) -> View {
    let e = &s.engine;
    View {
        tracks: e
            .tracks()
            .iter()
            .map(|t| TrackView {
                id: t.id,
                name: t.name.clone(),
                source: t.source.clone(),
                clips: t.clips.clone(),
                gain: t.gain,
                pan: t.pan,
                muted: t.muted,
                solo: t.solo,
                meter: t.meter,
            })
            .collect(),
        rate: e.rate,
        pos: e.position(),
        playing: e.is_playing(),
        looping: e.loop_enabled(),
        loop_region: e.loop_region(),
        metronome: e.metronome(),
        signature: e.time_signature(),
        bpm: e.bpm(),
        master: e.master_gain(),
        master_meter: e.master_meter,
        clipped: e.master_clipped,
        undo: s.history.undo_label().map(str::to_string),
        redo: s.history.redo_label().map(str::to_string),
    }
}

// ------------------------------------------------------------------- actions
#[derive(Clone, Copy, PartialEq)]
enum Target {
    Volume(u64),
    Pan(u64),
    Tempo,
    Master,
}

enum Action {
    Play,
    Pause,
    Stop,
    Seek(usize),
    SetLoop(bool),
    SetMetronome(bool),
    SetTimeSignature(TimeSignature),
    LoopRegion(Option<(usize, usize)>),
    /// Slider/drag in progress: applied directly, committed to the undo history when the pointer is released.
    Live(Target, f32),
    Mute(u64, bool),
    Solo(u64, bool),
    Remove(u64),
    Split(u64),
    /// Move a clip (track, the clip as it was when grabbed, new start frame).
    MoveClip(u64, Clip, usize),
    DeleteClip(u64, u64),
    Undo,
    Redo,
    ClearClip,
    Load(PathBuf),
}

struct ClipDrag {
    track: u64,
    clip: Clip,
    grab: i64,
    new_start: usize,
}

/// A count of the audio thread's trouble shown "since Play": the baseline is taken when Play
/// succeeds, so everything after it counts, and the number stays after Stop so it can be read.
#[derive(Default)]
struct SincePlay {
    at_play: u64,
    since: u64,
}

impl SincePlay {
    /// `total` is the counter's value at the moment Play succeeded.
    fn start(&mut self, total: u64) {
        self.at_play = total;
        self.since = 0;
    }

    fn update(&mut self, total: u64) {
        self.since = total.saturating_sub(self.at_play);
    }
}

/// How many added names and how many different errors one status line shows in full.
const SHOWN_NAMES: usize = 4;
const SHOWN_ERRORS: usize = 2;

/// One status line for a batch of imports: what was added, then what could not be opened.
/// A failure must not be hidden by another file's success, but a long batch must not turn the line
/// into a wall of text: the first few names and errors are shown, and the rest are counted.
fn import_summary(added: &[String], errors: &[String]) -> String {
    let mut parts = Vec::new();
    if !added.is_empty() {
        let mut text = format!("Added {}", added[..added.len().min(SHOWN_NAMES)].join(", "));
        if added.len() > SHOWN_NAMES {
            text.push_str(&format!(" and {} more", added.len() - SHOWN_NAMES));
        }
        parts.push(text);
    }
    // The same message for the same file (dropped twice, say) is shown once with a count.
    let mut groups: Vec<(&String, usize)> = Vec::new();
    for e in errors {
        match groups.iter_mut().find(|(m, _)| *m == e) {
            Some((_, n)) => *n += 1,
            None => groups.push((e, 1)),
        }
    }
    for (message, n) in groups.iter().take(SHOWN_ERRORS) {
        parts.push(if *n > 1 { format!("{message} ({n} times)") } else { (*message).clone() });
    }
    let hidden: usize = groups.iter().skip(SHOWN_ERRORS).map(|(_, n)| n).sum();
    if hidden > 0 {
        parts.push(if hidden == 1 { "1 more file could not be opened".to_string() } else { format!("{hidden} more files could not be opened") });
    }
    parts.join(".  ")
}

struct App {
    session: Arc<Mutex<Session>>,
    _out: Option<audio_out::Output>,
    rate: u32,
    model: TimelineModel,
    peaks: HashMap<u64, Pyramid>,
    selected: Option<(u64, u64)>, // (track id, clip id)
    drag: Option<ClipDrag>,
    origin: Option<(Target, f32)>, // value before the current slider gesture
    loop_anchor: Option<f64>,
    loop_preview: Option<(f64, f64)>,
    last_pos: usize,
    was_playing: bool,
    skipped: SincePlay,
    slow: SincePlay,
    path_text: String,
    status: String,
    loader: loader::Loader,
    batch: loader::Batch,
}

/// Paths pasted from Explorer ("Copy as path") come wrapped in quotes.
fn clean_path(s: &str) -> String {
    s.trim().trim_matches('"').trim_matches('\'').trim().to_string()
}

fn color_for(i: usize) -> Color32 {
    PALETTE[i % PALETTE.len()]
}

fn level(v: f32) -> f32 {
    if v <= 0.0 { 0.0 } else { ((20.0 * v.log10() + 60.0) / 60.0).clamp(0.0, 1.0) }
}

fn draw_meter(painter: &egui::Painter, rect: Rect, m: [f32; 2]) {
    for (k, v) in m.iter().enumerate() {
        let x0 = rect.left() + k as f32 * 6.0;
        let bar = Rect::from_min_max(Pos2::new(x0, rect.top()), Pos2::new(x0 + 4.0, rect.bottom()));
        painter.rect_filled(bar, 1.0, Color32::from_gray(30));
        let h = level(*v) * rect.height();
        let col = if *v >= 1.0 { Color32::RED } else { Color32::from_rgb(90, 200, 110) };
        painter.rect_filled(Rect::from_min_max(Pos2::new(x0, rect.bottom() - h), Pos2::new(x0 + 4.0, rect.bottom())), 1.0, col);
    }
}

impl App {
    fn new(ctx: egui::Context, session: Arc<Mutex<Session>>, out: Option<audio_out::Output>, rate: u32, status: String) -> App {
        // The worker decodes at the audio device's rate and asks the window to redraw when a file is done.
        let loader = loader::Loader::new(move |p| decode::load(p, rate), move || ctx.request_repaint());
        App {
            session,
            _out: out,
            rate,
            model: TimelineModel::default(),
            peaks: HashMap::new(),
            selected: None,
            drag: None,
            origin: None,
            loop_anchor: None,
            loop_preview: None,
            last_pos: 0,
            was_playing: false,
            skipped: SincePlay::default(),
            slow: SincePlay::default(),
            path_text: String::new(),
            status,
            loader,
            batch: loader::Batch::default(),
        }
    }

    fn frames(&self, secs: f64) -> usize {
        (secs.max(0.0) * self.rate as f64).round() as usize
    }

    /// Adds the tracks of the files the worker has finished. One status line is written when the
    /// last file of the batch is in; until then the line says how many are still opening.
    fn collect_loaded(&mut self) {
        let finished = self.loader.poll();
        if finished.is_empty() {
            return;
        }
        {
            let mut s = self.session.lock().unwrap();
            for f in finished {
                match f.result {
                    Ok(frames) => {
                        s.add_track(&f.name, Arc::new(frames));
                        self.batch.added.push(f.name);
                    }
                    Err(e) => self.batch.errors.push(e),
                }
            }
        }
        self.status = if self.loader.pending() == 0 {
            let (added, errors) = self.batch.take();
            import_summary(&added, &errors)
        } else {
            loader::loading_text(self.loader.pending())
        };
    }

    // ---------------------------------------------------------------- apply
    fn apply(&mut self, actions: Vec<Action>) {
        let mut s = self.session.lock().unwrap();
        for a in actions {
            match a {
                Action::Play => {
                    s.engine.master_clipped = false;
                    match s.engine.play() {
                        Ok(()) => {
                            // Start counting skipped blocks from here, not from the first frame
                            // that shows playback, so none in between is missed.
                            if let Some(o) = &self._out {
                                self.skipped.start(o.skipped_blocks());
                                self.slow.start(o.slow_blocks());
                                o.reset_worst();
                            }
                        }
                        Err(e) => self.status = e,
                    }
                }
                Action::Pause => s.engine.pause(),
                Action::Stop => s.engine.stop(),
                Action::Seek(f) => s.engine.seek(f),
                Action::SetLoop(b) => s.engine.set_loop(b),
                Action::SetMetronome(b) => s.engine.set_metronome(b),
                Action::SetTimeSignature(sig) => s.set_time_signature(sig),
                Action::LoopRegion(r) => s.set_loop_region(r),
                Action::Live(target, v) => {
                    let old = match target {
                        Target::Volume(id) => s.engine.track(id).map(|t| t.gain),
                        Target::Pan(id) => s.engine.track(id).map(|t| t.pan),
                        Target::Tempo => Some(s.engine.bpm()),
                        Target::Master => Some(s.engine.master_gain()),
                    };
                    if self.origin.is_none() {
                        if let Some(o) = old {
                            self.origin = Some((target, o));
                        }
                    }
                    match target {
                        Target::Volume(id) => {
                            if let Some(t) = s.engine.track_mut(id) {
                                t.gain = v;
                            }
                        }
                        Target::Pan(id) => {
                            if let Some(t) = s.engine.track_mut(id) {
                                t.pan = v;
                            }
                        }
                        Target::Tempo => s.engine.set_bpm(v),
                        Target::Master => s.engine.set_master_gain(v),
                    }
                }
                Action::Mute(id, b) => {
                    if let Some(t) = s.engine.track_mut(id) {
                        t.muted = b;
                    }
                }
                Action::Solo(id, b) => {
                    if let Some(t) = s.engine.track_mut(id) {
                        t.solo = b;
                    }
                }
                Action::Remove(id) => {
                    s.remove_track(id);
                    self.peaks.remove(&id);
                    self.selected = None;
                }
                Action::Split(id) => {
                    if !s.split_at_playhead(id) {
                        self.status = "Nothing to split at the playhead".into();
                    }
                }
                Action::MoveClip(track, grabbed, start) => {
                    // Resolved here, under the lock, against the clips as they are now.
                    if !s.move_clip(track, grabbed, start) {
                        self.status = "The clip changed while you were moving it, so it was left where it was".into();
                    }
                }
                Action::DeleteClip(track, clip) => {
                    s.delete_clip(track, clip);
                }
                Action::Undo => {
                    s.undo();
                }
                Action::Redo => {
                    s.redo();
                }
                Action::ClearClip => s.engine.master_clipped = false,
                Action::Load(p) => {
                    // Decoding happens on the worker thread; `collect_loaded` adds the track.
                    if self.loader.submit(p) {
                        self.status = loader::loading_text(self.loader.pending());
                    } else {
                        self.status = "Cannot open files right now: restart Tessonus and try again".into();
                    }
                }
            }
        }
    }

    /// When the pointer is released after a slider gesture, turn "many live changes" into one undo step.
    fn commit_gesture(&mut self, ctx: &egui::Context) {
        let Some((target, old)) = self.origin else { return };
        if ctx.input(|i| i.pointer.any_down()) {
            return;
        }
        self.origin = None;
        let mut s = self.session.lock().unwrap();
        let new = match target {
            Target::Volume(id) => s.engine.track(id).map(|t| t.gain),
            Target::Pan(id) => s.engine.track(id).map(|t| t.pan),
            Target::Tempo => Some(s.engine.bpm()),
            Target::Master => Some(s.engine.master_gain()),
        };
        let Some(new) = new else { return };
        if (new - old).abs() < 1e-6 {
            return;
        }
        match target {
            Target::Volume(id) => {
                s.engine.track_mut(id).map(|t| t.gain = old);
                s.set_volume(id, new);
            }
            Target::Pan(id) => {
                s.engine.track_mut(id).map(|t| t.pan = old);
                s.set_pan(id, new);
            }
            Target::Tempo => {
                s.engine.set_bpm(old);
                s.set_tempo(new);
            }
            Target::Master => {
                s.engine.set_master_gain(old);
                s.set_master_gain(new);
            }
        }
    }

    // ------------------------------------------------------------------ UI
    fn transport(&mut self, ui: &mut egui::Ui, v: &View, actions: &mut Vec<Action>) {
        ui.horizontal(|ui| {
            let label = if v.playing { "Pause" } else { "Play" };
            if ui.button(label).clicked() {
                actions.push(if v.playing { Action::Pause } else { Action::Play });
            }
            if ui.button("Stop").clicked() {
                actions.push(Action::Stop);
            }
            let mut looping = v.looping;
            if ui.toggle_value(&mut looping, "Loop").changed() {
                actions.push(Action::SetLoop(looping));
            }
            let mut metro = v.metronome;
            if ui.toggle_value(&mut metro, "Metronome").changed() {
                actions.push(Action::SetMetronome(metro));
            }
            for (numerator, denominator) in [(4_u8, 4_u8), (3, 4), (6, 8)] {
                if let Some(sig) = TimeSignature::new(numerator, denominator) {
                    if ui.selectable_label(v.signature == sig, sig.to_string()).clicked() && v.signature != sig {
                        actions.push(Action::SetTimeSignature(sig));
                    }
                }
            }
            ui.separator();
            let mut bpm = v.bpm;
            if ui.add(egui::DragValue::new(&mut bpm).range(30.0..=300.0).suffix(" bpm")).changed() {
                actions.push(Action::Live(Target::Tempo, bpm));
            }
            let mut master = v.master;
            if ui.add(egui::Slider::new(&mut master, 0.0..=1.5).text("master").show_value(false)).changed() {
                actions.push(Action::Live(Target::Master, master));
            }
            let (r, painter) = ui.allocate_painter(Vec2::new(14.0, 20.0), Sense::hover());
            draw_meter(&painter, r.rect, v.master_meter);
            if v.clipped {
                if ui.add(egui::Button::new(egui::RichText::new("CLIP").color(Color32::RED))).on_hover_text("Master went over 0 dBFS. Click to reset; lower the track volumes.").clicked() {
                    actions.push(Action::ClearClip);
                }
            }
            ui.separator();
            let undo_text = v.undo.as_ref().map(|l| format!("Undo {l}")).unwrap_or_else(|| "Undo".into());
            if ui.add_enabled(v.undo.is_some(), egui::Button::new(undo_text)).clicked() {
                actions.push(Action::Undo);
            }
            let redo_text = v.redo.as_ref().map(|l| format!("Redo {l}")).unwrap_or_else(|| "Redo".into());
            if ui.add_enabled(v.redo.is_some(), egui::Button::new(redo_text)).clicked() {
                actions.push(Action::Redo);
            }
            ui.separator();
            let target = self.selected.map(|(t, _)| t).or(v.tracks.first().map(|t| t.id));
            if ui.add_enabled(target.is_some(), egui::Button::new("Split at playhead")).clicked() {
                if let Some(t) = target {
                    actions.push(Action::Split(t));
                }
            }
            ui.separator();
            let secs = v.pos as f64 / v.rate as f64;
            let (bar, beat) = v.signature.bar_beat(secs, v.bpm as f64);
            ui.monospace(format!("{}  {}.{}", format_time(secs), bar, beat));
        });
        ui.horizontal(|ui| {
            ui.label("Audio file:");
            ui.add(egui::TextEdit::singleline(&mut self.path_text).desired_width(320.0).hint_text("or paste a path / drop audio files on the window"));
            if ui.button("Open audio...").clicked() {
                if let Some(files) = rfd::FileDialog::new()
                    .add_filter("Audio", &["wav", "mp3", "flac", "ogg", "oga", "opus", "m4a", "aac", "mp4", "mka", "mkv", "wma", "aif", "aiff", "caf", "webm"])
                    .add_filter("All files", &["*"])
                    .pick_files() {
                    actions.extend(files.into_iter().map(Action::Load));
                }
            }
            let typed = clean_path(&self.path_text);
            if ui.add_enabled(!typed.is_empty(), egui::Button::new("Add typed path")).clicked() {
                actions.push(Action::Load(PathBuf::from(typed)));
            }
        });
        if self.skipped.since > 0 {
            let text = format!("Audio blocks skipped since Play: {} (the window was busy at that moment)", self.skipped.since);
            ui.colored_label(Color32::from_rgb(240, 170, 80), text);
        }
        if self.slow.since > 0 {
            let worst = self._out.as_ref().map_or(0, |o| o.worst_percent());
            let text = format!(
                "Slow audio blocks since Play: {} (making the sound took longer than the sound lasts; the slowest used {worst}% of its time)",
                self.slow.since
            );
            ui.colored_label(Color32::from_rgb(240, 170, 80), text);
        }
        if !self.status.is_empty() {
            let bad = self.status.contains("rror") || self.status.contains(':') || self.status.contains("No ");
            ui.colored_label(if bad { Color32::from_rgb(255, 120, 100) } else { Color32::from_gray(190) }, &self.status);
        }
    }

    fn ruler(&mut self, ui: &mut egui::Ui, v: &View, lane_left: f32, width: f32, actions: &mut Vec<Action>) -> Rect {
        // Explicit rect: every lane and the ruler share ONE x origin, whatever width the headers take.
        let rect = Rect::from_min_size(Pos2::new(lane_left, ui.cursor().top()), Vec2::new(width, RULER_H));
        let resp = ui.allocate_rect(rect, Sense::click_and_drag());
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 0.0, Color32::from_gray(38));
        let t0 = self.model.x_to_time(0.0);
        let t1 = self.model.x_to_time(width as f64);
        for tick in self.model.grid_ticks(t0, t1) {
            let x = rect.left() + self.model.time_to_x(tick.time) as f32;
            let (h, col) = match tick.kind {
                TickKind::Bar => (RULER_H, Color32::from_gray(200)),
                TickKind::Beat => (RULER_H * 0.45, Color32::from_gray(120)),
                TickKind::Sub => (RULER_H * 0.25, Color32::from_gray(80)),
            };
            painter.line_segment([Pos2::new(x, rect.bottom() - h), Pos2::new(x, rect.bottom())], Stroke::new(1.0_f32, col));
            if tick.kind == TickKind::Bar {
                painter.text(Pos2::new(x + 3.0, rect.top() + 2.0), Align2::LEFT_TOP, tick.bar.to_string(), FontId::monospace(11.0), Color32::from_gray(220));
            }
        }
        let rate = v.rate as f64;
        let time_at = |p: Pos2| self.model.x_to_time((p.x - rect.left()) as f64).max(0.0);
        let shift = ui.input(|i| i.modifiers.shift);
        if resp.drag_started() && shift {
            if let Some(p) = resp.interact_pointer_pos() {
                self.loop_anchor = Some(self.model.snap_time(time_at(p), None));
            }
        }
        if resp.dragged() {
            if let Some(p) = resp.interact_pointer_pos() {
                match self.loop_anchor {
                    Some(a) => {
                        let b = self.model.snap_time(time_at(p), None);
                        self.loop_preview = Some((a.min(b), a.max(b)));
                    }
                    None => actions.push(Action::Seek((time_at(p) * rate) as usize)),
                }
            }
        } else if resp.clicked() {
            if let Some(p) = resp.interact_pointer_pos() {
                actions.push(Action::Seek((time_at(p) * rate) as usize));
            }
        }
        if resp.drag_stopped() {
            if let (Some(_), Some((a, b))) = (self.loop_anchor.take(), self.loop_preview.take()) {
                if b - a > 0.05 {
                    actions.push(Action::LoopRegion(Some((self.frames(a), self.frames(b)))));
                    actions.push(Action::SetLoop(true));
                }
            }
        }
        rect
    }

    fn header(&mut self, ui: &mut egui::Ui, idx: usize, tv: &TrackView, actions: &mut Vec<Action>) {
        let inner = ui.allocate_ui_with_layout(Vec2::new(HEADER_W, ROW_H), Layout::top_down(Align::Min), |ui| {
            ui.spacing_mut().slider_width = 100.0;
            ui.horizontal(|ui| {
                let short: String = if tv.name.chars().count() > 16 {
                    tv.name.chars().take(15).chain(std::iter::once('…')).collect()
                } else {
                    tv.name.clone()
                };
                ui.colored_label(color_for(idx), egui::RichText::new(short).strong()).on_hover_text(&tv.name);
                if ui.selectable_label(tv.muted, "M").clicked() {
                    actions.push(Action::Mute(tv.id, !tv.muted));
                }
                if ui.selectable_label(tv.solo, "S").clicked() {
                    actions.push(Action::Solo(tv.id, !tv.solo));
                }
                if ui.small_button("x").clicked() {
                    actions.push(Action::Remove(tv.id));
                }
            });
            let mut g = tv.gain;
            if ui.add(egui::Slider::new(&mut g, 0.0..=1.5).text("vol")).changed() {
                actions.push(Action::Live(Target::Volume(tv.id), g));
            }
            let mut p = tv.pan;
            if ui.add(egui::Slider::new(&mut p, -1.0..=1.0).text("pan")).changed() {
                actions.push(Action::Live(Target::Pan(tv.id), p));
            }
        });
        let r = inner.response.rect;
        let right = r.left() + HEADER_W;
        let meter = Rect::from_min_max(Pos2::new(right - 14.0, r.top() + 2.0), Pos2::new(right - 2.0, r.bottom() - 2.0));
        draw_meter(ui.painter(), meter, tv.meter);
    }

    #[allow(clippy::too_many_arguments)]
    fn lane(&mut self, ui: &mut egui::Ui, idx: usize, tv: &TrackView, v: &View, lane_left: f32, width: f32, actions: &mut Vec<Action>) -> Rect {
        let rect = Rect::from_min_size(Pos2::new(lane_left, ui.cursor().top()), Vec2::new(width, ROW_H));
        let resp = ui.allocate_rect(rect, Sense::click_and_drag());
        let painter = ui.painter_at(rect);
        let rate = v.rate as f64;
        let painter = painter.with_clip_rect(rect);
        painter.rect_filled(rect, 0.0, Color32::from_gray(26));

        let model = &self.model;
        let to_x = |t: f64| rect.left() + model.time_to_x(t) as f32;
        for tick in model.grid_ticks(model.x_to_time(0.0), model.x_to_time(width as f64)) {
            let col = match tick.kind {
                TickKind::Bar => Color32::from_gray(70),
                TickKind::Beat => Color32::from_gray(44),
                TickKind::Sub => Color32::from_gray(34),
            };
            let x = to_x(tick.time);
            painter.line_segment([Pos2::new(x, rect.top()), Pos2::new(x, rect.bottom())], Stroke::new(1.0_f32, col));
        }
        let region = self.loop_preview.map(|(a, b)| (a, b)).or(v.loop_region.map(|(a, b)| (a as f64 / rate, b as f64 / rate)));
        if let Some((a, b)) = region {
            let shade = Rect::from_min_max(Pos2::new(to_x(a), rect.top()), Pos2::new(to_x(b), rect.bottom()));
            painter.rect_filled(shade, 0.0, Color32::from_rgba_unmultiplied(255, 220, 80, if v.looping { 28 } else { 14 }));
        }

        let pyr = self.peaks.entry(tv.id).or_insert_with(|| Pyramid::build(tv.source.clone()));
        let color = color_for(idx);
        let fill = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), if tv.muted { 40 } else { 90 });
        let mid = rect.center().y;
        let half = rect.height() * 0.5 - 6.0;
        for c in &tv.clips {
            let mut c = *c;
            let dragging = matches!(&self.drag, Some(d) if d.clip.id == c.id);
            if let Some(d) = self.drag.as_ref().filter(|d| d.clip.id == c.id) {
                c = c.moved(d.new_start);
            }
            let x0d = model.time_to_x(c.start as f64 / rate);
            let x1d = model.time_to_x(c.end() as f64 / rate);
            let (vis0, vis1) = (x0d.max(0.0), x1d.min(width as f64));
            if vis1 <= vis0 {
                continue;
            }
            let body = Rect::from_min_max(Pos2::new(rect.left() + vis0 as f32, rect.top() + 3.0), Pos2::new(rect.left() + vis1 as f32, rect.bottom() - 3.0));
            painter.rect_filled(body, 3.0, fill);
            let n = (vis1 - vis0).ceil() as usize;
            let fpp = rate / model.pps;
            let (mins, maxs) = pyr.query(c.offset as f64 + (vis0 - x0d) * fpp, fpp, n);
            for k in 0..n.min(mins.len()).min(maxs.len()) {
                let x = body.left() + k as f32 + 0.5;
                painter.line_segment([Pos2::new(x, mid - maxs[k] * half), Pos2::new(x, mid - mins[k] * half)], Stroke::new(1.0_f32, color));
            }
            let px = |frames: usize| (frames as f64 / rate * model.pps) as f32;
            let left = rect.left() + x0d as f32;
            let right = rect.left() + x1d as f32;
            let fade = Stroke::new(1.5_f32, Color32::WHITE);
            // A piece made by splitting inside a fade shows only the part of the ramp it holds.
            let (top, bottom) = (rect.top() + 3.0, rect.bottom() - 3.0);
            let height_at = |fraction: f32| bottom - fraction * (bottom - top);
            if c.fade_in_len() > 0 {
                let start = c.fade_in_skip as f32 / c.fade_in as f32;
                let end = ((c.fade_in_skip + c.fade_in_len()) as f32 / c.fade_in as f32).min(1.0);
                painter.line_segment([Pos2::new(left, height_at(start)), Pos2::new(left + px(c.fade_in_len()), height_at(end))], fade);
            }
            if c.fade_out_len() > 0 {
                let start = ((c.fade_out_skip + c.fade_out_len()) as f32 / c.fade_out as f32).min(1.0);
                let end = c.fade_out_skip as f32 / c.fade_out as f32;
                painter.line_segment([Pos2::new(right - px(c.fade_out_len()), height_at(start)), Pos2::new(right, height_at(end))], fade);
            }
            let selected = self.selected == Some((tv.id, c.id));
            let stroke = if selected || dragging { Stroke::new(2.0_f32, Color32::WHITE) } else { Stroke::new(1.0_f32, color) };
            painter.rect_stroke(body, 3.0, stroke);
        }

        // -------- interaction
        let time_at = |p: Pos2| model.x_to_time((p.x - rect.left()) as f64).max(0.0);
        let frame_at = |p: Pos2| (time_at(p) * rate) as usize;
        let find_clip = |f: usize| tv.clips.iter().rev().find(|c| f >= c.start && f < c.end()).copied();
        if resp.drag_started() {
            if let Some(p) = resp.interact_pointer_pos() {
                let f = frame_at(p);
                if let Some(c) = find_clip(f) {
                    self.selected = Some((tv.id, c.id));
                    self.drag = Some(ClipDrag { track: tv.id, clip: c, grab: f as i64 - c.start as i64, new_start: c.start });
                }
            }
        }
        if resp.dragged() {
            if let (Some(d), Some(p)) = (self.drag.as_mut(), resp.interact_pointer_pos()) {
                if d.track == tv.id {
                    let shift = ui.input(|i| i.modifiers.shift);
                    let t = (frame_at(p) as i64 - d.grab).max(0) as f64 / rate;
                    let snapped = model.snap_time(t, if shift { Some(false) } else { None });
                    d.new_start = (snapped * rate).round() as usize;
                }
            }
        }
        if resp.drag_stopped() {
            if let Some(d) = self.drag.take().filter(|d| d.track == tv.id) {
                if d.new_start != d.clip.start {
                    actions.push(Action::MoveClip(tv.id, d.clip, d.new_start));
                }
            }
        }
        if resp.clicked() {
            if let Some(p) = resp.interact_pointer_pos() {
                let f = frame_at(p);
                match find_clip(f) {
                    Some(c) => self.selected = Some((tv.id, c.id)),
                    None => {
                        self.selected = None;
                        actions.push(Action::Seek(f));
                    }
                }
            }
        }
        rect
    }

    fn timeline(&mut self, ui: &mut egui::Ui, v: &View, actions: &mut Vec<Action>) {
        let width = (ui.available_width() - HEADER_W - 16.0).max(100.0);
        self.model.width = width as f64;
        self.model.bpm = v.bpm as f64;
        self.model.signature = v.signature;
        // Keep the playhead visible while playing, and after Stop / seek (it used to stay off-screen).
        let secs = v.pos as f64 / v.rate as f64;
        let x = self.model.time_to_x(secs);
        let moved = v.pos != self.last_pos;
        self.last_pos = v.pos;
        if (v.playing || moved) && (x > width as f64 - 8.0 || x < 0.0) {
            self.model.set_scroll((secs - 20.0 / self.model.pps).max(0.0));
        }
        let mut body = Rect::NOTHING;
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui.spacing_mut().item_spacing = Vec2::new(4.0, 2.0);
            let lane_left = ui.available_rect_before_wrap().left() + HEADER_W + 4.0;
            ui.horizontal(|ui| {
                ui.allocate_space(Vec2::new(HEADER_W, RULER_H));
                body = self.ruler(ui, v, lane_left, width, actions);
            });
            for (i, tv) in v.tracks.iter().enumerate() {
                ui.horizontal(|ui| {
                    self.header(ui, i, tv, actions);
                    let r = self.lane(ui, i, tv, v, lane_left, width, actions);
                    body = body.union(r);
                });
            }
            if v.tracks.is_empty() {
                ui.add_space(30.0);
                ui.label("Drop audio files here, or use Open audio... above.");
            }
            // playhead
            let x = body.left() + self.model.time_to_x(v.pos as f64 / v.rate as f64) as f32;
            if x >= body.left() && x <= body.right() {
                ui.painter().with_clip_rect(body).line_segment([Pos2::new(x, body.top()), Pos2::new(x, body.bottom())], Stroke::new(1.5_f32, Color32::from_rgb(255, 90, 90)));
            }
        });
        // zoom / scroll
        if let Some(p) = ui.input(|i| i.pointer.hover_pos()) {
            if body.contains(p) {
                let (zoom, scroll) = ui.input(|i| (i.zoom_delta(), i.smooth_scroll_delta));
                if zoom != 1.0 {
                    let pps = self.model.pps * zoom as f64;
                    self.model.set_zoom(pps, (p.x - body.left()) as f64);
                }
                if scroll.x != 0.0 {
                    let s = self.model.scroll - scroll.x as f64 / self.model.pps;
                    self.model.set_scroll(s);
                }
            }
        }
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let view = {
            let s = self.session.lock().unwrap();
            snapshot(&s)
        };
        // A waveform cache holds on to its track's audio. Keep only the tracks that exist now, so
        // the audio of a track that was undone away (or whose removal can no longer be undone) can
        // be freed. If such a track comes back, its waveform is rebuilt the first time it is drawn.
        self.peaks.retain(|id, _| view.tracks.iter().any(|t| t.id == *id));
        // Blocks the audio thread had to skip because this window held the session, counted from
        // the moment Play succeeded (the baseline is set there, see `apply`). It is updated while
        // playing and once more in the frame where playback has just stopped, so the last stretch
        // is not lost; it is then kept, so it can be read after Stop.
        if view.playing || self.was_playing {
            if let Some(o) = &self._out {
                self.skipped.update(o.skipped_blocks());
                self.slow.update(o.slow_blocks());
            }
        }
        self.was_playing = view.playing;
        let mut actions: Vec<Action> = Vec::new();

        for p in ctx.input(|i| i.raw.dropped_files.iter().filter_map(|d| d.path.clone()).collect::<Vec<_>>()) {
            actions.push(Action::Load(p));
        }
        if !ctx.wants_keyboard_input() {
            let selected = self.selected;
            ctx.input(|i| {
                if i.key_pressed(Key::Space) {
                    actions.push(if view.playing { Action::Pause } else { Action::Play });
                }
                if i.modifiers.command && i.key_pressed(Key::Z) {
                    actions.push(if i.modifiers.shift { Action::Redo } else { Action::Undo });
                }
                if let Some((track, clip)) = selected {
                    if i.key_pressed(Key::S) {
                        actions.push(Action::Split(track));
                    }
                    if i.key_pressed(Key::Delete) || i.key_pressed(Key::Backspace) {
                        actions.push(Action::DeleteClip(track, clip));
                    }
                }
            });
        }

        egui::TopBottomPanel::top("transport").show(ctx, |ui| self.transport(ui, &view, &mut actions));
        egui::CentralPanel::default().show(ctx, |ui| self.timeline(ui, &view, &mut actions));

        self.apply(actions);
        self.collect_loaded();
        self.commit_gesture(ctx);
        if view.playing || self.origin.is_some() {
            ctx.request_repaint();
        }
    }
}

/// The name shown in the window title and in message boxes.
const APP_NAME: &str = "Tessonus";

/// What to tell the user when the window could not be opened. `details` is the error as the
/// window library words it. The release program has no console, so this text is the only place the
/// user can learn why nothing appeared.
fn start_failure_text(details: &str) -> String {
    let details = details.trim();
    let lower = details.to_lowercase();
    let graphics = lower.contains("opengl") || lower.contains("glutin") || lower.contains("graphics") || lower.contains("display");
    let advice = if graphics {
        "The graphics driver is probably not working or is out of date (this can happen after the driver crashed). Restart the computer or update the graphics driver, then start the program again."
    } else {
        "Close other programs and start it again. If it keeps happening, report it with the details below."
    };
    format!("{APP_NAME} could not open its window.\n\n{advice}\n\nDetails: {details}")
}

fn main() {
    if let Err(e) = run() {
        let text = start_failure_text(&e.to_string());
        eprintln!("{text}");
        // A message box, because a release build has no console to print to.
        let _ = rfd::MessageDialog::new().set_level(rfd::MessageLevel::Error).set_title(APP_NAME).set_description(text).show();
        std::process::exit(1);
    }
}

fn run() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([1180.0, 640.0]).with_title(APP_NAME),
        ..Default::default()
    };
    eframe::run_native(
        APP_NAME,
        options,
        Box::new(|cc| {
            let device = audio_out::default_device();
            let rate = device.as_ref().map(|d| d.rate).unwrap_or(48_000);
            let session = Arc::new(Mutex::new(Session::new(rate)));
            let (out, status) = match device {
                Ok(d) => match audio_out::start(d, session.clone()) {
                    Ok(o) => (Some(o), format!("Audio ready ({rate} Hz)")),
                    Err(e) => (None, format!("Audio error: {e}")),
                },
                Err(e) => (None, format!("No audio: {e}")),
            };
            Ok(Box::new(App::new(cc.egui_ctx.clone(), session, out, rate, status)))
        }),
    )
}
#[cfg(test)]
mod tests {
    use super::{import_summary, start_failure_text, SincePlay};

    #[test]
    fn since_play_counts_from_the_baseline_and_keeps_the_last_value() {
        let mut c = SincePlay::default();
        c.start(7); // 7 happened before Play
        c.update(7);
        assert_eq!(c.since, 0);
        c.update(9);
        assert_eq!(c.since, 2);
        c.start(9); // the next Play starts again from zero
        assert_eq!(c.since, 0);
        c.update(12);
        assert_eq!(c.since, 3);
    }

    #[test]
    fn a_graphics_failure_says_what_to_do() {
        let t = start_failure_text("egui_glow requires opengl 2.0+. ");
        assert!(t.contains("graphics driver"));
        assert!(t.contains("Restart the computer"));
        assert!(t.contains("Details: egui_glow requires opengl 2.0+."));
    }

    #[test]
    fn another_failure_still_says_what_to_do_and_keeps_the_details() {
        let t = start_failure_text("something else broke");
        assert!(!t.contains("graphics driver"));
        assert!(t.contains("start it again"));
        assert!(t.ends_with("Details: something else broke"));
    }

    #[test]
    fn one_line_keeps_both_the_successes_and_the_failures() {
        let added = vec!["a".to_string(), "b".to_string()];
        let errors = vec!["Cannot open c.ogg: no decoder".to_string()];
        assert_eq!(import_summary(&added, &[]), "Added a, b");
        assert_eq!(import_summary(&[], &errors), "Cannot open c.ogg: no decoder");
        assert_eq!(import_summary(&added, &errors), "Added a, b.  Cannot open c.ogg: no decoder");
    }

    fn names(n: usize) -> Vec<String> {
        (1..=n).map(|i| format!("t{i}")).collect()
    }

    #[test]
    fn a_long_list_of_names_is_cut_and_counted() {
        assert_eq!(import_summary(&names(4), &[]), "Added t1, t2, t3, t4");
        assert_eq!(import_summary(&names(7), &[]), "Added t1, t2, t3, t4 and 3 more");
    }

    #[test]
    fn the_same_error_is_shown_once_with_a_count() {
        let e = "Cannot open x.mp3: no decoder".to_string();
        assert_eq!(import_summary(&[], &[e.clone(), e.clone(), e.clone()]), "Cannot open x.mp3: no decoder (3 times)");
    }

    #[test]
    fn extra_errors_are_counted_not_listed_and_none_is_lost() {
        let errors: Vec<String> = (1..=5).map(|i| format!("Cannot open f{i}.mp3")).collect();
        assert_eq!(import_summary(&[], &errors), "Cannot open f1.mp3.  Cannot open f2.mp3.  3 more files could not be opened");
        let mut six = errors.clone();
        six.truncate(3);
        assert_eq!(import_summary(&names(1), &six), "Added t1.  Cannot open f1.mp3.  Cannot open f2.mp3.  1 more file could not be opened");
    }
}
