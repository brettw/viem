//! Logical paragraph ownership shared by keyboard actions and source edits.
//! Inline markup and caret affinity do not create additional block boundaries.
use super::{Block, Document, DocumentError};
use std::ops::Range;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum InsertionKind {
    Inline,
    HardBreak,
    Split,
    Block,
    Prefix,
}

impl Document {
    /// The parser places the body after the container and heading markers,
    /// before any inline syntax. Empty paragraphs have a source seed instead
    /// of a first contributor, which may be after all their invisible tags.
    pub(super) fn markdown_body_start(&self, block: &Block) -> Result<usize, DocumentError> {
        let first = self.projection().paragraph_source_extent(block)
            .ok_or(DocumentError::AmbiguousProjection)?.start;
        let Some(syntax) = &block.syntax else { return Ok(first) };
        if let Some(offset) = syntax.empty_start {
            let (_, line) = self.physical_line_ranges(self.physical_line_index_at_source(first)?)?;
            return line.start.checked_add(offset).filter(|point| *point <= line.end)
                .ok_or(DocumentError::AmbiguousProjection);
        }
        first.checked_sub(syntax.leading).ok_or(DocumentError::AmbiguousProjection)
    }

    /// Read just the structural prefix, without consuming a BOM or any
    /// inline opener at the first visible character.
    pub(super) fn markdown_body_prefix(&self, block: &Block) -> Result<super::encoding::DecodedText, DocumentError> {
        let body = self.markdown_body_start(block)?;
        let row = &self.state().source_hard_lines;
        let line = row.line_at_offset(body).and_then(|index| row.get(index))
            .ok_or(DocumentError::AmbiguousProjection)?;
        let start = line.start.max(self.projection().source_content_start());
        let bytes = self.source_bytes_in(start..body)?;
        self.encoding().decode_region(&bytes, start)
    }

    /// Inline input follows affinity. Structural syntax at the start of a
    /// paragraph goes outside its delimiters, still inside the container.
    /// Opening a whole block also precedes the retained heading marker.
    pub(super) fn insertion_site(
        &self, block: &Block, at: usize, affinity: super::BoundaryAffinity, kind: InsertionKind,
    ) -> Result<usize, DocumentError> {
        use InsertionKind::*;
        if at < block.range.start || at > block.range.end { return Err(DocumentError::AmbiguousProjection); }
        if kind == Inline {
            return super::source_edit::document_insertion_point(self, at, Some(affinity))?
                .ok_or(DocumentError::AmbiguousProjection);
        }
        if block.range.is_empty() || at == block.range.start && kind != HardBreak
            && !block.markdown_html && !block.style.is_code_block()
            && self.projection().table_cell_at(at).is_none()
        {
            let body = self.markdown_body_start(block)?;
            if kind == Block {
                return body.checked_sub(block.syntax.as_ref().map_or(0, |s| s.heading_prefix))
                    .ok_or(DocumentError::AmbiguousProjection);
            }
            return Ok(body);
        }
        let downstream = at == block.range.start
            || affinity == super::BoundaryAffinity::Downstream
                && (at < block.range.end || kind == Block && block.heading_level().is_some());
        self.projection().source_insertion_point(at, downstream)
            .ok_or(DocumentError::AmbiguousProjection)
    }

    /// A visible body can end before the physical line's retained inline
    /// markup. Block syntax cannot consume those bytes or make them literal.
    pub(super) fn markdown_inline_suffix(&self, at: usize) -> Result<Option<Range<usize>>, DocumentError> {
        let (_, line) = self.physical_line_ranges(self.physical_line_index_at_source(at)?)?;
        let opener = self.encoding().encode_fragment("<")?;
        if at + opener.len() > line.end
            || self.source_bytes_in(at..at + opener.len())? != opener {
            return Ok(None);
        }
        // A visible comment, autolink or break can also begin with "<".
        // Only an entirely concealed gap is retained inline furniture.
        let suffix = at..line.end;
        Ok(self.projection().hidden_inline_position(&suffix).map(|_| suffix))
    }

