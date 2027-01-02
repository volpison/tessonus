// SPDX-FileCopyrightText: 2026 Nick Volpison (aka Nelson Volpiano Neto) and contributors
// SPDX-License-Identifier: MIT

//! Tessonus CLI: a headless front-end to the engine.
//!
//!   tessonus demo -o demo.wav
//!   tessonus mix -o out.wav [--bpm N] [--master-db DB] [--ascii] SPEC...
//!       SPEC = file.wav[:gain=0.8][:pan=-0.5][:start=1.5][:trim=0.2-3.0][:fadein=0.1][:fadeout=0.5][:mute][:solo]
//!       (start/trim/fade values are in seconds)
//!   tessonus info file.wav
//!   tessonus wave file.wav [--width N]

use std::process::exit;
use std::sync::Arc;

use tessonus_core::clips::Clip;
use tessonus_core::engine::{Engine, Frame};
use tessonus_core::peaks::Pyramid;
use tessonus_core::timeline::{format_time, TimelineModel};
use tessonus_core::{wav, Session};

const RATE: u32 = 48_000;

fn die(msg: impl std::fmt::Display) -> ! {
    eprintln!("tessonus: {msg}");
    exit(1)
}

/// Longest time accepted in a command-line option (4 hours: a WAV file cannot hold much more).
const MAX_SECONDS: f64 = 4.0 * 3600.0;

/// Seconds to frames. Negative times count as 0; anything that is not a sensible time is an error.
fn secs(rate: u32, s: f64) -> usize {
    if !s.is_finite() || s > MAX_SECONDS {
        die(format!("{s:e} seconds is not a usable time (use a number from 0 to {MAX_SECONDS})"));
    }
    (s.max(0.0) * rate as f64).round() as usize
}

fn db_to_gain(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

fn load(path: &str, rate: u32) -> Arc<Vec<Frame>> {
    Arc::new(tessonus_core::ffmpeg::load_any(path, rate).unwrap_or_else(|e| die(e)))
}

fn peak_db(frames: &[Frame]) -> f32 {
    let p = frames.iter().flat_map(|f| f.iter()).fold(0f32, |m, s| m.max(s.abs()));
    if p <= 0.0 { f32::NEG_INFINITY } else { 20.0 * p.log10() }
}

// ------------------------------------------------------------------ mix
/// Splits "file.wav:gain=0.8" into the path and the options. A Windows drive letter stays in
/// the path: a single letter followed by a piece that starts with a slash (C:\\dir\\take=1.wav).
fn split_spec(spec: &str) -> (String, Vec<&str>) {
    let mut parts = spec.split(':');
    let mut path = parts.next().unwrap_or("").to_string();
    let mut rest: Vec<&str> = parts.collect();
    let is_drive = path.len() == 1 && path.chars().all(|c| c.is_ascii_alphabetic());
    if is_drive && rest.first().is_some_and(|r| r.starts_with(['\\', '/'])) {
        path = format!("{path}:{}", rest.remove(0));
    }
    (path, rest)
}

fn apply_spec(s: &mut Session, spec: &str) -> u64 {
    let (path, rest) = split_spec(spec);
    let src = load(&path, s.engine.rate);
    let name = std::path::Path::new(&path).file_stem().and_then(|n| n.to_str()).unwrap_or("track").to_string();
    let len = src.len();
    let id = s.add_track(&name, src);
    let rate = s.engine.rate;
    let (mut start, mut trim, mut fin, mut fout) = (0.0, None, 0.0, 0.0);
    for kv in rest {
        let (k, v) = kv.split_once('=').unwrap_or((kv, ""));
        let num = |v: &str| v.parse::<f64>().unwrap_or_else(|_| die(format!("bad number '{v}' in '{spec}'")));
        match k {
            "gain" => s.set_volume(id, num(v) as f32),
            "pan" => s.set_pan(id, (num(v) as f32).clamp(-1.0, 1.0)),
            "start" => start = num(v),
            "trim" => {
                let (a, b) = v.split_once('-').unwrap_or_else(|| die(format!("trim wants A-B seconds in '{spec}'")));
                trim = Some((num(a), num(b)));
            }
            "fadein" => fin = num(v),
            "fadeout" => fout = num(v),
            "mute" => s.engine.track_mut(id).unwrap().muted = true,
            "solo" => s.engine.track_mut(id).unwrap().solo = true,
            _ => die(format!("unknown option '{k}' in '{spec}'")),
        }
    }
    let mut clip = Clip::full(len, secs(rate, start));
    if let Some((a, b)) = trim {
        let (a, b) = (secs(rate, a).min(len), secs(rate, b).min(len));
        clip = clip.trim_end(clip.start + b, len).trim_start(clip.start + a);
    }
    clip = clip.with_fade_in(secs(rate, fin)).with_fade_out(secs(rate, fout));
    s.edit_clips(id, "Arrange clip", vec![clip]);
    id
}

fn cmd_mix(args: &[String]) {
    let (mut out, mut bpm, mut master_db, mut ascii, mut specs) = (None, 120.0f32, 0.0f32, false, vec![]);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut val = |name: &str| it.next().cloned().unwrap_or_else(|| die(format!("{name} needs a value")));
        match a.as_str() {
            "-o" | "--out" => out = Some(val("-o")),
            "--bpm" => bpm = val("--bpm").parse().unwrap_or_else(|_| die("bad --bpm")),
            "--master-db" => master_db = val("--master-db").parse().unwrap_or_else(|_| die("bad --master-db")),
            "--ascii" => ascii = true,
            s => specs.push(s.to_string()),
        }
    }
    if specs.is_empty() {
        die("mix needs at least one audio file");
    }
    if let Some(o) = &out {
        // Never overwrite a source file: compare real paths, so "./a.wav" and "a.wav" match.
        let real = |p: &str| std::fs::canonicalize(p).unwrap_or_else(|_| p.into());
        let target = real(o);
        if specs.iter().any(|sp| real(&split_spec(sp).0) == target) {
            die(format!("{o} is also an input; choose a different output file so the source is not overwritten"));
        }
    }
    let mut s = Session::new(RATE);
    s.set_tempo(bpm);
    s.engine.set_master_gain(db_to_gain(master_db));
    for spec in &specs {
        apply_spec(&mut s, spec);
    }
    if ascii {
        print!("{}", arrangement(&s.engine, 64));
    }
    if let Err(e) = wav::check_wav24_length(s.engine.total_frames(), RATE) {
        die(e); // say so before building hours of audio in memory
    }
    let mixed = s.engine.bounce();
    println!("{} tracks, {} long, peak {:.1} dBFS", s.engine.tracks().len(), format_time(mixed.len() as f64 / RATE as f64), peak_db(&mixed));
    if let Some(out) = out {
        wav::write_wav24(&out, RATE, &mixed).unwrap_or_else(|e| die(e));
        println!("wrote {out}");
    }
}

