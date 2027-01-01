use super::*;
use std::sync::Arc;

/// Verified source patches for formatted payload edits and the candidate
/// built from them.
struct PayloadSource {
    source_patches: Vec<SourcePatch>,
    repaired_utf16: bool,
    after_revision: Revision,
    built: TextEditCandidate,
}

fn escape_interior_line_starts(text: &str) -> String {
    let mut output = String::with_capacity(text.len() + 8);
    for (index, line) in text.split('\n').enumerate() {
        if index > 0 {
            output.push('\n');
            protect_markdown_line_start(line, &mut output);
        } else {
            output.push_str(line);
        }
    }
    output
}

/// Append already-escaped prose that begins a Markdown line, protecting what
/// a line start would reinterpret: list and setext markers, ordered-list
/// punctuation, and leading whitespace, which a paragraph start strips (or,
/// from four columns, turns into indented code).
pub(super) fn protect_markdown_line_start(line: &str, output: &mut String) {
    let whitespace = line.len() - line.trim_start_matches([' ', '\t']).len();
    let (leading, body) = line.split_at(whitespace);
    for byte in leading.bytes() {
        output.push_str(if byte == b' ' { "&#32;" } else { "&#9;" });
    }
    let digits = body.bytes().take_while(u8::is_ascii_digit).count();
    if body.starts_with(['-', '+', '=']) {
        output.push('\\');
        output.push_str(body);
    } else if (1..=9).contains(&digits) && matches!(body.as_bytes().get(digits), Some(b'.' | b')'))
    {
        output.push_str(&body[..digits]);
        output.push('\\');
        output.push_str(&body[digits..]);
    } else {
        output.push_str(body);
    }
}

impl Document {
    pub(in crate::document) fn prepare_line_deletion(
        &self,
        range: Range<usize>,
        last_visual_row: Option<usize>,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        self.validate_range(&range)?;
        let selected = range.clone();
        let range = self.line_deletion_text_range(range);
        // A linewise range includes the separator before the next cell.
        // Count only selected content when deciding whether the last cell,
        // its row or the whole table was selected, including at EOF.
        let text = self.projection().text_tree();
        let trailing_cell = range.end == text.byte_len()
            && last_visual_row.is_some_and(|at| at < range.end)
            && self
                .projection()
                .table_cell_at(range.end)
                .is_some_and(|(_, _, cell)| cell.range.is_empty());
        if !trailing_cell && range == (0..text.byte_len()) {
            return self.prepare_clear_document_content();
        }
        let content_end = range.end
            - usize::from(
                !range.is_empty()
                    && (range.end < text.byte_len() || trailing_cell)
                    && text.byte_chunk_at(range.end - 1).first() == Some(&b'\n'),
            );
        if let Some(prepared) = self.prepare_table_line_deletion(&range, content_end)? {
            return Ok(prepared);
        }
        if self.format() == Format::Markdown {
            let markers = self.deleted_alert_marker_patches(&range)?;
            if !markers.is_empty() {
                return self.prepare_markdown_supporting_patches(markers, |scratch| {
                    scratch.prepare_line_deletion(selected.clone(), last_visual_row)
                });
            }
            let support = self.markdown_structural_support(
                &[TextEdit::new(range.clone(), "")],
                Some(&selected),
            )?;
            if !support.is_empty() {
                return self.prepare_markdown_supporting_patches(support, |scratch| {
                    scratch.prepare_line_deletion(selected.clone(), last_visual_row)
                });
            }
        }
        if self.format() == Format::Markdown {
            // A partial code-tail deletion retains the outside paragraph break.
            // Removing the preceding internal break yields the same visible
            // text, while the code adapter keeps its own enclosing syntax.
            let lines = self.hard_line_snapshot();
            if let Some(code) = self
                .projection()
                .blocks_for_region(&selected)
                .into_iter()
                .find(|block| {
                    block.style.is_code_block()
                        && block.range.start < selected.start
                        && selected.start <= block.range.end
                        && selected.end == block.range.end + 1
                })
            {
                if super::super::markdown_code::fenced_source(self, &code)?.is_none() {
                    let line = lines
                        .line_at_offset(selected.start)
                        .map_err(|_| DocumentError::AmbiguousProjection)?;
                    if line.content_range().start == selected.start {
                        let previous = lines
                            .line(line.index() - 1)
                            .ok_or(DocumentError::AmbiguousProjection)?;
                        let separator = previous
                            .separator_range()
                            .ok_or(DocumentError::AmbiguousProjection)?;
                        let prepared = self.prepare_text_edits(vec![TextEdit::new(
                            separator.start..code.range.end,
                            "",
                        )])?;
                        // Keep the original selection's position map and history;
                        // only borrow the verified, body-local source patches.
                        return self.prepare_text_edits_with_patches(
                            vec![TextEdit::new(range, "")],
                            Some(prepared.summary().source_patches().to_vec()),
                        );
                    }
                }
            }
        }
        let patches = if self.format() == Format::Markdown {
            match markdown_list_structure::deletion_patches(self, &range, true)? {
                Some(patches) => Some(patches),
                None => self.markdown_complete_row_deletion_patches(&range, &selected)?,
            }
        } else {
            None
        };
        self.prepare_text_edits_with_patches(vec![TextEdit::new(range, "")], patches)
    }

    pub(super) fn prepare_text_edits(
        &self,
        edits: Vec<TextEdit>,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        self.prepare_text_edits_with_patches(edits, None)
    }

    /// Literal text edits with their exact source patches, for a follower
    /// lineage catching up with an edit made through another projection.
    pub(in crate::document) fn prepare_text_edits_for_follow(
        &self,
        edits: Vec<TextEdit>,
        patches: Vec<SourcePatch>,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        self.prepare_text_edits_with_patches(edits, Some(patches))
    }

    fn validate_formatted_replacement_characters(
        &self,
        range: &Range<usize>,
        text: &str,
    ) -> Result<(), DocumentError> {
        let unrepresentable = if self.file_format() == FileFormat::Mac && text.contains('\r') {
            // The shared line-ending stage consumes every literal source CR
            // before these projections run. Literal formats and the current
            // Markdown adapter have no escape that can recreate a literal CR.
            Some('\r')
        } else if self.format() == Format::Markdown
            && text.contains('\0')
            && self
                .projection()
                .blocks_for_region(range)
                .iter()
                .any(|block| block.markdown_html)
        {
            // HTML shows NUL, and every reference spelling of it, as U+FFFD.
            Some('\0')
        } else {
            None
        };
        if let Some(character) = unrepresentable {
            return Err(DocumentError::UnrepresentableFormattedCharacter {
                format: self.format(),
                character,
            });
        }
        Ok(())
    }

    pub(super) fn prepare_text_edits_with_patches(
        &self,
        edits: Vec<TextEdit>,
        explicit_source_patches: Option<Vec<SourcePatch>>,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        self.prepare_text_edits_with_patch_policy(edits, explicit_source_patches, false)
    }

