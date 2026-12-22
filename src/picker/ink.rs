//! The picker's colors, all from the theme.
use crate::theme::{document_style, palette};
use ratatui::style::{Color, Modifier, Style};

pub fn page() -> Style {
    document_style()
}

/// Folders, counts, and what is not in use.
pub fn dim() -> Style {
    page().fg(palette().muted)
}

pub fn folder(base: Style) -> Style {
    base.fg(palette().muted)
}

pub fn rule() -> Style {
    page().fg(palette().faint)
}

pub fn accent() -> Style {
    page().fg(palette().accent).add_modifier(Modifier::BOLD)
}

/// The surface of the selected row.
pub fn selected() -> Style {
    page().bg(palette().cursorline)
}

pub fn bar() -> Style {
    selected().fg(palette().accent)
}

/// Letters the query matched.
pub fn matched(base: Style) -> Style {
    base.fg(palette().accent).add_modifier(Modifier::BOLD)
}

/// The match in a line of text.
pub fn found(base: Style) -> Style {
    base.fg(palette().warning).add_modifier(Modifier::BOLD)
}

/// How long ago a file changed.
pub fn recent(base: Style) -> Style {
    base.fg(match palette().syntax.inserted {
        Color::Reset => Color::Green,
        green => green,
    })
}
