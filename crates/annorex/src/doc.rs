//! Markdown display: a reply becomes styled lines, and each line keeps a map to its source.

use std::ops::Range;

use pulldown_cmark::{BlockQuoteKind, CodeBlockKind, Event, Options, Parser, Tag, TagEnd};
use ratatui::style::Style;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::highlight::{self, Language, LineStyles};
use crate::payload::sanitize;

/// The width of a tab in the display.
const TAB: &str = "    ";

/// How a span looks. The UI maps it to colors.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools, reason = "each flag is one independent Markdown style")]
pub struct SpanStyle {
    pub heading: Option<u8>,
    pub strong: bool,
    pub emphasis: bool,
    pub code: bool,
    pub code_block: bool,
    pub strike: bool,
    pub link: bool,
    pub quote: bool,
    pub table: bool,
    pub rule: bool,
    /// The syntax style of code in a colored code block. `Some` for each span of a colored block. A
    /// style without a color keeps the default color of the terminal.
    pub syntax: Option<Style>,
    /// The kind of the GitHub alert that holds the span.
    pub alert: Option<AlertKind>,
}

/// The kind of a GitHub alert: a block quote that starts with `[!NOTE]`, `[!TIP]`, `[!IMPORTANT]`,
/// `[!WARNING]`, or `[!CAUTION]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlertKind {
    Note,
    Tip,
    Important,
    Warning,
    Caution,
}

impl AlertKind {
    /// The label on the first row of the alert.
    pub fn label(self) -> &'static str {
        match self {
            Self::Note => "Note",
            Self::Tip => "Tip",
            Self::Important => "Important",
            Self::Warning => "Warning",
            Self::Caution => "Caution",
        }
    }
}

impl From<BlockQuoteKind> for AlertKind {
    fn from(kind: BlockQuoteKind) -> Self {
        match kind {
            BlockQuoteKind::Note => Self::Note,
            BlockQuoteKind::Tip => Self::Tip,
            BlockQuoteKind::Important => Self::Important,
            BlockQuoteKind::Warning => Self::Warning,
            BlockQuoteKind::Caution => Self::Caution,
        }
    }
}

/// Where the text of a span comes from in the source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpanSource {
    /// The bytes in `Doc::source` that the span shows.
    pub range: Range<usize>,
    /// True when the text is the same as the source bytes. Then character `i` of the text maps to
    /// its own bytes. When false (a tab, an entity, an escape), all characters map to `range`.
    pub exact: bool,
}

/// Text with one style.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocSpan {
    pub text: String,
    pub style: SpanStyle,
    /// `None` for text that the display adds: list markers, quote bars, and table lines.
    pub source: Option<SpanSource>,
}

/// The zero width joiner. A character after it belongs to the same glyph.
const ZWJ: char = '\u{200d}';

/// True when `c` does not start a new glyph: it joins to the character before it.
pub(crate) fn joins(previous: Option<char>, c: char) -> bool {
    previous == Some(ZWJ) || c == ZWJ || c.width() == Some(0)
}

/// Gives the spans of one line the syntax styles of the line.
///
/// `ranges` holds byte ranges in the source text of the line and their styles, as
/// [`highlight::highlight`] gives them. The line starts at the source of its first span that has a
/// source. Each span with an exact source splits at the edges of the ranges, so each piece keeps its
/// own exact source. A span with an inexact source does not split. It takes the style at its start.
/// Each span with a source gets `syntax: Some`. A span without a source does not change.
pub(crate) fn apply_syntax(spans: Vec<DocSpan>, ranges: &[(Range<usize>, Style)]) -> Vec<DocSpan> {
    let Some(base) = spans.iter().find_map(|span| span.source.as_ref().map(|source| source.range.start))
    else {
        return spans;
    };
    let style_at = |at: usize| {
        ranges.iter().find(|(range, _)| range.contains(&at)).map_or_else(Style::default, |(_, style)| *style)
    };
    let mut out = Vec::with_capacity(spans.len());
    for span in spans {
        let Some(source) = span.source.clone() else {
            out.push(span);
            continue;
        };
        let from = source.range.start.saturating_sub(base);
        if !source.exact || span.text.is_empty() {
            out.push(DocSpan { style: SpanStyle { syntax: Some(style_at(from)), ..span.style }, ..span });
            continue;
        }
        let len = span.text.len();
        let mut cuts: Vec<usize> = ranges
            .iter()
            .flat_map(|(range, _)| [range.start, range.end])
            .filter(|&edge| edge > from && edge < from + len)
            .map(|edge| edge - from)
            .filter(|&cut| span.text.is_char_boundary(cut))
            .collect();
        cuts.push(0);
        cuts.push(len);
        cuts.sort_unstable();
        cuts.dedup();
        for pair in cuts.windows(2) {
            let (Some(&start), Some(&end)) = (pair.first(), pair.get(1)) else { continue };
            let text = span.text.get(start..end).unwrap_or_default().to_owned();
            let range = source.range.start + start..source.range.start + end;
            out.push(DocSpan {
                text,
                style: SpanStyle { syntax: Some(style_at(from + start)), ..span.style },
                source: Some(SpanSource { range, exact: true }),
            });
        }
    }
    out
}

/// Splits a code span whose text is its source with each tab shown as [`TAB`]. Each tab becomes a
/// span with an inexact source on the tab byte. The other pieces get exact sources. Other spans do
/// not change.
fn split_tabs(span: DocSpan, source: &str) -> Vec<DocSpan> {
    let raw = match &span.source {
        Some(SpanSource { range, exact: false }) => source.get(range.clone()).unwrap_or_default(),
        _ => return vec![span],
    };
    if !raw.contains('\t') || raw.replace('\t', TAB) != span.text {
        return vec![span];
    }
    let mut offset = span.source.as_ref().map_or(0, |source| source.range.start);
    let mut out = Vec::new();
    for (position, piece) in raw.split('\t').enumerate() {
        if position > 0 {
            let source = Some(SpanSource { range: offset..offset + 1, exact: false });
            out.push(DocSpan { text: TAB.to_owned(), style: span.style, source });
            offset += 1;
        }
        if !piece.is_empty() {
            let source = Some(SpanSource { range: offset..offset + piece.len(), exact: true });
            out.push(DocSpan { text: piece.to_owned(), style: span.style, source });
            offset += piece.len();
        }
    }
    out
}

/// One displayed line, before wrapping.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocLine {
    pub spans: Vec<DocSpan>,
    /// The byte range in `Doc::source` that the line shows.
    pub source: Range<usize>,
    /// The 1-based source line of `source.start`.
    pub line: usize,
}

impl DocLine {
    /// The text of the line without styles.
    pub fn plain(&self) -> String {
        self.spans.iter().map(|span| span.text.as_str()).collect()
    }

    /// True for the empty line between blocks.
    pub fn is_blank(&self) -> bool {
        self.spans.is_empty()
    }

    /// True for a line of display text only, such as the label row of a code block or of an alert.
    /// It has no source, so the cursor does not stop on it.
    pub fn is_display_only(&self) -> bool {
        !self.spans.is_empty() && self.spans.iter().all(|span| span.source.is_none())
    }
}

/// How a file shows: as Markdown or as plain text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DocKind {
    Markdown,
    Plain,
}

impl DocKind {
    /// Files with the extension `md` or `markdown` (any case) show as Markdown. All others are plain.
    pub fn of(path: &std::path::Path) -> Self {
        let markdown = path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("md") || ext.eq_ignore_ascii_case("markdown"));
        if markdown { Self::Markdown } else { Self::Plain }
    }
}

/// The kind of a block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockKind {
    Heading,
    Paragraph,
    /// The own text of one list item. A nested item is a different block.
    ListItem,
    /// A whole code fence or indented code block.
    Code,
    Table,
    /// A whole block quote, with all the content in it.
    Quote,
    Rule,
    /// A group of lines that shows as it is: lines of a plain text file between blank lines, or
    /// an HTML block in Markdown.
    Text,
}

/// A heading of a Markdown document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Heading {
    /// The `DocLine` index of the first line.
    pub line: usize,
    /// The level, from 1 for the top level.
    pub level: u8,
    /// The text without the `#` markers.
    pub text: String,
}

/// One unit of the document that a note can cover as a whole.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    pub kind: BlockKind,
    /// The bytes in `Doc::source` of the block, without the final line feed. For a list item it
    /// is the item's own source only: from its first character to its last, with the inline
    /// delimiters, without the list marker, without a task marker, and without a nested list.
    pub range: Range<usize>,
    /// The `DocLine` indexes of the block. The first and the last line are not blank.
    pub lines: Range<usize>,
}

/// The cells of one Markdown table. `wrap_doc` reflows the table from them when it is wider than the
/// window. The text in a cell has no padding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocTable {
    /// The `DocLine` indexes of the table: the header rows, the rule line, and the body rows.
    pub lines: Range<usize>,
    /// The number of header rows. The rule line follows them.
    pub head_rows: usize,
    /// The spans of each cell, for each row. A row can have fewer cells than the table has columns.
    pub rows: Vec<Vec<Vec<DocSpan>>>,
    /// The spans that the display adds before the cells (the quote and list prefix), for each line
    /// in `lines`.
    pub prefixes: Vec<Vec<DocSpan>>,
    /// The source range of the rule line.
    pub rule_source: Range<usize>,
}

impl DocTable {
    /// The index of the `DocLine` of row `row`.
    pub fn line_of_row(&self, row: usize) -> usize {
        self.lines.start + row + usize::from(row >= self.head_rows)
    }
}

