# Tests

## Running the tests

```
cargo test --manifest-path core/Cargo.toml     # the engine, clips, undo, timeline, WAV, peaks, ffmpeg reader
cargo build --manifest-path core/Cargo.toml    # the command-line tool
cargo check --manifest-path gui/Cargo.toml     # the window and sound output compile (downloads crates)
node --test "scripts/*.test.mjs"   # tests of the docs check, header check and version script
node scripts/check-docs.mjs        # links, heading links and the docs index
node scripts/check-headers.mjs     # SPDX lines in source files
```

`cargo run --release --manifest-path gui/Cargo.toml` opens the window.

Run every command from the repository root; none of them changes the working directory.

## What the tests cover

- **`core/` has the tests.** They sit in the same file as the code they check (a `tests` module at the bottom), and none needs a sound card, a window or the network.
  - Mixer: pan, mute and solo, meters, loop, metronome, fades, crossfades, trimming and moving pieces, and that a damaged clip cannot crash the audio thread.
  - Undo and redo of every kind of action, including bringing back a removed track without copying its audio.
  - Timeline: zoom keeps the point under the cursor fixed, the grid gets coarser when zoomed out, snapping.
  - Files: WAV in several formats and odd layouts, a real MP3 made and read back through `ffmpeg`.
- **Real-time safety.** `core/tests/realtime.rs` swaps in an allocator that counts what the calling thread does and checks that `Engine::render` makes no allocation and no free once it is set up (it fails if someone adds one). A second test documents a known gap, that the first block after a track is added still allocates; it is marked `#[ignore]` and is switched on when the gap is closed. Run it with `cargo test --manifest-path core/Cargo.toml -- --ignored`.
- **The queue.** `core/src/queue.rs` is tested for order, full and empty, counters that wrap around, values dropped exactly once (even when one destructor panics), a capacity that is too large, and two real threads passing 300,000 values. `core/tests/realtime.rs` checks that pushing and popping never touch the allocator. It is the only code in the core that uses `unsafe`; there is no Miri or Loom run in CI yet, and the tests run on x86 only, whose memory ordering is stricter than ARM's, so a mistake in the atomic ordering could hide here (see the decision log).
- **Exact renders.** `core/src/offline.rs` plays an engine with no sound card, in blocks of any size. Tests use it to show that the same project gives bit-identical audio in every block size (with fades, crossfades, loop and metronome) and matches the offline mixdown.
- **`gui/` has no tests yet.** The window is checked by compiling it and by running it.
- The `ffmpeg` tests do nothing on a machine without `ffmpeg`.

## What CI does

`.github/workflows/ci.yml` runs on every push to `main` and every pull request:

- the script and docs checks, on Linux;
- `core/` tests and build on **Windows and Linux**;
- a compile check of `gui/` on **Windows and Linux** (Linux installs the sound and window libraries first).

Nothing in CI opens the window or plays sound. That is checked by a person, on Windows.

## Writing a test

- A new pure rule gets a test in the same file as the rule.
- A change to a saved file format also gets a migration test: an older file still opens and is repaired. (There is no saved project yet.)
- Compare paths with forward slashes; never assume the machine's separator.
- A bug fix starts with a test that fails for the bug.
