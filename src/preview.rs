//! A look into a file beside a list of files or matches: an excerpt with line
//! numbers, syntax colors, and the matched line and words marked.
//!
//! The view that owns one calls
//!
//! - `show(path, line, query)` whenever the selection or the query changes,
//!   as often as it likes. `line` counts from 1 and is centered and marked;
//!   `None` starts at the top. `query` is highlighted as the text search
//!   matches it; pass `""` for none. The path must open as it is.
//! - `draw(frame, area)` to fill `area` with it,
//! - `scroll(rows)` to move it, down when positive,
//! - `tick()` between events; `true` asks for a new frame. While `busy()` is
//!   true a file is on its way, and ticking every 10 to 20 ms shows it at once.
//!
//! None of these touches the disk. One thread reads whichever file was asked
//! for last, and the few files looked at most recently are kept, so moving
//! through a list is never slower than drawing it. A file already on screen is
//! read again when it changes. Until the next file is there the previous one
//! stays, which keeps a held arrow key from blinking.
use crate::{
    file_io::Fingerprint,
    needle::{Needle, lead_in},
    peek::{self, Refusal},
    projection::{code_styles, safe_text},
    syntax::{Highlighter, Language, Token},
    theme::{dim, document_style, found, palette},
};
use ratatui::{
    Frame,
    buffer::Buffer,
    layout::Rect,
    style::{Modifier, Style},
    widgets::Clear,
};
use std::{
    borrow::Cow,
    ops::Range,
    path::{Path, PathBuf},
    slice::from_ref,
    sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, mpsc},
    thread,
    time::{Duration, Instant},
};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

/// Files kept after they were looked at, and the memory they may take.
const KEPT_FILES: usize = 12;
const KEPT_BYTES: usize = 24 * 1024 * 1024;
/// A file slower than this gives up the previous one's place on screen.
const PATIENCE: Duration = Duration::from_millis(200);
/// How often a file on screen is compared with the one on disk.
const RECHECK: Duration = Duration::from_secs(2);
/// A thread that left a request waiting this long is stuck on a dead disk.
const STUCK: Duration = Duration::from_secs(1);
/// Threads that may be stuck at once before no more are started.
const MAX_THREADS: usize = 4;
/// At most this much of one line is laid out, around the match if it has one.
const LINE_BYTES: usize = 4 * 1024;
/// Rows holding more text than this, as in minified files, stay uncolored.
const COLOR_BYTES: usize = 256 * 1024;
/// Text narrower than this is worth more than line numbers.
const MIN_TEXT: usize = 16;

pub struct Preview {
    reader: Reader,
    /// Files read so far, the most recently shown last.
    kept: Vec<Kept>,
    /// What is on screen.
    view: Option<View>,
    /// What was asked for, while its file is being read.
    next: Option<View>,
    /// When `next` was asked for, and whether that was said on screen.
    since: Instant,
    said: bool,
}

struct Kept {
    path: PathBuf,
    /// The version read; `None` for a file with nothing to show.
    stamp: Option<Fingerprint>,
    content: Result<Text, Refusal>,
}

impl Preview {
    pub fn new() -> Self {
        Self {
            reader: Reader::new(),
            kept: Vec::new(),
            view: None,
            next: None,
            since: Instant::now(),
            said: false,
        }
    }

    pub fn show(&mut self, path: &Path, line: Option<usize>, query: &str) {
        if let Some(view) = self.next.as_mut().or(self.view.as_mut())
            && view.path == path
            && view.line == line
        {
            view.look_for(query);
            return;
        }
        let mut view = View::new(path, line);
        view.look_for(query);
        self.next = Some(view);
        self.since = Instant::now();
        self.said = false;
        self.ask();
    }

    /// Show nothing.
    pub fn clear(&mut self) {
        self.view = None;
        self.next = None;
    }

    pub fn scroll(&mut self, rows: isize) {
        if let Some(view) = self.next.as_mut().or(self.view.as_mut()) {
            view.scroll = view.scroll.saturating_add(rows);
        }
    }

