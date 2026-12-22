//! The bottom line: the document's name, whether it has unsaved changes, any
//! message, and where the caret is, in quiet ink on the page itself.
use super::*;

/// A window at least this tall keeps a blank row between the text and the
/// bottom line; shorter ones give it to the text.
const ROOMY: u16 = 16;
/// Blank cells between the parts of the line.
const GAP: usize = 3;

/// The blank rows above the bottom line, and above Find while it is open.
pub(super) fn gap(height: u16) -> u16 {
    u16::from(height >= ROOMY)
}

impl App {
    /// What the line says beside the name: a message, or what Find has no
    /// room for in its own bar.
    fn notice(&self) -> Option<String> {
        if !self.message.is_empty() {
            return Some(safe_text(&self.message));
        }
        if !matches!(self.overlay, Overlay::Search { .. }) {
            return None;
        }
        if !self.search_ready() {
            return Some("No room for Find here".into());
        }
        let count = self.search_count();
        let hidden = !self.search_inline()
            && self.terminal_width.saturating_sub(2)
                < 8 + 8 + 1 + UnicodeWidthStr::width(count.as_str()).max(10) as u16
            && !self.search.query.text().is_empty();
        match (self.search.wrapped, hidden) {
            (true, true) => Some(format!("{count} · Wrapped")),
            (true, false) => Some("Wrapped".into()),
            (false, true) => Some(count),
            (false, false) => None,
        }
    }

    fn caret_line_column(&self) -> (usize, usize) {
        let text = self.document.text();
        let head = self.document.selection().head;
        let line = self.document.line_index(head);
        let before = &text[self.document.line_start(line)..head];
        // A byte order mark is not a character of the first line.
        let before = match line {
            0 => before.strip_prefix('\u{feff}').unwrap_or(before),
            _ => before,
        };
        // Within a line, each ASCII byte is a grapheme of its own.
        let column = if before.is_ascii() {
            before.len()
        } else {
            before.graphemes(true).count()
        };
        (line + 1, column + 1)
    }

    /// The file's own name, else "untitled".
    fn file_name(&self) -> String {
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

    /// Facts about the file that are worth knowing because they are
    /// unusual. An ordinary file has none. That the one on disk differs
    /// outlasts the message about it.
    fn oddities(&self) -> String {
        let text = self.document.text();
        let newline = match pica::editing::preferred_newline(text, 0) {
            "\r\n" => "CRLF",
            "\r" => "CR",
            _ => "",
        };
        let bom = if text.starts_with('\u{feff}') {
            "BOM"
        } else {
            ""
        };
        let disk = match self.last_disk_change {
            // The message says it already.
            _ if self.message_is_error || self.message_origin == MessageOrigin::Disk => "",
            Some(ExternalChange::Changed) => "changed on disk",
            Some(ExternalChange::Missing) => "deleted on disk",
            Some(ExternalChange::Unreadable(_)) => "unreadable on disk",
            Some(ExternalChange::Unchanged) | None => "",
        };
        [disk, newline, bom]
            .into_iter()
            .filter(|fact| !fact.is_empty())
            .collect::<Vec<_>>()
            .join("  ")
    }

    pub(crate) fn draw_footer(&self, frame: &mut Frame, area: Rect) {
        let area = area.intersection(frame.area());
        if area.height < 2 || area.width == 0 {
            return;
        }
        let line = Rect::new(area.x, area.bottom() - 1, area.width, 1);
        let width = usize::from(line.width);
        let colors = palette();
        let quiet = document_style().fg(colors.muted);
        frame.render_widget(Clear, line);
        frame.render_widget(Block::default().style(document_style()), line);

        let cells = |text: &str| UnicodeWidthStr::width(text);
        let dot = if self.document.is_dirty() { 2 } else { 0 };
        let short = self.file_name();
        let name = self.label.clone().unwrap_or_else(|| short.clone());
        let (row, column) = self.caret_line_column();
        let position = format!("{row}:{column}");
        let oddities = self.oddities();
        let whole = if oddities.is_empty() {
            position.clone()
        } else {
            format!("{oddities}   {position}")
        };

        // What does not fit goes in this order: the unusual facts, the
        // folder, the position, and last the end of the name. A message
        // keeps its place over all of them.
        let notice = self.notice();
        let said = notice.as_deref().map_or(0, |notice| cells(notice) + GAP);
        let fits = |name: &str, right: &str| {
            let right = if right.is_empty() {
                0
            } else {
                cells(right) + 2
            };
            cells(name) + dot + said + right <= width
        };
        let choices = [
            (name.as_str(), whole.as_str()),
            (name.as_str(), position.as_str()),
            (short.as_str(), position.as_str()),
            (short.as_str(), ""),
        ];
        let (name, right) = choices
            .into_iter()
            .find(|(name, right)| fits(name, right))
            .map_or_else(
                || {
                    let clipped = if notice.is_some() {
                        String::new()
                    } else {
                        ui::clipped(&short, width.saturating_sub(dot))
                    };
                    (clipped, "")
                },
                |(name, right)| (name.to_owned(), right),
            );

        let buffer = frame.buffer_mut();
        let mut x = line.x;
        if !name.is_empty() {
            buffer.set_string(x, line.y, &name, quiet);
            x += cells(&name) as u16;
            if dot > 0 && usize::from(x - line.x) + dot <= width {
                buffer.set_string(x + 1, line.y, "●", document_style().fg(colors.unsaved));
                x += dot as u16;
            }
        }
        if let Some(notice) = notice {
            if x > line.x {
                x += GAP as u16;
            }
            let style = if self.message_is_error {
                document_style().fg(colors.warning)
            } else {
                document_style()
            };
            let room = usize::from(line.right().saturating_sub(x));
            buffer.set_stringn(x, line.y, ui::clipped(&notice, room), room, style);
        }
        if !right.is_empty() {
            let x = line.right() - cells(right) as u16;
            buffer.set_string(x, line.y, right, quiet);
        }
    }
}
