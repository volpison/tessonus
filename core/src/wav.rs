// SPDX-FileCopyrightText: 2026 Nick Volpison (aka Nelson Volpiano Neto) and contributors
// SPDX-License-Identifier: MIT

//! Minimal WAV reader/writer (no dependencies).
//!
//! Reads PCM 8/16/24/32-bit and float 32/64-bit, mono/stereo/multichannel (extra channels
//! are dropped), including WAVE_FORMAT_EXTENSIBLE. Writes 24-bit stereo PCM.

use crate::engine::Frame;

pub struct Audio {
    pub rate: u32,
    pub frames: Vec<Frame>,
}

fn u16le(b: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([b[i], b[i + 1]])
}
fn u32le(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]])
}

pub fn parse_wav(b: &[u8]) -> Result<Audio, String> {
    if b.len() < 12 || &b[0..4] != b"RIFF" || &b[8..12] != b"WAVE" {
        return Err("not a RIFF/WAVE file".into());
    }
    let (mut fmt, mut data): (Option<(u16, u16, u32, u16)>, Option<&[u8]>) = (None, None);
    let mut i = 12;
    while i + 8 <= b.len() {
        let id = &b[i..i + 4];
        let mut size = u32le(b, i + 4) as usize;
        if id == b"data" && (size == 0 || size == 0xFFFF_FFFF) {
            size = b.len() - (i + 8); // streamed WAV: size unknown, data runs to end of file
        }
        let body_end = (i + 8 + size).min(b.len()); // tolerate a truncated final chunk
        let body = &b[i + 8..body_end];
        if id == b"fmt " && body.len() >= 16 {
            let mut tag = u16le(body, 0);
            if tag == 0xFFFE && body.len() >= 26 {
                tag = u16le(body, 24); // WAVE_FORMAT_EXTENSIBLE: real format is the sub-format GUID's first 2 bytes
            }
            fmt = Some((tag, u16le(body, 2), u32le(body, 4), u16le(body, 14)));
        } else if id == b"data" {
            data = Some(body);
        }
        i += 8 + size + (size & 1); // chunks are word-aligned
    }
    let (tag, channels, rate, bits) = fmt.ok_or("missing fmt chunk")?;
    let data = data.ok_or("missing data chunk")?;
    if channels == 0 || rate == 0 {
        return Err("invalid fmt chunk".into());
    }
    // Check the format first: `bits == 0` would make the frame size 0 and divide by zero below.
    if !matches!((tag, bits), (1, 8 | 16 | 24 | 32) | (3, 32 | 64)) {
        return Err(format!("unsupported WAV format (tag {tag}, {bits} bits)"));
    }
    let bytes = (bits as usize).div_ceil(8);
    let ch = channels as usize;
    let sample = |p: &[u8]| -> Result<f32, String> {
        Ok(match (tag, bits) {
            (1, 8) => (p[0] as f32 - 128.0) / 128.0,
            (1, 16) => i16::from_le_bytes([p[0], p[1]]) as f32 / 32768.0,
            (1, 24) => (i32::from_le_bytes([0, p[0], p[1], p[2]]) >> 8) as f32 / 8_388_608.0,
            (1, 32) => i32::from_le_bytes([p[0], p[1], p[2], p[3]]) as f32 / 2_147_483_648.0,
            (3, 32) => f32::from_le_bytes([p[0], p[1], p[2], p[3]]),
            (3, 64) => f64::from_le_bytes([p[0], p[1], p[2], p[3], p[4], p[5], p[6], p[7]]) as f32,
            _ => return Err(format!("unsupported WAV format (tag {tag}, {bits} bits)")),
        })
    };
    let mut frames = Vec::with_capacity(data.len() / (bytes * ch));
    for f in data.chunks_exact(bytes * ch) {
        let l = sample(&f[..bytes])?;
        let r = if ch > 1 { sample(&f[bytes..2 * bytes])? } else { l };
        frames.push([l, r]);
    }
    Ok(Audio { rate, frames })
}

