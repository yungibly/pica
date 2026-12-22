//! Workspace keys: closing and quitting, the palette and tab switching.
use super::*;
use crossterm::event::KeyEvent;
use palette::Entry;
use ratatui::{Terminal, backend::TestBackend};

fn key(app: &mut Workspace, code: KeyCode, modifiers: KeyModifiers) {
    app.handle_event(Event::Key(KeyEvent::new(code, modifiers)));
}
fn ctrl(app: &mut Workspace, c: char) {
    key(app, KeyCode::Char(c), KeyModifiers::CONTROL);
}
fn plain(app: &mut Workspace, c: char) {
    key(app, KeyCode::Char(c), KeyModifiers::NONE);
}
fn draw(app: &mut Workspace) {
    let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
    terminal.draw(|frame| app.draw(frame)).unwrap();
}

#[test]
fn ctrl_w_closes_the_current_tab_and_quits_after_the_last() {
    let mut app = Workspace::open(None).unwrap();
    ctrl(&mut app, 't');
    app.handle_event(Event::Paste("draft".into()));
    // A dirty tab asks first; discarding closes only that tab.
    ctrl(&mut app, 'w');
    assert!(app.pending.is_some());
    draw(&mut app);
    plain(&mut app, 'n');
    assert_eq!(app.tabs.len(), 1);
    assert!(!app.should_exit);
    // The last tab, when clean, closes at once and quits.
    ctrl(&mut app, 'w');
    assert!(app.should_exit);
}

#[test]
fn ctrl_w_on_a_dirty_last_tab_can_cancel_discard_or_save() {
    let mut app = Workspace::open(None).unwrap();
    app.handle_event(Event::Paste("keep".into()));
    ctrl(&mut app, 'w');
    draw(&mut app);
    key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
    assert!(!app.should_exit);
    assert_eq!(app.editor().document.text(), "keep");
    ctrl(&mut app, 'w');
    draw(&mut app);
    plain(&mut app, 'n');
    assert!(app.should_exit);

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("note.txt");
    std::fs::write(&path, "old").unwrap();
    let mut app = Workspace::open(Some(path.clone())).unwrap();
    ctrl(&mut app, 't');
    // Saving then closing the file's tab leaves the untitled tab open.
    key(&mut app, KeyCode::Char(','), KeyModifiers::ALT);
    app.handle_event(Event::Paste("new ".into()));
    ctrl(&mut app, 'w');
    draw(&mut app);
    plain(&mut app, 'y');
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "new old");
    assert_eq!(app.tabs.len(), 1);
    assert!(!app.should_exit);
    assert!(app.editor().path().is_none());
    ctrl(&mut app, 'w');
    assert!(app.should_exit);
}

#[test]
fn ctrl_q_quits_after_asking_about_every_dirty_tab() {
    let from_the_list = |app: &mut Workspace| {
        ctrl(app, 'e');
        app.handle_event(Event::Paste("quit".into()));
        draw(app);
        key(app, KeyCode::Enter, KeyModifiers::NONE);
    };
    let the_key = |app: &mut Workspace| ctrl(app, 'q');
    for quit in [&from_the_list as &dyn Fn(&mut Workspace), &the_key] {
        let mut app = Workspace::open(None).unwrap();
        app.handle_event(Event::Paste("first".into()));
        ctrl(&mut app, 'n');
        app.handle_event(Event::Paste("second".into()));
        quit(&mut app);
        assert_eq!(app.pending.as_ref().unwrap().intent, Intent::Quit);
        assert_eq!(app.active, 0);
        // Esc keeps every tab, also the one already let go.
        draw(&mut app);
        key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
        assert_eq!(app.tabs.len(), 2);
        app.beat();
        quit(&mut app);
        draw(&mut app);
        plain(&mut app, 'n');
        draw(&mut app);
        // Each tab is answered with a press of its own, a beat apart.
        app.beat();
        plain(&mut app, 'n');
        assert!(app.should_exit);
    }
    // With nothing unsaved it quits at once, whatever is open.
    let mut app = Workspace::open(None).unwrap();
    app.new_tab();
    ctrl(&mut app, 'q');
    assert!(app.should_exit);
}

