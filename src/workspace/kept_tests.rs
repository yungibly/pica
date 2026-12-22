//! What becomes of unsaved work once pica is gone, and how it comes back.
use super::*;
use crate::recovery::{Baseline, Snapshot, Store};
use pica::Selection;
use ratatui::{Terminal, backend::TestBackend};
use std::{fs, time::SystemTime};

const NEWS: &str = "Untitled text was kept from a crash";

fn key(app: &mut Workspace, code: KeyCode, modifiers: KeyModifiers) {
    app.handle_event(Event::Key(KeyEvent::new(code, modifiers)));
}
fn plain(app: &mut Workspace, c: char) {
    key(app, KeyCode::Char(c), KeyModifiers::NONE);
}
fn draw(app: &mut Workspace, width: u16, height: u16) {
    Terminal::new(TestBackend::new(width, height))
        .unwrap()
        .draw(|frame| app.draw(frame))
        .unwrap();
}
fn screen(app: &mut Workspace) -> String {
    crate::simulation::snapshot(app, 100, 24).unwrap()
}
fn configure(app: &mut Workspace, dir: &Path) {
    app.enable_state(&dir.join("config"), &dir.join("state"), false);
}
fn checkpoint(app: &mut Workspace) {
    app.last_tick = Instant::now() - Duration::from_secs(2);
    app.tick();
}
/// Start pica on `files`, as from the command line.
fn start(dir: &Path, files: &[&Path]) -> Workspace {
    let items = files.iter().map(|file| Launch::Path((*file).into(), None));
    let mut app = Workspace::launch(items.collect()).unwrap();
    configure(&mut app, dir);
    app.begin(false);
    app
}
/// Read the question, then answer it with one key.
fn answer(app: &mut Workspace, c: char) {
    assert!(app.offer.is_some(), "nothing was asked");
    draw(app, 80, 24);
    app.read_offer();
    plain(app, c);
    app.beat();
    assert!(app.offer.is_none(), "{c} did not answer");
}
/// Leave `text` typed at the start of `file`, or of an untitled document,
/// and crash: nothing runs, but the locks go.
fn crash(dir: &Path, file: Option<&Path>, text: &str) {
    let mut app = start(dir, &file.into_iter().collect::<Vec<_>>());
    if app.offer.is_some() {
        key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
    }
    app.editor_mut().document.insert(text);
    checkpoint(&mut app);
}
/// Every record under `dir`.
fn records(dir: &Path) -> Vec<PathBuf> {
    let mut found = vec![];
    for session in fs::read_dir(dir.join("state/recovery"))
        .into_iter()
        .flatten()
    {
        for file in fs::read_dir(session.unwrap().path()).unwrap() {
            let file = file.unwrap().path();
            if file.extension().is_some_and(|name| name == "snapshot") {
                found.push(file);
            }
        }
    }
    found
}
fn set_age(file: &Path, age: Duration) {
    fs::File::options()
        .write(true)
        .open(file)
        .unwrap()
        .set_modified(SystemTime::now() - age)
        .unwrap();
}

