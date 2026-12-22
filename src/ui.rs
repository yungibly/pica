//! Shared drawing for floating panels: a thin frame on the page's own
//! background, query prompts, selectable rows, and quiet key hints.
use crate::{
    projection::safe_text,
    theme::{self, document_style},
};
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use pica::Document;
use ratatui::{
    Frame,
    layout::{Position, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Borders, Clear},
};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

/// Panels lie on the page's own background.
pub fn surface() -> Style {
    document_style()
}

pub fn muted() -> Style {
    theme::dim()
}

/// How many of a list's entries are left, for its frame.
pub fn count(shown: usize, all: usize) -> String {
    if shown == all {
        all.to_string()
    } else {
        format!("{shown} of {all}")
    }
}

/// Clear `area` and frame it; returns the inner area. Where only slivers of
/// the page would show beside it, they are cleared too.
pub fn panel(frame: &mut Frame, area: Rect, title: &str, count: Option<&str>) -> Rect {
    let window = frame.area();
    if area.x.saturating_sub(window.x) < 4 {
        let band = Rect::new(window.x, area.y, window.width, area.height).intersection(window);
        frame.render_widget(Clear, band);
        frame.buffer_mut().set_style(band, surface());
    }
    frame.render_widget(Clear, area);
    let mut block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(theme::faint())
        .style(surface())
        .title(Line::from(Span::styled(
            format!(" {title} "),
            surface().add_modifier(Modifier::BOLD),
        )));
    if let Some(count) = count.filter(|_| area.width > 24) {
        block =
            block.title(Line::from(Span::styled(format!(" {count} "), muted())).right_aligned());
    }
    let inner = block.inner(area);
    frame.render_widget(block, area);
    inner
}

/// Key hints in the bottom border, right-aligned, as far as they fit.
pub fn hints(frame: &mut Frame, area: Rect, text: &str) {
    if let Some((row, text)) = hint_row(area, text) {
        frame.buffer_mut().set_string(row.x, row.y, text, muted());
    }
}

/// Where hints go in the bottom border of `area`, and as much as fits.
fn hint_row(area: Rect, text: &str) -> Option<(Rect, String)> {
    if area.width < 8 || area.height < 2 {
        return None;
    }
    let text = clipped(&format!(" {text} "), usize::from(area.width - 4));
    let width = UnicodeWidthStr::width(text.as_str()) as u16;
    let row = Rect::new(area.right() - 2 - width, area.bottom() - 1, width, 1);
    Some((row, text))
}

const HINT_GAP: &str = " · ";

/// Keys and their actions as `hints` takes them.
fn hint_text(pairs: Keys) -> String {
    let pairs: Vec<String> = pairs
        .iter()
        .map(|(key, action)| format!("{key} {action}"))
        .collect();
    pairs.join(HINT_GAP)
}

/// The key drawn at `at` in the hints of a panel in `area`.
pub fn hint_at(area: Rect, pairs: Keys, at: Position) -> Option<KeyCode> {
    let (row, _) = hint_row(area, &hint_text(pairs))?;
    let mut x = row.x + 1;
    pairs
        .iter()
        .find(|(key, action)| {
            let cells = Rect::new(x, row.y, key_width(key, action) as u16, 1);
            x = cells.right() + UnicodeWidthStr::width(HINT_GAP) as u16;
            cells.intersection(row).contains(at)
        })
        .map(|(key, _)| key_code(key))
}

/// A rule across the panel at `y`, joined to its side borders.
pub fn divider(frame: &mut Frame, area: Rect, y: u16) {
    if area.width < 2 {
        return;
    }
    let style = theme::faint();
    let line = format!("├{}┤", "─".repeat(usize::from(area.width - 2)));
    frame.buffer_mut().set_string(area.x, y, line, style);
}