    pub(in crate::document) fn prepare_text_edits_with_patch_policy(
        &self,
        edits: Vec<TextEdit>,
        explicit_source_patches: Option<Vec<SourcePatch>>,
        authored_syntax: bool,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        // Spelling cleanup proves an unescaped bracket literal only within
        // the edited paragraphs. When a definition elsewhere resolves it, the
        // complete verification fails and the bracket escapes stay instead.
        let retry = (!authored_syntax
            && self.format() == Format::Markdown
            && edits
                .iter()
                .any(|edit| edit.replacement.contains(['[', ']'])))
        .then(|| (edits.clone(), explicit_source_patches.clone()));
        let prepared = self.prepare_text_edits_with_spelling(
            edits,
            explicit_source_patches,
            authored_syntax,
            BracketEscapes::Simplify,
        );
        match (prepared, retry) {
            (
                Err(ModelTransactionError::Document(DocumentError::VerificationFailed)),
                Some((edits, patches)),
            ) => self.prepare_text_edits_with_spelling(
                edits,
                patches,
                authored_syntax,
                BracketEscapes::Keep,
            ),
            (prepared, _) => prepared,
        }
    }

    fn prepare_text_edits_with_spelling(
        &self,
        mut edits: Vec<TextEdit>,
        explicit_source_patches: Option<Vec<SourcePatch>>,
        authored_syntax: bool,
        brackets: BracketEscapes,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        if authored_syntax && edits.is_empty() {
            if let Some(patch) = explicit_source_patches
                .as_ref()
                .and_then(|patches| patches.first())
            {
                let at = self
                    .projection()
                    .map_source_boundary(
                        self.revision(),
                        patch.range.start,
                        BoundaryAffinity::Downstream,
                    )
                    .map_err(|_| DocumentError::AmbiguousProjection)?
                    .formatted_offset;
                // A real source/style change with unchanged visible text still
                // needs a local verification window, not a full-buffer copy.
                edits.push(TextEdit::new(at..at, ""));
            }
        }
        if edits.is_empty() {
            if let Some(patches) = explicit_source_patches {
                return self.prepare_source_only_patches(patches);
            }
            return Ok(self.no_op_prepared());
        }
        for edit in &edits {
            self.validate_range(&edit.range)?;
            self.validate_formatted_replacement_characters(&edit.range, &edit.replacement)?;
        }

        edits.sort_by_key(|edit| (edit.range.start, edit.range.end));
        for pair in edits.windows(2) {
            let first = &pair[0].range;
            let second = &pair[1].range;
            if first.end > second.start
                || (first.is_empty() && second.is_empty() && first.start == second.start)
            {
                return Err(DocumentError::OverlappingEdits.into());
            }
        }

        let mut retained = Vec::with_capacity(edits.len());
        let mut formatted_text_changed = false;
        for edit in edits {
            let current = self
                .projection()
                .text_tree()
                .slice(edit.range.clone())
                .map_err(DocumentError::FormattedTextStorage)?;
            let changes_text = current != edit.replacement;
            if changes_text
                || authored_syntax
                || self
                    .projection()
                    .has_decoding_diagnostic_overlapping(&edit.range)
            {
                formatted_text_changed |= changes_text;
                retained.push(edit);
            }
        }
        edits = retained;
        if edits.is_empty() {
            if let Some(patches) = explicit_source_patches {
                return self.prepare_source_only_patches(patches);
            }
            return Ok(self.no_op_prepared());
        }

        if explicit_source_patches.is_none() {
            let support = self.markdown_structural_support(&edits, None)?;
            if !support.is_empty() {
                return self.prepare_markdown_supporting_patches(support, |doc| {
                    doc.prepare_text_edits(edits.clone())
                });
            }
            if let Some(prepared) = self.prepare_markdown_html_text_edits(&edits)? {
                return Ok(prepared);
            }
            if let Some(prepared) = self.prepare_indented_code_text_edits(&edits)? {
                return Ok(prepared);
            }

            if let Some(prepared) = self.prepare_structural_text_batch(&edits)? {
                return Ok(prepared);
            }
        }
        let translate_source = explicit_source_patches.is_none();
        let mut source_patches = match explicit_source_patches {
            Some(patches) => patches,
            None => self.translate_source_edits(edits.iter().map(|edit| (edit, None)))?,
        };
        if translate_source {
            self.preserve_markdown_edit_boundaries(
                &edits,
                edits
                    .iter()
                    .filter(|edit| edit.replacement.contains('\n'))
                    .map(|edit| &edit.range),
                &mut source_patches,
            )?;
        }
        if !authored_syntax && !translate_source && self.format() == Format::Markdown {
            markdown_block_styles::preserve_edited_paragraph_boundaries(
                self,
                &edits,
                &mut source_patches,
            )?;
            markdown_split::remove_empty_emphasis(self, &edits, &mut source_patches)?;
            markdown_block_styles::preserve_retained_literals(self, &edits, &mut source_patches)?;
            markdown_split::repair_flanking(self, &edits, &mut source_patches)?;
            self.repair_markdown_authored_spaces(&edits, &mut source_patches)?;
            self.repair_markdown_reference_spaces(&edits, &mut source_patches)?;
            markdown_list_structure::preserve_empty_item_boundaries(
                self,
                &edits,
                &mut source_patches,
            )?;
        }
        markdown_list_structure::retire_supporting_separator(self, &edits, &mut source_patches)?;
        // Hidden blank-line whitespace is trivia for authored syntax too.
        markdown_block_styles::absorb_blank_line_trivia(self, &mut source_patches)?;
        if !authored_syntax {
            self.repair_markdown_reference_dependents(&edits, &mut source_patches)?;
            self.simplify_markdown_edit_spelling(&edits, &mut source_patches, brackets)?;
        }
        self.repair_reference_label_edits(&edits, &mut source_patches)?;
        let repaired_utf16 =
            self.repair_incomplete_utf16_insertions(&edits, &mut source_patches)?;
        validate_source_patches(&mut source_patches)?;
        let added_bom = self.protect_leading_feff(&mut source_patches)?;
        self.prevent_accidental_front_matter(&mut source_patches)?;

        let persistent_edits = edits
            .iter()
            .map(|edit| (edit.range.clone(), edit.replacement.as_str()))
            .collect::<Vec<_>>();
        let (target_text, text_splice_work) = self
            .projection()
            .text_tree()
            .splice_prevalidated_batch_with_stats(&persistent_edits)
            .map_err(DocumentError::FormattedTextStorage)?;

        let source = apply_source_patches(&self.state().source, &source_patches)?;
        let after_revision = Revision(self.next_revision);
        let built = if added_bom {
            // A new BOM shifts every content offset; verify it completely.
            self.build_verified_candidate(
                source,
                self.file_format(),
                self.state().file_format_origin,
                after_revision,
                CandidateVerification {
                    expected_text: ExpectedText::Tree(&target_text),
                    expected_hard_breaks: None,
                    mismatch_error: DocumentError::VerificationFailed,
                },
            )
            .map(|state| TextEditCandidate {
                work: ProjectionWorkStatistics::full(&state),
                state: state.into(),
                reprojected_region: None,
                block_ids_already_reconciled: false,
                next_projected_block_id: self.next_projected_block_id,
            })
        } else {
            self.build_verified_text_edit_candidate(
                source,
                after_revision,
                &target_text,
                text_splice_work,
                &edits,
                &source_patches,
                authored_syntax,
                None,
            )
        };
        let TextEditCandidate {
            state: mut candidate,
            work: projection_work,
            reprojected_region,
            block_ids_already_reconciled,
            next_projected_block_id: reconciled_next_projected_block_id,
        } = built?;
        if formatted_text_changed && !block_ids_already_reconciled {
            Arc::make_mut(&mut candidate)
                .projection
                .install_persistent_text_edits(self.projection(), &edits)
                .map_err(DocumentError::FormattedTextStorage)?;
        }
        let formatted_splices = edits
            .iter()
            .map(|edit| Splice::new(edit.range.clone(), edit.replacement.len()))
            .collect::<Result<Vec<_>, _>>()?;
        let map_splices =
            grapheme_closed_snapshot_map_splices(self.projection(), &candidate.projection, &edits)?;
        let text_position_map = PositionMap::for_text_snapshots(
            self.id,
            self.revision(),
            after_revision,
            self.projection(),
            &candidate.projection,
            map_splices,
        )?;
        let next_projected_block_id = if !formatted_text_changed || block_ids_already_reconciled {
            reconciled_next_projected_block_id
        } else {
            Arc::make_mut(&mut candidate)
                .projection
                .install_reconciled_format_block_ids(
                    self.format(),
                    self.projection(),
                    &edits,
                    &text_position_map,
                    self.next_projected_block_id,
                    &source_patches,
                )
                .map_err(super::super::block_identity_document_error)?
        };
        let mut prepared = self.prepared(
            after_revision,
            ModelChangeSummary {
                kind: ModelChangeKind::TextEdits,
                source_patches,
                formatted_splices,
                projection_work,
                style_change: None,
                conversion_warnings: if repaired_utf16 {
                    vec![super::super::ConversionWarning::RepairedTruncatedUtf16]
                } else {
                    Vec::new()
                },
            },
            text_position_map,
            None,
            next_projected_block_id,
            PreparedPublication::State(candidate),
        );
        prepared.reprojected_region = reprojected_region;
        if !authored_syntax && edits.iter().all(|edit| edit.replacement.is_empty()) {
            self.record_structural_placeholders(&mut prepared)?;
        }
        Ok(prepared)
    }

