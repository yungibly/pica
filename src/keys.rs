//! Keys as every part of pica reads them: Cmd stands for the key that does the
//! same job without it, and one-line fields share one set of editing keys.
use crate::clipboard::Clipboard;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use pica::{Document, Selection};

/// Modifiers held for a command, never to type: Cmd, which terminals report
/// as Super, and two more no ordinary keyboard has.
const COMMAND: KeyModifiers = KeyModifiers::SUPER
    .union(KeyModifiers::HYPER)
    .union(KeyModifiers::META);

/// Whether the key is held with Cmd, or something like it.
pub fn commanded(key: &KeyEvent) -> bool {
    key.modifiers.intersects(COMMAND)
}

/// Whether the key is held with anything but Shift.
pub fn chord(key: &KeyEvent) -> bool {
    key.modifiers.intersects(
        COMMAND
            .union(KeyModifiers::CONTROL)
            .union(KeyModifiers::ALT),
    )
}

/// The character a key types. Every place that takes text asks here, so a
/// key held for a command never leaves its letter behind.
pub fn typed(key: &KeyEvent) -> Option<char> {
    match key.code {
        KeyCode::Char(c) if !chord(key) && !c.is_control() => Some(c),
        _ => None,
    }
}

/// Whether a key edits the text a character at a time: it types one, or
/// deletes the one beside the caret. A run of such presses undoes together;
/// any other key ends it.
pub fn edits_one(key: &KeyEvent) -> bool {
    let plain = key.modifiers.is_empty() || key.modifiers == KeyModifiers::SHIFT;
    typed(key).is_some() || plain && matches!(key.code, KeyCode::Backspace | KeyCode::Delete)
}

/// Terminals report a letter held with Ctrl and Shift, or Cmd and Shift, in
/// either case. pica compares the lowercase letter and the Shift.
pub fn normalized(mut key: KeyEvent) -> KeyEvent {
    if let KeyCode::Char(c) = key.code
        && c.is_ascii_uppercase()
        && key
            .modifiers
            .intersects(COMMAND.union(KeyModifiers::CONTROL))
    {
        key.code = KeyCode::Char(c.to_ascii_lowercase());
        key.modifiers |= KeyModifiers::SHIFT;
    }
    key
}

/// The key that does without Cmd what `key` does with it in a Mac app, or
/// `None` for one that does nothing.
pub fn from_command(key: &KeyEvent) -> Option<(KeyCode, KeyModifiers)> {
    let shift = key.modifiers & KeyModifiers::SHIFT;
    if key.modifiers - shift != KeyModifiers::SUPER {
        return None;
    }
    let control = KeyModifiers::CONTROL | shift;
    Some(match key.code {
        KeyCode::Left => (KeyCode::Home, shift),
        KeyCode::Right => (KeyCode::End, shift),
        KeyCode::Up => (KeyCode::Home, control),
        KeyCode::Down => (KeyCode::End, control),
        KeyCode::Backspace => (
            KeyCode::Backspace,
            KeyModifiers::CONTROL | KeyModifiers::SHIFT,
        ),
        // Find again, forwards and backwards.
        KeyCode::Char('g') => (KeyCode::F(3), shift),
        KeyCode::Char(
            c @ ('a' | 'b' | 'c' | 'i' | 'n' | 'o' | 'q' | 't' | 'v' | 'w' | 'x' | '/'),
        ) if shift.is_empty() => (KeyCode::Char(c), control),
        KeyCode::Char(c @ ('f' | 'p' | 's' | 'z')) => (KeyCode::Char(c), control),
        _ => return None,
    })
}

/// Which way a key moves by a word: `true` for right. Ctrl or Option with an
/// arrow, and Alt+B and Alt+F, which Mac terminals send for Option with one.
pub fn word(key: &KeyEvent) -> Option<bool> {
    let control = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    match key.code {
        KeyCode::Left if control || alt => Some(false),
        KeyCode::Right if control || alt => Some(true),
        KeyCode::Char('b' | 'B') if alt && !control => Some(false),
        KeyCode::Char('f' | 'F') if alt && !control => Some(true),
        _ => None,
    }
}

/// Whether a key closes the list in front: Esc and Ctrl+W, and no other. A
/// key that opened a list does not close it when pressed again, or what is
/// typed next would land in the text behind it.
pub fn closes_list(key: &KeyEvent) -> bool {
    match key.code {
        KeyCode::Esc => true,
        KeyCode::Char('w') => key.modifiers.contains(KeyModifiers::CONTROL),
        _ => false,
    }
}