/// A rendered document and its source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Doc {
    /// The source after `payload::sanitize`. All ranges point into this text.
    pub source: String,
    pub lines: Vec<DocLine>,
    /// The blocks in document order. They do not overlap. A blank line is in no block.
    pub blocks: Vec<Block>,
    /// The tables of a Markdown document, in document order.
    pub tables: Vec<DocTable>,
    /// How the document shows. Plain text and code show a line number gutter.
    pub kind: DocKind,
    line_starts: Vec<usize>,
}

impl Doc {
    /// Render Markdown. Control characters are removed first, so none reaches the terminal.
    pub fn parse(source: &str) -> Self {
        let source = sanitize(source);
        let line_starts = line_starts(&source);
        let (lines, blocks, tables) = {
            let mut builder = Builder::new(&source, &line_starts);
            let options = Options::ENABLE_TABLES
                | Options::ENABLE_STRIKETHROUGH
                | Options::ENABLE_TASKLISTS
                | Options::ENABLE_MATH
                | Options::ENABLE_GFM;
            for (event, range) in Parser::new_ext(&source, options).into_offset_iter() {
                builder.event(event, range);
            }
            builder.finish()
        };
        Self { source, lines, blocks, tables, kind: DocKind::Markdown, line_starts }
    }

    /// Show a text as it is: one `DocLine` for each source line, with the exact source of each
    /// character. A tab shows as spaces up to the next multiple of 4 columns. It is one stop that covers the tab.
    pub fn plain(source: &str) -> Self {
        let source = sanitize(source);
        let line_starts = line_starts(&source);
        let mut lines = Vec::new();
        for (index, &start) in line_starts.iter().enumerate() {
            let end =
                source.get(start..).and_then(|rest| rest.find('\n')).map_or(source.len(), |at| start + at);
            if start == source.len() && index > 0 {
                break; // the empty "line" after the final line feed
            }
            let text = source.get(start..end).unwrap_or_default();
            let mut spans = Vec::new();
            let mut offset = start;
            let mut column = 0;
            for (position, piece) in text.split('\t').enumerate() {
                if position > 0 {
                    let width = TAB.len() - column % TAB.len();
                    column += width;
                    spans.push(DocSpan {
                        text: " ".repeat(width),
                        style: SpanStyle::default(),
                        source: Some(SpanSource { range: offset..offset + 1, exact: false }),
                    });
                    offset += 1;
                }
                if !piece.is_empty() {
                    column += piece.width();
                    spans.push(DocSpan {
                        text: piece.to_owned(),
                        style: SpanStyle::default(),
                        source: Some(SpanSource { range: offset..offset + piece.len(), exact: true }),
                    });
                    offset += piece.len();
                }
            }
            let range = if spans.is_empty() { start..start } else { start..end };
            lines.push(DocLine { spans, source: range, line: index + 1 });
        }
        let blocks = plain_blocks(&lines);
        Self { source, lines, blocks, tables: Vec::new(), kind: DocKind::Plain, line_starts }
    }

    /// Gives the lines of a [`Doc::plain`] the syntax styles that [`highlight::highlight`] gave for
    /// its source. The lines and the sources do not change. The colors only add a style to each
    /// span. `None` keeps the document as it is.
    #[must_use]
    pub fn with_styles(mut self, styles: Option<&[LineStyles]>) -> Self {
        for (line, ranges) in self.lines.iter_mut().zip(styles.unwrap_or_default()) {
            line.spans = apply_syntax(std::mem::take(&mut line.spans), ranges);
        }
        self
    }

    /// Render a text as the kind says.
    pub fn for_kind(kind: DocKind, source: &str) -> Self {
        match kind {
            DocKind::Markdown => Self::parse(source),
            DocKind::Plain => Self::plain(source),
        }
    }

    /// The headings of the document, in order. A plain text file has none.
    pub fn headings(&self) -> Vec<Heading> {
        let mut out = Vec::new();
        for block in self.blocks.iter().filter(|block| block.kind == BlockKind::Heading) {
            let lines = self.lines.get(block.lines.clone()).unwrap_or_default();
            let level = lines.iter().flat_map(|line| &line.spans).find_map(|span| span.style.heading);
            let text = lines.iter().map(DocLine::plain).collect::<Vec<_>>().join(" ");
            out.push(Heading {
                line: block.lines.start,
                level: level.unwrap_or(1),
                text: text.trim().to_owned(),
            });
        }
        out
    }

    /// The 1-based source line of a byte offset.
    pub fn line_of(&self, offset: usize) -> usize {
        line_of(&self.line_starts, offset)
    }

    /// The number of source lines.
    pub fn source_lines(&self) -> usize {
        self.line_starts.len()
    }

    /// The index of the block whose source range holds the byte `offset`.
    pub fn block_at(&self, offset: usize) -> Option<usize> {
        self.blocks.iter().position(|block| block.range.contains(&offset))
    }

    /// The index of the block that holds `offset`, else of the next block after it, else of the last block.
    pub fn block_near(&self, offset: usize) -> Option<usize> {
        self.block_at(offset)
            .or_else(|| self.blocks.iter().position(|block| block.range.start > offset))
            .or_else(|| self.blocks.len().checked_sub(1))
    }

    /// The cursor stops of a `DocLine` with their display columns, in display order. A stop is
    /// the source byte offset of an exact character, or the start of an inexact span. A character
    /// that joins the one before it has no stop.
    fn stop_columns(&self, line: usize) -> Vec<(usize, usize)> {
        let Some(line) = self.lines.get(line) else { return Vec::new() };
        let mut out = Vec::new();
        let mut column = 0;
        for span in &line.spans {
            match &span.source {
                Some(SpanSource { range, exact: true }) => {
                    let mut previous = None;
                    let mut glyph = String::new();
                    for (index, c) in span.text.char_indices() {
                        if joins(previous, c) {
                            // The width of the glyph, not the sum of its chars: `⚠️` is 2 columns.
                            let before = glyph.width();
                            glyph.push(c);
                            column = (column + glyph.width()).saturating_sub(before);
                        } else {
                            out.push((range.start + index, column));
                            glyph.clear();
                            glyph.push(c);
                            column += glyph.width();
                        }
                        previous = Some(c);
                    }
                }
                Some(SpanSource { range, exact: false }) => {
                    if !span.text.is_empty() {
                        out.push((range.start, column));
                    }
                    column += span.text.width();
                }
                None => column += span.text.width(),
            }
        }
        out
    }

    /// The cursor positions of a `DocLine`, as source byte offsets, in display order.
    pub fn stops(&self, line: usize) -> Vec<usize> {
        self.stop_columns(line).into_iter().map(|(offset, _)| offset).collect()
    }

    /// The stop of a `DocLine` at the display column `column`: the last stop that starts at or
    /// before the column, else the first stop.
    pub fn stop_near(&self, line: usize, column: usize) -> Option<usize> {
        let stops = self.stop_columns(line);
        stops.iter().rev().find(|&&(_, at)| at <= column).or(stops.first()).map(|&(offset, _)| offset)
    }

    /// The `DocLine` index and the display column of the stop at `offset`. An offset that is not
    /// a stop gives the last text line that starts at or before it, and column 0.
    pub fn locate(&self, offset: usize) -> (usize, usize) {
        for line in 0..self.lines.len() {
            if let Some((_, column)) = self.stop_columns(line).into_iter().find(|&(stop, _)| stop == offset) {
                return (line, column);
            }
        }
        let line = self
            .lines
            .iter()
            .enumerate()
            .rev()
            .find(|(_, line)| !line.is_blank() && !line.is_display_only() && line.source.start <= offset)
            .map_or(0, |(index, _)| index);
        (line, 0)
    }

    /// The end byte of the character at `offset`. A stop of an inexact span ends where the span
    /// ends. A character with joining characters after it ends after them.
    pub fn char_end(&self, offset: usize) -> usize {
        let inexact =
            self.lines.iter().flat_map(|line| line.spans.iter()).find_map(|span| match &span.source {
                Some(SpanSource { range, exact: false }) if range.start == offset => Some(range.end),
                _ => None,
            });
        if let Some(end) = inexact {
            return end;
        }
        let Some(rest) = self.source.get(offset..) else { return self.source.len() };
        let mut chars = rest.char_indices();
        let Some((_, first)) = chars.next() else { return offset };
        let mut end = first.len_utf8();
        let mut previous = first;
        for (index, c) in chars {
            if !joins(Some(previous), c) {
                break;
            }
            end = index + c.len_utf8();
            previous = c;
        }
        offset + end
    }
}

fn line_starts(source: &str) -> Vec<usize> {
    std::iter::once(0).chain(source.match_indices('\n').map(|(index, _)| index + 1)).collect()
}

fn line_of(starts: &[usize], offset: usize) -> usize {
    starts.partition_point(|&start| start <= offset).max(1)
}

/// One `Text` block for each group of lines between blank lines.
fn plain_blocks(lines: &[DocLine]) -> Vec<Block> {
    let mut blocks = Vec::new();
    let mut first = None;
    for index in 0..=lines.len() {
        // A line of only spaces or tabs separates groups as a blank line does.
        let blank = lines.get(index).is_none_or(|line| line.plain().trim().is_empty());
        match (first, blank) {
            (None, false) => first = Some(index),
            (Some(start), true) => {
                first = None;
                let from = lines.get(start).map_or(0, |line| line.source.start);
                let to = lines.get(index - 1).map_or(from, |line| line.source.end);
                blocks.push(Block { kind: BlockKind::Text, range: from..to, lines: start..index });
            }
            _ => {}
        }
    }
    blocks
}

