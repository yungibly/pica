//! The session's clipboard. A copy goes as far as it can: to the system
//! clipboard where one can be reached, otherwise to the terminal's (OSC 52),
//! and always to pica's own. Native access is lazy, serialized, and bounded.
use std::{
    io::{self, Write},
    sync::mpsc,
    thread,
    time::Duration,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    Empty,
    /// There is no system clipboard to reach. The detail is for debugging
    /// and is never shown.
    Unavailable(String),
    Busy,
    TimedOut,
}

pub trait Backend: Send {
    fn get_text(&mut self) -> Result<String, Error>;
    fn set_text(&mut self, text: &str) -> Result<(), Error>;
}

/// How far a copy got.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Copied {
    /// To the system clipboard, or to the terminal, which sets the clipboard
    /// of the machine the user sits at.
    Out,
    /// Only to pica's own clipboard: Ctrl+V in pica pastes it.
    Inside,
}

impl Copied {
    /// What to say: `done`, in a word or two, and only for a copy that
    /// nothing else can paste, that too.
    pub fn notice(self, done: &str) -> String {
        match self {
            Self::Out => done.to_owned(),
            Self::Inside => format!("{done} · only inside pica"),
        }
    }
}

/// Text sent through OSC 52 above this size is dropped by common terminals;
/// encoded, it is 100,000 bytes.
const OSC52_LIMIT: usize = 75_000;

type Sink = Box<dyn FnMut(&[u8]) -> io::Result<()> + Send>;

pub struct Clipboard {
    backend: Box<dyn Backend>,
    /// Whether the system clipboard is in use. Once it has failed, copies
    /// go to the terminal and pastes come from pica's own copy.
    reachable: bool,
    internal: String,
    /// Where OSC 52 goes: the terminal, when it can be trusted to take it.
    terminal: Option<Sink>,
}

impl Clipboard {
    /// No system clipboard and no terminal: tests, snapshots, and documents
    /// before the session's clipboard is lent to them.
    pub fn internal() -> Self {
        let mut clipboard = Self::with_backend(Box::new(InternalOnly));
        clipboard.reachable = false;
        clipboard
    }

    /// The clipboard of this session: the system's where there is one at
    /// the user's hands, and otherwise the terminal's.
    pub fn session() -> Self {
        let variable = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty());
        let mut clipboard = match native(variable).filter(|_| !remote(variable)) {
            Some(backend) => Self::with_backend(backend),
            None => Self::internal(),
        };
        clipboard.terminal = stdout_sink();
        clipboard
    }

    pub fn with_backend(backend: Box<dyn Backend>) -> Self {
        Self {
            backend,
            reachable: true,
            internal: String::new(),
            terminal: None,
        }
    }

    /// Copy `text` as far as it will go. pica's own copy is kept whatever
    /// happens. Trying a system clipboard that turns out not to be there is
    /// not worth a word: the terminal takes the copy instead.
    pub fn copy(&mut self, text: &str) -> Copied {
        self.internal = text.to_owned();
        if self.reachable {
            if self.backend.set_text(text).is_ok() {
                return Copied::Out;
            }
            self.reachable = false;
        }
        self.send(text)
    }

    /// Hand `text` to the terminal as OSC 52, if there is one to hand it to
    /// and the text is of a size terminals accept.
    fn send(&mut self, text: &str) -> Copied {
        if text.len() <= OSC52_LIMIT
            && let Some(terminal) = &mut self.terminal
            && terminal(&osc52(text)).is_ok()
        {
            Copied::Out
        } else {
            Copied::Inside
        }
    }

    /// The system clipboard's text where it can be read, else pica's own
    /// copy, or why there is nothing to paste.
    pub fn paste(&mut self) -> Result<String, &'static str> {
        if self.reachable {
            match self.backend.get_text() {
                Ok(text) if !text.is_empty() => return Ok(text),
                Ok(_) | Err(Error::Empty) => return Err("Nothing to paste"),
                Err(_) => self.reachable = false,
            }
        }
        if self.internal.is_empty() {
            Err("Nothing copied in pica yet")
        } else {
            Ok(self.internal.clone())
        }
    }
}

