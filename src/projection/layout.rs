//! Source-anchored layout. Graphemes are placed in source order with
//! concealment, word or column wrapping, hanging indents, and row surfaces.
//! Rendered tables become grids whose borders and padding carry no source.
use super::{
    Fill, FillKind, Glyph, GlyphText, Positions, Projection, Resume, TABLE_ROW_LIMIT, VisualRow,
    Window, overlaps,
    parse::{Decoration, Parsed, RAIL, Table, line_end, next_line},
    safe_text, unsafe_char,
};
use crate::theme::{self, Palette};
use pulldown_cmark::Alignment;
use ratatui::style::Style;
use std::{borrow::Cow, ops::Range};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

pub(super) fn build(
    source: &str,
    parsed: &Parsed,
    code: &[(Range<usize>, Style)],
    disclosed: &[Range<usize>],
    width: usize,
    live: bool,
    window: Window,
) -> Projection {
    let start = window.start.min(source.len());
    let mut first = VisualRow::new(start, Some(window.line));
    first.restart = true;
    let mut layout = Layout {
        source,
        parsed,
        disclosed,
        live,
        // One spare cell leaves an insertion caret visible after a full row.
        limit: width.saturating_sub(1).max(1),
        colors: theme::palette(),
        decorations: &parsed.decorations,
        next_decoration: parsed
            .decorations
            .partition_point(|d| d.range.start < start),
        sweep: Sweep::at(&parsed.styles, &parsed.reach, start),
        code,
        next_code: code.partition_point(|(span, _)| span.end <= start),
        rows: vec![first],
        positions: Positions::default(),
        row_text: false,
        column: 0,
        line: window.line,
        word_start: true,
        context: Context::default(),
        cursors: [
            parsed.surfaces.partition_point(|s| s.range.end <= start),
            parsed.headings.partition_point(|h| h.range.end <= start),
            parsed.rules.partition_point(|r| r.end <= start),
            parsed.tables.partition_point(|t| t.range.end <= start),
        ],
        window,
        through_row: None,
    };
    layout.begin_line(start);
    let mut first_row = 0;
    let mut from = start;
    if let Some(resume) = window.resume.filter(|resume| resume.row > 0 && !live)
        && layout.prime(start, resume)
    {
        first_row = resume.row;
        from = resume.offset;
    }
    let end = layout.run(from);
    let complete = end >= source.len();
    if complete && !layout.positions.contains(source.len()) {
        let end = layout.here();
        layout.positions.insert(source.len(), end);
    }
    Projection {
        rows: layout.rows,
        revision: parsed.snapshot.revision,
        positions: layout.positions,
        start,
        end,
        complete,
        first_row,
    }
}

/// Per-source-line decisions made when a line begins.
#[derive(Default)]
struct Context {
    /// Code, raw tables, and files that are not Markdown: every space keeps
    /// its cell, even one that begins a row, and a long line's rows can be
    /// resumed from a known start.
    literal: bool,
    /// A row surface starting where this line's construct begins.
    fill: Option<PendingFill>,
    /// Where hanging indentation is measured to on the first row.
    content: usize,
    content_column: Option<usize>,
    first_row: usize,
    hang: Option<(Vec<Glyph>, usize)>,
    /// Blank cells every row of this line begins with, inside its surface.
    pad: usize,
}

#[derive(Clone)]
struct PendingFill {
    anchor: usize,
    /// The surface's left edge, or where its line's construct begins.
    from: Option<usize>,
    kind: FillKind,
    color: ratatui::style::Color,
    label: Option<(String, Style)>,
}

struct Sweep<'a> {
    spans: &'a [(Range<usize>, Style)],
    next: usize,
    active: Vec<Active>,
}

/// A span overlapping the latest request, with every active span up to it
/// already patched together and the earliest end among them.
#[derive(Clone)]
struct Active {
    index: usize,
    style: Style,
    earliest_end: usize,
}

impl<'a> Sweep<'a> {
    /// Begin at `offset`, past every span that ends before it. `reach[i]` is
    /// the furthest end among the first `i + 1` spans.
    fn at(spans: &'a [(Range<usize>, Style)], reach: &[usize], offset: usize) -> Self {
        Self {
            spans,
            next: reach.partition_point(|end| *end <= offset),
            active: Vec::new(),
        }
    }

    /// Styles are requested in source order, so spans enter and leave once.
    /// Only spans above the lowest departed one are patched again, which
    /// keeps deeply nested spans linear.
    fn style(&mut self, base: Style, range: &Range<usize>) -> Style {
        while self
            .spans
            .get(self.next)
            .is_some_and(|(span, _)| span.start < range.end)
        {
            self.enter(self.next);
            self.next += 1;
        }
        let mut kept = self.active.len();
        while kept > 0 && self.active[kept - 1].earliest_end <= range.start {
            kept -= 1;
        }
        if kept < self.active.len() {
            let spans = self.spans;
            let remaining: Vec<usize> = self
                .active
                .drain(kept..)
                .map(|active| active.index)
                .filter(|index| spans[*index].0.end > range.start)
                .collect();
            for index in remaining {
                self.enter(index);
            }
        }
        self.active
            .last()
            .map_or(base, |active| base.patch(active.style))
    }

    fn enter(&mut self, index: usize) {
        let (span, style) = &self.spans[index];
        let (below, earliest_end) = self
            .active
            .last()
            .map_or((Style::default(), usize::MAX), |active| {
                (active.style, active.earliest_end)
            });
        self.active.push(Active {
            index,
            style: below.patch(*style),
            earliest_end: earliest_end.min(span.end),
        });
    }
}