/// Text view of the arrangement: one row per track, '#' where a clip sounds, with a bar ruler.
fn arrangement(e: &Engine, cols: usize) -> String {
    let total = e.total_frames().max(1);
    let m = TimelineModel { bpm: e.bpm() as f64, ..Default::default() };
    let per_col = total as f64 / cols as f64;
    let mut out = String::new();
    let mut ruler = vec![b' '; cols];
    let bar_frames = e.frames_per_bar();
    let mut b = 0.0;
    while b < total as f64 {
        let c = (b / per_col) as usize;
        if c < cols {
            ruler[c] = b'|';
        }
        b += bar_frames;
    }
    out += &format!("{:<14}{}\n", format!("{} bpm", m.bpm), String::from_utf8_lossy(&ruler));
    for t in e.tracks() {
        let mut row = vec![b'.'; cols];
        for c in &t.clips {
            let a = (c.start as f64 / per_col) as usize;
            let z = (((c.end() as f64 / per_col).ceil()) as usize).min(cols);
            for x in row.iter_mut().take(z).skip(a) {
                *x = b'#';
            }
        }
        let tag = format!("{}{}", t.name.chars().take(11).collect::<String>(), if t.muted { " (m)" } else if t.solo { " (s)" } else { "" });
        out += &format!("{:<14}{}\n", tag, String::from_utf8_lossy(&row));
    }
    out
}

// ----------------------------------------------------------------- demo
fn tone(rate: u32, secs_: f64, hz: f64, harmonics: u32) -> Vec<Frame> {
    let n = (secs_ * rate as f64) as usize;
    (0..n)
        .map(|i| {
            let t = i as f64 / rate as f64;
            let env = (1.0 - t / secs_).max(0.0).powf(0.5);
            let v = (1..=harmonics).map(|h| (std::f64::consts::TAU * hz * h as f64 * t).sin() / h as f64).sum::<f64>();
            let s = (v * env * 0.35) as f32;
            [s, s]
        })
        .collect()
}

fn cmd_demo(args: &[String]) {
    let out = match args {
        [flag, path] if flag == "-o" => path.clone(),
        [] => "demo.wav".into(),
        _ => die("usage: tessonus demo [-o file.wav]"),
    };
    let mut s = Session::new(RATE);
    s.set_tempo(100.0);
    let bass = s.add_track("bass", Arc::new(tone(RATE, 4.0, 55.0, 4)));
    let lead = s.add_track("lead", Arc::new(tone(RATE, 4.0, 440.0, 2)));
    let pad = s.add_track("pad", Arc::new(tone(RATE, 6.0, 220.0, 6)));
    s.set_pan(lead, 0.6);
    s.set_pan(pad, -0.6);
    s.set_volume(pad, 0.6);
    s.engine.seek(secs(RATE, 1.5));
    assert!(s.split_at_playhead(bass));
    let clips = s.engine.track(bass).unwrap().clips.clone();
    s.edit_clips(bass, "Move second half", vec![clips[0].with_fade_out(2400), clips[1].moved(secs(RATE, 3.0)).with_fade_in(2400)]);
    let c = Clip::full(4 * RATE as usize, secs(RATE, 1.0));
    s.edit_clips(lead, "Place lead", vec![c.with_fade_in(4800).with_fade_out(24000)]);
    s.engine.seek(0);
    print!("{}", arrangement(&s.engine, 64));
    let mixed = s.engine.bounce();
    wav::write_wav24(&out, RATE, &mixed).unwrap_or_else(|e| die(e));
    println!("wrote {out}: {} long, peak {:.1} dBFS", format_time(mixed.len() as f64 / RATE as f64), peak_db(&mixed));
}