pub fn read_wav(path: &str) -> Result<Audio, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("{path}: {e}"))?;
    parse_wav(&bytes).map_err(|e| format!("{path}: {e}"))
}

/// 24-bit stereo PCM WAV bytes.
pub fn encode_wav24(rate: u32, frames: &[Frame]) -> Vec<u8> {
    let data_len = (frames.len() * 6) as u32;
    let mut o = Vec::with_capacity(44 + data_len as usize);
    o.extend_from_slice(b"RIFF");
    o.extend_from_slice(&(36 + data_len).to_le_bytes());
    o.extend_from_slice(b"WAVEfmt ");
    o.extend_from_slice(&16u32.to_le_bytes());
    o.extend_from_slice(&1u16.to_le_bytes()); // PCM
    o.extend_from_slice(&2u16.to_le_bytes());
    o.extend_from_slice(&rate.to_le_bytes());
    o.extend_from_slice(&(rate * 6).to_le_bytes());
    o.extend_from_slice(&6u16.to_le_bytes());
    o.extend_from_slice(&24u16.to_le_bytes());
    o.extend_from_slice(b"data");
    o.extend_from_slice(&data_len.to_le_bytes());
    for f in frames {
        for s in f {
            let v = (s.clamp(-1.0, 1.0) * 8_388_607.0).round() as i32;
            o.extend_from_slice(&v.to_le_bytes()[..3]);
        }
    }
    o
}

/// Most frames a 24-bit stereo WAV can hold: its sizes are 32-bit numbers (about 4 hours at 48 kHz).
pub const MAX_WAV24_FRAMES: usize = ((u32::MAX - 36) / 6) as usize;

/// Refuses a mix that a 24-bit stereo WAV cannot hold. Takes the length, so it can be tested
/// without building four hours of audio.
pub fn check_wav24_length(frame_count: usize, rate: u32) -> Result<(), String> {
    if frame_count > MAX_WAV24_FRAMES {
        return Err(format!(
            "the mix is too long for a WAV file (the limit is about {} hours at this sample rate); shorten it or export it in parts",
            MAX_WAV24_FRAMES as u64 / rate.max(1) as u64 / 3600
        ));
    }
    Ok(())
}

pub fn write_wav24(path: &str, rate: u32, frames: &[Frame]) -> Result<(), String> {
    check_wav24_length(frames.len(), rate).map_err(|e| format!("{path}: {e}"))?;
    // Write a new file next to the target and rename it into place. This replaces only the
    // name `path`: if it is a hard link to another file, that file's data stays intact.
    // A failed write also leaves any existing file untouched.
    use std::io::Write;
    let tmp = format!("{path}.tessonus-tmp-{}", std::process::id());
    let result = (|| -> std::io::Result<()> {
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(&tmp)?;
        f.write_all(&encode_wav24(rate, frames))?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, path)
    })();
    result.map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("{path}: {e}")
    })
}

