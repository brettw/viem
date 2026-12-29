//! Owned clipboard fragments. Source remains the authority; importing a private
//! payload reparses and verifies it before any destination transaction commits.
use super::*;
use crate::document::{MarkdownTableCell, MAX_HTML_TABLE_SLOTS};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::Arc;

/// A versioned, immutable portable clipboard representation. Keeping the wire
/// image immutable makes register cloning cheap and avoids retaining a source
/// document or snapshot on a system clipboard.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ClipboardFragment(Arc<str>);

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Export {
    schema_version: u32,
    plain_text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    image_plain_text: Option<String>,
    hard_breaks: Vec<usize>,
    register_kind: u32,
    is_rich: bool,
    source_text: String,
    source_bytes: Vec<u8>,
    source_format: u32,
    encoding: u32,
    file_format: u32,
    source_plain_text: String,
    // Older payloads lack this proof and stay on the source-preserving path.
    #[serde(default = "source_semantics_required")]
    requires_source_semantics: bool,
    #[serde(default)]
    inline_source_bytes: Vec<u8>,
    #[serde(default)]
    embedded_source_bytes: Vec<u8>,
    character_runs: Vec<Value>,
    /// Source-authored inline appearance, independent of the paragraph theme.
    /// Characterwise Markdown paste inherits the destination paragraph.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    inline_character_runs: Option<Vec<Value>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    inline_links: Vec<(usize, usize, String, String)>,
    paragraph_runs: Vec<Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    source_segments: Vec<SourceSegment>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    table_cells: Vec<Vec<Export>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    table_cell: Option<CellGeometry>,
}

/// Authored origins only. Covered slots and holes have an empty field and
/// no origin. Source offsets and live cell identities never cross the wire.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct CellGeometry {
    rows: usize,
    columns: usize,
    header: bool,
    nested: bool,
}