    /// Whether a file is on its way. One that takes too long still arrives,
    /// but is no longer worth hurrying for.
    pub fn busy(&self) -> bool {
        self.pending() && self.since.elapsed() < Duration::from_secs(5)
    }

    fn pending(&self) -> bool {
        let next = self.next.as_ref();
        next.is_some_and(|next| self.find(&next.path).is_none())
    }

    pub fn tick(&mut self) -> bool {
        let mut changed = false;
        while let Some(reply) = self.reader.reply() {
            changed |= self.keep(reply);
        }
        if self.next.is_some() && !self.said && self.since.elapsed() >= PATIENCE {
            self.said = true;
            changed = true;
        }
        if self.reader.idle_for(RECHECK) && (self.next.is_some() || self.view.is_some()) {
            self.ask();
        }
        self.reader.replace_if_stuck();
        changed
    }

    pub fn draw(&mut self, frame: &mut Frame, area: Rect) {
        frame.render_widget(Clear, area);
        let buffer = frame.buffer_mut();
        buffer.set_style(area, document_style());
        if area.is_empty() {
            return;
        }
        if let Some(next) = &self.next
            && let Some(at) = self.find(&next.path)
        {
            // The most recently shown file is the last to be dropped.
            let kept = self.kept.remove(at);
            self.kept.push(kept);
            self.view = self.next.take();
        }
        if self.next.is_some() && self.since.elapsed() >= PATIENCE {
            return note(buffer, area, "Reading…");
        }
        let Some(view) = &mut self.view else {
            return;
        };
        let Some(kept) = self.kept.iter_mut().find(|kept| kept.path == view.path) else {
            return;
        };
        match &mut kept.content {
            Ok(text) if text.source.is_empty() => note(buffer, area, "Empty file"),
            Ok(text) => text.draw(view, buffer, area),
            Err(refusal) => note(buffer, area, refusal.note()),
        }
    }

    fn find(&self, path: &Path) -> Option<usize> {
        self.kept.iter().position(|kept| kept.path == path)
    }

    /// Have the file that is wanted read, or compared with the one kept.
    fn ask(&mut self) {
        let Some(view) = self.next.as_ref().or(self.view.as_ref()) else {
            return;
        };
        let stamp = self
            .find(&view.path)
            .and_then(|at| self.kept[at].stamp.clone());
        self.reader.ask(&view.path, stamp);
    }

    /// Take a file that was read. Whether what is on screen changes with it.
    fn keep(&mut self, reply: Reply) -> bool {
        let Some((stamp, content)) = reply.fresh else {
            return false;
        };
        let kept = Kept {
            path: reply.path,
            stamp,
            content,
        };
        let wanted = |view: &Option<View>| view.as_ref().is_some_and(|v| v.path == kept.path);
        let (next, view) = (wanted(&self.next), wanted(&self.view));
        let mut changed = next || view;
        if let Some(at) = self.find(&kept.path) {
            if let (Err(old), Err(new)) = (&self.kept[at].content, &kept.content) {
                changed &= old != new;
            }
            self.kept[at] = kept;
        } else {
            self.kept.push(kept);
        }
        if view && let Some(view) = &mut self.view {
            view.reread();
        }
        while self.kept.len() > 1
            && (self.kept.len() > KEPT_FILES
                || self.kept.iter().map(Kept::bytes).sum::<usize>() > KEPT_BYTES)
        {
            let showing = |kept: &Kept| {
                [&self.next, &self.view]
                    .into_iter()
                    .flatten()
                    .any(|view| view.path == kept.path)
            };
            let Some(at) = self.kept.iter().position(|kept| !showing(kept)) else {
                break;
            };
            self.kept.remove(at);
        }
        changed
    }
}

impl Kept {
    fn bytes(&self) -> usize {
        self.content.as_ref().map_or(0, |text| {
            text.source.len() + text.starts.len() * size_of::<u32>()
        })
    }
}

