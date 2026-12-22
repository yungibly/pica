//! Saving a file that is there already, which is what Ctrl+S does nearly
//! every time. A disk with other work to do can take a second over it, and
//! that is no reason to keep anyone from typing.
use super::*;
use crate::file_io::explain;
use std::{
    sync::mpsc::{self, Receiver, RecvTimeoutError, Sender},
    thread,
    time::{Duration, Instant},
};

/// How long the keys wait for a save. Most are done by then, and the next
/// frame says so.
const AT_ONCE: Duration = if cfg!(test) {
    Duration::MAX
} else {
    Duration::from_millis(10)
};

/// A save that takes longer than this is worth a word.
const SLOW: Duration = Duration::from_millis(400);

/// A save the disk is still busy with.
pub(super) struct Saving {
    text: String,
    result: Receiver<(FileState, io::Result<()>)>,
    since: Instant,
    told: bool,
    /// What the document held when Ctrl+S was last pressed since then.
    again: Option<String>,
}

impl App {
    /// Ctrl+S. The text as it is now goes to the disk, and the user goes on.
    /// The document counts as unsaved until it has arrived.
    pub(super) fn save_beside_typing(&mut self) {
        if self.file.is_none() {
            return self.start_save_as(false);
        }
        let text = self.document.text().to_owned();
        self.document.break_undo_group();
        self.close_dialog();
        if let Some(saving) = &mut self.saving {
            saving.again = Some(text);
            return;
        }
        self.begin_saving(text);
        self.take_saved(AT_ONCE);
    }

    fn begin_saving(&mut self, text: String) {
        type Answer = Sender<(FileState, io::Result<()>)>;
        fn save(mut file: FileState, text: &str, answer: &Answer) {
            let result = file.save(text);
            let _ = answer.send((file, result));
        }
        let Some(file) = &self.file else {
            return;
        };
        let (answer, result) = mpsc::channel();
        let work = (file.clone(), text.clone(), answer.clone());
        let thread = thread::Builder::new().spawn(move || save(work.0, &work.1, &work.2));
        if thread.is_err() {
            save(file.clone(), &text, &answer);
        }
        self.saving = Some(Saving {
            text,
            result,
            since: Instant::now(),
            told: false,
            again: None,
        });
    }

    pub(crate) fn is_saving(&self) -> bool {
        self.saving.is_some()
    }

    /// Take in what came of a save, waiting for it no longer than `patience`.
    /// Returns whether there is something new to draw.
    pub(crate) fn take_saved(&mut self, patience: Duration) -> bool {
        let Some(saving) = &mut self.saving else {
            return false;
        };
        let answer = match saving.result.recv_timeout(patience) {
            Ok(answer) => Some(answer),
            Err(RecvTimeoutError::Timeout) => {
                let word = !saving.told && saving.since.elapsed() >= SLOW;
                if word {
                    saving.told = true;
                    self.inform("Saving");
                }
                return word;
            }
            // The thread is gone without an answer. The document stays unsaved.
            Err(RecvTimeoutError::Disconnected) => None,
        };
        let Some(Saving { text, again, .. }) = self.saving.take() else {
            return false;
        };
        let result = match answer {
            Some((file, result)) => {
                self.file = Some(file);
                result
            }
            None => Err(io::Error::other("Something went wrong")),
        };
        match result {
            Ok(()) => {
                self.document.saved_as(text);
                self.on_disk();
                if let Some(text) = again {
                    self.begin_saving(text);
                }
            }
            Err(error) => self.not_saved(&error),
        }
        true
    }

    /// Wait for a save under way, before anything that depends on it.
    pub(crate) fn finish_saving(&mut self) {
        while self.saving.is_some() {
            self.take_saved(Duration::MAX);
        }
    }

    /// Save now, and wait for it.
    pub(super) fn save(&mut self, quit_after: bool) {
        self.finish_saving();
        let Some(file) = &mut self.file else {
            return self.start_save_as(quit_after);
        };
        match file.save(self.document.text()) {
            Ok(()) => self.saved(None, quit_after),
            Err(error) => {
                self.not_saved(&error);
                self.close_dialog();
            }
        }
    }

    /// Whatever stopped the save, the text is still here and Save as can put
    /// it somewhere.
    fn not_saved(&mut self, error: &io::Error) {
        self.problem(format!(
            "Not saved · {}{}",
            explain(error),
            self.next_step("save as")
        ));
    }

    pub(super) fn on_disk(&mut self) {
        self.dismiss_message();
        self.inform("Saved");
        self.last_disk_change = None;
    }
}

#[cfg(test)]
#[path = "app_saving_tests.rs"]
mod tests;
