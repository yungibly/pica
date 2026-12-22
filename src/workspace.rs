//! Document workspace. Each tab owns its editor; clipboard and quit intent are session-wide.
#[cfg(test)]
mod answer_tests;
mod bindings;
mod files;
mod front;
mod kept;
#[cfg(test)]
mod kept_tests;
#[cfg(test)]
mod keys_tests;
#[cfg(test)]
mod link_tests;
mod links;
pub(crate) mod matching;
mod navigation;
mod palette;
mod persistence;
mod picker;
mod sidebar;
#[cfg(test)]
mod state_tests;
mod tabs;
use crate::recovery::Candidate;
use crate::theme::{Theme, current_theme};
pub(crate) use crate::ui::clipped;
use crate::{app::App, clipboard::Clipboard, keys, projection::safe_text};
use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use palette::{Action as PaletteAction, Command, Palette};
use persistence::Persistence;
use pica::editing::Indent;
use picker::{Action as ChoiceAction, Picker};
use ratatui::{
    Frame,
    layout::{Position, Rect},
    style::Modifier,
    text::{Line, Span},
};
use sidebar::{Sidebar, Target};
use std::time::{Duration, Instant};
use std::{
    io,
    path::{Component, Path, PathBuf},
    sync::mpsc::Receiver,
};

/// The platform's opener for web and mail addresses.
#[cfg(not(test))]
const OPENER: fn(&str) -> io::Result<()> = crate::opener::open;
/// Tests never start a browser: this stand-in refuses, and a test that
/// follows a web link installs its own.
#[cfg(test)]
const OPENER: fn(&str) -> io::Result<()> =
    |_| Err(io::Error::other("tests never start the opener"));

/// How long typing must pause before the outline may appear or disappear.
const OUTLINE_HOLD: Duration = Duration::from_millis(700);

/// After a key answers a question, another press of it this soon is the
/// same press, still held: longer than the wait before a held key starts to
/// repeat, which is 660 ms by default under X11 and less elsewhere.
const ANSWER_HOLD: Duration = Duration::from_millis(700);
/// Presses of one key closer together than this are a held key repeating.
const REPEAT_GAP: Duration = Duration::from_millis(200);

/// The key that last answered a question, while it may still be held down.
/// Most terminals report a held key as one press after another, and the
/// next press would answer the next question the same way, or be typed
/// into the document.
struct Answer {
    key: Held,
    /// When it answered.
    at: Instant,
    /// When it was last pressed, answering or swallowed.
    last: Instant,
}

/// A key as a held key repeats it: a letter in either case is one key, and
/// the same letter with Ctrl or Alt is another.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Held {
    code: KeyCode,
    chord: bool,
}

impl Held {
    fn of(key: &KeyEvent) -> Self {
        Self {
            code: match key.code {
                KeyCode::Char(c) => KeyCode::Char(c.to_lowercase().next().unwrap_or(c)),
                code => code,
            },
            chord: keys::chord(key),
        }
    }

    /// The only kinds of key a question takes as its answer.
    fn answers(self) -> bool {
        matches!(self.code, KeyCode::Char(_) | KeyCode::Enter) && !self.chord
    }
}

/// The answers to the unsaved-document question, and its greatest width.
const UNSAVED_KEYS: crate::ui::Keys = &[("Y", "Save ⏎"), ("N", "Discard"), ("Esc", "Cancel")];
const UNSAVED_WIDTH: u16 = 72;

struct Tab {
    editor: App,
    number: usize,
    // Retain the accepted identity while a directory is temporarily unavailable.
    // Resolving another tab must never depend on access to this tab's path.
    identity: Option<PathBuf>,
    /// Edits an earlier session kept for this file have not been looked for.
    unasked: bool,
    /// They are being looked for.
    asking: Option<Receiver<Vec<Candidate>>>,
}

impl Tab {
    fn new(editor: App, number: usize, identity: Option<PathBuf>) -> Self {
        Self {
            unasked: editor.path().is_some(),
            asking: None,
            editor,
            number,
            identity,
        }
    }

    fn refresh_identity(&mut self) {
        if let Some(path) = self.editor.path()
            && let Ok(identity) = path_identity(path)
        {
            self.identity = Some(identity);
        }
    }
}