    /// Preserve existing hard-break syntax when a multiline replacement keeps
    /// the same boundaries. Re-serializing every break as a paragraph separator
    /// changes indented lines and can consume neighboring list/inline syntax.
    pub(super) fn markdown_retained_break_rewrite_patches(
        &self,
        range: &Range<usize>,
        replacement: &str,
        replacement_breaks: &[usize],
    ) -> Result<Option<Vec<SourcePatch>>, ModelTransactionError> {
        if self.format() != Format::Markdown || replacement_breaks.is_empty() {
            return Ok(None);
        }
        let old = self
            .projection()
            .text_tree()
            .slice(range.clone())
            .map_err(DocumentError::FormattedTextStorage)?;
        let breaks = self.projection().hard_breaks_for_region(range);
        // Literal LF content in a Mac file is not a hard-line boundary.
        if breaks.len() != replacement_breaks.len()
            || old.matches('\n').count() != breaks.len()
            || replacement.matches('\n').count() != replacement_breaks.len()
        {
            return Ok(None);
        }
        let mut patches = Vec::new();
        let mut old_at = range.start;
        let mut replacement_at = 0;
        for (old_end, replacement_end) in breaks.iter().copied().chain([range.end]).zip(
            replacement_breaks
                .iter()
                .copied()
                .chain([replacement.len()]),
        ) {
            let segment = &replacement[replacement_at..replacement_end];
            let old_segment = old_at..old_end;
            if &old[old_at - range.start..old_end - range.start] != segment {
                if old_segment.is_empty() {
                    if let Some(empty) = markdown_list_structure::empty_insertion_patches(
                        self,
                        &old_segment,
                        segment,
                    )? {
                        patches.extend(empty);
                    } else {
                        let Some(at) = self.projection().source_insertion_point(old_at, true)
                        else {
                            return Ok(None);
                        };
                        let syntax = self.escape_markdown_source_text(at, segment)?;
                        patches.push(SourcePatch::primary(
                            at..at,
                            self.encoding().encode_fragment(&syntax)?,
                        ));
                    }
                } else if let Some(local) =
                    self.markdown_line_local_text_rewrite_patches(&old_segment, segment)?
                {
                    patches.extend(local);
                } else {
                    return Ok(None);
                }
            }
            if old_end < range.end && segment.is_empty() {
                // A retained two-space hard break becomes an ordinary blank
                // line once its preceding body disappears. An explicit break
                // keeps its original inline role and exact visible boundary.
                if let Some(source) = self.projection().source_range(old_end..old_end + 1) {
                    let bytes = self
                        .state()
                        .source
                        .bytes_in(source.clone())
                        .ok_or(DocumentError::AmbiguousProjection)?;
                    let decoded = self.encoding().decode_region(&bytes, source.start)?;
                    let normalized = normalize(&decoded, self.file_format());
                    if normalized.text == "  \n" || normalized.text == "\\\n" {
                        let syntax = "<br>";
                        patches.push(SourcePatch::primary(
                            source,
                            self.encoding().encode_fragment(syntax)?,
                        ));
                    }
                }
            }
            old_at = old_end + 1;
            replacement_at = replacement_end + 1;
        }
        Ok(Some(patches))
    }

