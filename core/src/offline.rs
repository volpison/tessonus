// SPDX-FileCopyrightText: 2026 Nick Volpison (aka Nelson Volpiano Neto) and contributors
// SPDX-License-Identifier: MIT

//! A silent "sound card" for tests and tools: it plays an engine through `Engine::render` in
//! blocks of a chosen size and keeps what came out. No device, no window, no clock, so a render
//! can be compared frame for frame with another one.

use crate::engine::{Engine, Frame};

/// Plays from the start and returns exactly `frames` rendered frames, asking the engine for
/// `block` frames at a time (the last block may be shorter). After the end of the project, or
/// when playback has stopped, the engine renders silence, as it does for a real sound card.
/// Fails, like pressing Play, if there is nothing to play.
pub fn play_blocks(engine: &mut Engine, frames: usize, block: usize) -> Result<Vec<Frame>, String> {
    engine.seek(0);
    engine.play()?;
    let block = block.max(1);
    let mut buf = vec![[0.0f32; 2]; block];
    let mut out = Vec::with_capacity(frames);
    while out.len() < frames {
        let n = block.min(frames - out.len());
        engine.render(&mut buf[..n]);
        out.extend_from_slice(&buf[..n]);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clips::Clip;
    use std::sync::Arc;

    const RATE: u32 = 8000;

    /// Repeatable pseudo-random audio, so that a wrong sample cannot hide in a quiet passage.
    fn noise(len: usize, seed: u32) -> Arc<Vec<Frame>> {
        let mut x = seed;
        let mut next = move || {
            x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (x >> 8) as f32 / (1u32 << 23) as f32 - 1.0
        };
        Arc::new((0..len).map(|_| [next(), next()]).collect())
    }

    /// Three tracks with a fade, a crossfade (two overlapping clips), pan, gain and mute.
    fn project() -> Engine {
        let mut e = Engine::new(RATE);
        let a = e.add_track("a", noise(9000, 1));
        let b = e.add_track("b", noise(6000, 2));
        let c = e.add_track("c", noise(4000, 3));
        e.set_clips(a, vec![Clip::full(9000, 0).with_fade_in(500).with_fade_out(900)]);
        let first = Clip::full(6000, 1000).trim_end(4200, 6000).with_fade_out(600);
        let second = Clip::full(6000, 3600).trim_start(3800).with_fade_in(600);
        e.set_clips(b, vec![first, second]);
        e.track_mut(b).unwrap().pan = -0.5;
        e.track_mut(b).unwrap().gain = 0.7;
        e.set_clips(c, vec![Clip::full(4000, 5000)]);
        e.track_mut(c).unwrap().muted = true;
        e.set_bpm(150.0);
        e
    }

    #[test]
    fn the_same_project_renders_the_same_audio_in_any_block_size() {
        let mut reference = project();
        let expected = play_blocks(&mut reference, 12_000, 12_000).unwrap();
        assert!(expected.iter().any(|f| f[0] != 0.0), "the test project must make sound");
        for block in [1, 7, 64, 100, 480, 4096] {
            let mut e = project();
            assert_eq!(play_blocks(&mut e, 12_000, block).unwrap(), expected, "block size {block}");
        }
    }

    #[test]
    fn metronome_and_loop_do_not_depend_on_the_block_size_either() {
        let make = || {
            let mut e = project();
            e.set_metronome(true);
            e.set_loop_region(Some((1500, 5300)));
            e.set_loop(true);
            e
        };
        let expected = play_blocks(&mut make(), 20_000, 20_000).unwrap();
        for block in [3, 64, 333, 1024] {
            assert_eq!(play_blocks(&mut make(), 20_000, block).unwrap(), expected, "block size {block}");
        }
    }

    #[test]
    fn playing_blocks_gives_what_the_offline_mixdown_gives() {
        let mut e = project();
        let total = e.total_frames();
        let live = play_blocks(&mut e, total, 256).unwrap();
        assert_eq!(live, project().bounce());
    }

    #[test]
    fn after_the_end_the_engine_renders_silence() {
        let mut e = project();
        let total = e.total_frames();
        let out = play_blocks(&mut e, total + 700, 300).unwrap();
        assert!(out[total..].iter().all(|f| *f == [0.0, 0.0]));
        assert!(!e.is_playing());
    }

    #[test]
    fn nothing_to_play_is_an_error_like_pressing_play() {
        let mut e = Engine::new(RATE);
        assert!(play_blocks(&mut e, 100, 10).is_err());
    }
}