/// A few quiet words in place of text.
fn note(buffer: &mut Buffer, area: Rect, text: &str) {
    let text = crate::ui::clipped(&safe_text(text), usize::from(area.width));
    let x = area.x + (area.width - text.width() as u16) / 2;
    let style = dim();
    buffer.set_string(x, area.y + (area.height - 1) / 3, text, style);
}

/// A place in a file, and where on it the screen is.
struct View {
    path: PathBuf,
    line: Option<usize>,
    query: String,
    needle: Option<Needle>,
    /// The first match on `line`, once looked for.
    focus: Option<Option<Range<usize>>>,
    /// The first screen row, once drawn.
    top: Option<Spot>,
    /// Rows to move by at the next draw, when the width is known.
    scroll: isize,
    /// Whether the user moved it, so it no longer follows `line`.
    moved: bool,
    size: (u16, u16),
}

/// A screen row: a zero-based line, and a row of it when it wraps.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
struct Spot {
    line: usize,
    row: usize,
}

impl View {
    fn new(path: &Path, line: Option<usize>) -> Self {
        Self {
            path: path.to_owned(),
            line,
            query: String::new(),
            needle: None,
            focus: None,
            top: None,
            scroll: 0,
            moved: false,
            size: (0, 0),
        }
    }

    fn look_for(&mut self, query: &str) {
        if self.query != query {
            self.query = query.to_owned();
            self.needle = Needle::new(query);
            self.reread();
        }
    }

    /// The text or the query is new: find the match again.
    fn reread(&mut self) {
        self.focus = None;
        if !self.moved {
            self.top = None;
        }
    }
}

/// A file's text, ready to draw from any line.
struct Text {
    source: String,
    /// Where each line begins, after a byte order mark. An empty line after
    /// the final line ending is left out.
    starts: Vec<u32>,
    highlighter: Option<Highlighter>,
    /// Prose wraps; code is cut off at the edge and keeps its shape.
    wrap: bool,
    /// The colors last drawn, and the part of the source they are for.
    colors: (Range<usize>, Vec<(Range<usize>, Token)>),
}

/// Part of a line on one screen row, and whether text before or after it on
/// the same line was left out.
#[derive(Debug, PartialEq, Eq)]
struct Row {
    range: Range<usize>,
    before: bool,
    after: bool,
}

impl Text {
    /// `None` when `abandoned` says that nobody waits for it any longer.
    fn new(source: String, path: &Path, abandoned: impl Fn() -> bool) -> Option<Self> {
        let first = if source.starts_with('\u{feff}') { 3 } else { 0 };
        let bytes = source.as_bytes();
        let mut starts = vec![first as u32];
        for at in memchr::memchr2_iter(b'\n', b'\r', bytes) {
            if bytes[at] == b'\n' || bytes.get(at + 1) != Some(&b'\n') {
                starts.push(at as u32 + 1);
            }
        }
        if starts.len() > 1 && starts.last() == Some(&(source.len() as u32)) {
            starts.pop();
        }
        let language = Language::for_path(path);
        // Lexing once from the top saves the lexer's state along the way, so
        // that drawing any part later costs only that part.
        let mut highlighter = language.map(Highlighter::new);
        if let Some(highlighter) = &mut highlighter {
            let whole = first..source.len();
            let mut line = 0;
            while let Some(&start) = starts.get(line) {
                if abandoned() {
                    return None;
                }
                let at = start as usize;
                highlighter.window(&source, from_ref(&whole), 0, 0, at, at + 1);
                line = starts
                    .partition_point(|next| *next < start + 64 * 1024)
                    .max(line + 1);
            }
        }
        Some(Self {
            starts,
            wrap: language.is_none_or(Language::is_prose),
            highlighter,
            colors: (0..0, Vec::new()),
            source,
        })
    }

