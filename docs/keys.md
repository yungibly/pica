# Keys

pica uses the keys of an editor with windows and menus: what Ctrl+S, Ctrl+C,
Ctrl+W or Ctrl+Q does elsewhere, it does here. F1 shows a short reference
inside the editor, and Ctrl+E lists every command with its key.

## Cmd on a Mac

A terminal that passes the Cmd key on (Ghostty, kitty, WezTerm and others
with the enhanced keyboard protocol) can use it in pica as in any Mac app,
in the text and in every field, also over SSH from a Mac. Many terminals keep
some of these for themselves; the keys below always work.

| Key | Same as |
| --- | --- |
| Cmd+C, X, V, A | Ctrl+C, X, V, A |
| Cmd+Z / Cmd+Shift+Z | Ctrl+Z / Ctrl+Y |
| Cmd+S / Cmd+Shift+S | Ctrl+S / Ctrl+Shift+S |
| Cmd+F, then Cmd+G / Cmd+Shift+G | Ctrl+F, F3 / Shift+F3 |
| Cmd+P, Cmd+O, Cmd+Shift+F, Cmd+Shift+P | The same with Ctrl |
| Cmd+N, T, W, Q, B, I, / | The same with Ctrl |
| Cmd+Left / Cmd+Right | Start / end of the line |
| Cmd+Up / Cmd+Down | Start / end of the file |
| Cmd+Backspace | Delete to the start of the line |

Shift with the arrows selects. Any other key with Cmd does nothing.

## Files and tabs

