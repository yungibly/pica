//! What pica says on the bottom line, and when it leaves again. It speaks to
//! confirm in a word what the user just did, or when there is something for
//! them to do; everything it can show instead, it shows.
use super::*;
use std::time::{Duration, Instant};

/// A message leaves by itself after this long on screen.
const STAY: Duration = Duration::from_secs(4);
/// Someone may be typing when a message they did not ask for appears. A key
/// pressed sooner than this was not pressed after reading it.
const GLANCE: Duration = Duration::from_millis(1500);

/// What a message is about, for one whose reason can go away by itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum MessageOrigin {
    General,
    Disk,
}

impl App {
    /// Something that failed and needs the user, in red: a save that did not
    /// happen, or a file that changed on disk under unsaved edits, and
    /// nothing else. It stays until a key is pressed after it was seen.
    pub(crate) fn problem(&mut self, message: impl Into<String>) {
        self.say(message.into());
        self.message_is_error = true;
        self.message_waits = true;
    }

    /// A word about what the user just did. The next key clears it.
    pub(crate) fn inform(&mut self, message: impl Into<String>) {
        if !self.message_is_error {
            self.say(message.into());
        }
    }

    /// Something worth knowing that the user did not just ask for. It stays
    /// long enough to be noticed even while they type.
    pub(crate) fn news(&mut self, message: impl Into<String>) {
        if !self.message_is_error {
            self.say(message.into());
            self.message_waits = true;
        }
    }

    fn say(&mut self, message: String) {
        self.dismiss_message();
        self.message = message;
    }

    /// The file on disk now differs in a way the text here does not show:
    /// a problem only if that puts unsaved edits at odds with it. A save
    /// that did not happen has already said more.
    pub(super) fn disk_news(&mut self, message: String) {
        if self.message_origin == MessageOrigin::Disk {
            self.dismiss_message();
        }
        if self.message_is_error {
            return;
        }
        if self.document.is_dirty() {
            self.problem(message);
        } else {
            self.news(message);
        }
        self.message_origin = MessageOrigin::Disk;
    }

    pub(super) fn dismiss_message(&mut self) {
        self.message.clear();
        self.message_is_error = false;
        self.message_waits = false;
        self.message_origin = MessageOrigin::General;
        self.message_seen.set(None);
    }

    /// A key, click or paste: the message has done its work, unless it came
    /// by itself and there was no time to read it.
    pub(crate) fn clear_message_on_input(&mut self) {
        let read = self.message_seen.get().map(|seen| seen.elapsed() >= GLANCE);
        if !self.message_waits || read == Some(true) {
            self.dismiss_message();
        }
    }

    /// The bottom line has been drawn with nothing in front of it.
    pub(crate) fn message_drawn(&self) {
        if !self.message.is_empty() && self.message_seen.get().is_none() {
            self.message_seen.set(Some(Instant::now()));
        }
    }

    /// Let a message go that has been on screen long enough. A problem waits
    /// for the user. Returns whether to redraw.
    pub(crate) fn expire_message(&mut self) -> bool {
        let done = !self.message_is_error
            && self
                .message_seen
                .get()
                .is_some_and(|seen| seen.elapsed() >= STAY);
        if done {
            self.dismiss_message();
        }
        done
    }

    /// The end of a message that leaves something to do: the key that opens
    /// the commands now, and which of them to look for there.
    pub(super) fn next_step(&self, what: &str) -> String {
        match &self.custom_keys {
            Some((key, ..)) if key.is_empty() => String::new(),
            Some((key, ..)) => format!(" · {key} to {what}"),
            None => format!(" · Ctrl+E to {what}"),
        }
    }

    #[cfg(test)]
    pub(crate) fn message_is_a_problem(&self) -> bool {
        self.message_is_error
    }

    #[cfg(test)]
    pub(crate) fn message_was_drawn(&self) -> bool {
        self.message_seen.get().is_some()
    }

    /// Pretend the message has been on screen this much longer.
    #[cfg(test)]
    pub(crate) fn age_message(&self, by: Duration) {
        self.message_drawn();
        self.message_seen
            .set(self.message_seen.get().map(|seen| seen - by));
    }
}
