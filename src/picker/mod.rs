//! Going to a file, or to text, anywhere in the project: one view over the
//! whole window, with a list on the left and a look into the chosen file on
//! the right. Nothing here waits for the disk. Files, and what is in them,
//! arrive from other threads, and `tick` takes them in.
mod changes;
mod folder;
mod history;
mod index;
mod listing;
mod order;
mod rank;
mod text;
mod view;

pub use history::History;

use crate::{
    clipboard::Clipboard,
    keys::{self, Field},
    preview::Preview,
    search::FieldMap,
};
use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEventKind};
use folder::Folder;
use listing::{Listing, Making};
use pica::{Document, Selection};
use rank::Query;
use ratatui::layout::Rect;
use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use text::Text;
use unicode_segmentation::UnicodeSegmentation;

/// How long opening the picker may wait for its files. Most projects are
/// listed whole by then, and nobody notices a wait this short.
const FIRST: Duration = Duration::from_millis(25);
/// The same when there is a list from last time to show instead.
const AGAIN: Duration = Duration::from_millis(10);
/// How long Enter waits for a list that has begun to arrive to settle.
const SETTLE: Duration = Duration::from_millis(150);
/// A longer query is a mistake.
const QUERY: usize = 1024;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Files,
    Text,
}

pub enum Action {
    None,
    Close,
    /// Open this file at that place.
    Open(PathBuf, Spot),
}

/// Where in a file to go.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Spot {
    Start,
    /// A line and a column, from 1.
    At(usize, usize),
    /// The first match of a text query on a line.
    Match(usize, String),
}

/// What outlasts one opening of the picker.
#[derive(Default)]
pub struct Memory {
    pub history: History,
    /// The last whole list, to show while a new one is made.
    known: Option<Listing>,
    /// The last text looked for, and the hit last chosen, a file and a line.
    text: String,
    hit: Option<(PathBuf, usize)>,
}

impl Memory {
    pub fn new(history: History) -> Self {
        Self {
            history,
            ..Self::default()
        }
    }

    /// Keep what a closed picker found.
    pub fn keep(&mut self, picker: Picker) {
        if picker.mode == Mode::Text && !picker.query.text().is_empty() {
            self.text = picker.query.text().to_owned();
            self.hit = picker.selected_hit();
        }
        self.known = Some(picker.listing).filter(Listing::complete);
    }
}

/// Where things were last drawn, for the pointer.
#[derive(Default)]
struct Places {
    list: Rect,
    preview: Rect,
    modes: [Rect; 2],
    query: Option<FieldMap>,
}

pub struct Picker {
    mode: Mode,
    query: Document,
    /// The query without the line number it may end in, ready to match.
    wanted: Query,
    /// The line number.
    position: Option<(usize, usize)>,
    listing: Listing,
    /// The list being made anew while the last one is shown.
    newer: Option<Making>,
    /// The file in front of the user.
    current: Option<PathBuf>,
    /// The folder `./` means.
    base: PathBuf,
    /// The folder listed instead, while the query is a path.
    folder: Option<Folder>,
    /// What is listed: places in `listing`, or in `folder`.
    found: Vec<u32>,
    /// What is listed instead when looking for text.
    text: Text,
    /// The row selected, and the first one in sight.
    selected: usize,
    top: usize,
    /// Whether the user chose the selected row, so it stays selected when
    /// the list changes around it.
    chosen: bool,
    /// The hit to go back to once it is found again.
    resume: Option<(PathBuf, usize)>,
    opened: Instant,
    /// When Enter was pressed, if it was too early to tell what it opens.
    entered: Option<Instant>,
    preview: Preview,
    note: Option<String>,
    places: Places,
}

/// The project that a picker opened in `folder` covers: the repository around
/// it, or the folder itself.
pub fn project(folder: &Path) -> PathBuf {
    index::project(folder)
}