    /// Translate one line-local Markdown replacement through its discontiguous
    /// visible provenance. Replacement graphemes occupy the original visible
    /// runs from left to right; the last run absorbs any additional graphemes.
    /// This preserves the maximum possible prefix of existing style boundaries
    /// while leaving every hidden delimiter byte outside the patch set.
    pub(super) fn markdown_line_local_text_rewrite_patches(
        &self,
        formatted_range: &Range<usize>,
        replacement: &str,
    ) -> Result<Option<Vec<SourcePatch>>, ModelTransactionError> {
        let Some(runs) = self
            .projection()
            .line_local_visible_source_runs(formatted_range.clone())
        else {
            return Ok(None);
        };
        let replacement_graphemes = replacement.graphemes(true).collect::<Vec<_>>();
        let mut replacement_at = 0usize;
        let mut patches = Vec::with_capacity(runs.len());
        let last_run = runs.len() - 1;
        for (index, run) in runs.into_iter().enumerate() {
            let remaining = replacement_graphemes.len() - replacement_at;
            let take = if index == last_run {
                remaining
            } else {
                let original = self
                    .projection()
                    .text_tree()
                    .slice(run.formatted.clone())
                    .map_err(DocumentError::FormattedTextStorage)?;
                original.graphemes(true).count().min(remaining)
            };
            let segment = replacement_graphemes[replacement_at..replacement_at + take].concat();
            replacement_at += take;
            let in_code = self
                .projection()
                .markdown_replacement_begins_in_code(&run.formatted);
            let syntax = if in_code {
                segment
            } else if !segment.is_empty()
                && segment.chars().all(|ch| matches!(ch, ' ' | '\t'))
                && self
                    .projection()
                    .hard_line_at_offset(run.formatted.start)
                    .and_then(|index| self.projection().hard_line_range(index))
                    .is_some_and(|line| {
                        formatted_range.start <= line.start && line.end <= formatted_range.end
                    })
            {
                // Whitespace replacing a complete visible line is authored
                // text, not an empty physical line or hard-break padding.
                segment
                    .chars()
                    .map(|ch| if ch == ' ' { "&#32;" } else { "&#9;" })
                    .collect()
            } else {
                self.escape_markdown_source_text(run.source.start, &segment)?
            };
            patches.push(SourcePatch::primary(
                run.source,
                self.state().encoding.encode_fragment(&syntax)?,
            ));
        }
        debug_assert_eq!(replacement_at, replacement_graphemes.len());
        Ok(Some(patches))
    }

    /// Escape an authored list-looking prefix on a physical continuation line.
    /// Its displayed position can be mid-paragraph even though Markdown parses
    /// the underlying source at line start. Inspect only a bounded prefix;
    /// deeper indentation uses a conservative escaped authored punctuation.
    pub(in crate::document) fn escape_markdown_source_text(
        &self,
        source_at: usize,
        text: &str,
    ) -> Result<String, DocumentError> {
        self.escape_markdown_with_prefix(
            source_at,
            text,
            self.autolink_prefix(source_at)?.as_deref(),
        )
    }

    pub(in crate::document) fn markdown_cell_at_source(
        &self,
        source_at: usize,
    ) -> Option<&super::super::MarkdownTableCell> {
        let tables = self.projection().tables();
        let table = tables.get(
            tables
                .partition_point(|table| table.source_range.start <= source_at)
                .checked_sub(1)?,
        )?;
        if source_at > table.source_range.end {
            return None;
        }
        let row = table.rows.get(
            table
                .rows
                .partition_point(|row| row.source_range.start <= source_at)
                .checked_sub(1)?,
        )?;
        let index = row
            .cells
            .partition_point(|cell| cell.source_range.end < source_at);
        row.cells.get(index).filter(|cell| {
            cell.source_range.start <= source_at && source_at <= cell.source_range.end
        })
    }

    pub(in crate::document) fn escape_markdown_with_prefix(
        &self,
        source_at: usize,
        text: &str,
        prefix: Option<&str>,
    ) -> Result<String, DocumentError> {
        let mut escaped = escape_markdown_prose_in_encoding(prefix, text, self.encoding());
        if self.format() == Format::Markdown {
            if let Some(cell) = self.markdown_cell_at_source(source_at) {
                escaped = escaped.replace('|', "\\|").replace('\n', "<br>");
                if source_at == cell.source_range.start || source_at == cell.source_range.end {
                    let leading = escaped.len() - escaped.trim_start_matches([' ', '\t']).len();
                    let trailing = escaped.trim_end_matches([' ', '\t']).len().max(leading);
                    let protect = |value: &str| {
                        value
                            .chars()
                            .map(|ch| if ch == ' ' { "&#32;" } else { "&#9;" })
                            .collect::<String>()
                    };
                    escaped = format!(
                        "{}{}{}",
                        protect(&escaped[..leading]),
                        &escaped[leading..trailing],
                        protect(&escaped[trailing..])
                    );
                }
                return Ok(escaped);
            }
        }
        let Some(line) = self.state().source_hard_lines.line_at_offset(source_at) else {
            return Err(DocumentError::AmbiguousProjection);
        };
        let physical = self
            .state()
            .source_hard_lines
            .get(line)
            .ok_or(DocumentError::AmbiguousProjection)?;
        // Past the line-prefix budget an unbroken word is still evidence
        // that a '-' or '+' cannot begin a list. A needless escape would
        // become literal text in a URL.
        let within_word = prefix.is_none_or(|word| word.ends_with(|ch: char| !ch.is_whitespace()));
        let prefix = if source_at - physical.start <= 128 {
            let bytes = self
                .state()
                .source
                .bytes_in(physical.start..source_at)
                .ok_or(DocumentError::AmbiguousProjection)?;
            self.encoding().decode_region(&bytes, physical.start)?.text
        } else {
            // No whole-line prefix scan for late edits in a giant source line.
            String::new()
        };
        let mut body_start = super::super::markdown_quotes::prefix(&prefix);
        while let Some(marker) =
            super::super::markdown_blocks::marker_prefix_length(&prefix[body_start..])
        {
            body_start += marker;
            body_start += super::super::markdown_quotes::prefix(&prefix[body_start..]);
            if let Some(task) =
                super::super::markdown_blocks::task_prefix_length(&prefix[body_start..])
            {
                body_start += task;
                break;
            }
        }
        let body_prefix = &prefix[body_start..];
        let list_padding = super::super::markdown_blocks::marker_prefix_length(body_prefix)
            == Some(body_prefix.len())
            || (body_prefix.bytes().all(|byte| matches!(byte, b' ' | b'\t'))
                && self
                    .projection()
                    .map_source_boundary(self.revision(), source_at, BoundaryAffinity::Downstream)
                    .ok()
                    .is_some_and(|point| {
                        super::super::edit_boundary::paragraph_at(self, point.formatted_offset)
                            .ok()
                            .flatten()
                            .is_some_and(|block| {
                                matches!(block.kind, super::super::BlockKind::ListItem { .. })
                            })
                    }));
        let leading = escaped.len() - escaped.trim_start_matches([' ', '\t']).len();
        let begins_indented_code = body_prefix.bytes().all(|byte| matches!(byte, b' ' | b'\t'))
            && body_prefix
                .bytes()
                .chain(escaped[..leading].bytes())
                .fold(0usize, |column, byte| {
                    column + if byte == b'\t' { 4 - column % 4 } else { 1 }
                })
                >= 4;
        if list_padding || begins_indented_code || body_prefix.trim().is_empty() {
            // Indentation must not reinterpret authored prose as code. List
            // indentation and marker padding are also hidden source syntax.
            // Authored body-leading whitespace must be content instead of
            // extending that padding; references preserve exact characters.
            if leading > 0 {
                let mut body = String::new();
                for whitespace in escaped[..leading].bytes() {
                    body.push_str(if whitespace == b' ' { "&#32;" } else { "&#9;" });
                }
                body.push_str(&escaped[leading..]);
                escaped = body;
            }
        }
        if escaped.ends_with([' ', '\t']) && physical.end - source_at <= 128 {
            let bytes = self
                .state()
                .source
                .bytes_in(source_at..physical.end)
                .ok_or(DocumentError::AmbiguousProjection)?;
            let tail = self.encoding().decode_region(&bytes, source_at)?.text;
            let tail = tail.trim_end_matches(['\r', '\n']);
            if tail == "\\"
                || tail.len() >= 2 && tail.bytes().all(|b| b == b' ')
                || line + 1 < self.state().source_hard_lines.len()
                    && self.file_format() != FileFormat::Mac
                    && tail.trim().is_empty()
                || body_prefix.trim_start().starts_with('#')
                    && tail.trim().bytes().all(|byte| byte == b'#')
            {
                let end = escaped.trim_end_matches([' ', '\t']).len();
                let spaces = escaped[end..]
                    .bytes()
                    .map(|b| if b == b' ' { "&#32;" } else { "&#9;" })
                    .collect::<String>();
                escaped.truncate(end);
                escaped.push_str(&spaces);
            }
        }
        let prefix = body_prefix.trim_start_matches([' ', '\t']);
        if prefix.is_empty() && !(source_at - physical.start > 128 && within_word) {
            let whitespace = escaped.len() - escaped.trim_start_matches([' ', '\t']).len();
            let body = &escaped[whitespace..];
            let digits = body.bytes().take_while(u8::is_ascii_digit).count();
            let punctuation = if body.starts_with(['-', '+']) {
                Some(whitespace)
            } else if (1..=9).contains(&digits)
                && matches!(body.as_bytes().get(digits), Some(b'.' | b')'))
            {
                Some(whitespace + digits)
            } else {
                None
            };
            if let Some(at) = punctuation {
                escaped.insert(at, '\\');
            }
        } else if (1..=9).contains(&prefix.len())
            && prefix.bytes().all(|byte| byte.is_ascii_digit())
            && escaped.starts_with(['.', ')'])
        {
            escaped.insert(0, '\\');
        }
        if self.format() == Format::Markdown && escaped.contains('\n') {
            escaped = escape_interior_line_starts(&escaped);
        }
        Ok(escaped)
    }