/// OSC 52: set the clipboard (`c`) to the Base64 of `text`.
fn osc52(text: &str) -> Vec<u8> {
    let mut sequence = b"\x1b]52;c;".to_vec();
    sequence.extend(base64(text.as_bytes()));
    sequence.extend(b"\x1b\\");
    sequence
}

/// Standard Base64 with padding (RFC 4648).
fn base64(bytes: &[u8]) -> Vec<u8> {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut encoded = Vec::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let group = (u32::from(chunk[0]) << 16)
            | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8)
            | u32::from(*chunk.get(2).unwrap_or(&0));
        for (index, shift) in [18, 12, 6, 0].into_iter().enumerate() {
            encoded.push(if index <= chunk.len() {
                ALPHABET[(group >> shift) as usize & 63]
            } else {
                b'='
            });
        }
    }
    encoded
}

/// Standard output as the way to the terminal, unless the terminal is one
/// known to print an OSC 52 it does not understand.
fn stdout_sink() -> Option<Sink> {
    let term = std::env::var("TERM").unwrap_or_default();
    if !terminal_takes_osc52(&term) {
        return None;
    }
    Some(Box::new(|bytes| {
        let mut output = io::stdout().lock();
        output.write_all(bytes)?;
        output.flush()
    }))
}

/// The Linux console prints the payload of sequences it does not know, and
/// a dumb or unnamed terminal promises nothing. Every other terminal takes
/// OSC 52 or ignores it.
fn terminal_takes_osc52(term: &str) -> bool {
    !matches!(term, "" | "dumb" | "linux")
}

/// Over SSH the system clipboard here is the wrong machine's.
fn remote(variable: impl Fn(&str) -> Option<std::ffi::OsString>) -> bool {
    ["SSH_CONNECTION", "SSH_CLIENT", "SSH_TTY"]
        .into_iter()
        .any(|name| variable(name).is_some())
}

struct InternalOnly;
impl Backend for InternalOnly {
    fn get_text(&mut self) -> Result<String, Error> {
        Err(Error::Unavailable("no system clipboard in use".into()))
    }
    fn set_text(&mut self, _: &str) -> Result<(), Error> {
        self.get_text().map(|_| ())
    }
}

/// The system clipboard of this desktop: Wayland's through wl-clipboard
/// where a Wayland session has it installed, X11's where there is a display,
/// or the platform's own. `None` where there is no display to reach, as on
/// another machine through a remote terminal: nothing is tried there.
#[cfg(all(unix, not(target_os = "macos")))]
fn native(variable: impl Fn(&str) -> Option<std::ffi::OsString>) -> Option<Box<dyn Backend>> {
    if let Some(wayland) = Wayland::detect(&variable) {
        // Starting a program takes longer than a call; allow for it.
        return Some(Box::new(Worker::new(
            Box::new(move || Box::new(wayland)),
            Duration::from_millis(1500),
        )));
    }
    variable("DISPLAY")?;
    Some(platform())
}

#[cfg(any(not(unix), target_os = "macos"))]
fn native(_: impl Fn(&str) -> Option<std::ffi::OsString>) -> Option<Box<dyn Backend>> {
    Some(platform())
}

fn platform() -> Box<dyn Backend> {
    Box::new(Worker::new(
        Box::new(|| Box::new(Native { clipboard: None })),
        Duration::from_millis(350),
    ))
}

struct Native {
    clipboard: Option<arboard::Clipboard>,
}
impl Native {
    fn get(&mut self) -> Result<&mut arboard::Clipboard, Error> {
        if self.clipboard.is_none() {
            self.clipboard = Some(arboard::Clipboard::new().map_err(native_error)?);
        }
        Ok(self.clipboard.as_mut().unwrap())
    }
}
impl Backend for Native {
    fn get_text(&mut self) -> Result<String, Error> {
        self.get()?.get_text().map_err(native_error)
    }
    fn set_text(&mut self, text: &str) -> Result<(), Error> {
        self.get()?.set_text(text).map_err(native_error)
    }
}
fn native_error(error: arboard::Error) -> Error {
    match error {
        arboard::Error::ContentNotAvailable => Error::Empty,
        arboard::Error::ClipboardOccupied => Error::Busy,
        error => Error::Unavailable(error.to_string()),
    }
}

