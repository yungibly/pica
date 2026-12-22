use super::*;
use pica::Document;
use ratatui::style::Modifier;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;
fn project(text: &str, caret: usize, width: usize, live: bool) -> Projection {
    let doc = Document::new(text);
    Projection::build(
        text,
        &Parsed::new(text, doc.markdown(), true, None),
        Selection {
            anchor: caret,
            head: caret,
        },
        width,
        live,
    )
}
fn display(p: &Projection) -> String {
    p.rows
        .iter()
        .map(|r| r.glyphs.iter().map(|g| g.text.as_str()).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn live_discloses_active_paragraph_and_preserves_letter_mapping() {
    let text = "active\n\n# Heading\n\nA **bold** word.";
    let p = project(text, 1, 80, true);
    assert!(display(&p).contains("Heading\n\nA bold word."));
    let source = text.find("bold").unwrap();
    let (row, col) = p.cursor(source);
    assert_eq!(p.hit(row, col).offset, source);
    let active = project(text, source, 80, true);
    assert!(display(&active).contains("A **bold** word."));
}

#[test]
fn every_hit_and_wrap_boundary_is_a_grapheme_boundary() {
    let text = "a界e\u{301}👩‍💻\tlast\r\nnext";
    let boundaries: Vec<_> = text
        .grapheme_indices(true)
        .map(|(i, _)| i)
        .chain([text.len()])
        .collect();
    for width in 1..12 {
        let p = project(text, 0, width, false);
        for row in 0..p.rows.len() {
            for col in 0..width + 3 {
                assert!(boundaries.contains(&p.hit(row, col).offset));
            }
        }
    }
}

#[test]
fn task_and_label_have_distinct_hit_targets() {
    let text = "intro\n\n- [ ] task";
    let p = project(text, 0, 80, true);
    let glyph = p.rows[2].glyphs.iter().find(|g| g.task.is_some()).unwrap();
    assert!(p.hit(2, glyph.column).task.is_some());
    let label = text.find("task").unwrap();
    let (row, col) = p.cursor(label);
    assert_eq!(
        p.hit(row, col),
        Hit {
            offset: label,
            task: None,
            affinity: Affinity::Downstream,
        }
    );
}

#[test]
fn document_control_sequences_never_reach_terminal() {
    let p = project("hello\x1b[31m\u{009b}text", 0, 80, false);
    assert!(!display(&p).contains(['\x1b', '\u{009b}']));
    assert!(display(&p).contains('␛'));
    // Fence info strings become labels drawn beside the code.
    let p = project(
        "intro\n\n```ru\u{202e}st\x1b]0;x\x07\nfn x() {}\n```\n",
        0,
        80,
        true,
    );
    let labels: Vec<_> = p
        .rows
        .iter()
        .filter_map(|row| row.fill.as_ref()?.label.as_ref())
        .collect();
    assert!(labels.iter().any(|(label, _)| label.contains("rust")));
    assert!(labels.iter().all(|(label, _)| !label.contains(unsafe_char)));
}

#[test]
fn hidden_markers_never_split_combining_sequences() {
    for text in [
        "intro\n\n**bold**\u{301}",
        "intro\n\n[link](url)\u{301}",
        "intro\n\n*\u{301}hi*",
        "intro\n\n\u{200d}tail",
        "\u{feff}# title\r\n\n- [ ] task",
    ] {
        let boundaries: Vec<_> = text
            .grapheme_indices(true)
            .map(|(i, _)| i)
            .chain([text.len()])
            .collect();
        for caret in &boundaries {
            for width in [2, 8, 80] {
                let p = project(text, *caret, width, true);
                for row in 0..p.rows.len() {
                    for col in 0..width + 1 {
                        assert!(
                            boundaries.contains(&p.hit(row, col).offset),
                            "{text:?} caret {caret} at {row}/{col}"
                        );
                    }
                }
                for glyph in p.rows.iter().flat_map(|r| &r.glyphs) {
                    assert_eq!(UnicodeWidthStr::width(glyph.text.as_str()), glyph.width);
                }
            }
        }
    }
}

#[test]
fn active_parent_item_does_not_disclose_its_nested_items() {
    let text = "- parent **text**\n  - child **text**\n";
    let p = project(text, 3, 80, true);
    assert!(display(&p).contains("- parent **text**"));
    assert!(display(&p).contains("  ◦ child text"));
}

#[test]
fn eof_reveals_the_whole_multiline_paragraph() {
    let text = "intro\n\nfirst **bold\ncontinued**";
    assert_eq!(display(&project(text, text.len(), 80, true)), text);
    let trailing = format!("{text}\n");
    assert!(!display(&project(&trailing, trailing.len(), 80, true)).contains("**"));
}

#[test]
fn bom_is_preserved_but_invisible_and_cr_is_a_line_boundary() {
    let text = "\u{feff}# title\r\rbody\r\nlast\n";
    let p = project(text, text.find("body").unwrap(), 80, true);
    assert_eq!(display(&p), "title\n\nbody\nlast\n");
    assert_eq!(p.cursor(text.find("body").unwrap()), (2, 0));
    assert_eq!(p.cursor(0), (0, 0));
}

#[test]
fn pointer_padding_preserves_adjacent_text_controls_and_clipping() {
    let text = "intro\n\n- [ ] one\n- [x] two";
    let doc = Document::new(text);
    let parsed = Parsed::new(text, doc.markdown(), true, None);
    let mut p = Projection::build(text, &parsed, Selection::caret(0), 80, true);
    let mut first = p.rows[2]
        .glyphs
        .iter()
        .find(|g| g.task == Some(0))
        .unwrap()
        .clone();
    let mut second = p.rows[3]
        .glyphs
        .iter()
        .find(|g| g.task == Some(1))
        .unwrap()
        .clone();
    let mut label = p.rows[2]
        .glyphs
        .iter()
        .find(|g| g.text == "o")
        .unwrap()
        .clone();
    first.column = 2;
    second.column = 3;
    label.column = 1;
    p.rows[2].glyphs = vec![label, first.clone(), second.clone()];
    assert!(p.pointer_task(&parsed, 2, 1, 80).is_none());
    assert_eq!(
        p.pointer_task(&parsed, 2, 2, 80),
        Some(&parsed.snapshot.tasks[0])
    );
    assert_eq!(
        p.pointer_task(&parsed, 2, 3, 80),
        Some(&parsed.snapshot.tasks[1])
    );
    p.rows[2].glyphs = vec![first.clone()];
    assert!(
        p.pointer_task(&parsed, 2, 1, 2).is_none(),
        "clipped checkbox must not claim visible padding"
    );
    second.column = 4;
    p.rows[2].glyphs = vec![first, second];
    assert!(
        p.pointer_task(&parsed, 2, 3, 80).is_none(),
        "shared padding stays a text hit"
    );
}

#[test]
fn prose_wraps_whole_words_and_retains_source_whitespace() {
    let text = "alpha beta gamma delta";
    let projected = project(text, 0, 13, true);
    assert_eq!(display(&projected), "alpha beta \ngamma delta");
    assert_eq!(
        projected
            .rows
            .iter()
            .flat_map(|row| &row.glyphs)
            .map(|glyph| glyph.text.as_str())
            .collect::<String>(),
        text
    );
    let boundary = text.find("gamma").unwrap();
    assert_eq!(projected.cursor(boundary), (1, 0));
    assert_eq!(
        projected.cursor_with_affinity(boundary, Affinity::Upstream),
        (0, 11)
    );
    assert_eq!(projected.hit(0, 11).offset, boundary);
    assert_eq!(projected.hit(1, 0).offset, boundary);
    // Markdown source view wraps prose at words too, and so do code and
    // plain-text files.
    assert_eq!(
        display(&project(text, 0, 13, false)),
        "alpha beta \ngamma delta"
    );
    let plain = Parsed::new(text, Document::new(text).markdown(), false, None);
    let plain = Projection::build(text, &plain, Selection::caret(0), 13, false);
    assert_eq!(display(&plain), "alpha beta \ngamma delta");
    let code = format!("```\n{text}\n```\n");
    assert!(display(&project(&code, 0, 14, true)).contains(" alpha beta \n gamma delta"));
}

/// Lay out `text` as a file that is not Markdown.
fn project_code(text: &str, width: usize) -> Projection {
    let parsed = Parsed::new(text, Document::new(text).markdown(), false, None);
    Projection::build(text, &parsed, Selection::caret(0), width, false)
}

#[test]
fn code_wraps_at_words_and_breaks_only_tokens_longer_than_a_row() {
    // The breaks 0.3.1 made at 70 columns: "…to the la / st file." and
    // "Action::Help / ),".
    let text = "    // Keep a few large blocks' saved states, or else to the last file.\n            Command::Help => Action::Help),\n";
    let p = project_code(text, 64);
    let rows: Vec<_> = p.rows.iter().map(row_text).collect();
    assert_eq!(
        rows,
        [
            "    // Keep a few large blocks' saved states, or else to the ",
            "    last file.",
            "            Command::Help => Action::Help),",
            "",
        ],
    );
    let narrow = project_code(text, 40);
    let rows: Vec<_> = narrow.rows.iter().map(row_text).collect();
    assert_eq!(
        rows,
        [
            "    // Keep a few large blocks' saved ",
            "    states, or else to the last file.",
            "            Command::Help => ",
            "            Action::Help),",
            "",
        ],
    );
    // Every source grapheme keeps a glyph, in order, at every width: wrapping
    // moves words and never hides or reorders text, and no row is too wide.
    for width in 2..90 {
        let p = project_code(text, width);
        let mut shown = String::new();
        for row in &p.rows {
            if row.line.is_some() && !shown.is_empty() {
                shown.push('\n');
            }
            for glyph in row.glyphs.iter().filter(|g| !g.source.is_empty()) {
                shown.push_str(&text[glyph.source.clone()]);
                assert!(glyph.column + glyph.width < width.max(2), "width {width}");
            }
        }
        assert_eq!(shown, text, "width {width}");
    }
    // A row breaks inside a word only when the word cannot fit a row of its
    // own, or when nothing but indentation stands before it: moving that
    // word down would leave its line's first row blank.
    let mut broken = 0;
    for width in 8..90 {
        let p = project_code(text, width);
        for (index, row) in p.rows.iter().enumerate().skip(1) {
            if row.line.is_some() {
                continue;
            }
            let before = text[..row.start].chars().next_back().unwrap();
            let after = text[row.start..].chars().next().unwrap();
            if before.is_whitespace() || after.is_whitespace() {
                continue;
            }
            broken += 1;
            // The word broken at this row's start, and the row it began on.
            let begin = text[..row.start]
                .rfind(char::is_whitespace)
                .map_or(0, |at| at + 1);
            let end = text[row.start..]
                .find(char::is_whitespace)
                .map_or(text.len(), |at| row.start + at);
            let home = p.rows[..index]
                .iter()
                .rposition(|r| r.start <= begin)
                .unwrap();
            let leads = !p.rows[home].glyphs.iter().any(|g| {
                !g.source.is_empty() && g.source.start < begin && !g.text.trim().is_empty()
            });
            let hang = row
                .glyphs
                .iter()
                .take_while(|g| g.source.is_empty())
                .count();
            assert!(
                leads || end - begin > width - 1 - hang,
                "width {width} row {index}: {:?} broken though it fits a row",
                &text[begin..end]
            );
        }
    }
    assert!(
        broken > 0,
        "narrow widths still break words too long to fit"
    );
    // A token longer than the row starts where it stands and breaks by
    // column, as before.
    let url = "see https://example.com/a/very/long/path/that/cannot/fit/in/one/row.html now\n";
    let rows: Vec<_> = project_code(url, 24).rows.iter().map(row_text).collect();
    assert_eq!(
        rows,
        [
            "see https://example.com",
            "/a/very/long/path/that/",
            "cannot/fit/in/one/row.h",
            "tml now",
            ""
        ]
    );
    // The one space between two words stays at the end of a full row,
    // without a cell, so the second word begins its row under the first.
    let rows = |text: &str, width: usize| -> Vec<String> {
        project_code(text, width)
            .rows
            .iter()
            .map(row_text)
            .collect()
    };
    assert_eq!(rows("alpha beta gamma", 11), ["alpha beta", "gamma"]);
    assert_eq!(
        rows("  alpha beta gamma delta", 13),
        ["  alpha beta", "  gamma ", "  delta"]
    );
    let p = project_code("alpha beta gamma", 11);
    let space = &p.rows[0].glyphs[10];
    assert_eq!((space.source.clone(), space.width), (10..11, 0));
    assert_eq!(p.cursor(10), (0, 10));
    assert_eq!(p.cursor(11), (1, 0));
    assert_eq!(p.cursor_with_affinity(11, Affinity::Upstream), (0, 10));
    assert_eq!(p.hit(1, 0).offset, 11);
    // Any other space keeps its cell, as code shows its spaces: a run of
    // them wraps by column, and so does one that ends its line.
    assert_eq!(rows("alpha beta  gamma", 11), ["alpha beta", "  gamma"]);
    assert_eq!(rows("alpha beta \tgamma", 11), ["alpha beta", "    gamma"]);
    assert_eq!(rows("alpha beta \nx", 11), ["alpha beta", " ", "x"]);
}

#[test]
fn word_wrap_handles_hidden_markers_wide_text_tabs_and_unbroken_words() {
    let text = "intro\n\nalpha **beta** gamma [delta](somewhere) e\u{301}clair 界面\tlast abcdefghijklmnop";
    let boundaries: Vec<_> = text
        .grapheme_indices(true)
        .map(|(offset, _)| offset)
        .chain([text.len()])
        .collect();
    for width in 2..30 {
        for caret in [0, text.find("beta").unwrap(), text.len()] {
            let projected = project(text, caret, width, true);
            for (row_number, row) in projected.rows.iter().enumerate() {
                for col in 0..width + 2 {
                    assert!(boundaries.contains(&projected.hit(row_number, col).offset));
                }
                for glyph in row.glyphs.iter().filter(|g| !g.source.is_empty()) {
                    assert!(boundaries.contains(&glyph.source.start));
                    assert!(boundaries.contains(&glyph.source.end));
                    assert!(glyph.column + glyph.width < width);
                    assert_eq!(
                        projected.cursor(glyph.source.start),
                        (row_number, glyph.column)
                    );
                    // A space collapsed at a soft wrap occupies no cell.
                    if glyph.width > 0 {
                        assert_eq!(
                            projected.hit(row_number, glyph.column).offset,
                            glyph.source.start
                        );
                    }
                }
            }
        }
    }
    let rendered = display(&project("intro\n\nalpha **beta** gamma", 0, 13, true));
    assert!(rendered.contains("alpha beta \ngamma"));
}

fn parsed(text: &str) -> Parsed {
    Parsed::new(text, Document::new(text).markdown(), true, None)
}

fn row_text(row: &VisualRow) -> String {
    row.glyphs.iter().map(|g| g.text.as_str()).collect()
}

const RICH: &str = "---\ntitle: Notes\n---\n\n# Title\n\nSetext\n======\n\nA **bold** `code` and [link](u) with ~~old~~ text.\n\n- [x] done item\n- [ ] open item that is long enough to wrap in narrow views\n  - nested\n\n1. first\n2. second\n\n> quoted text that also wraps when the window is narrow\n>> nested quote\n\n> [!WARNING]\n> Careful.\n\n```rust\nfn main() {}\n```\n\n    indented code\n\n| a | bb |\n| :- | -: |\n| xyz | 1 |\n| wide cell with several words | 22 |\n\n---\n\nend\n";

#[test]
fn tables_render_as_aligned_grids_that_map_cells_to_source() {
    let text = "intro\n\n| a | bb |\n| :- | -: |\n| xyz | 1 |\n\nafter\n";
    let p = project(text, 0, 80, true);
    let rows: Vec<_> = p.rows.iter().map(row_text).collect();
    let top = rows.iter().position(|r| r == "a    bb").unwrap();
    assert_eq!(rows[top + 1], "───  ──");
    assert_eq!(rows[top + 2], "xyz   1");
    assert_eq!(rows[top + 3], "");
    assert_eq!(rows[top + 4], "after");
    // The header and rows can take the caret; the rule under it cannot.
    assert!(p.rows[top].navigable && !p.rows[top + 1].navigable);
    assert_eq!(p.rows[top].line, Some(3));
    assert_eq!(p.rows[top + 1].line, Some(4));
    assert_eq!(p.rows[top + 2].line, Some(5));
    assert_eq!(p.rows[top + 4].line, Some(7));
    let colors = crate::theme::palette();
    assert_eq!(p.rows[top].glyphs[0].style.fg, Some(colors.muted));
    assert_eq!(p.rows[top + 1].glyphs[0].style.fg, Some(colors.faint));
    let xyz = text.find("xyz").unwrap();
    let (row, col) = p.cursor(xyz);
    assert_eq!((row, col), (top + 2, 0));
    assert_eq!(p.hit(row, col).offset, xyz);
    // Gaps and padding answer with neighbouring source, never a new offset.
    assert_eq!(p.hit(top + 2, 3).offset, xyz + 3);
    assert_eq!(p.hit(top + 2, 5).offset, text.find("1 |").unwrap());
    assert_eq!(p.navigable_row(top, 1), top + 2);
    assert_eq!(p.navigable_row(top + 2, -1), top);
    // With the caret inside, the table is ordinary editable source.
    let open = project(text, xyz, 80, true);
    assert!(display(&open).contains("| xyz | 1 |"));
}

#[test]
fn narrow_tables_wrap_cells_inside_fitted_columns_or_stay_source() {
    let text =
        "x\n\n| name | description |\n| --- | --- |\n| a | a long description that cannot fit |\n";
    let p = project(text, 0, 30, true);
    let rows: Vec<_> = p.rows.iter().map(row_text).collect();
    let first = rows.iter().position(|r| r.starts_with("a  ")).unwrap();
    assert!(rows[first].starts_with("a     a long"), "{rows:#?}");
    assert!(rows[first + 1].starts_with("      "), "{rows:#?}");
    for row in &p.rows {
        for glyph in &row.glyphs {
            assert!(glyph.column + glyph.width < 30, "{rows:#?}");
        }
    }
    let words: String = p
        .rows
        .iter()
        .flat_map(|r| &r.glyphs)
        .filter(|g| !g.source.is_empty())
        .map(|g| g.text.as_str())
        .collect();
    assert!(words.contains("fit"));
    // Too narrow for a grid: source stays visible and editable.
    assert!(display(&project(text, 0, 8, true)).contains("| a |"));
}

#[test]
fn headerless_tables_drop_the_empty_header_and_space_wrapped_rows() {
    let text = "intro\n\n| | |\n|---|---|\n| Source | 3,554 lines |\n| Engine | `Player.tsx` is long, with refs (`blockedRef`, `failedRef`) |\n| Usage | zero |\n\nafter\n";
    let p = project(text, 0, 40, true);
    let rows: Vec<_> = p.rows.iter().map(row_text).collect();
    let top = rows
        .iter()
        .position(|r| r.starts_with("Source  3,554 lines"))
        .unwrap();
    let last = rows
        .iter()
        .position(|r| r.starts_with("Usage   zero"))
        .unwrap();
    let table = &rows[top..=last];
    // The engine row wraps, so a blank row closes every row but the last.
    let blanks: Vec<_> = (top..=last).filter(|row| rows[*row].is_empty()).collect();
    assert_eq!(blanks.len(), 2, "{table:#?}");
    for blank in &blanks {
        assert!(!p.rows[*blank].navigable);
        assert_eq!(p.rows[*blank].line, None);
    }
    assert_eq!(blanks[0], top + 1);
    assert!(rows[blanks[0] + 1].starts_with("Engine  "), "{table:#?}");
    assert_eq!(blanks[1] + 1, last);
    // Code keeps its padding and punctuation on the same line.
    for row in table {
        let cell = row.get(8..).unwrap_or("").trim();
        assert!(
            !cell.starts_with([',', ')']) && !cell.ends_with('('),
            "{table:#?}"
        );
    }
    // Source lines still count the hidden header and delimiter.
    assert_eq!(p.rows[top].line, Some(5));
    assert_eq!(p.rows[blanks[0] + 1].line, Some(6));
    assert_eq!(p.rows[last].line, Some(7));
    assert_eq!(rows[last + 2], "after");
    assert_eq!(p.rows[last + 2].line, Some(9));
    let source = text.find("Source").unwrap();
    assert_eq!(p.cursor(source), (top, 0));
    assert_eq!(p.hit(top, 0).offset, source);
    assert_eq!(p.navigable_row(top, 1), blanks[0] + 1);
    assert_eq!(p.navigable_row(last, -1), blanks[1] - 1);
}

#[test]
fn lone_headers_and_aligned_wrapped_cells_keep_tidy_edges() {
    let text = "x\n\n| Only header |\n| --- |\n\n| n | d |\n| --- | ---: |\n| a | one two three four five six seven |\n\nend\n";
    let p = project(text, 0, 24, true);
    let rows: Vec<_> = p.rows.iter().map(row_text).collect();
    // Nothing follows a lone header, so no rule does either.
    let top = rows.iter().position(|r| r == "Only header").unwrap();
    assert_eq!(rows[top + 1], "");
    // Right-aligned lines end at the column edge, not a space before it.
    let rule = rows.iter().position(|r| r.starts_with('─')).unwrap();
    let edge = UnicodeWidthStr::width(rows[rule].as_str());
    let cells: Vec<_> = rows[rule + 1..]
        .iter()
        .take_while(|r| !r.is_empty())
        .collect();
    assert!(cells.len() > 1, "{rows:#?}");
    for row in cells {
        assert_eq!(row.len(), edge, "{rows:#?}");
        assert!(!row.ends_with(' '), "{rows:#?}");
    }
    let end = rows.iter().position(|r| r == "end").unwrap();
    assert_eq!(p.rows[end].line, Some(10));
}

#[test]
fn code_spans_wrap_with_their_padding_and_punctuation() {
    crate::theme::set_theme(crate::theme::Theme::Dark);
    let text = "intro\n\nRefs (`blockedRef`, `failedRef`, `graphRef`, `modeRef`) wrap here.";
    let row_of = |p: &Projection, offset: usize| {
        p.rows
            .iter()
            .position(|row| row.glyphs.iter().any(|g| g.source.start == offset))
            .unwrap()
    };
    for width in 16..64 {
        let p = project(text, 0, width, true);
        let rows: Vec<_> = p.rows.iter().map(row_text).collect();
        for word in ["blockedRef", "failedRef", "graphRef", "modeRef"] {
            let at = text.find(word).unwrap();
            let end = at + word.len();
            // Opening padding, text, closing padding, and what follows.
            assert_eq!(row_of(&p, at - 1), row_of(&p, at), "{rows:#?}");
            assert_eq!(row_of(&p, end - 1), row_of(&p, end), "{rows:#?}");
            assert_eq!(row_of(&p, end), row_of(&p, end + 1), "{rows:#?}");
        }
        let open = text.find('(').unwrap();
        assert_eq!(row_of(&p, open), row_of(&p, open + 1), "{rows:#?}");
    }
    // The space CommonMark strips inside each end of a span is padding too.
    let text = "intro\n\nTo show a tick, write `` `tick` `` in the source.";
    let tick = text.find("`` `").unwrap();
    let close = text.rfind(" ``").unwrap();
    for width in 12..48 {
        let p = project(text, 0, width, true);
        let rows: Vec<_> = p.rows.iter().map(row_text).collect();
        assert_eq!(row_of(&p, tick), row_of(&p, tick + 3), "{rows:#?}");
        assert_eq!(row_of(&p, close - 1), row_of(&p, close), "{rows:#?}");
    }
}

#[test]
fn stripped_code_span_spaces_join_the_padding() {
    crate::theme::set_theme(crate::theme::Theme::Dark);
    let text = "x\n\nwrite `` `tick` `` or ` a ` but not `  `";
    let p = project(text, 0, 80, true);
    let background = crate::theme::palette().code_background;
    let mut chips: Vec<String> = Vec::new();
    let mut previous = false;
    for glyph in &p.rows[2].glyphs {
        let chip = glyph.style.bg == Some(background);
        if chip && !previous {
            chips.push(String::new());
        }
        if chip {
            chips.last_mut().unwrap().push_str(&glyph.text);
        }
        previous = chip;
    }
    // A span of only spaces keeps them all.
    assert_eq!(chips, [" `tick` ", " a ", "    "]);
}

#[test]
fn alert_titles_too_wide_for_their_rails_start_a_row() {
    use crate::icons::{self, IconSet};
    let old_icons = icons::current();
    for set in [IconSet::Plain, IconSet::Nerd] {
        icons::set(set);
        for (kind, title) in [
            ("NOTE", "Note"),
            ("TIP", "Tip"),
            ("IMPORTANT", "Important"),
            ("WARNING", "Warning"),
            ("CAUTION", "Caution"),
        ] {
            for depth in 1..=3 {
                let quote = "> ".repeat(depth);
                let text = format!("intro\n\n{quote}[!{kind}]\n{quote}Body.\n");
                for width in 12..28 {
                    let p = project(&text, 0, width, true);
                    let rows: Vec<_> = p.rows.iter().map(row_text).collect();
                    let context = format!("{set:?} {kind} width {width}: {rows:#?}");
                    assert!(rows.iter().any(|r| r.contains(title)), "{context}");
                    for glyph in p.rows.iter().flat_map(|r| &r.glyphs) {
                        assert!(glyph.column + glyph.width < width, "{context}");
                    }
                }
            }
        }
    }
    icons::set(old_icons);
}

#[test]
fn a_line_opening_with_a_long_word_or_code_keeps_its_hang() {
    for (text, hang) in [
        (
            "x\n\n- `useCallbackWithDependencies` keeps the rest under its text\n",
            2,
        ),
        (
            "x\n\n- [ ] `useCallbackWithDependencies` keeps the rest under it\n",
            2,
        ),
        (
            "x\n\n> `useCallbackWithDependencies` keeps the rest under its rail\n",
            2,
        ),
        (
            "x\n\n1. supercalifragilisticexpialidocious keeps the rest aligned\n",
            3,
        ),
    ] {
        for width in 16..48 {
            let p = project(text, 0, width, true);
            let rows: Vec<_> = p.rows.iter().map(row_text).collect();
            let first = p.rows.iter().position(|r| r.line == Some(3)).unwrap();
            let wrapped = p.rows[first + 1..].iter().take_while(|r| r.line.is_none());
            for row in wrapped {
                let text = row.glyphs.iter().find(|g| !g.source.is_empty()).unwrap();
                assert_eq!(text.column, hang, "width {width}: {rows:#?}");
            }
        }
    }
}

#[test]
fn code_surfaces_hide_fences_and_name_their_language() {
    let text = "intro\n\n```rust\nfn x() {}\n\n```\n";
    let nested = [
        ("intro\n\n> ```rust\n> fn x() {}\n>\n> ```\n", 2),
        ("intro\n\n- item\n\n  ```rust\n  fn x() {}\n\n  ```\n", 2),
        ("intro\n\n    fn x() {}\n\n    fn y() {}\n", 4),
    ];
    // Without a surface color a hairline marks the block instead, in the
    // same cell, so that the text sits in the same place either way.
    for (theme, kind) in [
        (crate::theme::Theme::Terminal, FillKind::Rail),
        (crate::theme::Theme::Dark, FillKind::Band),
    ] {
        crate::theme::set_theme(theme);
        let p = project(text, 0, 40, true);
        let label = p.rows[2].fill.as_ref().unwrap().label.as_ref().unwrap();
        assert_eq!(label.0, "rust");
        for (index, row) in p.rows[2..=5].iter().enumerate() {
            let fill = row.fill.as_ref().unwrap();
            assert_eq!((fill.kind, fill.from), (kind, 0), "row {index}");
            assert_eq!(fill.label.is_some(), index == 0);
        }
        // Text at the left edge moves in by the surface's one cell, and the
        // caret goes with it, on a blank line too.
        assert_eq!(row_text(&p.rows[3]), " fn x() {}");
        assert_eq!(p.cursor(text.find("fn").unwrap()), (3, 1));
        assert_eq!(p.cursor(text.find("\n\n```\n").unwrap() + 1), (4, 1));
        assert_eq!(p.hit(3, 0).offset, text.find("fn").unwrap());
        // It stays there when the caret enters and the fences show.
        let inside = project(text, text.find("fn").unwrap(), 40, true);
        assert_eq!(row_text(&inside.rows[2]), " ```rust");
        assert_eq!(row_text(&inside.rows[3]), " fn x() {}");
        for row in &inside.rows[2..=5] {
            let fill = row.fill.as_ref().unwrap();
            assert_eq!((fill.kind, &fill.label), (kind, &None));
        }
        // Inside a quote or a list item, or indented, there is a cell to
        // spare, and every row of the block begins at the same one.
        for (nested, column) in nested {
            let p = project(nested, 0, 40, true);
            let code = p
                .rows
                .iter()
                .position(|row| row_text(row).ends_with("fn x() {}"))
                .unwrap();
            let text = p.rows[code].glyphs.iter().find(|g| g.text == "f").unwrap();
            assert_eq!(text.column, column, "{nested:?}");
            for row in &p.rows[code..=code + 2] {
                let fill = row.fill.as_ref().unwrap();
                assert_eq!((fill.kind, fill.from), (kind, column - 1), "{nested:?}");
            }
        }
    }
    // Source view shows plain source without surfaces, at the left edge.
    let source = project(text, 0, 40, false);
    assert!(source.rows.iter().all(|r| r.fill.is_none()));
    assert_eq!(row_text(&source.rows[3]), "fn x() {}");
}

#[test]
fn wrapped_code_stays_inside_its_surface() {
    crate::theme::set_theme(crate::theme::Theme::Dark);
    for line in [
        "one two three four five six",
        "                deep words wrap here",
    ] {
        let text = format!("```\n{line}\n```\n\nend");
        for width in 10..40 {
            let p = project(&text, text.len(), width, true);
            for row in p.rows.iter().filter(|row| row.fill.is_some()) {
                let first = row.glyphs.iter().find(|g| !g.source.is_empty());
                assert!(first.is_none_or(|glyph| glyph.column > 0), "{width}");
                let fill = row.fill.as_ref().unwrap();
                assert_eq!((fill.kind, fill.from), (FillKind::Band, 0));
                let end = row.glyphs.last().map_or(0, |g| g.column + g.width);
                assert!(end < width, "{width}: {end}");
            }
        }
    }
}

#[test]
fn headings_share_one_ink_and_start_at_the_edge() {
    let text = "# One\n\n## Two\n\nTitle\n---\n\n###### Six\n\nend";
    let p = project(text, text.len(), 40, true);
    let colors = crate::theme::palette();
    for (row, title) in [(0, "One"), (2, "Two"), (4, "Title"), (7, "Six")] {
        assert_eq!(row_text(&p.rows[row]), title);
        assert_eq!(p.rows[row].fill, None);
        for glyph in &p.rows[row].glyphs {
            assert_eq!(glyph.style.fg, Some(colors.heading));
            assert!(glyph.style.add_modifier.contains(Modifier::BOLD));
        }
    }
    let rule = p.rows[5].fill.as_ref().unwrap();
    assert_eq!((rule.kind, rule.color), (FillKind::Rule, colors.faint));
    assert!(p.rows[5].glyphs.is_empty());
}

#[test]
fn wrapped_items_and_quotes_hang_under_their_content() {
    let text = "- [ ] one two three four five six seven\n\n> alpha beta gamma delta epsilon zeta\n";
    let p = project(text, text.len(), 24, true);
    let item = p.rows.iter().position(|r| r.line == Some(1)).unwrap();
    let continuation = &p.rows[item + 1];
    assert_eq!(continuation.line, None);
    assert!(continuation.glyphs[..2].iter().all(|g| g.source.is_empty()));
    assert_eq!(continuation.glyphs[2].column, 2);
    assert!(!continuation.glyphs[2].source.is_empty());
    let quote = p.rows.iter().position(|r| r.line == Some(3)).unwrap();
    let wrapped = &p.rows[quote + 1];
    assert_eq!(wrapped.glyphs[0].text, parse::RAIL);
    assert!(wrapped.glyphs[0].source.is_empty());
    // Clicking the hanging indent places the caret at the row's first letter.
    assert_eq!(p.hit(item + 1, 0).offset, continuation.start);
    assert_eq!(p.cursor(continuation.start), (item + 1, 2));
}

#[test]
fn alerts_become_titled_callouts_with_colored_rails() {
    let text = "> [!TIP]\n> Try this.\n";
    let p = project(text, text.len(), 40, true);
    assert_eq!(row_text(&p.rows[0]), format!("{} Tip", parse::RAIL));
    assert_eq!(row_text(&p.rows[1]), format!("{} Try this.", parse::RAIL));
    let tip = crate::theme::palette().callouts[1];
    assert_eq!(p.rows[0].glyphs[0].style.fg, Some(tip));
    assert_eq!(p.rows[0].glyphs[2].style.fg, Some(tip));
}

#[test]
fn tasks_replace_their_bullet_and_checked_text_is_struck() {
    let text = "- [x] done\n- [ ] open\n* plain\n";
    let p = project(text, text.len(), 40, true);
    let icons = crate::icons::current();
    assert_eq!(row_text(&p.rows[0]), format!("{} done", icons.task(true)));
    assert_eq!(row_text(&p.rows[1]), format!("{} open", icons.task(false)));
    assert_eq!(row_text(&p.rows[2]), "• plain");
    let done = p.rows[0].glyphs.iter().find(|g| g.text == "d").unwrap();
    assert!(done.style.add_modifier.contains(Modifier::CROSSED_OUT));
    let open = p.rows[1].glyphs.iter().find(|g| g.text == "o").unwrap();
    assert!(!open.style.add_modifier.contains(Modifier::CROSSED_OUT));
}

#[test]
fn front_matter_is_a_surface_not_a_rule_and_heading() {
    crate::theme::set_theme(crate::theme::Theme::Dark);
    let text = "---\ntitle: x\n---\n\nbody\n";
    let p = project(text, text.len(), 40, true);
    assert_eq!(p.rows[0].fill.as_ref().unwrap().kind, FillKind::Band);
    assert_eq!(p.rows[1].fill.as_ref().unwrap().kind, FillKind::Band);
    assert_eq!(row_text(&p.rows[1]), " title: x");
    assert_eq!(p.rows[2].fill.as_ref().unwrap().kind, FillKind::Band);
}

#[test]
fn inline_code_delimiters_become_padding_of_the_same_width() {
    crate::theme::set_theme(crate::theme::Theme::Dark);
    let text = "a `b` c\n\nx";
    let rendered = project(text, text.len(), 40, true);
    assert_eq!(display(&rendered), "a  b  c\n\nx");
    let background = crate::theme::palette().code_background;
    assert!(
        rendered.rows[0].glyphs[2..5]
            .iter()
            .all(|g| g.style.bg == Some(background))
    );
}

#[test]
fn inline_code_without_a_surface_hides_its_backticks_and_keeps_its_color() {
    crate::theme::set_theme(crate::theme::Theme::Terminal);
    let colors = crate::theme::palette();
    assert_eq!(colors.code_background, colors.background);
    // With no code surface to pad, the backticks are hidden like bold's
    // stars, and the code's own color sets it apart from the prose.
    let text = "a `b` c and `` `tick` `` and ` d `\n\nx";
    let rendered = project(text, text.len(), 60, true);
    assert_eq!(display(&rendered), "a b c and `tick` and d\n\nx");
    let spans = [
        text.find('b').unwrap()..text.find('b').unwrap() + 1,
        text.find("`tick`").unwrap()..text.find("`tick`").unwrap() + 6,
        text.find(" d ").unwrap() + 1..text.find(" d ").unwrap() + 2,
    ];
    for glyph in &rendered.rows[0].glyphs {
        let code = spans.iter().any(|span| span.contains(&glyph.source.start));
        assert_eq!(
            glyph.style.fg == Some(colors.code),
            code,
            "{:?} at column {}",
            glyph.text,
            glyph.column
        );
    }
    // The caret maps through the hidden marks, and clicks land on letters.
    let b = text.find('b').unwrap();
    assert_eq!(rendered.cursor(b), (0, 2));
    assert_eq!(rendered.hit(0, 2).offset, b);
    assert_eq!(rendered.cursor(b + 2), (0, 3));
    // The block holding the caret shows its exact source.
    assert_eq!(display(&project(text, 0, 60, true)), text);
    // Code that is only spaces would vanish without its backticks.
    let blank = "see `  ` here\n\nx";
    assert_eq!(display(&project(blank, blank.len(), 40, true)), blank);
    // Source view never hides anything.
    assert_eq!(display(&project(text, text.len(), 60, false)), text);
    crate::theme::set_theme(crate::theme::Theme::Dark);
}

#[test]
fn badges_and_images_show_their_label_alone() {
    use crate::icons::{self, IconSet};
    let old_icons = icons::current();
    icons::set(IconSet::Plain);
    crate::theme::set_theme(crate::theme::Theme::Dark);
    let link = crate::theme::palette().link;
    let styled = |p: &Projection, row: usize, word: &str, underlined: bool, italic: bool| {
        let line = row_text(&p.rows[row]);
        let at = line
            .find(word)
            .unwrap_or_else(|| panic!("{word} in {line:?}"));
        let glyphs: Vec<_> = p.rows[row]
            .glyphs
            .iter()
            .filter(|g| g.width > 0)
            .skip(line[..at].chars().count())
            .take(word.chars().count())
            .collect();
        for glyph in glyphs {
            let modifiers = glyph.style.add_modifier;
            assert_eq!(glyph.style.fg, Some(link), "{word}: {:?}", glyph.text);
            assert_eq!(
                modifiers.contains(Modifier::UNDERLINED),
                underlined,
                "{word}"
            );
            assert_eq!(modifiers.contains(Modifier::ITALIC), italic, "{word}");
        }
    };
    // A badge is an image inside a link: its alt text, styled as a link.
    let badge = "intro\n\n[![CI](https://example.com/ci/badge.svg)](https://example.com/ci) [![Docs](d.svg)](https://docs.example) and ![a cat](cat.png) end\n";
    let p = project(badge, 0, 80, true);
    assert_eq!(row_text(&p.rows[2]), "CI Docs and a cat end");
    styled(&p, 2, "CI", true, true);
    styled(&p, 2, "Docs", true, true);
    styled(&p, 2, "a cat", false, true);
    // Clicks and the caret land in the alt text, never in hidden syntax.
    let ci = badge.find("CI").unwrap();
    assert_eq!(p.cursor(ci), (2, 0));
    assert_eq!(p.hit(2, 1).offset, ci + 1);
    let docs = badge.find("Docs").unwrap();
    assert_eq!(p.hit(2, 3).offset, docs);
    // The block holding the caret shows its exact source.
    let active = project(badge, ci, 200, true);
    assert_eq!(row_text(&active.rows[2]), badge.lines().nth(2).unwrap());
    // Labels need not be a plain slice of the source.
    for (source, shown) in [
        ("[a `](` b](u)", "a  ](  b"),
        ("[a \\[b\\]](u)", "a \\[b\\]"),
        ("[**bold** label](u \"title\")", "bold label"),
        ("![alt *with* emphasis](i.png)", "alt with emphasis"),
        ("[label ](u)", "label "),
        // Reference links and labels with nothing to show stay as written.
        ("[text][ref]", "[text][ref]"),
        ("[](https://example.com)", "[](https://example.com)"),
        ("![](shot.png)", "![](shot.png)"),
        ("[![](badge.svg)](u)", "![](badge.svg)"),
    ] {
        let text = format!("intro\n\nsee {source} here\n\n[ref]: https://example.com\n");
        let p = project(&text, 0, 80, true);
        assert_eq!(
            row_text(&p.rows[2]),
            format!("see {shown} here"),
            "{source}"
        );
    }
    // An optional icon stands in for the image's mark.
    icons::set(IconSet::Nerd);
    let icon = IconSet::Nerd.image();
    let p = project(badge, 0, 80, true);
    assert_eq!(
        row_text(&p.rows[2]),
        format!("{icon} CI {icon} Docs and {icon} a cat end")
    );
    icons::set(old_icons);
}

#[test]
fn every_layout_of_a_rich_document_keeps_its_source_contracts() {
    let text = RICH;
    let boundaries: Vec<_> = text
        .grapheme_indices(true)
        .map(|(i, _)| i)
        .chain([text.len()])
        .collect();
    let parsed = parsed(text);
    for caret in boundaries.iter().step_by(3) {
        for width in [6, 13, 40, 90] {
            for live in [true, false] {
                let p = Projection::build(text, &parsed, Selection::caret(*caret), width, live);
                assert!(p.rows.iter().any(|r| r.navigable));
                for (index, row) in p.rows.iter().enumerate() {
                    let mut column = 0;
                    for glyph in &row.glyphs {
                        assert!(glyph.column >= column, "overlap at row {index}");
                        column = glyph.column + glyph.width;
                        assert_eq!(UnicodeWidthStr::width(glyph.text.as_str()), glyph.width);
                        assert!(boundaries.contains(&glyph.source.start));
                        assert!(boundaries.contains(&glyph.source.end));
                    }
                    assert!(column < width.max(2) + 1, "row {index} at width {width}");
                    for col in [0, 1, width / 2, width] {
                        assert!(boundaries.contains(&p.hit(index, col).offset));
                    }
                }
                for offset in &boundaries {
                    let (row, _) = p.cursor(*offset);
                    assert!(row < p.rows.len());
                }
                let lines = p.rows.iter().filter_map(|r| r.line).collect::<Vec<_>>();
                assert!(lines.windows(2).all(|pair| pair[1] == pair[0] + 1));
                assert_eq!(lines.first(), Some(&1));
                if caret % 7 == 0 {
                    let disclosed = if live {
                        parsed.disclosed(text, Selection::caret(*caret))
                    } else {
                        Vec::new()
                    };
                    check_windows(text, &parsed, &disclosed, width, live, &p);
                }
            }
        }
    }
}

#[test]
fn spaces_at_a_soft_wrap_hang_invisibly_instead_of_indenting_the_next_row() {
    // "alpha beta" fills a row exactly; the following space must not lead.
    let text = "alpha beta gamma";
    let p = project(text, text.len(), 11, true);
    assert_eq!(display(&p), "alpha beta\ngamma");
    let space = &p.rows[0].glyphs[10];
    assert_eq!((space.text.as_str(), space.width), ("", 0));
    assert_eq!(p.rows[1].glyphs[0].text, "g");
    let boundary = text.find("gamma").unwrap();
    assert_eq!(p.cursor(boundary), (1, 0));
    assert_eq!(
        p.cursor_with_affinity(boundary, Affinity::Upstream),
        (0, 10)
    );
    // Code treats the one space between two words the same way, and keeps
    // every other space visible.
    let code = format!("```\n{text}\n```\n");
    assert!(display(&project(&code, 0, 12, true)).contains(" alpha beta\n gamma"));
    let spaced = "```\nalpha beta  gamma\n```\n";
    assert!(display(&project(spaced, 0, 12, true)).contains(" alpha beta\n   gamma"));
}

#[test]
fn nested_items_hang_exactly_under_their_text() {
    let text = "x\n\n2. step\n   - with a nested bullet that wraps around\n";
    let p = project(text, 0, 30, true);
    let rows: Vec<_> = p.rows.iter().map(row_text).collect();
    let first = rows.iter().position(|r| r.contains("with")).unwrap();
    let text_column = p.rows[first]
        .glyphs
        .iter()
        .find(|g| g.text == "w")
        .unwrap()
        .column;
    let next = &p.rows[first + 1];
    let continued = next.glyphs.iter().find(|g| !g.source.is_empty()).unwrap();
    assert_eq!(continued.column, text_column, "{rows:#?}");
}

#[test]
fn fenced_code_front_matter_and_html_blocks_are_highlighted_by_language() {
    let text = "---\nkey: value\n---\n\n```rust\nfn main() {}\n```\n\n<div class=\"x\">hi</div>\n\n```nonsense\nfn plain()\n```\n";
    let p = project(text, text.len(), 60, true);
    let colors = crate::theme::palette();
    let glyph = |needle: &str, nth: usize| {
        let at = text.match_indices(needle).nth(nth).unwrap().0;
        p.rows
            .iter()
            .flat_map(|row| &row.glyphs)
            .find(|glyph| glyph.source.start == at && !glyph.source.is_empty())
            .unwrap()
            .clone()
    };
    assert_eq!(glyph("fn", 0).style.fg, Some(colors.syntax.keyword));
    assert_eq!(glyph("main", 0).style.fg, Some(colors.syntax.function));
    assert_eq!(glyph("key", 0).style.fg, Some(colors.syntax.property));
    assert_eq!(glyph("div", 0).style.fg, Some(colors.syntax.tag));
    // Unknown languages stay plain code text.
    assert_eq!(glyph("fn", 1).style.fg, Some(colors.foreground));
}

#[test]
fn other_files_highlight_as_their_language_without_markdown_rendering() {
    let text = "# not a heading\nfn go() {}\n";
    let rust = crate::syntax::Language::for_path(std::path::Path::new("x.rs"));
    let parsed = Parsed::new(text, Document::new(text).markdown(), false, rust);
    let p = Projection::build(text, &parsed, Selection::caret(0), 40, false);
    assert_eq!(display(&p), text);
    let keyword = p.rows[1].glyphs.iter().find(|g| g.text == "f").unwrap();
    assert_eq!(
        keyword.style.fg,
        Some(crate::theme::palette().syntax.keyword)
    );
    assert!(p.rows.iter().all(|row| row.fill.is_none()));
}

/// Deterministic noise for generated documents.
struct Noise(u64);
impl Noise {
    fn below(&mut self, bound: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % bound as u64) as usize
    }
    fn text(&mut self, pieces: &[&str], count: usize) -> String {
        (0..count)
            .map(|_| pieces[self.below(pieces.len())])
            .collect()
    }
}

#[rustfmt::skip]
const MARKDOWN_PIECES: &[&str] = &[
    "#", "# ", "## ", "###### ", "\n", "\n\n", "\r\n", "\r", " ", "  ", "\t", "*", "**", "_", "__",
    "~", "~~", "`", "``", "```", "~~~", "```rust\n", "```py\n", "```\n", "[", "]", "(", ")", "![",
    "](", "<", ">", "> ", ">> ", "- ", "* ", "+ ", "1. ", "2) ", "- [ ] ", "- [x] ", "|",
    "| a | b |\n", "|---|:-:|\n", "| - |\n", "---\n", "***\n", "===\n", "\\", "&amp;", "&#x41;",
    "<div>", "</div>", "<!--", "-->", "http://x.y", "www.a.b", "a", "word ", "é", "e\u{301}", "界",
    "👩\u{200d}💻", "\u{200b}", "\u{202e}", "\x1b", "\u{7f}", "\u{9b}", "[!NOTE]\n", "[!TIP] ",
    "    ", "\u{a0}", "x\n---\n", "---\ntitle: a\n---\n", "[r]: /u\n", "[r]", "<http://a>",
    "a@b.co",
];

#[rustfmt::skip]
const CODE_PIECES: &[&str] = &[
    "\"", "'", "`", "\\", "/*", "*/", "//", "#", "--", "<!--", "-->", "\"\"\"", "'''", "r#\"",
    "\"#", "<<EOF\n", "<<-EOF\n", "<<'EOF'\n", "EOF\n", "${", "}", "{", "(", ")", "[", "]", "$(",
    "\n", "\r\n", "\r", "\t", " ", "fn ", "let ", "def ", "class ", "0x1F", "1.5e10", "0b101",
    "'a'", "b'x'", "@", "::", "->", "=>", "|", "&&", "<", ">", "</", "/>", "<?", "?>", "%", ";",
    ",", ".", "é", "界", "\x1b", "\u{0}", "#!", "#[", "--[[", "]]", "=begin\n", "=end\n", "(*",
    "*)", "{-", "-}", "#|", "|#", "%{", "%}", "\"\\u{1F600}\"", "r\"", "f\"", "b\"", "@\"", "$\"",
    "x", "_", "e\u{301}", "\u{feff}", "<script>", "</script>", "<style>", "</style>", "---\n",
    "[section]\n", "key = ", "- ", ": ",
];

fn check_highlight(language: &crate::syntax::Language, source: &str, segments: &[Range<usize>]) {
    let spans = crate::syntax::highlight(language, source, segments);
    let mut last = 0;
    for (range, _) in &spans {
        assert!(
            range.start >= last && range.start < range.end,
            "{}: {range:?} in {source:?}",
            language.name()
        );
        assert!(source.is_char_boundary(range.start) && source.is_char_boundary(range.end));
        assert!(
            segments
                .iter()
                .any(|s| s.start <= range.start && range.end <= s.end),
            "{}: {range:?} outside {segments:?} in {source:?}",
            language.name()
        );
        last = range.end;
    }
}

fn check_layouts(text: &str, parsed: &Parsed, noise: &mut Noise) {
    let boundaries: Vec<_> = text
        .grapheme_indices(true)
        .map(|(i, _)| i)
        .chain([text.len()])
        .collect();
    for _ in 0..3 {
        let caret = boundaries[noise.below(boundaries.len())];
        let width = [1, 2, 5, 9, 17, 40, 88][noise.below(7)];
        let live = noise.below(3) > 0;
        let p = Projection::build(text, parsed, Selection::caret(caret), width, live);
        for (index, row) in p.rows.iter().enumerate() {
            let mut column = 0;
            for glyph in &row.glyphs {
                assert!(glyph.column >= column, "overlap at row {index} of {text:?}");
                column = glyph.column + glyph.width;
                assert!(boundaries.contains(&glyph.source.start), "{text:?}");
                assert!(boundaries.contains(&glyph.source.end), "{text:?}");
                assert!(!glyph.text.contains(['\x1b', '\u{9b}', '\u{7f}', '\u{0}']));
            }
            for col in [0, 1, width / 2, width + 2] {
                assert!(boundaries.contains(&p.hit(index, col).offset), "{text:?}");
            }
        }
        for offset in &boundaries {
            assert!(p.cursor(*offset).0 < p.rows.len());
        }
        let selection = Selection::caret(caret);
        let disclosed = if live {
            parsed.disclosed(text, selection)
        } else {
            Vec::new()
        };
        check_windows(text, parsed, &disclosed, width, live, &p);
    }
}

/// Starts of lines, as `Document` counts them.
fn line_starts(text: &str) -> Vec<usize> {
    let bytes = text.as_bytes();
    let mut starts = vec![0];
    for at in 1..=text.len() {
        if bytes[at - 1] == b'\n' || (bytes[at - 1] == b'\r' && bytes.get(at) != Some(&b'\n')) {
            starts.push(at);
        }
    }
    starts
}

fn same_row(window: &VisualRow, whole: &VisualRow) -> bool {
    window.start == whole.start
        && window.end == whole.end
        && window.fill == whole.fill
        && window.navigable == whole.navigable
        && window.line.is_some() == whole.line.is_some()
        && window.glyphs.len() == whole.glyphs.len()
        && window.glyphs.iter().zip(&whole.glyphs).all(|(a, b)| {
            a.text == b.text
                && a.source == b.source
                && a.column == b.column
                && a.width == b.width
                && a.style == b.style
                && a.task == b.task
        })
}

/// A window resumed at a later row of a literal line lays out exactly as
/// the whole document does from that row; other lines start over.
#[allow(clippy::too_many_arguments)]
fn check_resumes(
    text: &str,
    parsed: &Parsed,
    disclosed: &[Range<usize>],
    width: usize,
    live: bool,
    whole: &Projection,
    window: Window,
    first: usize,
) {
    let continued = whole.rows[first + 1..]
        .iter()
        .take_while(|row| !row.restart)
        .count();
    for row in [1, continued / 2, continued]
        .into_iter()
        .filter(|row| (1..=continued).contains(row))
    {
        let resume = Resume {
            row,
            offset: whole.rows[first + row].start,
        };
        let code = parsed.code_styles(text, window.start..text.len());
        let p = Projection::window(
            text,
            parsed,
            &code,
            disclosed,
            width,
            live,
            Window {
                resume: Some(resume),
                ..window
            },
        );
        let skipped = p.first_row();
        assert!(skipped == 0 || (skipped == row && !live), "{text:?}");
        let from = first + skipped;
        assert_eq!(
            p.rows.len(),
            whole.rows.len() - from,
            "{text:?} resumed at {resume:?}"
        );
        for (row, expected) in p.rows.iter().zip(&whole.rows[from..]) {
            assert!(
                same_row(row, expected),
                "{text:?} resumed at {resume:?}:\n{row:?}\n{expected:?}"
            );
        }
        let begin = whole.rows[from].start;
        for offset in begin..=text.len() {
            if text.is_char_boundary(offset) && whole.positions.contains(offset) {
                let (row, column) = whole.cursor(offset);
                if row >= from {
                    assert_eq!(
                        p.cursor(offset),
                        (row - from, column),
                        "{text:?} at {offset}"
                    );
                }
            }
        }
    }
}

/// Every line where `Parsed::restarts_at` allows a window to begin lays out
/// exactly as the whole document does from that row, and a short window
/// stops where a later line begins.
fn check_windows(
    text: &str,
    parsed: &Parsed,
    disclosed: &[Range<usize>],
    width: usize,
    live: bool,
    whole: &Projection,
) {
    for (index, start) in line_starts(text).into_iter().enumerate() {
        if !parsed.restarts_at(text, start, disclosed, live) {
            continue;
        }
        let first = whole
            .rows
            .iter()
            .position(|row| row.restart && row.start == start)
            .unwrap_or_else(|| panic!("no restart row at {start} in {text:?}"));
        let window = Window {
            start,
            line: index + 1,
            through: start,
            after: usize::MAX,
            resume: None,
        };
        check_resumes(text, parsed, disclosed, width, live, whole, window, first);
        let code = parsed.code_styles(text, start..text.len());
        let p = Projection::window(text, parsed, &code, disclosed, width, live, window);
        assert!(p.complete());
        assert_eq!(
            p.rows.len(),
            whole.rows.len() - first,
            "{text:?} from {start}"
        );
        for (row, expected) in p.rows.iter().zip(&whole.rows[first..]) {
            assert!(
                same_row(row, expected),
                "{text:?} from {start}:\n{row:?}\n{expected:?}"
            );
        }
        for offset in start..=text.len() {
            if text.is_char_boundary(offset) && whole.positions.contains(offset) {
                let (row, column) = whole.cursor(offset);
                assert_eq!(
                    p.cursor(offset),
                    (row - first, column),
                    "{text:?} at {offset}"
                );
            }
        }
        // A short window ends where a row begins, even inside a line, and
        // holds the rows it promised exactly as the whole layout does.
        for after in [0, 1, 3] {
            let short = Projection::window(
                text,
                parsed,
                &code,
                disclosed,
                width,
                live,
                Window { after, ..window },
            );
            assert!(short.rows.len() <= p.rows.len());
            assert!(short.complete() || short.rows.len() > after);
            if !short.complete() {
                let next = &p.rows[short.rows.len()];
                assert_eq!(next.start, short.end(), "{text:?} from {start}");
                assert_eq!(short.locate(short.end()), None);
            }
            for (row, expected) in short.rows.iter().zip(&p.rows) {
                assert!(same_row(row, expected), "{text:?} from {start}");
            }
            for offset in start..short.end() {
                if text.is_char_boundary(offset) && short.positions.contains(offset) {
                    assert_eq!(
                        short.cursor(offset),
                        p.cursor(offset),
                        "{text:?} at {offset}"
                    );
                }
            }
        }
    }
}

/// Generated code and Markdown, heavy on delimiters, escapes, controls,
/// and unfinished constructs, in every language and several widths.
#[test]
fn generated_sources_keep_highlighting_and_layout_contracts() {
    let mut noise = Noise(0x9e37_79b9_7f4a_7c15);
    for round in 0..300 {
        let length = 1 + noise.below(60);
        let code = noise.text(CODE_PIECES, length);
        for language in crate::syntax::Language::all() {
            check_highlight(language, &code, std::slice::from_ref(&(0..code.len())));
            // Split into segments at line boundaries, dropping some lines.
            let mut segments = Vec::new();
            let mut start = 0;
            for (at, _) in code.match_indices('\n') {
                if noise.below(3) > 0 {
                    segments.push(start..at + 1);
                }
                start = at + 1;
            }
            if start < code.len() {
                segments.push(start..code.len());
            }
            check_highlight(language, &code, &segments);
        }
        let language =
            &crate::syntax::Language::all()[round % crate::syntax::Language::all().len()];
        let doc = Document::new(&code);
        let parsed = Parsed::new(&code, doc.markdown(), false, Some(language));
        check_layouts(&code, &parsed, &mut noise);
        let count = 1 + noise.below(80);
        let text = noise.text(MARKDOWN_PIECES, count);
        let doc = Document::new(&text);
        let parsed = Parsed::new(&text, doc.markdown(), true, None);
        check_layouts(&text, &parsed, &mut noise);
    }
}

#[rustfmt::skip]
const CELL_PIECES: &[&str] = &[
    "word", " ", "  ", "`code`", "`two words`", "``tick`s``", "(", ")", ",", ".", "**bold**",
    "*it*", "[link](u)", "界", "e\u{301}", "\t", "`", "\\|", "an-unbroken-identifier-here",
];

fn generated_row(noise: &mut Noise, columns: usize) -> String {
    let mut row = String::from("|");
    for _ in 0..columns {
        let count = noise.below(12);
        row.push(' ');
        row.push_str(&noise.text(CELL_PIECES, count));
        row.push_str(" |");
    }
    row + "\n"
}

/// Generated tables, headed or not, whose cells mix code, emphasis, and
/// punctuation, keep rectangular grids and move forward through source.
#[test]
fn generated_tables_keep_rectangular_grids_and_source_order() {
    let mut noise = Noise(0x517c_c1b7_2722_0a95);
    for round in 0..200 {
        let columns = 1 + noise.below(3);
        let header = if round % 2 == 0 {
            format!("|{}\n", " |".repeat(columns))
        } else {
            generated_row(&mut noise, columns)
        };
        let delimiter: String = (0..columns)
            .map(|_| [" --- |", " :-: |", " --: |"][noise.below(3)])
            .collect();
        let count = noise.below(5);
        let body: String = (0..count)
            .map(|_| generated_row(&mut noise, columns))
            .collect();
        let text = format!("intro\n\n{header}|{delimiter}\n{body}\nend\n");
        let parsed = parsed(&text);
        for width in [12, 17, 24, 40, 88] {
            let p = Projection::build(&text, &parsed, Selection::caret(0), width, true);
            let rows: Vec<_> = p.rows.iter().map(row_text).collect();
            if let Some(top) = rows.iter().position(|r| r.starts_with('╭')) {
                let bottom = top + rows[top..].iter().position(|r| r.starts_with('╰')).unwrap();
                let widths: Vec<usize> = p.rows[top..=bottom]
                    .iter()
                    .map(|row| row.glyphs.iter().map(|g| g.width).sum())
                    .collect();
                assert!(
                    widths.iter().all(|w| *w == widths[0]),
                    "{text:?}\n{rows:#?}"
                );
                assert!(widths[0] < width, "{text:?}\n{rows:#?}");
            }
            let lines: Vec<_> = p.rows.iter().filter_map(|r| r.line).collect();
            assert!(lines.windows(2).all(|pair| pair[0] < pair[1]), "{text:?}");
        }
        check_layouts(&text, &parsed, &mut noise);
    }
}

#[test]
fn long_literal_lines_resume_at_a_later_row() {
    let text = format!("short\n    {}\nnext\n", "token(arg)\t".repeat(200));
    let rust = crate::syntax::Language::for_fence("rust");
    let parsed = Parsed::new(&text, Document::new(&text).markdown(), false, rust);
    let whole = Projection::build(&text, &parsed, Selection::caret(0), 24, false);
    let first = whole
        .rows
        .iter()
        .position(|row| row.line == Some(2))
        .unwrap();
    let row = 37;
    let window = Window {
        start: whole.rows[first].start,
        line: 2,
        through: whole.rows[first + row].start,
        after: 5,
        resume: Some(Resume {
            row,
            offset: whole.rows[first + row].start,
        }),
    };
    let p = Projection::window(&text, &parsed, &[], &[], 24, false, window);
    assert_eq!(p.first_row(), row);
    assert_eq!(p.rows.len(), 6);
    for (resumed, expected) in p.rows.iter().zip(&whole.rows[first + row..]) {
        assert!(same_row(resumed, expected));
    }
    // The hanging indent continues on resumed rows.
    assert_eq!(p.rows[0].glyphs[0].source, p.rows[0].start..p.rows[0].start);
}

#[test]
fn links_know_where_they_lead_and_which_source_they_cover() {
    let text = "intro [inline](https://a.example/x \"title\") and [ref][r] and <https://auto.example> then\n\n[![CI](https://b.example/badge.svg)](https://b.example/ci) ![pic](shot.png) [local](docs/keys.md#moving) [top](#intro)\n\nplain text, no link\n\n[r]: https://ref.example/target\n";
    let parsed = parsed(text);
    let at = |needle: &str, inside: usize| {
        let offset = text.find(needle).unwrap() + inside;
        parsed
            .link_at(offset)
            .map(|link| (link.destination.as_str(), &text[link.range.clone()]))
    };
    assert_eq!(
        at("inline", 2),
        Some((
            "https://a.example/x",
            "[inline](https://a.example/x \"title\")"
        ))
    );
    // Anywhere in the link's source, and just after it.
    assert_eq!(at("[inline]", 0).unwrap().0, "https://a.example/x");
    assert_eq!(at("a.example", 3).unwrap().0, "https://a.example/x");
    assert_eq!(at(" and [ref]", 0).unwrap().0, "https://a.example/x");
    assert_eq!(at(" and [ref]", 1), None);
    // A reference link leads where its definition says.
    assert_eq!(
        at("[ref]", 2),
        Some(("https://ref.example/target", "[ref][r]"))
    );
    assert_eq!(
        at("auto.example", 0),
        Some(("https://auto.example", "<https://auto.example>"))
    );
    // A badge is an image in a link: the link is what a click follows.
    assert_eq!(at("CI", 1).unwrap().0, "https://b.example/ci");
    assert_eq!(at("badge.svg", 2).unwrap().0, "https://b.example/ci");
    assert_eq!(at("![pic]", 3), Some(("shot.png", "![pic](shot.png)")));
    assert_eq!(at("local", 1).unwrap().0, "docs/keys.md#moving");
    assert_eq!(at("top", 1).unwrap().0, "#intro");
    for (needle, inside) in [("intro", 2), ("then", 2), ("plain text", 3), ("[r]:", 1)] {
        assert_eq!(at(needle, inside), None, "{needle}");
    }
    assert_eq!(parsed.link_at(text.len()), None);
    assert_eq!(parsed.link_at(text.len() + 100), None);
}
