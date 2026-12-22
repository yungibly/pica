//! Unsaved work from earlier sessions. Edits to a file are brought up when
//! that file is opened, and never otherwise. Text that had no file, left by a
//! crash, is mentioned once and then waits under Ctrl+E.
use super::{App, Choice, ChoiceMode, Tab, Workspace, path_identity, picker::Picker};
use crate::{
    projection::safe_text,
    recovery::{Baseline, Candidate, Snapshot},
    ui,
};
use crossterm::event::{Event, KeyCode, KeyEventKind};
use ratatui::{
    Frame,
    layout::Position,
    style::Modifier,
    text::{Line, Span},
};
use std::{
    collections::HashSet,
    path::{Component, Path, PathBuf},
    sync::mpsc::TryRecvError,
    time::{Duration, Instant, SystemTime},
};

/// The question comes up by itself, over a file someone may have begun to
/// type into. A letter answers it only after the keyboard has been still this
/// long with the question on screen.
const STILL: Duration = Duration::from_millis(400);

/// How long the list of what was kept may take to come up. The user asked for
/// it, so this is the one place that waits.
const PATIENCE: Duration = Duration::from_secs(5);

const KEYS: ui::Keys = &[("R", "Restore ⏎"), ("D", "Discard"), ("Esc", "Later")];
const WIDTH: u16 = 64;

/// Kept edits to the file in the active tab, waiting for an answer. While it
/// is here no other pica offers them.
pub(super) struct Offer {
    kept: Candidate,
    /// Earlier copies for the same file, which are not asked about.
    older: Vec<Candidate>,
    /// What to say about the file on disk, if it is not as it was.
    changed: Option<&'static str>,
    /// Since when the question is on screen and no key was pressed.
    still: Option<Instant>,
}

impl Workspace {
    /// Bring up what earlier sessions kept, if this is the moment. Runs after
    /// every event and in between, so whatever opens a file gets the question
    /// for free: it is asked once the file's tab is in front with nothing over
    /// it, and the keeper has had a look. Returns whether there is something new
    /// to draw.
    pub(super) fn offer_kept(&mut self) -> bool {
        if self.offer.is_some()
            || self.files.picker.is_some()
            || self.palette.is_some()
            || self.choice.is_some()
            || self.pending.is_some()
            || self.editor().has_modal()
        {
            return false;
        }
        let Some(state) = &mut self.persistence else {
            return false;
        };
        let Some(keeper) = &state.keeper else {
            return false;
        };
        let tab = &mut self.tabs[self.active];
        if std::mem::take(&mut tab.unasked)
            && let Some(names) = tab.names()
        {
            tab.asking = Some(keeper.find(move |path| path.is_some_and(|path| names.lead(path))));
        }
        let found = match tab.asking.as_ref().map(|asking| asking.try_recv()) {
            Some(Err(TryRecvError::Empty)) => return false,
            Some(Ok(found)) => found,
            _ => vec![],
        };
        tab.asking = None;
        let (mut news, mut old) = (vec![], vec![]);
        for kept in found {
            if !tab.plausible(&kept.snapshot) {
                continue;
            }
            // Edits that made it to disk after all, and copies of a newer one.
            let text = &kept.snapshot.source;
            let known = tab.editor.document.text() == text
                || (tab.editor.disk_text()).is_some_and(|disk| **disk == *text.as_bytes())
                || news
                    .iter()
                    .any(|newer: &Candidate| newer.snapshot.source == *text);
            if known { &mut old } else { &mut news }.push(kept);
        }
        old.into_iter().for_each(|kept| keeper.discard(kept));
        // The newest speaks for the others, also when it was dealt with
        // before and only they are left.
        if news.first().is_some_and(|newest| !newest.seen) {
            let kept = news.remove(0);
            self.offer = Some(Offer::new(tab, kept, news));
            // Enter is what usually opened the file, here or in the shell,
            // and it may still be down.
            self.hold(KeyCode::Enter);
            return true;
        }
        if !state.has_tidied() || self.tabs[self.active].editor.has_message() {
            return false;
        }
        let words = if let Some(notice) = state.notice.take() {
            notice
        } else if std::mem::take(&mut state.news) {
            if let Some(keeper) = &state.keeper {
                keeper.announced();
            }
            "Untitled text was kept from a crash · Ctrl+E, Recover".to_owned()
        } else {
            return false;
        };
        self.editor_mut().inform(words);
        true
    }

