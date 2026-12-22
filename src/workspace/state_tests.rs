use super::*;
use crate::theme::{Theme, current_theme, set_theme};
use ratatui::{Terminal, backend::TestBackend};
use std::{fs, time::Duration};

fn key(app: &mut Workspace, code: KeyCode, modifiers: KeyModifiers) {
    app.handle_event(Event::Key(KeyEvent::new(code, modifiers)));
}
fn draw(app: &mut Workspace, width: u16, height: u16) {
    Terminal::new(TestBackend::new(width, height))
        .unwrap()
        .draw(|frame| app.draw(frame))
        .unwrap();
}
fn configure(app: &mut Workspace, dir: &Path) {
    app.enable_state(&dir.join("config"), &dir.join("state"), false);
}

#[test]
fn theme_preview_cancel_accept_and_restart_preserve_document() {
    let original = current_theme();
    set_theme(Theme::Dark);
    let dir = tempfile::tempdir().unwrap();
    let mut app = Workspace::open(None).unwrap();
    configure(&mut app, dir.path());
    app.editor_mut().document.insert("# source\n");
    let revision = app.editor().document.revision();
    app.open_themes();
    app.handle_event(Event::Paste("Sage Light".into()));
    assert_eq!(current_theme(), Theme::Light);
    assert_eq!(app.editor().document.revision(), revision);
    key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
    assert_eq!(current_theme(), Theme::Dark);
    assert!(!dir.path().join("config/settings.conf").exists());
    app.open_themes();
    app.handle_event(Event::Paste("Catppuccin Mocha".into()));
    let selected = current_theme();
    draw(&mut app, 80, 24);
    key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
    assert!(app.choice.is_none());
    assert_ne!(selected, Theme::Dark);
    assert_eq!(app.editor().document.text(), "# source\n");
    let mut restarted = Workspace::open(None).unwrap();
    set_theme(Theme::Dark);
    configure(&mut restarted, dir.path());
    assert_eq!(current_theme(), selected);
    set_theme(Theme::Light);
    let mut explicit = Workspace::open(None).unwrap();
    explicit.enable_state(&dir.path().join("config"), &dir.path().join("state"), true);
    assert_eq!(current_theme(), Theme::Light);
    app.finish_state().unwrap();
    restarted.finish_state().unwrap();
    explicit.finish_state().unwrap();
    set_theme(original);
}