| Key | Action |
| --- | --- |
| Ctrl+S | Save |
| Ctrl+Shift+S | Save under another name or in another place; see below |
| Ctrl+P or Ctrl+O | Go to a file; see [the picker](#the-picker) |
| Ctrl+Shift+F | Find text in every file |
| Ctrl+N or Ctrl+T | New untitled Markdown tab |
| Alt+, / Alt+. | Previous / next tab |
| Ctrl+PageUp / Ctrl+PageDown | Previous / next tab |
| Ctrl+W | Close the current tab, asking first if it has unsaved changes. Closing the last tab quits. |
| Ctrl+Q | Quit, asking about every tab with unsaved changes |
| Ctrl+E, then "Reload" | Reload the file from disk. A file that changes while you have no unsaved edits, and none undone that Ctrl+Y could redo, reloads by itself; such reloads one after another, with no edit of yours between them, undo as one step. |

## Save as

Ctrl+S in a document that has no file yet, or Ctrl+Shift+S in any, asks
for a path. It starts from the document's own path with the name selected,
so typing renames it in the same folder; an untitled document starts in the
working folder.

| Key | Action |
| --- | --- |
| Enter | Save. A new name saves at once. |
| Tab | Complete the folder or name from what is on disk. When several match, they are listed and the path is completed as far as they agree. |
| Y / N | Answer when pica asks before replacing an existing file or creating a missing folder. N goes back to the path. Enter creates the folder, but never replaces a file. |
| Left / Right, Home / End, Shift with them | Move and select in the path; with Ctrl or Alt, Left / Right move by word |
| Ctrl+A, Ctrl+U | Select the whole path; clear it |
| Ctrl+C / Ctrl+X / Ctrl+V, Ctrl+Z / Ctrl+Y | Copy, cut and paste; undo and redo, in the path |
| Esc or Ctrl+W | Cancel |

`~` is your home folder. A path that starts with `/` or `~`, pasted, or
typed over the selected name, replaces the whole path. Saving onto a file
asks first and then replaces it atomically, keeping its permissions. pica
never asks about, and never replaces, a folder, a file with other hard
links, a read-only file or another user's file: choose another name for
those. Saving a document onto its own file is an ordinary save, unless the
file changed on disk since you opened it; then Save as asks whether to
replace the version on disk.

## The picker

Ctrl+P or Ctrl+O opens the picker on files, and Ctrl+Shift+F opens it on
text. `pica` on its own starts with it, over a blank page that Esc leaves
you on. The list is on the left; on the right, in a window at least 90
columns wide, is the file you are on.

| Key | Action |
| --- | --- |
| Letters | Narrow the list. The usual editing keys work in the query, and so does a paste. |
| Up / Down, PageUp / PageDown, Ctrl+Home / Ctrl+End | Choose |
| Enter, or a click | Open |
| Tab | Switch between files and text, keeping the query |
| Shift+Up / Shift+Down, Shift+PageUp / Shift+PageDown | Scroll the preview. The mouse wheel scrolls the side it is over. |
| Ctrl+P or Ctrl+O | Choose the next file; from text, go back to files |
| Ctrl+F | Find text |
| Esc or Ctrl+W | Close the picker |

**Files** are those of the Git repository around the folder pica was started
in, or of that folder when there is none. `pica folder` looks in that folder
alone. What Git ignores is left out, and so are binary files and other
worktrees of the same repository; other hidden files are there. Before you
type, files that somebody changed in the last day come first, newest on top,
with how long ago in green; then the ones you open most; then the others,
last changed first. A clone or a switch of branches does not count as a
change, and files that only came with one are listed by path at the end.

Letters need only appear in order, and the name of a file counts for more
than its folders: `wst` finds `workspace/state_tests.rs`. Two letters that
changed places, or one too many, are forgiven. Several words all have to
match, in any order, and a part of a path works too: `work/pers`. A line
number at the end, as in `app.rs:120` or `app.rs:120:5`, opens the file there.

A query that begins with `/`, `~`, `./` or `../` lists that folder instead,
ignored files included. Enter or `/` goes into the folder you are on.

**Text** is looked for in the same files as you type, exactly as written. Case
counts only when the query has a capital. Enter opens the file with the match
selected, and F3 goes on to the next one in it. Opening it again starts from
the last query, or from what you had selected.

To start with a blank page instead of the picker, choose "Start with the
picker or a blank page" from Ctrl+E, or put `start = blank` in
`settings.conf`. pica remembers the last 500 files you opened, in its state
folder; `--no-state` leaves that out.

## Editing

| Key | Action |
| --- | --- |
| Ctrl+Z / Ctrl+Y | Undo / redo (Ctrl+Shift+Z also redoes). Typing goes back a word at a time, and a run of Backspace or Delete as a whole. |
| Ctrl+C / Ctrl+X / Ctrl+V | Copy / cut / paste the selection |
| Ctrl+K | Cut the current line, or every line the selection touches. Pressing it again right away adds the next line to the same clipboard entry; each cut is still its own undo step. |
| Ctrl+D | Duplicate the selection, or the current line when nothing is selected |
| Ctrl+/ or Alt+/ | Comment or uncomment the current or selected lines |
| Tab | Indent to the next stop, the way the file is indented; with a selection, indent the selected lines |
| Shift+Tab | Outdent the current or selected lines |
| Ctrl+] / Ctrl+[ | Indent / outdent lines |
| Alt+Up / Alt+Down | Move lines up / down |
| Alt+Shift+Up / Alt+Shift+Down | Duplicate lines above / below |
| Enter | New line that keeps the current line's indentation |
| Alt+Enter or Shift+Enter | Plain new line, without indentation or list continuation |
| Backspace / Delete | Delete a character; Backspace in a line's leading spaces returns to the previous indent stop |
| Ctrl+Backspace / Ctrl+Delete | Delete a word (Alt also works) |
| Ctrl+U or Ctrl+Shift+Backspace | Delete to the start of the line, or the selection |

Enter copies the spaces and tabs at the start of the current line, up to the
caret, in every kind of file, including fenced code in Markdown. A line left
holding only that indentation is cleared, as micro does, so no trailing
whitespace stays behind. New lines use the line ending around them (LF, CRLF
or CR), and so do pasted ones, whatever they were copied from.

Tab follows the file. A file whose lines start with tabs gets a tab; a file
indented with spaces gets spaces to its own width, read from the most common
step between its lines, so Tab never mixes the two. A line that carries on
an argument list or a command, after a comma or a backslash, does not count
as a step. A file with no
indentation yet uses its type's convention: tabs for Makefiles, Go and
tab-separated values, two spaces for YAML, JSON, JavaScript, TypeScript, HTML,
CSS, Ruby and a few others, and four spaces otherwise. Tab characters are
drawn four columns wide; **Tab width** in Ctrl+E changes that to two or
eight, in every file. To use one style in every file, choose
**Indentation: tabs or spaces** from Ctrl+E: tabs, or two, four or eight
spaces; "Follow each file" returns to the default. Indenting a selection
leaves its empty lines empty.

Comments use the file's language: `//` for Rust, C, Go, JavaScript and
similar, `#` for Python, shell, YAML, TOML and plain text, `--` for SQL, Lua
and Haskell, and `/* */` for CSS. Markdown and HTML use `<!-- -->`; inside a
Markdown code fence the fence's language decides, and front matter uses `#`.
If every selected non-blank line is already commented, the markers are
removed; otherwise every non-blank line is commented at the block's smallest
indentation. The whole change is one undo step.

## Moving and selecting

| Key | Action |
| --- | --- |
| Arrows | Move. Up on the first row goes to the start of the text, and Down on the last to its end. |
| Shift+arrows | Extend the selection |
| Ctrl+Left / Ctrl+Right | Move by word (Alt also works, as do Alt+B / Alt+F) |
| Home | Start of the row. On a line's first row, or pressed again from the start of a later one: the first non-blank character of the line, then the line start. |
| Shift+Home | Extend the selection the same way |
| End | End of the row; press again for the end of the line |
| Ctrl+Home / Ctrl+End | Start / end of the file |
| PageUp / PageDown | Scroll a screen. The caret moves with the view and keeps its row on screen; at either end of the file it goes on to the first or last line. |
| Ctrl+G or Ctrl+L | Go to a line, or `line:column` |
| Ctrl+A | Select all |
| Click, Shift+click, drag | Place the caret, extend the selection to the pointer, select. A click on a line number goes to the start of that line. Held past the top or bottom of the window, a drag scrolls and goes on selecting. |
| Double click | Select the word; dragging on extends word by word |
| Triple click | Select the whole line; dragging on extends line by line |
| Alt+L | Open the link under the caret |
| Ctrl+click | Open the link under the pointer |

A double click keeps `can't` and `3.14` whole and stops at the dots and
colons between names, so it selects `name` in `self.name`. On a space or a
punctuation mark it selects that run. In the live Markdown view the first
click may reveal a block's source and move its text; the second click still
selects the word first clicked.

## Finding and replacing

| Key | Action |
| --- | --- |
| Ctrl+F | Find, ignoring letter case. The selection, if any, becomes the query. |
| Alt+C, in Find | Match case, or ignore it again; the **Aa** toggle beside the count does the same |
| F3 / Shift+F3 | Next / previous match. With Find closed, they reuse the last query, from whichever tab; with no query yet, they open Find. |
| Enter / Shift+Enter, or Down / Up | Next / previous match, in Find |
| PageUp / PageDown, in Find | Scroll the text a screen without leaving the current match |
| Ctrl+R, in Find | Expand Find to Replace |
| Tab | Switch between the Find and With fields |
| Enter, in With | Replace this match and go to the next |
| Alt+R / Alt+A | Replace one / replace all |
| Ctrl+Z / Ctrl+Y, in Find | Undo / redo the replacement just made, or else the typing in the field |
| Ctrl+S, in Find | Save, and stay in Find |
| Esc, or a click in the text | Close Find |

Find matches text literally and ignores letter case: `pica` finds `Pica` and
`PICA`, and `école` finds `École`. Alt+C switches to an exact match and back.
The choice applies to Replace as well, holds for every document, and is
remembered. Find has no regular expressions or whole-word matching.

## Markdown

| Key | Action |
| --- | --- |
| Ctrl+R | Switch between the live view and the source view |
| Ctrl+B | Bold |
| Alt+I | Italic (Ctrl+I in terminals with the enhanced keyboard protocol) |
| Alt+` | Inline code |
| Alt+T | Toggle the task under the caret |
| Enter | Continue a list item or task; on an empty item, leave the list |
| Tab / Shift+Tab | On a list item's first line, nest it under the item above / lift it out a level |

Ctrl+B and Alt+T do nothing in other kinds of file.

Nesting moves the item's continuation lines and children with it and lines
it up under the text of the item above. A numbered item takes the number its
new place needs (Markdown only lets a numbered list begin inside another item
at 1). Lifting an item leaves the items after it as its children: they are
renumbered to follow, and moved under it where they would not otherwise line
up, as after a numbered item lifted from under a bullet.
Tab on the first item of a list does nothing, since there is nothing to nest
it under. With several items selected, each moves a level in turn, so a
numbered run stays a numbered list; that is one undo step, and an item that
cannot move stays where it is. A very large selection indents as plain lines
instead, so the editor never stalls on it: the limit is several hundred
items in a file made of little else, and a few dozen in a file near 256 KiB. A selection that
holds anything but list items, other lines, and quoted lists indent as Tab
does everywhere else.

## Links

Alt+L follows the link the caret is on, and Ctrl+click the link under the
pointer: a Markdown link, image or `<address>`, or a web or mail address
written out in any kind of file. While the caret is on a link the status
line shows where it leads, which the live view otherwise hides.

- `http`, `https` and `mailto` addresses go to your browser or mail program
  through `xdg-open` on Linux and `open` on macOS.
- A path opens that file in a tab, taken from the folder of the document
  holding the link, if it is an existing text file. `notes.md#a-heading`
  goes to that heading in it. A folder opens the picker there.
- `#a-heading` alone goes to that heading in the same document.

Nothing opens unless you ask. Every other kind of address (`file:`,
`javascript:`, `ftp:` and the rest), an address with spaces or control
characters in it, a mail link that attaches a file, and anything that is not
a regular file are refused, and the bottom line says why. The address is
passed to the opener as it is written, as a single argument and never
through a shell, and the opener runs without access to the terminal.
Some terminals keep Ctrl+click for themselves; Alt+L always works.

## View and commands

| Key | Action |
| --- | --- |
| Ctrl+E or Ctrl+Shift+P | Every command. Type to filter; a bare number such as `42` or `42:7` goes to that line. |
| F1 | A short reference; F1, Enter or Esc closes it |
| Ctrl+R | Line numbers on or off in code and plain text |
| Alt+Z | Word wrap on or off |

Long lines wrap between words, and only a word longer than a row is broken
inside. With word wrap off, code, plain text and Markdown's source view keep
every line on one row: the view scrolls sideways to follow the caret, a `›`
at the right edge or a `‹` beside the line number marks a line that
continues out of view, and the line numbers stay where they are. Home and
End then go to the ends of the whole line. A sideways wheel, or Shift with
the ordinary wheel, scrolls along the lines without moving the caret. The
Markdown live view always wraps. The choice applies to every tab and is
remembered; `--no-wrap` turns wrap off for one launch. A line longer than
4,000 columns still continues on the next row, which keeps minified and
generated files quick to edit.

The list also holds the commands without a key of their own: Reload, the
outline sidebar, Switch document, Go to heading, themes, icons, indentation,
tab width and Recover lost text.

These work from the text and also from the picker, any other list, Find and
Save as: Ctrl+E, F1, Ctrl+G, Ctrl+P, Ctrl+Shift+F, Ctrl+N and Ctrl+Q. What
they open comes up over what was there, and Esc, Ctrl+W or a click beside it
goes back to that, so the letters you type next never end up in the document.
Only choosing something closes what was underneath. A question takes its
answer and nothing else.

Questions such as "Save changes before closing?", "Replace file?" and
"Replace local edits with disk text?" take one plain press of Y or N, or a
click on the answer, and only while the whole question is on screen. Enter
takes the answer marked ⏎, which is always one that loses nothing: save when
closing, keep your edits, choose another name instead of replacing a file. A
key held down answers one question and no more: until it is let go, or
another key is pressed, it neither answers the next question nor types, and
an Enter still held from the step before answers nothing. When several unsaved tabs are
asked about in turn, press the key again for each, a moment apart.

A file with edits that an earlier window or a crash left unsaved asks about
them when it opens: R or Enter restores them as one change you can undo, D
discards them, and Esc decides later. The answers wait until you have not
typed for a moment, so typing ahead never answers.

The outline sidebar is a preference: once turned on, it shows beside every
Markdown document that has at least one heading, in a window at least 60
columns wide, and nowhere else. Code, plain text and Markdown without
headings keep the whole window. While you type, it waits for a pause before
it appears or goes, so a heading half written does not move the text.

A message such as "Saved" or "Copied" appears beside the file's name and goes
away with the next key, or after a few seconds. Red is for a save that did not
happen, or a file that changed on disk while you have unsaved edits: that
message stays until you have had time to see it and press a key. While the
file on disk differs, the bottom line keeps saying so beside the position.

## Your own keys

pica reads `$XDG_CONFIG_HOME/pica/keys.conf` (by default
`~/.config/pica/keys.conf`) when it starts, if the file exists, and never
writes to it. Each line gives one key a new job:

```
# comments start with a hash
ctrl+j = duplicate      # a command, by the names below
alt+w  = ctrl+w         # whatever another key does by default
ctrl+k = none           # nothing at all
cmd+d  = duplicate      # the Cmd key, where the terminal sends it
```

A key is any of `ctrl`, `alt`, `shift` and `cmd`, then one key: a letter, digit or
symbol, `f1` to `f12`, or `enter`, `tab`, `space`, `backspace`, `delete`,
`up`, `down`, `left`, `right`, `home`, `end`, `pageup` or `pagedown`. A key
you bind needs Ctrl, Alt or Cmd, or must be a function key, so typing and plain
movement always work. If a key appears twice, the later line wins.

A default key keeps its job until you give that key another one. Your keys
apply in the text and in Find. While a list or Save as has the keyboard, only
those for help, the command list, going to a line, opening or finding files, a
new tab and quitting do. Ctrl+E shows every command with
the key it has now, as do the hints on an empty page; the help sheet
itself always lists the defaults, and says so once you have changed any.

In Find your key wins over Find's own, so a binding on one of them changes
what it does there too: Find uses Enter, Tab, Esc, Up, Down, PageUp, PageDown,
F3, Ctrl+R, Ctrl+F, Alt+R, Alt+A and Alt+C. Lines pica cannot use are skipped
and named on the bottom line at startup; `--no-state` ignores the file. The
terminal notes below apply to your keys too: some combinations never reach a
program.

| Name | Command |
| --- | --- |
| `new-tab` | New tab |
| `open` | Open file |
| `find-in-files` | Find in files |
| `save` | Save document |
| `save-as` | Save as |
| `close-tab` | Close tab |
| `find` | Find in document |
| `find-next` | Find next match |
| `find-previous` | Find previous match |
| `replace` | Find and replace |
| `toggle-view` | Toggle live / source view |
| `toggle-line-numbers` | Toggle line numbers |
| `toggle-word-wrap` | Toggle word wrap |
| `toggle-outline` | Toggle outline sidebar |
| `open-link` | Open link under caret |
| `next-tab` | Next tab |
| `previous-tab` | Previous tab |
| `go-to-line` | Go to line |
| `switch-document` | Switch document |
| `go-to-heading` | Go to heading |
| `help` | Help / keyboard shortcuts |
| `quit` | Quit pica (all tabs) |
| `undo` | Undo edit |
| `redo` | Redo edit |
| `cut-line` | Cut line |
| `duplicate` | Duplicate line or selection |
| `toggle-comment` | Toggle comment |
| `bold` | Format bold |
| `italic` | Format italic |
| `inline-code` | Format inline code |
| `toggle-task` | Toggle task |
| `indent` | Indent selected lines |
| `outdent` | Outdent selected lines |
| `move-lines-up` | Move lines up |
| `move-lines-down` | Move lines down |
| `duplicate-lines-up` | Duplicate lines above |
| `duplicate-lines-down` | Duplicate lines below |
| `choose-theme` | Choose theme |
| `toggle-icons` | Toggle Nerd Font icons |
| `toggle-indent-guides` | Toggle indent guides |
| `indentation` | Indentation: tabs or spaces |
| `tab-width` | Tab width |
| `reload` | Reload file from disk |
| `recover-documents` | Recover lost text |
| `toggle-start` | Start with the picker or a blank page |

To bind something that has no command name, such as select all or paste,
point your key at its default key: `alt+a = ctrl+a`.

## Function keys

F1 is help and F3 finds again. These work too: F2 commands, F4 save as, F5
reload, F6 live or source view, F7 / F8 previous / next tab, F9 outline
sidebar, F10 switch document and F11 go to heading.

## Terminal notes

- Most terminals send Ctrl+/ as the same byte as Ctrl+_ and Ctrl+7, so all
  three toggle comments.
- Ctrl+] sends the same byte as Ctrl+5 in most terminals; both indent.
  Ctrl+[ is the same byte as Esc, so outdenting with it needs a terminal
  with the enhanced keyboard protocol (kitty, Ghostty, WezTerm, foot, recent
  iTerm2). Shift+Tab always works.
- Alt keys on macOS need the terminal's "Option as Meta" setting. Without
  it, many terminals still send Option+Left and Option+Right as Alt+B and
  Alt+F, which move by word too.
- Over SSH, and on a machine without a display, Ctrl+C and Ctrl+X send the
  copy to your terminal with OSC 52, so it reaches the clipboard of the
  machine you are sitting at. Most
  current terminals take it (kitty, Ghostty, WezTerm, iTerm2, Alacritty,
  foot, Windows Terminal, xterm when allowed); Apple's Terminal does not.
  Inside tmux it needs `set -g set-clipboard on`. Copies over 75,000
  bytes stay inside pica, since terminals drop longer ones; pica says so.
  Ctrl+V pastes what pica last copied; to paste the system clipboard there,
  use the terminal's own paste. pica never asks the terminal to read the clipboard.
- On a Wayland desktop the system clipboard needs `wl-copy` and `wl-paste`
  from wl-clipboard. Without them pica uses X11 through XWayland where
  that exists, and otherwise the terminal as over SSH.
- Ctrl+Shift with a letter only differs from Ctrl with it in terminals with
  the enhanced keyboard protocol. Elsewhere, choose Save as and Find in files
  from Ctrl+E.

## Command line

```sh
pica notes.md todo.md      # one tab each; the first is active
pica +120 src/app.rs       # open at line 120 (also: src/app.rs +120)
pica src/app.rs:120:5      # line and column, when no file has that name
pica                       # choose a file, or Esc for a blank page
pica ~/projects            # choose a file in that folder
git log | pica             # read piped input into an unsaved buffer
pica -                     # read standard input explicitly
pica --no-wrap server.log  # keep each line on one row for this launch
```

Saving a file opened through a symbolic link (as dotfile managers create)
replaces the file the link pointed to when it was opened, keeping its
permissions and the link. pica refuses to save if the link now points
somewhere else, if the file has other hard links, or if saving would hand
another user's file to you.
