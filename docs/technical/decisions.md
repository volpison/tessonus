# Decision log

One short paragraph per decision, newest last: what was decided, why, and what was left out. Future you forgets the why.

Template for a new entry:

```
## Short title (YYYY-MM)

Decided: …
Why: …
Left out: … (and when to revisit it, if ever)
```

The first entries below came from Fabulator and apply to every project started from this template. Change them if a project decides otherwise, and say so in a new entry.

## Docs live in the repository (2026-11)

Decided: documentation is Markdown under `docs/`, next to the code, with a short README that links to it.
Why: it changes in the same pull request as the code, it is reviewed with it, and a link check can keep it healthy. A wiki drifts away from the code.
Left out: a hosted documentation site. Add one only when readers need it.

## Every change is a pull request from a branch (2026-11)

Decided: nothing is pushed to `main`; each change is a pull request with one topic and a "Check before merging" list.
Why: small, checked changes are easy to review and easy to undo, and CI judges them before they land.
Left out: direct pushes, even for tiny fixes.

## A new kind of document keeps its data under one key (2026-11)

Decided: when a project learns a new kind of document, all of its data lives under one key named after it (`"game": { ... }`).
Why: kinds do not mix their lists with the shared parts, and an older version that does not know the kind leaves the key untouched.
Left out: moving every kind into a common `world` and `document` layout; it would touch everything without adding a feature, and a minimum reader version makes it safe to do later as its own step.

## Releases are one command and a tag check (2026-11)

Decided: the version is changed everywhere by one command (`node scripts/version.mjs set`), and the release workflow refuses a tag that does not match. It creates a draft release; a person publishes it.
Why: Fabulator keeps its version in five files; they drifted before this existed, and an installer was once named from the wrong one. A draft keeps the last decision with a person.
Left out: publishing automatically, and any particular build: each project adds its own build steps to the workflow.

## Pure moves and behaviour changes are separate pull requests (2026-11)

Decided: a refactor that changes no behaviour is its own pull request.
Why: a pure move is easy to check (the tests do not change); a mixed one hides mistakes.
Left out: "while I am here" fixes in a move.

## Recipes are copy-in, not built in (2026-11)

Decided: stack-specific material (Tauri + Svelte, Python desktop) lives in `docs/recipes/` and inactive workflow files in `recipes/`; the template's active CI only checks docs.
Why: the template stays language-neutral and green on its own, and a project copies only what its stack needs. The older projects' code was not carried over, only their habits.
Left out: a full starter app per stack. Add one only when two projects have needed the same scaffolding.

## Tempo counts quarter notes; the time signature sets the beat (2026-12)

Decided: tempo is always quarter notes per minute. The time signature is a numerator (1 to 16) and a denominator (1, 2, 4, 8 or 16), and a beat is one 1/denominator note. In 6/8 at 120 bpm a beat is an eighth note (0.25 s) and a bar is 1.5 s; in 4/4 and 3/4 nothing changes. The maths lives in `core/src/meter.rs`.
Why: one fixed meaning for the tempo number keeps every existing 4/4 project the same, and a beat grid for 6/8 needs the beat to follow the denominator. The first version could only count beats per bar, so 6/8 was impossible.
Left out: a tempo that counts the beat of the signature (a dotted quarter in 6/8, as some programs show it), several signatures or tempi in one project (a tempo map), and compound-time grouping such as 3+3+2. Revisit when the project file is designed.

## MIT by default, with SPDX lines in every source file (2026-11)

Decided: projects use the MIT licence unless they say otherwise, and each source file starts with `SPDX-FileCopyrightText` and `SPDX-License-Identifier`; `scripts/check-headers.mjs` checks this in CI.
Why: a file copied elsewhere still says who owns it and under which licence, and a rule nobody checks drifts.
Left out: a list of contributors in each file (Git history has it) and full REUSE compliance (a `LICENSES/` folder and licensing information for docs, data and images). Revisit if a project mixes licences or must pass the REUSE linter.

## The project is called Tessonus (2026-12)

Decided: the name is Tessonus, from Latin *tessera* (a small piece of a mosaic) and *sonus* (sound): "pieces of sound", which is what a clip is.
Why: an invented word is easy to search for and unlikely to clash; the plain word "Compositor" already means a window compositor and a typesetter, so it would be lost among unrelated results.
Left out: "Compositor" and "Sounditor". Check the name against trademark databases before a first public release; this is not legal advice.

## The core is Rust with no dependencies; window and sound output are separate (2026-12)

