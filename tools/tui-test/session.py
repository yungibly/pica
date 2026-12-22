"""Drive pica in a real terminal through the pinned tui-test.

Use it as a command (see README.md) or through the Session class, as
tests/ui/visual/run.py does. The terminal is tui-test's embedded Ghostty;
its PNGs come from tui-test's own renderer, not from a desktop window.

A session sees nothing of the shell that started it except PATH and the
locale: it has its own HOME, settings, and recovery folder, and no SSH,
DISPLAY, WAYLAND, NO_COLOR, or outer terminal variables.
"""

import argparse
import contextlib
import hashlib
import json
import os
from pathlib import Path
import re
import shlex
import shutil
import signal
import subprocess
import sys
import tempfile
import time

VERSION = "tui-test 0.1.2"
INPUTS = {"click", "key", "mouse", "resize", "submit", "type", "write"}
ROOT = Path(__file__).resolve().parents[2]
BINARY = ROOT / "target/debug/pica"
LOOK = ROOT / "target/look"

COLOR_NAMES = ["background", "foreground", "black", "red", "green", "yellow", "blue", "magenta", "cyan", "white",
               "bright_black", "bright_red", "bright_green", "bright_yellow", "bright_blue", "bright_magenta",
               "bright_cyan", "bright_white"]
PALETTES = {
    "dark": "#171a21 #d6dce8 #1d1f21 #cc6666 #b5bd68 #f0c674 #81a2be #b294bb #8abeb7 #c5c8c6 "
            "#666666 #d54e53 #b9ca4a #e7c547 #7aa6da #c397d8 #70c0b1 #eaeaea",
    "light": "#f5f3ed #242932 #24292f #cf222e #116329 #4d2d00 #0969da #8250df #1b7c83 #6e7781 "
             "#57606a #a40e26 #1a7f37 #633c01 #218bff #a475f9 #3192aa #8c959f",
}
# Only the terminal itself, so a cell's place in a PNG is easy to work out.
STYLE = """
[recording.style]
canvas_padding = 0
content_padding = 10
[recording.style.window]
title_bar = false
[recording.style.shadow]
enabled = false
[recording.style.border]
radius = 0
"""


def write_json(path, value):
    Path(path).write_text(json.dumps(value, ensure_ascii=False, indent=2) + "\n")


def sha256(path):
    return hashlib.sha256(Path(path).read_bytes()).hexdigest()


def decode_log_bytes(value):
    """Decode tui-test's reversible verbose byte log, not terminal escapes."""
    escapes = {"e": 27, "r": 13, "n": 10, "t": 9, "\\": 92}
    result = bytearray()
    pos = 0
    while pos < len(value):
        if value[pos] != "\\":
            result.extend(value[pos].encode())
            pos += 1
        elif value[pos + 1] == "x":
            result.append(int(value[pos + 2:pos + 4], 16))
            pos += 4
        else:
            result.append(escapes[value[pos + 1]])
            pos += 2
    return bytes(result)


def exit_on_signals():
    """Let a timeout or Ctrl+C unwind normally, so that every session still closes."""
    names = [signal.SIGINT, signal.SIGTERM, signal.SIGHUP]

    def leave(number, _frame):
        for name in names:
            signal.signal(name, signal.SIG_IGN)
        sys.exit(128 + number)
    for name in names:
        signal.signal(name, leave)


