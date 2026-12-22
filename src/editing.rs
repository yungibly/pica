//! Markdown-aware edit commands. Literal insertion never passes through helpers.
mod general;
mod indent;
mod lines;
mod lists;

pub use general::{
    cut_lines, delete_to_line_start, duplicate, indent_newline, line_column_offset, paste,
    smart_home, toggle_comment, with_newlines,
};
pub use indent::{Indent, backspace, insert_tab, set_tab_width, tab_width};
pub(crate) use lines::rearrange as rearrange_lines;
pub use lists::{nest_item, nest_selected};

use std::ops::Range;

use pulldown_cmark::{Event, Parser, Tag};
use unicode_segmentation::UnicodeSegmentation;

use crate::{
    Document, Selection,
    markdown::{self, Block, BlockKind, MarkdownSnapshot},
};

/// Source delimiter styles used by `Document::toggle_inline`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InlineStyle {
    Bold,
    Italic,
    Code,
}

/// Indent/outdent physical lines by one level of `indent`. A selection ending
/// at another line's start excludes that line, and indenting a selection
/// skips its empty lines, leaving no trailing whitespace. Insertion points
/// follow their original content; removed indentation is one leading tab or
/// up to one level of spaces, clamped to the line start. BOM and newline
/// bytes are untouched.
pub fn indent_lines(document: &mut Document, outdent: bool, indent: Indent) -> bool {
    document.break_undo_group();
    let selection = document.selection();
    let range = selection.range();
    let source = document.text();
    let unit = indent.unit();
    let mut starts = vec![0];
    starts.extend(source.grapheme_indices(true).filter_map(|(i, grapheme)| {
        matches!(grapheme, "\r" | "\n" | "\r\n").then_some(i + grapheme.len())
    }));
    let first = starts
        .partition_point(|&start| start <= range.start)
        .saturating_sub(1);
    let mut edits = Vec::new();
    for &start in &starts[first..] {
        if start > range.end || (!selection.is_empty() && start == range.end) {
            break;
        }
        let position = if start == 0 {
            markdown::bom_len(source)
        } else {
            start
        };
        if outdent {
            let prefix = &source[position..];
            let removed = if prefix.starts_with('\t') {
                1
            } else {
                prefix
                    .bytes()
                    .take(indent.width())
                    .take_while(|&b| b == b' ')
                    .count()
            };
            // A leading combining mark may form a grapheme with indentation.
            // Never delete any part of that text just to remove whitespace.
            let end = prefix
                .grapheme_indices(true)
                .map(|(i, _)| i)
                .chain(std::iter::once(prefix.len()))
                .take_while(|&i| i <= removed)
                .last()
                .unwrap_or(0)
                + position;
            if end > position {
                edits.push((position..end, ""));
            }
        } else if selection.is_empty()
            || !matches!(source.as_bytes().get(position), None | Some(b'\r' | b'\n'))
        {
            edits.push((position..position, unit.as_str()));
        }
        if selection.is_empty() {
            break;
        }
    }
    replace_many(document, edits)
}

/// Apply ordered, non-overlapping replacements as one undo step, carrying
/// the selection along: an end at or inside a replaced range lands after
/// its replacement. Only a selection that starts where text goes in keeps
/// it, so lines selected whole are still whole once they are indented.
fn replace_many(document: &mut Document, edits: Vec<(Range<usize>, &str)>) -> bool {
    if edits.is_empty() {
        return false;
    }
    let selection = document.selection();
    let source = document.text();
    let first = (!selection.is_empty()).then(|| selection.range().start);
    let map = |offset: usize| {
        let (mut old_end, mut new_end) = (0, 0);
        for (range, replacement) in &edits {
            let start = new_end + range.start - old_end;
            if offset < range.start
                || range.is_empty() && Some(offset) == first && offset == range.start
            {
                return new_end + offset - old_end;
            }
            if offset <= range.end {
                return start + replacement.len();
            }
            old_end = range.end;
            new_end = start + replacement.len();
        }
        new_end + offset - old_end
    };
    let after = Selection {
        anchor: map(selection.anchor),
        head: map(selection.head),
    };
    let mut result = String::new();
    let mut cursor = 0;
    for (range, replacement) in edits {
        result.push_str(&source[cursor..range.start]);
        result.push_str(replacement);
        cursor = range.end;
    }
    result.push_str(&source[cursor..]);
    document
        .replace_with_selection(0..source.len(), &result, after)
        .expect("whole source boundaries")
}

