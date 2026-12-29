use super::encoding::DecodingDiagnostic;
use provenance_runs::{ProvenanceIndex, ProvenanceRun};

use super::formatted_text::{
    FormattedTextError, FormattedTextSnapshotIdentity, FormattedTextTree, LeafBoundarySide,
    LogicalGraphemeSnapshot,
};
use super::line_endings::{LogicalUnit, NormalizedText};
use super::position::ProjectedAnchorBacking;
use super::range_index::{IntervalRangeStore, OrderedRangeStore, RangeSpliceStats, RangedItem};
use super::style::{
    BlockProperties, CharacterProperties, DocumentStyleAssignment, SemanticInlineStyle,
    StyleApplication, StyleId, StyleSheet,
};
use super::{
    Association, BoundaryAffinity, DeletionRecovery, DocumentId, MappingOutcome, PositionDomain,
    PositionError, PositionMap, ProjectedBlockBoundary, ProjectedLeafBoundary, Revision,
    SourceAnchorProvenance, SourcePartId, TextAnchor, TextEdit, TextPoint, UnresolvableAnchor,
};
use std::fmt;
use std::ops::Range;
use std::sync::{Arc, OnceLock};
use unicode_segmentation::UnicodeSegmentation;

mod hard_lines;
mod identity;
mod markdown_builder;
mod markdown_html;
mod markdown_html_tables;
mod provenance_runs;
mod source_map;
mod splice;
mod styles;
mod tables;
#[cfg(test)]
mod tests;
mod types;

pub use hard_lines::*;
use identity::*;
pub(crate) use markdown_builder::*;
pub use source_map::*;
pub(crate) use splice::*;
use tables::table_presentation_lines;
pub use types::*;

/// Disposable automatic styles are separate from semantic spans and configuration.
#[derive(Clone, Debug)]
struct MarkdownCodePresentation {
    sheet: Arc<StyleSheet>,
    spans: IntervalRangeStore<StyleSpan>,
}

/// Immutable formatted projection consumed by commands and layout.
#[derive(Clone, Debug)]
pub struct FormattedDocument {
    revision: Revision,
    tables: super::TableRows<super::MarkdownTable>,
    table_lines: Option<OrderedRangeStore<HardLine>>,
    /// Canonical persistent formatted-text representation.
    text: FormattedTextTree,
    /// Lazily materialized compatibility view. Every snapshot stays wholly
    /// tree-backed until a legacy caller explicitly requests `text()`.
    flat_text: Arc<OnceLock<Arc<str>>>,
    comment_context_cache: super::comment_context::SharedCommentContextCache,
    block_fingerprints: BlockFingerprintCache,
    blocks: OrderedRangeStore<Block>,
    /// Authoritative hard-line structure. This is intentionally distinct from
    /// both the block tree and the text tree's lexical U+000A aggregates. The
    /// paragraphs may contain several explicit breaks, and flow-normalized
    /// paragraphs may consume several physical source lines. This index is
    /// populated independently from paragraph identity. A pipeline may also retain U+000A as ordinary
    /// content (for example forced legacy-Mac input).
    hard_lines: OrderedRangeStore<HardLine>,
    styles: IntervalRangeStore<StyleSpan>,
    inline_images: IntervalRangeStore<InlineImage>,
    inline_references: IntervalRangeStore<InlineReference>,
    /// Contributors and their source-keyed boundary index. Rich projections
    /// store one-to-one scalar text as runs that queries expand exactly.
    provenance: ProvenanceIndex,
    /// Literal runs are divisible encoding mappings; rich contributors retain
    /// their existing indivisible/relational meaning.
    literal_encoding: Option<super::Encoding>,
    source_ordered: bool,
    decoding_diagnostics: IntervalRangeStore<DecodingDiagnostic>,
    style_sheet: Arc<StyleSheet>,
    markdown_code_presentation: Option<Arc<MarkdownCodePresentation>>,
    document_style: DocumentStyleAssignment,
    source_content_start: usize,
    source_content_end: usize,
    source_insertion_end: usize,
}

impl PartialEq for FormattedDocument {
    fn eq(&self, other: &Self) -> bool {
        self.revision == other.revision
            && self.same_text(other)
            && self.tables == other.tables
            && self.blocks == other.blocks
            && self.hard_lines == other.hard_lines
            && self.inline_images == other.inline_images
            && self.inline_references == other.inline_references
            && self.styles == other.styles
            && self.provenance == other.provenance
            && self.literal_encoding == other.literal_encoding
            && self.decoding_diagnostics == other.decoding_diagnostics
            && self.style_sheet == other.style_sheet
            && self.document_style == other.document_style
            && self.source_content_start == other.source_content_start
            && self.source_content_end == other.source_content_end
            && self.source_insertion_end == other.source_insertion_end
    }
}