#[test]
fn lists_and_fields_close_with_esc_or_ctrl_w_and_give_way_to_other_keys() {
    let control = KeyModifiers::CONTROL;
    let shift = control | KeyModifiers::SHIFT;
    type Open = fn(&mut Workspace);
    let lists: [Open; 4] = [
        |app| app.open_palette(false),
        |app| app.open_palette(true),
        |app| app.open_themes(),
        |app| app.open_documents(),
    ];
    for (index, open) in lists.into_iter().enumerate() {
        let start = || {
            let mut app = Workspace::open(None).unwrap();
            app.handle_event(Event::Paste("text".into()));
            open(&mut app);
            draw(&mut app);
            app
        };
        let listed = |app: &Workspace| app.palette.is_some() || app.choice.is_some();
        // Each closes the list, and only that.
        for (code, modifiers) in [
            (KeyCode::Char('w'), control),
            (KeyCode::Esc, KeyModifiers::NONE),
        ] {
            let mut app = start();
            key(&mut app, code, modifiers);
            assert!(!listed(&app), "{index} {code}");
            assert!(app.pending.is_none() && !app.should_exit);
            assert_eq!(app.tabs.len(), 1);
        }
        // The key for the command list never closes one, so nothing typed
        // after it can reach the text.
        for (c, modifiers) in [('e', control), ('P', shift)] {
            let mut app = start();
            for _ in 0..3 {
                key(&mut app, KeyCode::Char(c), modifiers);
                assert!(app.choice.is_none(), "{index} {c}");
                assert!(!app.palette.as_ref().unwrap().line_mode, "{index} {c}");
            }
            plain(&mut app, 'x');
            assert_eq!(app.palette.as_ref().unwrap().query.text(), "x");
            assert_eq!(app.editor().document.text(), "text");
        }
        for (c, modifiers) in [('p', control), ('o', control), ('f', shift)] {
            let mut app = start();
            key(&mut app, KeyCode::Char(c), modifiers);
            assert!(!listed(&app) && app.files.picker.is_some(), "{index} {c}");
        }
        let mut app = start();
        ctrl(&mut app, 'q');
        assert!(!listed(&app));
        assert_eq!(app.pending.as_ref().unwrap().intent, Intent::Quit);
        // Someone whose Ctrl+Q does something else gets nothing from it here,
        // and a key of their own for quitting works from the list as well.
        let mut app = start();
        app.bindings = bindings::Bindings::parse("ctrl+q = close-tab\nf10 = quit\n").0;
        ctrl(&mut app, 'q');
        assert!(listed(&app) && app.pending.is_none());
        assert_eq!(app.editor().document.text(), "text");
        key(&mut app, KeyCode::F(10), KeyModifiers::NONE);
        assert!(!listed(&app));
        assert_eq!(app.pending.as_ref().unwrap().intent, Intent::Quit);
    }
    // From Save as too, and the theme being tried on is put back.
    let mut app = Workspace::open(None).unwrap();
    app.handle_event(Event::Paste("text".into()));
    ctrl(&mut app, 's');
    assert!(app.editor().saving_as());
    ctrl(&mut app, 'q');
    assert!(!app.editor().saving_as());
    assert_eq!(app.pending.as_ref().unwrap().intent, Intent::Quit);
    key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
    let before = current_theme();
    app.open_themes();
    draw(&mut app);
    key(&mut app, KeyCode::Down, KeyModifiers::NONE);
    ctrl(&mut app, 'q');
    assert_eq!(current_theme(), before);
}

#[test]
fn ctrl_e_opens_commands_and_a_bare_number_goes_to_that_line() {
    let mut app = Workspace::open(None).unwrap();
    app.handle_event(Event::Paste("one\ntwo\nthree\n".into()));
    ctrl(&mut app, 'e');
    let palette = app.palette.as_ref().unwrap();
    assert!(!palette.line_mode);
    app.handle_event(Event::Paste("3".into()));
    assert_eq!(
        app.palette.as_ref().unwrap().entries()[0],
        Entry::Line(3, 1)
    );
    draw(&mut app);
    key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
    assert!(app.palette.is_none());
    assert_eq!(app.editor().document.selection().head, 8);
    ctrl(&mut app, 'e');
    app.handle_event(Event::Paste("2:3".into()));
    draw(&mut app);
    key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(app.editor().document.selection().head, 6);
    // Ctrl+G and Ctrl+L ask for a line, and accept a column too.
    for (c, target, head) in [('g', "1:3", 2), ('l', "2", 4)] {
        ctrl(&mut app, c);
        assert!(app.palette.as_ref().unwrap().line_mode);
        app.handle_event(Event::Paste(target.into()));
        draw(&mut app);
        key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        assert_eq!(app.editor().document.selection().head, head);
    }
    ctrl(&mut app, 'e');
    ctrl(&mut app, 'w');
    assert!(app.palette.is_none());
    assert!(app.pending.is_none());
    assert!(!app.should_exit);
    assert_eq!(app.editor().document.text(), "one\ntwo\nthree\n");
}

