use super::*;
use crate::theme::{Theme, set_theme};
use ratatui::{Terminal, backend::TestBackend};
use std::fs;

/// Tick until the file asked for is there.
fn settle(preview: &mut Preview) {
    let start = Instant::now();
    while preview.pending() {
        preview.tick();
        assert!(start.elapsed() < Duration::from_secs(20), "never read");
        thread::sleep(Duration::from_millis(1));
    }
}

/// Make the file on screen look unchecked for a while, and wait for the check.
fn recheck(preview: &mut Preview) -> bool {
    preview.reader.asked = Instant::now().checked_sub(RECHECK).unwrap();
    let mut changed = preview.tick();
    let start = Instant::now();
    while preview.reader.waiting.is_some() {
        changed |= preview.tick();
        assert!(start.elapsed() < Duration::from_secs(20), "never checked");
        thread::sleep(Duration::from_millis(1));
    }
    changed
}

fn paint(preview: &mut Preview, width: u16, height: u16) -> Buffer {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal
        .draw(|frame| preview.draw(frame, frame.area()))
        .unwrap();
    terminal.backend().buffer().clone()
}

fn rows(buffer: &Buffer) -> Vec<String> {
    let area = buffer.area;
    (0..area.height)
        .map(|y| {
            let mut row = String::new();
            let mut x = 0;
            while x < area.width {
                let symbol = buffer[(x, y)].symbol();
                row.push_str(symbol);
                x += symbol.width().max(1) as u16;
            }
            row.trim_end().to_owned()
        })
        .collect()
}

fn screen(preview: &mut Preview, width: u16, height: u16) -> Vec<String> {
    settle(preview);
    rows(&paint(preview, width, height))
}

struct Folder(tempfile::TempDir);

impl Folder {
    fn new() -> Self {
        Self(tempfile::tempdir().unwrap())
    }

    fn file(&self, name: &str, content: impl AsRef<[u8]>) -> PathBuf {
        let path = self.0.path().join(name);
        fs::write(&path, content).unwrap();
        path
    }
}

fn numbered(lines: usize) -> String {
    (1..=lines).map(|line| format!("line {line}\n")).collect()
}

#[test]
fn a_file_starts_at_the_top_and_a_match_in_the_middle() {
    let folder = Folder::new();
    let path = folder.file("a.txt", numbered(100));
    let mut preview = Preview::new();
    preview.show(&path, None, "");
    assert_eq!(
        screen(&mut preview, 40, 3),
        ["   1  line 1", "   2  line 2", "   3  line 3"]
    );
    preview.show(&path, Some(50), "50");
    let shown = screen(&mut preview, 40, 5);
    assert_eq!(shown[0], "  48  line 48");
    assert_eq!(shown[2], "  50  line 50");
    // Near either end the page stays full.
    preview.show(&path, Some(1), "");
    assert_eq!(screen(&mut preview, 40, 5)[0], "   1  line 1");
    preview.show(&path, Some(100), "");
    let shown = screen(&mut preview, 40, 5);
    assert_eq!(
        (&*shown[0], &*shown[4]),
        ("  96  line 96", " 100  line 100")
    );
    // A line the file no longer has is its last one.
    preview.show(&path, Some(5000), "");
    assert_eq!(screen(&mut preview, 40, 5)[4], " 100  line 100");
}

#[test]
fn the_matched_line_and_every_match_stand_out() {
    set_theme(Theme::Dark);
    let folder = Folder::new();
    let path = folder.file(
        "a.rs",
        "// Osc one\nfn osc() { osc() }\nlet x = 1; // OSC\n",
    );
    let mut preview = Preview::new();
    preview.show(&path, Some(2), "osc");
    settle(&mut preview);
    let buffer = paint(&mut preview, 40, 5);
    let colors = palette();
    let marked = |color| -> String {
        (0..3)
            .flat_map(|y| (0..40).map(move |x| (x, y)))
            .filter(|at| buffer[*at].bg == color)
            .map(|at| buffer[at].symbol().to_owned())
            .collect()
    };
    assert_eq!(marked(colors.search_active), "oscosc");
    assert_eq!(marked(colors.search), "OscOSC");
    // The surface runs the full width; the lines around it have none.
    assert_eq!(buffer[(0, 1)].bg, colors.cursorline);
    assert_eq!(buffer[(39, 1)].bg, colors.cursorline);
    assert_eq!(buffer[(39, 0)].bg, colors.background);
    // Syntax colors everywhere else.
    assert_eq!(buffer[(6, 0)].fg, colors.syntax.comment);
    assert_eq!(buffer[(6, 1)].fg, colors.syntax.keyword);
    // A new query on the same line marks other words and does not move.
    preview.show(&path, Some(2), "fn");
    let buffer = paint(&mut preview, 40, 5);
    assert_eq!(buffer[(6, 1)].bg, colors.search_active);
    assert_eq!(buffer[(9, 1)].bg, colors.cursorline);
    set_theme(Theme::Terminal);
}