struct Atom<'a> {
    text: &'a str,
    source: Range<usize>,
    style: Option<Style>,
    task: Option<usize>,
    /// Source whitespace, where words may break. Decorations never break
    /// one, so a code span's padding stays with its text and punctuation.
    space: bool,
}

struct Layout<'a> {
    source: &'a str,
    parsed: &'a Parsed,
    disclosed: &'a [Range<usize>],
    live: bool,
    limit: usize,
    colors: Palette,
    /// All decorations; those in disclosed source are skipped as they come.
    decorations: &'a [Decoration],
    next_decoration: usize,
    sweep: Sweep<'a>,
    /// Highlighted code, sorted and nonoverlapping: it refines the styles
    /// of the Markdown around it.
    code: &'a [(Range<usize>, Style)],
    next_code: usize,
    rows: Vec<VisualRow>,
    positions: Positions,
    /// Whether the current row holds source text other than whitespace.
    row_text: bool,
    column: usize,
    line: usize,
    word_start: bool,
    context: Context,
    /// Next unexamined surface, heading, rule, and table.
    cursors: [usize; 4],
    window: Window,
    /// The row holding `window.through`, once layout has passed it.
    through_row: Option<usize>,
}

impl<'a> Layout<'a> {
    /// Lay out from `offset` until the window is full, returning where
    /// layout stopped.
    fn run(&mut self, mut offset: usize) -> usize {
        let source = self.source;
        while offset < source.len() {
            if let Some(end) = self.overflow(offset) {
                return end;
            }
            if self.context.first_row == self.rows.len() - 1
                && self.column == 0
                && let Some(end) = self.rendered_table(offset)
            {
                offset = end;
                if self.full(offset) {
                    return offset;
                }
                continue;
            }
            let atom = self.atom(offset);
            let start = offset;
            offset = atom.source.end;
            self.positions.insert(start, self.here());
            if matches!(atom.text, "\n" | "\r\n" | "\r") {
                self.anchor_fill(start);
                self.row().end = start;
                self.line += 1;
                let mut row = VisualRow::new(offset, Some(self.line));
                row.restart = true;
                self.rows.push(row);
                self.column = 0;
                self.row_text = false;
                self.word_start = true;
                self.positions.insert(offset, self.here());
                if self.full(offset) {
                    return offset;
                }
                self.begin_line(offset);
                continue;
            }
            if atom.text.is_empty() || (start == 0 && atom.text == "\u{feff}") {
                self.positions.insert(offset, self.here());
                self.row().end = offset;
                continue;
            }
            self.place(atom);
        }
        self.anchor_fill(source.len());
        source.len()
    }

    /// Lay out a literal line's first row, which fixes its hanging indent,
    /// then continue at `resume` as on a later row of the same line. Returns
    /// false, having laid out nothing, when the line cannot resume there.
    fn prime(&mut self, start: usize, resume: Resume) -> bool {
        if !self.context.literal || resume.offset >= line_end(self.source, start) {
            return false;
        }
        let mut offset = start;
        while self.rows.len() == 1 {
            if offset >= resume.offset {
                break;
            }
            let atom = self.atom(offset);
            let begin = offset;
            offset = atom.source.end;
            if matches!(atom.text, "\n" | "\r\n" | "\r") {
                break;
            }
            if atom.text.is_empty() || (begin == 0 && atom.text == "\u{feff}") {
                continue;
            }
            self.place(atom);
        }
        if self.rows.len() < 2 {
            // Too short to wrap before `resume`: start over normally.
            self.rows.truncate(1);
            self.rows[0].glyphs.clear();
            self.rows[0].fill = None;
            self.rows[0].end = start;
            self.positions = Positions::default();
            self.column = 0;
            self.row_text = false;
            self.word_start = true;
            self.next_decoration = self.decorations.partition_point(|d| d.range.start < start);
            self.sweep = Sweep::at(&self.parsed.styles, &self.parsed.reach, start);
            self.next_code = self.code.partition_point(|(span, _)| span.end <= start);
            self.begin_line(start);
            return false;
        }
        // As `wrap` begins a row: the line's hang, then text.
        let width = self.hang_width();
        let mut row = VisualRow::new(resume.offset, None);
        if let Some((glyphs, _)) = &self.context.hang {
            row.glyphs = glyphs
                .iter()
                .map(|glyph| Glyph {
                    source: resume.offset..resume.offset,
                    ..glyph.clone()
                })
                .collect();
        }
        self.rows = vec![row];
        self.positions = Positions::default();
        self.column = width;
        self.row_text = false;
        // No later row is the line's first.
        self.context.first_row = usize::MAX;
        self.next_decoration = self
            .decorations
            .partition_point(|d| d.range.start < resume.offset);
        self.sweep = Sweep::at(&self.parsed.styles, &self.parsed.reach, resume.offset);
        self.next_code = self
            .code
            .partition_point(|(span, _)| span.end <= resume.offset);
        true
    }

    /// Note the row holding `window.through` once layout passes it.
    fn pass_through(&mut self, offset: usize) {
        if self.through_row.is_none() && offset > self.window.through {
            self.through_row = Some(
                self.positions
                    .at_or_before(self.window.through)
                    .map_or(0, |cell| cell.0),
            );
        }
    }

    /// Inside a line, past the rows the window needs: drop the rows begun
    /// beyond them and return where the window ends, so a very long line
    /// costs the rows shown rather than all of its rows.
    fn overflow(&mut self, offset: usize) -> Option<usize> {
        self.pass_through(offset);
        let keep = self
            .through_row?
            .saturating_add(self.window.after)
            .saturating_add(1);
        if self.rows.len() <= keep {
            return None;
        }
        let end = self.rows[keep].start;
        self.rows.truncate(keep);
        while self.positions.0.last().is_some_and(|(at, _)| *at >= end) {
            self.positions.0.pop();
        }
        Some(end)
    }