#[test]
fn line_entries_parse_lines_and_columns_strictly() {
    for (text, expected) in [
        ("7", Some((7, 1))),
        (" 12 ", Some((12, 1))),
        ("3:4", Some((3, 4))),
        ("0", None),
        ("3:0", None),
        ("-1", None),
        ("+3", None),
        ("3:", None),
        ("save", None),
        ("", None),
    ] {
        assert_eq!(palette::parse_line(text), expected, "{text:?}");
    }
}

#[test]
fn f1_is_help_and_ctrl_w_closes_it_before_the_tab() {
    let mut app = Workspace::open(None).unwrap();
    app.handle_event(Event::Paste("text".into()));
    for close in [
        (KeyCode::F(1), KeyModifiers::NONE),
        (KeyCode::Char('w'), KeyModifiers::CONTROL),
        (KeyCode::Esc, KeyModifiers::NONE),
    ] {
        key(&mut app, KeyCode::F(1), KeyModifiers::NONE);
        assert!(app.editor().has_modal());
        key(&mut app, close.0, close.1);
        assert!(!app.editor().has_modal(), "{close:?}");
        assert_eq!(app.tabs.len(), 1);
        assert!(app.pending.is_none() && !app.should_exit);
    }
    // Function keys from earlier versions still work.
    key(&mut app, KeyCode::F(2), KeyModifiers::NONE);
    assert!(app.palette.is_some());
}

#[test]
fn held_backspace_and_typing_over_a_selection_undo_in_one_step() {
    let mut app = Workspace::open(None).unwrap();
    app.handle_event(Event::Paste("one two three".into()));
    for _ in 0..5 {
        key(&mut app, KeyCode::Backspace, KeyModifiers::NONE);
    }
    key(&mut app, KeyCode::Left, KeyModifiers::NONE);
    for _ in 0..3 {
        key(&mut app, KeyCode::Left, KeyModifiers::SHIFT);
    }
    for c in "2 and".chars() {
        plain(&mut app, c);
    }
    assert_eq!(app.editor().document.text(), "one 2 and ");
    for expected in ["one 2 ", "one two ", "one two three", ""] {
        ctrl(&mut app, 'z');
        assert_eq!(app.editor().document.text(), expected);
    }
}

#[test]
fn ctrl_n_and_alt_comma_period_manage_tabs() {
    let mut app = Workspace::open(None).unwrap();
    app.handle_event(Event::Paste("first".into()));
    ctrl(&mut app, 'n');
    assert_eq!(app.tabs.len(), 2);
    assert_eq!(app.active, 1);
    assert!(app.editor().is_markdown());
    assert!(app.editor().document.text().is_empty());
    key(&mut app, KeyCode::Char(','), KeyModifiers::ALT);
    assert_eq!(app.active, 0);
    key(&mut app, KeyCode::Char(','), KeyModifiers::ALT);
    assert_eq!(app.active, 1);
    key(&mut app, KeyCode::Char('.'), KeyModifiers::ALT);
    assert_eq!(app.active, 0);
    assert_eq!(app.editor().document.text(), "first");
}