// ----------------------------------------------------------- info / wave
fn cmd_info(args: &[String]) {
    let path = args.first().unwrap_or_else(|| die("usage: tessonus info file.wav"));
    let a = wav::read_wav(path).unwrap_or_else(|e| die(e));
    println!("{path}\n  {} Hz, {} frames, {}\n  peak {:.1} dBFS", a.rate, a.frames.len(), format_time(a.frames.len() as f64 / a.rate as f64), peak_db(&a.frames));
}

/// Min and max of the audio for `width` equal columns; the last column always includes the last frame.
fn wave_columns(frames: Arc<Vec<Frame>>, width: usize) -> (Vec<f32>, Vec<f32>) {
    let len = frames.len();
    let pyr = Pyramid::build(frames);
    // A hair more than len / width, so rounding can never leave the last frame outside the last column.
    let per_column = len as f64 / width as f64 * (1.0 + 1e-9);
    pyr.query(0.0, per_column, width)
}

fn cmd_wave(args: &[String]) {
    let path = args.first().unwrap_or_else(|| die("usage: tessonus wave file.wav [--width N]"));
    let width = match args.get(1).map(String::as_str) {
        Some("--width") => args.get(2).and_then(|w| w.parse().ok()).filter(|w: &usize| *w > 0).unwrap_or_else(|| die("bad --width")),
        _ => 72usize,
    };
    let a = wav::read_wav(path).unwrap_or_else(|e| die(e));
    let (mins, maxs) = wave_columns(Arc::new(a.frames), width);
    let rows = 9usize; // 4 up, centre, 4 down
    for r in 0..rows {
        let level = 1.0 - 2.0 * r as f32 / (rows - 1) as f32; // +1 .. -1
        let line: String = (0..width).map(|x| if mins[x] <= level && level <= maxs[x] || (r == rows / 2) { if mins[x] <= level && level <= maxs[x] { '#' } else { '-' } } else { ' ' }).collect();
        println!("{line}");
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("demo") => cmd_demo(&args[1..]),
        Some("mix") => cmd_mix(&args[1..]),
        Some("info") => cmd_info(&args[1..]),
        Some("wave") => cmd_wave(&args[1..]),
        _ => {
            eprintln!("Tessonus {}\nusage:\n  tessonus demo [-o file.wav]\n  tessonus mix -o out.wav [--bpm N] [--master-db DB] [--ascii] file.wav[:gain=..][:pan=..][:start=s][:trim=a-b][:fadein=s][:fadeout=s][:mute][:solo] ...\n  tessonus info file.wav\n  tessonus wave file.wav [--width N]", env!("CARGO_PKG_VERSION"));
            exit(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_drive_letter_stays_in_the_path_even_with_an_equals_sign_in_the_name() {
        let (p, rest) = split_spec("C:\\audio\\take=1.wav:gain=0.8:mute");
        assert_eq!(p, "C:\\audio\\take=1.wav");
        assert_eq!(rest, vec!["gain=0.8", "mute"]);
        let (p, rest) = split_spec("D:/music/a.wav:start=2");
        assert_eq!((p.as_str(), rest), ("D:/music/a.wav", vec!["start=2"]));
    }

    #[test]
    fn ordinary_specs_split_as_before() {
        let (p, rest) = split_spec("a.wav:gain=0.5");
        assert_eq!((p.as_str(), rest), ("a.wav", vec!["gain=0.5"]));
        // A file called just "x" followed by an option is not a drive letter.
        let (p, rest) = split_spec("x:gain=0.5");
        assert_eq!((p.as_str(), rest), ("x", vec!["gain=0.5"]));
        let (p, rest) = split_spec("x:mute");
        assert_eq!((p.as_str(), rest), ("x", vec!["mute"]));
        assert_eq!(split_spec("plain.wav").1.len(), 0);
    }

    #[test]
    fn the_last_wave_column_always_sees_the_last_frame() {
        // Many lengths and widths, because only some of them hit the rounding problem (15 and 11, for one).
        for len in 10usize..300 {
            for width in 2usize..90 {
                if width > len {
                    continue;
                }
                let mut frames = vec![[0.0f32; 2]; len];
                frames[len - 1] = [0.9, 0.9]; // a spike on the very last frame
                let (_, maxs) = wave_columns(Arc::new(frames), width);
                assert!(maxs[width - 1] >= 0.9, "len {len}, width {width}: last frame missed");
            }
        }
    }
}