#[test]
fn colors_are_right_far_into_a_file_that_opened_a_comment_at_the_top() {
    let folder = Folder::new();
    let mut source = String::from("/*\n");
    source.push_str(&"let a = 1;\n".repeat(20_000));
    source.push_str("*/\nlet b = 2;\n");
    let path = folder.file("a.rs", &source);
    let mut preview = Preview::new();
    for (line, color) in [
        (15_000, palette().syntax.comment),
        (20_003, palette().syntax.keyword),
    ] {
        preview.show(&path, Some(line), "");
        settle(&mut preview);
        let buffer = paint(&mut preview, 40, 1);
        assert_eq!(buffer[(7, 0)].symbol(), "l", "line {line}");
        assert_eq!(buffer[(7, 0)].fg, color, "line {line}");
    }
}

#[test]
fn it_scrolls_and_stops_at_both_ends() {
    let folder = Folder::new();
    let path = folder.file("a.txt", numbered(20));
    let mut preview = Preview::new();
    preview.show(&path, Some(10), "");
    assert_eq!(screen(&mut preview, 40, 4)[0], "   8  line 8");
    preview.scroll(3);
    assert_eq!(screen(&mut preview, 40, 4)[0], "  11  line 11");
    // The query changes in place; another line starts over.
    preview.show(&path, Some(10), "line");
    assert_eq!(screen(&mut preview, 40, 4)[0], "  11  line 11");
    preview.scroll(1000);
    assert_eq!(screen(&mut preview, 40, 4)[3], "  20  line 20");
    preview.scroll(-1);
    assert_eq!(screen(&mut preview, 40, 4)[3], "  19  line 19");
    preview.scroll(isize::MIN);
    assert_eq!(screen(&mut preview, 40, 4)[0], "   1  line 1");
    preview.show(&path, Some(15), "line");
    assert_eq!(screen(&mut preview, 40, 4)[2], "  15  line 15");
}

#[test]
fn prose_wraps_at_words_and_code_keeps_its_shape() {
    let folder = Folder::new();
    let text = "one two three four five six seven\nend\n";
    let mut preview = Preview::new();
    preview.show(&folder.file("a.md", text), None, "");
    assert_eq!(
        screen(&mut preview, 22, 5),
        [
            "   1  one two three",
            "      four five six",
            "      seven",
            "   2  end",
            ""
        ]
    );
    preview.scroll(1);
    assert_eq!(screen(&mut preview, 22, 3)[0], "      four five six");
    // Another width finds its place again.
    assert_eq!(screen(&mut preview, 60, 3)[1], "   2  end");
    preview.show(&folder.file("a.rs", text), None, "");
    assert_eq!(
        screen(&mut preview, 22, 3),
        ["   1  one two three fo", "   2  end", ""]
    );
}

#[test]
fn a_match_beyond_the_edge_is_brought_into_view() {
    let folder = Folder::new();
    let line = format!(
        "let x = \"{}needle{}\";",
        "ab ".repeat(100),
        " cd".repeat(100)
    );
    let mut preview = Preview::new();
    let path = folder.file("a.rs", format!("fn main() {{\n{line}\n}}\n"));
    preview.show(&path, Some(2), "needle");
    let shown = screen(&mut preview, 40, 3);
    // Only that line gives way; the ones around it stay readable.
    assert_eq!(shown[0], "   1  fn main() {");
    assert_eq!(shown[1], "   2  …ab ab ab needle cd cd cd cd cd cd");
    assert_eq!(shown[2], "   3  }");
    // The whole match shows even when only its end was cut off.
    let path = folder.file("b.rs", format!("{}needle\n", "x".repeat(30)));
    preview.show(&path, Some(1), "needle");
    // Nothing follows it, so the text before it fills the row.
    assert_eq!(
        screen(&mut preview, 40, 1)[0],
        format!("   1  …{}needle", "x".repeat(27))
    );
    let path = folder.file("c.rs", format!("{}needle\n", "x".repeat(28)));
    preview.show(&path, Some(1), "needle");
    assert_eq!(
        screen(&mut preview, 40, 1)[0],
        format!("   1  {}needle", "x".repeat(28))
    );
}