    /// At a fresh line starting at `offset`: whether the window already has
    /// its rows. If so, drop the line's empty row and its position.
    fn full(&mut self, offset: usize) -> bool {
        if offset < self.source.len() {
            self.pass_through(offset);
        }
        let Some(through) = self.through_row else {
            return false;
        };
        let after = (self.rows.len() - 1).saturating_sub(through + 1);
        if offset >= self.source.len()
            || after < self.window.after
            || !self
                .rows
                .last()
                .is_some_and(|row| row.restart && row.glyphs.is_empty())
        {
            return false;
        }
        self.rows.pop();
        while self.positions.0.last().is_some_and(|(at, _)| *at >= offset) {
            self.positions.0.pop();
        }
        true
    }

    /// Whether `decoration` replaces its source in this layout.
    fn active(&self, decoration: &Decoration) -> bool {
        self.live
            && !self
                .disclosed
                .iter()
                .any(|r| overlaps(r, &decoration.range))
    }

    fn row(&mut self) -> &mut VisualRow {
        self.rows.last_mut().expect("layout always has a row")
    }

    fn here(&self) -> (usize, usize) {
        (self.rows.len() - 1, self.column)
    }

    /// The next grapheme or decoration at `offset`, in display form.
    fn atom(&mut self, offset: usize) -> Atom<'a> {
        while self
            .decorations
            .get(self.next_decoration)
            .is_some_and(|d| d.range.start < offset)
        {
            self.next_decoration += 1;
        }
        if let Some(decoration) = self
            .decorations
            .get(self.next_decoration)
            .filter(|d| d.range.start == offset && self.active(d))
        {
            self.next_decoration += 1;
            return Atom {
                text: decoration.replacement.as_str(),
                source: decoration.range.clone(),
                style: decoration.style,
                task: decoration.task,
                space: false,
            };
        }
        let grapheme = grapheme_at(self.source, offset);
        Atom {
            text: grapheme,
            source: offset..offset + grapheme.len(),
            style: None,
            task: None,
            space: grapheme.chars().all(char::is_whitespace),
        }
    }

    fn style(&mut self, atom: &Atom<'a>) -> Style {
        let base = Style::default()
            .fg(self.colors.foreground)
            .bg(self.colors.background);
        match atom.style {
            Some(style) => base.patch(style),
            None => {
                let style = self.sweep.style(base, &atom.source);
                self.code_style(style, &atom.source)
            }
        }
    }

    /// Patch the code spans overlapping `range`, which arrive in order.
    fn code_style(&mut self, mut style: Style, range: &Range<usize>) -> Style {
        while self
            .code
            .get(self.next_code)
            .is_some_and(|(span, _)| span.end <= range.start)
        {
            self.next_code += 1;
        }
        for (span, code) in &self.code[self.next_code..] {
            if span.start >= range.end {
                break;
            }
            style = style.patch(*code);
        }
        style
    }

    /// Display text and width, with tabs and invisible text made safe.
    fn display(&self, text: &'a str) -> (Cow<'a, str>, usize) {
        // Printable ASCII, most of any text, is one safe cell.
        if let [b' '..=b'~'] = text.as_bytes() {
            return (Cow::Borrowed(text), 1);
        }
        let displayed = if text == "\t" {
            let tab = pica::editing::tab_width();
            Cow::Borrowed(&"        "[..(tab - self.column % tab).min(self.limit)])
        } else {
            safe(text)
        };
        let width = UnicodeWidthStr::width(displayed.as_ref());
        if width == 0 {
            return (Cow::Owned(format!("◌{displayed}")), 1);
        }
        if width > self.limit {
            return (Cow::Borrowed("�"), 1);
        }
        (displayed, width)
    }

    fn place(&mut self, atom: Atom<'a>) {
        let start = atom.source.start;
        let end = atom.source.end;
        let whitespace = atom.space;
        let is_tab = atom.text == "\t";
        let (mut displayed, mut width) = self.display(atom.text);
        let has_text = self.row_text;
        // Continuation rows hang where the line's content begins, so its first
        // word stays beside the marker: the next row has no more room. Content
        // too wide to start there, such as a long alert title, starts a row.
        if self.context.first_row == self.rows.len() - 1
            && self.context.content_column.is_none()
            && start >= self.context.content
            && self.column + width <= self.limit
        {
            self.context.content_column = Some(self.column);
        }
        // Move a complete word to the next row when it fits there, in prose
        // and code alike: only a word longer than a row breaks inside. Keep
        // every source whitespace glyph, including trailing spaces.
        let wrap_word = self.word_start && !whitespace && has_text && {
            let word = width + self.following_word_width(end);
            let room = self.limit - self.hang_width();
            word <= room && self.column + word > self.limit
        };
        let overflow = self.column + width > self.limit && (has_text || self.column > 0);
        // Like a word processor, prose keeps a space that overflows at the end
        // of its row, invisibly, rather than starting the next row with it.
        // Code shows its spaces, so a run of them wraps like any text; only
        // the one space between two words is kept this way, or the second
        // word would begin its row a cell right of the rows around it.
        let between_words = atom.text == " "
            && !self.word_start
            && self.source[end..]
                .chars()
                .next()
                .is_some_and(|next| !next.is_whitespace());
        if overflow && whitespace && has_text && (!self.context.literal || between_words) {
            (displayed, width) = (Cow::Borrowed(""), 0);
        } else if wrap_word || overflow {
            self.wrap(start);
            if is_tab {
                (displayed, width) = self.display(atom.text);
            }
        }
        self.anchor_fill(start);
        self.positions.insert(start, self.here());
        let style = self.style(&atom);
        let column = self.column;
        let row = self.row();
        row.glyphs.push(Glyph {
            text: GlyphText::new(&displayed),
            source: start..end,
            column,
            width,
            style,
            task: atom.task,
        });
        row.end = end;
        self.column += width;
        self.row_text |= !whitespace;
        self.word_start = whitespace;
        self.positions.insert(end, self.here());
    }

    /// Bounded lookahead, once per word. Concealed syntax has no width.
    fn following_word_width(&self, mut offset: usize) -> usize {
        let mut index = self.next_decoration;
        let mut width = 0;
        while offset < self.source.len() && width <= self.limit {
            while self
                .decorations
                .get(index)
                .is_some_and(|d| d.range.start < offset)
            {
                index += 1;
            }
            let (text, space) = if let Some(decoration) = self
                .decorations
                .get(index)
                .filter(|d| d.range.start == offset && self.active(d))
            {
                offset = decoration.range.end;
                index += 1;
                (decoration.replacement.as_str(), false)
            } else {
                let grapheme = grapheme_at(self.source, offset);
                offset += grapheme.len();
                (grapheme, grapheme.chars().all(char::is_whitespace))
            };
            if text.is_empty() {
                continue;
            }
            if space {
                break;
            }
            // Control characters display as one-cell symbols, and so does
            // every other ASCII character.
            width += if text.len() == 1 {
                1
            } else {
                UnicodeWidthStr::width(text).max(1)
            };
        }
        width
    }

    /// Measured once the line's content has been placed on its first row.
    fn hang_width(&mut self) -> usize {
        if self.context.hang.is_none() && self.context.content_column.is_some() {
            self.context.hang = Some(self.hang());
        }
        self.context
            .hang
            .as_ref()
            .map_or(self.context.pad, |(_, width)| *width)
    }

    fn padding(&self) -> Vec<Glyph> {
        (0..self.context.pad)
            .map(|column| self.blank(column))
            .collect()
    }

    /// A cell of indentation that stands for no source.
    fn blank(&self, column: usize) -> Glyph {
        Glyph {
            text: " ".into(),
            source: 0..0,
            column,
            width: 1,
            style: Style::default().bg(self.colors.background),
            task: None,
        }
    }

    /// Continuation rows align with the line's content. Quote rails repeat;
    /// markers and indentation become space. Deep indents in narrow views
    /// fall back to the left edge.
    fn hang(&self) -> (Vec<Glyph>, usize) {
        let Some(width) = self.context.content_column else {
            return (self.padding(), self.context.pad);
        };
        if width == 0 || width > self.limit / 2 || self.limit < 8 {
            return (self.padding(), self.context.pad);
        }
        let mut glyphs = Vec::new();
        for glyph in &self.rows[self.context.first_row].glyphs {
            if glyph.column >= width {
                break;
            }
            if glyph.text == RAIL {
                glyphs.push(Glyph {
                    source: 0..0,
                    ..glyph.clone()
                });
            } else {
                for cell in 0..glyph.width.min(width - glyph.column) {
                    glyphs.push(self.blank(glyph.column + cell));
                }
            }
        }
        (glyphs, width)
    }

    fn wrap(&mut self, start: usize) {
        let width = self.hang_width();
        let fill = self.row().fill.clone().map(|fill| Fill {
            label: None,
            ..fill
        });
        let mut row = VisualRow::new(start, None);
        row.fill = fill;
        let hang = match &self.context.hang {
            Some((glyphs, _)) => glyphs.clone(),
            None => self.padding(),
        };
        row.glyphs = hang
            .into_iter()
            .map(|glyph| Glyph {
                source: start..start,
                ..glyph
            })
            .collect();
        self.rows.push(row);
        self.column = width;
        self.row_text = false;
    }

    /// Apply this line's pending surface once layout reaches its construct.
    fn anchor_fill(&mut self, offset: usize) {
        let Some(pending) = &self.context.fill else {
            return;
        };
        let row = self.rows.last().expect("layout always has a row");
        if offset < pending.anchor || row.fill.is_some() {
            return;
        }
        let fill = Fill {
            from: pending.from.unwrap_or(self.column),
            kind: pending.kind,
            color: pending.color,
            label: pending.label.clone(),
        };
        self.row().fill = Some(fill);
    }

    fn rendered(&self, range: &Range<usize>) -> bool {
        self.live && !self.disclosed.iter().any(|r| overlaps(r, range))
    }

    /// Choose wrapping, surfaces, and the hanging-indent anchor for the line
    /// starting at `start`.
    fn begin_line(&mut self, start: usize) {
        let parsed = self.parsed;
        let source = self.source;
        let end = line_end(source, start);
        let stop = next_line(source, end).max(start + 1);
        self.context = Context {
            literal: !parsed.markdown,
            content: start + leading_markers(&source[start..end]),
            first_row: self.rows.len() - 1,
            ..Context::default()
        };
        let intersecting = |range: &Range<usize>| range.start < stop && range.end > start;
        // Markdown source view wraps prose at words, code and tables by column,
        // and draws no surfaces.
        if !self.live {
            let code = advance(&parsed.surfaces, &mut self.cursors[0], start, |s| &s.range)
                .is_some_and(|s| intersecting(&s.range));
            let table = advance(&parsed.tables, &mut self.cursors[3], start, |t| &t.range)
                .is_some_and(|t| intersecting(&t.range));
            self.context.literal |= code || table;
            return;
        }
        if let Some(surface) = advance(&parsed.surfaces, &mut self.cursors[0], start, |s| &s.range)
            .filter(|s| intersecting(&s.range))
        {
            let rendered = self.rendered(&surface.range);
            self.context.literal = true;
            // The surface begins one cell before its text. A block at the
            // left edge has no cell to spare there, so its text moves in.
            let lead = surface
                .open
                .as_ref()
                .or(surface.lines.first())
                .map_or(0, |first| first.start);
            let column = column_at(source, lead);
            if column == 0 && self.limit >= 8 {
                self.context.pad = 1;
                let mut pad = self.blank(0);
                pad.source = start..start;
                self.row().glyphs.push(pad);
                self.column = 1;
            }
            // Where the theme has no surface color (the terminal's own), a
            // hairline down that cell marks the block instead.
            let bare = self.colors.code_background == self.colors.background;
            let band = |anchor: usize| PendingFill {
                anchor,
                from: Some(column.saturating_sub(1)),
                kind: if bare { FillKind::Rail } else { FillKind::Band },
                color: if bare {
                    self.colors.faint
                } else {
                    self.colors.code_background
                },
                label: None,
            };
            let on_line = |range: &Range<usize>| range.start >= start && range.start <= end;
            self.context.fill = Some(
                if let Some(open) = surface.open.as_ref().filter(|r| on_line(r)) {
                    PendingFill {
                        label: (rendered && !surface.label.is_empty()).then(|| {
                            (
                                surface.label.clone(),
                                Style::default()
                                    .fg(self.colors.muted)
                                    .bg(self.colors.code_background),
                            )
                        }),
                        ..band(open.start)
                    }
                } else if let Some(close) = surface.close.as_ref().filter(|r| on_line(r)) {
                    band(close.start)
                } else {
                    // Segments are sorted, so a long fence costs a search.
                    let first = surface
                        .lines
                        .partition_point(|segment| segment.end <= start);
                    let anchor = surface
                        .lines
                        .get(first)
                        .filter(|segment| segment.start <= end)
                        .map_or(start, |segment| segment.start.max(start));
                    self.context.content = anchor + source[anchor..end.max(anchor)].len()
                        - source[anchor..end.max(anchor)].trim_start().len();
                    band(anchor)
                },
            );
            return;
        }
        if let Some(heading) = advance(&parsed.headings, &mut self.cursors[1], start, |h| &h.range)
            .filter(|h| intersecting(&h.range))
        {
            // An underlined heading keeps its underline's row, as a rule.
            self.context.fill = heading
                .underline
                .as_ref()
                .filter(|u| u.start >= start && u.start <= end)
                .filter(|_| self.rendered(&heading.range))
                .map(|underline| PendingFill {
                    anchor: underline.start,
                    from: None,
                    kind: FillKind::Rule,
                    color: self.colors.faint,
                    label: None,
                });
            return;
        }
        if let Some(rule) =
            advance(&parsed.rules, &mut self.cursors[2], start, |r| r).filter(|r| intersecting(r))
            && self.rendered(rule)
        {
            self.context.fill = Some(PendingFill {
                anchor: rule.start,
                from: None,
                kind: FillKind::Rule,
                color: self.colors.faint,
                label: None,
            });
            return;
        }
        if advance(&parsed.tables, &mut self.cursors[3], start, |t| &t.range)
            .is_some_and(|t| intersecting(&t.range))
        {
            self.context.literal = true;
        }
    }

    /// Lay out a rendered table beginning on this line, returning where
    /// source layout resumes. Tables in containers, disclosed tables, and
    /// grids that cannot fit stay literal source.
    fn rendered_table(&mut self, offset: usize) -> Option<usize> {
        let table = self
            .parsed
            .tables
            .get(self.cursors[3])
            .filter(|t| {
                t.range.start >= offset && self.source[offset..t.range.start].trim().is_empty()
            })
            .filter(|t| t.range.start < line_end(self.source, offset).max(offset + 1))?;
        if !self.rendered(&table.range) || table.rows.len() > TABLE_ROW_LIMIT {
            return None;
        }
        let grid = self.grid(table)?;
        self.cursors[3] += 1;
        Some(self.emit_table(table, grid))
    }

    fn grid(&mut self, table: &Table) -> Option<Grid> {
        let columns = table
            .rows
            .iter()
            .map(|row| row.cells.len())
            .max()
            .unwrap_or(0)
            .max(table.alignments.len());
        let chrome = 3 * columns + 1;
        if columns == 0 || self.limit < chrome + 3 * columns {
            return None;
        }
        // Measure each cell's atoms without disturbing layout cursors.
        let saved = (
            self.next_decoration,
            self.sweep.next,
            self.sweep.active.clone(),
            self.next_code,
        );
        let mut cells = Vec::new();
        for row in &table.rows {
            let mut atoms_by_cell = Vec::new();
            for column in 0..columns {
                let range = row.cells.get(column).cloned().unwrap_or(0..0);
                let mut atoms = Vec::new();
                let mut offset = range.start;
                while offset < range.end {
                    let atom = self.atom(offset);
                    offset = atom.source.end;
                    let (text, width) = if atom.text.is_empty() {
                        (String::new(), 0)
                    } else if atom.text == "\t" {
                        (" ".into(), 1)
                    } else {
                        self.display_fixed(atom.text)
                    };
                    let style = self.style(&atom);
                    atoms.push(CellAtom {
                        text,
                        width,
                        source: atom.source,
                        style,
                        space: atom.space,
                    });
                }
                atoms_by_cell.push(atoms);
            }
            cells.push(atoms_by_cell);
        }
        (
            self.next_decoration,
            self.sweep.next,
            self.sweep.active,
            self.next_code,
        ) = saved;
        let natural: Vec<usize> = (0..columns)
            .map(|column| {
                cells
                    .iter()
                    .map(|row| row[column].iter().map(|a| a.width).sum::<usize>())
                    .max()
                    .unwrap_or(0)
                    .max(1)
            })
            .collect();
        let widths = fit(&natural, self.limit - chrome)?;
        Some(Grid { cells, widths })
    }

    fn display_fixed(&self, text: &str) -> (String, usize) {
        let mut displayed = safe_text(text);
        if UnicodeWidthStr::width(displayed.as_str()) == 0 {
            displayed.insert(0, '◌');
        }
        let width = UnicodeWidthStr::width(displayed.as_str()).max(1);
        (displayed, width)
    }

    fn emit_table(&mut self, table: &Table, grid: Grid) -> usize {
        let border = Style::default()
            .fg(self.colors.faint)
            .bg(self.colors.background);
        let widths = grid.widths.clone();
        let rule = |left: &str, join: &str, right: &str| {
            let mut text = String::from(left);
            for (index, width) in widths.iter().enumerate() {
                if index > 0 {
                    text.push_str(join);
                }
                text.push_str(&"─".repeat(width + 2));
            }
            text.push_str(right);
            text
        };
        // The current row is empty and begins at the table's line.
        let first = self.rows.len() - 1;
        self.rows[first].navigable = false;
        self.rows[first].line = None;
        self.rows[first].end = self.rows[first].start;
        self.push_virtual(&rule("╭", "┬", "╮"), border);
        // An empty header is how Markdown writes a table without one; it is
        // omitted when rows follow it.
        let headless =
            table.rows.len() > 1 && grid.cells[0].iter().flatten().all(|atom| atom.width == 0);
        let wrapped: Vec<Vec<Vec<Vec<CellAtom>>>> = grid
            .cells
            .into_iter()
            .map(|cells| {
                cells
                    .into_iter()
                    .zip(&grid.widths)
                    .map(|(atoms, width)| wrap_cell(atoms, *width))
                    .collect()
            })
            .collect();
        let heights: Vec<usize> = wrapped
            .iter()
            .map(|lines| lines.iter().map(Vec::len).max().unwrap_or(1).max(1))
            .collect();
        // Once a row wraps, rules between rows show where each one ends.
        let ruled = heights.iter().skip(1).any(|height| *height > 1);
        let mut start_line = self.line;
        for (index, (row, lines)) in table.rows.iter().zip(wrapped).enumerate() {
            if index == 0 && headless {
                start_line += 2;
                continue;
            }
            if index > 1 && ruled {
                let mut between = VisualRow::new(row.line.start, None);
                between.navigable = false;
                self.rows.push(between);
                self.column = 0;
                self.push_virtual(&rule("├", "┼", "┤"), border);
            }
            for visual in 0..heights[index] {
                let mut next = VisualRow::new(row.line.start, (visual == 0).then_some(start_line));
                next.end = row.line.end;
                self.rows.push(next);
                self.column = 0;
                self.row_text = false;
                if visual == 0 {
                    self.positions.insert(row.line.start, self.here());
                }
                self.push_virtual("│", border);
                for (column, width) in grid.widths.iter().enumerate() {
                    let atoms = lines[column].get(visual).map(Vec::as_slice).unwrap_or(&[]);
                    let used: usize = atoms.iter().map(|a| a.width).sum();
                    let alignment = table
                        .alignments
                        .get(column)
                        .copied()
                        .unwrap_or(Alignment::None);
                    let before = match alignment {
                        Alignment::Right => width - used,
                        Alignment::Center => (width - used) / 2,
                        _ => 0,
                    };
                    let anchor = atoms.first().map_or(row.line.start, |a| a.source.start);
                    self.push_padding(1 + before, anchor);
                    for atom in atoms {
                        self.positions.insert(atom.source.start, self.here());
                        if atom.width > 0 {
                            let column = self.column;
                            self.row().glyphs.push(Glyph {
                                text: GlyphText::new(&atom.text),
                                source: atom.source.clone(),
                                column,
                                width: atom.width,
                                style: atom.style,
                                task: None,
                            });
                            self.column += atom.width;
                        }
                        self.positions.insert(atom.source.end, self.here());
                    }
                    let anchor = atoms.last().map_or(anchor, |a| a.source.end);
                    self.push_padding(width - used - before + 1, anchor);
                    self.push_virtual("│", border);
                }
            }
            start_line += 1;
            // The delimiter line separates a header from rows that follow it.
            if index == 0 {
                if table.rows.len() > 1 {
                    let mut separator = VisualRow::new(table.delimiter.start, Some(start_line));
                    separator.end = table.delimiter.end;
                    separator.navigable = false;
                    self.rows.push(separator);
                    self.column = 0;
                    self.positions.insert(table.delimiter.start, self.here());
                    self.push_virtual(&rule("├", "┼", "┤"), border);
                }
                start_line += 1;
            }
        }
        let end = table.range.end;
        let mut bottom = VisualRow::new(end, None);
        bottom.navigable = false;
        self.rows.push(bottom);
        self.column = 0;
        self.push_virtual(&rule("╰", "┴", "╯"), border);
        // Resume ordinary layout on the line after the table.
        self.line = start_line;
        while self
            .decorations
            .get(self.next_decoration)
            .is_some_and(|d| d.range.start < end)
        {
            self.next_decoration += 1;
        }
        if end < self.source.len() || self.source[..end].ends_with(['\n', '\r']) {
            let mut after = VisualRow::new(end, Some(self.line));
            after.restart = true;
            self.rows.push(after);
            self.column = 0;
            self.row_text = false;
            self.word_start = true;
            self.positions.insert(end, self.here());
            self.begin_line(end);
        }
        end
    }

    fn push_virtual(&mut self, text: &str, style: Style) {
        let anchor = self.row().start;
        let width = UnicodeWidthStr::width(text);
        let column = self.column;
        self.row().glyphs.push(Glyph {
            text: text.into(),
            source: anchor..anchor,
            column,
            width,
            style,
            task: None,
        });
        self.column += width;
    }

    fn push_padding(&mut self, cells: usize, anchor: usize) {
        let style = Style::default().bg(self.colors.background);
        for _ in 0..cells {
            let column = self.column;
            self.row().glyphs.push(Glyph {
                text: " ".into(),
                source: anchor..anchor,
                column,
                width: 1,
                style,
                task: None,
            });
            self.column += 1;
        }
    }
}

