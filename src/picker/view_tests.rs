use super::*;
use ratatui::{Terminal, backend::TestBackend, style::Modifier};
use std::{
    fs,
    time::{Duration, SystemTime},
};

/// A project whose files were all last written days ago.
fn project(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for (path, text) in files {
        put(dir.path(), path, text, 3 * 24 * 60);
    }
    dir
}

fn put(root: &Path, path: &str, text: &str, minutes_ago: u64) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, text).unwrap();
    let file = fs::File::options().write(true).open(path).unwrap();
    file.set_modified(SystemTime::now() - Duration::from_secs(minutes_ago * 60))
        .unwrap();
}

fn small() -> tempfile::TempDir {
    project(&[
        ("README.md", "# Read me\n"),
        (
            "src/clipboard.rs",
            "// Copies through OSC 52.\nfn copy() {}\n",
        ),
        (
            "src/app.rs",
            "fn main() {\n    // osc 52 is sent here, and osc 52 again\n}\n",
        ),
        ("docs/keys.md", "Nothing here.\n"),
    ])
}

struct Bench {
    picker: Picker,
    clipboard: Clipboard,
}

fn root(dir: &tempfile::TempDir) -> PathBuf {
    fs::canonicalize(dir.path()).unwrap()
}

fn open(dir: &tempfile::TempDir, mode: Mode, memory: &mut Memory) -> Bench {
    let root = root(dir);
    let mut picker = Picker::open(mode, root.clone(), root, None, None, memory);
    picker.settle();
    Bench {
        picker,
        clipboard: Clipboard::internal(),
    }
}

impl Bench {
    fn press(&mut self, code: KeyCode, modifiers: KeyModifiers) -> Action {
        let event = Event::Key(KeyEvent::new(code, modifiers));
        self.picker.handle(event, &mut self.clipboard)
    }

    fn key(&mut self, code: KeyCode) -> Action {
        self.press(code, KeyModifiers::NONE)
    }

    fn control(&mut self, c: char) -> Action {
        self.press(KeyCode::Char(c), KeyModifiers::CONTROL)
    }

    fn type_text(&mut self, text: &str) {
        for c in text.chars() {
            assert!(matches!(self.key(KeyCode::Char(c)), Action::None));
        }
        self.picker.settle();
    }

    fn ask(&mut self, text: &str) {
        self.control('a');
        self.key(KeyCode::Backspace);
        self.type_text(text);
    }

    fn pointer(&mut self, kind: MouseEventKind, column: u16, row: u16) -> Action {
        let mouse = crossterm::event::MouseEvent {
            kind,
            column,
            row,
            modifiers: KeyModifiers::NONE,
        };
        self.picker.handle(Event::Mouse(mouse), &mut self.clipboard)
    }

    fn click(&mut self, column: u16, row: u16) -> Action {
        self.pointer(MouseEventKind::Down(MouseButton::Left), column, row)
    }

    fn draw(&mut self, width: u16, height: u16) -> Terminal<TestBackend> {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal
            .draw(|frame| {
                self.picker.draw(frame, None, true);
            })
            .unwrap();
        terminal
    }

    fn screen(&mut self, width: u16, height: u16) -> Vec<String> {
        let terminal = self.draw(width, height);
        let buffer = terminal.backend().buffer();
        (0..height)
            .map(|y| {
                let row: String = (0..width).map(|x| buffer[(x, y)].symbol()).collect();
                row.trim_end().to_owned()
            })
            .collect()
    }

    /// The names listed, without their folders.
    fn listed(&mut self) -> Vec<String> {
        self.screen(80, 24)[2..22]
            .iter()
            .filter_map(|row| row.trim_start_matches('▌').split_whitespace().next())
            .map(str::to_owned)
            .collect()
    }
}

fn opened(action: Action) -> (PathBuf, Spot) {
    match action {
        Action::Open(path, spot) => (path, spot),
        _ => panic!("nothing opened"),
    }
}

