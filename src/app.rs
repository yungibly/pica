use crate::syntax::{Highlighter, Language};
use crate::{
    clipboard::{self, Clipboard},
    file_io::{ExternalChange, FileState},
    projection::{Affinity, Fill, FillKind, Parsed, Projection, Resume, Window, safe_text},
    search::{
        Action as SearchAction, Button as SearchButton, FieldDrag, FieldGlyph, FieldMap, Focus,
        Geometry as SearchGeometry, Search, contains,
    },
};
use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use pica::{BlockKind, Document, InlineStyle, MarkdownSnapshot, Selection, editing::Indent};
use ratatui::{
    Frame,
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Clear, Paragraph},
};
use std::{cell::Cell, io, path::PathBuf};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

pub(crate) use crate::theme::document_style;
use crate::theme::{self, Theme, palette};
use crate::ui;

pub(crate) fn chrome_style() -> Style {
    let colors = palette();
    Style::default().fg(colors.chrome_text).bg(colors.chrome)
}

pub(crate) fn chrome_muted() -> Style {
    chrome_style().fg(palette().chrome_muted)
}

pub(crate) fn chrome_active() -> Style {
    theme::highlight(chrome_style().fg(palette().accent), palette().active)
        .add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
}

fn chrome_field() -> Style {
    chrome_style().bg(palette().field)
}

fn chrome_focus() -> Style {
    chrome_style().fg(palette().accent)
}

/// The keyboard reference, grouped the way people look for it. Function
/// keys still work as silent aliases but are never listed here.
const HELP: &[(&str, &[(&str, &str)])] = &[
    (
        "Files and tabs",
        &[
            ("Ctrl+S", "Save"),
            ("Ctrl+P / Ctrl+O", "Open a file"),
            ("Ctrl+Shift+F", "Find in files"),
            ("Ctrl+T", "New tab"),
            ("Alt+, / Alt+.", "Previous / next tab"),
            ("Ctrl+Q", "Close tab; the last quits"),
            ("Ctrl+E", "Commands: Save as, more"),
        ],
    ),
    (
        "Editing",
        &[
            ("Ctrl+Z / Ctrl+Y", "Undo / redo"),
            ("Ctrl+C / X / V", "Copy / cut / paste"),
            ("Ctrl+K", "Cut line; repeat to add"),
            ("Ctrl+D", "Duplicate line/selection"),
            ("Ctrl+/ or Alt+/", "Comment or uncomment"),
            ("Tab / Shift+Tab", "Indent / outdent lines"),
            ("Alt+↑ / Alt+↓", "Move lines"),
            ("Alt+Shift+↑ / ↓", "Duplicate lines"),
            ("Enter", "New line, keeping indent"),
            ("Alt+Enter", "Plain new line"),
        ],
    ),
    (
        "Moving and selecting",
        &[
            ("Home", "Line text, then line start"),
            ("Ctrl+Home / End", "Start / end of file"),
            ("Ctrl+L", "Go to line"),
            ("Ctrl+← / →", "Move by word"),
            ("Shift+arrows", "Extend the selection"),
            ("Ctrl+Backspace", "Delete a word"),
            ("Ctrl+A", "Select all"),
        ],
    ),
    (
        "Finding",
        &[
            ("Ctrl+F", "Find"),
            ("F3 / Shift+F3", "Next / previous match"),
            ("Ctrl+R in Find", "Replace"),
            ("Alt+R / Alt+A", "Replace one / all"),
            ("Alt+C in Find", "Match or ignore case"),
            ("Tab", "Switch Find and With"),
        ],
    ),
    (
        "Markdown",
        &[
            ("Ctrl+R", "Live or source view"),
            ("Ctrl+B", "Bold"),
            ("Alt+I", "Italic"),
            ("Alt+`", "Inline code"),
            ("Alt+T", "Toggle task"),
            ("Enter", "Continue a list"),
            ("Tab / Shift+Tab", "Nest / lift a list item"),
        ],
    ),
    (
        "View",
        &[
            ("Ctrl+R", "Line numbers in code"),
            ("Alt+Z", "Word wrap on or off"),
            ("Alt+L", "Open link; or Ctrl+click"),
            ("Ctrl+E", "Outline, headings, themes"),
            ("Ctrl+G", "This help"),
        ],
    ),
];

/// Presses on one cell this close together are one double or triple click.
const MULTI_CLICK: std::time::Duration = std::time::Duration::from_millis(400);

/// A left press on the text: when and where, the caret it placed, the text
/// it saw, and its place in a run of clicks.
struct Click {
    at: std::time::Instant,
    cell: (u16, u16),
    offset: usize,
    version: Version,
    count: u8,
}

thread_local! {
    /// The indentation chosen for every file, or `None` to follow each file.
    static INDENT: Cell<Option<Indent>> = const { Cell::new(None) };
}

pub(crate) fn indent_preference() -> Option<Indent> {
    INDENT.get()
}

pub(crate) fn set_indent_preference(indent: Option<Indent>) {
    INDENT.set(indent);
}

/// "tabs", "1 space" or "4 spaces".
pub(crate) fn indent_name(indent: Indent) -> String {
    match indent {
        Indent::Tabs => "tabs".to_owned(),
        Indent::Spaces(1) => "1 space".to_owned(),
        Indent::Spaces(width) => format!("{width} spaces"),
    }
}

/// A document and one of its revisions: `(Document::id, revision)`.
type Version = (u64, u64);

type LayoutKey = (
    Version,
    Vec<std::ops::Range<usize>>,
    usize,
    bool,
    Theme,
    crate::icons::IconSet,
    // The width of a tab character.
    usize,
);

/// Files larger than this open in large-file mode: plain source, without
/// Markdown analysis, live rendering, or highlighting.
pub(crate) const LARGE_FILE: usize = 256 * 1024;
/// Large-file mode ends only once a file shrinks below this, so editing near
/// the threshold does not switch views back and forth.
const LARGE_FILE_EXIT: usize = 192 * 1024;
/// Rows laid out past the viewport beyond the screen of overscan, so small
/// scrolls reuse the window.
const OVERSCAN: usize = 4;
/// Markdown code blocks larger than this keep saved lexer states; smaller
/// ones are lexed from their start for each window.
const LARGE_FENCE: usize = 8 * 1024;
/// Documents up to this size count words on every edit; larger ones count
/// when typing pauses.
const EAGER_WORD_COUNT: usize = 8 * 1024;

/// A file changed on disk is reloaded into a clean buffer only once it has
/// been left alone this long, so a file caught half written is not shown.
const SETTLE: std::time::Duration = std::time::Duration::from_millis(100);

/// A file found empty while the buffer holds text is reloaded only once it
/// has stayed empty this long. Many programs empty a file and fill it a
/// moment later; shown in between, the document would be empty and the
/// reader's place lost.
const EMPTIED: std::time::Duration = std::time::Duration::from_secs(1);

/// Windows skip at least this many rows of a long line when they resume
/// inside it; nearer rows are cheaper to lay out than to look up.
const LONG_LINE_ROWS: usize = 32;

/// The layout width with word wrap off. A line longer than this still
/// continues on the next row, so one enormous line never costs more than
/// the rows shown: each is laid out whole, however far the view has
/// scrolled sideways. At this width a screen of the longest rows still
/// lays out in a couple of dozen milliseconds, and a row is already more
/// than a dozen screens long.
const UNWRAPPED_WIDTH: usize = 4_000;
/// Cells of a line kept in view beyond the caret when the view scrolls
/// sideways to follow it.
const SIDE_MARGIN: usize = 4;
/// Cells the view moves for one notch of a sideways wheel.
const SIDE_STEP: usize = 6;

/// Where the rows of one long source line begin, from earlier layouts of a
/// source view, so a window inside the line can resume near it.
struct Wraps {
    document: u64,
    revision: u64,
    width: usize,
    /// The width of a tab character these rows were laid out with.
    tab: usize,
    /// The line's start, which is its first row's.
    start: usize,
    rows: Vec<usize>,
}

/// The first visible row: `row` rows into the layout of zero-based source
/// line `line`. A line, unlike a row number, survives relayout.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Anchor {
    line: usize,
    row: usize,
}

