//! What is in front: the lists, the fields and the help sheet that take the
//! keys before the text does, and the few keys that work whatever is there.
//!
//! Each opens over what was in front before and gives way to it again when
//! Esc closes it. So a list opened over Find, or over the picker pica starts
//! with, never leaves the next letters to the document.
use super::{ChoiceMode, Intent, Workspace, bindings::Bound, palette::Command};
use crate::{keys, picker::Mode};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Frame;

/// What can be asked for from anywhere but a question.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Global {
    Commands,
    Line,
    Files,
    Text,
    New,
    Help,
    Quit,
}

impl Global {
    fn of(command: Command) -> Option<Self> {
        Some(match command {
            Command::GoToLine => Self::Line,
            Command::Open => Self::Files,
            Command::FindInFiles => Self::Text,
            Command::New => Self::New,
            Command::Help => Self::Help,
            Command::Quit => Self::Quit,
            _ => return None,
        })
    }
}

impl Workspace {
    /// Whether a list, Save As or the help sheet has the keys. Questions do
    /// not count: those take their answers and nothing else.
    pub(super) fn in_front(&self) -> bool {
        let editor = self.editor();
        self.offer.is_none()
            && self.pending.is_none()
            && (self.choice.is_some()
                || self.palette.is_some()
                || self.files.picker.is_some()
                || editor.helping()
                || editor.saving_as() && editor.question().is_none())
    }

    /// What `key` asks for wherever it is pressed, if anything. The user's
    /// own keys for these count too, and a key given another job does not.
    pub(super) fn global(&self, key: &KeyEvent) -> Option<Global> {
        let bound = (!self.synthetic)
            .then(|| self.bindings.lookup(key))
            .flatten();
        let (code, modifiers) = match bound {
            Some(Bound::Command(command)) => return Global::of(command),
            Some(Bound::Key(code, modifiers)) => (code, modifiers),
            Some(Bound::Nothing) => return None,
            // A Cmd key counts once it has become the key it stands for.
            None if keys::commanded(key) => return None,
            None => (key.code, key.modifiers),
        };
        let shift = modifiers.contains(KeyModifiers::SHIFT);
        let control = modifiers.contains(KeyModifiers::CONTROL);
        Some(match code {
            KeyCode::F(1) => Global::Help,
            KeyCode::F(2) if modifiers.is_empty() => Global::Commands,
            KeyCode::Char('e') if control => Global::Commands,
            KeyCode::Char('p') if control && shift => Global::Commands,
            KeyCode::Char('g' | 'l') if control => Global::Line,
            KeyCode::Char('p' | 'o') if control => Global::Files,
            KeyCode::Char('f') if control && shift => Global::Text,
            KeyCode::Char('n' | 't') if control => Global::New,
            KeyCode::Char('q') if control => Global::Quit,
            _ => return None,
        })
    }

    /// Do what a key asked for from a list, a field or the help sheet.
    pub(super) fn go(&mut self, global: Global) {
        if global == Global::Help {
            self.editor_mut().toggle_help();
            return;
        }
        let covered = self.editor().helping() || self.choice.is_some() || self.palette.is_some();
        self.editor_mut().close_help();
        self.cancel_choice();
        match global {
            Global::Commands | Global::Line => {
                let line_mode = global == Global::Line;
                match &mut self.palette {
                    Some(palette) if palette.line_mode == line_mode => palette.start_over(),
                    _ => self.open_palette(line_mode),
                }
            }
            Global::Files | Global::Text => {
                self.palette = None;
                let mode = if global == Global::Files {
                    Mode::Files
                } else {
                    Mode::Text
                };
                match &mut self.files.picker {
                    Some(picker) if covered => picker.switch(mode),
                    Some(picker) => picker.again(mode),
                    None => self.open_picker(mode),
                }
            }
            Global::New => {
                // pica starts with the picker over a new page already.
                let started = self.files.picker.is_some() && self.is_blank(self.active);
                self.palette = None;
                self.close_picker();
                if !started {
                    self.new_tab();
                }
            }
            Global::Quit => {
                self.palette = None;
                self.close_picker();
                self.request(Intent::Quit);
            }
            Global::Help => unreachable!("handled above"),
        }
    }

    /// Go to a place in the text, or to another tab: the picker, Find and
    /// Save As are done with.
    pub(super) fn leave_for_the_text(&mut self) {
        self.close_picker();
        self.editor_mut().deactivate();
    }

    /// Close a list of choices as Esc does, with whatever it was trying on,
    /// such as a theme, put back.
    pub(super) fn cancel_choice(&mut self) {
        if let Some(choice) = self.choice.take()
            && let ChoiceMode::Theme { original, .. } = choice.mode
        {
            self.editor_mut().set_theme(original);
        }
    }

    /// Run a command chosen from the list. One about pica itself, or one that
    /// only opens another list, leaves what the list was opened over as it
    /// is. Any other goes to the document: the picker and Save As close, and
    /// so does Find, unless the command is one that works beside it.
    pub(super) fn choose(&mut self, command: Command) {
        match Global::of(command) {
            Some(Global::Help) | None => self.palette = None,
            Some(global) => return self.go(global),
        }
        let apart = matches!(
            command,
            Command::Theme
                | Command::Guides
                | Command::Icons
                | Command::Indentation
                | Command::TabWidth
                | Command::Start
                | Command::Recover
                | Command::Documents
                | Command::Headings
                | Command::Help
        );
        let beside_find = matches!(
            command,
            Command::Find
                | Command::FindNext
                | Command::FindPrevious
                | Command::Replace
                | Command::Save
                | Command::Wrap
                | Command::Ruler
                | Command::Sidebar
        );
        if !apart {
            self.close_picker();
            if !beside_find || self.editor().saving_as() {
                self.editor_mut().deactivate();
            }
        }
        self.run_command(command);
    }

    /// Draw the lists that are open, and the help sheet over them all. Only
    /// the one in front shows a cursor.
    pub(super) fn draw_front(&mut self, frame: &mut Frame) {
        let helping = self.editor().helping();
        if let Some(palette) = &mut self.palette {
            palette.draw(frame, !helping && self.choice.is_none());
        }
        if let Some(choice) = &mut self.choice {
            choice.picker.draw(frame, !helping);
        }
        if helping {
            self.editor().draw_help(frame);
        }
    }
}

#[cfg(test)]
#[path = "front_tests.rs"]
mod tests;