fn source_semantics_required() -> bool {
    true
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct SourceSegment {
    start: usize,
    end: usize,
    row: usize,
    fragment: Export,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TableClipboardCell {
    pub text: String,
    pub fragment: ClipboardFragment,
}

/// Cells of tab-separated text, as spreadsheets put on the clipboard. Rows end
/// at line breaks, cells at tabs, and a quoted field may hold either with `""`
/// for a quote (the spelling `tabular_text` writes). Only text with a tab is
/// tabular; short rows are padded so the matrix is rectangular.
pub fn tabular_table_cells(text: &str) -> Option<Vec<Vec<TableClipboardCell>>> {
    if !text.contains('\t') {
        return None;
    }
    let text = text
        .strip_suffix("\r\n")
        .or_else(|| text.strip_suffix(['\n', '\r']))
        .unwrap_or(text);
    let mut rows = vec![Vec::new()];
    let mut cell = String::new();
    let mut chars = text.chars().peekable();
    let mut at_start = true;
    while let Some(ch) = chars.next() {
        match ch {
            '"' if at_start => {
                while let Some(ch) = chars.next() {
                    if ch == '"' {
                        if chars.peek() == Some(&'"') {
                            chars.next();
                            cell.push('"');
                        } else {
                            break;
                        }
                    } else {
                        cell.push(ch);
                    }
                }
                at_start = false;
            }
            '\t' => {
                rows.last_mut()?.push(std::mem::take(&mut cell));
                at_start = true;
            }
            '\r' | '\n' => {
                if ch == '\r' && chars.peek() == Some(&'\n') {
                    chars.next();
                }
                rows.last_mut()?.push(std::mem::take(&mut cell));
                rows.push(Vec::new());
                at_start = true;
            }
            _ => {
                cell.push(ch);
                at_start = false;
            }
        }
    }
    rows.last_mut()?.push(cell);
    let width = rows.iter().map(Vec::len).max()?;
    Some(
        rows.into_iter()
            .map(|row| {
                let mut row = row
                    .into_iter()
                    .map(|text| TableClipboardCell {
                        text: text.replace("\r\n", "\n").replace('\r', "\n"),
                        fragment: ClipboardFragment::plain(),
                    })
                    .collect::<Vec<_>>();
                row.resize_with(width, || TableClipboardCell {
                    text: String::new(),
                    fragment: ClipboardFragment::plain(),
                });
                row
            })
            .collect(),
    )
}

pub(super) fn tabular_text(cells: &[Vec<String>]) -> String {
    cells
        .iter()
        .map(|row| {
            row.iter()
                .map(|cell| {
                    if cell.contains(['\t', '\n', '"']) {
                        format!("\"{}\"", cell.replace('"', "\"\""))
                    } else {
                        cell.clone()
                    }
                })
                .collect::<Vec<_>>()
                .join("\t")
        })
        .collect::<Vec<_>>()
        .join("\n")
}
impl ClipboardFragment {
    /// A fragment that carries no rich data; its text is inserted literally.
    pub(crate) fn plain() -> Self {
        Self(Arc::from(""))
    }
    pub(crate) fn is_plain(&self) -> bool {
        self.0.is_empty()
    }
    pub(crate) fn has_complex_table(&self) -> bool {
        serde_json::from_str::<Export>(self.json()).is_ok_and(|export| {
            export.table_cells.iter().flatten().any(|cell| {
                cell.table_cell
                    .as_ref()
                    .is_some_and(|g| g.rows > 1 || g.columns > 1 || g.nested)
            })
        })
    }

    pub fn table_cells(&self) -> Option<Vec<Vec<TableClipboardCell>>> {
        let export: Export = serde_json::from_str(self.json()).ok()?;
        if export.table_cells.is_empty() {
            return None;
        }
        Some(
            export
                .table_cells
                .into_iter()
                .map(|row| {
                    row.into_iter()
                        .map(|cell| TableClipboardCell {
                            text: cell.plain_text.clone(),
                            fragment: ClipboardFragment(Arc::from(
                                serde_json::to_string(&cell).expect("validated cell"),
                            )),
                        })
                        .collect()
                })
                .collect(),
        )
    }

    pub fn json(&self) -> &str {
        &self.0
    }

    pub(crate) fn image_plain_text(&self) -> Option<String> {
        let value: Export = serde_json::from_str(self.json()).expect("authored clipboard fragment");
        value.image_plain_text
    }

    pub(crate) fn source_mode_text(&self) -> Option<String> {
        let value: Export = serde_json::from_str(self.json()).expect("authored clipboard fragment");
        (!value.is_rich).then_some(value.source_text)
    }

    /// Decode external HTML into the shared passive fragment model. Only its
    /// normalized text and resolved formatting cross the clipboard boundary;
    /// HTML never becomes an editable document format.
    pub fn from_html_utf8(bytes: &[u8]) -> Result<(Self, String), DocumentError> {
        if bytes.len() > 64 * 1024 * 1024 {
            return Err(DocumentError::UnsupportedFormatting);
        }
        let decoded = super::super::Encoding::Utf8.decode(bytes)?;
        let input = super::super::line_endings::normalize(&decoded, FileFormat::Unix);
        let projection =
            super::super::html::project_fragment(&input, Revision(0), decoded.bom_len, bytes.len());
        let text = projection.scan_text().into_owned();
        let range = 0..text.len();
        let (character_runs, paragraph_runs) = style_runs(&projection, &range)?;
        let export = Export {
            schema_version: 1,
            plain_text: text.clone(),
            image_plain_text: None,
            source_plain_text: text.clone(),
            requires_source_semantics: true,
            hard_breaks: projection.hard_breaks_for_region(&range),
            register_kind: 1,
            is_rich: true,
            source_text: text.clone(),
            source_bytes: text.as_bytes().to_vec(),
            source_format: 1,
            encoding: 1,
            file_format: 1,
            inline_source_bytes: Vec::new(),
            embedded_source_bytes: Vec::new(),
            character_runs,
            inline_character_runs: None,
            inline_links: Vec::new(),
            paragraph_runs,
            source_segments: Vec::new(),
            table_cells: Vec::new(),
            table_cell: None,
        };
        let json =
            serde_json::to_string(&export).map_err(|_| DocumentError::UnsupportedFormatting)?;
        Ok((Self(Arc::from(json)), text))
    }

    pub fn from_json(json: &str, plain_text: &str) -> Result<Self, DocumentError> {
        // A pasteboard is external input, not a trusted in-process register.
        if json.len() > 64 * 1024 * 1024 {
            return Err(DocumentError::UnsupportedFormatting);
        }
        let value: Export =
            serde_json::from_str(json).map_err(|_| DocumentError::UnsupportedFormatting)?;
        if value.schema_version != 1
            || (value.plain_text != plain_text
                && value.image_plain_text.as_deref() != Some(plain_text))
            || !matches!(value.register_kind, 1..=3)
            || value.source_plain_text != value.plain_text
                && !(value.register_kind == 2
                    && value.plain_text == format!("{}\n", value.source_plain_text))
        {
            return Err(DocumentError::UnsupportedFormatting);
        }
        if let Some(fallback) = &value.image_plain_text {
            let (format, encoding, file_format) = value.pipeline()?;
            let document = Document::from_bytes_with_file_format(
                value.source_bytes.clone(),
                encoding,
                format,
                file_format,
            )?;
            if !document
                .projection()
                .text_tree()
                .content_eq_str(&value.source_plain_text)
            {
                return Err(DocumentError::UnsupportedFormatting);
            }
            let mut expected = document
                .image_plain_text_for_range(0..document.text_len())?
                .ok_or(DocumentError::UnsupportedFormatting)?;
            if value.register_kind == 2
                && value.plain_text == format!("{}\n", value.source_plain_text)
            {
                expected.push('\n');
            }
            if &expected != fallback {
                return Err(DocumentError::UnsupportedFormatting);
            }
        }
        let plain_text = &value.plain_text;
        if !value.table_cells.is_empty() {
            let columns = value.table_cells[0].len();
            if columns == 0
                || columns.saturating_mul(value.table_cells.len()) > MAX_HTML_TABLE_SLOTS
                || value.table_cells.iter().any(|row| row.len() != columns)
            {
                return Err(DocumentError::UnsupportedFormatting);
            }
            let mut matrix = Vec::new();
            let mut covered = vec![0; columns];
            for (r, row) in value.table_cells.iter().enumerate() {
                let mut texts = Vec::new();
                for (c, cell) in row.iter().enumerate() {
                    if let Some(g) = &cell.table_cell {
                        if g.rows == 0
                            || g.columns == 0
                            || g.rows > value.table_cells.len() - r
                            || g.columns > columns - c
                            || covered[c..c + g.columns].iter().any(|end| *end > r)
                        {
                            return Err(DocumentError::UnsupportedFormatting);
                        }
                        covered[c..c + g.columns].fill(r + g.rows);
                    } else if covered[c] > r && !cell.plain_text.is_empty() {
                        return Err(DocumentError::UnsupportedFormatting);
                    }
                    if !cell.table_cells.is_empty() {
                        return Err(DocumentError::UnsupportedFormatting);
                    }
                    let json = serde_json::to_string(cell)
                        .map_err(|_| DocumentError::UnsupportedFormatting)?;
                    Self::from_json(&json, &cell.plain_text)?;
                    texts.push(cell.plain_text.clone());
                }
                matrix.push(texts);
            }
            if tabular_text(&matrix) != value.plain_text {
                return Err(DocumentError::UnsupportedFormatting);
            }
        }
        let mut last = None;
        for &offset in &value.hard_breaks {
            if value.plain_text.as_bytes().get(offset) != Some(&b'\n')
                || last.is_some_and(|last| last >= offset)
            {
                return Err(DocumentError::UnsupportedFormatting);
            }
            last = Some(offset);
        }
        if value.register_kind == 3 && !value.hard_breaks.is_empty() {
            return Err(DocumentError::UnsupportedFormatting);
        }
        for run in value
            .character_runs
            .iter()
            .chain(&value.paragraph_runs)
            .chain(value.inline_character_runs.iter().flatten())
        {
            let start = run["start"]
                .as_u64()
                .and_then(|v| usize::try_from(v).ok())
                .ok_or(DocumentError::UnsupportedFormatting)?;
            let end = run["end"]
                .as_u64()
                .and_then(|v| usize::try_from(v).ok())
                .ok_or(DocumentError::UnsupportedFormatting)?;
            if start > end
                || end > plain_text.len()
                || !plain_text.is_char_boundary(start)
                || !plain_text.is_char_boundary(end)
            {
                return Err(DocumentError::UnsupportedFormatting);
            }
        }
        for (start, end, _, _) in &value.inline_links {
            if start >= end
                || *end > value.source_plain_text.len()
                || !value.source_plain_text.is_char_boundary(*start)
                || !value.source_plain_text.is_char_boundary(*end)
            {
                return Err(DocumentError::UnsupportedFormatting);
            }
        }
        let (_, encoding, _) = value.pipeline()?;
        if encoding.decode(&value.source_bytes)?.text != value.source_text {
            return Err(DocumentError::UnsupportedFormatting);
        }
        let mut previous = None;
        for segment in &value.source_segments {
            if value.register_kind != 3
                || segment.start > segment.end
                || plain_text.get(segment.start..segment.end) != Some(&segment.fragment.plain_text)
                || !segment.fragment.source_segments.is_empty()
                || segment.fragment.pipeline()? != value.pipeline()?
                || previous.is_some_and(|(row, end)| row > segment.row || end > segment.start)
                || encoding.decode(&segment.fragment.source_bytes)?.text
                    != segment.fragment.source_text
            {
                return Err(DocumentError::UnsupportedFormatting);
            }
            previous = Some((segment.row, segment.end));
        }
        Ok(Self(Arc::from(json)))
    }

    /// Whether this value follows a source-preserving or normalized formatted paste path.
    /// Candidate verification can still reject unsupported imported syntax.
    pub fn can_insert_rich_source(&self, format: Format, text: &str) -> bool {
        serde_json::from_str::<Export>(self.json())
            .is_ok_and(|export| export.can_insert_rich_source(format, text))
    }

    /// Transform only the fragment's prose and retain its source and resolved
    /// style image. Clipboard/register values remain immutable.
    pub fn transform_quotes(
        &self,
        previous: Option<char>,
        mut quote: impl FnMut(char, Option<char>) -> char,
    ) -> Result<(String, Self), DocumentError> {
        let original: Export =
            serde_json::from_str(self.json()).map_err(|_| DocumentError::UnsupportedFormatting)?;
        if !original.plain_text.contains(['\'', '"']) {
            return Ok((original.plain_text, self.clone()));
        }
        let (format, encoding, file_format) = original.pipeline()?;
        let mut document = Document::from_bytes_with_file_format(
            original.source_bytes.clone(),
            encoding,
            format,
            file_format,
        )?;
        if !original.source_segments.is_empty()
            || !document
                .projection()
                .text_tree()
                .content_eq_str(&original.source_plain_text)
        {
            return Err(DocumentError::UnsupportedFormatting);
        }
        let (text, edits) = super::input_context::rewrite_quotes(
            &original.source_plain_text,
            previous,
            |at, _| document.quote_context(at, BoundaryAffinity::Downstream),
            &mut quote,
        )?;
        if edits.is_empty() {
            return Ok((original.plain_text, self.clone()));
        }
        let mapped = original
            .source_plain_text
            .char_indices()
            .map(|(at, _)| at)
            .chain(std::iter::once(original.source_plain_text.len()))
            .zip(
                text.char_indices()
                    .map(|(at, _)| at)
                    .chain(std::iter::once(text.len())),
            )
            .collect::<BTreeMap<_, _>>();
        document.apply_edits(edits)?;
        let fragment = document.clipboard_fragment(0..document.text_len())?;
        let mut transformed: Export = serde_json::from_str(fragment.json())
            .map_err(|_| DocumentError::UnsupportedFormatting)?;
        // Configuration-only typography need not occur in copied source.
        // Retain the original resolved runs while rebasing their text extents.
        let remap_runs = |runs: Vec<Value>| -> Result<Vec<Value>, DocumentError> {
            runs.into_iter()
                .map(|mut run| {
                    for key in ["start", "end"] {
                        let at = run[key]
                            .as_u64()
                            .and_then(|at| usize::try_from(at).ok())
                            .ok_or(DocumentError::UnsupportedFormatting)?;
                        run[key] = json!(mapped
                            .get(&at)
                            .ok_or(DocumentError::UnsupportedFormatting)?);
                    }
                    Ok(run)
                })
                .collect()
        };
        transformed.character_runs = remap_runs(original.character_runs)?;
        transformed.inline_character_runs =
            original.inline_character_runs.map(remap_runs).transpose()?;
        transformed.paragraph_runs = remap_runs(original.paragraph_runs)?;
        transformed.hard_breaks = original
            .hard_breaks
            .iter()
            .copied()
            .filter(|&at| at < original.source_plain_text.len())
            .map(|at| {
                mapped
                    .get(&at)
                    .copied()
                    .ok_or(DocumentError::UnsupportedFormatting)
            })
            .collect::<Result<_, _>>()?;
        transformed.register_kind = original.register_kind;
        transformed.is_rich = original.is_rich;
        let appended_line_break = original.register_kind == 2
            && original.plain_text == format!("{}\n", original.source_plain_text);
        if original.plain_text == original.source_plain_text || appended_line_break {
            // Literal yanks use normalized visible text even when the
            // fragment's persisted source retains CRLF or CR spelling.
            transformed.plain_text = transformed.source_plain_text.clone();
        }
        if appended_line_break {
            transformed.hard_breaks.push(transformed.plain_text.len());
            transformed.plain_text.push('\n');
        }
        let text = transformed.plain_text.clone();
        Ok((
            text,
            Self(Arc::from(
                serde_json::to_string(&transformed)
                    .map_err(|_| DocumentError::UnsupportedFormatting)?,
            )),
        ))
    }

    pub(crate) fn register_parts(&self) -> (String, u32, Vec<usize>) {
        let value: Export =
            serde_json::from_str(self.json()).expect("validated clipboard fragment");
        (value.plain_text, value.register_kind, value.hard_breaks)
    }

    pub(crate) fn as_seen(&self) -> Self {
        let mut value: Export =
            serde_json::from_str(self.json()).expect("authored clipboard fragment");
        if value.plain_text == format!("{}\n", value.source_plain_text) {
            if let Some(fallback) = &mut value.image_plain_text {
                fallback.pop();
            }
        }
        value.plain_text = value.source_plain_text.clone();
        if value.register_kind == 2 {
            // A linewise put carries paragraph appearance even after its
            // transport-only final newline has been removed.
            value.inline_character_runs = None;
        }
        if value.register_kind != 3 {
            value.register_kind = 1;
        }
        value
            .hard_breaks
            .retain(|offset| *offset < value.plain_text.len());
        Self(Arc::from(
            serde_json::to_string(&value).expect("finite clipboard properties"),
        ))
    }

    pub(crate) fn with_register(&self, text: &str, kind: u32, breaks: &[usize]) -> Self {
        let mut value: Export =
            serde_json::from_str(self.json()).expect("authored clipboard fragment");
        if text == format!("{}\n", value.plain_text) {
            if let Some(fallback) = &mut value.image_plain_text {
                fallback.push('\n');
            }
        } else if text != value.plain_text {
            value.image_plain_text = None;
        }
        value.plain_text = text.to_owned();
        value.register_kind = kind;
        value.hard_breaks = breaks.to_vec();
        Self(Arc::from(
            serde_json::to_string(&value).expect("finite clipboard properties"),
        ))
    }
}

impl Export {
    fn can_insert_rich_source(&self, format: Format, text: &str) -> bool {
        self.is_rich
            && format.is_markdown()
            && self
                .pipeline()
                .is_ok_and(|(source, _, _)| source == format || source == Format::PlainText)
            && text == self.source_plain_text
            && self.source_segments.is_empty()
    }

    fn pipeline(&self) -> Result<(Format, super::super::Encoding, FileFormat), DocumentError> {
        let format = match self.source_format {
            1 => Format::PlainText,
            2 => Format::Markdown,
            7 => Format::Code,
            _ => return Err(DocumentError::UnsupportedFormatting),
        };
        let encoding = match self.encoding {
            1 => super::super::Encoding::Utf8,
            2 => super::super::Encoding::Latin1,
            3 => super::super::Encoding::Utf16Le,
            4 => super::super::Encoding::Utf16Be,
            _ => return Err(DocumentError::UnsupportedFormatting),
        };
        let file_format = match self.file_format {
            1 => FileFormat::Unix,
            2 => FileFormat::Dos,
            3 => FileFormat::Mac,
            _ => return Err(DocumentError::UnsupportedFormatting),
        };
        Ok((format, encoding, file_format))
    }
}

impl Document {
    /// Export a legal range in this exact document snapshot. No document state,
    /// cursor, register, revision, or history is changed by this read.
    pub fn clipboard_fragment(
        &self,
        range: Range<usize>,
    ) -> Result<ClipboardFragment, DocumentError> {
        self.validate_range(&range)?;
        let captured = self
            .hard_line_snapshot()
            .capture(range.clone())
            .map_err(|_| DocumentError::AmbiguousProjection)?;
        let is_rich = self.format().is_markdown();
        let mut incomplete_source = false;
        // Only a whole-document selection copies the whole source; a part
        // reads and interprets just the source lines around it.
        let source_bytes = if range == (0..self.projection().text_tree().byte_len()) {
            clipboard_whole_source(self)?
        } else if range.is_empty() {
            Vec::new()
        } else {
            selected_source(self, &range, true).unwrap_or_else(|_| {
                incomplete_source = true;
                Vec::new()
            })
        };
        let source_text = self.encoding().decode(&source_bytes)?.text;
        let inline_source_bytes = if is_rich {
            selected_source(self, &range, false).unwrap_or_else(|_| {
                incomplete_source = true;
                Vec::new()
            })
        } else {
            Vec::new()
        };
        let (character_runs, paragraph_runs) = if is_rich {
            style_runs(self.projection(), &range)?
        } else {
            (Vec::new(), Vec::new())
        };
        let source_spans = self.projection().style_spans_for_region(&range);
        let code_ranges = source_spans
            .iter()
            .filter(|span| {
                span.application == StyleApplication::Semantic(SemanticInlineStyle::Code)
            })
            .map(|span| (span.range.start, span.range.end))
            .collect::<BTreeSet<_>>();
        let mut inline_links = Vec::new();
        for span in source_spans
            .iter()
            .filter(|span| span.application == StyleApplication::Automatic("Link".into()))
        {
            let start = span.range.start.max(range.start);
            let end = span.range.end.min(range.end);
            if start < end {
                if let Some(link) = self.link_snapshot_at(self.text_point(start)?)? {
                    let title = self.link_title(&link)?;
                    inline_links.push((
                        start - range.start,
                        end - range.start,
                        link.destination,
                        title,
                    ));
                }
            }
        }
        let export = Export {
            schema_version: 1,
            plain_text: if is_rich {
                captured.text().to_owned()
            } else {
                source_text.clone()
            },
            image_plain_text: self.image_plain_text_for_range(range.clone())?,
            source_plain_text: captured.text().to_owned(),
            requires_source_semantics: source_spans.iter().any(|span|
                !matches!(span.application, StyleApplication::Semantic(_))
                    && span.application != StyleApplication::Automatic("Link".into())
                    && !matches!(&span.application, StyleApplication::Direct(properties) if **properties == CharacterProperties {
                        bold: properties.bold, slant: properties.slant,
                        underline: properties.underline, strikethrough: properties.strikethrough,
                        superscript: properties.superscript, subscript: properties.subscript,
                        ..CharacterProperties::default()
                    })
                    && !(span.application == StyleApplication::Named("Code".into())
                        && code_ranges.contains(&(span.range.start, span.range.end))))
                || incomplete_source && source_spans.iter().any(|span|
                    matches!(&span.application, StyleApplication::Direct(properties)
                        if properties.underline == Some(true) || properties.superscript == Some(true)
                            || properties.subscript == Some(true)))
                || !self.projection().inline_images_for_region(&range).is_empty()
                || self.projection().blocks_for_region(&range).iter().any(|block| block.markdown_html),
            hard_breaks: captured.break_offsets().to_vec(),
            register_kind: 1,
            is_rich,
            source_text,
            source_bytes,
            source_format: match self.format() {
                Format::PlainText => 1,
                Format::Markdown => 2,
                Format::Code => 7,
            },
            encoding: match self.encoding() {
                super::super::Encoding::Utf8 => 1,
                super::super::Encoding::Latin1 => 2,
                super::super::Encoding::Utf16Le => 3,
                super::super::Encoding::Utf16Be => 4,
            },
            file_format: match self.file_format() {
                FileFormat::Unix => 1,
                FileFormat::Dos => 2,
                FileFormat::Mac => 3,
            },
            inline_source_bytes,
            embedded_source_bytes: if is_rich {
                selected_source(self, &range, true).unwrap_or_default()
            } else {
                Vec::new()
            },
            character_runs,
            inline_character_runs: is_rich.then(|| style_runs_in_context(self.projection(), &range, false).map(|runs| runs.0)).transpose()?,
            inline_links,
            paragraph_runs,
            source_segments: Vec::new(),
            table_cells: Vec::new(),
            table_cell: None,
        };
        Ok(ClipboardFragment(Arc::from(
            serde_json::to_string(&export).map_err(|_| DocumentError::UnsupportedFormatting)?,
        )))
    }

    /// Export a rectangular selection without copying text between disjoint
    /// ranges. Rows retain their visual order and each segment owns an exact
    /// independently reopenable source fragment whenever its provenance allows.
    pub fn clipboard_fragment_rows(
        &self,
        rows: &[Vec<Range<usize>>],
    ) -> Result<ClipboardFragment, DocumentError> {
        let mut export: Export = serde_json::from_str(self.clipboard_fragment(0..0)?.json())
            .map_err(|_| DocumentError::UnsupportedFormatting)?;
        export.register_kind = 3;
        export.plain_text.clear();
        export.image_plain_text = None;
        export.source_text.clear();
        export.source_bytes.clear();
        export.inline_source_bytes.clear();
        export.embedded_source_bytes.clear();
        export.character_runs.clear();
        export.inline_character_runs = None;
        export.inline_links.clear();
        export.paragraph_runs.clear();
        for (row_index, row) in rows.iter().enumerate() {
            if row_index != 0 {
                export.plain_text.push('\n');
                export.source_text.push('\n');
            }
            for range in row {
                if range.is_empty() {
                    self.validate_range(range)?;
                    continue;
                }
                let fragment: Export =
                    serde_json::from_str(self.clipboard_fragment(range.clone())?.json())
                        .map_err(|_| DocumentError::UnsupportedFormatting)?;
                let start = export.plain_text.len();
                export.requires_source_semantics |= fragment.requires_source_semantics;
                export.plain_text.push_str(&fragment.plain_text);
                export.source_text.push_str(&fragment.source_text);
                let shift = |run: &Value| {
                    let mut run = run.clone();
                    run["start"] = json!(run["start"].as_u64().unwrap_or(0) as usize + start);
                    run["end"] = json!(run["end"].as_u64().unwrap_or(0) as usize + start);
                    run
                };
                export
                    .character_runs
                    .extend(fragment.character_runs.iter().map(shift));
                export
                    .paragraph_runs
                    .extend(fragment.paragraph_runs.iter().map(shift));
                export.source_segments.push(SourceSegment {
                    start,
                    end: export.plain_text.len(),
                    row: row_index,
                    fragment,
                });
            }
        }
        export.source_plain_text = export.plain_text.clone();
        export.source_bytes = self.encoding().encode_fragment(&export.source_text)?;
        export.hard_breaks.clear();
        Ok(ClipboardFragment(Arc::from(
            serde_json::to_string(&export).map_err(|_| DocumentError::UnsupportedFormatting)?,
        )))
    }

    /// Preserve compatible source fragments or replay normalized external styles.
    /// `None` means that this payload uses ordinary text insertion.
    /// A compatible rich payload never turns a failed verification into success.
    pub(crate) fn prepare_clipboard_fragment(
        &self,
        range: Range<usize>,
        fragment: &ClipboardFragment,
        text: &str,
    ) -> Result<Option<PreparedModelTransaction>, ModelTransactionError> {
        self.validate_range(&range)?;
        let export: Export = serde_json::from_str(fragment.json())
            .map_err(|_| DocumentError::UnsupportedFormatting)?;
        if export.is_rich
            && export.source_format == 1
            && self.format().is_markdown()
            && text == export.source_plain_text
            && export.source_segments.is_empty()
        {
            return match self.prepare_normalized_clipboard_fragment(range, &export) {
                Ok(prepared) => Ok(Some(prepared)),
                // External CSS can exceed a destination's persisted style
                // vocabulary. Retain ordinary text paste in that case; private
                // same-format source fragments still verify strictly below.
                Err(ModelTransactionError::Document(DocumentError::UnsupportedFormatting)) => {
                    Ok(None)
                }
                Err(error) => Err(error),
            };
        }
        let (_, encoding, _) = export.pipeline()?;
        if !export.can_insert_rich_source(self.format(), text) {
            return Ok(None);
        }
        // A sole cell can own all visible text, even after native paste
        // deletes the selection and leaves a zero-length insertion point.
        // As in table_text_patches, that is still an edit inside the cell.
        let whole = range == (0..self.projection().text_tree().byte_len())
            && !self
                .projection()
                .table_cell_at(range.start)
                .is_some_and(|(_, _, cell)| range.end <= cell.range.end);
        // A copied paragraph boundary has no body of its own. Its raw
        // spelling can include the old quote or list prefix, which need
        // not be the right prefix or source position at the destination.
        if !whole
            && self.format().is_markdown()
            && range.is_empty()
            && text == "\n"
            && export.hard_breaks == [0]
            && !export.requires_source_semantics
            && self.projection().table_cell_at(range.start).is_none()
            && self
                .projection()
                .blocks_for_region(&range)
                .iter()
                .any(|block| {
                    !block.style.is_code_block()
                        && !block.markdown_html
                        && (block.quote_depth > 0
                            || block.list_level().is_some()
                            || block.heading_level().is_some())
                })
        {
            let split = if self.can_insert_list_paragraph(range.start) {
                self.prepare_list_paragraph(range.start, BoundaryAffinity::Downstream)
            } else {
                self.prepare_paragraph_split(range.start)
            };
            match split
                .and_then(|prepared| verify_styles(prepared, &export, range.clone(), false, self))
            {
                Ok(prepared) => return Ok(Some(prepared)),
                // A copied boundary can itself carry paragraph formatting.
                // Try its source spellings below under the same verification.
                Err(ModelTransactionError::Document(DocumentError::UnsupportedFormatting)) => {}
                Err(error) => return Err(error),
            }
        }
        // When the destination already supplies exactly the copied inline
        // appearance, plain insertion avoids splitting or respelling its
        // existing delimiters. Source-only semantics need the source path.
        let inline = if export.inline_source_bytes.is_empty() {
            export.source_bytes.as_slice()
        } else {
            export.inline_source_bytes.as_slice()
        };
        let inline = encoding.decode_region(inline, 0)?.text;
        use pulldown_cmark::{Event, Tag, TagEnd};
        let mut passive_scopes = Vec::new();
        let simple_inline = self.format() == Format::Markdown
            && !whole
            && !export.requires_source_semantics
            && pulldown_cmark::Parser::new_ext(
                &inline,
                pulldown_cmark::Options::ENABLE_STRIKETHROUGH,
            )
            .all(|event| match event {
                // These passive tags carry exactly the portable character
                // traits in the fragment. Unknown tags or attributes still
                // require their original source semantics.
                Event::InlineHtml(html) => {
                    super::super::html::tokenize(&html).iter().all(|token| {
                        let super::super::html::TokenKind::Tag(tag) = &token.kind else {
                            return false;
                        };
                        if !tag.attributes.is_empty()
                            || !matches!(tag.name.as_str(), "ins" | "u" | "sup" | "sub")
                        {
                            return false;
                        }
                        if tag.end {
                            passive_scopes.pop().as_ref() == Some(&tag.name)
                        } else {
                            passive_scopes.push(tag.name.clone());
                            true
                        }
                    })
                }
                event => matches!(
                    event,
                    Event::Text(_)
                        | Event::Code(_)
                        | Event::SoftBreak
                        | Event::HardBreak
                        | Event::Start(
                            Tag::Paragraph | Tag::Emphasis | Tag::Strong | Tag::Strikethrough
                        )
                        | Event::End(
                            TagEnd::Paragraph
                                | TagEnd::Emphasis
                                | TagEnd::Strong
                                | TagEnd::Strikethrough
                        )
                ),
            })
            && passive_scopes.is_empty();
        // A text yank crossing the edge of an HTML cell may include closing
        // table tags in its source. Try the receiving cell's own spelling
        // first. Require the same visible breaks, styles and links, and keep
        // structural clipboard data on the dedicated table path.
        let cell_text = export.table_cells.is_empty()
            && !text.contains('\u{fffc}')
            && self
                .projection()
                .table_cell_at(range.start)
                .is_some_and(|(grid, _, cell)| grid.html.is_some() && range.end <= cell.range.end);
        // A captured line break can include the old row's quote/list
        // prefix. Prefer the destination's spelling if it reproduces all
        // of the fragment's visible properties and link targets.
        let container_text = !whole
            && self.format().is_markdown()
            && !export.requires_source_semantics
            && !export.hard_breaks.is_empty()
            && export.table_cells.is_empty()
            && self
                .projection()
                .blocks_for_region(&(range.start..range.start))
                .iter()
                .any(|b| b.list_level().is_some() || b.quote_depth > 0);
        if simple_inline || cell_text || container_text {
            let payload = FormattedTextPayload::new(
                &self.hard_line_snapshot(),
                text,
                export.hard_breaks.clone(),
            )
            .map_err(|_| DocumentError::FormattedPayloadCannotReproject)?;
            for affinity in [
                None,
                Some(BoundaryAffinity::Upstream),
                Some(BoundaryAffinity::Downstream),
            ] {
                let mut edit = FormattedPayloadEdit::new(range.clone(), payload.clone());
                edit.boundary_affinity = affinity;
                match self
                    .prepare_formatted_payload_edits(vec![edit])
                    .and_then(|prepared| {
                        verify_styles(prepared, &export, range.clone(), whole, self)
                    }) {
                    Ok(prepared) => return Ok(Some(prepared)),
                    Err(error) if paste_formulation_rejected(&error) => {}
                    Err(error) => return Err(error),
                }
            }
            if simple_inline
                && export.source_bytes.is_empty()
                && !export.source_plain_text.is_empty()
            {
                // Nonrectangular text copied across table cells has no single
                // source interval. Its portable text/style runs are complete;
                // paste them into the one destination cell as ordinary text.
                let prepared =
                    self.prepare_normalized_clipboard_fragment(range.clone(), &export)?;
                return verify_styles(prepared, &export, range, whole, self).map(Some);
            }
        }
        if !whole {
            if let Some(prepared) =
                self.prepare_structural_replacement(range.clone(), text, |scratch, at| {
                    scratch
                        .prepare_clipboard_fragment(at..at, fragment, text)?
                        .ok_or_else(|| DocumentError::UnsupportedFormatting.into())
                })?
            {
                return Ok(Some(prepared));
            }
        }
        let bytes = |input: &[u8]| -> Result<Vec<u8>, DocumentError> {
            if encoding == self.encoding() {
                Ok(input.to_vec())
            } else {
                self.encoding()
                    .encode_fragment(&encoding.decode(input)?.text)
            }
        };
        let source_edit = super::super::source_edit::complete_contributors(
            self.projection(),
            &TextEdit::new(range.clone(), text),
        )?;
        let plan = if whole {
            None
        } else {
            super::super::source_edit::overlapping_text_plan(self, &source_edit.range)?
        };
        let source_runs = if whole {
            vec![0..self.source_byte_len()]
        } else if let Some(plan) = &plan {
            plan.ranges.clone()
        } else if source_edit.range.is_empty() && self.format().is_markdown() {
            // A rich fragment carries its own delimiters. After a split the
            // caret can be at the very end of a code span, where the normal
            // typing point lies inside the closing ticks.
            let at = source_edit.range.start;
            if let Some(empty) =
                super::super::markdown_quotes::generated_placeholder_range(self, at)?
            {
                vec![empty]
            } else if let Some(close) = super::super::markdown_code::closing_boundary(self, at)? {
                vec![close.end..close.end]
            } else {
                super::super::rich_text::text_source_runs(self, &source_edit.range)?
            }
        } else {
            super::super::rich_text::text_source_runs(self, &source_edit.range)?
        };
        let insertion = plan
            .as_ref()
            .map_or(source_runs[0].start, |plan| plan.insertion);
        let insertion_index = plan.as_ref().map_or(Some(0), |plan| plan.insertion_run());
        let preserved = |range: Range<usize>| -> Result<Vec<u8>, DocumentError> {
            if range.is_empty() {
                return Ok(Vec::new());
            }
            let text = self
                .projection()
                .text_tree()
                .slice(range)
                .map_err(DocumentError::FormattedTextStorage)?;
            let syntax = self.escape_markdown_source_text(insertion, &text)?;
            self.encoding().encode_fragment(&syntax)
        };
        let prefix = preserved(source_edit.range.start..range.start)?;
        let suffix = preserved(range.end..source_edit.range.end)?;
        // Whole replacement reproduces the original byte image, including
        // malformed-but-supported syntax. Embedded pastes use balanced scopes
        // so an unclosed copied tag cannot restyle untouched following text.
        let candidates = if whole {
            vec![export.source_bytes.as_slice()]
        } else {
            [&export.inline_source_bytes, &export.embedded_source_bytes]
                .into_iter()
                .filter(|value| !value.is_empty())
                .map(Vec::as_slice)
                .collect()
        };
        let prepare =
            |candidate: &[u8]| -> Result<PreparedModelTransaction, ModelTransactionError> {
                let mut replacement = prefix.clone();
                replacement.extend(bytes(candidate)?);
                let mut patches = source_runs
                    .iter()
                    .enumerate()
                    .map(|(index, range)| {
                        let mut value = if insertion_index == Some(index) {
                            replacement.clone()
                        } else {
                            Vec::new()
                        };
                        if index + 1 == source_runs.len() {
                            value.extend_from_slice(&suffix);
                        }
                        SourcePatch::primary(range.clone(), value)
                    })
                    .collect::<Vec<_>>();
                if insertion_index.is_none() {
                    patches.push(SourcePatch::primary(insertion..insertion, replacement));
                }
                if whole {
                    let prepared = self.prepare_artifact_replacement(
                        patches.remove(0).replacement,
                        CandidateVerification {
                            expected_text: FormattedTextTree::try_from_text(text)
                                .map_err(DocumentError::FormattedTextStorage)?,
                            expected_hard_breaks: Some(&export.hard_breaks),
                            mismatch_error: DocumentError::VerificationFailed,
                        },
                    )?;
                    return verify_styles(prepared, &export, range.clone(), whole, self);
                }
                self.prepare_text_edits_with_patches(
                    vec![TextEdit::new(range.clone(), text)],
                    Some(patches),
                )
                .and_then(|prepared| verify_styles(prepared, &export, range.clone(), whole, self))
            };
        let leading = text.len() - text.trim_start_matches([' ', '\t']).len();
        let mut error = DocumentError::AmbiguousProjection.into();
        for candidate in candidates {
            match prepare(candidate) {
                Ok(prepared) => return Ok(Some(prepared)),
                Err(failed) => error = failed,
            }
            if self.format() == Format::Markdown && leading > 0 {
                let decoded = encoding.decode_region(candidate, 0)?.text;
                let source_leading = decoded.len() - decoded.trim_start_matches([' ', '\t']).len();
                if decoded[..source_leading] == text[..leading] {
                    // A cut through prose can leave a whitespace-only first
                    // paragraph in the copied source. At a body start those
                    // bytes become blank syntax. Protect only its visible
                    // leading whitespace; retain all subsequent rich syntax
                    // and require the same text/style verification. A differing
                    // source prefix can be code indentation, not copied text.
                    let escaped = self.escape_markdown_source_text(insertion, &text[..leading])?;
                    if escaped != text[..leading] {
                        let mut protected = encoding.encode_fragment(&escaped)?;
                        let source_leading = encoding.encoded_text_len(&decoded[..source_leading]);
                        protected.extend_from_slice(&candidate[source_leading..]);
                        match prepare(&protected) {
                            Ok(prepared) => return Ok(Some(prepared)),
                            Err(failed) => error = failed,
                        }
                    }
                }
            }
        }
        // A copied terminal soft ending no longer folds to a space on its
        // own. Reconstruct only the copied inline fragment if its authored
        // syntax cannot compose here, retaining the same verification.
        if simple_inline
            || self.format() == Format::Markdown
                && !export.requires_source_semantics
                && !export.inline_links.is_empty()
        {
            match self
                .prepare_normalized_clipboard_fragment(range.clone(), &export)
                .and_then(|prepared| verify_styles(prepared, &export, range, whole, self))
            {
                Ok(prepared) => return Ok(Some(prepared)),
                Err(error) if paste_formulation_rejected(&error) => {}
                Err(error) => return Err(error),
            }
        }
        Err(error)
    }

    /// Put complete rich rows through paragraph openings so the new source
    /// owners never inherit a retained heading, link or code delimiter. A row
    /// that cannot join the neighboring owner (a paragraph beside a list or
    /// table) is put as its own top-level Markdown block instead.
    pub(crate) fn prepare_rich_linewise_put(
        &self,
        origin: usize,
        before: bool,
        fragment: &ClipboardFragment,
        count: usize,
    ) -> Result<Option<(PreparedModelTransaction, usize, usize)>, ModelTransactionError> {
        let result = self.prepare_rich_linewise_put_in_owner(origin, before, fragment, count);
        if result.is_err() && count == 1 && self.format() == Format::Markdown {
            let export: Export = serde_json::from_str(fragment.json())
                .map_err(|_| DocumentError::UnsupportedFormatting)?;
            if export.register_kind == 2
                && export.is_rich
                && export
                    .pipeline()
                    .is_ok_and(|(format, _, _)| format == Format::Markdown)
            {
                match self.prepare_markdown_block_put(
                    origin,
                    before,
                    &export.source_text,
                    &export.source_plain_text,
                ) {
                    Ok(Some(put)) => return Ok(Some(put)),
                    Ok(None) => {}
                    // This plain-Markdown formulation also not applying
                    // leaves the rich put's error as the explanation.
                    Err(error)
                        if paste_formulation_rejected(&error)
                            || spelling_did_not_verify(&error) => {}
                    Err(error) => return Err(error),
                }
            }
        }
        result
    }

    fn prepare_rich_linewise_put_in_owner(
        &self,
        origin: usize,
        before: bool,
        fragment: &ClipboardFragment,
        count: usize,
    ) -> Result<Option<(PreparedModelTransaction, usize, usize)>, ModelTransactionError> {
        // Literal hard lines inside a code paragraph stay in that owner.
        // The plain put inserts them without the copied fence, keeping the
        // code treatment rather than opening a nested or following block.
        if self
            .projection()
            .blocks_for_region(&(origin..origin))
            .iter()
            .any(|block| {
                block.style.is_code_block()
                    && block.range.start <= origin
                    && origin <= block.range.end
            })
        {
            return Ok(None);
        }
        let export: Export = serde_json::from_str(fragment.json())
            .map_err(|_| DocumentError::UnsupportedFormatting)?;
        if export.register_kind != 2
            || !export.can_insert_rich_source(self.format(), &export.source_plain_text)
            || export.source_plain_text.is_empty()
            || export.plain_text != format!("{}\n", export.source_plain_text)
        {
            return Ok(None);
        }
        let body = fragment.as_seen();
        let candidate = self.prepare_open_line_put(
            origin,
            before,
            count,
            export.source_plain_text.len(),
            |scratch, at| {
                let Some(inserted) =
                    scratch.prepare_clipboard_fragment(at..at, &body, &export.source_plain_text)?
                else {
                    return Ok(None);
                };
                verify_styles(inserted, &export, at..at, true, scratch).map(Some)
            },
        )?;
        Ok(candidate)
    }

    /// Put complete lines without rich source, such as a register yanked in a
    /// source view or rich rows inside code. Each copy goes on a line that the
    /// open-line intention creates, so it joins the caret's container exactly
    /// as `o` or `O` would, and code receives literal lines.
    pub(crate) fn prepare_plain_linewise_put(
        &self,
        origin: usize,
        before: bool,
        text: &str,
        hard_breaks: &[usize],
        count: usize,
    ) -> Result<Option<(PreparedModelTransaction, usize, usize)>, ModelTransactionError> {
        if !self.format().is_markdown() || text.is_empty() {
            return Ok(None);
        }
        self.prepare_open_line_put(origin, before, count, text.len(), |scratch, at| {
            let payload = FormattedTextPayload::new(
                &scratch.hard_line_snapshot(),
                text.to_owned(),
                hard_breaks.to_vec(),
            )
            .map_err(|_| DocumentError::FormattedPayloadCannotReproject)?;
            scratch
                .prepare_formatted_payload_edits(vec![FormattedPayloadEdit::new(at..at, payload)])
                .map(Some)
        })
    }

    /// The shared placement for every linewise put: open a line after (or
    /// before) the caret's line as `o`/`O` do, then insert one copy there,
    /// once per count. Only how a copy is inserted differs between callers.
    /// The steps compose into one verified, undoable source edit.
    fn prepare_open_line_put(
        &self,
        origin: usize,
        before: bool,
        count: usize,
        copy_len: usize,
        insert: impl Fn(
            &Document,
            usize,
        ) -> Result<Option<PreparedModelTransaction>, ModelTransactionError>,
    ) -> Result<Option<(PreparedModelTransaction, usize, usize)>, ModelTransactionError> {
        let mut scratch = self.scratch_document();
        let mut sources = replacement::PatchComposition::new(self.source_byte_len());
        let mut formatted =
            replacement::PatchComposition::new(self.projection().text_tree().byte_len());
        let publish = |scratch: &mut Document,
                       prepared: PreparedModelTransaction,
                       sources: &mut replacement::PatchComposition,
                       formatted: &mut replacement::PatchComposition|
         -> Result<(), ModelTransactionError> {
            for patch in prepared.summary.source_patches.iter().rev() {
                sources.splice(patch.range(), patch.replacement());
            }
            formatted.record_formatted(&prepared)?;
            scratch.commit_model_transaction(prepared)?;
            Ok(())
        };
        let mut origin = origin;
        let mut first = None;
        let mut last = 0;
        for index in 0..count {
            let at = if index == 0 && scratch.projection().text_tree().byte_len() == 0 {
                0
            } else {
                let line = scratch
                    .hard_line_snapshot()
                    .line_at_offset(origin)
                    .map_err(|_| DocumentError::AmbiguousProjection)?;
                let after = index != 0 || !before;
                let at = if after {
                    line.content_range().end
                } else {
                    line.content_range().start
                };
                let opened = scratch.prepare_open_line(at, origin, after)?;
                let target = opened
                    .text_position_map()
                    .map_text_point(
                        scratch.text_point(at)?,
                        if after {
                            Association::AfterInsertion
                        } else {
                            Association::BeforeInsertion
                        },
                        BoundaryAffinity::Downstream,
                        DeletionRecovery::PreferFollowingThenPreceding,
                    )?
                    .value()
                    .ok_or(DocumentError::AmbiguousProjection)?
                    .offset();
                publish(&mut scratch, opened, &mut sources, &mut formatted)?;
                target
            };
            let Some(inserted) = insert(&scratch, at)? else {
                return Ok(None);
            };
            last = at
                .checked_add(copy_len)
                .ok_or(DocumentError::UnsupportedFormatting)?;
            publish(&mut scratch, inserted, &mut sources, &mut formatted)?;
            first.get_or_insert(at);
            origin = last;
        }
        let Some(first) = first else {
            return Ok(None);
        };
        let prepared = self.prepare_text_edits_with_patch_policy(
            formatted.formatted_edits(),
            Some(sources.source_patches()),
            true,
        )?;
        let candidate = self.prepared_candidate_document(&prepared)?;
        if style_runs(candidate.projection(), &(first..last))?
            != style_runs(scratch.projection(), &(first..last))?
        {
            return Err(DocumentError::VerificationFailed.into());
        }
        Ok(Some((prepared, first, last)))
    }

    /// Native replacement deletes the selection, then puts the copied text at
    /// its boundary or whole lines above the retained line. Stage rich source separately
    /// from its clipboard terminator so neither the unselected prefix nor the
    /// fragment's authored delimiters need to be reconstructed from plain text.
    pub(crate) fn prepare_native_clipboard_replacement(
        &self,
        range: Range<usize>,
        fragment: &ClipboardFragment,
        text: &str,
        keep_empty_line: bool,
    ) -> Result<Option<(PreparedModelTransaction, usize)>, ModelTransactionError> {
        self.validate_range(&range)?;
        if !range.is_empty()
            && self.clipboard_fragment(range.clone())?.as_seen() == fragment.as_seen()
        {
            return Ok(Some((self.no_op_prepared(), range.end)));
        }
        let export: Export = serde_json::from_str(fragment.json())
            .map_err(|_| DocumentError::UnsupportedFormatting)?;
        if !matches!(export.register_kind, 1 | 2)
            || export.plain_text != text
            || !export.can_insert_rich_source(self.format(), &export.source_plain_text)
            || export.source_plain_text.is_empty()
        {
            return Ok(None);
        }
        let linewise = export.register_kind == 2;
        let added_terminator =
            linewise && text.strip_suffix('\n') == Some(export.source_plain_text.as_str());
        if (!added_terminator && text != export.source_plain_text)
            || linewise && text.len().checked_sub(1) != export.hard_breaks.last().copied()
        {
            return Ok(None);
        }
        let insertion = if linewise {
            self.hard_line_snapshot()
                .line_at_offset(range.start)
                .map_err(|_| DocumentError::AmbiguousProjection)?
                .content_range()
                .start
        } else {
            range.start
        };
        let insertion_anchor = self.text_anchor(
            self.text_point(insertion)?,
            Association::BeforeInsertion,
            BoundaryAffinity::Downstream,
            DeletionRecovery::PreferFollowingThenPreceding,
        )?;
        let mut scratch = self.scratch_document();
        let mut sources = replacement::PatchComposition::new(self.source_byte_len());
        let mut formatted =
            replacement::PatchComposition::new(self.projection().text_tree().byte_len());
        let publish = |scratch: &mut Document,
                       prepared: PreparedModelTransaction,
                       sources: &mut replacement::PatchComposition,
                       formatted: &mut replacement::PatchComposition|
         -> Result<(), ModelTransactionError> {
            for patch in prepared.summary.source_patches.iter().rev() {
                sources.splice(patch.range(), patch.replacement());
            }
            formatted.record_formatted(&prepared)?;
            scratch.commit_model_transaction(prepared)?;
            Ok(())
        };

        let deleted = if keep_empty_line {
            let payload = FormattedTextPayload::new(&scratch.hard_line_snapshot(), "\n", vec![0])
                .map_err(|_| DocumentError::FormattedPayloadCannotReproject)?;
            scratch
                .prepare_formatted_payload_edits(vec![FormattedPayloadEdit::new(range, payload)])?
        } else {
            scratch.prepare_text_edits(vec![TextEdit::new(range, "")])?
        };
        let insertion = deleted
            .text_position_map()
            .map_text_anchor(insertion_anchor)?
            .value()
            .ok_or(DocumentError::AmbiguousProjection)?
            .offset();
        publish(&mut scratch, deleted, &mut sources, &mut formatted)?;
        let mut retained_line = scratch.text_anchor(
            scratch.text_point(insertion)?,
            Association::AfterInsertion,
            BoundaryAffinity::Downstream,
            DeletionRecovery::PreferFollowingThenPreceding,
        )?;
        if added_terminator {
            // Establish the retained line's boundary before importing rich
            // source; pasting a heading or code block must not restyle it.
            let payload = FormattedTextPayload::new(&scratch.hard_line_snapshot(), "\n", vec![0])
                .map_err(|_| DocumentError::FormattedPayloadCannotReproject)?;
            let separated =
                scratch.prepare_formatted_payload_edits(vec![FormattedPayloadEdit::new(
                    insertion..insertion,
                    payload,
                )])?;
            retained_line = *separated
                .text_position_map()
                .map_text_anchor(retained_line)?
                .value()
                .ok_or(DocumentError::AmbiguousProjection)?;
            publish(&mut scratch, separated, &mut sources, &mut formatted)?;
        }
        let source_fragment = fragment.as_seen();
        let Some(inserted) = scratch.prepare_clipboard_fragment(
            insertion..insertion,
            &source_fragment,
            &export.source_plain_text,
        )?
        else {
            return Ok(None);
        };
        let caret = inserted
            .text_position_map()
            .map_text_anchor(retained_line)?
            .value()
            .ok_or(DocumentError::AmbiguousProjection)?
            .offset();
        publish(&mut scratch, inserted, &mut sources, &mut formatted)?;
        if caret
            != insertion
                .checked_add(text.len())
                .ok_or(DocumentError::AmbiguousProjection)?
            || scratch
                .projection()
                .text_tree()
                .slice(insertion..caret)
                .map_err(DocumentError::FormattedTextStorage)?
                != text
        {
            return Err(DocumentError::VerificationFailed.into());
        }
        let prepared = self.prepare_text_edits_with_patches(
            formatted.formatted_edits(),
            Some(sources.source_patches()),
        )?;
        let PreparedPublication::State(candidate) = &prepared.publication else {
            return Err(DocumentError::VerificationFailed.into());
        };
        let expected = style_runs(scratch.projection(), &(insertion..caret))?;
        let actual = style_runs(&candidate.projection, &(insertion..caret))?;
        if expected != actual
            || !candidate
                .projection
                .has_same_hard_line_structure(scratch.projection())
        {
            return Err(DocumentError::VerificationFailed.into());
        }
        self.prepared_text_point(&prepared, caret)?;
        Ok(Some((prepared, caret)))
    }

    /// Replay external HTML's normalized formatting through the destination's
    /// existing editing adapters. The composed source patches publish as one
    /// undoable paste; unsupported Markdown properties follow its vocabulary.
    fn prepare_normalized_clipboard_fragment(
        &self,
        replaced: Range<usize>,
        export: &Export,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        let mut scratch = self.scratch_document();
        let mut sources = replacement::PatchComposition::new(self.source_byte_len());
        let publish = |scratch: &mut Document,
                       prepared: PreparedModelTransaction,
                       sources: &mut replacement::PatchComposition|
         -> Result<(), ModelTransactionError> {
            for patch in prepared.summary.source_patches.iter().rev() {
                sources.splice(patch.range(), patch.replacement());
            }
            scratch.commit_model_transaction(prepared)?;
            Ok(())
        };

        if replaced.is_empty()
            && scratch
                .link_at_boundary(replaced.start, BoundaryAffinity::Downstream)?
                .is_some_and(|link| link.editable && link.destination_source.is_none())
        {
            let (canonical, _) = scratch
                .prepare_canonical_autolink(replaced.clone(), BoundaryAffinity::Downstream)?;
            publish(&mut scratch, canonical, &mut sources)?;
        }
        let payload = super::super::FormattedTextPayload::new(
            &scratch.hard_line_snapshot(),
            export.source_plain_text.clone(),
            export.hard_breaks.clone(),
        )
        .map_err(|_| DocumentError::UnsupportedFormatting)?;
        let inserted = scratch.prepare_formatted_payload_edits(vec![FormattedPayloadEdit::new(
            replaced.clone(),
            payload,
        )])?;
        publish(&mut scratch, inserted, &mut sources)?;

        let mut markdown_runs: Vec<(Range<usize>, CharacterProperties)> = Vec::new();
        for run in export
            .inline_character_runs
            .as_ref()
            .unwrap_or(&export.character_runs)
        {
            let start = replaced.start
                + run["start"]
                    .as_u64()
                    .ok_or(DocumentError::UnsupportedFormatting)? as usize;
            let end = replaced.start
                + run["end"]
                    .as_u64()
                    .ok_or(DocumentError::UnsupportedFormatting)? as usize;
            if start == end {
                continue;
            }
            let mut values = run.clone();
            values["weight"] = values["base_weight"].clone();
            if values["direction"] == "Natural" {
                values["direction"] = Value::Null;
            }
            if values["foreground_is_default"] == true {
                values["foreground"] = Value::Null;
            }
            let properties: CharacterProperties =
                serde_json::from_value(values).map_err(|_| DocumentError::UnsupportedFormatting)?;
            {
                let semantic = CharacterProperties {
                    bold: Some(
                        properties.bold == Some(true)
                            || properties.weight.is_some_and(|weight| weight >= 600),
                    ),
                    slant: Some(
                        if matches!(
                            properties.slant,
                            Some(
                                super::super::FontSlant::Italic | super::super::FontSlant::Oblique
                            )
                        ) {
                            super::super::FontSlant::Italic
                        } else {
                            super::super::FontSlant::Upright
                        },
                    ),
                    underline: properties.underline,
                    strikethrough: properties.strikethrough,
                    superscript: properties.superscript,
                    subscript: properties.subscript,
                    ..CharacterProperties::default()
                };
                if let Some((range, _)) = markdown_runs
                    .last_mut()
                    .filter(|(range, previous)| range.end == start && *previous == semantic)
                {
                    range.end = end;
                } else {
                    markdown_runs.push((start..end, semantic));
                }
            }
        }
        for (range, properties) in markdown_runs {
            // Keep the exact typing scope when its inherited delimiters can
            // be reused. Portable runs with literal markers or several
            // paragraphs also have the selected-formatting transaction path.
            for (style, enabled) in [
                (
                    Some(SemanticInlineStyle::Strong),
                    properties.bold == Some(true),
                ),
                (
                    Some(SemanticInlineStyle::Emphasis),
                    properties.slant == Some(super::super::FontSlant::Italic),
                ),
                (None, properties.strikethrough == Some(true)),
            ] {
                let application = style.map_or_else(
                    || {
                        StyleApplication::direct(CharacterProperties {
                            strikethrough: Some(true),
                            ..Default::default()
                        })
                    },
                    StyleApplication::Semantic,
                );
                if enabled
                    || scratch
                        .projection()
                        .style_spans_for_region(&range)
                        .iter()
                        .any(|span| span.application == application)
                {
                    let request = if let Some(style) = style {
                        ModelRequest::SetSemanticStyle {
                            document: scratch.id(),
                            revision: scratch.revision(),
                            range: range.clone(),
                            style,
                            enabled,
                        }
                    } else {
                        ModelRequest::SetStrikethrough {
                            document: scratch.id(),
                            revision: scratch.revision(),
                            range: range.clone(),
                            enabled,
                        }
                    };
                    let styled = scratch
                        .prepare_typing_markdown_application(range.clone(), style, enabled)
                        .or_else(|error| match error {
                            ModelTransactionError::Document(
                                DocumentError::UnsupportedFormatting
                                | DocumentError::VerificationFailed,
                            ) => scratch.prepare_model_request(request),
                            error => Err(error),
                        })?;
                    publish(&mut scratch, styled, &mut sources)?;
                }
            }
            for (property, enabled) in [
                (StyleProperty::CharacterUnderline, properties.underline),
                (StyleProperty::CharacterSuperscript, properties.superscript),
                (StyleProperty::CharacterSubscript, properties.subscript),
            ] {
                if let Some(enabled) = enabled {
                    let styled =
                        scratch.prepare_inline_property(range.clone(), property, enabled)?;
                    publish(&mut scratch, styled, &mut sources)?;
                }
            }
        }
        for (start, end, destination, title) in &export.inline_links {
            let range = replaced.start + start..replaced.start + end;
            if let Some(link) = scratch
                .link_snapshot_at(scratch.text_point(range.start)?)?
                .filter(|link| range.end <= link.range.end)
            {
                if link.destination == *destination && scratch.link_title(&link)? == *title {
                    continue;
                }
                // A bare URL that the inserted text began may have absorbed
                // following words, which were never linked: remove it whole.
                // Otherwise the inserted label may have inherited its
                // destination's link. Split only that selected label out
                // before applying the donor link; the surrounding labels
                // retain their own destinations, titles and inline treatment.
                let intent =
                    if range.start <= link.range.start && scratch.is_bare_autolink(&link)? {
                        super::super::LinkEditIntent::Remove {
                            range: link.range.clone(),
                        }
                    } else {
                        super::super::LinkEditIntent::RemoveSelection {
                            range: range.clone(),
                        }
                    };
                let (unlinked, _) =
                    scratch.prepare_link_edit(scratch.id(), scratch.revision(), intent)?;
                publish(&mut scratch, unlinked, &mut sources)?;
            }
            let text = scratch
                .projection()
                .text_tree()
                .slice(range.clone())
                .map_err(DocumentError::FormattedTextStorage)?;
            let (linked, _) = scratch.prepare_link_edit(
                scratch.id(),
                scratch.revision(),
                super::super::LinkEditIntent::Insert {
                    range: range.clone(),
                    text,
                    destination: destination.clone(),
                },
            )?;
            publish(&mut scratch, linked, &mut sources)?;
            if !title.is_empty() {
                let titled = scratch.prepare_link_title(range, title)?;
                publish(&mut scratch, titled, &mut sources)?;
            }
        }
        self.prepare_text_edits_with_patches(
            vec![TextEdit::new(replaced, &export.source_plain_text)],
            Some(sources.source_patches()),
        )
    }
}

fn source_hull(document: &Document, range: &Range<usize>) -> Result<Range<usize>, DocumentError> {
    let spans = document.projection().provenance_for_region(range);
    let mut first = None;
    let mut end = 0;
    let mut cursor = range.start;
    for span in spans.iter().filter(|span| !span.formatted.is_empty()) {
        if span.formatted.start != cursor || span.formatted.end > range.end {
            return Err(DocumentError::AmbiguousProjection);
        }
        cursor = span.formatted.end;
        if !span.source.is_empty() {
            if first.is_some() && span.source.start < end {
                return Err(DocumentError::AmbiguousProjection);
            }
            first.get_or_insert(span.source.start);
            end = span.source.end;
        }
    }
    if cursor != range.end {
        return Err(DocumentError::AmbiguousProjection);
    }
    first
        .map(|start| start..end)
        .ok_or(DocumentError::AmbiguousProjection)
}

/// Metadata is a document envelope rather than a portable authoring style.
/// A Preview copy carries the same literal body in ordinary YAML code fences;
/// source-view copies continue to carry the exact source artifact.
fn clipboard_whole_source(document: &Document) -> Result<Vec<u8>, DocumentError> {
    let mut bytes = document.source_bytes();
    if !document.format().is_markdown() {
        return Ok(bytes);
    }
    let Some(block) = document
        .projection()
        .blocks_for_region(&(0..0))
        .into_iter()
        .find(|block| {
            block.code_kind.clipboard_representation()
                == super::super::CodeClipboardRepresentation::FencedYaml
        })
    else {
        return Ok(bytes);
    };
    let body = document
        .projection()
        .text_tree()
        .slice(block.range.clone())
        .map_err(DocumentError::FormattedTextStorage)?;
    let marker = code_fence_marker(&body);
    let fence = super::super::markdown_code::fenced_source(document, &block)?
        .ok_or(DocumentError::AmbiguousProjection)?;
    let closing = fence.closing.ok_or(DocumentError::AmbiguousProjection)?;
    let closing_end = fence
        .closing_content_end
        .ok_or(DocumentError::AmbiguousProjection)?;
    let opening_end = document
        .physical_line_at_source(fence.opening.start)?
        .content_range
        .end;
    bytes.splice(
        closing.start..closing_end,
        document.encoding().encode_fragment(&marker)?,
    );
    bytes.splice(
        fence.opening.start..opening_end,
        document
            .encoding()
            .encode_fragment(&format!("{marker}yaml"))?,
    );
    Ok(bytes)
}

fn code_fence_marker(body: &str) -> String {
    "`".repeat(
        body.split(|ch| ch != '`')
            .map(str::len)
            .max()
            .unwrap_or(0)
            .max(2)
            + 1,
    )
}

fn selected_front_matter_source(
    document: &Document,
    range: &Range<usize>,
    blocks: bool,
) -> Result<Option<Vec<u8>>, DocumentError> {
    if !document.format().is_markdown() || range.is_empty() {
        return Ok(None);
    }
    let Some(block) = document
        .projection()
        .blocks_for_region(range)
        .into_iter()
        .find(|block| {
            block.code_kind.clipboard_representation()
                == super::super::CodeClipboardRepresentation::FencedYaml
                && block.range.start <= range.start
                && (range.start < block.range.end || block.range.is_empty())
        })
    else {
        return Ok(None);
    };
    if range.end > block.range.end {
        // A selection can leave the metadata owner and continue into prose.
        // Balance its code prefix and replace only the copied closing marker;
        // ordinary selection handling retains the following prose's scopes.
        let hull = source_hull(document, range)?;
        let band = selected_source_band(document, range, &hull)?;
        let mut copied = selected_markdown_source(document, range, false, hull.clone(), band)?;
        let fence = super::super::markdown_code::fenced_source(document, &block)?
            .ok_or(DocumentError::AmbiguousProjection)?;
        let closing = fence.closing.ok_or(DocumentError::AmbiguousProjection)?;
        let closing_end = fence
            .closing_content_end
            .ok_or(DocumentError::AmbiguousProjection)?;
        let visible = document
            .projection()
            .text_tree()
            .slice(range.start..block.range.end)
            .map_err(DocumentError::FormattedTextStorage)?;
        let marker = code_fence_marker(&visible);
        let start = closing
            .start
            .checked_sub(hull.start)
            .ok_or(DocumentError::AmbiguousProjection)?;
        let end = closing_end
            .checked_sub(hull.start)
            .ok_or(DocumentError::AmbiguousProjection)?;
        if end > copied.len() {
            return Err(DocumentError::AmbiguousProjection);
        }
        copied.splice(start..end, document.encoding().encode_fragment(&marker)?);
        let mut result = document.encoding().encode_fragment(&format!(
            "{marker}yaml{}",
            document.file_format().spelling()
        ))?;
        result.extend(copied);
        return Ok(Some(result));
    }
    let visible = document
        .projection()
        .text_tree()
        .slice(range.clone())
        .map_err(DocumentError::FormattedTextStorage)?;
    let source = source_hull(document, range)?;
    let body = document
        .state()
        .source
        .bytes_in(source)
        .ok_or(DocumentError::AmbiguousProjection)?;
    let (opening, closing) = if blocks || visible.contains('\n') {
        let marker = code_fence_marker(&visible);
        let ending = document.file_format().spelling();
        (format!("{marker}yaml{ending}"), format!("{ending}{marker}"))
    } else {
        let marker = "`".repeat(
            visible
                .split(|ch| ch != '`')
                .map(str::len)
                .max()
                .unwrap_or(0)
                + 1,
        );
        let padding = if visible.starts_with('`')
            || visible.ends_with('`')
            || visible.starts_with(' ') && visible.ends_with(' ') && !visible.trim().is_empty()
        {
            " "
        } else {
            ""
        };
        (format!("{marker}{padding}"), format!("{padding}{marker}"))
    };
    let mut result = document.encoding().encode_fragment(&opening)?;
    result.extend(body);
    result.extend(document.encoding().encode_fragment(&closing)?);
    Ok(Some(result))
}

fn selected_source(
    document: &Document,
    range: &Range<usize>,
    blocks: bool,
) -> Result<Vec<u8>, DocumentError> {
    if range.is_empty() {
        return Ok(Vec::new());
    }
    if let Some(source) = selected_front_matter_source(document, range, blocks)? {
        return Ok(source);
    }
    let hull = source_hull(document, range)?;
    let bytes = |range: Range<usize>| {
        document
            .state()
            .source
            .bytes_in(range)
            .ok_or(DocumentError::AmbiguousProjection)
    };

    if document.format() != Format::Markdown {
        return bytes(hull);
    }
    let band = selected_source_band(document, range, &hull)?;
    selected_markdown_source(document, range, blocks, hull, band)
}

/// The selected blocks' whole source lines, and the next line for a setext
/// underline, supply every prefix, delimiter run and heading a Markdown
/// export inspects. Interpreting only them keeps a copy local.
fn selected_source_band(
    document: &Document,
    range: &Range<usize>,
    hull: &Range<usize>,
) -> Result<Range<usize>, DocumentError> {
    let mut band = hull.clone();
    for block in document.projection().blocks_for_region(range) {
        if let Some(source) = document.projection().source_range(block.range.clone()) {
            band.start = band.start.min(source.start);
            band.end = band.end.max(source.end);
        }
    }
    let lines = &document.state().source_hard_lines;
    let first = lines
        .line_at_offset(band.start)
        .ok_or(DocumentError::AmbiguousProjection)?;
    let last = lines
        .line_at_offset(band.end.saturating_sub(1).max(band.start))
        .ok_or(DocumentError::AmbiguousProjection)?;
    Ok(lines
        .get(first)
        .ok_or(DocumentError::AmbiguousProjection)?
        .start
        ..lines
            .get(last + 1)
            .or_else(|| lines.get(last))
            .ok_or(DocumentError::AmbiguousProjection)?
            .end)
}

fn selected_markdown_source(
    document: &Document,
    range: &Range<usize>,
    blocks: bool,
    hull: Range<usize>,
    band: Range<usize>,
) -> Result<Vec<u8>, DocumentError> {
    let bytes = |range: Range<usize>| {
        document
            .state()
            .source
            .bytes_in(range)
            .ok_or(DocumentError::AmbiguousProjection)
    };
    let decoded = document
        .encoding()
        .decode_region(&bytes(band.clone())?, band.start)?;
    let input = super::super::line_endings::normalize(&decoded, document.file_format());
    let builder = super::super::rich_text::Builder::new(&input, Revision(0));
    let mut task_prefix = None;
    if blocks {
        let syntax = super::super::markdown_syntax::Blocks::parse(
            &super::super::markdown_syntax::grammar_text(&input),
            super::super::markdown_syntax::ParseContext::source_region(
                input.source_at(0),
                document.projection().source_content_start(),
            ),
        )
        .to_source(&input);
        if document
            .projection()
            .blocks_for_region(&(range.start..range.start))
            .iter()
            .any(|block| {
                block.task_checkbox.is_some()
                    && block.range.start <= range.start
                    && range.start < block.range.end
            })
        {
            // Task syntax lies before the visible source hull, just like its
            // list marker. Preserve both in a block fragment, including the
            // authored checked spelling and surrounding quote/list prefixes.
            if let Some((marker, _)) = syntax
                .tasks
                .iter()
                .rev()
                .find(|(marker, _)| marker.end <= hull.start)
            {
                let start = input.normalized_at(marker.start);
                let line_start = input.text[..start].rfind('\n').map_or(0, |at| at + 1);
                let mut end = input.normalized_at(marker.end);
                while matches!(input.text.as_bytes().get(end), Some(b' ' | b'\t')) {
                    end += 1;
                }
                task_prefix = Some(builder.source_range(line_start..end));
            }
        }
        if let Some(owner) = document
            .projection()
            .blocks_for_region(range)
            .iter()
            .find(|block| block.range == *range && block.heading_level().is_some())
        {
            if let Some(heading) = syntax.blocks.iter().find(|heading| {
                matches!(
                    heading.role,
                    super::super::markdown_syntax::BlockRole::Heading(_)
                ) && heading.content.start <= hull.start
                    && hull.end <= heading.content.end
            }) {
                let _ = owner;
                let end = document
                    .physical_line_at_source(heading.range.end.saturating_sub(1))?
                    .content_range
                    .end;
                return bytes(heading.range.start..end);
            }
        }
    }
    let normalized = |at: usize| -> Option<usize> {
        if at == band.end {
            return Some(input.text.len());
        }
        input
            .unit_with_source_start(at)
            .map(|unit| unit.normalized.start)
    };
    let start = normalized(hull.start).ok_or(DocumentError::AmbiguousProjection)?;
    let mut prefixes: Vec<_> = task_prefix.into_iter().collect();
    let mut suffixes = Vec::new();
    // Whole link labels carry the authored delimiters and destination.
    // Recreating them from paint runs would turn automatic link underline
    // into direct formatting and normalize the destination spelling.
    for block in document.projection().blocks_for_region(range) {
        let Some(syntax) = &block.syntax else {
            continue;
        };
        let base = document.markdown_body_start(&block)?;
        for pair in &syntax.pairs {
            let label = block.range.start + pair.text.start..block.range.start + pair.text.end;
            if range.start > label.start || label.end > range.end {
                continue;
            }
            let opening = base + pair.opening.start..base + pair.opening.end;
            let closing = base + pair.closing.start..base + pair.closing.end;
            if (label.start == range.start || label.end == range.end)
                && document
                    .encoding()
                    .decode_region(&bytes(opening.clone())?, opening.start)?
                    .text
                    == "["
                && document
                    .encoding()
                    .decode_region(&bytes(closing.clone())?, closing.start)?
                    .text
                    .starts_with("](")
            {
                if label.start == range.start {
                    prefixes.push(opening);
                }
                if label.end == range.end {
                    suffixes.push(closing);
                }
            }
        }
    }
    // Markdown semantic spans identify their authored delimiter runs. Copy
    // those runs at a cut edge, retaining underscore/star/backtick spelling.
    for span in document.projection().style_spans_for_region(range) {
        if let StyleApplication::Direct(properties) = &span.application {
            // Passive effects retain their exact wrapper bytes too. Besides
            // balancing a partial copy, this keeps authored attributes visible
            // to the paste policy instead of silently normalizing them away.
            for property in [
                StyleProperty::CharacterUnderline,
                StyleProperty::CharacterSuperscript,
                StyleProperty::CharacterSubscript,
            ] {
                if super::inline_properties::inline_boolean(properties, property) != Some(true) {
                    continue;
                }
                let names = super::inline_properties::tags(property)?;
                let Some(mut content) = document.projection().source_range(span.range.clone())
                else {
                    continue;
                };
                for depth in 0..=64 {
                    let Ok((opening, closing, _, _)) =
                        document.inline_scope_delimiters_around(&span.range, names, &content)
                    else {
                        break;
                    };
                    if depth == 64 {
                        return Err(DocumentError::UnsupportedFormatting);
                    }
                    content = opening.start..closing.end;
                    if span.range.start <= range.start && range.start < span.range.end {
                        prefixes.push(opening);
                    }
                    if span.range.start < range.end && range.end <= span.range.end {
                        suffixes.push(closing);
                    }
                }
            }
            continue;
        }
        if !matches!(span.application, StyleApplication::Semantic(_)) {
            continue;
        }
        let Ok(body) = source_hull(document, &span.range) else {
            continue;
        };
        let (Some(a), Some(b)) = (normalized(body.start), normalized(body.end)) else {
            continue;
        };
        let mut before = a;
        while before > 0 && matches!(input.text.as_bytes()[before - 1], b'*' | b'_' | b'`') {
            before -= 1;
        }
        let mut after = b;
        while after < input.text.len() && matches!(input.text.as_bytes()[after], b'*' | b'_' | b'`')
        {
            after += 1;
        }
        if before == a || after == b {
            continue;
        }
        if span.range.start <= range.start && range.start < span.range.end {
            prefixes.push(builder.source_range(before..a));
        }
        if span.range.start < range.end && range.end <= span.range.end {
            suffixes.push(builder.source_range(b..after));
        }
    }
    if blocks {
        let line_start = input.text[..start].rfind('\n').map_or(0, |at| at + 1);
        let line_end = input.text[start..]
            .find('\n')
            .map_or(input.text.len(), |at| start + at);
        let (body, _) =
            super::super::projection::markdown_block_prefix(&input.text, line_start, line_end);
        if body <= start && body > line_start {
            prefixes.push(builder.source_range(line_start..body));
        }
        // A selection that includes a fenced block's opening fence and ends at
        // its last body character owns the closing fence too. Without it the
        // pasted fence would absorb whatever follows the paste.
        for block in document
            .projection()
            .blocks_for_region(&(range.end..range.end))
        {
            if block.range.end != range.end
                || block.range.start <= range.start
                || !block.style.is_code_block()
            {
                continue;
            }
            let closing_end = if block.markdown_html {
                // A passive `<pre>` closes with its HTML block's end tag.
                super::super::markdown_syntax::Blocks::parse(
                    &super::super::markdown_syntax::grammar_text(&input),
                    super::super::markdown_syntax::ParseContext::source_region(
                        input.source_at(0),
                        document.projection().source_content_start(),
                    ),
                )
                .to_source(&input)
                .blocks
                .iter()
                .find(|html| {
                    matches!(html.role, super::super::markdown_syntax::BlockRole::Html)
                        && html.range.start < hull.end
                        && hull.end <= html.range.end
                })
                .map(|html| {
                    document
                        .physical_line_at_source(
                            html.range.end.saturating_sub(1).max(html.range.start),
                        )
                        .map(|line| line.content_range.end)
                })
                .transpose()?
            } else {
                super::super::markdown_code::fenced_source(document, &block)?
                    .and_then(|fence| fence.closing_content_end)
            };
            if let Some(closing_end) = closing_end
                .filter(|closing_end| hull.end <= *closing_end && *closing_end <= band.end)
            {
                suffixes.push(hull.end..closing_end);
            }
        }
    }
    prefixes.sort_by_key(|r| (r.start, r.end));
    suffixes.sort_by_key(|r| (r.start, r.end));
    let mut pieces = prefixes;
    pieces.push(hull);
    pieces.extend(suffixes);
    let images = document.projection().inline_images_for_region(range);
    let mut result = Vec::new();
    let mut previous_end = 0;
    for mut piece in pieces {
        piece.start = piece.start.max(previous_end);
        if piece.start < piece.end {
            let mut cursor = piece.start;
            // Reference images need a self-contained destination when their
            // definition is outside the selection. HTML tags already contain
            // it, and their authored dimensions and other attributes are source.
            for image in images.iter().filter(|image| {
                !image.inline
                    && !image.html
                    && piece.start <= image.source.start
                    && image.source.end <= piece.end
            }) {
                result.extend(bytes(cursor..image.source.start)?);
                result.extend(document.encoding().encode_fragment(&format!(
                    "![{}](<{}>)",
                    super::super::links::escape_label(&image.text),
                    super::super::links::escape_destination(&image.destination)
                ))?);
                cursor = image.source.end;
            }
            result.extend(bytes(cursor..piece.end)?);
            previous_end = piece.end;
        }
    }
    Ok(result)
}

fn style_runs(
    projection: &FormattedDocument,
    range: &Range<usize>,
) -> Result<(Vec<Value>, Vec<Value>), DocumentError> {
    style_runs_in_context(projection, range, true)
}

fn style_runs_in_context(
    projection: &FormattedDocument,
    range: &Range<usize>,
    paragraph_context: bool,
) -> Result<(Vec<Value>, Vec<Value>), DocumentError> {
    let mut characters = Vec::new();
    let mut paragraphs = Vec::new();
    for block in projection.blocks_for_region(range) {
        super::super::work_statistics::record(|work| work.clipboard_style_blocks_visited += 1);
        let selected = block.range.start.max(range.start)..block.range.end.min(range.end);
        if selected.start > selected.end {
            continue;
        }
        let paragraph = projection
            .style_sheet()
            .resolve_assigned_paragraph_style(
                projection.document_style(),
                &block.style,
                &block.direct_paragraph,
                &block.direct_default_character,
                None,
                &CharacterProperties::default(),
            )
            .map_err(|_| DocumentError::UnsupportedFormatting)?;
        // Match the layout's UAX #9 P2/P3 resolution using the full original
        // paragraph, including when the clipboard selects only a later word.
        let resolved_direction = match paragraph.base_direction {
            super::super::WritingDirection::Natural => {
                let body = projection
                    .text_tree()
                    .slice(block.range.clone())
                    .map_err(DocumentError::FormattedTextStorage)?;
                super::super::work_statistics::record(|work| {
                    work.clipboard_style_text_bytes += body.len()
                });
                if unicode_bidi::get_base_direction(body.as_str()) == unicode_bidi::Direction::Rtl {
                    super::super::WritingDirection::RightToLeft
                } else {
                    super::super::WritingDirection::LeftToRight
                }
            }
            direction => direction,
        };
        paragraphs.push(json!({"start":selected.start-range.start,"end":selected.end-range.start,
            "margin_top":paragraph.margin_top,"margin_bottom":paragraph.margin_bottom,
            "line_spacing":paragraph.line_spacing,"first_line_indent":paragraph.first_line_indent,
            "leading_indent":paragraph.leading_indent,"trailing_indent":paragraph.trailing_indent,
            "alignment":paragraph.alignment,"base_direction":paragraph.base_direction,"resolved_direction":resolved_direction}));
        let spans = projection.style_spans_for_region(&selected);
        let mut boundaries = BTreeSet::from([selected.start, selected.end]);
        for span in &spans {
            boundaries.insert(span.range.start.max(selected.start));
            boundaries.insert(span.range.end.min(selected.end));
        }
        let boundaries = boundaries.into_iter().collect::<Vec<_>>();
        for pair in boundaries.windows(2) {
            if pair[0] == pair[1] {
                continue;
            }
            let mut direct = CharacterProperties::default();
            let mut semantic = CharacterProperties::default();
            let mut automatic = CharacterProperties::default();
            let mut link_defaults = CharacterProperties::default();
            let mut named = None;
            let paragraph_style = if paragraph_context {
                &block.style
            } else {
                &projection.style_sheet().base_paragraph
            };
            let defaults = if paragraph_context {
                block.direct_default_character.clone()
            } else {
                CharacterProperties::default()
            };
            for span in spans.iter().filter(|span| span.range.contains(&pair[0])) {
                match &span.application {
                    StyleApplication::Named(id) => {
                        if named.is_some_and(|other| other != id) {
                            return Err(DocumentError::UnsupportedFormatting);
                        }
                        named = Some(id);
                    }
                    StyleApplication::Automatic(id) => {
                        if id.0 == "Link" {
                            if !paragraph_context {
                                continue;
                            }
                            let properties = projection
                                .style_sheet()
                                .automatic_character_properties(id)
                                .map_err(|_| DocumentError::UnsupportedFormatting)?;
                            super::super::rich_text::overlay(&mut link_defaults, &properties);
                        } else {
                            let mut chain = Vec::new();
                            let mut next = Some(id);
                            while let Some(id) = next {
                                let style = projection
                                    .style_sheet()
                                    .character_style(id)
                                    .ok_or(DocumentError::UnsupportedFormatting)?;
                                chain.push(&style.properties);
                                next = style.based_on.as_ref();
                            }
                            for properties in chain.into_iter().rev() {
                                super::super::rich_text::overlay(&mut automatic, properties);
                            }
                        }
                    }
                    StyleApplication::Direct(properties) => {
                        super::super::rich_text::overlay(&mut direct, properties)
                    }
                    StyleApplication::Semantic(SemanticInlineStyle::Strong) => {
                        semantic.bold = Some(true)
                    }
                    StyleApplication::Semantic(SemanticInlineStyle::Emphasis) => {
                        semantic.slant = Some(super::super::FontSlant::Italic)
                    }
                    _ => {}
                }
            }
            super::super::rich_text::overlay(&mut semantic, &direct);
            super::super::rich_text::overlay(&mut semantic, &automatic);
            let mut defaults = defaults;
            super::super::rich_text::overlay(&mut defaults, &link_defaults);
            let style = projection
                .style_sheet()
                .resolve_assigned_paragraph_style(
                    projection.document_style(),
                    paragraph_style,
                    &block.direct_paragraph,
                    &defaults,
                    named,
                    &semantic,
                )
                .map_err(|_| DocumentError::UnsupportedFormatting)?
                .character;
            characters.push(json!({"start":pair[0]-range.start,"end":pair[1]-range.start,
                "font_families":style.font_families,"font_face":style.font_face,"font_axes":style.font_axes,"size":style.size,"weight":style.weight,"base_weight":style.base_weight,
                "bold":style.bold,"slant":style.slant,"foreground":style.foreground,"foreground_is_default":style.foreground_is_default,
                "background":style.background,"underline":style.underline,"strikethrough":style.strikethrough,"superscript":style.superscript,"subscript":style.subscript,"language":style.language,
                "direction":style.direction,"open_type_features":style.open_type_features,"letter_spacing":style.letter_spacing}));
        }
    }
    Ok((characters, paragraphs))
}

fn styles_match(expected: &[Value], actual: &[Value]) -> bool {
    let bounds = |run: &Value| {
        (
            run["start"].as_u64().unwrap_or(0),
            run["end"].as_u64().unwrap_or(0),
        )
    };
    // Runs are emitted in order without overlap, so the runs overlapping an
    // expected run are found by search rather than by scanning every run.
    let ordered = actual
        .windows(2)
        .all(|pair| bounds(&pair[0]).1 <= bounds(&pair[1]).0);
    expected.iter().all(|expected| {
        let (start, end) = bounds(expected);
        let first = if ordered {
            actual.partition_point(|run| bounds(run).1 <= start)
        } else {
            0
        };
        let relevant = actual[first..]
            .iter()
            .take_while(|run| !ordered || bounds(run).0 < end)
            .filter(|run| {
                let (run_start, run_end) = bounds(run);
                run_start < end && run_end > start
            })
            .collect::<Vec<_>>();
        (start == end || !relevant.is_empty())
            && relevant.into_iter().all(|run| {
                expected.as_object().is_some_and(|properties| {
                    properties.iter().all(|(name, value)| {
                        name == "start"
                            || name == "end"
                            || name == "resolved_direction"
                            || run.get(name) == Some(value)
                    })
                })
            })
    })
}

fn verify_styles(
    prepared: PreparedModelTransaction,
    export: &Export,
    replaced: Range<usize>,
    paragraphs: bool,
    before: &Document,
) -> Result<PreparedModelTransaction, ModelTransactionError> {
    let PreparedPublication::State(state) = &prepared.publication else {
        return Ok(prepared);
    };
    let inline = (!paragraphs)
        .then_some(export.inline_character_runs.as_ref())
        .flatten();
    let expected_characters = inline.unwrap_or(&export.character_runs);
    let (actual, paragraph_runs) = style_runs_in_context(
        &state.projection,
        &(replaced.start..replaced.start + export.source_plain_text.len()),
        inline.is_none(),
    )?;
    let actual_breaks = state
        .projection
        .hard_breaks_for_region(&(replaced.start..replaced.start + export.source_plain_text.len()))
        .into_iter()
        .map(|offset| offset - replaced.start)
        .collect::<Vec<_>>();
    let expected_breaks = export
        .hard_breaks
        .iter()
        .copied()
        .filter(|offset| *offset < export.source_plain_text.len())
        .collect::<Vec<_>>();
    if actual_breaks != expected_breaks
        || !styles_match(expected_characters, &actual)
        || paragraphs && !styles_match(&export.paragraph_runs, &paragraph_runs)
    {
        return Err(DocumentError::UnsupportedFormatting.into());
    }
    if !export.inline_links.is_empty() {
        let candidate = before.prepared_candidate_document(&prepared)?;
        for (start, end, destination, title) in &export.inline_links {
            let range = replaced.start + start..replaced.start + end;
            let Some(link) = candidate.link_snapshot_at(candidate.text_point(range.start)?)? else {
                return Err(DocumentError::UnsupportedFormatting.into());
            };
            if link.destination != *destination
                || range.end > link.range.end
                || candidate.link_title(&link)? != *title
            {
                return Err(DocumentError::UnsupportedFormatting.into());
            }
        }
    }
    let inserted_end = replaced.start + export.source_plain_text.len();
    // A regional candidate retains all presentation outside its proven parse
    // windows. Within them, the unselected prefix and suffix still require the
    // same resolved-style verification as a complete candidate: authored
    // delimiters may otherwise change untouched text in the edited paragraph.
    let (old_window, new_window) = prepared
        .reprojected_region
        .as_ref()
        .filter(|(old, new)| {
            old.start == new.start
                && old.start <= replaced.start
                && replaced.end <= old.end
                && new.start <= replaced.start
                && inserted_end <= new.end
                && old.end - replaced.end == new.end - inserted_end
        })
        .cloned()
        .unwrap_or_else(|| {
            (
                0..before.projection().text_tree().byte_len(),
                0..state.projection.text_tree().byte_len(),
            )
        });
    for (old_range, new_range) in [
        (
            old_window.start..replaced.start,
            new_window.start..replaced.start,
        ),
        (replaced.end..old_window.end, inserted_end..new_window.end),
    ] {
        if old_range.is_empty() {
            continue;
        }
        let (old_character, old_paragraph) = style_runs(before.projection(), &old_range)?;
        let (new_character, new_paragraph) = style_runs(&state.projection, &new_range)?;
        if !styles_match(&old_character, &new_character)
            || !styles_match(&old_paragraph, &new_paragraph)
        {
            return Err(DocumentError::UnsupportedFormatting.into());
        }
    }
    Ok(prepared)
}

#[cfg(test)]
mod tests {
    use super::super::super::Encoding;
    use super::*;

    fn open(source: &[u8], format: Format) -> Document {
        Document::from_bytes_with_file_format(
            source.to_vec(),
            Encoding::Utf8,
            format,
            FileFormat::Unix,
        )
        .unwrap()
    }
    #[test]
    fn local_source_bands_export_the_same_bytes_as_the_whole_document() {
        let sources = [
            "# Title\n\nPara **bold** and _it_ with `code` and [link](u).\nMore *text* here.\n\n- a **b**\n- c\n  continued\n\n> quote **q**\n> more\n\nSetext\n===\n\n1. one\n2. *two*\n",
            "intro\n\n```\ncode\n```\n\n***x*** and __y__ ~~z~~\n\n| a | b |\n| - | - |\n| 1 | 2 |\n\n![img](p.png) after\n",
        ];
        let mut compared = 0;
        for source in sources {
            let document = open(source.as_bytes(), Format::Markdown);
            let text = document.owned_text();
            let whole = 0..document.source_byte_len();
            let boundaries: Vec<usize> = (0..=text.len())
                .filter(|at| text.is_char_boundary(*at))
                .collect();
            for (index, &start) in boundaries.iter().enumerate() {
                for &end in boundaries[index + 1..].iter().step_by(3) {
                    let range = start..end;
                    let Ok(hull) = source_hull(&document, &range) else {
                        continue;
                    };
                    for blocks in [true, false] {
                        let local = selected_source(&document, &range, blocks);
                        let expected = selected_markdown_source(
                            &document,
                            &range,
                            blocks,
                            hull.clone(),
                            whole.clone(),
                        );
                        assert_eq!(
                            local.ok(),
                            expected.ok(),
                            "{source:?} {range:?} blocks={blocks}"
                        );
                        compared += 1;
                    }
                }
            }
        }
        assert!(compared > 1000, "{compared}");
    }

    fn export(document: &Document, text: &str) -> (ClipboardFragment, Export) {
        let start = document.owned_text().find(text).unwrap();
        let fragment = document
            .clipboard_fragment(start..start + text.len())
            .unwrap();
        let value = serde_json::from_str(fragment.json()).unwrap();
        (fragment, value)
    }
    fn paste_empty(fragment: &ClipboardFragment, value: &Export, format: Format) -> Document {
        let mut target = open(b"", format);
        let prepared = target
            .prepare_clipboard_fragment(0..0, fragment, &value.source_plain_text)
            .unwrap()
            .unwrap();
        target.commit_model_transaction(prepared).unwrap();
        target
    }

    #[test]
    fn full_selection_retains_original_source_bytes_and_roundtrips_undo() {
        for (format, source) in [(
            Format::Markdown,
            b"# Title\n\n__bold__ and `code`\n".as_slice(),
        )] {
            let original = open(source, format);
            let fragment = original.clipboard_fragment(0..original.text_len()).unwrap();
            let value: Export = serde_json::from_str(fragment.json()).unwrap();
            assert_eq!(value.source_bytes, source);
            let imported = ClipboardFragment::from_json(fragment.json(), &original.owned_text()).unwrap();
            let mut pasted = paste_empty(&imported, &value, format);
            assert_eq!(pasted.source_bytes(), source);
            assert!(pasted.undo());
            assert!(pasted.source_bytes().is_empty());
            assert!(pasted.redo());
            assert_eq!(pasted.source_bytes(), source);
        }
    }

    #[test]
    fn partial_markdown_preserves_authored_delimiters_and_clipped_content() {
        let original = open(b"before __bold text__ after", Format::Markdown);
        let (fragment, value) = export(&original, "old");
        assert_eq!(value.source_text, "__old__");
        assert_eq!(value.character_runs[0]["bold"], true);
        let pasted = paste_empty(&fragment, &value, Format::Markdown);
        assert_eq!(pasted.source_bytes(), b"__old__");
    }

    #[test]
    fn native_linewise_rich_replacement_retains_joined_line_and_authored_source() {
        let original = open(b"__X__\n\n*Y*", Format::Markdown);
        let fragment = original
            .clipboard_fragment(0..original.text_len())
            .unwrap()
            .with_register("X\nY\n", 2, &[1, 3]);
        let source = b"before\n\nabcdef\n\nuntouched \\*tail\\*";
        let mut target = open(source, Format::Markdown);
        let selected = target.owned_text().find("bc").unwrap();
        let (prepared, caret) = target
            .prepare_native_clipboard_replacement(
                selected..selected + 2,
                &fragment,
                "X\nY\n",
                false,
            )
            .unwrap()
            .unwrap();
        assert_eq!(target.source_bytes(), source, "preparation is read-only");
        assert_eq!(caret, "before\nX\nY\n".len());
        target.commit_model_transaction(prepared).unwrap();
        assert_eq!(target.owned_text(), "before\nX\nY\nadef\nuntouched *tail*");
        let saved = target.source_bytes();
        assert_eq!(
            saved,
            b"before\n\n__X__\n\n*Y*\n\nadef\n\nuntouched \\*tail\\*"
        );
        let reopened = open(&saved, Format::Markdown);
        assert_eq!(reopened.owned_text(), target.owned_text());
        let style = crate::layout::DocumentLayoutStyles::semantic_character_at(
            reopened.projection(),
            "before\n".len(),
            false,
        )
        .unwrap();
        assert!(style.bold);
        assert!(target.undo());
        assert_eq!(target.source_bytes(), source);
        assert!(target.redo());
        assert_eq!(target.source_bytes(), saved);
    }

    #[test]
    fn native_linewise_rich_replacement_preserves_empty_line_at_document_start() {
        let original = open(b"__X__\n\n*Y*", Format::Markdown);
        let fragment = original
            .clipboard_fragment(0..original.text_len())
            .unwrap()
            .with_register("X\nY\n", 2, &[1, 3]);
        for (selected, expected, saved) in [
            (0..2, "X\nY\ncdef", b"__X__\n\n*Y*\n\ncdef".as_slice()),
            (0..6, "X\nY\n", b"__X__\n\n*Y*\n\n".as_slice()),
        ] {
            let mut target = open(b"abcdef", Format::Markdown);
            let (prepared, caret) = target
                .prepare_native_clipboard_replacement(selected, &fragment, "X\nY\n", false)
                .unwrap()
                .unwrap();
            assert_eq!(caret, 4);
            target.commit_model_transaction(prepared).unwrap();
            assert_eq!(target.owned_text(), expected);
            assert_eq!(target.source_bytes(), saved);
            assert_eq!(open(saved, Format::Markdown).owned_text(), expected);
        }
    }

    #[test]
    fn native_linewise_rich_replacement_keeps_unselected_source_between_its_patches() {
        let original = open(b"__X__", Format::Markdown);
        let fragment = original
            .clipboard_fragment(0..original.text_len())
            .unwrap()
            .with_register("X\n", 2, &[1]);
        let prefix = "untouched ".repeat(1_024);
        let source = format!("{prefix}selected tail");
        let mut target = open(source.as_bytes(), Format::Markdown);
        let (prepared, caret) = target
            .prepare_native_clipboard_replacement(
                prefix.len()..prefix.len() + "selected".len(),
                &fragment,
                "X\n",
                false,
            )
            .unwrap()
            .unwrap();
        assert_eq!(prepared.summary.source_patches.len(), 2);
        assert_eq!(prepared.summary.source_patches[0].range(), 0..0);
        assert_eq!(
            prepared.summary.source_patches[1].range(),
            prefix.len()..prefix.len() + "selected".len(),
        );
        assert_eq!(caret, 2);
        target.commit_model_transaction(prepared).unwrap();
        assert_eq!(
            target.source_bytes(),
            format!("__X__\n\n{prefix} tail").as_bytes()
        );
    }

    #[test]
    fn native_linewise_rich_replacement_retains_selected_line_placeholder() {
        let original = open(b"__X__", Format::Markdown);
        let fragment = original
            .clipboard_fragment(0..original.text_len())
            .unwrap()
            .with_register("X\n", 2, &[1]);
        let source = b"abc\n\ndef";
        let mut target = open(source, Format::Markdown);
        let (prepared, caret) = target
            .prepare_native_clipboard_replacement(0..4, &fragment, "X\n", true)
            .unwrap()
            .unwrap();
        assert_eq!(caret, 2);
        target.commit_model_transaction(prepared).unwrap();
        assert_eq!(target.owned_text(), "X\n\ndef");
        assert_eq!(target.source_bytes(), b"__X__\n\n\n\ndef");
        let saved = target.source_bytes();
        let reopened = open(&saved, Format::Markdown);
        assert_eq!(reopened.owned_text(), target.owned_text());
        let style = crate::layout::DocumentLayoutStyles::semantic_character_at(
            reopened.projection(),
            0,
            false,
        )
        .unwrap();
        assert!(style.bold);
        assert!(target.undo());
        assert_eq!(target.source_bytes(), source);
        assert!(target.redo());
        assert_eq!(target.source_bytes(), saved);
    }

    #[test]
    fn native_characterwise_rich_replacement_fills_selected_line_placeholder() {
        let original = open(b"__X__", Format::Markdown);
        let fragment = original.clipboard_fragment(0..original.text_len()).unwrap();
        let source = b"abc\n\ndef";
        let mut target = open(source, Format::Markdown);
        let (prepared, caret) = target
            .prepare_native_clipboard_replacement(0..4, &fragment, "X", true)
            .unwrap()
            .unwrap();
        assert_eq!(caret, 1);
        target.commit_model_transaction(prepared).unwrap();
        assert_eq!(target.owned_text(), "X\ndef");
        assert_eq!(target.source_bytes(), b"__X__\n\ndef");
        let saved = target.source_bytes();
        let reopened = open(&saved, Format::Markdown);
        assert_eq!(reopened.owned_text(), target.owned_text());
        let style = crate::layout::DocumentLayoutStyles::semantic_character_at(
            reopened.projection(),
            0,
            false,
        )
        .unwrap();
        assert!(style.bold);
        assert!(target.undo());
        assert_eq!(target.source_bytes(), source);
        assert!(target.redo());
        assert_eq!(target.source_bytes(), saved);
    }

    #[test]
    fn rectangular_clipboard_owns_only_selected_source_segments_and_resolved_styles() {
        let empty = open(b"", Format::Markdown);
        let empty_fragment = empty.clipboard_fragment_rows(&[vec![0..0]]).unwrap();
        let empty_value: Export = serde_json::from_str(empty_fragment.json()).unwrap();
        assert!(empty_value.source_text.is_empty());
        assert!(empty_value.source_segments.is_empty());
        for (format, source) in [(Format::Markdown, "__ab__ outside-one\n\n__cd__ outside-two")] {
            let original = open(source.as_bytes(), format);
            let second = original.owned_text().find("cd").unwrap();
            let fragment = original
                .clipboard_fragment_rows(&[vec![0..2], vec![second..second + 2]])
                .unwrap();
            let value: Export = serde_json::from_str(fragment.json()).unwrap();
            assert_eq!(value.plain_text, "ab\ncd");
            assert_eq!(value.register_kind, 3);
            assert_eq!(value.source_segments.len(), 2);
            assert!(!fragment.json().contains("outside"));
            assert!(ClipboardFragment::from_json(fragment.json(), "ab\ncd").is_ok());
            for (index, segment) in value.source_segments.iter().enumerate() {
                assert_eq!(segment.row, index);
                assert_eq!(segment.start, index * 3);
                assert_eq!(segment.end, index * 3 + 2);
                assert_eq!(segment.fragment.character_runs[0]["bold"], true);
                let own_fragment =
                    ClipboardFragment(Arc::from(serde_json::to_string(&segment.fragment).unwrap()));
                let pasted = paste_empty(&own_fragment, &segment.fragment, format);
                assert_eq!(pasted.source_bytes(), segment.fragment.source_bytes);
                assert_eq!(pasted.owned_text(), &value.plain_text[segment.start..segment.end]);
            }
            assert_eq!(original.source_bytes(), source.as_bytes());
        }
    }

    #[test]
    fn passive_html_import_retains_inline_styles_without_html_document_mode() {
        let (fragment, text) = ClipboardFragment::from_html_utf8(
            b"<style>p{color:green}</style><script>bad()</script><p><b>A&amp;B</b> <span style='color:#ff0000'>red</span></p>",
        ).unwrap();
        assert_eq!(text, "A&B red");
        let value: Export = serde_json::from_str(fragment.json()).unwrap();
        assert!(value.is_rich);
        assert_eq!(value.source_format, 1);
        assert_eq!(value.source_bytes, text.as_bytes());
        assert_eq!(value.character_runs[0]["bold"], true);
        assert!(value
            .character_runs
            .iter()
            .any(|run| run["foreground"]["red"] == 1.0 && run["foreground"]["green"] == 0.0));
        assert!(ClipboardFragment::from_json(fragment.json(), &text).is_ok());
        assert!(fragment.can_insert_rich_source(Format::Markdown, &text));
        assert!(!fragment.can_insert_rich_source(Format::PlainText, &text));
    }

    #[test]
    fn normalized_html_markdown_reuses_inline_writer_and_retains_breaks() {
        let (fragment, plain) = ClipboardFragment::from_html_utf8(
            b"<p><b><i>A * B &amp; C</i></b><br>next</p><p>last</p>",
        )
        .unwrap();
        assert_eq!(plain, "A * B & C\nnext\nlast");
        let mut document = open(b"", Format::Markdown);
        let prepared = document
            .prepare_clipboard_fragment(0..0, &fragment, &plain)
            .unwrap()
            .unwrap();
        document.commit_model_transaction(prepared).unwrap();
        let saved = document.source_bytes();
        assert!(std::str::from_utf8(&saved)
            .unwrap()
            .contains(r"***A * B & C***"));
        let reopened = open(&saved, Format::Markdown);
        for document in [&document, &reopened] {
            assert_eq!(document.owned_text(), plain);
            assert_eq!(
                document
                    .projection()
                    .hard_breaks_for_region(&(0..plain.len())),
                vec![9, 14]
            );
            let style = crate::layout::DocumentLayoutStyles::semantic_character_at(
                document.projection(),
                0,
                false,
            )
            .unwrap();
            assert!(style.bold);
            assert_eq!(style.slant, super::super::super::FontSlant::Italic);
        }
    }

    #[test]
    fn quote_transform_reuses_verified_clipboard_text() {
        use crate::document::{measure_document_work, FORMATTED_TEXT_BUFFER_BYTES};

        let text = format!("{}'é", "x".repeat(FORMATTED_TEXT_BUFFER_BYTES));
        let document = open(text.as_bytes(), Format::PlainText);
        let fragment = document.clipboard_fragment(0..text.len()).unwrap();
        let ((plain, _), work) = measure_document_work(|| {
            fragment.transform_quotes(None, |ch, _| ch).unwrap()
        });
        assert_eq!(plain, text);
        assert_eq!(work.formatted_compatibility_materialized_bytes, 0);
    }

    #[test]
    fn normalized_html_quote_transform_retains_break_offsets_and_styles() {
        let (fragment, _) =
            ClipboardFragment::from_html_utf8(b"<p><b>\"bold\"</b><br>next</p><p>last</p>")
                .unwrap();
        let (text, transformed) = fragment
            .transform_quotes(
                None,
                |character, _| {
                    if character == '\"' {
                        '“'
                    } else {
                        character
                    }
                },
            )
            .unwrap();
        let value: Export = serde_json::from_str(transformed.json()).unwrap();
        assert!(value.is_rich);
        assert_eq!(text, "“bold“\nnext\nlast");
        assert_eq!(value.hard_breaks, vec![10, 15]);
        assert_eq!(value.character_runs[0]["bold"], true);
        assert_eq!(value.character_runs[0]["end"], 10);
    }

    #[test]
    fn passive_html_import_resolves_natural_paragraph_direction() {
        let (fragment, _) = ClipboardFragment::from_html_utf8(
            "<p style='text-align:end'>العربية Latin</p>".as_bytes(),
        )
        .unwrap();
        let value: Export = serde_json::from_str(fragment.json()).unwrap();
        assert_eq!(value.paragraph_runs[0]["base_direction"], "Natural");
        assert_eq!(value.paragraph_runs[0]["resolved_direction"], "RightToLeft");
        assert_eq!(value.paragraph_runs[0]["alignment"], "End");
    }

    #[test]
    fn stale_plain_sidecar_and_invalid_ranges_are_rejected() {
        let original = open(b"__bold__", Format::Markdown);
        let (fragment, _) = export(&original, "bold");
        assert!(ClipboardFragment::from_json(fragment.json(), "different").is_err());
        assert!(ClipboardFragment::from_json("{}", "bold").is_err());
        assert!(original.clipboard_fragment(3..1).is_err());
        let emoji = open("👩‍💻".as_bytes(), Format::Markdown);
        assert!(emoji.clipboard_fragment(0..4).is_err());
    }
}

impl Document {
    fn table_field_text(&self, cell: &MarkdownTableCell) -> Result<String, DocumentError> {
        let mut text = self
            .projection()
            .text_tree()
            .slice(cell.range.clone())
            .map_err(DocumentError::FormattedTextStorage)?;
        if let Some(children) = &cell.nested {
            for child in children.iter().rev() {
                let mut grid = String::new();
                for (r, row) in child.rows.iter().enumerate() {
                    if r != 0 {
                        grid.push('\n');
                    }
                    for (c, field) in row.cells.iter().enumerate() {
                        if c != 0 {
                            grid.push('\t');
                        }
                        if !field.missing {
                            grid.push_str(&self.table_field_text(field)?);
                        }
                    }
                }
                text.replace_range(
                    child.range.start - cell.range.start..child.range.end - cell.range.start,
                    &grid,
                );
            }
        }
        Ok(text)
    }

    pub fn table_clipboard_fragment(
        &self,
        table: u64,
        rows: Range<usize>,
        columns: Range<usize>,
    ) -> Result<(ClipboardFragment, String), DocumentError> {
        if !self.format().is_markdown() {
            return Err(DocumentError::UnsupportedFormatting);
        }
        let table = self
            .projection()
            .table_by_id(table)
            .ok_or(DocumentError::UnsupportedTableEdit("The table changed."))?;
        if rows.is_empty()
            || columns.is_empty()
            || rows.end > table.rows.len()
            || columns.end > table.columns.len()
        {
            return Err(DocumentError::UnsupportedTableEdit(
                "The cell selection changed.",
            ));
        }
        if rows.len().saturating_mul(columns.len()) > MAX_HTML_TABLE_SLOTS {
            return Err(DocumentError::UnsupportedTableEdit(
                "The selected table is too large to copy.",
            ));
        }
        let mut cells = Vec::new();
        let mut texts = Vec::new();
        let mut bytes_left = 64 * 1024 * 1024usize;
        for r in rows.clone() {
            let mut fragments = Vec::new();
            let mut strings = Vec::new();
            for c in columns.clone() {
                let cell = &table.rows[r].cells[c];
                let nested = cell.nested.is_some();
                let mut value = if nested {
                    Export::tabular(self.table_field_text(cell)?, Vec::new())
                } else {
                    let fragment = self.clipboard_fragment(cell.range.clone())?;
                    bytes_left = bytes_left.checked_sub(fragment.json().len()).ok_or(
                        DocumentError::UnsupportedTableEdit(
                            "The selected table is too large to copy.",
                        ),
                    )?;
                    serde_json::from_str(fragment.json())
                        .map_err(|_| DocumentError::UnsupportedFormatting)?
                };
                if let Some(h) = &cell.html {
                    if !rows.contains(&h.row)
                        || !columns.contains(&h.column)
                        || h.row + h.rowspan > rows.end
                        || h.column + h.colspan > columns.end
                    {
                        return Err(DocumentError::UnsupportedTableEdit(
                            "Select the entire spanning cell.",
                        ));
                    }
                }
                if !cell.missing {
                    let (height, width) = cell
                        .html
                        .as_ref()
                        .map_or((1, 1), |h| (h.rowspan, h.colspan));
                    value.table_cell = Some(CellGeometry {
                        rows: height,
                        columns: width,
                        header: table.cell_header(r, c),
                        nested,
                    });
                }
                strings.push(value.plain_text.clone());
                fragments.push(value);
            }
            texts.push(strings);
            cells.push(fragments);
        }
        let plain_text = tabular_text(&texts);
        let export = Export::tabular(plain_text.clone(), cells);
        let json =
            serde_json::to_string(&export).map_err(|_| DocumentError::UnsupportedFormatting)?;
        if json.len() > 64 * 1024 * 1024 {
            return Err(DocumentError::UnsupportedFormatting);
        }
        Ok((ClipboardFragment(Arc::from(json)), plain_text))
    }
}

impl Export {
    fn tabular(plain_text: String, cells: Vec<Vec<Self>>) -> Self {
        Self {
            schema_version: 1,
            source_plain_text: plain_text.clone(),
            image_plain_text: None,
            requires_source_semantics: true,
            hard_breaks: plain_text.match_indices('\n').map(|(at, _)| at).collect(),
            register_kind: 1,
            is_rich: true,
            source_text: plain_text.clone(),
            source_bytes: plain_text.as_bytes().to_vec(),
            source_format: 1,
            encoding: 1,
            file_format: 1,
            inline_source_bytes: Vec::new(),
            embedded_source_bytes: Vec::new(),
            character_runs: Vec::new(),
            inline_character_runs: None,
            inline_links: Vec::new(),
            paragraph_runs: Vec::new(),
            source_segments: Vec::new(),
            table_cells: cells,
            table_cell: None,
            plain_text,
        }
    }
}

#[cfg(test)]
mod image_tests {
    use super::super::super::Encoding;
    use super::*;
    #[test]
    fn images_roundtrip_private_clipboard_with_passive_plain_text_fallback() {
        for source in [
            "before ![cat](cat.png) after",
            "before ![cat][id] after\n\n[id]: cat.png",
        ] {
            let document =
                Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, Format::Markdown)
                    .unwrap();
            let fragment = document.clipboard_fragment(7..10).unwrap();
            let fallback = fragment.image_plain_text().unwrap();
            assert_eq!(fallback, "![cat](<cat.png>)");
            let imported = ClipboardFragment::from_json(fragment.json(), &fallback).unwrap();
            let text = imported.register_parts().0;
            let mut target =
                Document::from_bytes(Vec::new(), Encoding::Utf8, Format::Markdown).unwrap();
            let prepared = target
                .prepare_clipboard_fragment(0..0, &imported, &text)
                .unwrap()
                .unwrap();
            target.commit_model_transaction(prepared).unwrap();
            assert_eq!(target.owned_text(), "\u{fffc}");
            assert_eq!(
                target
                    .image_snapshot_at(target.text_point(0).unwrap())
                    .unwrap()
                    .unwrap()
                    .destination,
                "cat.png"
            );
        }
    }
}