impl LogicalGraphemeSnapshot for FormattedDocument {
    fn text_len(&self) -> usize {
        self.text.byte_len()
    }

    fn is_logical_grapheme_boundary(&self, offset: usize) -> Result<bool, FormattedTextError> {
        logical_is_grapheme_boundary(&self.text, &self.hard_lines, &self.inline_images, offset)
    }

    fn next_logical_grapheme_boundary(
        &self,
        offset: usize,
    ) -> Result<Option<usize>, FormattedTextError> {
        logical_next_grapheme_boundary(&self.text, &self.hard_lines, &self.inline_images, offset)
    }

    fn previous_logical_grapheme_boundary(
        &self,
        offset: usize,
    ) -> Result<Option<usize>, FormattedTextError> {
        logical_previous_grapheme_boundary(
            &self.text,
            &self.hard_lines,
            &self.inline_images,
            offset,
        )
    }
}

impl FormattedDocument {
    pub(crate) fn inline_reference_items(&self) -> impl Iterator<Item = InlineReference> + '_ {
        self.inline_references.items()
    }
    pub fn inline_references_for_region(&self, range: &Range<usize>) -> Vec<InlineReference> {
        self.inline_references.query_touching(range)
    }
    pub(super) fn install_inline_images(&mut self, images: Vec<InlineImage>) {
        self.inline_images = IntervalRangeStore::new(images);
    }
    /// Indexed region query; does not scan or materialize unrelated images.
    pub(crate) fn inline_image_items(&self) -> impl Iterator<Item = InlineImage> + '_ {
        self.inline_images.items()
    }

    pub fn inline_images_for_region(&self, range: &Range<usize>) -> Vec<InlineImage> {
        self.inline_images.query_overlapping(range)
    }
    /// Image ranges are disjoint, so existence is a logarithmic index query.
    pub fn has_inline_images_in_region(&self, range: &Range<usize>) -> bool {
        !self.inline_images.overlapping_index_span(range).is_empty()
    }

    /// Image is a content-derived paragraph appearance. A prose paragraph
    /// containing any ordinary text keeps its source-selected assignment;
    /// headings, tables and list/quote treatment remain independent.
    /// Blocks outside containers often have equal attributes (headings, code
    /// blocks, table cells). Share one allocation per distinct value, as plain
    /// paragraphs already do; a later change to one block copies on write.
    fn share_block_attributes(&mut self) {
        fn share(blocks: &OrderedRangeStore<Block>) -> Option<OrderedRangeStore<Block>> {
            const DISTINCT: usize = 64;
            let mut shared: Vec<Arc<BlockAttributes>> = Vec::new();
            let mut changed = false;
            // `to_vec` reads the tree once; slice access would retain a flat copy.
            let blocks = blocks
                .to_vec()
                .into_iter()
                .map(|mut block| {
                    if block.containers.is_empty() {
                        if let Some(existing) = shared
                            .iter()
                            .find(|candidate| ***candidate == *block.attributes)
                        {
                            if !Arc::ptr_eq(existing, &block.attributes) {
                                block.attributes = existing.clone();
                                changed = true;
                            }
                        } else if shared.len() < DISTINCT {
                            shared.push(block.attributes.clone());
                        }
                    }
                    block
                })
                .collect::<Vec<_>>();
            changed.then(|| OrderedRangeStore::new(blocks))
        }
        if let Some(blocks) = share(&self.blocks) {
            self.blocks = blocks;
        }
    }

    fn assign_image_paragraph_styles(&mut self) {
        if self.inline_images.is_empty() {
            return;
        }
        let assign = |blocks: &OrderedRangeStore<Block>| {
            blocks
                .to_vec()
                .into_iter()
                .map(|mut block| {
                    if block.kind != BlockKind::Paragraph || block.style.0 != "Paragraph" {
                        return block;
                    }
                    let images = self.inline_images.query_overlapping(&block.range);
                    if images.is_empty() {
                        return block;
                    }
                    let mut body = String::new();
                    let mut at = block.range.start;
                    for image in images {
                        if image.range.start < at || image.range.end > block.range.end {
                            return block;
                        }
                        let Ok(gap) = self.text.slice(at..image.range.start) else {
                            return block;
                        };
                        if gap.contains('\u{fffc}') {
                            return block;
                        }
                        body.push_str(&gap);
                        body.push('\u{fffc}');
                        at = image.range.end;
                    }
                    let Ok(tail) = self.text.slice(at..block.range.end) else {
                        return block;
                    };
                    if tail.contains('\u{fffc}') {
                        return block;
                    }
                    body.push_str(&tail);
                    if body
                        .chars()
                        .all(|ch| ch == '\u{fffc}' || ch.is_whitespace())
                    {
                        block.style = "Image".into();
                    }
                    block
                })
                .collect()
        };
        self.blocks = OrderedRangeStore::new(assign(&self.blocks));
    }
    pub(super) fn visit_retained_memory(
        &self,
        visitor: &mut super::history_memory::MemoryVisitor<'_>,
    ) {
        let trace = std::env::var_os("VIEM_HISTORY_MEMORY_BREAKDOWN").is_some();
        let mut before = visitor.retained_bytes();
        self.text.visit_retained_memory(visitor);
        if trace {
            eprintln!("  text {}", visitor.retained_bytes() - before);
            before = visitor.retained_bytes();
        }
        visitor.arc(&self.flat_text, |_| {});
        if let Some(text) = self.flat_text.get() {
            visitor.arc(text, |_| {});
        }
        if trace {
            eprintln!("  flat {}", visitor.retained_bytes() - before);
            before = visitor.retained_bytes();
        }
        self.blocks.visit_retained_memory(visitor);
        if trace {
            eprintln!("  blocks {}", visitor.retained_bytes() - before);
            before = visitor.retained_bytes();
        }
        self.hard_lines.visit_retained_memory(visitor);
        if trace {
            eprintln!("  hard_lines {}", visitor.retained_bytes() - before);
            before = visitor.retained_bytes();
        }
        if let Some(lines) = &self.table_lines {
            lines.visit_retained_memory(visitor);
        }
        self.tables.visit_retained_memory(visitor);
        self.inline_images.visit_retained_memory(visitor);
        self.inline_references.visit_retained_memory(visitor);
        self.styles.visit_retained_memory(visitor);
        if trace {
            eprintln!("  styles {}", visitor.retained_bytes() - before);
            before = visitor.retained_bytes();
        }
        self.provenance.visit_retained_memory(visitor);
        if trace {
            eprintln!("  provenance {}", visitor.retained_bytes() - before);
            before = visitor.retained_bytes();
        }
        self.decoding_diagnostics.visit_retained_memory(visitor);

        visitor.arc(&self.style_sheet, |visitor| {
            visitor.owned(
                Arc::as_ptr(&self.style_sheet) as usize,
                1,
                self.style_sheet.owned_heap_bytes(),
            );
        });
        visitor.owned(
            self as *const Self as usize,
            0,
            self.document_style.style.0.capacity()
                + 16
                + self
                    .document_style
                    .direct_default_character
                    .owned_heap_bytes(),
        );
        if trace {
            eprintln!("  sheet/doc {}", visitor.retained_bytes() - before);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn from_parts(
        revision: Revision,
        flat_text: String,
        blocks: Vec<Block>,
        styles: Vec<StyleSpan>,
        provenance: Vec<ProvenanceSpan>,
        decoding_diagnostics: Vec<DecodingDiagnostic>,
        style_sheet: StyleSheet,
        source_content_start: usize,
        source_content_end: usize,
    ) -> Self {
        Self::from_parts_with(
            revision,
            flat_text,
            blocks,
            styles,
            provenance,
            decoding_diagnostics,
            style_sheet,
            source_content_start,
            source_content_end,
            true,
        )
    }

    /// `divisible` stores one-to-one scalar contributors as runs. Literal
    /// projections pass false: their contributors are already encoding runs.
    #[allow(clippy::too_many_arguments)]
    fn from_parts_with(
        revision: Revision,
        flat_text: String,
        blocks: Vec<Block>,
        styles: Vec<StyleSpan>,
        provenance: Vec<ProvenanceSpan>,
        decoding_diagnostics: Vec<DecodingDiagnostic>,
        style_sheet: StyleSheet,
        source_content_start: usize,
        source_content_end: usize,
        divisible: bool,
    ) -> Self {
        let flat_text: Arc<str> = flat_text.into();
        let text = FormattedTextTree::try_from_shared(flat_text.clone())
            .expect("a materialized Rust string has representable text-tree aggregates");
        // A caret seed contributes no character or source bytes. Its point
        // can lie inside the following break's contributor (an empty list
        // item's padding, for example) without reordering visible content.
        let mut previous_source = None;
        let source_ordered = provenance
            .iter()
            .filter(|span| !span.formatted.is_empty() || !span.source.is_empty())
            .all(|span| {
                let ordered = previous_source.is_none_or(|before| before <= span.source.start);
                previous_source = Some(span.source.start);
                ordered
            });
        let provenance = ProvenanceIndex::new(provenance, &flat_text, divisible);
        Self::from_indexed_parts(
            revision,
            flat_text,
            text,
            blocks,
            styles,
            provenance,
            source_ordered,
            decoding_diagnostics,
            style_sheet,
            source_content_start,
            source_content_end,
        )
    }

    /// `from_parts` for an adapter that compressed its contributors while
    /// emitting them.
    #[allow(clippy::too_many_arguments)]
    fn from_run_parts(
        revision: Revision,
        flat_text: String,
        blocks: Vec<Block>,
        styles: Vec<StyleSpan>,
        provenance: provenance_runs::RunBuilder,
        decoding_diagnostics: Vec<DecodingDiagnostic>,
        style_sheet: StyleSheet,
        source_content_start: usize,
        source_content_end: usize,
    ) -> Self {
        let (runs, source_ordered) = provenance.finish(&flat_text);
        let flat_text: Arc<str> = flat_text.into();
        let text = FormattedTextTree::try_from_shared(flat_text.clone())
            .expect("a materialized Rust string has representable text-tree aggregates");
        Self::from_indexed_parts(
            revision,
            flat_text,
            text,
            blocks,
            styles,
            ProvenanceIndex::from_runs(runs),
            source_ordered,
            decoding_diagnostics,
            style_sheet,
            source_content_start,
            source_content_end,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn from_indexed_parts(
        revision: Revision,
        flat_text: Arc<str>,
        text: FormattedTextTree,
        blocks: Vec<Block>,
        styles: Vec<StyleSpan>,
        provenance: ProvenanceIndex,
        source_ordered: bool,
        decoding_diagnostics: Vec<DecodingDiagnostic>,
        style_sheet: StyleSheet,
        source_content_start: usize,
        source_content_end: usize,
    ) -> Self {
        let document_style = DocumentStyleAssignment::new(style_sheet.base_paragraph.clone());
        // Seed paragraph boundary records here. Adapters with explicit
        // intra-paragraph hard breaks install their complete hard-line
        // partition before publication through `Document`. Keeping this seed
        // checked rejects malformed paragraph separators in release builds.
        let hard_lines = seed_hard_lines_from_current_blocks(&blocks, flat_text.as_ref())
            .expect("private projectors emit a valid current-adapter hard-line partition");
        // A tree built from one small buffer shares it, so the compatibility
        // view costs nothing. Large text is copied into bounded buffers, and
        // retaining the construction string would double the snapshot.
        let compatibility_text = Arc::new(OnceLock::new());
        if flat_text.len() <= super::FORMATTED_TEXT_BUFFER_BYTES {
            compatibility_text
                .set(flat_text)
                .expect("a fresh compatibility cell is empty");
        }
        Self {
            revision,
            text,
            flat_text: compatibility_text,
            comment_context_cache: super::comment_context::fresh_cache(),
            block_fingerprints: BlockFingerprintCache::default(),
            tables: Default::default(),
            table_lines: None,
            blocks: OrderedRangeStore::new(blocks),
            hard_lines: OrderedRangeStore::new(hard_lines),
            styles: IntervalRangeStore::new(styles),
            inline_images: IntervalRangeStore::new(Vec::new()),
            inline_references: IntervalRangeStore::new(Vec::new()),
            provenance,
            literal_encoding: None,
            source_ordered,
            decoding_diagnostics: IntervalRangeStore::new(decoding_diagnostics),
            style_sheet: Arc::new(style_sheet),
            markdown_code_presentation: None,
            document_style,
            source_content_start,
            source_content_end,
            source_insertion_end: source_content_end,
        }
    }

    pub fn presentation_line_count(&self) -> usize {
        self.table_lines.as_ref().unwrap_or(&self.hard_lines).len()
    }

    /// O(1) proof that semantic line boundaries and their identities are
    /// unchanged. Equal UTF-8 alone is insufficient after line-ending policy
    /// or projection changes; a false result only declines cache reuse.
    pub(crate) fn shares_presentation_lines_with(&self, other: &Self) -> bool {
        self.table_lines
            .as_ref()
            .unwrap_or(&self.hard_lines)
            .shares_storage_with(other.table_lines.as_ref().unwrap_or(&other.hard_lines))
    }

    pub fn presentation_line_range(&self, index: usize) -> Option<Range<usize>> {
        self.table_lines
            .as_ref()
            .unwrap_or(&self.hard_lines)
            .get(index)
            .map(|line| line.range)
    }

    pub fn presentation_line_at_offset(&self, offset: usize) -> Option<usize> {
        if offset > self.text.byte_len() {
            return None;
        }
        let lines = self.table_lines.as_ref().unwrap_or(&self.hard_lines);
        // The persistent store answers this in logarithmic time; slicing it
        // would flatten every line of the document on the first lookup after
        // each edit.
        lines.partition_point_start(offset + 1).checked_sub(1)
    }

    pub fn revision(&self) -> Revision {
        self.revision
    }

    /// Byte length of the formatted text, without materializing it.
    pub fn text_len(&self) -> usize {
        self.text.byte_len()
    }

    /// Copy the complete formatted text without caching it in the snapshot.
    pub fn owned_text(&self) -> String {
        self.text.flatten()
    }

    pub fn text(&self) -> &str {
        self.flat_text
            .get_or_init(|| Arc::from(self.text.flatten()))
            .as_ref()
    }

    /// The flat text for a whole-text scan that must not leave a copy in this
    /// snapshot: the cached copy when there is one, otherwise a transient one.
    pub(crate) fn scan_text(&self) -> std::borrow::Cow<'_, str> {
        match self.flat_text.get() {
            Some(text) => std::borrow::Cow::Borrowed(text.as_ref()),
            None => std::borrow::Cow::Owned(self.text.flatten()),
        }
    }

    /// Canonical persistent UTF-8 tree for logarithmic text lookup. Its legacy
    /// U+000A aggregates are lexical only; pipeline-defined hard lines are
    /// exposed by [`Self::hard_line_range`] and related methods. The flat
    /// [`Self::text`] view remains available while APIs migrate to
    /// snapshot-bound tree positions.
    pub fn text_tree(&self) -> &FormattedTextTree {
        &self.text
    }

    /// First source byte after any BOM.
    pub(crate) fn source_content_start(&self) -> usize {
        self.source_content_start
    }

    #[cfg(test)]
    pub(crate) fn shares_flat_text_with(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.flat_text, &other.flat_text)
    }

    #[cfg(test)]
    pub(crate) fn compatibility_text_is_materialized(&self) -> bool {
        self.flat_text.get().is_some()
    }

    /// Every block, as a flat compatibility copy that this snapshot then
    /// retains (and history with it). Editing paths use `blocks_for_region`,
    /// `block_count` or other bounded queries; work statistics count each copy.
    pub fn blocks(&self) -> &[Block] {
        self.blocks.compatibility_slice()
    }

    /// Every style span, as a retained flat compatibility copy; see `blocks`.
    pub fn style_spans(&self) -> &[StyleSpan] {
        self.styles.compatibility_slice()
    }

    /// Every block in order, streamed in bounded chunks that this snapshot
    /// does not retain, for complete verification passes.
    pub(crate) fn block_items(&self) -> impl Iterator<Item = Block> + '_ {
        self.blocks.items()
    }

    /// Every style span in order, streamed without a retained copy.
    pub(crate) fn style_span_items(&self) -> impl Iterator<Item = StyleSpan> + '_ {
        self.styles.items()
    }

    /// Whether both snapshots present the same formatted text, compared
    /// without flattening or retaining a compatibility copy of either.
    pub(crate) fn same_text(&self, other: &Self) -> bool {
        self.text.content_eq(&other.text)
    }

    /// A one-off copy of every block that this snapshot does not retain, for
    /// small temporary projections such as a regional parse.
    pub(crate) fn block_records(&self) -> Vec<Block> {
        self.blocks.to_vec()
    }

    /// A one-off copy of every style span; see `block_records`.
    pub(crate) fn style_span_records(&self) -> Vec<StyleSpan> {
        self.styles.to_vec()
    }

    /// Number of semantic hard lines in this exact projection. This is not
    /// derived from scalar values in [`Self::text`].
    pub fn hard_line_count(&self) -> usize {
        self.hard_lines.len()
    }

    /// Snapshot-absolute formatted range for one zero-based hard line in
    /// `O(log n)` time. The terminating hard-break item is excluded.
    pub fn hard_line_range(&self, line: usize) -> Option<Range<usize>> {
        self.hard_lines.get(line).map(|line| line.range)
    }

    /// Stable identity of one projected hard line, independent of the
    /// paragraph-bearing block which contains it.
    pub fn hard_line_id(&self, line: usize) -> Option<u64> {
        self.hard_lines.get(line).map(|line| line.id)
    }

    pub(crate) fn hard_line_snapshot(&self, document: DocumentId) -> HardLineSnapshot {
        HardLineSnapshot::new(document, self)
    }

    /// Resolve a valid formatted UTF-8 byte boundary to its zero-based hard
    /// line in `O(log n)`. A boundary immediately before an explicit hard break
    /// belongs to the preceding line; the boundary after it belongs to the
    /// following line. EOF belongs to the final line, including a trailing
    /// empty line. Literal U+000A content has no special treatment.
    pub fn hard_line_at_offset(&self, offset: usize) -> Option<usize> {
        if offset > self.text.byte_len() || !self.text.is_char_boundary(offset).ok()? {
            return None;
        }
        self.hard_lines.index_touching_point(offset)
    }

    pub(crate) fn hard_breaks_for_region(&self, range: &Range<usize>) -> Vec<usize> {
        self.hard_lines
            .query_touching(range)
            .iter()
            .filter_map(|line| line.separator_range())
            .filter(|separator| range.start <= separator.start && separator.end <= range.end)
            .map(|separator| separator.start)
            .collect()
    }

    /// First semantic difference from `other`, for shadow verification of a
    /// regional candidate against complete reprojection. Block identities,
    /// cached compatibility views and provenance are not compared, and the
    /// reads retain no flat copies in either snapshot.
    pub(crate) fn semantic_difference(&self, other: &Self) -> Option<String> {
        fn excerpt(text: &str, at: usize) -> &str {
            let mut start = at.saturating_sub(24);
            while !text.is_char_boundary(start) {
                start -= 1;
            }
            let mut end = (at + 24).min(text.len());
            while !text.is_char_boundary(end) {
                end += 1;
            }
            &text[start..end]
        }
        fn clipped(value: impl fmt::Debug) -> String {
            let text = format!("{value:?}");
            text.chars().take(600).collect()
        }
        let (left, right) = (self.text.flatten(), other.text.flatten());
        if left != right {
            let at = left
                .bytes()
                .zip(right.bytes())
                .position(|(a, b)| a != b)
                .unwrap_or(left.len().min(right.len()));
            return Some(format!(
                "text differs at byte {at}: regional {:?}, complete {:?}",
                excerpt(&left, at),
                excerpt(&right, at)
            ));
        }
        // Configuration overlays (direct formatting and deleted-style
        // fallbacks) are installed identically for every strategy when block
        // identities are reconciled, so `other` is compared through this
        // snapshot's style sheet and without direct formatting.
        let (left, right) = (self.blocks.to_vec(), other.blocks.to_vec());
        let structure = |block: &Block, sheet: &StyleSheet| {
            let mut attributes = (*block.attributes).clone();
            attributes.direct_formatting = None;
            if sheet.configuration_deleted(&attributes.style, true) {
                attributes.style = sheet.base_paragraph.clone();
            }
            (block.range.clone(), attributes)
        };
        if let Some((index, (a, b))) =
            left.iter().zip(&right).enumerate().find(|(_, (a, b))| {
                structure(a, &self.style_sheet) != structure(b, &self.style_sheet)
            })
        {
            let ((a_range, a), (b_range, b)) = (
                structure(a, &self.style_sheet),
                structure(b, &self.style_sheet),
            );
            let mut fields = Vec::new();
            macro_rules! field {
                ($name:literal, $left:expr, $right:expr) => {
                    if $left != $right {
                        fields.push(format!(
                            "{}: {} vs {}",
                            $name,
                            clipped(&$left),
                            clipped(&$right)
                        ));
                    }
                };
            }
            field!("range", a_range, b_range);
            field!("syntax", a.syntax, b.syntax);
            field!("kind", a.kind, b.kind);
            field!("style", a.style, b.style);
            field!("quote_depth", a.quote_depth, b.quote_depth);
            field!("list_loose", a.list_loose, b.list_loose);
            field!("list_editing", a.list_editing, b.list_editing);
            field!("task_checkbox", a.task_checkbox, b.task_checkbox);
            field!(
                "checkbox_insertable",
                a.checkbox_insertable,
                b.checkbox_insertable
            );
            field!("thematic_break", a.thematic_break, b.thematic_break);
            field!("markdown_html", a.markdown_html, b.markdown_html);
            field!("code_kind", a.code_kind, b.code_kind);
            field!("code_language", a.code_language, b.code_language);
            let containers = |attributes: &BlockAttributes| {
                attributes
                    .containers
                    .iter()
                    .map(|member| {
                        (
                            member.container.kind,
                            member.container.style.clone(),
                            member.starts_here,
                            member.ends_here,
                        )
                    })
                    .collect::<Vec<_>>()
            };
            field!("containers", containers(&a), containers(&b));
            if fields.is_empty() {
                fields.push(format!("attributes: {} vs {}", clipped(&a), clipped(&b)));
            }
            return Some(format!(
                "block {index} differs (regional vs complete): {}",
                fields.join("; ")
            ));
        }
        if left.len() != right.len() {
            return Some(format!(
                "regional has {} blocks, complete has {}",
                left.len(),
                right.len()
            ));
        }
        let (left, right) = (
            self.styles.items().collect::<Vec<_>>(),
            other.styles.items().collect::<Vec<_>>(),
        );
        if let Some((a, b)) = left.iter().zip(&right).find(|(a, b)| a != b) {
            return Some(format!(
                "style span differs: regional {}, complete {}",
                clipped(a),
                clipped(b)
            ));
        }
        if left.len() != right.len() {
            return Some(format!(
                "regional has {} style spans, complete has {}",
                left.len(),
                right.len()
            ));
        }
        let (left, right) = (self.hard_break_offsets(), other.hard_break_offsets());
        if left != right {
            let at = left
                .iter()
                .zip(&right)
                .position(|(a, b)| a != b)
                .unwrap_or(left.len().min(right.len()));
            return Some(format!(
                "hard breaks differ at index {at}: regional {:?}, complete {:?}",
                left.get(at),
                right.get(at)
            ));
        }
        None
    }

    pub(crate) fn hard_break_offsets(&self) -> Vec<usize> {
        self.hard_lines
            .get_range(&(0..self.hard_lines.len()))
            .expect("the complete hard-line range is valid")
            .into_iter()
            .filter_map(|line| line.separator_range().map(|separator| separator.start))
            .collect()
    }

    pub(crate) fn has_same_hard_line_structure(&self, other: &Self) -> bool {
        if self.hard_line_count() != other.hard_line_count() {
            return false;
        }
        let indices = 0..self.hard_line_count();
        let left = self
            .hard_lines
            .get_range(&indices)
            .expect("the complete hard-line range is valid");
        let right = other
            .hard_lines
            .get_range(&indices)
            .expect("the complete hard-line range is valid");
        left.iter().zip(&right).all(|(left, right)| {
            left.range == right.range && left.separator_length == right.separator_length
        })
    }

    /// Blocks touching a formatted region, located in `O(log n + k)` time.
    /// Touching rather than strict overlap preserves empty-paragraph geometry
    /// and the established paragraph-boundary layout semantics.
    pub(crate) fn blocks_for_region(&self, range: &Range<usize>) -> Vec<Block> {
        self.blocks.query_touching(range)
    }

    /// Find the nearest code paragraph without traversing unrelated paragraphs.
    /// Front matter has a fixed language and never supplies a creation default.
    pub(crate) fn default_code_language(&self, at: usize) -> Option<String> {
        let index = self.blocks.partition_point_start(at);
        let prior = self
            .blocks
            .find_navigation(0..index, true, |summary| summary.flags & 4 != 0);
        let found = prior.or_else(|| {
            self.blocks
                .find_navigation(index..self.blocks.len(), false, |summary| {
                    summary.flags & 4 != 0
                })
        });
        found
            .and_then(|index| self.blocks.get(index))
            .and_then(|block| block.code_language.clone())
    }

    pub(super) fn list_indentation_blocks(&self) -> &OrderedRangeStore<Block> {
        &self.blocks
    }

    pub(super) fn heading_after(&self, index: usize) -> Option<(usize, Block)> {
        let blocks = self.list_indentation_blocks();
        let index =
            blocks.find_navigation(index..blocks.len(), false, |summary| summary.flags & 8 != 0)?;
        Some((index, blocks.get(index)?))
    }

    /// Style spans with a non-empty intersection with a formatted region,
    /// located in `O(log n + k)` time. The `k` returned records are materialized
    /// with snapshot-absolute ranges and remain ordered by normalized span
    /// start (and stable input order for equal starts).
    pub(crate) fn block_count(&self) -> usize {
        self.blocks.len()
    }

    pub(crate) fn style_span_count(&self) -> usize {
        self.styles.len()
    }

    /// Style spans whose closed extent touches `range`, including empty ones.
    pub(crate) fn style_spans_touching(&self, range: &Range<usize>) -> Vec<StyleSpan> {
        self.styles.query_touching(range)
    }

    pub(crate) fn style_spans_for_region(&self, range: &Range<usize>) -> Vec<StyleSpan> {
        self.styles.query_overlapping(range)
    }

    pub(super) fn append_link_styles(&mut self, spans: Vec<StyleSpan>) {
        if spans.is_empty() {
            return;
        }
        let mut styles = self.styles.to_vec();
        styles.extend(spans);
        styles.sort_by_key(|span| span.range.start);
        self.styles = IntervalRangeStore::new(styles);
    }

    /// Malformed source ranges represented by visible opaque replacement
    /// items in this exact formatted snapshot.
    pub fn decoding_diagnostics(&self) -> &[DecodingDiagnostic] {
        self.decoding_diagnostics.compatibility_slice()
    }

    pub(crate) fn has_decoding_diagnostic_overlapping(&self, range: &Range<usize>) -> bool {
        self.decoding_diagnostics
            .query_touching(range)
            .into_iter()
            .any(|diagnostic| {
                diagnostic.formatted_range.start < range.end
                    && range.start < diagnostic.formatted_range.end
            })
    }

    pub(crate) fn decoding_diagnostics_for_region(
        &self,
        range: &Range<usize>,
    ) -> Vec<DecodingDiagnostic> {
        self.decoding_diagnostics.query_touching(range)
    }
}
pub(crate) fn project(
    normalized: &NormalizedText,
    format: Format,
    revision: Revision,
    source_content_start: usize,
    source_content_end: usize,
) -> FormattedDocument {
    project_with_start(
        normalized,
        format,
        revision,
        source_content_start,
        source_content_end,
        true,
    )
}