#[test]
fn chosen_indentation_applies_at_once_survives_restart_and_can_follow_files_again() {
    use pica::editing::Indent;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("tool.py");
    fs::write(&file, "def f():\n    x = 1\n").unwrap();
    let mut app = Workspace::open(Some(file.clone())).unwrap();
    configure(&mut app, dir.path());
    assert_eq!(app.editor().indent(), Indent::Spaces(4));
    // The picker opens on the current choice and names this file's own style.
    app.run_command(Command::Indentation);
    draw(&mut app, 80, 24);
    key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
    assert!(!dir.path().join("config/settings.conf").exists());
    app.run_command(Command::Indentation);
    draw(&mut app, 80, 24);
    key(&mut app, KeyCode::Down, KeyModifiers::NONE);
    draw(&mut app, 80, 24);
    key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
    assert!(app.choice.is_none());
    assert_eq!(app.editor().indent(), Indent::Tabs);
    key(&mut app, KeyCode::Tab, KeyModifiers::NONE);
    assert!(app.editor().document.text().starts_with("\tdef"));
    let saved = fs::read_to_string(dir.path().join("config/settings.conf")).unwrap();
    assert!(saved.contains("indent=tabs\n"), "{saved}");
    app.finish_state().unwrap();

    crate::app::set_indent_preference(None);
    let mut restarted = Workspace::open(Some(file)).unwrap();
    configure(&mut restarted, dir.path());
    assert_eq!(restarted.editor().indent(), Indent::Tabs);
    restarted.run_command(Command::Indentation);
    draw(&mut restarted, 80, 24);
    key(&mut restarted, KeyCode::Up, KeyModifiers::NONE);
    draw(&mut restarted, 80, 24);
    key(&mut restarted, KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(restarted.editor().indent(), Indent::Spaces(4));
    let saved = fs::read_to_string(dir.path().join("config/settings.conf")).unwrap();
    assert!(saved.contains("indent=auto\n"), "{saved}");
    restarted.finish_state().unwrap();
    crate::app::set_indent_preference(None);
}

fn screen(app: &mut Workspace, width: u16, height: u16) -> String {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal.draw(|frame| app.draw(frame)).unwrap();
    let buffer = terminal.backend().buffer();
    (0..height)
        .map(|y| {
            (0..width)
                .map(|x| buffer[(x, y)].symbol())
                .collect::<String>()
                + "\n"
        })
        .collect()
}

#[test]
fn keys_conf_binds_commands_and_keys_and_the_palette_shows_them() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("config")).unwrap();
    let keys = dir.path().join("config/keys.conf");
    fs::write(
        &keys,
        "# mine\nctrl+j = duplicate\nctrl+d = none\nalt+w = ctrl+a\nctrl+s = find\nctrl+f = save\nalt+q = quit\n",
    )
    .unwrap();
    let before = fs::read(&keys).unwrap();
    let file = dir.path().join("notes.txt");
    fs::write(&file, "one\n").unwrap();
    let mut app = Workspace::open(Some(file.clone())).unwrap();
    configure(&mut app, dir.path());
    let first = screen(&mut app, 80, 24);
    assert!(first.contains("notes.txt "), "{first}");
    // A command by its name; the default key it replaced; a key by a key.
    key(&mut app, KeyCode::Char('j'), KeyModifiers::CONTROL);
    assert_eq!(app.editor().document.text(), "one\none\n");
    key(&mut app, KeyCode::Char('d'), KeyModifiers::CONTROL);
    assert_eq!(app.editor().document.text(), "one\none\n");
    key(&mut app, KeyCode::Char('w'), KeyModifiers::ALT);
    assert_eq!(app.editor().document.selected_text(), "one\none\n");
    // Two keys that swap commands do not chase each other.
    key(&mut app, KeyCode::Char('s'), KeyModifiers::CONTROL);
    assert!(screen(&mut app, 80, 24).contains("Find   "));
    assert_eq!(fs::read_to_string(&file).unwrap(), "one\n");
    key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
    key(&mut app, KeyCode::Char('f'), KeyModifiers::CONTROL);
    assert_eq!(fs::read_to_string(&file).unwrap(), "one\none\n");
    assert!(!app.editor().document.is_dirty());
    // The palette names the user's keys, runs every command whatever its
    // key has become, and types bound letters into its filter.
    key(&mut app, KeyCode::Char('e'), KeyModifiers::CONTROL);
    let palette = screen(&mut app, 80, 30);
    let row = |label: &str| {
        palette
            .lines()
            .find(|line| line.contains(label))
            .unwrap_or_else(|| panic!("{label} in\n{palette}"))
            .to_owned()
    };
    assert!(row("Save document").contains("Ctrl+F"));
    assert!(row("Find in document").contains("Ctrl+S"));
    app.handle_event(Event::Paste("duplicate line or".into()));
    let filtered = screen(&mut app, 80, 30);
    assert!(
        filtered.contains("Ctrl+J") && !filtered.contains("Ctrl+D"),
        "{filtered}"
    );
    key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(app.editor().document.text(), "one\none\none\none\n");
    key(&mut app, KeyCode::Char('z'), KeyModifiers::CONTROL);
    assert!(!app.should_exit);
    key(&mut app, KeyCode::Char('q'), KeyModifiers::ALT);
    assert!(app.should_exit);
    assert_eq!(fs::read(&keys).unwrap(), before);
    app.finish_state().unwrap();
}