#[test]
fn three_sloppy_letters_and_enter_open_the_file() {
    let dir = small();
    let mut bench = open(&dir, Mode::Files, &mut Memory::default());
    let screen = bench.screen(80, 12);
    assert!(screen[0].starts_with("› Go to file"), "{screen:?}");
    assert!(screen[0].ends_with("4   files  text"), "{screen:?}");
    assert_eq!(screen[2], "▌ README.md");
    assert_eq!(screen[4], "  app.rs  src");
    bench.type_text("cpb");
    let screen = bench.screen(80, 12);
    assert!(screen[0].starts_with("› cpb"), "{screen:?}");
    assert!(screen[0].contains("1 of 4"), "{screen:?}");
    assert_eq!(screen[2], "▌ clipboard.rs  src");
    assert_eq!(screen[3], "");
    assert_eq!(
        opened(bench.key(KeyCode::Enter)),
        (root(&dir).join("src/clipboard.rs"), Spot::Start)
    );
    bench.ask("zzz");
    assert_eq!(bench.screen(80, 12)[2], "  No file matches");
    assert!(matches!(bench.key(KeyCode::Enter), Action::None));
    assert!(matches!(bench.key(KeyCode::Esc), Action::Close));
}

#[test]
fn what_just_changed_leads_with_its_age_and_the_letters_matched_are_marked() {
    let dir = small();
    put(dir.path(), "docs/keys.md", "Now.\n", 7);
    let mut bench = open(&dir, Mode::Files, &mut Memory::default());
    let row = &bench.screen(80, 12)[2];
    assert!(
        row.starts_with("▌ keys.md  docs") && row.ends_with("7m"),
        "{row}"
    );
    bench.ask("app");
    let terminal = bench.draw(80, 12);
    let bold = |x: u16| {
        let cell = &terminal.backend().buffer()[(x, 2)];
        (cell.symbol().to_owned(), cell.fg)
    };
    // The selected name is bold all through; the match has its own color.
    assert_eq!(bold(2).0 + &bold(3).0 + &bold(4).0, "app");
    assert_eq!(bold(2).1, bold(4).1);
    assert_ne!(bold(4).1, bold(5).1);
}

#[test]
fn files_nobody_opened_yet_are_listed_by_their_last_change() {
    // Copied here all at once days ago: their times say nothing.
    let dir = small();
    let start = ["README.md", "keys.md", "app.rs", "clipboard.rs"];
    let mut memory = Memory::default();
    assert_eq!(open(&dir, Mode::Files, &mut memory).listed(), start);
    // Worked on since, one a day.
    let day = 24 * 60;
    put(dir.path(), "src/clipboard.rs", "osc 52", 2 * day + 5);
    put(dir.path(), "docs/keys.md", "osc 52", day + 5);
    put(dir.path(), "Cargo.lock", "osc 52", day + 9);
    // The two that are left were written in the same moment, and a lock file
    // is nobody's work.
    let listed = [
        "keys.md",
        "clipboard.rs",
        "README.md",
        "app.rs",
        "Cargo.lock",
    ];
    let mut bench = open(&dir, Mode::Files, &mut Memory::default());
    assert_eq!(bench.listed(), listed);
    // Only a change of the last day says how long ago it was.
    assert_eq!(bench.screen(80, 12)[2], "▌ keys.md  docs");
    // Text is found file by file as they lie in their folders.
    bench.key(KeyCode::Tab);
    bench.type_text("osc 52");
    let files: Vec<_> = [2, 5, 8, 11]
        .map(|row| bench.screen(80, 20)[row].clone())
        .into();
    assert!(files[0].starts_with("  Cargo.lock"), "{files:?}");
    assert!(files[1].starts_with("  keys.md  docs"), "{files:?}");
    assert!(files[3].starts_with("  clipboard.rs  src"), "{files:?}");
}

#[test]
fn a_line_number_after_the_name_goes_to_that_line() {
    for (text, parts) in [
        ("app.rs", ("app.rs", None)),
        ("app.rs:", ("app.rs", None)),
        ("app.rs:12", ("app.rs", Some((12, 1)))),
        ("app.rs:12:", ("app.rs", Some((12, 1)))),
        ("app.rs:12:5", ("app.rs", Some((12, 5)))),
        ("app.rs:0", ("app.rs", None)),
        ("app.rs:12:5 ", ("app.rs", Some((12, 5)))),
        (":12", (":12", None)),
        ("a:b", ("a:b", None)),
        ("a:99999999999999999999", ("a", None)),
    ] {
        assert_eq!(place(text), parts, "{text}");
    }
    let dir = small();
    let mut bench = open(&dir, Mode::Files, &mut Memory::default());
    // As a compiler prints it, with the rest of its line.
    let pasted = Event::Paste("src/app.rs:2:8\n  | more\n".into());
    bench.picker.handle(pasted, &mut bench.clipboard);
    assert_eq!(
        opened(bench.key(KeyCode::Enter)),
        (root(&dir).join("src/app.rs"), Spot::At(2, 8))
    );
}