    /// The source from the last whitespace or `<` in this line or pipe cell
    /// decides whether an insertion continues or begins an extended autolink.
    /// `None` means an unbroken run longer than the bounded scan.
    pub(in crate::document) fn autolink_prefix(
        &self,
        source_at: usize,
    ) -> Result<Option<String>, DocumentError> {
        const MAX_AUTOLINK_PREFIX_BYTES: usize = 2048;
        let lines = &self.state().source_hard_lines;
        let Some(physical) = lines
            .line_at_offset(source_at)
            .and_then(|line| lines.get(line))
        else {
            return Ok(None);
        };
        let origin = self
            .markdown_cell_at_source(source_at)
            .filter(|cell| cell.html.is_none())
            .map_or(physical.start, |cell| {
                cell.source_range.start.max(physical.start)
            });
        let mut start = source_at
            .saturating_sub(MAX_AUTOLINK_PREFIX_BYTES)
            .max(origin);
        if matches!(
            self.encoding(),
            super::super::Encoding::Utf16Le | super::super::Encoding::Utf16Be
        ) {
            start += (source_at - start) % 2;
        }
        let bytes = self
            .state()
            .source
            .bytes_in(start..source_at)
            .ok_or(DocumentError::AmbiguousProjection)?;
        let prefix = self.encoding().decode_region(&bytes, start)?.text;
        match prefix.rfind(|c: char| c.is_whitespace() || c == '<') {
            Some(at) => {
                let word = &prefix[at..];
                if word.starts_with('<') && !word.contains('>') {
                    if let Some(url) = self.literal_url_prefix(source_at)? {
                        return Ok(Some(url));
                    }
                }
                Ok(Some(word.to_owned()))
            }
            None if start == origin => Ok(Some(prefix)),
            None => self.literal_url_prefix(source_at),
        }
    }

    pub(in crate::document) fn prepare_formatted_payload_edits(
        &self,
        edits: Vec<FormattedPayloadEdit>,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        let Some((edits, only_text_changing_payloads)) = self.retained_payload_edits(edits)? else {
            return Ok(self.no_op_prepared());
        };
        let logical_edits = edits
            .iter()
            .map(FormattedPayloadEdit::text_edit)
            .collect::<Vec<_>>();
        if let Some(prepared) = self.prepare_routed_payload_edits(&edits, &logical_edits)? {
            return Ok(prepared);
        }

        // Literal payloads with ordinary logical newlines have the same
        // graph as a text splice. Keep typing, IME and paste on the persistent
        // regional path; rich-payload verification must not flatten/reproject
        // an entire buffer for every inserted character or newline.
        if self.format().is_literal()
            && only_text_changing_payloads
            && edits.iter().all(|edit| {
                !edit.payload.text().contains('\r')
                    && edit.payload.break_offsets().iter().copied().eq(edit
                        .payload
                        .text()
                        .match_indices('\n')
                        .map(|(at, _)| at))
            })
        {
            let patches = self.translate_source_edits(
                logical_edits
                    .iter()
                    .zip(&edits)
                    .map(|(text, payload)| (text, Some(payload))),
            )?;
            return self.prepare_text_edits_with_patches(logical_edits, Some(patches));
        }

        let text_edits = logical_edits;
        let (target_text, text_work) = self.payload_target_text(&text_edits)?;
        let PayloadSource {
            source_patches,
            repaired_utf16,
            after_revision,
            built,
        } = self.build_payload_candidate(&edits, &text_edits, &target_text, text_work)?;
        // Text equality alone cannot distinguish literal LF from logical
        // hard-line boundaries. Verify the payload's break intention within
        // the proven parser window, including all retained breaks there.
        // A candidate without a contiguous window still needs the complete
        // check, including a batch of separately verified literal regions.
        {
            let (old_region, new_region) = built.reprojected_region.clone().unwrap_or_else(|| {
                (
                    0..self.projection().text_tree().byte_len(),
                    0..target_text.byte_len(),
                )
            });
            let expected_hard_breaks = apply_payload_break_edits(
                &self.projection().hard_breaks_for_region(&old_region),
                &edits,
                &old_region,
                &new_region,
            )?;
            if built.state.projection.hard_breaks_for_region(&new_region) != expected_hard_breaks {
                return Err(DocumentError::FormattedPayloadCannotReproject.into());
            }
        }
        let mut candidate = built.state;
        if !built.block_ids_already_reconciled {
            Arc::make_mut(&mut candidate)
                .projection
                .install_persistent_text_edits(self.projection(), &text_edits)
                .map_err(DocumentError::FormattedTextStorage)?;
        }
        let formatted_splices = text_edits
            .iter()
            .map(|edit| Splice::new(edit.range.clone(), edit.replacement.len()))
            .collect::<Result<Vec<_>, _>>()?;
        let map_splices = grapheme_closed_snapshot_map_splices(
            self.projection(),
            &candidate.projection,
            &text_edits,
        )?;
        let text_position_map = PositionMap::for_text_snapshots(
            self.id,
            self.revision(),
            after_revision,
            self.projection(),
            &candidate.projection,
            map_splices,
        )?;
        let next_projected_block_id = if built.block_ids_already_reconciled {
            built.next_projected_block_id
        } else {
            Arc::make_mut(&mut candidate)
                .projection
                .install_reconciled_format_block_ids(
                    self.format(),
                    self.projection(),
                    &text_edits,
                    &text_position_map,
                    self.next_projected_block_id,
                    &source_patches,
                )
                .map_err(super::super::block_identity_document_error)?
        };
        let mut prepared = self.prepared(
            after_revision,
            ModelChangeSummary {
                kind: ModelChangeKind::TextEdits,
                source_patches,
                formatted_splices,
                projection_work: built.work,
                style_change: None,
                conversion_warnings: if repaired_utf16 {
                    vec![super::super::ConversionWarning::RepairedTruncatedUtf16]
                } else {
                    Vec::new()
                },
            },
            text_position_map,
            None,
            next_projected_block_id,
            PreparedPublication::State(candidate),
        );
        prepared.reprojected_region = built.reprojected_region;
        if text_edits.iter().all(|edit| edit.replacement.is_empty()) {
            self.record_structural_placeholders(&mut prepared)?;
        }
        Ok(prepared)
    }

