//! The terminal theme, once the terminal has said what its colors are.
//!
//! Its palette is then derived exactly as the built-in themes' palettes are,
//! in explicit colors, so every surface and ink has known contrast. Only as a
//! frame is finished do the colors that are the terminal's own turn back into
//! them: its background and foreground, and the entries of its palette.
use super::{
    BuiltinTheme, Palette, Syntax, Theme, contrast, current_theme, derive_palette, mix, rgb,
    terminal_palette,
};
use crate::terminal_colors::{Report, Rgb};
use ratatui::{
    buffer::Buffer,
    style::{Color, Modifier},
};
use std::cell::Cell;

#[derive(Clone, Copy)]
struct Reported {
    report: Report,
    palette: Palette,
    truecolor: bool,
}

thread_local! {
    static REPORTED: Cell<Option<Reported>> = const { Cell::new(None) };
    /// Counts the changes, so that a view can tell it was styled before one.
    static CHANGES: Cell<u32> = const { Cell::new(0) };
    static COLORLESS: Cell<bool> = const { Cell::new(false) };
    static AWAITED: Cell<bool> = const { Cell::new(false) };
}

/// Stands for the surface under code until the terminal's colors are in, so
/// that text breaks into rows as it will then. Never sent to the terminal.
const UNKNOWN_SURFACE: Color = Color::Black;

/// Draw with weight alone while the terminal's colors are on their way, so
/// that they join a page that otherwise stays as it is, instead of taking the
/// place of others. Returns whether anything looks different.
pub fn set_awaited(on: bool) -> bool {
    if AWAITED.replace(on) == on || is_known() {
        return false;
    }
    CHANGES.set(CHANGES.get().wrapping_add(1));
    current_theme() == Theme::Terminal
}

/// The palette without a report.
pub(super) fn unreported() -> Palette {
    use Color::Reset;
    let plain = terminal_palette();
    if !AWAITED.get() {
        return plain;
    }
    Palette {
        accent: Reset,
        heading: Reset,
        link: Reset,
        code: Reset,
        code_background: UNKNOWN_SURFACE,
        matched: Reset,
        recent: Reset,
        list_marker: Reset,
        unsaved: Reset,
        callouts: [Reset; 5],
        syntax: Syntax {
            comment: plain.syntax.comment,
            keyword: Reset,
            types: Reset,
            function: Reset,
            string: Reset,
            escape: Reset,
            constant: Reset,
            operator: Reset,
            punctuation: Reset,
            special: Reset,
            property: Reset,
            tag: Reset,
            variable: Reset,
            inserted: Reset,
            deleted: Reset,
        },
        ..plain
    }
}

/// Draw the terminal theme without colors, as `NO_COLOR` asks. A theme the
/// user chose by name is a wish for colors and keeps them.
pub fn set_colorless(on: bool) {
    COLORLESS.set(on);
}

pub fn colorless() -> bool {
    COLORLESS.get()
}

/// Identifies the colors in use, for whatever is styled ahead of drawing.
pub fn look() -> (Theme, u32) {
    (current_theme(), CHANGES.get())
}

/// Take the terminal's colors. Returns whether anything looks different.
pub fn set_reported(report: Option<Report>, truecolor: bool) -> bool {
    let reported = report.and_then(|report| {
        derive(&report).map(|palette| Reported {
            report,
            palette,
            truecolor,
        })
    });
    let key = |reported: Option<Reported>| reported.map(|r| (r.report, r.truecolor));
    if key(reported) == key(REPORTED.get()) {
        return false;
    }
    REPORTED.set(reported);
    CHANGES.set(CHANGES.get().wrapping_add(1));
    current_theme() == Theme::Terminal
}

pub(super) fn is_known() -> bool {
    REPORTED.with(|reported| reported.get().is_some())
}

pub(super) fn palette() -> Option<Palette> {
    REPORTED.get().map(|reported| reported.palette)
}

fn number([r, g, b]: Rgb) -> u32 {
    u32::from(r) << 16 | u32::from(g) << 8 | u32::from(b)
}