impl Picker {
    /// Open on the project at `root`. `base` is the folder relative paths start
    /// from, and `current` the file in front of the user, links resolved. Text
    /// mode begins with `text`, or else with the last text looked for.
    pub fn open(
        mode: Mode,
        root: PathBuf,
        base: PathBuf,
        current: Option<PathBuf>,
        text: Option<String>,
        memory: &mut Memory,
    ) -> Self {
        let opened = memory.history.below(&root, listing::now() / 1000);
        let known = memory.known.take().filter(|known| known.root == root);
        let (listing, newer) = if let Some(mut known) = known {
            let mut newer = Listing::whole(root, opened.clone());
            match newer.done(AGAIN) {
                Some(listing) => (listing, None),
                None => {
                    known.reopened(opened);
                    (known, Some(newer))
                }
            }
        } else {
            let mut listing = Listing::start(root, opened);
            listing.wait(FIRST);
            (listing, None)
        };
        let mut query = Document::new(match mode {
            Mode::Files => String::new(),
            Mode::Text => text.unwrap_or_else(|| memory.text.clone()),
        });
        // Typing replaces it.
        query.select_all();
        let mut picker = Self {
            mode,
            query,
            wanted: Query::new(""),
            position: None,
            listing,
            newer,
            current,
            base,
            folder: None,
            found: vec![],
            text: Text::new(),
            selected: 0,
            top: 0,
            chosen: false,
            resume: None,
            opened: Instant::now(),
            entered: None,
            preview: Preview::new(),
            note: None,
            places: Places::default(),
        };
        picker.search();
        if picker.query.text() == memory.text {
            picker.resume = memory.hit.take();
        }
        picker
    }

    /// Say why the chosen file did not open.
    pub fn say(&mut self, note: impl Into<String>) {
        self.note = Some(note.into());
    }

    /// The query changed: find what it means now.
    fn search(&mut self) {
        self.entered = None;
        self.resume = None;
        self.chosen = false;
        let text = self.query.text().to_owned();
        if self.mode == Mode::Text {
            // Text is looked for in the project, not in a folder listed before.
            self.folder = None;
            self.text.start(&text, &self.listing);
            self.look();
            return;
        }
        let (text, position) = place(&text);
        self.position = position;
        match folder::split(text) {
            Some((path, name)) => {
                self.wanted = Query::new(name);
                let path = crate::paths::expand_home(path);
                let path = if path.is_absolute() {
                    path
                } else {
                    self.base.join(path)
                };
                if self.folder.as_ref().is_none_or(|open| open.path != path) {
                    self.folder = Some(Folder::open(path));
                }
            }
            None => {
                self.wanted = Query::new(text);
                self.folder = None;
            }
        }
        self.refresh();
    }

    /// List again what the query finds, now that there is more to find.
    fn refresh(&mut self) {
        let kept = self.chosen.then(|| self.found.get(self.selected).copied());
        self.found = match &self.folder {
            Some(folder) => {
                let (typed, _) = place(self.query.text());
                let name = folder::split(typed).map_or("", |(_, name)| name);
                folder.search(&self.wanted, name)
            }
            None => {
                let current = self
                    .current
                    .as_deref()
                    .and_then(|path| path.strip_prefix(&self.listing.root).ok())
                    .and_then(|path| self.listing.find(path));
                self.listing.search(&self.wanted, current)
            }
        };
        self.selected = kept
            .flatten()
            .and_then(|kept| self.found.iter().position(|file| *file == kept))
            .unwrap_or(0);
        if self.selected == 0 {
            self.top = 0;
        }
        self.look();
    }

    fn rows(&self) -> usize {
        match self.mode {
            Mode::Files => self.found.len(),
            Mode::Text => self.text.rows.len(),
        }
    }

    /// The file or folder selected, and whether it is a folder.
    fn target(&self) -> Option<(PathBuf, bool)> {
        let at = *self.found.get(self.selected)? as usize;
        Some(match &self.folder {
            Some(folder) => {
                let entry = &folder.entries[at];
                (entry.path.clone(), entry.folder)
            }
            None => {
                let file = &self.listing.files[at];
                (self.listing.root.join(file.relative()), false)
            }
        })
    }

    /// The file and the line of the text selected.
    fn selected_hit(&self) -> Option<(PathBuf, usize)> {
        let (file, hit) = self.text.hit(self.selected)?;
        Some((file.path.to_path_buf(), hit.line))
    }

    /// Show what is selected beside the list.
    fn look(&mut self) {
        if self.mode == Mode::Text {
            // What the last query found stays until this one finds something.
            if !self.text.stale() {
                match self.text.hit(self.selected) {
                    Some((file, hit)) => {
                        let query = self.query.text();
                        self.preview.show(&file.path, Some(hit.line), query);
                    }
                    None => self.preview.clear(),
                }
            }
            return;
        }
        match self.target() {
            Some((path, false)) => {
                let line = self.position.map(|(line, _)| line);
                self.preview.show(&path, line, "");
            }
            _ => self.preview.clear(),
        }
    }

    /// Select `row`, or the nearest one that can be, further `down` or up.
    fn select(&mut self, row: usize, down: bool) {
        self.selected = match self.mode {
            Mode::Files => row.min(self.rows().saturating_sub(1)),
            Mode::Text => self.text.nearest(row, down),
        };
        self.chosen = true;
        self.resume = None;
        self.look();
    }