#[derive(Debug, PartialEq, Eq)]
enum Overlay {
    None,
    Help,
    Quit,
    Reload,
    SaveAs { quit_after: bool },
    Search { replace: bool },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MessageOrigin {
    General,
    Clipboard,
    Disk,
}

pub struct App {
    pub document: Document,
    file: Option<FileState>,
    pub live: bool,
    /// Line numbers in code, plain-text and source views: micro's ruler.
    pub ruler: bool,
    markdown: bool,
    /// Detected for other text files; Markdown highlights fenced code itself.
    language: Option<&'static Language>,
    /// Large-file mode, which overrides `live` without changing it.
    large: bool,
    parsed: Parsed,
    /// The document and revision `parsed` describes.
    analyzed: Version,
    /// Highlights the visible window of a code file.
    highlighter: Option<Highlighter>,
    /// The document whose lexer states `highlighter` holds.
    highlighted: u64,
    /// Saved lexer states for large Markdown code blocks, by block start.
    fences: Vec<(usize, Highlighter)>,
    fence_document: u64,
    wraps: Option<Wraps>,
    /// Laid out for the rows around the viewport only.
    pub projection: Projection,
    pub viewport: Rect,
    /// The top visible row, local to `projection`.
    pub scroll: usize,
    /// The top visible row, by source line, kept across relayout.
    top: Anchor,
    /// Word wrap. Off, code, plain text and Markdown source keep each line
    /// on one row and the view scrolls sideways; the live view always
    /// wraps. The workspace sets this.
    pub(crate) wrap: bool,
    /// The first visible column of an unwrapped view.
    side: usize,
    /// The destination of a link the pointer asked to follow; the workspace
    /// takes it, since opening one may add a tab.
    pub(crate) link_request: Option<String>,
    /// The key that opens links, for the status line; the workspace sets it.
    pub(crate) link_key: String,
    preferred_column: Option<usize>,
    affinity: Affinity,
    dragging: bool,
    follow_cursor: bool,
    /// Set by a navigation jump: the next draw places the caret's row at a
    /// reading position instead of just inside the viewport.
    reveal: bool,
    anchor_screen_row: Option<usize>,
    clipboard: Clipboard,
    /// Consecutive Ctrl+K cuts collect into one clipboard entry: the revision
    /// and caret the last cut left behind, and everything cut so far.
    cut_chain: Option<(u64, usize, String)>,
    /// The last Find query, kept for Ctrl+N and Ctrl+P after Find closes.
    last_query: String,
    search: Search,
    search_geometry: SearchGeometry,
    field_drag: Option<FieldDrag>,
    overlay: Overlay,
    help_scroll: usize,
    reload_prompt_visible: Cell<bool>,
    last_disk_change: Option<ExternalChange>,
    word_count: Cell<Option<(Version, usize)>>,
    /// The smallest indentation step of a revision, for indent guides.
    indent_unit: Cell<Option<(Version, usize, Option<usize>)>>,
    /// The indentation style a revision's own lines show, for Tab.
    detected_indent: Cell<Option<(Version, Option<Indent>)>>,
    last_input: std::time::Instant,
    /// The latest left press on the text, for telling a double or triple
    /// click from separate ones.
    last_click: Option<Click>,
    /// What a double or triple click selected, and whether by word or line;
    /// a drag from it extends by the same unit.
    click_unit: Option<(u8, std::ops::Range<usize>)>,
    pub should_exit: bool,
    message: String,
    message_is_error: bool,
    message_origin: MessageOrigin,
    layout_key: Option<LayoutKey>,
    editor_area: Rect,
    terminal_height: u16,
    terminal_width: u16,
    /// Whether the top row is reserved for a header (tabs or a title).
    /// The workspace clears it for a lone document, as micro does.
    pub(crate) header: bool,
    /// The workspace's name for this tab, shown in the status line.
    pub(crate) label: Option<String>,
    /// Set when the user switches live/source; the workspace remembers it.
    pub(crate) view_toggled: bool,
    /// With keys bound in `keys.conf`: the keys that now open the command
    /// palette, the help sheet and a file, each empty when no key does.
    pub(crate) custom_keys: Option<(String, String, String)>,
    /// Find's case choice changed and has yet to be saved.
    pub(crate) case_toggled: bool,
    /// Indent guides in code and source views; the workspace sets this.
    pub(crate) guides: bool,
    /// A version on disk that could not be loaded into a clean buffer, so
    /// the reason is said once and not every second.
    unloadable: Option<crate::file_io::Fingerprint>,
    /// How long a changed file must be left alone before it is reloaded.
    settle: std::time::Duration,
    /// The Save As dialog, while `Overlay::SaveAs` is open.
    save_as: save_as::SaveAs,
    /// Where Save As starts for a document without a file of its own.
    save_hint: Option<PathBuf>,
}

impl App {
    pub(crate) fn open_bounded(path: PathBuf, max_bytes: usize) -> io::Result<Self> {
        let markdown = is_markdown(&path);
        let language = (!markdown).then(|| Language::for_path(&path)).flatten();
        let (text, file) = FileState::open_bounded(path, max_bytes)?;
        if text.contains('\0') {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "This file contains binary NUL bytes; choose a UTF-8 text file",
            ));
        }
        let mut app = Self::new(text, Some(file), markdown);
        if language.is_some() {
            app.language = language;
            app.refresh_mode();
        }
        Ok(app)
    }

    /// Restore recovery content in a detached, explicitly unsaved tab. Selection
    /// is clamped to complete graphemes; even an empty buffer remains dirty until
    /// Save As succeeds. Restoring never writes to its former disk path.
    pub(crate) fn recovered(
        text: String,
        selection: Selection,
        live: bool,
        markdown: bool,
    ) -> Self {
        let mut app = Self::new(text, None, markdown);
        app.document = Document::unsaved(app.document.text());
        let selection = Selection {
            anchor: app.document.floor_grapheme_boundary(selection.anchor),
            head: app.document.floor_grapheme_boundary(selection.head),
        };
        app.document
            .set_selection(selection)
            .expect("clamped recovery selection");
        app.live = live && markdown;
        app
    }

    /// Poll the file on disk. A buffer without unsaved edits follows its
    /// file: a changed file is reloaded in place, keeping the reader's place.
    /// A buffer with edits is never touched: the change is reported, and
    /// Reload and Save as decide. Edits that were undone count, while Ctrl+Y
    /// can still bring them back: a reload starts history afresh from the
    /// disk's text and would drop them. Typing groups are left alone either
    /// way. Returns whether to redraw.
    pub(crate) fn check_external_change(&mut self) -> bool {
        let Some(file) = &mut self.file else {
            return false;
        };
        let status = file.external_change();
        let undone = !self.document.is_dirty() && self.document.can_redo();
        if status == ExternalChange::Changed && !self.document.is_dirty() && !undone {
            return self.follow_disk();
        }
        if self.last_disk_change.as_ref() == Some(&status) {
            return false;
        }
        self.last_disk_change = Some(status.clone());
        self.unloadable = None;
        let message = match status {
            ExternalChange::Unchanged => {
                if self.message_origin == MessageOrigin::Disk {
                    self.message.clear();
                    self.message_is_error = false;
                    self.message_origin = MessageOrigin::General;
                    return true;
                }
                return false;
            }
            ExternalChange::Changed if undone => {
                "Disk file changed; not reloaded, so Ctrl+Y can still redo. Ctrl+E: Reload".into()
            }
            ExternalChange::Changed => {
                "Disk file changed; your text is intact. Ctrl+E: Reload or Save as".into()
            }
            ExternalChange::Missing => {
                "Disk file is missing; your text is intact. Ctrl+E: Save as, or restore the file"
                    .into()
            }
            ExternalChange::Unreadable(error) => format!(
                "Cannot read disk file: {error}. Your text is intact; Ctrl+E: Reload or Save as"
            ),
        };
        self.set_message(message);
        self.message_origin = MessageOrigin::Disk;
        true
    }

    /// Reload clean files immediately; dirty buffers require a visible Y/N
    /// confirmation. Read and history-capacity errors always retain local text.
    pub(crate) fn request_reload(&mut self) {
        self.document.break_undo_group();
        if self.has_modal() {
            return;
        }
        if self.file.is_none() {
            self.inform("This buffer has no disk file. Save it first with Ctrl+S");
        } else if self.document.is_dirty() {
            self.overlay = Overlay::Reload;
            self.reload_prompt_visible.set(false);
        } else {
            self.reload_from_disk();
        }
    }

    /// A clean buffer's file changed: load the new version where the reader
    /// is. Nothing of the user's is replaced, and Ctrl+Z brings back the
    /// text from before: one step for a run of these, however long. A file
    /// still being written, or one that cannot be read as text, is left for
    /// a later look; the second is said once.
    fn follow_disk(&mut self) -> bool {
        // Not under a dialog or a drag in progress; the next look will do.
        if self.has_modal() || self.dragging {
            return false;
        }
        let Some(file) = &self.file else {
            return false;
        };
        let stamp = file.disk_stamp();
        if stamp.is_some() && stamp == self.unloadable {
            return false;
        }
        let emptied = stamp.as_ref().is_some_and(|stamp| stamp.is_empty())
            && !self.document.text().is_empty();
        let quiet = if emptied {
            self.settle.max(EMPTIED)
        } else {
            self.settle
        };
        if !file.settled(quiet) {
            return false;
        }
        let again = self.document.following();
        // `None`: nothing to say, the next look will do.
        let result = file
            .reload_bounded(8 * 1024 * 1024)
            .map_err(|error| match error.kind() {
                io::ErrorKind::Interrupted => None,
                io::ErrorKind::InvalidData => {
                    Some("On disk the file is no longer text pica can open".to_owned())
                }
                _ => Some(format!(
                    "The file changed on disk and cannot be loaded: {}",
                    crate::file_io::explain(&error)
                )),
            })
            .and_then(|(text, file)| {
                self.accept_disk(text, file, true)
                    .map_err(|error| Some(error.to_string()))
            });
        match result {
            Ok(_) => {
                // A notice, unless a problem of another kind is showing.
                if !self.message_is_error || self.message_origin == MessageOrigin::Disk {
                    // A run of these is one undo step: see `follow_saved`.
                    self.message = if again {
                        "Changed on disk again: reloaded · Ctrl+Z undoes these reloads"
                    } else {
                        "Changed on disk: reloaded · Ctrl+Z restores the previous text"
                    }
                    .into();
                    self.message_is_error = false;
                    self.message_origin = MessageOrigin::General;
                }
                true
            }
            Err(None) => false,
            Err(Some(reason)) => {
                self.unloadable = stamp;
                self.last_disk_change = Some(ExternalChange::Changed);
                self.set_message(format!("{reason}. Your text is intact"));
                self.message_origin = MessageOrigin::Disk;
                true
            }
        }
    }

    /// Take `text` from disk as the document, one undo step, with `file` as
    /// its new baseline. The caret and the top of the view stay with the
    /// text they were on. `followed` is for a reload nobody asked for: a
    /// run of those shares one undo step.
    fn accept_disk(
        &mut self,
        text: String,
        file: FileState,
        followed: bool,
    ) -> Result<bool, pica::EditError> {
        let top = self.top.line.min(self.document.line_count() - 1);
        let top =
            pica::document::carried(self.document.text(), &text, self.document.line_start(top));
        let changed = if followed {
            self.document.follow_saved(text)?
        } else {
            self.document.reload_saved(text)?
        };
        self.file = Some(file);
        self.last_disk_change = None;
        self.unloadable = None;
        if changed {
            let line = self.document.line_index(top);
            if self.document.line_start(line) != top {
                // The top line itself changed; begin at its first row.
                self.top.row = 0;
            }
            self.top.line = line;
        }
        self.refresh_mode();
        self.layout_key = None;
        self.affinity = Affinity::Downstream;
        Ok(changed)
    }

    fn reload_from_disk(&mut self) {
        let result = self
            .file
            .as_ref()
            .ok_or_else(|| io::Error::other("This buffer has no disk file"))
            .and_then(|file| file.reload_bounded(8 * 1024 * 1024));
        match result {
            Ok((text, file)) => match self.accept_disk(text, file, false) {
                Ok(changed) => {
                    self.deactivate();
                    self.preferred_column = None;
                    self.follow_cursor = true;
                    self.message = if changed {
                        "Reloaded disk version · Ctrl+Z restores previous text"
                    } else {
                        "Disk version already matches your text"
                    }
                    .into();
                    self.message_is_error = false;
                    self.message_origin = MessageOrigin::General;
                }
                Err(error) => {
                    self.overlay = Overlay::None;
                    self.reload_prompt_visible.set(false);
                    self.set_message(error.to_string());
                }
            },
            Err(error) => {
                self.overlay = Overlay::None;
                self.reload_prompt_visible.set(false);
                self.set_message(format!(
                    "Reload failed: {}. Your text is intact",
                    crate::file_io::explain(&error)
                ));
            }
        }
    }

    pub(crate) fn path(&self) -> Option<&std::path::Path> {
        self.file.as_ref().map(|file| file.path.as_path())
    }

    pub(crate) fn has_modal(&self) -> bool {
        matches!(
            self.overlay,
            Overlay::Help | Overlay::SaveAs { .. } | Overlay::Quit | Overlay::Reload
        )
    }

    pub(crate) fn workspace_commands_allowed(&self) -> bool {
        !matches!(
            self.overlay,
            Overlay::SaveAs { .. } | Overlay::Quit | Overlay::Reload
        )
    }

    pub(crate) fn saving_as(&self) -> bool {
        matches!(self.overlay, Overlay::SaveAs { .. })
    }

    /// The question this editor is asking that one key answers, by kind:
    /// whether to save before quitting, to reload over edits, or to go
    /// ahead with what Save As found in the way.
    pub(crate) fn question(&self) -> Option<u8> {
        match self.overlay {
            Overlay::Quit => Some(1),
            Overlay::Reload => Some(2),
            Overlay::SaveAs { .. } => self.save_as.question_kind(),
            Overlay::None | Overlay::Help | Overlay::Search { .. } => None,
        }
    }

    /// Show a problem the user must not miss. It stays through typing and
    /// movement until Esc dismisses it or its cause goes away.
    pub(crate) fn set_message(&mut self, message: impl Into<String>) {
        self.message = message.into();
        self.message_is_error = true;
        self.message_origin = MessageOrigin::General;
    }

    /// What the bottom line has to say, if anything.
    pub(crate) fn message(&self) -> &str {
        &self.message
    }

    /// Show a notice that the next keypress, paste or click clears. It never
    /// replaces a problem that is still showing.
    pub(crate) fn inform(&mut self, message: impl Into<String>) {
        if !self.message_is_error {
            self.message = message.into();
            self.message_origin = MessageOrigin::General;
        }
    }

    /// Clear a notice, as any keypress does; a problem stays until dismissed.
    /// The workspace calls this for the keys it handles without the editor.
    pub(crate) fn clear_notice(&mut self) {
        if !self.message_is_error {
            self.message.clear();
        }
    }

    fn clipboard_feedback(&mut self, message: String, failed: bool) {
        if failed {
            self.set_message(message);
            self.message_origin = MessageOrigin::Clipboard;
        } else {
            if self.message_origin == MessageOrigin::Clipboard {
                self.message_is_error = false;
            }
            self.inform(message);
        }
    }

    pub(crate) fn deactivate(&mut self) {
        self.document.break_undo_group();
        self.reload_prompt_visible.set(false);
        self.overlay = Overlay::None;
        self.close_save_as();
        if !self.search.query.text().is_empty() {
            self.last_query = self.search.query.text().to_owned();
        }
        self.search = Search::default();
        self.cut_chain = None;
        self.search_geometry = SearchGeometry::default();
        self.field_drag = None;
        self.dragging = false;
        self.anchor_screen_row = None;
    }

    pub(crate) fn save_for_workspace(&mut self) {
        self.save(false);
    }

    pub(crate) fn workspace_event(&mut self, event: Event, clipboard: &mut Clipboard) {
        // Workspace owns the one session clipboard; per-document placeholders
        // never create a native worker and cannot retain a stale internal copy.
        std::mem::swap(&mut self.clipboard, clipboard);
        self.handle_event(event);
        std::mem::swap(&mut self.clipboard, clipboard);
    }

    pub(crate) fn enable_workspace_clipboard(&mut self, clipboard: &mut Clipboard) {
        std::mem::swap(&mut self.clipboard, clipboard);
        self.enable_system_clipboard();
        std::mem::swap(&mut self.clipboard, clipboard);
    }

    pub fn open(path: Option<PathBuf>) -> io::Result<Self> {
        match path {
            Some(path) => Self::open_bounded(path, 8 * 1024 * 1024),
            None => Ok(Self::new(String::new(), None, true)),
        }
    }

    /// Piped input opens untitled and unsaved, as plain text: logs and diffs
    /// must not render as Markdown. Empty input is an ordinary empty buffer.
    pub(crate) fn piped(text: String) -> Self {
        let mut app = Self::new(text, None, false);
        if !app.document.text().is_empty() {
            app.document = Document::unsaved(app.document.text());
        }
        app
    }

    pub(crate) fn is_markdown(&self) -> bool {
        self.markdown
    }

    pub(crate) fn language(&self) -> Option<&'static Language> {
        self.language
    }

    /// Whether Markdown renders live: the preference, unless the file is large.
    pub(crate) fn live_view(&self) -> bool {
        self.live && !self.large
    }

    /// Markdown structure applies: not in large-file mode or other files.
    pub(crate) fn markdown_analysis(&self) -> bool {
        self.markdown && !self.large
    }

    /// One parse per revision gives rendering, the snapshot, and the
    /// outline. Code highlighting comes from `highlighter`, a window at a time.
    fn analysis(&self) -> Parsed {
        let revision = self.document.revision();
        if self.markdown_analysis() {
            return Parsed::markdown(self.document.text(), revision);
        }
        let snapshot = MarkdownSnapshot {
            revision,
            ..MarkdownSnapshot::default()
        };
        Parsed::new(self.document.text(), snapshot, false, None)
    }

    /// The headings of the current revision, from the shared analysis; `None`
    /// when the document has no Markdown analysis.
    pub(crate) fn outline(&mut self) -> Option<&[crate::projection::OutlineEntry]> {
        self.ensure_parsed();
        self.markdown_analysis()
            .then_some(self.parsed.outline.as_slice())
    }

    /// Re-evaluate large-file mode, highlighting, and analysis after the
    /// text, path, or language changes.
    fn refresh_mode(&mut self) {
        let length = self.document.text().len();
        let large = if self.large {
            length >= LARGE_FILE_EXIT
        } else {
            length > LARGE_FILE
        };
        // Plain text loses nothing, so only files that render say so.
        let lost = if self.markdown {
            Some("plain source view without Markdown rendering")
        } else {
            self.language.map(|_| "no syntax highlighting")
        };
        if large
            && !self.large
            && let Some(lost) = lost
        {
            self.inform(format!("Large file ({} KiB): {lost}", length / 1024));
        }
        self.large = large;
        self.highlighter = match (self.language, self.highlighter.take()) {
            (Some(language), Some(kept)) if !large && kept.language() == language => Some(kept),
            (Some(language), _) if !large => Some(Highlighter::new(language)),
            _ => None,
        };
        self.parsed = self.analysis();
        self.analyzed = self.version();
        self.layout_key = None;
    }

    /// Bring the analysis up to the current revision, theme, and mode.
    fn ensure_parsed(&mut self) {
        let length = self.document.text().len();
        if (self.large && length < LARGE_FILE_EXIT) || (!self.large && length > LARGE_FILE) {
            self.refresh_mode();
        }
        if self.analyzed != self.version()
            || self.parsed.theme != theme::current_theme()
            || self.parsed.icons != crate::icons::current()
        {
            self.parsed = self.analysis();
            self.analyzed = self.version();
        }
    }

    /// Identifies the text: the document and its revision.
    fn version(&self) -> Version {
        (self.document.id(), self.document.revision())
    }

    fn new(text: String, file: Option<FileState>, markdown: bool) -> Self {
        let document = Document::new(text);
        let mut app = Self {
            document,
            file,
            live: markdown,
            ruler: true,
            markdown,
            language: None,
            large: false,
            parsed: Parsed::stale(),
            analyzed: (u64::MAX, u64::MAX),
            highlighter: None,
            highlighted: u64::MAX,
            fences: Vec::new(),
            fence_document: u64::MAX,
            wraps: None,
            projection: Projection::default(),
            viewport: Rect::default(),
            scroll: 0,
            top: Anchor::default(),
            wrap: true,
            side: 0,
            link_request: None,
            link_key: String::new(),
            preferred_column: None,
            affinity: Affinity::Downstream,
            dragging: false,
            follow_cursor: true,
            reveal: false,
            anchor_screen_row: None,
            clipboard: Clipboard::internal(),
            cut_chain: None,
            last_query: String::new(),
            search: Search::default(),
            search_geometry: SearchGeometry::default(),
            field_drag: None,
            overlay: Overlay::None,
            help_scroll: 0,
            reload_prompt_visible: Cell::new(false),
            last_disk_change: None,
            word_count: Cell::new(None),
            indent_unit: Cell::new(None),
            detected_indent: Cell::new(None),
            last_input: std::time::Instant::now(),
            last_click: None,
            click_unit: None,
            should_exit: false,
            message: String::new(),
            message_is_error: false,
            message_origin: MessageOrigin::General,
            layout_key: None,
            editor_area: Rect::new(0, 0, 80, 24),
            terminal_height: 24,
            terminal_width: 80,
            header: true,
            label: None,
            view_toggled: false,
            custom_keys: None,
            case_toggled: false,
            guides: false,
            unloadable: None,
            settle: SETTLE,
            save_as: save_as::SaveAs::default(),
            save_hint: None,
        };
        app.refresh_mode();
        app
    }

    pub fn handle_event(&mut self, event: Event) {
        self.last_input = std::time::Instant::now();
        // Only direct text entry may continue a typing group. UI commands,
        // failed saves, view changes and pointer gestures must end it too.
        let typing = self.overlay == Overlay::None
            && matches!(&event, Event::Key(key)
                if key.kind != KeyEventKind::Release
                    && matches!(key.code, KeyCode::Char(_))
                    && !key.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT));
        if !typing && !matches!(&event, Event::Key(key) if key.kind == KeyEventKind::Release) {
            self.document.break_undo_group();
        }
        // Only an uninterrupted run of Ctrl+K presses collects lines.
        let passive = match &event {
            Event::Key(key) => {
                key.kind == KeyEventKind::Release
                    || (key.code == KeyCode::Char('k')
                        && key.modifiers.contains(KeyModifiers::CONTROL))
            }
            Event::Resize(..) | Event::FocusGained | Event::FocusLost => true,
            Event::Mouse(mouse) => mouse.kind == MouseEventKind::Moved,
            Event::Paste(_) => false,
        };
        if !passive {
            self.cut_chain = None;
        }
        if !self.message_is_error
            && (matches!(&event, Event::Key(key) if key.kind != KeyEventKind::Release)
                || matches!(&event, Event::Paste(text) if !text.is_empty())
                || matches!(&event, Event::Mouse(mouse) if mouse.kind == MouseEventKind::Down(MouseButton::Left)))
        {
            self.message.clear();
        }
        let before = (self.document.revision(), self.document.selection().head);
        match event {
            Event::Key(key) if key.kind != KeyEventKind::Release => {
                self.search_geometry = SearchGeometry::default();
                self.field_drag = None;
                self.key(key);
            }
            Event::Paste(text) if !text.is_empty() => {
                self.search_geometry = SearchGeometry::default();
                self.field_drag = None;
                if matches!(self.overlay, Overlay::Search { .. }) {
                    self.insert_search_text(&text);
                } else if self.saving_as() {
                    self.save_as_insert(&text, true);
                } else if self.overlay == Overlay::None {
                    self.finish_gesture();
                    self.document.insert(&text);
                }
            }
            Event::Mouse(event) if matches!(self.overlay, Overlay::Search { .. }) => {
                self.search_mouse(event)
            }
            Event::Mouse(event) if self.overlay == Overlay::None => self.mouse(event),
            Event::Resize(width, height) => {
                self.reload_prompt_visible.set(false);
                self.save_as.hide_question();
                self.terminal_height = height;
                self.terminal_width = width;
                self.dragging = false;
                self.layout_key = None;
                self.follow_cursor = true;
                self.search_geometry = SearchGeometry::default();
                self.field_drag = None;
            }
            _ => {}
        }
        if self.document.revision() != before.0 && self.document.selection().head != before.1 {
            self.affinity = Affinity::Downstream;
        }
    }

    /// Switch all UI surfaces on this thread; cached layouts refresh at draw.
    pub(crate) fn set_theme(&mut self, theme: Theme) {
        theme::set_theme(theme);
        self.layout_key = None;
    }

    /// Reveal a source location without retaining a transient search or drag.
    pub(crate) fn jump_to_source(&mut self, offset: usize) {
        self.deactivate();
        self.preferred_column = None;
        self.move_to(offset.min(self.document.text().len()), false);
        self.follow_cursor = true;
        self.reveal = true;
        self.layout_key = None;
    }

    /// Select the first match of `query` on a line, as the picker found it,
    /// or go to the start of the line if the file has changed since.
    pub(crate) fn go_to_match(&mut self, line: usize, query: &str) {
        self.go_to(line, 1);
        let text = self.document.text();
        let start = self.document.selection().head;
        let end = text[start..]
            .find(['\n', '\r'])
            .map_or(text.len(), |length| start + length);
        let found = crate::needle::Needle::new(query)
            .and_then(|needle| needle.matches(text, start).next())
            .filter(|found| found.end <= end);
        if let Some(found) = found {
            self.move_to(found.start, false);
            self.move_to(found.end, true);
        }
        // Find next goes on from here.
        self.last_query = query.to_owned();
    }

    /// The caret's row and column in `projection`, which must hold it; see
    /// `caret_cell`.
    pub fn caret_position(&self) -> (usize, usize) {
        self.projection
            .cursor_with_affinity(self.document.selection().head, self.affinity)
    }

    /// The caret's cell, if the laid-out window holds it.
    fn caret_cell(&self) -> Option<(usize, usize)> {
        self.projection
            .locate(self.document.selection().head)
            .map(|_| self.caret_position())
    }

    /// Lay out what navigation needs and bring the caret into the window,
    /// returning its cell.
    fn prepare_caret(&mut self) -> (usize, usize) {
        self.update_layout();
        if !self.dragging && self.caret_cell().is_none() {
            let height = self.page_height();
            self.place_caret(height / 2, true);
        }
        self.caret_position()
    }

    fn page_height(&self) -> usize {
        usize::from(self.viewport.height).max(1)
    }

    /// The link at `offset` and what it covers: a Markdown link or image
    /// there, or else a web or mail address written out in the text of any
    /// kind of file. A link also answers at its end, where a caret that has
    /// just passed it sits. The analysis must be current.
    fn link_at(&self, offset: usize) -> Option<(std::ops::Range<usize>, String)> {
        let marked = (self.markdown_analysis() && self.analyzed == self.version())
            .then(|| self.parsed.link_at(offset))
            .flatten()
            .map(|link| (link.range.clone(), link.destination.clone()));
        // A link the offset is inside comes before an address it is in or
        // beside, and that before a link it only touches the end of.
        if marked
            .as_ref()
            .is_some_and(|(range, _)| range.contains(&offset))
        {
            return marked;
        }
        let text = self.document.text();
        crate::links::bare_url(text, offset)
            .map(|range| (range.clone(), text[range].to_owned()))
            .or(marked)
    }

    /// The destination of the link under the caret, for the command that
    /// opens it.
    pub(crate) fn link_at_caret(&mut self) -> Option<String> {
        self.ensure_parsed();
        self.link_at(self.document.selection().head)
            .map(|(_, destination)| destination)
    }

    /// The destination of the link drawn in a cell of the window: only a
    /// cell holding the link's own text counts, not the blank beside it.
    fn link_under(&self, row: usize, column: usize) -> Option<String> {
        let glyph = self
            .projection
            .rows(row..row + 1)
            .first()?
            .glyphs
            .iter()
            .find(|glyph| glyph.column <= column && column < glyph.column + glyph.width)?;
        let offset = glyph.source.start;
        (!glyph.source.is_empty())
            .then(|| self.link_at(offset))
            .flatten()
            .filter(|(range, _)| range.contains(&offset))
            .map(|(_, destination)| destination)
    }

    /// The folder relative links are taken from: the document's own, or the
    /// working directory for one that has no file yet.
    pub(crate) fn folder(&self) -> PathBuf {
        self.file
            .as_ref()
            .and_then(|file| file.path.parent())
            .map(PathBuf::from)
            .unwrap_or_default()
    }

    /// Whether lines stay on one row each and the view scrolls sideways:
    /// word wrap is off and the view shows source. Rendered Markdown wraps
    /// regardless; prose that runs off the page cannot be read.
    pub(crate) fn unwrapped(&self) -> bool {
        !self.wrap && !self.live_view()
    }

    /// The first visible column: zero unless the view is unwrapped.
    fn side(&self) -> usize {
        if self.unwrapped() { self.side } else { 0 }
    }

    /// The layout width, before the first draw has measured one. Unwrapped
    /// views lay out in a width no ordinary line reaches.
    fn layout_width(&self) -> usize {
        if self.unwrapped() {
            UNWRAPPED_WIDTH
        } else if self.viewport.width == 0 && self.viewport.height == 0 {
            80
        } else {
            usize::from(self.viewport.width)
        }
    }

    /// Scroll an unwrapped view sideways as little as keeps the caret in
    /// view with a few cells of its line on either side of it. A caret that
    /// fits the first screen brings the view back to the start of the
    /// lines, rather than leaving them cut off for the sake of a few cells.
    fn follow_sideways(&mut self) {
        if !self.unwrapped() {
            self.side = 0;
            return;
        }
        let Some((row, column)) = self.caret_cell() else {
            return;
        };
        let width = usize::from(self.viewport.width);
        if width == 0 {
            return;
        }
        let length = row_width(self.projection.row(row));
        let margin = SIDE_MARGIN.min(width.saturating_sub(2) / 4);
        // The cells that must show to the caret's right: its own, a little
        // of what follows it, and the mark in the last cell while more
        // follows that.
        let end = (length + 1).min(column + margin + 2);
        if self.side > 0 && column < self.side + margin {
            self.side = if end <= width {
                0
            } else {
                column.saturating_sub(margin)
            };
        } else if end > self.side + width {
            self.side = end - width;
        }
        self.side = self.side.min(column);
    }

    fn layout_key(&self) -> LayoutKey {
        let live = self.live_view();
        // Layout depends on the selection only through what it discloses, so
        // caret movement within a block or in source view reuses it.
        let disclosed = if live {
            self.parsed
                .disclosed(self.document.text(), self.document.selection())
        } else {
            Vec::new()
        };
        (
            self.version(),
            disclosed,
            self.layout_width(),
            live,
            theme::current_theme(),
            crate::icons::current(),
            pica::editing::tab_width(),
        )
    }

    /// Lay out the window from zero-based `line` (or the restart point
    /// before it) through the row holding `through` and `after` more rows.
    fn lay_out(&mut self, line: usize, through: usize, before: usize, after: usize) {
        let Some(key) = self.layout_key.clone() else {
            return;
        };
        // Inside a long source line, begin `before` rows above `through`'s
        // row rather than at the line's start.
        let resume = self.resume_point(through, before);
        let line = resume.map_or(line, |_| self.document.line_index(through));
        let document = &self.document;
        let text = document.text();
        let live = key.3;
        let mut line = line.min(document.line_count() - 1);
        while line > 0
            && !self
                .parsed
                .restarts_at(text, document.line_start(line), &key.1, live)
        {
            line -= 1;
        }
        let start = document.line_start(line);
        // Lines are at least a row each, except two joined by concealed
        // syntax, so code highlighting reaches past any row the window holds.
        let last = document
            .line_index(through.min(text.len()))
            .saturating_add(after.saturating_mul(2))
            .saturating_add(4);
        let end = if last >= document.line_count() {
            text.len()
        } else {
            document.line_start(last)
        };
        let code = self.code_styles(start, end);
        let text = self.document.text();
        self.projection = Projection::window(
            text,
            &self.parsed,
            &code,
            &key.1,
            key.2,
            live,
            Window {
                start,
                line: line + 1,
                through: through.max(start),
                after,
                resume,
            },
        );
        self.record_wraps();
    }

    /// Bring the long-line row starts to this revision: rows that end
    /// before an edit keep their starts, and with them the hanging indent
    /// the first row sets; a change before the line drops them all.
    fn update_wraps(&mut self) {
        let (id, revision, width) = (
            self.document.id(),
            self.document.revision(),
            self.layout_width(),
        );
        let changed = self.wraps.as_ref().and_then(|wraps| {
            (wraps.revision != revision).then(|| self.document.first_change_since(wraps.revision))
        });
        let live = self.live_view();
        let Some(wraps) = &mut self.wraps else {
            return;
        };
        if wraps.document != id
            || wraps.width != width
            || wraps.tab != pica::editing::tab_width()
            || live
        {
            self.wraps = None;
            return;
        }
        if let Some(changed) = changed {
            match changed {
                Some(at) if at < wraps.start => {
                    self.wraps = None;
                    return;
                }
                Some(at) => {
                    // A row may begin with a word moved down whole, which
                    // ends by the next row's start. So an edit can move the
                    // start of its own row, and of the row before when it
                    // touches the place where its own row begins.
                    let before = wraps.rows.partition_point(|row| *row < at);
                    wraps.rows.truncate(before.saturating_sub(1).max(1));
                }
                None => {}
            }
            wraps.revision = revision;
        }
    }

    /// A known row of a long line to begin a window at, `before` rows above
    /// the row holding `offset`.
    fn resume_point(&mut self, offset: usize, before: usize) -> Option<Resume> {
        self.update_wraps();
        let wraps = self.wraps.as_ref()?;
        let line = self.document.line_index(wraps.start);
        if self.document.line_start(line) != wraps.start
            || offset < wraps.start
            || offset > self.document.line_content(line).end
        {
            return None;
        }
        let row = wraps.rows.partition_point(|start| *start <= offset) - 1;
        let row = row
            .checked_sub(before)
            .filter(|row| *row >= LONG_LINE_ROWS)?;
        Some(Resume {
            row,
            offset: wraps.rows[row],
        })
    }

    /// Remember where the rows of the first long line in the window begin,
    /// extending what is known of it.
    fn record_wraps(&mut self) {
        if self.live_view() {
            return;
        }
        let projection = &self.projection;
        let rows = projection.rows(0..projection.row_count());
        let mut index = 0;
        let (skipped, count) = loop {
            if index >= rows.len() {
                return;
            }
            let count = 1 + rows[index + 1..]
                .iter()
                .take_while(|row| !row.restart)
                .count();
            let skipped = if index == 0 {
                projection.first_row()
            } else {
                0
            };
            if skipped + count >= LONG_LINE_ROWS * 2 {
                break (skipped, count);
            }
            index += count;
        };
        let first = rows[index].start;
        let start = self.document.line_start(self.document.line_index(first));
        let starts = rows[index..index + count].iter().map(|row| row.start);
        let (id, revision, width) = (
            self.document.id(),
            self.document.revision(),
            self.layout_width(),
        );
        match &mut self.wraps {
            Some(wraps)
                if wraps.document == id
                    && wraps.revision == revision
                    && wraps.width == width
                    && wraps.start == start
                    && wraps.rows.len() >= skipped
                    && wraps.rows.get(skipped).is_none_or(|row| *row == first) =>
            {
                wraps.rows.truncate(skipped);
                wraps.rows.extend(starts);
            }
            _ if skipped == 0 && first == start => {
                self.wraps = Some(Wraps {
                    document: id,
                    revision,
                    width,
                    tab: pica::editing::tab_width(),
                    start,
                    rows: starts.collect(),
                });
            }
            _ => {}
        }
    }

    /// Highlighting for `start..end`: of a code file, from the nearest saved
    /// lexer state; of Markdown, each code block the range reaches. Large
    /// blocks keep saved states too, so neither costs more for its length.
    fn code_styles(&mut self, start: usize, end: usize) -> Vec<(std::ops::Range<usize>, Style)> {
        let document = &self.document;
        let text = document.text();
        let id = document.id();
        let unchanged = |highlighter: &Highlighter| {
            highlighter
                .revision()
                .and_then(|revision| document.first_change_since(revision))
                .unwrap_or(usize::MAX)
        };
        if let Some(highlighter) = &mut self.highlighter {
            if self.highlighted != id {
                // Saved lexer states belong to another document.
                *highlighter = Highlighter::new(highlighter.language());
                self.highlighted = id;
            }
            let whole = pica::markdown::bom_len(text)..text.len();
            let changed = unchanged(highlighter);
            return crate::projection::code_styles(highlighter.window(
                text,
                std::slice::from_ref(&whole),
                document.revision(),
                changed,
                start,
                end,
            ));
        }
        if self.fence_document != id {
            self.fences.clear();
            self.fence_document = id;
        }
        let mut spans = Vec::new();
        for (block, lines, language) in self.parsed.code_blocks(start..end) {
            let size = lines.last().map_or(0, |line| line.end) - block;
            if size <= LARGE_FENCE {
                let reached = lines.partition_point(|line| line.start < end);
                spans.extend(
                    crate::syntax::highlight(language, text, &lines[..reached])
                        .into_iter()
                        .filter(|(span, _)| span.end > start),
                );
                continue;
            }
            // Keep a few large blocks' saved states, keyed by where the
            // block starts; an edit above it moves it and starts afresh.
            let found = self
                .fences
                .iter()
                .position(|(at, highlighter)| *at == block && highlighter.language() == language);
            let mut entry = match found {
                Some(index) => self.fences.remove(index),
                None => (block, Highlighter::new(language)),
            };
            let changed = unchanged(&entry.1);
            spans.extend(
                entry
                    .1
                    .window(text, lines, document.revision(), changed, start, end),
            );
            self.fences.push(entry);
            if self.fences.len() > 4 {
                self.fences.remove(0);
            }
        }
        crate::projection::code_styles(spans)
    }

    /// Lay out the viewport from the top anchor, with a few lines above it
    /// and a few rows below, plus `above` and `below` more rows for a move.
    fn lay_out_top(&mut self, above: usize, below: usize) {
        let height = self.page_height();
        let line = self.top.line.min(self.document.line_count() - 1);
        let start = self.document.line_start(line);
        // The top row's start, when a long line's rows are known.
        self.update_wraps();
        let top = self
            .wraps
            .as_ref()
            .filter(|wraps| wraps.start == start)
            .filter(|_| self.top.row >= LONG_LINE_ROWS + above + OVERSCAN)
            .and_then(|wraps| wraps.rows.get(self.top.row))
            .copied();
        let mut back = above + OVERSCAN;
        loop {
            match top {
                Some(top) => self.lay_out(line, top, above + OVERSCAN, height + below + OVERSCAN),
                None => self.lay_out(
                    line.saturating_sub(back),
                    start,
                    0,
                    self.top.row + height + below + OVERSCAN,
                ),
            }
            let skipped = self.projection.first_row();
            self.scroll = if skipped > 0 {
                self.top.row - skipped
            } else {
                self.projection.first_row_at(start) + self.top.row
            }
            .min(self.projection.row_count() - 1);
            // Each line is at least one row, so this rarely repeats.
            if self.scroll >= above || self.projection.start() == 0 || back > line {
                break;
            }
            back = back * 2 + above;
        }
    }

    /// Whether the window holds the viewport and the row after it, or
    /// reaches the end of the document.
    fn covers(&self) -> bool {
        self.projection.row_count().saturating_sub(self.scroll) > self.page_height()
            || self.projection.complete()
    }

    /// Hold `above` rows above the top row and `below` past the viewport,
    /// where the document has them, for a scroll or a move across rows.
    fn reach(&mut self, above: usize, below: usize) {
        let rows = self.projection.row_count();
        let enough_above = self.scroll >= above || self.projection.start() == 0;
        let enough_below = rows.saturating_sub(self.scroll) > self.page_height() + below
            || self.projection.complete();
        if self.dragging || (enough_above && enough_below) {
            return;
        }
        self.top = self.anchor_at(self.scroll);
        self.lay_out_top(above, below);
    }

    /// The top anchor for window row `row`.
    fn anchor_at(&self, row: usize) -> Anchor {
        let restart = self.projection.restart_row(row);
        if !self.projection.row(restart).restart {
            // The window resumed inside a long line.
            return Anchor {
                line: self.document.line_index(self.projection.row(0).start),
                row: self.projection.first_row() + row,
            };
        }
        Anchor {
            line: self.document.line_index(self.projection.row(restart).start),
            row: row - restart,
        }
    }

    /// Bring the analysis and window up to date for the current revision,
    /// selection, and width. A drag keeps its geometry until it ends.
    fn update_layout(&mut self) {
        self.ensure_parsed();
        if self.dragging {
            return;
        }
        let key = self.layout_key();
        if self.layout_key.as_ref() != Some(&key) {
            self.layout_key = Some(key);
            self.lay_out_top(0, 0);
            // Keep the caret on its screen row when disclosure reflows text.
            if let Some(screen_row) = self.anchor_screen_row.take() {
                match self.caret_cell() {
                    Some((row, _)) if row >= screen_row || self.projection.start() == 0 => {
                        self.scroll = row.saturating_sub(screen_row);
                    }
                    _ => self.place_caret(screen_row, false),
                }
                // Revealing a block's source can add rows above the caret.
                // Following them must not scroll past a full last page: a
                // document that fits the view stays whole, and the text
                // moves under the pointer instead.
                if self.projection.complete() {
                    let last = self
                        .projection
                        .row_count()
                        .saturating_sub(self.page_height());
                    if self.scroll > last {
                        self.scroll = last;
                        self.top = self.anchor_at(self.scroll);
                    }
                }
            }
        } else {
            self.anchor_screen_row = None;
            if !self.covers() {
                self.top = self.anchor_at(self.scroll);
                self.lay_out_top(0, 0);
            }
        }
    }

    /// Lay out around the caret and scroll so `above` rows show above its
    /// row, or fewer at the top of the document. With `fill`, the last page
    /// stays full instead of ending above the bottom of the viewport.
    fn place_caret(&mut self, above: usize, fill: bool) {
        let height = self.page_height();
        let head = self.document.selection().head;
        let line = self.document.line_index(head);
        let mut back = above + OVERSCAN;
        loop {
            let below = height.saturating_sub(above) + OVERSCAN;
            // Filling the last page may want up to a screen above the caret.
            let before = if fill { height } else { above } + OVERSCAN;
            self.lay_out(line.saturating_sub(back), head, before, below);
            let row = self.caret_cell().map_or(0, |cell| cell.0);
            let mut wanted = above;
            if fill && self.projection.complete() {
                let below = self.projection.row_count() - row;
                wanted = wanted.max(height.saturating_sub(below));
            }
            if row >= wanted || self.projection.start() == 0 || back > line {
                self.scroll = row.saturating_sub(wanted);
                break;
            }
            back = back * 2 + wanted;
        }
        self.top = self.anchor_at(self.scroll);
    }

    /// Scroll as little as keeps the caret visible. A caret far outside the
    /// window, after a jump or a paste, is centered instead.
    fn follow(&mut self, height: usize) {
        match self.caret_cell() {
            Some((row, _)) => {
                if row < self.scroll {
                    self.scroll = row;
                } else if row >= self.scroll + height {
                    self.scroll = row + 1 - height;
                }
            }
            None => {
                let head = self.document.selection().head;
                let line = self.document.line_index(head);
                let first = self.document.line_index(self.projection.start());
                let last = self.document.line_index(self.projection.end());
                if head < self.projection.start() && first - line <= height {
                    self.place_caret(0, false);
                } else if head >= self.projection.end() && line <= last + height {
                    self.place_caret(height - 1, false);
                } else {
                    self.place_caret(height / 2, true);
                }
            }
        }
    }

    fn key(&mut self, key: KeyEvent) {
        // A key between two presses makes them separate clicks.
        self.last_click = None;
        if matches!(self.overlay, Overlay::Search { .. }) {
            self.search_key(key);
            return;
        }
        if self.overlay != Overlay::None {
            self.overlay_key(key);
            return;
        }
        self.finish_gesture();
        let control = key.modifiers.contains(KeyModifiers::CONTROL);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        if control {
            match key.code {
                KeyCode::Char('q') => {
                    if self.document.is_dirty() {
                        self.overlay = Overlay::Quit;
                    } else {
                        self.should_exit = true;
                    }
                }
                KeyCode::Char('s' | 'S') => {
                    if shift {
                        self.start_save_as(false);
                    } else {
                        self.save(false);
                    }
                }
                KeyCode::Char('g') => self.open_help(),
                KeyCode::Char('r') => {
                    if self.markdown {
                        self.toggle_view();
                    } else {
                        self.toggle_ruler();
                    }
                }
                KeyCode::Char('z' | 'Z') if shift => {
                    self.document.redo();
                }
                KeyCode::Char('z') => {
                    self.document.undo();
                }
                KeyCode::Char('y') => {
                    self.document.redo();
                }
                KeyCode::Char('a') => self.document.select_all(),
                // Ctrl+W is nano's "Where Is"; it stays a silent alias.
                KeyCode::Char('f' | 'w') => self.open_search(false),
                KeyCode::Char('n') => self.find_adjacent(false),
                KeyCode::Char('p') => self.find_adjacent(true),
                KeyCode::Char('k') => self.cut_line(),
                KeyCode::Char('d') => {
                    pica::editing::duplicate(&mut self.document);
                }
                // Legacy terminals send Ctrl+/ as 0x1F, which Crossterm reads
                // as Ctrl+7; some send Ctrl+_. The enhanced protocol sends '/'.
                KeyCode::Char('/' | '7' | '_') => self.toggle_comment(),
                KeyCode::Char('c') => self.copy(false),
                KeyCode::Char('x') => self.copy(true),
                KeyCode::Char('v') => {
                    let (text, message) = self.clipboard.paste();
                    self.clipboard_feedback(message, self.clipboard.warned());
                    if let Some(text) = text {
                        self.document.insert(&text);
                    }
                }
                KeyCode::Left => {
                    self.document.move_word_left(shift);
                    self.affinity = Affinity::Downstream;
                }
                KeyCode::Right => {
                    self.document.move_word_right(shift);
                    self.affinity = Affinity::Downstream;
                }
                KeyCode::Backspace => {
                    self.document.delete_word_backward();
                }
                KeyCode::Delete => {
                    self.document.delete_word_forward();
                }
                KeyCode::Char('b' | 'B') if self.markdown => {
                    self.document.toggle_inline(InlineStyle::Bold);
                }
                KeyCode::Char('i' | 'I') if self.markdown => {
                    self.document.toggle_inline(InlineStyle::Italic);
                }
                // Legacy terminals send Ctrl+] as 0x1D, which reads as Ctrl+5.
                KeyCode::Char(']' | '5') => {
                    let indent = self.indent();
                    self.document.indent_lines_by(indent);
                }
                KeyCode::Char('[') => {
                    let indent = self.indent();
                    self.document.outdent_lines_by(indent);
                }
                KeyCode::Home => self.move_to(0, shift),
                KeyCode::End => self.move_to(self.document.text().len(), shift),
                _ => {}
            }
            self.preferred_column = None;
            return;
        }
        if alt {
            match key.code {
                KeyCode::Up => {
                    if shift {
                        self.document.duplicate_lines_up();
                    } else {
                        self.document.move_lines_up();
                    }
                }
                KeyCode::Down => {
                    if shift {
                        self.document.duplicate_lines_down();
                    } else {
                        self.document.move_lines_down();
                    }
                }
                KeyCode::Left => self.document.move_word_left(shift),
                KeyCode::Right => self.document.move_word_right(shift),
                KeyCode::Backspace => {
                    self.document.delete_word_backward();
                }
                KeyCode::Delete => {
                    self.document.delete_word_forward();
                }
                KeyCode::Char('i' | 'I') if self.markdown => {
                    self.document.toggle_inline(InlineStyle::Italic);
                }
                KeyCode::Char('`') if self.markdown => {
                    self.document.toggle_inline(InlineStyle::Code);
                }
                KeyCode::Char('t' | 'T') if self.markdown_analysis() => {
                    self.document.toggle_task_at_caret();
                }
                KeyCode::Char('/') => self.toggle_comment(),
                _ => {}
            }
            if !matches!(key.code, KeyCode::Enter) {
                self.affinity = Affinity::Downstream;
                self.preferred_column = None;
                return;
            }
        }
        match key.code {
            KeyCode::F(1) => self.open_help(),
            KeyCode::F(3) => self.find_adjacent(shift),
            KeyCode::F(4) => self.start_save_as(false),
            KeyCode::F(5) => self.request_reload(),
            KeyCode::F(6) => self.toggle_view(),
            KeyCode::Esc => {
                let _ = self.document.set_caret(self.document.selection().head);
                self.message.clear();
                self.message_is_error = false;
                self.message_origin = MessageOrigin::General;
            }
            KeyCode::Left => {
                self.document.move_left(shift);
                self.affinity = Affinity::Downstream;
                self.preferred_column = None;
            }
            KeyCode::Right => {
                self.document.move_right(shift);
                self.affinity = Affinity::Downstream;
                self.preferred_column = None;
            }
            KeyCode::Up => self.vertical(-1, shift),
            KeyCode::Down => self.vertical(1, shift),
            KeyCode::PageUp => self.page(false, shift),
            KeyCode::PageDown => self.page(true, shift),
            KeyCode::Home => {
                // Smart Home works on source lines: first non-blank, then
                // column zero, alternating.
                let head = self.document.selection().head;
                self.move_to(pica::editing::smart_home(self.document.text(), head), shift);
                self.preferred_column = None;
            }
            KeyCode::End => {
                let (row, _) = self.prepare_caret();
                let row = self.projection.row(row);
                self.move_to(row.end, shift);
                self.affinity = Affinity::Upstream;
                self.preferred_column = None;
            }
            KeyCode::Enter => {
                if shift || alt {
                    self.document.literal_newline();
                } else if self.markdown_analysis() {
                    // List continuation, or an auto-indented newline, from
                    // the cached parse.
                    self.markdown_enter();
                } else {
                    // Code, plain text, and large-file mode never parse.
                    pica::editing::indent_newline(&mut self.document);
                }
                self.preferred_column = None;
            }
            KeyCode::Backspace => {
                let indent = self.indent();
                pica::editing::backspace(&mut self.document, indent);
                self.preferred_column = None;
            }
            KeyCode::Delete => {
                self.document.delete_forward();
                self.preferred_column = None;
            }
            KeyCode::Tab | KeyCode::BackTab => {
                let outdent = shift || key.code == KeyCode::BackTab;
                let indent = self.indent();
                if self.nest_item(outdent) {
                    // A Markdown list item moved a level, or has no place to.
                } else if outdent {
                    self.document.outdent_lines_by(indent);
                } else if self.document.selection().is_empty() {
                    pica::editing::insert_tab(&mut self.document, indent);
                } else {
                    self.document.indent_lines_by(indent);
                }
                self.preferred_column = None;
            }
            KeyCode::Char(c) if !alt => {
                self.document.type_text(&c.to_string());
                self.preferred_column = None;
            }
            _ => {}
        }
    }

    /// Tab or Shift+Tab on a Markdown list item's first line nests or lifts
    /// the item. False where ordinary indentation applies instead.
    fn nest_item(&mut self, outward: bool) -> bool {
        if !self.markdown_analysis() {
            return false;
        }
        if !self.document.selection().is_empty() {
            // Selected items each move a level; other selections indent.
            return pica::editing::nest_selected(&mut self.document, outward).is_some();
        }
        self.ensure_parsed();
        pica::editing::nest_item(&mut self.document, Some(&self.parsed.snapshot), outward).is_some()
    }

    /// Markdown Enter, reusing this revision's analysis instead of parsing.
    fn markdown_enter(&mut self) -> bool {
        self.ensure_parsed();
        self.document.enter_with(&self.parsed.snapshot)
    }

    fn finish_gesture(&mut self) {
        self.dragging = false;
        self.follow_cursor = true;
    }

    fn open_help(&mut self) {
        self.help_scroll = 0;
        self.overlay = Overlay::Help;
    }

    /// Micro's ruler: line numbers on or off in numbered views.
    pub(crate) fn toggle_ruler(&mut self) {
        self.ruler = !self.ruler;
    }

    /// Place the caret at a 1-based line and grapheme column, clamped to the
    /// document, and bring it into view.
    pub(crate) fn go_to(&mut self, line: usize, column: usize) {
        let offset = pica::editing::line_column_offset(self.document.text(), line, column);
        self.jump_to_source(offset);
    }

    /// Ctrl+N and Ctrl+P: the next or previous match of the current or last
    /// query, even with Find closed. Without any query, open Find.
    fn find_adjacent(&mut self, backwards: bool) {
        if self.search.query.text().is_empty() {
            if self.last_query.is_empty() {
                self.open_search(false);
                return;
            }
            self.search.query = Document::new(self.last_query.clone());
        }
        self.find_next(backwards);
        if self.overlay == Overlay::None {
            let query = safe_text(self.search.query.text());
            if self.search.matches.is_empty() {
                self.inform(format!("No matches for “{query}”"));
            } else if self.search.wrapped {
                self.inform(if backwards {
                    "Search wrapped to the end"
                } else {
                    "Search wrapped to the start"
                });
            }
        }
    }

    /// Ctrl+K: cut the caret's line or the selected lines. An uninterrupted
    /// run of cuts collects into one clipboard entry; each cut undoes alone.
    fn cut_line(&mut self) {
        let selection = self.document.selection();
        let chained = self.cut_chain.take().filter(|(revision, caret, _)| {
            *revision == self.document.revision()
                && selection.is_empty()
                && *caret == selection.head
        });
        let Some(removed) = pica::editing::cut_lines(&mut self.document) else {
            self.cut_chain = chained;
            return;
        };
        let mut text = chained.map(|(_, _, text)| text).unwrap_or_default();
        text.push_str(&removed);
        let message = self.clipboard.copy(&text);
        if self.clipboard.warned() {
            self.clipboard_feedback(message, true);
        } else {
            let lines = text.lines().count();
            let unit = if lines == 1 { "line" } else { "lines" };
            self.clipboard_feedback(format!("Cut {lines} {unit} · Ctrl+V pastes"), false);
        }
        self.cut_chain = Some((
            self.document.revision(),
            self.document.selection().head,
            text,
        ));
    }

    /// Ctrl+/: comment or uncomment the caret's line or the selected lines.
    fn toggle_comment(&mut self) {
        match self.comment_markers() {
            Some((open, close)) => {
                pica::editing::toggle_comment(&mut self.document, open, close);
            }
            None => self.inform("No comment syntax here"),
        }
    }

    /// The language's line-comment marker, or a wrapping pair where it has
    /// none. Markdown uses HTML comments, except inside front matter and
    /// fenced code, which follow their own language. Plain text uses `#`.
    fn comment_markers(&self) -> Option<(&'static str, &'static str)> {
        if !self.markdown {
            return self.language.map_or(Some(("#", "")), Language::comment);
        }
        if self.large {
            // Large-file mode never parses; treat the text as prose.
            return Some(("<!--", "-->"));
        }
        let source = self.document.text();
        let caret = self.document.selection().range().start;
        let snapshot = self.document.markdown();
        let block = snapshot
            .blocks
            .iter()
            .filter(|block| {
                matches!(block.kind, BlockKind::Code | BlockKind::Metadata)
                    && block.range.start <= caret
                    && (caret < block.range.end || caret == source.len())
            })
            .min_by_key(|block| block.range.len());
        let Some(block) = block else {
            return Some(("<!--", "-->"));
        };
        if block.kind == BlockKind::Metadata {
            return Some(("#", ""));
        }
        let fence = &source[pica::editing::line_range(source, block.range.start)];
        let fence = fence.trim_start_matches(['\u{feff}', ' ', '\t', '>']);
        let marker = fence.chars().next().filter(|c| matches!(c, '`' | '~'))?;
        Language::for_fence(fence.trim_start_matches(marker)).and_then(Language::comment)
    }

    fn move_to(&mut self, offset: usize, extend: bool) {
        self.affinity = Affinity::Downstream;
        let offset = self.document.floor_grapheme_boundary(offset);
        let anchor = if extend {
            self.document.selection().anchor
        } else {
            offset
        };
        if let Err(error) = self.document.set_selection(Selection {
            anchor,
            head: offset,
        }) {
            self.set_message(error.to_string());
        }
    }

    fn vertical(&mut self, delta: isize, extend: bool) {
        // Lay out the rows the move crosses beyond the viewport.
        let (row, _) = self.prepare_caret();
        let target = row as isize - self.scroll as isize + delta;
        let height = self.page_height() as isize;
        self.reach(
            (-target).max(0) as usize,
            (target + 1 - height).max(0) as usize,
        );
        let (row, col) = self.caret_position();
        let col = *self.preferred_column.get_or_insert(col);
        let target_row = self.projection.navigable_row(row, delta);
        let hit = self.projection.hit(target_row, col);
        self.move_to(hit.offset, extend);
        self.affinity = hit.affinity;
        if target_row >= self.scroll && target_row < self.scroll + self.viewport.height as usize {
            self.anchor_screen_row = Some(target_row - self.scroll);
        }
    }

    /// PageUp and PageDown move the caret a screen of rows and the view
    /// with it, so every press shows the next page and the caret keeps its
    /// screen row. At either end of the document the view stops and the
    /// caret goes on to the first or last row. A caret scrolled out of view
    /// moves a page from where it is and is brought back into view.
    fn page(&mut self, down: bool, extend: bool) {
        let height = self.page_height();
        let (row, _) = self.prepare_caret();
        let screen = row
            .checked_sub(self.scroll)
            .filter(|screen| *screen < height);
        // Lay out the page being scrolled to, past the rows the caret crosses.
        if down {
            self.reach(0, height);
        } else {
            self.reach(height, 0);
        }
        self.vertical(
            if down {
                height as isize
            } else {
                -(height as isize)
            },
            extend,
        );
        let (Some(screen), Some((row, _))) = (screen, self.caret_cell()) else {
            return;
        };
        let last = if self.projection.complete() {
            self.projection.row_count().saturating_sub(height)
        } else {
            self.projection.row_count() - 1
        };
        self.scroll = row.saturating_sub(screen).min(last);
        self.top = self.anchor_at(self.scroll);
        self.anchor_screen_row = Some(row - self.scroll);
    }

    /// Move an unwrapped view sideways by wheel, no further than its longest
    /// visible row needs. The caret stays where it is, as when the wheel
    /// scrolls down the document.
    fn scroll_sideways(&mut self, right: bool) {
        if !self.unwrapped() {
            return;
        }
        self.update_layout();
        let width = usize::from(self.viewport.width);
        let height = usize::from(self.viewport.height);
        let longest = self
            .projection
            .rows(self.scroll..self.scroll + height)
            .iter()
            .map(row_width)
            .max()
            .unwrap_or(0);
        // Room for a caret after the longest row's last cell.
        let limit = (longest + 1).saturating_sub(width);
        self.side = if right {
            (self.side + SIDE_STEP).min(limit.max(self.side))
        } else {
            self.side.saturating_sub(SIDE_STEP)
        };
        self.follow_cursor = false;
    }

    /// Move the view `rows` up or down and leave the caret where it is, as
    /// the wheel does. The view stops at the first row and at a full last
    /// page, and stays put until the caret next moves.
    fn scroll_rows(&mut self, up: bool, rows: usize) {
        self.update_layout();
        self.reach(if up { rows } else { 0 }, if up { 0 } else { rows });
        self.scroll = if up {
            self.scroll.saturating_sub(rows)
        } else if self.projection.complete() {
            (self.scroll + rows).min(
                self.projection
                    .row_count()
                    .saturating_sub(self.viewport.height as usize),
            )
        } else {
            (self.scroll + rows).min(self.projection.row_count() - 1)
        };
        self.top = self.anchor_at(self.scroll);
        self.follow_cursor = false;
    }

    fn mouse(&mut self, event: MouseEvent) {
        // A sideways wheel, or Shift with the ordinary one, scrolls an
        // unwrapped view along its lines. Where lines wrap there is nowhere
        // to go, and Shift leaves the wheel scrolling down the document.
        let shift = event.modifiers.contains(KeyModifiers::SHIFT) && self.unwrapped();
        let sideways = match event.kind {
            MouseEventKind::ScrollLeft => Some(false),
            MouseEventKind::ScrollRight => Some(true),
            MouseEventKind::ScrollUp if shift => Some(false),
            MouseEventKind::ScrollDown if shift => Some(true),
            _ => None,
        };
        if let Some(right) = sideways {
            if contains(self.editor_area, event.column, event.row) {
                self.scroll_sideways(right);
            }
            return;
        }
        if matches!(
            event.kind,
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown
        ) {
            if !contains(self.editor_area, event.column, event.row) {
                return;
            }
            self.scroll_rows(event.kind == MouseEventKind::ScrollUp, 3);
            return;
        }
        let inside = event.column >= self.viewport.x
            && event.column < self.viewport.right()
            && event.row >= self.viewport.y
            && event.row < self.viewport.bottom();
        if !inside {
            if event.kind == MouseEventKind::Up(MouseButton::Left) {
                self.dragging = false;
            }
            return;
        }
        let row = usize::from(event.row - self.viewport.y) + self.scroll;
        let col = usize::from(event.column - self.viewport.x) + self.side();
        let hit = self.projection.hit(row, col);
        match event.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                if let Some(task) = self
                    .projection
                    .pointer_task(&self.parsed, row, col, usize::from(self.viewport.width))
                    .cloned()
                {
                    match self.document.toggle_task(&task) {
                        Ok(_) => self.inform("Task toggled · Ctrl+Z undo"),
                        Err(error) => self.set_message(error.to_string()),
                    }
                    self.follow_cursor = false;
                    return;
                }
                // Ctrl+click follows the link drawn in that cell, and
                // leaves the caret and the view where they are.
                if event.modifiers.contains(KeyModifiers::CONTROL)
                    && let Some(destination) = self.link_under(row, col)
                {
                    self.link_request = Some(destination);
                    self.last_click = None;
                    self.follow_cursor = false;
                    return;
                }
                let shift = event.modifiers.contains(KeyModifiers::SHIFT);
                let now = std::time::Instant::now();
                let cell = (event.column, event.row);
                // A second or third press on the same cell selects the word
                // or line at the caret the first press placed. The text may
                // have reflowed under the pointer since, as a clicked block
                // shows its source, so the pointer is not hit-tested again.
                let repeat = self.last_click.take().filter(|click| {
                    !shift
                        && click.count < 3
                        && click.cell == cell
                        && click.version == self.version()
                        && now.duration_since(click.at) <= MULTI_CLICK
                });
                let (offset, count) = match &repeat {
                    Some(click) => (click.offset, click.count + 1),
                    None => (hit.offset, 1),
                };
                if count == 1 {
                    self.move_to(hit.offset, shift);
                    self.affinity = hit.affinity;
                    self.click_unit = None;
                } else {
                    let unit = self.click_range(count, offset);
                    self.select_unit(count, unit.clone(), unit);
                }
                self.last_click = Some(Click {
                    at: now,
                    cell,
                    offset: if count == 1 {
                        self.document.selection().head
                    } else {
                        offset
                    },
                    version: self.version(),
                    count,
                });
                self.dragging = true; // Keep exactly the current hit geometry until button-up.
                self.preferred_column = None;
                self.follow_cursor = false;
                // A word or line selection ends away from the pointer, so
                // only a plain press pins the caret to the pointer's row.
                self.anchor_screen_row = (count == 1).then(|| row.saturating_sub(self.scroll));
            }
            MouseEventKind::Drag(MouseButton::Left) | MouseEventKind::Up(MouseButton::Left)
                if self.dragging =>
            {
                // The clicked cell itself adds nothing: the text under it
                // may be other text since the first press reflowed its block.
                let cell = (event.column, event.row);
                let home = self.last_click.as_ref().is_some_and(|c| c.cell == cell);
                match self.click_unit.clone() {
                    // After a double or triple click, extend by words or lines.
                    Some((count, base)) => {
                        let unit = if home {
                            base.clone()
                        } else {
                            self.click_range(count, hit.offset)
                        };
                        self.select_unit(count, base, unit);
                    }
                    None => {
                        self.move_to(hit.offset, true);
                        self.affinity = hit.affinity;
                    }
                }
                if event.kind == MouseEventKind::Up(MouseButton::Left) {
                    self.dragging = false;
                    self.follow_cursor = true;
                }
                self.anchor_screen_row = self
                    .click_unit
                    .is_none()
                    .then(|| row.saturating_sub(self.scroll));
            }
            _ => {}
        }
    }

    /// The word (a double click) or whole line (a triple click) at `offset`.
    fn click_range(&self, count: u8, offset: usize) -> std::ops::Range<usize> {
        if count == 2 {
            self.document.word_at(offset)
        } else {
            self.document.line_with_ending(offset)
        }
    }

    /// Select from the clicked unit `base` through `unit`, the one under the
    /// pointer, with the head on the pointer's side.
    fn select_unit(
        &mut self,
        count: u8,
        base: std::ops::Range<usize>,
        unit: std::ops::Range<usize>,
    ) {
        let (anchor, head) = if unit.start < base.start {
            (base.end, unit.start)
        } else {
            (base.start, unit.end.max(base.end))
        };
        self.click_unit = Some((count, base));
        self.affinity = Affinity::Downstream;
        let selection = Selection {
            anchor: self.document.floor_grapheme_boundary(anchor),
            head: self.document.floor_grapheme_boundary(head),
        };
        if let Err(error) = self.document.set_selection(selection) {
            self.set_message(error.to_string());
        }
    }

    fn toggle_view(&mut self) {
        if self.markdown {
            self.live = !self.live;
            if self.large {
                self.inform("Large file: live view stays off until the file is smaller");
            }
            self.view_toggled = true;
        }
    }

    fn copy(&mut self, cut: bool) {
        if !self.document.selection().is_empty() {
            let message = self.clipboard.copy(self.document.selected_text());
            self.clipboard_feedback(message, self.clipboard.warned());
            if cut {
                self.document.insert("");
            }
        }
    }

    pub fn enable_system_clipboard(&mut self) {
        if clipboard::remote_session() {
            self.clipboard = Clipboard::remote();
        } else {
            self.clipboard = Clipboard::system();
        }
    }

    fn open_search(&mut self, replace: bool) {
        self.finish_gesture();
        self.search.origin = self.document.selection().range().start;
        if !self.document.selection().is_empty() {
            self.search.query.select_all();
            self.search.query.insert(self.document.selected_text());
        }
        self.search.query.select_all();
        self.search.focus = Focus::Query;
        self.overlay = Overlay::Search { replace };
        self.update_query();
    }

    fn update_query(&mut self) {
        self.search.refresh(&self.document);
        if let Some((index, wrapped)) = self.search.near(self.search.origin) {
            self.select_match(index, wrapped);
        }
    }

    fn select_match(&mut self, index: usize, wrapped: bool) {
        let range = self.search.matches[index].clone();
        if let Err(error) = self.document.set_selection(Selection {
            anchor: range.start,
            head: range.end,
        }) {
            self.set_message(error.to_string());
            return;
        }
        self.search.wrapped = wrapped;
        self.follow_cursor = true;
        self.dragging = false;
        self.anchor_screen_row = None;
        self.affinity = Affinity::Downstream;
        self.preferred_column = None;
    }

    fn find_next(&mut self, backwards: bool) {
        self.search.refresh(&self.document);
        if let Some((index, wrapped)) = self.search.next(self.document.selection(), backwards) {
            self.select_match(index, wrapped);
        }
    }

    fn insert_search_text(&mut self, text: &str) {
        if !self.search_ready() {
            self.search_too_short();
            return;
        }
        if let Some(input) = self.search.input_mut() {
            input.insert(text);
        }
        if self.search.focus == Focus::Query {
            self.update_query();
        }
    }

    fn replace_current(&mut self) {
        self.search.refresh(&self.document);
        let Some(index) = self.search.current(self.document.selection()) else {
            self.find_next(false);
            if !self.search.matches.is_empty() {
                self.inform("Match selected · Replace again to change it");
            }
            return;
        };
        let range = self.search.matches[index].clone();
        let next = range.start + self.search.replacement.text().len();
        match self
            .document
            .replace_range(range, self.search.replacement.text())
        {
            Ok(changed) => {
                self.search.refresh(&self.document);
                if let Some((index, wrapped)) = self.search.near(next) {
                    self.select_match(index, wrapped);
                }
                self.inform(if changed {
                    "Replaced one · Esc then Ctrl+Z to undo"
                } else {
                    "Match unchanged: replacement is identical"
                });
                self.follow_cursor = true;
            }
            Err(error) => self.set_message(error.to_string()),
        }
    }

    /// Switch Find between ignoring and matching letter case, for every
    /// document, keeping the selection where it is.
    fn toggle_match_case(&mut self) {
        let on = !crate::search::match_case();
        crate::search::set_match_case(on);
        self.case_toggled = true;
        self.search.refresh(&self.document);
        self.inform(if on {
            "Find matches case · Alt+C ignores it"
        } else {
            "Find ignores case · Alt+C matches it"
        });
    }

    fn replace_all(&mut self) {
        let revision = self.document.revision();
        let count = self.document.replace_all_with(
            self.search.query.text(),
            self.search.replacement.text(),
            crate::search::match_case(),
        );
        let identical = count > 0 && self.document.revision() == revision;
        self.search.refresh(&self.document);
        self.follow_cursor = true;
        self.inform(if count == 0 {
            "No matches to replace".into()
        } else if identical {
            format!("{count} matches unchanged: replacement is identical")
        } else {
            format!("Replaced {count} matches · One undo step")
        });
    }

    fn search_key(&mut self, key: KeyEvent) {
        let Overlay::Search { replace } = self.overlay else {
            return;
        };
        let control = key.modifiers.contains(KeyModifiers::CONTROL);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        if key.code == KeyCode::Esc {
            self.overlay = Overlay::None;
            return;
        }
        if control && matches!(key.code, KeyCode::Char('s' | 'S' | 'q')) {
            self.overlay = Overlay::None;
            self.key(key);
            return;
        }
        if control && matches!(key.code, KeyCode::Char('f' | 'r' | 'w')) {
            self.overlay = Overlay::Search {
                replace: key.code == KeyCode::Char('r'),
            };
            self.search.focus = Focus::Query;
            self.search.query.select_all();
            return;
        }
        if key.code == KeyCode::F(1) || (control && key.code == KeyCode::Char('g')) {
            self.open_help();
            return;
        }
        if key.code == KeyCode::F(4) {
            self.start_save_as(false);
            return;
        }
        if key.code == KeyCode::F(5) {
            self.request_reload();
            return;
        }
        if !self.search_ready() {
            self.search_too_short();
            return;
        }
        if key.modifiers.contains(KeyModifiers::ALT) && !control {
            match key.code {
                KeyCode::Char('r' | 'R') if replace => self.replace_current(),
                KeyCode::Char('a' | 'A') if replace => self.replace_all(),
                KeyCode::Char('c' | 'C') => self.toggle_match_case(),
                _ => {}
            }
            return;
        }
        match key.code {
            KeyCode::F(3) => {
                self.find_next(shift);
                return;
            }
            KeyCode::Char('n' | 'p') if control => {
                self.find_next(key.code == KeyCode::Char('p'));
                return;
            }
            KeyCode::Tab | KeyCode::BackTab => {
                self.search
                    .cycle(replace, shift || key.code == KeyCode::BackTab);
                return;
            }
            // The page keys look around without leaving the current match;
            // the next match found brings the view back to it.
            KeyCode::PageUp | KeyCode::PageDown => {
                let rows = self.page_height();
                self.scroll_rows(key.code == KeyCode::PageUp, rows);
                return;
            }
            KeyCode::Up if replace => {
                self.search.focus_keyboard(Focus::Query);
                return;
            }
            KeyCode::Down if replace => {
                self.search.focus_keyboard(Focus::Replacement);
                return;
            }
            KeyCode::Enter => {
                match self.search.focus {
                    Focus::Replacement if !shift => self.replace_current(),
                    _ => self.find_next(shift),
                }
                return;
            }
            _ => {}
        }
        let mut clipboard_feedback = None;
        let Some(input) = self.search.input_mut() else {
            return;
        };
        let before = input.revision();
        if control {
            match key.code {
                KeyCode::Char('a') => input.select_all(),
                KeyCode::Char('c' | 'x') => {
                    if !input.selection().is_empty() {
                        let message = self.clipboard.copy(input.selected_text());
                        clipboard_feedback = Some((message, self.clipboard.warned()));
                        if key.code == KeyCode::Char('x') {
                            input.insert("");
                        }
                    }
                }
                KeyCode::Char('v') => {
                    let (text, message) = self.clipboard.paste();
                    clipboard_feedback = Some((message, self.clipboard.warned()));
                    if let Some(text) = text {
                        input.insert(&text);
                    }
                }
                KeyCode::Char('z') => {
                    input.undo();
                }
                KeyCode::Char('y') => {
                    input.redo();
                }
                _ => {}
            }
        } else {
            match key.code {
                KeyCode::Left => input.move_left(shift),
                KeyCode::Right => input.move_right(shift),
                KeyCode::Home | KeyCode::End => {
                    let head = if key.code == KeyCode::Home {
                        0
                    } else {
                        input.text().len()
                    };
                    let anchor = if shift {
                        input.selection().anchor
                    } else {
                        head
                    };
                    let _ = input.set_selection(Selection { anchor, head });
                }
                KeyCode::Backspace => {
                    input.backspace();
                }
                KeyCode::Delete => {
                    input.delete_forward();
                }
                KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::ALT) => {
                    input.insert(&c.to_string());
                }
                _ => {}
            }
        }
        let changed = before != input.revision();
        if changed && self.search.focus == Focus::Query {
            self.update_query();
        }
        if let Some((message, failed)) = clipboard_feedback {
            self.clipboard_feedback(message, failed);
        }
    }

    fn search_mouse(&mut self, event: MouseEvent) {
        if matches!(
            event.kind,
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown
        ) {
            if contains(self.viewport, event.column, event.row) {
                self.mouse(event);
            }
            return;
        }
        if let Some(drag) = self.field_drag.clone() {
            match event.kind {
                MouseEventKind::Drag(MouseButton::Left) | MouseEventKind::Up(MouseButton::Left) => {
                    if self.search_ready()
                        && self.search.input(drag.map.focus).revision() == drag.map.revision
                    {
                        self.search.focus = drag.map.focus;
                        let head = drag.map.hit(event.column);
                        let _ = self.search.input_mut().unwrap().set_selection(Selection {
                            anchor: drag.anchor,
                            head,
                        });
                    }
                    if event.kind == MouseEventKind::Up(MouseButton::Left) {
                        self.field_drag = None;
                    }
                    return;
                }
                _ => {}
            }
        }
        if event.kind != MouseEventKind::Down(MouseButton::Left) {
            return;
        }
        self.field_drag = None;
        if !contains(self.search_geometry.panel, event.column, event.row) {
            return;
        }
        if let Some(button) = self
            .search_geometry
            .buttons
            .iter()
            .find(|button| contains(button.area, event.column, event.row))
            .cloned()
        {
            self.search_geometry = SearchGeometry::default();
            if button.enabled {
                match button.action {
                    SearchAction::Previous => self.find_next(true),
                    SearchAction::Next => self.find_next(false),
                    SearchAction::Replace => self.replace_current(),
                    SearchAction::ReplaceAll => self.replace_all(),
                    SearchAction::Case => self.toggle_match_case(),
                    SearchAction::Close => {
                        self.overlay = Overlay::None;
                        self.search_geometry = SearchGeometry::default();
                    }
                }
            }
            return;
        }
        if !self.search_ready() {
            return;
        }
        if let Some(map) = self
            .search_geometry
            .fields
            .iter()
            .find(|field| contains(field.area, event.column, event.row))
            .cloned()
        {
            if self.search.input(map.focus).revision() != map.revision {
                return;
            }
            self.search.focus = map.focus;
            let head = map.hit(event.column);
            let anchor = if event.modifiers.contains(KeyModifiers::SHIFT) {
                self.search.input(map.focus).selection().anchor
            } else {
                head
            };
            let _ = self
                .search
                .input_mut()
                .unwrap()
                .set_selection(Selection { anchor, head });
            self.field_drag = Some(FieldDrag { map, anchor });
        }
    }

    fn save(&mut self, quit_after: bool) {
        if let Some(file) = &mut self.file {
            match file.save(self.document.text()) {
                Ok(()) => self.saved(None, quit_after),
                Err(error) => {
                    // Whatever stopped the save, the text is still here and
                    // Save as can put it somewhere.
                    self.set_message(format!(
                        "{}. Your edits are intact · Ctrl+E: Save as",
                        crate::file_io::explain(&error)
                    ));
                    self.overlay = Overlay::None;
                }
            }
        } else {
            self.start_save_as(quit_after);
        }
    }

    fn overlay_key(&mut self, key: KeyEvent) {
        if key.code == KeyCode::Esc {
            self.overlay = Overlay::None;
            self.reload_prompt_visible.set(false);
            self.close_save_as();
            return;
        }
        if let Overlay::SaveAs { quit_after } = self.overlay {
            self.save_as_key(key, quit_after);
            return;
        }
        if self.overlay == Overlay::Reload {
            if key.kind == KeyEventKind::Press
                && (key.modifiers.is_empty() || key.modifiers == KeyModifiers::SHIFT)
            {
                match key.code {
                    KeyCode::Char('n' | 'N') => {
                        self.overlay = Overlay::None;
                        self.reload_prompt_visible.set(false);
                    }
                    KeyCode::Char('y' | 'Y') if self.reload_prompt_visible.get() => {
                        self.reload_from_disk()
                    }
                    _ => {}
                }
            }
            return;
        }
        match &mut self.overlay {
            Overlay::Help => {
                match key.code {
                    KeyCode::F(1) | KeyCode::Enter => self.overlay = Overlay::None,
                    KeyCode::Char('g') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                        self.overlay = Overlay::None
                    }
                    KeyCode::Up => self.help_scroll = self.help_scroll.saturating_sub(1),
                    KeyCode::Down => self.help_scroll += 1,
                    KeyCode::PageUp => self.help_scroll = self.help_scroll.saturating_sub(8),
                    KeyCode::PageDown => self.help_scroll += 8,
                    KeyCode::Home => self.help_scroll = 0,
                    KeyCode::End => self.help_scroll = usize::MAX,
                    _ => {}
                }
                self.help_scroll = self.help_scroll.min(help_sheet(1).len() - 1);
            }
            // Like every question, only a plain press answers: never a
            // repeat a terminal reports as one, nor a chord.
            Overlay::Quit
                if key.kind == KeyEventKind::Press
                    && (key.modifiers.is_empty() || key.modifiers == KeyModifiers::SHIFT) =>
            {
                match key.code {
                    KeyCode::Char('y' | 'Y') => self.save(true),
                    KeyCode::Char('n' | 'N') => self.should_exit = true,
                    _ => {}
                }
            }
            Overlay::Quit => {}
            Overlay::None | Overlay::Search { .. } | Overlay::Reload | Overlay::SaveAs { .. } => {}
        }
    }

    pub fn draw(&mut self, frame: &mut Frame) {
        self.draw_with_cursor(frame, true);
    }

    pub(crate) fn draw_with_cursor(&mut self, frame: &mut Frame, show_cursor: bool) {
        self.draw_in(frame, frame.area(), show_cursor);
    }

    /// Draw inside an absolute editor slice, preserving the reserved header rows.
    pub(crate) fn draw_in(&mut self, frame: &mut Frame, area: Rect, show_cursor: bool) {
        let area = area.intersection(frame.area());
        if self.editor_area != area {
            self.dragging = false;
            self.field_drag = None;
            self.search_geometry = SearchGeometry::default();
        }
        self.editor_area = area;
        frame.render_widget(Block::default().style(document_style()), area);
        if self.terminal_height != area.height || self.terminal_width != area.width {
            self.field_drag = None;
        }
        self.terminal_height = area.height;
        self.terminal_width = area.width;
        if matches!(self.overlay, Overlay::Search { .. }) {
            self.search.refresh(&self.document);
        }
        if matches!(self.overlay, Overlay::Search { .. }) && !self.search_ready() {
            self.search_too_short();
        }
        let search_height = self.search_height(area.height);
        let body_top = body_top(self.header, area.height);
        // Source and code views number their lines; live prose is a column.
        let digits = self.gutter_digits(area.width);
        let (margin, prose_width) = if self.live_view() {
            // Two cells each side leave room for heading marks and code
            // surfaces that hang into the margin.
            let gutter = if area.width >= 48 { 4 } else { 2 };
            let width = area.width.saturating_sub(gutter).min(88);
            (area.width.saturating_sub(width) / 2, width)
        } else {
            let margin = if digits > 0 { digits + 2 } else { 1 };
            (margin, area.width.saturating_sub(margin + 1))
        };
        self.viewport = Rect::new(
            area.x.saturating_add(margin),
            area.y.saturating_add(body_top),
            prose_width,
            area.height.saturating_sub(body_top + 1 + search_height),
        );
        self.update_layout();
        let height = self.viewport.height as usize;
        if !self.dragging {
            // A jump lands a third of the way down, with what follows it in
            // view, unless the document ends first.
            if std::mem::take(&mut self.reveal) && height > 0 {
                self.place_caret(height / 3, true);
            }
            if self.follow_cursor && height > 0 {
                self.follow(height);
            }
            self.scroll = self
                .scroll
                .min(self.projection.row_count().saturating_sub(1));
            self.top = self.anchor_at(self.scroll);
            if !self.covers() {
                self.lay_out_top(0, 0);
            }
            if self.follow_cursor {
                self.follow_sideways();
            }
        }
        if !self.unwrapped() {
            self.side = 0;
        }
        let side = self.side;
        let unwrapped = self.unwrapped();
        let width = usize::from(self.viewport.width);
        let (cursor_row, cursor_col) = self.caret_cell().unwrap_or((usize::MAX, 0));
        let filename = self.file.as_ref().map_or_else(
            || "Untitled.md".into(),
            |f| safe_text(&f.path.display().to_string()),
        );
        let title = format!(
            " {}{} ",
            filename,
            if self.document.is_dirty() { " *" } else { "" }
        );
        if self.header {
            frame.render_widget(
                Paragraph::new(title).style(chrome_active()),
                Rect::new(area.x, area.y, area.width, area.height.min(1)),
            );
        }
        let selection = self.document.selection().range();
        let search_open = matches!(self.overlay, Overlay::Search { .. });
        let matches = if search_open {
            self.search.matches.as_slice()
        } else {
            &[]
        };
        let active = if search_open {
            self.search
                .current(self.document.selection())
                .and_then(|index| matches.get(index))
        } else {
            None
        };
        let colors = palette();
        let rows = self.projection.rows(0..self.projection.row_count());
        // A window resumed inside a long line begins on that line.
        let resumed = (self.projection.first_row() > 0)
            .then(|| self.document.line_index(self.projection.start()) + 1);
        let line_of = |row: usize| {
            rows[..=row.min(rows.len() - 1)]
                .iter()
                .rev()
                .find_map(|r| r.line)
                .or(resumed)
        };
        // Source views number every line, so rows agree with the document.
        let caret_line = Some(self.document.line_index(self.document.selection().head) + 1);
        let mut line = if self.scroll > 0 {
            line_of(self.scroll - 1)
        } else {
            resumed
        };
        let guides = if digits > 0 && self.guides {
            self.indent_guides(height)
        } else {
            None
        };
        for (screen_row, row) in rows.iter().skip(self.scroll).take(height).enumerate() {
            let y = self.viewport.y + screen_row as u16;
            line = row.line.or(line);
            let current = digits > 0 && line == caret_line;
            if let Some(number) = row.line.filter(|_| digits > 0) {
                let style = if current {
                    document_style()
                        .fg(colors.foreground)
                        .add_modifier(Modifier::BOLD)
                } else {
                    document_style().fg(colors.faint)
                };
                let text = format!("{number:>width$}", width = usize::from(digits));
                frame
                    .buffer_mut()
                    .set_stringn(area.x + 1, y, &text, usize::from(digits), style);
            }
            let mut surface = None;
            if current {
                let line = Rect::new(self.viewport.x, y, self.viewport.width, 1);
                frame
                    .buffer_mut()
                    .set_style(line, Style::default().bg(colors.cursorline));
                surface = Some((0, colors.cursorline));
            }
            if let Some(fill) = &row.fill {
                draw_fill(frame, area, self.viewport, fill, y);
                if fill.kind == FillKind::Band {
                    surface = Some((fill.from, fill.color));
                }
            }
            // An unwrapped row can be far wider than the view: draw from the
            // first glyph inside it and stop at the first one past it. A
            // wide glyph cut by the left edge leaves its cell blank.
            let first = if side > 0 {
                row.glyphs.partition_point(|glyph| glyph.column < side)
            } else {
                0
            };
            for glyph in &row.glyphs[first..] {
                let column = glyph.column - side;
                if column >= width {
                    break;
                }
                let selected =
                    glyph.source.start < selection.end && selection.start < glyph.source.end;
                let mut base = glyph.style;
                // Glyphs on a surface take its color unless they carry their own.
                if let Some((from, color)) = surface
                    && glyph.column as isize >= from
                    && base.bg == Some(colors.background)
                {
                    base = base.bg(color);
                }
                let style = crate::search_highlight::style_match(
                    base,
                    &glyph.source,
                    selected,
                    matches,
                    active,
                );
                let x = self.viewport.x + column as u16;
                frame.buffer_mut().set_stringn(
                    x,
                    y,
                    &glyph.text,
                    usize::from(self.viewport.right() - x),
                    style,
                );
            }
            if let Some((unit, indents)) = &guides {
                let buffer = frame.buffer_mut();
                for column in (0..indents[screen_row]).step_by(*unit) {
                    if column < side || column - side >= width {
                        continue;
                    }
                    let x = self.viewport.x + (column - side) as u16;
                    if buffer[(x, y)].symbol() == " " {
                        buffer[(x, y)].set_symbol("│").set_fg(colors.faint);
                    }
                }
            }
            if unwrapped && width > 0 {
                // Text cut off by an edge leaves a mark there: in the blank
                // cell before the text column, and over the last cell of it.
                let buffer = frame.buffer_mut();
                let mark = |cell: &mut ratatui::buffer::Cell, symbol: &str| {
                    cell.set_symbol(symbol).set_fg(colors.faint);
                    cell.modifier = Modifier::empty();
                };
                if first > 0 && self.viewport.x > area.x {
                    mark(&mut buffer[(self.viewport.x - 1, y)], "‹");
                }
                if row_width(row) > side + width {
                    let x = self.viewport.right() - 1;
                    // Half of a wide glyph cannot stay beside the mark.
                    if x > self.viewport.x
                        && UnicodeWidthStr::width(buffer[(x - 1, y)].symbol()) > 1
                    {
                        buffer[(x - 1, y)].set_symbol(" ");
                    }
                    mark(&mut buffer[(x, y)], "›");
                }
            }
        }
        if self.document.text().is_empty() && self.markdown && height > 0 {
            let width = usize::from(self.viewport.width);
            let buffer = frame.buffer_mut();
            buffer.set_stringn(
                self.viewport.x,
                self.viewport.y,
                "Start writing…",
                width,
                document_style()
                    .fg(colors.muted)
                    .add_modifier(Modifier::ITALIC),
            );
            // Only an empty page offers a way in; written pages stay quiet.
            // It names the keys that lead there now, as the status line
            // does: one the user gave another job is not offered.
            let (commands, help, open) = match &self.custom_keys {
                Some((commands, help, open)) => (commands.as_str(), help.as_str(), open.as_str()),
                None => ("Ctrl+E", "Ctrl+G", "Ctrl+P"),
            };
            if height > 2 {
                let mut x = self.viewport.x;
                for (key, action) in [(commands, "commands"), (open, "open"), (help, "help")] {
                    if key.is_empty() {
                        continue;
                    }
                    let room = usize::from(self.viewport.right().saturating_sub(x));
                    let label = format!("{key} {action}   ");
                    if UnicodeWidthStr::width(label.as_str()) > room {
                        break;
                    }
                    let quiet = document_style().fg(colors.muted);
                    buffer.set_string(
                        x,
                        self.viewport.y + 2,
                        key,
                        quiet.add_modifier(Modifier::BOLD),
                    );
                    let after = x + UnicodeWidthStr::width(key) as u16 + 1;
                    buffer.set_string(after, self.viewport.y + 2, action, quiet);
                    x += UnicodeWidthStr::width(label.as_str()) as u16;
                }
            }
        }
        self.draw_scrollbar(frame, area, height);
        if show_cursor
            && self.overlay == Overlay::None
            && height > 0
            && cursor_row >= self.scroll
            && cursor_row < self.scroll + height
            && cursor_col >= side
            && cursor_col - side < width
        {
            frame.set_cursor_position((
                self.viewport.x + (cursor_col - side) as u16,
                self.viewport.y + (cursor_row - self.scroll) as u16,
            ));
        }
        if matches!(self.overlay, Overlay::Search { .. }) {
            self.draw_search(frame, area, search_height, show_cursor);
        }
        self.draw_footer(frame, area);
        self.draw_overlay(frame);
    }

    /// Number width for the gutter, or zero when it is hidden.
    fn gutter_digits(&self, width: u16) -> u16 {
        if self.live_view() || !self.ruler || width < 24 {
            return 0;
        }
        (self.line_count().to_string().len() as u16).max(3)
    }

    fn line_count(&self) -> usize {
        self.document.line_count()
    }

    /// The indentation of zero-based source `line`, if it has text.
    fn line_indent(&self, line: usize) -> Option<usize> {
        source_indent(&self.document.text()[self.document.line_content(line)])
    }

    /// The document's smallest indentation, as a guide step from 2 to 8.
    fn indent_unit(&self) -> Option<usize> {
        // A tab-indented line is as wide as the tab width makes it, so the
        // step belongs to that width as well as to the text.
        let revision = self.version();
        let tab = pica::editing::tab_width();
        if let Some((cached, width, unit)) = self.indent_unit.get()
            && cached == revision
            && width == tab
        {
            return unit;
        }
        let mut smallest: Option<usize> = None;
        for line in 0..self.line_count() {
            if let Some(indent) = self.line_indent(line).filter(|indent| *indent > 0) {
                smallest = Some(smallest.map_or(indent, |s| s.min(indent)));
                if indent <= 2 {
                    break;
                }
            }
        }
        let unit = smallest.map(|unit| unit.clamp(2, 8));
        self.indent_unit.set(Some((revision, tab, unit)));
        unit
    }

    /// One level of indentation here: the chosen style if there is one,
    /// else the style this text already uses, else the file type's own.
    /// Makefiles, Go and tab-separated values default to tabs; unknown
    /// files and Markdown to four spaces.
    pub(crate) fn indent(&self) -> Indent {
        indent_preference().unwrap_or_else(|| self.file_indent())
    }

    /// The indentation this file calls for, whatever style is chosen.
    pub(crate) fn file_indent(&self) -> Indent {
        let revision = self.version();
        let detected = match self.detected_indent.get() {
            Some((cached, detected)) if cached == revision => detected,
            _ => {
                let detected = Indent::detect(self.document.text());
                self.detected_indent.set(Some((revision, detected)));
                detected
            }
        };
        detected.unwrap_or_else(|| self.default_indent())
    }

    fn default_indent(&self) -> Indent {
        if let Some(language) = self.language {
            return language.indent();
        }
        let tabular = self
            .path()
            .and_then(|path| path.extension())
            .is_some_and(|extension| {
                extension.eq_ignore_ascii_case("tsv") || extension.eq_ignore_ascii_case("tab")
            });
        if tabular {
            Indent::Tabs
        } else {
            Indent::Spaces(4)
        }
    }

    fn indent_guides(&self, height: usize) -> Option<(usize, Vec<usize>)> {
        let unit = self.indent_unit()?;
        let after = if self.projection.complete() {
            self.line_count()
        } else {
            self.document.line_index(self.projection.end())
        };
        let beyond = (after..self.line_count()).map(|line| self.line_indent(line));
        let resumed = (self.projection.first_row() > 0)
            .then(|| self.line_indent(self.document.line_index(self.projection.start())))
            .flatten();
        Some(indent_guides(
            self.projection.rows(0..self.projection.row_count()),
            self.scroll,
            height,
            unit,
            beyond,
            resumed,
        ))
    }

    /// Rows for the whole document and the top row's place among them:
    /// exact when the window holds every row, otherwise estimated from
    /// source lines at the window's rows per line.
    fn row_extent(&self) -> (usize, usize) {
        let rows = self.projection.row_count();
        if self.projection.start() == 0 && self.projection.complete() {
            return (rows, self.scroll);
        }
        let first = self.document.line_index(self.projection.start());
        let last = if self.projection.complete() {
            self.line_count()
        } else {
            self.document.line_index(self.projection.end())
        };
        let lines = (last - first).max(1);
        let estimate = |line: usize| line.saturating_mul(rows) / lines;
        let top = self.anchor_at(self.scroll);
        (
            estimate(self.line_count()).max(rows),
            estimate(top.line) + top.row,
        )
    }

    /// A thin thumb on the editor's right edge, only when content overflows.
    /// While Find is open, the track also marks where matches are.
    fn draw_scrollbar(&self, frame: &mut Frame, area: Rect, height: usize) {
        let (total, scroll) = self.row_extent();
        if height == 0 || total <= height || area.width < 3 {
            return;
        }
        let colors = palette();
        let thumb = (height * height / total).clamp(1, height);
        let top = (scroll * height).div_ceil(total).min(height - thumb);
        let x = area.right() - 1;
        let buffer = frame.buffer_mut();
        for y in top..top + thumb {
            buffer.set_string(
                x,
                self.viewport.y + y as u16,
                "▐",
                document_style().fg(colors.faint),
            );
        }
        if !matches!(self.overlay, Overlay::Search { .. }) {
            return;
        }
        let current = self.search.current(self.document.selection());
        let whole = self.projection.start() == 0 && self.projection.complete();
        for (index, range) in self.search.matches.iter().enumerate() {
            let y = if whole {
                self.projection.cursor(range.start).0 * height / total
            } else {
                self.document.line_index(range.start) * height / self.line_count()
            }
            .min(height - 1);
            let color = if current == Some(index) {
                colors.search_active
            } else {
                colors.search
            };
            buffer.set_string(
                x,
                self.viewport.y + y as u16,
                "▐",
                document_style().fg(color),
            );
        }
    }

    fn search_count(&self) -> String {
        if self.search.query.text().is_empty() {
            String::new()
        } else if self.search.matches.is_empty() {
            "No matches".into()
        } else if let Some(index) = self.search.current(self.document.selection()) {
            format!("{}/{}", index + 1, self.search.matches.len())
        } else {
            format!("{} matches", self.search.matches.len())
        }
    }

    fn search_inline(&self) -> bool {
        // Two margins, a bounded field with at least 24 input cells, a count,
        // the case toggle, three gaps, and the full Previous/Next/Close
        // labels must all fit.
        let count = UnicodeWidthStr::width(self.search_count().as_str()).max(10);
        usize::from(self.terminal_width) >= 2 + 8 + 24 + count + 3 + usize::from(CASE_WIDTH) + 21
    }

    fn search_rows(&self) -> u16 {
        match self.overlay {
            Overlay::Search { replace } => {
                1 + u16::from(replace) + u16::from(!self.search_inline())
            }
            _ => 0,
        }
    }

    fn search_height(&self, height: u16) -> u16 {
        self.search_rows()
            .min(height.saturating_sub(body_top(self.header, height) + 1))
    }

    fn search_ready(&self) -> bool {
        !matches!(self.overlay, Overlay::Search { .. })
            || (self.terminal_width >= 11
                && self.terminal_height
                    >= body_top(self.header, self.terminal_height) + self.search_rows() + 2)
    }

    fn search_too_short(&mut self) {
        self.search.focus = Focus::Query;
    }

    fn draw_search_field(
        &mut self,
        frame: &mut Frame,
        area: Rect,
        focus: Focus,
        show_cursor: bool,
    ) {
        let focused = self.search.focus == focus;
        let frozen_start = self
            .field_drag
            .as_ref()
            .filter(|drag| drag.map.focus == focus)
            .map(|drag| drag.map.start);
        // A six-cell label chip and a gap precede the input surface.
        let label = match focus {
            Focus::Query => " Find  ",
            Focus::Replacement => " With  ",
        };
        frame.render_widget(
            Block::default().style(chrome_field()),
            Rect::new(area.x + 7, area.y, area.width.saturating_sub(7), 1),
        );
        let mut map = draw_field(
            frame,
            Rect::new(area.x, area.y, area.width.saturating_sub(1), 1),
            label,
            self.search.input(focus),
            focus,
            focused && show_cursor,
            frozen_start,
        );
        let colors = theme::chrome_palette();
        let chip = if focused {
            colors.status_accent.style().add_modifier(Modifier::BOLD)
        } else {
            colors.status_secondary.style()
        };
        frame
            .buffer_mut()
            .set_style(Rect::new(area.x, area.y, area.width.min(6), 1), chip);
        if area.width > 6 {
            frame
                .buffer_mut()
                .set_style(Rect::new(area.x + 6, area.y, 1, 1), chrome_style());
        }
        map.area = area;
        self.search_geometry.fields.push(map);
    }

    fn draw_search(&mut self, frame: &mut Frame, area: Rect, height: u16, show_cursor: bool) {
        self.search_geometry = SearchGeometry::default();
        let Overlay::Search { replace } = self.overlay else {
            return;
        };
        if height == 0 {
            return;
        }
        let panel = Rect::new(area.x, area.bottom() - 1 - height, area.width, height);
        self.search_geometry.panel = panel;
        frame.render_widget(Clear, panel);
        frame.render_widget(Block::default().style(chrome_style()), panel);
        let row = |offset: u16| {
            Rect::new(
                panel.x + 1,
                panel.y + offset,
                panel.width.saturating_sub(2),
                1,
            )
        };
        if !self.search_ready() {
            self.search_geometry.buttons = draw_search_buttons(
                frame,
                Rect::new(panel.x, panel.y, panel.width, 1),
                &[(SearchAction::Close, true)],
            );
            return;
        }
        let has_matches = !self.search.matches.is_empty();
        let navigation = [
            (SearchAction::Previous, has_matches),
            (SearchAction::Next, has_matches),
            (SearchAction::Close, true),
        ];
        let replacements = [
            (
                SearchAction::Replace,
                self.search.current(self.document.selection()).is_some(),
            ),
            (SearchAction::ReplaceAll, has_matches),
        ];
        let counts = self.search_count();
        let count_width = UnicodeWidthStr::width(counts.as_str()).max(10) as u16;
        let query_row = row(0);
        if self.search_inline() {
            let field_width = query_row.width - count_width - 23 - CASE_WIDTH - 1;
            self.draw_search_field(
                frame,
                Rect::new(query_row.x, query_row.y, field_width, 1),
                Focus::Query,
                show_cursor,
            );
            frame.render_widget(
                Paragraph::new(counts).style(chrome_muted()),
                Rect::new(query_row.x + field_width + 1, query_row.y, count_width, 1),
            );
            self.search_geometry.buttons = vec![draw_case_button(
                frame,
                query_row.right() - 22 - CASE_WIDTH,
                query_row.y,
            )];
            self.search_geometry.buttons.extend(draw_search_buttons(
                frame,
                Rect::new(query_row.right() - 21, query_row.y, 21, 1),
                &navigation,
            ));
            if replace {
                let with_row = row(1);
                self.draw_search_field(
                    frame,
                    Rect::new(with_row.x, with_row.y, field_width, 1),
                    Focus::Replacement,
                    show_cursor,
                );
                self.search_geometry.buttons.extend(draw_search_buttons(
                    frame,
                    Rect::new(with_row.right() - 25, with_row.y, 25, 1),
                    &replacements,
                ));
            }
        } else {
            // A narrow dock puts actions on their own row. Keep at least eight
            // input cells before giving the count its own horizontal space.
            let count_fits = query_row.width >= 8 + 8 + 1 + count_width;
            // The case toggle joins the count where both leave the input
            // its eight cells; Alt+C works at any width.
            let case_fits = query_row.width >= 8 + 8 + 2 + count_width + CASE_WIDTH;
            let field_width = if case_fits {
                query_row.width - count_width - CASE_WIDTH - 2
            } else if count_fits {
                query_row.width - count_width - 1
            } else {
                query_row.width
            };
            self.draw_search_field(
                frame,
                Rect::new(query_row.x, query_row.y, field_width, 1),
                Focus::Query,
                show_cursor,
            );
            let mut buttons = Vec::new();
            if count_fits {
                let count_x = query_row.x + field_width + 1;
                frame.render_widget(
                    Paragraph::new(counts.as_str()).style(chrome_muted()),
                    Rect::new(count_x, query_row.y, count_width, 1),
                );
            }
            if case_fits {
                buttons.push(draw_case_button(
                    frame,
                    query_row.right() - CASE_WIDTH,
                    query_row.y,
                ));
            }
            if replace {
                self.draw_search_field(frame, row(1), Focus::Replacement, show_cursor);
            }
            let mut actions = navigation[..2].to_vec();
            if replace {
                actions.extend(replacements);
            }
            actions.push((SearchAction::Close, true));
            buttons.extend(draw_search_buttons(
                frame,
                row(if replace { 2 } else { 1 }),
                &actions,
            ));
            self.search_geometry.buttons = buttons;
        }
    }

    /// Words in the document. Counting costs several times a parse, so past
    /// a small size the count from an earlier revision stands while typing;
    /// `idle` brings it up to date when input pauses.
    fn source_word_count(&self) -> usize {
        let revision = self.version();
        match self.word_count.get() {
            Some((cached, count))
                if cached == revision || self.document.text().len() > EAGER_WORD_COUNT =>
            {
                count
            }
            _ => {
                let count = self.document.text().unicode_words().count();
                self.word_count.set(Some((revision, count)));
                count
            }
        }
    }

    /// Deferred work for a pause in input. Returns whether to redraw.
    pub(crate) fn idle(&mut self) -> bool {
        if self.last_input.elapsed() < std::time::Duration::from_millis(250) {
            return false;
        }
        let revision = self.version();
        if self.large
            || !self
                .word_count
                .get()
                .is_some_and(|(cached, _)| cached != revision)
        {
            return false;
        }
        let count = self.document.text().unicode_words().count();
        self.word_count.set(Some((revision, count)));
        true
    }

    /// Context takes priority over passive metadata. Search geometry belongs to
    /// the editor slice even when Workspace redraws this footer at full width.
    fn footer_context(&self, width: u16) -> Option<String> {
        if !self.message.is_empty() {
            return Some(safe_text(&self.message));
        }
        let Overlay::Search { replace } = self.overlay else {
            return None;
        };
        if !self.search_ready() {
            return Some(
                if width >= 29 {
                    "Resize to search · Esc Close"
                } else {
                    "Esc Close"
                }
                .into(),
            );
        }
        let count = self.search_count();
        let count_in_footer = !self.search_inline()
            && self.terminal_width.saturating_sub(2)
                < 8 + 8 + 1 + UnicodeWidthStr::width(count.as_str()).max(10) as u16
            && !self.search.query.text().is_empty();
        let guidance = if count_in_footer {
            if usize::from(width) >= UnicodeWidthStr::width(count.as_str()) + 13 {
                format!("{count} · Esc Close")
            } else if usize::from(width) >= UnicodeWidthStr::width(count.as_str()) + 6 {
                format!("{count} Esc")
            } else {
                count
            }
        } else if replace && self.search.focus == Focus::Replacement {
            if width < 60 {
                "Enter: replace · Tab Find · Esc Close".into()
            } else {
                "Enter: replace + next · Tab Find · Esc Close".into()
            }
        } else if replace {
            "Enter Next · Tab With · Esc Close".into()
        } else {
            "Enter Next · ^R Replace · Esc Close".into()
        };
        Some(if self.search.wrapped {
            format!("Wrapped · {guidance}")
        } else {
            guidance
        })
    }

    fn caret_line_column(&self) -> (usize, usize) {
        let text = self.document.text();
        let head = self.document.selection().head;
        let line = self.document.line_index(head);
        let before = &text[self.document.line_start(line)..head];
        // Within a line, each ASCII byte is a grapheme of its own.
        let column = if before.is_ascii() {
            before.len()
        } else {
            before.graphemes(true).count()
        };
        (line + 1, column + 1)
    }

    /// Document length, in lines for code and words for prose, and how much
    /// of it a selection covers.
    fn extent(&self) -> String {
        if self.language.is_some() || self.large {
            let lines = self.line_count();
            let selected = self.document.selected_text().lines().count();
            let unit = if lines == 1 { "line" } else { "lines" };
            return if selected > 0 {
                format!("{selected} of {lines} {unit}")
            } else {
                format!("{lines} {unit}")
            };
        }
        let words = self.source_word_count();
        let unit = if words == 1 { "word" } else { "words" };
        if self.document.selection().is_empty() {
            format!("{words} {unit}")
        } else {
            let selected = self.document.selected_text().unicode_words().count();
            format!("{selected} of {words} {unit}")
        }
    }

    /// The name the status line shows: the workspace's label when it set
    /// one, else the file's name, else "untitled".
    fn status_name(&self) -> String {
        if let Some(label) = &self.label {
            return label.clone();
        }
        self.file.as_ref().map_or_else(
            || "untitled".into(),
            |file| {
                safe_text(
                    &file
                        .path
                        .file_name()
                        .unwrap_or(file.path.as_os_str())
                        .to_string_lossy(),
                )
            },
        )
    }

    /// What is being edited, lowercase as micro shows it.
    fn status_kind(&self) -> String {
        let icons = crate::icons::current();
        let nerd = icons == crate::icons::IconSet::Nerd;
        let (name, icon) = match (self.markdown, self.language) {
            (true, _) if self.live_view() => ("markdown".to_owned(), icons.file(true)),
            (true, _) => ("markdown source".to_owned(), icons.file(true)),
            (false, Some(language)) => (
                language.name().to_lowercase(),
                if nerd { language.icon() } else { "" },
            ),
            (false, None) => ("text".to_owned(), icons.file(false)),
        };
        if icon.is_empty() {
            name
        } else {
            format!("{icon} {name}")
        }
    }

    /// One flat status row, as nano and micro draw it: the document and
    /// position on the left; its kind, size, and format, then the two keys
    /// that lead everywhere else, on the right. Messages take the left side.
    pub(crate) fn draw_footer(&self, frame: &mut Frame, area: Rect) {
        let area = area.intersection(frame.area());
        if area.height < 2 || area.width == 0 {
            return;
        }
        let footer = Rect::new(area.x, area.bottom() - 1, area.width, 1);
        let colors = theme::chrome_palette();
        let base = colors.status.style();
        frame.render_widget(Clear, footer);
        frame.render_widget(Block::default().style(base), footer);
        let (line, col) = self.caret_line_column();
        let location = format!("Ln {line}, Col {col}");
        let mut bar = StatusBar::new(footer, base);
        if let Some(context) = self.footer_context(area.width) {
            let style = if self.message_is_error {
                colors.status_warning.style()
            } else {
                base
            };
            let text = format!(" {context}");
            let needed = UnicodeWidthStr::width(text.as_str());
            let room = usize::from(footer.width);
            // Position yields to the whole message; problems take the full
            // row and say how to dismiss them, since nothing else clears one.
            if self.message_is_error {
                frame.render_widget(Block::default().style(style), footer);
                if self.overlay == Overlay::None {
                    const LONG: &str = "Esc dismisses";
                    const SHORT: &str = "Esc";
                    if needed + bar.cells(LONG, false) < room {
                        bar.push(Side::Right, LONG, style, false);
                    } else if needed + bar.cells(SHORT, false) < room || needed > room {
                        // A message cut short still names its way out.
                        bar.push(Side::Right, SHORT, style, false);
                    }
                }
            } else if needed + bar.cells(&location, false) < room {
                bar.push(Side::Right, &location, base, false);
            }
            bar.draw(frame);
            let width = bar.left_edge().saturating_sub(footer.x);
            frame.render_widget(
                Paragraph::new(ui::clipped(&text, usize::from(width))).style(style),
                Rect::new(footer.x, footer.y, width, 1),
            );
            return;
        }
        let dirty = if self.document.is_dirty() { " ●" } else { "" };
        let name = format!("{}{dirty}", self.status_name());
        // Segments claim space in priority order; each side keeps its order.
        if !bar.push(Side::Left, &name, base.add_modifier(Modifier::BOLD), false) {
            let mut clipped = String::new();
            for grapheme in name.graphemes(true) {
                if UnicodeWidthStr::width(clipped.as_str()) + UnicodeWidthStr::width(grapheme) + 3
                    > usize::from(footer.width)
                {
                    break;
                }
                clipped.push_str(grapheme);
            }
            bar.push(
                Side::Left,
                &clipped,
                base.add_modifier(Modifier::BOLD),
                false,
            );
        }
        if !bar.push(Side::Left, &location, base, false) {
            bar.push(Side::Left, &format!("{line}:{col}"), base, false);
        }
        // On a link, the right side says where it leads and which key
        // follows it: in the live view its destination is otherwise hidden,
        // and a reference link's is somewhere else in the file.
        if let Some((_, destination)) = self.link_at(self.document.selection().head) {
            let key = if self.link_key.is_empty() {
                String::new()
            } else {
                format!("{} opens", self.link_key)
            };
            for hint in [key.as_str(), ""] {
                let mut trial = bar.clone();
                if !hint.is_empty() && !trial.push(Side::Right, hint, base, false) {
                    continue;
                }
                let whole = format!("→ {}", safe_text(&destination));
                let shown = ui::clipped(&whole, trial.room());
                // Too little of an address to tell it from another is noise.
                if (shown == whole || UnicodeWidthStr::width(shown.as_str()) >= 16)
                    && trial.push(Side::Right, &shown, base, false)
                {
                    trial.draw(frame);
                    return;
                }
            }
        }
        let newline = match pica::editing::preferred_newline(self.document.text(), 0) {
            "\r\n" => "CRLF",
            "\r" => "CR",
            _ => "LF",
        };
        let bom = self.document.text().starts_with('\u{feff}');
        let encoding = format!("UTF-8{} · {newline}", if bom { " BOM" } else { "" });
        let kind = self.status_kind();
        let extent = self.extent();
        let full = format!("{kind} · {extent} · {encoding}");
        let sized = format!("{kind} · {extent}");
        // The two keys that lead everywhere else, as the user has them: a
        // key they took away is not offered.
        let (commands, help) = match &self.custom_keys {
            Some((commands, help, _)) => (commands.as_str(), help.as_str()),
            None => ("Ctrl+E", "Ctrl+G"),
        };
        let hint = |short: bool, with_commands: bool| -> String {
            let name = |key: &str| match key.strip_prefix("Ctrl+") {
                Some(letter) if short && letter.chars().count() == 1 => format!("^{letter}"),
                _ => key.to_owned(),
            };
            let mut parts = Vec::new();
            if with_commands && !commands.is_empty() {
                parts.push(format!("{} commands", name(commands)));
            }
            if !help.is_empty() {
                parts.push(format!("{} help", name(help)));
            }
            parts.join(" · ")
        };
        let (long, short, least) = (hint(false, true), hint(true, true), hint(true, false));
        // Shorten the key hints before dropping what the document is; one
        // details segment shortens from its end so it keeps reading order.
        for (hint, details) in [
            (&long, Some(&full)),
            (&long, Some(&sized)),
            (&short, Some(&sized)),
            (&short, Some(&kind)),
            (&least, Some(&kind)),
            (&short, None),
            (&least, None),
        ] {
            let mut trial = bar.clone();
            if (hint.is_empty() || trial.push(Side::Right, hint, base, false))
                && details.is_none_or(|details| trial.push(Side::Right, details, base, false))
            {
                bar = trial;
                break;
            }
        }
        bar.draw(frame);
    }

    pub(crate) fn draw_overlay(&self, frame: &mut Frame) {
        self.reload_prompt_visible.set(false);
        let text = |line: &'static str| Line::from(line);
        match &self.overlay {
            Overlay::None | Overlay::Search { .. } => {}
            Overlay::Help => self.draw_help(frame),
            Overlay::Reload => {
                let shown = ui::dialog(
                    frame,
                    "Reload from disk",
                    &[
                        text("Replace local edits with disk text?"),
                        Line::from(Span::styled(
                            "Undo can restore your local edits.",
                            ui::muted(),
                        )),
                    ],
                    &[("Y", "Reload"), ("N", "Keep editing")],
                    60,
                );
                self.reload_prompt_visible.set(shown);
            }
            Overlay::Quit => {
                ui::dialog(
                    frame,
                    "Unsaved changes",
                    &[text("Save before quitting?")],
                    &[
                        ("Y", "Save and quit"),
                        ("N", "Discard"),
                        ("Esc", "Keep editing"),
                    ],
                    64,
                );
            }
            Overlay::SaveAs { .. } => self.draw_save_as(frame),
        }
    }

    /// A two-column keyboard reference when both columns fit whole, one
    /// otherwise. The panel is as wide as its text, so nothing in it is cut
    /// off while the window can hold the longest line.
    fn draw_help(&self, frame: &mut Frame) {
        let area = frame.area();
        let width = area.width.saturating_sub(4);
        let height = area.height.saturating_sub(2);
        if width < 24 || height < 5 {
            frame.render_widget(Clear, area);
            frame.render_widget(
                Paragraph::new("Resize for help\nEsc: close").style(ui::surface()),
                area,
            );
            return;
        }
        // Borders take two cells of the panel's width.
        let layout = help_layout(usize::from(width) - 2);
        let width = (layout.width() as u16 + 2).clamp(24, width);
        let sheet = &layout.sheet;
        let height = (sheet.len() as u16 + 2).min(height);
        let rect = Rect::new(
            area.x + (area.width - width) / 2,
            area.y + (area.height - height) / 3,
            width,
            height,
        );
        // The sheet lists the keys pica ships with; say so when the user
        // has changed some.
        let note = self.custom_keys.is_some().then_some("default keys");
        let inner = ui::panel(frame, rect, "pica · Help", note);
        let visible = usize::from(inner.height);
        let scroll = self.help_scroll.min(sheet.len().saturating_sub(visible));
        for (row, line) in sheet.iter().skip(scroll).take(visible).enumerate() {
            let mut x = inner.x + 1;
            for (cell, column) in line.iter().zip(&layout.columns) {
                let room = inner.right().saturating_sub(x + 1);
                let width = (column.width() as u16).min(room);
                draw_help_cell(
                    frame,
                    Rect::new(x, inner.y + row as u16, width, 1),
                    cell,
                    column.keys,
                );
                x = x.saturating_add((column.width() + HELP_GAP) as u16);
            }
        }
        let hint = if sheet.len() > visible {
            "↑↓ scroll · esc close"
        } else {
            "esc close"
        };
        ui::hints(frame, rect, hint);
    }
}