#[test]
fn kept_edits_come_back_into_their_file_as_one_unsaved_change() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("draft.md");
    fs::write(&file, "disk\n").unwrap();
    crash(dir.path(), Some(&file), "unsaved 界\n");

    // Other documents hear nothing of it.
    let mut app = start(dir.path(), &[]);
    assert!(app.offer.is_none());
    let blank = screen(&mut app);
    assert!(
        !blank.contains("draft") && !blank.contains("edits"),
        "{blank}"
    );
    drop(app);

    let mut app = start(dir.path(), &[&file]);
    let shown = screen(&mut app);
    for words in [
        "Unsaved edits",
        "draft.md",
        "It has edits from a moment ago that were not saved.",
        "Restore",
        "Discard",
        "Later",
    ] {
        assert!(shown.contains(words), "{words}: {shown}");
    }
    assert!(!shown.contains("changed"), "{shown}");
    assert!(!app.editor().document.is_dirty());
    answer(&mut app, 'r');
    assert_eq!(app.tabs.len(), 1);
    assert_eq!(app.editor().path(), Some(file.as_path()));
    assert_eq!(app.editor().document.text(), "unsaved 界\ndisk\n");
    assert_eq!(app.editor().document.selection(), Selection::caret(12));
    assert!(app.editor().document.is_dirty());
    assert_eq!(fs::read_to_string(&file).unwrap(), "disk\n");
    key(&mut app, KeyCode::Char('z'), KeyModifiers::CONTROL);
    assert_eq!(app.editor().document.text(), "disk\n");
    assert!(!app.editor().document.is_dirty() && !app.editor().document.can_undo());
    key(&mut app, KeyCode::Char('y'), KeyModifiers::CONTROL);
    checkpoint(&mut app);
    assert_eq!(records(dir.path()).len(), 1, "one copy, now this session's");
    drop(app);

    // A second crash loses nothing, and discarding is for good.
    let mut app = start(dir.path(), &[&file]);
    answer(&mut app, 'd');
    assert_eq!(app.editor().document.text(), "disk\n");
    assert_eq!(records(dir.path()).len(), 0);
    app.finish_state().unwrap();
    assert!(start(dir.path(), &[&file]).offer.is_none());
}

#[test]
fn restored_edits_save_over_their_file_like_any_others() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("draft.md");
    fs::write(&file, "disk\n").unwrap();
    crash(dir.path(), Some(&file), "unsaved ");
    let mut app = start(dir.path(), &[&file]);
    answer(&mut app, 'r');
    key(&mut app, KeyCode::Char('s'), KeyModifiers::CONTROL);
    assert_eq!(fs::read_to_string(&file).unwrap(), "unsaved disk\n");
    assert!(!app.editor().document.is_dirty());
    assert_eq!(records(dir.path()).len(), 0);
}

#[test]
fn the_question_says_when_the_file_is_not_as_it_was() {
    for (now, words) in [
        (
            Some("theirs\n"),
            Some("The file on disk has changed since then."),
        ),
        (None, Some("The file is no longer on disk.")),
        // The same text written again is no change.
        (Some("disk\n"), None),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("draft.md");
        fs::write(&file, "disk\n").unwrap();
        crash(dir.path(), Some(&file), "unsaved ");
        match now {
            Some(text) => fs::write(&file, text).unwrap(),
            None => fs::remove_file(&file).unwrap(),
        }
        let mut app = start(dir.path(), &[&file]);
        let shown = screen(&mut app);
        assert_eq!(shown.contains("on disk"), words.is_some(), "{shown}");
        assert!(words.is_none_or(|words| shown.contains(words)), "{shown}");
        answer(&mut app, 'r');
        assert_eq!(app.editor().document.text(), "unsaved disk\n");
        assert_eq!(fs::read_to_string(&file).ok().as_deref(), now);
    }
}

#[test]
fn every_way_of_opening_a_file_asks_once_and_only_when_it_is_in_front() {
    let dir = tempfile::tempdir().unwrap();
    let [first, second, third] = ["first.md", "second.md", "third.md"].map(|name| {
        let file = dir.path().join(name);
        fs::write(&file, "disk\n").unwrap();
        crash(dir.path(), Some(&file), "unsaved ");
        file
    });
    // From the command line: the second file waits for its tab.
    let mut app = start(dir.path(), &[&first, &second]);
    assert!(screen(&mut app).contains("Unsaved edits"));
    key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
    assert!(app.offer.is_none());
    key(&mut app, KeyCode::Char('.'), KeyModifiers::ALT);
    assert_eq!(app.active, 1);
    answer(&mut app, 'r');
    // Going back does not ask again.
    key(&mut app, KeyCode::Char(','), KeyModifiers::ALT);
    assert!(app.active == 0 && app.offer.is_none());
    // From the picker: once it has made way.
    app.files.give(dir.path());
    key(&mut app, KeyCode::Char('o'), KeyModifiers::CONTROL);
    app.handle_event(Event::Paste("third".into()));
    app.settle();
    assert!(app.files.picker.is_some() && app.offer.is_none());
    draw(&mut app, 100, 24);
    key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
    assert!(app.files.picker.is_none());
    assert_eq!(app.editor().path().unwrap().file_name(), third.file_name());
    answer(&mut app, 'd');
    // Opened again later in the same session, the first asks again.
    app.switch(0);
    app.close_active();
    app.new_tab();
    app.open_path(first).unwrap();
    assert!(app.offer.is_none());
    checkpoint(&mut app);
    assert!(app.offer.is_some(), "also with no event at all");
}