class Session:
    """One pica in one terminal: `with Session(...) as session:` starts it and always closes it.

    tui-test runs in the background, so a session left open would outlive the
    script. Call exit_on_signals() first if the script may be interrupted.

    fixture is copied into the output folder and opened there. Without one,
    pica gets only app_args and runs in cwd. ssh=True makes the session look
    remote. That is the default on macOS alone, where nothing else keeps pica
    off the real clipboard.
    """

    def __init__(self, tool=None, binary=BINARY, output=LOOK, fixture=None, palette="dark", size=(80, 24),
                 app_args=(), font="JetBrains Mono", cwd=None, ssh=sys.platform == "darwin", env=None):
        if tool is None:
            tool = subprocess.check_output(["sh", str(Path(__file__).with_name("bootstrap.sh"))], text=True,
                                           stderr=subprocess.DEVNULL).strip()
        self.tool, self.binary = Path(tool).resolve(), Path(binary).resolve()
        version = subprocess.check_output([str(self.tool), "--version"], text=True).splitlines()[0]
        if version != VERSION:
            raise RuntimeError(f"Expected {VERSION}, not {version}")
        self.output = Path(output).resolve()
        self.output.mkdir(parents=True, exist_ok=True)
        self.cwd = Path(cwd).resolve() if cwd else self.output
        self.runtime = Path(tempfile.mkdtemp(prefix="pica-tui-"))
        self.name = "acceptance"
        self.log = self.runtime / (self.name + ".log")
        (self.output / "actions.jsonl").unlink(missing_ok=True)
        self.assertions, self.captures = [], []
        self.started, self.pid = False, None
        self.unanswered = None  # Where the log stood before the last input.
        self.fixture = None
        if fixture:
            self.fixture = self.output / Path(fixture).name
            shutil.copyfile(fixture, self.fixture)
            self.original_bytes = self.fixture.read_bytes()
            self.original_source = self.original_bytes.decode("utf-8")
        self.size = size
        self.app_args = list(app_args)
        config = self.runtime / "tui-test.toml"
        colors = dict(zip(COLOR_NAMES, PALETTES[palette].split()))
        config.write_text("[profiles.default.colors]\n"
                          + "".join(f'{name} = "{color}"\n' for name, color in colors.items())
                          + STYLE + "[recording.style.font]\nfamily = " + json.dumps(font) + "\n")
        # tui-test itself keeps the real HOME, where some fonts live.
        self.env = {name: value for name, value in os.environ.items()
                    if name in ("HOME", "LANG", "PATH", "TMPDIR") or name.startswith("LC_")}
        self.env.update(TUI_TEST_HOME=str(self.runtime), TUI_TEST_CONFIG=str(config))
        home = self.runtime / "home"
        self.app_env = {"HOME": home, "XDG_CONFIG_HOME": home / ".config", "XDG_STATE_HOME": home / ".local/state",
                        "TERM": "xterm-256color", "COLORTERM": "truecolor"}
        for name in ["HOME", "XDG_CONFIG_HOME", "XDG_STATE_HOME"]:
            self.app_env[name].mkdir(parents=True, exist_ok=True)
        if ssh:
            self.app_env["SSH_CONNECTION"] = "192.0.2.1 50000 192.0.2.2 22"
        self.app_env.update(env or {})
        self.metadata = {
            "tool": str(self.tool), "tool_version": version, "tool_sha256": sha256(self.tool),
            "binary": str(self.binary), "binary_sha256": sha256(self.binary), "app_arguments": self.app_args,
            "fixture_sha256": sha256(fixture) if fixture else None, "initial_size": size, "ssh": ssh,
            "palette": {"name": palette, **colors}, "font": font,
        }
        source_root = next((p for p in self.binary.parents if (p / ".git").exists()), None)
        if source_root:
            git = ["git", "-C", str(source_root)]
            self.metadata["source_revision"] = subprocess.check_output([*git, "rev-parse", "HEAD"], text=True).strip()
            self.metadata["source_worktree_status"] = subprocess.check_output([*git, "status", "--short"], text=True)
        write_json(self.output / "metadata.json", self.metadata)

    def call(self, *args, allow_failure=False):
        """Run one tui-test command in this session and return its data."""
        start = self.log.stat().st_size if self.log.exists() else 0
        process = subprocess.run([str(self.tool), "--session", self.name, "--json", *map(str, args)],
                                 env=self.env, capture_output=True, text=True, timeout=20)
        with open(self.output / "actions.jsonl", "a") as actions:
            actions.write(json.dumps({"argv": list(map(str, args)), "returncode": process.returncode,
                                      "output": (process.stdout + process.stderr)[:2000],
                                      "log_offset": start}) + "\n")
        if args[0] in INPUTS:
            self.unanswered = start
        if process.returncode and not allow_failure:
            raise RuntimeError(f"tui-test {args}: {process.stdout} {process.stderr}")
        data = json.loads(process.stdout) if process.stdout.strip() else {}
        return data if process.returncode else data.get("data")

    def start(self, *app_args):
        """Start pica. Calling it again starts another one with the same HOME and settings."""
        self.started = True
        # Where this pica's part of the log begins.
        self.begun = self.log.stat().st_size if self.log.exists() else 0
        env = [f"--env={name}={value}" for name, value in self.app_env.items()]
        args = app_args or [*self.app_args, *([self.fixture] if self.fixture else [])]
        run = self.call("--verbose", "run", "--restart", "--backend", "ghostty", "--cols", self.size[0],
                        "--rows", self.size[1], "--cwd", self.cwd, *env, "--", self.binary, *args)
        self.pid = run["shell_pid"]
        self.settle()

    def signal(self, name):
        """End pica with HUP, as a closed window or dropped connection does, or KILL, as a crash does."""
        os.kill(self.pid, getattr(signal, "SIG" + name))
        self.call("wait", "exit", "--timeout", 5000)

    def settle(self):
        """Wait until pica has answered the last input and the screen holds still.

        tui-test alone calls a screen idle that has not changed lately, even
        when a key was sent just now and pica has yet to act on it.
        """
        deadline = time.monotonic() + 1  # Some input changes nothing on screen.
        while self.unanswered is not None and time.monotonic() < deadline:
            with open(self.log, "rb") as log:
                log.seek(self.unanswered)
                if re.search(rb"^\S+ READ ", log.read(), re.MULTILINE):
                    break
            time.sleep(0.01)
        self.unanswered = None
        self.call("wait", "idle", "--timeout", "3000")

    def state(self):
        self.settle()
        return self.call("state")

    def key(self, *keys):
        """Press keys in turn, such as Ctrl+Shift+Right, F3, or Super+C (Cmd on a Mac)."""
        self.call("key", "press", *keys)
        self.settle()

    def type(self, text):
        self.call("type", text)
        self.settle()

    def raw(self, data):
        self.call("write", data)
        self.settle()

    def paste(self, text):
        modes = self.state()["modes"]
        if "\x1b[201~" in text:
            raise ValueError("Paste must not contain a bracketed-paste terminator")
        self.raw("\x1b[200~" + text + "\x1b[201~" if modes["bracketed_paste"] else text)

    def click(self, x, y, *options):
        self.call("mouse", "click", x, y, *options)
        self.settle()

    def wheel(self, x, y, direction, count=1):
        """Scroll over a cell. tui-test's own mouse scroll always reports the top left one."""
        sgr = re.findall(rb"\x1b\[\?(?:\d+;)*1006(?:;\d+)*([hl])", self.traffic("READ"))
        if sgr[-1:] != [b"h"]:
            raise RuntimeError("The application has not asked for SGR mouse reports")
        button = {"up": 64, "down": 65}[direction]
        self.raw(f"\x1b[<{button};{int(x) + 1};{int(y) + 1}M" * int(count))

    def clipboard(self):
        """What the terminal's clipboard holds: the last OSC 52 text, or None."""
        self.settle()
        return self.call("get", "clipboard")["value"]

    def cursor(self):
        """The cursor's x, y, visible, and shape: block, underline, or bar."""
        return self.state()["cursor"]

    def cells(self, state=None):
        state = state or self.state()
        return self.call("cells", 0, 0, state["cols"], state["rows"])["cells"]

    def png(self, name):
        """Write NAME.png and return its path and None.

        tui-test cannot draw a character made of several code points, such as
        a combining accent or a joined emoji. A screen showing one gets an
        SVG instead, returned with the reason.
        """
        self.settle()
        path = self.output / (name + ".png")
        failure = self.call("screenshot", "-o", path, allow_failure=True)
        if not (failure and failure.get("ok") is False):
            return path, None
        path = path.with_suffix(".svg")
        self.call("screenshot", "-o", path)
        return path, failure["message"]

    def capture(self, name):
        """Write a picture of the screen beside its cells and state."""
        state = self.state()
        cells = self.cells(state)
        write_json(self.output / (name + ".state.json"), state)
        (self.output / (name + ".cells.json")).write_text(json.dumps(cells, ensure_ascii=False))
        path, error = self.png(name)
        self.captures.append({"name": name, "file": path.name, "size": [state["cols"], state["rows"]], "png_error": error})
        write_json(self.output / "captures.json", self.captures)
        return state, cells

    def saved(self, expected, timeout=3.0):
        """Whether the fixture reaches `expected`; a save can land after the screen settles."""
        deadline = time.monotonic() + timeout
        while True:
            if self.fixture.read_bytes() == expected:
                return True
            if time.monotonic() >= deadline:
                return False
            time.sleep(0.05)

    def check(self, condition, message, **evidence):
        self.assertions.append({"passed": bool(condition), "message": message, **evidence})
        write_json(self.output / "assertions.json", self.assertions)
        if not condition:
            raise AssertionError(message)

    def traffic(self, direction, offset=0):
        """Raw bytes pica wrote (READ), was sent (WRITE), or was answered by the terminal (REPLY)."""
        if not self.log.exists():
            return b""
        data = self.log.read_bytes()[offset:].decode()
        return b"".join(decode_log_bytes(m.group(1)) for line in data.splitlines()
                        if (m := re.match(r"^\S+ " + f"{direction:<6}" + r"(.*)$", line)))

    def __enter__(self):
        try:
            self.start()
        except BaseException:
            self.close()
            raise
        return self

    def __exit__(self, *_):
        self.close()

    def close(self):
        """End pica and this session's daemon, by force if they do not answer."""
        daemon = self.runtime / (self.name + ".pid")  # Gone once the daemon has ended.
        try:
            if self.started:
                self.call("close", allow_failure=True)
        except (OSError, ValueError, subprocess.TimeoutExpired) as error:
            print("tui-test did not close:", error, file=sys.stderr)
        finally:
            deadline = time.monotonic() + 3
            while daemon.exists() and time.monotonic() < deadline:
                time.sleep(0.05)
            if daemon.exists():
                for pid in [self.pid, int(daemon.read_text())]:
                    if pid:
                        with contextlib.suppress(ProcessLookupError):
                            os.kill(pid, signal.SIGKILL)
            if self.log.exists():
                shutil.copyfile(self.log, self.output / "terminal.log")
            shutil.rmtree(self.runtime, ignore_errors=True)