/// One cell of the help sheet: a section title or a key and its action.
enum HelpCell {
    Blank,
    Title(&'static str),
    Key(&'static str, &'static str),
}

/// Blank cells between two columns of the help sheet.
const HELP_GAP: usize = 3;
/// Blank cells between a key and its action.
const HELP_KEY_GAP: usize = 2;

/// One column of the help sheet: keys right-align in `keys` cells and
/// actions follow in `actions`; a section title may be wider than both.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct HelpColumn {
    keys: usize,
    actions: usize,
    titles: usize,
}

impl HelpColumn {
    fn width(&self) -> usize {
        (self.keys + HELP_KEY_GAP + self.actions).max(self.titles)
    }
}

/// The help sheet arranged for a width, with each column's measurements.
struct HelpLayout {
    sheet: Vec<Vec<HelpCell>>,
    columns: Vec<HelpColumn>,
}

impl HelpLayout {
    /// The panel's inner width: the columns, the gaps between them, and a
    /// blank cell at each side.
    fn width(&self) -> usize {
        let columns: usize = self.columns.iter().map(HelpColumn::width).sum();
        columns + HELP_GAP * (self.columns.len() - 1) + 2
    }
}

/// Two columns when every key and action of both fits in `available`
/// cells, otherwise one. A single column narrower than its text gives the
/// keys up to half the room and clips what is left.
fn help_layout(available: usize) -> HelpLayout {
    let measure = |sheet: &[Vec<HelpCell>], column: usize| {
        let mut measured = HelpColumn {
            keys: 0,
            actions: 0,
            titles: 0,
        };
        for cell in sheet.iter().filter_map(|row| row.get(column)) {
            match cell {
                HelpCell::Blank => {}
                HelpCell::Title(title) => {
                    measured.titles = measured.titles.max(UnicodeWidthStr::width(*title));
                }
                HelpCell::Key(key, action) => {
                    measured.keys = measured.keys.max(UnicodeWidthStr::width(*key));
                    measured.actions = measured.actions.max(UnicodeWidthStr::width(*action));
                }
            }
        }
        measured
    };
    let arrange = |count: usize| {
        let sheet = help_sheet(count);
        let columns = (0..count).map(|column| measure(&sheet, column)).collect();
        HelpLayout { sheet, columns }
    };
    let two = arrange(2);
    if two.width() <= available {
        return two;
    }
    let mut one = arrange(1);
    if one.width() > available {
        let room = available.saturating_sub(2);
        let column = &mut one.columns[0];
        column.keys = column.keys.min(room / 2);
        column.actions = room.saturating_sub(column.keys + HELP_KEY_GAP);
        column.titles = column.titles.min(room);
    }
    one
}

