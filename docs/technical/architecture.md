# Architecture

How the code is organised, for a developer who is new to it. It follows [the conventions](../../CONVENTIONS.md): one reason to change per file, pure logic apart from the machine, one boundary to the outside world.

The code is a **prototype** that was written as "RusTrack" and has since been renamed Tessonus (see the decision log). The crates are `tessonus` (the engine, with the `tessonus` command-line tool) and `tessonus-gui` (the window). See [the roadmap](../../ROADMAP.md) for what comes next.

## Layers

```
  window (gui/)             thin: draws a snapshot, collects actions
        │
  session (core/src/lib.rs) one call per user action, each one undoable
        │
  pure rules (core/)        clips, mixer, undo, timeline maths, peaks: data in, data out
        │
  boundary                  WAV files, the ffmpeg program (core/), the sound card and other
                            decoders (gui/)
```

Two crates, on purpose:

- **`core/`** uses only the Rust standard library. It builds and tests with no network, no sound card and no window. Keep it that way: a new dependency goes in `gui/`, or is discussed first.
- **`gui/`** depends on `core/` and holds everything that needs the outside world: the window (egui), sound output (cpal), the file dialog (rfd) and the audio decoders (symphonia).

## Folders

| Folder | What it holds |
|---|---|
| `core/src/clips.rs` | A clip is a region of a source: where it starts in the source, how long, where it sits on the timeline, its fades. Split, trim, move and fade maths. A fade is a ramp measured from its own edge; a piece made by splitting inside a fade keeps the whole ramp plus how much of it lies outside the piece (`fade_in_skip`, `fade_out_skip`), so both pieces sound exactly like the original. |
| `core/src/engine.rs` | The transport and the mixer: tracks, gain, pan, mute, solo, meters, loop, metronome, offline mixdown. Fills one block of audio per call. |
| `core/src/history.rs` | Undo and redo. Every action is a small record of data (`Kind`), applied forwards or backwards by one function. |
| `core/src/lib.rs` | `Session`: the engine plus its undo history. The window and the command-line tool call this. |
| `core/src/meter.rs` | The time signature: beats in a bar, how long a beat is, which bar and beat a moment falls in. Tempo is counted in quarter notes per minute. |
| `core/src/offline.rs` | A silent sound card: plays an engine in blocks of any size and keeps the audio, so two renders can be compared frame for frame. Used by tests. |
| `core/src/queue.rs` | A fixed-size queue between two threads (one sends, one receives) with no lock and no allocation after it is made. It is how edits will reach the audio thread. Holds the core's only `unsafe` code. |
| `core/src/peaks.rs` | A pyramid of minimum and maximum values, so a waveform can be drawn at any zoom. |
| `core/src/timeline.rs` | Zoom, scroll, the musical grid, snapping and the clocks. No window types. |
| `core/src/wav.rs` | Reads WAV files, writes 24-bit WAV, converts sample rates (simple linear). |
| `core/src/ffmpeg.rs` | Reads any other format by running the `ffmpeg` program, if it is installed. |
| `core/src/main.rs` | A command-line tool: `demo`, `mix`, `info`, `wave`. |
| `gui/src/main.rs` | The window: timeline, track headers, transport. |
| `gui/src/audio_out.rs` | Sound output through the sound card. |
| `gui/src/loader.rs` | Runs `decode` on one worker thread so the window does not freeze. Finished files are collected by the window, which adds the tracks. |
| `gui/src/decode.rs` | Opens a file: the WAV reader first, then a built-in decoder (MP3, FLAC, Ogg, AAC and more), then `ffmpeg`. |

## Rules that hold today

- **Source audio is read-only.** A track's audio is shared and immutable (`Arc<Vec<Frame>>`); a clip only describes a region of it. An edit changes clips, never audio.
- **The window draws a snapshot.** Each frame it copies what it needs under a short lock, draws, and applies the collected actions under another short lock.
- **Sliders are one undo step.** While a slider moves, the value is applied directly; when the pointer is released, one undo record is made.

## Known gap

The audio callback shares the session with the window through a lock, and it can allocate memory when the sound card's block size changes. That breaks the rule in [the decision log](decisions.md) and is the first item under *Next* in the roadmap.

## How to add a feature

1. Put the rule in `core/` as pure code with unit tests in the same file. No window types, no files.
2. If the user can undo it, add a `Kind` in `history.rs`, handle it in the engine's `execute`, and add a `Session` method that pushes it.
3. Add the window part in `gui/src/main.rs`: show it from the snapshot, send an `Action`, apply it in `apply`.
4. If the user can see it, update the user guide. If it changes the structure, update this page.

If a feature needs changes in many unrelated places, fix the structure first, in its own change, and record it in [the decision log](decisions.md).
