//! Going to a file, or to text, anywhere in the project: one view over the
//! whole window, with a list on the left and a look into the chosen file on
//! the right. Nothing here waits for the disk. Files, and what is in them,
//! arrive from other threads, and `tick` takes them in.
mod changes;
mod field;
mod folder;
mod history;
mod index;
mod ink;
mod listing;
mod order;
mod rank;

pub use history::History;

use crate::{
    app::draw_field,
    clipboard::Clipboard,
    preview::Preview,
    projection::safe_text,
    search::{FieldMap, Focus},
    ui,
};
use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEventKind};
use field::Edit;
use folder::Folder;
use listing::Listing;
use pica::{Document, Selection};
use rank::Query;
use ratatui::{
    Frame,
    buffer::Buffer,
    layout::Rect,
    style::{Modifier, Style},
    widgets::Clear,
};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

/// How long opening the picker may wait for its files. Most projects are
/// listed whole by then, and nobody notices a wait this short.
const FIRST: Duration = Duration::from_millis(25);
/// How long Enter waits for a list that has begun to arrive to settle.
const SETTLE: Duration = Duration::from_millis(150);
/// The narrowest window with room for a preview beside the list.
const PREVIEW_WIDTH: u16 = 90;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Files,
    Text,
}

pub enum Action {
    None,
    Close,
    /// Close, and quit pica.
    Quit,
    /// Open a file, at a line and column from 1 if there is one to go to.
    Open(PathBuf, Option<(usize, usize)>),
}

/// What outlasts one opening of the picker.
#[derive(Default)]
pub struct Memory {
    pub history: History,
    /// The last whole list, to show while a new one is made.
    known: Option<Listing>,
}

impl Memory {
    pub fn new(history: History) -> Self {
        Self {
            history,
            known: None,
        }
    }

    /// Keep what a closed picker found.
    pub fn keep(&mut self, picker: Picker) {
        let newer = picker.newer.filter(Listing::complete);
        self.known = newer.or(Some(picker.listing).filter(Listing::complete));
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
    newer: Option<Listing>,
    /// The file in front of the user.
    current: Option<PathBuf>,
    /// The folder `./` means.
    base: PathBuf,
    /// The folder listed instead, while the query is a path.
    folder: Option<Folder>,
    /// What is listed: places in `listing`, or in `folder`.
    found: Vec<u32>,
    selected: usize,
    top: usize,
    /// Whether the user chose the selected row, so it stays selected when
    /// the list changes around it.
    chosen: bool,
    /// When Enter was pressed with nothing listed yet.
    entered: Option<Instant>,
    preview: Preview,
    note: Option<String>,
    places: Places,
}

/// `folder` is where pica was started, or the folder it was given; `root`
/// says whether the project is that very folder or the repository around it.
pub fn project(folder: &Path) -> PathBuf {
    index::project(folder)
}

impl Picker {
    /// Open on the project at `root`. `base` is the folder relative paths start
    /// from, and `current` the file in front of the user, links resolved.
    pub fn open(
        mode: Mode,
        root: PathBuf,
        base: PathBuf,
        current: Option<PathBuf>,
        memory: &mut Memory,
    ) -> Self {
        let opened = memory.history.below(&root, listing::now() / 1000);
        let mut newer = Listing::start(root.clone(), opened.clone());
        newer.wait(FIRST);
        let known = memory.known.take().filter(|known| known.root == root);
        let (listing, newer) = match known {
            Some(mut known) if !newer.complete() => {
                known.reopened(opened);
                (known, Some(newer))
            }
            _ => (newer, None),
        };
        let mut picker = Self {
            mode,
            query: Document::new(""),
            wanted: Query::new(""),
            position: None,
            listing,
            newer,
            current,
            base,
            folder: None,
            found: vec![],
            selected: 0,
            top: 0,
            chosen: false,
            entered: None,
            preview: Preview::new(),
            note: None,
            places: Places::default(),
        };
        picker.search();
        picker
    }

