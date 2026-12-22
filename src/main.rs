mod app;
mod cli;
mod clipboard;
mod closing;
#[cfg(test)]
mod cpu_time;
mod file_io;
mod icons;
mod keeper;
mod keys;
mod links;
mod needle;
mod opener;
mod paths;
mod peek;
mod picker;
mod preview;
mod projection;
mod recovery;
mod replacement;
mod search;
mod search_highlight;
mod settings;
mod simulation;
mod syntax;
mod terminal;
mod terminal_colors;
mod text_search;
mod theme;
mod ui;
mod workspace;

use std::io::{self, IsTerminal, Write};

/// Piped input and files share the open limit; undo history is 32 MiB.
const MAX_BYTES: usize = 8 * 1024 * 1024;

fn main() {
    if let Err(error) = run() {
        // Not `eprintln`, which panics when the terminal is gone.
        let _ = writeln!(io::stderr(), "pica: {}", file_io::explain(&error));
        std::process::exit(1);
    }
}

fn run() -> io::Result<()> {
    let options = match cli::parse(std::env::args_os().skip(1))? {
        cli::Action::Help => {
            return tell(cli::HELP);
        }
        cli::Action::Version => {
            return tell(concat!("pica ", env!("CARGO_PKG_VERSION"), "\n"));
        }
        cli::Action::ListThemes => {
            let themes: String = theme::Theme::choices()
                .map(|theme| format!("{}\t{}\n", theme.id(), theme.name()))
                .collect();
            return tell(&themes);
        }
        cli::Action::Edit(options) => options,
    };
    theme::set_theme(options.theme.unwrap_or_default());
    // Headless snapshots stay reproducible regardless of the outer terminal.
    icons::set(options.icons.unwrap_or_else(|| {
        if options.snapshot {
            icons::IconSet::Plain
        } else {
            icons::IconSet::detect(|name| std::env::var(name).ok())
        }
    }));
    let mut read_stdin = false;
    let mut items = Vec::new();
    for target in options.targets {
        items.push(match target.input {
            cli::Input::File(path) => {
                let (path, position) = cli::locate(path, target.position);
                workspace::Launch::Path(path, position)
            }
            cli::Input::Stdin => {
                read_stdin = true;
                workspace::Launch::Piped(stdin_text()?, target.position)
            }
        });
    }
    // Like micro, piped input with no file opens as a buffer: `cmd | pica`.
    if items.is_empty() && stdin_is_piped() {
        read_stdin = true;
        items.push(workspace::Launch::Piped(stdin_text()?, options.position));
    }
    let alone = items.is_empty();
    let mut app = workspace::Workspace::launch(items)?;
    if options.source {
        app.show_source();
    }
    if options.no_wrap {
        app.set_wrap(false);
    }
    if options.snapshot {
        app.begin(false);
        return tell(&simulation::snapshot(
            &mut app,
            options.size.0,
            options.size.1,
        )?);
    }
    // Keys come from the terminal. After reading piped input, Crossterm
    // falls back to /dev/tty for them; otherwise stdin must be a terminal.
    if !io::stdout().is_terminal() || !(io::stdin().is_terminal() || read_stdin && has_tty()) {
        return Err(io::Error::other(
            "Interactive mode needs a terminal; use --snapshot for a headless render",
        ));
    }
    app.enable_system_clipboard();
    // From here on there may be something to put in order before leaving.
    closing::watch();
    if !options.no_state {
        match settings::directories() {
            Ok((config, state)) => {
                app.enable_state(&config, &state, options.theme.is_some());
                if let Some(icons) = options.icons {
                    icons::set(icons);
                }
                // The flag outlasts the remembered choice, for this launch.
                if options.no_wrap {
                    app.set_wrap(false);
                }
            }
            Err(error) => app.editor_mut().news(error.to_string()),
        }
    }
    app.begin(alone);
    if !terminal::run(&mut app)? {
        // Not success: a program that started pica to edit a file must not
        // take a closed window for a finished edit.
        std::process::exit(closing::status());
    }
    Ok(())
}

/// Write to standard output. Whoever reads it may stop early, as `head` does;
/// `print` would panic there.
fn tell(text: &str) -> io::Result<()> {
    let mut out = io::stdout().lock();
    match out.write_all(text.as_bytes()).and_then(|()| out.flush()) {
        Err(error) if error.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        result => result,
    }
}

fn stdin_text() -> io::Result<String> {
    file_io::read_input(io::stdin().lock(), MAX_BYTES)
}

/// A pipe or redirected file, not a terminal or a device such as /dev/null.
#[cfg(unix)]
fn stdin_is_piped() -> bool {
    use std::os::{fd::AsFd, unix::fs::FileTypeExt};
    let Ok(descriptor) = io::stdin().as_fd().try_clone_to_owned() else {
        return false;
    };
    std::fs::File::from(descriptor)
        .metadata()
        .is_ok_and(|metadata| metadata.file_type().is_fifo() || metadata.is_file())
}

#[cfg(not(unix))]
fn stdin_is_piped() -> bool {
    !io::stdin().is_terminal()
}

#[cfg(unix)]
fn has_tty() -> bool {
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/tty")
        .is_ok()
}

/// Crossterm's Windows backend reads the console, not standard input.
#[cfg(not(unix))]
fn has_tty() -> bool {
    true
}
