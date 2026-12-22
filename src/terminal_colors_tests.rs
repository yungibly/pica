use super::*;
use crossterm::event::KeyEvent;

const ANSWER: &str =
    "\x1b]4;4;rgb:8282/aaaa/ffff\x07\x1b]11;rgb:1616/1818/1d1d\x07\x1b]10;rgb:d5d5/d9d9/e0e0\x07";

fn key(code: KeyCode, modifiers: KeyModifiers) -> Event {
    Event::Key(KeyEvent::new(code, modifiers))
}

/// The events Crossterm makes of bytes that arrive together.
fn events(bytes: &str) -> Vec<Event> {
    let mut events = Vec::new();
    let mut chars = bytes.chars().peekable();
    while let Some(c) = chars.next() {
        events.push(match c {
            '\x1b' => match chars.next_if(|next| *next != '\x1b') {
                Some(next) => key(KeyCode::Char(next), KeyModifiers::ALT),
                None => key(KeyCode::Esc, KeyModifiers::NONE),
            },
            '\x07' => key(KeyCode::Char('g'), KeyModifiers::CONTROL),
            c if c.is_ascii_uppercase() => key(KeyCode::Char(c), KeyModifiers::SHIFT),
            c => key(KeyCode::Char(c), KeyModifiers::NONE),
        });
    }
    events
}

/// What the terminal is, the last of its answers.
const NAME: &str = "\x1b[?62;22c";

/// The events Crossterm makes of a `piece` it reads at once. A sequence like
/// `NAME` it keeps to itself, and what it has of one stays in `rest`.
fn read(rest: &mut String, piece: &str) -> Vec<Event> {
    let mut found = Vec::new();
    for c in piece.chars() {
        rest.push(c);
        if rest.starts_with("\x1b[") {
            if c.is_ascii_alphabetic() {
                rest.clear();
            }
        } else if rest != "\x1b" {
            found.extend(events(&std::mem::take(rest)));
        }
    }
    if rest == "\x1b" {
        found.extend(events(&std::mem::take(rest)));
    }
    found
}

/// `Colors` and `Tally` as the terminal's loop uses them.
struct Loop {
    colors: Colors,
    tally: Tally,
    rest: String,
}

impl Loop {
    fn asked(now: Instant) -> Self {
        Self {
            colors: asked(now),
            tally: Tally::default(),
            rest: String::new(),
        }
    }

    fn give(&mut self, piece: &str, now: Instant) -> Vec<Event> {
        let mut passed = self.colors.expire(now);
        self.tally.taken(piece.len());
        for event in read(&mut self.rest, piece) {
            let events = self.colors.take(event.clone(), now);
            self.tally.handed(&event, !events.is_empty());
            passed.extend(events);
        }
        if self.tally.kept() {
            self.colors.named();
        }
        passed
    }
}

fn asked(now: Instant) -> Colors {
    let mut colors = Colors::new(|_| Some("xterm-256color".into()));
    assert!(colors.question(false, now).is_some());
    colors
}

fn feed(colors: &mut Colors, bytes: &str, now: Instant) -> Vec<Event> {
    events(bytes)
        .into_iter()
        .flat_map(|event| colors.take(event, now))
        .collect()
}

fn expected() -> Report {
    let mut palette = [None; 16];
    palette[4] = Some([0x82, 0xaa, 0xff]);
    Report {
        foreground: [0xd5, 0xd9, 0xe0],
        background: [0x16, 0x18, 0x1d],
        palette,
    }
}

#[test]
fn answers_are_read_and_never_passed_on() {
    let now = Instant::now();
    for answer in [
        ANSWER.to_owned(),
        // Ended by ESC \ instead of BEL.
        ANSWER.replace('\x07', "\x1b\\"),
        ANSWER.replace("8282/aaaa/ffff", "82/AA/FF"),
        ANSWER.replace("rgb:1616/1818/1d1d", "rgba:1616/1818/1d1d/ffff"),
    ] {
        let mut colors = asked(now);
        assert_eq!(feed(&mut colors, &answer, now), [], "{answer:?}");
        assert_eq!(colors.report(), Some(expected()), "{answer:?}");
        assert_eq!(colors.report(), None);
        // From the last answer on everything is the user's.
        colors.named();
        assert_eq!(feed(&mut colors, ANSWER, now), events(ANSWER));
    }
}