#[test]
fn the_picker_keys_and_commands_open_files() {
    let (control, shift) = (KeyModifiers::CONTROL, KeyModifiers::SHIFT);
    for (code, modifiers) in [
        (KeyCode::Char('p'), control),
        (KeyCode::Char('o'), control),
        // Terminals report a shifted letter in either case.
        (KeyCode::Char('f'), control | shift),
        (KeyCode::Char('F'), control | shift),
    ] {
        let mut app = Workspace::open(None).unwrap();
        key(&mut app, code, modifiers);
        assert!(app.files.picker.is_some(), "{code:?} {modifiers:?}");
        assert!(!app.editor().document.is_dirty());
    }
    for command in [Command::Open, Command::FindInFiles] {
        let mut app = Workspace::open(None).unwrap();
        app.run_command(command);
        assert!(app.files.picker.is_some(), "{command:?}");
    }
    // Ctrl+Shift+P lists the commands, as Ctrl+E does.
    for c in ['p', 'P'] {
        let mut app = Workspace::open(None).unwrap();
        key(&mut app, KeyCode::Char(c), control | shift);
        assert!(app.palette.is_some());
        assert!(app.files.picker.is_none());
    }
}

#[test]
fn palette_hints_name_primary_keys() {
    for markdown in [false, true] {
        assert_eq!(Command::View.shortcut(markdown).is_empty(), !markdown);
        assert_eq!(Command::Ruler.shortcut(markdown).is_empty(), markdown);
    }
    for (command, hint) in [
        (Command::New, "Ctrl+N"),
        (Command::SaveAs, "Ctrl+Shift+S"),
        (Command::Close, "Ctrl+W"),
        (Command::GoToLine, "Ctrl+G"),
        (Command::Help, "F1"),
        (Command::Open, "Ctrl+P"),
        (Command::FindInFiles, "Ctrl+Shift+F"),
        (Command::FindNext, "F3"),
        (Command::FindPrevious, "Shift+F3"),
        (Command::CutLine, "Ctrl+K"),
        (Command::Duplicate, "Ctrl+D"),
        (Command::Comment, "Ctrl+/"),
        (Command::Task, "Alt+T"),
        (Command::PreviousTab, "Alt+,"),
        (Command::NextTab, "Alt+."),
        (Command::Quit, "Ctrl+Q"),
    ] {
        assert_eq!(command.shortcut(true), hint, "{command:?}");
    }
    // A first key given another job leaves the command its second one.
    let (bindings, _) = bindings::Bindings::parse("ctrl+n = none\nctrl+g = find\n");
    let palette = Palette::new(false, true, &bindings);
    assert_eq!(palette.shortcut(Command::New), "Ctrl+T");
    assert_eq!(palette.shortcut(Command::GoToLine), "Ctrl+L");
    assert_eq!(palette.shortcut(Command::Help), "F1");
}

#[test]
fn palette_runs_the_new_editing_commands() {
    let mut app = Workspace::open(None).unwrap();
    app.handle_event(Event::Paste("alpha\nbeta".into()));
    let _ = app.editor_mut().document.set_caret(0);
    for (query, expected) in [
        ("duplicate line or", "alpha\nalpha\nbeta"),
        ("toggle comment", "alpha\n<!-- alpha -->\nbeta"),
        ("cut line", "alpha\nbeta"),
    ] {
        ctrl(&mut app, 'e');
        app.handle_event(Event::Paste(query.into()));
        draw(&mut app);
        key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        assert_eq!(app.editor().document.text(), expected, "{query}");
    }
    ctrl(&mut app, 'e');
    app.handle_event(Event::Paste("line numbers".into()));
    draw(&mut app);
    key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
    assert!(!app.editor().ruler);
    ctrl(&mut app, 'e');
    app.handle_event(Event::Paste("find and replace".into()));
    draw(&mut app);
    key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
    assert!(app.editor().workspace_commands_allowed());
    assert!(!app.editor().has_modal());
}