#[test]
fn endless_lines_cost_no_more_than_short_ones() {
    let folder = Folder::new();
    let half = "var a=1;".repeat(100_000);
    let mut preview = Preview::new();
    for name in ["app.min.js", "one-line", "one-line.md"] {
        let path = folder.file(name, format!("{half}NEEDLE{half}"));
        preview.show(&path, Some(1), "NEEDLE");
        settle(&mut preview);
        let spent = crate::cpu_time::spent(|| {
            for _ in 0..20 {
                let shown = rows(&paint(&mut preview, 120, 40)).concat();
                assert!(shown.contains("NEEDLE"), "{name}");
                preview.scroll(1);
            }
        });
        assert!(spent < Duration::from_secs(4), "{name} took {spent:?}");
    }
}

#[test]
fn what_cannot_be_shown_is_said_in_a_few_words() {
    let folder = Folder::new();
    let huge = folder.file("huge.txt", "");
    fs::File::options()
        .write(true)
        .open(&huge)
        .unwrap()
        .set_len(peek::MAX_BYTES as u64 + 1)
        .unwrap();
    let mut late = vec![b'a'; 20_000];
    late.push(0);
    let mut preview = Preview::new();
    for (path, expected) in [
        (folder.file("empty", ""), "Empty file"),
        (folder.file("a.png", b"\x89PNG\0\0"), "Binary file"),
        (folder.file("late", late), "Binary file"),
        (folder.file("latin", b"caf\xe9"), "Not UTF-8 text"),
        (huge, "Too large to open"),
        (folder.0.path().join("gone"), "No longer there"),
        (folder.0.path().to_owned(), "Folder"),
    ] {
        preview.show(&path, Some(3), "a");
        let shown = screen(&mut preview, 40, 7);
        assert_eq!(shown[2].trim(), expected);
        assert_eq!(shown.concat().trim(), expected);
        // Checking it again changes nothing on screen.
        assert!(!recheck(&mut preview), "{expected}");
    }
}