/// The block that the builder fills now.
struct OpenBlock {
    kind: BlockKind,
    /// The container depth at which the block closes.
    depth: usize,
    /// The source range of the container that opened the block. A list item uses only its start, for an empty block.
    range: Range<usize>,
    /// The `DocLine` index of the first line of the block.
    first_line: usize,
    /// The source extent of the events in a list item block, with the inline delimiters.
    extent: Option<Range<usize>>,
}

impl OpenBlock {
    fn new(kind: BlockKind, depth: usize, range: &Range<usize>, first_line: usize) -> Self {
        Self { kind, depth, range: range.clone(), first_line, extent: None }
    }
}

struct Pending {
    spans: Vec<DocSpan>,
    source: Range<usize>,
}

/// The code block that the builder fills now.
struct CodeText {
    /// The grammar of the fence language. `None` gives no colors.
    language: Option<Language>,
    /// The text of the code, as the Markdown events give it.
    text: String,
    /// The `DocLine` index of the first line of the code, after the label row.
    first_line: usize,
}

#[derive(Default)]
struct Table {
    rows: Vec<(Vec<Vec<DocSpan>>, Range<usize>)>,
    head_rows: usize,
    cells: Vec<Vec<DocSpan>>,
    row_source: Range<usize>,
}

struct Builder<'a> {
    source: &'a str,
    line_starts: &'a [usize],
    lines: Vec<DocLine>,
    pending: Option<Pending>,
    style: SpanStyle,
    /// The next number of each open list; `None` for a bullet list.
    lists: Vec<Option<u64>>,
    /// For each open list: whether it is loose, and whether it has an item already.
    loose: Vec<(bool, bool)>,
    item_marker: Option<String>,
    quote_depth: usize,
    /// For each open block quote: its alert kind, or `None` for a plain quote.
    alerts: Vec<Option<AlertKind>>,
    code: Option<CodeText>,
    table: Option<Table>,
    blocks: Vec<Block>,
    tables: Vec<DocTable>,
    open: Option<OpenBlock>,
    /// The number of open block-level containers.
    depth: usize,
    /// The depths of the open list items that open blocks: the items outside any quote.
    items: Vec<usize>,
}

impl<'a> Builder<'a> {
    fn new(source: &'a str, line_starts: &'a [usize]) -> Self {
        Self {
            source,
            line_starts,
            lines: Vec::new(),
            pending: None,
            style: SpanStyle::default(),
            lists: Vec::new(),
            loose: Vec::new(),
            item_marker: None,
            quote_depth: 0,
            alerts: Vec::new(),
            code: None,
            table: None,
            blocks: Vec::new(),
            tables: Vec::new(),
            open: None,
            depth: 0,
            items: Vec::new(),
        }
    }

    /// Open a block of `kind` for a container at `depth`, if no block is open. Content of a list
    /// item after its nested list opens a new `ListItem` block that closes with the item.
    fn open_block(&mut self, kind: BlockKind, depth: usize, range: &Range<usize>) {
        if self.open.is_some() {
            return;
        }
        let (kind, depth) = match self.items.last() {
            Some(&item) => (BlockKind::ListItem, item),
            None => (kind, depth),
        };
        self.open = Some(OpenBlock::new(kind, depth, range, self.lines.len()));
    }

    /// Widen the extent of an open list item block with the source range of an event.
    fn widen(&mut self, range: &Range<usize>) {
        let Some(open) = self.open.as_mut().filter(|open| open.kind == BlockKind::ListItem) else { return };
        open.extent = Some(match open.extent.take() {
            Some(all) => all.start.min(range.start)..all.end.max(range.end),
            None => range.clone(),
        });
    }

    /// Close the open block. Its lines end at its last line that is not blank.
    fn close_block(&mut self) {
        self.flush();
        let Some(open) = self.open.take() else { return };
        let own = self.lines.get(open.first_line..).unwrap_or_default();
        let Some(count) = own.iter().rposition(|line| !line.is_blank()).map(|last| last + 1) else { return };
        let lines = open.first_line..open.first_line + count;
        let whole = if open.kind == BlockKind::ListItem {
            // The item's own source: its events without the list and task markers.
            open.extent.unwrap_or(open.range.start..open.range.start)
        } else {
            open.range.clone()
        };
        let text = self.source.get(whole.clone()).unwrap_or_default();
        let range = whole.start..whole.start + text.trim_end_matches(['\n', '\r']).len();
        self.blocks.push(Block { kind: open.kind, range, lines });
    }

    /// Close the open block if it belongs to the container at the current depth.
    fn close_block_at_depth(&mut self) {
        if self.open.as_ref().is_some_and(|open| open.depth == self.depth) {
            self.close_block();
        }
    }

    /// Keep the block boundaries before the display handles a `Start` event.
    fn start_block(&mut self, tag: &Tag<'_>, range: &Range<usize>) {
        let kind = match tag {
            Tag::Paragraph => BlockKind::Paragraph,
            Tag::Heading { .. } => BlockKind::Heading,
            Tag::BlockQuote(_) => BlockKind::Quote,
            Tag::CodeBlock(_) => BlockKind::Code,
            Tag::HtmlBlock => BlockKind::Text,
            Tag::Table(_) => BlockKind::Table,
            Tag::List(_) => {
                self.depth += 1;
                // The block of an item ends where its first nested list starts.
                if self.quote_depth == 0
                    && self.open.as_ref().is_some_and(|open| open.kind == BlockKind::ListItem)
                {
                    self.close_block();
                }
                return;
            }
            Tag::Item => {
                self.depth += 1;
                if self.quote_depth == 0 {
                    self.close_block();
                    self.items.push(self.depth);
                    self.open =
                        Some(OpenBlock::new(BlockKind::ListItem, self.depth, range, self.lines.len()));
                }
                return;
            }
            _ => return,
        };
        self.depth += 1;
        self.open_block(kind, self.depth, range);
    }

    /// Keep the block boundaries after the display handles an `End` event.
    fn end_block(&mut self, tag: TagEnd) {
        if !matches!(
            tag,
            TagEnd::Paragraph
                | TagEnd::Heading(_)
                | TagEnd::BlockQuote(_)
                | TagEnd::CodeBlock
                | TagEnd::HtmlBlock
                | TagEnd::Table
                | TagEnd::List(_)
                | TagEnd::Item
        ) {
            return;
        }
        self.close_block_at_depth();
        if tag == TagEnd::Item && self.items.last() == Some(&self.depth) {
            self.items.pop();
        }
        self.depth = self.depth.saturating_sub(1);
    }

    /// The alert kind of the innermost open alert.
    fn alert(&self) -> Option<AlertKind> {
        self.alerts.iter().rev().find_map(|kind| *kind)
    }

    fn prefix_style(&self) -> SpanStyle {
        SpanStyle { quote: self.quote_depth > 0, alert: self.alert(), ..SpanStyle::default() }
    }

    fn text_style(&self) -> SpanStyle {
        SpanStyle { quote: self.quote_depth > 0, alert: self.alert(), ..self.style }
    }

    /// Add a row of display text: the label of a code block or of an alert. `range` starts at the
    /// first source line of the block, and the row shows that line.
    fn push_label(&mut self, text: &str, style: SpanStyle, range: &Range<usize>) {
        self.flush();
        self.begin(range.start);
        let rest = self.source.get(range.start..range.end).unwrap_or_default();
        let end = range.start + rest.find('\n').unwrap_or(rest.len());
        if let Some(pending) = &mut self.pending {
            pending.source.end = end;
            pending.spans.push(DocSpan { text: text.to_owned(), style, source: None });
        }
        self.flush();
    }

    /// Color the lines of the code block that ends now, when its language has a grammar.
    fn color_code(&mut self) {
        let Some(code) = self.code.take() else { return };
        let Some(styles) = code.language.and_then(|language| highlight::highlight(&language, &code.text))
        else {
            return;
        };
        let source = self.source;
        for (line, ranges) in self.lines.iter_mut().skip(code.first_line).zip(styles) {
            let spans: Vec<DocSpan> = std::mem::take(&mut line.spans)
                .into_iter()
                .flat_map(|span| split_tabs(span, source))
                .collect();
            line.spans = apply_syntax(spans, &ranges);
        }
    }

    /// Start a line at `start` if none is open, with the quote and list prefixes.
    fn begin(&mut self, start: usize) {
        if self.pending.is_some() {
            return;
        }
        let mut prefix = "│ ".repeat(self.quote_depth);
        let depth = self.lists.len();
        match self.item_marker.take() {
            Some(marker) => prefix.push_str(&marker),
            None if depth > 0 => prefix.push_str(&"  ".repeat(depth)),
            None => {}
        }
        let spans = if prefix.is_empty() {
            Vec::new()
        } else {
            vec![DocSpan { text: prefix, style: self.prefix_style(), source: None }]
        };
        self.pending = Some(Pending { spans, source: start..start });
    }

    fn push(&mut self, text: &str, style: SpanStyle, range: &Range<usize>) {
        self.begin(range.start);
        if let Some(pending) = &mut self.pending {
            pending.source.end = pending.source.end.max(range.end);
            if !text.is_empty() || style.code_block {
                let text = text.replace('\t', TAB);
                let exact = self.source.get(range.clone()) == Some(text.as_str());
                let source = Some(SpanSource { range: range.clone(), exact });
                pending.spans.push(DocSpan { text, style, source });
            }
        }
    }

    fn flush(&mut self) {
        let Some(pending) = self.pending.take() else { return };
        let mut end = pending.source.end.max(pending.source.start);
        while end > pending.source.start && self.source.as_bytes().get(end - 1) == Some(&b'\n') {
            end -= 1;
        }
        let line = line_of(self.line_starts, pending.source.start);
        self.lines.push(DocLine { spans: pending.spans, source: pending.source.start..end, line });
    }