#[test]
fn the_help_sheet_says_when_keys_are_no_longer_the_defaults() {
    let launch = |keys: &str| {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("config")).unwrap();
        if !keys.is_empty() {
            fs::write(dir.path().join("config/keys.conf"), keys).unwrap();
        }
        let mut app = Workspace::open(None).unwrap();
        configure(&mut app, dir.path());
        (dir, app)
    };
    for (keys, changed) in [("", false), ("ctrl+j = duplicate\n", true)] {
        let (_dir, mut app) = launch(keys);
        app.run_command(Command::Help);
        assert_eq!(screen(&mut app, 100, 30).contains("default keys"), changed);
        app.finish_state().unwrap();
    }
    // Keys moved with `keys.conf` open the command list from their new place.
    let (_dir, mut app) = launch("alt+p = ctrl+e\nctrl+e = none\n");
    key(&mut app, KeyCode::Char('e'), KeyModifiers::CONTROL);
    assert!(app.palette.is_none());
    key(&mut app, KeyCode::Char('p'), KeyModifiers::ALT);
    assert!(app.palette.is_some());
    app.finish_state().unwrap();
}

#[test]
fn an_empty_page_offers_the_keys_that_lead_in_now() {
    let launch = |keys: &str| {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("config")).unwrap();
        if !keys.is_empty() {
            fs::write(dir.path().join("config/keys.conf"), keys).unwrap();
        }
        let mut app = Workspace::open(None).unwrap();
        configure(&mut app, dir.path());
        (dir, app)
    };
    // Untouched, and with bindings that leave all three keys alone.
    for keys in ["", "ctrl+j = duplicate\n"] {
        let (_dir, mut app) = launch(keys);
        let page = screen(&mut app, 100, 12);
        assert!(
            page.contains("Ctrl+E commands   Ctrl+P open   F1 help"),
            "{keys:?}: {page}"
        );
        app.finish_state().unwrap();
    }
    // Each given another job, and its own moved to another key: the page
    // names the keys that work, not ones that now duplicate a line or find.
    let (_dir, mut app) = launch(
        "alt+p = ctrl+e\nctrl+e = duplicate\nalt+h = help\nf1 = find\nalt+o = open\nctrl+p = none\n",
    );
    let page = screen(&mut app, 100, 12);
    assert!(
        page.contains("Alt+P commands   Alt+O open   Alt+H help"),
        "{page}"
    );
    for old in ["Ctrl+E", "Ctrl+P", "F1"] {
        assert!(!page.contains(old), "{old} in {page}");
    }
    // The keys it names do what it says.
    key(&mut app, KeyCode::Char('p'), KeyModifiers::ALT);
    assert!(app.palette.is_some());
    key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
    key(&mut app, KeyCode::Char('o'), KeyModifiers::ALT);
    assert!(app.files.picker.is_some());
    app.finish_state().unwrap();
    // Taken away with nothing in their place: not offered.
    let (_dir, mut app) = launch("ctrl+e = none\nctrl+p = duplicate\n");
    let page = screen(&mut app, 100, 12);
    assert!(page.contains("Start writing"), "{page}");
    assert!(page.contains("F1 help"), "{page}");
    assert!(
        !page.contains("commands") && !page.contains(" open"),
        "{page}"
    );
    app.finish_state().unwrap();
}

#[test]
fn a_keys_conf_with_mistakes_says_so_and_keeps_its_good_lines() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("config")).unwrap();
    fs::write(
        dir.path().join("config/keys.conf"),
        "ctrl+j = duplicate\nctrl+y = dance\nj = save\n",
    )
    .unwrap();
    let mut app = Workspace::open(None).unwrap();
    configure(&mut app, dir.path());
    let shown = screen(&mut app, 100, 12);
    assert!(
        shown.contains("keys.conf line 2: unknown command \"dance\", and 1 more"),
        "{shown}"
    );
    key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
    app.editor_mut().document.insert("x");
    key(&mut app, KeyCode::Char('j'), KeyModifiers::CONTROL);
    assert_eq!(app.editor().document.text(), "x\nx");
    // The line that failed leaves its key alone: Ctrl+Y still redoes.
    key(&mut app, KeyCode::Char('z'), KeyModifiers::CONTROL);
    key(&mut app, KeyCode::Char('y'), KeyModifiers::CONTROL);
    assert_eq!(app.editor().document.text(), "x\nx");
    app.finish_state().unwrap();

    // A directory or an oversized file in its place is a problem, not a crash.
    let odd = tempfile::tempdir().unwrap();
    fs::create_dir_all(odd.path().join("config/keys.conf")).unwrap();
    let mut app = Workspace::open(None).unwrap();
    configure(&mut app, odd.path());
    assert!(screen(&mut app, 100, 12).contains("Could not read keys.conf · "));
    app.finish_state().unwrap();
}