#[test]
fn launch_opens_arguments_in_order_and_shares_duplicate_paths() {
    let dir = tempfile::tempdir().unwrap();
    let first = dir.path().join("first.md");
    let second = dir.path().join("second.txt");
    std::fs::write(&first, "a\nb\nc\n").unwrap();
    std::fs::write(&second, "x\r\ny\r\n").unwrap();
    let app = Workspace::launch(vec![
        Launch::Path(first.clone(), None),
        Launch::Piped("piped # text\n".into(), Some((1, 3))),
        Launch::Path(second.clone(), Some((2, 2))),
        Launch::Path(dir.path().join("./first.md"), Some((3, 1))),
        Launch::Piped(String::new(), None),
    ])
    .unwrap();
    assert_eq!(app.tabs.len(), 4);
    assert_eq!(app.active, 0);
    assert_eq!(app.tabs[0].editor.document.selection().head, 4);
    assert_eq!(app.tabs[1].editor.document.selection().head, 2);
    assert!(!app.tabs[1].editor.is_markdown());
    assert!(app.tabs[1].editor.document.is_dirty());
    assert!(app.tabs[1].editor.path().is_none());
    assert_eq!(app.name(1), "untitled 2");
    assert_eq!(app.tabs[2].editor.document.selection().head, 4);
    assert!(!app.tabs[3].editor.document.is_dirty());
    assert!(app.files.picker.is_none());
    for tab in &app.tabs {
        assert_eq!(tab.editor.document.revision(), 0);
    }
    let mut app = Workspace::launch(vec![Launch::Path(dir.path().to_owned(), None)]).unwrap();
    app.begin(false);
    assert!(app.files.picker.is_some());
    assert_eq!(app.tabs.len(), 1);
    assert!(app.editor().is_markdown());
    let bad = dir.path().join("bad.md");
    std::fs::write(&bad, b"\xff").unwrap();
    let error = Workspace::launch(vec![
        Launch::Path(dir.path().join("x.md"), None),
        Launch::Path(bad, None),
    ])
    .err()
    .unwrap();
    assert!(error.to_string().contains("bad.md: "), "{error}");
}

fn cmd(app: &mut Workspace, code: KeyCode) {
    key(app, code, KeyModifiers::SUPER);
}

#[test]
fn cmd_keys_edit_the_document_like_a_mac_app() {
    let shift = KeyModifiers::SUPER | KeyModifiers::SHIFT;
    let mut app = Workspace::open(None).unwrap();
    app.handle_event(Event::Paste("one two\nthree four".into()));
    let text = |app: &Workspace| app.editor().document.text().to_owned();
    // Copy keeps the selection; paste and undo go through the same history.
    cmd(&mut app, KeyCode::Char('a'));
    cmd(&mut app, KeyCode::Char('c'));
    assert_eq!(app.editor().document.selected_text(), "one two\nthree four");
    cmd(&mut app, KeyCode::Char('x'));
    assert_eq!(text(&app), "");
    cmd(&mut app, KeyCode::Char('v'));
    assert_eq!(text(&app), "one two\nthree four");
    cmd(&mut app, KeyCode::Char('z'));
    assert_eq!(text(&app), "");
    // Terminals report the letter in either case.
    key(&mut app, KeyCode::Char('Z'), shift);
    assert_eq!(text(&app), "one two\nthree four");
    // The arrows go to the ends of the line and of the document.
    let head = |app: &Workspace| app.editor().document.selection().head;
    draw(&mut app);
    cmd(&mut app, KeyCode::Left);
    assert_eq!(head(&app), 8);
    cmd(&mut app, KeyCode::Right);
    assert_eq!(head(&app), 18);
    cmd(&mut app, KeyCode::Up);
    assert_eq!(head(&app), 0);
    key(&mut app, KeyCode::Down, shift);
    assert_eq!(app.editor().document.selected_text(), "one two\nthree four");
    cmd(&mut app, KeyCode::Down);
    key(&mut app, KeyCode::Left, KeyModifiers::ALT);
    cmd(&mut app, KeyCode::Backspace);
    assert_eq!(text(&app), "one two\nfour");
    // Tabs: two ways to a new one, one to close it, and quitting asks.
    cmd(&mut app, KeyCode::Char('t'));
    cmd(&mut app, KeyCode::Char('n'));
    assert_eq!(app.tabs.len(), 3);
    cmd(&mut app, KeyCode::Char('w'));
    assert_eq!(app.tabs.len(), 2);
    cmd(&mut app, KeyCode::Char('q'));
    assert_eq!(app.pending.as_ref().unwrap().intent, Intent::Quit);
    assert_eq!(app.active, 0);
}