    /// Deleting the final unterminated row also removes its preceding break.
    /// Keep this separate from the requested rows: that supporting boundary
    /// does not select the preceding paragraph, especially an empty owner.
    pub(super) fn line_deletion_text_range(&self, range: Range<usize>) -> Range<usize> {
        let lines = self.hard_line_snapshot();
        if range.end != lines.text_length() || range.start == 0 { return range; }
        if !range.is_empty() && lines.previous_grapheme_boundary(range.end)
            .and_then(|at| lines.line_at_offset(at).ok())
            .and_then(|line| line.separator_range())
            .is_some_and(|separator| separator.end == range.end) { return range; }
        let Some(previous) = lines.line_at_offset(range.start).ok()
            .filter(|line| line.content_range().start == range.start)
            .and_then(|line| line.index().checked_sub(1)).and_then(|index| lines.line(index))
            else { return range; };
        previous.separator_range().map_or(range.clone(), |separator| separator.start..range.end)
    }

    /// The semantic paragraph owning a current formatted boundary. Internal
    /// hard breaks and soft wrapping do not split this range.
    pub fn paragraph_range_at(&self, at: usize) -> Result<Range<usize>, DocumentError> {
        Ok(paragraph_at(self, at)?.map_or(at..at, |block| block.range))
    }

    /// The content of each hard line `range` touches, when every one of them
    /// is literal code in Markdown Preview (fenced, indented or front matter).
    /// Shifts there edit leading whitespace as in Code; anything else is
    /// structural context for the formatting actions.
    pub(crate) fn preview_code_lines(&self, range: &Range<usize>) -> Result<Option<Vec<Range<usize>>>, DocumentError> {
        if !self.format().is_markdown() {
            return Ok(None);
        }
        let lines = self.hard_line_snapshot();
        let first = lines.line_at_offset(range.start).map_err(|_| DocumentError::AmbiguousProjection)?.index();
        let last_offset = if range.is_empty() { range.start } else {
            lines.previous_grapheme_boundary(range.end).unwrap_or(range.start).max(range.start)
        };
        let last = lines.line_at_offset(last_offset).map_err(|_| DocumentError::AmbiguousProjection)?.index();
        let mut code = Vec::with_capacity(last + 1 - first);
        for index in first..=last {
            let content = lines.line(index).ok_or(DocumentError::AmbiguousProjection)?.content_range();
            let Some(block) = paragraph_at(self, content.start)? else { return Ok(None); };
            if !is_code_paragraph(self, &block)? { return Ok(None); }
            code.push(content);
        }
        Ok(Some(code))
    }

    /// Literal shift edits for Preview code lines: each nonempty line's
    /// leading whitespace is rewritten to `shifted(old columns)` columns,
    /// exactly as a Code view shifts its source lines.
    pub(crate) fn preview_code_shift_edits(
        &self,
        lines: &[Range<usize>],
        options: super::IndentationOptions,
        shifted: impl Fn(usize) -> Option<usize>,
    ) -> Result<Vec<super::TextEdit>, DocumentError> {
        let snapshot = self.hard_line_snapshot();
        let mut edits = Vec::new();
        for line in lines {
            if line.is_empty() {
                continue;
            }
            let text = snapshot.slice_utf8(line.clone()).map_err(DocumentError::FormattedTextStorage)?;
            let prefix = super::leading_whitespace_len(&text);
            let columns = shifted(options.columns(&text[..prefix])).ok_or(DocumentError::UnsupportedFormatting)?;
            let replacement = options.try_whitespace(0, columns).map_err(|_| DocumentError::UnsupportedFormatting)?;
            if replacement != text[..prefix] {
                edits.push(super::TextEdit::new(line.start..line.start + prefix, replacement));
            }
        }
        Ok(edits)
    }

    /// Toolbar availability for Preview code lines: indent needs a nonempty
    /// line and unindent a line with leading whitespace.
    fn preview_code_shift_capabilities(&self, lines: &[Range<usize>]) -> (bool, bool) {
        let snapshot = self.hard_line_snapshot();
        let first = |line: &Range<usize>| snapshot.slice_utf8(line.start..line.end.min(line.start + 1)).ok();
        (lines.iter().any(|line| !line.is_empty()),
            lines.iter().any(|line| first(line).is_some_and(|text| text.starts_with([' ', '\t']))))
    }