/// Toggle a source delimiter pair selected with its contents or immediately
/// around the selection. Otherwise wrap the selected bytes and keep the content
/// selected (including reversed selections); an empty selection gets a caret
/// between delimiters. Exact `**`, `*`, `_`, `__`, and variable backtick runs are
/// recognized when the parser confirms a single span (or an empty delimiter pair).
/// Surrounding emphasis whitespace stays outside the delimiters; a whitespace-only
/// selection is unchanged. Partial/nested selections are wrapped literally.
/// Code spans choose a fence longer than embedded backtick runs, adding padding
/// when required. Selected padding remains content on removal; immediately
/// surrounding padding inserted by this command is removed with its fence.
pub fn toggle_inline(document: &mut Document, style: InlineStyle) -> bool {
    document.break_undo_group();
    let selection = document.selection();
    let mut range = selection.range();
    let source = document.text();
    // A file BOM stays at byte zero, including when the user selects all.
    if range.start == 0 {
        range.start = markdown::bom_len(source);
    }
    range.end = range.end.max(range.start);
    if style != InlineStyle::Code && !selection.is_empty() {
        let selected = &source[range.clone()];
        let trimmed = selected.trim();
        if trimmed.is_empty() {
            return false;
        }
        range.start += selected.len() - selected.trim_start().len();
        range.end = range.start + trimmed.len();
        if !document.is_grapheme_boundary(range.start) || !document.is_grapheme_boundary(range.end)
        {
            return false;
        }
    }
    let selected = &source[range.clone()];
    let marker = match style {
        InlineStyle::Bold => "**",
        InlineStyle::Italic => "*",
        InlineStyle::Code => "`",
    };
    let mut replacement_range = range.clone();
    let mut content = selected.to_owned();
    let mut removed = false;
    let mut inside_start = 0;
    let inside_end;
    let alternatives: &[&str] = match style {
        InlineStyle::Bold => &["**", "__"],
        InlineStyle::Italic => &["*", "_"],
        InlineStyle::Code => &[],
    };
    if style == InlineStyle::Code {
        let ticks = selected.bytes().take_while(|&b| b == b'`').count();
        let trailing = selected.bytes().rev().take_while(|&b| b == b'`').count();
        if ticks > 0
            && ticks == trailing
            && selected.len() > 2 * ticks
            && has_inline_wrapper(selected, style, ticks)
        {
            content = selected[ticks..selected.len() - ticks].to_owned();
            removed = true;
        } else {
            // Support content selected inside padded or unpadded code fences.
            for padding in [0, 1] {
                if padding == 1
                    && !(source[..range.start].ends_with(' ')
                        && source[range.end..].starts_with(' '))
                {
                    continue;
                }
                let left = range.start.saturating_sub(padding);
                let right = range.end + padding;
                if right > source.len() {
                    continue;
                }
                let before = source[..left]
                    .bytes()
                    .rev()
                    .take_while(|&b| b == b'`')
                    .count();
                let after = source[right..].bytes().take_while(|&b| b == b'`').count();
                if before > 0
                    && before == after
                    && has_inline_wrapper(&source[left - before..right + after], style, before)
                {
                    replacement_range = left - before..right + after;
                    removed = true;
                    break;
                }
            }
        }
    } else {
        for &delimiter in alternatives {
            let byte = delimiter.as_bytes()[0];
            let count = delimiter.len();
            let leading = selected.bytes().take_while(|&b| b == byte).count();
            let trailing = selected.bytes().rev().take_while(|&b| b == byte).count();
            if leading == count
                && trailing == count
                && selected.len() >= 2 * count
                && has_inline_wrapper(selected, style, count)
            {
                content = selected[count..selected.len() - count].to_owned();
                removed = true;
                break;
            }
            let before = source[..range.start]
                .bytes()
                .rev()
                .take_while(|&b| b == byte)
                .count();
            let after = source[range.end..]
                .bytes()
                .take_while(|&b| b == byte)
                .count();
            if before == count
                && after == count
                && has_inline_wrapper(
                    &source[range.start - count..range.end + count],
                    style,
                    count,
                )
            {
                replacement_range = range.start - count..range.end + count;
                removed = true;
                break;
            }
        }
    }
    if removed {
        inside_end = content.len();
    } else {
        let delimiter = if style == InlineStyle::Code {
            let longest = selected
                .split(|c| c != '`')
                .map(str::len)
                .max()
                .unwrap_or(0);
            "`".repeat(longest + 1)
        } else {
            marker.to_owned()
        };
        let padding = style == InlineStyle::Code
            && (selected.starts_with('`')
                || selected.ends_with('`')
                || (selected.starts_with(' ')
                    && selected.ends_with(' ')
                    && !selected.chars().all(|c| c == ' ')));
        let space = if padding { " " } else { "" };
        inside_start = delimiter.len() + space.len();
        inside_end = inside_start + content.len();
        content = format!("{delimiter}{space}{content}{space}{delimiter}");
    }
    let start = replacement_range.start + inside_start;
    let end = replacement_range.start + inside_end;
    let after = if selection.is_empty() {
        Selection::caret(start)
    } else if selection.anchor < selection.head {
        Selection {
            anchor: start,
            head: end,
        }
    } else {
        Selection {
            anchor: end,
            head: start,
        }
    };
    // Delimiters adjacent to combining text can be part of one grapheme. Reject
    // an ambiguous removal, instead of slicing or deleting that grapheme.
    if !document.is_grapheme_boundary(replacement_range.start)
        || !document.is_grapheme_boundary(replacement_range.end)
    {
        return false;
    }
    document
        .replace_with_selection(replacement_range, &content, after)
        .expect("validated source boundaries")
}

