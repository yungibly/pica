use crate::{
    closing,
    file_io::explain,
    terminal_colors::{Colors, Tally, truecolor},
    theme,
    workspace::Workspace as App,
};
#[cfg(unix)]
use crossterm::event::{KeyboardEnhancementFlags, PushKeyboardEnhancementFlags};
use crossterm::{
    cursor::Show,
    event::{
        self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
        PopKeyboardEnhancementFlags,
    },
    execute, queue,
    terminal::{
        BeginSynchronizedUpdate, EndSynchronizedUpdate, EnterAlternateScreen, LeaveAlternateScreen,
        disable_raw_mode, enable_raw_mode,
    },
};
use ratatui::{Terminal, backend::CrosstermBackend};
use std::{
    io::{self, Write},
    panic::PanicHookInfo,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicU8, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

const RAW: u8 = 1;
const ALTERNATE: u8 = 2;
const KEYBOARD: u8 = 4;
const MOUSE: u8 = 8;
const PASTE: u8 = 16;

#[derive(Default)]
struct TerminalState(AtomicU8);

impl TerminalState {
    fn mark(&self, mode: u8) {
        self.0.fetch_or(mode, Ordering::SeqCst);
    }

    fn enter(
        &self,
        output: &mut impl Write,
        enable_raw: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<()> {
        enable_raw()?;
        self.mark(RAW);

        // These commands can fail after writing part of their escape sequences.
        self.mark(ALTERNATE);
        execute!(output, EnterAlternateScreen)?;

        // No synchronous capability query: Crossterm 0.28 can wait indefinitely
        // for a missing reply. Unsupported ANSI terminals retain legacy input.
        // This command is unavailable with Crossterm's legacy Windows backend.
        #[cfg(unix)]
        {
            queue!(
                output,
                PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
            )?;
            // Only a complete push may be popped. Record it before flushing,
            // since a failed flush may already have sent it to the terminal.
            self.mark(KEYBOARD);
            output.flush()?;
        }

        self.mark(MOUSE);
        execute!(output, EnableMouseCapture)?;
        self.mark(PASTE);
        execute!(output, EnableBracketedPaste)?;
        // The cursor's shape is the user's own: nothing sets it, and so
        // nothing has to put it back.
        Ok(())
    }

    /// Give the screen back, and every mode but the raw one, so that what the
    /// terminal still sends is neither echoed nor handed to anyone.
    fn leave(&self, output: &mut impl Write) {
        // The panic hook runs before unwinding drops the guard. Claim cleanup
        // once, including on initialization errors, so a second pop cannot
        // touch the main screen's independent keyboard stack.
        let modes = self.0.fetch_and(RAW, Ordering::SeqCst);
        if modes & PASTE != 0 {
            let _ = execute!(output, DisableBracketedPaste);
        }
        if modes & MOUSE != 0 {
            let _ = execute!(output, DisableMouseCapture);
        }
        if modes & KEYBOARD != 0 {
            let _ = execute!(output, PopKeyboardEnhancementFlags);
        }
        if modes & ALTERNATE != 0 {
            let _ = execute!(output, LeaveAlternateScreen);
            let _ = execute!(output, Show);
        }
    }

    fn restore(&self, output: &mut impl Write, disable_raw: impl FnOnce() -> io::Result<()>) {
        self.leave(output);
        if self.0.swap(0, Ordering::SeqCst) & RAW != 0 {
            let _ = disable_raw();
        }
    }
}

type PanicHook = Box<dyn Fn(&PanicHookInfo<'_>) + Send + Sync + 'static>;

struct TerminalGuard {
    state: Arc<TerminalState>,
    previous_hook: Option<Arc<PanicHook>>,
    /// What the first panic in the background had to say.
    failure: Arc<Mutex<Option<String>>>,
}

impl TerminalGuard {
    fn new() -> Self {
        let state = Arc::new(TerminalState::default());
        let previous_hook = Arc::new(std::panic::take_hook());
        let failure = Arc::new(Mutex::new(None));
        let hook_state = state.clone();
        let hook_previous = previous_hook.clone();
        let hook_failure = failure.clone();
        let editor = thread::current().id();
        std::panic::set_hook(Box::new(move |info| {
            let thread = thread::current();
            if thread.id() != editor {
                // The editor goes on without this thread, on the screen it
                // has: what there is to say waits until it is done with it.
                let mut failure = hook_failure.lock().unwrap_or_else(PoisonError::into_inner);
                failure.get_or_insert_with(|| {
                    format!("the {} thread {info}", thread.name().unwrap_or("unnamed"))
                });
                return;
            }
            hook_state.restore(&mut io::stdout(), disable_raw_mode);
            hook_previous(info);
        }));
        Self {
            state,
            previous_hook: Some(previous_hook),
            failure,
        }
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        self.state.restore(&mut io::stdout(), disable_raw_mode);
        let failure = self
            .failure
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(failure) = failure {
            // Not `eprintln`, which panics where standard error is gone.
            let _ = writeln!(io::stderr(), "pica: {failure}");
        }
        // Rust forbids replacing the hook while this thread is panicking.
        // The installed hook's state is already empty in that case.
        if !thread::panicking() {
            drop(std::panic::take_hook());
            if let Some(previous) = self.previous_hook.take() {
                let hook = Arc::try_unwrap(previous)
                    .unwrap_or_else(|shared| Box::new(move |info| shared(info)));
                std::panic::set_hook(hook);
            }
        }
    }
}

/// Edit until the user quits or the window closes. Quitting leaves nothing
/// behind; a closed window keeps the unsaved edits to files, and only those.
/// Returns whether the user quit.
pub fn run(app: &mut App) -> io::Result<bool> {
    // Crossterm would answer NO_COLOR by sending every change of color as a
    // reset of all attributes, and selected text would look like any other.
    crossterm::style::force_color_output(true);
    theme::set_colorless(env("NO_COLOR").is_some_and(|value| !value.is_empty()));
    let guard = TerminalGuard::new();
    let mut output = io::stdout();
    guard.state.enter(&mut output, enable_raw_mode)?;
    let mut terminal = Terminal::new(CrosstermBackend::new(output))?;
    let mut colors = Colors::new(env);
    let result = edit(app, &mut terminal, &mut colors);
    if app.should_exit {
        let finished = app.finish_state();
        drop(terminal);
        if colors.expected(Instant::now()) {
            // Those answers would land in the shell. The screen goes back
            // first, so that quitting looks as quick as it always is.
            guard.state.leave(&mut io::stdout());
            #[cfg(unix)]
            let _ = hear_out(&mut io::stdout());
        }
        drop(guard);
        if let Err(error) = finished {
            // Worth a word, but what the user came to do is done. A program
            // that started pica to edit a file must not take it for failed.
            let words = "A copy of unsaved text could not be removed";
            let _ = writeln!(io::stderr(), "pica: {words} · {}", explain(&error));
        }
        return Ok(true);
    }
    match result {
        Err(error) if !closing::lost(&error) => Err(error),
        _ => {
            // Dropping it would show the cursor, which the guard does too,
            // and would panic where standard error went with the terminal.
            std::mem::forget(terminal);
            app.close_window()?;
            Ok(false)
        }
    }
}

/// Where Crossterm reads keys.
#[cfg(unix)]
fn keys() -> io::Result<std::fs::File> {
    use std::{fs::File, io::IsTerminal, os::fd::AsFd};
    let stdin = io::stdin();
    if stdin.is_terminal() {
        Ok(File::from(stdin.as_fd().try_clone_to_owned()?))
    } else {
        File::open("/dev/tty")
    }
}

/// Waits for input, and notices the answer that Crossterm keeps to itself.
#[derive(Default)]
struct Input {
    #[cfg(unix)]
    keys: Option<std::fs::File>,
    tally: Tally,
    /// Crossterm holds events it has already read.
    more: bool,
}

impl Input {
    fn new() -> Self {
        Self {
            #[cfg(unix)]
            keys: keys().ok(),
            ..Self::default()
        }
    }

    /// Whether there is an event to read, after waiting for at most `most`.
    fn poll(&mut self, colors: &mut Colors, most: Duration) -> io::Result<bool> {
        #[cfg(unix)]
        if let Some(keys) = &self.keys
            && colors.expected(Instant::now())
        {
            use std::os::fd::AsRawFd;
            const MOMENT: Duration = Duration::from_millis(1);
            // Crossterm would sit out its wait although that answer came, so
            // the wait is here. It does not end for a new window size, and
            // is kept short for that.
            const STEP: Duration = Duration::from_millis(50);
            let keys = keys.as_raw_fd();
            let ready = self.more || closing::readable(keys, most.min(STEP));
            let mut before = closing::unread(keys);
            if ready && !self.more {
                // What comes between the count and the reading would be
                // missed, and answers come close together.
                for _ in 0..10 {
                    std::thread::sleep(MOMENT);
                    let settled = before == closing::unread(keys);
                    before = closing::unread(keys);
                    if settled {
                        break;
                    }
                }
            }
            // With nothing there, this only asks for a new window size.
            self.more = event::poll(if ready { MOMENT } else { MOMENT / 10 })?;
            self.tally
                .taken(before.saturating_sub(closing::unread(keys)));
            // When the machine is busy, Crossterm's time can be up before it
            // looks at what it has. So it is asked twice.
            if ready && !self.more {
                self.more = event::poll(MOMENT)?;
                if !self.more && self.tally.kept() {
                    colors.named();
                }
            }
            return Ok(self.more);
        }
        self.tally = Tally::default();
        self.more = event::poll(most)?;
        Ok(self.more)
    }

    /// The next event, without what belongs to an answer.
    fn read(&mut self, colors: &mut Colors) -> io::Result<Vec<event::Event>> {
        let event = event::read()?;
        let events = colors.take(event.clone(), Instant::now());
        self.tally.handed(&event, !events.is_empty());
        Ok(events)
    }
}

/// How long to stay for a terminal that does not even say that it is well.
#[cfg(unix)]
const FAREWELL: Duration = Duration::from_secs(1);

/// Read and drop what the terminal still has to answer. It answers in order,
/// and nearly every terminal answers the question how it is, so once it has,
/// the rest is in. That has not been asked before, so unlike what the
/// terminal is, its answer cannot be an earlier one.
#[cfg(unix)]
fn hear_out(output: &mut impl Write) -> io::Result<()> {
    let input = keys()?;
    output.write_all(b"\x1b[5n")?;
    output.flush()?;
    until_well(&input, Instant::now() + FAREWELL)
}

/// Read up to the end of an answer like `ESC [ 0 n`, and stop right there:
/// what follows was typed for the shell.
#[cfg(unix)]
fn until_well(mut input: &std::fs::File, end: Instant) -> io::Result<()> {
    use std::{io::Read, os::fd::AsRawFd};
    const OPENING: &[u8] = b"\x1b[";
    let mut matched = 0;
    let mut byte = [0];
    while closing::readable(
        input.as_raw_fd(),
        end.saturating_duration_since(Instant::now()),
    ) && input.read(&mut byte)? == 1
    {
        matched = match byte[0] {
            b'n' if matched > OPENING.len() => return Ok(()),
            b'0'..=b'9' if matched >= OPENING.len() => matched + 1,
            next if OPENING.get(matched) == Some(&next) => matched + 1,
            next => usize::from(next == OPENING[0]),
        };
    }
    Ok(())
}

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

fn edit(
    app: &mut App,
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    colors: &mut Colors,
) -> io::Result<()> {
    let mut redraw = true;
    let mut input = Input::new();
    let mut awaited = !theme::colorless() && colors.awaited(Instant::now());
    theme::set_awaited(awaited);
    while !app.should_exit && !closing::closing() {
        if redraw {
            // Present each frame atomically where the terminal supports it.
            queue!(terminal.backend_mut(), BeginSynchronizedUpdate)?;
            terminal.draw(|frame| app.draw(frame))?;
            execute!(terminal.backend_mut(), EndSynchronizedUpdate)?;
        }
        // The first frame is out before anything is asked.
        if theme::current_theme() == theme::Theme::Terminal
            && !theme::colorless()
            && let Some(question) = colors.question(redraw, Instant::now())
        {
            let output = terminal.backend_mut();
            output.write_all(question.as_bytes())?;
            Write::flush(output)?;
        }
        redraw = false;
        // With `use-dev-tty`, a closed terminal ends this wait. Crossterm's
        // default reader would try to read it forever. A wait of zero reads
        // nothing at all, and `patience` never asks for one.
        let patience = colors.patience(app.patience(), Instant::now());
        let events = if input.poll(colors, patience)? {
            input.read(colors)?
        } else {
            colors.expire(Instant::now())
        };
        for event in events {
            if !app.should_exit {
                app.handle_event(event);
            }
            redraw = true;
        }
        if let Some(report) = colors.report() {
            redraw |= theme::set_reported(Some(report), truecolor(env));
        }
        if awaited && !colors.awaited(Instant::now()) {
            awaited = false;
            redraw |= theme::set_awaited(false);
        }
        if closing::closing() {
            break;
        }
        redraw |= app.tick();
    }
    // Out here, because the window can close at any point above.
    if !app.should_exit {
        catch_up(app, colors);
    }
    Ok(())
}

/// What was typed before the window closed still counts, if it is here. That
/// can be a good deal, with saves among it, when pica was waiting for a slow
/// disk. The limit is for a terminal that never stops. An answer about colors
/// is still not typing.
fn catch_up(app: &mut App, colors: &mut Colors) {
    let end = Instant::now() + Duration::from_secs(3);
    while !app.should_exit
        && Instant::now() < end
        && event::poll(Duration::from_millis(1)).unwrap_or(false)
        && let Ok(event) = event::read()
    {
        for event in colors.take(event, Instant::now()) {
            app.handle_event(event);
        }
    }
}

#[cfg(all(test, unix))]
#[path = "terminal_tests.rs"]
mod tests;