struct Grid {
    cells: Vec<Vec<Vec<CellAtom>>>,
    widths: Vec<usize>,
}

#[derive(Clone)]
struct CellAtom {
    text: String,
    width: usize,
    source: Range<usize>,
    style: Style,
    space: bool,
}

/// Advance a sorted cursor past structures ending before `start`.
fn advance<'a, T>(
    items: &'a [T],
    cursor: &mut usize,
    start: usize,
    range: impl Fn(&T) -> &Range<usize>,
) -> Option<&'a T> {
    while items
        .get(*cursor)
        .is_some_and(|item| range(item).end <= start)
    {
        *cursor += 1;
    }
    items.get(*cursor)
}

/// The cells before `offset` on its line, as Markdown's containers and
/// indentation take them.
fn column_at(source: &str, offset: usize) -> usize {
    let line = source[..offset]
        .rfind(['\n', '\r'])
        .map_or(0, |break_at| break_at + 1);
    let tab = pica::editing::tab_width();
    source[line..offset]
        .trim_start_matches('\u{feff}')
        .graphemes(true)
        .fold(0, |column, grapheme| match grapheme {
            "\t" => column + tab - column % tab,
            _ => column + UnicodeWidthStr::width(grapheme),
        })
}

/// Quote markers, list markers, and a task box before a line's content.
fn leading_markers(line: &str) -> usize {
    let bytes = line.as_bytes();
    let mut at = 0;
    loop {
        while matches!(bytes.get(at), Some(b' ' | b'\t')) {
            at += 1;
        }
        if bytes.get(at) == Some(&b'>') {
            at += 1;
            continue;
        }
        break;
    }
    let digits = bytes[at..]
        .iter()
        .take_while(|b| b.is_ascii_digit())
        .count();
    let marker = if matches!(bytes.get(at), Some(b'-' | b'*' | b'+')) {
        1
    } else if (1..=9).contains(&digits) && matches!(bytes.get(at + digits), Some(b'.' | b')')) {
        digits + 1
    } else {
        0
    };
    if marker > 0 && matches!(bytes.get(at + marker), Some(b' ' | b'\t')) {
        at += marker;
        while matches!(bytes.get(at), Some(b' ' | b'\t')) {
            at += 1;
        }
        if bytes.len() >= at + 3
            && bytes[at] == b'['
            && matches!(bytes[at + 1], b' ' | b'x' | b'X')
            && bytes[at + 2] == b']'
        {
            at += 3;
            while matches!(bytes.get(at), Some(b' ' | b'\t')) {
                at += 1;
            }
        }
    }
    at
}