    /// Zero-based `line` without its ending.
    fn line(&self, line: usize) -> Range<usize> {
        let start = self.starts[line] as usize;
        let end = match self.starts.get(line + 1) {
            Some(next) => *next as usize,
            None => self.source.len(),
        };
        let text = &self.source[start..end];
        let text = text.strip_suffix('\n').unwrap_or(text);
        start..start + text.strip_suffix('\r').unwrap_or(text).len()
    }

    /// `line` as screen rows. Where `focus` would be out of sight, the row
    /// begins shortly before it instead.
    fn rows(&self, line: usize, width: usize, focus: Option<&Range<usize>>) -> Vec<Row> {
        let line = self.line(line);
        let mut start = line.start;
        if let Some(focus) = focus {
            let far = focus.start - line.start > LINE_BYTES / 2;
            if self.wrap {
                if far {
                    start = floor(&self.source, focus.start - LINE_BYTES / 4);
                }
            } else if far || columns(&self.source[line.start..focus.end]) > width {
                start = floor(&self.source, focus.start.saturating_sub(LINE_BYTES / 2));
                start = start.max(line.start);
                let room = width.saturating_sub(1 + columns(&self.source[focus.clone()]));
                // What follows the match gets the rest of the row, if it needs it.
                let after = floor(&self.source, line.end.min(focus.end + LINE_BYTES));
                let after = columns(&self.source[focus.end..after]);
                let room = room.saturating_sub(after).max(room.min(width / 3));
                let before = &self.source[start..focus.start];
                start += lead_in(before, room, |text| cell(text, 0).1);
            }
        }
        let end = floor(&self.source, line.end.min(start + LINE_BYTES));
        let mut rows: Vec<Row> = if self.wrap {
            wrapped(&self.source[start..end], width)
                .into_iter()
                .map(|range| Row {
                    range: start + range.start..start + range.end,
                    before: false,
                    after: false,
                })
                .collect()
        } else {
            vec![Row {
                range: start..end,
                before: false,
                after: false,
            }]
        };
        rows[0].before = start > line.start;
        rows.last_mut().expect("a line has a row").after = end < line.end;
        rows
    }

    fn draw(&mut self, view: &mut View, buffer: &mut Buffer, area: Rect) {
        let colors = palette();
        let digits = self.starts.len().to_string().len().max(4);
        let gutter = match digits + 2 {
            gutter if usize::from(area.width) >= gutter + MIN_TEXT => gutter,
            _ => 0,
        };
        let width = usize::from(area.width) - gutter;
        let height = usize::from(area.height);
        let last = self.starts.len() - 1;
        let target = view.line.map(|line| line.saturating_sub(1).min(last));
        if view.size != (area.width, area.height) {
            view.size = (area.width, area.height);
            if !view.moved {
                view.top = None;
            }
        }
        let focus = view.focus.get_or_insert_with(|| {
            let line = self.line(target?);
            let text = &self.source[..line.end];
            view.needle.as_ref()?.matches(text, line.start).next()
        });
        let rows = |line: usize| {
            let focus = focus.as_ref().filter(|_| target == Some(line));
            self.rows(line, width, focus)
        };
        let mut top = match (view.top, target) {
            (Some(top), _) => top,
            (None, Some(line)) => {
                let row = focus.as_ref().map_or(0, |focus| {
                    let after = |row: &Row| row.range.start <= focus.start;
                    rows(line).iter().rposition(after).unwrap_or(0)
                });
                shifted(Spot { line, row }, -((height / 2) as isize), last, &rows)
            }
            (None, None) => Spot::default(),
        };
        top.line = top.line.min(last);
        top.row = top.row.min(rows(top.line).len() - 1);
        // The last page stays full where the file is long enough.
        let end = Spot {
            line: last,
            row: rows(last).len() - 1,
        };
        let bottom = shifted(end, 1 - height as isize, last, &rows);
        let scroll = std::mem::take(&mut view.scroll);
        view.moved |= scroll != 0;
        top = shifted(top, scroll, last, &rows).min(bottom);
        view.top = Some(top);

        let mut visible = Vec::with_capacity(height);
        for line in top.line..=last {
            let skipped = if line == top.line { top.row } else { 0 };
            for (index, row) in rows(line).into_iter().enumerate().skip(skipped) {
                visible.push((line, index, row));
            }
            if visible.len() >= height {
                break;
            }
        }
        visible.truncate(height);
        let end = visible.last().map_or(top.line, |(line, _, _)| *line);
        let styles = self.styles(top.line, end);

        for (y, (line, index, row)) in (area.y..).zip(visible) {
            let marked = target == Some(line);
            let mut base = document_style();
            if marked {
                base = base.bg(colors.cursorline);
                buffer.set_style(Rect::new(area.x, y, area.width, 1), base);
            }
            if gutter > 0 && index == 0 {
                let style = if marked {
                    base.fg(colors.foreground).add_modifier(Modifier::BOLD)
                } else if target.is_some() {
                    base.fg(colors.muted)
                } else {
                    base.fg(colors.faint)
                };
                buffer.set_string(area.x, y, format!("{:>digits$}", line + 1), style);
            }
            let matches = self.matches(view.needle.as_ref(), line, &row.range);
            let area = Rect::new(area.x + gutter as u16, y, width as u16, 1);
            // The line the list points at is the one that stands out.
            let mark = found(base, marked);
            self.draw_row(buffer, area, &row, base, &styles, (&matches, mark));
        }
    }

