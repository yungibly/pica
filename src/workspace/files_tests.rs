use super::*;
use crate::workspace::{Launch, palette::Command};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::time::Instant;

fn key(app: &mut Workspace, code: KeyCode, modifiers: KeyModifiers) {
    app.handle_event(Event::Key(KeyEvent::new(code, modifiers)));
}

fn press(app: &mut Workspace, code: KeyCode) {
    key(app, code, KeyModifiers::NONE);
}

fn type_text(app: &mut Workspace, text: &str) {
    for c in text.chars() {
        press(app, KeyCode::Char(c));
    }
    app.settle();
}

fn screen(app: &mut Workspace) -> String {
    crate::simulation::snapshot(app, 80, 24).unwrap()
}

fn folder() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for name in ["alpha.txt", "beta.txt", "gamma.txt"] {
        fs::write(dir.path().join(name), format!("one\n  two {name} two\n")).unwrap();
    }
    dir
}

fn launch(items: Vec<Launch>, dir: &tempfile::TempDir) -> Workspace {
    let mut app = Workspace::launch(items).unwrap();
    app.files.give(dir.path());
    app.files.given = false;
    app
}

fn enable(app: &mut Workspace, home: &Path) {
    app.enable_state(&home.join("config"), &home.join("state"), true);
}

#[test]
fn pica_alone_opens_the_picker_over_a_blank_page() {
    let dir = folder();
    let mut app = launch(vec![], &dir);
    app.begin(true);
    assert!(screen(&mut app).contains("Go to file"));
    press(&mut app, KeyCode::Esc);
    assert!(app.files.picker.is_none());
    type_text(&mut app, "note");
    assert_eq!(app.editor().document.text(), "note");
    // Files and piped text open on their own; a folder brings the picker.
    let mut app = launch(vec![Launch::Path(dir.path().join("beta.txt"), None)], &dir);
    app.begin(false);
    assert!(app.files.picker.is_none());
    let mut app = Workspace::launch(vec![Launch::Path(dir.path().to_owned(), None)]).unwrap();
    app.begin(false);
    assert!(screen(&mut app).contains("beta.txt"));
}

#[test]
fn a_chosen_file_replaces_the_blank_page_but_nothing_that_was_written() {
    let dir = folder();
    let mut app = launch(vec![], &dir);
    app.begin(true);
    type_text(&mut app, "bta");
    press(&mut app, KeyCode::Enter);
    assert!(app.files.picker.is_none());
    assert_eq!((app.tabs.len(), app.name(0).as_str()), (1, "beta.txt"));
    key(&mut app, KeyCode::Char('t'), KeyModifiers::CONTROL);
    type_text(&mut app, "x");
    key(&mut app, KeyCode::Char('p'), KeyModifiers::CONTROL);
    type_text(&mut app, "gam");
    press(&mut app, KeyCode::Enter);
    assert_eq!((app.tabs.len(), app.active), (3, 2));
    // One that is open already comes to the front, and a blank page goes.
    key(&mut app, KeyCode::Char('t'), KeyModifiers::CONTROL);
    key(&mut app, KeyCode::Char('p'), KeyModifiers::CONTROL);
    type_text(&mut app, "beta");
    press(&mut app, KeyCode::Enter);
    assert_eq!((app.tabs.len(), app.active), (3, 0));
    assert_eq!(app.name(app.active), "beta.txt");
}

#[test]
fn text_found_in_a_file_is_selected_there() {
    let dir = folder();
    let mut app = launch(vec![], &dir);
    app.open_text_search();
    type_text(&mut app, "TWO gamma");
    assert!(screen(&mut app).contains("Nothing found"));
    key(&mut app, KeyCode::Char('a'), KeyModifiers::CONTROL);
    type_text(&mut app, "two gamma");
    press(&mut app, KeyCode::Enter);
    assert_eq!(app.name(app.active), "gamma.txt");
    assert_eq!(app.editor().document.selected_text(), "two gamma");
    assert_eq!(app.editor().document.selection().anchor, 6);
    // What is selected is what the next search begins with.
    app.open_text_search();
    assert!(screen(&mut app).starts_with("› two gamma"));
}