#[test]
fn text_that_reached_the_disk_after_all_is_dropped_without_a_word() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("draft.md");
    fs::write(&file, "disk\n").unwrap();
    crash(dir.path(), Some(&file), "saved elsewhere ");
    fs::write(&file, "saved elsewhere disk\n").unwrap();
    let app = start(dir.path(), &[&file]);
    assert!(app.offer.is_none());
    assert!(!app.editor().has_message());
    assert_eq!(records(dir.path()).len(), 0);
}

#[test]
fn of_several_copies_the_newest_is_offered_and_the_rest_stay_quiet() {
    for choice in ['r', 'd'] {
        let dir = tempfile::tempdir().unwrap();
        let [file, other] = ["draft.md", "other.md"].map(|name| dir.path().join(name));
        fs::write(&file, "disk\n").unwrap();
        fs::write(&other, "other\n").unwrap();
        for (text, hours) in [("oldest ", 5), ("older ", 3), ("newest ", 1), ("older ", 4)] {
            let before = records(dir.path());
            crash(dir.path(), Some(&file), text);
            for record in records(dir.path()) {
                if !before.contains(&record) {
                    set_age(&record, Duration::from_secs(hours * 3600));
                }
            }
        }
        crash(dir.path(), Some(&other), "unsaved ");
        let mut app = start(dir.path(), &[&file]);
        assert!(screen(&mut app).contains("It has edits from an hour ago"));
        // The two equal ones are one copy.
        assert_eq!(records(dir.path()).len(), 4);
        answer(&mut app, choice);
        let text = app.editor().document.text().to_owned();
        assert_eq!(
            text,
            if choice == 'r' {
                "newest disk\n"
            } else {
                "disk\n"
            }
        );
        assert!(app.offer.is_none());
        app.request(Intent::Close);
        if choice == 'r' {
            draw(&mut app, 80, 24);
            plain(&mut app, 'n');
        }
        app.finish_state().unwrap();

        // The older ones are never brought up, but are there for the asking,
        // while the file is open. Other files are not mentioned.
        let mut app = start(dir.path(), &[]);
        app.open_recovery();
        assert!(app.choice.is_none());
        let mut app = {
            drop(app);
            start(dir.path(), &[&file])
        };
        assert!(app.offer.is_none());
        app.open_recovery();
        let shown = screen(&mut app);
        assert!(shown.contains("3 hours ago") && shown.contains("5 hours ago"));
        assert!(!shown.contains("other.md"), "{shown}");
        key(&mut app, KeyCode::Down, KeyModifiers::NONE);
        draw(&mut app, 80, 24);
        key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        answer(&mut app, 'r');
        assert_eq!(app.editor().document.text(), "oldest disk\n");
        drop(app);
        // A newer crash is news again.
        assert!(start(dir.path(), &[&file]).offer.is_some());
    }
}