    /// The validated edits, sorted, without those that change nothing, and
    /// whether every retained payload changes text. None means a no-op.
    fn retained_payload_edits(
        &self,
        mut edits: Vec<FormattedPayloadEdit>,
    ) -> Result<Option<(Vec<FormattedPayloadEdit>, bool)>, ModelTransactionError> {
        if edits.is_empty() {
            return Ok(None);
        }
        for edit in &edits {
            self.validate_range(&edit.range)?;
            self.validate_formatted_replacement_characters(&edit.range, edit.payload.text())?;
        }
        edits.sort_by_key(|edit| (edit.range.start, edit.range.end));
        for pair in edits.windows(2) {
            let first = &pair[0].range;
            let second = &pair[1].range;
            if first.end > second.start
                || (first.is_empty() && second.is_empty() && first.start == second.start)
            {
                return Err(DocumentError::OverlappingEdits.into());
            }
        }

        let snapshot = self.hard_line_snapshot();
        let mut only_text_changing_payloads = true;
        edits.retain(|edit| {
            let captured = snapshot
                .capture(edit.range.clone())
                .expect("document range validation also validates payload capture boundaries");
            let changes_text = captured.text() != edit.payload.text();
            let keep = changes_text
                || captured.break_offsets() != edit.payload.break_offsets()
                || self
                    .decoding_diagnostics()
                    .iter()
                    .any(|diagnostic| ranges_overlap(&edit.range, &diagnostic.formatted_range));
            if keep && !changes_text {
                only_text_changing_payloads = false;
            }
            keep
        });
        if edits.is_empty() {
            return Ok(None);
        }
        Ok(Some((edits, only_text_changing_payloads)))
    }