fn explicit([r, g, b]: Rgb) -> Color {
    Color::Rgb(r, g, b)
}

/// `None` when the two colors can hardly be what the terminal draws with.
fn derive(report: &Report) -> Option<Palette> {
    let background = explicit(report.background);
    let foreground = explicit(report.foreground);
    if contrast(foreground, background) < 1.5 {
        return None;
    }
    let channels = |color| {
        let [r, g, b] = super::channels(color);
        number([r, g, b])
    };
    // Entries it did not name stand in only for tints; see below.
    let neutral = channels(mix(background, foreground, 650));
    let named = report.palette;
    let entry = |index: usize| named[index].map_or(neutral, number);
    let tint = if named[4].is_some() {
        mix(background, rgb(entry(4)), 320)
    } else {
        mix(background, foreground, 200)
    };
    let mut derived = derive_palette(&BuiltinTheme {
        name: "Terminal",
        id: "terminal",
        background: number(report.background),
        foreground: number(report.foreground),
        selection_background: channels(tint),
        selection_foreground: number(report.foreground),
        ansi: std::array::from_fn(entry),
    });
    // Ordinary text keeps the ink the user chose, whatever its contrast.
    derived.foreground = foreground;
    if named[1..=6].iter().all(Option::is_some) {
        return Some(derived);
    }
    // Only the page is known: its surfaces are, its colors are not.
    let plain = terminal_palette();
    Some(Palette {
        background: derived.background,
        foreground: derived.foreground,
        muted: derived.muted,
        faint: derived.faint,
        quote: derived.quote,
        code_background: derived.code_background,
        cursorline: derived.cursorline,
        row: derived.row,
        selection: derived.selection,
        selection_text: derived.selection_text,
        syntax: Syntax {
            comment: derived.muted,
            function: derived.foreground,
            operator: derived.foreground,
            punctuation: derived.foreground,
            property: derived.foreground,
            variable: derived.foreground,
            ..plain.syntax
        },
        ..plain
    })
}

/// Turn a finished frame's colors into those the terminal is to be sent.
///
/// Without a report, the terminal theme's secondary ink is the terminal's own
/// text drawn faint. Its "bright black" is not used for that: some palettes
/// make it the color of the background, where the text would vanish.
/// `Color::DarkGray` stands for it while drawing.
pub fn settle(buffer: &mut Buffer) {
    if current_theme() != Theme::Terminal {
        return;
    }
    let Some(reported) = REPORTED.get() else {
        for cell in &mut buffer.content {
            if cell.bg == UNKNOWN_SURFACE {
                cell.bg = Color::Reset;
            }
            if cell.fg == Color::DarkGray {
                // Bold with it would be lost on the next bold cell, since one
                // code ends both.
                cell.fg = Color::Reset;
                cell.modifier.remove(Modifier::BOLD);
                cell.modifier.insert(Modifier::DIM);
            }
        }
        if colorless() {
            drain(buffer);
        }
        return;
    };
    let mut known: Vec<((Color, bool), Color)> = Vec::new();
    let mut emit = |color: Color, surface: bool| {
        if !matches!(color, Color::Rgb(..)) {
            return color;
        }
        let key = (color, surface);
        if let Some((_, emitted)) = known.iter().find(|(from, _)| *from == key) {
            return *emitted;
        }
        let emitted = reported.emit(color, surface);
        known.push((key, emitted));
        emitted
    };
    for cell in &mut buffer.content {
        cell.fg = emit(cell.fg, false);
        cell.bg = emit(cell.bg, true);
    }
}

/// Say with weight, reverse video and underlines what colors said. All that
/// has a background of its own here are the matches of a search.
fn drain(buffer: &mut Buffer) {
    let current = terminal_palette().search_active;
    for cell in &mut buffer.content {
        if cell.bg == current {
            cell.modifier.insert(Modifier::BOLD | Modifier::REVERSED);
        } else if cell.bg != Color::Reset {
            cell.modifier.insert(Modifier::BOLD | Modifier::UNDERLINED);
        }
        cell.fg = Color::Reset;
        cell.bg = Color::Reset;
    }
}