fn has_inline_wrapper(source: &str, style: InlineStyle, delimiter_len: usize) -> bool {
    source.len() == delimiter_len * 2
        || Parser::new_ext(&markdown::parser_input(source), markdown::options())
            .into_offset_iter()
            .any(|(event, range)| {
                range == (0..source.len())
                    && matches!(
                        (style, event),
                        (InlineStyle::Bold, Event::Start(Tag::Strong))
                            | (InlineStyle::Italic, Event::Start(Tag::Emphasis))
                            | (InlineStyle::Code, Event::Code(_))
                    )
            })
}

/// Prefer the current line's ending, then the nearest preceding ending, then LF.
pub fn preferred_newline(text: &str, offset: usize) -> &'static str {
    let bytes = text.as_bytes();
    let terminator = bytes
        .iter()
        .enumerate()
        .skip(offset.min(bytes.len()))
        .find(|(_, b)| matches!(b, b'\r' | b'\n'))
        .map(|(i, _)| i)
        .or_else(|| {
            bytes[..offset.min(bytes.len())]
                .iter()
                .rposition(|b| matches!(b, b'\r' | b'\n'))
        });
    match terminator {
        Some(i) if bytes[i] == b'\r' && bytes.get(i + 1) == Some(&b'\n') => "\r\n",
        Some(i) if bytes[i] == b'\n' && i > 0 && bytes[i - 1] == b'\r' => "\r\n",
        Some(i) if bytes[i] == b'\r' => "\r",
        _ => "\n",
    }
}

/// Enter continues the parser-confirmed current item, or inserts a newline
/// that keeps the line's indentation (see `indent_newline`), as in any file.
/// All helper edits, including removal of a selection, are one undo transaction.
pub fn enter(document: &mut Document) -> bool {
    enter_with(document, None)
}

/// `enter`, reusing `cached` analysis when it is for the current revision.
pub fn enter_with(document: &mut Document, cached: Option<&MarkdownSnapshot>) -> bool {
    let range = document.selection().range();
    let fresh;
    let snapshot = match cached.filter(|snapshot| snapshot.revision == document.revision()) {
        Some(snapshot) => snapshot,
        None => {
            fresh = document.markdown();
            &fresh
        }
    };
    let source = document.text();
    let line = line_range(source, range.start);

    // A selection across lines/constructs is simply replaced by a newline.
    // Inline code also remains literal when the caret is inside its delimiters.
    if range.end > line.end
        || is_blank_container_line(&source[line.clone()])
        || snapshot.blocks.iter().any(|block| {
            matches!(
                block.kind,
                BlockKind::Code | BlockKind::Html | BlockKind::Metadata
            ) && block.range.start <= line.end
                && block.range.end > line.start
        })
        || snapshot
            .code_spans
            .iter()
            .any(|literal| literal.start < range.start && range.start < literal.end)
    {
        return indent_newline(document);
    }

    let empty_dash = empty_nested_dash(source, &line, snapshot);
    let item = snapshot
        .blocks
        .iter()
        .chain(empty_dash.iter())
        .filter(|block| {
            block.kind == BlockKind::ListItem
                && (block.range.contains(&range.start)
                    || (block.range.end <= range.start
                        // A previous item ending at this line's start does
                        // not own the new line, even if the suffix is empty.
                        && block.range.end > line.start
                        && source[block.range.end..range.start]
                            .bytes()
                            .all(|b| matches!(b, b' ' | b'\t'))))
        })
        .min_by_key(|block| block.range.len());
    let Some(item) = item else {
        return indent_newline(document);
    };
    let Some(prefix) = item_prefix(source, &item.range, snapshot) else {
        return indent_newline(document);
    };
    // Typing Enter in a marker edits literal source, not a guessed list context.
    if range.start < prefix.content_start {
        return indent_newline(document);
    }

    if line.start == prefix.line_start
        && source[prefix.content_start..range.start].trim().is_empty()
        && source[range.end..line.end].trim().is_empty()
    {
        // Leave exactly one nesting level. Retain a surrounding blockquote.
        let parent = snapshot
            .blocks
            .iter()
            .filter(|block| {
                block.kind == BlockKind::ListItem
                    && block.range.start < item.range.start
                    && block.range.end >= item.range.end
            })
            .min_by_key(|block| block.range.len());
        let replacement = if let Some(parent) =
            parent.and_then(|parent| item_prefix(source, &parent.range, snapshot))
        {
            parent.continuation
        } else if needs_exit_separator(source, &line, snapshot) {
            // Without a blank separator, immediately typed prose would be a
            // CommonMark lazy continuation of the preceding list. Make the
            // exit explicit in the source so it also survives undo/reopening.
            let newline = preferred_newline(source, range.start);
            format!("{}{newline}{}", prefix.quote_context, prefix.quote_context)
        } else {
            prefix.quote_context
        };
        return document
            .replace_range(line, &replacement)
            .expect("line has grapheme boundaries");
    }

    let newline = preferred_newline(source, range.start);
    let replacement = format!("{newline}{}", prefix.continuation);
    document
        .replace_range(range, &replacement)
        .expect("valid selection")
}