    /// Matches on `line` that may show in `row`.
    fn matches(
        &self,
        needle: Option<&Needle>,
        line: usize,
        row: &Range<usize>,
    ) -> Vec<Range<usize>> {
        let Some(needle) = needle else {
            return Vec::new();
        };
        let line = self.line(line);
        let from = floor(&self.source, row.start.saturating_sub(LINE_BYTES)).max(line.start);
        let end = floor(&self.source, line.end.min(row.end + LINE_BYTES));
        needle.matches(&self.source[..end], from).collect()
    }

    fn draw_row(
        &self,
        buffer: &mut Buffer,
        area: Rect,
        row: &Row,
        base: Style,
        styles: &[(Range<usize>, Style)],
        (matches, mark): (&[Range<usize>], Style),
    ) {
        let width = usize::from(area.width);
        let mut column = 0;
        let cut = base.fg(palette().muted);
        if row.before {
            buffer.set_string(area.x, area.y, "…", cut);
            column = 1;
        }
        for (at, grapheme) in self.source[row.range.clone()].grapheme_indices(true) {
            let start = row.range.start + at;
            let (shown, cells) = cell(grapheme, column);
            if column + cells > width {
                return;
            }
            let near = styles.partition_point(|(range, _)| range.end <= start);
            let mut style = match styles.get(near) {
                Some((range, style)) if range.start <= start => base.patch(*style),
                _ => base,
            };
            let near = matches.partition_point(|range| range.end <= start);
            if matches.get(near).is_some_and(|range| range.start <= start) {
                style = mark;
            }
            let x = area.x + column as u16;
            buffer.set_stringn(x, area.y, shown, cells, style);
            column += cells;
        }
        if row.after && column < width {
            buffer.set_string(area.x + column as u16, area.y, "…", cut);
        }
    }

    /// Token colors for these lines. The lexer takes no less than a line.
    fn styles(&mut self, first: usize, last: usize) -> Vec<(Range<usize>, Style)> {
        let range = self.line(first).start..self.line(last).end;
        let Some(highlighter) = &mut self.highlighter else {
            return Vec::new();
        };
        if range.len() > COLOR_BYTES {
            return Vec::new();
        }
        if self.colors.0 != range {
            let whole = self.starts[0] as usize..self.source.len();
            let tokens = highlighter.window(&self.source, &[whole], 0, 0, range.start, range.end);
            self.colors = (range, tokens);
        }
        code_styles(self.colors.1.clone())
    }
}

