// SPDX-FileCopyrightText: 2026 Nick Volpison (aka Nelson Volpiano Neto) and contributors
// SPDX-License-Identifier: MIT

//! Opens audio files on a worker thread, so the window keeps responding while a long file decodes.
//!
//! One worker handles the files one after another, so tracks are added in the order the files were
//! given. The worker only decodes: it never touches the session or the audio callback. The window
//! collects finished files with `poll` and adds the tracks itself.
//!
//! The decoding step and the "wake the window" step are passed in, so this file needs neither a
//! window nor a decoder and can be tested on its own.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::thread;

use rustrack_core::engine::Frame;

/// One file that has been handled by the worker.
pub struct Finished {
    /// The file name without its extension: the name of the new track.
    pub name: String,
    pub result: Result<Vec<Frame>, String>,
}

pub struct Loader {
    jobs: Sender<PathBuf>,
    done: Receiver<Finished>,
    pending: usize,
}

impl Loader {
    /// `decode` turns a path into audio (or a message for the user). `wake` is called after each
    /// file so the window redraws and picks the result up.
    pub fn new<D, W>(decode: D, wake: W) -> Loader
    where
        D: Fn(&Path) -> Result<Vec<Frame>, String> + Send + 'static,
        W: Fn() + Send + 'static,
    {
        let (jobs, job_rx) = channel::<PathBuf>();
        let (done_tx, done) = channel::<Finished>();
        thread::spawn(move || {
            // Ends by itself when the window closes and `jobs` is dropped.
            for path in job_rx {
                let name = path.file_stem().and_then(|n| n.to_str()).unwrap_or("track").to_string();
                // A decoder that panics must not leave the window waiting for this file forever.
                let result = catch_unwind(AssertUnwindSafe(|| decode(&path)))
                    .unwrap_or_else(|_| Err(format!("Cannot open {name}: the decoder stopped unexpectedly. Try converting the file to WAV, or use another copy of it")));
                if done_tx.send(Finished { name, result }).is_err() {
                    break;
                }
                wake();
            }
        });
        Loader { jobs, done, pending: 0 }
    }

    /// Queue a file. Returns false if the worker is gone (it never is, short of a bug).
    pub fn submit(&mut self, path: PathBuf) -> bool {
        if self.jobs.send(path).is_ok() {
            self.pending += 1;
            true
        } else {
            false
        }
    }

    /// Files queued or being decoded right now.
    pub fn pending(&self) -> usize {
        self.pending
    }

    /// Everything that has finished since the last call, in the order the files were queued.
    pub fn poll(&mut self) -> Vec<Finished> {
        let mut out = Vec::new();
        while let Ok(f) = self.done.try_recv() {
            self.pending = self.pending.saturating_sub(1);
            out.push(f);
        }
        out
    }
}

/// Collects the results of a batch of files until the last one is in, so the user gets one
/// status line for the whole batch (see `import_summary`).
#[derive(Default)]
pub struct Batch {
    pub added: Vec<String>,
    pub errors: Vec<String>,
}

impl Batch {
    /// Takes the collected names and messages, leaving the batch empty.
    pub fn take(&mut self) -> (Vec<String>, Vec<String>) {
        (std::mem::take(&mut self.added), std::mem::take(&mut self.errors))
    }
}

/// The status line while files are still opening.
pub fn loading_text(pending: usize) -> String {
    if pending == 1 { "Opening 1 file…".to_string() } else { format!("Opening {pending} files…") }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    fn wait_for(loader: &mut Loader, n: usize) -> Vec<Finished> {
        let mut got = Vec::new();
        let end = Instant::now() + Duration::from_secs(10);
        while got.len() < n && Instant::now() < end {
            got.extend(loader.poll());
            thread::sleep(Duration::from_millis(5));
        }
        got
    }

    #[test]
    fn files_come_back_in_order_and_pending_counts_down() {
        let woken = Arc::new(AtomicUsize::new(0));
        let w = woken.clone();
        let mut l = Loader::new(
            |p| {
                let n = p.file_stem().unwrap().to_str().unwrap().len();
                Ok(vec![[0.5, 0.5]; n])
            },
            move || {
                w.fetch_add(1, Ordering::SeqCst);
            },
        );
        for n in ["a.wav", "bb.wav", "ccc.wav"] {
            assert!(l.submit(PathBuf::from(n)));
        }
        assert_eq!(l.pending(), 3);
        let got = wait_for(&mut l, 3);
        // The worker wakes the window just after sending a result, so give the last wake a moment.
        let end = Instant::now() + Duration::from_secs(10);
        while woken.load(Ordering::SeqCst) < 3 && Instant::now() < end {
            thread::sleep(Duration::from_millis(5));
        }
        let names: Vec<_> = got.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["a", "bb", "ccc"]);
        assert_eq!(got[2].result.as_ref().unwrap().len(), 3);
        assert_eq!(l.pending(), 0);
        assert_eq!(woken.load(Ordering::SeqCst), 3);
    }

    #[test]
    fn a_failing_file_does_not_stop_the_next_one() {
        let mut l = Loader::new(
            |p| if p.to_string_lossy().contains("bad") { Err("Cannot open bad.ogg: no decoder".into()) } else { Ok(vec![[0.0; 2]; 1]) },
            || {},
        );
        l.submit(PathBuf::from("bad.ogg"));
        l.submit(PathBuf::from("good.wav"));
        let got = wait_for(&mut l, 2);
        assert_eq!(got.len(), 2);
        assert!(got[0].result.is_err());
        assert!(got[1].result.is_ok());
        assert_eq!(l.pending(), 0);
    }

    #[test]
    fn a_panicking_decoder_is_reported_and_the_worker_goes_on() {
        let mut l = Loader::new(
            |p| {
                if p.to_string_lossy().contains("boom") {
                    panic!("decoder bug");
                }
                Ok(vec![[0.0; 2]; 1])
            },
            || {},
        );
        l.submit(PathBuf::from("boom.mp3"));
        l.submit(PathBuf::from("fine.wav"));
        let got = wait_for(&mut l, 2);
        assert_eq!(got.len(), 2);
        assert!(got[0].result.as_ref().unwrap_err().contains("boom"));
        assert!(got[1].result.is_ok());
    }

    #[test]
    fn batch_take_empties_it() {
        let mut b = Batch::default();
        b.added.push("a".into());
        b.errors.push("e".into());
        assert_eq!(b.take(), (vec!["a".to_string()], vec!["e".to_string()]));
        assert!(b.added.is_empty() && b.errors.is_empty());
    }

    #[test]
    fn loading_text_is_plain() {
        assert_eq!(loading_text(1), "Opening 1 file…");
        assert_eq!(loading_text(4), "Opening 4 files…");
    }
}