const NAMED: [Color; 16] = [
    Color::Black,
    Color::Red,
    Color::Green,
    Color::Yellow,
    Color::Blue,
    Color::Magenta,
    Color::Cyan,
    Color::Gray,
    Color::DarkGray,
    Color::LightRed,
    Color::LightGreen,
    Color::LightYellow,
    Color::LightBlue,
    Color::LightMagenta,
    Color::LightCyan,
    Color::White,
];

impl Reported {
    fn emit(&self, color: Color, surface: bool) -> Color {
        let own = if surface {
            self.report.background
        } else {
            self.report.foreground
        };
        if color == explicit(own) {
            return Color::Reset;
        }
        let entry = self
            .report
            .palette
            .iter()
            .position(|entry| entry.is_some_and(|entry| explicit(entry) == color));
        if let Some(index) = entry {
            return NAMED[index];
        }
        if self.truecolor {
            return color;
        }
        nearest(color, surface, &self.report)
    }
}

/// The nearest of the 256 colors that every such terminal agrees on. They are
/// coarse, so a surface has to stay about as light as it was meant to be, yet
/// not vanish into the page nor take from the text on it, and ink has to stand
/// out about as much. Any stricter about the light, and a pale tint would turn
/// into a loud one.
fn nearest(color: Color, surface: bool, report: &Report) -> Color {
    let page = explicit(report.background);
    let text = explicit(report.foreground);
    let fits = |candidate: Color| {
        if surface {
            contrast(candidate, color) <= 1.2
                && contrast(candidate, page) >= 1.05
                && contrast(candidate, text) >= 0.9 * contrast(color, text)
        } else {
            contrast(candidate, page) >= 0.9 * contrast(color, page)
        }
    };
    let [r, g, b] = super::channels(color).map(i32::from);
    let distance = |other: Color| {
        let [x, y, z] = super::channels(other).map(i32::from);
        let (red, green, blue) = (r - x, g - y, b - z);
        // Green weighs most in what the eye calls near.
        2 * red * red + 4 * green * green + 3 * blue * blue
    };
    (16..=255u8)
        .map(|index| (index, cube(index)))
        .min_by_key(|(_, candidate)| (!fits(*candidate), distance(*candidate)))
        .map_or(color, |(index, _)| Color::Indexed(index))
}