#[test]
fn bound_keys_stay_out_of_prompts_and_pickers() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("config")).unwrap();
    fs::write(dir.path().join("config/keys.conf"), "ctrl+a = duplicate\n").unwrap();
    let mut app = Workspace::open(None).unwrap();
    configure(&mut app, dir.path());
    app.editor_mut().document.insert("x");
    draw(&mut app, 80, 24);
    // In the palette's filter, Ctrl+A is still the field's select all.
    key(&mut app, KeyCode::Char('e'), KeyModifiers::CONTROL);
    app.handle_event(Event::Paste("zzz".into()));
    key(&mut app, KeyCode::Char('a'), KeyModifiers::CONTROL);
    app.handle_event(Event::Paste("undo".into()));
    assert!(screen(&mut app, 80, 24).contains("Undo edit"));
    assert_eq!(app.editor().document.text(), "x");
    key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
    // In the Save As prompt it does not duplicate a line either.
    key(&mut app, KeyCode::Char('s'), KeyModifiers::CONTROL);
    draw(&mut app, 80, 24);
    key(&mut app, KeyCode::Char('a'), KeyModifiers::CONTROL);
    assert_eq!(app.editor().document.text(), "x");
    key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
    // In the text it is the user's key.
    key(&mut app, KeyCode::Char('a'), KeyModifiers::CONTROL);
    assert_eq!(app.editor().document.text(), "x\nx");
    app.finish_state().unwrap();
}

#[test]
fn a_chosen_tab_width_is_saved_and_restored_on_restart() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = Workspace::open(None).unwrap();
    configure(&mut app, dir.path());
    assert_eq!(pica::editing::tab_width(), 4);
    // The picker opens on the current width; Esc changes nothing.
    app.run_command(Command::TabWidth);
    let shown = screen(&mut app, 80, 24);
    assert!(
        shown.contains("2 columns") && shown.contains("8 columns"),
        "{shown}"
    );
    key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
    assert!(!dir.path().join("config/settings.conf").exists());
    app.run_command(Command::TabWidth);
    draw(&mut app, 80, 24);
    key(&mut app, KeyCode::Down, KeyModifiers::NONE);
    draw(&mut app, 80, 24);
    key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(pica::editing::tab_width(), 8);
    assert!(screen(&mut app, 80, 24).contains("Tab width 8"));
    let saved = fs::read_to_string(dir.path().join("config/settings.conf")).unwrap();
    assert!(saved.contains("tab-width=8\n"), "{saved}");
    app.finish_state().unwrap();

    pica::editing::set_tab_width(4);
    let mut restarted = Workspace::open(None).unwrap();
    configure(&mut restarted, dir.path());
    assert_eq!(pica::editing::tab_width(), 8);
    restarted.finish_state().unwrap();
    pica::editing::set_tab_width(4);
}