/// A chevron, the query with its selection, or a placeholder. Returns the
/// caret's cell, scrolling horizontally to keep it visible.
pub fn prompt(frame: &mut Frame, row: Rect, query: &Document, placeholder: &str) -> (u16, u16) {
    let buffer = frame.buffer_mut();
    buffer.set_style(row, surface());
    if row.width < 4 {
        return (row.x, row.y);
    }
    buffer.set_string(
        row.x,
        row.y,
        "›",
        theme::accent().add_modifier(Modifier::BOLD),
    );
    let field = Rect::new(row.x + 2, row.y, row.width - 2, 1);
    let text = query.text();
    let caret = query.selection().head;
    let cells = |grapheme: &str| UnicodeWidthStr::width(safe_text(grapheme).as_str()).max(1);
    // As much of the text before the caret as fits with it, found from the
    // caret back: the text may be long.
    let (mut start, mut before) = (caret, 0);
    for (index, grapheme) in text[..caret].grapheme_indices(true).rev() {
        let wider = before + cells(grapheme);
        if wider >= usize::from(field.width) {
            break;
        }
        (start, before) = (index, wider);
    }
    if text.is_empty() {
        buffer.set_stringn(
            field.x,
            field.y,
            placeholder,
            usize::from(field.width),
            muted(),
        );
    } else {
        let selection = query.selection().range();
        let mut column = field.x;
        for (index, grapheme) in text[start..].grapheme_indices(true) {
            let shown = safe_text(grapheme);
            let width = cells(grapheme) as u16;
            if column + width > field.right() {
                break;
            }
            let offset = start + index;
            let style = if offset < selection.end && selection.start < offset + grapheme.len() {
                theme::field_selection()
            } else {
                surface()
            };
            buffer.set_string(column, field.y, shown, style);
            column += width;
        }
    }
    (field.x + before as u16, field.y)
}

/// The surface of a list row, with the accent bar when it is selected.
/// Returns the style its text starts from.
pub fn row(frame: &mut Frame, row: Rect, selected: bool) -> Style {
    let base = if selected {
        theme::row(surface())
    } else {
        surface()
    };
    let buffer = frame.buffer_mut();
    buffer.set_style(row, base);
    if selected && row.width > 0 {
        buffer.set_string(row.x, row.y, theme::BAR, base.fg(theme::palette().accent));
    }
    base
}

/// A selectable row: accent bar and surface when selected, query matches
/// emphasized, and a right-aligned hint when it fits beside the label.
pub fn item(frame: &mut Frame, area: Rect, label: &str, hint: &str, selected: bool, query: &str) {
    let base = row(frame, area, selected);
    let row = area;
    if row.width < 3 {
        return;
    }
    let buffer = frame.buffer_mut();
    let hint_width = UnicodeWidthStr::width(hint);
    let label_width = UnicodeWidthStr::width(label);
    let show_hint = hint_width > 0 && usize::from(row.width) >= label_width + hint_width + 5;
    let room = usize::from(row.width) - 2 - if show_hint { hint_width + 2 } else { 0 };
    let label = clipped(label, room);
    let marks = highlights(&label, query);
    let text = if selected {
        base.add_modifier(Modifier::BOLD)
    } else {
        base
    };
    let emphasis = theme::picked(base);
    let mut x = row.x + 2;
    for (grapheme, marked) in label.graphemes(true).zip(marks) {
        buffer.set_string(x, row.y, grapheme, if marked { emphasis } else { text });
        x += UnicodeWidthStr::width(grapheme) as u16;
    }
    if show_hint {
        let style = quiet(base);
        buffer.set_string(row.right() - 1 - hint_width as u16, row.y, hint, style);
    }
}

/// Secondary text on a row whose style is `base`.
pub fn quiet(base: Style) -> Style {
    base.fg(theme::palette().muted)
        .remove_modifier(Modifier::BOLD)
}

/// Which graphemes of `label` match the query: each word as a substring
/// where possible, otherwise as an ordered subsequence.
pub fn highlights(label: &str, query: &str) -> Vec<bool> {
    let graphemes: Vec<&str> = label.graphemes(true).collect();
    let lower: Vec<String> = graphemes.iter().map(|g| g.to_lowercase()).collect();
    let mut marks = vec![false; graphemes.len()];
    for word in query.split_whitespace() {
        let word: Vec<String> = word.graphemes(true).map(str::to_lowercase).collect();
        if word.is_empty() || word.len() > lower.len() {
            continue;
        }
        if let Some(start) = (0..=lower.len() - word.len())
            .find(|start| lower[*start..*start + word.len()] == word[..])
        {
            marks[start..start + word.len()].fill(true);
            continue;
        }
        let mut next = 0;
        let mut found = Vec::new();
        for part in &word {
            let Some(at) = (next..lower.len()).find(|at| &lower[*at] == part) else {
                found.clear();
                break;
            };
            found.push(at);
            next = at + 1;
        }
        for at in found {
            marks[at] = true;
        }
    }
    marks
}