/// The fixed part of the 256-color palette: a 6 by 6 by 6 cube, then grays.
fn cube(index: u8) -> Color {
    if index >= 232 {
        let gray = 8 + 10 * (index - 232);
        return Color::Rgb(gray, gray, gray);
    }
    let level = |step: u8| if step == 0 { 0 } else { 55 + 40 * step };
    let index = index - 16;
    Color::Rgb(level(index / 36), level(index / 6 % 6), level(index % 6))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{BUILTINS, document_style, set_theme};
    use ratatui::layout::Rect;

    fn bytes(value: u32) -> Rgb {
        [(value >> 16) as u8, (value >> 8) as u8, value as u8]
    }

    fn report(theme: &BuiltinTheme) -> Report {
        Report {
            foreground: bytes(theme.foreground),
            background: bytes(theme.background),
            palette: theme.ansi.map(|entry| Some(bytes(entry))),
        }
    }

    /// The colors a cell is seen in, once sent and drawn by that terminal.
    fn seen(color: Color, surface: bool, report: &Report) -> Color {
        match color {
            Color::Reset if surface => explicit(report.background),
            Color::Reset => explicit(report.foreground),
            Color::Rgb(..) => color,
            Color::Indexed(index) => cube(index),
            named => {
                let index = NAMED.iter().position(|entry| *entry == named).unwrap();
                explicit(report.palette[index].unwrap())
            }
        }
    }

    #[test]
    fn any_terminal_gets_readable_text_on_visible_surfaces() {
        // Every built-in theme's colors are some terminal's.
        let mut hard = Vec::new();
        for theme in BUILTINS {
            let report = report(theme);
            let Some(p) = derive(&report) else {
                panic!("{} is rejected", theme.name);
            };
            for truecolor in [true, false] {
                let reported = Reported {
                    report,
                    palette: p,
                    truecolor,
                };
                let ratio = |ink: Color, surface: Color| {
                    let ink = seen(reported.emit(ink, false), false, &report);
                    let surface = seen(reported.emit(surface, true), true, &report);
                    contrast(ink, surface)
                };
                // The 256 colors are coarse, so they get some slack.
                let least: f64 = if truecolor { 4.4 } else { 3.4 };
                for (role, ink, surface) in [
                    ("text", p.foreground, p.background),
                    ("selected text", p.selection_text, p.selection),
                    ("text on a row", p.foreground, p.row),
                    ("text at the caret", p.foreground, p.cursorline),
                    ("text in code", p.foreground, p.code_background),
                    ("dim", p.muted, p.background),
                    ("dim on a row", p.muted, p.row),
                    ("heading", p.heading, p.background),
                    ("accent", p.accent, p.row),
                    ("match", p.matched, p.row),
                    ("recent", p.recent, p.row),
                    ("current match", p.search_active_text, p.search_active),
                ] {
                    let ratio = ratio(ink, surface);
                    // Ordinary text is as readable as the terminal's own.
                    let least = if ink == p.foreground {
                        least.min(0.8 * contrast(p.foreground, p.background))
                    } else {
                        least
                    };
                    if ratio < least {
                        hard.push(format!(
                            "{} {role}, truecolor {truecolor}: {ratio:.2}",
                            theme.name
                        ));
                    }
                }
                if !truecolor {
                    for surface in [p.row, p.selection, p.cursorline, p.code_background] {
                        let drawn = seen(reported.emit(surface, true), true, &report);
                        assert!(
                            surface == p.background || drawn != p.background,
                            "{}",
                            theme.name
                        );
                    }
                }
            }
        }
        assert!(
            hard.is_empty(),
            "{} hard to read:\n{}",
            hard.len(),
            hard.join("\n")
        );
    }

    #[test]
    fn a_pale_selection_stays_pale_in_256_colors() {
        let selection = Color::Rgb(0xaa, 0xc7, 0xe7);
        let report = Report {
            foreground: [0x24, 0x29, 0x32],
            background: [0xf5, 0xf3, 0xed],
            palette: [None; 16],
        };
        // Not 116, a turquoise about as light as it.
        assert_eq!(nearest(selection, true, &report), Color::Indexed(152));
        assert_eq!(cube(152), Color::Rgb(0xaf, 0xd7, 0xd7));
    }

    #[test]
    fn colors_join_a_page_that_stays_as_it_is() {
        set_theme(Theme::Terminal);
        let source = "# Title\n\nWords and `code` and [a link](x), `more` of it.\n";
        let draw = || {
            let mut app = crate::workspace::Workspace::open(None).unwrap();
            app.handle_event(crossterm::event::Event::Paste(source.into()));
            let mut terminal =
                ratatui::Terminal::new(ratatui::backend::TestBackend::new(24, 12)).unwrap();
            terminal
                .draw(|frame| {
                    app.draw(frame);
                })
                .unwrap();
            terminal.backend().buffer().clone()
        };
        let text = |buffer: &Buffer| -> String {
            buffer.content.iter().map(|cell| cell.symbol()).collect()
        };
        assert!(set_awaited(true));
        assert!(!set_awaited(true));
        let before = draw();
        for cell in &before.content {
            assert_eq!((cell.fg, cell.bg), (Color::Reset, Color::Reset));
        }
        assert!(set_reported(Some(report(&BUILTINS[0])), true));
        // The report already says it all.
        assert!(!set_awaited(false));
        let after = draw();
        set_reported(None, true);
        assert_eq!(text(&before), text(&after));
        assert!(after.content.iter().any(|cell| cell.fg != Color::Reset));
        // A terminal that keeps its colors to itself gets the plain ones.
        set_awaited(true);
        assert!(set_awaited(false));
        assert_eq!(Theme::Terminal.palette().heading, Color::Magenta);
    }

    #[test]
    fn without_colors_every_mark_still_shows() {
        set_theme(Theme::Terminal);
        set_colorless(true);
        let p = Theme::Terminal.palette();
        let mut buffer = Buffer::empty(Rect::new(0, 0, 6, 1));
        let page = document_style();
        for (x, style) in [
            page,
            page.fg(p.heading).add_modifier(Modifier::BOLD),
            page.fg(p.muted),
            crate::theme::selected(page.fg(p.link)),
            crate::theme::found(page, true),
            crate::theme::found(page, false),
        ]
        .into_iter()
        .enumerate()
        {
            buffer.set_string(x as u16, 0, "x", style);
        }
        settle(&mut buffer);
        set_colorless(false);
        let mut looks = Vec::new();
        for cell in &buffer.content {
            assert_eq!((cell.fg, cell.bg), (Color::Reset, Color::Reset));
            assert!(!looks.contains(&cell.modifier), "{:?}", cell.modifier);
            looks.push(cell.modifier);
        }
        assert!(looks[3].contains(Modifier::REVERSED));
        assert!(looks[4].contains(Modifier::REVERSED));
    }

    #[test]
    fn the_terminals_own_colors_are_sent_as_its_own() {
        let theme = BUILTINS
            .iter()
            .find(|theme| theme.name == "Catppuccin Mocha")
            .unwrap();
        set_theme(Theme::Terminal);
        let before = look();
        assert!(set_reported(Some(report(theme)), true));
        assert!(!set_reported(Some(report(theme)), true));
        assert_ne!(look(), before);
        assert!(Theme::Terminal.is_rgb());
        let p = Theme::Terminal.palette();
        let mut buffer = Buffer::empty(Rect::new(0, 0, 4, 1));
        buffer.set_string(0, 0, "a", document_style());
        buffer.set_string(1, 0, "b", document_style().fg(p.heading));
        buffer.set_string(2, 0, "c", document_style().bg(p.row));
        // Page-colored ink on a mark is not the terminal's foreground.
        let mark = document_style().fg(p.background).bg(p.search_active);
        buffer.set_string(3, 0, "d", mark);
        settle(&mut buffer);
        assert_eq!(
            (buffer[(0, 0)].fg, buffer[(0, 0)].bg),
            (Color::Reset, Color::Reset)
        );
        assert_eq!(buffer[(1, 0)].fg, Color::Blue);
        assert_eq!(buffer[(2, 0)].bg, p.row);
        assert_eq!(
            (buffer[(3, 0)].fg, buffer[(3, 0)].bg),
            (p.background, Color::Yellow)
        );
        // Nor does selected text need reverse video now.
        let selected = crate::theme::selected(document_style());
        assert_eq!(selected.bg, Some(p.selection));
        assert!(!selected.add_modifier.contains(Modifier::REVERSED));
        assert!(set_reported(None, true));
        assert!(!Theme::Terminal.is_rgb());
    }

    #[test]
    fn a_page_without_a_palette_gets_surfaces_and_keeps_the_plain_inks() {
        let report = Report {
            foreground: [30, 30, 30],
            background: [250, 250, 245],
            palette: [None; 16],
        };
        let p = derive(&report).unwrap();
        let plain = terminal_palette();
        assert_ne!(p.row, p.background);
        assert_ne!(p.code_background, p.background);
        assert!(contrast(p.selection_text, p.selection) >= 4.5);
        assert!(contrast(p.muted, p.background) >= 4.5);
        assert_eq!(p.heading, plain.heading);
        assert_eq!(p.syntax.keyword, plain.syntax.keyword);
        // Two colors that cannot be told apart are not believed.
        let report = Report {
            foreground: [250, 250, 250],
            ..report
        };
        assert!(derive(&report).is_none());
    }
}