struct ItemPrefix {
    line_start: usize,
    content_start: usize,
    continuation: String,
    quote_context: String,
}

fn is_blank_container_line(line: &str) -> bool {
    line.strip_prefix('\u{feff}')
        .unwrap_or(line)
        .bytes()
        .all(|byte| matches!(byte, b' ' | b'\t' | b'>'))
}

/// Outer-list exit needs one separating blank line unless one is already
/// present. Keep quoted separators inside their original quote container.
fn needs_exit_separator(source: &str, line: &Range<usize>, snapshot: &MarkdownSnapshot) -> bool {
    if line.start == 0 {
        return false;
    }
    let bytes = source.as_bytes();
    let previous_end = if line.start >= 2 && &bytes[line.start - 2..line.start] == b"\r\n" {
        line.start - 2
    } else {
        line.start - 1
    };
    let previous_line = line_range(source, previous_end);
    !is_blank_container_line(&source[previous_line.clone()])
        && snapshot.blocks.iter().any(|block| {
            block.kind == BlockKind::ListItem
                && block.range.start < line.start
                && block.range.end > previous_line.start
        })
}

/// A single indented dash after an item's text is a setext underline in
/// CommonMark. While editing a list, treat this one ambiguous empty marker as
/// a nested item so repeated Enter can leave one level. Literal Enter bypasses
/// this convenience; a multi-dash heading underline is never treated as empty.
fn empty_nested_dash(
    source: &str,
    line: &Range<usize>,
    snapshot: &MarkdownSnapshot,
) -> Option<Block> {
    let raw = source[line.clone()].trim_end_matches([' ', '\t']);
    let before_dash = raw.strip_suffix('-')?;
    if !before_dash
        .bytes()
        .all(|b| matches!(b, b' ' | b'\t' | b'>'))
    {
        return None;
    }
    let marker = line.start + before_dash.len();
    let parent = snapshot
        .blocks
        .iter()
        .filter(|block| {
            block.kind == BlockKind::ListItem
                && block.range.start < line.start
                && block.range.end >= marker
        })
        .min_by_key(|block| block.range.len())?;
    let parent_line = line_range(source, parent.range.start);
    let parent_marker = source[parent.range.start..parent_line.end]
        .bytes()
        .take_while(|b| matches!(b, b' ' | b'\t'))
        .count()
        + parent.range.start;
    if marker - line.start <= parent_marker - parent_line.start {
        return None;
    }
    Some(Block {
        range: marker..line.end,
        kind: BlockKind::ListItem,
    })
}

