//! Presses and drags beside the text: on the line numbers, past the edges,
//! and with Find open.
use super::*;
use ratatui::{Terminal, backend::TestBackend};
use std::time::Instant;

const LEFT: MouseButton = MouseButton::Left;

fn draw(app: &mut App) {
    Terminal::new(TestBackend::new(40, 12))
        .unwrap()
        .draw(|frame| app.draw(frame))
        .unwrap();
}

fn pointer(app: &mut App, kind: MouseEventKind, column: u16, row: u16) {
    app.handle_event(Event::Mouse(MouseEvent {
        kind,
        column,
        row,
        modifiers: KeyModifiers::NONE,
    }));
    draw(app);
}

fn key(app: &mut App, code: KeyCode, modifiers: KeyModifiers) {
    app.handle_event(Event::Key(KeyEvent::new(code, modifiers)));
    draw(app);
}

/// Let `steps` steps of time pass with the button held still. Returns whether
/// the last one still moved anything.
fn wait(app: &mut App, steps: u32) -> bool {
    let mut moved = false;
    for _ in 0..steps {
        let last = app.pull.as_ref().map_or_else(Instant::now, |pull| pull.at);
        moved = app.pull_on(last + PULL_STEP);
        draw(app);
    }
    moved
}

fn numbered(lines: usize) -> String {
    (0..lines).map(|n| format!("line {n}\n")).collect()
}

fn code(source: &str) -> App {
    let mut app = App::new(source.into(), None, false);
    app.header = false;
    draw(&mut app);
    app
}

#[test]
fn a_press_on_a_line_number_is_one_at_the_start_of_its_line() {
    let mut app = code("one\ntwo\nthree\nfour\n");
    assert!(app.viewport.x > 2);
    pointer(&mut app, MouseEventKind::Down(LEFT), 1, 1);
    pointer(&mut app, MouseEventKind::Up(LEFT), 1, 1);
    assert_eq!(app.document.selection(), Selection::caret(4));
    // Dragged down the numbers, whole lines.
    pointer(&mut app, MouseEventKind::Down(LEFT), 0, 1);
    pointer(&mut app, MouseEventKind::Drag(LEFT), 0, 3);
    pointer(&mut app, MouseEventKind::Up(LEFT), 0, 3);
    assert_eq!(app.document.selected_text(), "two\nthree\n");
    // A drag from the text onto them takes in the line's first letter.
    let x = app.viewport.x;
    pointer(&mut app, MouseEventKind::Down(LEFT), x + 3, 2);
    pointer(&mut app, MouseEventKind::Drag(LEFT), x - 2, 2);
    pointer(&mut app, MouseEventKind::Up(LEFT), x - 2, 2);
    assert_eq!(app.document.selected_text(), "thr");
}

#[test]
fn a_drag_past_the_bottom_or_the_right_reaches_the_text_there() {
    let mut app = code("one\ntwo\nthree\n");
    let x = app.viewport.x;
    pointer(&mut app, MouseEventKind::Down(LEFT), x + 1, 0);
    // Onto the status line, and off to the right of the text.
    pointer(&mut app, MouseEventKind::Drag(LEFT), x + 2, 11);
    assert_eq!(app.document.selected_text(), "ne\ntwo\nthree\n");
    pointer(&mut app, MouseEventKind::Drag(LEFT), 39, 1);
    assert_eq!(app.document.selected_text(), "ne\ntwo");
    pointer(&mut app, MouseEventKind::Up(LEFT), 39, 2);
    assert_eq!(app.document.selected_text(), "ne\ntwo\nthree");
    assert!(!app.dragging);
    // A press there places no caret, and starts no drag.
    pointer(&mut app, MouseEventKind::Down(LEFT), x, 11);
    pointer(&mut app, MouseEventKind::Drag(LEFT), x, 0);
    assert_eq!(app.document.selected_text(), "ne\ntwo\nthree");
}

#[test]
fn a_drag_held_past_an_edge_goes_on_through_the_text() {
    for live in [false, true] {
        let text = numbered(600).replace('\n', if live { "\n\n" } else { "\n" });
        let mut app = App::new(text.clone(), None, live);
        app.header = false;
        draw(&mut app);
        let x = app.viewport.x;
        pointer(&mut app, MouseEventKind::Down(LEFT), x, 3);
        let anchor = app.document.selection().anchor;
        pointer(&mut app, MouseEventKind::Drag(LEFT), x, 11);
        let near = app.document.selection().head;
        // Nothing before its time.
        assert!(!app.pull_on(Instant::now()));
        assert!(app.pulling());
        assert!(wait(&mut app, 5));
        let further = app.document.selection().head;
        assert!(further > near, "{live}: {near} to {further}");
        // It speeds up, and it stops at the end of the text.
        assert!(!wait(&mut app, 400), "{live}");
        assert_eq!(app.document.selection().anchor, anchor);
        assert_eq!(app.document.selection().head, text.len(), "{live}");
        // Up again, past the first row of the window, to the start.
        pointer(&mut app, MouseEventKind::Drag(LEFT), x, 0);
        assert!(!wait(&mut app, 400), "{live}");
        assert_eq!(app.document.selection().head, 0, "{live}");
        assert_eq!(app.document.selection().anchor, anchor);
        // Back over the text it rests, and letting go ends it.
        pointer(&mut app, MouseEventKind::Drag(LEFT), x, 5);
        assert!(!wait(&mut app, 3));
        assert!(!app.pulling());
        pointer(&mut app, MouseEventKind::Drag(LEFT), x, 11);
        assert!(app.pulling());
        pointer(&mut app, MouseEventKind::Up(LEFT), x, 11);
        assert!(!app.pulling() && !app.dragging);
        let selection = app.document.selection();
        assert!(!wait(&mut app, 3));
        assert_eq!(app.document.selection(), selection);
        assert_eq!(app.document.text(), text);
    }
}