    fn step(&mut self, by: isize) {
        self.select(self.selected.saturating_add_signed(by), by > 0);
    }

    /// The key that opens the picker on `mode`, pressed with it in front.
    /// As in other editors, asking for files again goes down the list.
    pub fn again(&mut self, mode: Mode) {
        self.note = None;
        self.entered = None;
        match mode {
            _ if mode != self.mode => self.switch(mode),
            Mode::Files => self.step(1),
            Mode::Text => self.query.select_all(),
        }
    }

    pub fn switch(&mut self, mode: Mode) {
        if self.mode != mode {
            self.mode = mode;
            (self.selected, self.top) = (0, 0);
            if mode == Mode::Files {
                self.text.stop();
            }
            self.search();
        }
    }

    /// Whether everything that could be listed is.
    fn complete(&self) -> bool {
        match (&self.folder, self.mode) {
            (_, Mode::Text) => !self.text.busy(),
            (Some(folder), _) => folder.complete(),
            (None, _) => self.listing.complete() && self.newer.is_none(),
        }
    }

    /// Enter: open what is selected. Right after the picker opened, the file
    /// that was meant may not be listed yet, so wait a moment for that.
    fn enter(&mut self) -> Action {
        let early = self.mode == Mode::Files
            && self.folder.is_none()
            && !self.chosen
            && !self.listing.complete()
            && self.opened.elapsed() < 4 * SETTLE;
        if early {
            self.entered = Some(Instant::now());
            return Action::None;
        }
        self.open_selected()
    }

    /// Open the selected file, or go into the selected folder.
    fn open_selected(&mut self) -> Action {
        self.entered = None;
        let spot = |position: Option<(usize, usize)>| {
            position.map_or(Spot::Start, |(line, column)| Spot::At(line, column))
        };
        if self.mode == Mode::Text {
            return match self.text.hit(self.selected) {
                Some((file, hit)) if !self.text.stale() => {
                    let query = self.query.text().to_owned();
                    Action::Open(file.path.to_path_buf(), Spot::Match(hit.line, query))
                }
                _ => {
                    self.entered = self.text.busy().then(Instant::now);
                    Action::None
                }
            };
        }
        match self.target() {
            Some((path, false)) => Action::Open(path, spot(self.position)),
            Some((path, true)) => {
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                self.go_into(&name);
                Action::None
            }
            // Typed faster than the disk answers: open it when it is here.
            None if !self.complete() => {
                self.entered = Some(Instant::now());
                Action::None
            }
            None => {
                // Not listed, as a picture is not. Trying it says why.
                if let Some(folder) = &self.folder
                    && let (typed, position) = place(self.query.text())
                    && let Some((_, name)) = folder::split(typed)
                    && !name.is_empty()
                {
                    let path = folder.path.join(name);
                    match std::fs::metadata(&path) {
                        Ok(_) => return Action::Open(path, spot(position)),
                        Err(error) => self.note = Some(crate::file_io::explain(&error)),
                    }
                }
                Action::None
            }
        }
    }

    /// Complete the path typed with `name`, a folder, and list that.
    fn go_into(&mut self, name: &str) {
        let Some((path, _)) = folder::split(self.query.text()) else {
            return;
        };
        let slash = if path.ends_with('/') { "" } else { "/" };
        let text = format!("{path}{slash}{name}/");
        self.query.select_all();
        self.query.insert(&text);
        self.search();
    }

    /// A slash after part of a folder's name goes into that folder.
    fn slash(&mut self) -> bool {
        let Some(folder) = &self.folder else {
            return false;
        };
        let text = self.query.text();
        let typed = folder::split(text).map_or("", |(_, name)| name);
        let whole = |entry: &folder::Entry| entry.name == typed;
        if typed.is_empty()
            || typed == ".."
            || self.query.selection() != Selection::caret(text.len())
            || folder.entries.iter().any(whole)
        {
            return false;
        }
        match self.target() {
            Some((path, true)) => {
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                self.go_into(&name);
                true
            }
            _ => false,
        }
    }

