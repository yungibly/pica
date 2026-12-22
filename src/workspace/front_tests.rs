//! Opening one thing over another, and getting back out of it again.
use super::*;
use crossterm::event::{Event, MouseButton, MouseEvent, MouseEventKind};
use ratatui::{Terminal, backend::TestBackend};

const NONE: KeyModifiers = KeyModifiers::NONE;
const CONTROL: KeyModifiers = KeyModifiers::CONTROL;

fn key(app: &mut Workspace, code: KeyCode, modifiers: KeyModifiers) {
    app.handle_event(Event::Key(KeyEvent::new(code, modifiers)));
    draw(app);
}
fn ctrl(app: &mut Workspace, c: char) {
    key(app, KeyCode::Char(c), CONTROL);
}
fn typed(app: &mut Workspace, text: &str) {
    for c in text.chars() {
        key(app, KeyCode::Char(c), NONE);
    }
}
fn draw(app: &mut Workspace) -> String {
    let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
    terminal.draw(|frame| app.draw(frame)).unwrap();
    let buffer = terminal.backend().buffer();
    (0..24)
        .map(|y| (0..80).map(|x| buffer[(x, y)].symbol()).collect::<String>() + "\n")
        .collect()
}
fn cursor(app: &mut Workspace) -> Option<(u16, u16)> {
    let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
    terminal
        .draw(|frame| {
            app.draw(frame);
        })
        .unwrap();
    // Left at the corner, it was not shown.
    let at = terminal.get_cursor_position().unwrap();
    (at != (0, 0).into()).then_some((at.x, at.y))
}
/// pica as it starts by itself: a new page with the picker over it.
fn started() -> (tempfile::TempDir, Workspace) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.md"), "alpha\n").unwrap();
    std::fs::write(dir.path().join("b.md"), "beta\n").unwrap();
    let mut app = Workspace::open(None).unwrap();
    app.show_picker(Mode::Files, dir.path().to_owned(), dir.path().to_owned());
    draw(&mut app);
    (dir, app)
}
fn with_text(text: &str) -> Workspace {
    let mut app = Workspace::open(None).unwrap();
    app.handle_event(Event::Paste(text.into()));
    draw(&mut app);
    app
}

#[test]
fn the_command_list_and_help_open_over_the_picker_and_give_it_back() {
    for (code, modifiers) in [
        (KeyCode::Char('e'), CONTROL),
        (KeyCode::Char('p'), CONTROL | KeyModifiers::SHIFT),
        (KeyCode::F(2), NONE),
    ] {
        let (_dir, mut app) = started();
        key(&mut app, code, modifiers);
        assert!(app.palette.is_some(), "{code}");
        assert!(draw(&mut app).contains("Commands"), "{code}");
        // Again, and what follows is still for the list.
        key(&mut app, code, modifiers);
        typed(&mut app, "zzz");
        assert_eq!(app.palette.as_ref().unwrap().query.text(), "zzz");
        key(&mut app, KeyCode::Esc, NONE);
        assert!(app.palette.is_none() && app.files.picker.is_some());
        typed(&mut app, "b");
        key(&mut app, KeyCode::Enter, NONE);
        assert_eq!(app.editor().document.text(), "beta\n");
    }
    let (_dir, mut app) = started();
    key(&mut app, KeyCode::F(1), NONE);
    assert!(app.editor().helping());
    assert!(draw(&mut app).contains("Ctrl+E"));
    // The sheet takes no text, and hides the caret of the field behind it.
    typed(&mut app, "zzz");
    app.handle_event(Event::Paste("zzz".into()));
    assert_eq!(cursor(&mut app), None);
    key(&mut app, KeyCode::Esc, NONE);
    assert!(!app.editor().helping() && app.files.picker.is_some());
    assert!(cursor(&mut app).is_some());
    assert_eq!(app.editor().document.text(), "");
    typed(&mut app, "a");
    key(&mut app, KeyCode::Enter, NONE);
    assert_eq!(app.editor().document.text(), "alpha\n");
}