/// `from` moved by `by` screen rows, no further than the first and last line.
fn shifted(from: Spot, by: isize, last: usize, rows: &impl Fn(usize) -> Vec<Row>) -> Spot {
    let Spot { mut line, mut row } = from;
    let mut left = by.unsigned_abs();
    if by < 0 {
        while left > row {
            if line == 0 {
                return Spot::default();
            }
            left -= row + 1;
            line -= 1;
            row = rows(line).len() - 1;
        }
        row -= left;
    } else if left > 0 {
        let mut below = rows(line).len() - 1 - row;
        while left > below {
            if line == last {
                return Spot {
                    line,
                    row: row + below,
                };
            }
            left -= below + 1;
            line += 1;
            row = 0;
            below = rows(line).len() - 1;
        }
        row += left;
    }
    Spot { line, row }
}

/// Break `text` into rows of at most `width` cells, after spaces where
/// possible. A space that does not fit hangs past the edge.
fn wrapped(text: &str, width: usize) -> Vec<Range<usize>> {
    let mut rows = Vec::new();
    let (mut start, mut column, mut word) = (0, 0, 0);
    for (at, grapheme) in text.grapheme_indices(true) {
        let cells = cell(grapheme, column).1;
        let space = matches!(grapheme, " " | "\t");
        if column + cells > width && column > 0 && !space {
            let cut = if word > start { word } else { at };
            rows.push(start..cut);
            start = cut;
            column = columns(&text[cut..at]);
        }
        column += cells;
        if space {
            word = at + grapheme.len();
        }
    }
    rows.push(start..text.len());
    rows
}

/// Cells `text` takes from the start of a row.
fn columns(text: &str) -> usize {
    text.graphemes(true)
        .fold(0, |column, grapheme| column + cell(grapheme, column).1)
}

/// What stands on screen for one character at `column`, and its width: tabs
/// as spaces, and anything a terminal would act on or hide made visible.
fn cell(grapheme: &str, column: usize) -> (Cow<'_, str>, usize) {
    if let [b' '..=b'~'] = grapheme.as_bytes() {
        return (Cow::Borrowed(grapheme), 1);
    }
    if grapheme == "\t" {
        let tab = pica::editing::tab_width();
        let cells = tab - column % tab;
        return (Cow::Borrowed(&"        "[..cells]), cells);
    }
    // No writing system stacks this many marks on one character.
    if grapheme.len() > 64 {
        return (Cow::Borrowed("�"), 1);
    }
    let shown = safe_text(grapheme);
    match shown.width() {
        0 => (Cow::Owned(format!("◌{shown}")), 1),
        cells => (Cow::Owned(shown), cells),
    }
}

/// The nearest character boundary at or before `at`.
fn floor(text: &str, at: usize) -> usize {
    (0..=at.min(text.len()))
        .rev()
        .find(|&at| text.is_char_boundary(at))
        .unwrap_or(0)
}

/// Reads files on a thread of its own, always the one asked for last.
struct Reader {
    /// `None` until something is asked for.
    slot: Option<Arc<Slot>>,
    replies: mpsc::Receiver<Reply>,
    sender: mpsc::Sender<Reply>,
    /// The file asked for and not answered yet.
    waiting: Option<PathBuf>,
    asked: Instant,
    /// Held by every running thread, to count them.
    threads: Arc<()>,
}

struct Request {
    path: PathBuf,
    /// The version already here, which needs no reading.
    known: Option<Fingerprint>,
}

struct Reply {
    path: PathBuf,
    /// `None` when the known version is still the one on disk.
    fresh: Option<(Option<Fingerprint>, Result<Text, Refusal>)>,
}

#[derive(Default)]
struct Slot {
    state: Mutex<(Option<Request>, bool)>,
    changed: Condvar,
}