    /// The authored language of the Preview code block owning `at`, when `at`
    /// is on a code line. `Some(None)` is code without a language. Front
    /// matter is YAML.
    pub(crate) fn preview_code_language(&self, at: usize) -> Option<Option<String>> {
        if !self.format().is_markdown() {
            return None;
        }
        let block = paragraph_at(self, at).ok().flatten()?;
        if !is_code_paragraph(self, &block).ok()? {
            return None;
        }
        Some(if block.is_front_matter() { Some("yaml".into()) }
            else { block.code_language.clone().filter(|language| !language.is_empty()) })
    }

    /// Length of the Markdown container markup (quote markers, list
    /// indentation and markers) that begins a physical source line.
    pub(crate) fn markdown_container_prefix_len(&self, line: &str) -> usize {
        if self.format().is_markdown() { super::markdown_quotes::container_prefix(line) } else { 0 }
    }

    /// Start of the code block owning `at`, and whether it is fenced. Front
    /// matter and passive HTML are neither indented nor fenced code here.
    pub(crate) fn preview_code_block_kind(&self, at: usize) -> Option<(usize, bool)> {
        if !self.format().is_markdown() {
            return None;
        }
        let block = paragraph_at(self, at).ok().flatten()?;
        if !block.style.is_code_block() || block.is_front_matter() || block.markdown_html {
            return None;
        }
        let fenced = super::markdown_code::fenced_source(self, &block).ok()?.is_some();
        Some((block.range.start, fenced))
    }

    /// Record that the empty paragraph at `at` is held open by a placeholder
    /// the current edit generated, so the next typed text may replace it.
    pub(crate) fn note_generated_placeholder(&mut self, at: usize) {
        self.generated_placeholder = super::markdown_quotes::placeholder_source_range(self, at).ok().flatten()
            .map(|range| (self.revision(), range));
    }

    pub(super) fn is_generated_placeholder(&self, range: &Range<usize>) -> bool {
        self.generated_placeholder.as_ref().is_some_and(|(revision, generated)|
            *revision == self.revision() && generated == range)
    }

    pub(crate) fn preview_code_capabilities(&self, range: &Range<usize>) -> Option<(bool, bool)> {
        self.preview_code_lines(range).ok().flatten().map(|lines| self.preview_code_shift_capabilities(&lines))
    }
}

pub(super) fn paragraph_at(document: &Document, at: usize) -> Result<Option<Block>, DocumentError> {
    document.text_point(at)?;
    Ok(document
        .projection()
        .blocks_for_region(&(at..at))
        .into_iter()
        .filter(|block| block.range.start <= at && at <= block.range.end)
        .max_by_key(|block| block.range.start))
}

/// Code is structural context, including a fence nested in a quote or item;
/// its current named paragraph assignment alone does not identify that context.
pub(super) fn is_code_paragraph(document: &Document, block: &Block) -> Result<bool, DocumentError> {
    if block.style.is_code_block() {
        return Ok(true);
    }
    match document.format() {
        format if format.is_markdown() => super::markdown_quotes::is_fenced_block(document, block),

        _ => Ok(false),
    }
}

/// Removing any separator joins its two paragraphs. The paragraph at the
/// selection's beginning owns the result, including when all its text is cut.
pub(super) fn merged_paragraphs(document: &Document, range: &Range<usize>) -> Vec<Block> {
    if range.is_empty() {
        return Vec::new();
    }
    let blocks = document.projection().blocks_for_region(range);
    let crosses = blocks.windows(2).any(|pair| {
        range.start <= pair[0].range.end
            && pair[0].range.end < range.end
            && pair[0].range.end < pair[1].range.start
    });
    if !crosses {
        return Vec::new();
    }
    blocks
        .into_iter()
        .filter(|block| block.range.end >= range.start && block.range.start <= range.end)
        .collect()
}