    /// End the block: one blank line, never two.
    fn blank(&mut self) {
        self.flush();
        if self.lines.last().is_some_and(|line| !line.is_blank()) {
            let end = self.lines.last().map_or(0, |line| line.source.end);
            let line = line_of(self.line_starts, end);
            self.lines.push(DocLine { spans: Vec::new(), source: end..end, line });
        }
    }

    /// Text that keeps its line breaks: code blocks and HTML blocks.
    fn push_lines(&mut self, text: &str, range: &Range<usize>) {
        let exact = self.source.get(range.clone()) == Some(text);
        let mut offset = 0;
        for piece in text.split_inclusive('\n') {
            let content = piece.strip_suffix('\n').unwrap_or(piece);
            let start = if exact { range.start + offset } else { range.start };
            let end = if exact { start + content.len() } else { range.end };
            self.push(content, self.text_style(), &(start..end));
            if piece.ends_with('\n') {
                self.flush();
            }
            offset += piece.len();
        }
    }

    /// Handle one Markdown event: the display first, and the block boundaries around it.
    fn event(&mut self, event: Event<'_>, range: Range<usize>) {
        // The item and list events and the task list marker are not part of the own text of an item.
        let own = !matches!(
            event,
            Event::Start(Tag::Item | Tag::List(_))
                | Event::End(TagEnd::Item | TagEnd::List(_))
                | Event::TaskListMarker(_)
        );
        if self.table.is_some() && self.table_event(&event, &range) {
            self.widen(&range);
            return;
        }
        // A loose list keeps a blank line before its second and later items. The blank line comes
        // first, so the block of the item starts after it.
        if matches!(event, Event::Start(Tag::Item))
            && self.loose.last().is_some_and(|&(loose, seen)| loose && seen)
        {
            self.blank();
        }
        let end = match &event {
            Event::Start(tag) => {
                self.start_block(tag, &range);
                None
            }
            Event::End(tag) => Some(*tag),
            _ => None,
        };
        // A block can open in the display step (a rule), so widen after it and before the end.
        self.display_event(event, range.clone());
        if own {
            self.widen(&range);
        }
        if let Some(tag) = end {
            self.end_block(tag);
        }
    }

    #[allow(clippy::too_many_lines, reason = "one match over the Markdown events")]
    fn display_event(&mut self, event: Event<'_>, range: Range<usize>) {
        match event {
            Event::Start(tag) => match tag {
                Tag::Heading { level, .. } => {
                    self.flush();
                    self.style.heading = Some(level as u8);
                    self.begin(range.start);
                    if let Some(pending) = &mut self.pending {
                        pending.source.end = range.end;
                    }
                }
                Tag::BlockQuote(kind) => {
                    self.flush();
                    self.quote_depth += 1;
                    let kind = kind.map(AlertKind::from);
                    self.alerts.push(kind);
                    if let Some(kind) = kind {
                        let style = SpanStyle { strong: true, ..self.prefix_style() };
                        self.push_label(kind.label(), style, &range);
                    }
                }
                Tag::CodeBlock(kind) => {
                    self.flush();
                    let info = match &kind {
                        CodeBlockKind::Fenced(info) => info.as_ref(),
                        CodeBlockKind::Indented => "",
                    };
                    let language = highlight::language_for_fence(info);
                    if let Some(word) = highlight::fence_word(info) {
                        let style = SpanStyle { code_block: true, ..self.prefix_style() };
                        self.push_label(word, style, &range);
                    }
                    self.style.code_block = true;
                    self.code =
                        Some(CodeText { language, text: String::new(), first_line: self.lines.len() });
                }
                Tag::HtmlBlock => self.flush(),
                Tag::List(start) => {
                    self.flush();
                    self.lists.push(start);
                    self.loose.push((false, false));
                }
                Tag::Item => {
                    self.flush();
                    if let Some(state) = self.loose.last_mut() {
                        state.1 = true;
                    }
                    let depth = self.lists.len().max(1);
                    let marker = match self.lists.last_mut() {
                        Some(Some(number)) => {
                            let marker = format!("{number}. ");
                            *number += 1;
                            marker
                        }
                        _ => "- ".to_owned(),
                    };
                    self.item_marker = Some(format!("{}{marker}", "  ".repeat(depth - 1)));
                    self.begin(range.start);
                }
                Tag::Paragraph => {
                    // A paragraph that starts directly in an item makes its list loose.
                    if self.quote_depth == 0
                        && let Some(state) = self.loose.last_mut()
                    {
                        state.0 = true;
                    }
                }
                Tag::Emphasis => self.style.emphasis = true,
                Tag::Strong => self.style.strong = true,
                Tag::Strikethrough => self.style.strike = true,
                Tag::Link { .. } | Tag::Image { .. } => self.style.link = true,
                Tag::Table(_) => {
                    self.flush();
                    self.table = Some(Table::default());
                }
                _ => {}
            },
            Event::End(tag) => match tag {
                TagEnd::Paragraph => {
                    if self.lists.is_empty() {
                        self.blank();
                    } else {
                        self.flush();
                    }
                }
                TagEnd::Heading(_) => {
                    self.flush();
                    self.style.heading = None;
                    self.blank();
                }
                TagEnd::BlockQuote(_) => {
                    self.flush();
                    self.quote_depth = self.quote_depth.saturating_sub(1);
                    self.alerts.pop();
                    if self.quote_depth == 0 {
                        self.blank();
                    }
                }
                TagEnd::CodeBlock => {
                    self.flush();
                    self.color_code();
                    self.style.code_block = false;
                    self.blank();
                }
                TagEnd::HtmlBlock => self.blank(),
                TagEnd::List(_) => {
                    self.flush();
                    self.lists.pop();
                    self.loose.pop();
                    if self.lists.is_empty() {
                        self.blank();
                    }
                }
                TagEnd::Item => self.flush(),
                TagEnd::Emphasis => self.style.emphasis = false,
                TagEnd::Strong => self.style.strong = false,
                TagEnd::Strikethrough => self.style.strike = false,
                TagEnd::Link | TagEnd::Image => self.style.link = false,
                _ => {}
            },
            Event::Text(text) => {
                if self.style.code_block {
                    if let Some(code) = &mut self.code {
                        code.text.push_str(&text);
                    }
                    self.push_lines(&text, &range);
                } else {
                    self.push(&text, self.text_style(), &range);
                }
            }
            Event::Code(text) => {
                let inner = code_inner(self.source, &range);
                let range = if self.source.get(inner.clone()) == Some(&*text) { inner } else { range };
                self.push(&text, SpanStyle { code: true, ..self.text_style() }, &range);
            }
            Event::Html(text) => self.push_lines(&text, &range),
            Event::InlineMath(text) | Event::DisplayMath(text) => {
                // The text is not the source, so the span is inexact: one stop for the whole `$...$`.
                let shown = math_line(&text);
                self.push(&shown, SpanStyle { emphasis: true, ..self.text_style() }, &range);
            }
            Event::InlineHtml(text) | Event::FootnoteReference(text) => {
                self.push(&text, self.text_style(), &range);
            }
            Event::SoftBreak => self.push(" ", self.text_style(), &range),
            Event::HardBreak => self.flush(),
            Event::Rule => {
                self.flush();
                let top = self.open.is_none() && self.items.is_empty();
                self.open_block(BlockKind::Rule, self.depth, &range);
                self.push("───", SpanStyle { rule: true, ..self.prefix_style() }, &range);
                if top {
                    self.close_block();
                }
                self.blank();
            }
            Event::TaskListMarker(done) => {
                self.push(if done { "[x] " } else { "[ ] " }, self.text_style(), &range);
            }
        }
    }

    /// Collect a table. Returns true when the event belonged to the table.
    fn table_event(&mut self, event: &Event<'_>, range: &Range<usize>) -> bool {
        let style = SpanStyle { table: true, quote: self.quote_depth > 0, ..SpanStyle::default() };
        let source = self.source;
        let Some(table) = &mut self.table else { return false };
        let piece = |text: &str, range: &Range<usize>, inner: Option<Range<usize>>| {
            let text = text.replace('\t', TAB);
            let exact_range = inner.unwrap_or_else(|| range.clone());
            let exact = source.get(exact_range.clone()) == Some(text.as_str());
            let range = if exact { exact_range } else { range.clone() };
            DocSpan { text, style, source: Some(SpanSource { range, exact }) }
        };
        match event {
            Event::Start(Tag::TableHead | Tag::TableRow) => {
                table.cells.clear();
                table.row_source = range.clone();
            }
            Event::End(TagEnd::TableHead | TagEnd::TableRow) => {
                let cells = std::mem::take(&mut table.cells);
                table.rows.push((cells, table.row_source.clone()));
                if matches!(event, Event::End(TagEnd::TableHead)) {
                    table.head_rows = table.rows.len();
                }
            }
            Event::Start(Tag::TableCell) => table.cells.push(Vec::new()),
            Event::Text(text) | Event::InlineHtml(text) if !text.is_empty() => {
                if let Some(cell) = table.cells.last_mut() {
                    cell.push(piece(text, range, None));
                }
            }
            Event::InlineMath(text) | Event::DisplayMath(text) => {
                if let Some(cell) = table.cells.last_mut() {
                    let style = SpanStyle { emphasis: true, ..style };
                    let source = Some(SpanSource { range: range.clone(), exact: false });
                    cell.push(DocSpan { text: math_line(text), style, source });
                }
            }
            Event::Code(text) if !text.is_empty() => {
                if let Some(cell) = table.cells.last_mut() {
                    let inner = code_inner(source, range);
                    cell.push(piece(text, range, Some(inner)));
                }
            }
            Event::SoftBreak | Event::HardBreak => {
                if let Some(cell) = table.cells.last_mut() {
                    cell.push(DocSpan {
                        text: " ".into(),
                        style,
                        source: Some(SpanSource { range: range.clone(), exact: false }),
                    });
                }
            }
            Event::End(TagEnd::Table) => {
                if let Some(table) = self.table.take() {
                    self.emit_table(&table);
                }
                self.blank();
                self.end_block(TagEnd::Table);
            }
            _ => {}
        }
        true
    }