/// Inspect marker spelling only after the Markdown parser establishes an item.
fn item_prefix(
    source: &str,
    item: &Range<usize>,
    snapshot: &MarkdownSnapshot,
) -> Option<ItemPrefix> {
    let line = line_range(source, item.start);
    let bytes = source.as_bytes();
    let mut marker_start = item.start;
    while marker_start < line.end && matches!(bytes[marker_start], b' ' | b'\t') {
        marker_start += 1;
    }
    let mut end = marker_start;
    let marker = match *bytes.get(end)? {
        b'-' | b'*' | b'+' => {
            end += 1;
            source[marker_start..end].to_owned()
        }
        b'0'..=b'9' => {
            while bytes.get(end).is_some_and(u8::is_ascii_digit) {
                end += 1;
            }
            let delimiter = *bytes.get(end)?;
            if !matches!(delimiter, b'.' | b')') {
                return None;
            }
            let number = source[marker_start..end]
                .parse::<u64>()
                .ok()?
                .checked_add(1)?;
            // CommonMark only recognizes up to nine digits in a list marker.
            if number > 999_999_999 {
                return None;
            }
            end += 1;
            format!("{number}{}", delimiter as char)
        }
        _ => return None,
    };
    let whitespace_start = end;
    while end < line.end && matches!(bytes[end], b' ' | b'\t') {
        end += 1;
    }
    if end < line.end && whitespace_start == end {
        return None;
    }
    let spacing = if end == whitespace_start {
        " "
    } else {
        &source[whitespace_start..end]
    };
    let context = &source[line.start..marker_start];
    // Compact nesting such as `- - inner` has a parent marker on this same line.
    // Its continuation is indentation, while quote delimiters retain spelling.
    let base: String = context
        .chars()
        .filter(|&c| c != '\u{feff}')
        .map(|c| {
            if matches!(c, ' ' | '\t' | '>' | '\u{feff}') {
                c
            } else {
                ' '
            }
        })
        .collect();
    let quote_context = context
        .rfind('>')
        .map(|index| {
            let end = index + 1 + usize::from(context.as_bytes().get(index + 1) == Some(&b' '));
            context[..end].to_owned()
        })
        .unwrap_or_else(|| {
            if context.starts_with('\u{feff}') {
                "\u{feff}".to_owned()
            } else {
                String::new()
            }
        });
    let mut continuation = format!("{base}{marker}{spacing}");
    if let Some(task) = snapshot.tasks.iter().find(|task| task.item_range == *item) {
        // A task marker always begins directly after the list prefix.
        if task.marker_range.start == end + 1 {
            end = task.marker_range.end + 1;
            let task_space = end;
            while end < line.end && matches!(bytes[end], b' ' | b'\t') {
                end += 1;
            }
            continuation.push_str("[ ]");
            continuation.push_str(if end == task_space {
                " "
            } else {
                &source[task_space..end]
            });
        }
    }
    Some(ItemPrefix {
        line_start: line.start,
        content_start: end,
        continuation,
        quote_context,
    })
}