    /// Prepares the edits through a structural, HTML, indented-code or
    /// Markdown text route when one applies. Literal documents never take
    /// the Markdown route, so the caller's literal route keeps its order.
    fn prepare_routed_payload_edits(
        &self,
        edits: &[FormattedPayloadEdit],
        logical_edits: &[TextEdit],
    ) -> Result<Option<PreparedModelTransaction>, ModelTransactionError> {
        let support = self.markdown_structural_support(logical_edits, None)?;
        if !support.is_empty() {
            return self
                .prepare_markdown_supporting_patches(support, |doc| {
                    doc.prepare_formatted_payload_edits(edits.to_vec())
                })
                .map(Some);
        }
        if edits.len() == 1 && !edits[0].payload.break_offsets().is_empty() {
            let edit = &edits[0];
            if let Some(prepared) = self.prepare_structural_replacement(
                edit.range.clone(),
                edit.payload.text(),
                |scratch, at| {
                    // A replaced paragraph boundary owns its following hidden
                    // prefixes even when the new payload supplies other breaks.
                    // Delete through the structural adapter before inserting in
                    // the surviving first paragraph's context.
                    let payload = FormattedTextPayload::new(
                        &scratch.hard_line_snapshot(),
                        edit.payload.text(),
                        edit.payload.break_offsets().to_vec(),
                    )
                    .map_err(|_| DocumentError::FormattedPayloadCannotReproject)?;
                    scratch.prepare_formatted_payload_edits(vec![FormattedPayloadEdit::new(
                        at..at,
                        payload,
                    )])
                },
            )? {
                return Ok(Some(prepared));
            }
        }
        if edits.iter().all(|edit| {
            edit.payload.break_offsets().iter().copied().eq(edit
                .payload
                .text()
                .match_indices('\n')
                .map(|(at, _)| at))
        }) {
            if let Some(prepared) = self.prepare_markdown_html_text_edits(logical_edits)? {
                return Ok(Some(prepared));
            }
        }
        let indented = self.indented_code_requiring_fences(logical_edits)?;
        if !indented.is_empty() {
            return self
                .prepare_with_fenced_indented_code(&indented, |scratch| {
                    let mut rebound = edits.to_vec();
                    for edit in &mut rebound {
                        edit.payload = super::super::FormattedTextPayload::new(
                            &scratch.hard_line_snapshot(),
                            edit.payload.text(),
                            edit.payload.break_offsets().to_vec(),
                        )
                        .expect("rebinding preserves validated payload boundaries");
                    }
                    scratch.prepare_formatted_payload_edits(rebound)
                })
                .map(Some);
        }

        let without_breaks = edits.iter().all(|edit| {
            !edit.payload.text().contains('\n') && edit.payload.break_offsets().is_empty()
        });
        if self.format().is_markdown() && without_breaks {
            if let Some(prepared) = self.prepare_structural_text_batch(logical_edits)? {
                return Ok(Some(prepared));
            }
            let patches = self.translate_source_edits(
                logical_edits
                    .iter()
                    .zip(edits)
                    .map(|(text, payload)| (text, Some(payload))),
            )?;

            // Markdown reaches its bounded regional candidates through the same
            // text-edit preparation. An edit that route cannot verify, such as
            // a delimiter typed into a fenced list item, keeps the complete
            // reparse below as its reference behavior.
            match self.prepare_text_edits_with_patches(logical_edits.to_vec(), Some(patches)) {
                Ok(prepared) => return Ok(Some(prepared)),
                Err(error) if spelling_did_not_verify(&error) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(None)
    }

    /// The formatted text after the edits, with its splice statistics.
    fn payload_target_text(
        &self,
        text_edits: &[TextEdit],
    ) -> Result<(FormattedTextTree, FormattedTextSpliceStats), ModelTransactionError> {
        let persistent_edits = text_edits
            .iter()
            .map(|edit| (edit.range.clone(), edit.replacement.as_str()))
            .collect::<Vec<_>>();
        Ok(self
            .projection()
            .text_tree()
            .splice_prevalidated_batch_with_stats(&persistent_edits)
            .map_err(DocumentError::FormattedTextStorage)?)
    }

    /// Translates the edits to verified source patches and builds the
    /// complete candidate that the payload's break intention is checked
    /// against.
    fn build_payload_candidate(
        &self,
        edits: &[FormattedPayloadEdit],
        text_edits: &[TextEdit],
        target_text: &FormattedTextTree,
        text_work: FormattedTextSpliceStats,
    ) -> Result<PayloadSource, ModelTransactionError> {
        let mut source_patches = self.translate_source_edits(
            text_edits
                .iter()
                .zip(edits)
                .map(|(text, payload)| (text, Some(payload))),
        )?;
        self.preserve_markdown_edit_boundaries(
            text_edits,
            edits
                .iter()
                .filter(|edit| !edit.payload.break_offsets().is_empty())
                .map(|edit| &edit.range),
            &mut source_patches,
        )?;
        self.simplify_markdown_edit_spelling(
            text_edits,
            &mut source_patches,
            BracketEscapes::Simplify,
        )?;
        let repaired_utf16 =
            self.repair_incomplete_utf16_insertions(text_edits, &mut source_patches)?;
        validate_source_patches(&mut source_patches)?;
        self.prevent_accidental_front_matter(&mut source_patches)?;
        let source = apply_source_patches(&self.state().source, &source_patches)?;
        let after_revision = Revision(self.next_revision);
        let built = self
            .build_verified_text_edit_candidate(
                source,
                after_revision,
                target_text,
                text_work,
                text_edits,
                &source_patches,
                false,
                Some(edits),
            )
            .map_err(|error| match error {
                ModelTransactionError::Document(DocumentError::VerificationFailed) => {
                    ModelTransactionError::Document(DocumentError::FormattedPayloadCannotReproject)
                }
                error => error,
            })?;
        Ok(PayloadSource {
            source_patches,
            repaired_utf16,
            after_revision,
            built,
        })
    }

    pub(super) fn prepare_hard_line_transfer(
        &self,
        operation: HardLineTransfer,
        source_lines: Range<usize>,
        destination: usize,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        let Some(plan) = transfer::plan(self, operation, source_lines, destination)? else {
            return Ok(self.no_op_prepared());
        };
        self.prepare_hard_line_transfer_plan(plan)
    }

    pub(super) fn prepare_hard_line_transfer_plan(
        &self,
        mut plan: transfer::HardLineTransferPlan,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        let mut source_patches = plan
            .source_patches
            .drain(..)
            .map(|patch| SourcePatch::primary(patch.range, patch.replacement))
            .collect::<Vec<_>>();
        validate_source_patches(&mut source_patches)?;
        let source = apply_source_patches(&self.state().source, &source_patches)?;
        let after_revision = Revision(self.next_revision);
        let mut candidate = self.build_verified_candidate(
            source,
            self.state().file_format,
            self.state().file_format_origin,
            after_revision,
            CandidateVerification {
                expected_text: ExpectedText::Str(&plan.expected_text),
                expected_hard_breaks: Some(&plan.expected_hard_breaks),
                mismatch_error: DocumentError::HardLineTransferProjectionMismatch,
            },
        )?;
        transfer::verify_projection(&candidate.projection, &plan)?;
        candidate
            .projection
            .install_persistent_text_edits(self.projection(), &plan.text_edits)
            .map_err(DocumentError::FormattedTextStorage)?;

        let formatted_splices = plan
            .text_edits
            .iter()
            .map(|edit| Splice::new(edit.range.clone(), edit.replacement.len()))
            .collect::<Result<Vec<_>, _>>()?;
        let map_splices = grapheme_closed_snapshot_map_splices(
            self.projection(),
            &candidate.projection,
            &plan.text_edits,
        )?;
        let text_position_map = PositionMap::for_text_snapshots(
            self.id,
            self.revision(),
            after_revision,
            self.projection(),
            &candidate.projection,
            map_splices,
        )?;
        let source_mode_styles = plan.expected_signatures.is_none().then(|| {
            (
                candidate.projection.style_sheet().clone(),
                candidate.projection.document_style().clone(),
            )
        });
        let next_projected_block_id = candidate
            .projection
            .install_transferred_block_ids(
                self.projection(),
                &plan.origins,
                self.next_projected_block_id,
            )
            .map_err(super::super::block_identity_document_error)?;
        if let Some((sheet, document_style)) = source_mode_styles {
            candidate.projection.install_configuration_styles(
                after_revision,
                sheet,
                document_style,
            );
        }
        let projection_work = ProjectionWorkStatistics::full(&candidate);
        Ok(self.prepared(
            after_revision,
            ModelChangeSummary {
                kind: ModelChangeKind::HardLineTransfer,
                source_patches,
                formatted_splices,
                projection_work,
                style_change: None,
                conversion_warnings: Vec::new(),
            },
            text_position_map,
            None,
            next_projected_block_id,
            PreparedPublication::State(candidate.into()),
        ))
    }

    /// Decoding treats an encoded U+FEFF at the start of the source as a BOM.
    /// When an edit leaves visible U+FEFF content first in a document without
    /// a BOM, also write a BOM so that character reopens as displayed.
    pub(super) fn protect_leading_feff(
        &self,
        patches: &mut Vec<SourcePatch>,
    ) -> Result<bool, ModelTransactionError> {
        let bom = self.encoding().bom_bytes();
        if bom.is_empty()
            || self.state().has_bom
            || !patches
                .iter()
                .any(|patch| patch.part == SourcePartId::PRIMARY && patch.range.start < bom.len())
        {
            return Ok(false);
        }
        let mut ordered = patches.clone();
        if validate_source_patches(&mut ordered).is_err() {
            return Ok(false);
        }
        let Ok(source) = apply_source_patches(&self.state().source, &ordered) else {
            return Ok(false);
        };
        if source.bytes_in(0..bom.len().min(source.len())).as_deref() != Some(bom) {
            return Ok(false);
        }
        match patches
            .iter_mut()
            .find(|patch| patch.part == SourcePartId::PRIMARY && patch.range.start == 0)
        {
            Some(first) => {
                let mut replacement = bom.to_vec();
                replacement.extend_from_slice(&first.replacement);
                first.replacement = replacement;
            }
            None => patches.insert(0, SourcePatch::primary(0..0, bom.to_vec())),
        }
        Ok(true)
    }

    pub(super) fn prepare_source_only_patches(
        &self,
        mut patches: Vec<SourcePatch>,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        if patches.is_empty() {
            return Ok(self.no_op_prepared());
        }
        validate_source_patches(&mut patches)?;
        self.prevent_accidental_front_matter(&mut patches)?;
        let source = apply_source_patches(&self.state().source, &patches)?;
        let revision = Revision(self.next_revision);
        let candidate = self.build_verified_candidate(
            source,
            self.file_format(),
            self.state().file_format_origin,
            revision,
            CandidateVerification {
                expected_text: ExpectedText::Tree(self.projection().text_tree()),
                expected_hard_breaks: None,
                mismatch_error: DocumentError::VerificationFailed,
            },
        )?;
        let map = PositionMap::for_text_snapshots(
            self.id,
            self.revision(),
            revision,
            self.projection(),
            &candidate.projection,
            Vec::new(),
        )?;
        let work = ProjectionWorkStatistics::full(&candidate);
        Ok(self.prepared(
            revision,
            ModelChangeSummary {
                kind: ModelChangeKind::SemanticStyle,
                source_patches: patches,
                formatted_splices: Vec::new(),
                projection_work: work,
                style_change: None,
                conversion_warnings: Vec::new(),
            },
            map,
            None,
            self.next_projected_block_id,
            PreparedPublication::State(candidate.into()),
        ))
    }

    pub(in crate::document) fn prepare_visible_source_patches(
        &self,
        patches: Vec<SourcePatch>,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        self.prepare_visible_source_patches_with_policy(patches, false)
    }

    pub(in crate::document) fn prepare_visible_source_patches_with_policy(
        &self,
        patches: Vec<SourcePatch>,
        authored_syntax: bool,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        let mut edits = Vec::new();
        for patch in &patches {
            let start = self
                .projection()
                .map_source_boundary(
                    self.revision(),
                    patch.range.start,
                    BoundaryAffinity::Downstream,
                )
                .map_err(|_| DocumentError::AmbiguousProjection)?
                .formatted_offset;
            let end = self
                .projection()
                .map_source_boundary(self.revision(), patch.range.end, BoundaryAffinity::Upstream)
                .map_err(|_| DocumentError::AmbiguousProjection)?
                .formatted_offset;
            let decoded = self
                .encoding()
                .decode_region(&patch.replacement, patch.range.start)?;
            edits.push(TextEdit::new(
                start..end,
                normalize(&decoded, self.file_format()).text,
            ));
        }
        self.prepare_text_edits_with_patch_policy(edits, Some(patches), authored_syntax)
    }
}
pub(super) fn apply_payload_break_edits(
    current_breaks: &[usize],
    edits: &[FormattedPayloadEdit],
    old_region: &Range<usize>,
    new_region: &Range<usize>,
) -> Result<Vec<usize>, PositionError> {
    let inserted_breaks = edits.iter().try_fold(0usize, |count, edit| {
        count
            .checked_add(edit.payload.break_offsets().len())
            .ok_or(PositionError::ArithmeticOverflow)
    })?;
    let mut result = Vec::with_capacity(
        current_breaks
            .len()
            .checked_add(inserted_breaks)
            .ok_or(PositionError::ArithmeticOverflow)?,
    );
    let mut break_index = 0usize;
    let mut old_cursor = old_region.start;
    let mut new_cursor = new_region.start;

    for edit in edits {
        while let Some(&offset) = current_breaks.get(break_index) {
            if offset >= edit.range.start {
                break;
            }
            let relative = offset
                .checked_sub(old_cursor)
                .ok_or(PositionError::ArithmeticOverflow)?;
            result.push(
                new_cursor
                    .checked_add(relative)
                    .ok_or(PositionError::ArithmeticOverflow)?,
            );
            break_index += 1;
        }
        new_cursor = new_cursor
            .checked_add(
                edit.range
                    .start
                    .checked_sub(old_cursor)
                    .ok_or(PositionError::ArithmeticOverflow)?,
            )
            .ok_or(PositionError::ArithmeticOverflow)?;
        while current_breaks
            .get(break_index)
            .is_some_and(|offset| *offset < edit.range.end)
        {
            break_index += 1;
        }
        for &offset in edit.payload.break_offsets() {
            result.push(
                new_cursor
                    .checked_add(offset)
                    .ok_or(PositionError::ArithmeticOverflow)?,
            );
        }
        new_cursor = new_cursor
            .checked_add(edit.payload.text().len())
            .ok_or(PositionError::ArithmeticOverflow)?;
        old_cursor = edit.range.end;
    }

    while let Some(&offset) = current_breaks.get(break_index) {
        let relative = offset
            .checked_sub(old_cursor)
            .ok_or(PositionError::ArithmeticOverflow)?;
        result.push(
            new_cursor
                .checked_add(relative)
                .ok_or(PositionError::ArithmeticOverflow)?,
        );
        break_index += 1;
    }
    let trailing = old_region
        .end
        .checked_sub(old_cursor)
        .ok_or(PositionError::ArithmeticOverflow)?;
    let computed_length = new_cursor
        .checked_add(trailing)
        .ok_or(PositionError::ArithmeticOverflow)?;
    if computed_length != new_region.end {
        return Err(PositionError::TargetLengthMismatch {
            computed: computed_length,
            actual: new_region.end,
        });
    }
    Ok(result)
}

pub(super) fn structured_payload_syntax(
    payload: &FormattedTextPayload,
    format: Format,
    in_code: bool,
    file_format: FileFormat,
    encoding: super::super::Encoding,
) -> String {
    let escape_markdown = format == Format::Markdown && (!in_code || payload.text().contains('`'));
    let mut syntax = String::with_capacity(payload.text().len());
    let mut start = 0usize;
    for &hard_break in payload.break_offsets() {
        let segment = &payload.text()[start..hard_break];
        if escape_markdown {
            syntax.push_str(&if in_code {
                escape_markdown_insert(segment)
            } else {
                escape_markdown_insert_in_encoding(segment, encoding)
            });
        } else {
            syntax.push_str(segment);
        }
        syntax.push_str(file_format.spelling());
        if format == Format::Markdown && !in_code {
            syntax.push_str(file_format.spelling());
        }
        start = hard_break
            .checked_add(1)
            .expect("validated payload break offset is representable");
    }
    let segment = &payload.text()[start..];
    if escape_markdown {
        syntax.push_str(&if in_code {
            escape_markdown_insert(segment)
        } else {
            escape_markdown_insert_in_encoding(segment, encoding)
        });
    } else {
        syntax.push_str(segment);
    }
    syntax
}