#[cfg(unix)]
#[test]
fn pipes_and_unreadable_files_never_hold_anything_up() {
    use std::os::unix::fs::PermissionsExt;
    let folder = Folder::new();
    let pipe = folder.0.path().join("pipe");
    let name = std::ffi::CString::new(pipe.to_str().unwrap()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
    let mut preview = Preview::new();
    preview.show(&pipe, None, "");
    assert!(screen(&mut preview, 40, 5)[1].contains("Not an ordinary file"));
    let secret = folder.file("secret", "text");
    fs::set_permissions(&secret, fs::Permissions::from_mode(0o000)).unwrap();
    // Root reads it regardless.
    if fs::read(&secret).is_err() {
        preview.show(&secret, None, "");
        assert!(screen(&mut preview, 40, 5)[1].contains("No permission to read it"));
    }
}

#[test]
fn control_and_direction_characters_are_shown_and_never_sent() {
    let folder = Folder::new();
    let path = folder.file(
        "a.txt",
        format!(
            "\u{feff}\u{1b}[31mred\u{7}\n\u{202e}evil\u{2066}\n\ttab\u{200b}\ne\u{301}界👩🏽‍💻\na{}b\rlone\r\ndos\n",
            "\u{301}".repeat(1_000)
        ),
    );
    let mut preview = Preview::new();
    preview.show(&path, Some(3), "red");
    let shown = screen(&mut preview, 40, 8);
    assert_eq!(
        shown,
        [
            "   1  ␛[31mred␇",
            "   2  �evil�",
            "   3      tab◌",
            "   4  e\u{301}界👩🏽‍💻",
            "   5  �b",
            "   6  lone",
            "   7  dos",
            "",
        ]
    );
}

#[test]
fn no_size_or_scroll_draws_outside_its_area() {
    let folder = Folder::new();
    let text = "界面 wide 👩🏽‍💻 words\tand tabs\n\n".repeat(40);
    let mut preview = Preview::new();
    for name in ["a.md", "a.rs"] {
        let path = folder.file(name, &text);
        for line in [None, Some(1), Some(41), Some(80)] {
            preview.show(&path, line, "words");
            settle(&mut preview);
            for width in 0..34 {
                for height in 0..5 {
                    preview.scroll(isize::from(width as i16) - 15);
                    let mut terminal = Terminal::new(TestBackend::new(44, 9)).unwrap();
                    let area = Rect::new(4, 2, width, height);
                    terminal
                        .draw(|frame| {
                            let whole = frame.area();
                            for at in whole.positions() {
                                frame.buffer_mut()[at].set_symbol("#");
                            }
                            preview.draw(frame, area);
                        })
                        .unwrap();
                    let buffer = terminal.backend().buffer();
                    for at in buffer.area.positions() {
                        assert_eq!(
                            buffer[at].symbol() == "#",
                            !area.contains(at),
                            "{name} {line:?} {area:?} at {at:?}"
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn a_changed_file_is_read_again_where_it_was() {
    let folder = Folder::new();
    let path = folder.file("a.txt", numbered(50));
    let mut preview = Preview::new();
    preview.show(&path, None, "");
    preview.scroll(9);
    assert_eq!(screen(&mut preview, 40, 3)[0], "  10  line 10");
    assert!(!recheck(&mut preview), "nothing changed");
    folder.file("a.txt", numbered(50).replace("line", "row"));
    assert!(recheck(&mut preview));
    assert_eq!(screen(&mut preview, 40, 3)[0], "  10  row 10");
    folder.file("a.txt", "short\n");
    assert!(recheck(&mut preview));
    assert_eq!(screen(&mut preview, 40, 3)[0], "   1  short");
    fs::remove_file(&path).unwrap();
    assert!(recheck(&mut preview));
    assert_eq!(screen(&mut preview, 40, 3)[0].trim(), "No longer there");
}

#[test]
fn moving_quickly_reads_what_was_asked_for_last_and_keeps_a_few() {
    let folder = Folder::new();
    let paths: Vec<_> = (0..60)
        .map(|index| folder.file(&format!("{index}.txt"), format!("file {index}\n")))
        .collect();
    let mut preview = Preview::new();
    preview.show(&paths[0], None, "");
    assert_eq!(screen(&mut preview, 40, 2)[0], "   1  file 0");
    for path in &paths[1..] {
        preview.show(path, None, "");
        // Until the new file is there, the last one stays in place.
        assert!(rows(&paint(&mut preview, 40, 2))[0].starts_with("   1  file"));
    }
    assert_eq!(screen(&mut preview, 40, 2)[0], "   1  file 59");
    for path in &paths {
        preview.show(path, None, "");
        settle(&mut preview);
        paint(&mut preview, 40, 2);
    }
    assert_eq!(preview.kept.len(), KEPT_FILES);
    // A file looked at a moment ago is there without waiting.
    preview.show(&paths[55], None, "");
    assert!(!preview.busy());
    assert_eq!(rows(&paint(&mut preview, 40, 2))[0], "   1  file 55");
    preview.clear();
    assert_eq!(rows(&paint(&mut preview, 40, 2)).concat(), "");
}

#[test]
fn large_files_do_not_pile_up() {
    let folder = Folder::new();
    let mut preview = Preview::new();
    for index in 0..8 {
        let path = folder.file(&format!("{index}.txt"), "x\n".repeat(1_500_000));
        preview.show(&path, None, "");
        settle(&mut preview);
        paint(&mut preview, 40, 2);
    }
    let bytes: usize = preview.kept.iter().map(Kept::bytes).sum();
    assert!(bytes <= KEPT_BYTES, "{bytes}");
    assert!(!preview.kept.is_empty());
}

#[test]
fn a_thread_that_hangs_is_left_behind() {
    let folder = Folder::new();
    let path = folder.file("a.txt", "here\n");
    let mut preview = Preview::new();
    // A slot nobody empties stands for a read that never returns.
    preview.reader.slot = Some(Arc::new(Slot::default()));
    preview.show(&path, None, "");
    preview.tick();
    assert!(preview.busy());
    preview.since = Instant::now().checked_sub(PATIENCE).unwrap();
    assert!(preview.tick());
    assert_eq!(rows(&paint(&mut preview, 40, 4))[1].trim(), "Reading…");
    preview.reader.asked = Instant::now().checked_sub(STUCK).unwrap();
    assert_eq!(screen(&mut preview, 40, 2)[0], "   1  here");
}