/// Linear-interpolation resampler (same quality class as PyTrack's; a polyphase one is a next step).
pub fn resample_linear(frames: &[Frame], from: u32, to: u32) -> Vec<Frame> {
    if from == to || frames.is_empty() {
        return frames.to_vec();
    }
    let new_len = ((frames.len() as f64 * to as f64 / from as f64).round() as usize).max(1);
    let last = frames.len() - 1;
    (0..new_len)
        .map(|i| {
            let x = (i as f64 * from as f64 / to as f64).min(last as f64);
            let l = x.floor() as usize;
            let r = (l + 1).min(last);
            let t = (x - l as f64) as f32;
            [frames[l][0] * (1.0 - t) + frames[r][0] * t, frames[l][1] * (1.0 - t) + frames[r][1] * t]
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wav_bytes(tag: u16, bits: u16, channels: u16, rate: u32, payload: &[u8]) -> Vec<u8> {
        let block = channels * bits / 8;
        let mut o = Vec::new();
        o.extend_from_slice(b"RIFF");
        o.extend_from_slice(&(36 + payload.len() as u32).to_le_bytes());
        o.extend_from_slice(b"WAVEfmt ");
        o.extend_from_slice(&16u32.to_le_bytes());
        o.extend_from_slice(&tag.to_le_bytes());
        o.extend_from_slice(&channels.to_le_bytes());
        o.extend_from_slice(&rate.to_le_bytes());
        o.extend_from_slice(&(rate * block as u32).to_le_bytes());
        o.extend_from_slice(&block.to_le_bytes());
        o.extend_from_slice(&bits.to_le_bytes());
        o.extend_from_slice(b"data");
        o.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        o.extend_from_slice(payload);
        o
    }

    #[test]
    fn roundtrip_24_bit_is_accurate_to_one_lsb() {
        let frames: Vec<Frame> = (0..1000).map(|i| [(i as f32 / 1000.0) - 0.5, -(i as f32 / 2000.0)]).collect();
        let a = parse_wav(&encode_wav24(44100, &frames)).unwrap();
        assert_eq!((a.rate, a.frames.len()), (44100, 1000));
        for (x, y) in frames.iter().zip(&a.frames) {
            assert!((x[0] - y[0]).abs() < 2e-7 && (x[1] - y[1]).abs() < 2e-7);
        }
    }

    #[test]
    fn reads_16_bit_mono_as_stereo_and_float32() {
        let pcm: Vec<u8> = [0i16, 16384, -32768].iter().flat_map(|v| v.to_le_bytes()).collect();
        let a = parse_wav(&wav_bytes(1, 16, 1, 48000, &pcm)).unwrap();
        assert_eq!(a.frames, vec![[0.0, 0.0], [0.5, 0.5], [-1.0, -1.0]]);
        let fl: Vec<u8> = [0.25f32, -0.5, 1.0, 0.0].iter().flat_map(|v| v.to_le_bytes()).collect();
        let a = parse_wav(&wav_bytes(3, 32, 2, 48000, &fl)).unwrap();
        assert_eq!(a.frames, vec![[0.25, -0.5], [1.0, 0.0]]);
    }

    fn with_chunk_before_data(extra: &[u8], data_size_field: Option<u32>, tag: u16, ext: bool) -> Vec<u8> {
        let pcm: Vec<u8> = [1000i16, -1000, 2000, -2000].iter().flat_map(|v| v.to_le_bytes()).collect();
        let mut w = wav_bytes(tag, 16, 2, 44100, &pcm);
        if ext {
            // rewrite fmt as a 40-byte WAVE_FORMAT_EXTENSIBLE chunk with PCM sub-format
            let mut fmt = w[20..36].to_vec();
            fmt[0..2].copy_from_slice(&0xFFFEu16.to_le_bytes());
            fmt.extend_from_slice(&22u16.to_le_bytes());
            fmt.extend_from_slice(&[16, 0, 3, 0, 0, 0]);
            fmt.extend_from_slice(&[1, 0, 0, 0, 0, 0, 0x10, 0, 0x80, 0, 0, 0xAA, 0, 0x38, 0x9B, 0x71]);
            let mut o = w[..16].to_vec();
            o.extend_from_slice(&(fmt.len() as u32).to_le_bytes());
            o.extend_from_slice(&fmt);
            o.extend_from_slice(&w[36..]);
            w = o;
        }
        // insert `extra` (a whole chunk) just before "data"
        let pos = w.windows(4).position(|x| x == b"data").unwrap();
        let mut o = w[..pos].to_vec();
        o.extend_from_slice(extra);
        o.extend_from_slice(&w[pos..]);
        if let Some(sz) = data_size_field {
            let p = o.windows(4).position(|x| x == b"data").unwrap();
            o[p + 4..p + 8].copy_from_slice(&sz.to_le_bytes());
        }
        o
    }

    #[test]
    fn real_world_wav_quirks() {
        // odd-sized LIST chunk (needs a pad byte) before the data
        let list = [b"LIST".as_slice(), &3u32.to_le_bytes(), b"abc", &[0u8]].concat();
        let a = parse_wav(&with_chunk_before_data(&list, None, 1, false)).unwrap();
        assert_eq!(a.frames.len(), 2);
        // WAVE_FORMAT_EXTENSIBLE
        let a = parse_wav(&with_chunk_before_data(&[], None, 1, true)).unwrap();
        assert_eq!((a.rate, a.frames.len()), (44100, 2));
        // streamed file: data size 0 and 0xFFFFFFFF
        for sz in [0u32, 0xFFFF_FFFF] {
            let a = parse_wav(&with_chunk_before_data(&[], Some(sz), 1, false)).unwrap();
            assert_eq!(a.frames.len(), 2, "data size field {sz:#x}");
        }
    }

    #[test]
    fn rejects_garbage_and_unsupported() {
        assert!(parse_wav(b"hello world, not a wav").is_err());
        assert!(parse_wav(&wav_bytes(2, 4, 1, 8000, &[0, 0])).is_err()); // ADPCM
    }

    #[test]
    fn tolerates_a_truncated_data_chunk() {
        let mut w = encode_wav24(48000, &[[0.1, 0.1]; 10]);
        w.truncate(w.len() - 4); // cut mid-frame
        assert_eq!(parse_wav(&w).unwrap().frames.len(), 9);
    }

    #[test]
    fn resample_length_and_endpoints() {
        let f: Vec<Frame> = (0..2400).map(|i| [i as f32; 2]).collect();
        let r = resample_linear(&f, 24000, 48000);
        assert_eq!(r.len(), 4800);
        assert_eq!(r[0], [0.0, 0.0]);
        assert!((r[1][0] - 0.5).abs() < 1e-6);
        assert_eq!(resample_linear(&f, 48000, 48000), f);
    }

    #[test]
    fn zero_bit_depth_is_an_error_not_a_panic() {
        let bytes = wav_bytes(1, 0, 2, 48_000, &[0, 0, 0, 0]);
        let err = match parse_wav(&bytes) {
            Ok(_) => panic!("expected an error"),
            Err(e) => e,
        };
        assert!(err.contains("unsupported"), "{err}");
    }

    #[test]
    fn writing_over_a_hard_link_leaves_the_other_name_intact() {
        let dir = std::env::temp_dir().join(format!("tessonus-hl-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("source.wav");
        let alias = dir.join("alias.wav");
        std::fs::write(&src, b"original").unwrap();
        if std::fs::hard_link(&src, &alias).is_err() {
            let _ = std::fs::remove_dir_all(&dir);
            return; // hard links not available here; nothing to check
        }
        write_wav24(alias.to_str().unwrap(), 48_000, &[[0.5, -0.5]; 4]).unwrap();
        assert_eq!(std::fs::read(&src).unwrap(), b"original");
        assert!(read_wav(alias.to_str().unwrap()).is_ok());
        let leftovers = std::fs::read_dir(&dir).unwrap().count();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(leftovers, 2, "no temporary file should remain");
    }

    #[test]
    fn a_mix_too_long_for_a_wav_file_is_refused() {
        assert_eq!(MAX_WAV24_FRAMES, 715_827_876);
        assert!(check_wav24_length(MAX_WAV24_FRAMES, 48_000).is_ok());
        let err = check_wav24_length(MAX_WAV24_FRAMES + 1, 48_000).unwrap_err();
        assert!(err.contains("too long") && err.contains("4 hours"), "{err}");
        // The size in the header must be right for the longest mix that is accepted.
        assert!(MAX_WAV24_FRAMES * 6 + 36 <= u32::MAX as usize);
        assert!((MAX_WAV24_FRAMES + 1) * 6 + 36 > u32::MAX as usize);
    }
}
