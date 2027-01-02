// SPDX-FileCopyrightText: 2026 Nick Volpison (aka Nelson Volpiano Neto) and contributors
// SPDX-License-Identifier: MIT

//! Live audio output through cpal .
//!
//! The device callback calls `Engine::render` on the shared [`Session`]. It uses `try_lock`:
//! if the GUI happens to hold the lock at that instant, that one block is silence instead of
//! the audio thread waiting. The GUI therefore only locks briefly (snapshot, then apply edits).
//! Every block skipped that way is counted (see `Output::skipped_blocks`), so the window can say
//! when it got in the audio thread's way. Blocks that took longer to produce than they last are
//! counted too (`Output::slow_blocks`), which tells a busy window apart from a slow computer.
//! Replacing the lock with a lock-free queue is the next step (see the roadmap).

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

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
    stats: Arc<Stats>,
}

/// What the audio callback reports to the window. Plain atomics: writing them takes no lock and
/// no allocation.
#[derive(Default)]
struct Stats {
    skipped: AtomicU64,
    slow: AtomicU64,
    worst_percent: AtomicU64,
}

impl Output {
    /// How many blocks have been left silent because the window was using the session at that
    /// moment. Counts since the output was started; it also counts while nothing is playing.
    pub fn skipped_blocks(&self) -> u64 {
        self.stats.skipped.load(Ordering::Relaxed)
    }

    /// How many blocks took longer to produce than they last (so the sound card can run dry).
    /// Counts since the output was started; it also counts while nothing is playing.
    pub fn slow_blocks(&self) -> u64 {
        self.stats.slow.load(Ordering::Relaxed)
    }

    /// The most time any block has used since `reset_worst`, as a percentage of the time the
    /// block lasts. Over 100 means the block was late.
    pub fn worst_percent(&self) -> u64 {
        self.stats.worst_percent.load(Ordering::Relaxed)
    }

    pub fn reset_worst(&self) {
        self.stats.worst_percent.store(0, Ordering::Relaxed);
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
    let stats = Arc::new(Stats::default());
    let stream = match dev.format {
        SampleFormat::F32 => build::<f32>(&dev, session, stats.clone()),
        SampleFormat::I16 => build::<i16>(&dev, session, stats.clone()),
        SampleFormat::U16 => build::<u16>(&dev, session, stats.clone()),
        SampleFormat::I32 => build::<i32>(&dev, session, stats.clone()),
        other => Err(format!("unsupported sample format {other:?}")),
    }?;
    stream.play().map_err(|e| e.to_string())?;
    Ok(Output { _stream: stream, stats })
}

fn build<T>(dev: &Device, session: Arc<Mutex<Session>>, stats: Arc<Stats>) -> Result<cpal::Stream, String>
where
    T: SizedSample + FromSample<f32>,
{
    let channels = dev.config.channels as usize;
    let rate = dev.config.sample_rate.0 as f64;
    let mut scratch: Vec<Frame> = Vec::new();
    dev.device
        .build_output_stream(
            &dev.config,
            move |data: &mut [T], _| {
                let started = Instant::now();
                let frames = data.len() / channels;
                if scratch.len() != frames {
                    scratch.resize(frames, [0.0; 2]); // allocates only when the block size changes
                }
                scratch.iter_mut().for_each(|f| *f = [0.0; 2]);
                match session.try_lock() {
                    Ok(mut s) => s.engine.render(&mut scratch),
                    Err(_) => {
                        stats.skipped.fetch_add(1, Ordering::Relaxed); // one atomic add: no lock, no allocation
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
                // How much of the time this block lasts did it take to produce? Arithmetic and
                // atomics only.
                if frames > 0 {
                    let percent = started.elapsed().as_secs_f64() * rate / frames as f64 * 100.0;
                    if percent > 100.0 {
                        stats.slow.fetch_add(1, Ordering::Relaxed);
                    }
                    stats.worst_percent.fetch_max(percent as u64, Ordering::Relaxed);
                }
            },
            |e| eprintln!("audio stream error: {e}"),
            None,
        )
        .map_err(|e| e.to_string())
}