/// The keys of a dialog, each with what it does.
pub type Keys<'a> = &'a [(&'a str, &'a str)];

/// Ends the action that Enter takes as well as its own letter: the answer
/// that loses nothing. It is drawn as the chosen one.
const ENTER: &str = " ⏎";

/// What `key` answers at a question with these `keys`, as a lowercase
/// letter. Only a plain press answers: never a repeat a terminal reports as
/// one, nor a chord. Enter takes the answer that is marked for it.
pub fn answer(key: &KeyEvent, keys: Keys) -> Option<char> {
    if key.kind != KeyEventKind::Press {
        return None;
    }
    let letter = |pair: &(&str, &str)| match key_code(pair.0) {
        KeyCode::Char(c) => Some(c),
        _ => None,
    };
    match key.code {
        KeyCode::Enter if key.modifiers.is_empty() => {
            keys.iter().find(|pair| pair.1.ends_with(ENTER))
        }
        KeyCode::Char(c) if key.modifiers.is_empty() || key.modifiers == KeyModifiers::SHIFT => {
            keys.iter()
                .find(|pair| letter(pair) == Some(c.to_ascii_lowercase()))
        }
        _ => None,
    }
    .and_then(letter)
}

/// The key a dialog names, as it is pressed.
fn key_code(name: &str) -> KeyCode {
    match name {
        "Esc" | "esc" => KeyCode::Esc,
        "Tab" | "tab" => KeyCode::Tab,
        "⏎" => KeyCode::Enter,
        _ => name
            .chars()
            .next()
            .map_or(KeyCode::Null, |c| KeyCode::Char(c.to_ascii_lowercase())),
    }
}

/// The smallest window any dialog is drawn in. A question needs more than
/// this where its text or its keys wrap: see `question_fits`.
pub fn dialog_fits(area: Rect) -> bool {
    area.width >= 44 && area.height >= 9
}

/// Where a question goes in a window and how its parts are laid out, when
/// every row of its body and every one of its keys can be shown.
struct Question<'a> {
    rect: Rect,
    body_rows: u16,
    key_rows: Vec<Keys<'a>>,
}

impl Question<'_> {
    /// Where each row of keys is drawn: the last rows inside the frame.
    fn key_areas(&self) -> impl Iterator<Item = (Rect, Keys<'_>)> {
        let first = self.rect.bottom() - 1 - self.key_rows.len() as u16;
        self.key_rows.iter().enumerate().map(move |(row, pairs)| {
            let y = first + row as u16;
            (
                Rect::new(self.rect.x + 2, y, self.rect.width - 4, 1),
                *pairs,
            )
        })
    }
}

fn question<'a>(
    area: Rect,
    body: &[Line],
    keys_row: Keys<'a>,
    max_width: u16,
) -> Option<Question<'a>> {
    if !dialog_fits(area) {
        return None;
    }
    let width = area.width.saturating_sub(4).min(max_width);
    let inner_width = width.saturating_sub(4).max(1);
    let body_rows = wrapped_rows(body, inner_width);
    let key_rows = key_rows(keys_row, usize::from(inner_width))?;
    // The frame, a blank row above the body and one above the keys.
    let height = body_rows + key_rows.len() as u16 + 4;
    if height > area.height.saturating_sub(2) {
        return None;
    }
    Some(Question {
        rect: Rect::new(
            area.x + (area.width - width) / 2,
            area.y + (area.height - height) / 3,
            width,
            height,
        ),
        body_rows,
        key_rows,
    })
}

