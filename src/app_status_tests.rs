use super::*;
use ratatui::{Terminal, backend::TestBackend, style::Color};

fn draw(app: &mut App, width: u16, height: u16) -> Terminal<TestBackend> {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal.draw(|frame| app.draw(frame)).unwrap();
    terminal
}

/// The bottom line, from edge to edge.
fn line(app: &mut App, width: u16) -> String {
    let terminal = draw(app, width, 24);
    let buffer = terminal.backend().buffer();
    let mut text = String::new();
    let mut x = 0;
    while x < width {
        let symbol = buffer[(x, 23)].symbol();
        text.push_str(symbol);
        x += (UnicodeWidthStr::width(symbol) as u16).max(1);
    }
    text
}

fn press(app: &mut App, code: KeyCode, modifiers: KeyModifiers) {
    app.handle_event(Event::Key(KeyEvent::new(code, modifiers)));
}

#[test]
fn an_idle_line_holds_the_name_and_the_position() {
    let mut app = App::new("one\n界e\u{301}".into(), None, true);
    app.document.set_caret(app.document.text().len()).unwrap();
    assert_eq!(line(&mut app, 40), format!("untitled{}2:3", " ".repeat(29)));
    // It says the same in source view, over a selection, and with icons on.
    press(&mut app, KeyCode::F(6), KeyModifiers::NONE);
    app.document
        .set_selection(Selection { anchor: 0, head: 3 })
        .unwrap();
    crate::icons::set(crate::icons::IconSet::Nerd);
    let nerd = line(&mut app, 40);
    crate::icons::set(crate::icons::IconSet::Plain);
    assert_eq!(nerd, format!("untitled{}1:4", " ".repeat(29)));
    press(&mut app, KeyCode::Right, KeyModifiers::NONE);
    press(&mut app, KeyCode::Char('x'), KeyModifiers::NONE);
    assert!(line(&mut app, 40).starts_with("untitled ●  "));
}

#[test]
fn unusual_line_endings_and_a_byte_order_mark_are_named() {
    for (text, fact) in [
        ("one\r\ntwo", "CRLF   1:1"),
        ("one\rtwo", "CR   1:1"),
        ("\u{feff}one", "BOM   1:1"),
        ("\u{feff}one\r\n", "CRLF  BOM   1:1"),
        ("one\ntwo", "untitled"),
    ] {
        let mut app = App::new(text.into(), None, false);
        let shown = line(&mut app, 60);
        assert!(shown.contains(fact), "{text:?}: {shown}");
        assert!(!shown.contains("UTF-8") && !shown.contains("LF ") || fact.contains("LF"));
        // The mark is not a column of the first line.
        press(&mut app, KeyCode::Home, KeyModifiers::NONE);
        assert!(line(&mut app, 60).ends_with("1:1"), "{text:?}");
        press(&mut app, KeyCode::Right, KeyModifiers::NONE);
        assert!(line(&mut app, 60).ends_with("1:2"), "{text:?}");
        press(&mut app, KeyCode::Home, KeyModifiers::NONE);
        // The position outlasts the facts, and the name outlasts both.
        assert!(line(&mut app, 14).starts_with("untitled"));
        assert!(line(&mut app, 14).ends_with("1:1"));
        assert_eq!(line(&mut app, 9), "untitled ");
        assert_eq!(line(&mut app, 5), "unti…");
    }
}

#[test]
fn the_line_is_quiet_ink_on_the_page_in_every_theme() {
    let before = theme::current_theme();
    for theme in [
        Theme::Terminal,
        Theme::Dark,
        Theme::Light,
        Theme::from_name("Dracula").unwrap(),
        Theme::from_name("Nord").unwrap(),
    ] {
        let mut app = App::new("one two three".into(), None, true);
        app.set_theme(theme);
        let colors = theme.palette();
        let terminal = draw(&mut app, 100, 24);
        let buffer = terminal.backend().buffer();
        for x in 0..100 {
            let cell = &buffer[(x, 23)];
            assert_eq!(cell.bg, colors.background, "{theme:?} {x}");
            assert!(!cell.modifier.contains(Modifier::REVERSED));
        }
        assert_eq!(buffer[(0, 23)].fg, colors.muted);
        assert_eq!(buffer[(99, 23)].fg, colors.muted);
        // News is plain text. Only a problem has a color, and no bar.
        app.inform("Copied");
        let terminal = draw(&mut app, 100, 24);
        let cell = &terminal.backend().buffer()[(11, 23)];
        assert_eq!((cell.symbol(), cell.fg), ("C", colors.foreground));
        app.problem("Could not save");
        let terminal = draw(&mut app, 100, 24);
        let buffer = terminal.backend().buffer();
        assert_eq!(buffer[(11, 23)].fg, colors.warning);
        assert_eq!(buffer[(0, 23)].fg, colors.muted);
        assert!((0..100).all(|x| buffer[(x, 23)].bg == colors.background));
    }
    theme::set_theme(before);
}

#[test]
fn a_message_sits_beside_the_name_and_outlasts_what_does_not_fit() {
    let mut app = App::new("one two three".into(), None, true);
    app.inform("Saved");
    assert_eq!(
        line(&mut app, 40),
        format!("untitled   Saved{}1:1", " ".repeat(21))
    );
    // The position gives way first, then the name, then the message's end.
    app.inform("n".repeat(27));
    assert_eq!(
        line(&mut app, 40),
        format!("untitled   {}  ", "n".repeat(27))
    );
    app.inform("n".repeat(35));
    assert_eq!(line(&mut app, 40), format!("{}     ", "n".repeat(35)));
    app.inform("n".repeat(80));
    assert_eq!(line(&mut app, 40), format!("{}…", "n".repeat(39)));
    for width in 1..60 {
        line(&mut app, width);
    }
}

#[test]
fn a_wide_name_is_cut_on_a_whole_character() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("界界界界界界.md");
    std::fs::write(&path, "text").unwrap();
    let mut app = App::open(Some(path)).unwrap();
    assert!(line(&mut app, 30).starts_with("界界界界界界.md"));
    assert_eq!(line(&mut app, 8), "界界界… ");
    press(&mut app, KeyCode::Char('x'), KeyModifiers::NONE);
    assert_eq!(line(&mut app, 8), "界界… ● ");
    let _ = Color::Reset;
}
