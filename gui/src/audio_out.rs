// SPDX-FileCopyrightText: 2026 Nick Volpison (aka Nelson Volpiano Neto) and contributors
// SPDX-License-Identifier: MIT

//! Live audio output through cpal .
//!
//! The device callback calls `Engine::render` on the shared [`Session`]. It uses `try_lock`:
//! if the GUI happens to hold the lock at that instant, that one block is silence instead of
//! the audio thread waiting. The GUI therefore only locks briefly (snapshot, then apply edits).
//! Every block skipped that way is counted (see `Output::skipped_blocks`), so the window can say
//! when it got in the audio thread's way. Replacing the lock with a lock-free queue is the next
//! step (see the roadmap).

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample};

use tessonus_core::engine::Frame;
use tessonus_core::Session;

pub struct Device {
    device: cpal::Device,
    config: cpal::StreamConfig,
    format: SampleFormat,
    pub rate: u32,
}

/// Keeps the stream alive; audio stops when this is dropped.
pub struct Output {
    _stream: cpal::Stream,
    skipped: Arc<AtomicU64>,
}

impl Output {
    /// How many blocks have been left silent because the window was using the session at that
    /// moment. Counts since the output was started; it also counts while nothing is playing.
    pub fn skipped_blocks(&self) -> u64 {
        self.skipped.load(Ordering::Relaxed)
    }
}

pub fn default_device() -> Result<Device, String> {
    let host = cpal::default_host();
    let device = host.default_output_device().ok_or("no audio output device found")?;
    let supported = device.default_output_config().map_err(|e| e.to_string())?;
    let format = supported.sample_format();
    let config: cpal::StreamConfig = supported.into();
    Ok(Device { rate: config.sample_rate.0, device, config, format })
}

pub fn start(dev: Device, session: Arc<Mutex<Session>>) -> Result<Output, String> {
    let skipped = Arc::new(AtomicU64::new(0));
    let stream = match dev.format {
        SampleFormat::F32 => build::<f32>(&dev, session, skipped.clone()),
        SampleFormat::I16 => build::<i16>(&dev, session, skipped.clone()),
        SampleFormat::U16 => build::<u16>(&dev, session, skipped.clone()),
        SampleFormat::I32 => build::<i32>(&dev, session, skipped.clone()),
        other => Err(format!("unsupported sample format {other:?}")),
    }?;
    stream.play().map_err(|e| e.to_string())?;
    Ok(Output { _stream: stream, skipped })
}

fn build<T>(dev: &Device, session: Arc<Mutex<Session>>, skipped: Arc<AtomicU64>) -> Result<cpal::Stream, String>
where
    T: SizedSample + FromSample<f32>,
{
    let channels = dev.config.channels as usize;
    let mut scratch: Vec<Frame> = Vec::new();
    dev.device
        .build_output_stream(
            &dev.config,
            move |data: &mut [T], _| {
                let frames = data.len() / channels;
                if scratch.len() != frames {
                    scratch.resize(frames, [0.0; 2]); // allocates only when the block size changes
                }
                scratch.iter_mut().for_each(|f| *f = [0.0; 2]);
                match session.try_lock() {
                    Ok(mut s) => s.engine.render(&mut scratch),
                    Err(_) => {
                        skipped.fetch_add(1, Ordering::Relaxed); // one atomic add: no lock, no allocation
                    }
                }
                for (out, f) in data.chunks_exact_mut(channels).zip(scratch.iter()) {
                    if channels == 1 {
                        out[0] = T::from_sample((f[0] + f[1]) * 0.5);
                    } else {
                        out[0] = T::from_sample(f[0]);
                        out[1] = T::from_sample(f[1]);
                        for extra in &mut out[2..] {
                            *extra = T::from_sample(0.0f32);
                        }
                    }
                }
            },
            |e| eprintln!("audio stream error: {e}"),
            None,
        )
        .map_err(|e| e.to_string())
}