    /// Whether the keeper is looking for edits to the file in front.
    pub(super) fn awaits_kept(&self) -> bool {
        self.tabs[self.active].asking.is_some()
    }

    /// The key that a click at `at` stands for while the question is up.
    pub(super) fn offer_key_at(&self, at: Position) -> Option<KeyCode> {
        ui::answer_at(self.area, &self.kept_question()?, KEYS, WIDTH, at)
    }

    fn kept_question(&self) -> Option<Vec<Line<'static>>> {
        let offer = self.offer.as_ref()?;
        let mut body = vec![
            Line::from(Span::styled(
                self.name(self.active),
                ui::surface().add_modifier(Modifier::BOLD),
            )),
            Line::from(format!(
                "It has edits from {} that were not saved.",
                ago(offer.kept.time)
            )),
        ];
        body.extend(offer.changed.map(Line::from));
        Some(body)
    }

    pub(super) fn draw_offer(&mut self, frame: &mut Frame) {
        if let Some(body) = self.kept_question()
            && ui::dialog(frame, "Unsaved edits", &body, KEYS, WIDTH)
            && let Some(offer) = &mut self.offer
        {
            offer.still.get_or_insert_with(Instant::now);
        }
    }

    /// Any event while the question is up.
    pub(super) fn answer_offer(&mut self, event: Event) {
        let key = match event {
            Event::Key(key) if key.kind == KeyEventKind::Press => key,
            Event::Resize(..) => {
                self.forward(event);
                return;
            }
            // Meant for the document as well.
            Event::Paste(..) => {
                if let Some(since) = self.offer.as_mut().and_then(|offer| offer.still.as_mut()) {
                    *since = Instant::now();
                }
                return;
            }
            _ => return,
        };
        let Some(body) = self.kept_question() else {
            return;
        };
        let whole = ui::question_fits(self.area, &body, KEYS, WIDTH);
        let offer = self.offer.as_mut().expect("a question to answer");
        let still = whole && offer.still.is_some_and(|since| since.elapsed() >= STILL);
        match ui::answer(&key, KEYS) {
            _ if key.code == KeyCode::Esc => {
                self.offer = None;
                self.editor_mut().inform("Kept for later");
            }
            Some('r') if still => self.restore_kept(),
            Some('d') if still => self.discard_kept(),
            // Typing meant for the document, then: wait for it to stop.
            _ => {
                if let Some(since) = &mut offer.still {
                    *since = Instant::now();
                }
            }
        }
    }

    /// Put the edits back as one unsaved change. The old copy goes only once
    /// this session has one of its own.
    fn restore_kept(&mut self) {
        let Some(offer) = self.offer.take() else {
            return;
        };
        let snapshot = &offer.kept.snapshot;
        self.tabs[self.active]
            .editor
            .restore(&snapshot.source, snapshot.selection.head);
        self.adopt(offer.kept);
        self.pass_over(offer.older);
        self.editor_mut().inform("Restored");
    }

    fn discard_kept(&mut self) {
        let (Some(offer), Some(keeper)) = (self.offer.take(), self.keeper()) else {
            return;
        };
        keeper.discard(offer.kept);
        self.pass_over(offer.older);
        self.editor_mut().inform("Discarded");
    }

    fn pass_over(&self, older: Vec<Candidate>) {
        if let Some(keeper) = self.keeper() {
            older.into_iter().for_each(|kept| keeper.seen(kept));
        }
    }

    /// Have a copy of the active tab, which now holds the text of `kept`, take
    /// its place.
    fn adopt(&mut self, kept: Candidate) {
        if let Some(state) = &mut self.persistence {
            state.adopt(&self.tabs[self.active], kept);
        }
    }

    /// Ctrl+E, Recover: text that never had a file, and what is still kept for
    /// the files that are open.
    pub(super) fn open_recovery(&mut self) {
        let Some(keeper) = self.keeper() else {
            self.editor_mut().inform("Nothing is kept in this session");
            return;
        };
        let open: Vec<_> = self.tabs.iter().filter_map(Tab::names).collect();
        let answer = keeper
            .find(move |path| path.is_none_or(|path| open.iter().any(|names| names.lead(path))));
        let Ok(mut found) = answer.recv_timeout(PATIENCE) else {
            self.editor_mut().inform("The disk is busy · try again");
            return;
        };
        let tabs = &self.tabs;
        found.retain(|kept| match self.tab_of(kept) {
            Some(index) => tabs[index].editor.document.text() != kept.snapshot.source,
            None => kept.snapshot.original_path.is_none(),
        });
        if found.is_empty() {
            self.editor_mut().inform("Nothing to recover");
            return;
        }
        let entries = found
            .iter()
            .map(|kept| {
                let name = match self.tab_of(kept) {
                    Some(index) => self.name(index),
                    None => first_words(&kept.snapshot.source),
                };
                (name, ago(kept.time))
            })
            .collect();
        self.editor_mut().pause();
        self.choice = Some(Choice {
            picker: Picker::new(
                "Recover lost text",
                "↑↓ select · ⏎ open · esc close",
                entries,
                0,
            ),
            mode: ChoiceMode::Recovery { found },
        });
        self.tab_hits.clear();
        self.sidebar.invalidate();
    }

    /// The tab whose file `kept` belongs to.
    fn tab_of(&self, kept: &Candidate) -> Option<usize> {
        let path = kept.snapshot.original_path.as_deref()?;
        self.tabs
            .iter()
            .position(|tab| tab.is_named(path) && tab.plausible(&kept.snapshot))
    }

    /// Open one of the texts `open_recovery` listed: over its file, after
    /// asking, or in a new tab.
    pub(super) fn recover(&mut self, kept: Candidate) {
        if let Some(index) = self.tab_of(&kept) {
            self.switch(index);
            self.offer = Some(Offer::new(&self.tabs[index], kept, vec![]));
            return;
        }
        let Snapshot {
            source,
            selection,
            live,
            markdown,
            ..
        } = &kept.snapshot;
        let editor = App::recovered(source.clone(), *selection, *live, *markdown);
        self.add_tab(editor, None);
        self.adopt(kept);
    }

    /// Time passes, as while someone reads the question.
    #[cfg(test)]
    pub(super) fn read_offer(&mut self) {
        if let Some(since) = self.offer.as_mut().and_then(|offer| offer.still.as_mut()) {
            *since -= STILL;
        }
    }
}