#[test]
fn find_case_choice_is_saved_when_toggled_and_restored_on_restart() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = Workspace::open(None).unwrap();
    configure(&mut app, dir.path());
    app.editor_mut().document.insert("Pica pica");
    draw(&mut app, 100, 24);
    key(&mut app, KeyCode::Char('f'), KeyModifiers::CONTROL);
    app.handle_event(Event::Paste("pica".into()));
    draw(&mut app, 100, 24);
    assert!(!dir.path().join("config/settings.conf").exists());
    key(&mut app, KeyCode::Char('c'), KeyModifiers::ALT);
    draw(&mut app, 100, 24);
    let saved = fs::read_to_string(dir.path().join("config/settings.conf")).unwrap();
    assert!(saved.contains("find-case=match\n"), "{saved}");
    assert_eq!(app.editor().document.text(), "Pica pica");
    app.finish_state().unwrap();

    crate::search::set_match_case(false);
    let mut restarted = Workspace::open(None).unwrap();
    configure(&mut restarted, dir.path());
    assert!(crate::search::match_case());
    draw(&mut restarted, 100, 24);
    key(&mut restarted, KeyCode::Char('f'), KeyModifiers::CONTROL);
    key(&mut restarted, KeyCode::Char('c'), KeyModifiers::ALT);
    draw(&mut restarted, 100, 24);
    let saved = fs::read_to_string(dir.path().join("config/settings.conf")).unwrap();
    assert!(saved.contains("find-case=ignore\n"), "{saved}");
    restarted.finish_state().unwrap();
    crate::search::set_match_case(false);
}

#[test]
fn icon_preference_survives_restart_without_changing_source_or_selection() {
    use crate::icons::{self, IconSet};
    let original = icons::current();
    icons::set(IconSet::Plain);
    let dir = tempfile::tempdir().unwrap();
    let mut app = Workspace::open(None).unwrap();
    configure(&mut app, dir.path());
    app.editor_mut().document.insert("# A note\n");
    app.editor_mut().document.select_all();
    let selection = app.editor().document.selection();
    let revision = app.editor().document.revision();
    app.run_command(Command::Icons);
    assert_eq!(icons::current(), IconSet::Nerd);
    assert_eq!(app.editor().document.selection(), selection);
    assert_eq!(app.editor().document.revision(), revision);
    let preference = fs::read_to_string(dir.path().join("config/settings.conf")).unwrap();
    assert!(preference.contains("icons=nerd"));
    icons::set(IconSet::Plain);
    let mut restarted = Workspace::open(None).unwrap();
    configure(&mut restarted, dir.path());
    assert_eq!(icons::current(), IconSet::Nerd);
    restarted.run_command(Command::Icons);
    assert_eq!(icons::current(), IconSet::Plain);
    assert_eq!(app.editor().document.text(), "# A note\n");
    key(&mut app, KeyCode::Char('z'), KeyModifiers::CONTROL);
    assert_eq!(app.editor().document.text(), "");
    app.finish_state().unwrap();
    restarted.finish_state().unwrap();
    icons::set(original);
}

#[test]
fn invisible_or_stale_theme_picker_cannot_accept_and_query_never_edits_source() {
    let original = current_theme();
    let mut app = Workspace::open(None).unwrap();
    app.open_themes();
    app.handle_event(Event::Paste("Nord".into()));
    draw(&mut app, 80, 24);
    app.handle_event(Event::Resize(20, 4));
    key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
    assert!(app.choice.is_some());
    draw(&mut app, 20, 4);
    key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
    assert!(app.choice.is_some());
    key(&mut app, KeyCode::Char('a'), KeyModifiers::CONTROL);
    app.handle_event(Event::Paste("\0\r\n".into()));
    app.handle_event(Event::Resize(80, 24));
    draw(&mut app, 80, 24);
    key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
    assert_eq!(current_theme(), original);
    assert!(!app.editor().document.can_undo());
    assert_eq!(app.editor().document.text(), "");
}

/// The status row of a 100×24 frame.
fn status_row(app: &mut Workspace) -> String {
    let snapshot = crate::simulation::snapshot(app, 100, 24).unwrap();
    snapshot.lines().nth(23).unwrap().to_owned()
}