#[test]
fn a_file_gone_since_it_was_listed_is_not_opened_as_a_new_one() {
    let dir = folder();
    let mut app = launch(vec![], &dir);
    app.begin(true);
    type_text(&mut app, "beta");
    fs::remove_file(dir.path().join("beta.txt")).unwrap();
    press(&mut app, KeyCode::Enter);
    assert!(app.files.picker.is_some() && app.tabs.len() == 1);
    let last = screen(&mut app).lines().nth(23).unwrap().to_owned();
    assert!(last.contains("No such file"), "{last}");
    // One that a tab still holds is shown, whatever became of it on disk.
    press(&mut app, KeyCode::Esc);
    app.open_path(dir.path().join("alpha.txt")).unwrap();
    app.open_path(dir.path().join("gamma.txt")).unwrap();
    app.open_files();
    type_text(&mut app, "alpha");
    fs::remove_file(dir.path().join("alpha.txt")).unwrap();
    press(&mut app, KeyCode::Enter);
    assert!(app.files.picker.is_none());
    assert_eq!(app.name(app.active), "alpha.txt");
}

#[test]
fn a_double_click_on_a_list_is_one_click() {
    let dir = folder();
    let mut app = launch(vec![], &dir);
    let start = Instant::now();
    let click = |app: &mut Workspace, column, row, after: u64| {
        let mouse = crossterm::event::MouseEvent {
            kind: crossterm::event::MouseEventKind::Down(crossterm::event::MouseButton::Left),
            column,
            row,
            modifiers: KeyModifiers::NONE,
        };
        screen(app);
        let at = start + Duration::from_millis(after);
        app.handle_event_at(Event::Mouse(mouse), || at);
    };
    app.open_text_search();
    type_text(&mut app, "two gamma");
    click(&mut app, 12, 3, 0);
    assert_eq!(app.name(app.active), "gamma.txt");
    // The second press leaves the match selected; a later one is a click.
    click(&mut app, 12, 3, 150);
    assert_eq!(app.editor().document.selected_text(), "two gamma");
    click(&mut app, 12, 1, 200);
    assert_eq!(app.editor().document.selected_text(), "");
    // In a folder that was entered, it chooses nothing.
    fs::create_dir(dir.path().join("sub")).unwrap();
    fs::write(dir.path().join("sub/inner.txt"), "").unwrap();
    app.open_files();
    type_text(&mut app, "./");
    click(&mut app, 5, 2, 1000);
    app.settle();
    click(&mut app, 5, 2, 1200);
    assert!(app.files.picker.is_some());
    click(&mut app, 5, 2, 2000);
    assert_eq!(app.name(app.active), "inner.txt");
}

#[test]
fn a_file_that_does_not_open_says_why_and_leaves_the_picker_open() {
    let dir = folder();
    fs::write(dir.path().join("broken.txt"), b"\xff\xfe").unwrap();
    let mut app = launch(vec![], &dir);
    app.begin(true);
    type_text(&mut app, "broken");
    press(&mut app, KeyCode::Enter);
    assert!(app.files.picker.is_some());
    let last = screen(&mut app).lines().nth(23).unwrap().to_owned();
    assert!(last.contains("UTF-8"), "{last}");
    // The next key clears it.
    press(&mut app, KeyCode::Left);
    assert!(!screen(&mut app).contains("UTF-8"));
}

#[test]
fn the_picker_closes_like_every_list_and_ctrl_q_quits() {
    let dir = folder();
    let control = KeyModifiers::CONTROL;
    let shift = control | KeyModifiers::SHIFT;
    for text in [false, true] {
        let start = || {
            let mut app = launch(vec![], &dir);
            app.editor_mut().document.insert("draft");
            if text {
                app.open_text_search();
            } else {
                app.open_files();
            }
            app
        };
        for (code, modifiers) in [
            (KeyCode::Char('w'), control),
            (KeyCode::Esc, KeyModifiers::NONE),
        ] {
            let mut app = start();
            key(&mut app, code, modifiers);
            assert!(app.files.picker.is_none(), "{code}");
            assert!(app.palette.is_none() && app.pending.is_none() && !app.should_exit);
        }
        for (c, modifiers) in [('e', control), ('P', shift)] {
            let mut app = start();
            key(&mut app, KeyCode::Char(c), modifiers);
            assert!(app.files.picker.is_some() && app.palette.is_some(), "{c}");
        }
        let mut app = start();
        key(&mut app, KeyCode::Char('q'), control);
        assert!(app.files.picker.is_none() && app.pending.is_some());
        // Someone whose Ctrl+Q does something else gets nothing from it here.
        let mut app = start();
        app.bindings = crate::workspace::bindings::Bindings::parse("ctrl+q = close-tab\n").0;
        key(&mut app, KeyCode::Char('q'), control);
        assert!(app.files.picker.is_some() && app.pending.is_none());
    }
}