    /// Add a line that is made of ready spans. `range` is the source of the line.
    fn push_spans(&mut self, spans: Vec<DocSpan>, range: &Range<usize>) {
        self.begin(range.start);
        if let Some(pending) = &mut self.pending {
            pending.source.end = pending.source.end.max(range.end);
            pending.spans.extend(spans);
        }
    }

    /// The display of a table at its natural width. The window can be narrower: then `wrap_doc`
    /// reflows the table from `Doc::tables`.
    fn emit_table(&mut self, table: &Table) {
        let columns = table.rows.iter().map(|(cells, _)| cells.len()).max().unwrap_or(0);
        let width_of = |cell: &[DocSpan]| cell.iter().map(|span| span.text.width()).sum::<usize>();
        let mut widths = vec![0; columns];
        for (cells, _) in &table.rows {
            for (width, cell) in widths.iter_mut().zip(cells) {
                *width = (*width).max(width_of(cell));
            }
        }
        let style = SpanStyle { table: true, quote: self.quote_depth > 0, ..SpanStyle::default() };
        let added = |text: String| DocSpan { text, style, source: None };
        self.flush();
        let first_line = self.lines.len();
        let mut prefixes = Vec::new();
        let mut rule_source = 0..0;
        for (index, (cells, source)) in table.rows.iter().enumerate() {
            self.begin(source.start);
            prefixes.push(self.pending.as_ref().map(|pending| pending.spans.clone()).unwrap_or_default());
            let mut spans = Vec::new();
            for (column, width) in widths.iter().enumerate() {
                let cell = cells.get(column).map_or(&[][..], Vec::as_slice);
                spans.extend(cell.iter().cloned());
                spans.push(added(" ".repeat(width.saturating_sub(width_of(cell)))));
                if column + 1 < columns {
                    spans.push(added(" │ ".into()));
                }
            }
            while spans.last().is_some_and(|span| span.source.is_none() && span.text.trim_end().is_empty()) {
                spans.pop();
            }
            if let Some(last) = spans.last_mut().filter(|span| span.source.is_none()) {
                last.text = last.text.trim_end().to_owned();
            }
            self.push_spans(spans, source);
            self.flush();
            if index + 1 == table.head_rows {
                let rule: Vec<String> = widths.iter().map(|width| "─".repeat(*width)).collect();
                let line = line_of(self.line_starts, source.start) + 1;
                let start = self.line_starts.get(line - 1).copied().unwrap_or(source.end);
                let end = self.line_starts.get(line).map_or(self.source.len(), |next| next - 1).max(start);
                rule_source = start..end;
                self.begin(start);
                prefixes.push(self.pending.as_ref().map(|pending| pending.spans.clone()).unwrap_or_default());
                self.push(&rule.join("─┼─"), style, &rule_source);
                self.flush();
            }
        }
        self.tables.push(DocTable {
            lines: first_line..self.lines.len(),
            head_rows: table.head_rows,
            rows: table.rows.iter().map(|(cells, _)| cells.clone()).collect(),
            prefixes,
            rule_source,
        });
    }

    fn finish(mut self) -> (Vec<DocLine>, Vec<Block>, Vec<DocTable>) {
        self.close_block();
        while self.lines.last().is_some_and(DocLine::is_blank) {
            self.lines.pop();
        }
        // A table whose last rows were blank lost those lines above.
        let len = self.lines.len();
        for table in &mut self.tables {
            table.lines.end = table.lines.end.min(len);
        }
        (self.lines, self.blocks, self.tables)
    }
}

/// The range of an inline code event without its backticks.
fn code_inner(source: &str, range: &Range<usize>) -> Range<usize> {
    let ticks = source.get(range.clone()).map_or(0, |raw| raw.chars().take_while(|&c| c == '`').count());
    range.start + ticks..range.end.saturating_sub(ticks)
}

/// Common LaTeX commands and the symbol that shows for each.
const LATEX_SYMBOLS: &[(&str, &str)] = &[
    ("rightarrow", "→"),
    ("to", "→"),
    ("leftarrow", "←"),
    ("Rightarrow", "⇒"),
    ("Leftrightarrow", "⇔"),
    ("leftrightarrow", "↔"),
    ("times", "×"),
    ("cdot", "·"),
    ("leq", "≤"),
    ("le", "≤"),
    ("geq", "≥"),
    ("ge", "≥"),
    ("neq", "≠"),
    ("approx", "≈"),
    ("infty", "∞"),
    ("pm", "±"),
    ("sum", "Σ"),
    ("pi", "π"),
    ("alpha", "α"),
    ("beta", "β"),
    ("theta", "θ"),
    ("lambda", "λ"),
    ("mu", "μ"),
    ("ldots", "…"),
];

/// Show a LaTeX text as plain text. Known commands become symbols. Braces go away, but `\{` and `\}` stay.
/// An unknown command keeps its name without the backslash. `\text` shows only its argument.
/// `^` and `_` stay as they are.
fn latex_text(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    let mut chars = src.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '{' | '}' => {}
            '\\' => {
                let mut name = String::new();
                while let Some(next) = chars.next_if(char::is_ascii_alphabetic) {
                    name.push(next);
                }
                if name.is_empty() {
                    // A backslash before a symbol, such as `\$` or `\{`: keep the symbol. `\\` is a space. At the end: nothing.
                    match chars.next() {
                        Some('\\') => out.push(' '),
                        Some(next) => out.push(next),
                        None => {}
                    }
                } else if let Some((_, symbol)) = LATEX_SYMBOLS.iter().find(|(command, _)| *command == name) {
                    out.push_str(symbol);
                } else if name != "text" {
                    out.push_str(&name);
                }
            }
            _ => out.push(c),
        }
    }
    out
}

/// The display of a math span on one line. Display math can hold line breaks.
fn math_line(src: &str) -> String {
    latex_text(src).split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::indexing_slicing, reason = "tests assert by panicking")]
mod tests {
    use super::*;

    fn plains(doc: &Doc) -> Vec<String> {
        doc.lines.iter().map(DocLine::plain).collect()
    }

    #[test]
    fn plain_doc_keeps_source_lines_and_tabs() {
        let doc = Doc::plain("one\n\tindented\n\nlast\n");
        let plains: Vec<String> = doc.lines.iter().map(DocLine::plain).collect();
        assert_eq!(plains, ["one", "    indented", "", "last"]);
        let numbers: Vec<usize> = doc.lines.iter().map(|line| line.line).collect();
        assert_eq!(numbers, [1, 2, 3, 4]);
        assert!(doc.lines[2].is_blank());
        // The tab is one stop at its own byte, and `char_end` covers only that byte.
        assert_eq!(doc.stops(1)[0], 4);
        assert_eq!(doc.char_end(4), 5);
        assert_eq!(doc.stops(1)[1], 5, "the next stop is `i` after the tab");
        assert_eq!(doc.line_of(5), 2);
    }

    #[test]
    fn a_tab_in_plain_text_goes_to_the_next_multiple_of_four() {
        let doc = Doc::plain("a\tb\nabcd\te\n日\tx\n");
        let plains: Vec<String> = doc.lines.iter().map(DocLine::plain).collect();
        assert_eq!(plains, ["a   b", "abcd    e", "日  x"]);
    }

    #[test]
    fn plain_doc_without_final_line_feed() {
        let doc = Doc::plain("alpha\nbeta");
        assert_eq!(doc.lines.len(), 2);
        assert_eq!(doc.lines[1].source, 6..10);
        assert_eq!(Doc::plain("").lines.len(), 1, "an empty file has one blank line");
    }

    #[test]
    fn plain_doc_maps_every_character() {
        let source = "naïve café\t日本語 👨\u{200d}👩\n";
        let doc = Doc::plain(source);
        let line = &doc.lines[0];
        for span in &line.spans {
            let found = span.source.as_ref().expect("every plain span has a source");
            if found.exact {
                assert_eq!(source.get(found.range.clone()), Some(span.text.as_str()));
            }
        }
        let stops = doc.stops(0);
        assert!(stops.iter().all(|&stop| source.is_char_boundary(stop)), "{stops:?}");
        let last = *stops.last().expect("stop");
        assert_eq!(doc.char_end(last), source.len() - 1, "the joined emoji is one stop");
    }

    #[test]
    fn crlf_file_gives_the_right_line_numbers() {
        let dir = tempfile::tempdir().expect("dir");
        std::fs::write(dir.path().join("w.txt"), "one\r\ntwo\r\nthree\r\n").expect("write");
        let loaded = crate::files::load(dir.path(), std::path::Path::new("w.txt")).expect("load");
        let doc = Doc::plain(&loaded.text);
        assert_eq!(doc.source, "one\ntwo\nthree\n");
        let three = doc.source.find("three").expect("three");
        assert_eq!(doc.line_of(three), 3);
    }