impl Slot {
    /// The next request, and whether the thread should end.
    fn state(&self) -> MutexGuard<'_, (Option<Request>, bool)> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn put(&self, request: Request) {
        self.state().0 = Some(request);
        self.changed.notify_one();
    }

    fn close(&self) -> Option<Request> {
        let mut state = self.state();
        state.1 = true;
        self.changed.notify_one();
        state.0.take()
    }

    /// Wait for a request; `None` once closed.
    fn take(&self) -> Option<Request> {
        let mut state = self.state();
        loop {
            if state.1 {
                return None;
            }
            if let Some(request) = state.0.take() {
                return Some(request);
            }
            state = self
                .changed
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// Whether something else is wanted by now.
    fn superseded(&self) -> bool {
        let state = self.state();
        state.1 || state.0.is_some()
    }
}

impl Reader {
    fn new() -> Self {
        let (sender, replies) = mpsc::channel();
        Self {
            slot: None,
            replies,
            sender,
            waiting: None,
            asked: Instant::now(),
            threads: Arc::new(()),
        }
    }

    fn ask(&mut self, path: &Path, known: Option<Fingerprint>) {
        if self.waiting.as_deref() == Some(path) {
            return;
        }
        self.waiting = Some(path.to_owned());
        self.asked = Instant::now();
        let request = Request {
            path: path.to_owned(),
            known,
        };
        match &self.slot {
            Some(slot) => slot.put(request),
            None => self.start(request),
        }
    }

    fn start(&mut self, request: Request) {
        let slot = Arc::new(Slot::default());
        slot.put(request);
        let (theirs, sender, running) = (slot.clone(), self.sender.clone(), self.threads.clone());
        let work = move || {
            let _running = running;
            while let Some(request) = theirs.take() {
                if let Some(reply) = read(request, || theirs.superseded())
                    && sender.send(reply).is_err()
                {
                    break;
                }
            }
        };
        // Without a thread the file is asked for again at the next check.
        self.slot = thread::Builder::new()
            .name("preview".into())
            .spawn(work)
            .is_ok()
            .then_some(slot);
    }

    fn reply(&mut self) -> Option<Reply> {
        let reply = self.replies.try_recv().ok()?;
        if self.waiting.as_ref() == Some(&reply.path) {
            self.waiting = None;
        }
        Some(reply)
    }

    /// Whether nothing is being read and nothing was asked for this long.
    fn idle_for(&self, time: Duration) -> bool {
        (self.waiting.is_none() || self.slot.is_none()) && self.asked.elapsed() >= time
    }

    /// A request nobody took means the thread hangs in an earlier read, as on
    /// a network disk that went away. Leave it there and go on with another.
    fn replace_if_stuck(&mut self) {
        if self.waiting.is_none()
            || self.asked.elapsed() < STUCK
            || Arc::strong_count(&self.threads) > MAX_THREADS
        {
            return;
        }
        if let Some(slot) = &self.slot
            && slot.state().0.is_some()
            && let Some(request) = slot.close()
        {
            self.asked = Instant::now();
            self.start(request);
        }
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        if let Some(slot) = &self.slot {
            slot.close();
        }
    }
}

/// `None` when the request was superseded on the way.
fn read(request: Request, superseded: impl Fn() -> bool) -> Option<Reply> {
    let Request { path, known } = request;
    if known.is_some() && peek::stamp(&path).ok() == known {
        return Some(Reply { path, fresh: None });
    }
    let mut bytes = Vec::new();
    let fresh = match peek::read(&path, &mut bytes) {
        Err(refusal) => (None, Err(refusal)),
        Ok(_) if memchr::memchr(0, &bytes).is_some() => (None, Err(Refusal::Binary)),
        Ok(stamp) => match String::from_utf8(bytes) {
            Err(_) => (None, Err(Refusal::Encoding)),
            Ok(source) => (Some(stamp), Ok(Text::new(source, &path, superseded)?)),
        },
    };
    Some(Reply {
        path,
        fresh: Some(fresh),
    })
}

#[cfg(test)]
#[path = "preview_tests.rs"]
mod tests;