#[test]
fn help_opens_over_every_list_and_field_and_leaves_it_as_it_was() {
    type Open = fn(&mut Workspace);
    let fronts: [Open; 6] = [
        |app| ctrl(app, 'e'),
        |app| ctrl(app, 'g'),
        |app| app.open_themes(),
        |app| app.open_headings(),
        |app| ctrl(app, 'f'),
        |app| key(app, KeyCode::F(4), NONE),
    ];
    for (index, open) in fronts.into_iter().enumerate() {
        for close in [
            (KeyCode::Esc, NONE),
            (KeyCode::F(1), NONE),
            (KeyCode::Enter, NONE),
            (KeyCode::Char('w'), CONTROL),
        ] {
            let mut app = with_text("# one");
            open(&mut app);
            typed(&mut app, "1");
            let before = draw(&mut app);
            key(&mut app, KeyCode::F(1), NONE);
            assert!(app.editor().helping(), "{index}");
            typed(&mut app, "zz");
            assert_ne!(draw(&mut app), before, "{index}");
            key(&mut app, close.0, close.1);
            assert!(!app.editor().helping(), "{index} {close:?}");
            assert_eq!(draw(&mut app), before, "{index} {close:?}");
            assert_eq!(app.editor().document.text(), "# one", "{index}");
        }
    }
}

#[test]
fn a_list_opened_over_find_goes_back_to_it() {
    for open in ['e', 'g', 'p'] {
        let mut app = with_text("one two one");
        ctrl(&mut app, 'f');
        typed(&mut app, "two");
        ctrl(&mut app, open);
        key(&mut app, KeyCode::Esc, NONE);
        // Find still has the keys; before, "x" replaced the match it left.
        typed(&mut app, "x");
        assert_eq!(app.editor().document.text(), "one two one", "{open}");
        assert!(draw(&mut app).contains("twox"), "{open}");
    }
    // Saving leaves Find open as well.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.txt");
    std::fs::write(&path, "one two one").unwrap();
    let mut app = Workspace::open(Some(path.clone())).unwrap();
    typed(&mut app, "0 ");
    ctrl(&mut app, 'f');
    typed(&mut app, "two");
    ctrl(&mut app, 's');
    typed(&mut app, "x");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "0 one two one");
    assert_eq!(app.editor().document.text(), "0 one two one");
    assert!(draw(&mut app).contains("twox"));
}

#[test]
fn a_command_that_leaves_find_or_save_as_closes_it() {
    // Going somewhere is done with Find.
    let mut app = with_text("one\ntwo\none");
    ctrl(&mut app, 'f');
    typed(&mut app, "two");
    ctrl(&mut app, 'g');
    typed(&mut app, "3");
    key(&mut app, KeyCode::Enter, NONE);
    typed(&mut app, "x");
    assert_eq!(app.editor().document.text(), "one\ntwo\nxone");
    // Save As waits under the list, and an edit chosen there closes it.
    key(&mut app, KeyCode::F(4), NONE);
    assert!(app.editor().saving_as());
    ctrl(&mut app, 'e');
    key(&mut app, KeyCode::Esc, NONE);
    assert!(app.editor().saving_as());
    ctrl(&mut app, 'e');
    typed(&mut app, "undo");
    key(&mut app, KeyCode::Enter, NONE);
    assert!(!app.editor().saving_as() && app.palette.is_none());
    assert_eq!(app.editor().document.text(), "one\ntwo\none");
    // A setting touches neither.
    key(&mut app, KeyCode::F(4), NONE);
    ctrl(&mut app, 'e');
    typed(&mut app, "theme");
    key(&mut app, KeyCode::Enter, NONE);
    assert!(app.choice.is_some());
    key(&mut app, KeyCode::Esc, NONE);
    assert!(app.choice.is_none() && app.editor().saving_as());
}