/// Sections flow down the columns, balanced by height.
fn help_sheet(columns: usize) -> Vec<Vec<HelpCell>> {
    let heights: Vec<usize> = HELP.iter().map(|(_, keys)| keys.len() + 2).collect();
    let total: usize = heights.iter().sum();
    let mut assigned = vec![Vec::new(); columns];
    let mut column = 0;
    let mut filled = 0;
    for (index, height) in heights.iter().enumerate() {
        if column + 1 < columns && filled > 0 && filled + height / 2 > total.div_ceil(columns) {
            column += 1;
            filled = 0;
        }
        assigned[column].push(index);
        filled += height;
    }
    let lists: Vec<Vec<HelpCell>> = assigned
        .into_iter()
        .map(|sections| {
            let mut cells = Vec::new();
            for index in sections {
                let (title, keys) = HELP[index];
                if !cells.is_empty() {
                    cells.push(HelpCell::Blank);
                }
                cells.push(HelpCell::Title(title));
                cells.extend(keys.iter().map(|(key, action)| HelpCell::Key(key, action)));
            }
            cells
        })
        .collect();
    let rows = lists.iter().map(Vec::len).max().unwrap_or(0);
    let mut lists: Vec<_> = lists.into_iter().map(Vec::into_iter).collect();
    (0..rows)
        .map(|_| {
            lists
                .iter_mut()
                .map(|cells| cells.next().unwrap_or(HelpCell::Blank))
                .collect()
        })
        .collect()
}

/// Draw one cell in `area`, its keys right-aligned in `keys` cells.
fn draw_help_cell(frame: &mut Frame, area: Rect, cell: &HelpCell, keys: usize) {
    let colors = palette();
    let buffer = frame.buffer_mut();
    let room = usize::from(area.width);
    match cell {
        HelpCell::Blank => {}
        HelpCell::Title(title) => {
            buffer.set_stringn(
                area.x,
                area.y,
                ui::clipped(title, room),
                room,
                ui::surface()
                    .fg(colors.heading)
                    .add_modifier(Modifier::BOLD),
            );
        }
        HelpCell::Key(key, action) => {
            let keys = keys.min(room);
            let key = ui::clipped(key, keys);
            let pad = keys.saturating_sub(UnicodeWidthStr::width(key.as_str()));
            let x = area.x + pad as u16;
            buffer.set_stringn(x, area.y, &key, keys, ui::surface().fg(colors.accent));
            let start = (keys + HELP_KEY_GAP).min(room);
            let space = room - start;
            buffer.set_stringn(
                area.x + start as u16,
                area.y,
                ui::clipped(action, space),
                space,
                ui::surface(),
            );
        }
    }
}

fn body_top(header: bool, height: u16) -> u16 {
    u16::from(header && height > 0)
}

/// The cells a row's glyphs take, from its first column.
fn row_width(row: &crate::projection::VisualRow) -> usize {
    row.glyphs
        .last()
        .map_or(0, |glyph| glyph.column + glyph.width)
}

/// The display column where a source line's text begins, or `None` for a
/// blank line. Tabs advance to the next tab stop.
fn source_indent(line: &str) -> Option<usize> {
    let tab = pica::editing::tab_width();
    let mut column = 0;
    for c in line.trim_start_matches('\u{feff}').chars() {
        match c {
            '\t' => column += tab - column % tab,
            c if c.is_whitespace() => column += 1,
            _ => return Some(column),
        }
    }
    None
}

/// Indentation for guides on each visible row, with `unit` as the step.
/// Wrapped rows share their line's indent; blank lines take the indent of
/// the code that follows, so a block's guides run through its blank lines
/// and stop where it closes. `beyond` continues the search for that code
/// past the last laid-out row, a line at a time; `resumed` is the indent of
/// a line whose first row precedes the window.
fn indent_guides(
    rows: &[crate::projection::VisualRow],
    scroll: usize,
    height: usize,
    unit: usize,
    beyond: impl Iterator<Item = Option<usize>>,
    resumed: Option<usize>,
) -> (usize, Vec<usize>) {
    let leading = |row: &crate::projection::VisualRow| {
        row.glyphs
            .iter()
            .find(|glyph| !glyph.source.is_empty() && !glyph.text.trim().is_empty())
            .map(|glyph| glyph.column)
    };
    // Resolve each row's indent, carrying a line's indent onto its wrapped rows.
    let resolve = |index: usize| -> Option<usize> {
        match rows[..=index].iter().rposition(|row| row.line.is_some()) {
            Some(first) => leading(&rows[first]),
            None => resumed,
        }
    };
    let end = (scroll + height).min(rows.len());
    let mut indents: Vec<Option<usize>> = (scroll..end).map(resolve).collect();
    let ahead = rows.len().saturating_sub(end).min(200);
    let mut next = (end..end + ahead)
        .find_map(resolve)
        .or_else(|| beyond.take(200 - ahead).flatten().next())
        .unwrap_or(0);
    for indent in indents.iter_mut().rev() {
        next = *indent.get_or_insert(next);
    }
    (unit, indents.into_iter().map(|i| i.unwrap_or(0)).collect())
}