    /// Say why the chosen file did not open.
    pub fn say(&mut self, note: impl Into<String>) {
        self.note = Some(note.into());
    }

    /// The query changed: find what it means now.
    fn search(&mut self) {
        let text = self.query.text().to_owned();
        let (text, position) = place(&text);
        self.position = position;
        self.entered = None;
        self.chosen = false;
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
            Some(folder) => folder.search(&self.wanted),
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

    /// Show the selected file beside the list.
    fn look(&mut self) {
        match self.target() {
            Some((path, false)) => {
                let line = self.position.map(|(line, _)| line);
                self.preview.show(&path, line, "");
            }
            _ => self.preview.clear(),
        }
    }

    fn select(&mut self, row: usize) {
        self.selected = row.min(self.found.len().saturating_sub(1));
        self.chosen = true;
        self.look();
    }

    fn step(&mut self, by: isize) {
        self.select(self.selected.saturating_add_signed(by));
    }

    fn switch(&mut self, mode: Mode) {
        if self.mode != mode {
            self.mode = mode;
            self.search();
        }
    }

    /// Whether everything that could be listed is.
    fn complete(&self) -> bool {
        match &self.folder {
            Some(folder) => folder.complete(),
            None => self.listing.complete(),
        }
    }

    /// Enter: open the selected file, or go into the selected folder.
    fn enter(&mut self) -> Action {
        self.entered = None;
        match self.target() {
            Some((path, false)) => Action::Open(path, self.position),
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
                        Ok(_) => return Action::Open(path, position),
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
                field::paste(&mut self.query, &text);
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
        let command = held(KeyModifiers::CONTROL) || held(KeyModifiers::SUPER);
        let shift = held(KeyModifiers::SHIFT);
        let page = usize::from(self.places.list.height).max(2) as isize - 1;
        match key.code {
            KeyCode::Esc => return Action::Close,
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
            KeyCode::Home if command => self.select(0),
            KeyCode::End if command => self.select(usize::MAX),
            KeyCode::Char(c) if command => match c.to_ascii_lowercase() {
                'q' => return Action::Quit,
                'w' => return Action::Close,
                // Pressed again, the key that opens the picker goes down the
                // list, as it does in other editors.
                'p' | 'o' if self.mode == Mode::Files => self.step(1),
                'p' | 'o' => self.switch(Mode::Files),
                // Terminals that cannot send Ctrl+Shift+F send Ctrl+F.
                'f' if self.mode == Mode::Text => self.query.select_all(),
                'f' => self.switch(Mode::Text),
                _ => self.edit(key, clipboard),
            },
            KeyCode::Char('/') if self.slash() => {}
            _ => self.edit(key, clipboard),
        }
        Action::None
    }

    fn edit(&mut self, key: KeyEvent, clipboard: &mut Clipboard) {
        let before = self.query.revision();
        if let Edit::Said(note) = field::key(&mut self.query, key, clipboard) {
            self.note = Some(note);
        }
        if self.query.revision() != before {
            self.search();
        }
    }

    fn click(&mut self, column: u16, row: u16, modifiers: KeyModifiers) -> Action {
        let at = (column, row).into();
        if self.places.list.contains(at) {
            let row = self.top + usize::from(row - self.places.list.y);
            if row < self.found.len() {
                self.select(row);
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
        let last = self.found.len().saturating_sub(height);
        self.top = self.top.saturating_add_signed(by).min(last);
        let row = self.selected.clamp(self.top, self.top + height - 1);
        if row != self.selected {
            self.select(row);
        }
    }

    /// Take in what has arrived; whether there is anything new to draw.
    pub fn tick(&mut self) -> bool {
        let mut news = false;
        if self.listing.tick() {
            news = true;
        }
        if let Some(newer) = &mut self.newer
            && newer.tick()
            && newer.complete()
        {
            self.replace_listing();
        }
        if let Some(folder) = &mut self.folder {
            if folder.tick() {
                self.note = folder.problem.clone();
                news = true;
            }
        }
        if news {
            let entered = self.entered;
            self.refresh();
            self.entered = entered;
        }
        self.preview.tick() | news
    }

    /// Everything is in the newer list: show that one from now on.
    fn replace_listing(&mut self) {
        let Some(newer) = self.newer.take() else {
            return;
        };
        let place = |file: &u32| newer.find(self.listing.files[*file as usize].relative());
        if self.folder.is_none() {
            // What was selected stays selected by its new place.
            let selected = self.found.get(self.selected).and_then(place);
            self.chosen &= selected.is_some();
            self.found = selected.into_iter().collect();
            self.selected = 0;
        }
        self.listing = newer;
        self.refresh();
    }

    /// What an earlier Enter opens, once it is known.
    pub fn due(&mut self) -> Action {
        match self.entered {
            Some(since) if self.complete() || since.elapsed() >= SETTLE => {
                if self.found.is_empty() && !self.complete() {
                    return Action::None;
                }
                self.enter()
            }
            _ => Action::None,
        }
    }

    /// Whether something is on its way that is worth hurrying for.
    pub fn busy(&self) -> bool {
        !self.listing.complete()
            || self.newer.is_some()
            || self.folder.as_ref().is_some_and(|folder| !folder.complete())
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

    /// How much is listed, and of how much.
    fn count(&self) -> String {
        if let Some(folder) = &self.folder {
            return match (self.found.len(), folder.entries.len()) {
                (found, all) if found == all => number(all),
                (found, all) => format!("{} of {}", number(found), number(all)),
            };
        }
        let all = number(self.listing.files.len());
        // There are more, or there may be.
        let more = match (self.listing.complete(), self.listing.cut()) {
            (false, _) => "…",
            (true, true) => "+",
            (true, false) => "",
        };
        if self.wanted.is_empty() {
            format!("{all}{more}")
        } else {
            format!("{} of {all}{more}", number(self.found.len()))
        }
    }

    /// Draw over the whole window. `news` is a message pica has for the user,
    /// who would not see it behind the picker.
    pub fn draw(&mut self, frame: &mut Frame, news: Option<&str>) {
        let area = frame.area();
        self.places = Places::default();
        frame.render_widget(Clear, area);
        frame.buffer_mut().set_style(area, ink::page());
        if area.height == 0 || area.width < 4 {
            return;
        }
        self.draw_query(frame, Rect::new(area.x, area.y, area.width, 1));
        let tall = area.height >= 8;
        let body = Rect::new(
            area.x,
            area.y + if tall { 2 } else { 1 },
            area.width,
            area.height.saturating_sub(if tall { 3 } else { 1 }),
        );
        let mut list = body;
        if area.width >= PREVIEW_WIDTH {
            list.width = (area.width * 42 / 100).min(90);
            let x = list.right() + 1;
            for y in body.top()..body.bottom() {
                frame.buffer_mut().set_string(x, y, "│", ink::rule());
            }
            self.places.preview = Rect::new(x + 1, body.y, area.right() - x - 1, body.height);
            self.preview.draw(frame, self.places.preview);
        }
        self.places.list = list;
        self.draw_list(frame.buffer_mut(), list);
        let note = self.note.as_deref().or(news).filter(|note| !note.is_empty());
        if tall || note.is_some() {
            let row = Rect::new(area.x, area.bottom() - 1, area.width, 1);
            let room = usize::from(area.width);
            let (text, style) = match note {
                Some(note) => (ui::clipped(&safe_text(note), room), ink::page()),
                None => (ui::clipped_suffix(&self.place(), room), ink::dim()),
            };
            frame.buffer_mut().set_style(row, ink::page());
            frame.buffer_mut().set_string(row.x, row.y, " ".repeat(room), style);
            frame.buffer_mut().set_string(row.x, row.y, text, style);
        }
    }

    /// The folder all this is in, as a person writes it.
    fn place(&self) -> String {
        let folder = match &self.folder {
            Some(folder) => folder.path.as_path(),
            None => &self.listing.root,
        };
        let text = safe_text(&crate::paths::folder_prompt(folder));
        match text.strip_suffix('/') {
            Some("") | None => text,
            Some(text) => text.to_owned(),
        }
    }

    fn draw_query(&mut self, frame: &mut Frame, row: Rect) {
        let mut right = row.right();
        let labels = [("text", Mode::Text), ("files", Mode::Files)];
        if row.width >= 30 {
            right -= 1;
            for (label, mode) in labels {
                right -= label.len() as u16;
                let style = if self.mode == mode {
                    ink::page().add_modifier(Modifier::BOLD)
                } else {
                    ink::dim()
                };
                frame.buffer_mut().set_string(right, row.y, label, style);
                self.places.modes[usize::from(mode == Mode::Text)] =
                    Rect::new(right, row.y, label.len() as u16, 1);
                right -= 2;
            }
            let count = self.count();
            let width = count.width() as u16;
            if width + 30 < right - row.x {
                right -= 1 + width;
                frame.buffer_mut().set_string(right, row.y, count, ink::dim());
                right -= 2;
            }
        }
        frame.buffer_mut().set_string(row.x, row.y, "›", ink::accent());
        let area = Rect::new(row.x + 2, row.y, right.saturating_sub(row.x + 2), 1);
        if self.query.text().is_empty() {
            let hint = match self.mode {
                Mode::Files => "Go to file",
                Mode::Text => "Find text",
            };
            frame
                .buffer_mut()
                .set_stringn(area.x, area.y, hint, usize::from(area.width), ink::dim());
        }
        self.places.query = Some(draw_field(
            frame,
            area,
            "",
            &self.query,
            Focus::Query,
            true,
            None,
        ));
    }

    fn draw_list(&mut self, buffer: &mut Buffer, area: Rect) {
        let height = usize::from(area.height);
        if height == 0 {
            return;
        }
        self.top = self
            .top
            .min(self.found.len().saturating_sub(height))
            .min(self.selected)
            .max((self.selected + 1).saturating_sub(height));
        let now = listing::now();
        for (y, row) in (area.y..area.bottom()).zip(self.top..self.found.len()) {
            let selected = row == self.selected;
            let line = Rect::new(area.x, y, area.width, 1);
            let base = mark_row(buffer, line, selected);
            let at = self.found[row];
            match &self.folder {
                Some(folder) => {
                    let entry = &folder.entries[at as usize];
                    let marks = if self.wanted.is_empty() {
                        vec![]
                    } else {
                        folder.matched(at, &self.wanted)
                    };
                    let mut name = entry.name.clone();
                    if entry.folder {
                        name.push('/');
                    }
                    draw_file(buffer, line, base, selected, &name, 0, &marks, None);
                }
                None => {
                    let file = &self.listing.files[at as usize];
                    let marks = if self.wanted.is_empty() {
                        vec![]
                    } else {
                        rank::matched(file, &self.wanted)
                    };
                    let age = self
                        .listing
                        .changed(at)
                        .then(|| changes::ago(now - file.modified));
                    let name = file.name as usize;
                    draw_file(buffer, line, base, selected, &file.path, name, &marks, age);
                }
            }
        }
        if self.found.is_empty() {
            let text = match (self.complete(), self.wanted.is_empty()) {
                (false, _) => "",
                (true, true) => "No files here",
                (true, false) => "No file matches",
            };
            let room = usize::from(area.width.saturating_sub(2));
            buffer.set_stringn(area.x + 2, area.y, text, room, ink::dim());
        }
    }
}

/// The surface of one row, with a bar at the left of the selected one.
fn mark_row(buffer: &mut Buffer, row: Rect, selected: bool) -> Style {
    if !selected {
        return ink::page();
    }
    let base = ink::selected();
    buffer.set_style(row, base);
    buffer.set_string(row.x, row.y, "▌", ink::bar());
    base
}

/// A file's name, its folder after it, and how long ago it changed at the
/// right. `name` is where the name starts in `path`, and `marks` are the places
/// in it that matched.
#[allow(clippy::too_many_arguments)]
fn draw_file(
    buffer: &mut Buffer,
    row: Rect,
    base: Style,
    selected: bool,
    path: &str,
    name: usize,
    marks: &[usize],
    age: Option<String>,
) {
    let mut right = row.right().saturating_sub(1);
    if let Some(age) = age
        && row.width >= 24
    {
        right -= age.len() as u16;
        buffer.set_string(right, row.y, age, ink::recent(base));
        right -= 2;
    }
    let mut x = row.x + 2;
    let icons = crate::icons::current();
    if icons != crate::icons::IconSet::Plain && row.width >= 24 {
        let icon = if path.ends_with('/') {
            "\u{f024b}"
        } else {
            icons.path(Path::new(path))
        };
        buffer.set_string(x, row.y, icon, base);
        x += 2;
    }
    let strong = if selected {
        base.add_modifier(Modifier::BOLD)
    } else {
        base
    };
    let pen = Pen {
        style: strong,
        marked: ink::matched(base),
        marks,
    };
    let room = |x: u16| usize::from(right.saturating_sub(x));
    x += pen.write(buffer, (x, row.y), room(x), &path[name..], name);
    let folder = path[..name].trim_end_matches('/');
    if !folder.is_empty() && room(x) >= 6 {
        x += 2;
        let start = tail(folder, room(x));
        if start > 0 {
            buffer.set_string(x, row.y, "…", ink::folder(base));
            x += 1;
        }
        let pen = Pen {
            style: ink::folder(base),
            ..pen
        };
        pen.write(buffer, (x, row.y), room(x), &folder[start..], start);
    }
}

/// Writes text with some of its letters marked.
#[derive(Clone, Copy)]
struct Pen<'a> {
    style: Style,
    marked: Style,
    /// Byte offsets, in order.
    marks: &'a [usize],
}

impl Pen<'_> {
    /// Write `text`, which starts at byte `offset` of what the marks are for, in
    /// at most `room` cells; returns the cells used.
    fn write(
        &self,
        buffer: &mut Buffer,
        at: (u16, u16),
        room: usize,
        text: &str,
        offset: usize,
    ) -> u16 {
        let fits = safe_text(text).width() <= room;
        let mut used = 0;
        for (start, grapheme) in text.grapheme_indices(true) {
            let shown = safe_text(grapheme);
            let cells = shown.width();
            if !fits && used + cells >= room {
                if used < room {
                    buffer.set_string(at.0 + used as u16, at.1, "…", self.style);
                    used += 1;
                }
                break;
            }
            let start = offset + start;
            let next = self.marks.partition_point(|mark| *mark < start);
            let marked = self
                .marks
                .get(next)
                .is_some_and(|mark| *mark < start + grapheme.len());
            let style = if marked { self.marked } else { self.style };
            buffer.set_string(at.0 + used as u16, at.1, shown, style);
            used += cells;
        }
        used as u16
    }
}

/// Where to start `text` so its end fits `room` cells, with one to spare for
/// an ellipsis when that is not at its start.
fn tail(text: &str, room: usize) -> usize {
    if safe_text(text).width() <= room {
        return 0;
    }
    let mut left = room.saturating_sub(1);
    let mut start = text.len();
    for (at, grapheme) in text.grapheme_indices(true).rev() {
        let cells = safe_text(grapheme).width();
        if cells > left {
            break;
        }
        left -= cells;
        start = at;
    }
    start
}

/// `12345` as `12,345`.
fn number(value: usize) -> String {
    let digits = value.to_string();
    let mut text = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            text.push(',');
        }
        text.push(digit);
    }
    text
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