/// Whether a question shows whole in `area`: every row of its body, as it
/// wraps, and every key. `dialog` draws by the same rule, and a handler
/// that takes an answer before the next draw asks it too, so a choice that
/// is not on screen, or whose alternatives are not, is never accepted.
pub fn question_fits(area: Rect, body: &[Line], keys_row: Keys, max_width: u16) -> bool {
    question(area, body, keys_row, max_width).is_some()
}

/// The rows `body` takes when wrapped at words in `width` cells, found by
/// wrapping it exactly as it is drawn.
fn wrapped_rows(body: &[Line], width: u16) -> u16 {
    use ratatui::widgets::Widget;
    // No question is this long; one that is fits no window.
    const MOST: u16 = 48;
    let area = Rect::new(0, 0, width, MOST);
    let mut scratch = ratatui::buffer::Buffer::empty(area);
    ratatui::widgets::Paragraph::new(body.to_vec())
        .wrap(ratatui::widgets::Wrap { trim: false })
        .render(area, &mut scratch);
    (0..MOST)
        .rev()
        .find(|y| (0..width).any(|x| scratch[(x, *y)].symbol() != " "))
        .map_or(1, |y| y + 1)
}

/// The keys in as many rows of `width` cells as they need, each row as
/// `keys` draws it. `None` when a key is too wide for a row of its own.
fn key_rows<'a>(pairs: Keys<'a>, width: usize) -> Option<Vec<Keys<'a>>> {
    let mut rows = Vec::new();
    let (mut start, mut used) = (0, 0);
    for (index, (key, action)) in pairs.iter().enumerate() {
        let needed = key_width(key, action);
        if width.saturating_sub(used) < needed {
            if width < needed {
                return None;
            }
            rows.push(&pairs[start..index]);
            (start, used) = (index, 0);
        }
        used += needed + KEY_GAP;
    }
    rows.push(&pairs[start..]);
    Some(rows)
}

fn resize_notice(frame: &mut Frame) {
    let area = frame.area();
    frame.render_widget(Clear, area);
    frame.render_widget(
        ratatui::widgets::Paragraph::new("Resize to confirm · Esc cancels")
            .wrap(ratatui::widgets::Wrap { trim: true })
            .style(surface()),
        area,
    );
}

/// A centered question sized to its body, with its keys below it. It is
/// drawn whole or not at all: every row of the body and every key, with
/// the keys on more rows where the window is narrow. Returns whether it
/// was drawn. Otherwise a resize notice that keeps cancelling available
/// takes its place, and the caller must not accept an answer.
pub fn dialog(
    frame: &mut Frame,
    title: &str,
    body: &[Line],
    keys_row: Keys,
    max_width: u16,
) -> bool {
    let Some(shape) = question(frame.area(), body, keys_row, max_width) else {
        resize_notice(frame);
        return false;
    };
    let inner = panel(frame, shape.rect, title, None);
    frame.render_widget(
        ratatui::widgets::Paragraph::new(body.to_vec())
            .wrap(ratatui::widgets::Wrap { trim: false })
            .style(surface()),
        Rect::new(inner.x + 1, inner.y + 1, inner.width - 2, shape.body_rows),
    );
    for (row, pairs) in shape.key_areas() {
        keys(frame, row, pairs);
    }
    true
}

/// The key that a click at `at` stands for, when it is on one of the answers
/// of a question drawn in `area`.
pub fn answer_at(
    area: Rect,
    body: &[Line],
    keys_row: Keys,
    max_width: u16,
    at: Position,
) -> Option<KeyCode> {
    question(area, body, keys_row, max_width)?
        .key_areas()
        .find_map(|(row, pairs)| key_at(row, pairs, at))
}

/// The frame of a dialog around one field, with room for `note` below it.
/// The field stays where it is when a note comes or goes. Returns the panel
/// and the area in it for both, or `None` when the dialog does not fit and a
/// resize notice stands in for it.
pub fn field_frame(
    frame: &mut Frame,
    title: &str,
    note: Option<&Line>,
    pairs: Keys,
    max_width: u16,
) -> Option<(Rect, Rect)> {
    /// Rows a note may take.
    const MOST: u16 = 2;
    let area = frame.area();
    if area.width < 24 || area.height < 3 + MOST {
        resize_notice(frame);
        return None;
    }
    let width = area.width.saturating_sub(4).min(max_width);
    let rows = note.map_or(0, |note| {
        wrapped_rows(std::slice::from_ref(note), width - 4).min(MOST)
    });
    let rect = Rect::new(
        area.x + (area.width - width) / 2,
        area.y + (area.height - 3 - MOST) / 3,
        width,
        3 + rows,
    );
    let inner = panel(frame, rect, title, None);
    hints(frame, rect, &hint_text(pairs));
    let body = Rect::new(inner.x + 1, inner.y, inner.width - 2, inner.height);
    Some((rect, body))
}