/// Paint a row surface between the text column's margins; labels hanging
/// into a margin too narrow for them are omitted.
fn draw_fill(frame: &mut Frame, area: Rect, viewport: Rect, fill: &Fill, y: u16) {
    let origin = viewport.x as isize + fill.from;
    let left = origin.max(area.x as isize) as u16;
    let right = viewport.right().min(area.right());
    if left >= right {
        return;
    }
    let page = palette().background;
    let buffer = frame.buffer_mut();
    let (symbol, style) = match fill.kind {
        FillKind::Band => (" ", Style::default().bg(fill.color)),
        FillKind::Rule => ("─", Style::default().fg(fill.color).bg(page)),
    };
    for x in left..right {
        buffer[(x, y)].set_symbol(symbol).set_style(style);
    }
    if let Some((label, style)) = &fill.label
        && origin >= area.x as isize
    {
        buffer.set_stringn(left, y, label, usize::from(right - left), *style);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Side {
    Left,
    Right,
}

/// Status segments packed from both edges. Badges gain rounded caps when a
/// Nerd Font is in use; plain segments are padded blocks.
#[derive(Clone)]
struct StatusBar {
    area: Rect,
    base: Style,
    rounded: bool,
    left: Vec<(String, Style, bool)>,
    right: Vec<(String, Style, bool)>,
    used: usize,
}

impl StatusBar {
    fn new(area: Rect, base: Style) -> Self {
        Self {
            area,
            base,
            rounded: crate::icons::current() == crate::icons::IconSet::Nerd,
            left: Vec::new(),
            right: Vec::new(),
            used: 0,
        }
    }

    fn cells(&self, text: &str, badge: bool) -> usize {
        UnicodeWidthStr::width(text) + 2 + 2 * usize::from(badge && self.rounded)
    }

    /// The widest plain text that still fits as one more segment.
    fn room(&self) -> usize {
        let gaps = usize::from(!self.left.is_empty()) + usize::from(!self.right.is_empty());
        usize::from(self.area.width).saturating_sub(self.used + gaps + 3)
    }

    /// Room for the segment and a one-cell gap from its neighbours.
    fn fits(&self, text: &str, badge: bool) -> bool {
        let gaps = usize::from(!self.left.is_empty()) + usize::from(!self.right.is_empty());
        self.used + gaps + self.cells(text, badge) < usize::from(self.area.width)
    }

    fn push(&mut self, side: Side, text: &str, style: Style, badge: bool) -> bool {
        if !self.fits(text, badge) {
            return false;
        }
        self.used += self.cells(text, badge) + 1;
        let segment = (text.to_owned(), style, badge);
        match side {
            Side::Left => self.left.push(segment),
            Side::Right => self.right.push(segment),
        }
        true
    }

    /// The first column right-hand segments occupy.
    fn left_edge(&self) -> u16 {
        let right: usize = self
            .right
            .iter()
            .map(|(text, _, badge)| self.cells(text, *badge) + 1)
            .sum();
        self.area.right().saturating_sub(right as u16)
    }

    fn draw(&self, frame: &mut Frame) {
        let y = self.area.y;
        let mut x = self.area.x;
        for (text, style, badge) in &self.left {
            x = self.segment(frame, x, y, text, *style, *badge) + 1;
        }
        let mut x = self.left_edge() + 1;
        for (text, style, badge) in self.right.iter().rev() {
            x = self.segment(frame, x, y, text, *style, *badge) + 1;
        }
    }

    fn segment(
        &self,
        frame: &mut Frame,
        x: u16,
        y: u16,
        text: &str,
        style: Style,
        badge: bool,
    ) -> u16 {
        let buffer = frame.buffer_mut();
        let mut x = x;
        let cap = self.base.fg(style.bg.unwrap_or(Color::Reset));
        if badge && self.rounded {
            buffer.set_string(x, y, "\u{e0b6}", cap);
            x += 1;
        }
        let padded = format!(" {text} ");
        buffer.set_string(x, y, &padded, style);
        x += UnicodeWidthStr::width(padded.as_str()) as u16;
        if badge && self.rounded {
            buffer.set_string(x, y, "\u{e0b4}", cap);
            x += 1;
        }
        x
    }
}

/// The width of the Find bar's case toggle.
const CASE_WIDTH: u16 = 4;

/// Find's case toggle: quiet while case is ignored, lit while it must match.
fn draw_case_button(frame: &mut Frame, x: u16, y: u16) -> SearchButton {
    let area = Rect::new(x, y, CASE_WIDTH, 1).intersection(frame.area());
    let style = if crate::search::match_case() {
        chrome_style()
            .bg(theme::chrome_palette().tab_active.background)
            .add_modifier(Modifier::BOLD)
    } else {
        chrome_muted()
    };
    frame.render_widget(Paragraph::new(" Aa ").style(style), area);
    SearchButton {
        area,
        action: SearchAction::Case,
        enabled: true,
    }
}

fn draw_search_buttons(
    frame: &mut Frame,
    area: Rect,
    actions: &[(SearchAction, bool)],
) -> Vec<SearchButton> {
    let label = |action, compact| match action {
        SearchAction::Case => " Aa ",
        SearchAction::Previous if compact < 2 => " Prev ",
        SearchAction::Previous => " ‹ ",
        SearchAction::Next if compact < 2 => " Next ",
        SearchAction::Next => " › ",
        SearchAction::Replace if compact == 0 => " Replace 1 ",
        SearchAction::Replace => " One ",
        SearchAction::ReplaceAll if compact == 0 => " Replace all ",
        SearchAction::ReplaceAll => " All ",
        SearchAction::Close if compact < 2 => " Close ",
        SearchAction::Close => " × ",
    };
    let compact = (0..=2)
        .find(|compact| {
            actions
                .iter()
                .map(|(action, _)| label(*action, *compact).len() + 1)
                .sum::<usize>()
                .saturating_sub(1)
                <= usize::from(area.width)
        })
        .unwrap_or(2);
    let mut buttons = Vec::new();
    let mut column = 0;
    for (action, enabled) in actions {
        let mut text = label(*action, compact);
        if *action == SearchAction::Close && area.width < 3 {
            text = "×";
        }
        let width = text.len();
        let reserve = if *action == SearchAction::Close
            || !actions
                .iter()
                .any(|(action, _)| *action == SearchAction::Close)
        {
            0
        } else {
            label(SearchAction::Close, compact).len() + 1
        };
        if column + width + reserve > usize::from(area.width) {
            continue;
        }
        let rect = Rect::new(area.x + column as u16, area.y, width as u16, 1);
        let style = if *enabled {
            chrome_style().bg(theme::chrome_palette().tab_active.background)
        } else {
            chrome_muted()
        };
        frame.render_widget(Paragraph::new(text).style(style), rect);
        buttons.push(SearchButton {
            area: rect,
            action: *action,
            enabled: *enabled,
        });
        column += width + 1;
    }
    buttons
}

pub(crate) fn draw_field(
    frame: &mut Frame,
    area: Rect,
    label: &str,
    input: &Document,
    focus: Focus,
    focused: bool,
    frozen_start: Option<usize>,
) -> FieldMap {
    let mut map = FieldMap {
        area,
        focus,
        glyphs: Vec::new(),
        start: 0,
        end: 0,
        revision: input.revision(),
    };
    let label_width = UnicodeWidthStr::width(label).min(usize::from(area.width));
    frame.render_widget(
        Paragraph::new(label).style(if focused {
            chrome_focus().add_modifier(Modifier::BOLD)
        } else {
            Style::default()
        }),
        Rect::new(area.x, area.y, label_width as u16, 1),
    );
    let width = usize::from(area.width).saturating_sub(label_width);
    if width == 0 {
        map.area.width = 0;
        return map;
    }
    let glyphs: Vec<_> = input
        .text()
        .grapheme_indices(true)
        .map(|(start, grapheme)| {
            let mut text = safe_text(grapheme);
            if UnicodeWidthStr::width(text.as_str()) == 0 {
                text.insert(0, '◌');
            }
            let cells = UnicodeWidthStr::width(text.as_str());
            (start, start + grapheme.len(), text, cells)
        })
        .collect();
    let caret = input.selection().head;
    let caret_column: usize = glyphs.iter().filter(|g| g.1 <= caret).map(|g| g.3).sum();
    let mut skip = 0;
    let mut hidden = 0;
    while skip < glyphs.len()
        && if let Some(start) = frozen_start {
            glyphs[skip].0 < start
        } else {
            caret_column.saturating_sub(hidden) >= width
        }
    {
        hidden += glyphs[skip].3;
        skip += 1;
    }
    map.start = glyphs.get(skip).map_or(input.text().len(), |g| g.0);
    map.end = map.start;
    let selected = input.selection().range();
    let mut column = 0;
    for (start, end, text, cells) in glyphs.iter().skip(skip) {
        if column + cells > width {
            break;
        }
        let style = if *start < selected.end && selected.start < *end {
            theme::highlight(
                Style::default().fg(palette().selection_text),
                palette().selection,
            )
        } else {
            Style::default()
        };
        let x = area.x + (label_width + column) as u16;
        frame
            .buffer_mut()
            .set_stringn(x, area.y, text, width - column, style);
        map.glyphs.push(FieldGlyph {
            column: x,
            width: *cells as u16,
            source: *start..*end,
        });
        map.end = *end;
        column += cells;
    }
    if focused {
        frame.set_cursor_position((
            area.x + (label_width + caret_column.saturating_sub(hidden).min(width - 1)) as u16,
            area.y,
        ));
    }
    map
}

fn is_markdown(path: &std::path::Path) -> bool {
    path.extension().and_then(|s| s.to_str()).is_some_and(|s| {
        matches!(
            s.to_ascii_lowercase().as_str(),
            "md" | "markdown" | "mdown" | "mkd" | "mdx"
        )
    })
}

#[path = "app_save_as.rs"]
mod save_as;

#[cfg(test)]
#[path = "app_disk_tests.rs"]
mod disk_tests;

#[cfg(test)]
#[path = "app_window_tests.rs"]
mod window_tests;

#[cfg(test)]
#[path = "app_wrap_tests.rs"]
mod wrap_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{Terminal, backend::TestBackend, style::Color};

    #[test]
    fn alt_arrows_move_and_duplicate_source_lines_in_both_views() {
        for live in [false, true] {
            for markdown in [false, true] {
                let mut app = App::new("one\r\né👩🏽‍💻\nthree".into(), None, live);
                app.markdown = markdown;
                app.document.set_caret(7).unwrap();
                draw(&mut app, 50, 12);
                key(&mut app, KeyCode::Up, KeyModifiers::ALT);
                assert_eq!(app.document.text(), "é👩🏽‍💻\r\none\nthree");
                assert_eq!(app.document.selection(), Selection::caret(2));
                key(&mut app, KeyCode::Down, KeyModifiers::ALT);
                assert_eq!(app.document.text(), "one\r\né👩🏽‍💻\nthree");
                key(
                    &mut app,
                    KeyCode::Down,
                    KeyModifiers::ALT | KeyModifiers::SHIFT,
                );
                assert_eq!(app.document.text(), "one\r\né👩🏽‍💻\né👩🏽‍💻\nthree");
                key(&mut app, KeyCode::Char('z'), KeyModifiers::CONTROL);
                assert_eq!(app.document.text(), "one\r\né👩🏽‍💻\nthree");
                key(
                    &mut app,
                    KeyCode::Up,
                    KeyModifiers::ALT | KeyModifiers::SHIFT,
                );
                assert_eq!(app.document.text(), "one\r\né👩🏽‍💻\né👩🏽‍💻\nthree");
                assert_eq!(app.document.selection(), Selection::caret(7));
            }
        }
    }

    #[test]
    fn line_shortcuts_ignore_releases_and_stay_inside_overlays() {
        let mut app = App::new("one\ntwo".into(), None, true);
        for code in [KeyCode::Up, KeyCode::Down] {
            app.handle_event(Event::Key(KeyEvent::new_with_kind(
                code,
                KeyModifiers::ALT | KeyModifiers::SHIFT,
                KeyEventKind::Release,
            )));
        }
        assert_eq!(app.document.text(), "one\ntwo");
        app.open_help();
        key(
            &mut app,
            KeyCode::Down,
            KeyModifiers::ALT | KeyModifiers::SHIFT,
        );
        assert_eq!(app.document.text(), "one\ntwo");
        assert!(!app.document.can_undo());
        let keys: Vec<_> = HELP.iter().flat_map(|(_, keys)| keys.iter()).collect();
        for key in [
            "Ctrl+E",
            "Ctrl+G",
            "Ctrl+L",
            "Ctrl+K",
            "Ctrl+D",
            "Ctrl+/ or Alt+/",
            "Alt+, / Alt+.",
            "Alt+↑ / Alt+↓",
            "Alt+Shift+↑ / ↓",
        ] {
            assert!(keys.iter().any(|(name, _)| *name == key), "{key}");
        }
    }

    fn disk_app(source: &str) -> (tempfile::TempDir, PathBuf, App) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("external.md");
        std::fs::write(&path, source).unwrap();
        let app = App::open(Some(path.clone())).unwrap();
        (dir, path, app)
    }

    fn status_text(terminal: &Terminal<TestBackend>, row: u16) -> String {
        (0..terminal.backend().buffer().area.width)
            .map(|x| terminal.backend().buffer()[(x, row)].symbol())
            .collect()
    }

    #[test]
    fn status_segments_use_explicit_theme_pairs_without_body_color_bleed() {
        for theme in [
            Theme::Dark,
            Theme::Light,
            Theme::from_name("Dracula").unwrap(),
            Theme::from_name("Nord").unwrap(),
        ] {
            let mut app = App::new("one two three".into(), None, true);
            app.set_theme(theme);
            let colors = theme.chrome_palette();
            let terminal = draw(&mut app, 100, 24);
            let buffer = terminal.backend().buffer();
            // One flat bar: every cell, text or gap, shares the status pair.
            for x in [0, 1, 50, 80, 98, 99] {
                assert_eq!(
                    (buffer[(x, 23)].fg, buffer[(x, 23)].bg),
                    (colors.status.foreground, colors.status.background)
                );
            }
            assert!(buffer[(1, 23)].modifier.contains(Modifier::BOLD));
            assert_eq!(buffer[(50, 22)].bg, theme.palette().background);
            app.set_message("Disk conflict; your edits are intact");
            let terminal = draw(&mut app, 100, 24);
            for x in 0..100 {
                let cell = &terminal.backend().buffer()[(x, 23)];
                assert_eq!(
                    (cell.fg, cell.bg),
                    (
                        colors.status_warning.foreground,
                        colors.status_warning.background
                    )
                );
            }
        }
        theme::set_theme(Theme::Terminal);
        let mut app = App::new("one two three".into(), None, true);
        let terminal = draw(&mut app, 100, 24);
        let buffer = terminal.backend().buffer();
        for x in [0, 50, 99] {
            assert!(buffer[(x, 23)].modifier.contains(Modifier::REVERSED));
            assert_eq!(
                (buffer[(x, 23)].fg, buffer[(x, 23)].bg),
                (Color::Reset, Color::Reset)
            );
        }
        assert!(!buffer[(50, 22)].modifier.contains(Modifier::REVERSED));
        theme::set_theme(Theme::Dark);
    }

    #[test]
    fn optional_icons_keep_textual_status_labels_and_never_enter_the_document() {
        let source = "one two";
        let mut app = App::new(source.into(), None, true);
        crate::icons::set(crate::icons::IconSet::Plain);
        let plain = status_text(&draw(&mut app, 100, 24), 23);
        crate::icons::set(crate::icons::IconSet::Nerd);
        let nerd = status_text(&draw(&mut app, 100, 24), 23);
        for width in 0..=40 {
            draw(&mut app, width, 4);
        }
        crate::icons::set(crate::icons::IconSet::Plain);
        assert!(plain.contains(" markdown · "), "{plain}");
        assert!(
            !plain
                .chars()
                .any(|c| ('\u{e000}'..='\u{f8ff}').contains(&c))
        );
        assert!(nerd.contains(crate::icons::IconSet::Nerd.file(true)));
        assert!(nerd.contains("markdown"));
        assert!(nerd.contains("Ln 1, Col 1"));
        assert_eq!(app.document.text(), source);
        assert!(!app.document.is_dirty());
    }

    #[test]
    fn one_tab_row_leaves_the_first_document_row_visible_at_every_height() {
        for height in 0..=24 {
            let mut app = App::new("first line\nsecond line".into(), None, true);
            let terminal = draw(&mut app, 80, height);
            assert_eq!(app.viewport.y, u16::from(height > 0));
            assert_eq!(app.viewport.height, height.saturating_sub(2));
            if height >= 3 {
                assert!(status_text(&terminal, 1).contains("first line"));
            }
        }
    }

    #[test]
    fn idle_statusline_has_format_and_position_without_redundant_chrome() {
        let mut app = App::new("one\r\n界e\u{301}".into(), None, true);
        app.document.set_caret(app.document.text().len()).unwrap();
        let terminal = draw(&mut app, 100, 24);
        let footer = status_text(&terminal, 23);
        assert!(footer.starts_with(" untitled "), "{footer}");
        assert!(
            footer.contains("markdown · 3 words · UTF-8 · CRLF"),
            "{footer}"
        );
        assert!(footer.contains("Ln 2, Col 3"));
        assert!(footer.trim_end().ends_with("Ctrl+E commands · Ctrl+G help"));
        for redundant in ["Live", "MARKDOWN", "pica", "F1", "F2", "^S", "%"] {
            assert!(!footer.contains(redundant), "{footer}");
        }
        key(&mut app, KeyCode::F(6), KeyModifiers::NONE);
        let footer = status_text(&draw(&mut app, 100, 24), 23);
        assert!(footer.contains("markdown source · "), "{footer}");
        let mut plain = App::new("plain text".into(), None, false);
        let footer = status_text(&draw(&mut plain, 100, 24), 23);
        assert!(footer.contains(" text · "), "{footer}");
        assert!(!footer.contains("markdown"));
        // Narrow windows shorten the key hints before dropping the document's kind.
        let footer = status_text(&draw(&mut plain, 60, 24), 23);
        assert!(
            footer.contains("^G help") && footer.contains("text"),
            "{footer}"
        );
        let footer = status_text(&draw(&mut plain, 24, 24), 23);
        assert!(footer.starts_with(" untitled "), "{footer}");
    }

    #[test]
    fn statusline_counts_follow_edits_undo_and_redo() {
        let mut app = App::new("one two".into(), None, true);
        assert!(status_text(&draw(&mut app, 80, 24), 23).contains("2 words"));
        app.document.set_caret(app.document.text().len()).unwrap();
        app.document.insert(" three");
        assert!(status_text(&draw(&mut app, 80, 24), 23).contains("3 words"));
        app.document.undo();
        assert!(status_text(&draw(&mut app, 80, 24), 23).contains("2 words"));
        app.document.redo();
        assert!(status_text(&draw(&mut app, 80, 24), 23).contains("3 words"));
        app.document
            .set_selection(Selection { anchor: 0, head: 7 })
            .unwrap();
        assert!(status_text(&draw(&mut app, 80, 24), 23).contains("2 of 3 words"));
    }

    #[test]
    fn statusline_prioritizes_messages_and_errors_over_metadata() {
        let mut app = App::new("one two three".into(), None, true);
        app.inform("Saved note.md");
        let footer = status_text(&draw(&mut app, 80, 24), 23);
        assert!(footer.contains("Saved note.md"));
        assert!(footer.contains("Ln 1, Col 1"));
        assert!(!footer.contains("markdown"));
        app.set_message(
            "Disk file changed; your local text is intact. Reload or Save As to continue.",
        );
        let footer = status_text(&draw(&mut app, 80, 24), 23);
        assert!(footer.contains("Reload or Save As to continue."));
        for optional in ["markdown", "words", "Ln 1", "UTF-8", "help"] {
            assert!(!footer.contains(optional), "{footer}");
        }
        key(&mut app, KeyCode::Char('a'), KeyModifiers::NONE);
        assert!(status_text(&draw(&mut app, 80, 24), 23).contains("Disk file changed"));
        key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
        assert!(status_text(&draw(&mut app, 80, 24), 23).contains(" markdown"));
    }

    #[test]
    fn problems_name_their_way_out_and_long_messages_end_in_an_ellipsis() {
        let mut app = App::new("one two three".into(), None, true);
        let footer = |app: &mut App| status_text(&draw(app, 80, 24), 23);
        app.set_message("Could not save");
        assert_eq!(
            footer(&mut app).trim_end(),
            format!(" Could not save{}Esc dismisses", " ".repeat(51))
        );
        // The hint shortens, then yields, before any of the message is lost.
        app.set_message("x".repeat(70));
        let row = footer(&mut app);
        assert!(row.starts_with(&format!(" {} ", "x".repeat(70))), "{row}");
        assert!(row.trim_end().ends_with(" Esc"), "{row}");
        app.set_message("y".repeat(78));
        assert_eq!(footer(&mut app), format!(" {} ", "y".repeat(78)));
        // A message too long for the row is cut at an ellipsis, not mid-word
        // without a sign, and still says how to dismiss it.
        app.set_message("z".repeat(120));
        let row = footer(&mut app);
        assert!(row.starts_with(" zzz") && row.contains("z… "), "{row}");
        assert!(row.trim_end().ends_with(" Esc"), "{row}");
        // Esc closes Find before it dismisses anything, so Find shows no hint.
        search(&mut app, "one", false);
        app.set_message("Could not save");
        assert!(!footer(&mut app).contains("Esc"));
        key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
        assert!(footer(&mut app).contains("Esc dismisses"));
        key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
        assert!(footer(&mut app).starts_with(" untitled "));
        // A notice needs no way out: any key is one.
        app.inform("n".repeat(120));
        let row = footer(&mut app);
        assert!(row.contains("n…") && !row.contains("Esc"), "{row}");
        key(&mut app, KeyCode::Right, KeyModifiers::NONE);
        assert!(footer(&mut app).starts_with(" untitled "));
    }

    #[test]
    fn full_width_status_keeps_narrow_editor_search_count_and_wrap_feedback() {
        let mut app = App::new("cat cat cat".into(), None, true);
        search(&mut app, "cat", false);
        key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        app.search.wrapped = true;
        let mut terminal = Terminal::new(TestBackend::new(80, 12)).unwrap();
        terminal
            .draw(|frame| {
                app.draw_in(frame, Rect::new(56, 0, 24, 12), true);
                app.draw_footer(frame, frame.area());
            })
            .unwrap();
        let footer = status_text(&terminal, 11);
        assert!(footer.contains("2/3"), "{footer}");
        assert!(footer.contains("Wrapped"), "{footer}");
        assert!(footer.contains("Esc Close"), "{footer}");
        let screen: String = (0..12).map(|row| status_text(&terminal, row)).collect();
        assert_eq!(screen.matches("2/3").count(), 1);
        assert_eq!(app.terminal_width, 24);
        assert!(
            app.search_geometry
                .fields
                .iter()
                .all(|field| field.area.x >= 56)
        );
        assert_eq!(app.document.text(), "cat cat cat");
        assert!(!app.document.is_dirty());
    }

    #[test]
    fn footer_clips_to_its_slice_and_never_overwrites_the_only_tab_row() {
        let app = App::new("界e\u{301} 👩🏽‍💻".into(), None, true);
        for width in 0..=80 {
            for height in [0, 1, 2, 4] {
                let mut terminal = Terminal::new(TestBackend::new(100, 12)).unwrap();
                let area = Rect::new(7, 3, width, height);
                terminal
                    .draw(|frame| {
                        frame.render_widget(
                            Block::default().style(Style::default().bg(Color::Magenta)),
                            frame.area(),
                        );
                        app.draw_footer(frame, area);
                    })
                    .unwrap();
                for y in 0..12 {
                    for x in 0..100 {
                        let footer_cell = width > 0
                            && height >= 2
                            && x >= area.x
                            && x < area.right()
                            && y == area.bottom() - 1;
                        if !footer_cell {
                            assert_eq!(
                                terminal.backend().buffer()[(x, y)].bg,
                                Color::Magenta,
                                "{area:?} at{x},{y}"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn dialogs_do_not_repeat_their_instructions_in_the_statusline() {
        let mut app = App::new("one two".into(), None, true);
        for overlay in [
            Overlay::Help,
            Overlay::Quit,
            Overlay::Reload,
            Overlay::SaveAs { quit_after: false },
        ] {
            app.overlay = overlay;
            let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
            terminal
                .draw(|frame| app.draw_footer(frame, frame.area()))
                .unwrap();
            let footer = status_text(&terminal, 23);
            assert!(footer.starts_with(" untitled "), "{footer}");
            for duplicate in ["Esc", "Enter", "Reload", "Discard", "Scroll", "Save"] {
                assert!(!footer.contains(duplicate), "{footer}");
            }
        }
    }

    #[test]
    fn identical_reload_does_not_promise_an_undo_step() {
        let (_dir, _path, mut app) = disk_app("unchanged");
        app.request_reload();
        assert!(!app.document.can_undo());
        assert!(!app.document.is_dirty());
        assert!(app.message.contains("already matches"));
        assert!(!app.message.contains("Ctrl+Z"));
    }

    #[test]
    fn save_as_starts_fresh_external_status_for_the_new_path() {
        let (dir, old, mut app) = disk_app("base");
        // Unsaved edits make a change on disk something to report.
        app.document.insert("mine ");
        std::fs::write(&old, "external old").unwrap();
        assert!(app.check_external_change());
        assert!(app.message.contains("Disk file changed"));
        let new = dir.path().join("new.md");
        key(&mut app, KeyCode::F(4), KeyModifiers::NONE);
        app.handle_event(Event::Paste(new.display().to_string()));
        key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        assert_eq!(std::fs::read_to_string(&new).unwrap(), "mine base");
        // The old file is no longer this document's concern.
        assert!(!app.check_external_change());
        app.document.insert("more ");
        std::fs::write(&new, "external new").unwrap();
        assert!(app.check_external_change());
        assert_eq!(app.message_origin, MessageOrigin::Disk);
        assert!(app.message.contains("Disk file changed"));
        assert_eq!(app.document.text(), "mine more base");
    }

    #[test]
    fn disk_poll_reports_changes_and_recovery_without_mutating_editor() {
        let baseline = "e\u{301} original\r\n";
        let (_dir, path, mut app) = disk_app(baseline);
        // With unsaved edits the poll only reports; a clean buffer follows
        // its file instead (see `app_disk_tests.rs`).
        app.document.insert("mine ");
        app.document
            .set_selection(Selection {
                anchor: app.document.text().len(),
                head: 8,
            })
            .unwrap();
        let before = (
            app.document.text().to_owned(),
            app.document.selection(),
            app.document.revision(),
        );
        assert!(!app.check_external_change());
        std::fs::write(&path, "external edit").unwrap();
        assert!(app.check_external_change());
        assert_eq!(app.message_origin, MessageOrigin::Disk);
        assert!(app.message.contains("Reload"));
        assert!(!app.message.contains("F5"));
        assert!(!app.check_external_change());
        let unchanged = |app: &App| {
            (
                app.document.text().to_owned(),
                app.document.selection(),
                app.document.revision(),
            )
        };
        assert_eq!(unchanged(&app), before);
        std::fs::remove_file(&path).unwrap();
        assert!(app.check_external_change());
        assert!(app.message.contains("missing"));
        std::fs::create_dir(&path).unwrap();
        assert!(app.check_external_change());
        assert!(app.message.contains("Cannot read"));
        std::fs::remove_dir(&path).unwrap();
        std::fs::write(&path, baseline).unwrap();
        assert!(app.check_external_change());
        assert_eq!(unchanged(&app), before);
        assert!(app.message.is_empty());
        assert!(!app.message_is_error);
        app.set_message("Different actionable error");
        assert!(!app.check_external_change());
        assert_eq!(app.message, "Different actionable error");
    }

    #[test]
    fn periodic_poll_does_not_split_contiguous_typing() {
        let (_dir, _path, mut app) = disk_app("");
        key(&mut app, KeyCode::Char('a'), KeyModifiers::NONE);
        app.check_external_change();
        key(&mut app, KeyCode::Char('b'), KeyModifiers::NONE);
        app.check_external_change();
        key(&mut app, KeyCode::Char('z'), KeyModifiers::CONTROL);
        assert_eq!(app.document.text(), "");
    }

    #[test]
    fn clean_reload_resets_transient_state_and_keeps_undo_dirty_against_new_disk() {
        let source = "old original source";
        let (_dir, path, mut app) = disk_app(source);
        search(&mut app, "original", false);
        app.document
            .set_selection(Selection {
                anchor: source.len(),
                head: 2,
            })
            .unwrap();
        let selection = app.document.selection();
        app.preferred_column = Some(15);
        std::fs::write(&path, "e\u{301}界\r\n").unwrap();
        key(&mut app, KeyCode::F(5), KeyModifiers::NONE);
        assert_eq!(app.document.text(), "e\u{301}界\r\n");
        assert_eq!(
            app.document.selection(),
            Selection {
                anchor: app.document.text().len(),
                head: 0
            }
        );
        assert!(!app.document.is_dirty());
        assert!(!app.has_modal());
        assert_eq!(app.overlay, Overlay::None);
        assert!(app.search.query.text().is_empty());
        assert!(app.preferred_column.is_none());
        assert_eq!(app.parsed.snapshot.revision, app.document.revision());
        key(&mut app, KeyCode::Char('z'), KeyModifiers::CONTROL);
        assert_eq!(app.document.text(), source);
        assert_eq!(app.document.selection(), selection);
        assert!(app.document.is_dirty());
        key(&mut app, KeyCode::Char('y'), KeyModifiers::CONTROL);
        assert!(!app.document.is_dirty());
        key(&mut app, KeyCode::Char('z'), KeyModifiers::CONTROL);
        key(&mut app, KeyCode::Char('s'), KeyModifiers::CONTROL);
        assert_eq!(std::fs::read_to_string(path).unwrap(), source);
        assert!(!app.document.is_dirty());
    }

    #[test]
    fn dirty_reload_requires_a_visible_unmodified_nonrepeat_confirmation() {
        let (_dir, path, mut app) = disk_app("base");
        app.document.insert("local ");
        let local = app.document.text().to_owned();
        let selection = app.document.selection();
        std::fs::write(&path, "disk").unwrap();
        app.request_reload();
        assert_eq!(app.overlay, Overlay::Reload);
        assert!(app.has_modal());
        assert!(!app.workspace_commands_allowed());
        key(&mut app, KeyCode::Char('y'), KeyModifiers::NONE);
        assert_eq!(app.document.text(), local);
        let terminal = draw(&mut app, 80, 24);
        let screen: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(screen.contains("Replace local edits with disk text?"));
        assert!(screen.contains(" Y  Reload   N  Keep editing"), "{screen}");
        for modifiers in [KeyModifiers::CONTROL, KeyModifiers::ALT] {
            key(&mut app, KeyCode::Char('y'), modifiers);
            assert_eq!(app.document.text(), local);
        }
        for kind in [KeyEventKind::Repeat, KeyEventKind::Release] {
            app.handle_event(Event::Key(KeyEvent::new_with_kind(
                KeyCode::Char('y'),
                KeyModifiers::NONE,
                kind,
            )));
            assert_eq!(app.document.text(), local);
        }
        key(&mut app, KeyCode::Char('n'), KeyModifiers::NONE);
        assert_eq!(app.document.selection(), selection);
        assert_eq!(app.overlay, Overlay::None);
        app.request_reload();
        draw(&mut app, 80, 24);
        std::fs::write(&path, "newest disk version").unwrap();
        key(&mut app, KeyCode::Char('Y'), KeyModifiers::SHIFT);
        assert_eq!(app.document.text(), "newest disk version");
        assert!(!app.document.is_dirty());
        app.document.undo();
        assert_eq!(app.document.text(), local);
        assert_eq!(app.document.selection(), selection);
        assert!(app.document.is_dirty());
        app.document.redo();
        assert!(!app.document.is_dirty());
    }

    #[test]
    fn tiny_resized_or_cancelled_reload_prompts_cannot_discard_text() {
        let (_dir, path, mut app) = disk_app("base");
        app.document.insert("local ");
        std::fs::write(&path, "disk").unwrap();
        let local = app.document.text().to_owned();
        for (width, height) in [(12, 4), (43, 20), (80, 8)] {
            app.request_reload();
            draw(&mut app, width, height);
            key(&mut app, KeyCode::Char('y'), KeyModifiers::NONE);
            assert_eq!(app.document.text(), local);
            assert_eq!(app.overlay, Overlay::Reload);
            key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
            assert_eq!(app.overlay, Overlay::None);
        }
        app.request_reload();
        draw(&mut app, 80, 24);
        app.handle_event(Event::Resize(12, 4));
        key(&mut app, KeyCode::Char('y'), KeyModifiers::NONE);
        assert_eq!(app.document.text(), local);
        draw(&mut app, 12, 4);
        key(&mut app, KeyCode::Char('y'), KeyModifiers::NONE);
        assert_eq!(app.document.text(), local);
        app.handle_event(Event::Resize(80, 24));
        key(&mut app, KeyCode::Char('y'), KeyModifiers::NONE);
        assert_eq!(app.document.text(), local);
        draw(&mut app, 80, 24);
        key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
        key(&mut app, KeyCode::Char('y'), KeyModifiers::NONE);
        assert!(app.document.text().contains("base"));
        assert!(app.document.is_dirty());
    }

    #[test]
    fn reload_errors_and_history_rejection_preserve_local_state_and_baseline() {
        for invalid in [
            Some(vec![0xff]),
            Some(b"binary\0data".to_vec()),
            Some(vec![b'x'; 8 * 1024 * 1024 + 1]),
            None,
        ] {
            let (_dir, path, mut app) = disk_app("base");
            app.document.insert("local ");
            let before = (
                app.document.text().to_owned(),
                app.document.selection(),
                app.document.revision(),
            );
            if let Some(bytes) = invalid {
                std::fs::write(&path, bytes).unwrap();
            } else {
                std::fs::remove_file(&path).unwrap();
            }
            app.request_reload();
            draw(&mut app, 80, 24);
            key(&mut app, KeyCode::Char('y'), KeyModifiers::NONE);
            assert_eq!(
                (
                    app.document.text(),
                    app.document.selection(),
                    app.document.revision()
                ),
                (before.0.as_str(), before.1, before.2)
            );
            assert!(app.message.contains("Reload failed"));
            assert!(!app.has_modal());
            assert!(app.document.is_dirty());
            std::fs::write(&path, "base").unwrap();
            key(&mut app, KeyCode::Char('s'), KeyModifiers::CONTROL);
            assert_eq!(std::fs::read_to_string(&path).unwrap(), before.0);
        }
        for dirty in [false, true] {
            let (_dir, path, mut app) = disk_app("base");
            if dirty {
                app.document.insert("local ");
            }
            app.document.set_history_limits(pica::HistoryLimits {
                max_entries: 0,
                max_bytes: 0,
            });
            let before = app.document.text().to_owned();
            std::fs::write(&path, "disk").unwrap();
            app.request_reload();
            if dirty {
                draw(&mut app, 80, 24);
                key(&mut app, KeyCode::Char('y'), KeyModifiers::NONE);
            }
            assert_eq!(app.document.text(), before);
            assert!(app.message.contains("history limits"));
            assert_eq!(app.document.is_dirty(), dirty);
            key(&mut app, KeyCode::Char('s'), KeyModifiers::CONTROL);
            assert!(app.message_is_error);
            assert_eq!(std::fs::read_to_string(path).unwrap(), "disk");
        }
    }

    #[test]
    fn recovered_empty_and_unicode_content_are_detached_unsaved_and_saveable() {
        for source in ["", "e\u{301}界👩🏽‍💻\r\n"] {
            let mut app = App::recovered(
                source.into(),
                Selection {
                    anchor: usize::MAX,
                    head: 1,
                },
                true,
                true,
            );
            assert_eq!(app.document.text(), source);
            assert!(app.document.is_dirty());
            assert!(app.path().is_none());
            assert!(!app.document.can_undo());
            assert_eq!(
                app.document.selection(),
                Selection {
                    anchor: source.len(),
                    head: 0
                }
            );
            assert!(!app.check_external_change());
            app.request_reload();
            assert_eq!(app.document.text(), source);
            assert!(!app.has_modal());
            key(&mut app, KeyCode::Char('s'), KeyModifiers::CONTROL);
            assert!(app.saving_as());
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("recovered.md");
            app.handle_event(Event::Paste(path.display().to_string()));
            key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
            assert_eq!(std::fs::read_to_string(path).unwrap(), source);
            assert!(!app.document.is_dirty());
        }
        let app = App::recovered("text".into(), Selection::caret(0), true, false);
        assert!(!app.live);
    }

    #[test]
    fn typing_groups_end_at_view_changes_help_and_deactivation() {
        let mut app = App::open(None).unwrap();
        for c in "first".chars() {
            key(&mut app, KeyCode::Char(c), KeyModifiers::NONE);
        }
        key(&mut app, KeyCode::F(6), KeyModifiers::NONE);
        for c in "second".chars() {
            key(&mut app, KeyCode::Char(c), KeyModifiers::NONE);
        }
        key(&mut app, KeyCode::Char('z'), KeyModifiers::CONTROL);
        assert_eq!(app.document.text(), "first");
        key(
            &mut app,
            KeyCode::Char('Z'),
            KeyModifiers::CONTROL | KeyModifiers::SHIFT,
        );
        assert_eq!(app.document.text(), "firstsecond");
        app.deactivate();
        key(&mut app, KeyCode::Char('x'), KeyModifiers::NONE);
        key(&mut app, KeyCode::F(1), KeyModifiers::NONE);
        key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
        key(&mut app, KeyCode::Char('y'), KeyModifiers::NONE);
        key(&mut app, KeyCode::Char('z'), KeyModifiers::CONTROL);
        assert_eq!(app.document.text(), "firstsecondx");
        key(&mut app, KeyCode::Char('z'), KeyModifiers::CONTROL);
        assert_eq!(app.document.text(), "firstsecond");
    }

    fn press_at(app: &mut App, kind: MouseEventKind, source: usize) {
        let (row, col) = app.projection.cursor(source);
        app.handle_event(Event::Mouse(MouseEvent {
            kind,
            column: app.viewport.x + col as u16,
            row: app.viewport.y + (row - app.scroll) as u16,
            modifiers: KeyModifiers::NONE,
        }));
    }

    #[test]
    fn a_click_that_reveals_longer_source_keeps_a_short_document_whole() {
        // Hidden link addresses wrap to several rows once the paragraph
        // shows its source, all of them above the clicked word.
        let document = |links: usize| {
            let links: Vec<String> = (0..links)
                .map(|n| {
                    format!("[link{n}](https://example.com/a/very/long/path/number/{n}/that/wraps)")
                })
                .collect();
            format!(
                "# Title\n\nIntro paragraph.\n\nSee {} and the END word.\n\nAfter one.\n\nLast line.\n",
                links.join(" ")
            )
        };
        let text = document(4);
        let end = text.find("END").unwrap();
        let mut app = App::new(text.clone(), None, true);
        draw(&mut app, 60, 20);
        let height = usize::from(app.viewport.height);
        let rendered = app.projection.row_count();
        click(&mut app, end, true);
        draw(&mut app, 60, 20);
        // The source is taller than the rendering but still fits the view.
        assert!(app.projection.row_count() > rendered + 3);
        assert!(app.projection.row_count() <= height);
        assert_eq!(app.scroll, 0);
        assert_eq!(app.document.selection().head, end);
        // Where the source does not fit, the last page stays full and the
        // caret stays in view.
        let text = document(8);
        let end = text.find("END").unwrap();
        let mut app = App::new(text.clone(), None, true);
        draw(&mut app, 60, 12);
        click(&mut app, end, true);
        draw(&mut app, 60, 12);
        let height = usize::from(app.viewport.height);
        let (row, _) = app.caret_cell().unwrap();
        assert!(app.projection.row_count() > height);
        assert!(app.scroll + height <= app.projection.row_count());
        assert!(row >= app.scroll && row < app.scroll + height);
        assert_eq!(app.document.text(), text);
    }

    #[test]
    fn double_click_selects_a_word_and_triple_click_its_line() {
        let text = "alpha beta.gamma delta\nsecond line here\nthird\n";
        let mut app = App::new(text.into(), None, false);
        draw(&mut app, 60, 12);
        let beta = text.find("beta").unwrap() + 2;
        click(&mut app, beta, true);
        assert!(app.document.selection().is_empty());
        click(&mut app, beta, true);
        assert_eq!(app.document.selected_text(), "beta");
        draw(&mut app, 60, 12);
        click(&mut app, beta, true);
        assert_eq!(app.document.selected_text(), "alpha beta.gamma delta\n");
        // A fourth press starts over with a caret.
        click(&mut app, beta, true);
        assert!(app.document.selection().is_empty());
        assert_eq!(app.document.selection().head, beta);
        assert_eq!(app.document.text(), text);
        // Clicks apart in time, on different cells, or separated by a key
        // stay single.
        click(&mut app, beta, true);
        app.last_click.as_mut().unwrap().at -= MULTI_CLICK * 2;
        click(&mut app, beta, true);
        assert!(app.document.selection().is_empty());
        click(&mut app, beta + 1, true);
        assert!(app.document.selection().is_empty());
        key(&mut app, KeyCode::Left, KeyModifiers::NONE);
        click(&mut app, beta + 1, true);
        assert!(app.document.selection().is_empty());
        // Shift+click extends instead of counting as a second click.
        click(&mut app, beta, true);
        let event = |app: &App, kind| {
            let (row, col) = app.projection.cursor(beta);
            Event::Mouse(MouseEvent {
                kind,
                column: app.viewport.x + col as u16 + 9,
                row: app.viewport.y + (row - app.scroll) as u16,
                modifiers: KeyModifiers::SHIFT,
            })
        };
        let down = event(&app, MouseEventKind::Down(MouseButton::Left));
        app.handle_event(down);
        let up = event(&app, MouseEventKind::Up(MouseButton::Left));
        app.handle_event(up);
        assert_eq!(app.document.selected_text(), "ta.gamma ");
    }

    #[test]
    fn dragging_after_a_double_or_triple_click_extends_by_words_or_lines() {
        let text = "alpha beta gamma delta\nsecond line here\nthird\n";
        let mut app = App::new(text.into(), None, false);
        draw(&mut app, 60, 12);
        let at = |needle: &str| text.find(needle).unwrap() + 1;
        let left = MouseButton::Left;
        // Double click "gamma", drag right into "delta", then back to "alpha".
        click(&mut app, at("gamma"), true);
        click(&mut app, at("gamma"), false);
        press_at(&mut app, MouseEventKind::Drag(left), at("delta"));
        assert_eq!(app.document.selected_text(), "gamma delta");
        assert!(app.document.selection().anchor < app.document.selection().head);
        press_at(&mut app, MouseEventKind::Drag(left), at("alpha"));
        assert_eq!(app.document.selected_text(), "alpha beta gamma");
        assert!(app.document.selection().anchor > app.document.selection().head);
        press_at(&mut app, MouseEventKind::Drag(left), at("gamma"));
        assert_eq!(app.document.selected_text(), "gamma");
        press_at(&mut app, MouseEventKind::Up(left), at("beta"));
        assert_eq!(app.document.selected_text(), "beta gamma");
        // Triple click the second line and drag onto the third.
        draw(&mut app, 60, 12);
        key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
        for release in [true, true, false] {
            click(&mut app, at("second"), release);
        }
        assert_eq!(app.document.selected_text(), "second line here\n");
        press_at(&mut app, MouseEventKind::Drag(left), at("third"));
        assert_eq!(app.document.selected_text(), "second line here\nthird\n");
        press_at(&mut app, MouseEventKind::Up(left), at("alpha"));
        assert_eq!(
            app.document.selected_text(),
            "alpha beta gamma delta\nsecond line here\n"
        );
        assert_eq!(app.document.text(), text);
    }

    #[test]
    fn double_click_in_rendered_markdown_selects_the_word_first_clicked() {
        // The first press reveals the paragraph's source, which moves the
        // text under the pointer; the second press must not hit-test again.
        let text = "# Title\n\nSome **bold** and `code` then plain words.\n";
        let mut app = App::new(text.into(), None, true);
        draw(&mut app, 60, 12);
        let plain = text.find("plain").unwrap() + 2;
        let (row, col) = app.projection.cursor(plain);
        let (column, screen) = (app.viewport.x + col as u16, app.viewport.y + row as u16);
        let left = MouseButton::Left;
        for kind in [
            MouseEventKind::Down(left),
            MouseEventKind::Up(left),
            MouseEventKind::Down(left),
            MouseEventKind::Up(left),
        ] {
            app.handle_event(Event::Mouse(MouseEvent {
                kind,
                column,
                row: screen,
                modifiers: KeyModifiers::NONE,
            }));
            draw(&mut app, 60, 12);
        }
        assert_eq!(app.document.selected_text(), "plain");
        // Where the pointer now is, the revealed source shows other text.
        assert_ne!(app.projection.hit(row, col).offset, plain);
        // A third press selects the line; its end on the next line must not
        // be taken for the pointer's row and scroll the view.
        for kind in [MouseEventKind::Down(left), MouseEventKind::Up(left)] {
            app.handle_event(Event::Mouse(MouseEvent {
                kind,
                column,
                row: screen,
                modifiers: KeyModifiers::NONE,
            }));
            draw(&mut app, 60, 12);
        }
        assert_eq!(
            app.document.selected_text(),
            "Some **bold** and `code` then plain words.\n"
        );
        assert_eq!(app.scroll, 0);
    }

    #[test]
    fn page_keys_move_the_view_a_screen_and_keep_the_carets_screen_row() {
        let text: String = (1..=200).map(|n| format!("line {n}\n")).collect();
        let mut app = App::new(text.clone(), None, false);
        draw(&mut app, 60, 20);
        let height = usize::from(app.viewport.height);
        let top = |app: &App| app.projection.row(app.scroll).line.unwrap();
        let caret = |app: &mut App| {
            let (row, _) = app.caret_cell().unwrap();
            (app.projection.row(row).line.unwrap(), row - app.scroll)
        };
        let press = |app: &mut App, code, modifiers| {
            key(app, code, modifiers);
            draw(app, 60, 20);
        };
        // From the first line, one press already shows the next page.
        press(&mut app, KeyCode::PageDown, KeyModifiers::NONE);
        assert_eq!(top(&app), height + 1);
        assert_eq!(caret(&mut app), (height + 1, 0));
        // The caret keeps whatever screen row it is on, both ways.
        for _ in 0..3 {
            press(&mut app, KeyCode::Down, KeyModifiers::NONE);
        }
        press(&mut app, KeyCode::PageDown, KeyModifiers::NONE);
        assert_eq!(top(&app), 2 * height + 1);
        assert_eq!(caret(&mut app), (2 * height + 4, 3));
        press(&mut app, KeyCode::PageUp, KeyModifiers::NONE);
        press(&mut app, KeyCode::PageUp, KeyModifiers::NONE);
        assert_eq!(top(&app), 1);
        assert_eq!(caret(&mut app), (4, 3));
        // At the top the view stays and the caret goes on to the first row.
        press(&mut app, KeyCode::PageUp, KeyModifiers::NONE);
        assert_eq!((top(&app), caret(&mut app)), (1, (1, 0)));
        // At the end the last page stays full and the caret reaches the end.
        for _ in 0..(200 / height + 2) {
            press(&mut app, KeyCode::PageDown, KeyModifiers::NONE);
        }
        assert_eq!(app.document.selection().head, text.len());
        assert_eq!(top(&app), 201 - (height - 1));
        assert_eq!(caret(&mut app).1, height - 1);
        // Shift extends the selection by the same page.
        press(&mut app, KeyCode::Home, KeyModifiers::CONTROL);
        press(&mut app, KeyCode::PageDown, KeyModifiers::SHIFT);
        assert_eq!(app.document.selected_text().lines().count(), height);
        assert_eq!(top(&app), height + 1);
        assert_eq!(app.document.text(), text);
    }

    #[test]
    fn paging_from_a_caret_scrolled_out_of_view_brings_it_back() {
        let text: String = (1..=300).map(|n| format!("line {n}\n")).collect();
        let mut app = App::new(text, None, false);
        draw(&mut app, 60, 20);
        let height = usize::from(app.viewport.height);
        for _ in 0..10 {
            app.handle_event(Event::Mouse(MouseEvent {
                kind: MouseEventKind::ScrollDown,
                column: 5,
                row: 5,
                modifiers: KeyModifiers::NONE,
            }));
            draw(&mut app, 60, 20);
        }
        assert_eq!(app.document.selection().head, 0);
        key(&mut app, KeyCode::PageDown, KeyModifiers::NONE);
        draw(&mut app, 60, 20);
        let (row, _) = app.caret_cell().unwrap();
        assert_eq!(app.projection.row(row).line, Some(height + 1));
        assert!(row >= app.scroll && row < app.scroll + height);
    }

    #[test]
    fn tab_indents_new_text_with_spaces_and_selected_lines_by_a_level() {
        let mut app = App::new("one\r\ntwo".into(), None, true);
        key(&mut app, KeyCode::Tab, KeyModifiers::NONE);
        assert_eq!(app.document.text(), "    one\r\ntwo");
        key(&mut app, KeyCode::BackTab, KeyModifiers::SHIFT);
        assert_eq!(app.document.text(), "one\r\ntwo");
        app.document.select_all();
        key(&mut app, KeyCode::Tab, KeyModifiers::NONE);
        assert_eq!(app.document.text(), "    one\r\n    two");
        key(&mut app, KeyCode::Char('z'), KeyModifiers::CONTROL);
        assert_eq!(app.document.text(), "one\r\ntwo");
        assert_eq!(app.document.selected_text(), "one\r\ntwo");
    }

    fn opened(name: &str, text: &str) -> (tempfile::TempDir, App) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(name);
        std::fs::write(&path, text).unwrap();
        let app = App::open(Some(path)).unwrap();
        (dir, app)
    }

    #[test]
    fn tab_shift_tab_and_backspace_follow_the_files_own_indentation() {
        // Four spaces: Tab reaches the next stop and Backspace returns.
        let python = "def f():\n    x = 1\n";
        let (_dir, mut app) = opened("tool.py", python);
        assert_eq!(app.indent(), Indent::Spaces(4));
        key(&mut app, KeyCode::End, KeyModifiers::CONTROL);
        key(&mut app, KeyCode::Tab, KeyModifiers::NONE);
        key(&mut app, KeyCode::Tab, KeyModifiers::NONE);
        assert_eq!(app.document.text(), format!("{python}        "));
        key(&mut app, KeyCode::Char('y'), KeyModifiers::NONE);
        key(&mut app, KeyCode::Tab, KeyModifiers::NONE);
        assert_eq!(app.document.text(), format!("{python}        y   "));
        key(&mut app, KeyCode::Backspace, KeyModifiers::NONE);
        assert_eq!(app.document.text(), format!("{python}        y  "));
        for _ in 0..3 {
            key(&mut app, KeyCode::Backspace, KeyModifiers::NONE);
        }
        assert_eq!(app.document.text(), format!("{python}        "));
        key(&mut app, KeyCode::Backspace, KeyModifiers::NONE);
        assert_eq!(app.document.text(), format!("{python}    "));
        key(&mut app, KeyCode::BackTab, KeyModifiers::SHIFT);
        assert_eq!(app.document.text(), python);
        assert!(!app.document.text().contains('\t'));

        // Two spaces, in a file type whose default is four.
        let (_dir, mut app) = opened("deep.py", "if a:\n  if b:\n    c()\n");
        assert_eq!(app.indent(), Indent::Spaces(2));
        key(&mut app, KeyCode::Tab, KeyModifiers::NONE);
        assert_eq!(app.document.text(), "  if a:\n  if b:\n    c()\n");
        key(&mut app, KeyCode::Char('z'), KeyModifiers::CONTROL);
        app.document.select_all();
        key(&mut app, KeyCode::Char(']'), KeyModifiers::CONTROL);
        assert_eq!(app.document.text(), "  if a:\n    if b:\n      c()\n");
        key(&mut app, KeyCode::Char('['), KeyModifiers::CONTROL);
        key(&mut app, KeyCode::Char('['), KeyModifiers::CONTROL);
        assert_eq!(app.document.text(), "if a:\nif b:\n  c()\n");

        // Tabs: Tab is a tab, alone or over selected lines.
        let make = "all:\n\tcc main.c\n";
        let (_dir, mut app) = opened("rules.mk", make);
        assert_eq!(app.indent(), Indent::Tabs);
        key(&mut app, KeyCode::End, KeyModifiers::CONTROL);
        key(&mut app, KeyCode::Tab, KeyModifiers::NONE);
        assert_eq!(app.document.text(), format!("{make}\t"));
        key(&mut app, KeyCode::Backspace, KeyModifiers::NONE);
        app.document.select_all();
        key(&mut app, KeyCode::Tab, KeyModifiers::NONE);
        assert_eq!(app.document.text(), "\tall:\n\t\tcc main.c\n");
    }

    #[test]
    fn tab_nests_markdown_list_items_and_indents_everything_else() {
        let mut app = App::new("- one\n- two\n\ntext".into(), None, true);
        app.document.set_caret(9).unwrap();
        key(&mut app, KeyCode::Tab, KeyModifiers::NONE);
        assert_eq!(app.document.text(), "- one\n  - two\n\ntext");
        key(&mut app, KeyCode::BackTab, KeyModifiers::SHIFT);
        assert_eq!(app.document.text(), "- one\n- two\n\ntext");
        key(&mut app, KeyCode::Tab, KeyModifiers::NONE);
        key(&mut app, KeyCode::Tab, KeyModifiers::SHIFT);
        assert_eq!(app.document.text(), "- one\n- two\n\ntext");
        // The first item has nothing to nest under and takes no spaces.
        app.document.set_caret(3).unwrap();
        key(&mut app, KeyCode::Tab, KeyModifiers::NONE);
        assert_eq!(app.document.text(), "- one\n- two\n\ntext");
        // Prose indents to the next stop; a selection indents its lines.
        key(&mut app, KeyCode::End, KeyModifiers::CONTROL);
        key(&mut app, KeyCode::Tab, KeyModifiers::NONE);
        assert_eq!(app.document.text(), "- one\n- two\n\ntext    ");
        key(&mut app, KeyCode::Char('z'), KeyModifiers::CONTROL);
        app.document.select_all();
        key(&mut app, KeyCode::Tab, KeyModifiers::NONE);
        assert_eq!(app.document.text(), "    - one\n    - two\n\n    text");
        // Selected items nest one by one and stay a numbered list; a
        // selection that is not all list items indents as before.
        let mut app = App::new("1. one\n2. two\n3. three\n\ntext".into(), None, true);
        app.document
            .set_selection(Selection {
                anchor: 8,
                head: 20,
            })
            .unwrap();
        key(&mut app, KeyCode::Tab, KeyModifiers::NONE);
        assert_eq!(
            app.document.text(),
            "1. one\n   1. two\n   2. three\n\ntext"
        );
        assert_eq!(app.document.selected_text(), "   1. two\n   2. three");
        key(&mut app, KeyCode::BackTab, KeyModifiers::SHIFT);
        assert_eq!(app.document.text(), "1. one\n2. two\n3. three\n\ntext");
        key(&mut app, KeyCode::Char('z'), KeyModifiers::CONTROL);
        key(&mut app, KeyCode::Char('z'), KeyModifiers::CONTROL);
        assert!(!app.document.can_undo());
        // A list in a plain-text file is only text.
        let mut app = App::new("- one\n- two".into(), None, false);
        key(&mut app, KeyCode::End, KeyModifiers::CONTROL);
        key(&mut app, KeyCode::Tab, KeyModifiers::NONE);
        assert_eq!(app.document.text(), "- one\n- two   ");
    }

    #[test]
    fn a_chosen_tab_width_redraws_tabs_at_once() {
        let text = "\tone\n\t\ttwo\na\tb\n";
        let mut app = App::new(text.into(), None, false);
        app.ruler = false;
        let column = |app: &mut App, needle: &str| {
            draw(app, 60, 10);
            app.projection.cursor(text.find(needle).unwrap()).1
        };
        assert_eq!(column(&mut app, "one"), 4);
        assert_eq!(column(&mut app, "two"), 8);
        assert_eq!(column(&mut app, "b"), 4);
        pica::editing::set_tab_width(8);
        assert_eq!(column(&mut app, "one"), 8);
        assert_eq!(column(&mut app, "two"), 16);
        assert_eq!(column(&mut app, "b"), 8);
        assert_eq!(source_indent("\tx"), Some(8));
        pica::editing::set_tab_width(2);
        assert_eq!(column(&mut app, "one"), 2);
        assert_eq!(column(&mut app, "two"), 4);
        assert_eq!(column(&mut app, "b"), 2);
        assert_eq!(source_indent("  \tx"), Some(4));
        assert_eq!(app.document.text(), text);
        pica::editing::set_tab_width(4);
    }

    #[test]
    fn indent_guides_follow_a_chosen_tab_width_at_once() {
        let text = "func main() {\n\tif x {\n\t\trun()\n\t}\n}\n";
        let mut app = App::new(text.into(), None, false);
        app.guides = true;
        // Rows two and three of the text, from its first column.
        let rows = |app: &mut App| -> [String; 2] {
            let terminal = draw(app, 60, 10);
            let buffer = terminal.backend().buffer();
            [1, 2].map(|line| {
                (app.viewport.x..app.viewport.right())
                    .map(|x| buffer[(x, app.viewport.y + line)].symbol())
                    .collect::<String>()
                    .trim_end()
                    .to_owned()
            })
        };
        let narrow = ["│   if x {", "│   │   run()"];
        assert_eq!(rows(&mut app), narrow);
        // One guide a level at the new width, with no edit in between.
        pica::editing::set_tab_width(8);
        assert_eq!(rows(&mut app), ["│       if x {", "│       │       run()"]);
        pica::editing::set_tab_width(2);
        assert_eq!(rows(&mut app), ["│ if x {", "│ │ run()"]);
        pica::editing::set_tab_width(4);
        assert_eq!(rows(&mut app), narrow);
        assert_eq!(app.document.text(), text);
        assert!(!app.document.can_undo());
    }

    #[test]
    fn unindented_files_take_their_types_indentation() {
        for (name, expected) in [
            ("Makefile", Indent::Tabs),
            ("main.go", Indent::Tabs),
            ("table.tsv", Indent::Tabs),
            ("compose.yaml", Indent::Spaces(2)),
            ("package.json", Indent::Spaces(2)),
            ("app.ts", Indent::Spaces(2)),
            ("tool.py", Indent::Spaces(4)),
            ("main.rs", Indent::Spaces(4)),
            ("notes.txt", Indent::Spaces(4)),
            ("README.md", Indent::Spaces(4)),
        ] {
            let (_dir, mut app) = opened(name, "top\n");
            assert_eq!(app.indent(), expected, "{name}");
            key(&mut app, KeyCode::Tab, KeyModifiers::NONE);
            assert_eq!(
                app.document.text(),
                format!("{}top\n", expected.unit()),
                "{name}"
            );
        }
    }

    #[test]
    fn a_chosen_indentation_overrides_every_files_own() {
        let (_dir, mut app) = opened("tool.py", "def f():\n    x = 1\n");
        set_indent_preference(Some(Indent::Tabs));
        assert_eq!(app.indent(), Indent::Tabs);
        assert_eq!(app.file_indent(), Indent::Spaces(4));
        key(&mut app, KeyCode::Tab, KeyModifiers::NONE);
        assert!(app.document.text().starts_with("\tdef"));
        set_indent_preference(Some(Indent::Spaces(2)));
        key(&mut app, KeyCode::Tab, KeyModifiers::NONE);
        assert!(app.document.text().starts_with("\t  def"));
        set_indent_preference(None);
        assert_eq!(app.indent(), Indent::Spaces(4));
    }

    #[test]
    fn code_files_name_their_language_and_count_lines() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tool.py");
        std::fs::write(&path, "def run():\n    return 1\n").unwrap();
        let mut app = App::open(Some(path)).unwrap();
        let footer = status_text(&draw(&mut app, 80, 24), 23);
        assert!(footer.starts_with(" tool.py "), "{footer}");
        assert!(footer.contains("python · 3 lines"), "{footer}");
        app.document
            .set_selection(Selection { anchor: 0, head: 5 })
            .unwrap();
        assert!(status_text(&draw(&mut app, 80, 24), 23).contains("1 of 3 lines"));
        let plain = dir.path().join("notes.txt");
        std::fs::write(&plain, "just words here\n").unwrap();
        let mut app = App::open(Some(plain)).unwrap();
        let footer = status_text(&draw(&mut app, 80, 24), 23);
        assert!(footer.contains("text · 3 words"), "{footer}");
    }

    #[test]
    fn scroll_track_marks_matches_only_while_find_is_open() {
        let source = (0..60)
            .map(|line| if line % 20 == 5 { "needle\n" } else { "hay\n" })
            .collect::<String>();
        let mut app = App::new(source, None, true);
        let track = |app: &App, terminal: &Terminal<TestBackend>| -> Vec<Color> {
            (app.viewport.y..app.viewport.bottom())
                .map(|y| terminal.backend().buffer()[(79, y)].fg)
                .filter(|fg| *fg != palette().foreground)
                .collect()
        };
        let idle = draw(&mut app, 80, 24);
        assert!(!track(&app, &idle).contains(&palette().search));
        search(&mut app, "needle", false);
        let open = draw(&mut app, 80, 24);
        let marks = track(&app, &open);
        assert_eq!(
            marks
                .iter()
                .filter(|fg| **fg == palette().search_active)
                .count(),
            1
        );
        assert_eq!(
            marks.iter().filter(|fg| **fg == palette().search).count(),
            2
        );
        assert!(!app.document.is_dirty());
    }

    #[test]
    fn code_views_number_lines_and_draw_guides_only_in_indentation() {
        let source = "fn main() {\n    if ok {\n\n        run();\n    }\n}\n";
        let mut app = App::new(source.into(), None, false);
        app.document.set_caret(source.find("run").unwrap()).unwrap();
        // Guides are off until chosen.
        let quiet = draw(&mut app, 60, 12);
        let row1: String = (app.viewport.x..app.viewport.right())
            .map(|x| quiet.backend().buffer()[(x, app.viewport.y + 1)].symbol())
            .collect();
        assert!(row1.starts_with("    if ok {"), "{row1}");
        app.guides = true;
        let terminal = draw(&mut app, 60, 12);
        let buffer = terminal.backend().buffer();
        let x = app.viewport.x;
        let row = |line: u16| app.viewport.y + line;
        let text = |y: u16| -> String {
            (x..app.viewport.right())
                .map(|x| buffer[(x, y)].symbol())
                .collect()
        };
        assert!(text(row(1)).starts_with("│   if ok {"));
        // A blank line inside a block keeps the guides of the code after it.
        assert!(text(row(2)).starts_with("│   │"));
        assert!(text(row(3)).starts_with("│   │   run();"));
        assert!(text(row(5)).starts_with('}'));
        assert_eq!(buffer[(x - 2, row(3))].symbol(), "4");
        assert!(buffer[(x - 2, row(3))].modifier.contains(Modifier::BOLD));
        assert_eq!(buffer[(x + 10, row(3))].bg, palette().cursorline);
        assert_eq!(app.document.text(), source);
    }

    #[test]
    fn ruled_code_blocks_start_both_edges_at_the_code_column() {
        theme::set_theme(Theme::Terminal);
        let source = "intro\n\n```rust\nfn main() {}\n```\n\n```\nplain\n```\n";
        let mut app = App::new(source.into(), None, true);
        for (width, height) in [(100, 16), (60, 16), (30, 16)] {
            let terminal = draw(&mut app, width, height);
            let buffer = terminal.backend().buffer();
            let row = |y: u16| -> String { (0..width).map(|x| buffer[(x, y)].symbol()).collect() };
            // The column where a row's ink begins.
            let ink = |y: u16| (0..width).find(|x| buffer[(*x, y)].symbol() != " ");
            let text = app.viewport.x;
            let top = app.viewport.y + 2;
            assert!(row(top).contains("rust ─"), "{}", row(top));
            assert!(row(top + 1).contains("fn main() {}"));
            // Label, code, and closing rule share a left edge; so does an
            // unlabelled block's pair of rules.
            for y in [top, top + 1, top + 2, top + 4, top + 5, top + 6] {
                assert_eq!(ink(y), Some(text), "width {width}: {:?}", row(y));
            }
            // Both edges also end together, at the text column's right edge.
            let end = |y: u16| (0..width).rev().find(|x| buffer[(*x, y)].symbol() == "─");
            assert_eq!(end(top), Some(app.viewport.right() - 1));
            for y in [top + 2, top + 4, top + 6] {
                assert_eq!(end(y), end(top), "width {width}: {:?}", row(y));
            }
        }
        theme::set_theme(Theme::Dark);
    }

    #[test]
    fn help_scroll_reaches_every_shortcut_without_editing_the_document() {
        let mut app = App::new("Keep this source".into(), None, true);
        key(&mut app, KeyCode::F(1), KeyModifiers::NONE);
        key(&mut app, KeyCode::End, KeyModifiers::NONE);
        let screen = crate::simulation::snapshot(&mut app, 42, 12).unwrap();
        assert!(screen.contains("This help"), "{screen}");
        key(&mut app, KeyCode::Home, KeyModifiers::NONE);
        assert_eq!(app.help_scroll, 0);
        key(&mut app, KeyCode::PageDown, KeyModifiers::NONE);
        assert_eq!(app.help_scroll, 8);
        key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
        assert_eq!(app.document.text(), "Keep this source");
        assert!(!app.document.can_undo());
    }

    #[test]
    fn help_shows_every_key_and_action_whole_from_80_columns_up() {
        let mut app = App::new("Keep this source".into(), None, true);
        key(&mut app, KeyCode::Char('g'), KeyModifiers::CONTROL);
        let entries: usize = HELP.iter().map(|(_, keys)| keys.len()).sum();
        let mut two_columns = None;
        for width in (80..=112).chain([120, 137, 160, 200]) {
            // Tall enough to show the whole sheet without scrolling.
            let terminal = draw(&mut app, width, 90);
            let buffer = terminal.backend().buffer();
            let rows: Vec<String> = (0..90)
                .map(|y| (0..width).map(|x| buffer[(x, y)].symbol()).collect())
                .collect();
            let shown = |text: &str| rows.iter().filter(|row| row.contains(text)).count();
            for (title, keys) in HELP {
                assert_eq!(shown(&format!(" {title} ")), 1, "{title} at {width}");
                for (key, action) in *keys {
                    // The whole pair, with nothing after the action but
                    // blank cells, a column gap, or the border.
                    let pair = format!(" {key}  {action}  ");
                    let last = format!(" {key}  {action} │");
                    assert_eq!(
                        shown(&pair) + shown(&last),
                        1,
                        "{key:?} {action:?} at {width} columns:\n{}",
                        rows.join("\n")
                    );
                }
            }
            // Two columns appear once both fit, and stay from then on. One
            // column needs a row for every entry; two need fewer.
            let sheet = rows.iter().filter(|row| row.contains('│')).count();
            let wide = sheet < entries;
            assert!(wide || two_columns.is_none(), "one column again at {width}");
            if wide && two_columns.is_none() {
                two_columns = Some(width);
            }
            // The panel stays inside the window with a margin.
            let border = rows.iter().find(|row| row.contains('╭')).unwrap();
            assert!(
                border.starts_with("  ") && border.ends_with("  "),
                "{border:?}"
            );
        }
        // Sections sit side by side once the window has room for both.
        assert!(
            two_columns.is_some_and(|width| width <= 110),
            "{two_columns:?}"
        );
        // Narrower windows clip with an ellipsis instead of failing.
        for width in 1..80 {
            draw(&mut app, width, 30);
        }
        let narrow = crate::simulation::snapshot(&mut app, 34, 60).unwrap();
        assert!(narrow.contains("Ctrl+S  Save"), "{narrow}");
        assert!(narrow.contains('…'), "{narrow}");
        assert_eq!(app.document.text(), "Keep this source");
    }

    fn draw(app: &mut App, width: u16, height: u16) -> Terminal<TestBackend> {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|frame| app.draw(frame)).unwrap();
        terminal
    }
    fn key(app: &mut App, code: KeyCode, modifiers: KeyModifiers) {
        app.handle_event(Event::Key(KeyEvent::new(code, modifiers)));
    }
    fn click(app: &mut App, source: usize, release: bool) {
        let (row, col) = app.projection.cursor(source);
        click_at(app, row, col, release);
    }

    fn click_at(app: &mut App, row: usize, col: usize, release: bool) {
        let event = MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: app.viewport.x + col as u16,
            row: app.viewport.y + (row - app.scroll) as u16,
            modifiers: KeyModifiers::NONE,
        };
        app.handle_event(Event::Mouse(event));
        if release {
            app.handle_event(Event::Mouse(MouseEvent {
                kind: MouseEventKind::Up(MouseButton::Left),
                ..event
            }));
        }
    }

    #[test]
    fn production_event_path_toggles_task_but_label_places_caret() {
        let source = "intro\n\n- [ ] task text\n";
        let mut app = App::new(source.into(), None, true);
        draw(&mut app, 80, 24);
        click(&mut app, source.find('[').unwrap(), true);
        assert_eq!(app.document.text(), "intro\n\n- [x] task text\n");
        assert_eq!(app.document.selection().head, 0);
        key(&mut app, KeyCode::Char('z'), KeyModifiers::CONTROL);
        assert_eq!(app.document.text(), source);
        draw(&mut app, 80, 24);
        click(&mut app, source.find("text").unwrap(), true);
        draw(&mut app, 80, 24);
        assert_eq!(app.document.selection().head, source.find("text").unwrap());
        assert_eq!(app.document.text(), source);
        assert!(app.projection.row(2).glyphs.iter().any(|g| g.text == "["));
    }

    fn checkbox_position(app: &App) -> (usize, usize) {
        app.projection
            .rows(0..app.projection.row_count())
            .iter()
            .enumerate()
            .find_map(|(row, visual)| {
                visual
                    .glyphs
                    .iter()
                    .find(|glyph| glyph.task.is_some())
                    .map(|glyph| (row, glyph.column))
            })
            .unwrap()
    }

    #[test]
    fn checkbox_center_and_neighbor_clicks_preserve_selection_and_undo() {
        for marker in ["[ ]", "[x]"] {
            for delta in [-1, 0, 1] {
                let source = format!("intro\n\n- {marker} task text\n");
                let mut app = App::new(source.clone(), None, true);
                let selection = Selection { anchor: 3, head: 1 };
                app.document.set_selection(selection).unwrap();
                draw(&mut app, 80, 24);
                let (row, column) = checkbox_position(&app);
                click_at(&mut app, row, column.saturating_add_signed(delta), true);
                let mut expected = source.clone();
                let state = source.find('[').unwrap() + 1;
                expected.replace_range(state..state + 1, if marker == "[ ]" { "x" } else { " " });
                assert_eq!(app.document.text(), expected, "{marker} delta {delta}");
                assert_eq!(app.document.selection(), selection);
                key(&mut app, KeyCode::Char('z'), KeyModifiers::CONTROL);
                assert_eq!(app.document.text(), source);
                assert_eq!(app.document.selection(), selection);
                assert!(!app.document.can_undo());
            }
        }
    }

    #[test]
    fn checkbox_padding_does_not_capture_label_or_more_distant_cells() {
        let source = "intro\n\n- [ ] task text\n";
        for delta in [-2, 2, 3] {
            let mut app = App::new(source.into(), None, true);
            draw(&mut app, 80, 24);
            let (row, column) = checkbox_position(&app);
            // The checkbox replaces its bullet, so nothing lies to its left.
            let Some(column) = column.checked_add_signed(delta) else {
                continue;
            };
            let expected = app.projection.hit(row, column).offset;
            click_at(&mut app, row, column, true);
            assert_eq!(app.document.text(), source);
            assert_eq!(app.document.selection(), Selection::caret(expected));
        }
        for live in [false, true] {
            let mut app = App::new(source.into(), None, true);
            app.live = live;
            app.document
                .set_caret(source.find("task").unwrap())
                .unwrap();
            draw(&mut app, 80, 24);
            assert!(
                app.projection
                    .rows(0..app.projection.row_count())
                    .iter()
                    .flat_map(|r| &r.glyphs)
                    .all(|g| g.task.is_none())
            );
            click(&mut app, source.find('[').unwrap(), true);
            assert_eq!(app.document.text(), source);
            assert_eq!(app.document.selection().head, source.find('[').unwrap());
        }
    }

    #[test]
    fn checkbox_padding_is_not_used_for_drag_or_vertical_navigation() {
        let source = "intro\n\n- [ ] task text\n";
        for delta in [-1, 1] {
            let mut app = App::new(source.into(), None, true);
            draw(&mut app, 80, 24);
            let (row, column) = checkbox_position(&app);
            let column = column.saturating_add_signed(delta);
            let target = app.projection.hit(row, column).offset;
            click(&mut app, 0, false);
            let event = MouseEvent {
                kind: MouseEventKind::Drag(MouseButton::Left),
                column: app.viewport.x + column as u16,
                row: app.viewport.y + row as u16,
                modifiers: KeyModifiers::NONE,
            };
            app.handle_event(Event::Mouse(event));
            app.handle_event(Event::Mouse(MouseEvent {
                kind: MouseEventKind::Up(MouseButton::Left),
                ..event
            }));
            assert_eq!(app.document.text(), source);
            assert_eq!(
                app.document.selection(),
                Selection {
                    anchor: 0,
                    head: target
                }
            );

            let mut app = App::new(source.into(), None, true);
            app.document.set_caret(column).unwrap();
            draw(&mut app, 80, 24);
            key(&mut app, KeyCode::Down, KeyModifiers::NONE);
            draw(&mut app, 80, 24);
            key(&mut app, KeyCode::Down, KeyModifiers::NONE);
            assert_eq!(app.document.text(), source);
            assert_eq!(app.document.selection().head, target);
        }
    }

    #[test]
    fn checkbox_padding_stays_on_its_wrapped_row_and_inside_viewport() {
        let source = "intro\n\n- [ ] task text\n";
        // Width 5 wraps the checkbox to column 0; width 6 puts it at row end.
        for width in [5, 6] {
            let mut app = App::new(source.into(), None, true);
            draw(&mut app, width, 30);
            let (row, column) = checkbox_position(&app);
            assert!(
                app.projection
                    .pointer_task(
                        &app.parsed,
                        row,
                        usize::from(app.viewport.width),
                        usize::from(app.viewport.width)
                    )
                    .is_none()
            );
            assert!(
                app.projection
                    .pointer_task(
                        &app.parsed,
                        app.projection.row_count(),
                        column,
                        usize::from(app.viewport.width)
                    )
                    .is_none()
            );
            let outside = MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: if column == 0 {
                    app.viewport.x - 1
                } else {
                    app.viewport.right()
                },
                row: app.viewport.y + row as u16,
                modifiers: KeyModifiers::NONE,
            };
            app.handle_event(Event::Mouse(outside));
            assert_eq!(app.document.text(), source);
            let adjacent_row = if column == 0 { row - 1 } else { row + 1 };
            let adjacent_col = if column == 0 {
                usize::from(app.viewport.width - 1)
            } else {
                0
            };
            let expected = app.projection.hit(adjacent_row, adjacent_col).offset;
            click_at(&mut app, adjacent_row, adjacent_col, true);
            assert_eq!(app.document.text(), source);
            assert_eq!(app.document.selection().head, expected);

            let mut app = App::new(source.into(), None, true);
            draw(&mut app, width, 30);
            let (row, column) = checkbox_position(&app);
            click_at(&mut app, row, column + 1, true);
            assert_eq!(app.document.text(), "intro\n\n- [x] task text\n");
            assert_eq!(app.document.selection(), Selection::caret(0));
        }
    }

    #[test]
    fn enter_paste_view_switch_and_undo_share_the_document() {
        let mut app = App::new("- [x] Done".into(), None, true);
        app.document.set_caret(app.document.text().len()).unwrap();
        draw(&mut app, 80, 24);
        key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        assert_eq!(app.document.text(), "- [x] Done\n- [ ] ");
        app.handle_event(Event::Paste("one\n- untouched\r\n".into()));
        assert!(app.document.text().ends_with("one\n- untouched\r\n"));
        let selection = app.document.selection();
        key(&mut app, KeyCode::F(6), KeyModifiers::NONE);
        assert_eq!(app.document.selection(), selection);
        key(&mut app, KeyCode::Char('z'), KeyModifiers::CONTROL);
        assert_eq!(app.document.text(), "- [x] Done\n- [ ] ");
        key(&mut app, KeyCode::Char('z'), KeyModifiers::CONTROL);
        assert_eq!(app.document.text(), "- [x] Done");
    }

    #[test]
    fn drag_freezes_geometry_then_reveals_selected_source() {
        let source = "first\n\n**bold** and more\n\nlast";
        let mut app = App::new(source.into(), None, true);
        draw(&mut app, 24, 20);
        let target = source.find("more").unwrap();
        let (row, col) = app.projection.cursor(target);
        click(&mut app, 0, false);
        app.handle_event(Event::Mouse(MouseEvent {
            kind: MouseEventKind::Drag(MouseButton::Left),
            column: app.viewport.x + col as u16,
            row: app.viewport.y + row as u16,
            modifiers: KeyModifiers::NONE,
        }));
        draw(&mut app, 24, 20);
        assert_eq!(app.projection.cursor(target), (row, col));
        assert_eq!(app.document.selected_text(), &source[..target]);
        app.handle_event(Event::Mouse(MouseEvent {
            kind: MouseEventKind::Up(MouseButton::Left),
            column: app.viewport.x + col as u16,
            row: app.viewport.y + row as u16,
            modifiers: KeyModifiers::NONE,
        }));
        draw(&mut app, 24, 20);
        assert!(
            app.projection
                .rows(0..app.projection.row_count())
                .iter()
                .flat_map(|r| &r.glyphs)
                .any(|g| g.text == "*")
        );
    }

    #[test]
    fn resize_and_vertical_selection_keep_valid_source_positions() {
        let source = "a界e\u{301}👩‍💻 long wrapped line\nnext";
        let mut app = App::new(source.into(), None, true);
        draw(&mut app, 18, 12);
        key(&mut app, KeyCode::Down, KeyModifiers::SHIFT);
        assert!(
            app.document
                .is_grapheme_boundary(app.document.selection().head)
        );
        let before = app.document.selection();
        app.handle_event(Event::Resize(9, 8));
        draw(&mut app, 9, 8);
        assert_eq!(app.document.selection(), before);
        assert!(!app.document.is_dirty());
        for width in 0..6 {
            draw(&mut app, width, 2);
        }
    }

    #[test]
    fn the_quit_question_takes_only_a_plain_press() {
        let mut app = App::new(String::new(), None, true);
        app.handle_event(Event::Paste("unsaved".into()));
        key(&mut app, KeyCode::Char('q'), KeyModifiers::CONTROL);
        assert_eq!(app.overlay, Overlay::Quit);
        // A repeat a terminal reports as one, and chords, answer nothing.
        for kind in [KeyEventKind::Repeat, KeyEventKind::Release] {
            for answer in ['n', 'y'] {
                app.handle_event(Event::Key(KeyEvent::new_with_kind(
                    KeyCode::Char(answer),
                    KeyModifiers::NONE,
                    kind,
                )));
            }
        }
        for modifiers in [KeyModifiers::CONTROL, KeyModifiers::ALT] {
            key(&mut app, KeyCode::Char('n'), modifiers);
            key(&mut app, KeyCode::Char('y'), modifiers);
        }
        assert_eq!(app.overlay, Overlay::Quit);
        assert!(!app.should_exit && app.document.is_dirty());
        key(&mut app, KeyCode::Char('N'), KeyModifiers::SHIFT);
        assert!(app.should_exit);
    }

    #[test]
    fn quit_and_save_conflict_keep_unsaved_edits() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("note.md");
        std::fs::write(&path, "base").unwrap();
        let mut app = App::open(Some(path.clone())).unwrap();
        app.document.insert("local");
        std::fs::write(&path, "external").unwrap();
        key(&mut app, KeyCode::Char('s'), KeyModifiers::CONTROL);
        assert!(app.document.is_dirty());
        assert!(app.message.contains("changed"));
        key(&mut app, KeyCode::Char('q'), KeyModifiers::CONTROL);
        assert_eq!(app.overlay, Overlay::Quit);
        assert!(!app.should_exit);
        key(&mut app, KeyCode::Char('y'), KeyModifiers::NONE);
        assert!(!app.should_exit);
        assert!(app.document.is_dirty());
        assert_eq!(app.overlay, Overlay::None);
        assert!(app.message.contains("changed"));
        key(&mut app, KeyCode::Char('q'), KeyModifiers::CONTROL);
        key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
        assert_eq!(app.overlay, Overlay::None);
        assert_eq!(std::fs::read_to_string(path).unwrap(), "external");
    }

    #[test]
    fn plain_text_enter_does_not_continue_lists() {
        let mut app = App::new("- literal".into(), None, false);
        app.document.set_caret(app.document.text().len()).unwrap();
        key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        assert_eq!(app.document.text(), "- literal\n");
    }

    #[test]
    fn empty_internal_clipboard_keeps_selected_text_intact() {
        let mut app = App::new("keep this".into(), None, true);
        app.document.select_all();
        let selection = app.document.selection();
        key(&mut app, KeyCode::Char('v'), KeyModifiers::CONTROL);
        assert_eq!(app.document.text(), "keep this");
        assert_eq!(app.document.selection(), selection);
        assert!(!app.document.is_dirty());
        // Nothing happened, and the status line says why until dismissed.
        assert!(app.message.starts_with("Nothing copied in pica yet"));
        assert!(app.message_is_error);
    }

    #[test]
    fn untitled_save_failure_can_be_recovered_through_save_as() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = App::new(String::new(), None, true);
        app.handle_event(Event::Paste("draft\r\n".into()));
        key(&mut app, KeyCode::Char('q'), KeyModifiers::CONTROL);
        key(&mut app, KeyCode::Char('y'), KeyModifiers::NONE);
        app.handle_event(Event::Paste(
            dir.path()
                .join("missing")
                .join("draft.md")
                .display()
                .to_string(),
        ));
        key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        assert!(!app.should_exit);
        assert!(app.document.is_dirty());
        assert!(matches!(app.overlay, Overlay::SaveAs { .. }));
        key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
        key(&mut app, KeyCode::F(4), KeyModifiers::NONE);
        let path = dir.path().join("saved.md");
        app.handle_event(Event::Paste(path.display().to_string()));
        key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        assert_eq!(std::fs::read(path).unwrap(), b"draft\r\n");
        assert!(!app.document.is_dirty());
        assert!(!app.should_exit);
        assert_eq!(app.overlay, Overlay::None);
    }

    #[test]
    fn end_and_blank_cell_click_keep_upstream_wrap_affinity() {
        let mut app = App::new("abcdefghijklmnopqrstuvwxyz0123456789".into(), None, false);
        draw(&mut app, 12, 12);
        let first_end = app.projection.row(0).end;
        key(&mut app, KeyCode::End, KeyModifiers::NONE);
        draw(&mut app, 12, 12);
        assert_eq!(app.document.selection().head, first_end);
        assert_eq!(app.caret_position(), (0, 9));
        key(&mut app, KeyCode::Down, KeyModifiers::SHIFT);
        draw(&mut app, 12, 12);
        assert_eq!(app.caret_position(), (1, 9));
        assert_eq!(app.document.selection().anchor, first_end);
        key(&mut app, KeyCode::Up, KeyModifiers::NONE);
        draw(&mut app, 12, 12);
        assert_eq!(app.caret_position(), (0, 9));
        key(&mut app, KeyCode::Home, KeyModifiers::NONE);
        draw(&mut app, 12, 12);
        assert_eq!(app.caret_position(), (0, 0));
        let event = MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: app.viewport.x + 9,
            row: app.viewport.y,
            modifiers: KeyModifiers::NONE,
        };
        app.handle_event(Event::Mouse(event));
        app.handle_event(Event::Mouse(MouseEvent {
            kind: MouseEventKind::Up(MouseButton::Left),
            ..event
        }));
        let mut terminal = draw(&mut app, 12, 12);
        assert_eq!(app.caret_position(), (0, 9));
        assert_eq!(
            terminal.get_cursor_position().unwrap(),
            (app.viewport.x + 9, app.viewport.y).into()
        );
    }

    #[test]
    fn snapshot_uses_real_rendered_cells_and_cr_status() {
        let mut app = App::new("first\r\n\r- [ ] **task**".into(), None, true);
        let live = crate::simulation::snapshot(&mut app, 80, 24).unwrap();
        assert!(live.contains("□ task"));
        key(&mut app, KeyCode::F(6), KeyModifiers::NONE);
        let source = crate::simulation::snapshot(&mut app, 80, 24).unwrap();
        assert!(source.contains("- [ ] **task**"));
        app.document
            .set_caret(app.document.text().find('-').unwrap())
            .unwrap();
        let moved = crate::simulation::snapshot(&mut app, 80, 24).unwrap();
        assert!(moved.contains("Ln 3, Col 1"));
    }

    fn fake_clipboard(
        app: &mut App,
    ) -> std::sync::Arc<std::sync::Mutex<crate::clipboard::tests::State>> {
        let state = std::sync::Arc::new(std::sync::Mutex::new(
            crate::clipboard::tests::State::default(),
        ));
        app.clipboard =
            Clipboard::with_backend(Box::new(crate::clipboard::tests::Fake(state.clone())));
        state
    }

    /// Open Find, and with `replace`, expand it with Ctrl+R as a user would.
    fn search(app: &mut App, query: &str, replace: bool) {
        key(app, KeyCode::Char('f'), KeyModifiers::CONTROL);
        if replace {
            key(app, KeyCode::Char('r'), KeyModifiers::CONTROL);
        }
        app.handle_event(Event::Paste(query.into()));
    }

    #[test]
    fn compact_search_keeps_usable_fields_one_count_and_more_document_rows() {
        for (width, height, find_rows, replace_rows, body_rows) in
            [(80, 24, 1, 2, 22), (40, 12, 2, 3, 10)]
        {
            let mut app = App::new("cat cat cat".into(), None, true);
            let idle = crate::simulation::snapshot(&mut app, width, height).unwrap();
            assert_eq!(app.viewport.height, body_rows);
            assert!(!idle.contains("clipboard"));
            search(&mut app, "cat", false);
            key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
            let selected = app.document.selection();
            let snapshot = crate::simulation::snapshot(&mut app, width, height).unwrap();
            assert_eq!(snapshot.matches("2/3").count(), 1);
            assert_eq!(app.search_geometry.panel.height, find_rows);
            assert_eq!(app.viewport.height, body_rows - find_rows);
            assert!(!snapshot.contains("F7/F8"));
            key(&mut app, KeyCode::Char('r'), KeyModifiers::CONTROL);
            let mut terminal = draw(&mut app, width, height);
            assert_eq!(app.search.query.text(), "cat");
            assert_eq!(app.document.selection(), selected);
            assert_eq!(app.search_geometry.panel.height, replace_rows);
            assert_eq!(app.viewport.height, body_rows - replace_rows);
            assert_eq!(button(&app, SearchAction::Previous).area.width, 6);
            assert_eq!(button(&app, SearchAction::Next).area.width, 6);
            assert_eq!(button(&app, SearchAction::Close).area.width, 7);
            for field in &app.search_geometry.fields {
                let buffer = terminal.backend().buffer();
                let label: String = (field.area.x..field.area.x + 6)
                    .map(|x| buffer[(x, field.area.y)].symbol())
                    .collect();
                assert!(matches!(label.as_str(), " Find " | " With "), "{label:?}");
                let edge = &buffer[(field.area.right() - 1, field.area.y)];
                assert_eq!(edge.bg, chrome_field().bg.unwrap());
                assert!(field.area.width >= 16);
            }
            let field = app.search_geometry.fields[0].area;
            assert_eq!(
                terminal.backend().buffer()[(field.x, field.y)].bg,
                theme::chrome_palette().status_accent.background
            );
            let cursor = terminal.get_cursor_position().unwrap();
            assert!(contains(field, cursor.x, cursor.y));
            for button in &app.search_geometry.buttons {
                assert!(button.area.right() <= width);
                for field in &app.search_geometry.fields {
                    assert!(button.area.intersection(field.area).is_empty());
                }
            }
            click_button(&mut app, SearchAction::Previous);
            assert_eq!(app.document.selection().range(), 0..3);
            key(&mut app, KeyCode::Tab, KeyModifiers::NONE);
            app.handle_event(Event::Paste("dog".into()));
            draw(&mut app, width, height);
            let snapshot = crate::simulation::snapshot(&mut app, width, height).unwrap();
            assert!(
                snapshot
                    .lines()
                    .nth(usize::from(height - 1))
                    .unwrap()
                    .contains("Esc Close")
            );
            click_button(&mut app, SearchAction::Replace);
            assert_eq!(app.document.text(), "dog cat cat");
            draw(&mut app, width, height);
            click_button(&mut app, SearchAction::Close);
            key(&mut app, KeyCode::Char('z'), KeyModifiers::CONTROL);
            assert_eq!(app.document.text(), "cat cat cat");
            assert!(!app.document.is_dirty());
        }
    }

    #[test]
    fn search_layout_breakpoint_preserves_fields_and_has_no_overlapping_targets() {
        let mut app = App::new("cat cat".into(), None, true);
        search(&mut app, "cat", true);
        for width in 0..=100 {
            for height in [0, 1, 2, 3, 4, 5, 8, 12, 24] {
                let mut terminal = draw(&mut app, width, height);
                let geometry = &app.search_geometry;
                for button in &geometry.buttons {
                    assert!(button.area.right() <= width && button.area.bottom() <= height);
                }
                if app.search_ready() {
                    assert_eq!(geometry.fields.len(), 2);
                    for field in &geometry.fields {
                        assert!(field.area.width >= 9);
                        assert!(field.area.right() <= width && field.area.bottom() < height);
                        for button in &geometry.buttons {
                            assert!(field.area.intersection(button.area).is_empty());
                        }
                    }
                    assert!(app.viewport.height >= 1);
                    let cursor = terminal.get_cursor_position().unwrap();
                    assert!(contains(geometry.fields[0].area, cursor.x, cursor.y));
                } else {
                    assert!(geometry.fields.is_empty());
                    assert!(
                        geometry
                            .buttons
                            .iter()
                            .all(|button| button.action == SearchAction::Close)
                    );
                }
            }
        }
        // The case toggle and its gap moved the inline breakpoint from 67.
        draw(&mut app, 71, 24);
        assert_eq!(app.search_geometry.panel.height, 3);
        draw(&mut app, 72, 24);
        assert_eq!(app.search_geometry.panel.height, 2);
        assert_eq!(app.search_geometry.fields[0].area.width - 8, 24);
    }

    #[test]
    fn page_keys_scroll_the_view_while_find_keeps_its_match() {
        let text: String = (1..=200).map(|n| format!("line {n}\n")).collect();
        let mut app = App::new(text.clone(), None, false);
        draw(&mut app, 60, 20);
        search(&mut app, "line 5", false);
        draw(&mut app, 60, 20);
        let height = usize::from(app.viewport.height);
        let top = |app: &App| app.projection.row(app.scroll).line.unwrap();
        let selected = app.document.selection();
        assert_eq!(app.document.selected_text(), "line 5");
        assert_eq!(top(&app), 1);
        key(&mut app, KeyCode::PageDown, KeyModifiers::NONE);
        draw(&mut app, 60, 20);
        assert_eq!(top(&app), height + 1);
        key(&mut app, KeyCode::PageDown, KeyModifiers::NONE);
        draw(&mut app, 60, 20);
        assert_eq!(top(&app), 2 * height + 1);
        // The match, the query and the text are as they were.
        assert_eq!(app.document.selection(), selected);
        assert_eq!(app.search.query.text(), "line 5");
        assert!(matches!(app.overlay, Overlay::Search { .. }));
        key(&mut app, KeyCode::PageUp, KeyModifiers::NONE);
        key(&mut app, KeyCode::PageUp, KeyModifiers::NONE);
        key(&mut app, KeyCode::PageUp, KeyModifiers::NONE);
        draw(&mut app, 60, 20);
        assert_eq!(top(&app), 1);
        // Finding the next match brings the view to it.
        key(&mut app, KeyCode::PageDown, KeyModifiers::NONE);
        key(&mut app, KeyCode::PageDown, KeyModifiers::NONE);
        key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        draw(&mut app, 60, 20);
        assert_eq!(app.document.selected_text(), "line 5");
        let (row, _) = app.caret_cell().unwrap();
        assert_eq!(app.projection.row(row).line, Some(50));
        assert!(row >= app.scroll && row < app.scroll + usize::from(app.viewport.height));
        assert_eq!(app.document.text(), text);
    }

    #[test]
    fn find_ignores_case_until_alt_c_or_the_aa_button_asks_for_a_match() {
        let text = "Pica PICA pica\n";
        let mut app = App::new(text.into(), None, false);
        search(&mut app, "pica", true);
        let terminal = draw(&mut app, 100, 12);
        assert_eq!(app.search.matches.len(), 3);
        let toggle = button(&app, SearchAction::Case);
        let label = |terminal: &Terminal<TestBackend>, toggle: &SearchButton| -> String {
            (toggle.area.x..toggle.area.right())
                .map(|x| terminal.backend().buffer()[(x, toggle.area.y)].symbol())
                .collect()
        };
        assert_eq!(label(&terminal, &toggle), " Aa ");
        let quiet = terminal.backend().buffer()[(toggle.area.x + 1, toggle.area.y)].style();
        // Alt+C asks for an exact match, says so, and lights the toggle.
        key(&mut app, KeyCode::Char('c'), KeyModifiers::ALT);
        assert!(crate::search::match_case() && app.case_toggled);
        let terminal = draw(&mut app, 100, 12);
        assert_eq!(app.search.matches.len(), 1);
        assert_eq!(app.search.matches[0], 10..14);
        assert!(status_text(&terminal, 11).contains("Find matches case"));
        let lit = terminal.backend().buffer()[(toggle.area.x + 1, toggle.area.y)].style();
        assert_ne!(quiet, lit);
        assert_eq!(app.search.query.text(), "pica");
        // The button switches back, once per click.
        click_button(&mut app, SearchAction::Case);
        assert!(!crate::search::match_case());
        let terminal = draw(&mut app, 100, 12);
        assert_eq!(app.search.matches.len(), 3);
        assert!(status_text(&terminal, 11).contains("Find ignores case"));
        // Replace all follows the same choice, as one undo step.
        app.search.replacement.insert("em");
        key(&mut app, KeyCode::Char('a'), KeyModifiers::ALT);
        assert_eq!(app.document.text(), "em em em\n");
        key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
        key(&mut app, KeyCode::Char('z'), KeyModifiers::CONTROL);
        assert_eq!(app.document.text(), text);
        // Ctrl+N with Find closed reuses the query under the current choice.
        crate::search::set_match_case(true);
        key(&mut app, KeyCode::Home, KeyModifiers::CONTROL);
        key(&mut app, KeyCode::Char('n'), KeyModifiers::CONTROL);
        assert_eq!(app.document.selection().range(), 10..14);
        crate::search::set_match_case(false);
    }

    #[test]
    fn the_case_toggle_shows_wherever_the_find_bar_has_room_for_it() {
        let mut app = App::new("Cat cat".into(), None, false);
        search(&mut app, "cat", false);
        for width in 11..=120 {
            draw(&mut app, width, 12);
            let buttons = &app.search_geometry.buttons;
            let toggles = buttons
                .iter()
                .filter(|button| button.action == SearchAction::Case)
                .count();
            // Shown on the query row from 34 columns: two margins, an
            // eight-cell input and its label, the count, the toggle and
            // their gaps.
            assert_eq!(toggles, usize::from(width >= 34), "{width}");
            for (index, first) in buttons.iter().enumerate() {
                assert!(first.area.right() <= width);
                for second in &buttons[index + 1..] {
                    assert!(first.area.intersection(second.area).is_empty(), "{width}");
                }
            }
            // The key works whether or not the toggle is drawn.
            key(&mut app, KeyCode::Char('c'), KeyModifiers::ALT);
            assert_eq!(app.search.matches.len(), 1, "{width}");
            key(&mut app, KeyCode::Char('C'), KeyModifiers::ALT);
            assert_eq!(app.search.matches.len(), 2, "{width}");
        }
        crate::search::set_match_case(false);
    }

    #[test]
    fn file_errors_survive_editing_search_and_redraw_until_dismissed() {
        crate::theme::set_theme(crate::theme::Theme::Dark);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("draft.md");
        std::fs::write(&path, "cat cat").unwrap();
        let mut app = App::open(Some(path.clone())).unwrap();
        app.document.insert("new ");
        std::fs::write(&path, "external edit").unwrap();
        key(&mut app, KeyCode::Char('s'), KeyModifiers::CONTROL);
        let error = app.message.clone();
        assert!(app.message_is_error && error.contains("changed"));
        key(&mut app, KeyCode::Char('x'), KeyModifiers::NONE);
        search(&mut app, "cat", false);
        key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        let terminal = draw(&mut app, 80, 24);
        assert_eq!(app.message, error);
        assert_eq!(terminal.backend().buffer()[(1, 23)].fg, palette().warning);
        key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
        assert_eq!(app.message, error);
        key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
        assert!(app.message.is_empty() && !app.message_is_error);
        assert_eq!(std::fs::read_to_string(path).unwrap(), "external edit");
    }

    #[test]
    fn chrome_backgrounds_fill_bars_and_pair_field_colors_without_body_bleed() {
        crate::theme::set_theme(crate::theme::Theme::Dark);
        for width in [42, 80] {
            let mut app = App::new("cat cat".into(), None, true);
            search(&mut app, "cat", true);
            key(&mut app, KeyCode::Char('a'), KeyModifiers::CONTROL);
            let terminal = draw(&mut app, width, 24);
            let buffer = terminal.backend().buffer();
            for x in 0..width {
                assert_ne!(buffer[(x, 0)].bg, Color::Reset);
                assert_ne!(buffer[(x, 23)].bg, Color::Reset);
                assert_eq!(buffer[(x, app.viewport.y + 1)].bg, palette().background);
                assert_eq!(
                    buffer[(x, app.viewport.bottom() - 1)].bg,
                    palette().background
                );
                for y in app.search_geometry.panel.y..app.search_geometry.panel.bottom() {
                    assert_ne!(buffer[(x, y)].bg, Color::Reset);
                }
            }
            let field = &app.search_geometry.fields[0];
            let selected = &buffer[(field.glyphs[0].column, field.area.y)];
            assert_eq!(selected.bg, palette().selection);
            assert_ne!(selected.fg, Color::Reset);
            assert_ne!(selected.bg, Color::Reset);
            assert_ne!(selected.fg, selected.bg);
            assert_ne!(selected.bg, buffer[(0, field.area.y)].bg);
            key(&mut app, KeyCode::Backspace, KeyModifiers::NONE);
            let terminal = draw(&mut app, width, 24);
            let disabled = button(&app, SearchAction::Next);
            assert!(!disabled.enabled);
            let cell = &terminal.backend().buffer()[(disabled.area.x, disabled.area.y)];
            assert_ne!(cell.fg, cell.bg);
            assert!(
                !cell
                    .modifier
                    .intersects(Modifier::DIM | Modifier::UNDERLINED)
            );
            assert_eq!(app.document.text(), "cat cat");
            assert!(!app.document.is_dirty());
        }
    }

    #[test]
    fn native_clipboard_commands_copy_source_and_paste_as_one_literal_edit() {
        let source = "**copy**\r\nrest";
        let mut app = App::new(source.into(), None, true);
        let native = fake_clipboard(&mut app);
        draw(&mut app, 80, 24);
        assert_eq!(native.lock().unwrap().reads, 0);
        assert!(native.lock().unwrap().writes.is_empty());
        app.document
            .set_selection(Selection { anchor: 0, head: 8 })
            .unwrap();
        key(&mut app, KeyCode::Char('c'), KeyModifiers::CONTROL);
        assert_eq!(native.lock().unwrap().writes, ["**copy**"]);
        assert_eq!(app.document.text(), source);
        assert!(!app.document.is_dirty());
        native.lock().unwrap().text = "- literal\r\n- paste".into();
        key(&mut app, KeyCode::Char('v'), KeyModifiers::CONTROL);
        assert_eq!(app.document.text(), "- literal\r\n- paste\r\nrest");
        key(&mut app, KeyCode::Char('z'), KeyModifiers::CONTROL);
        assert_eq!(app.document.text(), source);
        assert_eq!(app.document.selection(), Selection { anchor: 0, head: 8 });
        app.handle_event(Event::Paste("terminal\ntext".into()));
        assert_eq!(
            native.lock().unwrap().reads,
            1,
            "terminal paste must not read native clipboard"
        );
    }

    #[test]
    fn clipboard_cut_failure_keeps_a_recoverable_internal_copy() {
        let mut app = App::new("keep **source**".into(), None, true);
        let native = fake_clipboard(&mut app);
        native.lock().unwrap().error = Some(crate::clipboard::Error::Unavailable("busy".into()));
        app.document.select_all();
        key(&mut app, KeyCode::Char('x'), KeyModifiers::CONTROL);
        assert_eq!(app.document.text(), "");
        assert_eq!(
            app.message,
            "Copied inside pica only · no system clipboard here"
        );
        native.lock().unwrap().error = None;
        native.lock().unwrap().text = "stale system text".into();
        key(&mut app, KeyCode::Char('v'), KeyModifiers::CONTROL);
        assert_eq!(app.document.text(), "keep **source**");
        assert!(app.message.starts_with("Pasted pica's own copy"));
        assert_eq!(native.lock().unwrap().reads, 0);
    }

    #[test]
    fn clipboard_fallback_warnings_survive_source_and_search_input() {
        let mut app = App::new("recoverable source".into(), None, true);
        let native = fake_clipboard(&mut app);
        native.lock().unwrap().error = Some(crate::clipboard::Error::Unavailable("busy".into()));
        app.set_message("An earlier file error");
        app.document.select_all();
        key(&mut app, KeyCode::Char('x'), KeyModifiers::CONTROL);
        let warning = app.message.clone();
        assert!(warning.starts_with("Copied inside pica only") && app.message_is_error);
        key(&mut app, KeyCode::Right, KeyModifiers::NONE);
        key(&mut app, KeyCode::Char('a'), KeyModifiers::NONE);
        app.handle_event(Event::Paste("new text".into()));
        draw(&mut app, 80, 24);
        assert_eq!(app.message, warning);
        key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
        assert!(app.message.is_empty() && !app.message_is_error);

        for focus in [Focus::Query, Focus::Replacement] {
            let mut app = App::new("cat cat".into(), None, true);
            let native = fake_clipboard(&mut app);
            native.lock().unwrap().error =
                Some(crate::clipboard::Error::Unavailable("busy".into()));
            search(&mut app, "cat", true);
            if focus == Focus::Replacement {
                key(&mut app, KeyCode::Tab, KeyModifiers::NONE);
                app.handle_event(Event::Paste("dog".into()));
            }
            key(&mut app, KeyCode::Char('a'), KeyModifiers::CONTROL);
            key(&mut app, KeyCode::Char('x'), KeyModifiers::CONTROL);
            let warning = app.message.clone();
            assert!(warning.starts_with("Copied inside pica only") && app.message_is_error);
            key(&mut app, KeyCode::Right, KeyModifiers::NONE);
            key(&mut app, KeyCode::Char('c'), KeyModifiers::NONE);
            app.handle_event(Event::Paste("at".into()));
            draw(&mut app, 80, 24);
            assert_eq!(app.message, warning);
            assert_eq!(app.document.text(), "cat cat");
            assert_eq!(native.lock().unwrap().reads, 0);
        }
    }

    #[test]
    fn empty_clipboard_warning_is_sticky_but_native_success_is_transient() {
        let mut app = App::new("keep".into(), None, true);
        let native = fake_clipboard(&mut app);
        app.document.select_all();
        key(&mut app, KeyCode::Char('v'), KeyModifiers::CONTROL);
        let warning = app.message.clone();
        assert!(warning.contains("no text") && app.message_is_error);
        key(&mut app, KeyCode::Right, KeyModifiers::NONE);
        assert_eq!(app.message, warning);
        assert_eq!(app.document.text(), "keep");
        key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
        app.document.select_all();
        key(&mut app, KeyCode::Char('c'), KeyModifiers::CONTROL);
        assert!(!app.message_is_error);
        assert!(app.message.contains("system clipboard"));
        key(&mut app, KeyCode::Right, KeyModifiers::NONE);
        assert!(app.message.is_empty());
        assert_eq!(native.lock().unwrap().writes, ["keep"]);
    }

    #[test]
    fn successful_clipboard_retry_replaces_only_a_clipboard_warning() {
        for field in [None, Some(Focus::Query), Some(Focus::Replacement)] {
            for command in ['c', 'v'] {
                let mut app = App::new("cat dog".into(), None, true);
                let native = fake_clipboard(&mut app);
                if let Some(focus) = field {
                    search(&mut app, "cat", true);
                    if focus == Focus::Replacement {
                        key(&mut app, KeyCode::Tab, KeyModifiers::NONE);
                        app.handle_event(Event::Paste("replacement".into()));
                    }
                }
                key(&mut app, KeyCode::Char('a'), KeyModifiers::CONTROL);
                key(&mut app, KeyCode::Char('v'), KeyModifiers::CONTROL);
                assert!(app.message_is_error && app.message.contains("no text"));
                native.lock().unwrap().text = "dog".into();
                key(&mut app, KeyCode::Char(command), KeyModifiers::CONTROL);
                assert!(!app.message_is_error);
                assert!(!app.message.contains("no text"));
                assert!(app.message.contains("system clipboard"));
                if command == 'v' {
                    let text = field.map_or_else(
                        || app.document.text(),
                        |focus| app.search.input(focus).text(),
                    );
                    assert_eq!(text, "dog");
                }
                if field.is_some() {
                    assert_eq!(app.document.text(), "cat dog");
                }
                key(&mut app, KeyCode::Right, KeyModifiers::NONE);
                assert!(app.message.is_empty());

                app.set_message("File changed; use Save As");
                key(&mut app, KeyCode::Char('a'), KeyModifiers::CONTROL);
                key(&mut app, KeyCode::Char(command), KeyModifiers::CONTROL);
                assert!(app.message_is_error);
                assert_eq!(app.message, "File changed; use Save As");
            }
        }
    }

    #[test]
    fn empty_or_failed_native_paste_does_not_delete_selected_document() {
        for error in [
            None,
            Some(crate::clipboard::Error::Empty),
            Some(crate::clipboard::Error::Unavailable("offline".into())),
        ] {
            let mut app = App::new("keep".into(), None, true);
            let native = fake_clipboard(&mut app);
            native.lock().unwrap().error = error;
            app.document.select_all();
            let selection = app.document.selection();
            key(&mut app, KeyCode::Char('v'), KeyModifiers::CONTROL);
            assert_eq!(app.document.text(), "keep");
            assert_eq!(app.document.selection(), selection);
            assert!(!app.document.is_dirty());
        }
    }

    #[test]
    fn empty_terminal_paste_preserves_source_and_search_selection() {
        let mut app = App::new("keep text".into(), None, true);
        app.document.select_all();
        let source_selection = app.document.selection();
        let revision = app.document.revision();
        app.handle_event(Event::Paste(String::new()));
        assert_eq!(app.document.text(), "keep text");
        assert_eq!(app.document.selection(), source_selection);
        assert_eq!(app.document.revision(), revision);
        search(&mut app, "keep", false);
        key(&mut app, KeyCode::Char('a'), KeyModifiers::CONTROL);
        let selection = app.search.query.selection();
        let revision = app.search.query.revision();
        app.handle_event(Event::Paste(String::new()));
        assert_eq!(app.search.query.text(), "keep");
        assert_eq!(app.search.query.selection(), selection);
        assert_eq!(app.search.query.revision(), revision);
        assert_eq!(app.document.text(), "keep text");
    }

    #[test]
    fn find_reveals_hidden_source_wraps_and_keeps_selection_when_closed() {
        let source = "intro\n\n[label](hidden/path)\n\nhidden/path tail";
        let mut app = App::new(source.into(), None, true);
        search(&mut app, "hidden/path", false);
        let matches = app.document.find_matches("hidden/path");
        assert_eq!(app.document.selection().range(), matches[0]);
        let snapshot = crate::simulation::snapshot(&mut app, 34, 16).unwrap();
        assert!(snapshot.contains("[label](hidden/path)"));
        assert!(snapshot.contains("1/2"));
        assert!(
            app.caret_position().0 >= app.scroll
                && app.caret_position().0 < app.scroll + usize::from(app.viewport.height)
        );
        key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        assert_eq!(app.document.selection().range(), matches[1]);
        key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        assert_eq!(app.document.selection().range(), matches[0]);
        assert!(app.search.wrapped);
        key(&mut app, KeyCode::Enter, KeyModifiers::SHIFT);
        assert_eq!(app.document.selection().range(), matches[1]);
        key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
        assert_eq!(app.document.selection().range(), matches[1]);
        key(&mut app, KeyCode::F(3), KeyModifiers::NONE);
        assert_eq!(app.document.selection().range(), matches[0]);
        key(&mut app, KeyCode::F(3), KeyModifiers::SHIFT);
        assert_eq!(app.document.selection().range(), matches[1]);
        assert_eq!(app.document.text(), source);
        assert!(!app.document.is_dirty());
        assert!(!app.document.can_undo());
    }

    #[test]
    fn search_fields_edit_graphemes_and_receive_paste_without_editing_document() {
        let source = "unchanged source";
        let mut app = App::new(source.into(), None, true);
        search(&mut app, "a界e\u{301}👩‍💻", false);
        key(&mut app, KeyCode::Left, KeyModifiers::SHIFT);
        assert_eq!(app.search.query.selected_text(), "👩‍💻");
        key(&mut app, KeyCode::Backspace, KeyModifiers::NONE);
        key(&mut app, KeyCode::Home, KeyModifiers::NONE);
        key(&mut app, KeyCode::Delete, KeyModifiers::NONE);
        key(&mut app, KeyCode::End, KeyModifiers::NONE);
        key(&mut app, KeyCode::Backspace, KeyModifiers::NONE);
        assert_eq!(app.search.query.text(), "界");
        key(&mut app, KeyCode::Char('a'), KeyModifiers::CONTROL);
        app.handle_event(Event::Paste("no matches".into()));
        assert!(app.search.matches.is_empty());
        key(&mut app, KeyCode::Char('r'), KeyModifiers::CONTROL);
        key(&mut app, KeyCode::Tab, KeyModifiers::NONE);
        app.handle_event(Event::Paste("line one\nline two".into()));
        assert_eq!(app.search.replacement.text(), "line one\nline two");
        key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        assert_eq!(app.document.text(), source);
        key(&mut app, KeyCode::BackTab, KeyModifiers::SHIFT);
        key(&mut app, KeyCode::Char('a'), KeyModifiers::CONTROL);
        key(&mut app, KeyCode::Backspace, KeyModifiers::NONE);
        assert!(app.search.query.text().is_empty());
        key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        assert!(app.search.matches.is_empty());
        assert!(!app.document.is_dirty());
    }

    #[test]
    fn search_query_clipboard_feedback_survives_match_refresh() {
        let mut app = App::new("cat dog".into(), None, true);
        let native = fake_clipboard(&mut app);
        search(&mut app, "cat", false);
        key(&mut app, KeyCode::Char('a'), KeyModifiers::CONTROL);
        native.lock().unwrap().text = "dog".into();
        key(&mut app, KeyCode::Char('v'), KeyModifiers::CONTROL);
        assert_eq!(app.search.query.text(), "dog");
        assert!(app.message.contains("Pasted from the system clipboard"));
        assert_eq!(app.document.selected_text(), "dog");
        key(&mut app, KeyCode::Char('a'), KeyModifiers::CONTROL);
        native.lock().unwrap().text.clear();
        key(&mut app, KeyCode::Char('v'), KeyModifiers::CONTROL);
        assert_eq!(app.search.query.text(), "dog");
        assert!(app.message.contains("no text"));
        native.lock().unwrap().error = Some(crate::clipboard::Error::Unavailable("offline".into()));
        key(&mut app, KeyCode::Char('x'), KeyModifiers::CONTROL);
        assert_eq!(app.search.query.text(), "");
        assert!(app.message.starts_with("Copied inside pica only"));
        key(&mut app, KeyCode::Char('v'), KeyModifiers::CONTROL);
        assert_eq!(app.search.query.text(), "dog");
        assert!(app.message.starts_with("Pasted pica's own copy"));
        assert_eq!(app.document.text(), "cat dog");
    }

    #[test]
    fn replace_actions_are_explicit_and_each_source_edit_has_one_undo() {
        let source = "cat cat **cat**";
        let mut app = App::new(source.into(), None, true);
        search(&mut app, "cat", true);
        key(&mut app, KeyCode::Tab, KeyModifiers::NONE);
        app.handle_event(Event::Paste("dog".into()));
        key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        assert_eq!(
            app.document.text(),
            "dog cat **cat**",
            "Enter in With replaces exactly one match"
        );
        assert_eq!(app.document.selection().range(), 4..7);
        assert_eq!(app.document.selected_text(), "cat");
        key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
        key(&mut app, KeyCode::Char('z'), KeyModifiers::CONTROL);
        assert_eq!(app.document.text(), source);
        assert_eq!(app.document.selection().range(), 0..3);
        assert!(!app.document.can_undo());
        search(&mut app, "cat", true);
        key(&mut app, KeyCode::Tab, KeyModifiers::NONE);
        key(&mut app, KeyCode::Char('a'), KeyModifiers::CONTROL);
        app.handle_event(Event::Paste("$1\\n".into()));
        key(&mut app, KeyCode::Char('a'), KeyModifiers::ALT);
        assert_eq!(app.document.text(), "$1\\n $1\\n **$1\\n**");
        assert!(app.search.matches.is_empty());
        assert!(app.message.contains("Replaced 3 matches"));
        key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
        key(&mut app, KeyCode::Char('z'), KeyModifiers::CONTROL);
        assert_eq!(app.document.text(), source);
        assert!(!app.document.can_undo());
    }

    #[test]
    fn find_refreshes_after_document_edits_and_identical_replace_does_not_dirty() {
        let mut app = App::new("cat x cat".into(), None, true);
        search(&mut app, "cat", false);
        key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
        app.handle_event(Event::Paste("elephant".into()));
        key(&mut app, KeyCode::F(3), KeyModifiers::NONE);
        assert_eq!(app.document.selected_text(), "cat");
        assert_eq!(app.search.matches, vec![11..14]);
        key(&mut app, KeyCode::Char('z'), KeyModifiers::CONTROL);
        key(&mut app, KeyCode::F(3), KeyModifiers::NONE);
        assert_eq!(app.search.matches, vec![0..3, 6..9]);
        search(&mut app, "cat", true);
        key(&mut app, KeyCode::Tab, KeyModifiers::NONE);
        app.handle_event(Event::Paste("cat".into()));
        key(&mut app, KeyCode::Char('a'), KeyModifiers::ALT);
        assert!(!app.document.is_dirty());
        assert!(!app.document.can_undo());
        assert_eq!(app.search.matches.len(), 2);
        assert!(app.message.contains("unchanged"));
    }

    #[test]
    fn search_short_window_suppresses_hidden_actions_and_narrow_fields_show_cursor() {
        let mut app = App::new("cat cat".into(), None, true);
        let native = fake_clipboard(&mut app);
        search(&mut app, "cat", true);
        key(&mut app, KeyCode::Tab, KeyModifiers::NONE);
        app.handle_event(Event::Paste("a very long 界 replacement".into()));
        let mut terminal = draw(&mut app, 12, 16);
        let cursor = terminal.get_cursor_position().unwrap();
        assert!(cursor.x < 12 && cursor.y > app.viewport.bottom());
        key(&mut app, KeyCode::Tab, KeyModifiers::NONE);
        key(&mut app, KeyCode::Tab, KeyModifiers::NONE);
        assert_eq!(app.search.focus, Focus::Replacement);
        let narrow = crate::simulation::snapshot(&mut app, 12, 16).unwrap();
        assert!(narrow.contains('×'));
        app.handle_event(Event::Resize(80, 4));
        let short = crate::simulation::snapshot(&mut app, 80, 4).unwrap();
        assert!(short.contains("Resize to search"));
        assert_eq!(app.search.focus, Focus::Query);
        key(&mut app, KeyCode::Tab, KeyModifiers::NONE);
        key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        key(&mut app, KeyCode::Char('v'), KeyModifiers::CONTROL);
        app.handle_event(Event::Paste("hidden edit".into()));
        assert_eq!(app.document.text(), "cat cat");
        assert_eq!(app.search.query.text(), "cat");
        assert_eq!(native.lock().unwrap().reads, 0);
        assert_eq!(app.search.focus, Focus::Query);
        draw(&mut app, 80, 24);
        key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        assert_eq!(app.document.text(), "cat cat");
        for height in 0..10 {
            draw(&mut app, 8, height);
        }
    }

    #[test]
    fn save_quit_and_save_as_keep_global_meaning_from_search() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("note.md");
        std::fs::write(&path, "cat").unwrap();
        let mut app = App::open(Some(path.clone())).unwrap();
        app.document.insert("new ");
        search(&mut app, "cat", false);
        key(&mut app, KeyCode::Char('s'), KeyModifiers::CONTROL);
        assert_eq!(std::fs::read_to_string(path).unwrap(), "new cat");
        assert_eq!(app.overlay, Overlay::None);
        assert!(!app.document.is_dirty());
        app.document.insert("dog");
        search(&mut app, "dog", true);
        key(&mut app, KeyCode::Char('q'), KeyModifiers::CONTROL);
        assert_eq!(app.overlay, Overlay::Quit);
        assert!(!app.should_exit);
        key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
        search(&mut app, "dog", false);
        key(&mut app, KeyCode::F(4), KeyModifiers::NONE);
        assert!(matches!(app.overlay, Overlay::SaveAs { .. }));
    }

    fn pointer(
        app: &mut App,
        kind: MouseEventKind,
        column: u16,
        row: u16,
        modifiers: KeyModifiers,
    ) {
        app.handle_event(Event::Mouse(MouseEvent {
            kind,
            column,
            row,
            modifiers,
        }));
    }

    fn button(app: &App, action: SearchAction) -> SearchButton {
        app.search_geometry
            .buttons
            .iter()
            .find(|button| button.action == action)
            .unwrap()
            .clone()
    }

    fn click_button(app: &mut App, action: SearchAction) {
        let button = button(app, action);
        pointer(
            app,
            MouseEventKind::Down(MouseButton::Left),
            button.area.x,
            button.area.y,
            KeyModifiers::NONE,
        );
        pointer(
            app,
            MouseEventKind::Up(MouseButton::Left),
            button.area.x,
            button.area.y,
            KeyModifiers::NONE,
        );
    }

    fn source_cell<'a>(
        app: &App,
        terminal: &'a Terminal<TestBackend>,
        source: usize,
    ) -> &'a ratatui::buffer::Cell {
        let (row, column) = app.projection.cursor(source);
        &terminal.backend().buffer()[(
            app.viewport.x + column as u16,
            app.viewport.y + (row - app.scroll) as u16,
        )]
    }

    #[test]
    fn search_buttons_are_real_single_fire_and_disable_without_matches() {
        let source = "cat cat cat";
        let mut app = App::new(source.into(), None, true);
        search(&mut app, "cat", true);
        key(&mut app, KeyCode::Tab, KeyModifiers::NONE);
        app.handle_event(Event::Paste("dog".into()));
        draw(&mut app, 80, 24);
        click_button(&mut app, SearchAction::Next);
        assert_eq!(app.document.selection().range(), 4..7);
        draw(&mut app, 80, 24);
        click_button(&mut app, SearchAction::Previous);
        assert_eq!(app.document.selection().range(), 0..3);
        assert_eq!(app.document.text(), source);
        assert!(!app.document.is_dirty());
        draw(&mut app, 80, 24);
        let target = button(&app, SearchAction::Replace);
        pointer(
            &mut app,
            MouseEventKind::Down(MouseButton::Left),
            target.area.x,
            target.area.y,
            KeyModifiers::NONE,
        );
        assert_eq!(app.document.text(), "dog cat cat");
        let revision = app.document.revision();
        pointer(
            &mut app,
            MouseEventKind::Drag(MouseButton::Left),
            target.area.x,
            target.area.y,
            KeyModifiers::NONE,
        );
        pointer(
            &mut app,
            MouseEventKind::Up(MouseButton::Left),
            target.area.x,
            target.area.y,
            KeyModifiers::NONE,
        );
        pointer(
            &mut app,
            MouseEventKind::Down(MouseButton::Left),
            target.area.x,
            target.area.y,
            KeyModifiers::NONE,
        );
        assert_eq!(
            app.document.revision(),
            revision,
            "stale pre-redraw button geometry is inert"
        );
        draw(&mut app, 80, 24);
        click_button(&mut app, SearchAction::ReplaceAll);
        assert_eq!(app.document.text(), "dog dog dog");
        let terminal = draw(&mut app, 80, 24);
        for action in [
            SearchAction::Previous,
            SearchAction::Next,
            SearchAction::Replace,
            SearchAction::ReplaceAll,
        ] {
            let target = button(&app, action);
            assert!(!target.enabled);
            let cell = &terminal.backend().buffer()[(target.area.x, target.area.y)];
            assert_eq!(cell.fg, chrome_muted().fg.unwrap());
            assert!(!cell.modifier.contains(Modifier::UNDERLINED));
        }
        let revision = app.document.revision();
        click_button(&mut app, SearchAction::ReplaceAll);
        assert_eq!(app.document.revision(), revision);
        draw(&mut app, 80, 24);
        let retained = app.document.selection();
        click_button(&mut app, SearchAction::Close);
        assert_eq!(app.overlay, Overlay::None);
        assert_eq!(app.document.selection(), retained);
        key(&mut app, KeyCode::Char('z'), KeyModifiers::CONTROL);
        assert_eq!(
            app.document.text(),
            "dog cat cat",
            "Replace All is one undo transaction"
        );
    }

    #[test]
    fn search_field_pointer_uses_scrolled_wide_graphemes_and_frozen_drag_geometry() {
        let source = "document stays untouched";
        let query = "prefixabcdef 界e\u{301}👩‍💻 suffix";
        let mut app = App::new(source.into(), None, true);
        search(&mut app, query, true);
        key(&mut app, KeyCode::Tab, KeyModifiers::NONE);
        app.handle_event(Event::Paste("replacement".into()));
        draw(&mut app, 24, 18);
        let map = app
            .search_geometry
            .fields
            .iter()
            .find(|map| map.focus == Focus::Query)
            .unwrap()
            .clone();
        assert!(map.start > 0);
        let wide = map
            .glyphs
            .iter()
            .find(|glyph| glyph.width == 2)
            .unwrap()
            .clone();
        pointer(
            &mut app,
            MouseEventKind::Down(MouseButton::Left),
            wide.column,
            map.area.y,
            KeyModifiers::NONE,
        );
        assert_eq!(app.search.focus, Focus::Query);
        assert_eq!(
            app.search.query.selection(),
            Selection::caret(wide.source.start)
        );
        draw(&mut app, 24, 18);
        let frozen = app
            .search_geometry
            .fields
            .iter()
            .find(|field| field.focus == Focus::Query)
            .unwrap();
        assert_eq!(frozen.start, map.start);
        pointer(
            &mut app,
            MouseEventKind::Drag(MouseButton::Left),
            wide.column + wide.width - 1,
            map.area.y,
            KeyModifiers::NONE,
        );
        assert_eq!(app.search.query.selection().range(), wide.source);
        pointer(
            &mut app,
            MouseEventKind::Up(MouseButton::Left),
            wide.column + wide.width - 1,
            map.area.y,
            KeyModifiers::NONE,
        );
        draw(&mut app, 24, 18);
        let map = app
            .search_geometry
            .fields
            .iter()
            .find(|field| field.focus == Focus::Query)
            .unwrap()
            .clone();
        let target = map.glyphs.first().unwrap().clone();
        pointer(
            &mut app,
            MouseEventKind::Down(MouseButton::Left),
            target.column,
            map.area.y,
            KeyModifiers::SHIFT,
        );
        assert_eq!(app.search.query.selection().anchor, wide.source.start);
        assert_eq!(app.search.query.selection().head, target.source.start);
        pointer(
            &mut app,
            MouseEventKind::Up(MouseButton::Left),
            target.column,
            map.area.y,
            KeyModifiers::SHIFT,
        );
        key(&mut app, KeyCode::Home, KeyModifiers::NONE);
        draw(&mut app, 24, 18);
        let map = app
            .search_geometry
            .fields
            .iter()
            .find(|field| field.focus == Focus::Query)
            .unwrap()
            .clone();
        assert!(map.end < query.len());
        let end = map.hit(map.area.right() - 1);
        pointer(
            &mut app,
            MouseEventKind::Down(MouseButton::Left),
            map.area.right() - 1,
            map.area.y,
            KeyModifiers::NONE,
        );
        assert_eq!(app.search.query.selection().head, end);
        assert!(app.search.query.is_grapheme_boundary(end));
        assert_eq!(app.search.query.text(), query);
        assert_eq!(app.document.text(), source);
        assert!(!app.document.is_dirty());
    }

    #[test]
    fn keyboard_focus_selects_fields_and_never_tabs_into_replace_all() {
        let mut app = App::new("cat cat cat".into(), None, true);
        search(&mut app, "cat", true);
        key(&mut app, KeyCode::Tab, KeyModifiers::NONE);
        app.handle_event(Event::Paste("dog".into()));
        key(&mut app, KeyCode::Tab, KeyModifiers::NONE);
        assert_eq!(app.search.focus, Focus::Query);
        assert_eq!(app.search.query.selected_text(), "cat");
        key(&mut app, KeyCode::BackTab, KeyModifiers::SHIFT);
        assert_eq!(app.search.focus, Focus::Replacement);
        assert_eq!(app.search.replacement.selected_text(), "dog");
        key(&mut app, KeyCode::Up, KeyModifiers::NONE);
        assert_eq!(app.search.query.selected_text(), "cat");
        key(&mut app, KeyCode::Down, KeyModifiers::NONE);
        assert_eq!(app.search.replacement.selected_text(), "dog");
        key(&mut app, KeyCode::Char('x'), KeyModifiers::NONE);
        assert_eq!(app.search.replacement.text(), "x");
        key(&mut app, KeyCode::Char('z'), KeyModifiers::CONTROL);
        assert_eq!(app.search.replacement.text(), "dog");
        assert_eq!(app.document.text(), "cat cat cat");
        let snapshot = crate::simulation::snapshot(&mut app, 80, 24).unwrap();
        assert!(snapshot.contains("Enter: replace + next"));
        key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        assert_eq!(app.document.text(), "dog cat cat");
        key(&mut app, KeyCode::Tab, KeyModifiers::NONE);
        key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        assert_eq!(
            app.document.text(),
            "dog cat cat",
            "Find Enter only navigates"
        );
        key(&mut app, KeyCode::Char('a'), KeyModifiers::ALT);
        assert_eq!(app.document.text(), "dog dog dog");
        assert_eq!(
            app.search.query.text(),
            "cat",
            "Alt action must not type in field"
        );
    }

    #[test]
    fn search_pointer_bounds_are_exact_and_stale_resize_or_overlay_targets_are_inert() {
        let mut app = App::new("cat cat".into(), None, true);
        search(&mut app, "cat", true);
        key(&mut app, KeyCode::Tab, KeyModifiers::NONE);
        app.handle_event(Event::Paste("dog".into()));
        draw(&mut app, 80, 24);
        let next = button(&app, SearchAction::Next);
        let all = button(&app, SearchAction::ReplaceAll);
        let selected = app.document.selection();
        pointer(
            &mut app,
            MouseEventKind::Down(MouseButton::Left),
            next.area.right(),
            next.area.y,
            KeyModifiers::NONE,
        );
        assert_eq!(
            app.document.selection(),
            selected,
            "blank gap is not a button"
        );
        let doc_x = app.viewport.x;
        let doc_y = app.viewport.y;
        pointer(
            &mut app,
            MouseEventKind::Down(MouseButton::Left),
            doc_x,
            doc_y,
            KeyModifiers::NONE,
        );
        assert_eq!(app.document.text(), "cat cat");
        assert_eq!(app.document.selection(), selected);
        app.handle_event(Event::Resize(80, 4));
        pointer(
            &mut app,
            MouseEventKind::Down(MouseButton::Left),
            all.area.x,
            all.area.y,
            KeyModifiers::NONE,
        );
        draw(&mut app, 80, 4);
        assert!(app.search_geometry.fields.is_empty());
        assert!(
            app.search_geometry
                .buttons
                .iter()
                .all(|button| button.action == SearchAction::Close)
        );
        key(&mut app, KeyCode::Char('a'), KeyModifiers::ALT);
        assert_eq!(app.document.text(), "cat cat");
        draw(&mut app, 80, 4);
        let close = button(&app, SearchAction::Close);
        click_button(&mut app, SearchAction::Close);
        key(&mut app, KeyCode::Char('f'), KeyModifiers::CONTROL);
        pointer(
            &mut app,
            MouseEventKind::Down(MouseButton::Left),
            close.area.x,
            close.area.y,
            KeyModifiers::NONE,
        );
        assert!(matches!(app.overlay, Overlay::Search { .. }));
        for width in 0..30 {
            draw(&mut app, width, 16);
            for button in &app.search_geometry.buttons {
                assert!(button.area.right() <= width && button.area.width > 0);
            }
        }
        assert_eq!(app.document.text(), "cat cat");
    }

    #[test]
    fn real_cells_highlight_all_matches_move_active_and_clear_after_close() {
        let mut app = App::new("cat cat cat plain".into(), None, true);
        search(&mut app, "cat", false);
        let terminal = draw(&mut app, 80, 24);
        let active = source_cell(&app, &terminal, 0).bg;
        let passive = source_cell(&app, &terminal, 4).bg;
        let ordinary = source_cell(&app, &terminal, 12).bg;
        assert_ne!(active, passive);
        assert_ne!(passive, ordinary);
        assert_eq!(source_cell(&app, &terminal, 8).bg, passive);
        assert!(
            source_cell(&app, &terminal, 0)
                .modifier
                .contains(Modifier::BOLD | Modifier::UNDERLINED)
        );
        click_button(&mut app, SearchAction::Next);
        let terminal = draw(&mut app, 80, 24);
        assert_eq!(source_cell(&app, &terminal, 0).bg, passive);
        assert_eq!(source_cell(&app, &terminal, 4).bg, active);
        assert_eq!(source_cell(&app, &terminal, 8).bg, passive);
        let selected = app.document.selection();
        click_button(&mut app, SearchAction::Close);
        let terminal = draw(&mut app, 80, 24);
        assert_eq!(app.document.selection(), selected);
        for offset in [0, 8] {
            assert_eq!(source_cell(&app, &terminal, offset).bg, ordinary);
        }
        assert_eq!(source_cell(&app, &terminal, 4).bg, palette().selection);
        assert_eq!(app.document.text(), "cat cat cat plain");
        assert!(!app.document.is_dirty());
    }

    #[test]
    fn real_match_cells_refresh_after_replace_undo_and_query_changes() {
        let mut app = App::new("cat cat plain".into(), None, true);
        search(&mut app, "cat", true);
        key(&mut app, KeyCode::Tab, KeyModifiers::NONE);
        app.handle_event(Event::Paste("dog".into()));
        let terminal = draw(&mut app, 80, 24);
        let ordinary = source_cell(&app, &terminal, 8).bg;
        let active = source_cell(&app, &terminal, 0).bg;
        click_button(&mut app, SearchAction::Replace);
        let terminal = draw(&mut app, 80, 24);
        assert_eq!(source_cell(&app, &terminal, 0).bg, ordinary);
        assert_eq!(source_cell(&app, &terminal, 4).bg, active);
        assert_eq!(app.search.matches, vec![4..7]);
        click_button(&mut app, SearchAction::Close);
        key(&mut app, KeyCode::Char('z'), KeyModifiers::CONTROL);
        search(&mut app, "cat", true);
        let terminal = draw(&mut app, 80, 24);
        assert_eq!(app.search.matches.len(), 2);
        assert_ne!(source_cell(&app, &terminal, 4).bg, ordinary);
        key(&mut app, KeyCode::Char('a'), KeyModifiers::CONTROL);
        app.handle_event(Event::Paste("plain".into()));
        let terminal = draw(&mut app, 80, 24);
        assert_eq!(source_cell(&app, &terminal, 0).bg, ordinary);
        assert_eq!(source_cell(&app, &terminal, 4).bg, ordinary);
        assert_eq!(source_cell(&app, &terminal, 8).bg, active);
        key(&mut app, KeyCode::Char('z'), KeyModifiers::CONTROL);
        let terminal = draw(&mut app, 80, 24);
        assert_eq!(app.search.matches.len(), 2);
        assert_ne!(source_cell(&app, &terminal, 4).bg, ordinary);
        key(&mut app, KeyCode::Char('a'), KeyModifiers::CONTROL);
        app.handle_event(Event::Paste("missing".into()));
        let terminal = draw(&mut app, 80, 24);
        assert!(app.search.matches.is_empty());
        // Without matches, only the retained selection keeps a surface.
        for offset in [0, 4, 8] {
            let expected = if app.document.selection().range().contains(&offset) {
                palette().selection
            } else {
                ordinary
            };
            assert_eq!(source_cell(&app, &terminal, offset).bg, expected);
        }
        assert_eq!(app.document.text(), "cat cat plain");
    }

    #[test]
    fn wheel_over_document_inspects_passive_matches_and_next_restores_active_follow() {
        let source = (0..40)
            .map(|index| format!("cat {index}\n\n"))
            .collect::<String>();
        let mut app = App::new(source.clone(), None, true);
        search(&mut app, "cat", false);
        draw(&mut app, 50, 20);
        let selection = app.document.selection();
        let x = app.viewport.x;
        let y = app.viewport.y;
        for _ in 0..4 {
            pointer(
                &mut app,
                MouseEventKind::ScrollDown,
                x,
                y,
                KeyModifiers::NONE,
            );
        }
        let terminal = draw(&mut app, 50, 20);
        assert!(app.scroll > app.caret_position().0);
        assert_eq!(app.document.selection(), selection);
        let visible = app
            .search
            .matches
            .iter()
            .find(|range| {
                let row = app.projection.cursor(range.start).0;
                row >= app.scroll && row < app.scroll + usize::from(app.viewport.height)
            })
            .unwrap()
            .start;
        assert_eq!(source_cell(&app, &terminal, visible).bg, palette().search);
        let scroll = app.scroll;
        let field = app.search_geometry.fields[0].area;
        pointer(
            &mut app,
            MouseEventKind::ScrollDown,
            field.x + 5,
            field.y,
            KeyModifiers::NONE,
        );
        assert_eq!(app.scroll, scroll);
        key(&mut app, KeyCode::F(3), KeyModifiers::NONE);
        let terminal = draw(&mut app, 50, 20);
        assert!(
            app.caret_position().0 >= app.scroll
                && app.caret_position().0 < app.scroll + usize::from(app.viewport.height)
        );
        assert_eq!(
            source_cell(&app, &terminal, app.document.selection().range().start).bg,
            palette().search_active
        );
        assert_eq!(app.document.text(), source);
        assert!(!app.document.is_dirty());
    }

    #[test]
    fn editor_slice_contains_search_cursor_and_document_clicks() {
        let text = "intro\n\n- [ ] task cat\n\ncat cat";
        let mut app = App::new(text.into(), None, true);
        let area = Rect::new(26, 0, 94, 36);
        let mut terminal = Terminal::new(TestBackend::new(120, 36)).unwrap();
        let render = |app: &mut App, terminal: &mut Terminal<TestBackend>| {
            terminal
                .draw(|frame| {
                    frame.render_widget(
                        Block::default().style(Style::default().bg(Color::Magenta)),
                        frame.area(),
                    );
                    app.draw_in(frame, area, true);
                })
                .unwrap();
        };
        render(&mut app, &mut terminal);
        assert_eq!(app.viewport.width, 88);
        assert_eq!(app.viewport.x, 29);
        assert_eq!(terminal.backend().buffer()[(25, 20)].bg, Color::Magenta);
        assert_eq!(
            terminal.backend().buffer()[(26, 20)].bg,
            palette().background
        );
        click(&mut app, text.find('[').unwrap(), true);
        assert!(app.document.text().contains("[x]"));
        key(&mut app, KeyCode::Char('z'), KeyModifiers::CONTROL);
        search(&mut app, "cat", true);
        render(&mut app, &mut terminal);
        for field in &app.search_geometry.fields {
            assert_eq!(field.area.intersection(area), field.area);
        }
        for button in &app.search_geometry.buttons {
            assert_eq!(button.area.intersection(area), button.area);
        }
        let cursor = terminal.get_cursor_position().unwrap();
        assert!(app.search_geometry.fields[0].area.contains(cursor));
        assert_eq!(terminal.backend().buffer()[(25, 35)].bg, Color::Magenta);
        click_button(&mut app, SearchAction::Next);
        assert_eq!(
            app.document.selection().range(),
            text.rfind("cat cat").unwrap()..text.rfind("cat cat").unwrap() + 3
        );
        assert_eq!(app.document.text(), text);
    }

    #[test]
    fn source_jump_clears_transient_state_and_follows_a_grapheme_boundary() {
        let text = format!("intro\n{}界e\u{301} target", "line\n".repeat(60));
        let mut app = App::new(text.clone(), None, true);
        search(&mut app, "line", true);
        app.preferred_column = Some(12);
        app.dragging = true;
        app.anchor_screen_row = Some(3);
        let target = text.find('界').unwrap();
        app.jump_to_source(target + 1);
        draw(&mut app, 80, 24);
        assert_eq!(app.document.selection(), Selection::caret(target));
        assert_eq!(app.overlay, Overlay::None);
        assert!(app.search.query.text().is_empty());
        assert!(!app.dragging);
        assert!(app.preferred_column.is_none());
        assert!(app.anchor_screen_row.is_none());
        assert!(app.caret_position().0 >= app.scroll);
        assert!(app.caret_position().0 < app.scroll + usize::from(app.viewport.height));
        app.jump_to_source(usize::MAX);
        assert_eq!(app.document.selection(), Selection::caret(text.len()));
        assert_eq!(app.document.text(), text);
        assert!(!app.document.is_dirty());
    }

    #[test]
    fn source_jumps_land_a_third_of_the_way_down() {
        let filler = "A paragraph.\n\n".repeat(40);
        let text = format!("# Top\n\n{filler}## Middle\n\n{filler}## End\n\nlast\n");
        let mut app = App::new(text.clone(), None, true);
        draw(&mut app, 80, 24);
        let height = usize::from(app.viewport.height);
        let reading = height / 3;
        let middle = text.find("## Middle").unwrap();
        app.jump_to_source(middle);
        draw(&mut app, 80, 24);
        assert_eq!(app.caret_position().0 - app.scroll, reading);
        // A target already on screen moves to the same place.
        let visible = middle + "## Middle\n\n".len() + "A paragraph.\n\n".len() * 5;
        assert!(app.projection.cursor(visible).0 < app.scroll + height);
        app.jump_to_source(visible);
        draw(&mut app, 80, 24);
        assert_eq!(app.caret_position().0 - app.scroll, reading);
        // Ordinary movement still scrolls only as far as it must.
        let scroll = app.scroll;
        key(&mut app, KeyCode::Down, KeyModifiers::NONE);
        draw(&mut app, 80, 24);
        assert_eq!(app.scroll, scroll);
        // The document's end stays at the bottom rather than rising above it.
        app.jump_to_source(text.find("## End").unwrap());
        draw(&mut app, 80, 24);
        assert_eq!(app.scroll, app.projection.row_count() - height);
        assert!(app.caret_position().0 - app.scroll > reading);
        app.jump_to_source(text.find("A paragraph").unwrap());
        draw(&mut app, 80, 24);
        assert_eq!(app.scroll, 0);
        assert_eq!(app.document.text(), text);
    }

    #[test]
    fn theme_switch_rebuilds_markdown_without_touching_selection_or_history() {
        let text = "intro\n\n# Heading\n\nA [link](target) and `code`.";
        let mut app = App::new(text.into(), None, true);
        app.document
            .set_selection(Selection { anchor: 3, head: 1 })
            .unwrap();
        let selection = app.document.selection();
        for theme in [Theme::Light, Theme::Dark] {
            app.set_theme(theme);
            let terminal = draw(&mut app, 120, 36);
            assert_eq!(
                terminal.backend().buffer()[(0, 20)].bg,
                theme.palette().background
            );
            assert_eq!(
                source_cell(&app, &terminal, text.find("Heading").unwrap()).fg,
                theme.palette().headings[0]
            );
            assert_eq!(
                source_cell(&app, &terminal, text.find("link").unwrap()).fg,
                theme.palette().link
            );
            assert_eq!(
                source_cell(&app, &terminal, text.find("code").unwrap()).fg,
                theme.palette().code
            );
            assert_eq!(app.document.selection(), selection);
            assert_eq!(app.document.text(), text);
            assert!(!app.document.can_undo());
        }
    }

    #[test]
    fn offset_slice_survives_tiny_layouts_and_ignores_other_panes_wheel() {
        for width in [0, 1, 2, 8, 12, 42, 94, 134] {
            for height in [0, 1, 2, 4, 8, 24, 45] {
                let mut app = App::new("first\ncat cat\n".repeat(20), None, true);
                let mut terminal =
                    Terminal::new(TestBackend::new(width + 26, height.max(1))).unwrap();
                let area = Rect::new(26, 0, width, height);
                for replace in [false, true] {
                    search(&mut app, "cat", replace);
                    terminal
                        .draw(|frame| app.draw_in(frame, area, true))
                        .unwrap();
                    let geometry = &app.search_geometry;
                    for field in &geometry.fields {
                        assert_eq!(field.area.intersection(area), field.area);
                    }
                    for button in &geometry.buttons {
                        assert_eq!(button.area.intersection(area), button.area);
                    }
                }
                app.deactivate();
                let scroll = app.scroll;
                app.handle_event(Event::Mouse(MouseEvent {
                    kind: MouseEventKind::ScrollDown,
                    column: 10,
                    row: 3,
                    modifiers: KeyModifiers::NONE,
                }));
                assert_eq!(app.scroll, scroll);
            }
        }
    }

    #[test]
    fn command_line_open_uses_browser_text_and_size_guards() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("binary.md");
        std::fs::write(&path, "before\0after").unwrap();
        assert!(
            matches!(App::open(Some(path)), Err(error) if error.kind() == io::ErrorKind::InvalidData)
        );
        let path = dir.path().join("large.md");
        std::fs::File::create(&path)
            .unwrap()
            .set_len(8 * 1024 * 1024 + 1)
            .unwrap();
        assert!(
            matches!(App::open(Some(path)), Err(error) if error.to_string().contains("8") || error.to_string().contains("limit"))
        );
        assert!(App::open(None).unwrap().is_markdown());
        let path = dir.path().join("plain.txt");
        std::fs::write(&path, "text\r\n").unwrap();
        let app = App::open(Some(path)).unwrap();
        assert!(!app.is_markdown());
        assert_eq!(app.document.text(), "text\r\n");
    }

    #[test]
    fn modal_overlay_can_be_redrawn_above_workspace_chrome() {
        let mut app = App::new("source".into(), None, true);
        assert!(!app.has_modal());
        search(&mut app, "source", false);
        assert!(!app.has_modal());
        key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
        key(&mut app, KeyCode::F(1), KeyModifiers::NONE);
        assert!(app.has_modal());
        let mut terminal = Terminal::new(TestBackend::new(120, 36)).unwrap();
        terminal
            .draw(|frame| {
                app.draw_in(frame, Rect::new(26, 0, 94, 36), false);
                frame.render_widget(
                    Block::default().style(Style::default().bg(Color::Magenta)),
                    Rect::new(0, 0, 26, 36),
                );
                app.draw_overlay(frame);
            })
            .unwrap();
        // The modal straddles the sidebar boundary and must win at that cell.
        assert_eq!(terminal.backend().buffer()[(23, 9)].bg, palette().chrome);
        key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
        key(&mut app, KeyCode::F(4), KeyModifiers::NONE);
        assert!(app.has_modal());
    }
}

#[cfg(test)]
#[path = "app_keys_tests.rs"]
mod key_tests;
