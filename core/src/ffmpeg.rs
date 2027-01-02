// SPDX-FileCopyrightText: 2026 Nick Volpison (aka Nelson Volpiano Neto) and contributors
// SPDX-License-Identifier: MIT

//! Decode *any* audio/video file by running the `ffmpeg` program (dependency-free).
//!
//! ffmpeg does the demuxing, decoding and resampling and streams raw 32-bit float stereo
//! to us over a pipe, so every format ffmpeg knows (mp3, flac, ogg, m4a/aac, wma, opus,
//! the audio track of an mp4/mkv, ...) works without linking libavcodec.
//! Requires `ffmpeg` on the PATH (or set the `FFMPEG` environment variable to its full path).

use std::process::{Command, Stdio};

use crate::engine::Frame;

fn program() -> String {
    std::env::var("FFMPEG").unwrap_or_else(|_| "ffmpeg".into())
}

/// True if an ffmpeg executable can be started.
pub fn available() -> bool {
    let mut c = Command::new(program());
    c.arg("-version").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    hide_window(&mut c);
    c.status().map(|s| s.success()).unwrap_or(false)
}

#[cfg(windows)]
fn hide_window(c: &mut Command) {
    use std::os::windows::process::CommandExt;
    c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW: no console flash from the GUI
}
#[cfg(not(windows))]
fn hide_window(_: &mut Command) {}

/// Decode `path` to stereo f32 frames at `rate` Hz.
pub fn decode(path: &str, rate: u32) -> Result<Vec<Frame>, String> {
    let mut cmd = Command::new(program());
    cmd.args(["-v", "error", "-nostdin", "-i", path, "-vn", "-sn", "-f", "f32le", "-acodec", "pcm_f32le", "-ac", "2", "-ar"])
        .arg(rate.to_string())
        .arg("-")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    hide_window(&mut cmd);
    let out = cmd.output().map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => "ffmpeg not found: install it and add it to PATH (or set the FFMPEG variable)".to_string(),
        _ => format!("could not run ffmpeg: {e}"),
    })?;
    if !out.status.success() {
        let msg = String::from_utf8_lossy(&out.stderr);
        let msg = msg.lines().last().unwrap_or("unknown error").trim();
        return Err(format!("ffmpeg could not decode {path}: {msg}"));
    }
    let frames = parse_f32le_stereo(&out.stdout);
    if frames.is_empty() {
        return Err(format!("ffmpeg found no audio in {path}"));
    }
    Ok(frames)
}

pub fn parse_f32le_stereo(bytes: &[u8]) -> Vec<Frame> {
    bytes
        .chunks_exact(8)
        .map(|c| [f32::from_le_bytes([c[0], c[1], c[2], c[3]]), f32::from_le_bytes([c[4], c[5], c[6], c[7]])])
        .collect()
}

/// Load any file at `rate`: our own WAV reader first (exact, no external program), ffmpeg for the rest.
pub fn load_any(path: &str, rate: u32) -> Result<Vec<Frame>, String> {
    if let Ok(bytes) = std::fs::read(path) {
        if let Ok(a) = crate::wav::parse_wav(&bytes) {
            return Ok(crate::wav::resample_linear(&a.frames, a.rate, rate));
        }
    }
    decode(path, rate)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_interleaved_floats() {
        let b: Vec<u8> = [0.5f32, -0.5, 1.0, 0.0, 9.0].iter().flat_map(|v| v.to_le_bytes()).collect();
        assert_eq!(parse_f32le_stereo(&b), vec![[0.5, -0.5], [1.0, 0.0]]); // trailing partial frame dropped
    }

    #[test]
    fn missing_file_gives_a_readable_error() {
        if !available() {
            return; // no ffmpeg on this machine: nothing to test
        }
        let e = decode("/definitely/not/here.mp3", 48000).unwrap_err();
        assert!(e.contains("could not decode"), "{e}");
    }

    /// Makes a real 1.5 s 440 Hz MP3 with ffmpeg itself, decodes it back, checks length and level.
    #[test]
    fn decodes_a_real_mp3() {
        if !available() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("tessonus_ffmpeg_test_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mp3 = dir.join("tone.mp3");
        let ok = Command::new(program())
            .args(["-v", "error", "-y", "-f", "lavfi", "-i", "sine=frequency=440:duration=1.5:sample_rate=44100", "-ac", "1", "-b:a", "128k"])
            .arg(&mp3)
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if !ok {
            return; // this ffmpeg build has no mp3 encoder
        }
        let frames = load_any(mp3.to_str().unwrap(), 48000).unwrap();
        let secs = frames.len() as f64 / 48000.0;
        assert!((secs - 1.5).abs() < 0.12, "decoded {secs} s"); // mp3 pads a little at the ends
        let peak = frames.iter().map(|f| f[0].abs()).fold(0.0, f32::max);
        assert!(peak > 0.05 && peak <= 1.0, "peak {peak}");
        assert_eq!(frames[10000][0], frames[10000][1]); // mono -> identical channels
        std::fs::remove_dir_all(&dir).ok();
    }
}