/// The physical source line excluding its ending; CRLF is one grapheme.
pub fn line_range(text: &str, offset: usize) -> Range<usize> {
    let bytes = text.as_bytes();
    let start = bytes[..offset]
        .iter()
        .rposition(|b| matches!(b, b'\r' | b'\n'))
        .map_or(0, |i| i + 1);
    let end = bytes[offset..]
        .iter()
        .position(|b| matches!(b, b'\r' | b'\n'))
        .map_or(bytes.len(), |i| offset + i);
    start..end
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Selection;

    fn enter_at_end(source: &str, expected: &str) {
        let mut doc = Document::new(source);
        doc.set_caret(source.len()).unwrap();
        assert!(doc.enter(), "source: {source:?}");
        assert_eq!(
            doc.text(),
            expected,
            "source: {source:?}; parse: {:?}",
            markdown::analyze(source, 0)
        );
        assert_eq!(doc.revision(), 1);
        assert!(doc.is_grapheme_boundary(doc.selection().head));
        assert!(doc.undo());
        assert_eq!(doc.text(), source);
        assert_eq!(doc.selection(), Selection::caret(source.len()));
        assert!(!doc.undo());
        assert!(!doc.is_dirty());
        assert!(doc.redo());
        assert_eq!(doc.text(), expected);
    }

    #[test]
    fn continues_bullets_numbers_and_tasks_preserving_spelling() {
        for (source, expected) in [
            ("- first", "- first\n- "),
            ("* first", "* first\n* "),
            ("+ first", "+ first\n+ "),
            ("3. third", "3. third\n4. "),
            ("9) ninth", "9) ninth\n10) "),
            ("009. ninth", "009. ninth\n10. "),
            ("- [ ] todo", "- [ ] todo\n- [ ] "),
            ("* [X] done", "* [X] done\n* [ ] "),
            ("3) [x] done", "3) [x] done\n4) [ ] "),
            ("  *  spaced", "  *  spaced\n  *  "),
            ("- [x]  spaced", "- [x]  spaced\n- [ ]  "),
            ("> - quoted", "> - quoted\n> - "),
            ("> > + quoted", "> > + quoted\n> > + "),
            ("- parent\n  * child", "- parent\n  * child\n  * "),
            ("- parent\n  continuation", "- parent\n  continuation\n- "),
            ("- - compact", "- - compact\n  - "),
        ] {
            enter_at_end(source, expected);
        }
    }

    #[test]
    fn empty_items_exit_one_level_and_keep_quotes() {
        for (source, expected) in [
            ("- ", ""),
            ("*", ""),
            ("3. ", ""),
            ("- [ ] ", ""),
            ("- [x] ", ""),
            ("\u{feff}- [ ] ", "\u{feff}"),
            ("  -   ", ""),
            ("> - ", "> "),
            ("> > 3) [ ] ", "> > "),
            ("- parent\n  - ", "- parent\n- "),
            ("3. parent\n   - ", "3. parent\n4. "),
            ("> - parent\n>   - ", "> - parent\n> - "),
            ("- parent\n  - child\n    - ", "- parent\n  - child\n  - "),
            ("- - ", "- "),
        ] {
            enter_at_end(source, expected);
        }
    }

    #[test]
    fn splitting_or_replacing_text_is_one_transaction() {
        let mut doc = Document::new("- [x] hello world\n- later");
        doc.set_caret(12).unwrap();
        doc.enter();
        assert_eq!(doc.text(), "- [x] hello \n- [ ] world\n- later");
        assert_eq!(doc.selection(), Selection::caret(19));
        doc.undo();
        assert_eq!(doc.text(), "- [x] hello world\n- later");
        doc.set_selection(Selection {
            anchor: 11,
            head: 6,
        })
        .unwrap();
        doc.enter();
        assert_eq!(doc.text(), "- [x] \n- [ ]  world\n- later");
        doc.undo();
        assert_eq!(
            doc.selection(),
            Selection {
                anchor: 11,
                head: 6
            }
        );
    }

    #[test]
    fn list_like_literal_code_never_continues_or_toggles() {
        for source in [
            "```md\n- [ ] literal",
            "~~~\n3. literal",
            "    - [x] literal",
            "- parent\n\n      - [ ] code",
            "<pre>\n- [ ] literal",
        ] {
            // Code keeps the last line's indentation, as in any code file.
            let last = source.rsplit('\n').next().unwrap();
            let indent = &last[..last.len() - last.trim_start().len()];
            enter_at_end(source, &format!("{source}\n{indent}"));
            assert!(
                Document::new(source).markdown().tasks.is_empty(),
                "{source:?}"
            );
        }
        let mut doc = Document::new("- `literal code`");
        doc.set_caret(6).unwrap();
        doc.enter();
        assert_eq!(doc.text(), "- `lit\neral code`");
    }

    #[test]
    fn literal_and_selected_multiline_newlines_bypass_helpers() {
        let mut doc = Document::new("- one\n- two");
        doc.set_caret(5).unwrap();
        doc.literal_newline();
        assert_eq!(doc.text(), "- one\n\n- two");
        doc.undo();
        doc.set_selection(Selection { anchor: 3, head: 9 }).unwrap();
        doc.enter();
        assert_eq!(doc.text(), "- o\nwo");
    }

    #[test]
    fn new_lines_follow_local_endings_without_normalizing_other_lines() {
        let mut doc = Document::new("- one\r\n- two\nlast");
        doc.set_caret(5).unwrap();
        doc.enter();
        assert_eq!(doc.text(), "- one\r\n- \r\n- two\nlast");
        enter_at_end("- one\r\n- two", "- one\r\n- two\r\n- ");
        enter_at_end("- one\r- two", "- one\r- two\r- ");
        enter_at_end("\u{feff}- first", "\u{feff}- first\n- ");
    }

    #[test]
    fn enter_inside_marker_and_outside_list_is_literal() {
        let mut doc = Document::new("- [ ] task");
        doc.set_caret(3).unwrap();
        doc.enter();
        assert_eq!(doc.text(), "- [\n ] task");
        enter_at_end("ordinary", "ordinary\n");
        enter_at_end("999999999. last", "999999999. last\n");
        enter_at_end("not a list - words", "not a list - words\n");
    }

    #[test]
    fn repeated_enter_does_not_resurrect_a_list_on_blank_lines() {
        let mut doc = Document::new("- item");
        doc.set_caret(doc.text().len()).unwrap();
        doc.enter();
        assert_eq!(doc.text(), "- item\n- ");
        doc.enter();
        // Whether exit adds a separator or leaves this empty line, another
        // Enter must add only a literal newline rather than another marker.
        let exited = doc.text().to_owned();
        doc.enter();
        assert_eq!(doc.text(), format!("{exited}\n"));
        doc.enter();
        doc.enter();
        assert_eq!(doc.text(), format!("{exited}\n\n\n"));
    }

    #[test]
    fn prose_typed_immediately_after_exiting_stays_outside_the_list() {
        let mut doc = Document::new("- item");
        doc.set_caret(doc.text().len()).unwrap();
        doc.enter();
        doc.enter();
        doc.insert("ordinary prose");
        let prose = doc.text().find("ordinary prose").unwrap();
        assert!(
            !doc.markdown()
                .blocks
                .iter()
                .any(|block| { block.kind == BlockKind::ListItem && block.range.contains(&prose) })
        );
        let before = doc.text().to_owned();
        doc.enter();
        assert_eq!(doc.text(), format!("{before}\n"));
    }

    /// Exercise the actual command stream, then undo/redo every transition.
    fn assert_enter_sequence(source: &str, states: &[String]) -> Document {
        let mut doc = Document::new(source);
        doc.set_caret(source.len()).unwrap();
        for (step, expected) in states.iter().enumerate() {
            assert!(doc.enter());
            assert_eq!(
                doc.text(),
                expected,
                "source {source:?}, Enter {}",
                step + 1
            );
            assert_eq!(doc.selection(), Selection::caret(expected.len()));
        }
        for expected in std::iter::once(source)
            .chain(states.iter().map(String::as_str))
            .rev()
            .skip(1)
        {
            assert!(doc.undo());
            assert_eq!(doc.text(), expected);
            assert_eq!(doc.selection(), Selection::caret(expected.len()));
        }
        assert!(!doc.can_undo());
        assert!(!doc.is_dirty());
        for expected in states {
            assert!(doc.redo());
            assert_eq!(doc.text(), expected);
            assert_eq!(doc.selection(), Selection::caret(expected.len()));
        }
        assert!(!doc.can_redo());
        doc
    }

    fn assert_later_prose_is_outside_lists(mut doc: Document) {
        let before = doc.text().to_owned();
        doc.insert("ordinary prose");
        let prose = before.len();
        assert!(
            !doc.markdown()
                .blocks
                .iter()
                .any(|block| { block.kind == BlockKind::ListItem && block.range.contains(&prose) }),
            "prose is still in a list: {:?}",
            doc.text()
        );
        let with_prose = doc.text().to_owned();
        // Context must be encoded in source, not in transient edit history.
        let mut reopened = Document::new(&with_prose);
        reopened.set_caret(with_prose.len()).unwrap();
        let newline = preferred_newline(&with_prose, with_prose.len());
        reopened.enter();
        assert_eq!(reopened.text(), format!("{with_prose}{newline}"));
        doc.undo();
        assert_eq!(doc.text(), before);
        doc.redo();
        doc.enter();
        assert_eq!(doc.text(), reopened.text());
    }

    #[test]
    fn five_enters_leave_all_top_level_list_styles_in_prose() {
        for newline in ["\n", "\r\n"] {
            for (marker, continuation) in [
                ("- ", "- "),
                ("* ", "* "),
                ("+ ", "+ "),
                ("3. ", "4. "),
                ("3) ", "4) "),
                ("- [ ] ", "- [ ] "),
                ("- [x] ", "- [ ] "),
                ("* [X] ", "* [ ] "),
                ("3. [x] ", "4. [ ] "),
                ("3) [ ] ", "4) [ ] "),
            ] {
                let source = format!("Intro{newline}{newline}{marker}item");
                let mut states = vec![format!("{source}{newline}{continuation}")];
                states.extend((2..=5).map(|count| format!("{source}{}", newline.repeat(count))));
                assert_later_prose_is_outside_lists(assert_enter_sequence(&source, &states));
                // Also type immediately after exit, before any extra blank Enter.
                assert_later_prose_is_outside_lists(assert_enter_sequence(&source, &states[..2]));
            }
        }
    }

    #[test]
    fn nested_sequences_exit_one_level_at_a_time_then_stay_outside() {
        for newline in ["\n", "\r\n"] {
            for (lines, suffixes) in [
                (
                    ["- outer", "  * middle", "    + leaf"],
                    ["    + ", "  * ", "- "],
                ),
                (
                    ["- outer", "  - middle", "    - leaf"],
                    ["    - ", "  - ", "- "],
                ),
            ] {
                let source = lines.join(newline);
                let mut states = suffixes
                    .map(|suffix| format!("{source}{newline}{suffix}"))
                    .to_vec();
                states.push(format!("{source}{newline}{newline}"));
                states.push(format!("{source}{newline}{newline}{newline}"));
                assert_later_prose_is_outside_lists(assert_enter_sequence(&source, &states));
                assert_later_prose_is_outside_lists(assert_enter_sequence(&source, &states[..4]));
            }
            let source = format!("1. outer{newline}   - [x] child");
            let states = [
                format!("{source}{newline}   - [ ] "),
                format!("{source}{newline}2. "),
                format!("{source}{newline}{newline}"),
                format!("{source}{newline}{newline}{newline}"),
                format!("{source}{newline}{newline}{newline}{newline}"),
            ];
            assert_later_prose_is_outside_lists(assert_enter_sequence(&source, &states));
        }
    }

    #[test]
    fn quoted_sequences_retain_the_quote_when_exiting_the_list() {
        for newline in ["\n", "\r\n"] {
            for quote in ["> ", "> > "] {
                let source = format!("{quote}- outer{newline}{quote}  * [x] child");
                let exited = format!("{source}{newline}{quote}{newline}{quote}");
                let states = [
                    format!("{source}{newline}{quote}  * [ ] "),
                    format!("{source}{newline}{quote}- "),
                    exited.clone(),
                    format!("{exited}{newline}"),
                    format!("{exited}{newline}{newline}"),
                ];
                assert_enter_sequence(&source, &states);
                let mut doc = assert_enter_sequence(&source, &states[..3]);
                let prose = doc.text().len();
                doc.insert("ordinary prose");
                assert!(doc.markdown().blocks.iter().any(|block| {
                    block.kind == BlockKind::Quote && block.range.contains(&prose)
                }));
                doc.undo();
                assert_later_prose_is_outside_lists(doc);
            }
        }
    }

    #[test]
    fn blank_lines_between_items_do_not_inherit_enclosing_or_previous_items() {
        for newline in ["\n", "\r\n"] {
            for (before, blank, after) in [
                ("- first", "", "- second"),
                ("- first", "  ", "- second"),
                ("- parent", "", "  continuation"),
                ("- parent", "  ", "  - child"),
                ("> - first", "> ", "> - second"),
            ] {
                let source = format!("{before}{newline}{blank}{newline}{after}");
                let mut doc = Document::new(&source);
                let caret = before.len() + newline.len() + blank.len();
                doc.set_caret(caret).unwrap();
                for count in 1..=5 {
                    doc.enter();
                    let newlines = newline.repeat(count);
                    // Auto-indent moves a whitespace-only line's indentation
                    // down rather than leaving it behind.
                    let expected = if !blank.is_empty() && blank.trim().is_empty() {
                        format!("{before}{newline}{newlines}{blank}{newline}{after}")
                    } else {
                        format!("{before}{newline}{blank}{newlines}{newline}{after}")
                    };
                    assert_eq!(doc.text(), expected);
                    assert_eq!(
                        doc.selection(),
                        Selection::caret(caret + count * newline.len())
                    );
                }
                for _ in 0..5 {
                    doc.undo();
                }
                assert_eq!(doc.text(), source);
                assert_eq!(doc.selection(), Selection::caret(caret));
            }
        }
    }

    #[test]
    fn exit_reuses_existing_separator_and_preserves_following_items() {
        for newline in ["\n", "\r\n"] {
            let source = format!("- first{newline}{newline}- ");
            let states: Vec<_> = (2..=6)
                .map(|count| format!("- first{}", newline.repeat(count)))
                .collect();
            assert_later_prose_is_outside_lists(assert_enter_sequence(&source, &states));

            let source = format!("- first{newline}- {newline}- next");
            let mut doc = Document::new(source);
            doc.set_caret("- first".len() + newline.len() + 2).unwrap();
            doc.enter();
            doc.insert("prose");
            assert_eq!(
                doc.text(),
                format!("- first{newline}{newline}prose{newline}- next")
            );
            let prose = doc.text().find("prose").unwrap();
            assert!(
                !doc.markdown()
                    .blocks
                    .iter()
                    .any(|block| block.kind == BlockKind::ListItem && block.range.contains(&prose))
            );
        }
    }

    #[test]
    fn nonempty_multiline_items_still_continue_and_code_stays_literal() {
        for newline in ["\n", "\r\n"] {
            for continuation in ["  continued text", "lazy continuation"] {
                let source = format!("- first{newline}{continuation}");
                let states = [
                    format!("{source}{newline}- "),
                    format!("{source}{newline}{newline}"),
                    format!("{source}{newline}{newline}{newline}"),
                    format!("{source}{newline}{newline}{newline}{newline}"),
                    format!("{source}{newline}{newline}{newline}{newline}{newline}"),
                ];
                assert_later_prose_is_outside_lists(assert_enter_sequence(&source, &states));
            }
            for (source, indent) in [
                (format!("```md{newline}- [x] literal"), ""),
                (
                    format!("- parent{newline}{newline}      - literal"),
                    "      ",
                ),
            ] {
                // Indented code carries its indentation down blank lines.
                let states: Vec<_> = (1..=5)
                    .map(|count| format!("{source}{}{indent}", newline.repeat(count)))
                    .collect();
                assert_enter_sequence(&source, &states);
            }
        }
    }
}