    #[test]
    fn kind_follows_the_extension() {
        use std::path::Path;
        for md in ["A.MD", "x.markdown", "dir/readme.Md"] {
            assert_eq!(DocKind::of(Path::new(md)), DocKind::Markdown, "{md}");
        }
        for plain in ["x.rs", "Makefile", "notes.md.txt", ".md"] {
            assert_eq!(DocKind::of(Path::new(plain)), DocKind::Plain, "{plain}");
        }
        assert_eq!(Doc::for_kind(DocKind::Plain, "# not a heading\n").lines[0].plain(), "# not a heading");
        assert_eq!(Doc::for_kind(DocKind::Markdown, "# heading\n").lines[0].plain(), "heading");
    }

    fn find_line<'a>(doc: &'a Doc, plain: &str) -> &'a DocLine {
        doc.lines.iter().find(|line| line.plain() == plain).unwrap_or_else(|| panic_missing(doc, plain))
    }

    #[allow(clippy::panic, reason = "test helper")]
    fn panic_missing(doc: &Doc, plain: &str) -> ! {
        panic!("no line {plain:?} in {:?}", plains(doc))
    }

    #[test]
    fn heading_maps_to_its_source_line() {
        let doc = Doc::parse("intro\n\n## Plan\n\ntext\n");
        let heading = find_line(&doc, "Plan");
        assert_eq!(heading.line, 3);
        assert_eq!(heading.spans[0].style.heading, Some(2));
        assert_eq!(&doc.source[heading.source.clone()], "## Plan");
        assert_eq!(find_line(&doc, "text").line, 5);
    }

    #[test]
    fn blocks_have_one_blank_line_between_and_none_at_the_end() {
        let doc = Doc::parse("# A\n\n\n\npara\n");
        assert_eq!(plains(&doc), ["A", "", "para"]);
    }

    #[test]
    fn paragraph_soft_breaks_join() {
        let doc = Doc::parse("one\ntwo\n");
        assert_eq!(plains(&doc), ["one two"]);
        assert_eq!(doc.lines[0].line, 1);
    }

    #[test]
    fn nested_and_numbered_lists_indent() {
        let doc = Doc::parse("1. a\n2. b\n   - c\n   - d\n");
        assert_eq!(plains(&doc), ["1. a", "2. b", "  - c", "  - d"]);
        let numbers: Vec<usize> = doc.lines.iter().map(|line| line.line).collect();
        assert_eq!(numbers, [1, 2, 3, 4]);
    }

    #[test]
    fn loose_list_keeps_blank_line() {
        let doc = Doc::parse("- Kata:\n  - a\n\n- Angka:\n  - c\n");
        assert_eq!(plains(&doc), ["- Kata:", "  - a", "", "- Angka:", "  - c"]);
        let starts: Vec<usize> =
            doc.blocks.iter().filter(|b| b.kind == BlockKind::ListItem).map(|b| b.lines.start).collect();
        assert_eq!(starts, [0, 1, 3, 4]);
        assert!(doc.blocks.iter().all(|b| !doc.lines[b.lines.clone()].iter().any(DocLine::is_blank)));
    }

    #[test]
    fn tight_list_has_no_blank_line() {
        let doc = Doc::parse("- a\n- b\n");
        assert_eq!(plains(&doc), ["- a", "- b"]);
    }

    #[test]
    fn task_list_shows_the_box() {
        let doc = Doc::parse("- [x] done\n- [ ] open\n");
        assert_eq!(plains(&doc), ["- [x] done", "- [ ] open"]);
    }

    #[test]
    fn code_block_keeps_each_line_and_line_number() {
        let doc = Doc::parse("text\n\n```rust\nfn a() {}\n\tlet x;\n\n```\n");
        assert_eq!(plains(&doc), ["text", "", "rust", "fn a() {}", "    let x;", ""]);
        let code = find_line(&doc, "fn a() {}");
        assert_eq!(code.line, 4);
        assert!(code.spans[0].style.code_block);
        assert_eq!(find_line(&doc, "    let x;").line, 5);
        assert_eq!(&doc.source[code.source.clone()], "fn a() {}");
    }

    /// Every exact span of a document shows its own source bytes.
    fn assert_exact_sources(doc: &Doc) {
        for span in doc.lines.iter().flat_map(|line| line.spans.iter()) {
            if let Some(source) = span.source.as_ref().filter(|source| source.exact) {
                assert_eq!(doc.source.get(source.range.clone()), Some(span.text.as_str()), "{span:?}");
            }
        }
    }

    /// The text, the source range, and the syntax style of a span.
    type Shown<'a> = (&'a str, Option<Range<usize>>, Option<Style>);

    #[test]
    fn apply_syntax_splits_at_range_edges() {
        let plain = SpanStyle::default();
        let red = Style::new().fg(ratatui::style::Color::Indexed(1));
        let spans = vec![
            DocSpan { text: "│ ".into(), style: plain, source: None },
            DocSpan {
                text: "ab".into(),
                style: plain,
                source: Some(SpanSource { range: 10..12, exact: true }),
            },
            DocSpan {
                text: TAB.into(),
                style: plain,
                source: Some(SpanSource { range: 12..13, exact: false }),
            },
            DocSpan {
                text: "cd".into(),
                style: plain,
                source: Some(SpanSource { range: 13..15, exact: true }),
            },
        ];
        // `b`, the tab, and `c` are red. The ranges are bytes in the source text of the line.
        let out = apply_syntax(spans, &[(1..4, red)]);
        let shown: Vec<Shown<'_>> = out
            .iter()
            .map(|span| {
                (span.text.as_str(), span.source.as_ref().map(|s| s.range.clone()), span.style.syntax)
            })
            .collect();
        assert_eq!(
            shown,
            [
                ("│ ", None, None),
                ("a", Some(10..11), Some(Style::default())),
                ("b", Some(11..12), Some(red)),
                (TAB, Some(12..13), Some(red)),
                ("c", Some(13..14), Some(red)),
                ("d", Some(14..15), Some(Style::default())),
            ]
        );
    }

    #[test]
    fn colored_code_in_a_list_a_quote_and_with_crlf_keeps_exact_sources() {
        for source in [
            "- item\n\n  ```rust\n  fn a() {}\n  \tlet b = 1;\n  ```\n",
            "> ```rust\n> fn a() {}\n> let b = 1;\n> ```\n",
            "```rust\r\nfn a() {}\r\n\r\nlet b = 1;\r\n```\r\n",
        ] {
            let doc = Doc::parse(source);
            assert_exact_sources(&doc);
            let keyword = doc
                .lines
                .iter()
                .flat_map(|line| line.spans.iter())
                .find(|span| span.text == "fn")
                .unwrap_or_else(|| panic_missing(&doc, "fn"));
            assert!(keyword.style.syntax.is_some_and(|style| style.fg.is_some()), "{source:?}");
            let source_range = keyword.source.as_ref().map(|s| s.range.clone()).expect("source");
            assert_eq!(&doc.source[source_range], "fn");
        }
    }

    #[test]
    fn a_tab_in_a_colored_block_is_one_stop_on_its_byte() {
        let doc = Doc::parse("```rust\na\tb\n```\n");
        assert_eq!(plains(&doc), ["rust", "a    b"]);
        let tab = doc.source.find('\t').expect("tab");
        assert_eq!(doc.stops(1), [tab - 1, tab, tab + 1]);
        assert_eq!(doc.char_end(tab), tab + 1);
        assert_exact_sources(&doc);
    }

    #[test]
    fn a_label_row_has_no_stops_and_a_line_of_the_fence() {
        let doc = Doc::parse("text\n\n```rust\nfn a() {}\n```\n");
        let label = &doc.lines[2];
        assert_eq!(label.plain(), "rust");
        assert!(label.is_display_only() && !label.is_blank());
        assert_eq!(label.line, 3);
        assert_eq!(&doc.source[label.source.clone()], "```rust");
        assert_eq!(doc.stops(2), Vec::<usize>::new());
        // The fence start is no stop: it maps to the text line before the block, not to the label.
        assert_eq!(doc.locate(label.source.start).0, 0);
    }

    #[test]
    fn a_label_row_in_a_list_item_or_a_quote_stays_inside_its_block() {
        for text in
            ["- item\n\n  ```rust\n  fn a() {}\n  ```\n", "> quote\n>\n> ```rust\n> fn a() {}\n> ```\n"]
        {
            let doc = Doc::parse(text);
            let index = doc.lines.iter().position(DocLine::is_display_only).expect("a label row");
            let label = &doc.lines[index];
            assert!(label.plain().ends_with("rust"), "{text}: {:?}", plains(&doc));
            assert_eq!(doc.stops(index), Vec::<usize>::new(), "{text}");
            let block = doc.blocks.iter().find(|block| block.lines.contains(&index)).expect("a block");
            assert!(matches!(block.kind, BlockKind::ListItem | BlockKind::Quote | BlockKind::Code), "{text}");
            assert!(block.lines.contains(&(index + 1)), "{text}: the label and its code share a block");
            assert!(block.range.contains(&doc.source.find("fn a").expect("code")), "{text}");
            assert_exact_sources(&doc);
        }
    }

    #[test]
    fn table_cells_align_by_display_width() {
        let doc = Doc::parse("| a | 名前 |\n|---|---|\n| bbb | c |\n");
        assert_eq!(plains(&doc), ["a   │ 名前", "────┼─────", "bbb │ c"]);
        let numbers: Vec<usize> = doc.lines.iter().map(|line| line.line).collect();
        assert_eq!(numbers, [1, 2, 3]);
        assert!(doc.lines.iter().all(|line| line.spans.iter().all(|span| span.style.table)));
    }

    #[test]
    fn a_table_that_ends_with_an_empty_row_maps_to_existing_lines() {
        let doc = Doc::parse("| a |\n|---|\n| |\n");
        assert_eq!(doc.tables.len(), 1);
        for table in &doc.tables {
            assert!(table.lines.end <= doc.lines.len(), "{:?} vs {}", table.lines, doc.lines.len());
        }
    }

    #[test]
    fn emphasis_strong_code_and_strike_styles() {
        let doc = Doc::parse("a *b* **c** `d` ~~e~~ [f](https://x)\n");
        let style = |text: &str| {
            doc.lines[0].spans.iter().find(|span| span.text == text).map(|span| span.style).expect(text)
        };
        assert!(style("b").emphasis);
        assert!(style("c").strong);
        assert!(style("d").code);
        assert!(style("e").strike);
        assert!(style("f").link);
        assert!(!style("a ").emphasis);
        assert_eq!(doc.lines[0].plain(), "a b c d e f");
    }

    #[test]
    fn quote_and_rule() {
        let doc = Doc::parse("> said\n\n---\n");
        assert_eq!(plains(&doc), ["│ said", "", "───"]);
        assert!(doc.lines[0].spans.iter().all(|span| span.style.quote));
        assert!(doc.lines[2].spans[0].style.rule);
    }

    #[test]
    fn escape_bytes_in_reply_are_removed() {
        let doc = Doc::parse("a\u{1b}[31mred\u{7}\r\nnext\n");
        let text = plains(&doc).join("\n");
        assert!(!text.chars().any(char::is_control), "{text:?}");
        assert_eq!(text, "a[31mred next");
    }

    #[test]
    fn empty_reply_gives_no_lines() {
        assert_eq!(Doc::parse("").lines, []);
        assert_eq!(Doc::parse("  \n\n").lines, []);
    }

    #[test]
    fn real_reply_lines_are_in_source_order() {
        let doc = Doc::parse(include_str!("../tests/fixtures/payload-markdown.md"));
        assert!(doc.lines.len() > 10);
        let numbers: Vec<usize> = doc.lines.iter().map(|line| line.line).collect();
        assert!(numbers.windows(2).all(|pair| pair[0] <= pair[1]), "{numbers:?}");
        assert!(numbers.iter().all(|&line| line >= 1 && line <= doc.source_lines()));
        assert!(doc.lines.iter().all(|line| doc.source.get(line.source.clone()).is_some()));
    }

    #[test]
    fn exact_spans_map_each_char() {
        let doc = Doc::parse("We change the **login** page\n");
        let stops = doc.stops(0);
        let plain = doc.lines[0].plain();
        assert_eq!(stops.len(), plain.chars().count());
        for (stop, c) in stops.iter().zip(plain.chars()) {
            assert_eq!(doc.source[*stop..].chars().next(), Some(c), "stop {stop}");
        }
        let l = doc.source.find("login").expect("login");
        assert!(stops.contains(&l) && stops.contains(&(l + 1)));
        assert_eq!(doc.locate(l), (0, 14));
        assert_eq!(doc.char_end(l), l + 1);
    }

    #[test]
    fn inexact_span_has_one_stop() {
        let doc = Doc::parse("```\na\tb\n```\n");
        assert_eq!(plains(&doc), ["a    b"]);
        assert_eq!(doc.stops(0), [4]);
        assert_eq!(doc.locate(4), (0, 0));
        assert_eq!(doc.char_end(4), 7);
    }

    #[test]
    fn inline_math_shows_unicode() {
        let doc = Doc::parse("katak $\\rightarrow$ dibalik dan $O(1)$\n");
        assert_eq!(plains(&doc), ["katak → dibalik dan O(1)"]);
    }

    #[test]
    fn math_span_keeps_source_offsets() {
        let doc = Doc::parse("katak $\\rightarrow$ dibalik\n");
        let open = doc.source.find('$').expect("dollar");
        let close = doc.source.rfind('$').expect("dollar") + 1;
        assert!(doc.stops(0).contains(&open));
        assert_eq!(doc.stops(0).iter().filter(|s| (open..close).contains(s)).count(), 1);
        assert_eq!(doc.char_end(open), close);
    }

    #[test]
    fn money_stays_text() {
        let doc = Doc::parse("Harga $5 dan $10 lalu\n");
        assert_eq!(plains(&doc), ["Harga $5 dan $10 lalu"]);
        let doc = Doc::parse("kode `$a$` di sini\n");
        assert_eq!(plains(&doc), ["kode $a$ di sini"]);
    }

    #[test]
    fn display_math_in_a_paragraph_is_one_line() {
        let doc = Doc::parse("a $$ x\n= y $$ b\n");
        assert_eq!(plains(&doc), ["a x = y b"]);
    }

    #[test]
    fn math_in_a_table_cell_keeps_the_columns() {
        let doc = Doc::parse("| a | b |\n|---|---|\n| $\\to$ | x |\n| yy | z |\n");
        let lines = plains(&doc);
        assert!(lines.iter().any(|l| l.contains('→')), "{lines:?}");
        let widths: Vec<usize> = lines.iter().filter(|l| !l.is_empty()).map(|l| l.width()).collect();
        assert!(widths.windows(2).all(|w| w[0] == w[1]), "{lines:?}");
    }

    #[test]
    fn escaped_braces_stay_in_math() {
        assert_eq!(plains(&Doc::parse("$\\{x\\}$\n")), ["{x}"]);
        assert_eq!(plains(&Doc::parse("$\\{\\frac{a}{b}\\}$\n")), ["{fracab}"]);
        assert_eq!(plains(&Doc::parse("$x^{\\{n\\}}$\n")), ["x^{n}"]);
    }

    #[test]
    fn double_backslash_in_math_is_a_space() {
        assert_eq!(plains(&Doc::parse("$a\\\\b$\n")), ["a b"]);
        assert_eq!(plains(&Doc::parse("$a \\\\ b$\n")), ["a b"]);
    }

    #[test]
    fn nested_braces_in_math_go_away() {
        assert_eq!(plains(&Doc::parse("$x^{a_{i}}$\n")), ["x^a_i"]);
    }

    fn item_sources(doc: &Doc) -> Vec<&str> {
        doc.blocks
            .iter()
            .filter(|b| b.kind == BlockKind::ListItem)
            .map(|b| &doc.source[b.range.clone()])
            .collect()
    }

    #[test]
    fn list_item_range_covers_a_start_with_code() {
        let doc = Doc::parse("- `a` and b\n- c\n");
        assert_eq!(item_sources(&doc), ["`a` and b", "c"]);
    }

    #[test]
    fn list_item_range_covers_a_start_with_a_link() {
        let doc = Doc::parse("- [go](http://a.b) now\n- c\n");
        assert_eq!(item_sources(&doc), ["[go](http://a.b) now", "c"]);
    }

    #[test]
    fn list_item_range_covers_an_end_with_bold() {
        let doc = Doc::parse("- see **this**\n- c\n");
        assert_eq!(item_sources(&doc), ["see **this**", "c"]);
    }

    #[test]
    fn a_table_in_a_list_item_stays_in_the_item_range() {
        let doc = Doc::parse("- item\n\n  | a | b |\n  |---|---|\n  | 1 | 2 |\n\n- next\n");
        let items = item_sources(&doc);
        assert_eq!(items.len(), 2, "{items:?}");
        assert!(items[0].starts_with("item") && items[0].ends_with("| 1 | 2 |"), "{items:?}");
        assert_eq!(items[1], "next");
        for block in &doc.blocks {
            assert!(!doc.lines[block.lines.clone()].iter().any(DocLine::is_blank), "{block:?}");
        }
    }

    #[test]
    fn loose_ordered_list_keeps_blank_line() {
        let doc = Doc::parse("1. a\n\n2. b\n");
        assert_eq!(plains(&doc), ["1. a", "", "2. b"]);
        assert_eq!(item_sources(&doc), ["a", "b"]);
    }

    #[test]
    fn loose_task_list_keeps_blank_line() {
        let doc = Doc::parse("- [x] a\n\n- [ ] b\n");
        assert_eq!(plains(&doc), ["- [x] a", "", "- [ ] b"]);
        assert_eq!(item_sources(&doc), ["a", "b"]);
    }

    #[test]
    fn math_in_a_link_and_a_heading_works() {
        let doc = Doc::parse("# T $\\alpha$\n\n[go $\\to$ x](http://a.b)\n");
        let lines = plains(&doc);
        assert!(lines.iter().any(|l| l.contains("T α")), "{lines:?}");
        assert!(lines.iter().any(|l| l.contains("go → x")), "{lines:?}");
    }

    #[test]
    fn odd_math_never_panics() {
        for source in
            ["$$\n", "$$$$\n", "a $x\\$ b\n", "$\\$\n", "$a{b$\n", "$}{$\n", "$é\\ü{😀}$\n", "$$\n\n$$\n"]
        {
            let _ = Doc::parse(source);
        }
    }

    #[test]
    fn latex_text_maps_symbols_and_strips_markup() {
        assert_eq!(latex_text("\\rightarrow"), "→");
        assert_eq!(latex_text("a \\le b \\leq c"), "a ≤ b ≤ c");
        assert_eq!(latex_text("\\text{x}"), "x");
        assert_eq!(latex_text("\\foo"), "foo");
        assert_eq!(latex_text("n^2_i"), "n^2_i");
        assert_eq!(latex_text("\\toto"), "toto");
        assert_eq!(latex_text("a\\"), "a");
        assert_eq!(latex_text(""), "");
        assert_eq!(latex_text("{é}\\µ"), "éµ");
    }

    #[test]
    fn an_entity_is_one_stop_that_covers_the_entity() {
        let doc = Doc::parse("a &amp; b\n");
        assert_eq!(plains(&doc), ["a & b"]);
        let amp = doc.source.find("&amp;").expect("entity");
        assert!(doc.stops(0).contains(&amp));
        assert_eq!(doc.char_end(amp), amp + 5);
    }

    #[test]
    fn a_joined_glyph_is_one_stop() {
        let doc = Doc::parse("e\u{301}x 👩\u{200d}💻 y\n");
        let stops = doc.stops(0);
        let plain = doc.lines[0].plain();
        assert_eq!(stops.len(), 6, "{plain:?}: {stops:?}");
        assert_eq!(doc.char_end(0), "e\u{301}".len());
    }

    #[test]
    fn prefixes_have_no_stops() {
        let doc = Doc::parse("- item\n");
        assert_eq!(plains(&doc), ["- item"]);
        assert_eq!(doc.stops(0).len(), 4);
        assert_eq!(doc.locate(doc.stops(0)[0]), (0, 2));
    }

    #[test]
    fn inline_code_has_a_stop_for_each_char() {
        let doc = Doc::parse("a `code` b\n");
        let stops = doc.stops(0);
        for offset in [3, 4, 5, 6] {
            assert!(stops.contains(&offset), "{offset} missing in {stops:?}");
        }
    }

    fn kinds(doc: &Doc) -> Vec<BlockKind> {
        doc.blocks.iter().map(|block| block.kind).collect()
    }

    #[test]
    fn blocks_of_markdown() {
        use BlockKind::{Code, Heading, ListItem, Paragraph, Quote, Rule, Table};
        let doc = Doc::parse(
            "# T\n\npara one\nstill one\n\n- a\n  - b\n- c\n\n```\nx\n\ny\n```\n\n|h|\n|-|\n|v|\n\n> q\n\n---\n",
        );
        assert_eq!(kinds(&doc), [Heading, Paragraph, ListItem, ListItem, ListItem, Code, Table, Quote, Rule]);
        assert!(
            doc.blocks.windows(2).all(|pair| pair[0].range.end <= pair[1].range.start),
            "{:?}",
            doc.blocks
        );
        assert!(
            doc.blocks.windows(2).all(|pair| pair[0].lines.end <= pair[1].lines.start),
            "{:?}",
            doc.blocks
        );
    }

    #[test]
    fn list_item_has_its_own_text_only() {
        let doc = Doc::parse("- a\n  - b\n- c\n");
        assert_eq!(kinds(&doc), [BlockKind::ListItem; 3]);
        let text = |index: usize| &doc.source[doc.blocks[index].range.clone()];
        assert_eq!(text(0), "a");
        assert_eq!(text(1), "b");
        assert_eq!(text(2), "c");
        assert_eq!(doc.blocks[0].lines, 0..1);
        assert_eq!(doc.blocks[1].lines, 1..2);
    }

    #[test]
    fn code_fence_is_one_block() {
        let doc = Doc::parse("text\n\n```\nx\n\ny\n```\n");
        assert_eq!(kinds(&doc), [BlockKind::Paragraph, BlockKind::Code]);
        let code = &doc.blocks[1];
        assert_eq!(&doc.source[code.range.clone()], "```\nx\n\ny\n```");
        assert_eq!(plains(&doc)[code.lines.clone()], ["x", "", "y"]);
    }

    #[test]
    fn plain_blocks_split_on_blank_lines() {
        let doc = Doc::plain("a\nb\n\nc\n");
        assert_eq!(kinds(&doc), [BlockKind::Text; 2]);
        assert_eq!(doc.blocks[0].lines, 0..2);
        assert_eq!(doc.blocks[1].lines, 3..4);
        assert_eq!(&doc.source[doc.blocks[0].range.clone()], "a\nb");
        assert_eq!(&doc.source[doc.blocks[1].range.clone()], "c");
        assert_eq!(Doc::for_kind(DocKind::Plain, "a\n").blocks.len(), 1);
        assert_eq!(Doc::for_kind(DocKind::Markdown, "a\n").blocks.len(), 1);
    }

    #[test]
    fn every_line_with_source_is_in_one_block() {
        let doc = Doc::parse(include_str!("../tests/fixtures/payload-markdown.md"));
        for (index, line) in doc.lines.iter().enumerate() {
            let count = doc.blocks.iter().filter(|block| block.lines.contains(&index)).count();
            let expected = usize::from(!line.is_blank());
            assert_eq!(count, expected, "line {index} {:?} in {:?}", line.plain(), doc.blocks);
        }
    }

    #[test]
    fn a_nested_list_inside_a_quote_stays_in_the_quote() {
        let doc = Doc::parse("> q\n> - a\n>   - b\n\n- c\n  > d\n  > - e\n");
        assert_eq!(plains(&doc), ["│ q", "", "│ - a", "│   - b", "", "- c", "│   d", "│   - e"]);
        assert_eq!(kinds(&doc), [BlockKind::Quote, BlockKind::ListItem]);
        assert_eq!(doc.blocks[0].lines, 0..4, "the blank line inside the quote is in the quote");
        assert_eq!(doc.blocks[1].lines, 5..8);
    }

    #[test]
    fn item_text_after_a_nested_list_is_an_item_block() {
        let doc = Doc::parse("- a\n  - b\n\n  more\n- c\n");
        let lines = (0..doc.lines.len()).filter(|&index| !doc.lines[index].is_blank());
        for index in lines {
            assert_eq!(
                doc.blocks.iter().filter(|block| block.lines.contains(&index)).count(),
                1,
                "line {index}"
            );
        }
        assert!(doc.blocks.iter().all(|block| block.kind == BlockKind::ListItem), "{:?}", doc.blocks);
        assert!(
            doc.blocks.iter().any(|block| &doc.source[block.range.clone()] == "more"),
            "{:?}",
            doc.blocks
        );
    }

    #[test]
    fn block_near_falls_forward_then_back() {
        let doc = Doc::parse("- a\n\nb\n");
        assert_eq!(doc.blocks.len(), 2);
        assert_eq!(doc.block_at(0), None, "the list marker is in no block");
        assert_eq!(doc.block_near(0), Some(0), "before the first block");
        assert_eq!(doc.block_at(2), Some(0));
        assert_eq!(doc.block_near(2), Some(0));
        assert_eq!(doc.block_at(3), None);
        assert_eq!(doc.block_near(3), Some(1), "between two blocks");
        assert_eq!(doc.block_near(99), Some(1), "after the last block");
    }

    #[test]
    fn task_item_range_has_no_task_marker() {
        let doc = Doc::parse("- [ ] x\n- [x] done\n");
        assert_eq!(kinds(&doc), [BlockKind::ListItem; 2]);
        assert_eq!(&doc.source[doc.blocks[0].range.clone()], "x");
        assert_eq!(&doc.source[doc.blocks[1].range.clone()], "done");
    }

    #[test]
    fn loose_task_item_range_has_no_task_marker() {
        let doc = Doc::parse("- [ ] x\n\n- [x] **done**\n");
        assert_eq!(kinds(&doc), [BlockKind::ListItem; 2]);
        assert_eq!(&doc.source[doc.blocks[0].range.clone()], "x");
        assert_eq!(&doc.source[doc.blocks[1].range.clone()], "**done**");
    }

    #[test]
    fn list_item_range_includes_leading_bold() {
        let doc = Doc::parse("- **Bold** and **more**.\n");
        assert_eq!(&doc.source[doc.blocks[0].range.clone()], "**Bold** and **more**.");
    }

    #[test]
    fn list_item_range_includes_leading_emphasis() {
        let doc = Doc::parse("- *a*\n");
        assert_eq!(&doc.source[doc.blocks[0].range.clone()], "*a*");
    }

    #[test]
    fn list_item_with_heading_and_fence_is_whole() {
        let doc = Doc::parse(
            "1. **Satu** x\n\n   ### 3. Contoh\n\n   **Python:**\n   ```python\n   x=1\n   ```\n\ntail\n",
        );
        assert_eq!(kinds(&doc), [BlockKind::ListItem, BlockKind::Paragraph]);
        let text = &doc.source[doc.blocks[0].range.clone()];
        assert!(text.starts_with("**Satu**"), "{text:?}");
        assert!(text.ends_with("```"), "{text:?}");
        assert!(text.contains("### 3. Contoh"), "{text:?}");
        assert!(text.contains("```python\n   x=1\n   ```"), "{text:?}");
    }

    #[test]
    fn a_whitespace_line_splits_plain_blocks() {
        let doc = Doc::plain("a\n  \nb\n\t\n");
        assert_eq!(kinds(&doc), [BlockKind::Text; 2]);
        assert_eq!(doc.blocks[0].lines, 0..1);
        assert_eq!(doc.blocks[1].lines, 2..3);
        assert_eq!(Doc::plain("  \n").blocks, []);
    }

    #[test]
    fn empty_doc_has_no_blocks() {
        assert_eq!(Doc::parse("").blocks, []);
        assert_eq!(Doc::parse("  \n\n").blocks, []);
        assert_eq!(Doc::plain("").blocks, []);
        assert_eq!(Doc::plain("\n\n").blocks, []);
        assert_eq!(Doc::parse("").block_near(0), None);
    }

    #[test]
    fn source_line_of_offset() {
        let doc = Doc::parse("a\nb\n\nc\n");
        assert_eq!(doc.line_of(0), 1);
        assert_eq!(doc.line_of(2), 2);
        assert_eq!(doc.line_of(5), 4);
    }
}
