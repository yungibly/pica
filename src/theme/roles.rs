//! How text in lists, panels, and previews is drawn. Each role starts from the
//! page's own colors, so a view names what a piece of text is and never has
//! to ask whether the theme has a surface or only the terminal's colors.
use super::{current_theme, document_style, palette, reversed};
use ratatui::{
    buffer::Buffer,
    style::{Color, Modifier, Style},
};

/// Stands left of the selected row, in `accent`.
pub const BAR: &str = "▌";

/// Secondary text: folders, counts, positions, hints.
pub fn dim() -> Style {
    document_style().fg(palette().muted)
}

/// Structure that should only just show: rules, separators, line numbers.
pub fn faint() -> Style {
    document_style().fg(palette().faint)
}

/// The one accent color, for the prompt's mark and the selected row's bar.
pub fn accent() -> Style {
    document_style().fg(palette().accent)
}

/// The age of a file that changed a short while ago.
#[allow(dead_code)] // For the picker.
pub fn recent() -> Style {
    document_style().fg(palette().recent)
}

/// `style` on the selected row: a faint surface under it, or bold where the
/// theme has no surface. The row also gets `BAR`, so it never depends on
/// either alone.
pub fn row(style: Style) -> Style {
    let colors = palette();
    let style = style.bg(colors.row);
    if colors.row == colors.background {
        style.add_modifier(Modifier::BOLD)
    } else {
        style
    }
}

/// The letters of a name that the query matched.
pub fn picked(style: Style) -> Style {
    style.fg(palette().accent).add_modifier(Modifier::BOLD)
}

/// The match inside a line of text listed as a search result.
#[allow(dead_code)] // For the picker.
pub fn matched(style: Style) -> Style {
    style.fg(palette().matched).add_modifier(Modifier::BOLD)
}

/// A match marked where it stands in a document or a preview. The current
/// one is solid; the others are quieter.
pub fn found(style: Style, current: bool) -> Style {
    let colors = palette();
    let style = style.remove_modifier(Modifier::REVERSED | Modifier::DIM);
    if current {
        style
            .fg(colors.search_active_text)
            .bg(colors.search_active)
            .add_modifier(Modifier::BOLD)
    } else {
        style.fg(colors.search_text).bg(colors.search)
    }
}

/// Selected text in a one-line field.
pub fn field_selection() -> Style {
    let colors = palette();
    if current_theme().is_rgb() {
        document_style()
            .fg(colors.selection_text)
            .bg(colors.selection)
    } else {
        reversed(document_style())
    }
}

/// The terminal theme's secondary ink is the terminal's own text drawn
/// faint. Its "bright black" is not used for that: some palettes make it the
/// color of the background, where the text would vanish. `Color::DarkGray`
/// stands for it while drawing, and this turns it into the attribute.
pub fn settle(buffer: &mut Buffer) {
    if current_theme().is_rgb() {
        return;
    }
    for cell in &mut buffer.content {
        if cell.fg == Color::DarkGray {
            // Bold with it would be lost on the next bold cell, since one
            // code ends both.
            cell.fg = Color::Reset;
            cell.modifier.remove(Modifier::BOLD);
            cell.modifier.insert(Modifier::DIM);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{Theme, contrast, set_theme};
    use ratatui::layout::Rect;

    #[test]
    fn list_roles_are_readable_on_the_page_and_on_the_selected_row() {
        let mut flat = 0;
        for theme in Theme::all() {
            let p = theme.palette();
            let name = theme.name();
            for (role, ink) in [
                ("text", p.foreground),
                ("dim", p.muted),
                ("accent", p.accent),
                ("match", p.matched),
                ("recent", p.recent),
            ] {
                for (place, surface) in [("page", p.background), ("row", p.row)] {
                    let ratio = contrast(ink, surface);
                    assert!(ratio >= 4.5, "{name} {role} on the {place}: {ratio:.2}");
                }
            }
            flat += usize::from(contrast(p.row, p.background) < 1.08);
            assert!(
                contrast(p.search_active, p.background) >= 1.4,
                "{name} current match"
            );
        }
        // Text that is barely readable on black leaves no room for more.
        assert!(flat <= 16, "{flat} themes hardly show the selected row");
    }

    #[test]
    fn the_terminal_theme_marks_a_row_without_a_surface_or_reverse_video() {
        set_theme(Theme::Terminal);
        let style = row(document_style());
        assert_eq!(
            (style.fg, style.bg),
            (Some(Color::Reset), Some(Color::Reset))
        );
        assert_eq!(style.add_modifier, Modifier::BOLD);
        set_theme(Theme::Dark);
        let style = row(document_style());
        assert_eq!(style.bg, Some(palette().row));
        assert!(!style.add_modifier.contains(Modifier::BOLD));
        set_theme(Theme::Terminal);
    }

    #[test]
    fn dim_text_on_the_terminal_theme_is_its_own_ink_drawn_faint() {
        set_theme(Theme::Terminal);
        let mut buffer = Buffer::empty(Rect::new(0, 0, 4, 1));
        buffer.set_string(0, 0, "a", dim());
        buffer.set_string(1, 0, "b", document_style());
        buffer.set_string(2, 0, "c", accent());
        settle(&mut buffer);
        assert_eq!(buffer[(0, 0)].fg, Color::Reset);
        assert!(buffer[(0, 0)].modifier.contains(Modifier::DIM));
        assert!(!buffer[(1, 0)].modifier.contains(Modifier::DIM));
        assert_eq!(buffer[(2, 0)].fg, palette().accent);
        // Rules and borders must not take a color that some palettes give the
        // page itself.
        assert_eq!(palette().faint, palette().muted);
        // A theme with its own colors is left alone.
        set_theme(Theme::Dark);
        let mut buffer = Buffer::empty(Rect::new(0, 0, 1, 1));
        buffer.set_string(0, 0, "a", document_style().fg(Color::DarkGray));
        settle(&mut buffer);
        assert_eq!(buffer[(0, 0)].fg, Color::DarkGray);
        set_theme(Theme::Terminal);
    }
}