impl Offer {
    fn new(tab: &Tab, kept: Candidate, older: Vec<Candidate>) -> Self {
        let now = Baseline::of(tab.editor.disk_text().map(|text| &**text));
        let same = match kept.snapshot.baseline {
            // pica 0.4 did not note it. A file written later than the edits
            // is the best sign there is.
            Baseline::Unknown => tab
                .editor
                .path()
                .and_then(|path| std::fs::metadata(path).ok()?.modified().ok())
                .is_none_or(|time| time <= kept.time),
            before => before == now,
        };
        Self {
            kept,
            older,
            changed: match (same, now) {
                (true, _) => None,
                (false, Baseline::Missing) => Some("The file is no longer on disk."),
                (false, _) => Some("The file on disk has changed since then."),
            },
            still: None,
        }
    }
}

/// What a tab's file is called, to recognize a kept record's path by.
struct Names {
    /// Its real path.
    identity: PathBuf,
    /// Its path as it was opened.
    opened: PathBuf,
}

impl Names {
    /// Whether `path`, from a kept record, leads to this file. Records hold
    /// the file's real path. pica 0.4 kept the path as it was typed: through
    /// links, or without the folder it was typed in.
    fn lead(&self, path: &Path) -> bool {
        let identity = &self.identity;
        if path == identity {
            return true;
        }
        // Do not go looking through folders for files of another name.
        let name = path.file_name();
        if name.is_none() || name != identity.file_name() && name != self.opened.file_name() {
            return false;
        }
        if path.is_absolute() {
            path_identity(path).is_ok_and(|path| path == *identity)
        } else {
            identity.ends_with(lexical(path)) || path_identity(path).is_ok_and(|p| p == *identity)
        }
    }
}

