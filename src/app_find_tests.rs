//! Find and Replace: undo from inside, and where the caret is left.
use super::*;

const NONE: KeyModifiers = KeyModifiers::NONE;
const CTRL: KeyModifiers = KeyModifiers::CONTROL;

fn key(app: &mut App, code: KeyCode, modifiers: KeyModifiers) {
    app.handle_event(Event::Key(KeyEvent::new(code, modifiers)));
}

fn typed(app: &mut App, text: &str) {
    for c in text.chars() {
        key(app, KeyCode::Char(c), NONE);
    }
}

/// Find open over `source`, with both fields filled in and With in front.
fn replacing(source: &str, query: &str, with: &str) -> App {
    let mut app = App::new(source.into(), None, false);
    key(&mut app, KeyCode::Char('f'), CTRL);
    key(&mut app, KeyCode::Char('r'), CTRL);
    typed(&mut app, query);
    key(&mut app, KeyCode::Tab, NONE);
    typed(&mut app, with);
    app
}

#[test]
fn undo_in_find_takes_back_the_replacements_before_the_typing() {
    let mut app = replacing("cat cat cat", "cat", "dog");
    key(&mut app, KeyCode::Char('a'), KeyModifiers::ALT);
    assert_eq!(app.document.text(), "dog dog dog");
    key(&mut app, KeyCode::Char('z'), CTRL);
    assert_eq!(app.document.text(), "cat cat cat");
    assert_eq!(app.search.replacement.text(), "dog");
    assert_eq!(app.search.matches.len(), 3);
    key(&mut app, KeyCode::Char('y'), CTRL);
    assert_eq!(app.document.text(), "dog dog dog");
    key(&mut app, KeyCode::Char('z'), CTRL);

    // One at a time, each comes back by itself, with its match selected.
    key(&mut app, KeyCode::Enter, NONE);
    key(&mut app, KeyCode::Enter, NONE);
    assert_eq!(app.document.text(), "dog dog cat");
    key(&mut app, KeyCode::Char('z'), CTRL);
    assert_eq!(app.document.text(), "dog cat cat");
    assert_eq!(app.document.selection().range(), 4..7);
    key(&mut app, KeyCode::Char('z'), CTRL);
    assert_eq!(app.document.text(), "cat cat cat");
    key(&mut app, KeyCode::Char('Z'), CTRL | KeyModifiers::SHIFT);
    key(&mut app, KeyCode::Char('Z'), CTRL | KeyModifiers::SHIFT);
    assert_eq!(app.document.text(), "dog dog cat");
    key(&mut app, KeyCode::Char('z'), CTRL);
    key(&mut app, KeyCode::Char('z'), CTRL);
    // Nothing left to take back, so the typing is next.
    key(&mut app, KeyCode::Char('z'), CTRL);
    assert_eq!(app.document.text(), "cat cat cat");
    assert_eq!(app.search.replacement.text(), "");
}

#[test]
fn undo_in_find_belongs_to_the_field_once_it_changed_and_never_to_older_edits() {
    let mut app = App::new("cat cat".into(), None, false);
    typed(&mut app, "x ");
    key(&mut app, KeyCode::Char('f'), CTRL);
    key(&mut app, KeyCode::Char('r'), CTRL);
    typed(&mut app, "cat");
    key(&mut app, KeyCode::Tab, NONE);
    typed(&mut app, "dog");
    // What was typed in the text before Find opened stays.
    key(&mut app, KeyCode::Char('z'), CTRL);
    assert_eq!(app.document.text(), "x cat cat");
    assert_eq!(app.search.replacement.text(), "");
    typed(&mut app, "cat");
    // Replacing a match with itself is nothing to take back.
    key(&mut app, KeyCode::Enter, NONE);
    key(&mut app, KeyCode::Char('a'), KeyModifiers::ALT);
    key(&mut app, KeyCode::Char('z'), CTRL);
    assert_eq!(app.document.text(), "x cat cat");
    assert_eq!(app.search.replacement.text(), "");
    typed(&mut app, "dog");
    key(&mut app, KeyCode::Enter, NONE);
    typed(&mut app, "s");
    key(&mut app, KeyCode::Char('z'), CTRL);
    assert_eq!(app.document.text(), "x cat dog");
    key(&mut app, KeyCode::Esc, NONE);
    key(&mut app, KeyCode::Char('z'), CTRL);
    assert_eq!(app.document.text(), "x cat cat");
}

#[test]
fn a_query_that_finds_nothing_leaves_nothing_selected() {
    let mut app = App::new("one two\ncat cat catalog".into(), None, false);
    app.document.set_caret(4).unwrap();
    key(&mut app, KeyCode::Char('f'), CTRL);
    typed(&mut app, "cat");
    assert_eq!(app.document.selection().range(), 8..11);
    typed(&mut app, "x");
    assert_eq!(app.document.selection(), Selection::caret(4));
    key(&mut app, KeyCode::Backspace, NONE);
    assert_eq!(app.document.selection().range(), 8..11);
    // After stepping on, a longer query looks from there.
    key(&mut app, KeyCode::Enter, NONE);
    assert_eq!(app.document.selection().range(), 12..15);
    typed(&mut app, "q");
    assert_eq!(app.document.selection(), Selection::caret(12));
    key(&mut app, KeyCode::Char('u'), CTRL);
    assert_eq!(app.document.selection(), Selection::caret(12));
    // Typing goes in there, and replaces nothing.
    key(&mut app, KeyCode::Esc, NONE);
    typed(&mut app, "!");
    assert_eq!(app.document.text(), "one two\ncat !cat catalog");
}
