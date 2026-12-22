//! The query's keys: the ones any text field takes.
use crate::clipboard::Clipboard;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use pica::{Document, Selection};
use unicode_segmentation::UnicodeSegmentation;

/// A query longer than this is a mistake.
const MAX: usize = 1024;

/// What a key did.
pub enum Edit {
    /// Not a field's key.
    Unknown,
    Done,
    /// Something to say, such as that the text was copied.
    Said(String),
}

pub fn key(field: &mut Document, key: KeyEvent, clipboard: &mut Clipboard) -> Edit {
    let held = |modifier| key.modifiers.contains(modifier);
    let shift = held(KeyModifiers::SHIFT);
    let (alt, command) = (held(KeyModifiers::ALT), held(KeyModifiers::SUPER));
    let control = held(KeyModifiers::CONTROL);
    let word = control || alt;
    let end = field.text().len();
    let mut select = |head: usize, extend: bool| {
        let anchor = if extend {
            field.selection().anchor
        } else {
            head
        };
        let _ = field.set_selection(Selection { anchor, head });
    };
    match key.code {
        KeyCode::Home => select(0, shift),
        KeyCode::End => select(end, shift),
        KeyCode::Left if command => select(0, shift),
        KeyCode::Right if command => select(end, shift),
        KeyCode::Left if word => field.move_word_left(shift),
        KeyCode::Right if word => field.move_word_right(shift),
        KeyCode::Left => field.move_left(shift),
        KeyCode::Right => field.move_right(shift),
        KeyCode::Backspace if command => {
            let head = field.selection().range().end;
            let _ = field.set_selection(Selection { anchor: 0, head });
            field.insert("");
        }
        KeyCode::Backspace if word => {
            field.delete_word_backward();
        }
        KeyCode::Delete if word => {
            field.delete_word_forward();
        }
        KeyCode::Backspace => {
            field.backspace();
        }
        KeyCode::Delete => {
            field.delete_forward();
        }
        KeyCode::Char(c) if (control || command) && !alt => match c.to_ascii_lowercase() {
            'a' => field.select_all(),
            'u' => {
                field.select_all();
                field.insert("");
            }
            'z' if shift => {
                field.redo();
            }
            'z' => {
                field.undo();
            }
            'y' => {
                field.redo();
            }
            'c' | 'x' if !field.selection().is_empty() => {
                let said = clipboard.copy(field.selected_text());
                if c.eq_ignore_ascii_case(&'x') {
                    field.insert("");
                }
                return Edit::Said(said);
            }
            'v' => {
                let (text, said) = clipboard.paste();
                return match text {
                    Some(text) => {
                        paste(field, &text);
                        Edit::Done
                    }
                    None => Edit::Said(said),
                };
            }
            _ => return Edit::Unknown,
        },
        KeyCode::Char(c) if !word && !command => insert(field, c.encode_utf8(&mut [0; 4])),
        _ => return Edit::Unknown,
    }
    Edit::Done
}

/// The first line with anything on it: a query is one line.
pub fn paste(field: &mut Document, text: &str) {
    let line = text.lines().find(|line| !line.trim().is_empty());
    insert(field, line.unwrap_or_default().trim_end());
}

pub fn insert(field: &mut Document, text: &str) {
    let clean: String = text
        .chars()
        .map(|c| if c == '\t' { ' ' } else { c })
        .filter(|c| !c.is_control())
        .collect();
    let room = (MAX + field.selection().range().len()).saturating_sub(field.text().len());
    let end = clean
        .grapheme_indices(true)
        .map(|(at, grapheme)| at + grapheme.len())
        .take_while(|end| *end <= room)
        .last();
    if let Some(end) = end {
        field.insert(&clean[..end]);
    }
}
