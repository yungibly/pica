# pica

[![CI](https://github.com/yungibly/pica/actions/workflows/ci.yml/badge.svg)](https://github.com/yungibly/pica/actions/workflows/ci.yml)

A small, quiet terminal text editor: jump to a file, read it, change a few lines, leave. It has the keys you use everywhere else, and shows Markdown rendered as you write.

```sh
brew install yungibly/tap/pica
pica notes.md
```

It opens however you launch it, takes your terminal's own colors and cursor, and stays out of the way. Configs, scripts, and commit messages get a plain, fast editor. Markdown also gets rendered headings, tables, code, and checklists that turn back into their exact source as soon as you edit them.

## Install

`brew install yungibly/tap/pica` works on macOS (Apple Silicon and Intel) and Linux x86_64. [Release archives](https://github.com/yungibly/pica/releases) contain the same binaries: extract one and put `pica` on your PATH. Linux needs glibc 2.35 or newer. There are no Linux ARM or Windows builds yet. All themes are built in; a Nerd Font is optional.

## Opening files

```sh
pica notes.md todo.md      # one tab each; the first is active
pica +120 src/main.rs      # open at line 120 (also: src/main.rs +120, +120:5)
pica src/main.rs:120:5     # line and column, when no file has that name
pica ~/projects            # choose a file in that folder
git log | pica             # read piped input into an unsaved buffer
pica -                     # read standard input explicitly
```

With no arguments, `pica` opens the picker over a blank page: choose a file, or press Esc and write. A missing file opens empty and is created when you save. `pica` works as `$EDITOR` and `$VISUAL`.

## Finding files and text

**Ctrl+P** lists every file of the project, at any depth. What just changed is on top, with how long ago, and then what you open most. A few letters are enough, in order and not even all correct: `clp` finds `src/clipboard.rs`, `work/pers` finds `src/workspace/persistence.rs`, and `app.rs:120` opens it at that line. A query that starts with `/`, `~`, `./` or `../` lists that folder instead.

**Ctrl+Shift+F**, or Tab in the picker, finds text in all those files as you type. A preview beside the list shows the file, or the match in its place. The project is the Git repository you are in, or else the folder; ignored files are left out, and no other program needs to be installed. To start on a blank page instead, press Ctrl+E and choose **Start with the picker or a blank page**. [More on the picker](docs/keys.md#the-picker).

## Keys

The keys are the ones other apps use, and in terminals that pass it on, Cmd works as in a Mac app. Press **F1** for help and **Ctrl+E** for every command with its key.

| Key | Action | Key | Action |
| --- | --- | --- | --- |
| Ctrl+S | Save | Ctrl+F | Find (F3 / Shift+F3: next / previous) |
| Ctrl+P | Go to a file; Tab there finds text | Ctrl+R / Alt+C in Find | Replace / match case |
| Ctrl+N | New tab | Ctrl+G | Go to line |
| Alt+, / Alt+. | Previous / next tab | Ctrl+K | Cut line; repeat to collect more |
| Ctrl+W / Ctrl+Q | Close tab / quit | Ctrl+D | Duplicate line or selection |
| Ctrl+Z / Ctrl+Y | Undo / redo | Ctrl+/ or Alt+/ | Comment or uncomment |
| Ctrl+C / X / V | Copy / cut / paste | Alt+↑ / Alt+↓ | Move lines |
| Ctrl+A | Select all | Home | Line text, then line start |
| Ctrl+R | Line numbers (code) or live/source view (Markdown) | Ctrl+B / Alt+I / Alt+T | Bold / italic / toggle task (Markdown) |

Enter keeps the current line's indentation and continues Markdown lists. Tab indents the way the file already does: a tab in a tab-indented file, otherwise spaces to the file's own width, so a Python or YAML file never gains a stray tab. Shift+Tab and Backspace take a level back out, and with a selection Tab indents the selected lines. In a Markdown list, Tab and Shift+Tab nest an item under the one above or lift it out.

The mouse places the caret and drags select; a double click selects a word and a triple click a line. PageUp and PageDown scroll a screen at a time.

To change a key, add a line such as `ctrl+j = duplicate` to `~/.config/pica/keys.conf`. [The full key reference](docs/keys.md) lists every key, the command names for that file, and terminal quirks.

## Markdown

Markdown opens in a live view. Text starts at the left edge and uses the whole window. Headings share one color, tables line up in columns under a thin rule, fenced code and front matter become labelled, highlighted surfaces, `> [!NOTE]` alerts become callouts, and task boxes can be clicked. Bold, italic, inline code, links, and images show their text without their markers, so a badge reads as its label. **Alt+L** or Ctrl+click follows a link: web and mail addresses go to your browser or mail program, a relative path opens that file in a tab, and `#heading` jumps to it. The status line shows where a link leads while the caret is on it. The block holding the caret always shows its exact source, so you edit what is in the file and nothing else changes. Ctrl+R switches to the plain numbered source view. pica remembers that choice for later Markdown files.

Lists continue on Enter; Enter on an empty item leaves the list. Tab nests an item under the one above it and Shift+Tab lifts it back out, with its own lines and children. Clicking a task box, or pressing Alt+T, changes only its `[ ]` / `[x]` marker. From Ctrl+E you can turn on an outline sidebar of the document's headings, jump to any heading, or switch documents by fuzzy name. Once on, the outline shows beside every Markdown document that has headings and stays out of the way of everything else. Footnotes, math, raw HTML, and other unsupported constructs stay visible as source.

Code files and plain text open as numbered source with highlighting for 41 languages, including Rust, Python, JavaScript, TypeScript, Go, C and C++, shell, SQL, HTML, CSS, JSON, YAML, TOML, and diffs. The highlighter is small and built in: it knows comments, strings, keywords, and literals, not full grammars. A line too long for the window wraps between words and continues under its own indentation; only a word longer than a row is broken inside. **Alt+Z** turns word wrap off: code, plain text, and Markdown source then keep each line on one row, the view scrolls sideways with the caret, and a `›` marks a line that runs on past the edge. The live view always wraps.

## Looks

The default **Terminal** theme uses your terminal's own background, foreground, and colors, so pica looks at home in light and dark terminals alike. Nothing is drawn as a bar: lists, help, and Find sit on the page itself, with one accent color. pica asks the terminal what its colors are, without waiting for the answer, to find fitting shades for code blocks, the selected row, and selected text. A terminal that does not say gets plainer marks and reverse video for selected text, and with `NO_COLOR` set there are no colors at all, only bold, faint, underlined and reversed text. **624 other themes**, including Catppuccin, Dracula, Nord, Gruvbox, Solarized, and Tokyo Night, are built in. Press Ctrl+E, choose **Choose theme**, and arrow through them to preview; Enter keeps one. `pica --list-themes` lists them, and `--theme NAME` picks one for a single launch. [Theme provenance and licenses](third_party/iterm2-themes/README.md) accompany the catalog.

A lone document is just the text and one dim line below it, with the file's name, a dot while it has unsaved changes, and where the caret is. Line endings other than LF, or a byte order mark, are named there too. Tabs appear when a second document opens, or above the text when the outline is showing. Indent guides for code are off until you choose them from Ctrl+E. **Nerd Font icons** are on by default in Ghostty, Kitty, and WezTerm outside tmux, and off elsewhere. Toggle them from Ctrl+E, or launch with `--icons nerd` or `--icons plain`.

Theme, icon, outline, guide, indentation, tab width, Find, word wrap, start, and view choices are saved to `$XDG_CONFIG_HOME/pica/settings.conf` (by default `~/.config/pica/settings.conf`), each on a line of its own; the rest of the file, comments included, stays as you wrote it. The last 500 files you opened are noted in `$XDG_STATE_HOME/pica`, so the picker can offer them first. `--no-state` disables preferences, recovery, and that list.

## Files and safety

- **Exact bytes.** Opening, viewing, and saving never reformat a file. Line endings, a BOM, and trailing whitespace are kept outside your edits.
- **Changed on disk.** The open file is checked about once a second. With no unsaved edits, pica reloads a changed file where you are, keeping the caret and the view on their lines; Ctrl+Z brings the previous text back. While a file keeps changing, the reloads that follow one another are a single undo step, back to the text from before the first, so they never push your own edits out of the undo history. A file found empty is given a second to be filled again before it is shown empty, since many programs write a file by emptying it first. With unsaved edits your text is never touched: pica tells you, and Reload (undoable) or Save as from Ctrl+E decides. The same goes for edits you have undone and could still redo, which a reload would drop. A changed disk version is never silently overwritten.
- **Careful saves.** Saves are atomic and keep the file's permissions, group, and (on macOS) extended attributes. A file opened through a symbolic link, as dotfile managers create, is saved to the file the link pointed to when opened. pica refuses saves if that link has moved, if the file has other hard links, if it belongs to another user, or if you cannot write it; Save as stays available.
- **Save as.** Ctrl+E → **Save as** starts from the document's own path with the name selected, and Tab completes folders and names. It asks before replacing an existing file and before creating a missing folder, and it refuses the same files a save refuses. A file that changed on disk is replaced only if you say so there.
- **Speed.** Typing stays around a millisecond or two whatever the file's size: only what is on screen is laid out and highlighted. Files over 256 KiB open in a plain source mode without Markdown rendering.
- **Links.** A link opens only when you ask, with Alt+L or Ctrl+click. Only `http`, `https`, and `mailto` addresses are handed to your browser or mail program, through `xdg-open` or `open`, as a single argument and never through a shell; other schemes are refused. Local links open existing text files in a tab and never create or run anything.
- **Limits.** Files must be UTF-8 text without NUL bytes, up to 8 MiB. Hostile Markdown, such as runaway emphasis, does not stall the editor; only lists nested tens of thousands deep take seconds. Control and bidirectional characters are shown as symbols, never sent to the terminal.
- **Unsaved work.** Closing without saving discards your changes for good. If pica never got to ask, because the terminal window closed, the connection dropped, or something crashed, unsaved edits to a file are kept, and pica offers them the next time you open that file: restore them as one unsaved change, discard them, or decide later. Untitled text goes with its window. Only a crash keeps it: the next start says so once, and it stays under Ctrl+E → **Recover lost text** for two weeks. Copies are written about once a second to `$XDG_STATE_HOME/pica/recovery`, where only you can read them, and never over your files.
- **Clipboard.** Ctrl+C/X/V use the system clipboard: natively on macOS and X11, and through `wl-copy` and `wl-paste` (wl-clipboard) on Wayland. Over SSH, or where no system clipboard can be reached, a copy goes to your terminal by OSC 52, which puts it on the clipboard of the machine you are sitting at in terminals that allow it (inside tmux: `set -g set-clipboard on`). Ctrl+V then pastes pica's own last copy, and your terminal's own paste, which always works and is inserted literally, brings the system clipboard. pica never asks the terminal to read your clipboard.

## Development

Building needs **Rust 1.89 or newer**.

```sh
cargo build --locked
cargo test --locked
cargo run --locked -- --snapshot --snapshot-size 100x30 README.md   # headless render
python3 tools/bench/typing.py --help                               # keystroke latency
```

- [Real-terminal test runner](tools/tui-test/README.md): drives the binary through a PTY and captures cells and PNGs; it runs on macOS and Linux.
- [Release guide](docs/releases.md): CI, archives, and the Homebrew tap.
- [Key reference](docs/keys.md) and [naming](docs/naming-shortlist.md).
- Earlier plans: [product](docs/product-plan.md), [technical](docs/technical-plan.md), [visual testing](docs/visual-testing-plan.md), and [checks](docs/prototype-checks.md).

pica was called Eymi through version 0.2.1. Its code is [MIT licensed](LICENSE); bundled themes and Rust dependencies keep their own notices in release archives.
