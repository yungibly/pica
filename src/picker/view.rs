//! How the picker looks: the query on top, the list and the preview side by
//! side, and one quiet line at the bottom that says where this is.
use super::{Mode, Picker, Places, changes, listing, rank, text::Row};
use crate::{
    app::draw_field,
    projection::safe_text,
    search::Focus,
    theme::{self, document_style},
    ui,
};
use ratatui::{
    Frame,
    buffer::Buffer,
    layout::Rect,
    style::{Modifier, Style},
    widgets::Clear,
};
use std::path::Path;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

/// The narrowest window with room for a preview beside the list.
const PREVIEW_WIDTH: u16 = 90;

impl Picker {
    /// How much is listed, and of how much.
    fn count(&self) -> String {
        if self.mode == Mode::Text {
            let results = self.text.results();
            let nothing_yet = self.text.busy() && results.matches == 0;
            if self.query.text().is_empty() || self.text.stale() || nothing_yet {
                return String::new();
            }
            let more = match (self.text.busy(), results.more) {
                (true, _) => "…",
                (false, true) => "+",
                (false, false) => "",
            };
            let files = match results.files.len() {
                1 => "1 file".to_owned(),
                files => format!("{} files", number(files)),
            };
            return format!("{}{more} in {files}", number(results.matches));
        }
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
    /// who would not see it behind the picker; returns whether it is there to
    /// read now. `front` is false while something else has the keys.
    pub fn draw(&mut self, frame: &mut Frame, news: Option<&str>, front: bool) -> bool {
        let area = frame.area();
        self.places = Places::default();
        frame.render_widget(Clear, area);
        frame.buffer_mut().set_style(area, document_style());
        if area.height == 0 || area.width < 4 {
            return false;
        }
        self.draw_query(frame, Rect::new(area.x, area.y, area.width, 1), front);
        let tall = area.height >= 8;
        // Rows taken above and below the lists, blank ones among them.
        let (above, below) = match area.height {
            16.. => (2, 2),
            8.. => (2, 1),
            _ => (1, 0),
        };
        let body = Rect::new(
            area.x,
            area.y + above,
            area.width,
            area.height.saturating_sub(above + below),
        );
        let mut list = body;
        if area.width >= PREVIEW_WIDTH {
            list.width = (area.width * 42 / 100).min(90);
            let x = list.right() + 1;
            for y in body.top()..body.bottom() {
                frame.buffer_mut().set_string(x, y, "│", theme::faint());
            }
            self.places.preview = Rect::new(x + 1, body.y, area.right() - x - 1, body.height);
            self.preview.draw(frame, self.places.preview);
        }
        self.places.list = list;
        self.draw_list(frame, list);
        let problem = self
            .folder
            .as_ref()
            .and_then(|open| open.problem.as_deref());
        let own = self.note.as_deref().or(problem);
        let own = own.filter(|note| !note.is_empty());
        let news = news.filter(|news| own.is_none() && !news.is_empty());
        let note = own.or(news);
        if tall || note.is_some() {
            let row = Rect::new(area.x, area.bottom() - 1, area.width, 1);
            let room = usize::from(area.width);
            let (text, style) = match note {
                Some(note) => (ui::clipped(&safe_text(note), room), document_style()),
                None => (ui::clipped_suffix(&self.place(), room), theme::dim()),
            };
            frame.buffer_mut().set_style(row, document_style());
            frame
                .buffer_mut()
                .set_string(row.x, row.y, " ".repeat(room), style);
            frame.buffer_mut().set_string(row.x, row.y, text, style);
        }
        news.is_some()
    }

    /// The folder all this is in, as a person writes it.
    fn place(&self) -> String {
        let folder = match &self.folder {
            Some(folder) => folder.place.as_path(),
            None => &self.listing.root,
        };
        let text = safe_text(&crate::paths::folder_prompt(folder));
        match text.strip_suffix('/') {
            Some("") | None => text,
            Some(text) => text.to_owned(),
        }
    }

    fn draw_query(&mut self, frame: &mut Frame, row: Rect, front: bool) {
        let mut right = row.right();
        let labels = [("text", Mode::Text), ("files", Mode::Files)];
        if row.width >= 30 {
            right -= 1;
            for (label, mode) in labels {
                right -= label.len() as u16;
                let style = if self.mode == mode {
                    document_style().add_modifier(Modifier::BOLD)
                } else {
                    theme::dim()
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
                frame
                    .buffer_mut()
                    .set_string(right, row.y, count, theme::dim());
                right -= 2;
            }
        }
        frame.buffer_mut().set_string(
            row.x,
            row.y,
            "›",
            theme::accent().add_modifier(Modifier::BOLD),
        );
        let area = Rect::new(row.x + 2, row.y, right.saturating_sub(row.x + 2), 1);
        if self.query.text().is_empty() {
            let hint = match self.mode {
                Mode::Files => "Go to file",
                Mode::Text => "Find text",
            };
            frame.buffer_mut().set_stringn(
                area.x,
                area.y,
                hint,
                usize::from(area.width),
                theme::dim(),
            );
        }
        self.places.query = Some(draw_field(
            frame,
            area,
            "",
            &self.query,
            Focus::Query,
            front,
            None,
        ));
    }

    fn draw_list(&mut self, frame: &mut Frame, area: Rect) {
        let height = usize::from(area.height);
        if height == 0 {
            return;
        }
        // A file's name stays in sight over its first hit.
        let named = self.mode == Mode::Text && height > 1 && self.selected > 0;
        let above = usize::from(
            named && matches!(self.text.rows.get(self.selected - 1), Some(Row::File(_))),
        );
        let rows = self.rows();
        self.top = self
            .top
            .min(rows.saturating_sub(height))
            .min(self.selected.saturating_sub(above))
            .max((self.selected + 1).saturating_sub(height));
        let now = listing::now();
        for (y, row) in (area.y..area.bottom()).zip(self.top..rows) {
            let line = Rect::new(area.x, y, area.width, 1);
            if self.mode == Mode::Text {
                self.draw_text_row(frame, line, row);
            } else {
                self.draw_file_row(frame, line, row, now);
            }
        }
        let slow = self.mode == Mode::Text && self.text.slow();
        if rows == 0 && (slow || self.complete()) {
            let text = match self.mode {
                Mode::Text if slow => "Searching…",
                Mode::Text if self.query.text().is_empty() => "",
                Mode::Text => "Nothing found",
                Mode::Files if self.wanted.is_empty() => "No files here",
                Mode::Files => "No file matches",
            };
            let room = usize::from(area.width.saturating_sub(2));
            let buffer = frame.buffer_mut();
            buffer.set_stringn(area.x + 2, area.y, text, room, theme::dim());
        }
    }

    fn draw_file_row(&self, frame: &mut Frame, line: Rect, row: usize, now: i64) {
        let at = self.found[row];
        let matching = !self.wanted.is_empty();
        let entry = match &self.folder {
            Some(folder) => {
                let entry = &folder.entries[at as usize];
                let marks = matching.then(|| folder.matched(at, &self.wanted));
                FileRow {
                    path: &entry.name,
                    name: 0,
                    folder: entry.folder,
                    marks: marks.unwrap_or_default(),
                    age: None,
                }
            }
            None => {
                let file = &self.listing.files[at as usize];
                let changed = self.listing.changed(at);
                let marks = matching.then(|| rank::matched(file, &self.wanted));
                FileRow {
                    path: &file.path,
                    name: file.name as usize,
                    folder: false,
                    marks: marks.unwrap_or_default(),
                    age: changed.then(|| changes::ago(now - file.modified)),
                }
            }
        };
        entry.draw(frame, line, row == self.selected);
    }

    fn draw_text_row(&self, frame: &mut Frame, line: Rect, row: usize) {
        let right = line.right().saturating_sub(1);
        let room = |x: u16| usize::from(right.saturating_sub(x));
        match self.text.rows[row] {
            Row::Gap => {}
            Row::File(file) => {
                let file = &self.text.results().files[file];
                let count = number(file.matches);
                let end = right.saturating_sub(count.len() as u16);
                let buffer = frame.buffer_mut();
                buffer.set_string(end, line.y, count, theme::dim());
                let path = file.path.strip_prefix(&self.listing.root);
                let path = path.unwrap_or(&file.path).to_string_lossy();
                let name = path.rfind('/').map_or(0, |slash| slash + 1);
                let strong = document_style().add_modifier(Modifier::BOLD);
                draw_path(
                    buffer,
                    line.x + 2,
                    line.y,
                    end.saturating_sub(2),
                    &path,
                    name,
                    strong,
                    &[],
                );
            }
            Row::Hit(..) => {
                let Some((_, hit)) = self.text.hit(row) else {
                    return;
                };
                let base = ui::row(frame, line, row == self.selected);
                let buffer = frame.buffer_mut();
                let number = format!("{:>5}", hit.line);
                buffer.set_string(line.x + 2, line.y, &number, ui::quiet(base));
                let mut x = line.x + 4 + number.len() as u16;
                for (text, matched) in hit.fitted(room(x)) {
                    let style = if matched { theme::matched(base) } else { base };
                    buffer.set_string(x, line.y, &text, style);
                    x += text.width() as u16;
                }
            }
        }
    }
}

struct FileRow<'a> {
    path: &'a str,
    /// Where the name starts in `path`.
    name: usize,
    /// Whether it is a folder.
    folder: bool,
    /// The places in `path` that matched.
    marks: Vec<usize>,
    /// How long ago it changed.
    age: Option<String>,
}

impl FileRow<'_> {
    fn draw(&self, frame: &mut Frame, row: Rect, selected: bool) {
        let base = ui::row(frame, row, selected);
        let buffer = frame.buffer_mut();
        let mut right = row.right().saturating_sub(1);
        if let Some(age) = &self.age
            && row.width >= 24
        {
            right -= age.len() as u16;
            buffer.set_string(right, row.y, age, theme::recent(base));
            right -= 2;
        }
        let mut x = row.x + 2;
        let icons = crate::icons::current();
        if icons != crate::icons::IconSet::Plain && row.width >= 24 {
            let icon = if self.folder {
                "\u{f024b}"
            } else {
                icons.path(Path::new(self.path))
            };
            buffer.set_string(x, row.y, icon, ui::quiet(base));
            x += 2;
        }
        let strong = if selected {
            base.add_modifier(Modifier::BOLD)
        } else {
            base
        };
        let x = draw_path(
            buffer,
            x,
            row.y,
            right,
            self.path,
            self.name,
            strong,
            &self.marks,
        );
        if self.folder && x < right {
            buffer.set_string(x, row.y, "/", ui::quiet(base));
        }
    }
}

/// A file's name and then its folder, between `x` and `right`. `name` is where
/// the name starts in `path`. Returns where it ends.
#[allow(clippy::too_many_arguments)]
fn draw_path(
    buffer: &mut Buffer,
    mut x: u16,
    y: u16,
    right: u16,
    path: &str,
    name: usize,
    strong: Style,
    marks: &[usize],
) -> u16 {
    let base = strong.remove_modifier(Modifier::BOLD);
    let room = |x: u16| usize::from(right.saturating_sub(x));
    let pen = Pen {
        style: strong,
        marked: theme::picked(base),
        marks,
    };
    x += pen.write(buffer, (x, y), room(x), &path[name..], name);
    let folder = path[..name].trim_end_matches('/');
    if folder.is_empty() || room(x) < 8 {
        return x;
    }
    x += 2;
    let start = tail(folder, room(x));
    if start > 0 {
        buffer.set_string(x, y, "…", ui::quiet(base));
        x += 1;
    }
    let pen = Pen {
        style: ui::quiet(base),
        ..pen
    };
    x + pen.write(buffer, (x, y), room(x), &folder[start..], start)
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