#[test]
fn text_mode_groups_hits_by_file_and_enter_opens_at_the_match() {
    let dir = small();
    let mut memory = Memory::default();
    let mut bench = open(&dir, Mode::Files, &mut memory);
    bench.type_text("osc 52");
    bench.key(KeyCode::Tab);
    bench.picker.settle();
    let screen = bench.screen(80, 12);
    assert!(screen[0].starts_with("› osc 52"), "{screen:?}");
    assert!(screen[0].contains("3 in 2 files"), "{screen:?}");
    assert!(screen[2].starts_with("  app.rs  src") && screen[2].ends_with('2'));
    assert_eq!(
        screen[3],
        "▌     2  // osc 52 is sent here, and osc 52 again"
    );
    assert_eq!(screen[4], "");
    assert!(screen[5].starts_with("  clipboard.rs  src"), "{screen:?}");
    assert_eq!(screen[6], "      1  // Copies through OSC 52.");
    // Only lines can be selected.
    bench.key(KeyCode::Up);
    assert!(bench.screen(80, 12)[3].starts_with('▌'));
    bench.key(KeyCode::Down);
    assert!(bench.screen(80, 12)[6].starts_with('▌'));
    let app = root(&dir).join("src/app.rs");
    let clipboard = root(&dir).join("src/clipboard.rs");
    let at = |line| Spot::Match(line, "osc 52".to_owned());
    assert_eq!(opened(bench.key(KeyCode::Enter)), (clipboard, at(1)));
    // Clicking a file's name opens it at its first hit.
    assert_eq!(opened(bench.click(5, 2)), (app, at(2)));
    assert!(matches!(bench.click(5, 4), Action::None));
    bench.ask("OSC 52");
    assert!(bench.screen(80, 12)[0].contains("1 in 1 file "));
    bench.ask("nowhere at all");
    assert_eq!(bench.screen(80, 12)[2], "  Nothing found");

    // Opened again, the search is where it was left.
    bench.ask("osc 52");
    bench.key(KeyCode::Down);
    memory.keep(bench.picker);
    let mut bench = open(&dir, Mode::Text, &mut memory);
    let screen = bench.screen(80, 12);
    assert!(screen[0].starts_with("› osc 52"), "{screen:?}");
    assert!(screen[6].starts_with("▌     1  // Copies"), "{screen:?}");

    // Tab goes back to files and keeps the query; the next search for text
    // begins with the last one, selected.
    bench.ask("app");
    bench.key(KeyCode::BackTab);
    assert_eq!(bench.listed(), ["app.rs"]);
    bench.key(KeyCode::Tab);
    memory.keep(bench.picker);
    let mut bench = open(&dir, Mode::Text, &mut memory);
    assert!(bench.screen(80, 12)[0].starts_with("› app"));
    bench.type_text("52");
    assert!(bench.screen(80, 12)[0].starts_with("› 52 "));
}

#[test]
fn text_is_looked_for_in_the_project_after_a_folder_was_listed() {
    let dir = small();
    let mut bench = open(&dir, Mode::Files, &mut Memory::default());
    // The folder is still being read when the search begins.
    let pasted = Event::Paste("./docs/".into());
    bench.picker.handle(pasted, &mut bench.clipboard);
    bench.key(KeyCode::Tab);
    bench.ask("osc 52");
    std::thread::sleep(Duration::from_millis(50));
    bench.picker.settle();
    let screen = bench.screen(120, 12);
    assert!(screen[3].starts_with("▌     2  "), "{screen:?}");
    assert_eq!(screen[11], root(&dir).to_str().unwrap());
    let (path, _) = opened(bench.key(KeyCode::Enter));
    assert_eq!(path, root(&dir).join("src/app.rs"));
}

