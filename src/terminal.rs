use crate::{
    closing,
    terminal_colors::{Colors, truecolor},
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

    fn restore(&self, output: &mut impl Write, disable_raw: impl FnOnce() -> io::Result<()>) {
        // The panic hook runs before unwinding drops the guard. Claim cleanup
        // once, including on initialization errors, so a second pop cannot
        // touch the main screen's independent keyboard stack.
        let modes = self.0.swap(0, Ordering::SeqCst);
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
        if modes & RAW != 0 {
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
    let guard = TerminalGuard::new();
    let mut output = io::stdout();
    guard.state.enter(&mut output, enable_raw_mode)?;
    let mut terminal = Terminal::new(CrosstermBackend::new(output))?;
    let mut colors = Colors::new(env);
    let result = edit(app, &mut terminal, &mut colors);
    if app.should_exit {
        let finished = app.finish_state();
        // Answers still on their way would land in the shell.
        while let Some(wait) = colors.farewell(Instant::now())
            && matches!(event::poll(wait), Ok(true))
            && let Ok(event) = event::read()
        {
            colors.take(event, Instant::now());
        }
        finished?;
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

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

fn edit(
    app: &mut App,
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    colors: &mut Colors,
) -> io::Result<()> {
    let mut redraw = true;
    while !app.should_exit && !closing::closing() {
        if redraw {
            // Present each frame atomically where the terminal supports it.
            queue!(terminal.backend_mut(), BeginSynchronizedUpdate)?;
            terminal.draw(|frame| app.draw(frame))?;
            execute!(terminal.backend_mut(), EndSynchronizedUpdate)?;
        }
        // The first frame is out before anything is asked.
        if theme::current_theme() == theme::Theme::Terminal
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
        let events = if event::poll(patience)? {
            colors.take(event::read()?, Instant::now())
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