/// Project a band of complete source lines beginning at `source_content_start`.
/// A band inside a document can follow earlier blocks, so its leading blank
/// lines are not surplus document-start separators; a band at the document's
/// own content start is. Callers still verify the band against the document's
/// own projection.
pub(crate) fn project_band(
    normalized: &NormalizedText,
    format: Format,
    revision: Revision,
    source_content_start: usize,
    source_content_end: usize,
    document_start: bool,
) -> FormattedDocument {
    project_with_start(
        normalized,
        format,
        revision,
        source_content_start,
        source_content_end,
        document_start,
    )
}

fn project_with_start(
    normalized: &NormalizedText,
    format: Format,
    revision: Revision,
    source_content_start: usize,
    source_content_end: usize,
    document_start: bool,
) -> FormattedDocument {
    match format {
        Format::PlainText => project_plain(
            normalized,
            revision,
            source_content_start,
            source_content_end,
        ),
        // Code styling is a layer over the literal structure, never stored.
        Format::Code => project_plain(
            normalized,
            revision,
            source_content_start,
            source_content_end,
        ),
        Format::Markdown => project_markdown(
            normalized,
            revision,
            source_content_start,
            source_content_end,
            document_start,
        ),
    }
}

pub(super) fn project_plain(
    normalized: &NormalizedText,
    revision: Revision,
    source_content_start: usize,
    source_content_end: usize,
) -> FormattedDocument {
    let hard_lines = normalized_hard_line_ranges(normalized);
    let provenance = normalized
        .unit_runs()
        .map(|unit| ProvenanceSpan {
            formatted: unit.normalized.clone(),
            source: unit.source.clone(),
        })
        .collect();
    let decoding_diagnostics = normalized
        .unit_runs()
        .filter_map(|unit| {
            unit.decoding_diagnostic.map(|kind| DecodingDiagnostic {
                revision,
                encoding: normalized.encoding,
                kind,
                source_range: unit.source.clone(),
                formatted_range: unit.normalized.clone(),
            })
        })
        .collect();
    let mut projection = FormattedDocument::from_parts_with(
        revision,
        normalized.text.clone(),
        blocks_for_hard_line_ranges(&hard_lines),
        Vec::new(),
        provenance,
        decoding_diagnostics,
        StyleSheet::plain_text(),
        source_content_start,
        source_content_end,
        false,
    );
    projection.literal_encoding = Some(normalized.encoding);
    projection
}