#[test]
fn deciding_later_keeps_the_edits_and_asks_at_the_next_opening() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("draft.md");
    fs::write(&file, "disk\n").unwrap();
    crash(dir.path(), Some(&file), "unsaved ");
    let mut app = start(dir.path(), &[&file]);
    draw(&mut app, 80, 24);
    key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
    assert!(app.offer.is_none());
    // Typing reaches the document, and the kept edits are one command away.
    // Restoring them then is still one step to undo.
    plain(&mut app, 'x');
    app.open_recovery();
    draw(&mut app, 80, 24);
    key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
    answer(&mut app, 'r');
    assert_eq!(app.editor().document.text(), "unsaved disk\n");
    key(&mut app, KeyCode::Char('z'), KeyModifiers::CONTROL);
    assert_eq!(app.editor().document.text(), "xdisk\n");
    key(&mut app, KeyCode::Char('z'), KeyModifiers::CONTROL);
    app.finish_state().unwrap();

    crash(dir.path(), Some(&file), "unsaved ");
    let mut app = start(dir.path(), &[&file]);
    key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
    app.finish_state().unwrap();
    assert!(start(dir.path(), &[&file]).offer.is_some());
}

#[test]
fn typing_ahead_never_answers_the_question_or_reaches_the_document() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("draft.md");
    fs::write(&file, "disk\n").unwrap();
    crash(dir.path(), Some(&file), "unsaved ");
    let mut app = start(dir.path(), &[&file]);
    // Before the question is drawn, and right after.
    plain(&mut app, 'd');
    draw(&mut app, 80, 24);
    for c in "dear diary, r".chars() {
        plain(&mut app, c);
        assert!(app.offer.is_some());
    }
    // A key that is no answer starts the wait again.
    app.read_offer();
    plain(&mut app, 'x');
    plain(&mut app, 'd');
    // Neither do chords and other kinds of input answer.
    app.read_offer();
    key(&mut app, KeyCode::Char('d'), KeyModifiers::CONTROL);
    app.read_offer();
    app.handle_event(Event::Paste("d".into()));
    key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
    assert!(app.offer.is_some());
    assert_eq!(records(dir.path()).len(), 1);
    // Where the question does not fit, only Esc works.
    app.handle_event(Event::Resize(30, 8));
    draw(&mut app, 30, 8);
    app.read_offer();
    plain(&mut app, 'd');
    assert!(app.offer.is_some());
    app.handle_event(Event::Resize(80, 24));
    draw(&mut app, 80, 24);
    app.read_offer();
    plain(&mut app, 'r');
    // Held down, the answering key does not go on to type.
    plain(&mut app, 'r');
    plain(&mut app, 'r');
    assert_eq!(app.editor().document.text(), "unsaved disk\n");
}

#[test]
fn enter_restores_but_not_the_enter_that_opened_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("draft.md");
    fs::write(&file, "disk\n").unwrap();
    crash(dir.path(), Some(&file), "unsaved ");
    let mut app = start(dir.path(), &[&file]);
    assert!(screen(&mut app).contains("R Restore ⏎   D Discard   Esc Later"));
    // Still down from the shell, and the question has been up for a while.
    app.read_offer();
    key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
    assert!(app.offer.is_some());
    // Pressed anew, it is an answer, and types nothing when held.
    app.beat();
    app.read_offer();
    for _ in 0..3 {
        key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
    }
    assert!(app.offer.is_none());
    assert_eq!(app.editor().document.text(), "unsaved disk\n");
}