#[test]
fn a_command_from_the_picker_runs_on_the_page_behind_it() {
    let (_dir, mut app) = started();
    ctrl(&mut app, 'n');
    // The page pica started with is the new one.
    assert_eq!(app.tabs.len(), 1);
    assert!(app.files.picker.is_none());
    typed(&mut app, "x");
    assert_eq!(app.editor().document.text(), "x");
    ctrl(&mut app, 'p');
    ctrl(&mut app, 'n');
    assert_eq!(app.tabs.len(), 2);
    assert!(app.files.picker.is_none());
    // Go to line asks over the picker and leaves it once it has a line.
    ctrl(&mut app, 'p');
    ctrl(&mut app, 'g');
    assert!(app.palette.as_ref().unwrap().line_mode);
    typed(&mut app, "1");
    key(&mut app, KeyCode::Enter, NONE);
    assert!(app.files.picker.is_none() && app.palette.is_none());
    // Files and text, asked for from the list, are the picker's own.
    ctrl(&mut app, 'p');
    ctrl(&mut app, 'e');
    typed(&mut app, "find in files");
    key(&mut app, KeyCode::Enter, NONE);
    assert!(app.palette.is_none());
    assert!(draw(&mut app).contains("Find text"));
    // And quitting from the list over it quits.
    ctrl(&mut app, 'e');
    ctrl(&mut app, 'q');
    assert!(app.files.picker.is_none() && app.palette.is_none());
    assert!(app.pending.is_some());
}

#[test]
fn the_lists_of_tabs_and_headings_go_back_unless_something_is_chosen() {
    let text = "# one\n\ntext\n\n## two\n";
    let mut app = with_text(text);
    let finding = |app: &mut Workspace| draw(app).contains("Find   ");
    for list in ["go to heading", "switch document"] {
        ctrl(&mut app, 'f');
        typed(&mut app, "one");
        for accept in [false, true] {
            ctrl(&mut app, 'e');
            typed(&mut app, list);
            key(&mut app, KeyCode::Enter, NONE);
            assert!(app.choice.is_some(), "{list}");
            if accept {
                key(&mut app, KeyCode::Down, NONE);
                key(&mut app, KeyCode::Enter, NONE);
            } else {
                key(&mut app, KeyCode::Esc, NONE);
            }
            assert!(app.choice.is_none(), "{list}");
            assert_eq!(finding(&mut app), !accept, "{list}");
        }
        if list == "go to heading" {
            assert_eq!(app.editor().document.selection().head, 13);
        }
    }
    assert_eq!(app.editor().document.text(), text);
}

#[test]
fn a_question_gives_way_to_no_key() {
    let mut app = with_text("draft");
    ctrl(&mut app, 'q');
    assert!(app.pending.is_some());
    for (code, modifiers) in [
        (KeyCode::F(1), NONE),
        (KeyCode::F(2), NONE),
        (KeyCode::Char('e'), CONTROL),
        (KeyCode::Char('p'), CONTROL),
        (KeyCode::Char('n'), CONTROL),
        (KeyCode::Char('w'), CONTROL),
        (KeyCode::Char('q'), CONTROL),
    ] {
        key(&mut app, code, modifiers);
        assert!(app.pending.is_some(), "{code}");
        assert!(!app.in_front() && !app.should_exit, "{code}");
        assert_eq!(app.tabs.len(), 1);
    }
    key(&mut app, KeyCode::Esc, NONE);
    assert!(app.pending.is_none());
    assert_eq!(app.editor().document.text(), "draft");
}

#[test]
fn quitting_from_find_and_changing_your_mind_goes_back_to_find() {
    let mut app = with_text("one two");
    ctrl(&mut app, 'f');
    typed(&mut app, "two");
    ctrl(&mut app, 'q');
    assert!(app.pending.is_some());
    key(&mut app, KeyCode::Esc, NONE);
    typed(&mut app, "x");
    assert_eq!(app.editor().document.text(), "one two");
    assert!(draw(&mut app).contains("twox"));
}