fn normalized_hard_line_ranges(normalized: &NormalizedText) -> Vec<Range<usize>> {
    let mut ranges = Vec::with_capacity(normalized.endings.len() + 1);
    let mut start = 0;
    for ending in &normalized.endings {
        debug_assert!(start <= ending.normalized.start);
        debug_assert!(ending.normalized.start < ending.normalized.end);
        ranges.push(start..ending.normalized.start);
        start = ending.normalized.end;
    }
    ranges.push(start..normalized.text.len());
    ranges
}

fn blocks_for_hard_line_ranges(ranges: &[Range<usize>]) -> Vec<Block> {
    ranges
        .iter()
        .cloned()
        .map(|range| Block::paragraph(0, range))
        .collect()
}

#[cfg(test)]
fn blocks_for_plain_text(text: &str) -> Vec<Block> {
    let mut ranges = Vec::new();
    let mut start = 0;
    loop {
        let end = text[start..]
            .find('\n')
            .map(|relative| start + relative)
            .unwrap_or(text.len());
        ranges.push(start..end);
        if end == text.len() {
            break;
        }
        start = end + 1;
    }
    blocks_for_hard_line_ranges(&ranges)
}

/// Fast, provenance-free fixture used only by large-document layout tests.
/// It preserves the real formatted text tree and paragraph partition while
/// avoiding the intentionally detailed decode/line-ending provenance setup,
/// which is tested independently and would dominate this test's runtime.
#[cfg(test)]
pub(crate) fn layout_test_plain_projection(text: String) -> FormattedDocument {
    let text_len = text.len();
    let mut blocks = blocks_for_plain_text(&text);
    for (index, block) in blocks.iter_mut().enumerate() {
        block.id = u64::try_from(index + 1).expect("fixture block identity is representable");
    }
    FormattedDocument::from_parts(
        Revision(0),
        text,
        blocks,
        Vec::new(),
        Vec::new(),
        Vec::new(),
        StyleSheet::plain_text(),
        0,
        text_len,
    )
}

pub(super) fn markdown_html_open_pre(source: &str) -> bool {
    markdown_html::open_pre(source)
}

pub(super) fn markdown_html_pre_owners(
    source: &str,
    excluded: &[Range<usize>],
) -> Vec<super::html::PreOwner> {
    markdown_html::pre_owners(source, excluded)
}