#[test]
fn untitled_text_from_a_crash_is_mentioned_once_and_waits_under_the_palette() {
    let dir = tempfile::tempdir().unwrap();
    crash(dir.path(), None, "\n  shopping list\nmilk\n");
    crash(dir.path(), None, "second");
    let mut app = start(dir.path(), &[]);
    let row = screen(&mut app).lines().nth(23).unwrap().to_owned();
    assert!(row.contains(NEWS), "{row}");
    key(&mut app, KeyCode::Right, KeyModifiers::NONE);
    assert!(!screen(&mut app).contains(NEWS));
    app.finish_state().unwrap();

    let mut app = start(dir.path(), &[]);
    assert!(!screen(&mut app).contains(NEWS));
    app.open_recovery();
    let shown = screen(&mut app);
    assert!(shown.contains("shopping list") && shown.contains("second"));
    app.handle_event(Event::Paste("shopping".into()));
    draw(&mut app, 80, 24);
    key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(app.editor().document.text(), "\n  shopping list\nmilk\n");
    assert!(app.editor().document.is_dirty() && app.editor().path().is_none());
    assert_eq!(app.name(app.active), "untitled 2");
    // Closing it without saving is the end of it. The other one stays.
    app.request(Intent::Close);
    draw(&mut app, 80, 24);
    plain(&mut app, 'n');
    app.finish_state().unwrap();
    let mut app = start(dir.path(), &[]);
    app.open_recovery();
    let shown = screen(&mut app);
    assert!(shown.contains("second") && !shown.contains("shopping"));
    app.finish_state().unwrap();
    drop(app);
    for record in records(dir.path()) {
        set_age(&record, Duration::from_secs(15 * 24 * 3600));
    }
    let mut app = start(dir.path(), &[]);
    assert_eq!(records(dir.path()).len(), 0);
    app.open_recovery();
    assert!(app.choice.is_none());
    assert!(screen(&mut app).contains("Nothing to recover"));
}

#[test]
fn news_of_untitled_text_waits_for_a_free_line() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("draft.md");
    fs::write(&file, "disk\n").unwrap();
    crash(dir.path(), Some(&file), "unsaved ");
    crash(dir.path(), None, "scrap");
    fs::create_dir_all(dir.path().join("config")).unwrap();
    fs::write(dir.path().join("config/settings.conf"), "not a setting\n").unwrap();
    // First the question about the file, then the problem, then the news.
    let mut app = start(dir.path(), &[&file]);
    assert!(app.editor().has_message() && !screen(&mut app).contains(NEWS));
    answer(&mut app, 'd');
    key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
    assert!(screen(&mut app).contains(NEWS));
    app.finish_state().unwrap();
    // Behind the picker nobody would see it.
    fs::remove_file(dir.path().join("config/settings.conf")).unwrap();
    crash(dir.path(), None, "scrap");
    let mut app = start(dir.path(), &[dir.path()]);
    assert!(app.files.picker.is_some() && !app.editor().has_message());
    key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
    assert!(screen(&mut app).contains(NEWS));
}

/// Keep `text` the way pica 0.4 did: no baseline, and the path as typed.
fn legacy(dir: &Path, path: Option<PathBuf>, text: &str) {
    let mut store = Store::open(dir.join("state/recovery")).unwrap();
    let snapshot = Snapshot {
        source: text.into(),
        original_path: path,
        selection: Selection::caret(0),
        live: true,
        markdown: true,
        label: "draft.md".into(),
        baseline: Baseline::Unknown,
    };
    store.checkpoint(1, &snapshot).unwrap();
}

#[cfg(unix)]
#[test]
fn records_of_pica_0_4_follow_the_same_rules() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("project");
    fs::create_dir(&folder).unwrap();
    let file = folder.join("draft.md");
    fs::write(&file, "one\ntwo\nthree\n").unwrap();
    set_age(&file, Duration::from_secs(60));
    let link = dir.path().join("link");
    std::os::unix::fs::symlink(&folder, &link).unwrap();

    legacy(dir.path(), None, "scrap");
    let mut app = start(dir.path(), &[]);
    assert!(screen(&mut app).contains(NEWS));
    app.finish_state().unwrap();

    // Through a link to the folder, and without the folder.
    for path in [
        link.join("draft.md"),
        "./project/draft.md".into(),
        "draft.md".into(),
    ] {
        legacy(dir.path(), Some(path.clone()), "one\nTWO\nthree\n");
        assert!(start(dir.path(), &[]).offer.is_none());
        let mut app = start(dir.path(), &[&file]);
        assert!(!screen(&mut app).contains("on disk"));
        answer(&mut app, 'r');
        assert_eq!(
            app.editor().document.text(),
            "one\nTWO\nthree\n",
            "{path:?}"
        );
        app.finish_state().unwrap();
    }
    // Another project's file of the same name has nothing to do with it.
    legacy(dir.path(), Some("draft.md".into()), "alpha\nbeta\ngamma\n");
    legacy(dir.path(), Some("other/draft.md".into()), "one\ntwo\n3\n");
    assert!(start(dir.path(), &[&file]).offer.is_none());
    assert_eq!(records(dir.path()).len(), 3);
    // Without a baseline, a file written later is one that changed.
    legacy(dir.path(), Some(file.clone()), "one\n2\nthree\n");
    set_age(&file, Duration::ZERO);
    fs::write(&file, "one\ntwo\nthree\nfour\n").unwrap();
    for record in records(dir.path()) {
        set_age(&record, Duration::from_secs(60));
    }
    let mut app = start(dir.path(), &[&file]);
    assert!(screen(&mut app).contains("The file on disk has changed since then."));
}