#[test]
fn a_drag_along_the_first_row_of_the_window_stays_there() {
    let mut app = code(&numbered(100));
    pointer(&mut app, MouseEventKind::ScrollDown, 10, 5);
    let (x, scroll) = (app.viewport.x, app.scroll);
    assert!(scroll > 0);
    pointer(&mut app, MouseEventKind::Down(LEFT), x, 0);
    pointer(&mut app, MouseEventKind::Drag(LEFT), x + 4, 0);
    assert!(!app.pulling());
    assert_eq!(app.document.selected_text(), "line");
    // A double click goes on by words, past the edge as well.
    pointer(&mut app, MouseEventKind::Up(LEFT), x + 4, 0);
    let press = |app: &mut App| {
        pointer(app, MouseEventKind::Down(LEFT), x + 1, 4);
        pointer(app, MouseEventKind::Up(LEFT), x + 1, 4);
    };
    press(&mut app);
    pointer(&mut app, MouseEventKind::Down(LEFT), x + 1, 4);
    pointer(&mut app, MouseEventKind::Drag(LEFT), x + 1, 0);
    assert!(wait(&mut app, 2));
    pointer(&mut app, MouseEventKind::Up(LEFT), x + 1, 0);
    let selected = app.document.selected_text();
    assert!(selected.starts_with("line ") && selected.ends_with("\nline"));
    assert_eq!(app.document.selection().head % 7, 0);
}

#[test]
fn a_drag_past_the_side_of_an_unwrapped_view_scrolls_along_the_line() {
    let line = "0123456789".repeat(20);
    let mut app = App::new(line.clone(), None, false);
    app.header = false;
    app.wrap = false;
    draw(&mut app);
    let x = app.viewport.x;
    pointer(&mut app, MouseEventKind::Down(LEFT), x + 5, 0);
    pointer(&mut app, MouseEventKind::Drag(LEFT), 39, 0);
    wait(&mut app, 60);
    assert_eq!(app.document.selection().range(), 5..line.len());
    pointer(&mut app, MouseEventKind::Drag(LEFT), 0, 0);
    wait(&mut app, 60);
    assert_eq!(app.document.selection().range(), 0..5);
    assert_eq!(app.side, 0);
}

#[test]
fn a_click_in_the_text_closes_find_and_places_the_caret() {
    let mut app = code("one two\nthree two\n");
    key(&mut app, KeyCode::Char('f'), KeyModifiers::CONTROL);
    app.handle_event(Event::Paste("two".into()));
    draw(&mut app);
    assert_eq!(app.document.selected_text(), "two");
    let x = app.viewport.x;
    // On the panel's own row, beside its fields and buttons, nothing.
    let row = app.search_geometry.panel.y;
    pointer(&mut app, MouseEventKind::Down(LEFT), 0, row);
    assert!(matches!(app.overlay, Overlay::Search { .. }));
    pointer(&mut app, MouseEventKind::Down(LEFT), x + 2, 1);
    assert_eq!(app.overlay, Overlay::None);
    assert_eq!(app.document.selection(), Selection::caret(10));
    pointer(&mut app, MouseEventKind::Drag(LEFT), x + 5, 1);
    pointer(&mut app, MouseEventKind::Up(LEFT), x + 5, 1);
    assert_eq!(app.document.selected_text(), "ree");
    // What is typed next replaces what was dragged over, not the match.
    key(&mut app, KeyCode::Char('x'), KeyModifiers::NONE);
    assert_eq!(app.document.text(), "one two\nthx two\n");
    key(&mut app, KeyCode::F(3), KeyModifiers::NONE);
    assert_eq!(app.document.selection().range(), 12..15);
}

#[test]
fn a_press_anywhere_below_the_text_goes_to_its_last_line() {
    let mut app = App::new("one\ntwo\nthree".into(), None, true);
    app.header = false;
    let draw = |app: &mut App| {
        Terminal::new(TestBackend::new(40, 24))
            .unwrap()
            .draw(|frame| app.draw(frame))
            .unwrap();
    };
    draw(&mut app);
    // All rows but the bottom line's, the blank one above it included.
    assert_eq!(app.viewport.bottom(), 22);
    for row in 3..24 {
        app.document.set_caret(0).unwrap();
        pointer(&mut app, MouseEventKind::Down(LEFT), 30, row);
        pointer(&mut app, MouseEventKind::Up(LEFT), 30, row);
        draw(&mut app);
        let expected = if row < 23 { 13 } else { 0 };
        assert_eq!(
            app.document.selection(),
            Selection::caret(expected),
            "{row}"
        );
    }
}
