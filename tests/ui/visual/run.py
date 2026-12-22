#!/usr/bin/env python3
"""Check the built pica in a real terminal, suite by suite.

python3 tests/ui/visual/run.py                 # everything, against target/debug/pica
python3 tests/ui/visual/run.py chrome themes   # two suites

Every suite works on its own copy of a fixture. Its PNGs, cells, raw terminal
bytes, and assertions stay in the output folder, which is printed at the end.
"""

import argparse
import contextlib
import json
from pathlib import Path
import re
import sys
import time

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / "tools/tui-test"))
from session import BINARY, PALETTES, Session, exit_on_signals, write_json  # noqa: E402


def match_number(session):
    text = session.state()["text"]
    result = re.search(r"\b([123])\s*/\s*3\b", text)
    session.check(result is not None, "Visible count reports exactly three results", text=text)
    return int(result.group(1))


def expect_match(session, expected, reason):
    actual = match_number(session)
    session.check(actual == expected, reason, expected=expected, actual=actual)


def find_cells(cells, word, casefold=False):
    for y in sorted({c["y"] for c in cells}):
        row = sorted((c for c in cells if c["y"] == y), key=lambda c: c["x"])
        for index in range(len(row) - len(word) + 1):
            chunk = row[index:index + len(word)]
            text = "".join(c["char"] for c in chunk)
            matches = text.casefold() == word.casefold() if casefold else text == word
            if matches:
                yield chunk


def selection_visible(before, after):
    """A selection is visible when document text cells gain a background or
    reverse video of their own. A lone document starts on the first row; the
    status row is excluded."""
    footer = max(c["y"] for c in after)
    old = {(c["x"], c["y"]): (c["bg"], c.get("inverse")) for c in before}
    return any(c["y"] < footer and c["char"].strip()
               and old.get((c["x"], c["y"])) != (c["bg"], c.get("inverse"))
               for c in after)


def highlighted(cells, word, page):
    """Every cell of the visible word sits on a surface other than the page."""
    return any(all(c["bg"].lower() != page.lower() for c in chunk) for chunk in find_cells(cells, word))


def caret_at(session, line, column=1):
    """Whether the bottom line ends with this position."""
    cells = session.cells()
    footer = max(c["y"] for c in cells)
    row = "".join(c["char"] for c in sorted((c for c in cells if c["y"] == footer), key=lambda c: c["x"]))
    return row.split()[-1:] == [f"{line}:{column}"]