#[test]
fn a_settings_file_that_cannot_be_read_is_mentioned_plainly_and_leaves_by_itself() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("config")).unwrap();
    fs::write(dir.path().join("config/settings.conf"), "version=2\n").unwrap();
    let mut app = Workspace::open(None).unwrap();
    configure(&mut app, dir.path());
    let row = status_row(&mut app);
    assert!(
        row.contains("  Could not read settings.conf · It was written for a newer pica"),
        "{row}"
    );
    assert!(!app.editor().message_is_a_problem());
    // Typing at once does not hide it; it leaves by itself all the same.
    key(&mut app, KeyCode::Char('x'), KeyModifiers::NONE);
    assert!(status_row(&mut app).contains("Could not read settings.conf"));
    app.editor().age_message(Duration::from_secs(5));
    assert!(app.tick());
    assert!(status_row(&mut app).starts_with("untitled ●"));
    app.finish_state().unwrap();
}

#[test]
fn external_change_checks_run_even_without_persistent_state() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("draft.md");
    fs::write(&file, "before").unwrap();
    let mut app = Workspace::open(Some(file.clone())).unwrap();
    // Written a few seconds ago, so it is whole. The tick loads it into the
    // clean buffer.
    fs::write(&file, "after").unwrap();
    fs::File::options()
        .write(true)
        .open(&file)
        .unwrap()
        .set_modified(std::time::SystemTime::now() - Duration::from_secs(5))
        .unwrap();
    app.last_tick = Instant::now() - Duration::from_secs(2);
    assert!(app.tick());
    assert_eq!(app.editor().document.text(), "after");
    // Reload has nothing more to fetch, and undo still has the old text.
    app.run_command(Command::Reload);
    assert_eq!(app.editor().document.text(), "after");
    key(&mut app, KeyCode::Char('z'), KeyModifiers::CONTROL);
    assert_eq!(app.editor().document.text(), "before");
    assert!(app.editor().document.is_dirty());
    // Now there are edits to lose: a further change waits for a decision.
    fs::write(&file, "later").unwrap();
    app.last_tick = Instant::now() - Duration::from_secs(2);
    assert!(app.tick());
    assert_eq!(app.editor().document.text(), "before");
    assert!(status_row(&mut app).contains("  Changed on disk · Ctrl+E to reload or save as"));
}

#[test]
fn markdown_view_choice_is_remembered_without_forcing_other_files() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = Workspace::open(None).unwrap();
    configure(&mut app, dir.path());
    assert!(app.editor().live);
    // F6 stays a silent alias for the view switch whatever the primary key.
    key(&mut app, KeyCode::F(6), KeyModifiers::NONE);
    draw(&mut app, 80, 24);
    assert!(!app.editor().live);
    let saved = fs::read_to_string(dir.path().join("config/settings.conf")).unwrap();
    assert!(saved.contains("markdown-view=source"), "{saved}");
    app.new_tab();
    assert!(
        !app.editor().live,
        "new Markdown opens in the remembered view"
    );
    let mut restarted = Workspace::open(None).unwrap();
    configure(&mut restarted, dir.path());
    assert!(!restarted.editor().live);
    key(&mut restarted, KeyCode::F(6), KeyModifiers::NONE);
    draw(&mut restarted, 80, 24);
    let saved = fs::read_to_string(dir.path().join("config/settings.conf")).unwrap();
    assert!(saved.contains("markdown-view=live"), "{saved}");
    // Opening without a choice saved never rewrites settings.
    let other = tempfile::tempdir().unwrap();
    let mut fresh = Workspace::open(None).unwrap();
    configure(&mut fresh, other.path());
    draw(&mut fresh, 80, 24);
    assert!(fresh.editor().live);
    assert!(!other.path().join("config/settings.conf").exists());
    app.finish_state().unwrap();
    restarted.finish_state().unwrap();
    fresh.finish_state().unwrap();
}