#[test]
fn windows_open_at_once_leave_each_others_work_alone() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("draft.md");
    fs::write(&file, "disk\n").unwrap();
    let mut first = start(dir.path(), &[&file]);
    first.editor_mut().document.insert("first ");
    first.new_tab();
    first.editor_mut().document.insert("scrap");
    checkpoint(&mut first);
    let mut second = start(dir.path(), &[&file]);
    assert!(second.offer.is_none() && !second.editor().has_message());
    second.open_recovery();
    assert!(second.choice.is_none());
    second.editor_mut().document.insert("second ");
    checkpoint(&mut second);
    // One window closes, the other quits.
    first.close_window().unwrap();
    second.request(Intent::Close);
    draw(&mut second, 80, 24);
    plain(&mut second, 'n');
    assert!(second.should_exit);
    second.finish_state().unwrap();
    let kept = records(dir.path());
    assert_eq!(kept.len(), 1);
    drop((first, second));
    // While one window asks, another does not.
    let mut asking = start(dir.path(), &[&file]);
    assert!(asking.offer.is_some());
    assert!(start(dir.path(), &[&file]).offer.is_none());
    answer(&mut asking, 'r');
    assert_eq!(asking.editor().document.text(), "first disk\n");
}

#[test]
fn a_closed_window_keeps_files_only_with_their_very_last_edits() {
    let dir = tempfile::tempdir().unwrap();
    let [first, second, clean, new] =
        ["first.md", "second.md", "clean.md", "new.md"].map(|name| dir.path().join(name));
    for file in [&first, &second, &clean] {
        fs::write(file, "disk\n").unwrap();
    }
    let mut app = start(dir.path(), &[&first, &second, &clean, &new]);
    for (index, text) in [(0, "one "), (1, "two "), (3, "new ")] {
        app.tabs[index].editor.document.insert(text);
    }
    app.new_tab();
    app.editor_mut().document.insert("scrap");
    checkpoint(&mut app);
    // After the last checkpoint: more typing, a change undone, and a question
    // about to be asked.
    app.tabs[0].editor.document.insert("more ");
    app.tabs[1].editor.document.undo();
    app.request(Intent::Quit);
    app.close_window().unwrap();
    assert_eq!(records(dir.path()).len(), 2);
    let mut app = start(dir.path(), &[&first, &second, &clean, &new]);
    assert!(!app.editor().has_message());
    answer(&mut app, 'r');
    assert_eq!(app.editor().document.text(), "one more disk\n");
    for index in [1, 2, 3] {
        app.switch(index);
        app.offer_kept();
        assert_eq!(app.offer.is_some(), index == 3);
    }
    answer(&mut app, 'r');
    assert_eq!(app.editor().document.text(), "new ");
    assert!(!new.exists());
}