/// What a key does in a one-line text field.
pub enum Field {
    /// Not a key for a text field.
    Other,
    /// Done, with what there is to say about it.
    Done(Option<String>),
    /// This text is typed or pasted where the selection is.
    Typed(String),
    Pasted(String),
}

/// Apply an editing key to a one-line field. What goes into the field is
/// handed back, since each has its own idea of what it takes.
pub fn edit_field(field: &mut Document, key: &KeyEvent, clipboard: &mut Clipboard) -> Field {
    let control = key.modifiers.contains(KeyModifiers::CONTROL);
    let shift = key.modifiers.contains(KeyModifiers::SHIFT);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    if commanded(key) {
        return Field::Other;
    }
    if let Some(right) = word(key) {
        if right {
            field.move_word_right(shift);
        } else {
            field.move_word_left(shift);
        }
        return Field::Done(None);
    }
    match key.code {
        KeyCode::Char('c' | 'x') if control && !alt => {
            if field.selection().is_empty() {
                return Field::Done(None);
            }
            let copied = clipboard.copy(field.selected_text());
            if key.code == KeyCode::Char('c') {
                return Field::Done(Some(copied.notice("Copied")));
            }
            field.insert("");
            return Field::Done(Some(copied.notice("Cut")));
        }
        KeyCode::Char('v') if control && !alt => {
            return match clipboard.paste() {
                Ok(text) => Field::Pasted(text),
                Err(notice) => Field::Done(Some(notice.into())),
            };
        }
        KeyCode::Char('a') if control && !alt => field.select_all(),
        KeyCode::Char('u') if control && !alt => {
            field.select_all();
            field.insert("");
        }
        KeyCode::Char('z' | 'Z') if control && !alt && shift => {
            field.redo();
        }
        KeyCode::Char('z') if control && !alt => {
            field.undo();
        }
        KeyCode::Char('y') if control && !alt => {
            field.redo();
        }
        KeyCode::Left => field.move_left(shift),
        KeyCode::Right => field.move_right(shift),
        KeyCode::Home | KeyCode::End => {
            let head = if key.code == KeyCode::Home {
                0
            } else {
                field.text().len()
            };
            let anchor = if shift {
                field.selection().anchor
            } else {
                head
            };
            let _ = field.set_selection(Selection { anchor, head });
        }
        KeyCode::Backspace if control && shift => {
            pica::editing::delete_to_line_start(field);
        }
        KeyCode::Backspace if control || alt => {
            field.delete_word_backward();
        }
        KeyCode::Delete if control || alt => {
            field.delete_word_forward();
        }
        KeyCode::Backspace => {
            field.backspace();
        }
        KeyCode::Delete => {
            field.delete_forward();
        }
        _ => {
            return match typed(key) {
                Some(c) => Field::Typed(c.to_string()),
                None => Field::Other,
            };
        }
    }
    Field::Done(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONE: KeyModifiers = KeyModifiers::NONE;
    const SHIFT: KeyModifiers = KeyModifiers::SHIFT;
    const CONTROL: KeyModifiers = KeyModifiers::CONTROL;
    const ALT: KeyModifiers = KeyModifiers::ALT;
    const SUPER: KeyModifiers = KeyModifiers::SUPER;

    fn press(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
        normalized(KeyEvent::new(code, modifiers))
    }

    #[test]
    fn cmd_does_what_it_does_in_a_mac_app() {
        for c in "acfnopqstvwxz".chars() {
            let key = press(KeyCode::Char(c), SUPER);
            assert_eq!(from_command(&key), Some((KeyCode::Char(c), CONTROL)), "{c}");
        }
        for c in "fpsz".chars() {
            for c in [c, c.to_ascii_uppercase()] {
                let key = press(KeyCode::Char(c), SUPER | SHIFT);
                assert_eq!(
                    from_command(&key),
                    Some((KeyCode::Char(c.to_ascii_lowercase()), CONTROL | SHIFT)),
                    "{c}"
                );
            }
        }
        for (code, expected) in [
            (KeyCode::Left, (KeyCode::Home, NONE)),
            (KeyCode::Right, (KeyCode::End, NONE)),
            (KeyCode::Up, (KeyCode::Home, CONTROL)),
            (KeyCode::Down, (KeyCode::End, CONTROL)),
        ] {
            assert_eq!(from_command(&press(code, SUPER)), Some(expected));
            assert_eq!(
                from_command(&press(code, SUPER | SHIFT)),
                Some((expected.0, expected.1 | SHIFT))
            );
        }
        assert_eq!(
            from_command(&press(KeyCode::Backspace, SUPER)),
            Some((KeyCode::Backspace, CONTROL | SHIFT))
        );
    }

    #[test]
    fn a_letter_held_with_cmd_is_never_text() {
        for c in (' '..='~').chain(['é', '界']) {
            for command in [SUPER, KeyModifiers::HYPER, KeyModifiers::META] {
                for others in [NONE, SHIFT, CONTROL, ALT, CONTROL | ALT] {
                    let key = press(KeyCode::Char(c), command | others);
                    assert_eq!(typed(&key), None, "{key:?}");
                    // What it stands for is no text either.
                    if let Some((code, modifiers)) = from_command(&key) {
                        assert_eq!(typed(&press(code, modifiers)), None, "{key:?}");
                    }
                    let mut field = Document::new("text");
                    field.select_all();
                    let result = edit_field(&mut field, &key, &mut Clipboard::internal());
                    assert!(matches!(result, Field::Other));
                    assert_eq!(field.text(), "text");
                }
            }
        }
        // Cmd with other modifiers stands for nothing at all.
        for others in [CONTROL, ALT] {
            assert_eq!(
                from_command(&press(KeyCode::Char('c'), SUPER | others)),
                None
            );
        }
        assert_eq!(from_command(&press(KeyCode::Char('j'), SUPER)), None);
        assert_eq!(from_command(&press(KeyCode::Enter, SUPER)), None);
        assert_eq!(typed(&press(KeyCode::Char('C'), SHIFT)), Some('C'));
        assert_eq!(typed(&press(KeyCode::Char('c'), NONE)), Some('c'));
    }

    #[test]
    fn a_field_takes_the_keys_a_document_does() {
        let mut clipboard = Clipboard::internal();
        let mut field = Document::new("one two three");
        let _ = field.set_caret(13);
        // Each way a terminal sends Option+Left and Option+Right.
        for (left, right) in [
            ((KeyCode::Left, ALT), (KeyCode::Right, ALT)),
            ((KeyCode::Char('b'), ALT), (KeyCode::Char('f'), ALT)),
            ((KeyCode::Left, CONTROL), (KeyCode::Right, CONTROL)),
        ] {
            edit_field(&mut field, &press(left.0, left.1), &mut clipboard);
            assert_eq!(field.selection(), Selection::caret(8), "{left:?}");
            edit_field(&mut field, &press(right.0, right.1), &mut clipboard);
            assert_eq!(field.selection(), Selection::caret(13), "{right:?}");
        }
        edit_field(
            &mut field,
            &press(KeyCode::Left, ALT | SHIFT),
            &mut clipboard,
        );
        assert_eq!(field.selected_text(), "three");
        let cut = edit_field(
            &mut field,
            &press(KeyCode::Char('x'), CONTROL),
            &mut clipboard,
        );
        assert!(matches!(cut, Field::Done(Some(_))));
        assert_eq!(field.text(), "one two ");
        let pasted = edit_field(
            &mut field,
            &press(KeyCode::Char('v'), CONTROL),
            &mut clipboard,
        );
        assert!(matches!(pasted, Field::Pasted(text) if text == "three"));
        edit_field(
            &mut field,
            &press(KeyCode::Char('z'), CONTROL),
            &mut clipboard,
        );
        assert_eq!(field.text(), "one two three");
        edit_field(
            &mut field,
            &press(KeyCode::Char('z'), CONTROL | SHIFT),
            &mut clipboard,
        );
        assert_eq!(field.text(), "one two ");
        // Cmd+Backspace, and Ctrl+Shift+Backspace, which it stands for.
        let _ = field.set_caret(4);
        edit_field(
            &mut field,
            &press(KeyCode::Backspace, CONTROL | SHIFT),
            &mut clipboard,
        );
        assert_eq!(field.text(), "two ");
        let typed = edit_field(&mut field, &press(KeyCode::Char('é'), NONE), &mut clipboard);
        assert!(matches!(typed, Field::Typed(text) if text == "é"));
        let other = edit_field(&mut field, &press(KeyCode::Char('é'), ALT), &mut clipboard);
        assert!(matches!(other, Field::Other));
        let other = edit_field(&mut field, &press(KeyCode::Enter, NONE), &mut clipboard);
        assert!(matches!(other, Field::Other));
    }
}
