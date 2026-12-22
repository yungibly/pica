//! Where the picker meets the open documents: what opens it, and what
//! happens to the file it hands back.
use super::{Workspace, safe_text};
use crate::picker::{self, Action, History, Memory, Mode, Picker, Spot};
use crossterm::event::Event;
use ratatui::Frame;
use std::{
    fs, io,
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

pub(super) struct Files {
    pub picker: Option<Picker>,
    memory: Memory,
    /// The folder pica was started in, or was given.
    folder: PathBuf,
    /// A folder named on the command line is the project, whatever
    /// repository it is in.
    given: bool,
}

impl Default for Files {
    fn default() -> Self {
        Self {
            picker: None,
            memory: Memory::default(),
            folder: std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
            given: false,
        }
    }
}

impl Files {
    /// The project is `folder` from now on.
    pub fn give(&mut self, folder: &Path) {
        self.folder = fs::canonicalize(folder).unwrap_or_else(|_| folder.to_owned());
        self.given = true;
    }
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |time| time.as_secs() as i64)
}

impl Workspace {
    /// Once everything named on the command line is open: show the picker if
    /// a folder was named, or, with `alone`, if nothing was at all and the
    /// user has not asked for a blank page. Without it, what earlier sessions
    /// kept may come up; with it, that waits until the picker is closed.
    pub fn begin(&mut self, alone: bool) {
        if self.files.given || alone && self.starts_with_picker() {
            self.open_files();
        }
        self.offer_kept();
    }

    /// Ctrl+P and Ctrl+O, and the command behind them: choose a file.
    pub(super) fn open_files(&mut self) {
        self.open_picker(Mode::Files);
    }

    /// Ctrl+Shift+F, and the command behind it: find text in the project's
    /// files.
    pub(super) fn open_text_search(&mut self) {
        self.open_picker(Mode::Text);
    }

    pub(super) fn open_picker(&mut self, mode: Mode) {
        let folder = self.files.folder.clone();
        let root = if self.files.given {
            folder.clone()
        } else {
            picker::project(&folder)
        };
        self.show_picker(mode, root, folder);
    }

    /// Choose a file in `folder`, this once.
    pub(super) fn open_files_in(&mut self, folder: &Path) -> io::Result<()> {
        let folder = fs::canonicalize(folder)?;
        fs::read_dir(&folder)?;
        self.show_picker(Mode::Files, folder.clone(), folder);
        Ok(())
    }

    pub(super) fn show_picker(&mut self, mode: Mode, root: PathBuf, base: PathBuf) {
        self.editor_mut().pause();
        self.sidebar.focused = false;
        let current = self.tabs[self.active].identity.clone();
        let selected = self.editor().document.copied_text();
        let text =
            (!selected.is_empty() && !selected.contains(['\n', '\r'])).then(|| selected.to_owned());
        let memory = &mut self.files.memory;
        self.files.picker = Some(Picker::open(mode, root, base, current, text, memory));
        self.layout_valid = false;
        self.tab_hits.clear();
        self.sidebar.invalidate();
    }

    pub(super) fn close_picker(&mut self) {
        let Some(picker) = self.files.picker.take() else {
            return;
        };
        self.files.memory.keep(picker);
        self.layout_valid = false;
        self.tab_hits.clear();
        self.sidebar.invalidate();
    }

    /// Hand an event to the picker; whether it is open to take it.
    pub(super) fn picker_event(&mut self, event: Event) -> bool {
        let Some(picker) = &mut self.files.picker else {
            return false;
        };
        let action = picker.handle(event, &mut self.clipboard);
        self.picker_action(action);
        true
    }

    fn picker_action(&mut self, action: Action) {
        match action {
            Action::None => {}
            Action::Close => self.close_picker(),
            Action::Open(path, spot) => {
                let blank = self.is_blank(self.active).then_some(self.active);
                match self.open_listed(path) {
                    Ok(()) => {
                        self.close_picker();
                        // Find, if it was open, was for where the user was.
                        self.editor_mut().deactivate();
                        match spot {
                            Spot::Start => {}
                            Spot::At(line, column) => self.editor_mut().go_to(line, column),
                            Spot::Match(line, query) => self.editor_mut().go_to_match(line, &query),
                        }
                        if let Some(blank) = blank.filter(|blank| *blank != self.active) {
                            self.tabs.remove(blank);
                            self.active -= usize::from(self.active > blank);
                        }
                    }
                    Err(error) => {
                        let problem = crate::file_io::explain(&error);
                        if let Some(picker) = &mut self.files.picker {
                            picker.say(problem);
                        }
                    }
                }
            }
        }
    }