def click_button(session, word):
    """Click a search panel button; the footer may repeat its label as guidance."""
    cells = session.cells()
    footer = max(c["y"] for c in cells)
    chunks = [chunk for chunk in find_cells(cells, word) if chunk[0]["y"] < footer]
    session.check(len(chunks) == 1, "Unambiguous visible button: " + word)
    c = chunks[0][len(word) // 2]
    session.call("mouse", "click", c["x"], c["y"])
    session.settle()


def click_word(session, word):
    chunks = list(find_cells(session.cells(), word))
    session.check(len(chunks) == 1, "Unambiguous visible click target: " + word)
    c = chunks[0][len(word) // 2]
    session.call("mouse", "click", c["x"], c["y"])
    session.settle()


def check_matches(session):
    cells = session.cells()
    # Identify document occurrences by fixture context. The Find field contains
    # the same query and may have its own background or selection styling.
    chunks = []
    for phrase in ["probe first", "probe second", "probe third"]:
        occurrences = list(find_cells(cells, phrase))
        session.check(len(occurrences) == 1, "Visible document match: " + phrase)
        chunks.append(occurrences[0][:len("probe")])
    active = [v for v in chunks if all(c["bold"] and c["bg"] != "default" for c in v)]
    passive = [v for v in chunks if all(c["bg"] != "default" and not c["bold"] for c in v)]
    session.check(len(active) == 1 and len(passive) == 2,
                  "Actual cells distinguish one active and two passive match backgrounds",
                  active=len(active), passive=len(passive))
    session.check(active[0][0]["bg"] != passive[0][0]["bg"], "Active/passive colors differ")


def help_sheet(session, label):
    """Ctrl+G opens the key reference, which never advertises function keys."""
    before = session.state()["text"]
    session.key("Ctrl+g")
    state, _ = session.capture(label)
    text = state["text"]
    session.check("Help" in text and "Ctrl+E" in text and "Ctrl+Q" in text,
                  "Ctrl+G opens the micro-aligned key reference: " + label, text=text)
    session.check(not re.search(r"\bF(?:[24-9]|1[0-2])\b", text),
                  "The key reference lists no function keys but F1 and F3: " + label, text=text)
    session.key("Ctrl+g")
    session.check(session.state()["text"] == before, "Ctrl+G closes the reference again: " + label)


def open_find(session):
    session.key("Ctrl+f")
    session.call("type", "probe")
    session.settle()
    expect_match(session, 1, "Find starts on first of three matches")


def captures(session):
    state, cells = session.capture("01-idle-80x24")
    session.check(state["cursor"]["visible"] and state["modes"]["alternate_screen"]
                  and state["modes"]["bracketed_paste"], "App initializes cursor, alternate screen and paste mode")
    session.check(any(c["fg"] != "default" for c in cells), "Application emits real colored cells")
    session.check(any(c["italic"] for c in cells), "Markdown emphasis reaches terminal cells")
    session.check(any(c["bold"] and c["y"] > 0 for c in cells), "Markdown strong text reaches terminal cells")
    wide = next(c for c in cells if c["char"] == "界")
    face = next(c for c in cells if c["char"] == "面")
    session.check(face["x"] == wide["x"] + 2 and face["y"] == wide["y"], "CJK glyphs occupy two cells")
    help_sheet(session, "01b-help-80x24")
    session.key("Ctrl+f")
    session.capture("02-empty-find-80x24")
    session.call("type", "probe")
    expect_match(session, 1, "Typed query is visible")
    check_matches(session)
    session.capture("03-find-80x24")
    click_button(session, "Next")
    expect_match(session, 2, "Rendered Next control advances")
    click_button(session, "Prev")
    expect_match(session, 1, "Rendered Prev control goes backward")
    session.key("Ctrl+r")
    session.capture("04-replace-80x24")
    session.key("Tab")
    session.call("type", "replacement")
    session.capture("05-replace-with-focused-80x24")
    session.call("resize", 42, 16)
    session.capture("06-replace-42x16")
    for cols, rows in [(120, 36), (160, 45)]:
        session.call("resize", cols, rows)
        session.capture(f"07-replace-{cols}x{rows}")
        session.key("Escape")
        session.key("Ctrl+Home")
        session.capture(f"08-idle-{cols}x{rows}")
        session.key("Ctrl+f")
        session.capture(f"09-find-{cols}x{rows}")
        session.key("Ctrl+r")
    session.key("Escape")
    session.key("Ctrl+Home")
    session.call("resize", 80, 24)
    before = session.cells()
    session.key("Shift+Right")
    session.key("Shift+Right")
    _, cells = session.capture("10-source-selection-80x24")
    session.check(selection_visible(before, cells), "Source selection reaches highlighted cells")
    session.check(not any(c["png_error"] for c in session.captures), "Simplified fixture exports all native PNGs")


def protocol(session):
    open_find(session)
    session.key("Enter")
    expect_match(session, 2, "Plain Enter advances to result two")
    session.check(b"\x1b[>1u" in session.traffic("READ"), "The application asks for enhanced keys")
    offset = session.log.stat().st_size
    session.key("Shift+Enter")
    # The terminal encodes this key itself, so these bytes prove the request worked.
    sent = session.traffic("WRITE", offset)
    session.check(sent == b"\x1b[13;2u", "The terminal sends Shift+Enter as an enhanced key", sent=repr(sent))
    expect_match(session, 1, "Shift+Enter selects the previous result")
    session.capture("01-backend-shift-enter")
    for _ in range(3):
        if match_number(session) == 2:
            break
        session.key("F3")
    expect_match(session, 2, "Reset to result two for raw-byte profiles")
    session.raw("\x1b[27;2;13~")
    expect_match(session, 2, "Raw Ghostty 1.3.1 default ShiftEnter is ignored by Crossterm 0.28")
    session.capture("02-raw-ghostty-default-noop")
    session.raw("\x1b[13;2u")
    expect_match(session, 1, "Raw enhanced CSI-u parser regression selects previous")
    session.key("F3")
    expect_match(session, 2, "Reset to result two for legacy CR")
    session.raw("\r")
    expect_match(session, 3, "Raw legacy CR is next, a separate profile")
    session.key("Shift+F3")
    expect_match(session, 2, "Legacy previous binding remains usable")
    session.capture("03-legacy-previous-fallback")


def unicode_and_edits(session):
    state, cells = session.capture("01-original-unicode")
    session.check(any(c["char"] == "e\u0301" for c in cells), "Combining sequence retained in actual cells")
    session.check("👩🏽\u200d💻".encode() in session.traffic("READ"), "Application emits complete original ZWJ bytes")
    session.key("Ctrl+Home")
    click_word(session, "□")
    session.key("Ctrl+s")
    toggled = session.original_bytes.replace(b"- [ ] Toggle", b"- [x] Toggle")
    session.check(session.saved(toggled), "Checkbox click changes only intended source marker")
    session.capture("02-checkbox-toggled")
    session.key("Ctrl+z")
    session.key("Ctrl+s")
    session.check(session.saved(session.original_bytes), "Checkbox undo restores exact Unicode source")
    session.key("Ctrl+End")
    session.paste("\nPASTE α\nsecond line 界\n")
    session.key("Ctrl+s")
    session.check(session.saved(session.original_bytes + "\nPASTE α\nsecond line 界\n".encode("utf-8")),
                  "Mode-aware multiline paste preserves exact bytes in saved scratch source")
    session.capture("03-multiline-paste")
    session.key("Ctrl+z")
    session.key("Ctrl+s")
    session.check(session.saved(session.original_bytes), "One undo restores source before paste")
    session.key("Ctrl+Home")
    before = session.state()["text"]
    session.wheel(10, 8, "down", 2)
    session.check(session.state()["text"] != before, "Wheel at body cell scrolls the document")
    session.capture("04-wheel-at-body")


def workspace(session):
    """Exercise the new workspace and editing controls through the real PTY."""
    source = session.original_source
    state, cells = session.capture("01a-writing-160x45")
    session.check(not outline_labels(cells) and state["text"].splitlines()[0].strip(),
                  "A lone document opens without tabs or an outline; text starts on the first row")
    session.key("Ctrl+e")
    session.call("type", "sidebar")
    session.settle()
    session.key("Enter")
    state, cells = session.capture("01-writing-160x45")
    session.check("DOCUMENTS" not in state["text"] and bool(outline_labels(cells)),
                  "The opt-in outline lists headings only")
    help_sheet(session, "01b-help-160x45")
    heading = "Later, with confidence"
    target = outline_target(session, heading, cells)[1]
    session.call("mouse", "click", target["x"], target["y"])
    heading_line = source.splitlines().index("## " + heading) + 1
    session.check(caret_at(session, heading_line),
                  "Outline pointer jumps to the exact source heading")
    session.capture("02-outline-navigation")
    session.key("F9")
    session.key("End")
    session.key("Enter")
    session.check(caret_at(session, heading_line),
                  "Sidebar is also keyboard accessible")

    session.key("Ctrl+l")
    session.call("type", "3")
    session.capture("03-go-to-line")
    session.key("Enter")
    session.check(caret_at(session, 3), "Go to line uses source lines")

    def command(query):
        session.key("Ctrl+e")
        session.call("type", query)
        session.settle()
        session.key("Enter")

    def save_expected(expected, message):
        session.key("Ctrl+s")
        session.check(session.saved(expected.encode()), message)

    session.key("Ctrl+e")
    session.call("type", "theme")
    session.capture("04-filtered-command-palette")
    session.key("Escape")
    background = next(c["bg"] for c in session.cells() if (c["x"], c["y"]) == (159, 3))
    command("theme")
    session.call("type", "Sage Light" if "light" not in session.app_args else "Sage Dark")
    session.settle()
    session.capture("05-theme-picker-preview")
    session.key("Enter")
    changed = next(c["bg"] for c in session.cells() if (c["x"], c["y"]) == (159, 3))
    session.check(changed != background, "Theme command changes actual document cell colors")
    session.capture("05-opposite-theme")
    command("theme")
    session.call("type", "Sage Light" if "light" in session.app_args else "Sage Dark")
    session.settle()
    session.key("Enter")

    session.key("Ctrl+Shift+Right")
    command("Format bold")
    save_expected(source.replace("Write", "**Write**", 1), "Palette formatting edits selected source")
    session.capture("06-formatting-selection")
    session.key("Ctrl+z")
    save_expected(source, "One undo restores formatting and original source")
    session.key("Ctrl+]")
    save_expected(source.replace("Write", "    Write", 1), "Indent command edits the selected source line")
    session.key("Ctrl+z")
    save_expected(source, "Indent is one undo step")

    session.key("Ctrl+End")
    session.call("type", "draft")
    session.key("Ctrl+z")
    save_expected(source, "Contiguous keyboard typing undoes as a group")
    session.call("type", "first")
    session.key("Alt+.")
    session.call("type", "second")
    session.key("Ctrl+z")
    save_expected(source + "first", "A one-tab navigation command ends the preceding typing group")
    session.key("Ctrl+z")
    save_expected(source, "The earlier typing group remains separately undoable")
    session.paste("literal\n- [ ] paste\n")
    save_expected(source + "literal\n- [ ] paste\n", "Bracketed paste stays literal")
    session.key("Ctrl+z")
    save_expected(source, "Pasted text remains one undo transaction")

    command("New tab")
    session.check("untitled 2" in session.state()["text"], "Palette creates an independent document tab")
    session.check(not outline_labels(session.cells()) and "No headings" not in session.state()["text"],
                  "The chosen outline stays away from a document with no headings")
    session.key("Alt+,")
    session.check(bool(outline_labels(session.cells())),
                  "The outline returns with the document that has headings")
    session.key("Ctrl+Home")
    session.capture("07-document-tabs")
    for width, height in [(120, 36), (80, 24), (42, 16), (20, 10)]:
        session.call("resize", width, height)
        session.capture(f"08-workspace-{width}x{height}")
        session.check(bool(outline_labels(session.cells())) == (width >= 60 and height >= 8),
                      f"The chosen outline yields only to small windows at {width}x{height}")

    session.key("Ctrl+e")
    session.call("resize", 20, 4)
    session.key("Enter")
    session.capture("09-tiny-palette")
    session.key("Escape")
    session.call("resize", 160, 45)
    save_expected(source, "Tiny palette and navigation never modify the document")
    session.key("Ctrl+Home")
    session.capture("10-finished-writing-160x45")
    session.check(not any(c["png_error"] for c in session.captures),
                  "Workspace captures all export as native PNGs")


def outline_labels(cells):
    # Ordinary prose may mention "outline". The rail label sits after decorative
    # padding and before a vertical boundary, unlike a body occurrence.
    labels = []
    for chunk in find_cells(cells, "Outline", casefold=True):
        row = [c for c in cells if c["y"] == chunk[0]["y"]]
        left = [c for c in row if c["x"] < chunk[0]["x"]]
        boundary = any(c["x"] > chunk[-1]["x"] and c["char"] in "│┃┆┊╎▏▕┤┐╮" for c in row)
        if boundary and not any(any(char.isalnum() for char in c["char"]) for c in left):
            labels.append(chunk)
    return labels


def outline_target(session, heading, cells=None):
    """Pick the rail label from actual cells, independently of its current width."""
    cells = cells if cells is not None else session.cells()
    labels = outline_labels(cells)
    session.check(len(labels) == 1, "One visible outline rail label")
    label = labels[0]
    chunks = [chunk for chunk in find_cells(cells, heading)
              if chunk[0]["y"] > label[0]["y"]
              and max(0, label[0]["x"] - 3) <= chunk[0]["x"] <= label[-1]["x"] + 4]
    session.check(len(chunks) == 1, "Unambiguous outline heading: " + heading)
    return chunks[0]


def private_use(char):
    return any(0xE000 <= ord(c) <= 0xF8FF or 0xF0000 <= ord(c) <= 0xFFFFD
               or 0x100000 <= ord(c) <= 0x10FFFD for c in char)


def contrast_ratio(foreground, background):
    def luminance(color):
        if not re.fullmatch(r"#[0-9a-fA-F]{6}", color):
            return None
        values = [int(color[i:i + 2], 16) / 255 for i in (1, 3, 5)]
        linear = [v / 12.92 if v <= 0.04045 else ((v + 0.055) / 1.055) ** 2.4 for v in values]
        return sum(v * weight for v, weight in zip(linear, (0.2126, 0.7152, 0.0722)))
    front, back = luminance(foreground), luminance(background)
    if front is None or back is None:
        return 0
    return (max(front, back) + 0.05) / (min(front, back) + 0.05)


def chrome(session):
    """Accept the quiet one-row workspace using real cells and source transactions."""
    source = session.original_source
    name = session.fixture.name
    title = source.splitlines()[0].removeprefix("# ")
    nerd = "--icons" in session.app_args and session.app_args[session.app_args.index("--icons") + 1] == "nerd"

    def saved_exact(message):
        session.key("Ctrl+s")
        session.check(session.saved(session.original_bytes), message)
        # Save feedback intentionally includes its path; dismiss it before any
        # idle-chrome uniqueness checks, preserving the document selection.
        session.key("Escape")

    def idle(label, expect_outline=None, first_line=False):
        state, cells = session.capture(label)
        footer_y = max(c["y"] for c in cells)
        footer_cells = sorted((c for c in cells if c["y"] == footer_y), key=lambda c: c["x"])
        footer = "".join(c["char"] for c in footer_cells)
        body_text = "\n".join(state["text"].splitlines()[:footer_y])
        labels = outline_labels(cells)
        # One document has no tab row; the outline brings a shared header row.
        header = bool(labels)
        filenames = list(find_cells(cells, name))
        in_footer = [chunk for chunk in filenames if chunk[0]["y"] == footer_y]
        in_header = [chunk for chunk in filenames if chunk[0]["y"] == 0 and header]
        session.check(len(in_footer) == 1 and len(filenames) == 1 + len(in_header) and len(in_header) == int(header),
                      "The status line names the document once; tabs repeat it only beside the outline: " + label,
                      filename=name, occurrences=len(filenames))
        wordmarks = list(find_cells(cells, "pica", casefold=True))
        session.check(not wordmarks, "No wordmark competes with the document: " + label)
        if labels:
            session.check(labels[0][0]["y"] == 0 and (not in_header or labels[0][-1]["x"] < in_header[0][0]["x"]),
                          "Outline header shares the tab row, left of the tabs: " + label)
        session.check(not re.search(r"\b(?:DOCUMENTS|Live|F1|F2|F9)\b", state["text"]),
                      "Idle chrome has no document list, Live label, or function-key labels: " + label)
        session.check(not re.search(r"\bCtrl[+-][A-Za-z]|\^[A-Z]\b", body_text),
                      "Key hints stay in the status line: " + label)
        if expect_outline is not None:
            session.check(bool(labels) == expect_outline,
                          "Outline visibility follows the explicit choice and available room: " + label)
        if first_line:
            headings = list(find_cells(cells, title))
            session.check(bool(headings), "First document heading is visible: " + label)
            body = max(headings, key=lambda chunk: chunk[0]["x"])
            # A blank row parts the header from the text where there is room.
            session.check(body[0]["y"] == (0 if not header else 2 if state["rows"] >= 16 else 1),
                          "Document begins on the first row, or below a shared header: " + label,
                          header=header, body_row=body[0]["y"])
        session.check(any(private_use(c["char"]) for c in cells) == nerd,
                      "Nerd icons are opt-in and plain mode emits no private-use glyphs: " + label,
                      expected_icons="nerd" if nerd else "plain")
        color_samples = [("status filename", in_footer[0])]
        if labels:
            color_samples.append(("outline header", labels[0]))
        for part, chunk in color_samples:
            ratios = [contrast_ratio(c["fg"], c["bg"]) for c in chunk]
            if all(ratio > 0 for ratio in ratios):
                session.check(min(ratios) >= 3, f"Readable explicit {part} colors: {label}", minimum_contrast=min(ratios))
        session.check(re.fullmatch(re.escape(name) + r"(?: ●)?\s+\d+:\d+", footer.rstrip()),
                      "The bottom line holds the name and the position, nothing else: " + label, footer=footer)
        page = {(c["bg"], c.get("inverse")) for c in cells if (c["x"], c["y"]) == (state["cols"] - 1, 3)}
        backgrounds = {(c["bg"], c.get("inverse")) for c in footer_cells}
        session.check(backgrounds == page, "The bottom line sits on the page itself: " + label)
        return state, cells

    session.key("Ctrl+Home")
    for width, height in [(160, 45), (80, 24), (42, 16)]:
        session.call("resize", width, height)
        idle(f"00-lone-document-{width}x{height}", expect_outline=False, first_line=True)
    session.call("resize", 160, 45)
    session.key("Ctrl+e")
    session.call("type", "sidebar")
    session.settle()
    session.key("Enter")
    idle("01-single-header-160x45", expect_outline=True, first_line=True)
    for width, height in [(120, 36), (80, 24), (42, 16)]:
        session.call("resize", width, height)
        idle(f"02-single-header-{width}x{height}", expect_outline=width >= 60, first_line=True)
    session.call("resize", 160, 45)
    session.key("F9")
    session.key("Home")
    session.key("Down")
    session.key("Enter")
    alpha_line = source.splitlines().index("## Section Alpha") + 1
    session.check(caret_at(session, alpha_line),
                  "Outline Home/Down selects the second heading with no document entries ahead of it")
    saved_exact("Keyboard outline navigation preserves every source byte")
    session.key("F9")
    session.call("type", "ignored")
    session.key("Escape")
    saved_exact("Typing while outline has focus cannot modify the document")
    cells = session.cells()
    target = outline_target(session, "Final Section", cells)[1]
    session.call("mouse", "click", target["x"], target["y"])
    session.settle()
    final_line = source.splitlines().index("## Final Section") + 1
    session.check(caret_at(session, final_line),
                  "Outline pointer jumps to the exact offscreen source heading")
    session.capture("03-outline-pointer-focus")
    saved_exact("Pointer outline navigation preserves exact source")

    session.key("Ctrl+l")
    session.call("type", "3")
    session.key("Enter")
    before = session.cells()
    session.key("Ctrl+Shift+Right")
    session.check(selection_visible(before, session.cells()), "Document selection is visible before theme changes")
    catalog = ROOT / "third_party/iterm2-themes/palettes.json"
    palettes = {theme["name"]: theme for theme in json.loads(catalog.read_text())["themes"]}
    for index, theme in enumerate(["Sage Dark", "Sage Light", "Dracula", "Catppuccin Latte", "Nord"]):
        session.key("Ctrl+e")
        session.call("type", "theme")
        session.key("Enter")
        session.call("type", theme)
        session.key("Enter")
        state, cells = idle(f"04-theme-{index + 1:02d}", expect_outline=True)
        background = next(c["bg"] for c in cells if (c["x"], c["y"]) == (state["cols"] - 1, 3))
        if theme in palettes:
            session.check(background.lower() == palettes[theme]["background"].lower(),
                          f"{theme} retains its upstream document background alongside new chrome")
        session.check(highlighted(cells, "Keep", background), f"{theme} preserves the existing source selection")
    session.paste("REPLACED")
    session.key("Ctrl+s")
    session.check(session.saved(source.replace("Keep", "REPLACED", 1).encode()),
                  "Theme selection preserves the exact selected source range")
    session.key("Ctrl+z")
    saved_exact("One undo after theme changes restores the original source bytes")

    for number in range(2, 10):
        session.key("Ctrl+t")
        session.call("type", f"Tab{number}")
    active_name = "untitled 9"
    for width, height in [(160, 45), (120, 36), (80, 24), (42, 16)]:
        session.call("resize", width, height)
        state, cells = session.capture(f"05-tab-overflow-{width}x{height}")
        labels = [chunk for chunk in find_cells(cells, active_name) if chunk[0]["y"] == 0]
        session.check(len(labels) == 1 and "Tab9" in state["text"],
                      f"Active document remains visible once during tab overflow at {width} columns")
        active = labels[0]
        dirty = [c for c in cells if c["y"] == active[0]["y"]
                 and active[0]["x"] - 4 <= c["x"] <= active[-1]["x"] + 3 and c["char"] == "●"]
        session.check(bool(dirty), f"Active dirty marker survives tab overflow at {width} columns")
        session.check(not re.search(r"\b(?:DOCUMENTS|Live|F1|F2|F9)\b", state["text"]),
                      f"Tab overflow does not introduce repeated chrome hints at {width} columns")
    session.key("Alt+,")
    session.check("untitled 8" in session.state()["text"] and "Tab8" in session.state()["text"],
                  "Previous tab remains independently editable during overflow")
    session.key("Alt+.")
    session.call("resize", 20, 10)
    state, cells = session.capture("06-compact-dirty-tab-20x10")
    session.check("Tab9" in state["text"] and any(c["char"] == "●" for c in cells),
                  "Compact header preserves the current buffer and its dirty marker")
    session.call("resize", 160, 45)
    for _ in range(8):
        # Ctrl+Q closes the current tab, asking first when it is unsaved.
        session.key("Ctrl+q")
        session.call("expect", "text", "Unsaved document", "--timeout", 3000)
        session.key("n")
    session.key("Ctrl+Home")
    saved_exact("Closing overflow tabs never changes the original document")
    idle("07-final-single-header", expect_outline=True, first_line=True)
    session.check(not any(c["png_error"] for c in session.captures),
                  "Chrome and optional Nerd Font captures all export as native PNGs")


def reliability(session):
    source = session.original_source
    external = source + "\nFirst external edit\n"
    before = session.state()["text"]
    session.fixture.write_text(external)
    # Without unsaved edits the buffer follows its file: no question, a
    # brief notice, and the same place on screen.
    session.call("expect", "text", "Changed on disk: reloaded", "--timeout", 4000)
    text = session.state()["text"]
    session.check("Disk file changed" not in text and "Ctrl+Z" in text and "F5" not in text,
                  "A clean buffer reloads a changed file and says how to go back")
    session.check(text.splitlines()[:8] == before.splitlines()[:8],
                  "The reader's place is kept across the reload")
    session.capture("01-external-change")
    session.key("Ctrl+s")
    session.check(session.saved(external.encode()), "The reloaded text is the file's new baseline")
    session.key("Ctrl+End")
    session.paste("local draft")
    local = external + "local draft"
    newer = source + "\nSecond external edit\n"
    session.fixture.write_text(newer)
    # With unsaved edits nothing is loaded: the change is reported.
    session.call("expect", "text", "Disk file changed", "--timeout", 4000)
    session.check("Reload" in session.state()["text"] and "F5" not in session.state()["text"],
                  "With unsaved edits, a change on disk offers Reload without advertising function keys")
    session.capture("01b-external-change-with-edits")
    session.key("F5")
    session.check("Replace local edits with disk text?" in session.state()["text"], "Dirty reload requires an explicit confirmation")
    session.capture("02-dirty-reload")
    session.call("resize", 20, 4)
    session.key("y")
    session.check("Resize" in session.state()["text"], "Tiny reload prompt cannot discard local edits")
    session.capture("03-tiny-reload")
    session.call("resize", 80, 24)
    session.key("n")
    session.key("F5")
    session.capture("04-reload-80x24")
    session.key("y")
    session.key("Ctrl+z")
    session.key("Ctrl+s")
    session.check(session.saved(local.encode()), "Undo after confirmed reload restores the exact local draft against the new baseline")
    # Return the scratch fixture to its initial bytes using an intentional edit.
    session.key("Ctrl+a")
    session.paste(source)
    session.key("Ctrl+s")
    session.check(session.saved(session.original_bytes), "Reload checks finish with the original scratch source")
    session.check(not any(c["png_error"] for c in session.captures), "All reload-dialog captures export as native PNG")


def themes(session):
    catalog = ROOT / "third_party/iterm2-themes/palettes.json"
    data = json.loads(catalog.read_text())
    palettes = {theme["name"]: theme for theme in data["themes"]}
    names = ["Catppuccin Mocha", "Catppuccin Latte", "Dracula", "Nord", "Gruvbox Dark", "TokyoNight", "iTerm2 Solarized Light"]
    def background():
        return next(c["bg"] for c in session.cells() if (c["x"], c["y"]) == (159, 3))
    for index, name in enumerate(names):
        before = background()
        session.key("Ctrl+e")
        session.call("type", "theme")
        session.key("Enter")
        session.call("type", name)
        session.settle()
        expected = palettes[name]["background"].lower()
        session.check(background().lower() == expected, f"{name} previews the upstream document background")
        session.capture(f"{index+1:02d}-" + palettes[name]["id"] + "-preview")
        session.key("Escape")
        session.check(background() == before, f"Escape from {name} restores the previous theme")
        session.key("Ctrl+e")
        session.call("type", "theme")
        session.key("Enter")
        session.call("type", name)
        session.settle()
        session.key("Enter")
        session.check(background().lower() == expected, f"{name} remains applied after accepting")
        session.capture(f"{index+1:02d}-" + palettes[name]["id"])
    session.check(session.saved(session.original_bytes), "Theme previews and acceptance never change the source")
    session.key("Ctrl+e")
    session.call("type", "theme")
    session.key("Enter")
    session.call("type", "Catppuccin")
    session.call("resize", 42, 16)
    session.capture("08-picker-42x16")
    session.call("resize", 20, 4)
    session.key("Enter")
    session.check("Resize to choose" in session.state()["text"], "Tiny theme picker cannot accept invisible choices")
    session.capture("09-picker-20x4")
    session.call("resize", 160, 45)
    session.key("Escape")
    session.check(not any(c["png_error"] for c in session.captures), "Imported-theme captures all export as PNG")


def workflows(session):
    """Verify navigation and line editing through the real executable and PTY."""
    source = session.original_bytes
    lines = source.splitlines(keepends=True)
    name = session.fixture.name

    def count(title, expected):
        text = session.state()["text"]
        # The border carries the title and a "shown/total" count on one row.
        session.check(re.search(re.escape(title) + r".*?\b" + str(expected) + r"/\d+", text),
                      f"{title} shows exactly {expected} choices", text=text)

    def chooser(key, query=""):
        session.key(key)
        if query:
            session.call("type", query)
        session.settle()

    def go(line):
        session.key("Ctrl+l")
        session.call("type", str(line))
        session.key("Enter")

    def position(line, column=1):
        session.check(caret_at(session, line, column),
                      f"Source caret is at line {line}, column {column}", text=session.state()["text"])

    def save(expected, message):
        session.key("Ctrl+s")
        matched = session.saved(expected)
        actual = session.fixture.read_bytes()
        session.check(matched, message, expected=expected.decode(), actual=actual.decode())
        session.key("Escape")

    def select_alpha():
        go(3)
        for _ in "Alpha":
            session.key("Shift+Right")
        position(3, 6)

    def selection_survived(message):
        session.paste("REPLACED")
        save(source.replace(b"Alpha", b"REPLACED", 1), message)
        session.key("Ctrl+z")
        save(source, "One undo restores exact source after the selection check")

    # A lone document has no tab row, so no plus button; Ctrl+T opens a tab,
    # and the tab row then offers exactly one plus.
    state, cells = session.capture("01-workflows-160x45")
    session.check(not any(c["y"] == 0 and c["char"] == "+" for c in cells),
                  "A lone document shows no tab row or plus button")
    session.key("Ctrl+t")
    state, cells = session.capture("01b-second-tab-160x45")
    plus = [c for c in cells if c["y"] == 0 and c["char"] == "+"]
    session.check(len(plus) == 1, "Exactly one plain plus button is visible in the tab row")
    chooser("F10")
    count("Open documents", 2)
    session.key("Escape")
    session.check("untitled 2" in session.state()["text"], "Ctrl+T activates one new untitled document")
    draft = "Unsaved workflow draft"
    session.paste(draft)
    chooser("F10")
    count("Open documents", 2)
    text = session.state()["text"]
    session.check("● untitled 2" in text and "Unsaved document" in text and name in text,
                  "Document picker includes dirty unsaved and file-backed tabs")
    session.capture("02-documents-dirty-unsaved")
    session.key("Escape")

    # Exercise path filtering using an independently created scratch document.
    other = session.output / "project-beta" / "note.md"
    other.parent.mkdir()
    other_source = b"# Secondary document\n\nSecond file stays exact.\n"
    other.write_bytes(other_source)
    session.key("Ctrl+o")
    session.paste(str(other))
    session.key("Enter")
    session.check("Secondary document" in session.state()["text"], "The picker opens the scratch path as a third tab")
    chooser("F10", "unt2")
    count("Open documents", 1)
    session.key("Enter")
    session.check(draft in session.state()["text"], "Fuzzy document-name filtering switches to the unsaved draft")
    chooser("F10", "pjbt nmd")
    count("Open documents", 1)
    session.check("project-beta" in session.state()["text"], "Fuzzy path and name tokens expose the matching path")
    session.capture("03-document-path-filter")
    session.key("Escape")
    session.check(draft in session.state()["text"], "Canceling a different document choice preserves the active draft")
    chooser("F10", "pjbt nmd")
    session.key("Enter")
    session.check("Second file stays exact." in session.state()["text"], "Enter commits the filtered document switch")
    chooser("F10")
    count("Open documents", 3)
    session.key("Escape")

    # At each layout, use actual fuzzy choices and check the resulting source caret.
    planning_line = lines.index(b"## Planning checkpoint\n") + 1
    for width, height in [(42, 16), (80, 24), (160, 45)]:
        session.call("resize", width, height)
        chooser("F10", "wfmd")
        count("Open documents", 1)
        session.capture(f"04-document-picker-{width}x{height}")
        session.key("Enter")
        # A heading jump at the previous size may have scrolled past the first lines.
        session.check("Keep this exact sentence selected." in session.state()["text"],
                      f"Document acceptance reaches the fixture at {width} columns")
        go(3)
        chooser("F11", "plnchkpt")
        count("Headings", 1)
        session.check(f"H2 · line {planning_line}" in session.state()["text"],
                      f"Heading picker shows source level and line at {width} columns")
        session.capture(f"05-heading-picker-{width}x{height}")
        session.key("Enter")
        position(planning_line)
        save(source, f"Picker navigation preserves every source byte at {width} columns")

    # Cancellation preserves the precise selected range, not just visible text.
    session.call("resize", 80, 24)
    for key, query, title in [("F10", "unt2", "Open documents"), ("F11", "fnlchkpt", "Headings")]:
        select_alpha()
        chooser(key, query)
        count(title, 1)
        session.key("Down")
        session.key("Escape")
        position(3, 6)
        selection_survived(f"Canceling {title} preserves the exact Alpha source selection")

    chooser("F11", "impostor")
    count("Headings", 0)
    session.check("No matches" in session.state()["text"], "Fenced Markdown does not become a heading choice")
    session.key("Enter")
    count("Headings", 0)
    session.key("Escape")
    chooser("F11", "stxtwpt")
    count("Headings", 1)
    setext_line = lines.index(b"Setext waypoint\n") + 1
    session.check(f"H2 · line {setext_line}" in session.state()["text"], "Setext heading reports its original source line")
    session.key("Enter")
    position(setext_line)
    save(source, "Semantic heading navigation leaves source and fenced text unchanged")

    for key, query, title in [("F10", "unt2", "documents"), ("F11", "fnlchkpt", "headings")]:
        go(3)
        chooser(key, query)
        session.call("resize", 20, 4)
        session.call("mouse", "click", 5, 2)
        session.key("Enter")
        text = session.state()["text"]
        session.check("Resize to choose" in text, f"Tiny {title} picker rejects pointer and Enter acceptance")
        session.capture(f"06-tiny-{title}-20x4")
        session.key("Escape")
        session.call("resize", 80, 24)
        position(3)
        save(source, f"Tiny {title} picker cannot switch or edit the source")

    # Source mode gives line selection an unambiguous physical-row boundary.
    session.key("Ctrl+r")
    session.check(re.search(r"(?m)^ *\d+ +Bravo", session.state()["text"]), "Line workflows run in source mode")

    def edited_lines(operation, selected):
        start, end = 3, 5 if selected else 4  # Bravo; optionally Charlie, excluding Delta.
        block = lines[start:end]
        expected = list(lines)
        if operation == "up":
            expected[start - 1:end] = block + lines[start - 1:start]
        elif operation == "down":
            expected[start:end + 1] = lines[end:end + 1] + block
        elif operation == "above":
            expected[start:start] = block
        else:
            expected[end:end] = block
        return b"".join(expected)

    commands = [
        ("up", "Alt+Up", "Move lines up"),
        ("down", "Alt+Down", "Move lines down"),
        ("above", "Alt+Shift+Up", "Duplicate lines above"),
        ("below", "Alt+Shift+Down", "Duplicate lines below"),
    ]
    for selected in [False, True]:
        for operation, shortcut, command in commands:
            go(4)
            if selected:
                session.key("Shift+Down")
                session.key("Shift+Down")
                session.key("Ctrl+e")
                session.call("type", command)
                session.key("Enter")
            else:
                session.key(shortcut)
            description = f"{'Selected lines via palette' if selected else 'Current line via ' + shortcut}: {operation}"
            save(edited_lines(operation, selected), description + " saves exact source bytes")
            if selected:
                session.capture(f"07-selected-lines-{operation}-80x24")
            session.key("Ctrl+z")
            save(source, description + " is restored by one Undo")

    # Leave a single clean document so the common runner can verify normal exit.
    chooser("F10", "unt2")
    session.key("Enter")
    session.check(draft in session.state()["text"], "Unsaved draft survives all navigation and source editing")
    session.key("Ctrl+q")
    session.call("expect", "text", "Unsaved document", "--timeout", 3000)
    session.key("n")
    chooser("F10", "pjbt nmd")
    session.key("Enter")
    session.key("Ctrl+q")
    chooser("F10")
    count("Open documents", 1)
    session.key("Escape")
    save(source, "All workflows finish with the exact original fixture bytes")
    session.check(other.read_bytes() == other_source, "Path-filtered secondary scratch document is unchanged")
    session.key("Ctrl+r")
    session.key("Ctrl+Home")
    session.call("resize", 160, 45)
    session.capture("08-finished-workflows-160x45")
    session.check(not any(c["png_error"] for c in session.captures), "All ASCII workflow captures export native PNGs")


def rendering(session):
    """Rendered Markdown in a real terminal: grids, surfaces, marks, and exact source."""
    def saved_exact(message):
        session.key("Ctrl+s")
        session.check(session.saved(session.original_bytes), message)
        session.key("Escape")

    def row_of(cells, y):
        return "".join(c["char"] for c in sorted((c for c in cells if c["y"] == y), key=lambda c: c["x"]))

    def document_rows(cells):
        """Each row's document side, after any outline separator."""
        return [row_of(cells, y).split("│")[-1] for y in sorted({c["y"] for c in cells})]

    session.key("Ctrl+End")
    _, cells = session.capture("01-rendered-120x40")
    text = session.state()["text"]
    session.check(any(c["char"] == "▎" for c in cells), "Quotes and callouts stand beside a rail")
    session.check(not any(c["char"] in "╭╮╰╯┼├┤" for c in cells), "Nothing on the page is boxed")
    for literal in ["[x]", "[!NOTE]", "```", "| :---", "**bold**", "`code`", "badge.svg", "![", "]("]:
        session.check(literal not in text, f"Rendered frame conceals {literal}")
    code = next(find_cells(cells, "code"))
    prose = next(find_cells(cells, "Plain"))[0]
    session.check(all((c["fg"], c["bg"]) != (prose["fg"], prose["bg"]) for c in code),
                  "Inline code stands apart from prose without its backticks")
    badge = next(find_cells(cells, "Badge"))
    session.check(all(c["underline"] for c in badge), "A badge shows its label as a link")
    diagram = next(find_cells(cells, "a diagram"))
    session.check(all(c["italic"] and not c["underline"] for c in diagram),
                  "An image shows its alt text, not as a link")
    header = next(find_cells(cells, "Name"))
    session.check(all(c["bold"] or c["dim"] for c in header), "Table header stands apart from its rows")
    column_rules = re.compile(r"─+(?:\s+─+)+")  # One per column, unlike a thematic break.
    session.check(column_rules.fullmatch(row_of(cells, header[0]["y"] + 1).split("│")[-1].strip()),
                  "A rule runs under each column of the table header")
    count = next(find_cells(cells, "Count"))
    number = next(chunk for chunk in find_cells(cells, "42") if chunk[0]["y"] > count[0]["y"])
    session.check(number[-1]["x"] == count[-1]["x"], "Right-aligned column ends under its header")
    tab = next(find_cells(cells, "rust"))
    page = next(find_cells(cells, "Plain"))[0]["bg"]
    beside = [c for c in cells if c["y"] == tab[0]["y"] and tab[-1]["x"] < c["x"] <= tab[-1]["x"] + 6]
    flat = bool(beside) and all(c["bg"] != page for c in beside)
    code = next(find_cells(cells, "fn main"))
    rail = {c["char"] for c in cells if c["x"] == code[0]["x"] - 1 and tab[0]["y"] <= c["y"] <= code[0]["y"]}
    session.check(flat or rail == {"│"}, "Code sits on a surface, or beside a rail without a surface color")
    session.check(tab[0]["x"] == code[0]["x"], "The label starts at the code's column",
                  label=tab[0]["x"], code=code[0]["x"])
    session.check(not any(c["char"] in "▄▀" for c in cells), "Code surfaces have no half-block bars")
    keyword = next(find_cells(cells, "fn"))
    name = next(find_cells(cells, "main"))
    session.check(keyword[0]["fg"] != name[0]["fg"], "Code keywords and names are highlighted differently")
    struck = next(find_cells(cells, "Finished"))
    session.check(all(c["strike"] for c in struck), "Checked tasks are struck through")
    plain = next(find_cells(cells, "Open"))
    session.check(not any(c["strike"] for c in plain), "Open tasks stay plain")
    title = next(find_cells(cells, "Note"))
    session.check(all(c["bold"] for c in title), "Alert marker becomes a bold title")
    # The outline repeats the title on the same row; take the document's.
    heading = max(find_cells(cells, "Rendering acceptance"), key=lambda chunk: chunk[0]["x"])
    session.check(heading[0]["x"] == prose["x"], "Headings start where the text starts")
    session.check(any(set(row.strip()) == {"─"} for row in document_rows(cells)),
                  "Thematic break draws a rule")
    saved_exact("Rendering never changes saved source")

    click_word(session, "apples")
    _, cells = session.capture("02-table-disclosed")
    session.check("| apples | 42 |" in session.state()["text"], "Clicking a table cell reveals its source")
    session.check(not any(column_rules.fullmatch(row.strip()) for row in document_rows(cells)),
                  "Disclosed table draws no rule")

    session.key("Ctrl+r")
    _, cells = session.capture("03-source-view")
    text = session.state()["text"]
    session.check("# Rendering acceptance" in text and "```rust" in text, "Source view shows exact Markdown")
    session.check(any(re.match(r" *1 +# Rendering", row) for row in document_rows(cells)),
                  "Source view numbers its lines")
    session.key("Ctrl+r")
    session.call("resize", 80, 24)
    session.key("Ctrl+End")
    session.capture("04-rendered-80x24")
    saved_exact("Every view and size preserves exact source")
    session.check(not any(c["png_error"] for c in session.captures), "Rendering captures export as PNGs")


def picker(session):
    project = session.output / "project"
    for path, text in {
        "README.md": "# Example\n",
        "docs/keys.md": "Keys.\n",
        "src/app.rs": "fn main() {\n    send();\n}\n",
        "src/clipboard.rs": "// Copies through OSC 52.\nfn send() {}\n",
        ".github/workflows/ci.yml": "on: push\n",
        ".gitignore": "built/\n",
        "built/app.rs": "fn built() {}\n",
    }.items():
        (project / path).parent.mkdir(parents=True, exist_ok=True)
        (project / path).write_text(text)
    (project / ".git").mkdir()
    session.key("Ctrl+q")
    session.start(*session.app_args, str(project))

    def rows():
        return session.state()["text"].splitlines()

    session.call("expect", "text", "Go to file", "--timeout", 3000)
    state, cells = session.capture("01-files")
    session.check("ci.yml" in state["text"] and "built" not in state["text"],
                  "Hidden files are listed and ignored ones are not")
    session.check(state["cursor"]["visible"] and state["cursor"]["y"] == 0, "The caret is in the query")
    session.type("cpb")
    state, cells = session.capture("02-typed")
    session.check("1 of 6" in rows()[0] and "clipboard.rs" in rows()[2], "Three letters find the file")
    name = next(find_cells([c for c in cells if c["y"] == 2], "clipboard"))
    session.check(name[0]["fg"] != name[1]["fg"], "The letters that matched stand out")
    session.check("Copies through" in rows()[2], "The preview shows the file")
    session.key("Ctrl+a")
    session.type("osc 52")
    session.key("Tab")
    session.call("expect", "text", "1 in 1 file", "--timeout", 3000)
    state, cells = session.capture("03-text")
    session.check(len(list(find_cells(cells, "osc 52", casefold=True))) == 3, "Query, result and preview show the match")
    session.key("Enter")
    state, cells = session.capture("04-opened")
    session.check("clipboard.rs" in state["text"] and "Go to file" not in state["text"], "Enter opens the file")
    session.key("Ctrl+p")
    session.call("resize", 60, 16)
    state, cells = session.capture("05-narrow")
    session.check("│" not in state["text"], "A narrow window has no preview")
    row = next(index for index, text in enumerate(rows()) if "keys.md" in text)
    session.click(5, row)
    session.check("Keys." in session.state()["text"], "A click opens the row under it")
    session.key("Ctrl+o")
    session.type("./src/")
    session.capture("06-folder")
    session.check([text.strip(" ▌") for text in rows()[2:4]] == ["app.rs", "clipboard.rs"], "A path lists its folder")
    session.key("Escape")


SUITES = {  # name: (scenario, fixture, size, text that shows it has opened)
    "captures": (captures, "screenshots.md", (80, 24), "Terminal acceptance"),
    "protocol": (protocol, "screenshots.md", (80, 24), "Terminal acceptance"),
    "unicode": (unicode_and_edits, "acceptance.md", (80, 24), "Terminal acceptance"),
    "workspace": (workspace, "writing.md", (160, 45), "A calmer place to write"),
    "themes": (themes, "writing.md", (160, 45), "A calmer place to write"),
    "reliability": (reliability, "writing.md", (160, 45), "A calmer place to write"),
    "chrome": (chrome, "chrome.md", (160, 45), "Chrome acceptance"),
    "workflows": (workflows, "workflows.md", (160, 45), "Workflow acceptance"),
    "rendering": (rendering, "rendering.md", (120, 40), "Rendering acceptance"),
    "picker": (picker, "workflows.md", (120, 30), "Workflow acceptance"),
}


def leave(session):
    """Quit normally. Ctrl+Q closes one tab at a time and quits after the
    last; every suite leaves only clean tabs behind."""
    session.key("Escape")
    for _ in range(10):
        session.key("Ctrl+q")
        if b"\x1b[?1049l" in session.traffic("READ"):
            break
    output = session.traffic("READ")
    session.check(output.count(b"\x1b[<1u") == 1 and output.index(b"\x1b[<1u") < output.index(b"\x1b[?1049l"),
                  "Graceful exit pops keyboard enhancement once before leaving alternate screen")


def run(suite, args):
    scenario, fixture, size, title = SUITES[suite]
    app_args = ["--theme", args.theme] + (["--icons", args.icons] if args.icons else [])
    output, error = args.output / suite, None
    try:
        with Session(args.tool, args.binary, output, Path(__file__).with_name(fixture), args.palette,
                     size=size, app_args=app_args, font=args.font) as session:
            try:
                session.call("expect", "text", title, "--timeout", 3000)
                scenario(session)
                leave(session)
            except Exception:
                with contextlib.suppress(Exception):  # The first error is the one to report.
                    session.capture("failure")
                raise
    except Exception as failure:
        error = f"{type(failure).__name__}: {failure}"
    write_json(output / "result.json", {"passed": error is None, "error": error})
    print(f"FAIL {suite}: {error}" if error else f"PASS {suite}", flush=True)
    return error is None


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("suites", nargs="*", metavar="suite", help="any of: " + ", ".join(SUITES))
    parser.add_argument("--tool", help="tui-test to use instead of the pinned one")
    parser.add_argument("--binary", default=BINARY, type=Path)
    parser.add_argument("--output", type=Path, help="a new folder; default target/visual/<time>")
    parser.add_argument("--palette", choices=PALETTES, default="dark", help="the terminal's colors")
    parser.add_argument("--theme", choices=["dark", "light", "terminal"], help="pica's theme; follows --palette")
    parser.add_argument("--icons", choices=["plain", "nerd"])
    parser.add_argument("--font", default="JetBrains Mono")
    args = parser.parse_args()
    unknown = set(args.suites) - set(SUITES)
    if unknown:
        parser.error("no such suite: " + ", ".join(sorted(unknown)))
    args.theme = args.theme or args.palette
    args.output = (args.output or ROOT / "target/visual" / time.strftime("%Y%m%d-%H%M%S")).resolve()
    args.output.mkdir(parents=True)
    exit_on_signals()
    results = [run(suite, args) for suite in args.suites or SUITES]
    print(args.output)
    sys.exit(not all(results))


if __name__ == "__main__":
    main()