#[test]
fn answers_in_two_pieces_leave_no_text_behind() {
    let start = Instant::now();
    for answer in [ANSWER.to_owned(), ANSWER.replace('\x07', "\x1b\\")] {
        for split in 1..answer.len() {
            for gap in [1, 90, 290, 400, 900] {
                let mut colors = asked(start);
                let mut passed = feed(&mut colors, &answer[..split], start);
                let later = start + Duration::from_millis(gap);
                passed.extend(colors.expire(later));
                passed.extend(feed(&mut colors, &answer[split..], later));
                // The first Esc or Alt+] cannot be told from a key press, so
                // it is not held for long. Once an answer has come, no gap
                // makes a key of the next one.
                if gap < 300 || split > 2 {
                    assert_eq!(passed, [], "{split} {gap}");
                } else {
                    assert_eq!(passed, events(&answer[..split]), "{split} {gap}");
                }
                assert_eq!(colors.report(), Some(expected()), "{split} {gap}");
            }
        }
    }
}

#[test]
fn the_terminals_name_ends_the_waiting_and_is_never_passed_on() {
    let start = Instant::now();
    let escape = events("\x1b");
    for colors in ["", ANSWER] {
        let answer = format!("{colors}{NAME}");
        for split in 0..answer.len() {
            for gap in [1, 90, 290, 900] {
                let mut input = Loop::asked(start);
                let later = start + Duration::from_millis(gap);
                let mut passed = input.give(&answer[..split], start);
                passed.extend(input.give(&answer[split..], later));
                let pressed = gap >= 300 && (split == 1 || split == 2 && !colors.is_empty());
                let expected = if pressed {
                    events(&answer[..split])
                } else {
                    Vec::new()
                };
                assert_eq!(passed, expected, "{colors:?} {split} {gap}");
                // Nothing is waited for, and Esc is a key at once.
                assert!(!input.colors.expected(later), "{colors:?} {split} {gap}");
                assert!(!input.colors.awaited(later));
                assert_eq!(input.give("\x1b", later), escape);
                assert_eq!(input.colors.report().is_some(), !colors.is_empty());
            }
        }
    }
}

#[test]
fn colors_that_come_after_the_name_are_still_no_typing() {
    let start = Instant::now();
    let mut input = Loop::asked(start);
    assert_eq!(input.give(NAME, start), []);
    assert!(!input.colors.awaited(start));
    let late = start + Duration::from_secs(5);
    assert_eq!(input.give(ANSWER, late), []);
    assert_eq!(input.colors.report(), Some(expected()));
    // Nor is a name that comes when nobody waits for it any longer.
    for split in 0..NAME.len() {
        let mut input = Loop::asked(start);
        let mut passed = input.give(&NAME[..split], late);
        passed.extend(input.give(&NAME[split..], late));
        // Its first byte alone is the Esc key by then.
        assert_eq!(passed, events(&NAME[..usize::from(split == 1)]), "{split}");
    }
}

#[test]
fn only_what_crossterm_keeps_counts_as_the_name() {
    let now = Instant::now();
    let typed = "hé]1";
    for (before, after, named) in [
        ("", "", false),
        (typed, "", false),
        (typed, typed, true),
        (ANSWER, "", false),
    ] {
        let mut input = Loop::asked(now);
        input.give(before, now);
        assert!(input.colors.expected(now), "{before:?}");
        if named {
            input.give(&format!("{NAME}{after}"), now);
        }
        assert_eq!(input.colors.expected(now), !named, "{before:?}");
    }
    // A key of unknown length proves nothing, a new window size changes
    // nothing, and the next look starts afresh.
    let mut tally = Tally::default();
    tally.taken(3 + NAME.len());
    tally.handed(&key(KeyCode::Up, KeyModifiers::NONE), true);
    assert!(!tally.kept());
    tally.taken(NAME.len());
    tally.handed(&Event::Resize(80, 24), true);
    assert!(tally.kept());
    assert!(!tally.kept());
}

#[test]
fn a_bracket_typed_after_esc_is_not_taken_for_the_name() {
    let now = Instant::now();
    for typed in ["[", "[x", "[1", "[?x", "[[", "x"] {
        let mut colors = asked(now);
        let mut passed = feed(&mut colors, "\x1b", now);
        passed.extend(feed(&mut colors, typed, now));
        passed.extend(colors.expire(now + GAP));
        let mut keys = events("\x1b");
        keys.extend(events(typed));
        if typed.starts_with("[?") {
            // That far, nothing but the answer looks like it.
            keys.drain(..3);
        }
        assert_eq!(passed, keys, "{typed:?}");
    }
}