impl Tab {
    fn names(&self) -> Option<Names> {
        Some(Names {
            identity: self.identity.clone()?,
            opened: self.editor.path()?.to_owned(),
        })
    }

    fn is_named(&self, path: &Path) -> bool {
        self.names().is_some_and(|names| names.lead(path))
    }

    /// A relative path names a file in any number of folders. Take kept text
    /// for this file's only if the two share half their lines, or, for a file
    /// with no lines to share, if the path leads here from this folder.
    fn plausible(&self, kept: &Snapshot) -> bool {
        let Some(path) = kept
            .original_path
            .as_deref()
            .filter(|path| path.is_relative())
        else {
            return true;
        };
        let lines = |text: &'_ str| -> HashSet<String> {
            text.lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .map(str::to_owned)
                .collect()
        };
        let here = lines(self.editor.document.text());
        if here.is_empty() {
            return path_identity(path).ok() == self.identity;
        }
        let there = lines(&kept.source);
        here.intersection(&there).count() * 2 >= here.len().min(there.len()).max(1)
    }
}

/// A relative path without its `.` and `..`, as far as the path itself tells.
fn lexical(path: &Path) -> PathBuf {
    let mut plain = PathBuf::new();
    for component in path.components() {
        match component {
            Component::ParentDir => {
                plain.pop();
            }
            Component::Normal(name) => plain.push(name),
            _ => {}
        }
    }
    plain
}

/// The first line with something on it, to tell one untitled text from another.
fn first_words(text: &str) -> String {
    let line = text.lines().map(str::trim).find(|line| !line.is_empty());
    safe_text(
        &line
            .unwrap_or_default()
            .chars()
            .take(200)
            .collect::<String>(),
    )
}

fn ago(time: SystemTime) -> String {
    let minutes = time.elapsed().unwrap_or_default().as_secs() / 60;
    let (count, one, many) = match minutes {
        0 => return "a moment ago".into(),
        1..60 => (minutes, "a minute", "minutes"),
        60..1440 => (minutes / 60, "an hour", "hours"),
        _ => (minutes / 1440, "a day", "days"),
    };
    if count == 1 {
        format!("{one} ago")
    } else {
        format!("{count} {many} ago")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_read_as_a_person_would_say_them() {
        for (seconds, words) in [
            (0, "a moment ago"),
            (59, "a moment ago"),
            (60, "a minute ago"),
            (150, "2 minutes ago"),
            (3_600, "an hour ago"),
            (23 * 3_600 + 3_599, "23 hours ago"),
            (24 * 3_600, "a day ago"),
            (13 * 24 * 3_600, "13 days ago"),
        ] {
            assert_eq!(ago(SystemTime::now() - Duration::from_secs(seconds)), words);
        }
        // A clock that was set back.
        let ahead = SystemTime::now() + Duration::from_secs(600);
        assert_eq!(ago(ahead), "a moment ago");
    }
}