#[test]
fn the_wheel_moves_through_the_command_list_and_a_click_beside_it_closes_it() {
    let mouse = |app: &mut Workspace, kind, column, row| {
        app.handle_event(Event::Mouse(MouseEvent {
            kind,
            column,
            row,
            modifiers: NONE,
        }));
        draw(app);
    };
    let left = MouseEventKind::Down(MouseButton::Left);
    let mut app = with_text("text");
    let caret = app.editor().document.selection();
    ctrl(&mut app, 'e');
    mouse(&mut app, MouseEventKind::ScrollDown, 40, 10);
    assert_eq!(app.palette.as_ref().unwrap().selected, 3);
    key(&mut app, KeyCode::PageDown, NONE);
    assert_eq!(app.palette.as_ref().unwrap().selected, 13);
    key(&mut app, KeyCode::PageUp, NONE);
    mouse(&mut app, MouseEventKind::ScrollUp, 40, 10);
    assert_eq!(app.palette.as_ref().unwrap().selected, 0);
    mouse(&mut app, left, 0, 23);
    assert!(app.palette.is_none());
    key(&mut app, KeyCode::F(1), NONE);
    mouse(&mut app, left, 40, 12);
    assert!(app.editor().helping());
    mouse(&mut app, left, 0, 12);
    assert!(!app.editor().helping());
    app.open_themes();
    draw(&mut app);
    mouse(&mut app, left, 0, 23);
    assert!(app.choice.is_none());
    assert_eq!(app.editor().document.selection(), caret);
}

#[test]
fn the_last_search_goes_along_to_every_other_tab() {
    let selected = |app: &Workspace| app.editor().document.selection().range();
    let mut app = with_text("one cat");
    ctrl(&mut app, 't');
    app.handle_event(Event::Paste("a cat or two cats".into()));
    key(&mut app, KeyCode::Home, NONE);
    ctrl(&mut app, 'f');
    typed(&mut app, "cat");
    key(&mut app, KeyCode::Esc, NONE);
    key(&mut app, KeyCode::F(8), NONE);
    assert_eq!(app.active, 0);
    key(&mut app, KeyCode::Home, NONE);
    key(&mut app, KeyCode::F(3), NONE);
    assert_eq!(selected(&app), 4..7);
    // Find offers it too, and it is replaced by the first letter typed.
    key(&mut app, KeyCode::End, NONE);
    ctrl(&mut app, 't');
    app.handle_event(Event::Paste("dog cat".into()));
    ctrl(&mut app, 'f');
    assert_eq!(app.editor().document.selected_text(), "cat");
    typed(&mut app, "dog");
    assert_eq!(app.editor().document.selected_text(), "dog");
    // Closing the tab hands it back as well.
    key(&mut app, KeyCode::Esc, NONE);
    app.close_active();
    assert_eq!(app.tabs.len(), 2);
    assert_eq!(app.editor().last_query(), "dog");
}

#[test]
fn a_line_that_is_no_number_is_said_plainly_and_not_in_red() {
    let mut app = with_text("one\ntwo\n");
    ctrl(&mut app, 'g');
    typed(&mut app, "x");
    key(&mut app, KeyCode::Enter, NONE);
    assert!(draw(&mut app).contains("Enter a line, or line:column"));
    let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
    terminal.draw(|frame| app.draw(frame)).unwrap();
    let red = crate::theme::palette().warning;
    let buffer = terminal.backend().buffer();
    assert!(buffer.content().iter().all(|cell| cell.fg != red));
    // Correcting it takes the remark away.
    key(&mut app, KeyCode::Backspace, NONE);
    typed(&mut app, "2");
    assert!(!draw(&mut app).contains("Enter a line"));
    key(&mut app, KeyCode::Enter, NONE);
    assert_eq!(app.editor().document.selection().range(), 4..4);
}