/// Column widths within `budget`: narrow columns keep their natural width
/// and the widest share the remainder, keeping at least three cells each.
fn fit(natural: &[usize], budget: usize) -> Option<Vec<usize>> {
    if natural.iter().sum::<usize>() <= budget {
        return Some(natural.to_vec());
    }
    let capped = |cap: usize| natural.iter().map(move |w| (*w).min(cap));
    if capped(3).sum::<usize>() > budget {
        return None;
    }
    // The largest cap whose capped total still fits.
    let (mut low, mut high) = (3, *natural.iter().max()?);
    while low < high {
        let middle = (low + high).div_ceil(2);
        if capped(middle).sum::<usize>() <= budget {
            low = middle;
        } else {
            high = middle - 1;
        }
    }
    let mut widths: Vec<_> = capped(low).collect();
    let mut spare = budget - widths.iter().sum::<usize>();
    for (width, wanted) in widths.iter_mut().zip(natural) {
        if spare > 0 && *width < *wanted {
            *width += 1;
            spare -= 1;
        }
    }
    Some(widths)
}

/// Word-wrap one cell's atoms into lines of at most `width` cells. Leading
/// whitespace on a continuation line stays in the source map but not on screen.
fn wrap_cell(atoms: Vec<CellAtom>, width: usize) -> Vec<Vec<CellAtom>> {
    let mut lines: Vec<Vec<CellAtom>> = vec![Vec::new()];
    let mut used = 0;
    let mut index = 0;
    while index < atoms.len() {
        let atom = &atoms[index];
        if atom.space && atom.width > 0 {
            if used + atom.width > width || used == 0 && lines.len() > 1 {
                lines.last_mut().unwrap().push(CellAtom {
                    width: 0,
                    text: String::new(),
                    ..atom.clone()
                });
            } else {
                lines.last_mut().unwrap().push(atom.clone());
                used += atom.width;
            }
            index += 1;
            continue;
        }
        let word_end = atoms[index..]
            .iter()
            .position(|a| a.width > 0 && a.space)
            .map_or(atoms.len(), |at| index + at);
        let word: usize = atoms[index..word_end].iter().map(|a| a.width).sum();
        if used > 0 && used + word > width && word <= width {
            lines.push(Vec::new());
            used = 0;
        }
        for atom in &atoms[index..word_end] {
            if used + atom.width > width && used > 0 {
                lines.push(Vec::new());
                used = 0;
            }
            lines.last_mut().unwrap().push(atom.clone());
            used += atom.width;
        }
        index = word_end;
    }
    // A space where a line wraps takes no room, so aligned lines meet
    // their edge.
    for line in &mut lines {
        for atom in line.iter_mut().rev() {
            if atom.space {
                atom.width = 0;
                atom.text.clear();
            } else if atom.width > 0 {
                break;
            }
        }
    }
    // Trailing spaces never widen a cell past its column.
    for line in &mut lines {
        let mut total: usize = line.iter().map(|a| a.width).sum();
        for atom in line.iter_mut().rev() {
            if total <= width {
                break;
            }
            total -= atom.width;
            atom.width = 0;
            atom.text.clear();
        }
    }
    lines
}