/// Blank cells between a question's keys.
const KEY_GAP: usize = 3;

/// The cells a key and its action take, with a blank between them.
fn key_width(key: &str, action: &str) -> usize {
    UnicodeWidthStr::width(key) + 1 + UnicodeWidthStr::width(action)
}

/// The keys that fit in `row` and the cells each takes with its action.
fn key_cells<'a>(row: Rect, pairs: Keys<'a>) -> impl Iterator<Item = (Rect, &'a str, &'a str)> {
    let mut x = row.x;
    pairs.iter().map_while(move |(key, action)| {
        let needed = key_width(key, action) as u16;
        if row.right().saturating_sub(x) < needed {
            return None;
        }
        let cells = Rect::new(x, row.y, needed, 1);
        x += needed + KEY_GAP as u16;
        Some((cells, *key, *action))
    })
}

/// The key drawn at `at` in a row of them.
pub fn key_at(row: Rect, pairs: Keys, at: Position) -> Option<KeyCode> {
    key_cells(row, pairs)
        .find(|(cells, ..)| cells.contains(at))
        .map(|(_, key, _)| key_code(key))
}

/// Keys in the accent color, each followed by its action, for dialogs. The
/// one Enter takes stands out as the chosen row of a list does.
pub fn keys(frame: &mut Frame, row: Rect, pairs: Keys) {
    for (cells, key, action) in key_cells(row, pairs) {
        let buffer = frame.buffer_mut();
        let base = if action.ends_with(ENTER) {
            let base = theme::row(surface());
            // One more cell on either side, inside the frame and the gaps.
            let button = Rect::new(cells.x - 1, cells.y, cells.width + 2, 1);
            buffer.set_style(button, base);
            base.add_modifier(Modifier::BOLD)
        } else {
            surface()
        };
        let accent = base
            .fg(theme::palette().accent)
            .add_modifier(Modifier::BOLD);
        buffer.set_string(cells.x, cells.y, key, accent);
        let after = cells.x + UnicodeWidthStr::width(key) as u16 + 1;
        buffer.set_string(after, cells.y, action, base);
    }
}

pub fn clipped(text: &str, max: usize) -> String {
    if UnicodeWidthStr::width(text) <= max {
        return text.into();
    }
    if max == 0 {
        return String::new();
    }
    let mut output = String::new();
    let mut used = 0;
    for grapheme in text.graphemes(true) {
        let width = UnicodeWidthStr::width(grapheme);
        if used + width > max - 1 {
            break;
        }
        output.push_str(grapheme);
        used += width;
    }
    output.push('…');
    output
}