/// Wayland's clipboard through the `wl-copy` and `wl-paste` programs of
/// wl-clipboard, which most Wayland desktops have. arboard reaches only
/// X11 here, and a Wayland-only session has no X11.
#[cfg(all(unix, not(target_os = "macos")))]
struct Wayland {
    copy: std::path::PathBuf,
    paste: std::path::PathBuf,
}

#[cfg(all(unix, not(target_os = "macos")))]
impl Wayland {
    /// Both programs, when this is a Wayland session that has them.
    fn detect(variable: impl Fn(&str) -> Option<std::ffi::OsString>) -> Option<Self> {
        variable("WAYLAND_DISPLAY").filter(|display| !display.is_empty())?;
        let path = variable("PATH")?;
        let find = |name: &str| {
            std::env::split_paths(&path)
                .map(|folder| folder.join(name))
                .find(|candidate| {
                    use std::os::unix::fs::PermissionsExt;
                    std::fs::metadata(candidate).is_ok_and(|metadata| {
                        metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
                    })
                })
        };
        Some(Self {
            copy: find("wl-copy")?,
            paste: find("wl-paste")?,
        })
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
impl Backend for Wayland {
    fn get_text(&mut self) -> Result<String, Error> {
        use std::process::{Command, Stdio};
        let output = Command::new(&self.paste)
            .arg("--no-newline")
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .map_err(|error| Error::Unavailable(error.to_string()))?;
        // wl-paste fails when nothing is copied or it is not text.
        if !output.status.success() {
            return Err(Error::Empty);
        }
        String::from_utf8(output.stdout).map_err(|_| Error::Empty)
    }

    fn set_text(&mut self, text: &str) -> Result<(), Error> {
        use std::process::{Command, Stdio};
        let unavailable = |error: io::Error| Error::Unavailable(error.to_string());
        // wl-copy stays behind to serve the clipboard and must not hold
        // any pipe of ours, or the wait below would never end.
        let mut child = Command::new(&self.copy)
            .args(["--type", "text/plain;charset=utf-8"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(unavailable)?;
        let written = child
            .stdin
            .take()
            .map_or(Ok(()), |mut input| input.write_all(text.as_bytes()));
        let status = child.wait().map_err(unavailable)?;
        written.map_err(unavailable)?;
        if status.success() {
            Ok(())
        } else {
            Err(Error::Unavailable(format!("wl-copy: {status}")))
        }
    }
}

type Factory = Box<dyn FnOnce() -> Box<dyn Backend> + Send>;
enum Action {
    Read,
    Write(String),
}
struct Request {
    action: Action,
    reply: mpsc::Sender<Result<Option<String>, Error>>,
}

struct Worker {
    factory: Option<Factory>,
    requests: Option<mpsc::Sender<Request>>,
    disabled: Option<Error>,
    timeout: Duration,
    completed: Option<mpsc::Receiver<()>>,
}

impl Worker {
    fn new(factory: Factory, timeout: Duration) -> Self {
        Self {
            factory: Some(factory),
            requests: None,
            disabled: None,
            timeout,
            completed: None,
        }
    }

    fn request(&mut self, action: Action) -> Result<Option<String>, Error> {
        if let Some(reason) = &self.disabled {
            return Err(reason.clone());
        }
        if self.requests.is_none() {
            let (sender, receiver) = mpsc::channel::<Request>();
            let (complete, completed) = mpsc::channel();
            let factory = self
                .factory
                .take()
                .ok_or_else(|| Error::Unavailable("System clipboard worker unavailable".into()))?;
            thread::Builder::new()
                .name("pica-clipboard".into())
                .spawn(move || {
                    // The worker owns the native handle for its lifetime, including X11 selection ownership.
                    let mut backend = factory();
                    while let Ok(request) = receiver.recv() {
                        let result = match request.action {
                            Action::Read => backend.get_text().map(Some),
                            Action::Write(text) => backend.set_text(&text).map(|()| None),
                        };
                        let _ = request.reply.send(result);
                    }
                    drop(backend);
                    let _ = complete.send(());
                })
                .map_err(|error| {
                    Error::Unavailable(format!("Cannot start system clipboard worker: {error}"))
                })?;
            self.requests = Some(sender);
            self.completed = Some(completed);
        }
        let (reply, response) = mpsc::channel();
        let sent = self
            .requests
            .as_ref()
            .unwrap()
            .send(Request { action, reply });
        // Completion is unknown after a timeout, so native access ends for
        // the session rather than risk a second, queued operation.
        let failure = if sent.is_ok() {
            match response.recv_timeout(self.timeout) {
                Ok(result) => return result,
                Err(mpsc::RecvTimeoutError::Timeout) => Error::TimedOut,
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    Error::Unavailable("System clipboard worker stopped".into())
                }
            }
        } else {
            Error::Unavailable("System clipboard worker stopped".into())
        };
        // Never spawn another worker after a timeout or queue more operations on the stalled one.
        self.requests = None;
        self.disabled = Some(failure.clone());
        Err(failure)
    }
}
impl Drop for Worker {
    fn drop(&mut self) {
        self.requests = None;
        if let Some(completed) = self.completed.take() {
            // Allow normal native teardown to finish, but never hang quitting.
            let _ = completed.recv_timeout(self.timeout.min(Duration::from_millis(150)));
        }
    }
}
impl Backend for Worker {
    fn get_text(&mut self) -> Result<String, Error> {
        self.request(Action::Read)?.ok_or(Error::Empty)
    }
    fn set_text(&mut self, text: &str) -> Result<(), Error> {
        self.request(Action::Write(text.to_owned())).map(|_| ())
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    };

    #[derive(Default)]
    pub struct State {
        pub text: String,
        pub writes: Vec<String>,
        pub reads: usize,
        pub error: Option<Error>,
    }
    pub struct Fake(pub Arc<Mutex<State>>);
    impl Backend for Fake {
        fn get_text(&mut self) -> Result<String, Error> {
            let mut state = self.0.lock().unwrap();
            state.reads += 1;
            if let Some(error) = &state.error {
                Err(error.clone())
            } else {
                Ok(state.text.clone())
            }
        }
        fn set_text(&mut self, text: &str) -> Result<(), Error> {
            let mut state = self.0.lock().unwrap();
            state.writes.push(text.to_owned());
            if let Some(error) = &state.error {
                Err(error.clone())
            } else {
                state.text = text.into();
                Ok(())
            }
        }
    }

    #[test]
    fn empty_native_paste_does_not_resurrect_internal_copy() {
        let state = Arc::new(Mutex::new(State::default()));
        let mut clipboard = Clipboard::with_backend(Box::new(Fake(state.clone())));
        clipboard.copy("older internal text");
        state.lock().unwrap().text.clear();
        assert_eq!(clipboard.paste(), Err("Nothing to paste"));
        state.lock().unwrap().error = Some(Error::Empty);
        assert_eq!(clipboard.paste(), Err("Nothing to paste"));
        state.lock().unwrap().error = Some(Error::Unavailable("offline".into()));
        assert_eq!(clipboard.paste().as_deref(), Ok("older internal text"));
    }

    #[test]
    fn worker_starts_only_on_request_and_serializes_native_access() {
        let starts = Arc::new(AtomicUsize::new(0));
        let count = starts.clone();
        let state = Arc::new(Mutex::new(State::default()));
        let fake = state.clone();
        let mut worker = Worker::new(
            Box::new(move || {
                count.fetch_add(1, Ordering::SeqCst);
                Box::new(Fake(fake))
            }),
            Duration::from_secs(1),
        );
        assert_eq!(starts.load(Ordering::SeqCst), 0);
        worker.set_text("**source**\r\n").unwrap();
        assert_eq!(worker.get_text().unwrap(), "**source**\r\n");
        assert_eq!(starts.load(Ordering::SeqCst), 1);
        assert_eq!(state.lock().unwrap().reads, 1);
    }

    #[test]
    fn failed_native_copy_switches_to_internal_instead_of_pasting_old_native_text() {
        let state = Arc::new(Mutex::new(State {
            text: "stale system value".into(),
            error: Some(Error::Unavailable("busy".into())),
            ..State::default()
        }));
        let mut clipboard = Clipboard::with_backend(Box::new(Fake(state.clone())));
        assert_eq!(clipboard.copy("new retained copy"), Copied::Inside);
        state.lock().unwrap().error = None;
        assert_eq!(clipboard.paste().as_deref(), Ok("new retained copy"));
        assert_eq!(state.lock().unwrap().reads, 0);
    }

    #[test]
    fn a_copy_is_confirmed_in_a_word_wherever_it_went() {
        assert_eq!(Copied::Out.notice("Copied"), "Copied");
        assert_eq!(Copied::Out.notice("Cut 2 lines"), "Cut 2 lines");
        assert_eq!(Copied::Inside.notice("Copied"), "Copied · only inside pica");
    }

    #[test]
    fn nothing_native_is_tried_without_a_display_or_from_another_machine() {
        let session = |set: &'static [&str]| {
            move |name: &str| {
                set.contains(&name)
                    .then(|| std::ffi::OsString::from("value"))
            }
        };
        for variable in ["SSH_CONNECTION", "SSH_CLIENT", "SSH_TTY"] {
            assert!(remote(|name| (name == variable).then(|| "value".into())));
        }
        assert!(!remote(session(&["DISPLAY", "TERM"])));
        let desktop = cfg!(any(not(unix), target_os = "macos"));
        // A remote terminal that says nothing of SSH and has no display.
        assert_eq!(native(session(&[])).is_some(), desktop);
        assert_eq!(native(session(&["WAYLAND_DISPLAY"])).is_some(), desktop);
        assert!(native(session(&["DISPLAY"])).is_some());
    }

    /// What a test's terminal was sent.
    type Sent = Arc<Mutex<Vec<u8>>>;

    /// A clipboard whose terminal is a buffer the test can read.
    fn with_terminal(clipboard: Clipboard) -> (Clipboard, Sent) {
        let sent = Arc::new(Mutex::new(Vec::new()));
        let sink = sent.clone();
        let mut clipboard = clipboard;
        clipboard.terminal = Some(Box::new(move |bytes| {
            sink.lock().unwrap().extend_from_slice(bytes);
            Ok(())
        }));
        (clipboard, sent)
    }
    fn over_ssh() -> (Clipboard, Sent) {
        with_terminal(Clipboard::internal())
    }
    fn failing(error: Error) -> (Clipboard, Arc<Mutex<State>>, Sent) {
        let state = Arc::new(Mutex::new(State {
            text: "what the system clipboard held".into(),
            error: Some(error),
            ..State::default()
        }));
        let (clipboard, sent) =
            with_terminal(Clipboard::with_backend(Box::new(Fake(state.clone()))));
        (clipboard, state, sent)
    }

    #[test]
    fn osc52_carries_the_exact_text_as_padded_base64() {
        // RFC 4648 test vectors.
        for (text, encoded) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg=="),
            ("fooba", "Zm9vYmE="),
            ("foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(base64(text.as_bytes()), encoded.as_bytes(), "{text:?}");
        }
        assert_eq!(base64(&[0xfb, 0xff, 0xfe]), b"+//+");
        assert_eq!(osc52("héllo\n"), b"\x1b]52;c;aMOpbGxvCg==\x1b\\");
        assert_eq!(
            osc52("# Titre\n\n**gras** 界\n"),
            b"\x1b]52;c;IyBUaXRyZQoKKipncmFzKiog55WMCg==\x1b\\"
        );
    }

    #[test]
    fn over_ssh_a_copy_goes_to_the_terminal_and_a_paste_comes_from_pica() {
        let (mut clipboard, sent) = over_ssh();
        assert_eq!(clipboard.paste(), Err("Nothing copied in pica yet"));
        assert_eq!(clipboard.copy("**source**\r\n"), Copied::Out);
        assert_eq!(*sent.lock().unwrap(), osc52("**source**\r\n"));
        assert_eq!(clipboard.paste().as_deref(), Ok("**source**\r\n"));
        // One sequence per copy, each whole.
        clipboard.copy("second");
        let mut both = osc52("**source**\r\n");
        both.extend(osc52("second"));
        assert_eq!(*sent.lock().unwrap(), both);
    }

    #[test]
    fn a_copy_too_large_for_the_terminal_stays_inside() {
        let (mut clipboard, sent) = over_ssh();
        let most = "x".repeat(OSC52_LIMIT);
        assert_eq!(clipboard.copy(&most), Copied::Out);
        assert_eq!(sent.lock().unwrap().len(), 7 + 100_000 + 2);
        sent.lock().unwrap().clear();
        let too_much = "x".repeat(OSC52_LIMIT + 1);
        assert_eq!(clipboard.copy(&too_much), Copied::Inside);
        assert!(sent.lock().unwrap().is_empty());
        assert_eq!(clipboard.paste().as_deref(), Ok(too_much.as_str()));
        assert_eq!(clipboard.copy("small"), Copied::Out);
    }

    #[test]
    fn a_missing_system_clipboard_falls_back_to_the_terminal_without_a_word() {
        for error in [
            Error::Unavailable("Unknown error while interacting with the clipboard".into()),
            Error::Busy,
            Error::TimedOut,
        ] {
            let (mut clipboard, state, sent) = failing(error);
            assert_eq!(clipboard.copy("one"), Copied::Out);
            assert_eq!(*sent.lock().unwrap(), osc52("one"));
            // From then on the terminal is simply where copies go.
            state.lock().unwrap().error = None;
            assert_eq!(clipboard.copy("two"), Copied::Out);
            assert_eq!(state.lock().unwrap().writes, ["one"]);
            // Ctrl+V pastes what pica copied, not what the system held.
            assert_eq!(clipboard.paste().as_deref(), Ok("two"));
            assert_eq!(state.lock().unwrap().reads, 0);
        }
        // A paste that finds the system clipboard gone, and nothing copied.
        let (mut clipboard, _, sent) = failing(Error::Unavailable("offline".into()));
        assert_eq!(clipboard.paste(), Err("Nothing copied in pica yet"));
        assert_eq!(clipboard.copy("later"), Copied::Out);
        assert_eq!(*sent.lock().unwrap(), osc52("later"));
    }

    #[test]
    fn without_a_terminal_to_take_it_a_copy_stays_inside() {
        // A terminal that cannot be written to.
        let mut clipboard = Clipboard::internal();
        clipboard.terminal = Some(Box::new(|_| Err(io::Error::other("closed"))));
        assert_eq!(clipboard.copy("text"), Copied::Inside);
        assert_eq!(clipboard.paste().as_deref(), Ok("text"));
        // No terminal at all, as on the Linux console.
        let mut clipboard = Clipboard::internal();
        assert_eq!(clipboard.copy("text"), Copied::Inside);
        for (term, takes) in [
            ("xterm-256color", true),
            ("xterm-ghostty", true),
            ("tmux-256color", true),
            ("screen", true),
            ("linux", false),
            ("dumb", false),
            ("", false),
        ] {
            assert_eq!(terminal_takes_osc52(term), takes, "{term:?}");
        }
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    mod wayland {
        use super::*;
        use std::{ffi::OsString, fs, os::unix::fs::PermissionsExt, path::Path};

        /// Stand-ins for wl-clipboard that keep the clipboard in a file and
        /// note how they were called.
        fn tools(folder: &Path, names: &[&str]) {
            for name in names {
                let script = match *name {
                    "wl-copy" => {
                        "#!/bin/sh\necho \"$@\" > \"$(dirname \"$0\")/copy-arguments\"\ncat > \"$(dirname \"$0\")/clipboard\"\n"
                    }
                    _ => {
                        "#!/bin/sh\necho \"$@\" > \"$(dirname \"$0\")/paste-arguments\"\n[ -s \"$(dirname \"$0\")/clipboard\" ] || exit 1\ncat \"$(dirname \"$0\")/clipboard\"\n"
                    }
                };
                let path = folder.join(name);
                fs::write(&path, script).unwrap();
                fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
            }
        }
        fn session(
            display: Option<&str>,
            path: &Path,
        ) -> impl Fn(&str) -> Option<OsString> + use<> {
            let display = display.map(OsString::from);
            let path = path.as_os_str().to_owned();
            move |name| match name {
                "WAYLAND_DISPLAY" => display.clone(),
                "PATH" => Some(path.clone()),
                _ => None,
            }
        }
        /// A program written a moment ago can be "busy" to run while another
        /// test's child process still holds it open; try again.
        fn settled<T>(mut attempt: impl FnMut() -> Result<T, Error>) -> Result<T, Error> {
            for _ in 0..50 {
                match attempt() {
                    Err(Error::Unavailable(detail)) if detail.contains("busy") => {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    result => return result,
                }
            }
            attempt()
        }

        #[test]
        fn a_wayland_session_with_wl_clipboard_is_found_and_nothing_else_is() {
            let dir = tempfile::tempdir().unwrap();
            let none = Wayland::detect(session(Some("wayland-0"), dir.path()));
            assert!(none.is_none());
            tools(dir.path(), &["wl-copy"]);
            assert!(Wayland::detect(session(Some("wayland-0"), dir.path())).is_none());
            tools(dir.path(), &["wl-paste"]);
            let found = Wayland::detect(session(Some("wayland-0"), dir.path())).unwrap();
            assert_eq!(found.copy, dir.path().join("wl-copy"));
            assert_eq!(found.paste, dir.path().join("wl-paste"));
            // Not a Wayland session, or the programs cannot be run.
            assert!(Wayland::detect(session(None, dir.path())).is_none());
            assert!(Wayland::detect(session(Some(""), dir.path())).is_none());
            fs::set_permissions(
                dir.path().join("wl-paste"),
                fs::Permissions::from_mode(0o644),
            )
            .unwrap();
            assert!(Wayland::detect(session(Some("wayland-0"), dir.path())).is_none());
        }

        #[test]
        fn wl_clipboard_copies_and_pastes_the_exact_text() {
            let dir = tempfile::tempdir().unwrap();
            tools(dir.path(), &["wl-copy", "wl-paste"]);
            let mut wayland = Wayland::detect(session(Some("wayland-0"), dir.path())).unwrap();
            // Nothing copied: wl-paste fails, which is an empty clipboard.
            assert_eq!(settled(|| wayland.get_text()), Err(Error::Empty));
            let text = "**source** 界\r\nlast line\n";
            settled(|| wayland.set_text(text)).unwrap();
            assert_eq!(
                fs::read_to_string(dir.path().join("clipboard")).unwrap(),
                text
            );
            assert_eq!(wayland.get_text().unwrap(), text);
            assert_eq!(
                fs::read_to_string(dir.path().join("copy-arguments")).unwrap(),
                "--type text/plain;charset=utf-8\n"
            );
            assert_eq!(
                fs::read_to_string(dir.path().join("paste-arguments")).unwrap(),
                "--no-newline\n"
            );
            // Bytes that are not text are not pasted.
            fs::write(dir.path().join("clipboard"), [0xff, 0xfe]).unwrap();
            assert_eq!(wayland.get_text(), Err(Error::Empty));
            // As the session's clipboard it is the system clipboard.
            let mut clipboard = Clipboard::with_backend(Box::new(wayland));
            assert_eq!(clipboard.copy("through pica"), Copied::Out);
            assert_eq!(clipboard.paste().as_deref(), Ok("through pica"));
            // Programs that have gone away are a missing clipboard.
            fs::remove_file(dir.path().join("wl-copy")).unwrap();
            assert_eq!(clipboard.copy("again"), Copied::Inside);
            assert_eq!(clipboard.paste().as_deref(), Ok("again"));
        }
    }

    #[test]
    fn normal_shutdown_waits_for_backend_drop() {
        struct DropSpy(Arc<AtomicUsize>);
        impl Backend for DropSpy {
            fn get_text(&mut self) -> Result<String, Error> {
                Ok("text".into())
            }
            fn set_text(&mut self, _: &str) -> Result<(), Error> {
                Ok(())
            }
        }
        impl Drop for DropSpy {
            fn drop(&mut self) {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
        }
        let dropped = Arc::new(AtomicUsize::new(0));
        let spy = dropped.clone();
        let mut worker = Worker::new(
            Box::new(move || Box::new(DropSpy(spy))),
            Duration::from_secs(1),
        );
        worker.get_text().unwrap();
        drop(worker);
        assert_eq!(dropped.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn timeout_disables_worker_without_retry_or_unbounded_ui_wait() {
        struct Blocked(mpsc::Receiver<()>);
        impl Backend for Blocked {
            fn get_text(&mut self) -> Result<String, Error> {
                let _ = self.0.recv();
                Ok("late".into())
            }
            fn set_text(&mut self, _: &str) -> Result<(), Error> {
                self.get_text().map(|_| ())
            }
        }
        let (release, wait) = mpsc::channel();
        let mut worker = Worker::new(
            Box::new(move || Box::new(Blocked(wait))),
            Duration::from_millis(10),
        );
        assert_eq!(worker.get_text(), Err(Error::TimedOut));
        assert!(worker.requests.is_none());
        assert_eq!(worker.get_text(), Err(Error::TimedOut));
        release.send(()).unwrap();
    }
}