    pub fn handle(&mut self, event: Event, clipboard: &mut Clipboard) -> Action {
        match event {
            // Where things were is no guide until they are drawn again.
            Event::Resize(..) => self.places = Places::default(),
            Event::Paste(text) => {
                self.note = None;
                let before = self.query.revision();
                paste(&mut self.query, &text);
                if self.query.revision() != before {
                    self.search();
                }
            }
            Event::Key(key) => {
                self.note = None;
                self.entered = None;
                return self.key(key, clipboard);
            }
            Event::Mouse(mouse) => {
                let at = (mouse.column, mouse.row).into();
                match mouse.kind {
                    MouseEventKind::Down(MouseButton::Left) => {
                        self.note = None;
                        return self.click(mouse.column, mouse.row, mouse.modifiers);
                    }
                    MouseEventKind::ScrollDown if self.places.preview.contains(at) => {
                        self.preview.scroll(3);
                    }
                    MouseEventKind::ScrollUp if self.places.preview.contains(at) => {
                        self.preview.scroll(-3);
                    }
                    MouseEventKind::ScrollDown => self.scroll(3),
                    MouseEventKind::ScrollUp => self.scroll(-3),
                    _ => {}
                }
            }
            _ => {}
        }
        Action::None
    }

    fn key(&mut self, key: KeyEvent, clipboard: &mut Clipboard) -> Action {
        let held = |modifier| key.modifiers.contains(modifier);
        let command = held(KeyModifiers::CONTROL);
        let shift = held(KeyModifiers::SHIFT);
        let page = usize::from(self.places.list.height).max(2) as isize - 1;
        match key.code {
            _ if keys::closes_list(&key) => return Action::Close,
            KeyCode::Enter => return self.enter(),
            KeyCode::Tab | KeyCode::BackTab => self.switch(match self.mode {
                Mode::Files => Mode::Text,
                Mode::Text => Mode::Files,
            }),
            KeyCode::Up if shift => self.preview.scroll(-1),
            KeyCode::Down if shift => self.preview.scroll(1),
            KeyCode::PageUp if shift => self.preview.scroll(-page),
            KeyCode::PageDown if shift => self.preview.scroll(page),
            KeyCode::Up => self.step(-1),
            KeyCode::Down => self.step(1),
            KeyCode::PageUp => self.step(-page),
            KeyCode::PageDown => self.step(page),
            KeyCode::Home if command => self.select(0, true),
            KeyCode::End if command => self.select(usize::MAX, false),
            KeyCode::Char('p' | 'o') if command => self.again(Mode::Files),
            // Terminals that cannot send Ctrl+Shift+F send Ctrl+F.
            KeyCode::Char('f') if command => self.again(Mode::Text),
            KeyCode::Char('/') if self.slash() => {}
            _ => self.edit(key, clipboard),
        }
        Action::None
    }

    fn edit(&mut self, key: KeyEvent, clipboard: &mut Clipboard) {
        let before = self.query.revision();
        match keys::edit_field(&mut self.query, &key, clipboard) {
            Field::Other => {}
            Field::Done(note) => self.note = note,
            Field::Typed(text) => insert(&mut self.query, &text),
            Field::Pasted(text) => paste(&mut self.query, &text),
        }
        if self.query.revision() != before {
            self.search();
        }
    }

    fn click(&mut self, column: u16, row: u16, modifiers: KeyModifiers) -> Action {
        let at = (column, row).into();
        if self.places.list.contains(at) {
            let row = self.top + usize::from(row - self.places.list.y);
            let gap = self.mode == Mode::Text && self.text.rows.get(row) == Some(&text::Row::Gap);
            if row < self.rows() && !gap {
                self.select(row, true);
                return self.enter();
            }
        } else if self.places.modes[0].contains(at) {
            self.switch(Mode::Files);
        } else if self.places.modes[1].contains(at) {
            self.switch(Mode::Text);
        } else if let Some(map) = &self.places.query
            && map.area.y == row
            && column >= map.area.x
            && column < map.area.right()
        {
            let head = map.hit(column);
            let anchor = if modifiers.contains(KeyModifiers::SHIFT) {
                self.query.selection().anchor
            } else {
                head
            };
            let _ = self.query.set_selection(Selection { anchor, head });
        }
        Action::None
    }

    /// Turn the wheel over the list. The selection stays in sight.
    fn scroll(&mut self, by: isize) {
        let height = usize::from(self.places.list.height).max(1);
        let last = self.rows().saturating_sub(height);
        self.top = self.top.saturating_add_signed(by).min(last);
        let row = self.selected.clamp(self.top, self.top + height - 1);
        if row != self.selected {
            self.select(row, by > 0);
        }
    }