#[test]
fn a_message_in_the_picker_counts_as_seen_there() {
    let dir = folder();
    let mut app = launch(vec![], &dir);
    app.begin(true);
    app.editor_mut().news("keys.conf line 1");
    assert!(screen(&mut app).contains("keys.conf line 1"));
    assert!(app.editor().message_was_drawn());
    app.editor().age_message(Duration::from_secs(5));
    app.tick();
    assert!(!screen(&mut app).contains("keys.conf line 1"));
}

#[test]
fn opened_files_come_first_next_time_unless_state_is_off() {
    let (dir, home) = (folder(), tempfile::tempdir().unwrap());
    // Long enough ago that nothing here reads as just changed.
    for name in ["alpha.txt", "beta.txt", "gamma.txt"] {
        let file = fs::File::options()
            .write(true)
            .open(dir.path().join(name))
            .unwrap();
        let old = SystemTime::now() - Duration::from_secs(30 * 24 * 60 * 60);
        file.set_modified(old).unwrap();
    }
    let first = |app: &mut Workspace| {
        app.begin(true);
        let page = screen(app);
        let row = page.lines().nth(2).unwrap().to_owned();
        press(app, KeyCode::Esc);
        row.trim_start_matches('▌').trim().to_owned()
    };
    // Without state nothing is written, and only this run remembers.
    let mut app = launch(vec![], &dir);
    assert_eq!(first(&mut app), "alpha.txt");
    app.open_path(dir.path().join("beta.txt")).unwrap();
    app.open_path(dir.path().join("alpha.txt")).unwrap();
    assert_eq!(first(&mut app), "beta.txt");
    // A file named on the command line counts once state is there.
    let mut app = launch(vec![Launch::Path(dir.path().join("gamma.txt"), None)], &dir);
    enable(&mut app, home.path());
    app.finish_state().unwrap();
    let mut app = launch(vec![], &dir);
    enable(&mut app, home.path());
    assert_eq!(first(&mut app), "gamma.txt");
    app.open_path(dir.path().join("gamma.txt")).unwrap();
    // The one in front of the user is not what they are looking for.
    assert_eq!(first(&mut app), "alpha.txt");
    app.finish_state().unwrap();
}

#[test]
fn starting_with_a_blank_page_is_a_setting_and_a_command() {
    let (dir, home) = (folder(), tempfile::tempdir().unwrap());
    let mut app = launch(vec![], &dir);
    enable(&mut app, home.path());
    app.run_command(Command::Start);
    app.finish_state().unwrap();
    let settings = home.path().join("config/settings.conf");
    assert!(
        fs::read_to_string(&settings)
            .unwrap()
            .contains("start=blank")
    );
    let mut app = launch(vec![], &dir);
    enable(&mut app, home.path());
    app.begin(true);
    assert!(app.files.picker.is_none());
    app.run_command(Command::Start);
    app.finish_state().unwrap();
    assert!(
        fs::read_to_string(&settings)
            .unwrap()
            .contains("start=picker")
    );
    let mut app = launch(vec![], &dir);
    enable(&mut app, home.path());
    app.begin(true);
    assert!(app.files.picker.is_some());
    app.finish_state().unwrap();
    // A folder was asked for by name, whatever the setting says.
    fs::write(&settings, "start = blank\n").unwrap();
    let mut app = Workspace::launch(vec![Launch::Path(dir.path().to_owned(), None)]).unwrap();
    enable(&mut app, home.path());
    app.begin(false);
    assert!(app.files.picker.is_some());
    app.finish_state().unwrap();
}