#[test]
fn edits_discarded_on_the_way_out_stay_discarded_when_the_window_closes() {
    for cancelled in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let [first, second] = ["first.md", "second.md"].map(|name| dir.path().join(name));
        for file in [&first, &second] {
            fs::write(file, "disk\n").unwrap();
        }
        let mut app = start(dir.path(), &[&first, &second]);
        for tab in &mut app.tabs {
            tab.editor.document.insert("unsaved ");
        }
        checkpoint(&mut app);
        app.request(Intent::Quit);
        draw(&mut app, 80, 24);
        plain(&mut app, 'n');
        assert_eq!((app.active, app.should_exit), (1, false));
        if cancelled {
            draw(&mut app, 80, 24);
            key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
        }
        app.close_window().unwrap();
        drop(app);
        assert_eq!(
            start(dir.path(), &[&first]).offer.is_some(),
            cancelled,
            "a cancelled quit takes the choice back"
        );
        assert!(start(dir.path(), &[&second]).offer.is_some());
    }
}

#[test]
fn saving_and_undoing_drop_the_copy_and_a_cancelled_quit_keeps_them_all() {
    let dir = tempfile::tempdir().unwrap();
    let [first, second] = ["first.md", "second.md"].map(|name| dir.path().join(name));
    for file in [&first, &second] {
        fs::write(file, "disk\n").unwrap();
    }
    let mut app = start(dir.path(), &[&first, &second]);
    app.editor_mut().document.insert("saved ");
    checkpoint(&mut app);
    assert_eq!(records(dir.path()).len(), 1);
    key(&mut app, KeyCode::Char('s'), KeyModifiers::CONTROL);
    assert_eq!(records(dir.path()).len(), 0);
    app.editor_mut().document.insert("again ");
    app.tabs[1].editor.document.insert("unsaved ");
    app.new_tab();
    app.editor_mut().document.insert("scrap");
    checkpoint(&mut app);
    assert_eq!(records(dir.path()).len(), 3);
    // Saved on the way out, then discarded, then cancelled.
    app.request(Intent::Quit);
    draw(&mut app, 80, 24);
    plain(&mut app, 'y');
    app.beat();
    assert_eq!(fs::read_to_string(&first).unwrap(), "saved again disk\n");
    assert_eq!(records(dir.path()).len(), 2);
    draw(&mut app, 80, 24);
    plain(&mut app, 'n');
    draw(&mut app, 80, 24);
    key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
    assert!(!app.should_exit);
    drop(app);
    assert_eq!(records(dir.path()).len(), 2);
    let mut app = start(dir.path(), &[&second]);
    answer(&mut app, 'r');
    assert_eq!(app.editor().document.text(), "unsaved disk\n");
}

/// A crash right after a save must not bring up edits from before it.
#[test]
fn a_save_overtakes_the_copy_at_once() {
    for typed_since in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("notes.md");
        fs::write(&file, "disk\n").unwrap();
        let mut app = start(dir.path(), &[&file]);
        app.editor_mut().document.insert("mine ");
        checkpoint(&mut app);
        assert_eq!(records(dir.path()).len(), 1);
        app.last_tick = Instant::now() + Duration::from_secs(60);
        app.editor_mut().save_for_workspace();
        if typed_since {
            app.editor_mut().document.insert("more ");
        }
        app.tick();
        assert_eq!(records(dir.path()).len(), usize::from(typed_since));
        drop(app);
        let mut app = start(dir.path(), &[&file]);
        assert_eq!(app.offer.is_some(), typed_since);
        if typed_since {
            let screen = screen(&mut app);
            assert!(!screen.contains("has changed since"), "{screen}");
        }
    }
}

#[test]
fn emptied_files_and_odd_names_are_kept_like_any_other() {
    let dir = tempfile::tempdir().unwrap();
    let name = if cfg!(unix) {
        "draft\nnotes\t.md"
    } else {
        "draft.md"
    };
    let file = dir.path().join(name);
    fs::write(&file, "delete me").unwrap();
    {
        let mut app = start(dir.path(), &[&file]);
        app.editor_mut().document.select_all();
        app.editor_mut().document.insert("");
        checkpoint(&mut app);
    }
    let mut app = start(dir.path(), &[&file]);
    answer(&mut app, 'r');
    assert_eq!(app.editor().document.text(), "");
    assert!(app.editor().document.is_dirty());
    assert_eq!(fs::read_to_string(&file).unwrap(), "delete me");
}
