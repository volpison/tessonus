// SPDX-FileCopyrightText: 2026 Nick Volpison (aka Nelson Volpiano Neto) and contributors
// SPDX-License-Identifier: MIT

//! Load any audio file for the GUI. Order of attempts:
//!   1. our own WAV reader (exact, instant)
//!   2. symphonia (pure Rust): mp3, flac, ogg/vorbis, aac/m4a, alac, aiff, mkv audio, ...
//!   3. the `ffmpeg` program, if installed (everything else: opus, wma, video files, ...)

use std::fs::File;
use std::path::Path;

use tessonus_core::engine::Frame;
use tessonus_core::{ffmpeg, wav};
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{DecoderOptions, CODEC_TYPE_NULL};
use symphonia::core::errors::Error;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

pub fn load(path: &Path, rate: u32) -> Result<Vec<Frame>, String> {
    let path_str = path.to_string_lossy();
    if let Ok(a) = wav::read_wav(&path_str) {
        return Ok(wav::resample_linear(&a.frames, a.rate, rate));
    }
    match decode_symphonia(path) {
        Ok((src_rate, frames)) => Ok(wav::resample_linear(&frames, src_rate, rate)),
        Err(built_in) => ffmpeg::decode(&path_str, rate).map_err(|via_ffmpeg| {
            let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            format!("Cannot open {name}: built-in decoder: {built_in}; ffmpeg: {via_ffmpeg}")
        }),
    }
}

fn decode_symphonia(path: &Path) -> Result<(u32, Vec<Frame>), String> {
    let file = File::open(path).map_err(|e| e.to_string())?;
    let stream = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }
    let probed = symphonia::default::get_probe()
        .format(&hint, stream, &FormatOptions::default(), &MetadataOptions::default())
        .map_err(|e| e.to_string())?;
    let mut format = probed.format;
    let track = format.tracks().iter().find(|t| t.codec_params.codec != CODEC_TYPE_NULL).ok_or("no audio track")?;
    let track_id = track.id;
    let mut decoder = symphonia::default::get_codecs().make(&track.codec_params, &DecoderOptions::default()).map_err(|e| e.to_string())?;

    let mut rate = 0u32;
    let mut frames: Vec<Frame> = Vec::new();
    let mut buffer: Option<SampleBuffer<f32>> = None;
    loop {
        let packet = match format.next_packet() {
            Ok(p) => p,
            Err(Error::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => break, // normal end of stream
            // The stream changed (for example chained Ogg files). Stopping here would silently cut
            // the file short, so report it and let the ffmpeg fallback read the whole file.
            Err(Error::ResetRequired) => return Err("the file is made of several streams in a row".into()),
            Err(e) => return Err(e.to_string()),
        };
        if packet.track_id() != track_id {
            continue;
        }
        match decoder.decode(&packet) {
            Ok(decoded) => {
                let spec = *decoded.spec();
                if rate != 0 && spec.rate != rate {
                    // One resampling for the whole file would play part of it at the wrong speed.
                    return Err(format!("the sample rate changes inside the file ({rate} Hz, then {} Hz)", spec.rate));
                }
                rate = spec.rate;
                let ch = spec.channels.count().max(1);
                if buffer.as_ref().map_or(true, |b| b.capacity() < decoded.capacity() * ch) {
                    buffer = Some(SampleBuffer::<f32>::new(decoded.capacity() as u64, spec));
                }
                let buf = buffer.as_mut().unwrap();
                buf.copy_interleaved_ref(decoded);
                for f in buf.samples().chunks_exact(ch) {
                    frames.push([f[0], if ch > 1 { f[1] } else { f[0] }]);
                }
            }
            Err(Error::DecodeError(_)) | Err(Error::IoError(_)) => continue, // skip a corrupt packet, keep going
            Err(e) => return Err(e.to_string()),
        }
    }
    if frames.is_empty() || rate == 0 {
        return Err("no audio decoded".into());
    }
    Ok((rate, frames))
}