/// One command-line argument to open, with an optional line and column.
pub enum Launch {
    Path(PathBuf, Option<(usize, usize)>),
    Piped(String, Option<(usize, usize)>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Intent {
    Close,
    Quit,
}

struct Pending {
    intent: Intent,
    remaining: Vec<usize>,
    /// The tabs, by number, whose edits the user chose to discard so far.
    /// Cancelling takes it back.
    discarded: Vec<usize>,
    saving: bool,
}

enum ChoiceMode {
    Theme {
        original: Theme,
        themes: Vec<Theme>,
    },
    Recovery {
        found: Vec<Candidate>,
    },
    Indent {
        choices: Vec<Option<Indent>>,
    },
    TabWidth {
        widths: Vec<usize>,
    },
    Documents {
        numbers: Vec<usize>,
    },
    Headings {
        number: usize,
        revision: u64,
        offsets: Vec<usize>,
    },
}
struct Choice {
    picker: Picker,
    mode: ChoiceMode,
}

pub struct Workspace {
    tabs: Vec<Tab>,
    active: usize,
    next_number: usize,
    clipboard: Clipboard,
    pending: Option<Pending>,
    files: files::Files,
    tab_hits: Vec<(Rect, tabs::Target)>,
    sidebar: Sidebar,
    palette: Option<Palette>,
    choice: Option<Choice>,
    offer: Option<kept::Offer>,
    persistence: Option<Persistence>,
    last_tick: Instant,
    /// When the last key that edits text was pressed, if nothing else has
    /// happened since.
    last_typed: Option<Instant>,
    area: Rect,
    layout_valid: bool,
    /// Whether the last frame drew the tab row. Without it, a lone
    /// document's text starts on the top row and takes its pointer events.
    header: bool,
    /// Whether Markdown opens live; an explicit switch is remembered.
    markdown_live: bool,
    /// Indent guides in code and source views, off until chosen.
    guides: bool,
    /// Word wrap, for every tab; on until switched off.
    wrap: bool,
    /// Hands a web or mail address to the platform's opener.
    opener: fn(&str) -> io::Result<()>,
    /// The user's own keys, from `keys.conf`.
    bindings: bindings::Bindings,
    /// The key that just answered a question, until it stops repeating.
    answered: Option<Answer>,
    /// The last press of the button on a list: when, and on which cell.
    list_press: Option<(Instant, (u16, u16))>,
    /// A key sent by a command or a binding, which bindings leave alone.
    synthetic: bool,
    pub should_exit: bool,
}

impl Workspace {
    pub fn open(path: Option<PathBuf>) -> io::Result<Self> {
        let identity = path.as_deref().map(path_identity).transpose()?;
        Ok(Self {
            tabs: vec![Tab::new(App::open(path)?, 1, identity)],
            active: 0,
            next_number: 2,
            clipboard: Clipboard::internal(),
            pending: None,
            files: files::Files::default(),
            tab_hits: vec![],
            sidebar: Sidebar::default(),
            palette: None,
            choice: None,
            offer: None,
            persistence: None,
            last_tick: Instant::now(),
            last_typed: None,
            bindings: bindings::Bindings::default(),
            answered: None,
            list_press: None,
            synthetic: false,
            area: Rect::new(0, 0, 80, 24),
            layout_valid: false,
            header: false,
            markdown_live: true,
            guides: false,
            wrap: true,
            opener: OPENER,
            should_exit: false,
        })
    }

    /// Open Markdown in the view the user last chose.
    fn adopt_view(&mut self) {
        let live = self.markdown_live;
        let editor = self.editor_mut();
        if editor.is_markdown() && !live {
            editor.live = false;
        }
    }

    /// Open command-line arguments in order, the first one active. Files at
    /// the same path share one tab; a folder is where the picker will look;
    /// piped text becomes an unsaved buffer. Positions are 1-based line and column.
    pub fn launch(items: Vec<Launch>) -> io::Result<Self> {
        let mut workspace = Self::open(None)?;
        workspace.tabs.clear();
        workspace.next_number = 1;
        let mut directory = None;
        for item in items {
            let (editor, identity, position) = match item {
                Launch::Path(path, _) if path.is_dir() => {
                    directory = Some(path);
                    continue;
                }
                Launch::Path(path, position) => {
                    let context = |error: io::Error| {
                        io::Error::new(
                            error.kind(),
                            format!(
                                "{}: {}",
                                safe_text(&path.display().to_string()),
                                crate::file_io::explain(&error)
                            ),
                        )
                    };
                    let identity = path_identity(&path).map_err(context)?;
                    if let Some(tab) = workspace
                        .tabs
                        .iter_mut()
                        .find(|tab| tab.identity.as_ref() == Some(&identity))
                    {
                        if let Some((line, column)) = position {
                            tab.editor.go_to(line, column);
                        }
                        continue;
                    }
                    let editor =
                        App::open_bounded(path.clone(), 8 * 1024 * 1024).map_err(context)?;
                    (editor, Some(identity), position)
                }
                Launch::Piped(text, position) => (App::piped(text), None, position),
            };
            let mut tab = Tab::new(editor, workspace.next_number, identity);
            if let Some((line, column)) = position {
                tab.editor.go_to(line, column);
            }
            workspace.next_number += 1;
            workspace.tabs.push(tab);
        }
        if workspace.tabs.is_empty() {
            workspace
                .tabs
                .push(Tab::new(App::open(None)?, workspace.next_number, None));
            workspace.next_number += 1;
        }
        if let Some(directory) = directory {
            workspace.files.give(&directory);
        }
        Ok(workspace)
    }

    /// `--source`: every Markdown tab starts with its source visible.
    pub fn show_source(&mut self) {
        for tab in &mut self.tabs {
            tab.editor.live = false;
        }
    }

    pub fn editor(&self) -> &App {
        &self.tabs[self.active].editor
    }
    pub fn editor_mut(&mut self) -> &mut App {
        &mut self.tabs[self.active].editor
    }

    pub fn enable_system_clipboard(&mut self) {
        self.tabs[self.active]
            .editor
            .enable_workspace_clipboard(&mut self.clipboard);
    }

    fn switch(&mut self, index: usize) {
        if index == self.active {
            return;
        }
        self.editor_mut().deactivate();
        let query = self.editor().last_query().to_owned();
        self.active = index;
        self.editor_mut().set_last_query(&query);
        self.sidebar.selected = 0;
        self.tab_hits.clear();
        self.sidebar.invalidate();
    }

    fn new_tab(&mut self) {
        self.add_tab(App::open(None).expect("empty document"), None);
        self.adopt_view();
    }

    /// Put `editor` in a tab of its own, in front. Edits kept for its file
    /// are asked about from there: see `offer_kept`.
    fn add_tab(&mut self, mut editor: App, identity: Option<PathBuf>) {
        self.editor_mut().deactivate();
        editor.set_last_query(self.editor().last_query());
        self.tabs.push(Tab::new(editor, self.next_number, identity));
        self.next_number += 1;
        self.active = self.tabs.len() - 1;
        self.sidebar.selected = 0;
        self.tab_hits.clear();
        self.sidebar.invalidate();
    }

    fn open_path(&mut self, path: PathBuf) -> io::Result<()> {
        if let Some(index) = self.same_open_path(&path, None)? {
            self.switch(index);
            self.note_opened(&path_identity(&path)?);
            return Ok(());
        }
        let editor = App::open_bounded(path, 8 * 1024 * 1024)?;
        let identity = editor.path().map(path_identity).transpose()?;
        if let Some(identity) = &identity {
            self.note_opened(identity);
        }
        self.add_tab(editor, identity);
        self.adopt_view();
        Ok(())
    }

    fn request(&mut self, intent: Intent) {
        // Whether there is anything to ask about depends on it.
        if intent == Intent::Close {
            self.editor_mut().finish_saving();
        } else {
            for tab in &mut self.tabs {
                tab.editor.finish_saving();
            }
        }
        // Esc at the question goes back to Find, but not to Save As.
        if self.editor().saving_as() {
            self.editor_mut().deactivate();
        } else {
            self.editor_mut().pause();
        }
        let remaining = if intent == Intent::Close {
            vec![self.active]
        } else {
            self.tabs
                .iter()
                .enumerate()
                .filter_map(|(i, tab)| tab.editor.document.is_dirty().then_some(i))
                .collect()
        };
        self.pending = Some(Pending {
            intent,
            remaining,
            discarded: vec![],
            saving: false,
        });
        self.advance(false);
    }

    fn advance(&mut self, accepted: bool) {
        if accepted && !self.editor().document.is_dirty() {
            self.clear_recovery(self.tabs[self.active].number);
        }
        let Some(mut pending) = self.pending.take() else {
            return;
        };
        if accepted && !pending.remaining.is_empty() {
            pending.remaining.remove(0);
            if self.editor().document.is_dirty() {
                pending.discarded.push(self.tabs[self.active].number);
            }
        }
        if pending.intent == Intent::Close {
            if accepted || !self.editor().document.is_dirty() {
                self.close_active();
                return;
            }
        } else if pending.remaining.is_empty() {
            self.should_exit = true;
            return;
        }
        if let Some(&index) = pending.remaining.first() {
            self.switch(index);
        }
        pending.saving = false;
        self.pending = Some(pending);
    }

    /// Close the active tab. Closing the last one quits.
    fn close_active(&mut self) {
        self.clear_recovery(self.tabs[self.active].number);
        if self.tabs.len() == 1 {
            self.should_exit = true;
            return;
        }
        self.editor_mut().deactivate();
        let closed = self.tabs.remove(self.active);
        self.active = self.active.min(self.tabs.len() - 1);
        self.editor_mut().set_last_query(closed.editor.last_query());
        self.tab_hits.clear();
        self.sidebar.invalidate();
    }

    fn same_open_path(&mut self, path: &Path, except: Option<usize>) -> io::Result<Option<usize>> {
        let target = path_identity(path)?;
        for (index, tab) in self.tabs.iter_mut().enumerate() {
            if Some(index) == except {
                continue;
            }
            tab.refresh_identity();
            if tab.identity.as_ref() == Some(&target) {
                return Ok(Some(index));
            }
        }
        Ok(None)
    }

    fn check_save_target(&mut self, event: &Event) -> bool {
        if !matches!(event, Event::Key(key) if key.kind != KeyEventKind::Release && key.code == KeyCode::Enter)
        {
            return true;
        }
        let Some(path) = self.editor().pending_save_path() else {
            return true;
        };
        match self.same_open_path(&path, Some(self.active)) {
            Ok(None) => true,
            Ok(Some(_)) => {
                self.editor_mut()
                    .save_as_problem("That path is open in another tab. Choose another name.");
                false
            }
            Err(error) => {
                let problem = crate::file_io::explain(&error);
                self.editor_mut().save_as_problem(problem);
                false
            }
        }
    }

    /// Whether the outline has anything to say about the active document:
    /// the user asked for it, the window has room, and the document is
    /// Markdown that is analyzed (not in large-file mode).
    fn outline_wanted(&self) -> bool {
        self.sidebar.wanted(self.area) && self.editor().markdown_analysis()
    }

    /// Whether the user is in a run of typing, which holds the outline as
    /// it is.
    fn typing(&self) -> bool {
        self.last_typed
            .is_some_and(|at| at.elapsed() < OUTLINE_HOLD)
    }

    /// Bring the outline up to date and decide whether it is drawn: only
    /// for a Markdown document that has a heading.
    fn update_outline(&mut self) -> bool {
        self.refresh_outline(false);
        let (wanted, typing) = (self.outline_wanted(), self.typing());
        let number = self.tabs[self.active].number;
        let shown = self.sidebar.settle(number, wanted, typing);
        if !shown {
            self.sidebar.focused = false;
        }
        shown
    }

    /// Headings for the outline, from the editor's own analysis. Large
    /// files have none unless `requested`, as by the heading picker, which
    /// parses them once; an unwanted outline is not refreshed.
    fn refresh_outline(&mut self, requested: bool) {
        let wanted = self.outline_wanted();
        let tab = &mut self.tabs[self.active];
        if !requested && !wanted {
            // Forget the outline rather than keep one for another revision.
            self.sidebar.headings.clear();
            self.sidebar.key = None;
            return;
        }
        let markdown = if requested {
            tab.editor.is_markdown()
        } else {
            tab.editor.markdown_analysis()
        };
        let (number, revision) = (tab.number, tab.editor.document.revision());
        let editor = &mut tab.editor;
        self.sidebar.refresh(number, revision, markdown, || {
            if let Some(outline) = editor.outline() {
                return outline
                    .iter()
                    .map(|entry| sidebar::Heading {
                        title: entry.title.clone(),
                        level: entry.level,
                        offset: entry.offset,
                    })
                    .collect();
            }
            sidebar::headings(editor.document.text())
        });
    }

    fn open_palette(&mut self, line_mode: bool) {
        self.editor_mut().pause();
        self.sidebar.focused = false;
        let markdown = self.editor().is_markdown();
        self.palette = Some(Palette::new(line_mode, markdown, &self.bindings));
        self.tab_hits.clear();
        self.sidebar.invalidate();
    }

    fn activate_sidebar(&mut self, target: Target) {
        match target {
            Target::Heading(index) => {
                if let Some(heading) = self.sidebar.headings.get(index) {
                    let offset = heading.offset;
                    self.editor_mut().jump_to_source(offset);
                }
            }
        }
        self.sidebar.focused = false;
        self.sidebar.invalidate();
    }

    /// Turn the outline preference on or off; with `focus`, a visible
    /// outline takes the keyboard instead. The outline only shows where it
    /// has something to show, so a change with nothing to see says why.
    fn toggle_sidebar(&mut self, focus: bool) {
        // An explicit choice takes effect at once, typing or not.
        self.last_typed = None;
        let visible = self.update_outline();
        if focus && visible && !self.sidebar.focused {
            self.editor_mut().deactivate();
            self.sidebar.focused = true;
            self.sidebar.selected = 0;
        } else {
            let on = !self.sidebar.preference.unwrap_or(false);
            self.sidebar.preference = Some(on);
            self.layout_valid = false;
            let shown = self.update_outline();
            self.sidebar.focused = focus && shown;
            let notice = if !on {
                (!visible).then_some("Outline off")
            } else if shown {
                None
            } else if !self.sidebar.wanted(self.area) {
                Some("Outline on · the window is too narrow")
            } else if !self.editor().markdown_analysis() {
                Some("Outline on · for Markdown with headings")
            } else {
                Some("Outline on · no headings yet")
            };
            if let Some(notice) = notice {
                self.editor_mut().inform(notice);
            }
            self.persist_sidebar();
        }
        if self.sidebar.focused {
            self.editor_mut().deactivate();
            self.refresh_outline(false);
            let caret = self.editor().document.selection().head;
            self.sidebar.select_current(caret);
        }
        self.sidebar.invalidate();
    }

    /// `--no-wrap`: start with word wrap off, whatever was remembered.
    pub fn set_wrap(&mut self, on: bool) {
        self.wrap = on;
    }

    /// Alt+Z: word wrap on or off, for every tab, and remembered. Rendered
    /// Markdown always wraps, so there the notice says where it applies.
    fn toggle_wrap(&mut self) {
        self.wrap = !self.wrap;
        let notice = match (self.wrap, self.editor().live_view()) {
            (true, _) => "Word wrap on",
            (false, false) => "Word wrap off",
            (false, true) => "Word wrap off · the live view always wraps",
        };
        let wrap = self.wrap;
        let editor = self.editor_mut();
        editor.wrap = wrap;
        editor.inform(notice);
        self.persist_wrap();
    }

    fn run_command(&mut self, command: Command) {
        self.palette = None;
        self.sidebar.focused = false;
        let (code, modifiers) = match command {
            Command::New => {
                self.new_tab();
                return;
            }
            Command::Open => {
                self.open_files();
                return;
            }
            Command::FindInFiles => {
                self.open_text_search();
                return;
            }
            Command::Save => (KeyCode::Char('s'), KeyModifiers::CONTROL),
            Command::SaveAs => (KeyCode::F(4), KeyModifiers::NONE),
            Command::Close => {
                self.request(Intent::Close);
                return;
            }
            Command::Find => (KeyCode::Char('f'), KeyModifiers::CONTROL),
            Command::FindNext => (KeyCode::F(3), KeyModifiers::NONE),
            Command::FindPrevious => (KeyCode::F(3), KeyModifiers::SHIFT),
            Command::Replace => {
                // Ctrl+R inside Find expands it to Replace.
                self.send(KeyCode::Char('f'), KeyModifiers::CONTROL);
                (KeyCode::Char('r'), KeyModifiers::CONTROL)
            }
            Command::View => (KeyCode::F(6), KeyModifiers::NONE),
            Command::Ruler => {
                self.editor_mut().toggle_ruler();
                return;
            }
            Command::Wrap => (KeyCode::Char('z'), KeyModifiers::ALT),
            Command::OpenLink => (KeyCode::Char('l'), KeyModifiers::ALT),
            Command::Sidebar => {
                self.toggle_sidebar(false);
                return;
            }
            Command::NextTab => (KeyCode::Char('.'), KeyModifiers::ALT),
            Command::PreviousTab => (KeyCode::Char(','), KeyModifiers::ALT),
            Command::GoToLine => {
                self.open_palette(true);
                return;
            }
            Command::Documents => {
                self.open_documents();
                return;
            }
            Command::Headings => {
                self.open_headings();
                return;
            }
            Command::Help => (KeyCode::F(1), KeyModifiers::NONE),
            Command::Quit => {
                self.request(Intent::Quit);
                return;
            }
            Command::Undo => (KeyCode::Char('z'), KeyModifiers::CONTROL),
            Command::Redo => (KeyCode::Char('y'), KeyModifiers::CONTROL),
            Command::CutLine => (KeyCode::Char('k'), KeyModifiers::CONTROL),
            Command::Duplicate => (KeyCode::Char('d'), KeyModifiers::CONTROL),
            Command::Comment => (KeyCode::Char('/'), KeyModifiers::ALT),
            Command::Bold => (KeyCode::Char('b'), KeyModifiers::CONTROL),
            Command::Italic => (KeyCode::Char('i'), KeyModifiers::ALT),
            Command::InlineCode => (KeyCode::Char('`'), KeyModifiers::ALT),
            Command::Task => (KeyCode::Char('t'), KeyModifiers::ALT),
            Command::Indent => (KeyCode::Char(']'), KeyModifiers::CONTROL),
            Command::Outdent => (KeyCode::Char('['), KeyModifiers::CONTROL),
            Command::MoveUp => (KeyCode::Up, KeyModifiers::ALT),
            Command::MoveDown => (KeyCode::Down, KeyModifiers::ALT),
            Command::DuplicateUp => (KeyCode::Up, KeyModifiers::ALT | KeyModifiers::SHIFT),
            Command::DuplicateDown => (KeyCode::Down, KeyModifiers::ALT | KeyModifiers::SHIFT),
            Command::Theme => {
                self.open_themes();
                return;
            }
            Command::Guides => {
                self.guides = !self.guides;
                self.persist_guides();
                return;
            }
            Command::Indentation => {
                self.open_indentation();
                return;
            }
            Command::TabWidth => {
                self.open_tab_width();
                return;
            }
            Command::Icons => {
                let next = match crate::icons::current() {
                    crate::icons::IconSet::Plain => crate::icons::IconSet::Nerd,
                    crate::icons::IconSet::Nerd => crate::icons::IconSet::Plain,
                };
                crate::icons::set(next);
                self.persist_icons();
                self.layout_valid = false;
                return;
            }
            Command::Reload => (KeyCode::F(5), KeyModifiers::NONE),
            Command::Recover => {
                self.open_recovery();
                return;
            }
            Command::Start => {
                self.toggle_start();
                return;
            }
        };
        self.send(code, modifiers);
    }

    /// Act on a key with its default meaning, whatever the user has bound.
    fn send(&mut self, code: KeyCode, modifiers: KeyModifiers) {
        let outer = std::mem::replace(&mut self.synthetic, true);
        self.dispatch(Event::Key(KeyEvent::new(code, modifiers)));
        self.synthetic = outer;
    }

    fn open_themes(&mut self) {
        self.editor_mut().pause();
        let themes: Vec<_> = Theme::choices().collect();
        let original = current_theme();
        let selected = themes
            .iter()
            .position(|theme| *theme == original)
            .unwrap_or(0);
        let entries = themes
            .iter()
            .map(|theme| {
                (
                    theme.name().to_owned(),
                    if *theme == Theme::Terminal {
                        "Your colors"
                    } else if theme.is_dark() {
                        "Dark"
                    } else {
                        "Light"
                    }
                    .to_owned(),
                )
            })
            .collect();
        self.choice = Some(Choice {
            picker: Picker::new(
                "Themes",
                "↑↓ preview · ⏎ apply · esc cancel",
                entries,
                selected,
            ),
            mode: ChoiceMode::Theme { original, themes },
        });
        self.tab_hits.clear();
        self.sidebar.invalidate();
    }

    /// Choose what Tab inserts: each file's own indentation, or one style
    /// everywhere.
    fn open_indentation(&mut self) {
        self.editor_mut().pause();
        let choices = vec![
            None,
            Some(Indent::Tabs),
            Some(Indent::Spaces(2)),
            Some(Indent::Spaces(4)),
            Some(Indent::Spaces(8)),
        ];
        let current = crate::app::indent_preference();
        let here = crate::app::indent_name(self.editor().file_indent());
        let entries = choices
            .iter()
            .map(|choice| match choice {
                None => ("Follow each file".to_owned(), format!("{here} here")),
                Some(indent) => {
                    let name = crate::app::indent_name(*indent);
                    let mut name: Vec<char> = name.chars().collect();
                    name[0] = name[0].to_ascii_uppercase();
                    (name.into_iter().collect(), "Every file".to_owned())
                }
            })
            .collect();
        let selected = choices
            .iter()
            .position(|choice| *choice == current)
            .unwrap_or(0);
        self.choice = Some(Choice {
            picker: Picker::new(
                "Indentation",
                "↑↓ select · ⏎ apply · esc cancel",
                entries,
                selected,
            ),
            mode: ChoiceMode::Indent { choices },
        });
        self.tab_hits.clear();
        self.sidebar.invalidate();
    }

    /// Choose how many columns a tab character spans in every view.
    fn open_tab_width(&mut self) {
        self.editor_mut().pause();
        let widths = vec![2, 4, 8];
        let current = pica::editing::tab_width();
        let entries = widths
            .iter()
            .map(|width| (format!("{width} columns"), String::new()))
            .collect();
        let selected = widths
            .iter()
            .position(|width| *width == current)
            .unwrap_or(1);
        self.choice = Some(Choice {
            picker: Picker::new(
                "Tab width",
                "↑↓ select · ⏎ apply · esc cancel",
                entries,
                selected,
            ),
            mode: ChoiceMode::TabWidth { widths },
        });
        self.tab_hits.clear();
        self.sidebar.invalidate();
    }

    fn handle_choice(&mut self, event: Event) {
        let mut choice = self.choice.take().expect("open picker");
        match choice.picker.handle(event, &mut self.clipboard) {
            ChoiceAction::Cancel => {
                self.choice = Some(choice);
                self.cancel_choice();
            }
            ChoiceAction::Accept(index) => match choice.mode {
                ChoiceMode::Theme { themes, .. } => {
                    if let Some(theme) = themes.get(index) {
                        self.editor_mut().set_theme(*theme);
                        self.persist_theme(*theme);
                    }
                }
                ChoiceMode::Recovery { mut found } => {
                    if index < found.len() {
                        self.leave_for_the_text();
                        self.recover(found.swap_remove(index));
                    }
                }
                ChoiceMode::Indent { choices } => {
                    if let Some(choice) = choices.get(index) {
                        crate::app::set_indent_preference(*choice);
                        let editor = self.editor_mut();
                        let name = crate::app::indent_name(editor.indent());
                        editor.inform(match choice {
                            None => format!("Tab follows each file · {name} here"),
                            Some(_) => format!("Tab inserts {name}"),
                        });
                        self.persist_indent();
                    }
                }
                ChoiceMode::TabWidth { widths } => {
                    if let Some(width) = widths.get(index) {
                        pica::editing::set_tab_width(*width);
                        self.editor_mut().inform(format!("Tab width {width}"));
                        self.persist_tab_width();
                    }
                }
                ChoiceMode::Documents { numbers } => {
                    if let Some(number) = numbers.get(index)
                        && let Some(target) = self.tabs.iter().position(|tab| tab.number == *number)
                    {
                        self.leave_for_the_text();
                        self.switch(target);
                    }
                }
                ChoiceMode::Headings {
                    number,
                    revision,
                    offsets,
                } => {
                    if self.tabs[self.active].number == number
                        && self.editor().document.revision() == revision
                    {
                        if let Some(&offset) = offsets.get(index) {
                            self.leave_for_the_text();
                            self.editor_mut().jump_to_source(offset);
                        }
                    } else {
                        self.editor_mut().inform("The headings changed; try again");
                    }
                }
            },
            ChoiceAction::Preview(index) => {
                if let ChoiceMode::Theme { themes, .. } = &choice.mode
                    && let Some(theme) = themes.get(index)
                {
                    self.editor_mut().set_theme(*theme);
                }
                self.choice = Some(choice);
            }
            ChoiceAction::Notice(notice) => {
                self.editor_mut().inform(notice);
                self.choice = Some(choice);
            }
            ChoiceAction::None => self.choice = Some(choice),
        }
    }

    pub fn handle_event(&mut self, event: Event) {
        self.handle_event_at(event, Instant::now);
    }

    /// The question waiting for a one-key answer, told apart from the next
    /// one: its kind, the tab it is about, and how many tabs are left to ask.
    fn question(&self) -> Option<(u8, usize, usize)> {
        let tab = self.tabs[self.active].number;
        if self.offer.is_some() {
            return Some((u8::MAX, tab, 0));
        }
        match self.pending.as_ref().filter(|pending| !pending.saving) {
            Some(pending) => Some((0, tab, pending.remaining.len())),
            None => self.editor().question().map(|kind| (kind, tab, 0)),
        }
    }

    /// Time passes, as between one deliberate answer and the next.
    #[cfg(test)]
    pub(crate) fn beat(&mut self) {
        if let Some(answer) = &mut self.answered {
            answer.at -= ANSWER_HOLD * 2;
            answer.last -= ANSWER_HOLD * 2;
        }
    }

    /// Handle an event, reading the time from `clock`.
    ///
    /// A key that answers a question is not taken again while it is held.
    /// Without this, holding N at "Quit pica" discards every unsaved tab in
    /// turn, and a Y held a moment too long at "Replace file?" goes on to
    /// type into the document. Further presses of the answering key are
    /// dropped, wherever they would go, for `ANSWER_HOLD` after the answer
    /// and for as long as they keep coming `REPEAT_GAP` apart. Any other
    /// key, or a pause, ends that; so answering several questions with one
    /// key takes a beat between them.
    ///
    /// One click chooses in every list, and people double click all the same.
    /// The second press is dropped, so that it does not move the caret of the
    /// file the first one opened, or choose in the folder it went into.
    pub(crate) fn handle_event_at(&mut self, event: Event, mut clock: impl FnMut() -> Instant) {
        if matches!(event, Event::Key(key) if key.kind == KeyEventKind::Release) {
            return;
        }
        let now = clock();
        let clicked = match &event {
            Event::Mouse(mouse) if mouse.kind == MouseEventKind::Down(MouseButton::Left) => {
                Some((mouse.column, mouse.row))
            }
            _ => None,
        };
        // Before it could answer a question the first press brought up.
        if let (Some(cell), Some((at, same))) = (clicked, self.list_press)
            && cell == same
            && now.saturating_duration_since(at) <= crate::app::MULTI_CLICK
        {
            return;
        }
        let on_list = clicked.filter(|_| {
            self.choice.is_some() || self.palette.is_some() || self.files.picker.is_some()
        });
        // A click on an answer, or on another key a dialog shows, is that key.
        let event = match event {
            Event::Mouse(mouse) => match self.dialog_key_at(&mouse) {
                Some(code) => Event::Key(KeyEvent::new(code, KeyModifiers::NONE)),
                None => Event::Mouse(mouse),
            },
            event => event,
        };
        // Keys a command or a binding sends are not presses.
        let pressed = match &event {
            Event::Key(key) if !self.synthetic => Some(Held::of(key)),
            _ => None,
        };
        if let (Some(key), Some(answer)) = (pressed, &mut self.answered) {
            let held = now.saturating_duration_since(answer.at) < ANSWER_HOLD
                || now.saturating_duration_since(answer.last) < REPEAT_GAP;
            if answer.key == key && held {
                answer.last = now;
                return;
            }
            self.answered = None;
        }
        let asked = self.question();
        self.dispatch(event);
        if clicked.is_some() || pressed.is_some() {
            // Opening a file can take longer than the second press.
            self.list_press = on_list.map(|cell| (clock(), cell));
        }
        // The key that brought a question up has not read it. One that made a
        // question go away, or give way to the next one, has answered.
        if let Some(key) = pressed
            && self.question() != asked
            && (asked.is_none() || key.answers())
        {
            // Acting on an answer can take a while, a save to a slow disk
            // most of all, and the presses that queued up behind it arrive
            // together when it is done. The hold counts from there.
            let done = clock();
            self.answered = Some(Answer {
                key,
                at: done,
                last: done,
            });
        }
        self.offer_kept();
    }

    /// Take no more presses of `code` until it is let go.
    fn hold(&mut self, code: KeyCode) {
        let now = Instant::now();
        self.answered = Some(Answer {
            key: Held { code, chord: false },
            at: now,
            last: now,
        });
    }

    /// The key a click stands for, when it is on one a dialog shows.
    fn dialog_key_at(&self, mouse: &MouseEvent) -> Option<KeyCode> {
        if mouse.kind != MouseEventKind::Down(MouseButton::Left) || !self.layout_valid {
            return None;
        }
        let at = Position::new(mouse.column, mouse.row);
        if self.choice.is_some() || self.palette.is_some() || self.files.picker.is_some() {
            None
        } else if self.offer.is_some() {
            self.offer_key_at(at)
        } else if let Some(body) = self.unsaved_question() {
            crate::ui::answer_at(self.area, &body, UNSAVED_KEYS, UNSAVED_WIDTH, at)
        } else {
            self.editor().dialog_key_at(self.area, at)
        }
    }

    /// Whether the user's own keys count now: wherever commands are
    /// available, so not in the palette, pickers or prompts.
    fn takes_bindings(&self) -> bool {
        !self.synthetic
            && self.choice.is_none()
            && self.palette.is_none()
            && self.files.picker.is_none()
            && self.pending.is_none()
            && self.offer.is_none()
            && !self.editor().helping()
            && self.editor().workspace_commands_allowed()
    }

    fn dispatch(&mut self, event: Event) {
        let event = match event {
            Event::Key(key) => Event::Key(keys::normalized(key)),
            event => event,
        };
        let global = match &event {
            Event::Key(key) if self.in_front() => self.global(key),
            _ => None,
        };
        // Past this point no key is held with Cmd, except one the user bound:
        // it has become the key that does its job, or it does nothing.
        if let Event::Key(key) = &event
            && keys::commanded(key)
            && global.is_none()
            && !(self.takes_bindings() && self.bindings.lookup(key).is_some())
        {
            if key.kind != KeyEventKind::Release
                && let Some((code, modifiers)) = keys::from_command(key)
            {
                self.send(code, modifiers);
            }
            return;
        }
        // Workspace commands may return without reaching App, including a tab
        // switch to the already active tab. They still end a typing transaction.
        let typing = matches!(&event, Event::Key(key) if keys::edits_one(key));
        if !typing {
            self.editor_mut().document.break_undo_group();
        }
        // A notice lasts until the next keypress, paste or click, including
        // the ones the workspace handles without the editor seeing them.
        if matches!(&event, Event::Key(_))
            || matches!(&event, Event::Paste(text) if !text.is_empty())
            || matches!(&event, Event::Mouse(mouse) if mouse.kind == MouseEventKind::Down(MouseButton::Left))
        {
            self.editor_mut().clear_message_on_input();
        }
        // Keys that edit the document's text hold the outline as it is.
        if let Event::Key(key) = &event {
            let edits = !keys::chord(key)
                && matches!(
                    key.code,
                    KeyCode::Char(_)
                        | KeyCode::Enter
                        | KeyCode::Backspace
                        | KeyCode::Delete
                        | KeyCode::Tab
                )
                && self.files.picker.is_none()
                && self.palette.is_none()
                && self.choice.is_none()
                && self.pending.is_none()
                && !self.sidebar.focused;
            self.last_typed = edits.then(Instant::now);
        } else if !matches!(
            &event,
            Event::Mouse(mouse) if mouse.kind != MouseEventKind::Down(MouseButton::Left)
        ) {
            self.last_typed = None;
        }
        if let Event::Resize(width, height) = &event {
            self.area = Rect::new(0, 0, *width, *height);
            self.layout_valid = false;
            self.tab_hits.clear();
            self.sidebar.invalidate();
            if !self.sidebar.wanted(self.area) {
                self.sidebar.focused = false;
            }
        }
        if matches!(event, Event::Mouse(_)) && !self.layout_valid {
            return;
        }
        if let Some(global) = global {
            self.go(global);
            return;
        }
        if self.editor().helping() && !matches!(event, Event::Resize(..)) {
            self.forward(event);
            return;
        }
        if self.choice.is_some() {
            self.handle_choice(event);
            return;
        }
        if let Some(palette) = &mut self.palette {
            match palette.handle(event, &mut self.clipboard) {
                PaletteAction::Close => self.palette = None,
                PaletteAction::Command(command) => self.choose(command),
                PaletteAction::Line(line, column) => {
                    self.palette = None;
                    self.leave_for_the_text();
                    self.editor_mut().go_to(line, column);
                }
                PaletteAction::Notice(notice) => self.editor_mut().inform(notice),
                PaletteAction::None => {}
            }
            return;
        }
        if self.files.picker.is_some() {
            self.picker_event(event);
            return;
        }
        if self.offer.is_some() {
            self.answer_offer(event);
            return;
        }
        if let Some(body) = self.unsaved_question() {
            // The same rule the question is drawn by: while any of it would
            // be cut off, Esc is the only key that does anything.
            let whole = crate::ui::question_fits(self.area, &body, UNSAVED_KEYS, UNSAVED_WIDTH);
            if !whole && matches!(&event, Event::Key(key) if key.code != KeyCode::Esc) {
                return;
            }
            if let Event::Key(key) = event {
                match crate::ui::answer(&key, UNSAVED_KEYS) {
                    _ if key.code == KeyCode::Esc => {
                        self.pending = None;
                    }
                    Some('n') => self.advance(true),
                    Some('y') => {
                        self.editor_mut().save_for_workspace();
                        if !self.editor().document.is_dirty() {
                            self.advance(true);
                        } else if self.editor().saving_as() {
                            self.pending.as_mut().unwrap().saving = true;
                        } else {
                            self.pending = None;
                        }
                    }
                    _ => {}
                }
            } else if matches!(event, Event::Resize(..)) {
                self.tab_hits.clear();
                self.sidebar.invalidate();
                self.forward(event);
            }
            return;
        }
        if self.pending.as_ref().is_some_and(|pending| pending.saving) {
            if !self.check_save_target(&event) {
                return;
            }
            self.forward(event);
            if !self.editor().document.is_dirty() {
                self.advance(true);
            } else if !self.editor().saving_as() {
                self.pending = None;
            }
            return;
        }
        if self.editor().has_modal() && matches!(&event, Event::Mouse(_)) {
            self.forward(event);
            return;
        }
        // The user's own keys come before the defaults.
        if self.takes_bindings()
            && let Event::Key(key) = &event
            && let Some(bound) = self.bindings.lookup(key)
        {
            match bound {
                bindings::Bound::Command(command) => self.run_command(command),
                bindings::Bound::Key(code, modifiers) => self.send(code, modifiers),
                bindings::Bound::Nothing => {}
            }
            return;
        }
        if self.editor().workspace_commands_allowed() {
            if let Event::Key(key) = &event {
                let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
                let alt = key.modifiers.contains(KeyModifiers::ALT);
                let shift = key.modifiers.contains(KeyModifiers::SHIFT);
                match key.code {
                    KeyCode::F(2) if key.modifiers.is_empty() => {
                        self.open_palette(false);
                        return;
                    }
                    KeyCode::Char('p') if ctrl && shift => {
                        self.open_palette(false);
                        return;
                    }
                    KeyCode::Char('e') if ctrl => {
                        self.open_palette(false);
                        return;
                    }
                    KeyCode::Char('g' | 'l') if ctrl => {
                        self.open_palette(true);
                        return;
                    }
                    KeyCode::F(9) if key.modifiers.is_empty() => {
                        self.toggle_sidebar(true);
                        return;
                    }
                    KeyCode::F(10) if key.modifiers.is_empty() => {
                        self.open_documents();
                        return;
                    }
                    KeyCode::F(11) if key.modifiers.is_empty() => {
                        self.open_headings();
                        return;
                    }
                    _ => {}
                }
                if self.sidebar.focused {
                    self.refresh_outline(false);
                    match key.code {
                        KeyCode::Esc | KeyCode::Tab => {
                            self.sidebar.focused = false;
                            return;
                        }
                        KeyCode::Up => {
                            self.sidebar.move_selection(-1);
                            return;
                        }
                        KeyCode::Down => {
                            self.sidebar.move_selection(1);
                            return;
                        }
                        KeyCode::Home => {
                            self.sidebar.selected = 0;
                            return;
                        }
                        KeyCode::End => {
                            self.sidebar.selected = self.sidebar.headings.len().saturating_sub(1);
                            return;
                        }
                        KeyCode::Enter => {
                            if let Some(target) = self.sidebar.target() {
                                self.activate_sidebar(target);
                            }
                            return;
                        }
                        _ if !ctrl && !alt && !matches!(key.code, KeyCode::F(_)) => return,
                        _ => self.sidebar.focused = false,
                    }
                }
                match key.code {
                    KeyCode::Char('n' | 't') if ctrl => {
                        self.new_tab();
                        return;
                    }
                    KeyCode::Char('o' | 'p') if ctrl => {
                        self.open_files();
                        return;
                    }
                    KeyCode::Char('f') if ctrl && shift => {
                        self.open_text_search();
                        return;
                    }
                    // pica quits after the last tab.
                    KeyCode::Char('w') if ctrl => {
                        self.request(Intent::Close);
                        return;
                    }
                    KeyCode::Char('q') if ctrl => {
                        self.request(Intent::Quit);
                        return;
                    }
                    KeyCode::Char(',') if alt && !ctrl => {
                        self.switch((self.active + self.tabs.len() - 1) % self.tabs.len());
                        return;
                    }
                    KeyCode::Char('.') if alt && !ctrl => {
                        self.switch((self.active + 1) % self.tabs.len());
                        return;
                    }
                    KeyCode::Char('z' | 'Z') if alt && !ctrl => {
                        self.toggle_wrap();
                        return;
                    }
                    KeyCode::Char('l' | 'L') if alt && !ctrl => {
                        self.open_link_at_caret();
                        return;
                    }
                    KeyCode::F(7) | KeyCode::PageUp if key.code == KeyCode::F(7) || ctrl => {
                        self.switch((self.active + self.tabs.len() - 1) % self.tabs.len());
                        return;
                    }
                    KeyCode::F(8) | KeyCode::PageDown if key.code == KeyCode::F(8) || ctrl => {
                        self.switch((self.active + 1) % self.tabs.len());
                        return;
                    }
                    _ => {}
                }
            }
            if self.sidebar.focused && matches!(event, Event::Paste(_)) {
                return;
            }
            if let Event::Mouse(mouse) = &event {
                self.refresh_outline(false);
                // A drag or release over the outline is still the text's.
                let held = matches!(
                    mouse.kind,
                    MouseEventKind::Drag(MouseButton::Left) | MouseEventKind::Up(MouseButton::Left)
                );
                if !held && self.sidebar.area.contains((mouse.column, mouse.row).into()) {
                    match mouse.kind {
                        MouseEventKind::Down(MouseButton::Left) => {
                            let target = self.sidebar.hits.iter().find_map(|(rect, target)| {
                                rect.contains((mouse.column, mouse.row).into())
                                    .then_some(*target)
                            });
                            if let Some(target) = target {
                                self.activate_sidebar(target);
                            }
                        }
                        MouseEventKind::ScrollDown => {
                            if self.sidebar.focused {
                                self.sidebar.move_selection(3);
                            } else {
                                self.sidebar.scroll_rows(3);
                            }
                        }
                        MouseEventKind::ScrollUp => {
                            if self.sidebar.focused {
                                self.sidebar.move_selection(-3);
                            } else {
                                self.sidebar.scroll_rows(-3);
                            }
                        }
                        _ => {}
                    }
                    return;
                }
                if mouse.kind == MouseEventKind::Down(MouseButton::Left) {
                    self.sidebar.focused = false;
                }
            }
            // A drag that wanders onto the tab row still belongs to the
            // editor, which ends it on release.
            if let Event::Mouse(mouse) = &event
                && self.header
                && mouse.row == self.area.y
                && !matches!(
                    mouse.kind,
                    MouseEventKind::Drag(MouseButton::Left) | MouseEventKind::Up(MouseButton::Left)
                )
            {
                if mouse.kind == MouseEventKind::Down(MouseButton::Left)
                    && let Some(target) = self.tab_hits.iter().find_map(|(rect, target)| {
                        rect.contains((mouse.column, mouse.row).into())
                            .then_some(*target)
                    })
                {
                    match target {
                        tabs::Target::Activate(index) => self.switch(index),
                        tabs::Target::NewDocument => self.new_tab(),
                    }
                }
                return;
            }
        }
        if !self.check_save_target(&event) {
            return;
        }
        self.forward(event);
    }

    fn forward(&mut self, event: Event) {
        self.tab_hits.clear();
        self.sidebar.invalidate();
        // Enter saves to a new name; Y answers a question Save As asked.
        let save_target = if matches!(&event, Event::Key(key)
            if matches!(key.code, KeyCode::Enter | KeyCode::Char('y' | 'Y')))
        {
            self.editor()
                .pending_save_path()
                .and_then(|path| path_identity(&path).ok().map(|identity| (path, identity)))
        } else {
            None
        };
        self.tabs[self.active]
            .editor
            .workspace_event(event, &mut self.clipboard);
        // Ctrl+click on a link: following it may open a tab or the picker.
        if let Some(destination) = self.editor_mut().link_request.take() {
            self.open_link(&destination);
        }
        if let Some((path, identity)) = save_target
            && !self.editor().saving_as()
            && self.editor().path() == Some(path.as_path())
        {
            // Capture the already-validated target even if access is lost
            // immediately after saving, then refresh it when possible.
            self.tabs[self.active].identity = Some(identity);
            self.tabs[self.active].refresh_identity();
        }
        if !self.editor().document.is_dirty() {
            self.clear_recovery(self.tabs[self.active].number);
        }
    }

    fn label(&self, index: usize) -> String {
        let dirty = self.tabs[index].editor.document.is_dirty();
        format!(
            "{}{} ",
            if dirty {
                format!("{} ", tabs::DIRTY)
            } else {
                " ".into()
            },
            self.name(index)
        )
    }

    /// Where a document is, for the bottom line: its path from the working
    /// folder when it is inside, else its name.
    fn place(&self, index: usize) -> String {
        self.tabs[index]
            .editor
            .path()
            .and_then(|path| {
                let folder = std::env::current_dir().ok()?;
                Some(safe_text(
                    &path.strip_prefix(folder).ok()?.display().to_string(),
                ))
            })
            .unwrap_or_else(|| self.name(index))
    }

    /// The tab's display name, disambiguated by parent directory when needed.
    fn name(&self, index: usize) -> String {
        let tab = &self.tabs[index];
        let filename = tab
            .editor
            .path()
            .map(|path| {
                let name = path.file_name().unwrap_or(path.as_os_str());
                let duplicated = self.tabs.iter().enumerate().any(|(other, tab)| {
                    other != index
                        && tab
                            .editor
                            .path()
                            .is_some_and(|p| p.file_name() == path.file_name())
                });
                if duplicated {
                    path.parent().and_then(Path::file_name).map_or_else(
                        || path.display().to_string(),
                        |parent| format!("{}/{}", parent.to_string_lossy(), name.to_string_lossy()),
                    )
                } else {
                    name.to_string_lossy().into_owned()
                }
            })
            .unwrap_or_else(|| untitled(tab.number));
        safe_text(&filename)
    }

    /// What the unsaved-document question says, while it is being asked.
    /// Drawing and answering both go by this text: an answer counts only
    /// where all of it, and every key, fits the window.
    fn unsaved_question(&self) -> Option<Vec<Line<'static>>> {
        let pending = self.pending.as_ref().filter(|pending| !pending.saving)?;
        let quitting = pending.intent == Intent::Quit;
        // What follows from the answer, where it is not plain from the question.
        let last = if quitting && pending.remaining.len() > 1 {
            Some("Other unsaved tabs are checked next; cancelling keeps every tab.")
        } else if !quitting && self.tabs.len() == 1 {
            Some("This is the last tab; pica quits after it closes.")
        } else {
            None
        };
        let mut body = vec![
            Line::from(Span::styled(
                self.name(self.active),
                crate::ui::surface().add_modifier(Modifier::BOLD),
            )),
            Line::from(if quitting {
                "Save changes before quitting?"
            } else {
                "Save changes before closing?"
            }),
        ];
        body.extend(last.map(|last| Line::from(Span::styled(last, crate::ui::muted()))));
        Some(body)
    }

    pub fn draw(&mut self, frame: &mut Frame) {
        if std::mem::take(&mut self.editor_mut().case_toggled) {
            self.persist_find_case();
        }
        if std::mem::take(&mut self.editor_mut().view_toggled) {
            let live = self.editor().live;
            self.persist_markdown_view(live);
        }
        let area = frame.area();
        self.area = area;
        self.layout_valid = true;
        if self.draw_picker(frame) {
            self.draw_front(frame);
            crate::theme::settle(frame.buffer_mut());
            return;
        }
        let sidebar_visible = self.update_outline();
        let show_cursor = self.palette.is_none()
            && self.choice.is_none()
            && self.offer.is_none()
            && !self.sidebar.focused
            && self.pending.as_ref().is_none_or(|p| p.saving);
        let sidebar_width = if sidebar_visible {
            if area.width >= 90 { 28 } else { 24 }
        } else {
            0
        };
        let editor_area = Rect::new(
            area.x + sidebar_width,
            area.y,
            area.width.saturating_sub(sidebar_width),
            area.height,
        );
        // Like micro, a lone document has no tab row; the status line names
        // it. The outline, when drawn, brings the row its header shares.
        let header = self.tabs.len() > 1 || sidebar_visible;
        self.header = header;
        let label = self.place(self.active);
        let guides = self.guides;
        let wrap = self.wrap;
        let custom_keys = (!self.bindings.is_empty()).then(|| {
            (
                self.bindings.key_for("Ctrl+E"),
                self.bindings.shortcut(Command::Help, "F1"),
                self.bindings.shortcut(Command::Open, "Ctrl+P"),
            )
        });
        let editor = self.editor_mut();
        editor.custom_keys = custom_keys;
        editor.header = header;
        editor.label = Some(label);
        editor.guides = guides;
        editor.wrap = wrap;
        self.editor_mut().draw_in(frame, editor_area, show_cursor);
        self.tab_hits.clear();
        self.sidebar.invalidate();
        let labels: Vec<_> = (0..self.tabs.len())
            .map(|index| tabs::TabLabel {
                name: self.name(index),
                icon: match self.tabs[index].editor.language() {
                    Some(language) if crate::icons::current() == crate::icons::IconSet::Nerd => {
                        language.icon()
                    }
                    _ => crate::icons::current().file(self.tabs[index].editor.is_markdown()),
                },
                dirty: self.tabs[index].editor.document.is_dirty(),
            })
            .collect();
        if header {
            self.tab_hits = tabs::draw(frame, area, sidebar_width, &labels, self.active);
        }
        if sidebar_visible {
            // The sidebar's header shares the tab row.
            let sidebar_area =
                Rect::new(area.x, area.y, sidebar_width, area.height.saturating_sub(1));
            let caret = self.editor().document.selection().head;
            let top = crate::app::body_top(header, area.height);
            self.sidebar.draw(frame, sidebar_area, top, caret);
        }
        self.editor().draw_footer(frame, area);
        if self.editor().has_modal() {
            self.editor().draw_overlay(frame);
            self.tab_hits.clear();
            self.sidebar.hits.clear();
        }
        if let Some(body) = self.unsaved_question() {
            crate::ui::dialog(
                frame,
                "Unsaved document",
                &body,
                UNSAVED_KEYS,
                UNSAVED_WIDTH,
            );
        }
        self.draw_offer(frame);
        self.editor().message_drawn();
        self.draw_front(frame);
        crate::theme::settle(frame.buffer_mut());
    }
}

/// Unsaved buffers are "untitled", numbered from the second.
pub(crate) fn untitled(number: usize) -> String {
    if number <= 1 {
        "untitled".into()
    } else {
        format!("untitled {number}")
    }
}

/// Resolve existing aliases and normalize new targets through their nearest
/// existing ancestor, so missing filenames still have one workspace identity.
pub(crate) fn path_identity(path: &Path) -> io::Result<PathBuf> {
    let absolute = if path.is_absolute() {
        path.to_owned()
    } else {
        std::env::current_dir()?.join(path)
    };
    match std::fs::canonicalize(&absolute) {
        Ok(path) => return Ok(path),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    // Resolve each existing prefix before interpreting `..`: a symlink may
    // point outside its lexical parent. Missing suffixes remain normalized.
    let mut normalized = PathBuf::new();
    // How many folders at the end are missing. Nothing below one is there to
    // look for, and what was typed can be long.
    let mut missing = 0usize;
    for component in absolute.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
                missing = missing.saturating_sub(1);
            }
            _ => {
                normalized.push(component.as_os_str());
                if missing > 0 {
                    missing += 1;
                    continue;
                }
                match std::fs::canonicalize(&normalized) {
                    Ok(path) => normalized = path,
                    Err(error) if error.kind() == io::ErrorKind::NotFound => missing = 1,
                    Err(error) => return Err(error),
                }
            }
        }
    }
    Ok(normalized)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::{KeyEvent, MouseEvent};
    use ratatui::{
        Terminal,
        backend::TestBackend,
        style::{Color, Modifier},
    };

    fn key(app: &mut Workspace, code: KeyCode, modifiers: KeyModifiers) {
        app.handle_event(Event::Key(KeyEvent::new(code, modifiers)));
    }
    fn ctrl(app: &mut Workspace, c: char) {
        key(app, KeyCode::Char(c), KeyModifiers::CONTROL);
    }
    fn plain(app: &mut Workspace, c: char) {
        key(app, KeyCode::Char(c), KeyModifiers::NONE);
    }
    fn draw(app: &mut Workspace, width: u16, height: u16) -> Terminal<TestBackend> {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|frame| app.draw(frame)).unwrap();
        terminal
    }

    #[test]
    fn a_path_is_not_looked_for_below_a_folder_that_is_missing() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        std::fs::create_dir_all(root.join("real/inner")).unwrap();
        for (typed, meant) in [
            ("real/new.md", "real/new.md"),
            ("gone/./new.md", "gone/new.md"),
            ("gone/deeper/../../real/inner/new.md", "real/inner/new.md"),
            ("gone/../real/../new.md", "new.md"),
        ] {
            assert_eq!(path_identity(&root.join(typed)).unwrap(), root.join(meant));
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(root.join("real/inner"), root.join("link")).unwrap();
            assert_eq!(
                path_identity(&root.join("gone/../link/../new.md")).unwrap(),
                root.join("real/new.md")
            );
        }
        // The wrong thing pasted where Save As asks for a path.
        let pasted = root.join("[link](https://example.com/a) ".repeat(20_000));
        let spent = crate::cpu_time::spent(|| {
            let _ = path_identity(&pasted);
        });
        assert!(spent < Duration::from_secs(1), "{spent:?}");
    }

    #[test]
    fn no_op_workspace_navigation_and_current_tab_click_end_typing_groups() {
        for event in [
            Event::Key(KeyEvent::new(KeyCode::Char(','), KeyModifiers::ALT)),
            Event::Key(KeyEvent::new(KeyCode::Char('.'), KeyModifiers::ALT)),
            Event::Key(KeyEvent::new(KeyCode::F(7), KeyModifiers::NONE)),
            Event::Key(KeyEvent::new(KeyCode::F(8), KeyModifiers::NONE)),
            Event::Key(KeyEvent::new(KeyCode::PageUp, KeyModifiers::CONTROL)),
            Event::Key(KeyEvent::new(KeyCode::PageDown, KeyModifiers::CONTROL)),
            Event::Mouse(MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: 1,
                // The bottom line, where a click does nothing.
                row: 23,
                modifiers: KeyModifiers::NONE,
            }),
        ] {
            let mut app = Workspace::open(None).unwrap();
            for c in "first".chars() {
                plain(&mut app, c);
            }
            draw(&mut app, 80, 24);
            app.handle_event(event);
            for c in "second".chars() {
                plain(&mut app, c);
            }
            assert_eq!(app.editor().document.text(), "firstsecond");
            ctrl(&mut app, 'z');
            assert_eq!(app.editor().document.text(), "first");
            ctrl(&mut app, 'z');
            assert_eq!(app.editor().document.text(), "");
        }
    }

    #[test]
    fn tabs_preserve_source_selection_undo_view_and_scroll() {
        let mut app = Workspace::open(None).unwrap();
        app.handle_event(Event::Paste(
            (0..60).map(|i| format!("line {i}\n")).collect(),
        ));
        ctrl(&mut app, 'r');
        draw(&mut app, 60, 16);
        let selection = app.editor().document.selection();
        let scroll = app.editor().scroll;
        ctrl(&mut app, 't');
        app.handle_event(Event::Paste("second 👩🏽‍💻".into()));
        key(&mut app, KeyCode::F(7), KeyModifiers::NONE);
        assert_eq!(app.editor().document.selection(), selection);
        assert_eq!(app.editor().scroll, scroll);
        assert!(!app.editor().live);
        ctrl(&mut app, 'z');
        assert_eq!(app.editor().document.text(), "");
        key(&mut app, KeyCode::PageDown, KeyModifiers::CONTROL);
        assert_eq!(app.editor().document.text(), "second 👩🏽‍💻");
        // New Markdown follows the view last chosen, here source.
        assert!(!app.editor().live);
    }

    #[test]
    fn clipboard_is_global_and_survives_closing_origin() {
        let mut app = Workspace::open(None).unwrap();
        ctrl(&mut app, 't');
        app.handle_event(Event::Paste("copied".into()));
        ctrl(&mut app, 'a');
        ctrl(&mut app, 'c');
        ctrl(&mut app, 'w');
        plain(&mut app, 'n');
        assert_eq!(app.tabs.len(), 1);
        assert!(!app.should_exit);
        ctrl(&mut app, 'v');
        assert_eq!(app.editor().document.text(), "copied");
        ctrl(&mut app, 't');
        ctrl(&mut app, 'v');
        assert_eq!(app.editor().document.text(), "copied");
    }

    #[test]
    fn quit_cancel_keeps_previously_discarded_tabs() {
        let mut app = Workspace::open(None).unwrap();
        app.handle_event(Event::Paste("first".into()));
        ctrl(&mut app, 't');
        app.handle_event(Event::Paste("second".into()));
        app.run_command(Command::Quit);
        assert_eq!(app.active, 0);
        plain(&mut app, 'n');
        assert_eq!(app.active, 1);
        key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
        assert!(!app.should_exit);
        assert_eq!(app.tabs.len(), 2);
        assert!(app.tabs.iter().all(|tab| tab.editor.document.is_dirty()));
        assert_eq!(app.tabs[0].editor.document.text(), "first");
        app.run_command(Command::Quit);
        plain(&mut app, 'n');
        // The next answer is a press of its own, a beat later: a key still
        // held from the first would not count.
        app.beat();
        plain(&mut app, 'n');
        assert!(app.should_exit);
    }

    #[test]
    fn close_save_as_cancel_and_failure_keep_document() {
        let mut app = Workspace::open(None).unwrap();
        app.handle_event(Event::Paste("unsaved".into()));
        ctrl(&mut app, 'w');
        plain(&mut app, 'y');
        assert!(app.editor().saving_as());
        key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
        assert!(app.pending.is_none());
        assert_eq!(app.editor().document.text(), "unsaved");
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("note.md");
        std::fs::write(&path, "original").unwrap();
        let mut app = Workspace::open(Some(path.clone())).unwrap();
        app.handle_event(Event::Paste("local".into()));
        std::fs::write(&path, "external").unwrap();
        ctrl(&mut app, 'w');
        plain(&mut app, 'y');
        assert!(!app.should_exit);
        assert!(app.pending.is_none());
        assert!(app.editor().document.is_dirty());
        assert_eq!(std::fs::read_to_string(path).unwrap(), "external");
    }

    #[test]
    fn close_save_as_succeeds_and_existing_tab_path_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("new.md");
        let mut app = Workspace::open(Some(target.clone())).unwrap();
        ctrl(&mut app, 't');
        app.handle_event(Event::Paste("second".into()));
        key(&mut app, KeyCode::F(4), KeyModifiers::NONE);
        app.handle_event(Event::Paste(target.display().to_string()));
        key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        assert!(app.editor().saving_as());
        assert!(!target.exists());
        key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
        ctrl(&mut app, 'w');
        plain(&mut app, 'y');
        let other = dir.path().join("other.md");
        app.handle_event(Event::Paste(other.display().to_string()));
        key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        assert_eq!(app.tabs.len(), 1);
        assert_eq!(std::fs::read_to_string(other).unwrap(), "second");
    }

    #[test]
    fn real_tab_hit_geometry_changes_active_once_and_resize_invalidates() {
        let mut app = Workspace::open(None).unwrap();
        ctrl(&mut app, 't');
        draw(&mut app, 80, 24);
        let rect = app
            .tab_hits
            .iter()
            .find(|(_, target)| *target == tabs::Target::Activate(0))
            .unwrap()
            .0;
        let mouse = MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: rect.x,
            row: rect.y,
            modifiers: KeyModifiers::NONE,
        };
        app.handle_event(Event::Mouse(mouse));
        assert_eq!(app.active, 0);
        app.handle_event(Event::Mouse(MouseEvent {
            kind: MouseEventKind::Up(MouseButton::Left),
            ..mouse
        }));
        assert_eq!(app.active, 0);
        draw(&mut app, 80, 24);
        let second = app
            .tab_hits
            .iter()
            .find(|(_, target)| *target == tabs::Target::Activate(1))
            .unwrap()
            .0;
        app.handle_event(Event::Resize(3, 6));
        app.handle_event(Event::Mouse(MouseEvent {
            column: second.x,
            ..mouse
        }));
        assert_eq!(app.active, 0);
        for size in [(1, 1), (3, 6), (12, 8), (80, 24)] {
            draw(&mut app, size.0, size.1);
        }
    }

    fn pointer(app: &mut Workspace, kind: MouseEventKind, column: u16, row: u16) {
        app.handle_event(Event::Mouse(MouseEvent {
            kind,
            column,
            row,
            modifiers: KeyModifiers::NONE,
        }));
    }

    #[test]
    fn lone_document_top_row_takes_clicks_and_drags() {
        use MouseButton::Left;
        use MouseEventKind::{Down, Drag, Up};
        let mut app = Workspace::open(None).unwrap();
        app.handle_event(Event::Paste("alpha beta\ngamma delta\n".into()));
        for live in [true, false] {
            if app.editor().live != live {
                ctrl(&mut app, 'r');
            }
            draw(&mut app, 80, 24);
            assert!(!app.header);
            let x = app.editor().viewport.x;
            assert_eq!(app.editor().viewport.y, 0);
            pointer(&mut app, Down(Left), x + 6, 0);
            assert_eq!(app.editor().document.selection().head, 6);
            draw(&mut app, 80, 24);
            pointer(&mut app, Drag(Left), x + 10, 0);
            draw(&mut app, 80, 24);
            pointer(&mut app, Up(Left), x + 10, 0);
            assert_eq!(app.editor().document.selected_text(), "beta");
            // A drag from the second row up onto the first selects across both.
            draw(&mut app, 80, 24);
            pointer(&mut app, Down(Left), x + 5, 1);
            draw(&mut app, 80, 24);
            pointer(&mut app, Drag(Left), x, 0);
            draw(&mut app, 80, 24);
            pointer(&mut app, Up(Left), x, 0);
            assert_eq!(app.editor().document.selected_text(), "alpha beta\ngamma");
        }
    }

    #[test]
    fn a_drag_onto_the_tab_row_goes_on_selecting_and_switches_no_tab() {
        use MouseButton::Left;
        use MouseEventKind::{Down, Drag, Up};
        let mut app = Workspace::open(None).unwrap();
        app.handle_event(Event::Paste("alpha beta\ngamma delta\n".into()));
        ctrl(&mut app, 't');
        app.handle_event(Event::Paste("second\nline\n".into()));
        draw(&mut app, 80, 24);
        assert!(app.header);
        let first = app
            .tab_hits
            .iter()
            .find(|(_, target)| *target == tabs::Target::Activate(0))
            .unwrap()
            .0;
        let x = app.editor().viewport.x;
        assert_eq!(app.editor().viewport.y, 2);
        pointer(&mut app, Down(Left), x + 2, 2);
        draw(&mut app, 80, 24);
        pointer(&mut app, Drag(Left), x + 4, 2);
        draw(&mut app, 80, 24);
        pointer(&mut app, Drag(Left), first.x, 0);
        draw(&mut app, 80, 24);
        pointer(&mut app, Up(Left), first.x, 0);
        // The row nearest to it is the first, and the column its own.
        assert_eq!(app.active, 1);
        assert_eq!(app.editor().document.selected_text(), "se");
        // The release ended the drag, so a stray motion report selects nothing.
        draw(&mut app, 80, 24);
        pointer(&mut app, Drag(Left), x + 6, 3);
        assert_eq!(app.editor().document.selected_text(), "se");
        // A click on a tab still switches to it.
        draw(&mut app, 80, 24);
        pointer(&mut app, Down(Left), first.x, 0);
        assert_eq!(app.active, 0);
    }

    fn new_document_button(app: &Workspace) -> Option<Rect> {
        app.tab_hits
            .iter()
            .find_map(|(rect, target)| (*target == tabs::Target::NewDocument).then_some(*rect))
    }

    #[test]
    fn new_document_button_creates_markdown_once_and_keeps_undo_history() {
        let old_icons = crate::icons::current();
        for icons in [crate::icons::IconSet::Plain, crate::icons::IconSet::Nerd] {
            crate::icons::set(icons);
            let mut app = Workspace::open(None).unwrap();
            // A heading gives the outline something to show; the outline
            // brings a lone document its tab row and the button on it.
            app.handle_event(Event::Paste("# Title\n\n".into()));
            plain(&mut app, 'a');
            plain(&mut app, 'b');
            draw(&mut app, 120, 24);
            assert!(new_document_button(&app).is_none());
            key(&mut app, KeyCode::F(9), KeyModifiers::NONE);
            let terminal = draw(&mut app, 120, 24);
            assert!(app.sidebar.focused);
            let rect = new_document_button(&app).unwrap();
            assert_eq!(terminal.backend().buffer()[(rect.x, rect.y)].symbol(), "+");
            let mouse = MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: rect.x + 1,
                row: rect.y,
                modifiers: KeyModifiers::NONE,
            };
            app.handle_event(Event::Mouse(mouse));
            assert_eq!(app.tabs.len(), 2);
            assert_eq!(app.active, 1);
            assert!(!app.sidebar.focused);
            assert_eq!(app.editor().document.text(), "");
            assert!(!app.editor().document.is_dirty());
            assert!(app.editor().is_markdown());
            assert!(app.editor().path().is_none());
            assert_eq!(app.label(1).trim(), "untitled 2");
            assert_eq!(app.tabs[0].editor.document.text(), "# Title\n\nab");
            assert!(app.tab_hits.is_empty());
            draw(&mut app, 120, 24);
            let rect = new_document_button(&app).unwrap();
            // Release over the newly laid-out button must not create another tab.
            app.handle_event(Event::Mouse(MouseEvent {
                kind: MouseEventKind::Up(MouseButton::Left),
                column: rect.x + 1,
                row: rect.y,
                ..mouse
            }));
            assert_eq!(app.tabs.len(), 2);
            key(&mut app, KeyCode::F(7), KeyModifiers::NONE);
            plain(&mut app, 'c');
            ctrl(&mut app, 'z');
            assert_eq!(app.editor().document.text(), "# Title\n\nab");
            ctrl(&mut app, 'z');
            assert_eq!(app.editor().document.text(), "# Title\n\n");
        }
        crate::icons::set(old_icons);
    }

    #[test]
    fn new_document_button_respects_modal_and_resize_guards() {
        for (code, modifiers) in [
            (KeyCode::F(1), KeyModifiers::NONE),
            (KeyCode::F(4), KeyModifiers::NONE),
            (KeyCode::F(2), KeyModifiers::NONE),
            (KeyCode::Char('q'), KeyModifiers::CONTROL),
        ] {
            let mut app = Workspace::open(None).unwrap();
            // A lone document has no tab row; a second tab brings it back.
            draw(&mut app, 80, 24);
            assert!(new_document_button(&app).is_none());
            app.new_tab();
            plain(&mut app, 'a');
            draw(&mut app, 80, 24);
            let rect = new_document_button(&app).unwrap();
            key(&mut app, code, modifiers);
            draw(&mut app, 80, 24);
            click_rect(&mut app, rect);
            assert_eq!(app.tabs.len(), 2, "{code:?}");
            assert_eq!(app.editor().document.text(), "a");
        }
        let mut app = Workspace::open(None).unwrap();
        app.new_tab();
        draw(&mut app, 80, 24);
        let stale = new_document_button(&app).unwrap();
        app.handle_event(Event::Resize(8, 3));
        click_rect(&mut app, stale);
        assert_eq!(app.tabs.len(), 2);
        draw(&mut app, 8, 3);
        assert!(new_document_button(&app).is_none());
        click_rect(&mut app, stale);
        assert_eq!(app.tabs.len(), 2);
        draw(&mut app, 80, 24);
        let rect = new_document_button(&app).unwrap();
        click_rect(&mut app, rect);
        assert_eq!(app.tabs.len(), 3);
    }

    #[test]
    fn tab_switch_closes_search_and_keeps_document_selection() {
        let mut app = Workspace::open(None).unwrap();
        app.handle_event(Event::Paste("match match".into()));
        ctrl(&mut app, 'f');
        app.handle_event(Event::Paste("match".into()));
        draw(&mut app, 80, 24);
        let selection = app.editor().document.selection();
        ctrl(&mut app, 't');
        key(&mut app, KeyCode::F(7), KeyModifiers::NONE);
        assert_eq!(app.editor().document.selection(), selection);
        plain(&mut app, 'x');
        assert_eq!(app.editor().document.text(), "x match");
    }

    #[test]
    fn single_header_keeps_identity_in_tabs_and_metadata_in_footer() {
        crate::theme::set_theme(crate::theme::Theme::Dark);
        let mut app = Workspace::open(None).unwrap();
        app.handle_event(Event::Paste("draft".into()));
        ctrl(&mut app, 't');
        key(&mut app, KeyCode::F(7), KeyModifiers::NONE);
        let terminal = draw(&mut app, 80, 24);
        let active = app
            .tab_hits
            .iter()
            .find(|(_, target)| *target == tabs::Target::Activate(app.active))
            .unwrap()
            .0;
        let first = &terminal.backend().buffer()[(active.x, active.y)];
        assert_eq!(first.symbol(), "u");
        assert!(first.modifier.contains(Modifier::BOLD));
        assert!(!first.modifier.contains(Modifier::REVERSED));
        assert_ne!(first.bg, Color::Reset);
        assert_ne!(first.fg, Color::Reset);
        let inactive = app
            .tab_hits
            .iter()
            .find(|(_, target)| matches!(target, tabs::Target::Activate(index) if *index != app.active))
            .unwrap()
            .0;
        let other = &terminal.backend().buffer()[(inactive.x, inactive.y)];
        assert_eq!(first.fg, crate::theme::palette().foreground);
        assert_eq!(other.fg, crate::theme::palette().muted);
        assert!(!other.modifier.contains(Modifier::BOLD));
        // The names stand on the page itself, not on a bar.
        for (x, y) in (0..80).flat_map(|x| [(x, 0), (x, 1)]) {
            assert_eq!(
                terminal.backend().buffer()[(x, y)].bg,
                crate::theme::palette().background
            );
        }
        let snapshot = crate::simulation::snapshot(&mut app, 80, 24).unwrap();
        assert!(snapshot.lines().next().unwrap().contains("untitled ●"));
        assert!(snapshot.lines().nth(2).unwrap().contains("draft"));
        assert!(snapshot.contains("1:6"));
        for redundant in [
            "markdown",
            "UTF-8",
            "Live",
            "F1 Help",
            "F2 Commands",
            "F9",
            "DOCUMENTS",
        ] {
            assert!(!snapshot.contains(redundant), "{redundant}");
        }
        assert!(!snapshot.contains("clipboard"));
        ctrl(&mut app, 'r');
        let snapshot = crate::simulation::snapshot(&mut app, 80, 24).unwrap();
        // Source view shows itself by its line numbers, not by a label.
        assert!(snapshot.lines().nth(2).unwrap().starts_with("  1  draft"));
        assert!(!snapshot.lines().next().unwrap().contains("source"));
        // A lone document has no tab row: its first line is the first row,
        // and the status line names it.
        app.switch(1);
        app.close_active();
        let snapshot = crate::simulation::snapshot(&mut app, 80, 24).unwrap();
        assert!(
            snapshot.lines().next().unwrap().contains("draft"),
            "{snapshot}"
        );
        assert!(snapshot.lines().nth(23).unwrap().starts_with("untitled ●"));
    }

    #[test]
    fn modified_or_repeated_confirmation_keys_never_discard_or_save() {
        let mut app = Workspace::open(None).unwrap();
        app.handle_event(Event::Paste("valuable".into()));
        ctrl(&mut app, 'w');
        for modifiers in [KeyModifiers::CONTROL, KeyModifiers::ALT] {
            key(&mut app, KeyCode::Char('n'), modifiers);
            key(&mut app, KeyCode::Char('y'), modifiers);
        }
        for kind in [KeyEventKind::Repeat, KeyEventKind::Release] {
            app.handle_event(Event::Key(KeyEvent::new_with_kind(
                KeyCode::Char('n'),
                KeyModifiers::NONE,
                kind,
            )));
        }
        assert!(app.pending.is_some());
        assert_eq!(app.editor().document.text(), "valuable");
        assert!(!app.editor().saving_as());
        key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
        ctrl(&mut app, 't');
        app.handle_event(Event::Paste("second".into()));
        app.run_command(Command::Quit);
        ctrl(&mut app, 'n');
        assert_eq!(app.active, 0);
        plain(&mut app, 'n');
        assert_eq!(app.active, 1);
        app.handle_event(Event::Key(KeyEvent::new_with_kind(
            KeyCode::Char('n'),
            KeyModifiers::NONE,
            KeyEventKind::Repeat,
        )));
        assert!(!app.should_exit);
        assert_eq!(app.tabs[0].editor.document.text(), "valuable");
    }

    #[test]
    fn clipped_tabs_always_keep_the_dirty_marker() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = Workspace::open(Some(
            dir.path()
                .join("very-long-filename-repeated-repeated-repeated.md"),
        ))
        .unwrap();
        // Tabs are drawn once there are two documents.
        app.new_tab();
        app.switch(0);
        app.handle_event(Event::Paste("dirty".into()));
        let old_icons = crate::icons::current();
        for icons in [crate::icons::IconSet::Plain, crate::icons::IconSet::Nerd] {
            crate::icons::set(icons);
            for width in [1, 2, 8, 30, 80] {
                let terminal = draw(&mut app, width, 24);
                let active = app
                    .tab_hits
                    .iter()
                    .find(|(_, target)| *target == tabs::Target::Activate(app.active))
                    .unwrap()
                    .0;
                assert!(
                    (active.x..active.right())
                        .any(|x| terminal.backend().buffer()[(x, 0)].symbol() == tabs::DIRTY),
                    "width {width}, {icons:?}"
                );
            }
        }
        crate::icons::set(old_icons);
    }

    #[test]
    fn workspace_bars_replace_editor_chrome_without_leaking_paths_or_metadata() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a-unique-note.md");
        std::fs::write(&path, "# A title\n\nA short note.\n").unwrap();
        let mut app = Workspace::open(Some(path)).unwrap();
        for width in [80, 120, 160] {
            let snapshot = crate::simulation::snapshot(&mut app, width, 36).unwrap();
            assert_eq!(
                snapshot.matches("a-unique-note.md").count(),
                1,
                "{snapshot}"
            );
            assert!(!snapshot.contains(&dir.path().display().to_string()));
            let footer = snapshot.lines().nth(35).unwrap();
            assert!(footer.starts_with("a-unique-note.md  "), "{footer}");
            assert!(footer.ends_with(" 1:1"), "{footer}");
            assert!(snapshot.lines().next().unwrap().contains("A title"));
        }
    }

    #[cfg(unix)]
    #[test]
    fn symlink_parent_semantics_protect_missing_save_targets_and_reuse_open_tabs() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("real/child")).unwrap();
        symlink(dir.path().join("real/child"), dir.path().join("alias")).unwrap();
        let target = dir.path().join("real/note.md");
        let alias = dir.path().join("alias/../note.md");
        assert_eq!(
            path_identity(&target).unwrap(),
            path_identity(&alias).unwrap()
        );
        let mut app = Workspace::open(Some(target.clone())).unwrap();
        app.handle_event(Event::Paste("first".into()));
        ctrl(&mut app, 't');
        app.handle_event(Event::Paste("second".into()));
        key(&mut app, KeyCode::F(4), KeyModifiers::NONE);
        app.handle_event(Event::Paste(alias.display().to_string()));
        key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        assert!(app.editor().saving_as());
        assert!(!target.exists());
        key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
        std::fs::write(&target, "disk").unwrap();
        app.open_path(alias).unwrap();
        assert_eq!(app.tabs.len(), 2);
        assert_eq!(app.active, 0);
        assert_eq!(app.editor().document.text(), "first");
    }

    #[test]
    fn opening_by_path_reuses_tabs_and_failure_preserves_all_buffers() {
        let dir = tempfile::tempdir().unwrap();
        let original = dir.path().join("first.md");
        let second = dir.path().join("second.txt");
        std::fs::write(&original, "first").unwrap();
        std::fs::write(&second, "plain\r\ntext").unwrap();
        let mut app = Workspace::open(Some(original.clone())).unwrap();
        app.handle_event(Event::Paste("local ".into()));
        ctrl(&mut app, 'o');
        app.handle_event(Event::Paste(second.display().to_string()));
        app.settle();
        key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        assert!(app.files.picker.is_none());
        assert_eq!(app.tabs.len(), 2);
        assert_eq!(app.editor().document.text(), "plain\r\ntext");
        assert!(!app.editor().live);
        app.open_path(dir.path().join("./first.md")).unwrap();
        assert_eq!(app.active, 0);
        assert_eq!(app.tabs.len(), 2);
        assert_eq!(app.editor().document.text(), "local first");
        let binary = dir.path().join("binary.md");
        std::fs::write(&binary, b"nul\0body").unwrap();
        ctrl(&mut app, 'o');
        app.handle_event(Event::Paste(binary.display().to_string()));
        app.settle();
        key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        assert!(app.files.picker.is_some());
        assert_eq!(app.tabs.len(), 2);
        assert_eq!(app.editor().document.text(), "local first");
        key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
        let oversized = dir.path().join("big.md");
        let file = std::fs::File::create(&oversized).unwrap();
        file.set_len(8 * 1024 * 1024 + 1).unwrap();
        assert!(
            app.open_path(oversized)
                .unwrap_err()
                .to_string()
                .contains("over the")
        );
        assert_eq!(app.tabs.len(), 2);
    }

    #[test]
    fn save_as_over_a_file_asks_and_then_owns_the_path_among_tabs() {
        let dir = tempfile::tempdir().unwrap();
        let taken = dir.path().join("taken.md");
        std::fs::write(&taken, "old").unwrap();
        let mut app = Workspace::open(None).unwrap();
        app.handle_event(Event::Paste("mine".into()));
        key(&mut app, KeyCode::F(4), KeyModifiers::NONE);
        app.handle_event(Event::Paste(taken.display().to_string()));
        key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        assert!(app.editor().saving_as());
        assert_eq!(std::fs::read_to_string(&taken).unwrap(), "old");
        let snapshot = crate::simulation::snapshot(&mut app, 100, 24).unwrap();
        assert!(snapshot.contains("Replace file?"), "{snapshot}");
        plain(&mut app, 'y');
        assert_eq!(std::fs::read_to_string(&taken).unwrap(), "mine");
        assert!(!app.editor().saving_as() && !app.editor().document.is_dirty());
        assert_eq!(app.editor().path(), Some(taken.as_path()));
        // The tab now is that file: opening it again comes back here.
        assert_eq!(
            app.tabs[0].identity,
            Some(std::fs::canonicalize(&taken).unwrap())
        );
        app.open_path(taken.clone()).unwrap();
        assert_eq!(app.tabs.len(), 1);
        // Another tab cannot take the path: that is refused, not asked.
        ctrl(&mut app, 't');
        app.handle_event(Event::Paste("second".into()));
        key(&mut app, KeyCode::F(4), KeyModifiers::NONE);
        app.handle_event(Event::Paste(taken.display().to_string()));
        key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        let snapshot = crate::simulation::snapshot(&mut app, 100, 24).unwrap();
        assert!(snapshot.contains("open in another tab"), "{snapshot}");
        assert!(!snapshot.contains("Replace file?"), "{snapshot}");
        plain(&mut app, 'y');
        assert!(app.editor().saving_as());
        assert_eq!(std::fs::read_to_string(&taken).unwrap(), "mine");
        // Closing with Save, then replacing a third file, closes the tab.
        key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
        let third = dir.path().join("third.md");
        std::fs::write(&third, "third").unwrap();
        ctrl(&mut app, 'w');
        plain(&mut app, 'y');
        app.handle_event(Event::Paste(third.display().to_string()));
        key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        assert_eq!(app.tabs.len(), 2);
        crate::simulation::snapshot(&mut app, 100, 24).unwrap();
        plain(&mut app, 'y');
        assert_eq!(app.tabs.len(), 1);
        assert_eq!(std::fs::read_to_string(third).unwrap(), "second");
    }

    #[test]
    fn typing_in_the_picker_narrows_it_and_never_reaches_the_document() {
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("first.md");
        std::fs::write(&first, "first\n").unwrap();
        std::fs::write(dir.path().join("second.md"), "second\n").unwrap();
        std::fs::write(dir.path().join("third.md"), "third\n").unwrap();
        let mut app = Workspace::open(Some(first)).unwrap();
        app.files.give(dir.path());
        ctrl(&mut app, 'o');
        for c in "sec".chars() {
            plain(&mut app, c);
        }
        let snapshot = crate::simulation::snapshot(&mut app, 100, 24).unwrap();
        assert!(snapshot.contains("second.md") && !snapshot.contains("third.md"));
        assert!(snapshot.contains("1 of 3"), "{snapshot}");
        assert_eq!(app.editor().document.text(), "first\n");
        assert!(!app.editor().document.can_undo());
        key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        assert!(app.files.picker.is_none());
        assert_eq!(app.tabs.len(), 2);
        assert_eq!(app.editor().document.text(), "second\n");
        assert_eq!(app.tabs[0].editor.document.text(), "first\n");
    }

    #[test]
    fn ctrl_w_closes_the_picker_and_ctrl_q_quits_from_it() {
        let mut app = Workspace::open(None).unwrap();
        app.handle_event(Event::Paste("draft".into()));
        ctrl(&mut app, 'o');
        ctrl(&mut app, 'w');
        assert!(app.files.picker.is_none());
        assert!(app.pending.is_none() && !app.should_exit);
        assert_eq!(app.editor().document.text(), "draft");
        // Quitting still asks about the text behind the picker.
        ctrl(&mut app, 'o');
        ctrl(&mut app, 'q');
        assert!(app.files.picker.is_none());
        assert_eq!(app.pending.as_ref().unwrap().intent, Intent::Quit);
        assert!(!app.should_exit);
        // A picker opened over nothing, as `pica folder/` does, quits.
        let mut app = Workspace::open(None).unwrap();
        ctrl(&mut app, 'o');
        assert!(app.files.picker.is_some());
        ctrl(&mut app, 'q');
        assert!(app.should_exit);
    }
    #[cfg(unix)]
    #[test]
    fn inaccessible_old_tab_does_not_block_opening_or_save_as() {
        use std::{fs, os::unix::fs::PermissionsExt};
        struct RestorePermissions(PathBuf, fs::Permissions);
        impl Drop for RestorePermissions {
            fn drop(&mut self) {
                let _ = fs::set_permissions(&self.0, self.1.clone());
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let locked = dir.path().join("locked");
        fs::create_dir(&locked).unwrap();
        let original = locked.join("old.md");
        let other = dir.path().join("other.md");
        let saved = dir.path().join("saved.md");
        fs::write(&original, "original").unwrap();
        fs::write(&other, "other").unwrap();
        let mut app = Workspace::open(Some(original.clone())).unwrap();
        app.handle_event(Event::Paste("draft ".into()));
        let selection = app.editor().document.selection();
        ctrl(&mut app, 't');
        let restore =
            RestorePermissions(locked.clone(), fs::metadata(&locked).unwrap().permissions());
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        match path_identity(&original) {
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {}
            Ok(_) => {
                eprintln!(
                    "permission regression skipped: this user can traverse chmod000 directories"
                );
                return;
            }
            Err(error) => panic!("unexpected filesystem error: {error}"),
        }
        // Requested targets remain strict even when a matching identity is cached.
        assert_eq!(
            app.open_path(original.clone()).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        assert_eq!(app.tabs.len(), 2);
        ctrl(&mut app, 'o');
        app.handle_event(Event::Paste(other.display().to_string()));
        app.settle();
        key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        assert!(app.files.picker.is_none());
        assert_eq!(app.editor().document.text(), "other");
        // It took the place of the blank tab.
        assert_eq!((app.tabs.len(), app.active), (2, 1));
        ctrl(&mut app, 't');
        app.handle_event(Event::Paste("new draft".into()));
        key(&mut app, KeyCode::F(4), KeyModifiers::NONE);
        app.handle_event(Event::Paste(saved.display().to_string()));
        key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        assert!(!app.editor().saving_as());
        assert!(!app.editor().document.is_dirty());
        assert_eq!(fs::read_to_string(&saved).unwrap(), "new draft");
        assert_eq!(app.tabs[2].identity, Some(path_identity(&saved).unwrap()));
        drop(restore);
        app.open_path(original).unwrap();
        assert_eq!(app.active, 0);
        assert_eq!(app.tabs.len(), 3);
        assert_eq!(app.editor().document.text(), "draft original");
        assert_eq!(app.editor().document.selection(), selection);
        assert!(app.editor().document.is_dirty());
        ctrl(&mut app, 'z');
        assert_eq!(app.editor().document.text(), "original");
        ctrl(&mut app, 'y');
        assert_eq!(app.editor().document.text(), "draft original");
        app.open_path(saved).unwrap();
        assert_eq!(app.active, 2);
        assert_eq!(app.tabs.len(), 3);
    }

    #[cfg(unix)]
    #[test]
    fn cached_identity_keeps_alias_duplicates_blocked_while_old_parent_is_inaccessible() {
        use std::{
            fs,
            os::unix::fs::{PermissionsExt, symlink},
        };
        struct RestorePermissions(PathBuf, fs::Permissions);
        impl Drop for RestorePermissions {
            fn drop(&mut self) {
                let _ = fs::set_permissions(&self.0, self.1.clone());
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let locked = dir.path().join("locked");
        fs::create_dir(&locked).unwrap();
        let original = dir.path().join("real.md");
        let alias = locked.join("alias.md");
        fs::write(&original, "original").unwrap();
        symlink(&original, &alias).unwrap();
        let mut app = Workspace::open(Some(alias.clone())).unwrap();
        app.handle_event(Event::Paste("draft ".into()));
        ctrl(&mut app, 't');
        let _restore =
            RestorePermissions(locked.clone(), fs::metadata(&locked).unwrap().permissions());
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        if path_identity(&alias).is_ok() {
            eprintln!("permission regression skipped: this user can traverse chmod000 directories");
            return;
        }
        app.open_path(original.clone()).unwrap();
        assert_eq!(app.active, 0);
        assert_eq!(app.tabs.len(), 2);
        assert_eq!(app.editor().document.text(), "draft original");
        app.switch(1);
        app.handle_event(Event::Paste("replacement".into()));
        key(&mut app, KeyCode::F(4), KeyModifiers::NONE);
        app.handle_event(Event::Paste(original.display().to_string()));
        key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        assert!(app.editor().saving_as());
        let snapshot = crate::simulation::snapshot(&mut app, 100, 24).unwrap();
        assert!(snapshot.contains("open in another tab"));
        assert_eq!(fs::read_to_string(original).unwrap(), "original");
    }
    fn palette_query(app: &mut Workspace, query: &str, width: u16, height: u16) {
        key(app, KeyCode::F(2), KeyModifiers::NONE);
        app.handle_event(Event::Paste(query.into()));
        draw(app, width, height);
    }

    fn click_rect(app: &mut Workspace, rect: Rect) {
        app.handle_event(Event::Mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: rect.x,
            row: rect.y,
            modifiers: KeyModifiers::NONE,
        }));
    }

    #[test]
    fn sidebar_defaults_are_responsive_without_stealing_editor_input() {
        let mut app = Workspace::open(None).unwrap();
        app.editor_mut().document = pica::Document::new("# First\n\n## Second\n");
        // The outline is opt-in at every size.
        for (width, height) in [(42, 16), (80, 24), (120, 36), (160, 45)] {
            draw(&mut app, width, height);
            assert_eq!(app.sidebar.area.width, 0);
        }
        app.sidebar.preference = Some(true);
        for (width, height) in [(42, 16), (80, 24), (120, 36), (160, 45), (60, 7), (1, 1)] {
            draw(&mut app, width, height);
            assert_eq!(app.sidebar.area.width > 0, width >= 60 && height >= 8);
            assert!(!app.sidebar.focused);
            assert!(
                app.sidebar
                    .hits
                    .iter()
                    .all(|(rect, _)| rect.right() <= width && rect.bottom() <= height)
            );
        }
        draw(&mut app, 120, 36);
        plain(&mut app, 'x');
        assert!(app.editor().document.text().starts_with("x#"));
        key(&mut app, KeyCode::F(9), KeyModifiers::NONE);
        let before = app.editor().document.text().to_string();
        plain(&mut app, 'y');
        app.handle_event(Event::Paste("must stay out".into()));
        assert_eq!(app.editor().document.text(), before);
        key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
        plain(&mut app, 'z');
        assert!(app.editor().document.text().starts_with("xz#"));
        key(&mut app, KeyCode::F(9), KeyModifiers::NONE);
        app.handle_event(Event::Resize(42, 16));
        assert!(!app.sidebar.focused);
        plain(&mut app, 'a');
        assert!(app.editor().document.text().starts_with("xza#"));
    }

    #[test]
    fn sidebar_keyboard_and_mouse_jump_to_unicode_headings_without_edits() {
        let mut app = Workspace::open(None).unwrap();
        let source = format!(
            "# Café\n\n{}\n最後 **section**\n--------------\n",
            "a paragraph\n\n".repeat(80)
        );
        let target = source.find("最後").unwrap();
        app.editor_mut().document = pica::Document::new(source.clone());
        draw(&mut app, 120, 36);
        key(&mut app, KeyCode::F(9), KeyModifiers::NONE);
        key(&mut app, KeyCode::End, KeyModifiers::NONE);
        draw(&mut app, 120, 36);
        key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        draw(&mut app, 120, 36);
        assert_eq!(app.editor().document.selection().head, target);
        assert!(app.editor().scroll > 0);
        assert!(!app.sidebar.focused);
        assert_eq!(app.editor().document.text(), source);
        assert!(!app.editor().document.is_dirty());
        assert!(!app.editor().document.can_undo());
        let first = app
            .sidebar
            .hits
            .iter()
            .find(|(_, target)| *target == Target::Heading(0))
            .unwrap()
            .0;
        click_rect(&mut app, first);
        draw(&mut app, 120, 36);
        assert_eq!(app.editor().document.selection().head, 0);
        assert_eq!(app.editor().scroll, 0);
    }

    #[test]
    fn outline_clicks_bring_a_heading_a_third_of_the_way_down() {
        let mut app = Workspace::open(None).unwrap();
        let filler = "a paragraph\n\n".repeat(40);
        let source = format!("# One\n\n{filler}## Two\n\n{filler}");
        app.editor_mut().document = pica::Document::new(source.clone());
        app.sidebar.preference = Some(true);
        draw(&mut app, 120, 36);
        let two = app
            .sidebar
            .hits
            .iter()
            .find(|(_, target)| *target == Target::Heading(1))
            .unwrap()
            .0;
        click_rect(&mut app, two);
        draw(&mut app, 120, 36);
        let editor = app.editor();
        assert_eq!(
            editor.document.selection().head,
            source.find("## Two").unwrap()
        );
        assert_eq!(
            editor.caret_position().0 - editor.scroll,
            usize::from(editor.viewport.height) / 3
        );
        assert!(!editor.document.is_dirty());
    }

    #[test]
    fn sidebar_rebuilds_outline_on_edits_tabs_and_plain_text() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("text.txt");
        std::fs::write(&path, "# not markdown").unwrap();
        let mut app = Workspace::open(None).unwrap();
        // The outline is parsed only while it is shown.
        app.sidebar.preference = Some(true);
        app.handle_event(Event::Paste("# one\n\n```\n# hidden\n```\n".into()));
        draw(&mut app, 120, 36);
        assert_eq!(app.sidebar.headings.len(), 1);
        app.handle_event(Event::Paste("\n## two\n".into()));
        draw(&mut app, 120, 36);
        assert_eq!(app.sidebar.headings.len(), 2);
        app.open_path(path).unwrap();
        draw(&mut app, 120, 36);
        assert!(app.sidebar.headings.is_empty());
        let first = app
            .tab_hits
            .iter()
            .find(|(_, target)| *target == tabs::Target::Activate(0))
            .unwrap()
            .0;
        click_rect(&mut app, first);
        draw(&mut app, 120, 36);
        assert_eq!(app.active, 0);
        assert_eq!(app.sidebar.headings.len(), 2);
    }

    #[test]
    fn sidebar_explicit_toggle_and_resize_discard_stale_hits() {
        let mut app = Workspace::open(None).unwrap();
        app.editor_mut().document = pica::Document::new("# One\n\n## Two\n");
        draw(&mut app, 80, 24);
        key(&mut app, KeyCode::F(9), KeyModifiers::NONE);
        draw(&mut app, 80, 24);
        assert!(app.sidebar.focused);
        assert!(app.sidebar.area.width > 0);
        let heading = app
            .sidebar
            .hits
            .iter()
            .find(|(_, target)| *target == Target::Heading(1))
            .unwrap()
            .0;
        app.handle_event(Event::Resize(42, 16));
        click_rect(&mut app, heading);
        assert_eq!(app.editor().document.selection().head, 0);
        draw(&mut app, 42, 16);
        assert!(app.sidebar.hits.is_empty());
        draw(&mut app, 80, 24);
        key(&mut app, KeyCode::F(9), KeyModifiers::NONE);
        key(&mut app, KeyCode::F(9), KeyModifiers::NONE);
        draw(&mut app, 120, 36);
        assert_eq!(app.sidebar.area.width, 0);
    }

    #[test]
    fn palette_filters_and_escape_preserve_document_selection_and_history() {
        let mut app = Workspace::open(None).unwrap();
        app.handle_event(Event::Paste("Café source\n".into()));
        app.editor_mut().document.select_all();
        let selection = app.editor().document.selection();
        let revision = app.editor().document.revision();
        palette_query(&mut app, "SAVE", 80, 24);
        assert_eq!(
            app.palette.as_ref().unwrap().matches(),
            vec![Command::Save, Command::SaveAs]
        );
        ctrl(&mut app, 'a');
        app.handle_event(Event::Paste("不存在\n\r\0".into()));
        draw(&mut app, 42, 16);
        assert_eq!(app.palette.as_ref().unwrap().query.text(), "不存在");
        assert!(app.palette.as_ref().unwrap().matches().is_empty());
        key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        assert!(app.palette.is_some());
        key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
        assert_eq!(app.editor().document.selection(), selection);
        assert_eq!(app.editor().document.revision(), revision);
        assert_eq!(app.editor().document.text(), "Café source\n");
        ctrl(&mut app, 'z');
        assert_eq!(app.editor().document.text(), "");
    }

    #[test]
    fn palette_mouse_actions_and_keyboard_actions_reuse_workspace_semantics() {
        let mut app = Workspace::open(None).unwrap();
        app.handle_event(Event::Paste("first".into()));
        palette_query(&mut app, "new", 80, 24);
        let hit = app.palette.as_ref().unwrap().hits[0].0;
        click_rect(&mut app, hit);
        assert_eq!(app.tabs.len(), 2);
        assert_eq!(app.active, 1);
        app.handle_event(Event::Paste("second".into()));
        palette_query(&mut app, "previous tab", 80, 24);
        key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        assert_eq!(app.editor().document.text(), "first");
        palette_query(&mut app, "close", 80, 24);
        key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        assert!(app.pending.is_some());
        key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
        assert_eq!(app.tabs.len(), 2);
        palette_query(&mut app, "quit all", 80, 24);
        key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        plain(&mut app, 'n');
        key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
        assert!(!app.should_exit);
        assert_eq!(app.tabs.len(), 2);
        assert_eq!(app.tabs[0].editor.document.text(), "first");
    }

    #[test]
    fn palette_save_as_keeps_duplicate_tab_protection() {
        let dir = tempfile::tempdir().unwrap();
        let existing = dir.path().join("owned.md");
        std::fs::write(&existing, "first").unwrap();
        let mut app = Workspace::open(Some(existing.clone())).unwrap();
        ctrl(&mut app, 't');
        app.handle_event(Event::Paste("second".into()));
        palette_query(&mut app, "save as", 80, 24);
        key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        assert!(app.editor().saving_as());
        app.handle_event(Event::Paste(existing.display().to_string()));
        key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        assert!(app.editor().saving_as());
        assert_eq!(std::fs::read_to_string(existing).unwrap(), "first");
        assert_eq!(app.editor().document.text(), "second");
        // The command list opens over it, and Esc comes back to it.
        key(&mut app, KeyCode::F(2), KeyModifiers::NONE);
        assert!(app.palette.is_some());
        key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
        assert!(app.palette.is_none() && app.editor().saving_as());
    }

    #[test]
    fn palette_short_resize_and_hidden_targets_never_run_actions() {
        let mut app = Workspace::open(None).unwrap();
        for (width, height) in [
            (42, 16),
            (80, 24),
            (120, 36),
            (160, 45),
            (12, 5),
            (8, 4),
            (1, 1),
        ] {
            palette_query(&mut app, "new", width, height);
            let palette = app.palette.as_ref().unwrap();
            assert!(
                palette
                    .hits
                    .iter()
                    .all(|(rect, _)| rect.right() <= width && rect.bottom() <= height)
            );
            if height < 5 || width < 12 {
                assert!(palette.hits.is_empty());
                key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
                assert_eq!(app.tabs.len(), 1);
            }
            key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
        }
        palette_query(&mut app, "new", 80, 24);
        let hit = app.palette.as_ref().unwrap().hits[0].0;
        app.handle_event(Event::Resize(42, 16));
        click_rect(&mut app, hit);
        assert_eq!(app.tabs.len(), 1);
        draw(&mut app, 42, 16);
        let hit = app.palette.as_ref().unwrap().hits[0].0;
        ctrl(&mut app, 'a');
        app.handle_event(Event::Paste("no such command".into()));
        click_rect(&mut app, hit);
        assert_eq!(app.tabs.len(), 1);
    }

    #[test]
    fn go_to_line_handles_all_newlines_clamps_eof_and_preserves_source() {
        let mut app = Workspace::open(None).unwrap();
        let source = "one\r\n界 two\rthree\nfour";
        app.editor_mut().document = pica::Document::new(source);
        for (line, offset) in [(1, 0), (2, 5), (3, 13), (4, 19), (999, source.len())] {
            ctrl(&mut app, 'l');
            app.handle_event(Event::Paste(line.to_string()));
            draw(&mut app, 80, 24);
            key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
            assert_eq!(app.editor().document.selection().head, offset);
            assert_eq!(app.editor().document.text(), source);
            assert!(!app.editor().document.can_undo());
        }
        ctrl(&mut app, 'l');
        app.handle_event(Event::Paste("0".into()));
        draw(&mut app, 80, 24);
        key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        assert!(app.palette.as_ref().unwrap().line_mode);
    }

    #[test]
    fn palette_theme_changes_both_chrome_and_body_without_editing_source() {
        let mut app = Workspace::open(None).unwrap();
        app.editor_mut().document = pica::Document::new("# Theme\n");
        let old_theme = crate::theme::current_theme();
        let before = draw(&mut app, 120, 36).backend().buffer()[(0, 0)].bg;
        palette_query(&mut app, "theme", 120, 36);
        key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        app.handle_event(Event::Paste(
            if old_theme.is_dark() {
                "Sage Light"
            } else {
                "Sage Dark"
            }
            .into(),
        ));
        draw(&mut app, 120, 36);
        key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        let rendered = draw(&mut app, 120, 36);
        assert_ne!(rendered.backend().buffer()[(0, 0)].bg, before);
        assert_eq!(
            rendered.backend().buffer()[(0, 2)].bg,
            crate::theme::palette().background
        );
        assert_eq!(app.editor().document.text(), "# Theme\n");
        assert!(!app.editor().document.can_undo());
        crate::theme::set_theme(old_theme);
    }
    #[test]
    fn palette_selected_query_is_visible_and_empty_paste_keeps_it() {
        let mut app = Workspace::open(None).unwrap();
        palette_query(&mut app, "é界", 80, 24);
        ctrl(&mut app, 'a');
        let selected = app.palette.as_ref().unwrap().query.selection();
        let revision = app.palette.as_ref().unwrap().query.revision();
        for paste in ["", "\r\n\0\t\u{1b}"] {
            app.handle_event(Event::Paste(paste.into()));
            assert_eq!(app.palette.as_ref().unwrap().query.text(), "é界");
            assert_eq!(app.palette.as_ref().unwrap().query.selection(), selected);
            assert_eq!(app.palette.as_ref().unwrap().query.revision(), revision);
        }
        let rendered = draw(&mut app, 80, 24);
        let cell = rendered
            .backend()
            .buffer()
            .content
            .iter()
            .find(|cell| cell.symbol() == "é")
            .unwrap();
        assert_eq!(cell.bg, crate::theme::palette().selection);
        assert_eq!(cell.fg, crate::theme::palette().selection_text);
        app.handle_event(Event::Paste("save".into()));
        assert_eq!(app.palette.as_ref().unwrap().query.text(), "save");
        assert!(app.editor().document.text().is_empty());
    }

    #[test]
    fn modal_draws_over_sidebar_and_blocks_hidden_targets() {
        let mut app = Workspace::open(None).unwrap();
        app.editor_mut().document = pica::Document::new("# One\n\n## Two\n");
        app.sidebar.preference = Some(true);
        draw(&mut app, 120, 36);
        let target = app
            .sidebar
            .hits
            .iter()
            .find(|(_, target)| *target == Target::Heading(1))
            .unwrap()
            .0;
        key(&mut app, KeyCode::F(1), KeyModifiers::NONE);
        let text = crate::simulation::snapshot(&mut app, 120, 36).unwrap();
        assert!(text.contains("╭ Help "));
        assert!(app.sidebar.hits.is_empty());
        assert!(app.tab_hits.is_empty());
        // A click beside the sheet puts it away, and does nothing else.
        click_rect(&mut app, target);
        assert_eq!(app.editor().document.selection().head, 0);
        assert!(!app.editor().has_modal());
        key(&mut app, KeyCode::F(4), KeyModifiers::NONE);
        let text = crate::simulation::snapshot(&mut app, 120, 36).unwrap();
        assert!(text.contains("Save as") && text.contains("tab complete · ⏎ save"));
        assert!(app.sidebar.hits.is_empty());
    }

    #[test]
    fn tiny_confirmation_requires_visible_prompt_and_cancel_stays_available() {
        let mut app = Workspace::open(None).unwrap();
        app.handle_event(Event::Paste("valuable".into()));
        draw(&mut app, 8, 3);
        ctrl(&mut app, 'w');
        plain(&mut app, 'n');
        assert!(!app.should_exit);
        assert_eq!(app.editor().document.text(), "valuable");
        key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
        assert!(app.pending.is_none());
    }

    #[test]
    fn the_unsaved_question_takes_an_answer_only_where_all_of_it_shows() {
        let mut app = Workspace::open(None).unwrap();
        app.handle_event(Event::Paste("first unsaved".into()));
        ctrl(&mut app, 't');
        app.handle_event(Event::Paste("second unsaved".into()));
        app.request(Intent::Quit);
        let screen = |app: &mut Workspace, width: u16, height: u16| -> String {
            let terminal = draw(app, width, height);
            let buffer = terminal.backend().buffer();
            (0..height)
                .flat_map(|y| (0..width).map(move |x| (x, y)))
                .map(|at| buffer[at].symbol())
                .collect()
        };
        // Big enough for a dialog, too small for this one's last sentence,
        // which says that the other unsaved tabs come next: N discards
        // nothing there, and neither does Y save.
        for (width, height) in [(44, 9), (44, 10), (50, 9)] {
            let text = screen(&mut app, width, height);
            assert!(
                text.contains("Resize to confirm"),
                "{width}x{height}: {text}"
            );
            assert!(!text.contains("Discard"), "{width}x{height}: {text}");
            for answer in ['n', 'y'] {
                plain(&mut app, answer);
                assert!(app.pending.is_some() && !app.should_exit);
                assert_eq!(app.tabs.len(), 2);
                assert!(app.tabs.iter().all(|tab| tab.editor.document.is_dirty()));
                assert!(!app.editor().saving_as());
            }
        }
        // Esc still cancels from there.
        key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
        assert!(app.pending.is_none());
        // With room for every sentence and key, the answer counts.
        app.request(Intent::Quit);
        let text = screen(&mut app, 44, 11);
        for part in [
            "Save changes before quitting?",
            "Other unsaved tabs are checked next;",
            "cancelling keeps every tab.",
            " Y Save",
            " N Discard",
            " Esc Cancel",
        ] {
            assert!(text.contains(part), "{part:?} in {text}");
        }
        plain(&mut app, 'n');
        // The first tab was let go; the question moved on to the second.
        assert!(app.pending.is_some() && !app.should_exit);
        draw(&mut app, 44, 11);
        // Pressed again a beat later, not held.
        app.beat();
        plain(&mut app, 'n');
        assert!(app.should_exit);
    }

    /// The outline preference is on and the window has room for it.
    fn outline_on(app: &mut Workspace) {
        app.sidebar.preference = Some(true);
    }

    /// Long enough ago that typing no longer holds the outline.
    fn pause(app: &mut Workspace) {
        if app.last_typed.is_some() {
            app.last_typed = Some(Instant::now() - OUTLINE_HOLD * 2);
        }
    }

    #[test]
    fn outline_shows_only_beside_markdown_that_has_headings() {
        let dir = tempfile::tempdir().unwrap();
        let python = dir.path().join("tool.py");
        std::fs::write(&python, "# a comment, not a heading\nprint('hi')\n").unwrap();
        let prose = dir.path().join("prose.md");
        std::fs::write(&prose, "Plain prose.\n\nJust two paragraphs.\n").unwrap();
        let outlined = dir.path().join("outlined.md");
        std::fs::write(&outlined, "# Title\n\nBody.\n\n## Part\n").unwrap();
        let large = dir.path().join("large.md");
        let filler = "A line of prose in a very long document.\n";
        let rows = crate::app::LARGE_FILE / filler.len() + 2;
        std::fs::write(&large, format!("# Title\n\n{}", filler.repeat(rows))).unwrap();
        for (path, shown) in [
            (None, false),
            (Some(python), false),
            (Some(prose), false),
            (Some(large), false),
            (Some(outlined), true),
        ] {
            let mut app = Workspace::open(path.clone()).unwrap();
            outline_on(&mut app);
            let snapshot = crate::simulation::snapshot(&mut app, 120, 36).unwrap();
            assert_eq!(app.sidebar.area.width > 0, shown, "{path:?}");
            // Without the outline, a lone document keeps the whole window:
            // no tab row, and text from the first row and the left margin.
            assert_eq!(app.header, shown, "{path:?}");
            assert_eq!(app.editor().viewport.y, if shown { 2 } else { 0 });
            assert_eq!(snapshot.contains("Outline"), shown, "{snapshot}");
            assert!(!snapshot.contains("No headings"), "{snapshot}");
            assert!(app.tab_hits.is_empty() != shown);
            assert!(!app.sidebar.held);
        }
    }

    #[test]
    fn outline_follows_the_active_tab_without_waiting() {
        let dir = tempfile::tempdir().unwrap();
        let python = dir.path().join("tool.py");
        std::fs::write(&python, "print('hi')\n").unwrap();
        let outlined = dir.path().join("outlined.md");
        std::fs::write(&outlined, "# Title\n\nBody.\n").unwrap();
        let mut app = Workspace::open(Some(outlined)).unwrap();
        outline_on(&mut app);
        draw(&mut app, 120, 36);
        assert!(app.sidebar.area.width > 0);
        let beside = app.editor().viewport.x;
        // Typing, then switching at once: the other tab is settled anew.
        key(&mut app, KeyCode::End, KeyModifiers::CONTROL);
        plain(&mut app, 'x');
        app.open_path(python).unwrap();
        draw(&mut app, 120, 36);
        assert_eq!(app.sidebar.area.width, 0);
        // Two documents keep their tab row with or without the outline.
        assert!(app.header && !app.tab_hits.is_empty());
        assert!(app.editor().viewport.x < beside);
        key(&mut app, KeyCode::Char(','), KeyModifiers::ALT);
        draw(&mut app, 120, 36);
        assert!(app.sidebar.area.width > 0);
        assert_eq!(app.editor().viewport.x, beside);
    }

    #[test]
    fn typing_holds_the_outline_until_a_pause_or_another_kind_of_input() {
        let mut app = Workspace::open(None).unwrap();
        outline_on(&mut app);
        draw(&mut app, 120, 36);
        let alone = app.editor().viewport;
        assert_eq!((app.sidebar.area.width, alone.y), (0, 0));
        // The first heading, typed a key at a time, moves nothing.
        for c in "# Title".chars() {
            plain(&mut app, c);
            draw(&mut app, 120, 36);
            assert_eq!(app.sidebar.area.width, 0, "after {c:?}");
            assert_eq!(app.editor().viewport, alone, "after {c:?}");
            assert!(!app.header);
            assert!(!app.tick(), "nothing to redraw while typing");
        }
        assert!(app.sidebar.held);
        // A pause lets it in, with one redraw.
        pause(&mut app);
        assert!(app.tick());
        draw(&mut app, 120, 36);
        assert!(app.sidebar.area.width > 0 && app.header);
        let beside = app.editor().viewport;
        assert_eq!(beside.y, 2);
        assert!(beside.x > alone.x);
        assert!(!app.sidebar.held && !app.tick());
        // Deleting the only heading and retyping it never collapses the
        // layout: the outline says "No headings" until typing pauses.
        for _ in 0.."# Title".len() {
            key(&mut app, KeyCode::Backspace, KeyModifiers::NONE);
            draw(&mut app, 120, 36);
            assert_eq!(app.editor().viewport, beside);
        }
        let snapshot = crate::simulation::snapshot(&mut app, 120, 36).unwrap();
        assert!(snapshot.contains("No headings"), "{snapshot}");
        for c in "## Again".chars() {
            plain(&mut app, c);
            draw(&mut app, 120, 36);
            assert_eq!(app.editor().viewport, beside);
        }
        assert!(!app.sidebar.held);
        ctrl(&mut app, 'a');
        key(&mut app, KeyCode::Backspace, KeyModifiers::NONE);
        draw(&mut app, 120, 36);
        assert!(app.sidebar.held && app.sidebar.area.width > 0);
        pause(&mut app);
        assert!(app.tick());
        draw(&mut app, 120, 36);
        assert_eq!(app.sidebar.area.width, 0);
        assert_eq!(app.editor().viewport, alone);
        // Any other kind of input ends the hold at once: a caret key, a
        // paste, or a click.
        for c in "# T".chars() {
            plain(&mut app, c);
        }
        draw(&mut app, 120, 36);
        assert_eq!(app.sidebar.area.width, 0);
        key(&mut app, KeyCode::Left, KeyModifiers::NONE);
        draw(&mut app, 120, 36);
        assert!(app.sidebar.area.width > 0);
        ctrl(&mut app, 'a');
        app.handle_event(Event::Paste("plain".into()));
        draw(&mut app, 120, 36);
        assert_eq!(app.sidebar.area.width, 0);
        app.handle_event(Event::Paste("\n# Pasted\n".into()));
        draw(&mut app, 120, 36);
        assert!(app.sidebar.area.width > 0);
        assert_eq!(app.editor().document.text(), "plain\n# Pasted\n");
    }

    #[test]
    fn the_top_row_is_text_whenever_the_outline_is_not_drawn() {
        use MouseButton::Left;
        use MouseEventKind::{Down, Up};
        let mut app = Workspace::open(None).unwrap();
        outline_on(&mut app);
        app.handle_event(Event::Paste("alpha beta\ngamma delta\n".into()));
        draw(&mut app, 120, 36);
        assert!(!app.header);
        let x = app.editor().viewport.x;
        pointer(&mut app, Down(Left), x + 6, 0);
        pointer(&mut app, Up(Left), x + 6, 0);
        assert_eq!(app.editor().document.selection().head, 6);
        // Columns the outline would cover are the document's margin here.
        pointer(&mut app, Down(Left), 2, 1);
        pointer(&mut app, Up(Left), 2, 1);
        assert!(!app.sidebar.focused);
        // With a heading, the outline and its tab row take the top row back.
        key(&mut app, KeyCode::Home, KeyModifiers::CONTROL);
        app.handle_event(Event::Paste("# Heading\n\n".into()));
        draw(&mut app, 120, 36);
        assert!(app.header && app.sidebar.area.width > 0);
        let caret = app.editor().document.selection();
        let x = app.editor().viewport.x;
        pointer(&mut app, Down(Left), x + 3, 0);
        pointer(&mut app, Up(Left), x + 3, 0);
        assert_eq!(app.editor().document.selection(), caret);
        assert_eq!(app.editor().viewport.y, 2);
    }

    #[test]
    fn toggling_the_outline_says_why_when_there_is_nothing_to_see() {
        let status = |app: &mut Workspace, width, height| {
            let snapshot = crate::simulation::snapshot(app, width, height).unwrap();
            snapshot
                .lines()
                .nth(usize::from(height) - 1)
                .unwrap()
                .to_owned()
        };
        let dir = tempfile::tempdir().unwrap();
        let python = dir.path().join("tool.py");
        std::fs::write(&python, "print('hi')\n").unwrap();
        let mut app = Workspace::open(Some(python)).unwrap();
        draw(&mut app, 120, 36);
        app.run_command(Command::Sidebar);
        assert_eq!(app.sidebar.preference, Some(true));
        let row = status(&mut app, 120, 36);
        assert!(
            row.contains("  Outline on · for Markdown with headings"),
            "{row}"
        );
        // The preference flips each time, whatever is on screen.
        app.run_command(Command::Sidebar);
        assert_eq!(app.sidebar.preference, Some(false));
        assert!(status(&mut app, 120, 36).contains("   Outline off"));

        let mut app = Workspace::open(None).unwrap();
        draw(&mut app, 120, 36);
        app.run_command(Command::Sidebar);
        let row = status(&mut app, 120, 36);
        assert!(
            row.starts_with("untitled   Outline on · no headings yet"),
            "{row}"
        );
        // Chosen from the palette right after typing, it still shows at once.
        for c in "# Title".chars() {
            plain(&mut app, c);
        }
        app.run_command(Command::Sidebar);
        app.run_command(Command::Sidebar);
        let row = status(&mut app, 120, 36);
        assert!(app.sidebar.area.width > 0);
        assert!(row.starts_with("untitled ●"), "{row}");
        app.run_command(Command::Sidebar);
        let row = status(&mut app, 120, 36);
        assert_eq!(app.sidebar.area.width, 0);
        assert!(row.starts_with("untitled ●"), "{row}");
        // A window too small for it says so, and can still turn it off.
        draw(&mut app, 50, 20);
        app.run_command(Command::Sidebar);
        assert_eq!(app.sidebar.preference, Some(true));
        let row = status(&mut app, 50, 20);
        assert!(
            row.contains("Outline on · the window is too narrow"),
            "{row}"
        );
        key(&mut app, KeyCode::F(9), KeyModifiers::NONE);
        assert_eq!(app.sidebar.preference, Some(false));
        assert!(!app.sidebar.focused);
    }

    #[test]
    fn scrolling_sidebar_does_not_capture_keyboard_focus() {
        let mut app = Workspace::open(None).unwrap();
        app.editor_mut().document = pica::Document::new("# Heading\n\n".repeat(30));
        draw(&mut app, 120, 16);
        app.handle_event(Event::Mouse(MouseEvent {
            kind: MouseEventKind::ScrollDown,
            column: 5,
            row: 5,
            modifiers: KeyModifiers::NONE,
        }));
        draw(&mut app, 120, 16);
        assert!(!app.sidebar.focused);
        plain(&mut app, 'x');
        assert!(app.editor().document.text().starts_with("x#"));
    }
    #[test]
    fn filtered_palette_shrinks_below_a_stable_query_and_only_visible_rows_activate() {
        for (width, height) in [(42, 16), (80, 24), (120, 36), (160, 45)] {
            let mut app = Workspace::open(None).unwrap();
            key(&mut app, KeyCode::F(2), KeyModifiers::NONE);
            let mut initial = draw(&mut app, width, height);
            let query_y = initial.get_cursor_position().unwrap().y;
            let old_second = app.palette.as_ref().unwrap().hits[1].0;
            let old_bottom = initial
                .backend()
                .buffer()
                .content
                .iter()
                .filter(|cell| cell.symbol() == "│")
                .count();
            app.handle_event(Event::Paste("new".into()));
            let mut filtered = draw(&mut app, width, height);
            assert_eq!(filtered.get_cursor_position().unwrap().y, query_y);
            let hits = &app.palette.as_ref().unwrap().hits;
            assert_eq!(hits.len(), 1);
            let hit = hits[0].0;
            assert_eq!(
                filtered.backend().buffer()[(hit.x - 1, hit.bottom())].symbol(),
                "╰"
            );
            assert!(
                filtered
                    .backend()
                    .buffer()
                    .content
                    .iter()
                    .filter(|cell| cell.symbol() == "│")
                    .count()
                    < old_bottom
            );
            click_rect(&mut app, old_second);
            assert_eq!(app.tabs.len(), 1);
            for (x, y) in [
                (hit.x - 1, hit.y),
                (hit.right(), hit.y),
                (hit.x, hit.bottom()),
            ] {
                click_rect(&mut app, Rect::new(x, y, 1, 1));
                assert_eq!(app.tabs.len(), 1);
            }
            ctrl(&mut app, 'a');
            app.handle_event(Event::Paste("no matching command".into()));
            let mut empty = draw(&mut app, width, height);
            assert_eq!(empty.get_cursor_position().unwrap().y, query_y);
            assert!(app.palette.as_ref().unwrap().hits.is_empty());
            ctrl(&mut app, 'a');
            key(&mut app, KeyCode::Backspace, KeyModifiers::NONE);
            let mut expanded = draw(&mut app, width, height);
            assert_eq!(expanded.get_cursor_position().unwrap().y, query_y);
            assert!(app.palette.as_ref().unwrap().hits.len() > 1);
            app.handle_event(Event::Paste("new".into()));
            draw(&mut app, width, height);
            let hit = app.palette.as_ref().unwrap().hits[0].0;
            click_rect(&mut app, hit);
            assert_eq!(app.tabs.len(), 2);
            assert!(app.palette.is_none());
        }
    }

    #[test]
    fn go_to_line_uses_a_compact_prompt_at_the_same_query_anchor() {
        let mut app = Workspace::open(None).unwrap();
        key(&mut app, KeyCode::F(2), KeyModifiers::NONE);
        let mut initial = draw(&mut app, 80, 24);
        let query_y = initial.get_cursor_position().unwrap().y;
        key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
        ctrl(&mut app, 'l');
        let mut line = draw(&mut app, 80, 24);
        let cursor = line.get_cursor_position().unwrap();
        assert_eq!(cursor.y, query_y);
        assert_eq!(
            line.backend().buffer()[(cursor.x - 4, query_y - 1)].symbol(),
            "╭"
        );
        assert_eq!(
            line.backend().buffer()[(cursor.x - 4, query_y + 1)].symbol(),
            "╰"
        );
        // What it cannot read, it says below the field, which stays put.
        app.handle_event(Event::Paste("x".into()));
        draw(&mut app, 80, 24);
        key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        let mut wrong = draw(&mut app, 80, 24);
        assert_eq!(wrong.get_cursor_position().unwrap().y, query_y);
        let text = crate::simulation::snapshot(&mut app, 80, 24).unwrap();
        assert!(text.contains("Enter a line, or line:column"), "{text}");
        ctrl(&mut app, 'a');
        app.handle_event(Event::Paste("1".into()));
        draw(&mut app, 80, 24);
        key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        assert!(app.palette.is_none());
    }
}