    /// Open a file that was listed. It may have gone since, and an empty page
    /// by its name is not what was chosen, unless a tab still holds its text.
    fn open_listed(&mut self, path: PathBuf) -> io::Result<()> {
        if let Err(error) = fs::metadata(&path)
            && self.same_open_path(&path, None)?.is_none()
        {
            return Err(error);
        }
        self.open_path(path)
    }

    /// An untitled page nobody has written on, which a chosen file replaces.
    pub(super) fn is_blank(&self, index: usize) -> bool {
        let editor = &self.tabs[index].editor;
        editor.path().is_none()
            && editor.document.text().is_empty()
            && !editor.document.is_dirty()
            && !editor.document.can_undo()
    }

    /// Remember that the user opened `path`, for the picker's order.
    pub(super) fn note_opened(&mut self, path: &Path) {
        if fs::metadata(path).is_ok_and(|metadata| metadata.is_file()) {
            self.files.memory.history.record(path, now());
        }
    }

    /// Read what was opened in earlier runs, and add what this one opened
    /// before it knew where to look.
    pub(super) fn enable_history(&mut self, state: &Path) {
        self.files.memory = Memory::new(History::open(state.to_owned()));
        let opened: Vec<PathBuf> = self
            .tabs
            .iter()
            .filter_map(|tab| tab.identity.clone())
            .collect();
        for path in opened {
            self.note_opened(&path);
        }
    }

    /// Take in what the picker is waiting for; whether to draw again.
    pub(super) fn tick_picker(&mut self) -> bool {
        let Some(picker) = &mut self.files.picker else {
            return false;
        };
        let news = picker.tick();
        match picker.due() {
            Action::None => news,
            action => {
                self.picker_action(action);
                // An Enter that waited for the list opens a file with no event.
                self.offer_kept();
                true
            }
        }
    }

    /// How long the terminal may wait for a key before the next `tick`.
    pub fn patience(&self) -> Duration {
        match &self.files.picker {
            Some(picker) if picker.busy() => Duration::from_millis(10),
            None if self.awaits_kept() => Duration::from_millis(10),
            _ if self.tabs.iter().any(|tab| tab.editor.is_saving()) => Duration::from_millis(10),
            _ if self.editor().pulling() => crate::app::PULL_STEP,
            _ => Duration::from_millis(200),
        }
    }

    /// Let the picker finish, for a snapshot.
    pub fn settle(&mut self) {
        if let Some(picker) = &mut self.files.picker {
            picker.settle();
        }
    }

    /// Draw the picker over everything; whether it is open.
    pub(super) fn draw_picker(&mut self, frame: &mut Frame) -> bool {
        let Some(picker) = &mut self.files.picker else {
            return false;
        };
        let editor = &self.tabs[self.active].editor;
        let front = self.palette.is_none() && self.choice.is_none() && !editor.helping();
        if picker.draw(frame, Some(&safe_text(editor.message())), front) {
            editor.message_drawn();
        }
        true
    }

    fn starts_with_picker(&self) -> bool {
        self.persistence
            .as_ref()
            .and_then(|state| state.settings.as_ref())
            .is_none_or(|settings| settings.starts_with_picker())
    }

    /// Whether `pica` on its own opens the picker or a blank page.
    pub(super) fn toggle_start(&mut self) {
        let on = !self.starts_with_picker();
        let settings = self.persistence.as_ref().map(|state| &state.settings);
        if !matches!(settings, Some(Some(_))) {
            self.editor_mut()
                .inform("Settings are not saved in this session");
            return;
        }
        self.editor_mut().inform(if on {
            "pica starts with the picker"
        } else {
            "pica starts with a blank page"
        });
        self.remember(|settings| settings.save_starts_with_picker(on));
    }
}

#[cfg(test)]
#[path = "files_tests.rs"]
mod tests;