/// The end of `text` that fits `max` cells, after an ellipsis when its
/// start is cut: for paths, whose tail tells them apart.
pub fn clipped_suffix(text: &str, max: usize) -> String {
    if UnicodeWidthStr::width(text) <= max {
        return text.to_owned();
    }
    if max == 0 {
        return String::new();
    }
    let mut remaining = max - 1;
    let mut start = text.len();
    for (index, grapheme) in text.grapheme_indices(true).rev() {
        let cells = UnicodeWidthStr::width(grapheme);
        if cells > remaining {
            break;
        }
        remaining -= cells;
        start = index;
    }
    format!("…{}", &text[start..])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn highlights_prefer_substrings_then_ordered_letters() {
        let marks = |label, query| -> String {
            highlights(label, query)
                .into_iter()
                .map(|m| if m { '^' } else { ' ' })
                .collect()
        };
        assert_eq!(marks("Find and replace", "rep"), "         ^^^    ");
        assert_eq!(marks("Go to heading…", "gth"), "^  ^  ^       ");
        assert_eq!(marks("Save as…", "SAVE"), "^^^^    ");
        assert_eq!(marks("Save", "zz"), "    ");
        assert_eq!(marks("界面", "面"), " ^");
    }

    #[test]
    fn a_huge_paste_in_a_prompt_costs_no_more_than_what_is_shown() {
        use ratatui::{Terminal, backend::TestBackend};
        let draw = |query: &Document| {
            let mut terminal = Terminal::new(TestBackend::new(12, 1)).unwrap();
            let mut caret = (0, 0);
            terminal
                .draw(|frame| caret = prompt(frame, frame.area(), query, ""))
                .unwrap();
            let buffer = terminal.backend().buffer();
            let row: String = (2..12).map(|x| buffer[(x, 0)].symbol()).collect();
            (row, caret.0 - 2)
        };
        let query = |text: &str| {
            let mut query = Document::new(text);
            query.set_caret(text.len()).unwrap();
            query
        };
        assert_eq!(draw(&query("abc")), ("abc       ".into(), 3));
        assert_eq!(draw(&query("abcdefghijkl")), ("defghijkl ".into(), 9));
        // The caret is after what is drawn, also of what has no width.
        let (row, caret) = draw(&query("a\u{200b}b"));
        assert_eq!(row.trim_end().chars().count(), usize::from(caret));
        let long = query(&"pasted text ".repeat(20_000));
        let spent = crate::cpu_time::spent(|| {
            assert_eq!(draw(&long), ("ted text  ".into(), 9));
        });
        assert!(spent < std::time::Duration::from_secs(1), "{spent:?}");
    }

    #[test]
    fn a_selected_row_is_marked_without_reverse_video() {
        use ratatui::{Terminal, backend::TestBackend};
        let draw = |theme, selected| {
            crate::theme::set_theme(theme);
            let mut terminal = Terminal::new(TestBackend::new(30, 1)).unwrap();
            terminal
                .draw(|frame| item(frame, frame.area(), "Save document", "", selected, "sa"))
                .unwrap();
            let buffer = terminal.backend().buffer();
            (buffer[(2, 0)].style(), buffer[(6, 0)].style())
        };
        for theme in [crate::theme::Theme::Terminal, crate::theme::Theme::Dark] {
            for selected in [false, true] {
                let (matched, plain) = draw(theme, selected);
                assert_eq!(matched.fg, Some(theme.palette().accent));
                assert_ne!(plain.fg, matched.fg);
                assert_eq!(plain.bg, matched.bg);
                assert!(!plain.add_modifier.contains(Modifier::REVERSED));
                assert_eq!(plain.add_modifier.contains(Modifier::BOLD), selected);
            }
        }
        crate::theme::set_theme(crate::theme::Theme::Terminal);
    }

    #[test]
    fn no_slivers_of_the_page_show_beside_a_panel() {
        use ratatui::{Terminal, backend::TestBackend};
        for (window, beside) in [(80, " "), (100, "x")] {
            let mut terminal = Terminal::new(TestBackend::new(window, 9)).unwrap();
            terminal
                .draw(|frame| {
                    let page = vec![Line::from("x".repeat(usize::from(window))); 9];
                    frame.render_widget(ratatui::widgets::Paragraph::new(page), frame.area());
                    panel(frame, Rect::new((window - 76) / 2, 3, 76, 4), "List", None);
                })
                .unwrap();
            let buffer = terminal.backend().buffer();
            for y in 0..9 {
                let expected = if (3..7).contains(&y) { beside } else { "x" };
                assert_eq!(buffer[(0, y)].symbol(), expected);
                assert_eq!(buffer[(window - 1, y)].symbol(), expected);
            }
        }
    }

    #[test]
    fn a_question_is_drawn_whole_or_not_at_all() {
        use ratatui::{Terminal, backend::TestBackend};
        let replace: &'static [(&'static str, &'static str)] = &[
            ("Y", "Replace"),
            ("N", "Choose another name"),
            ("Esc", "Cancel"),
        ];
        type Keys = &'static [(&'static str, &'static str)];
        let questions: [(&str, Vec<&str>, Keys, u16); 3] = [
            (
                "Replace file?",
                vec![
                    "a-rather-long-file-name.md is a link to /somewhere/else/target.md.",
                    "Replace that file with this document? What it holds now will be lost.",
                ],
                replace,
                78,
            ),
            (
                "Unsaved document",
                vec![
                    "untitled 3",
                    "Save changes before quitting?",
                    "Other unsaved tabs are checked next; cancelling keeps every tab.",
                ],
                &[("Y", "Save"), ("N", "Discard"), ("Esc", "Cancel")],
                72,
            ),
            (
                "Reload from disk",
                vec![
                    "Replace local edits with disk text?",
                    "Undo can restore your local edits.",
                ],
                &[("Y", "Reload"), ("N", "Keep editing")],
                60,
            ),
        ];
        for (title, lines, keys_row, max_width) in &questions {
            let body: Vec<Line> = lines.iter().map(|line| Line::from(*line)).collect();
            let mut smallest = None;
            for width in [1u16, 12, 30].into_iter().chain(40..=84).chain([100]) {
                let mut fitted = false;
                for height in 4..=18u16 {
                    let area = Rect::new(0, 0, width, height);
                    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
                    let mut shown = false;
                    terminal
                        .draw(|frame| shown = dialog(frame, title, &body, keys_row, *max_width))
                        .unwrap();
                    // What is drawn and what a handler is told always agree.
                    assert_eq!(shown, question_fits(area, &body, keys_row, *max_width));
                    let buffer = terminal.backend().buffer();
                    let screen: String = (0..height)
                        .flat_map(|y| (0..width).map(move |x| (x, y)))
                        .map(|at| buffer[at].symbol())
                        .collect();
                    let squeezed: String = screen.split_whitespace().collect();
                    let context = format!("{title} at {width}x{height}:\n{screen}");
                    if shown {
                        // Every word of every sentence, and every key with
                        // what it does, is on the screen.
                        for line in lines {
                            for word in line.split_whitespace() {
                                assert!(screen.contains(word), "{word:?} in {context}");
                            }
                        }
                        for (key, action) in keys_row.iter() {
                            let pair: String =
                                format!("{key}{action}").split_whitespace().collect();
                            assert!(squeezed.contains(&pair), "{pair:?} in {context}");
                        }
                        assert!(screen.contains(title), "{context}");
                        // More rows never take a question away.
                        fitted = true;
                        smallest.get_or_insert((width, height));
                    } else {
                        assert!(!fitted, "{context}");
                        // Nothing of the question, and no key that answers
                        // it, is offered: only the way out.
                        assert!(!screen.contains(title), "{context}");
                        for (key, action) in keys_row.iter().filter(|(key, _)| *key != "Esc") {
                            let chip = format!("{key} {action}");
                            assert!(!screen.contains(&chip), "{chip:?} in {context}");
                        }
                    }
                }
            }
            // No question fits the smallest window dialogs are drawn in
            // unless all of it does, and each fits an ordinary one.
            let (width, height) = smallest.expect("the question fits some window");
            assert!(width >= 44 && height >= 9, "{title} at {width}x{height}");
            assert!(question_fits(
                Rect::new(0, 0, 80, 24),
                &body,
                keys_row,
                *max_width
            ));
        }
        // The replace question, cut short at 44 by 9 before, waits for room
        // there and shows its keys on rows of their own once it has it.
        let body: Vec<Line> = questions[0]
            .1
            .iter()
            .map(|line| Line::from(*line))
            .collect();
        assert!(!question_fits(Rect::new(0, 0, 44, 9), &body, replace, 78));
        assert!(!question_fits(Rect::new(0, 0, 44, 12), &body, replace, 78));
        assert!(question_fits(Rect::new(0, 0, 44, 16), &body, replace, 78));
        assert!(question_fits(Rect::new(0, 0, 80, 9), &body, replace, 78));
        assert_eq!(key_rows(replace, 30).map(|rows| rows.len()), Some(3));
        assert_eq!(key_rows(replace, 36).map(|rows| rows.len()), Some(2));
        assert_eq!(key_rows(replace, 52).map(|rows| rows.len()), Some(1));
        assert_eq!(key_rows(replace, 20), None);
    }
}