def run_step(session, step):
    """One line of the command's little language; README.md lists it."""
    name, _, rest = step.strip().partition(" ")
    if name in ("type", "paste"):
        getattr(session, name)(rest)
    elif name in ("key", "click", "wheel", "signal"):
        getattr(session, name)(*rest.split())
    elif name == "start":
        session.start(*shlex.split(rest))
    elif name == "png":
        path, error = session.png(rest or "screen")
        print(path, f"(no PNG: {error})" if error else "")
    elif name == "text":
        print(session.state()["text"])
    elif name in ("clipboard", "cursor"):
        print(name + ":", json.dumps(getattr(session, name)(), ensure_ascii=False))
    else:
        data = session.call(*shlex.split(step))
        if data:
            print(json.dumps(data, ensure_ascii=False))


def main():
    parser = argparse.ArgumentParser(description="Run pica in an isolated terminal and take it through some steps.")
    parser.add_argument("steps", nargs="*", help="one step per argument, or one per line on standard input")
    parser.add_argument("--open", default="", metavar="ARGS", help="pica's arguments, such as 'notes.md --theme dark'")
    parser.add_argument("--palette", choices=PALETTES, default="dark", help="the terminal's colors")
    parser.add_argument("--size", default="100x30", metavar="COLSxROWS")
    parser.add_argument("--cwd", default=".", help="where pica runs; files named in --open are edited in place")
    parser.add_argument("--out", default=LOOK, type=Path, help="where PNGs go")
    parser.add_argument("--binary", default=BINARY, type=Path)
    parser.add_argument("--tool", help="tui-test to use instead of the pinned one")
    parser.add_argument("--ssh", action=argparse.BooleanOptionalAction, default=sys.platform == "darwin",
                        help="make the session look remote")
    parser.add_argument("--env", action="append", default=[], metavar="NAME=VALUE")
    args = parser.parse_args()
    exit_on_signals()
    try:
        with Session(args.tool, args.binary, args.out, palette=args.palette, cwd=args.cwd, ssh=args.ssh,
                     size=tuple(map(int, args.size.split("x"))), app_args=shlex.split(args.open),
                     env=dict(pair.split("=", 1) for pair in args.env)) as session:
            for step in args.steps or sys.stdin:
                if step.strip():
                    run_step(session, step.rstrip("\n"))
    except RuntimeError as error:
        sys.exit(str(error))


if __name__ == "__main__":
    main()