#[test]
fn a_newer_list_of_files_keeps_the_line_selected() {
    let dir = small();
    let mut bench = open(&dir, Mode::Text, &mut Memory::default());
    bench.type_text("osc 52");
    bench.key(KeyCode::Down);
    assert!(bench.screen(80, 12)[6].starts_with("▌     1  // Copies"));
    // Somebody writes files while the list from last time is shown.
    put(dir.path(), "src/a.rs", "// OSC 52 as well\n", 1);
    bench.picker.newer = Some(Listing::whole(root(&dir), Default::default()));
    bench.picker.settle();
    let screen = bench.screen(80, 14);
    assert!(screen[2].starts_with("  a.rs  src"), "{screen:?}");
    assert!(screen[9].starts_with("▌     1  // Copies"), "{screen:?}");
    // Whoever has not chosen a line stays at the first.
    bench.ask("osc 52");
    put(dir.path(), "src/b.rs", "// OSC 52 too\n", 0);
    bench.picker.newer = Some(Listing::whole(root(&dir), Default::default()));
    bench.picker.settle();
    let screen = bench.screen(80, 14);
    assert!(screen[2].starts_with("  b.rs  src"), "{screen:?}");
    assert!(
        screen[3].starts_with("▌     1  // OSC 52 too"),
        "{screen:?}"
    );
}

#[test]
fn a_text_search_that_takes_long_says_so_until_it_ends() {
    let dir = small();
    let mut bench = open(&dir, Mode::Text, &mut Memory::default());
    // The files are still being listed, and none has come yet.
    let listing = std::mem::replace(
        &mut bench.picker.listing,
        Listing::start(root(&dir), Default::default()),
    );
    bench.picker.text.forget_files();
    bench.picker.query.insert("osc 52");
    bench.picker.search();
    assert_eq!(bench.screen(80, 12)[2], "");
    std::thread::sleep(Duration::from_millis(500));
    assert!(bench.picker.text.tick().0);
    let screen = bench.screen(80, 12);
    assert_eq!(screen[2], "  Searching…");
    assert!(!screen[0].contains(" in "), "{screen:?}");
    bench.picker.listing = listing;
    bench.picker.text.feed(&bench.picker.listing);
    bench.picker.settle();
    assert!(bench.screen(80, 12)[0].contains("3 in 2 files"));
}

#[test]
fn a_query_that_is_a_path_lists_that_folder() {
    let dir = small();
    put(dir.path(), "docs/deep/a.md", "", 9999);
    put(dir.path(), ".gitignore", "secret\n", 9999);
    put(dir.path(), "secret", "", 9999);
    let mut bench = open(&dir, Mode::Files, &mut Memory::default());
    bench.type_text("./");
    // Folders first, and ignored files too: this is how to reach them.
    let everything = ["docs/", "src/", "README.md", "secret", ".gitignore"];
    assert_eq!(bench.listed(), everything);
    bench.type_text("do");
    assert_eq!(bench.listed(), ["docs/"]);
    // Enter and a slash both go into the folder.
    assert!(matches!(bench.key(KeyCode::Enter), Action::None));
    bench.picker.settle();
    assert!(bench.screen(80, 24)[0].starts_with("› ./docs/ "));
    assert_eq!(bench.listed(), ["deep/", "keys.md"]);
    let place = root(&dir).join("docs");
    assert_eq!(bench.screen(120, 24)[23], place.to_str().unwrap());
    bench.type_text("de/");
    assert!(bench.screen(80, 24)[0].starts_with("› ./docs/deep/ "));
    assert_eq!(bench.listed(), ["a.md"]);
    let (path, _) = opened(bench.key(KeyCode::Enter));
    assert!(path.ends_with("docs/deep/a.md"));
    // From another folder, by its whole path and an exact name.
    let other = project(&[("notes.txt", ""), ("notes.txt.old", "")]);
    let whole = root(&other).join("notes.txt");
    bench.ask(whole.to_str().unwrap());
    assert_eq!(opened(bench.key(KeyCode::Enter)).0, whole);
    // What is not there is said, and nothing opens.
    bench.ask("./nothing/");
    bench.type_text("x");
    let screen = bench.screen(80, 24);
    assert!(
        screen[23].to_lowercase().contains("no such file"),
        "{screen:?}"
    );
    bench.ask("./missing");
    assert!(matches!(bench.key(KeyCode::Enter), Action::None));
    assert!(
        bench.screen(80, 24)[23]
            .to_lowercase()
            .contains("no such file")
    );
}

