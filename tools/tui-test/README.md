# Seeing pica in a real terminal

These scripts run the built pica in a headless terminal, press its keys, and
take pictures of it. The terminal is Microsoft's
[tui-test](https://github.com/microsoft/tui-test) 0.1.2 with its Ghostty
backend. `bootstrap.sh` downloads that release into `target/tools`, checks its
pinned SHA-256, and prints its path. The scripts call it themselves. They need
Python 3 and work on Linux and macOS.

## Try something

```sh
cargo build --locked
python3 tools/tui-test/session.py --open README.md --size 120x36 \
    'key Ctrl+Shift+Right' 'key Ctrl+C' clipboard cursor 'png copied'
```

PNGs go to `target/look`; `--out` changes that. `--palette light` gives the
terminal light colors, `--cwd` sets the folder pica runs in, and `--binary`
picks another build. Files named in `--open` are the real ones, so work on a
copy when a step saves.

Steps are arguments, or lines on standard input:

| Step | What it does |
| --- | --- |
| `key Ctrl+Shift+Right` | Press one key or several in turn. Super is Cmd: `key Super+C` |
| `type some text` | Type the rest of the line |
| `paste some text` | Paste it, bracketed when pica asked for that |
| `click 10 4`, `wheel 10 4 down 3` | Use the mouse at a column and row, both from 0 |
| `png name` | Take a picture |
| `text`, `clipboard`, `cursor` | Print the screen, the terminal's clipboard, or the cursor's place and shape |
| `signal HUP`, `signal KILL` | End pica as a closed window or a crash would |
| `start [arguments]` | Start pica again with the same settings and recovery files |

Anything else goes to tui-test as it is, such as `resize 60 20`,
`mouse drag 3 2 9 2`, or `expect text Saved`. `tui-test --help` lists the rest.

pica gets a new, empty HOME with its own settings and recovery folders, and no
SSH, DISPLAY, or WAYLAND variables. `--ssh` makes the session look remote and
`--env NAME=VALUE` adds a variable. On macOS `--ssh` is already on, because a
session that looks local would copy to the Mac's real clipboard.

## The suites

```sh
python3 tests/ui/visual/run.py                                # all ten, dark
python3 tests/ui/visual/run.py chrome themes --palette light
```

The suites are `captures`, `protocol`, `unicode`, `workspace`, `themes`,
`reliability`, `chrome`, `workflows`, `rendering`, and `picker`. A failing suite does not
stop the others. Each leaves a folder under `target/visual` with its PNGs, the
cells and state behind each one, `assertions.json`, `actions.jsonl`, and
`terminal.log`, which holds every byte both ways. After a failure,
`failure.png` is the last screen.

For a script of your own, use `with Session(...) as session:` from
`session.py`. It closes the terminal however the script ends.

## Limits

- PNGs come from tui-test's own renderer, not from Ghostty's window. They say
  nothing about native fonts, the system clipboard, input methods, or keys the
  system takes for itself.
- That renderer cannot draw a character made of several code points, such as a
  combining accent or a joined emoji. Such a screen gets an SVG instead.
- The backend splits joined emoji over several cells, so text after one on the
  same line can look wrong here.
- Super reaches pica only while it has enhanced keys turned on, as in a real
  terminal.