/// The grapheme at `offset`. An ASCII character followed by another is a
/// grapheme of its own, unless a carriage return takes its line feed, which
/// spares most text the full segmentation.
fn grapheme_at(source: &str, offset: usize) -> &str {
    let bytes = source.as_bytes();
    let first = bytes[offset];
    if first < 0x80 && first != b'\r' && bytes.get(offset + 1).is_none_or(|next| *next < 0x80) {
        return &source[offset..offset + 1];
    }
    source[offset..]
        .graphemes(true)
        .next()
        .expect("offset is inside the source")
}

/// `safe_text` without allocating for the common, already-safe case.
fn safe(text: &str) -> Cow<'_, str> {
    if text.chars().any(unsafe_char) {
        Cow::Owned(safe_text(text))
    } else {
        Cow::Borrowed(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fitting_keeps_narrow_columns_and_shares_the_rest() {
        assert_eq!(fit(&[4, 6], 20), Some(vec![4, 6]));
        assert_eq!(fit(&[4, 30, 40], 44), Some(vec![4, 20, 20]));
        let widths = fit(&[10, 50, 7], 40).unwrap();
        assert_eq!(widths.iter().sum::<usize>(), 40);
        assert_eq!(widths[2], 7);
        assert_eq!(fit(&[9, 9, 9], 5), None);
    }

    #[test]
    fn markers_before_content_are_measured_lexically() {
        assert_eq!(leading_markers("- [ ] task"), 6);
        assert_eq!(leading_markers("> > quoted"), 4);
        assert_eq!(leading_markers("  12. twelve"), 6);
        assert_eq!(leading_markers("plain"), 0);
        assert_eq!(leading_markers("-not a list"), 0);
        assert_eq!(leading_markers("1234567890. no"), 0);
    }

    #[test]
    fn the_ascii_shortcut_finds_the_same_graphemes_as_full_segmentation() {
        // ASCII beside combining marks, joiners, variation selectors, wide
        // text, controls, and every kind of line ending.
        let pieces = [
            "a",
            "Z",
            " ",
            "\t",
            "~",
            "#",
            "\r",
            "\n",
            "\r\n",
            "\x00",
            "\x1b",
            "\x7f",
            "\u{301}",
            "\u{200d}",
            "\u{fe0f}",
            "\u{20e3}",
            "é",
            "界",
            "👩‍💻",
            "🇯🇵",
            "ก",
            "ำ",
            "\u{feff}",
        ];
        let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
        let mut next = |bound: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % bound as u64) as usize
        };
        for _ in 0..4_000 {
            let text: String = (0..next(12) + 1)
                .map(|_| pieces[next(pieces.len())])
                .collect();
            let mut offset = 0;
            for expected in text.graphemes(true) {
                assert_eq!(grapheme_at(&text, offset), expected, "{text:?} at {offset}");
                offset += expected.len();
            }
            assert_eq!(offset, text.len());
        }
    }

    #[test]
    fn sweeping_matches_patching_every_overlapping_span_in_order() {
        use ratatui::style::{Color, Modifier};
        // Deterministic spans that nest, cross, tie, and are empty.
        let mut seed = 0x2545_f491_4f6c_dd1d_u64;
        let mut next = |bound: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % bound as u64) as usize
        };
        let colors = [Color::Red, Color::Green, Color::Blue, Color::Yellow];
        for _ in 0..500 {
            let count = next(16);
            let mut spans: Vec<(Range<usize>, Style)> = (0..count)
                .map(|_| {
                    let start = next(48);
                    let range = start..start + next(24);
                    let style = match next(3) {
                        0 => Style::default().fg(colors[next(4)]),
                        1 => Style::default().add_modifier(Modifier::BOLD),
                        _ => Style::default()
                            .remove_modifier(Modifier::BOLD)
                            .bg(colors[next(4)]),
                    };
                    (range, style)
                })
                .collect();
            spans.sort_by_key(|(range, _)| range.start);
            let mut sweep = Sweep {
                spans: &spans,
                next: 0,
                active: Vec::new(),
            };
            let base = Style::default().fg(Color::White);
            let mut offset = 0;
            while offset < 80 {
                let range = offset..offset + next(4);
                let expected = spans
                    .iter()
                    .filter(|(span, _)| overlaps(span, &range))
                    .fold(base, |style, (_, span)| style.patch(*span));
                assert_eq!(
                    sweep.style(base, &range),
                    expected,
                    "{spans:?} at {range:?}"
                );
                offset = range.end.max(offset + 1);
            }
        }
    }
}