    /// Take in what has arrived; whether there is anything new to draw.
    pub fn tick(&mut self) -> bool {
        let mut news = false;
        if let Some(newer) = &mut self.newer {
            if let Some(listing) = newer.done(Duration::ZERO) {
                self.replace_listing(listing);
                news = true;
            } else if newer.failed() {
                self.newer = None;
            }
        } else if self.listing.tick() {
            news = true;
            if self.mode == Mode::Text {
                self.text.feed(&self.listing);
            } else if self.folder.is_none() {
                self.refresh();
            }
        }
        if let Some(folder) = &mut self.folder
            && folder.tick()
        {
            news = true;
            self.refresh();
        }
        if self.mode == Mode::Text {
            let (found, replaced) = self.text.tick();
            if replaced {
                (self.selected, self.top) = (0, 0);
            }
            if found {
                news = true;
                self.selected = self.text.nearest(self.selected, true);
                if let Some((path, line)) = &self.resume
                    && !self.text.stale()
                    && let Some(row) = self.text.find(path, *line)
                {
                    self.selected = row;
                    self.resume = None;
                }
                self.look();
            }
        }
        self.preview.tick() | news
    }

    /// Show this newer list from now on.
    fn replace_listing(&mut self, newer: Listing) {
        self.newer = None;
        let old = std::mem::replace(&mut self.listing, newer);
        self.text.forget_files();
        if self.mode == Mode::Text {
            // Searching again would only find the same in the same files.
            if !old.same_files(&self.listing) {
                // The line the user went to is selected again once found.
                if self.chosen && !self.text.stale() {
                    self.resume = self.selected_hit();
                }
                self.text.start(self.query.text(), &self.listing);
            }
        } else if self.folder.is_none() {
            // What was selected stays selected, wherever it is now.
            let place = |file: &u32| self.listing.find(old.files[*file as usize].relative());
            let selected = self.found.get(self.selected).and_then(place);
            self.chosen &= selected.is_some();
            self.found = selected.into_iter().collect();
            self.selected = 0;
            self.refresh();
        }
    }

    /// What an earlier Enter opens, once it is known.
    pub fn due(&mut self) -> Action {
        let Some(since) = self.entered else {
            return Action::None;
        };
        let ready = match self.mode {
            // Found first is listed first, so the first hit stays that.
            Mode::Text => !self.text.stale() && self.text.hit(self.selected).is_some(),
            // Better files may still come, but not for long.
            Mode::Files => !self.found.is_empty() && since.elapsed() >= SETTLE,
        };
        if ready || self.complete() {
            return self.open_selected();
        }
        Action::None
    }

    /// Whether something is on its way that is worth hurrying for.
    pub fn busy(&self) -> bool {
        !self.listing.complete()
            || self.newer.is_some()
            || self.text.busy()
            || self
                .folder
                .as_ref()
                .is_some_and(|folder| !folder.complete())
            || self.preview.busy()
    }

    /// Wait for everything, for a picture of the finished view.
    pub fn settle(&mut self) {
        let start = Instant::now();
        loop {
            self.tick();
            if !self.busy() || start.elapsed() > Duration::from_secs(10) {
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}

/// Put the first line with anything on it into the query, which is one line.
fn paste(field: &mut Document, text: &str) {
    let line = text.lines().find(|line| !line.trim().is_empty());
    insert(field, line.unwrap_or_default().trim_end());
}

fn insert(field: &mut Document, text: &str) {
    let clean: String = text
        .chars()
        .map(|c| if c == '\t' { ' ' } else { c })
        .filter(|c| !c.is_control())
        .collect();
    let room = (QUERY + field.selection().range().len()).saturating_sub(field.text().len());
    let end = clean
        .grapheme_indices(true)
        .map(|(at, grapheme)| at + grapheme.len())
        .take_while(|end| *end <= room)
        .last();
    if let Some(end) = end {
        field.insert(&clean[..end]);
    }
}

/// Take `:LINE` or `:LINE:COLUMN` off the end of a file's name, as compilers and
/// agents print it. A colon with nothing after it yet is on its way there.
fn place(text: &str) -> (&str, Option<(usize, usize)>) {
    let text = text.trim_end();
    let cut = |text: &'_ str| -> Option<(usize, Option<usize>)> {
        let (rest, digits) = text.rsplit_once(':')?;
        if rest.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        Some((rest.len(), digits.parse().ok().filter(|line| *line > 0)))
    };
    let Some((end, last)) = cut(text) else {
        return (text, None);
    };
    match cut(&text[..end]) {
        Some((end, Some(line))) => (&text[..end], Some((line, last.unwrap_or(1)))),
        _ => (&text[..end], last.map(|line| (line, 1))),
    }
}

#[cfg(test)]
mod bench_tests;
#[cfg(test)]
#[path = "view_tests.rs"]
mod tests;
