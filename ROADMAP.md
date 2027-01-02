# Roadmap

Where Tessonus is going, and where it is not.

## What this is

Tessonus ("pieces of sound": *tessera* + *sonus*) is an open-source multitrack audio editor and workstation for Windows and Linux. Sound files are never changed: a project is a list of pieces of those files, so every edit can be undone and the originals stay safe. It is for people who record, arrange and mix audio and want a program that is dependable, documented and open.

It grows by **tested capabilities, not by dates**. A feature counts as done when it has a test and a line in the user guide.

## What it is not

- **Not a copy of any other workstation.** "As good as program X" cannot be measured; a list of capabilities that each have a test can.
- **Not a plugin host yet.** No VST3, CLAP or LV2 until the audio engine and the project file are proven (see *Later*).
- **Not a MIDI sequencer or instrument host yet.** No piano roll, no virtual instruments.
- **Not notation, video or cloud software.** No score engraving, no video editing, no online projects or shared editing.
- **Not an effects or instrument suite.** It may ship a few basic tools; it does not try to bundle a studio.
- **Not destructive.** Source audio is never written to by an edit. Anything that creates new audio (consolidate, bounce) writes a new file.
- **No release dates.** Releases wait for their quality gates.

## Now

**Make the audio engine safe to build on.** A prototype ("RusTrack") already plays, mixes and edits, and works on Windows. It is not in this repository yet.

What the prototype does today:

- Plays through the sound card and mixes tracks with volume, pan, mute, solo and level meters.
- Edits non-destructively: split, trim, move, fades, crossfades by overlap. Undo and redo for every action.
- Loop region, metronome (4/4 and 3/4), tempo, zoomable waveform timeline with a musical grid and snapping.
- Opens WAV itself, and MP3, FLAC, Ogg, AAC and more through a decoder (any other format if `ffmpeg` is installed). Mixes down to a 24-bit WAV.
- 53 automated tests of the engine; no test needs a sound card or a window.

What it cannot do yet:

- **The audio thread is not yet real-time safe.** It shares the session with the window through a lock, and it may allocate memory when the block size changes. This is the first thing to fix, before any feature is added.
- No recording, no saving or opening of projects, no buses or sends, no automation.
- The time signature (4/4, 3/4, 6/8 in the window) can be undone, but it is not saved, because there is no project file yet.
- Tried by hand on Windows only; the automated checks build and test on Windows and Linux.

## Next

In this order. Mark each ✅ when it is merged.

1. **Bring the prototype into this repository.** A pure move, with licence headers, tests and CI on Windows and Linux. No behaviour change.
2. **Real-time-safe engine.** *(Started: the silent test backend, the allocation-counting test, the counts of skipped and of slow blocks and the queue itself are in; the window and audio thread do not use the queue yet.)* Edits reach the audio thread through a lock-free queue. No lock, allocation or file access in the audio callback, shown by a test that counts allocations. Count late callbacks. Add a silent test backend so renders can be compared exactly.
3. **Project file, version 1.** Save and open a project with `file_type`, `schema_version` and `min_reader_version`; atomic saves, a backup before the first save after an upgrade, autosave, and relinking of moved audio. Decide the time model first: positions in samples *and* in bars and beats, time signature as numerator and denominator, tempo map. Write it in [the file format page](docs/technical/file-format.md).
4. **Recording.** Capture from an input, place the take on the timeline, and correct for the sound card's round-trip delay (measured by a calibration step).
5. **Mixer.** Buses, sends and returns, polarity, a check that routing has no loops, automation lanes, and exporting stems.
6. **Choose the window toolkit.** The prototype's window is a quick egui build. Before keyboard-only use, screen-reader support and docking are promised, decide whether egui can deliver them or another toolkit must. Record the choice in [the decision log](docs/technical/decisions.md).

## Later

Wanted, not scheduled. Moving something here is a decision: note it in [the decision log](docs/technical/decisions.md).

- Plugin hosting, CLAP first; check the licence terms of each format before promising it.
- MIDI recording, piano roll and instruments.
- Commands, shortcuts and macros through one action list; scripting after that.
- Several takes per region and comping; time-stretch and pitch shift.
- A better sample-rate converter than the current simple one.
- Exchange with other programs, and project packaging with checksums.
- Installers and signed releases (first release candidate gate).
