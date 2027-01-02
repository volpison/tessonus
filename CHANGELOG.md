# Changelog

What changed for users, newest first. Format: [Keep a Changelog](https://keepachangelog.com/en/1.1.0/); versions follow [Semantic Versioning](https://semver.org/). Write for the people who use the program, not for developers.

## [Unreleased]

### Fixed
- If the window cannot be opened (for example when the graphics driver has crashed or is missing OpenGL), a message box now says so and what to do, instead of the program silently doing nothing.
- The status line after adding many files stays short: it names the first few files added, shows the first two different errors (an error repeated for the same file is shown once, with a count), and counts the rest ("and 3 more", "2 more files could not be opened") instead of filling the window with red text.
- The window no longer freezes while a file is being opened. Files open in the background, the status line says "Opening N files…", and the tracks appear as each file is ready, in the order you gave them. Playback and editing keep working meanwhile.
- The memory used by a track's waveform is freed when the track is removed and the removal can no longer be undone, instead of being kept until you quit.
- Dragging the master volume slider can now be undone and redone, in one step per drag, like the track sliders.
- When you add several files at once and one of them cannot be opened, the status line now shows both what was added and why the other file failed, instead of hiding the error.
- Pressing S (split) or Delete while you are dragging a clip, or in the same moment you let go, no longer brings back audio you had just cut away. If the clip changed during the drag, the move is cancelled and the status line says so.
- Audio files made of several streams in a row (such as chained Ogg files) or that change sample rate partway through are no longer opened cut short or at the wrong speed. They are read by ffmpeg when it is installed; otherwise the error says why the file cannot be opened.
- The command-line tool checks its inputs: absurd or infinite times (`start=inf`) give a clear message instead of a crash, a Windows path with `=` in the file name works, and a mix too long for a WAV file (over about 4 hours) is refused before it is built.
- The time display rolls over correctly (`01:00.000`, not `00:60.000`), and `tessonus wave` always shows the last frame in its last column.
- A track's level meter now shows the sum of overlapping clips (for example during a crossfade), as you hear it, not only the loudest single clip.
- Removing the last track while playing stops playback instead of leaving it on "playing".
- Playback now stops at the very end of the project even when the last block ends exactly there.
- Setting something to the value it already has (tempo, volume, pan, name, loop region, clips) no longer adds an undo step or erases what you could redo.
- Splitting a clip in the middle of a fade no longer changes how it sounds. The fade now continues across both pieces.
- A clip trimmed down to its shortest length can be stretched out again.
- The command-line tool no longer overwrites a source file when it is also named as the output, and no longer crashes on a damaged WAV header.
- Undoing and redoing the adding or removing of a track keeps the track's mute and solo settings as you last had them.

### Added
- The window also tells you when the audio thread was too slow: "Slow audio blocks since Play" counts blocks that took longer to make than they last (and says how much of its time the slowest one used). Together with "Audio blocks skipped since Play" it shows whether a break in the sound came from the window being busy or from the computer being too slow; if neither line appears, the break came from outside Tessonus. Like the other line, it starts at zero at each Play and stays after Stop.
- While music plays, the window now tells you if the audio thread had to skip blocks because the window was busy at that moment ("Audio blocks skipped since Play"). The count starts at zero each time you press Play and stays on screen after Stop, so you can read it; nothing is shown when none were skipped.
- 6/8 next to 4/4 and 3/4. The grid, the bar and beat counter and the metronome accent follow the time signature.

### Changed
- The program is now called Tessonus (it was called RusTrack while it was a prototype). The window title and messages say Tessonus, the command-line tool is `tessonus` instead of `rustrack` (same commands), and the window program is `tessonus-gui` instead of `rustrack-gui`. Nothing about how it works or how files are read and written has changed.
- Changing the time signature can now be undone and redone.

<!--
When releasing: rename "Unreleased" to "[x.y.z] - YYYY-MM-DD", add a fresh Unreleased above it.
Sections: Added, Changed, Fixed, Removed. Delete the empty ones.
-->