#[test]
fn word_wrap_choice_applies_to_every_tab_and_survives_restart() {
    let dir = tempfile::tempdir().unwrap();
    let code = dir.path().join("long.rs");
    let line = format!("fn main() {{ {}}}", "call(); ".repeat(30));
    fs::write(&code, format!("{line}\nfn next() {{}}\n")).unwrap();
    let notes = dir.path().join("notes.md");
    fs::write(&notes, format!("# Notes\n\n{}\n", "prose ".repeat(60))).unwrap();
    let launch = |paths: &[&PathBuf]| {
        let items = paths
            .iter()
            .map(|path| Launch::Path((*path).clone(), None))
            .collect();
        Workspace::launch(items).unwrap()
    };
    let saved = || fs::read_to_string(dir.path().join("config/settings.conf")).unwrap();
    let mut app = launch(&[&code, &notes]);
    configure(&mut app, dir.path());
    draw(&mut app, 100, 24);
    assert!(app.editor().projection.row_count() > 3, "long lines wrap");
    assert!(!dir.path().join("config/settings.conf").exists());

    // Alt+Z turns wrap off: one row for each line, and the choice is saved.
    key(&mut app, KeyCode::Char('z'), KeyModifiers::ALT);
    assert!(status_row(&mut app).contains("   Word wrap off  "));
    assert!(app.editor().unwrapped());
    assert_eq!(app.editor().projection.row_count(), 3);
    assert!(saved().contains("wrap=off\n"), "{}", saved());
    // The notice goes with the next key, like any other.
    key(&mut app, KeyCode::Down, KeyModifiers::NONE);
    assert!(!status_row(&mut app).contains("Word wrap"));

    // It holds for the other tab. Rendered Markdown wraps regardless, and
    // its source view does not.
    key(&mut app, KeyCode::Char('.'), KeyModifiers::ALT);
    draw(&mut app, 100, 24);
    assert!(app.editor().is_markdown() && app.editor().live_view());
    assert!(!app.editor().unwrapped());
    assert!(app.editor().projection.row_count() > 4);
    key(&mut app, KeyCode::Char('r'), KeyModifiers::CONTROL);
    draw(&mut app, 100, 24);
    assert!(app.editor().unwrapped());
    assert_eq!(app.editor().projection.row_count(), 4);
    key(&mut app, KeyCode::Char('r'), KeyModifiers::CONTROL);
    draw(&mut app, 100, 24);

    // The palette lists the command with its key and runs the same toggle;
    // in the live view the notice says where wrap applies.
    for (on, notice) in [
        (true, "Word wrap on"),
        (false, "Word wrap off · the live view always wraps"),
    ] {
        key(&mut app, KeyCode::Char('e'), KeyModifiers::CONTROL);
        app.handle_event(Event::Paste("word wrap".into()));
        let listed = crate::simulation::snapshot(&mut app, 100, 24).unwrap();
        assert!(listed.contains("Toggle word wrap"), "{listed}");
        assert!(listed.contains("Alt+Z"), "{listed}");
        key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        assert!(app.palette.is_none());
        let status = status_row(&mut app);
        assert!(status.contains(notice), "{status}");
        let value = if on { "wrap=on\n" } else { "wrap=off\n" };
        assert!(saved().contains(value), "{}", saved());
    }
    assert_eq!(
        fs::read_to_string(&code).unwrap(),
        format!("{line}\nfn next() {{}}\n")
    );
    app.finish_state().unwrap();

    // A later session starts unwrapped.
    let mut restarted = launch(&[&code]);
    configure(&mut restarted, dir.path());
    draw(&mut restarted, 100, 24);
    assert!(restarted.editor().unwrapped());
    assert_eq!(restarted.editor().projection.row_count(), 3);
    // A tab opened afterwards follows it too.
    restarted.open_path(notes.clone()).unwrap();
    key(&mut restarted, KeyCode::Char('r'), KeyModifiers::CONTROL);
    draw(&mut restarted, 100, 24);
    assert!(restarted.editor().unwrapped());
    restarted.finish_state().unwrap();

    // `--no-wrap` outlasts a remembered "on" for one launch, unsaved.
    let other = tempfile::tempdir().unwrap();
    let mut flagged = launch(&[&code]);
    configure(&mut flagged, other.path());
    flagged.set_wrap(false);
    draw(&mut flagged, 100, 24);
    assert!(flagged.editor().unwrapped());
    assert!(!other.path().join("config/settings.conf").exists());
    flagged.finish_state().unwrap();
}