#[test]
fn enter_pressed_before_the_files_are_here_opens_the_right_one_when_they_are() {
    let dir = small();
    let mut bench = open(&dir, Mode::Files, &mut Memory::default());
    let path = root(&dir).join("src/app.rs");
    let paste = |bench: &mut Bench| {
        bench.control('a');
        let pasted = Event::Paste(path.to_str().unwrap().into());
        bench.picker.handle(pasted, &mut bench.clipboard);
        // The folder has not been looked at before the next tick.
        assert!(matches!(bench.key(KeyCode::Enter), Action::None));
    };
    paste(&mut bench);
    let start = Instant::now();
    let action = loop {
        bench.picker.tick();
        match bench.picker.due() {
            Action::None => assert!(start.elapsed() < Duration::from_secs(10)),
            action => break action,
        }
    };
    assert_eq!(opened(action).0, path);
    // So does Enter while the project is still being listed.
    let mut bench = open(&dir, Mode::Files, &mut Memory::default());
    bench.picker.listing = Listing::start(root(&dir), Default::default());
    bench.picker.query.insert("app");
    bench.picker.search();
    assert!(matches!(bench.key(KeyCode::Enter), Action::None));
    bench.picker.settle();
    assert_eq!(opened(bench.picker.due()).0, path);
    // Any other key takes it back.
    bench.ask("x");
    paste(&mut bench);
    bench.key(KeyCode::Left);
    bench.picker.settle();
    assert!(matches!(bench.picker.due(), Action::None));
}

#[test]
fn the_list_from_last_time_shows_at_once_and_the_new_one_keeps_the_choice() {
    let dir = small();
    let mut memory = Memory::default();
    let bench = open(&dir, Mode::Files, &mut memory);
    memory.keep(bench.picker);
    let known = memory.known.take().unwrap();
    assert_eq!((known.files.len(), known.complete()), (4, true));
    put(dir.path(), "a/first.md", "", 9999);
    fs::remove_file(dir.path().join("README.md")).unwrap();
    // As if the disk were slow: the old list, with a new one on its way.
    let mut bench = open(&dir, Mode::Files, &mut memory);
    let root = root(&dir);
    bench.picker.listing = known;
    bench.picker.search();
    bench.picker.newer = Some(Listing::whole(root, Default::default()));
    bench.key(KeyCode::Down);
    bench.key(KeyCode::Down);
    let chosen = bench.picker.target().unwrap().0;
    bench.picker.settle();
    assert!(bench.picker.newer.is_none());
    assert_eq!(bench.picker.target().unwrap().0, chosen);
    assert_eq!(
        bench.listed(),
        ["keys.md", "app.rs", "clipboard.rs", "first.md"]
    );
    // Another project does not show this one's files.
    memory.keep(bench.picker);
    let other = project(&[("other.txt", "")]);
    assert_eq!(
        open(&other, Mode::Files, &mut memory).listed(),
        ["other.txt"]
    );
}

#[test]
fn a_wide_window_previews_and_a_narrow_one_does_not() {
    let dir = small();
    // More matches than a narrow window has columns for the number of.
    put(dir.path(), "many.txt", &"osc 52 ".repeat(1200), 10);
    let mut bench = open(&dir, Mode::Files, &mut Memory::default());
    bench.type_text("clip");
    let wide = bench.screen(100, 12);
    assert!(
        wide[2].contains("│") && wide[2].contains("// Copies through"),
        "{wide:?}"
    );
    let narrow = bench.screen(80, 12);
    assert!(!narrow.concat().contains("│") && !narrow.concat().contains("Copies"));
    // No size is too small to draw.
    for text in ["", "./", "osc 52"] {
        bench.ask(text);
        for mode in [Mode::Files, Mode::Text] {
            bench.picker.switch(mode);
            bench.picker.settle();
            for (width, height) in (0..45).flat_map(|w| (0..12).map(move |h| (w, h))) {
                bench.draw(width, height);
            }
        }
        bench.picker.switch(Mode::Files);
    }
}