#[test]
fn an_unknown_cmd_key_types_nothing_anywhere() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("note.txt");
    std::fs::write(&path, "text").unwrap();
    let press_all = |app: &mut Workspace| {
        for c in "dehjklmruy0159,.;'[]\\ é".chars() {
            for modifiers in [
                KeyModifiers::SUPER,
                KeyModifiers::SUPER | KeyModifiers::SHIFT,
                KeyModifiers::SUPER | KeyModifiers::CONTROL,
                KeyModifiers::SUPER | KeyModifiers::ALT,
                KeyModifiers::HYPER,
                KeyModifiers::META,
            ] {
                key(app, KeyCode::Char(c), modifiers);
            }
        }
        for code in [KeyCode::Enter, KeyCode::Tab, KeyCode::Esc, KeyCode::Delete] {
            cmd(app, code);
        }
    };
    let mut app = Workspace::open(Some(path)).unwrap();
    draw(&mut app);
    ctrl(&mut app, 'a');
    press_all(&mut app);
    assert_eq!(app.editor().document.text(), "text");
    assert_eq!(app.editor().document.selected_text(), "text");
    // Find, whose field Cmd+V pastes into and Cmd+A selects.
    cmd(&mut app, KeyCode::Char('c'));
    cmd(&mut app, KeyCode::Char('f'));
    cmd(&mut app, KeyCode::Char('a'));
    cmd(&mut app, KeyCode::Char('v'));
    press_all(&mut app);
    let shown = crate::simulation::snapshot(&mut app, 80, 24).unwrap();
    assert!(shown.contains("1/1"), "{shown}");
    key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
    // The command list.
    ctrl(&mut app, 'e');
    app.handle_event(Event::Paste("theme".into()));
    press_all(&mut app);
    cmd(&mut app, KeyCode::Char('a'));
    cmd(&mut app, KeyCode::Char('x'));
    assert_eq!(app.palette.as_ref().unwrap().query.text(), "");
    cmd(&mut app, KeyCode::Char('v'));
    assert_eq!(app.palette.as_ref().unwrap().query.text(), "theme");
    key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
    assert_eq!(app.editor().document.text(), "text");
    assert!(!app.editor().document.is_dirty());
}

#[test]
fn keys_conf_can_name_cmd_and_leaves_the_other_cmd_keys_alone() {
    let mut app = Workspace::open(None).unwrap();
    app.handle_event(Event::Paste("line".into()));
    let (bindings, problems) =
        bindings::Bindings::parse("cmd+d = duplicate\ncmd+a = none\nctrl+z = none\n");
    assert!(problems.is_empty(), "{problems:?}");
    app.bindings = bindings;
    cmd(&mut app, KeyCode::Char('d'));
    assert_eq!(app.editor().document.text(), "line\nline");
    // Turned off, and still never typed.
    cmd(&mut app, KeyCode::Char('a'));
    assert!(app.editor().document.selection().is_empty());
    assert_eq!(app.editor().document.text(), "line\nline");
    // What Ctrl+Z was given does not change Cmd+Z.
    ctrl(&mut app, 'z');
    assert_eq!(app.editor().document.text(), "line\nline");
    cmd(&mut app, KeyCode::Char('z'));
    assert_eq!(app.editor().document.text(), "line");
}

#[test]
fn a_message_leaves_by_itself_but_not_before_it_could_be_read() {
    let mut app = Workspace::open(None).unwrap();
    app.editor_mut().inform("Copied");
    draw(&mut app);
    assert!(!app.tick());
    app.editor().age_message(std::time::Duration::from_secs(5));
    assert!(app.tick());
    assert!(!app.tick());
    // The picker shows it too, unless it has something to say itself.
    app.open_files();
    app.files.picker.as_mut().unwrap().say("Not found");
    app.editor_mut().inform("Copied");
    draw(&mut app);
    assert!(!app.editor().message_was_drawn());
    key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
    app.editor_mut().inform("Copied");
    draw(&mut app);
    assert!(app.editor().message_was_drawn());
}

#[test]
fn the_question_before_quitting_mentions_other_tabs_only_when_some_are_unsaved() {
    let mut app = Workspace::open(None).unwrap();
    app.editor_mut().document.insert("one");
    let asked = |app: &mut Workspace| {
        app.request(Intent::Quit);
        let text = crate::simulation::snapshot(app, 80, 24).unwrap();
        key(app, KeyCode::Esc, KeyModifiers::NONE);
        assert!(text.contains("Save changes before quitting?"), "{text}");
        text.contains("Other unsaved tabs")
    };
    assert!(!asked(&mut app));
    app.new_tab();
    assert!(!asked(&mut app));
    // The question brought the first tab to the front.
    app.switch(1);
    app.editor_mut().document.insert("two");
    assert!(asked(&mut app));
}