#[test]
fn typing_before_between_and_after_answers_keeps_every_key_in_order() {
    let now = Instant::now();
    let mut colors = asked(now);
    let parts: Vec<&str> = ANSWER.split_inclusive('\x07').collect();
    let mut passed = feed(&mut colors, "one ", now);
    for (answer, typed) in parts.iter().zip(["]1", "two\x07", "\x1b]12;"]) {
        passed.extend(feed(&mut colors, answer, now));
        passed.extend(feed(&mut colors, typed, now));
    }
    let mut typed = events("one ");
    typed.extend(events("]1"));
    typed.extend(events("two\x07"));
    typed.extend(events("\x1b]12;"));
    assert_eq!(passed, typed);
}

#[test]
fn keys_that_only_resemble_an_answer_come_through_unchanged() {
    let now = Instant::now();
    for typed in [
        "\x1b]",
        "\x1b]x",
        "\x1b]1x",
        "\x1b]12",
        "\x1b]\x1b]",
        "]11;rgb:",
        "\x1b\x1b",
        "\x1b\\\x07",
    ] {
        let mut colors = asked(now);
        let mut passed = feed(&mut colors, typed, now);
        // Whatever is still held follows shortly.
        let wait = colors.patience(Duration::from_secs(9), now);
        assert!(
            wait <= ESCAPE || wait == Duration::from_secs(9),
            "{typed:?}"
        );
        passed.extend(colors.expire(now + ESCAPE));
        assert_eq!(passed, events(typed), "{typed:?}");
    }
}

#[test]
fn an_answer_may_come_byte_by_byte() {
    for answer in [ANSWER.to_owned(), ANSWER.replace('\x07', "\x1b\\")] {
        for gap in [1, 30, 290] {
            let mut now = Instant::now();
            let mut colors = asked(now);
            for byte in 0..answer.len() {
                now += Duration::from_millis(gap);
                assert_eq!(colors.expire(now), []);
                assert_eq!(feed(&mut colors, &answer[byte..=byte], now), []);
            }
            assert_eq!(colors.report(), Some(expected()), "{gap}");
        }
    }
}

#[test]
fn the_page_is_held_back_from_colors_for_half_a_second_at_most() {
    let mut colors = Colors::new(|name| (name == "TERM").then(|| "xterm-256color".into()));
    let start = Instant::now();
    let after = |millis| start + Duration::from_millis(millis);
    assert!(colors.awaited(start), "it is about to ask");
    colors.question(false, start);
    assert!(colors.awaited(after(499)));
    assert!(!colors.awaited(after(500)));
    feed(&mut colors, "\x1b]11;rgb:1616/1818/1d1d\x07", after(400));
    assert!(colors.awaited(after(800)), "the rest is on its way");
    feed(&mut colors, "\x1b]10;rgb:d5d5/d9d9/e0e0\x07", after(810));
    assert!(!colors.awaited(after(811)));
    let deaf = Colors::new(|name| (name == "TERM").then(|| "linux".into()));
    assert!(!deaf.awaited(start));
}

#[test]
fn the_esc_key_waits_only_while_an_answer_may_come() {
    let start = Instant::now();
    let escape = events("\x1b");
    // Nothing follows it: it is the key, a moment later.
    let mut colors = asked(start);
    assert_eq!(feed(&mut colors, "\x1b", start), []);
    assert_eq!(colors.patience(GAP, start), ESCAPE);
    assert_eq!(colors.expire(start + ESCAPE), escape);
    // Another key settles it at once.
    assert_eq!(feed(&mut colors, "\x1b", start), []);
    let next = key(KeyCode::Enter, KeyModifiers::NONE);
    let passed = colors.take(next.clone(), start);
    assert_eq!(passed, [escape[0].clone(), next]);
    // Not held for a terminal that has not answered by now, nor for one that
    // has given every answer.
    assert_eq!(feed(&mut colors, "\x1b", start + SOON), escape);
    let mut colors = asked(start);
    feed(&mut colors, ANSWER, start);
    assert_eq!(feed(&mut colors, "\x1b", start), []);
    assert_eq!(colors.expire(start + GAP), escape);
    colors.named();
    assert_eq!(feed(&mut colors, "\x1b", start), escape);
}

