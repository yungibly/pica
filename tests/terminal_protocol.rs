//! Real executable/PTY regression tests. These inspect protocol bytes and saved
//! source, not a second screen renderer or synthetic Crossterm KeyEvents.
#![cfg(unix)]

use std::{
    fs::{self, File},
    io::{self, Read, Write},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

const ENTER: &[u8] = b"\x1b[?1049h";
const PUSH: &[u8] = b"\x1b[>1u";
const POP: &[u8] = b"\x1b[<1u";
const LEAVE: &[u8] = b"\x1b[?1049l";
const SAVE: &[u8] = b"\x1b[115;5u";
const CLOSE: &[u8] = b"\x1b[119;5u";
const QUIT: &[u8] = b"\x1b[113;5u";
const EXITED: &[u8] = b"PICA_EXIT=0";
/// The question what terminal this is, and an answer.
const NAME: &[u8] = b"\x1b[c";
const NAMED: &[u8] = b"\x1b[?62;22c";
/// The question how it is, and the usual answer.
const STATUS: &[u8] = b"\x1b[5n";
const WELL: &[u8] = b"\x1b[0n";

fn count(bytes: &[u8], sequence: &[u8]) -> usize {
    bytes
        .windows(sequence.len())
        .filter(|part| *part == sequence)
        .count()
}

fn position(bytes: &[u8], sequence: &[u8]) -> usize {
    bytes
        .windows(sequence.len())
        .position(|part| part == sequence)
        .unwrap_or_else(|| panic!("Missing {sequence:?} in {bytes:?}"))
}

fn termios(file: &File) -> libc::termios {
    let mut result = std::mem::MaybeUninit::uninit();
    assert_eq!(
        unsafe { libc::tcgetattr(file.as_raw_fd(), result.as_mut_ptr()) },
        0,
        "tcgetattr: {}",
        io::Error::last_os_error()
    );
    unsafe { result.assume_init() }
}

struct Session {
    child: Child,
    master: File,
    slave: File,
    original_termios: libc::termios,
    transcript: Vec<u8>,
    /// Whether to say what terminal this is and how it is when asked, as
    /// nearly every one does.
    talks: bool,
    /// How often it said each.
    said: [usize; 2],
    fixture: PathBuf,
    _directory: Option<tempfile::TempDir>,
}

/// Keeps the session leader alive after the editor exits: macOS revokes its
/// PTY when the leader exits, preventing a termios restoration check. This
/// noninteractive shell does not configure terminal modes. It only waits for
/// the child and for our final newline acknowledging the check. Its own
/// SIGTERM is caught, so one sent to the group ends the editor.
const WAITING_LEADER: &str = r#"trap : TERM
"$@"
editor_status=$?
printf '\nPICA_EXIT=%s\n' "$editor_status"
IFS= read -r release_line
exit "$editor_status""#;

/// Keeps every copy away from the clipboard of the machine that runs the tests.
fn over_ssh(command: &mut Command) {
    command.env("SSH_CONNECTION", "terminal-protocol-test");
}

impl Session {
    fn start(source: &str) -> Self {
        Self::start_with_state(source, None)
    }

    fn start_with_state(source: &str, state: Option<&Path>) -> Self {
        Self::start_with(source, state, over_ssh)
    }

    fn start_with(
        source: &str,
        state: Option<&Path>,
        environment: impl FnOnce(&mut Command),
    ) -> Self {
        let directory = tempfile::tempdir().unwrap();
        let fixture = directory.path().join("protocol.md");
        fs::write(&fixture, source).unwrap();
        let mut session = Self::launch(fixture, state, WAITING_LEADER, environment);
        session._directory = Some(directory);
        session
    }

    /// Start on a file that is there already, and stays.
    fn start_on(fixture: PathBuf, state: Option<&Path>) -> Self {
        Self::launch(fixture, state, WAITING_LEADER, over_ssh)
    }

    /// Start the editor on `fixture`, as "$@" in the shell script `leader`,
    /// which leads the terminal's session.
    fn launch(
        fixture: PathBuf,
        state: Option<&Path>,
        leader: &str,
        environment: impl FnOnce(&mut Command),
    ) -> Self {
        let mut master = -1;
        let mut slave = -1;
        let mut size = libc::winsize {
            ws_row: 32,
            ws_col: 100,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        assert_eq!(
            unsafe {
                libc::openpty(
                    &mut master,
                    &mut slave,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    // The libc binding is mutable on macOS and const on Linux.
                    &raw mut size,
                )
            },
            0
        );
        let master = unsafe { File::from_raw_fd(master) };
        let slave = unsafe { File::from_raw_fd(slave) };
        for file in [&master, &slave] {
            assert_eq!(
                unsafe { libc::fcntl(file.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) },
                0
            );
        }
        let flags = unsafe { libc::fcntl(master.as_raw_fd(), libc::F_GETFL) };
        assert!(flags >= 0);
        assert_eq!(
            unsafe { libc::fcntl(master.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK) },
            0
        );
        let original_termios = termios(&slave);
        let mut command = Command::new("/bin/sh");
        command.args(["-c", leader, "pica-protocol", env!("CARGO_BIN_EXE_pica")]);
        if let Some(state) = state {
            command
                .env("XDG_CONFIG_HOME", state.join("config"))
                .env("XDG_STATE_HOME", state.join("state"));
        } else {
            command.arg("--no-state");
        }
        command
            .arg(&fixture)
            .env("TERM", "xterm-ghostty")
            .stdin(Stdio::from(slave.try_clone().unwrap()))
            .stdout(Stdio::from(slave.try_clone().unwrap()))
            .stderr(Stdio::from(slave.try_clone().unwrap()));
        environment(&mut command);
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() < 0 || libc::ioctl(0, libc::TIOCSCTTY as _, 0) < 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut session = Self {
            child: command.spawn().unwrap(),
            master,
            slave,
            original_termios,
            transcript: Vec::new(),
            talks: false,
            said: [0; 2],
            fixture,
            _directory: None,
        };
        session.until("first frame", |s| count(&s.transcript, b"\x1b[?2026l") > 0);
        assert!(position(&session.transcript, ENTER) < position(&session.transcript, PUSH));
        assert_eq!(count(&session.transcript, PUSH), 1);
        assert_eq!(
            count(&session.transcript, b"\x1b[?u"),
            0,
            "startup must not wait for capability replies"
        );
        assert_ne!(
            termios(&session.slave).c_lflag & libc::ICANON,
            session.original_termios.c_lflag & libc::ICANON
        );
        // From here on, so that a test may decide otherwise.
        session.talks = true;
        session
    }

    fn pump(&mut self) {
        let mut buffer = [0; 8192];
        loop {
            match self.master.read(&mut buffer) {
                Ok(0) => break,
                Ok(size) => self.transcript.extend_from_slice(&buffer[..size]),
                Err(error)
                    if error.kind() == io::ErrorKind::WouldBlock
                        || error.raw_os_error() == Some(libc::EIO) =>
                {
                    break;
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => panic!("PTY read: {error}"),
            }
        }
        if self.talks {
            for (said, (question, answer)) in
                self.said.iter_mut().zip([(NAME, NAMED), (STATUS, WELL)])
            {
                while *said < count(&self.transcript, question) {
                    *said += 1;
                    // The editor may have given up on an answer by now.
                    let _ = self.master.write_all(answer);
                }
            }
        }
    }

    fn until(&mut self, description: &str, mut ready: impl FnMut(&Self) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            self.pump();
            if ready(self) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "Timed out waiting for {description}; transcript: {:?}",
                String::from_utf8_lossy(
                    &self.transcript[self.transcript.len().saturating_sub(4000)..]
                )
            );
            assert!(
                self.child.try_wait().unwrap().is_none(),
                "Child exited before {description}; transcript: {:?}",
                String::from_utf8_lossy(
                    &self.transcript[self.transcript.len().saturating_sub(4000)..]
                )
            );
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn send(&mut self, bytes: &[u8]) {
        self.master.write_all(bytes).unwrap();
    }

    fn save_and_expect(&mut self, expected: &str) {
        self.send(SAVE);
        self.until("saved source", |s| {
            fs::read_to_string(&s.fixture).unwrap() == expected
        });
    }

    fn finish(mut self) {
        self.send(QUIT);
        self.left_in_order(EXITED);
    }

    /// The editor ended with the status `exited` names, and put the terminal
    /// back as it was.
    fn left_in_order(mut self, exited: &[u8]) {
        self.until("editor exit", |s| count(&s.transcript, exited) == 1);
        // The cursor's shape (`CSI Ps SP q`) is the user's, start to end.
        for shape in ["", "0", "1", "2", "3", "4", "5", "6"] {
            let set = format!("\x1b[{shape} q");
            assert_eq!(count(&self.transcript, set.as_bytes()), 0);
        }
        assert_eq!(count(&self.transcript, POP), 1);
        assert_eq!(count(&self.transcript, LEAVE), 1);
        assert!(position(&self.transcript, POP) < position(&self.transcript, LEAVE));
        let mut restored = termios(&self.slave);
        // Not a mode: macOS sets it until the shell reads its next line.
        restored.c_lflag &= !libc::PENDIN;
        let original = &self.original_termios;
        assert_eq!(
            (
                restored.c_iflag,
                restored.c_oflag,
                restored.c_cflag,
                restored.c_lflag,
                restored.c_cc
            ),
            (
                original.c_iflag,
                original.c_oflag,
                original.c_cflag,
                original.c_lflag,
                original.c_cc
            )
        );
        self.send(b"\n");
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            self.pump();
            if let Some(status) = self.child.try_wait().unwrap() {
                let code = format!("PICA_EXIT={}", status.code().unwrap());
                assert_eq!(code.as_bytes(), exited, "{:?}", self.transcript);
                break;
            }
            assert!(
                Instant::now() < deadline,
                "Child did not exit: {:?}",
                String::from_utf8_lossy(
                    &self.transcript[self.transcript.len().saturating_sub(4000)..]
                )
            );
            thread::sleep(Duration::from_millis(5));
        }
        self.pump();
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if self.child.try_wait().ok().flatten().is_none() {
            // The pre-exec setsid gives this test its own process group. Kill
            // both the wrapper and editor if an assertion fails mid-session.
            unsafe {
                libc::kill(-(self.child.id() as i32), libc::SIGKILL);
            }
            // On macOS even a killed process stays until its output has been
            // read. Waiting for it without reading would hang the whole run
            // and hide what failed.
            let deadline = Instant::now() + Duration::from_secs(5);
            let mut unread = [0; 8192];
            while matches!(self.child.try_wait(), Ok(None)) && Instant::now() < deadline {
                while matches!(self.master.read(&mut unread), Ok(size) if size > 0) {}
                thread::sleep(Duration::from_millis(5));
            }
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum InputProfile {
    GhosttyNegotiated,
    GhosttyDefault,
    Legacy,
    LegacyPrevious,
}

impl InputProfile {
    fn previous(self, output: &[u8]) -> &'static [u8] {
        match self {
            Self::GhosttyNegotiated if count(output, PUSH) > count(output, POP) => b"\x1b[13;2u",
            Self::GhosttyNegotiated | Self::GhosttyDefault => b"\x1b[27;2;13~",
            Self::Legacy => b"\r",
            Self::LegacyPrevious => b"\x1b[13;2~",
        }
    }
}

#[test]
fn search_navigation_uses_negotiated_bytes_and_retains_legacy_fallback() {
    // Three matches distinguish previous, next, and an ignored key. The forced
    // default/legacy profiles deliberately ignore the application's opt-in.
    for (profile, selected) in [
        (InputProfile::GhosttyNegotiated, 0),
        (InputProfile::GhosttyDefault, 1),
        (InputProfile::Legacy, 2),
        (InputProfile::LegacyPrevious, 0),
    ] {
        let mut session = Session::start("needle one\nneedle two\nneedle three\n");
        session.send(b"\x1b[102;5uneedle\r");
        session.send(profile.previous(&session.transcript));
        // Esc closes Find; typing replaces the selected match. Saving makes the
        // navigation result observable without parsing the rendered screen.
        session.send(b"\x1b[27upicked");
        let mut lines = ["needle one", "needle two", "needle three"].map(String::from);
        lines[selected] = lines[selected].replacen("needle", "picked", 1);
        session.save_and_expect(&(lines.join("\n") + "\n"));
        session.finish();
    }
}

/// What a dark terminal answers when asked for its colors.
const COLORS: &[u8] = b"\x1b]4;1;rgb:f2f2/7777/7a7a\x07\x1b]4;2;rgb:a5a5/d3d3/7a7a\x07\
\x1b]4;3;rgb:e6e6/b6b6/7373\x07\x1b]4;4;rgb:8282/aaaa/ffff\x07\x1b]4;5;rgb:c0c0/9999/ffff\x07\
\x1b]4;6;rgb:7f7f/d1d1/d8d8\x07\x1b]4;8;rgb:5555/5b5b/6666\x07\
\x1b]11;rgb:1616/1818/1d1d\x07\x1b]10;rgb:d5d5/d9d9/e0e0\x07";

#[test]
fn colors_are_asked_for_after_the_first_frame_and_never_waited_for() {
    let mut session = Session::start("text\n\n```\ncode\n```\n");
    session.until("question", |s| count(&s.transcript, b"\x1b]10;?\x07") == 1);
    let shown = position(&session.transcript, b"code");
    assert!(shown < position(&session.transcript, b"\x1b]4;1;?\x07"));
    // Unanswered, the page keeps the terminal's plain colors and typing works.
    session.send(b"one ");
    session.save_and_expect("one text\n\n```\ncode\n```\n");
    assert_eq!(count(&session.transcript, b"48;2;"), 0);
    // However late, an answer is taken as one and the page drawn again.
    thread::sleep(Duration::from_millis(1200));
    session.send(COLORS);
    session.until("code on its surface", |s| {
        count(&s.transcript, b"48;2;") > 0
    });
    session.send(b"two ");
    session.save_and_expect("one two text\n\n```\ncode\n```\n");
    assert_eq!(count(&session.transcript, b"\x1b]10;?\x07"), 1);
    session.finish();
}

#[test]
fn the_first_frame_has_no_colors_that_the_answer_would_replace() {
    // Magenta is what headings are when a terminal does not answer.
    const PLAIN: &[u8] = b"38;5;5";
    let mut session = Session::start("# Title\n\ntext\n");
    session.talks = false;
    session.until("question", |s| count(&s.transcript, NAME) == 1);
    assert_eq!(count(&session.transcript, PLAIN), 0);
    session.send(COLORS);
    session.send(NAMED);
    session.until("a heading in the terminal's blue", |s| {
        count(&s.transcript, b"38;5;4") > 0
    });
    thread::sleep(Duration::from_millis(700));
    assert_eq!(count(&session.transcript, PLAIN), 0);
    session.finish();
    // One that does not say a thing gets the plain colors after a while.
    let mut session = Session::start("# Title\n\ntext\n");
    session.talks = false;
    session.until("plain colors", |s| count(&s.transcript, PLAIN) > 0);
    session.talks = true;
    session.finish();
}

/// It says what it is, though not what its colors are, and that settles it.
#[test]
fn a_terminal_that_keeps_its_colors_to_itself_is_not_waited_for() {
    const PLAIN: &[u8] = b"38;5;5";
    // Half a second is what one waits that says nothing. A busy machine may
    // spoil a try or two.
    let quick = (0..5).any(|_| {
        let mut session = Session::start("# Title\n\ntext\n");
        session.until("question", |s| count(&s.transcript, NAME) == 1);
        let start = Instant::now();
        session.until("plain colors", |s| count(&s.transcript, PLAIN) > 0);
        let waited = start.elapsed();
        session.finish();
        waited < Duration::from_millis(250)
    });
    assert!(quick);
}

#[test]
fn what_the_terminal_is_never_becomes_a_key_or_text_however_it_is_split() {
    for split in 1..NAMED.len() {
        let mut session = Session::start("text\n");
        session.talks = false;
        session.send(b"\x1b[101;5u");
        session.until("the commands", |s| count(&s.transcript, b"New tab") > 0);
        session.send(&NAMED[..split]);
        thread::sleep(Duration::from_millis(100));
        session.send(&NAMED[split..]);
        // The list is still open, with nothing typed into it.
        session.send(b"zz");
        session.until("no such command", |s| count(&s.transcript, b"matching") > 0);
        assert_eq!(count(&session.transcript, b"62"), 0);
        session.send(b"\x1b[27u");
        session.send(b"one ");
        session.save_and_expect("one text\n");
        session.finish();
    }
}

#[test]
fn no_color_leaves_every_other_attribute_alone() {
    let mut session = Session::start_with("# Title\n\ntext\n", None, |command| {
        over_ssh(command);
        command.env("NO_COLOR", "1");
    });
    assert!(count(&session.transcript, b"\x1b[1m") > 0, "a bold title");
    session.send(b"\x1b[1;2B");
    session.until("a selection", |s| count(&s.transcript, b"\x1b[7m") > 0);
    for color in [b"[38;".as_slice(), b"[48;", b";48;", b"[;m", b"]10;?"] {
        assert_eq!(count(&session.transcript, color), 0, "{color:?}");
    }
    session.finish();
}

#[test]
fn answers_about_colors_never_become_text_however_they_are_split() {
    let answers = [COLORS, NAMED].concat();
    let last = COLORS.len() - 1;
    for split in [1, 2, 3, 4, 5, 9, 24, 25, 26, 27, last - 24, last]
        .into_iter()
        .chain(COLORS.len()..answers.len())
    {
        let mut session = Session::start("text\n\n```\ncode\n```\n");
        session.talks = false;
        // Keys typed while the answers are on their way stay in order.
        session.send(b"on");
        session.send(&answers[..split]);
        thread::sleep(Duration::from_millis(150));
        session.send(&answers[split..]);
        session.send(b"e ");
        session.until("code on its surface", |s| {
            count(&s.transcript, b"48;2;") > 0
        });
        session.save_and_expect("one text\n\n```\ncode\n```\n");
        session.finish();
    }
}

/// The Esc that begins an answer is not the key, which would close whatever
/// is open: on the first screen, the picker.
#[test]
fn an_answer_split_after_its_first_byte_closes_nothing() {
    let second = COLORS[1..].iter().position(|b| *b == 0x1b).unwrap() + 2;
    let answers = [COLORS, NAMED].concat();
    for split in [1, second, COLORS.len() + 1] {
        let mut session = Session::start("text\n\n```\ncode\n```\n");
        session.talks = false;
        session.send(b"\x1b[101;5u");
        session.until("the commands", |s| count(&s.transcript, b"New tab") > 0);
        session.send(&answers[..split]);
        thread::sleep(Duration::from_millis(100));
        session.send(&answers[split..]);
        session.until("the reported colors", |s| {
            count(&s.transcript, b"48;2;") > 0
        });
        session.send(b"zz");
        session.until("no such command", |s| count(&s.transcript, b"matching") > 0);
        session.send(b"\x1b[27u");
        session.send(b"one ");
        session.save_and_expect("one text\n\n```\ncode\n```\n");
        session.finish();
    }
}

#[test]
fn answers_that_come_while_quitting_do_not_reach_the_shell() {
    let all = [COLORS, NAMED, WELL].concat();
    let name = COLORS.len();
    // One long wait stands for a line much slower than most. The key may come
    // after some of the answers, and be read at once with a part of the next.
    // A terminal may also have no colors to tell.
    for (wait, answers, before, along) in [
        (50, &all[..], 0, 0),
        (700, &all, 0, 0),
        (50, &all, 0, 1),
        (50, &all, 0, 40),
        (50, &all, name, name),
        (50, &all, name, name + 1),
        (50, &all, name, name + 4),
        (50, &all[name..], 0, 0),
        (50, &all[name..], 0, 1),
        (50, &all[name..], 0, 4),
    ] {
        let mut session = Session::start("text\n");
        session.talks = false;
        session.until("question", |s| count(&s.transcript, NAME) == 1);
        session.send(&answers[..before]);
        session.send(&[QUIT, &answers[before..along]].concat());
        // The screen is back at once.
        session.until("the last question", |s| count(&s.transcript, STATUS) == 1);
        assert!(position(&session.transcript, LEAVE) < position(&session.transcript, STATUS));
        assert_eq!(count(&session.transcript, EXITED), 0);
        thread::sleep(Duration::from_millis(wait));
        session.send(&answers[along..]);
        session.until("editor exit", |s| count(&s.transcript, EXITED) == 1);
        // The terminal echoes what the shell is given.
        session.pump();
        for part in [b"rgb:".as_slice(), b"22c", b"[0n"] {
            assert_eq!(count(&session.transcript, part), 0, "{before} {along}");
        }
        session.left_in_order(EXITED);
    }
}

/// The answers come one by one, and the last is one that Crossterm swallows.
#[test]
fn nothing_is_expected_after_the_last_answer() {
    // A busy machine may spoil a few tries.
    let mut settled = 0;
    for _ in 0..10 {
        let mut session = Session::start("text\n");
        session.talks = false;
        session.until("question", |s| count(&s.transcript, NAME) == 1);
        for answer in COLORS.split_inclusive(|byte| *byte == 0x07).chain([NAMED]) {
            session.send(answer);
            thread::sleep(Duration::from_micros(100));
        }
        thread::sleep(Duration::from_millis(100));
        session.talks = true;
        session.send(QUIT);
        session.until("editor exit", |s| count(&s.transcript, EXITED) == 1);
        // It would ask once more before it leaves.
        settled += usize::from(count(&session.transcript, STATUS) == 0);
        session.left_in_order(EXITED);
    }
    assert!(settled >= 7, "{settled}");
}

#[test]
fn quitting_does_not_wait_for_a_terminal_that_keeps_its_colors_to_itself() {
    let mut session = Session::start("text\n");
    session.until("question", |s| count(&s.transcript, b"\x1b]10;?\x07") == 1);
    let start = Instant::now();
    session.send(QUIT);
    session.until("editor exit", |s| count(&s.transcript, EXITED) == 1);
    let quit = start.elapsed();
    assert!(quit < Duration::from_millis(400), "{quit:?}");
    session.left_in_order(EXITED);
}

#[test]
fn ordinary_typing_enter_and_bracketed_paste_preserve_source() {
    let mut session = Session::start("");
    assert_eq!(count(&session.transcript, b"\x1b[?2004h"), 1);
    session.send(b"typed\r");
    session.send("\x1b[200~line one\n- [ ] task\t終\n\x1b[201~".as_bytes());
    session.save_and_expect("typed\nline one\n- [ ] task\t終\n");
    session.finish();
}

#[test]
fn word_selection_formatting_indentation_and_typing_undo_reach_the_core() {
    let source = "alpha beta\n";
    let mut session = Session::start(source);
    // Modified arrow transport selects one source word; CSI-u delivers the
    // formatting and indentation commands without legacy control aliases.
    session.send(b"\x1b[1;6C\x1b[98;5u");
    session.save_and_expect("**alpha** beta\n");
    session.send(b"\x1b[122;5u");
    session.save_and_expect(source);
    session.send(b"\x1b[93;5u");
    session.save_and_expect("    alpha beta\n");
    session.send(b"\x1b[122;5u");
    session.save_and_expect(source);
    // Literal terminal text is a run of keyboard events, not bracketed paste.
    session.send(b"\x1b[1;5Fdraft\x1b[122;5u");
    session.save_and_expect(source);
    // Alt+I is the portable italic shortcut; plain Tab remains indentation.
    session.send(b"\x1b[1;5H\x1b[1;6C\x1b[105;3u");
    session.save_and_expect("*alpha* beta\n");
    session.send(b"\x1b[122;5u");
    session.save_and_expect(source);
    // Even a no-op tab command must end a typing group in the workspace.
    session.send(b"\x1b[1;5Ffirst\x1b[19~second\x1b[122;5u");
    session.save_and_expect("alpha beta\nfirst");
    session.send(b"\x1b[122;5u");
    session.save_and_expect(source);
    session.finish();
}

#[test]
fn sgr_clicks_and_drags_on_a_lone_documents_top_row_reach_the_text() {
    // A lone document has no tab row, so its first line is terminal row 1.
    // Text starts at the left edge.
    let source = "alpha beta\ngamma\n";
    let mut session = Session::start(source);
    session.send(b"\x1b[<0;7;1M\x1b[<32;11;1M\x1b[<0;11;1m\x1b[98;5u");
    session.save_and_expect("alpha **beta**\ngamma\n");
    session.send(b"\x1b[122;5u");
    session.save_and_expect(source);
    // A plain click on the top row places the caret there for typing.
    session.send(b"\x1b[<0;6;1M\x1b[<0;6;1m!");
    session.save_and_expect("alpha! beta\ngamma\n");
    session.finish();
}

#[test]
fn copying_over_ssh_sends_the_selection_to_the_terminal_as_osc52() {
    // Session::start marks the session as SSH, so no system clipboard is
    // ever touched: the copy can only go to the terminal.
    let source = "# Titre\n\n**gras** 界\n";
    let mut session = Session::start(source);
    // Ctrl+A, Ctrl+C: the whole source, exactly, as padded Base64.
    session.send(b"\x1b[97;5u\x1b[99;5u");
    let copied = b"\x1b]52;c;IyBUaXRyZQoKKipncmFzKiog55WMCg==\x1b\\";
    session.until("the copy as OSC 52", |s| count(&s.transcript, copied) == 1);
    assert_eq!(count(&session.transcript, b"\x1b]52;"), 1);
    // Ctrl+X sends the same selection again and empties the document;
    // Ctrl+V brings it back from pica's own copy.
    session.send(b"\x1b[120;5u");
    session.until("the cut as OSC 52", |s| count(&s.transcript, copied) == 2);
    session.send(b"x\x1b[115;5u");
    session.until("the emptied document saved", |s| {
        fs::read_to_string(&s.fixture).unwrap() == "x"
    });
    session.send(b"\x1b[97;5u\x1b[118;5u");
    session.save_and_expect(source);
    // Only ever a write: pica never asks the terminal for the clipboard.
    assert_eq!(count(&session.transcript, b"\x1b]52;"), 2);
    assert_eq!(count(&session.transcript, b"\x1b]52;c;?"), 0);
    session.finish();
}

/// A remote terminal that says nothing of SSH, on a machine with no display:
/// nothing native to try, and nothing to report but the copy. macOS always
/// has a clipboard of its own, which a test must leave alone.
#[cfg(not(target_os = "macos"))]
#[test]
fn without_a_display_a_copy_goes_to_the_terminal_and_says_only_copied() {
    let mut session = Session::start_with("text\n", None, |command| {
        for name in [
            "SSH_CONNECTION",
            "SSH_CLIENT",
            "SSH_TTY",
            "DISPLAY",
            "WAYLAND_DISPLAY",
        ] {
            command.env_remove(name);
        }
    });
    session.send(b"\x1b[97;9u\x1b[99;9u");
    session.until("the copy as OSC 52", |s| {
        count(&s.transcript, b"\x1b]52;c;dGV4dAo=\x1b\\") == 1
    });
    session.until("the confirmation", |s| count(&s.transcript, b"Copied") > 0);
    assert_eq!(count(&session.transcript, b"clipboard"), 0);
    assert_eq!(count(&session.transcript, b"only inside pica"), 0);
    session.finish();
}

#[test]
fn cmd_keys_do_their_jobs_and_never_type() {
    let source = "one two\nthree four\n";
    let mut session = Session::start(source);
    // Cmd+A, Cmd+C: exactly the selection, once, and it stays as it was.
    session.send(b"\x1b[97;9u\x1b[99;9u");
    let copied = b"\x1b]52;c;b25lIHR3bwp0aHJlZSBmb3VyCg==\x1b\\";
    session.until("the copy as OSC 52", |s| count(&s.transcript, copied) == 1);
    // With everything selected, a Cmd key that means nothing would show at
    // once if it typed: j, k, 1, a comma, é, Cmd+Shift+J, Cmd+Ctrl+C, Enter.
    session.send(
        b"\x1b[106;9u\x1b[107;9u\x1b[49;9u\x1b[44;9u\x1b[233;9u\x1b[106;10u\x1b[99;13u\x1b[13;9u",
    );
    // Cmd+Down, a word, Cmd+S.
    session.send(b"\x1b[1;9Bfive\x1b[115;9u");
    session.until("Cmd+S", |s| {
        fs::read_to_string(&s.fixture).unwrap() == "one two\nthree four\nfive"
    });
    // Cmd+Z takes the word back and Cmd+Shift+Z, in either case, returns it.
    session.send(b"\x1b[122;9u");
    session.save_and_expect(source);
    session.send(b"\x1b[122;10u");
    session.save_and_expect("one two\nthree four\nfive");
    session.send(b"\x1b[122;9u\x1b[90;10u");
    session.save_and_expect("one two\nthree four\nfive");
    session.send(b"\x1b[122;9u");
    // Cmd+Up, Cmd+Right, Cmd+Backspace: the first line emptied.
    session.send(b"\x1b[1;9A\x1b[1;9C\x1b[127;9u");
    session.save_and_expect("\nthree four\n");
    // Cmd+Down, Up, Cmd+Shift+Right, Cmd+X, Cmd+Up, Cmd+V: the line moved.
    session.send(b"\x1b[1;9B\x1b[A\x1b[1;10C\x1b[120;9u\x1b[1;9A\x1b[118;9u");
    session.save_and_expect("three four\n\n");
    session.finish();
}

#[test]
fn cmd_keys_never_type_into_a_field() {
    let source = "word and word\n";
    let mut session = Session::start(source);
    // Cmd+F, a query with Cmd keys among it, Enter, Esc, and a word over the
    // match: had one typed, nothing would have been found.
    session.send(b"\x1b[102;9uwo\x1b[106;9u\x1b[99;9u\x1b[107;10urd\r\x1b[27u");
    session.send(b"term");
    session.save_and_expect("word and term\n");
    // Cmd+A and Cmd+X empty the query and send it out; Cmd+V brings it back.
    session.send(b"\x1b[102;9u\x1b[97;9u\x1b[118;9u");
    session.send(b"\x1b[97;9uand\x1b[97;9u\x1b[120;9u");
    session.until("the query as OSC 52", |s| {
        count(&s.transcript, b"\x1b]52;c;YW5k\x1b\\") == 1
    });
    session.send(b"\x1b[118;9u\r\x1b[27uor");
    session.save_and_expect("word or term\n");
    // The command list: a filter that finds one command, which Enter runs.
    session.send(b"\x1b[101;5uduplicate line or\x1b[106;9u\x1b[49;9u\r");
    session.save_and_expect("word or term\nword or term\n");
    session.finish();
}

#[test]
fn option_arrows_move_by_word_in_each_form_terminals_send() {
    let source = "one two three";
    let mut session = Session::start(source);
    let mut expected = source.to_owned();
    // Alt+Left and Alt+Right, then Esc b and Esc f, then the same letters in
    // the enhanced protocol: to the last word, a mark, and back to the end.
    for (left, right) in [
        (&b"\x1b[1;3D"[..], &b"\x1b[1;3C"[..]),
        (b"\x1bb", b"\x1bf"),
        (b"\x1b[98;3u", b"\x1b[102;3u"),
    ] {
        session.send(b"\x1b[1;5F");
        session.send(left);
        session.send(b"-\x1b[D");
        session.send(right);
        session.send(b"\x1b[1;5F");
        session.send(left);
        session.send(b"+");
        expected = expected.replacen("three", "-+three", 1);
        session.save_and_expect(&expected);
    }
    session.finish();
}

#[test]
fn save_as_completes_a_name_and_replaces_a_file_only_after_y() {
    let mut session = Session::start("mine\n");
    let taken = session.fixture.with_file_name("taken.md");
    fs::write(&taken, "theirs\n").unwrap();
    session.send(b"x");
    // Save as, from the palette. The path opens on the document's own with
    // its name selected, so typing replaces the name and Tab completes it.
    session.send(b"\x05save as\r");
    session.until("save as dialog", |s| {
        count(&s.transcript, b"tab complete") > 0
    });
    // Frames are sent as differences, so a word drawn over the path misses
    // any letter the temporary folder's name already put there. The answers
    // are drawn on a row that was blank, and so arrive a word at a time.
    session.send(b"ta\t\r");
    session.until("question before replacing", |s| {
        count(&s.transcript, b"another") > 0
    });
    assert_eq!(fs::read_to_string(&taken).unwrap(), "theirs\n");
    // N returns to the path without touching the file; Enter asks again.
    session.send(b"n\r");
    session.until("second question", |s| count(&s.transcript, b"another") > 1);
    assert_eq!(fs::read_to_string(&taken).unwrap(), "theirs\n");
    session.send(b"y");
    session.until("replaced file", |_| {
        fs::read_to_string(&taken).is_ok_and(|text| text == "xmine\n")
    });
    assert_eq!(fs::read_to_string(&session.fixture).unwrap(), "mine\n");
    // No temporary file is left beside them.
    let mut names: Vec<_> = fs::read_dir(taken.parent().unwrap())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    assert_eq!(names, ["protocol.md", "taken.md"]);
    session.finish();
}

/// Every checkpoint under `state`, whichever session wrote it.
fn records(state: &Path) -> Vec<Vec<u8>> {
    let mut found = vec![];
    for session in fs::read_dir(state.join("state/pica/recovery"))
        .into_iter()
        .flatten()
    {
        for file in fs::read_dir(session.unwrap().path()).unwrap() {
            let file = file.unwrap().path();
            if file.extension().is_some_and(|name| name == "snapshot") {
                found.push(fs::read(file).unwrap());
            }
        }
    }
    found
}

#[test]
fn crash_recovery_and_saved_themes_survive_a_real_process_restart() {
    recovery_restart(false);
}

#[test]
fn earlier_product_directories_do_not_capture_a_pica_restart() {
    recovery_restart(true);
}

fn recovery_restart(legacy: bool) {
    let state = tempfile::tempdir().unwrap();
    let app_directory = "pica";
    if legacy {
        // Directories of earlier names are ignored, never read or changed.
        for name in ["config/eymi", "state/eymi"] {
            fs::create_dir_all(state.path().join(name)).unwrap();
        }
    }
    let file = state.path().join("protocol.md");
    fs::write(&file, "disk baseline\n").unwrap();
    let mut crashed = Session::start_on(file.clone(), Some(state.path()));
    // Apply a familiar built-in theme from the command palette (Ctrl+E).
    crashed.send(b"\x05theme\r");
    crashed.until("theme picker", |s| count(&s.transcript, b"preview") > 0);
    crashed.send(b"\x1b[200~Catppuccin Mocha\x1b[201~\r");
    let settings = state
        .path()
        .join("config")
        .join(app_directory)
        .join("settings.conf");
    crashed.until("persisted theme", |_| {
        fs::read_to_string(&settings).is_ok_and(|text| text.contains("theme=catppuccin-mocha"))
    });
    crashed.send("\x1b[200~unsaved 界\n\x1b[201~".as_bytes());
    crashed.until("durable recovery checkpoint", |_| {
        records(state.path())
            .iter()
            .any(|record| count(record, "unsaved 界".as_bytes()) > 0)
    });
    // Abruptly terminate the entire isolated PTY process group. No clean-exit
    // code runs, and the source file was never saved.
    unsafe {
        libc::kill(-(crashed.child.id() as i32), libc::SIGKILL);
    }
    crashed.child.wait().unwrap();
    assert_eq!(fs::read_to_string(&file).unwrap(), "disk baseline\n");
    fs::write(&file, "newer disk contents\n").unwrap();
    // Another document hears nothing of it.
    let other = Session::start_with_state("another document\n", Some(state.path()));
    assert_eq!(count(&other.transcript, b"nsaved"), 0);
    other.finish();
    let mut restored = Session::start_on(file.clone(), Some(state.path()));
    restored.until("the question about kept edits", |s| {
        count(&s.transcript, b"Later") > 0
    });
    assert_eq!(count(&restored.transcript, b"changed"), 1);
    // Restoring takes a key pressed after a look at the question, and writes
    // nothing by itself.
    thread::sleep(Duration::from_millis(600));
    restored.send(b"r");
    restored.until("the restored text", |s| {
        count(&s.transcript, b"baseline") > 0
    });
    assert_eq!(fs::read_to_string(&file).unwrap(), "newer disk contents\n");
    restored.save_and_expect("unsaved 界\ndisk baseline\n");
    restored.finish();
    assert!(records(state.path()).is_empty());
    if legacy {
        for name in ["config/eymi", "state/eymi"] {
            assert_eq!(fs::read_dir(state.path().join(name)).unwrap().count(), 0);
        }
    }
    assert!(
        fs::read_to_string(settings)
            .unwrap()
            .contains("theme=catppuccin-mocha")
    );
}

#[test]
fn clicks_in_an_unwrapped_view_scrolled_sideways_reach_the_text_under_them() {
    // Source view at 100 columns: a three-digit gutter, so the text column
    // starts at terminal column 6 and is 94 cells wide.
    let long = "0123456789".repeat(20);
    let source = format!("short\n{long}\nend\n");
    let mut session = Session::start(&source);
    session.send(b"\x1b[114;5u");
    session.until("source view", |s| count(&s.transcript, b"  1  short") > 0);
    // Alt+Z turns word wrap off; the long line then ends in the mark.
    session.send(b"\x1b[122;3u");
    session.until("word wrap off", |s| {
        count(&s.transcript, b"Word") > 0 && count(&s.transcript, "›".as_bytes()) > 0
    });
    // A click on the long line, then End: the view scrolls to the line's end
    // and rows cut off on the left say so.
    session.send(b"\x1b[<0;20;2M\x1b[<0;20;2m\x1b[F");
    session.until("view scrolled sideways", |s| {
        count(&s.transcript, "‹".as_bytes()) > 0
    });
    // The line is 200 cells and the caret takes one more, so the view begins
    // at column 107. Terminal column 20 is the text column's 15th cell.
    session.send(b"\x1b[<0;20;2M\x1b[<0;20;2m!");
    let expected = format!("short\n{}!{}\nend\n", &long[..121], &long[121..]);
    session.save_and_expect(&expected);
    // Home brings the view back: the first line is drawn again. A click
    // then lands on the unscrolled text.
    let drawn = count(&session.transcript, b"short");
    session.send(b"\x1b[H");
    session.until("view back at the line start", |s| {
        count(&s.transcript, b"short") > drawn
    });
    session.send(b"\x1b[<0;20;2M\x1b[<0;20;2m?");
    let expected = format!(
        "short\n{}?{}!{}\nend\n",
        &long[..14],
        &long[14..121],
        &long[121..]
    );
    session.save_and_expect(&expected);
    session.finish();
}

#[test]
fn ctrl_click_on_a_relative_link_opens_that_file_in_a_tab() {
    // Only a local link is followed here: nothing in this suite may start
    // the platform's opener.
    let source = "See [other](other.md) here.\n";
    let mut session = Session::start(source);
    let other = session.fixture.with_file_name("other.md");
    fs::write(&other, "target\n").unwrap();
    // Text starts at the left edge, and the caret's own block shows its
    // source, so terminal column 7 is the "t" of the label.
    // Button 16 is a left press with Ctrl held.
    let named = count(&session.transcript, b"other.md");
    session.send(b"\x1b[<16;7;1M\x1b[<16;7;1m");
    session.until("the linked file's tab", |s| {
        count(&s.transcript, b"other.md") > named
    });
    // Typing and saving now reach the linked file, not the first one.
    session.send(b"!");
    session.send(SAVE);
    session.until("the linked file saved", |_| {
        fs::read_to_string(&other).unwrap() == "!target\n"
    });
    assert_eq!(fs::read_to_string(&session.fixture).unwrap(), source);
    // Closing its tab returns to the first document.
    let shown = count(&session.transcript, b"protocol.md");
    session.send(CLOSE);
    session.until("the first document again", |s| {
        count(&s.transcript, b"protocol.md") > shown
    });
    session.finish();
}

/// How an editor with unsaved work comes to an end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ending {
    /// The terminal closes, and says so with SIGHUP.
    Hangup,
    /// The terminal closes on an editor that was told to ignore SIGHUP.
    Vanish,
    /// SIGTERM, with the terminal still there.
    Terminate,
    /// SIGKILL: what a crash or a power loss leaves behind.
    Kill,
    /// The user quits and chooses not to save.
    Discard,
}

/// Leave `text` unsaved at the front of a document, or alone in a new
/// untitled one, and end the editor. It must share no cell with what it is
/// drawn over. Returns the document's file, in `state`.
fn abandon(state: &Path, untitled: bool, text: &str, ending: Ending) -> PathBuf {
    let leader = match ending {
        Ending::Hangup => "exec \"$@\"",
        Ending::Vanish => "trap '' HUP\nexec \"$@\"",
        _ => WAITING_LEADER,
    };
    let file = state.join("protocol.md");
    fs::write(&file, "disk\n").unwrap();
    let mut session = Session::launch(file.clone(), Some(state), leader, over_ssh);
    if untitled {
        session.send(b"\x14"); // Ctrl+T
    }
    session.send(format!("\x1b[200~{text}\x1b[201~").as_bytes());
    session.until("the unsaved text on screen", |s| {
        // A wide character breaks the run of cells drawn at once.
        let last = text.split_whitespace().last().unwrap();
        count(&s.transcript, last.as_bytes()) > 0
    });
    match ending {
        Ending::Hangup | Ending::Vanish => {
            // Closing the only master is what closing a window does.
            session.master = File::open("/dev/null").unwrap();
            let deadline = Instant::now() + Duration::from_secs(5);
            let status = loop {
                if let Some(status) = session.child.try_wait().unwrap() {
                    break status;
                }
                assert!(Instant::now() < deadline, "{ending:?}: still running");
                thread::sleep(Duration::from_millis(5));
            };
            assert_eq!(status.code(), Some(128 + libc::SIGHUP), "{ending:?}");
        }
        Ending::Terminate => {
            // SAFETY: the pre-exec setsid gives this session its own group.
            unsafe { libc::kill(-(session.child.id() as i32), libc::SIGTERM) };
            session.left_in_order(b"PICA_EXIT=143");
        }
        Ending::Kill => {
            session.until("a checkpoint", |_| {
                records(state)
                    .iter()
                    .any(|record| count(record, text.as_bytes()) > 0)
            });
            // SAFETY: as above.
            unsafe { libc::kill(-(session.child.id() as i32), libc::SIGKILL) };
            session.child.wait().unwrap();
        }
        Ending::Discard => {
            session.until("a checkpoint", |_| !records(state).is_empty());
            session.send(QUIT);
            session.until("the unsaved question", |s| {
                count(&s.transcript, b"Discard") > 0
            });
            // Beside untitled text the file's own tab has nothing to ask about.
            session.send(b"n");
            session.left_in_order(EXITED);
        }
    }
    file
}

/// A hangup, and what was typed right before it, arrive together.
#[test]
fn what_was_typed_just_before_the_window_closed_is_kept() {
    let state = tempfile::tempdir().unwrap();
    let mut session = Session::start_with_state("disk\n", Some(state.path()));
    let typed = "last words ";
    session.send(typed.as_bytes());
    // SAFETY: the pre-exec setsid gives this session its own group.
    unsafe { libc::kill(-(session.child.id() as i32), libc::SIGTERM) };
    session.left_in_order(b"PICA_EXIT=143");
    let records = records(state.path());
    assert_eq!(records.len(), 1);
    assert_eq!(count(&records[0], b"last words disk"), 1);
}

/// The file is saved, so a program that started pica to edit it, as Git does,
/// has what it asked for.
#[test]
fn a_copy_that_cannot_be_removed_is_mentioned_and_does_not_fail_the_edit() {
    use std::os::unix::fs::PermissionsExt;
    // SAFETY: geteuid has no preconditions and cannot fail.
    if unsafe { libc::geteuid() } == 0 {
        return; // Nothing is read-only to root.
    }
    let state = tempfile::tempdir().unwrap();
    let mut session = Session::start_with_state("disk\n", Some(state.path()));
    session.send(b"kept ");
    session.until("a checkpoint", |_| !records(state.path()).is_empty());
    let folder = fs::read_dir(state.path().join("state/pica/recovery"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o500)).unwrap();
    session.save_and_expect("kept disk\n");
    session.send(QUIT);
    session.until("a word about it", |s| {
        let words = "could not be removed · You do not have permission for that";
        count(&s.transcript, words.as_bytes()) == 1
    });
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o700)).unwrap();
    session.left_in_order(EXITED);
}

/// Saves among it take their time with a file this large, as with a small one
/// on a busy disk. What was typed after them still counts.
#[test]
fn what_was_typed_behind_a_slow_save_is_kept_when_the_window_closes() {
    let state = tempfile::tempdir().unwrap();
    let source = "some words to a line\n".repeat(200_000);
    let mut session = Session::start_with_state(&source, Some(state.path()));
    session.send(b"one \x13two \x13three \x13four ");
    // SAFETY: the pre-exec setsid gives this session its own group.
    unsafe { libc::kill(-(session.child.id() as i32), libc::SIGTERM) };
    session.until("the editor's exit", |s| {
        count(&s.transcript, b"PICA_EXIT=143") == 1
    });
    let start = |bytes: &[u8]| String::from_utf8_lossy(&bytes[..30]).into_owned();
    let saved = fs::read(&session.fixture).unwrap();
    assert_eq!(start(&saved), "one two three some words to a ");
    let records = records(state.path());
    assert_eq!(records.len(), 1);
    assert_eq!(count(&records[0], b"one two three four some"), 1);
    session.left_in_order(b"PICA_EXIT=143");
}

/// Closing reads out the input too, and an answer about colors in it is
/// still not typing, whole or cut short.
#[test]
fn answers_that_come_as_the_window_closes_are_not_kept_as_typing() {
    for answer in [COLORS, &COLORS[..40]] {
        let state = tempfile::tempdir().unwrap();
        let mut session = Session::start_with_state("disk\n", Some(state.path()));
        session.until("question", |s| count(&s.transcript, b"\x1b]10;?\x07") == 1);
        session.send(b"last ");
        session.send(answer);
        // SAFETY: the pre-exec setsid gives this session its own group.
        unsafe { libc::kill(-(session.child.id() as i32), libc::SIGTERM) };
        session.left_in_order(b"PICA_EXIT=143");
        let records = records(state.path());
        assert_eq!(records.len(), 1);
        assert_eq!(count(&records[0], b"last disk"), 1);
        assert_eq!(count(&records[0], b"rgb"), 0);
    }
}

#[test]
fn a_closed_window_keeps_edits_to_files_and_drops_untitled_text() {
    for ending in [
        Ending::Hangup,
        Ending::Vanish,
        Ending::Terminate,
        Ending::Kill,
        Ending::Discard,
    ] {
        for untitled in [true, false] {
            let state = tempfile::tempdir().unwrap();
            let file = abandon(state.path(), untitled, "new 界 words ", ending);
            let kept = match (ending, untitled) {
                (Ending::Discard, _) => false,
                (Ending::Kill, _) => true,
                (_, untitled) => !untitled,
            };
            let records = records(state.path());
            assert_eq!(
                records.len(),
                usize::from(kept),
                "{ending:?}, untitled: {untitled}"
            );
            if let Some(record) = records.first() {
                assert_eq!(count(record, "new 界 words ".as_bytes()), 1);
            } else {
                // Nothing kept, and no empty folder left to say so.
                let sessions = fs::read_dir(state.path().join("state/pica/recovery"))
                    .into_iter()
                    .flatten()
                    .count();
                assert_eq!(sessions, 0, "{ending:?}, untitled: {untitled}");
            }
            // Only a crash makes news, once, and only of untitled text.
            for start in 0..2 {
                let mut next = Session::start_with_state("other\n", Some(state.path()));
                let news = kept && untitled && start == 0;
                if news {
                    next.until("the news", |s| count(&s.transcript, b"crash") > 0);
                }
                let told = count(&next.transcript, b"crash");
                assert_eq!(told, usize::from(news), "{ending:?}, start {start}");
                assert_eq!(count(&next.transcript, b"Later"), 0);
                next.finish();
            }
            // The file asks about its edits when it is opened.
            let mut next = Session::start_on(file, Some(state.path()));
            if kept && !untitled {
                next.until("the question", |s| count(&s.transcript, b"Later") > 0);
                thread::sleep(Duration::from_millis(600));
                next.send(b"d");
                next.until("the edits discarded", |s| {
                    count(&s.transcript, b"Discarded") > 0
                });
                assert!(self::records(state.path()).is_empty());
            } else {
                assert_eq!(count(&next.transcript, b"Later"), 0, "{ending:?}");
            }
            next.finish();
        }
    }
}
