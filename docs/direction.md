# Direction: 0.5

This is the current statement of what pica is for and how it should look and
behave. Where an older plan in this folder disagrees, this one wins.

## What pica is

A small, full-screen terminal editor for someone whose code is mostly written
by agents: jump to a file, read it, change a few lines, leave. It works like a
GUI editor. There are no modes, the mouse works, and the keys are the ones
other apps use. The picker is the heart of it.

It is not an IDE. No language servers, no plugins, no file tree. It is not a
notes app either: it keeps nothing the user chose not to save.

Three rules settle most questions:

1. **Quiet.** pica speaks when the user has to do something, or to confirm in
   a word what they just did. It never explains its own plumbing.
2. **The terminal's own.** The user's colors, the user's cursor, the full
   width of the window.
3. **GUI habits win.** Where micro or nano and an ordinary GUI app disagree
   about a key, the GUI app is right.

## Look

- Text starts at the left edge and uses the full width. No centered column, no
  side margins, no marks hanging in a margin. Live and source views of the
  same document start in the same place, apart from source line numbers.
- pica never sets the cursor's shape. The terminal's own cursor is used
  everywhere, including in fields.
- One dim line at the bottom, on the page's own background: the file name, a
  dot when there are unsaved changes, and `line:column` at the right. Nothing
  else while idle. An unusual fact worth knowing, such as CRLF line endings or
  a byte order mark, may join it. No key hints, language, word count, or
  "UTF-8 · LF".
- All headings share one color. Weight and the words do the rest.
- Rendered tables have a dim header, a thin rule under it, and no box. Code
  blocks sit on a faint surface. Callouts keep a colored bar and title.
- The command list, help, find, and questions share this look: no reversed
  bars, little or no border, one accent color.
- In the default Terminal theme, faint surfaces (the selected row, the caret
  line, code blocks) and the selection come from the terminal's real
  background when it reports one. When it does not, the fallback uses only the
  terminal's own ANSI colors and still reads well. Asking must never delay
  startup noticeably, hang, or let a late answer reach the document as typing.
- The other built-in themes keep working and get the same layout.

## Messages

- Messages appear on the bottom line beside the file name, in plain text, and
  go away with the next key or after a few seconds.
- Red is only for something that failed and needs the user: a save that did
  not happen, or a file that changed on disk under unsaved edits.
- A copy says `Copied`. It does not say where to, or what was tried first.
  Trying a native clipboard that is not there is not an error. Only a copy that
  reached nothing outside pica says so, briefly, and not in red.

## Keys

- **Cmd** (reported as Super through the enhanced keyboard protocol) does what
  it does in a Mac app wherever the terminal passes it on: C, X, V, Z, Shift+Z,
  S, A, F, P, O, N, T, W, Q, Shift+F; Left and Right for the line's ends, Up and
  Down for the document's, Backspace to delete to the line's start. A key held
  with Cmd that pica does not know does nothing. It never types a character.
- **Ctrl+P** and **Ctrl+O** open the picker on files. **Ctrl+Shift+F** opens it
  on text. Terminals that cannot send Ctrl+Shift+F reach text with Tab in the
  picker, or from Ctrl+E.
- **Ctrl+N** and Ctrl+T make a new tab, **Ctrl+W** closes one, **Ctrl+Q** quits
  and asks about unsaved files. **Ctrl+G** and Ctrl+L go to a line. **F1** is
  help. **Ctrl+E** stays the list of every command, with Ctrl+Shift+P as well.
- In Find, Enter and Shift+Enter, Down and Up, and F3 and Shift+F3 move between
  matches.
- `keys.conf` keeps working and can name `cmd`.

## The picker

One full-screen view with two modes, **files** and **text**. Tab switches
between them and keeps what was typed. The list is on the left and a preview is
on the right; a narrow window drops the preview. The mouse works on rows, and
the wheel scrolls whichever side it is over.

**Files.** Every file in the project, at any depth. The project is the Git
repository around the working folder, or the working folder itself. Ignored
files, `.git`, and binaries are left out. Matching is fuzzy and forgiving,
favors the file name over its folders, and highlights the letters it matched.

Before anything is typed, the order is: files that just changed, newest first,
with how long ago in green; then files the user opens often and recently; then
the rest. While typing, the match decides and those same signals break near
ties. A fresh clone or a branch switch gives every file a new modification
time, and that must not read as everything having just changed. The changed
group is short enough that it never pushes out the files the user lives in. The
file already in front of the user is never the first suggestion.

A query that begins with `/`, `~`, `./`, or `../` lists that folder instead,
so files outside the project can be opened too. This replaces the old
single-folder file browser.

**Text.** Results as the user types: grouped by file, each with its line number
and a snippet with the match highlighted. The preview shows the match in place,
and Enter opens the file at it. Matching is literal, and ignores case unless the
query has a capital.

**Always.** Typing never waits for the disk. Listing and searching run in the
background, show results as they come, and stop when the query moves on. A
folder as large as a home directory stays responsive and bounded. pica does not
need `fd`, `rg`, or `git` to be installed.

## Starting

- `pica file` opens the file. `pica folder` opens the picker there.
- `pica` alone opens the picker over a blank page. Esc leaves the blank page.
  The setting `start = blank` in `settings.conf` skips the picker, and Ctrl+E
  has a command that switches it, so it can be found without the file.
- Piped input still opens as a buffer, with no picker.

## Unsaved work

- Closing or quitting and choosing not to save discards the text for good.
- Closing the terminal window counts as closing. Untitled text goes with it.
  Unsaved edits to a real file are kept, because a dropped connection looks
  the same from here.
- After a real crash, untitled text is kept as well. The next start says so
  once, on the quiet line, and never again. It stays under Ctrl+E for two
  weeks and is then removed.
- Kept edits to a file are mentioned only when that file is opened again: pica
  asks whether to restore or discard them. Edits that match what is on disk are
  dropped without a word.
- Nothing about recovery is ever shown for a file the user did not open.