#[test]
fn an_answer_cut_short_is_dropped_and_the_next_key_is_not() {
    let start = Instant::now();
    let mut colors = asked(start);
    assert_eq!(feed(&mut colors, "\x1b]11;rgb:16", start), []);
    let enter = key(KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(colors.take(enter.clone(), start), [enter]);
    assert_eq!(feed(&mut colors, "abc", start), events("abc"));
    // Left hanging, it is forgotten after a moment.
    assert_eq!(feed(&mut colors, "\x1b]11;rgb:16", start), []);
    assert_eq!(colors.expire(start + GAP), []);
    assert_eq!(feed(&mut colors, "abc", start + GAP), events("abc"));
    // An Esc that did not end it was a key.
    assert_eq!(feed(&mut colors, "\x1b]11;rgb:16", start), []);
    let mut passed = Vec::new();
    for event in [
        key(KeyCode::Esc, KeyModifiers::NONE),
        key(KeyCode::Char('q'), KeyModifiers::NONE),
    ] {
        passed.extend(colors.take(event, start));
    }
    assert_eq!(
        passed,
        [
            key(KeyCode::Esc, KeyModifiers::NONE),
            key(KeyCode::Char('q'), KeyModifiers::NONE)
        ]
    );
    // A window resize may fall inside an answer.
    let resize = Event::Resize(80, 24);
    assert_eq!(feed(&mut colors, "\x1b]10;rgb:ff", start), []);
    assert_eq!(colors.take(resize.clone(), start), [resize]);
    assert_eq!(feed(&mut colors, "/ff/ff\x07", start), []);
}

#[test]
fn the_question_is_asked_once_and_again_only_after_a_long_pause() {
    let start = Instant::now();
    let later = start + AGAIN + Duration::from_secs(1);
    let mut colors = asked(start);
    assert!(colors.expected(start));
    assert!(!colors.expected(start + SOON));
    // Unanswered, it is not repeated.
    assert_eq!(colors.question(true, later), None);
    feed(&mut colors, ANSWER, start);
    colors.named();
    assert!(!colors.expected(start));
    assert_eq!(colors.question(true, start), None);
    assert_eq!(colors.question(false, later), None);
    assert!(colors.question(true, later).is_some());
    for term in ["", "linux", "dumb", "xterm-16color", "vt220"] {
        let mut colors = Colors::new(|name| (name == "TERM").then(|| term.into()));
        assert_eq!(colors.question(false, start), None);
        assert_eq!(feed(&mut colors, "\x1b]1", start), events("\x1b]1"));
    }
}

#[test]
fn a_terminal_without_a_palette_still_reports_its_page() {
    let now = Instant::now();
    let mut colors = asked(now);
    let answer = "\x1b]11;rgb:f/f/f\x07\x1b]10;rgb:000/000/000\x07";
    assert_eq!(feed(&mut colors, answer, now), []);
    let report = colors.report().unwrap();
    assert_eq!(report.background, [255; 3]);
    assert_eq!(report.foreground, [0; 3]);
    assert_eq!(report.palette, [None; 16]);
    // Nonsense is no report.
    let mut colors = asked(now);
    let answer = "\x1b]11;rgb:zz\x07\x1b]10;rgb:0/0/0\x07";
    let passed = feed(&mut colors, answer, now);
    assert!(!passed.is_empty());
    assert_eq!(colors.report(), None);
}

#[test]
fn a_late_look_at_the_input_still_reads_what_is_there() {
    let start = Instant::now();
    let mut colors = asked(start);
    assert_eq!(feed(&mut colors, "\x1b]1", start), []);
    // However long the last frame took, input is looked for once more.
    let wait = colors.patience(Duration::from_millis(200), start + GAP * 3);
    assert_eq!(wait, Duration::from_millis(1));
    let quiet = asked(start);
    assert_eq!(quiet.patience(Duration::ZERO, start), wait);
    let rest = "1;rgb:0/0/0\x07\x1b]10;rgb:f/f/f\x07";
    assert_eq!(feed(&mut colors, rest, start + GAP * 3), []);
    assert!(colors.report().is_some());
}

#[test]
fn truecolor_needs_a_sign() {
    let detect = |pairs: &[(&str, &str)]| {
        let pairs: Vec<(String, String)> = pairs
            .iter()
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect();
        truecolor(|name| {
            pairs
                .iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.clone())
        })
    };
    assert!(!detect(&[("TERM", "xterm-256color")]));
    assert!(!detect(&[("TERM_PROGRAM", "Apple_Terminal")]));
    assert!(detect(&[("COLORTERM", "truecolor")]));
    assert!(detect(&[("TERM", "xterm-ghostty")]));
    assert!(detect(&[("LC_TERMINAL", "iTerm2")]));
    assert!(detect(&[("TMUX", "/tmp/tmux")]));
}