#[test]
fn the_mouse_opens_switches_and_scrolls_the_side_it_is_over() {
    let names: Vec<String> = (10..60).map(|index| format!("file{index}.txt")).collect();
    let long: String = (1..200).map(|line| format!("line {line}\n")).collect();
    let files: Vec<(&str, &str)> = names
        .iter()
        .map(|name| (name.as_str(), long.as_str()))
        .collect();
    let dir = project(&files);
    let mut bench = open(&dir, Mode::Files, &mut Memory::default());
    bench.screen(120, 20);
    let (path, _) = opened(bench.click(6, 4));
    assert!(path.ends_with("file12.txt"));
    // The wheel moves the list and keeps the selection in sight.
    bench.pointer(MouseEventKind::ScrollDown, 6, 5);
    bench.pointer(MouseEventKind::ScrollDown, 6, 5);
    bench.picker.settle();
    let screen = bench.screen(120, 20);
    assert!(screen[2].starts_with("▌ file16.txt"), "{screen:?}");
    // Over the preview it moves that.
    assert!(screen[2].contains("line 1"), "{screen:?}");
    bench.pointer(MouseEventKind::ScrollDown, 80, 5);
    let screen = bench.screen(120, 20);
    assert!(screen[2].starts_with("▌ file16.txt"), "{screen:?}");
    assert!(screen[2].contains("line 4"), "{screen:?}");
    bench.press(KeyCode::Up, KeyModifiers::SHIFT);
    assert!(bench.screen(120, 20)[2].contains("line 3"));
    // The words at the top right switch.
    let row = &bench.screen(120, 20)[0];
    let text = row.chars().collect::<Vec<_>>().len() as u16 - 2;
    bench.click(text, 0);
    assert_eq!(bench.picker.mode, Mode::Text);
    bench.click(text - 6, 0);
    assert_eq!(bench.picker.mode, Mode::Files);
    // In the query a click places the caret.
    bench.type_text("file");
    bench.screen(120, 20);
    bench.click(4, 0);
    bench.type_text("x");
    assert_eq!(bench.picker.query.text(), "fixle");
}

#[test]
fn the_query_is_an_ordinary_field_and_other_keys_move_in_the_list() {
    let dir = small();
    let mut bench = open(&dir, Mode::Files, &mut Memory::default());
    bench.type_text("one two");
    bench.press(KeyCode::Left, KeyModifiers::ALT);
    bench.press(KeyCode::Char('g'), KeyModifiers::ALT);
    bench.control('g');
    assert_eq!(bench.picker.query.text(), "one two");
    bench.press(KeyCode::Backspace, KeyModifiers::CONTROL);
    assert_eq!(bench.picker.query.text(), "two");
    bench.control('z');
    assert_eq!(bench.picker.query.text(), "one two");
    bench.control('a');
    bench.control('c');
    assert!(bench.picker.note.as_ref().unwrap().starts_with("Copied"));
    bench.key(KeyCode::End);
    bench.control('v');
    assert_eq!(bench.picker.query.text(), "one twoone two");
    assert!(bench.picker.note.is_none());
    bench.control('u');
    assert_eq!(bench.picker.query.text(), "");
    bench.key(KeyCode::Down);
    assert_eq!(bench.picker.selected, 1);
    bench.control('p');
    assert_eq!(bench.picker.selected, 2);
    bench.key(KeyCode::PageDown);
    assert_eq!(bench.picker.selected, 3);
    bench.press(KeyCode::Home, KeyModifiers::CONTROL);
    assert_eq!(bench.picker.selected, 0);
    let both = KeyModifiers::CONTROL | KeyModifiers::SHIFT;
    bench.press(KeyCode::Char('f'), both);
    assert_eq!(bench.picker.mode, Mode::Text);
    bench.control('o');
    assert_eq!(bench.picker.mode, Mode::Files);
    // What closes every list closes this one, and nothing else does.
    assert!(matches!(bench.control('w'), Action::Close));
    assert!(matches!(bench.control('e'), Action::None));
}

#[cfg(unix)]
#[test]
fn a_hostile_name_is_shown_as_symbols_and_still_opens() {
    let name = "a\x1b[2J\u{202e}\nb.txt";
    let dir = project(&[(name, "x"), ("界/界.txt", "x")]);
    let mut bench = open(&dir, Mode::Files, &mut Memory::default());
    let terminal = bench.draw(30, 8);
    for cell in terminal.backend().buffer().content() {
        assert!(!cell.symbol().chars().any(char::is_control));
        assert!(!cell.symbol().contains('\u{202e}'));
        assert!(!cell.modifier.contains(Modifier::REVERSED));
    }
    bench.ask("2Jb");
    assert_eq!(opened(bench.key(KeyCode::Enter)).0, root(&dir).join(name));
    bench.ask("界");
    assert!(bench.screen(30, 8)[2].contains("界 .txt"));
}