Decided: the engine, clip model, undo, timeline maths and file reading are one Rust library that uses only the standard library. The window and the sound-card output live in a second crate that depends on it.
Why: the library builds and tests offline and without a sound card or a window, so the engine can be tested on its own. The prototype was written this way and has 44 tests that way.
Left out: a Python engine (it was the first prototype; real-time audio needs more control than Python gives) and putting the window inside the library.

## No lock, allocation or file access in the audio callback (2026-12)

Decided: this is a rule for the engine. Edits reach the audio thread through a lock-free queue, and memory they replace is freed on another thread.
Why: a single late callback is an audible click or a lost recording.
Left out: nothing. The prototype breaks the rule today (it shares the session through a lock); fixing it is the first item under *Next* in the roadmap.

## Scope is cut until the engine and the file format are proven (2026-12)

Decided: plugin hosting, MIDI and instruments, scripting, video, collaboration and AI features are out of scope for now, and the roadmap says so under *What it is not* and *Later*.
Why: each is large, and each depends on a dependable audio engine and a project file that can be trusted. Starting them early is how projects stall.
Left out: promising parity with any other workstation. Revisit the order after the project file and recording are done.


## The window's lock file is committed, and CI uses it (2027-01)

Decided: `gui/Cargo.lock` is in the repository, like `core/Cargo.lock`, and the CI job that compiles the window runs `cargo check --locked`.
Why: Tessonus is an application. The lock file pins the exact versions of the window, sound and decoder libraries, so a build on your machine and a build in CI use the same code, and a new release of a library cannot break the build overnight. `--locked` makes CI fail if the lock file and `gui/Cargo.toml` ever disagree, instead of quietly changing versions.
Left out: updating the libraries automatically. Update them on purpose, in a pull request of their own (`cargo update --manifest-path gui/Cargo.toml`).

## Files are opened on a worker thread (2027-01)

Decided: decoding a file runs on one background thread (`gui/src/loader.rs`). The window hands it paths, and each frame collects the files that are finished and adds their tracks itself. There is one worker, so files are added in the order they were given, and one status line is written when the whole batch is done.
Why: decoding a long MP3 or an ffmpeg fallback can take seconds, and the window was frozen for all of it. The worker never touches the session or the audio callback, so the rule about the audio thread is not affected.
A track is added to the undo history at the moment its file finishes, like any other edit. So a file that lands after you pressed Undo clears what you could have redone, and pressing Undo right after it lands removes it. Undo and Redo are not switched off while files open, because that would take away the editing the worker thread is there to allow.
Left out: several workers (order and memory use get harder to keep simple), a progress bar and cancelling a load (the decoders do not report progress), and a reaction to the sound device changing rate while files are queued (files are decoded at the rate the program started with, as before).

## The prototype's name becomes Tessonus everywhere (2027-01)

Decided: the crates, library, command-line tool, window title and messages were renamed from RusTrack to Tessonus: `rustrack` → `tessonus` (engine crate and command), `rustrack_core` → `tessonus_core` (library), `rustrack-gui` → `tessonus-gui` (window program). This was one pull request with no other change, so it can be read as a rename and nothing else.
Why: the project was named Tessonus when the repository was created, and a program that opens as "RusTrack" is confusing. Doing it early, before there are users, scripts or project files that depend on the old names, costs least.
Left out: a `rustrack` alias for the command (there are no users yet), and changing the history in ROADMAP.md, which still says the prototype was called RusTrack because that is what it was called.

## The queue to the audio thread is our own, in the core, with a little `unsafe` (2027-01)

Decided: the queue that will carry edits to the audio thread is `core/src/queue.rs`: a fixed-size ring between one sender and one receiver, written with the standard library's atomics. It is the only `unsafe` code in the core, it is small (about 50 lines), and every `unsafe` block says why it is sound.
Why: the core must stay dependency-free and testable offline, and the window's lock file cannot be updated from a cloud session without network access, so a crate such as `rtrb` would have been untestable here. Standard-library channels are not an option: they can free memory on the receiving side, which the audio thread must not do.
Risks, and what covers them: the tests run on x86, whose memory ordering hides some mistakes that ARM would show. The design follows the standard single-producer, single-consumer ring (release on publishing, acquire on reading, each side writes only its own counter), and it is tested for order, wrap-around, drops and two real threads. Run it under Miri or Loom before anything ships for ARM.
Left out: a queue with several senders, a growing queue, and a way to wait for a value (the audio thread never waits).
