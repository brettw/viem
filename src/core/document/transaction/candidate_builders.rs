use super::*;

/// The hard lines a line-local reparse covers while it is being widened.
struct RegionLines {
    first: usize,
    last: usize,
    /// Whether the region was widened over a complete list.
    list_grammar: bool,
    retained_separator: Option<Range<usize>>,
}

/// One edit and its source patch, confined to one formatted line region.
struct LocalLineEdit<'a> {
    edit: &'a TextEdit,
    patch: &'a SourcePatch,
    patches: &'a [SourcePatch],
    /// The formatted region the regional projection replaces.
    old_line: Range<usize>,
}

/// Borrow the edit plan's existing representation for full reprojection checks.
pub(super) enum ExpectedText<'a> {
    Tree(&'a FormattedTextTree),
    Str(&'a str),
}

impl ExpectedText<'_> {
    fn matches(&self, candidate: &FormattedTextTree) -> bool {
        match self {
            Self::Tree(tree) => candidate.content_eq(tree),
            Self::Str(text) => candidate.content_eq_str(text),
        }
    }
}

pub(super) struct CandidateVerification<'a> {
    pub(super) expected_text: ExpectedText<'a>,
    pub(super) expected_hard_breaks: Option<&'a [usize]>,
    pub(super) mismatch_error: DocumentError,
}

const MAX_LINE_LOCAL_PROJECTION_HARD_LINES: usize = 64;
// Literal edits only need bounded encoding/line-ending context around the
// changed text. Hard lines themselves are not a safe allocation bound.
const LITERAL_EDIT_CONTEXT_BYTES: usize = 4096;

pub(super) struct LineLocalProjectionRegion {
    hard_lines: Range<usize>,
    source_lines: Range<usize>,
    pub(super) old_formatted: Range<usize>,
    old_source: Range<usize>,
    retained_separator: Option<Range<usize>>,
}

pub(super) struct TextEditCandidate {
    pub(super) state: std::sync::Arc<DocumentState>,
    pub(super) work: ProjectionWorkStatistics,
    pub(super) reprojected_region: Option<(Range<usize>, Range<usize>)>,
    pub(super) block_ids_already_reconciled: bool,
    pub(super) next_projected_block_id: u64,
}

impl Document {
    pub(super) fn build_verified_candidate(
        &self,
        source: super::super::source::SourceSnapshot,
        file_format: FileFormat,
        file_format_origin: FileFormatOrigin,
        revision: Revision,
        verification: CandidateVerification<'_>,
    ) -> Result<DocumentState, ModelTransactionError> {
        let CandidateVerification {
            expected_text,
            expected_hard_breaks,
            mismatch_error,
        } = verification;
        let decoded = self.state().encoding.decode(&source.bytes())?;
        let evidence = detect(&decoded.text).1;
        let mut candidate = build_state_from_decoded(
            source,
            decoded,
            self.state().structure_format(),
            file_format,
            file_format_origin,
            evidence,
            revision,
        )?;
        if !expected_text.matches(candidate.projection.text_tree()) {
            return Err(mismatch_error.into());
        }
        let unchanged_text = candidate
            .projection
            .text_tree()
            .content_eq(self.projection().text_tree());
        let preserves_current_hard_lines = candidate
            .projection
            .has_same_hard_line_structure(self.projection());
        if let Some(expected_hard_breaks) = expected_hard_breaks {
            if candidate.projection.hard_break_offsets() != expected_hard_breaks {
                return Err(mismatch_error.into());
            }
        } else if unchanged_text && !preserves_current_hard_lines {
            return Err(mismatch_error.into());
        }
        if unchanged_text {
            candidate
                .projection
                .install_unchanged_text_storage(self.projection())
                .map_err(DocumentError::FormattedTextStorage)?;
            // Paragraphs joining one code block keep their text and hard
            // lines but not their owners, so their identities are new.
            if preserves_current_hard_lines
                && candidate.projection.block_count() == self.projection().block_count()
            {
                candidate
                    .projection
                    .install_unchanged_block_ids(self.projection())
                    .map_err(super::super::block_identity_document_error)?;
            }
        }
        Ok(candidate)
    }

    /// Independently changed literal lines must not turn into one document-sized
    /// projection window. Adjacent edits stay together so simultaneous changes
    /// can create graphemes across their boundaries without an invalid interim
    /// caret. Separated groups are verified in reverse source order, then the
    /// outer transaction supplies the one history entry and original batch map.
    fn build_disjoint_literal_edit_candidate(
        &self,
        source: &super::super::source::SourceSnapshot,
        revision: Revision,
        target_text: &FormattedTextTree,
        text_splice_work: FormattedTextSpliceStats,
        edits: &[TextEdit],
        source_patches: &[SourcePatch],
    ) -> Result<Regional<TextEditCandidate>, ModelTransactionError> {
        if !self.format().is_literal() || edits.len() < 2 || source_patches.len() != edits.len() {
            return Ok(Regional::Declined("not several one-patch literal edits"));
        }
        let mut groups = Vec::new();
        let mut first = 0;
        let mut previous_last_line: usize = 0;
        let mut previous_end: usize = 0;
        for (index, edit) in edits.iter().enumerate() {
            let start_line = self
                .projection()
                .hard_line_at_offset(edit.range.start)
                .ok_or(DocumentError::InternalInconsistency)?;
            let end_line = self
                .projection()
                .hard_line_at_offset(edit.range.end)
                .ok_or(DocumentError::InternalInconsistency)?;
            if index > first
                && (start_line > previous_last_line.saturating_add(1)
                    || edit.range.start
                        > previous_end.saturating_add(2 * LITERAL_EDIT_CONTEXT_BYTES))
            {
                groups.push(first..index);
                first = index;
            }
            previous_last_line = end_line;
            previous_end = edit.range.end;
        }
        groups.push(first..edits.len());
        if groups.len() < 2 {
            return Ok(Regional::Declined("edits form one group"));
        }
        // Literal text uses monotonic one-patch translations. Keep uncommon
        // supporting patch sets on the existing fully verified path.
        for group in &groups {
            if self
                .line_local_projection_region(
                    &edits[group.clone()],
                    &source_patches[group.clone()],
                )?
                .is_declined()
            {
                return Ok(Regional::Declined("a group has no line-local region"));
            }
        }
        let mut scratch = self.scratch_document();
        let mut work = ProjectionWorkStatistics::none();
        // The caller already constructed the simultaneous target rope; count
        // that work as well as each regional candidate's persistent updates.
        work.formatted_text_nodes_visited = text_splice_work.nodes_visited;
        work.formatted_text_nodes_copied = text_splice_work.nodes_copied;
        work.formatted_text_leaves_copied = text_splice_work.leaves_copied;
        for group in groups.iter().rev() {
            let prepared = scratch.prepare_text_edits_with_patches(
                edits[group.clone()].to_vec(),
                Some(source_patches[group.clone()].to_vec()),
            )?;
            work.accumulate(prepared.summary.projection_work);
            scratch.commit_model_transaction(prepared)?;
        }
        let mut state = scratch.state().clone();
        if state.projection.text_tree().byte_len() != target_text.byte_len()
            || state.source.len() != source.len()
        {
            return Err(DocumentError::VerificationFailed.into());
        }
        // Regional verification plus reverse-ordered, separated source patches
        // proves the complete batch without flattening either full snapshot.
        state.source = source.clone();
        state.revision = revision;
        state
            .projection
            .order_new_literal_block_ids(
                self.projection().text_tree().byte_len(),
                edits,
                self.next_projected_block_id,
            )
            .map_err(super::super::block_identity_document_error)?;
        let sheet = state.projection.style_sheet().clone();
        let assignment = state.projection.document_style().clone();
        state
            .projection
            .install_configuration_styles(revision, sheet, assignment);
        Ok(Regional::Verified(TextEditCandidate {
            state: state.into(),
            work,
            block_ids_already_reconciled: true,
            next_projected_block_id: scratch.next_projected_block_id,
            reprojected_region: None,
        }))
    }

    pub(super) fn build_verified_text_edit_candidate(
        &self,
        source: super::super::source::SourceSnapshot,
        revision: Revision,
        target_text: &FormattedTextTree,
        text_splice_work: FormattedTextSpliceStats,
        edits: &[TextEdit],
        source_patches: &[SourcePatch],
        authored_syntax: bool,
        payload_edits: Option<&[FormattedPayloadEdit]>,
    ) -> Result<TextEditCandidate, ModelTransactionError> {
        // Each strategy reports an explicit outcome: a verified candidate, a
        // decline (a broader strategy must try), or a final rejection. Only a
        // verified regional candidate is shadow-checked; see `candidate`.
        macro_rules! attempt {
            ($strategy:expr, $attempt:expr) => {
                match $attempt.record($strategy) {
                    Attempt::Verified(candidate) => {
                        self.shadow_check_text_candidate($strategy, &candidate, &source, revision);
                        return Ok(candidate);
                    }
                    Attempt::Rejected(error) => return Err(error),
                    Attempt::Declined(_) => {}
                }
            };
        }
        // A literal CR may combine with a retained bare LF outside a local
        // line body under DOS interpretation. Keep the complete encoding and
        // hard-break verification until regional captures include that seam.
        // Single-line payloads have already tried the text-edit fast paths.
        // Reaching this payload fallback means those regional proofs were
        // insufficient (for example an empty list body beside literal HTML).
        if payload_edits.is_some_and(|payloads| {
            payloads
                .iter()
                .any(|edit| edit.payload.text().contains('\r'))
                || payloads.iter().all(|edit| {
                    !edit.payload.text().contains('\n') && edit.payload.break_offsets().is_empty()
                })
        }) {
            let _ = Attempt::<()>::Declined("payload requires complete verification")
                .record(Strategy::Regional);
            return self.build_complete_candidate_attempt(
                source,
                revision,
                target_text,
                payload_edits,
            );
        }
        attempt!(
            Strategy::DisjointLiteral,
            Attempt::regional(self.build_disjoint_literal_edit_candidate(
                &source,
                revision,
                target_text,
                text_splice_work,
                edits,
                source_patches
            ))
        );
        attempt!(
            Strategy::TableRow,
            Attempt::regional(self.build_table_row_candidate(
                &source,
                revision,
                target_text,
                text_splice_work,
                edits,
                source_patches
            ))
        );
        attempt!(
            Strategy::StructuredLocal,
            Attempt::regional(self.build_markdown_structured_local_candidate(
                &source,
                revision,
                target_text,
                text_splice_work,
                edits,
                source_patches
            ))
        );
        // A regional result that cannot be proven exact, or that the splice
        // cannot place, declines to the strategies below.
        let changes_transient_separator = self
            .state()
            .transient_list_separator
            .as_ref()
            .is_some_and(|range| source_patches.iter().any(|patch| patch.range == *range));
        let region = if changes_transient_separator {
            Attempt::Declined("edit changes a transient list separator")
        } else {
            Attempt::regional(self.line_local_projection_region_with_context(
                edits,
                source_patches,
                authored_syntax,
            ))
        };
        if let Some(region) = region.prepared(Strategy::LineLocal)? {
            let built = self.build_line_local_candidate(
                region,
                &source,
                revision,
                target_text,
                text_splice_work,
                edits,
                source_patches,
                authored_syntax,
            );
            attempt!(Strategy::LineLocal, Attempt::regional(built));
        }

        // A list split can change loose spacing throughout its bounded
        // owner, while all unrelated paragraphs retain their shared trees.
        // A list proof that cannot cover the edit does not fall back to the
        // independent-paragraph strategy; an unproven list owner does.
        let list = Attempt::regional(self.prepare_list_paragraph_reprojection(
            &source,
            source_patches,
            target_text,
            edits,
        ))
        .prepared(Strategy::ListParagraph)?;
        let regional = match list {
            Some(parts) => Some((Strategy::ListParagraph, parts)),
            None => Attempt::regional(self.prepare_independent_paragraph_reprojection(
                &source,
                source_patches,
                Some((edits, target_text)),
            ))
            .prepared(Strategy::IndependentParagraph)?
            .map(|parts| (Strategy::IndependentParagraph, parts)),
        };
        if let Some((strategy, (prepared, old_region, new_region))) = regional {
            attempt!(
                strategy,
                self.verify_regional_reprojection(
                    prepared,
                    old_region,
                    new_region,
                    edits,
                    target_text
                )?
            );
        }
        self.build_complete_candidate_attempt(source, revision, target_text, payload_edits)
    }

    /// Complete reprojection, recorded as the final strategy.
    fn build_complete_candidate_attempt(
        &self,
        source: super::super::source::SourceSnapshot,
        revision: Revision,
        target_text: &FormattedTextTree,
        payload_edits: Option<&[FormattedPayloadEdit]>,
    ) -> Result<TextEditCandidate, ModelTransactionError> {
        let result =
            self.build_complete_text_edit_candidate(source, revision, target_text, payload_edits);
        let _ = match &result {
            Ok(_) => Attempt::Verified(()),
            Err(error) => Attempt::Rejected(error.clone()),
        }
        .record(Strategy::Complete);
        result
    }

    /// A regional reprojection proves an edit only when its old region covers
    /// every edit. Within that coverage, a text mismatch is definitive: the
    /// strategy's boundary proof establishes that reparsing the untouched
    /// remainder cannot make the candidate valid. Callers rely on this cheap
    /// rejection to try another formulation of a speculative edit (for
    /// example rich paste), so it must not fall back to complete reprojection.
    /// An unsound proof here is a strategy bug, not a reason to decline.
    fn verify_regional_reprojection(
        &self,
        prepared: PreparedModelTransaction,
        old_region: Range<usize>,
        new_region: Range<usize>,
        edits: &[TextEdit],
        target_text: &FormattedTextTree,
    ) -> Result<Attempt<TextEditCandidate>, ModelTransactionError> {
        let PreparedPublication::State(state) = prepared.publication else {
            return Ok(Attempt::Declined("regional preparation published no state"));
        };
        if !edits
            .iter()
            .all(|edit| old_region.start <= edit.range.start && edit.range.end <= old_region.end)
        {
            return Ok(Attempt::Declined(
                "edits extend beyond the reprojected region",
            ));
        }
        if state.projection.text_tree().byte_len() != target_text.byte_len()
            || state
                .projection
                .text_tree()
                .slice(new_region.clone())
                .map_err(DocumentError::FormattedTextStorage)?
                != target_text
                    .slice(new_region.clone())
                    .map_err(DocumentError::FormattedTextStorage)?
        {
            return Ok(Attempt::Rejected(DocumentError::VerificationFailed.into()));
        }
        Ok(Attempt::Verified(TextEditCandidate {
            state,
            work: prepared.summary.projection_work,
            block_ids_already_reconciled: true,
            reprojected_region: Some((old_region, new_region)),
            next_projected_block_id: prepared.next_projected_block_id_after,
        }))
    }

    /// Compare a verified regional candidate with complete reprojection when
    /// shadow verification is enabled. This never changes the result.
    fn shadow_check_text_candidate(
        &self,
        strategy: Strategy,
        candidate: &TextEditCandidate,
        source: &super::super::source::SourceSnapshot,
        revision: Revision,
    ) {
        if !candidate::shadow_enabled(source.len()) {
            return;
        }
        // Rebuild from an independent decode: the complete candidate path
        // caches compatibility views on the current snapshot, which shadow
        // verification must not do.
        let detail = candidate::unobserved(|| -> Option<String> {
            let complete = (|| -> Result<DocumentState, ModelTransactionError> {
                let decoded = self.state().encoding.decode(&source.bytes())?;
                let evidence = detect(&decoded.text).1;
                Ok(build_state_from_decoded(
                    source.clone(),
                    decoded,
                    self.state().structure_format(),
                    self.state().file_format,
                    self.state().file_format_origin,
                    evidence,
                    revision,
                )?)
            })();
            let complete = match complete {
                Ok(complete) => complete,
                Err(error) => return Some(format!("complete reprojection failed: {error}")),
            };
            // Callers verify payload break intent after candidate selection;
            // only the two projections of the same source are compared here.
            candidate
                .state
                .projection
                .semantic_difference(&complete.projection)
                .or_else(|| {
                    let (regional, complete) = (
                        &candidate.state.source_hard_lines,
                        &complete.source_hard_lines,
                    );
                    (!regional.same_lines(complete)).then(|| {
                        let line = (0..regional.len().max(complete.len()))
                            .find(|&line| regional.get(line) != complete.get(line));
                        format!(
                            "physical source line {line:?} differs: regional {:?}, complete {:?}",
                            line.and_then(|line| regional.get(line)),
                            line.and_then(|line| complete.get(line)),
                        )
                    })
                })
        });
        if let Some(detail) = detail {
            candidate::report_shadow_mismatch(strategy, detail);
        }
    }

    /// Build the line-local candidate for a proven region.
    #[allow(clippy::too_many_arguments)]
    fn build_line_local_candidate(
        &self,
        region: LineLocalProjectionRegion,
        source: &super::super::source::SourceSnapshot,
        revision: Revision,
        target_text: &FormattedTextTree,
        text_splice_work: FormattedTextSpliceStats,
        edits: &[TextEdit],
        source_patches: &[SourcePatch],
        authored_syntax: bool,
    ) -> Result<Regional<TextEditCandidate>, ModelTransactionError> {
        let new_source_end = rebase_source_boundary(
            region.old_source.end,
            source_patches,
            Association::AfterInsertion,
        )?;
        let new_source = region.old_source.start..new_source_end;
        let regional_bytes = source
            .bytes_in(new_source.clone())
            .ok_or(DocumentError::InternalInconsistency)?;
        let decoded = self
            .state()
            .encoding
            .decode_region(&regional_bytes, new_source.start)?;
        let normalized = if self.format().is_literal() {
            normalize_literal(&decoded, self.state().file_format)
        } else {
            normalize(&decoded, self.state().file_format)
        };
        // A folded separator can end a regional Source capture exactly
        // at the next physical row; its parser-only terminal row is not
        // one of the source records replaced by this regional edit.
        let unowned_terminal_row = region.retained_separator.is_some()
            && normalized
                .endings
                .last()
                .is_some_and(|ending| ending.source.end == new_source.end);
        let source_rows_change =
            (self.format().is_markdown() || authored_syntax || region.retained_separator.is_some())
                && normalized.endings.len() + usize::from(!unowned_terminal_row)
                    != region.source_lines.len();
        if self.format() != Format::Markdown
            && !self.format().is_literal()
            && !source_rows_change
            && normalized.endings.len() + usize::from(!unowned_terminal_row)
                != region.source_lines.len()
        {
            return Err(DocumentError::VerificationFailed.into());
        }
        let retained_separator = region
            .retained_separator
            .as_ref()
            .map(|separator| -> Result<_, ModelTransactionError> {
                Ok((
                    separator.clone(),
                    rebase_source_boundary(
                        separator.start,
                        source_patches,
                        Association::AfterInsertion,
                    )?
                        ..rebase_source_boundary(
                            separator.end,
                            source_patches,
                            Association::AfterInsertion,
                        )?,
                ))
            })
            .transpose()?;
        let mut parser_input = normalized.clone();
        if let Some((_, separator)) = &retained_separator {
            let end = parser_input.normalized_at(separator.start);
            parser_input.truncate(end);
        }
        if self.can_inherit_markdown_list_context(edits, source_patches) {
            parser_input = self.markdown_list_region_body_input(
                &parser_input,
                &region.old_formatted,
                region.old_source.start,
                source_patches,
            )?;
        }
        let mut regional_projection = {
            project(
                &parser_input,
                self.state().structure_format(),
                revision,
                new_source.start,
                new_source.end,
            )
        };
        if self.can_inherit_markdown_list_context(edits, source_patches) {
            self.inherit_list_partition(&mut regional_projection, &region, edits)?;
        }
        let projected_formatted_bytes = regional_projection.text_len();
        let projected_hard_lines = regional_projection.hard_line_count();
        let new_formatted_end = target_text
            .byte_len()
            .checked_sub(self.projection().text_tree().byte_len() - region.old_formatted.end)
            .ok_or(DocumentError::InternalInconsistency)?;
        let reprojected_region = Some((
            region.old_formatted.clone(),
            region.old_formatted.start..new_formatted_end,
        ));
        let mut next_projected_block_id = self.next_projected_block_id;
        let (projection, splice_work) = match splice_line_local_projection(
            if self.format().is_code() {
                &self.state().projection
            } else {
                self.projection()
            },
            regional_projection,
            revision,
            region.hard_lines.clone(),
            region.old_formatted,
            region.old_source,
            new_source.clone(),
            target_text.clone(),
            source.len(),
            false,
            self.format().is_literal(),
            edits,
            source_patches,
            retained_separator,
            &mut next_projected_block_id,
        ) {
            Ok(value) => value,
            Err(SpliceError::Declined(reason)) => return Ok(Regional::Declined(reason)),
            Err(SpliceError::Identity(error)) => {
                return Err(super::super::block_identity_document_error(error).into())
            }
        };
        if !self.format().is_literal()
            && projection.hard_line_count() != self.projection().hard_line_count()
        {
            return Err(DocumentError::VerificationFailed.into());
        }

        // Rows come from the new regional source's own delimiters: an edit
        // that keeps the row count can still move breaks (a reflow or a
        // moved line), so rebasing the old row boundaries is not enough.
        let source_hard_lines = self.regional_source_rows(
            &region.source_lines,
            &normalized,
            unowned_terminal_row,
            source_rows_change,
            source_patches,
        )?;
        let (source_hard_lines, source_line_work) = self
            .state()
            .source_hard_lines
            .replace_ranges_with_stats(region.source_lines.clone(), &source_hard_lines)
            .ok_or(DocumentError::InternalInconsistency)?;
        if source_hard_lines.source_end() != source.len() {
            return Err(DocumentError::InternalInconsistency.into());
        }

        Ok(Regional::Verified(TextEditCandidate {
            state: self
                .state()
                .successor(revision, source.clone(), projection, source_hard_lines)
                .into(),
            work: ProjectionWorkStatistics::regional(
                regional_bytes.len(),
                projected_formatted_bytes,
                projected_hard_lines,
                text_splice_work,
                splice_work,
                source_line_work,
            ),
            block_ids_already_reconciled: true,
            next_projected_block_id,
            reprojected_region,
        }))
    }

    /// Installs the old blocks' list ancestry over a regional projection of
    /// literal list-body edits, keeping each parsed block's own delimiters.
    fn inherit_list_partition(
        &self,
        regional_projection: &mut FormattedDocument,
        region: &LineLocalProjectionRegion,
        edits: &[TextEdit],
    ) -> Result<(), ModelTransactionError> {
        let old_blocks = self.projection().blocks_for_region(&region.old_formatted);
        let map = |at: usize| {
            let delta: i128 = edits
                .iter()
                .filter(|edit| edit.range.end <= at)
                .map(|edit| edit.replacement.len() as i128 - edit.range.len() as i128)
                .sum();
            (at as i128 - region.old_formatted.start as i128 + delta) as usize
        };
        // Source syntax can consume an authored character (for
        // example list-marker whitespace). Validate the local text
        // extent before installing a partition over that projection.
        if map(region.old_formatted.end) != regional_projection.text_tree().byte_len() {
            return Err(DocumentError::VerificationFailed.into());
        }
        // Text inserted exactly at a block's start is typed at the
        // beginning of that block's line, so the start stays before it.
        let map_start = |at: usize| {
            let delta: i128 = edits
                .iter()
                .filter(|edit| {
                    edit.range.end < at || (edit.range.end == at && !edit.range.is_empty())
                })
                .map(|edit| edit.replacement.len() as i128 - edit.range.len() as i128)
                .sum();
            (at as i128 - region.old_formatted.start as i128 + delta) as usize
        };
        let blocks = old_blocks
            .into_iter()
            .map(|mut block| {
                let start = block.range.start.max(region.old_formatted.start);
                let end = block.range.end.min(region.old_formatted.end);
                block.range = if start == region.old_formatted.start {
                    0
                } else {
                    map_start(start)
                }..map(end);
                // Only the list ancestry is inherited. The new body has
                // its own delimiters, including a newly filled empty row.
                if let Some(parsed) = regional_projection
                    .blocks_for_region(&block.range)
                    .into_iter()
                    .find(|parsed| parsed.range == block.range)
                {
                    block.syntax = parsed.syntax.clone();
                }
                block
            })
            .collect();
        // Literal body edits retain the validated enclosing list stack.
        // A local restart may not see its ancestor markers; inherit
        // paragraph membership as well as the list's style and ordinal.
        // An inherited partition that no longer covers the new text is
        // not proven, so the caller falls back to a complete reparse.
        regional_projection
            .try_install_paragraph_partition(blocks)
            .map_err(|_| DocumentError::InternalInconsistency)?;
        Ok(())
    }

    /// The physical source rows of the regional source, from its own
    /// delimiters.
    fn regional_source_rows(
        &self,
        source_lines: &Range<usize>,
        normalized: &super::super::line_endings::NormalizedText,
        unowned_terminal_row: bool,
        source_rows_change: bool,
        source_patches: &[SourcePatch],
    ) -> Result<Vec<Range<usize>>, ModelTransactionError> {
        Ok(if source_rows_change || !self.format().is_literal() {
            let mut start = self
                .state()
                .source_hard_lines
                .get(source_lines.start)
                .ok_or(DocumentError::InternalInconsistency)?
                .start;
            let mut ranges = Vec::with_capacity(normalized.endings.len() + 1);
            for ending in &normalized.endings {
                ranges.push(start..ending.source.end);
                start = ending.source.end;
            }
            if !unowned_terminal_row {
                let line = source_lines.end - 1;
                let trailing = self
                    .state()
                    .source_hard_lines
                    .get(line)
                    .ok_or(DocumentError::InternalInconsistency)?;
                let association = if line + 1 == self.state().source_hard_lines.len() {
                    Association::AfterInsertion
                } else {
                    Association::BeforeInsertion
                };
                ranges.push(
                    start..rebase_source_boundary(trailing.end, source_patches, association)?,
                );
            }
            ranges
        } else {
            // A chunk can begin inside the first line. Preserve its
            // unchanged source prefix while rebuilding only local breaks.
            let mut start = self
                .state()
                .source_hard_lines
                .get(source_lines.start)
                .ok_or(DocumentError::InternalInconsistency)?
                .start;
            let mut ranges = Vec::with_capacity(normalized.endings.len() + 1);
            for ending in &normalized.endings {
                ranges.push(start..ending.source.end);
                start = ending.source.end;
            }
            let trailing = self
                .state()
                .source_hard_lines
                .get(source_lines.end - 1)
                .unwrap();
            let end =
                rebase_source_boundary(trailing.end, source_patches, Association::AfterInsertion)?;
            ranges.push(start..end);
            ranges
        })
    }

    fn build_complete_text_edit_candidate(
        &self,
        source: super::super::source::SourceSnapshot,
        revision: Revision,
        target_text: &FormattedTextTree,
        payload_edits: Option<&[FormattedPayloadEdit]>,
    ) -> Result<TextEditCandidate, ModelTransactionError> {
        let expected_hard_breaks = payload_edits
            .map(|payloads| {
                apply_payload_break_edits(
                    &self.projection().hard_break_offsets(),
                    payloads,
                    &(0..self.projection().text_tree().byte_len()),
                    &(0..target_text.byte_len()),
                )
            })
            .transpose()?;
        let state = self.build_verified_candidate(
            source,
            self.state().file_format,
            self.state().file_format_origin,
            revision,
            CandidateVerification {
                expected_text: ExpectedText::Tree(target_text),
                expected_hard_breaks: expected_hard_breaks.as_deref(),
                mismatch_error: DocumentError::VerificationFailed,
            },
        )?;
        let work = ProjectionWorkStatistics::full(&state);
        Ok(TextEditCandidate {
            state: state.into(),
            work,
            block_ids_already_reconciled: false,
            next_projected_block_id: self.next_projected_block_id,
            reprojected_region: None,
        })
    }

    /// Verify a Markdown code/list edit in its affected paragraph while
    /// preserving the existing semantic style.
    fn build_markdown_structured_local_candidate(
        &self,
        source: &super::super::source::SourceSnapshot,
        revision: Revision,
        target_text: &FormattedTextTree,
        text_work: FormattedTextSpliceStats,
        edits: &[TextEdit],
        patches: &[SourcePatch],
    ) -> Result<Regional<TextEditCandidate>, ModelTransactionError> {
        if !self.markdown_structured_local_shape(edits, patches)? {
            return Ok(Regional::Declined("edit shape is not structured-local"));
        }
        let (edit, patch) = (&edits[0], &patches[0]);
        let markdown_table = self.edit_in_plain_table_cell(edit);
        if markdown_table
            && self.format() == Format::Markdown
            && self.table_cell_edit_reaches_padding(edit)?
        {
            // Reparse edge padding. When a cell becomes empty its caret
            // belongs before that padding, even if the old text began later.
            return Ok(Regional::Declined("table cell edit reaches cell padding"));
        }
        let markdown_code = self.format() == Format::Markdown;
        let markdown_inline_code = markdown_code && self.edit_in_restartable_inline_code(edit);
        let markdown_list = markdown_code && self.edit_in_list_item_body(edit);
        if markdown_code
            && (!self
                .projection()
                .blocks_for_region(&edit.range)
                .iter()
                .any(|block| block.style.is_code_block())
                && !markdown_list
                && !markdown_table
                && !markdown_inline_code
                || edit.replacement.contains(['`', '~'])
                || markdown_list
                    && (edit.replacement.contains(['*', '_', '#', '\\'])
                        || !self.can_inherit_markdown_list_context(edits, patches)))
        {
            return Ok(Regional::Declined(
                "edit is not ordinary text in code, a list item or a table cell",
            ));
        }
        // Explicit/inverse patches may restore plain text while removing its
        // old formatting wrapper. Escaped replacement syntax alone does not
        // prove that the removed bytes preserve parser state. Require one
        // uninterrupted visible source run covering exactly the replaced
        // formatted extent before inheriting any old character context.
        if !self.edit_covers_one_source_run(edit, patch) {
            return Ok(Regional::Declined("edit does not cover one source run"));
        }
        // Context inheritance is valid only for ordinary escaped text. List
        // and paragraph intents may produce identical text while changing the
        // enclosing state, and must pass through a structural reparse.
        let canonical = edit.replacement.clone();
        let Ok(canonical_bytes) = self.state().encoding.encode_fragment(&canonical) else {
            // A prose character reference may be representable even though
            // its decoded text is not. This literal-fragment fast path cannot
            // prove that edit; let ordinary source parsing verify it instead.
            return Ok(Regional::Declined(
                "replacement is not representable in the encoding",
            ));
        };
        if patch.replacement != canonical_bytes {
            return Ok(Regional::Declined(
                "source patch is not the literal replacement",
            ));
        }
        // Markdown strips whitespace beside a folded source line ending, so
        // whitespace that meets one is not ordinary inherited text.
        if markdown_code && self.edit_meets_folded_break(edit) {
            return Ok(Regional::Declined("whitespace meets a folded line ending"));
        }

        let Some((line, edited_line, mut block)) = self.edited_line_block(edit.range.start) else {
            return Ok(Regional::Declined("edited line has no block"));
        };

        // Deleting the first contributor can turn an interior hidden gap
        // into leading syntax. Moving spans alone cannot discover that new
        // paragraph body offset, even if the original had no delimiters.
        if edit.range.start == block.range.start
            && !edit.range.is_empty()
            && edit.replacement.is_empty()
            && edit.range.end < block.range.end
            && self.projection().source_boundary_downstream(edit.range.end) != Some(patch.range.end)
        {
            return Ok(Regional::Declined("deletion exposes hidden leading syntax"));
        }

        // This strategy moves contributors without parsing. An edit inside
        // recorded delimiters must also refresh their relative coordinates.
        if block.syntax.is_some()
            && !self.move_inline_code_syntax(
                &mut block,
                edit,
                patch,
                &edited_line,
                markdown_inline_code,
            )?
        {
            return Ok(Regional::Declined("inline code delimiters cannot be moved"));
        }
        let old_line = if markdown_code && !markdown_list && !markdown_table {
            edited_line.clone()
        } else {
            block.range.clone()
        };

        let first_line = self
            .projection()
            .hard_line_at_offset(old_line.start)
            .ok_or(DocumentError::InternalInconsistency)?;
        let last_line = self
            .projection()
            .hard_line_at_offset(old_line.end)
            .ok_or(DocumentError::InternalInconsistency)?;
        if edit.range.end > edited_line.end
            || edit.replacement.contains(['\r', '\n'])
            || self
                .projection()
                .has_decoding_diagnostic_overlapping(&old_line)
        {
            return Ok(Regional::Declined(
                "edit leaves its line, adds a break or meets a decoding diagnostic",
            ));
        }
        let old_provenance = self
            .projection()
            .provenance_touching(&old_line)
            .into_iter()
            .filter(|span| {
                old_line.start <= span.formatted.start && span.formatted.end <= old_line.end
            })
            .collect::<Vec<_>>();
        let insertion_has_character_sample = old_provenance.iter().any(|span| {
            !span.formatted.is_empty()
                && (span.source.start == patch.range.start || span.source.end == patch.range.start)
        });

        let verified_empty_code = markdown_code
            && !markdown_list
            && block.range.is_empty()
            && super::super::markdown_code::fenced_source(self, &block)?
                .is_some_and(|fence| fence.body == patch.range);
        if edit.range.is_empty()
            && !insertion_has_character_sample
            && !verified_empty_code
            && !markdown_table
        {
            // Empty formatting elements expose a valid typing anchor but no
            // character sample. Parse their active source context explicitly.
            return Ok(Regional::Declined(
                "empty insertion has no character sample",
            ));
        }
        let (Some(first), Some(last)) = (old_provenance.first(), old_provenance.last()) else {
            return Ok(Regional::Declined("edited line has no source provenance"));
        };
        let old_source = first.source.start..last.source.end;

        if patch.range.start < old_source.start || patch.range.end > old_source.end {
            return Ok(Regional::Declined("patch extends beyond the line's source"));
        }
        let Some(physical_line) = self
            .state()
            .source_hard_lines
            .line_at_offset(patch.range.start)
        else {
            return Ok(Regional::Declined("patch start has no source row"));
        };
        let physical = self
            .state()
            .source_hard_lines
            .get(physical_line)
            .ok_or(DocumentError::InternalInconsistency)?;
        if patch.range.end >= physical.end
            && physical_line + 1 != self.state().source_hard_lines.len()
        {
            return Ok(Regional::Declined("patch reaches a source row ending"));
        }
        let old_patch_bytes = self
            .state()
            .source
            .bytes_in(patch.range.clone())
            .ok_or(DocumentError::InternalInconsistency)?;
        let decoded_old_patch = self
            .state()
            .encoding
            .decode_region(&old_patch_bytes, patch.range.start)?;
        if decoded_old_patch.text.contains(['\r', '\n']) {
            return Ok(Regional::Declined("replaced source contains a line ending"));
        }
        let new_source_end =
            rebase_source_boundary(old_source.end, patches, Association::AfterInsertion)?;
        let new_source = old_source.start..new_source_end;
        let new_line_end = old_line.end - edit.range.len() + edit.replacement.len();
        let new_text = target_text
            .slice(old_line.start..new_line_end)
            .map_err(DocumentError::FormattedTextStorage)?;
        if markdown_list && self.extended_autolink_changes(&old_line, edit, &new_text)? {
            return Ok(Regional::Declined("edit changes an extended autolink"));
        }
        if markdown_code
            && !markdown_list
            && !markdown_table
            && self.fenced_row_differs(&block, &physical, source, patches, &new_text)?
        {
            return Ok(Regional::Declined("fenced row text differs"));
        }
        let old_styles = self.projection().style_spans_for_region(&old_line);
        if old_styles
            .iter()
            .any(|span| span.range.start < old_line.start || span.range.end > old_line.end)
        {
            return Ok(Regional::Declined("a style span crosses the edited line"));
        }

        block.range = 0..new_text.len();
        let line_edit = LocalLineEdit {
            edit,
            patch,
            patches,
            old_line: old_line.clone(),
        };
        let Some((provenance, decoded_bytes)) = self.relocated_line_provenance(
            &line_edit,
            old_provenance,
            new_text.is_empty(),
            new_source.start,
            old_patch_bytes.len(),
        )?
        else {
            return Ok(Regional::Declined("line provenance cannot be relocated"));
        };

        let merged =
            self.line_edit_styles(&line_edit, &edited_line, old_styles, verified_empty_code);
        let mut regional = FormattedDocument::from_parts(
            revision,
            new_text,
            vec![block],
            merged,
            provenance,
            Vec::new(),
            self.projection().style_sheet().clone(),
            new_source.start,
            new_source.end,
        );
        let hard_line_ranges =
            self.shifted_hard_line_ranges(first_line..=last_line, line, edit, &old_line)?;
        regional.install_hard_line_partition(hard_line_ranges);
        let projected_bytes = regional.text_len();
        let previous_projection = self.projection();
        let reprojected_region = Some((
            old_line.clone(),
            old_line.start..old_line.end - edit.range.len() + edit.replacement.len(),
        ));
        let mut next_projected_block_id = self.next_projected_block_id;
        let (projection, range_work) = match splice_line_local_projection(
            previous_projection,
            regional,
            revision,
            first_line..last_line + 1,
            old_line,
            old_source,
            new_source,
            target_text.clone(),
            source.len(),
            false,
            false,
            edits,
            patches,
            None,
            &mut next_projected_block_id,
        ) {
            Ok(value) => value,
            Err(SpliceError::Declined(reason)) => return Ok(Regional::Declined(reason)),
            Err(SpliceError::Identity(error)) => {
                return Err(super::super::block_identity_document_error(error).into())
            }
        };

        let physical_end =
            rebase_source_boundary(physical.end, patches, Association::AfterInsertion)?;
        let (source_hard_lines, source_line_work) = self
            .state()
            .source_hard_lines
            .replace_ranges_with_stats(
                physical_line..physical_line + 1,
                &[physical.start..physical_end],
            )
            .ok_or(DocumentError::InternalInconsistency)?;
        let state = self
            .state()
            .successor(revision, source.clone(), projection, source_hard_lines);
        let mut work = ProjectionWorkStatistics::regional(
            decoded_bytes,
            projected_bytes,
            last_line - first_line + 1,
            text_work,
            range_work,
            source_line_work,
        );
        work.source_decode_passes = 2;
        work.source_hard_line_records_rebuilt = 1;
        Ok(Regional::Verified(TextEditCandidate {
            state: state.into(),
            work,
            block_ids_already_reconciled: true,
            next_projected_block_id,
            reprojected_region,
        }))
    }

    /// Whether the edits have a shape this strategy can consider: one Markdown
    /// edit and patch that neither fills an empty list item, changes literal
    /// HTML grammar, needs reference context nor deletes a whole list item.
    fn markdown_structured_local_shape(
        &self,
        edits: &[TextEdit],
        patches: &[SourcePatch],
    ) -> Result<bool, ModelTransactionError> {
        if self.markdown_edits_fill_empty_list_item(edits) {
            return Ok(false);
        }
        if markdown_html_edit::edit_changes_literal_html_grammar(self, edits)? {
            return Ok(false);
        }
        if self.markdown_edit_needs_reference_context(edits) {
            return Ok(false);
        }
        if self.format() == Format::Markdown
            && edits.iter().any(|edit| {
                edit.replacement.is_empty()
                    && self
                        .projection()
                        .blocks_for_region(&edit.range)
                        .iter()
                        .any(|block| {
                            matches!(block.kind, super::super::BlockKind::ListItem { .. })
                                && !block.range.is_empty()
                                && edit.range.start <= block.range.start
                                && block.range.end <= edit.range.end
                        })
            })
        {
            return Ok(false);
        }
        Ok(self.format().is_markdown() && edits.len() == 1 && patches.len() == 1)
    }

    /// Whether the edit stays inside one cell of a pipe table and both the
    /// cell and the replacement are plain alphanumeric text.
    fn edit_in_plain_table_cell(&self, edit: &TextEdit) -> bool {
        self.projection()
            .table_cell_at(edit.range.start)
            .is_some_and(|(table, _, cell)| {
                table.html.is_none()
                    && edit.range.end <= cell.range.end
                    && !edit.replacement.chars().any(|ch| !ch.is_alphanumeric())
                    && self
                        .table_source_text(cell.source_range.clone())
                        .is_ok_and(|text| {
                            text.chars()
                                .all(|ch| ch.is_alphanumeric() || matches!(ch, ' ' | '\t'))
                        })
            })
    }

    /// Whether editing a plain table cell leaves it empty or with blank edges,
    /// which only a reparse places correctly.
    fn table_cell_edit_reaches_padding(
        &self,
        edit: &TextEdit,
    ) -> Result<bool, ModelTransactionError> {
        let (_, _, cell) = self.projection().table_cell_at(edit.range.start).unwrap();
        let mut text = self
            .projection()
            .text_tree()
            .slice(cell.range.clone())
            .map_err(DocumentError::FormattedTextStorage)?;
        text.replace_range(
            edit.range.start - cell.range.start..edit.range.end - cell.range.start,
            &edit.replacement,
        );
        Ok(text.is_empty() || text.starts_with([' ', '\t']) || text.ends_with([' ', '\t']))
    }

    /// Whether the edit lies inside a trimmed multiline code span whose
    /// delimiters end their rows, so the edited row can restart without them.
    fn edit_in_restartable_inline_code(&self, edit: &TextEdit) -> bool {
        let inline_sample = edit.range.start.saturating_sub(1)
            ..(edit.range.end + 1).min(self.projection().text_tree().byte_len());
        self.projection()
            .style_spans_for_region(&inline_sample)
            .iter()
            .any(|span| {
                span.application == StyleApplication::Semantic(SemanticInlineStyle::Code)
                    && span.range.start <= edit.range.start
                    && edit.range.end <= span.range.end
                    && self
                        .projection()
                        .source_range(span.range.clone())
                        .is_some_and(|source| {
                            super::super::markdown_code::delimiter_ranges(self, &source).is_ok_and(
                                |delimiters| {
                                    delimiters.is_some_and(|(opening, closing)| {
                                        let Ok(ending) = self
                                            .encoding()
                                            .encode_fragment(self.file_format().spelling())
                                        else {
                                            return false;
                                        };
                                        // A trimmed multiline scope can restart on a
                                        // body row without its backticks. Ordinary
                                        // inline scopes retain their parsing path.
                                        opening.len() >= ending.len()
                                            && closing.len() >= ending.len()
                                            && self
                                                .state()
                                                .source
                                                .bytes_in(opening.end - ending.len()..opening.end)
                                                .as_deref()
                                                == Some(ending.as_slice())
                                            && self
                                                .state()
                                                .source
                                                .bytes_in(
                                                    closing.start..closing.start + ending.len(),
                                                )
                                                .as_deref()
                                                == Some(ending.as_slice())
                                    })
                                },
                            )
                        })
            })
    }

    /// Whether the edit touches a list item's body rather than its marker.
    fn edit_in_list_item_body(&self, edit: &TextEdit) -> bool {
        self.projection()
            .blocks_for_region(&edit.range)
            .iter()
            .any(|block| {
                !block.style.is_code_block()
                    && matches!(block.kind, super::super::BlockKind::ListItem { .. })
                    && self
                        .projection()
                        .list_marker_range_for_block(block)
                        .is_none_or(|marker| edit.range.start >= marker.end)
            })
    }

    /// Whether one uninterrupted visible source run covers exactly the
    /// replaced formatted extent (or an insertion replaces no source).
    fn edit_covers_one_source_run(&self, edit: &TextEdit, patch: &SourcePatch) -> bool {
        if edit.range.is_empty() {
            if !patch.range.is_empty() {
                return false;
            }
        } else {
            let mut text_at = edit.range.start;
            let mut source_at = patch.range.start;
            for span in self.projection().provenance_for_region(&edit.range) {
                if span.formatted.start != text_at
                    || span.formatted.end > edit.range.end
                    || span.source.start != source_at
                    || span.source.is_empty()
                {
                    return false;
                }
                text_at = span.formatted.end;
                source_at = span.source.end;
            }
            if text_at != edit.range.end || source_at != patch.range.end {
                return false;
            }
        }
        true
    }

    /// Whether whitespace at either edge of the edit meets a folded source
    /// line ending, which Markdown strips.
    fn edit_meets_folded_break(&self, edit: &TextEdit) -> bool {
        let text = self.projection().text_tree();
        let folded_break = |at: usize| {
            text.slice(at..at + 1)
                .is_ok_and(|character| character == " ")
                && self
                    .projection()
                    .source_range(at..at + 1)
                    .is_some_and(|source| {
                        self.state()
                            .source
                            .bytes_in(source.clone())
                            .and_then(|bytes| {
                                self.encoding().decode_region(&bytes, source.start).ok()
                            })
                            .is_some_and(|decoded| decoded.text.contains(['\n', '\r']))
                    })
        };
        let blank = |at: usize| {
            text.slice(at..at + 1)
                .is_ok_and(|character| matches!(character.as_str(), " " | "\t"))
        };
        let ends_blank = edit.replacement.ends_with([' ', '\t'])
            || edit.replacement.is_empty() && edit.range.start > 0 && blank(edit.range.start - 1);
        let starts_blank = edit.replacement.starts_with([' ', '\t'])
            || edit.replacement.is_empty() && blank(edit.range.end);
        ends_blank && folded_break(edit.range.end)
            || starts_blank && edit.range.start > 0 && folded_break(edit.range.start - 1)
    }

    /// The hard line containing `at`, its range and the one block that
    /// contains the whole line.
    fn edited_line_block(&self, at: usize) -> Option<(usize, Range<usize>, super::super::Block)> {
        let line = self.projection().hard_line_at_offset(at)?;
        let edited_line = self.projection().hard_line_range(line)?;
        let mut blocks = self.projection().blocks_for_region(&edited_line);
        blocks.retain(|block| {
            block.range.start <= edited_line.start && edited_line.end <= block.range.end
        });
        let block = blocks.pop()?;
        Some((line, edited_line, block))
    }

    /// Moves the recorded delimiters of the block's single inline code span
    /// across an edit inside its literal body. Returns false when the block's
    /// syntax cannot be moved without parsing.
    fn move_inline_code_syntax(
        &self,
        block: &mut super::super::Block,
        edit: &TextEdit,
        patch: &SourcePatch,
        edited_line: &Range<usize>,
        markdown_inline_code: bool,
    ) -> Result<bool, ModelTransactionError> {
        let Some(syntax) = &block.syntax else {
            return Ok(true);
        };
        // A trimmed multiline code span cannot be reparsed from the
        // edited physical row. Its literal body absorbs the edit, while
        // the closing delimiter moves in source coordinates.
        if !markdown_inline_code || syntax.pairs.len() != 1 || *edited_line != block.range {
            return Ok(false);
        }
        let mut syntax = (**syntax).clone();
        let pair = &mut syntax.pairs[0];
        let body = self.markdown_body_start(block)?;
        if patch.range.start < body + pair.opening.end
            || patch.range.end > body + pair.closing.start
            || edit.range.start < block.range.start + pair.text.start
            || edit.range.end > block.range.start + pair.text.end
            || edit.range.len() == pair.text.len() && edit.replacement.is_empty()
        {
            return Ok(false);
        }
        pair.text.end = pair.text.end - edit.range.len() + edit.replacement.len();
        pair.max_end = pair.text.end;
        pair.closing = pair.closing.start - patch.range.len() + patch.replacement.len()
            ..pair.closing.end - patch.range.len() + patch.replacement.len();
        block.syntax = Some(std::sync::Arc::new(syntax));
        Ok(true)
    }

    /// Whether an extended autolink appears, grows or ends in the
    /// whitespace-delimited word around the edit.
    fn extended_autolink_changes(
        &self,
        old_line: &Range<usize>,
        edit: &TextEdit,
        new_text: &str,
    ) -> Result<bool, ModelTransactionError> {
        let old_text = self
            .projection()
            .text_tree()
            .slice(old_line.clone())
            .map_err(DocumentError::FormattedTextStorage)?;
        let start = edit.range.start - old_line.start;
        let word = |text: &str, end: usize| -> bool {
            let start = text[..start]
                .trim_end_matches(|c: char| !c.is_whitespace())
                .len();
            let end = text[end..]
                .find(char::is_whitespace)
                .map_or(text.len(), |at| end + at);
            !super::super::markdown_syntax::autolink_literal_ranges(Some(""), &text[start..end])
                .is_empty()
        };
        Ok(word(&old_text, start + edit.range.len())
            || word(new_text, start + edit.replacement.len()))
    }

    /// Whether the edited physical row of a fenced code block would close
    /// the fence or show different text from `new_text`.
    fn fenced_row_differs(
        &self,
        block: &super::super::Block,
        physical: &Range<usize>,
        source: &super::super::source::SourceSnapshot,
        patches: &[SourcePatch],
        new_text: &str,
    ) -> Result<bool, ModelTransactionError> {
        let Some(fence) = super::super::markdown_code::fenced_source(self, block)? else {
            return Ok(false);
        };
        let opening = self
            .state()
            .source
            .bytes_in(fence.opening.clone())
            .ok_or(DocumentError::InternalInconsistency)?;
        let opening = self
            .encoding()
            .decode_region(&opening, fence.opening.start)?
            .text;
        let quote = super::super::markdown_quotes::prefix(&opening);
        let indent = if matches!(block.kind, super::super::BlockKind::ListItem { .. }) {
            0
        } else {
            opening[quote..]
                .bytes()
                .take_while(|byte| *byte == b' ')
                .count()
        };
        let line_start =
            rebase_source_boundary(physical.start, patches, Association::BeforeInsertion)?;
        let line_end = rebase_source_boundary(physical.end, patches, Association::AfterInsertion)?;
        let bytes = source
            .bytes_in(line_start..line_end)
            .ok_or(DocumentError::InternalInconsistency)?;
        let decoded = self.encoding().decode_region(&bytes, line_start)?;
        let normalized = normalize(&decoded, self.file_format());
        let raw = normalized.text.trim_end_matches('\n');
        let quote = if block.quote_depth > 0 {
            super::super::markdown_quotes::prefix(raw)
        } else {
            0
        };
        let raw = &raw[quote..];
        let container = if matches!(block.kind, super::super::BlockKind::ListItem { .. }) {
            fence.body_prefix[super::super::markdown_quotes::prefix(&fence.body_prefix)..].len()
        } else {
            0
        };
        let skip = raw
            .bytes()
            .take(container)
            .take_while(|byte| *byte == b' ')
            .count();
        let raw = &raw[skip..];
        let trim = raw
            .bytes()
            .take(indent)
            .take_while(|byte| *byte == b' ')
            .count();
        Ok(
            super::super::markdown_syntax::fence_close(raw, fence.delimiter, fence.width)
                || raw[trim..] != *new_text,
        )
    }

    /// The edited line's provenance relative to its start: unchanged
    /// contributors before the edit, moved ones after it and one contributor
    /// per replacement scalar. Also returns the number of bytes decoded.
    fn relocated_line_provenance(
        &self,
        line_edit: &LocalLineEdit<'_>,
        old_provenance: Vec<super::super::ProvenanceSpan>,
        new_text_is_empty: bool,
        new_source_start: usize,
        old_patch_len: usize,
    ) -> Result<Option<(Vec<super::super::ProvenanceSpan>, usize)>, ModelTransactionError> {
        let LocalLineEdit {
            edit,
            patch,
            patches,
            ref old_line,
        } = *line_edit;
        let (parsed_provenance, parsed_bytes) = {
            let decoded = self
                .state()
                .encoding
                .decode_region(&patch.replacement, patch.range.start)?;
            let normalized = normalize(&decoded, self.state().file_format);
            if normalized.text != edit.replacement {
                return Ok(None);
            }
            // One contributor per replacement scalar, like the parser's.
            let spans = normalized
                .units()
                .map(|unit| super::super::ProvenanceSpan {
                    formatted: unit.normalized,
                    source: unit.source,
                })
                .collect::<Vec<_>>();
            (spans, patch.replacement.len())
        };
        let mut provenance = Vec::new();
        for mut span in old_provenance {
            if span.formatted.end <= edit.range.start {
                span.formatted =
                    span.formatted.start - old_line.start..span.formatted.end - old_line.start;
            } else if span.formatted.start >= edit.range.end {
                span.formatted = span.formatted.start - edit.range.len() + edit.replacement.len()
                    - old_line.start
                    ..span.formatted.end - edit.range.len() + edit.replacement.len()
                        - old_line.start;
                span.source = rebase_source_boundary(
                    span.source.start,
                    patches,
                    Association::AfterInsertion,
                )?
                    ..rebase_source_boundary(
                        span.source.end,
                        patches,
                        Association::AfterInsertion,
                    )?;
            } else {
                continue;
            }
            provenance.push(span);
        }
        for mut span in parsed_provenance {
            span.formatted = span.formatted.start + edit.range.start - old_line.start
                ..span.formatted.end + edit.range.start - old_line.start;
            provenance.push(span);
        }
        if new_text_is_empty && provenance.is_empty() {
            // A fully deleted code-body line still has a real insertion
            // point inside its owner. Keep the same empty caret seed that
            // a fresh parse of the resulting fence supplies.
            provenance.push(super::super::ProvenanceSpan {
                formatted: 0..0,
                source: new_source_start..new_source_start,
            });
        }
        provenance.sort_by_key(|span| span.formatted.start);
        Ok(Some((provenance, parsed_bytes + old_patch_len)))
    }

    /// The edited line's style spans relative to its start, with inserted
    /// text taking the character context sampled at the edit.
    fn line_edit_styles(
        &self,
        line_edit: &LocalLineEdit<'_>,
        edited_line: &Range<usize>,
        old_styles: Vec<StyleSpan>,
        verified_empty_code: bool,
    ) -> Vec<StyleSpan> {
        let LocalLineEdit {
            edit,
            patch,
            ref old_line,
            ..
        } = *line_edit;
        let sampled_at = if edit.range.is_empty() && edit.range.start == edited_line.start {
            // A hard row's start has only its body-side character context.
            // The preceding source ending is not a Code character sample.
            edit.range.start
        } else if edit.range.is_empty() {
            self.projection()
                .provenance_for_region(
                    &(edit.range.start.saturating_sub(4)
                        ..edit.range.start.saturating_add(4).min(edited_line.end)),
                )
                .iter()
                .find(|span| span.source.end == patch.range.start && !span.formatted.is_empty())
                .map(|span| span.formatted.end - 1)
                .unwrap_or(edit.range.start)
        } else if edit.range.start == edited_line.end {
            edited_line.end.saturating_sub(1)
        } else {
            edit.range.start
        };

        let mut insertion_styles = old_styles
            .iter()
            .filter(|span| span.range.contains(&sampled_at))
            .map(|span| span.application.clone())
            .collect::<Vec<_>>();
        if verified_empty_code
            && !insertion_styles.contains(&StyleApplication::Semantic(SemanticInlineStyle::Code))
        {
            insertion_styles.push(StyleApplication::Semantic(SemanticInlineStyle::Code));
        }

        let mut styles = Vec::new();
        for span in old_styles {
            let prefix_end = edit.range.start;
            if span.range.start < prefix_end {
                let end = span.range.end.min(prefix_end);
                styles.push(StyleSpan {
                    range: span.range.start - old_line.start..end - old_line.start,
                    application: span.application.clone(),
                });
            }
            if span.range.end > edit.range.end {
                let start = span.range.start.max(edit.range.end);
                styles.push(StyleSpan {
                    range: start - edit.range.len() + edit.replacement.len() - old_line.start
                        ..span.range.end - edit.range.len() + edit.replacement.len()
                            - old_line.start,
                    application: span.application,
                });
            }
        }
        if !edit.replacement.is_empty() {
            for application in insertion_styles {
                styles.push(StyleSpan {
                    range: edit.range.start - old_line.start
                        ..edit.range.start - old_line.start + edit.replacement.len(),
                    application,
                });
            }
        }

        // Several applications (for example semantic Code and the named Code
        // style) interleave in start order. Join each split span with its own
        // predecessor so the result has a fresh parse's canonical spans.
        styles.sort_by_key(|span| span.range.start);
        let mut merged: Vec<StyleSpan> = Vec::new();
        for span in styles {
            if span.range.is_empty() {
                continue;
            }
            if let Some(previous) = merged.iter_mut().rev().find(|previous| {
                previous.range.end == span.range.start && previous.application == span.application
            }) {
                previous.range.end = span.range.end;
            } else {
                merged.push(span);
            }
        }
        merged
    }

    /// The formatted ranges of hard lines `lines`, relative to the start of
    /// `old_line`, after the edit on hard line `line`.
    fn shifted_hard_line_ranges(
        &self,
        lines: std::ops::RangeInclusive<usize>,
        line: usize,
        edit: &TextEdit,
        old_line: &Range<usize>,
    ) -> Result<Vec<Range<usize>>, DocumentError> {
        lines
            .map(|index| {
                let range = self
                    .projection()
                    .hard_line_range(index)
                    .ok_or(DocumentError::InternalInconsistency)?;
                let start = if index > line {
                    range.start - edit.range.len() + edit.replacement.len()
                } else {
                    range.start
                };
                let end = if index >= line {
                    range.end - edit.range.len() + edit.replacement.len()
                } else {
                    range.end
                };
                Ok(start - old_line.start..end - old_line.start)
            })
            .collect()
    }

    fn markdown_edits_fill_empty_list_item(&self, edits: &[TextEdit]) -> bool {
        self.format() == Format::Markdown
            && edits.iter().any(|edit| {
                // A structural break in an empty first body can split its item
                // while moving retained continuation ownership to the new marker.
                // The former paragraph-local classifier cannot prove that change.
                edit.replacement.contains('\n')
                    && edit.range.is_empty()
                    && self
                        .projection()
                        .blocks_for_region(&edit.range)
                        .iter()
                        .any(|block| {
                            block.range == edit.range
                                && matches!(
                                    block.kind,
                                    super::super::BlockKind::ListItem {
                                        item_start: true,
                                        ..
                                    }
                                )
                        })
                    || edit.range.is_empty()
                        && !edit.replacement.trim().is_empty()
                        && self
                            .projection()
                            .blocks_for_region(&edit.range)
                            .iter()
                            .any(|block| {
                                if block.range != edit.range
                                    || !matches!(
                                        block.kind,
                                        super::super::BlockKind::ListItem {
                                            item_start: true,
                                            ..
                                        }
                                    )
                                {
                                    return false;
                                }
                                // Filling an empty item beside a blank separator can
                                // change looseness in either direction, including in
                                // ancestor lists as continuation ownership changes.
                                // Retaining any old looseness is unsound here.
                                let at = block.range.start;
                                let length = self.projection().text_tree().byte_len();
                                [
                                    at.checked_sub(1).map(|before| (before, before)),
                                    (at < length).then_some((at + 1, at)),
                                ]
                                .into_iter()
                                .flatten()
                                .any(|(neighbor, boundary)| {
                                    self.projection()
                                        .blocks_for_region(&(neighbor..neighbor))
                                        .iter()
                                        .any(|neighbor| neighbor.list_level().is_some())
                                        && self
                                            .markdown_source_separator_count(boundary..boundary + 1)
                                            .map_or(true, |count| count > 1)
                                })
                            })
                    || markdown_list_structure::empty_insertion_patches(
                        self,
                        &edit.range,
                        &edit.replacement,
                    )
                    .is_ok_and(|patches| patches.is_some())
                    || edit.range.is_empty() && !edit.replacement.is_empty()
                    && self.projection().blocks_for_region(&edit.range).iter().any(|block| {
                        block.range == edit.range
                            && matches!(block.kind, super::super::BlockKind::ListItem { .. })
                    })
                    // An empty item may leave a following indented paragraph
                    // outside its list. Filling it can absorb that paragraph
                    // and change looseness across the enclosing list.
                    && self.projection().blocks_for_region(&(
                        edit.range.start..edit.range.start.saturating_add(1)
                            .min(self.projection().text_tree().byte_len())
                    )).iter().any(|block| {
                        block.range.start == edit.range.start + 1
                            && !matches!(block.kind, super::super::BlockKind::ListItem { .. })
                    })
            })
    }

    fn can_inherit_markdown_list_context(
        &self,
        edits: &[TextEdit],
        patches: &[SourcePatch],
    ) -> bool {
        if self.format() != Format::Markdown
            || edits.is_empty()
            || self.markdown_edits_fill_empty_list_item(edits)
        {
            return false;
        }
        let mut source_bodies = Vec::new();
        for (index, edit) in edits.iter().enumerate() {
            if markdown_list_structure::empty_insertion_patches(
                self,
                &edit.range,
                &edit.replacement,
            )
            .is_ok_and(|patches| patches.is_some())
            {
                return false;
            }
            let Some(block) = self
                .projection()
                .blocks_for_region(&edit.range)
                .into_iter()
                .find(|block| {
                    block.range.start <= edit.range.start
                        && edit.range.end <= block.range.end
                        && !block.style.is_code_block()
                        && matches!(block.kind, super::super::BlockKind::ListItem { .. })
                })
            else {
                return false;
            };
            if markdown_block_styles::empties_body(&edits[index..], &block.range) {
                // An empty item can change the enclosing list's looseness.
                return false;
            }
            let Some(body) = self.projection().source_range(block.range) else {
                return false;
            };
            source_bodies.push(body);
        }
        // Cooked body patches retain the source labels. Their enclosing list
        // stack may begin before this local parse region, so retain its already
        // validated level, ordinal, and paragraph membership.
        patches.iter().all(|patch| {
            source_bodies.iter().any(|body| {
                if body.start > patch.range.start || patch.range.end > body.end {
                    return false;
                }
                // An authored prefix can create another list/quote/heading
                // inside the retained item. Its old container partition is
                // no longer proof of the candidate's structure, even though
                // the patch lies entirely inside the old visible body.
                let Ok(replacement) = self
                    .encoding()
                    .decode_region(&patch.replacement, patch.range.start)
                else {
                    return false;
                };
                if replacement.text.contains(['\r', '\n']) {
                    return false;
                }
                if patch.range.start == body.start {
                    if replacement.text.starts_with([' ', '\t']) {
                        // Raw clipboard source is not necessarily escaped
                        // like typed prose. Leading whitespace may become
                        // list padding, so require the parsed candidate.
                        return false;
                    }
                    let prefix = replacement.text.trim_start_matches([' ', '\t']);
                    let begins_item = super::super::markdown_blocks::marker_prefix_geometry(prefix)
                        .is_some_and(|(content, _)| {
                            content < prefix.len()
                                || prefix.ends_with([' ', '\t'])
                                || patch.range.end == body.end
                        });
                    let rule = prefix.len() >= 3
                        && ['-', '*', '_']
                            .iter()
                            .any(|marker| prefix.chars().all(|ch| ch == *marker));
                    let task = prefix.as_bytes();
                    let begins_task = task.first() == Some(&b'[')
                        && task
                            .get(1)
                            .is_some_and(|byte| matches!(byte, b' ' | b'\t' | b'x' | b'X'))
                        && task.get(2) == Some(&b']')
                        && task.get(3).is_some_and(|byte| byte.is_ascii_whitespace());
                    if begins_item
                        || begins_task
                        || rule
                        || prefix.starts_with('>')
                        || prefix.trim_start_matches('#').starts_with([' ', '\t'])
                            && prefix.starts_with('#')
                        || prefix.starts_with("```")
                        || prefix.starts_with("~~~")
                    {
                        return false;
                    }
                }
                true
            })
        })
    }

    /// Ancestor list markers can lie before the regional restart. Remove only
    /// the old prose body's hidden indentation, keeping source coordinates and
    /// all visible contributors. Otherwise a continuation is parsed as code
    /// before its validated list ownership is restored.
    fn markdown_list_region_body_input(
        &self,
        input: &super::super::line_endings::NormalizedText,
        old_formatted: &Range<usize>,
        old_source_start: usize,
        patches: &[SourcePatch],
    ) -> Result<super::super::line_endings::NormalizedText, ModelTransactionError> {
        let Some(first_source) = input.first_unit().map(|unit| unit.source.start) else {
            return Ok(input.clone());
        };
        let Ok(capture_start) = self.projection().map_source_boundary(
            self.revision(),
            old_source_start,
            BoundaryAffinity::Downstream,
        ) else {
            return Ok(input.clone());
        };
        let blocks = self.projection().blocks_for_region(
            &(capture_start.formatted_offset.min(old_formatted.start)..old_formatted.end),
        );
        let mut omitted_items = std::collections::BTreeMap::new();
        for block in &blocks {
            let Some(item) = block
                .containers
                .iter()
                .rev()
                .find(|member| member.container.kind == super::super::ContainerKind::ListItem)
            else {
                continue;
            };
            let omitted = omitted_items.entry(item.container.id).or_insert(true);
            if item.starts_here {
                let at = self
                    .projection()
                    .source_insertion_point(block.range.start, true)
                    .ok_or(DocumentError::AmbiguousProjection)?;
                let row = self
                    .state()
                    .source_hard_lines
                    .line_at_offset(at)
                    .and_then(|index| self.state().source_hard_lines.get(index))
                    .ok_or(DocumentError::AmbiguousProjection)?;
                let row_start =
                    rebase_source_boundary(row.start, patches, Association::BeforeInsertion)?;
                if row_start >= first_source {
                    *omitted = false;
                }
            }
        }
        let mut prefixes = std::collections::BTreeMap::new();
        // An empty continuation has a real source caret but no character
        // contributor. Its hidden item indentation still needs the same
        // parser-only removal when the first character is inserted; otherwise
        // a tab or four spaces at this restart falsely gives it Code style.
        for block in &blocks {
            if !block.range.is_empty()
                || block.range.start < old_formatted.start
                || block.range.end > old_formatted.end
                || block.style.is_code_block()
                || !matches!(block.kind, super::super::BlockKind::ListItem { .. })
                || !block
                    .containers
                    .iter()
                    .rev()
                    .find(|member| member.container.kind == super::super::ContainerKind::ListItem)
                    .is_some_and(|member| omitted_items.get(&member.container.id) == Some(&true))
            {
                continue;
            }
            let at = self
                .projection()
                .source_insertion_point(block.range.start, true)
                .ok_or(DocumentError::AmbiguousProjection)?;
            let row = self
                .state()
                .source_hard_lines
                .line_at_offset(at)
                .and_then(|index| self.state().source_hard_lines.get(index))
                .ok_or(DocumentError::AmbiguousProjection)?;
            prefixes.insert(row.start, at);
        }
        for span in self.projection().provenance_for_region(old_formatted) {
            let owner = blocks
                .partition_point(|block| block.range.start <= span.formatted.start)
                .checked_sub(1)
                .and_then(|index| blocks.get(index));
            if span.formatted.is_empty()
                || span.source.is_empty()
                || !owner.is_some_and(|block| {
                    span.formatted.end <= block.range.end
                        && !block.style.is_code_block()
                        && matches!(block.kind, super::super::BlockKind::ListItem { .. })
                        && block
                            .containers
                            .iter()
                            .rev()
                            .find(|member| {
                                member.container.kind == super::super::ContainerKind::ListItem
                            })
                            .is_some_and(|member| {
                                omitted_items.get(&member.container.id) == Some(&true)
                            })
                })
            {
                continue;
            }
            let Some(index) = self
                .state()
                .source_hard_lines
                .line_at_offset(span.source.start)
            else {
                continue;
            };
            let row = self
                .state()
                .source_hard_lines
                .get(index)
                .ok_or(DocumentError::InternalInconsistency)?;
            if span.source.end > row.end || prefixes.contains_key(&row.start) {
                continue;
            }
            if self
                .projection()
                .text_tree()
                .slice(span.formatted.clone())
                .map_err(DocumentError::FormattedTextStorage)?
                .chars()
                .all(|ch| ch == '\n')
            {
                continue;
            }
            prefixes.insert(row.start, span.source.start);
        }
        let mut removed = Vec::new();
        // A captured item marker can retain indentation from ancestors outside
        // this regional restart. Remove the common ancestor indentation only
        // from parser input; its source bytes and restored list owners remain.
        let lines = super::super::paragraph_flow::source_lines(input);
        if let Some(first) = lines
            .iter()
            .find(|line| !input.text[(*line).clone()].trim().is_empty())
        {
            let row = &input.text[first.clone()];
            let indentation = row.bytes().take_while(|byte| *byte == b' ').count();
            if indentation > 0
                && super::super::markdown_blocks::marker_prefix_length(&row[indentation..])
                    .is_some()
            {
                let common = lines
                    .iter()
                    .filter(|line| !input.text[(*line).clone()].trim().is_empty())
                    .map(|line| {
                        input.text[line.clone()]
                            .bytes()
                            .take_while(|byte| *byte == b' ')
                            .count()
                    })
                    .min()
                    .unwrap_or(0);
                if common > 0 {
                    removed.extend(
                        lines
                            .iter()
                            .filter(|line| !input.text[(*line).clone()].trim().is_empty())
                            .map(|line| line.start..line.start + common),
                    );
                }
            }
        }
        for (start, visible) in prefixes {
            let start = rebase_source_boundary(start, patches, Association::BeforeInsertion)?;
            let visible = rebase_source_boundary(visible, patches, Association::BeforeInsertion)?;
            let first = input.unit_partition_point(|unit| unit.source.start < start);
            let end = input.unit_partition_point(|unit| unit.source.end <= visible);
            if first >= end {
                continue;
            }
            let first = input.unit(first).unwrap().normalized.start;
            let prefix = &input.text[first..input.unit(end - 1).unwrap().normalized.end];
            let quote = super::super::markdown_quotes::prefix(prefix);
            let white = prefix[quote..]
                .bytes()
                .take_while(|byte| matches!(byte, b' ' | b'\t'))
                .count();
            if white > 0 {
                let at = first + quote;
                removed.push(at..at + white);
            }
        }
        removed.sort_by_key(|range| range.start);
        let mut merged: Vec<Range<usize>> = Vec::new();
        for range in removed {
            if let Some(last) = merged.last_mut().filter(|last| range.start <= last.end) {
                last.end = last.end.max(range.end);
            } else {
                merged.push(range);
            }
        }
        let removed = merged;
        let mut result = super::super::line_endings::NormalizedText::new(input.encoding);
        result.endings.reserve(input.endings.len());
        let mut ending = 0;
        let mut hidden = 0;
        for unit in input.units() {
            while hidden < removed.len() && removed[hidden].end <= unit.normalized.start {
                hidden += 1;
            }
            if removed
                .get(hidden)
                .is_some_and(|range| range.contains(&unit.normalized.start))
            {
                continue;
            }
            let start = result.text.len();
            result.text.push_str(&input.text[unit.normalized.clone()]);
            let mut next = unit.clone();
            next.normalized = start..result.text.len();
            while ending < input.endings.len()
                && input.endings[ending].normalized.start < unit.normalized.start
            {
                ending += 1;
            }
            if let Some(original) = input
                .endings
                .get(ending)
                .filter(|ending| ending.normalized == unit.normalized)
            {
                let mut original = original.clone();
                original.normalized = next.normalized.clone();
                result.endings.push(original);
            }
            result.push_unit(next);
        }
        Ok(result)
    }

    pub(super) fn markdown_edit_needs_reference_context(&self, edits: &[TextEdit]) -> bool {
        if !self.format().is_markdown() {
            return false;
        }
        // Many edits can share one long row; scan each row once.
        let mut rows = std::collections::BTreeSet::new();
        edits.iter().any(|edit| {
            if self.markdown_range_has_references(&edit.range) || edit.replacement.contains('[') {
                return true;
            }
            self.projection()
                .hard_line_at_offset(edit.range.start)
                .filter(|&row| rows.insert(row))
                .and_then(|i| self.projection().hard_line_range(i))
                .is_some_and(|range| {
                    self.projection()
                        .text_tree()
                        .slice(range)
                        .is_ok_and(|text| {
                            super::super::markdown_syntax::needs_reference_context(&text)
                        })
                })
        })
    }

    /// Projected references in or beside `range`. Formatted text hides code
    /// span and task-marker syntax, so a bounded parse that checks its own
    /// old and new source with `source_needs_reference_context` needs only
    /// this projection check, not the formatted-text bracket check.
    pub(in crate::document) fn markdown_range_has_references(&self, range: &Range<usize>) -> bool {
        if !self.format().is_markdown() {
            return false;
        }
        // A reference image hides its brackets in WYSIWYG, but its
        // destination still depends on definitions outside this paragraph.
        // Regional reparsing must retain that global grammar dependency.
        if self
            .projection()
            .blocks_for_region(range)
            .iter()
            .any(|block| {
                self.projection()
                    .inline_images_for_region(&block.range)
                    .iter()
                    .any(|image| !image.inline && !image.html)
            })
        {
            return true;
        }
        let reference = |span: &StyleSpan| {
            span.application == StyleApplication::Automatic("Markdown reference".into())
        };
        // Reference definitions may span several physical rows. A
        // continuation row has no bracket of its own, but carries the
        // same global dependency; boundary insertions touch it too.
        self.projection()
            .style_spans_for_region(
                &(range.start.saturating_sub(1)
                    ..range
                        .end
                        .saturating_add(1)
                        .min(self.projection().text_tree().byte_len())),
            )
            .iter()
            .any(reference)
            || self
                .projection()
                .blocks_for_region(range)
                .iter()
                .any(|block| {
                    self.projection()
                        .style_spans_for_region(&block.range)
                        .iter()
                        .any(reference)
                })
    }

    /// Whether a heading block takes its level from an underline row rather
    /// than ATX markers on its own row.
    fn markdown_setext_heading(&self, block: &super::super::Block) -> Result<bool, DocumentError> {
        let content = self
            .projection()
            .source_range(block.range.clone())
            .ok_or(DocumentError::AmbiguousProjection)?;
        let lines = &self.state().source_hard_lines;
        let line = lines
            .line_at_offset(content.end.saturating_sub(1).max(content.start))
            .ok_or(DocumentError::AmbiguousProjection)?;
        let Some(next) = lines.get(line + 1) else {
            return Ok(false);
        };
        if next.len() > 4096 {
            return Ok(false);
        }
        let bytes = self
            .state()
            .source
            .bytes_in(next.clone())
            .ok_or(DocumentError::AmbiguousProjection)?;
        let row = self.encoding().decode_region(&bytes, next.start)?.text;
        let underline = super::super::markdown_quotes::prefix(&row);
        let underline = row[underline..].trim();
        Ok(!underline.is_empty()
            && (underline.bytes().all(|byte| byte == b'=')
                || underline.bytes().all(|byte| byte == b'-')))
    }

    pub(super) fn line_local_projection_region(
        &self,
        edits: &[TextEdit],
        source_patches: &[SourcePatch],
    ) -> Result<Regional<LineLocalProjectionRegion>, ModelTransactionError> {
        self.line_local_projection_region_with_context(edits, source_patches, false)
    }

    /// Whether a patch adds or removes a quote marker in its row's container
    /// prefix: only whitespace and quote markers precede it there.
    fn patches_change_row_quote_prefix(
        &self,
        patches: &[SourcePatch],
    ) -> Result<bool, DocumentError> {
        const PREFIX_LIMIT: usize = 64;
        for patch in patches {
            let Some(row) = self
                .state()
                .source_hard_lines
                .line_at_offset(patch.range.start)
                .and_then(|line| self.state().source_hard_lines.get(line))
            else {
                continue;
            };
            if patch.range.start - row.start > PREFIX_LIMIT {
                continue;
            }
            let before = self
                .state()
                .source
                .bytes_in(row.start..patch.range.start)
                .ok_or(DocumentError::AmbiguousProjection)?;
            if !self
                .encoding()
                .decode_region(&before, row.start)?
                .text
                .chars()
                .all(|c| matches!(c, ' ' | '\t' | '>'))
            {
                continue;
            }
            let old = self
                .state()
                .source
                .bytes_in(patch.range.start..patch.range.end.min(patch.range.start + PREFIX_LIMIT))
                .ok_or(DocumentError::AmbiguousProjection)?;
            let new = &patch.replacement[..patch.replacement.len().min(PREFIX_LIMIT)];
            for bytes in [&old[..], new] {
                // A bounded slice may end inside an encoded scalar.
                let text = match self.encoding().decode_region(bytes, patch.range.start) {
                    Ok(decoded) => decoded.text,
                    Err(_) => return Ok(true),
                };
                if text.trim_start_matches([' ', '\t']).starts_with('>') {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    pub(super) fn line_local_projection_region_with_context(
        &self,
        edits: &[TextEdit],
        source_patches: &[SourcePatch],
        authored_syntax: bool,
    ) -> Result<Regional<LineLocalProjectionRegion>, ModelTransactionError> {
        proven!(self.check_line_local_edits(edits)?);
        let fills_empty_item = self.markdown_edits_fill_empty_list_item(edits);
        let retained_separator = self.retained_paragraph_separator(edits, source_patches);
        proven!(self.check_line_local_patches(
            edits,
            source_patches,
            authored_syntax,
            fills_empty_item,
            retained_separator.as_ref(),
        )?);
        let (first_line, last_line) = proven!(self.edited_hard_lines(edits)?);
        let mut region = RegionLines {
            first: first_line,
            last: last_line,
            list_grammar: false,
            retained_separator,
        };
        if self.format() == Format::Markdown {
            proven!(self.widen_markdown_region(
                edits,
                source_patches,
                authored_syntax,
                fills_empty_item,
                &mut region,
            )?);
        }
        let RegionLines {
            first: first_line,
            last: last_line,
            list_grammar: list_grammar_region,
            retained_separator,
        } = region;
        let hard_lines = first_line..last_line.saturating_add(1);
        if hard_lines.is_empty()
            || (!self.format().is_literal()
                && !list_grammar_region
                && hard_lines.len() > MAX_LINE_LOCAL_PROJECTION_HARD_LINES)
        {
            return Ok(Regional::Declined("region exceeds the hard-line limit"));
        }

        let first_formatted = self
            .projection()
            .hard_line_range(first_line)
            .ok_or(DocumentError::InternalInconsistency)?;
        let last_formatted = self
            .projection()
            .hard_line_range(last_line)
            .ok_or(DocumentError::InternalInconsistency)?;
        let mut old_formatted = first_formatted.start..last_formatted.end;
        if list_grammar_region
            && self
                .markdown_edit_needs_reference_context(&[TextEdit::new(old_formatted.clone(), "")])
        {
            // Neighboring items brought into the parse carry dependencies too.
            // A reference image can resolve through a definition outside this
            // list even when the edited item itself contains no reference.
            return Ok(Regional::Declined(
                "list region needs reference definitions",
            ));
        }
        if self.format().is_literal() && old_formatted.len() > 2 * LITERAL_EDIT_CONTEXT_BYTES {
            let first_edit = edits
                .first()
                .ok_or(DocumentError::InternalInconsistency)?
                .range
                .start;
            let last_edit = edits
                .last()
                .ok_or(DocumentError::InternalInconsistency)?
                .range
                .end;
            if let Some((extent, _)) = self
                .projection()
                .literal_projection_extent(&(first_edit..last_edit))
            {
                // Compact mapping runs have bounded byte size and break at
                // hard-line separators. The unchanged outer block/line tails
                // are retained by the persistent projection splice.
                old_formatted =
                    extent.start.max(first_formatted.start)..extent.end.min(last_formatted.end);
            }
        }

        let (source_lines, old_source) = proven!(self.region_source(
            last_line,
            retained_separator.as_ref(),
            &hard_lines,
            &old_formatted,
            &first_formatted,
            &last_formatted,
        )?);
        if source_patches.iter().any(|patch| {
            patch.part != SourcePartId::PRIMARY
                || patch.range.start < old_source.start
                || patch.range.end > old_source.end
        }) {
            return Ok(Regional::Declined(
                "patch extends beyond the regional source",
            ));
        }
        if authored_syntax && !list_grammar_region && old_source.len() > 32768 {
            return Err(DocumentError::UnsupportedFormatting.into());
        }

        Ok(Regional::Verified(LineLocalProjectionRegion {
            hard_lines,
            source_lines,
            old_formatted,
            old_source,
            retained_separator,
        }))
    }

    /// Declines edits whose dependencies reach beyond their hard lines:
    /// literal HTML grammar, reference definitions, tables, and an empty
    /// paragraph beside unclosed HTML.
    fn check_line_local_edits(
        &self,
        edits: &[TextEdit],
    ) -> Result<Regional<()>, ModelTransactionError> {
        if markdown_html_edit::edit_changes_literal_html_grammar(self, edits)? {
            return Ok(Regional::Declined("edit changes literal HTML grammar"));
        }
        if self.markdown_edit_needs_reference_context(edits) {
            return Ok(Regional::Declined("edit needs reference definitions"));
        }
        if edits.iter().any(|edit| {
            self.projection().table_at(edit.range.start).is_some()
                || self.projection().table_at(edit.range.end).is_some()
        }) {
            return Ok(Regional::Declined("edit touches a table"));
        }
        if self.format() == Format::Markdown
            && edits.iter().any(|edit| {
                // Unclosed HTML can own text beyond the regional list context.
                self.projection()
                    .blocks_for_region(&edit.range)
                    .iter()
                    .any(|block| {
                        block.range.is_empty()
                            && block.kind == super::super::BlockKind::Paragraph
                            && self
                                .projection()
                                .blocks_for_region(
                                    &(block.range.start.saturating_sub(1)
                                        ..block
                                            .range
                                            .end
                                            .saturating_add(1)
                                            .min(self.projection().text_tree().byte_len())),
                                )
                                .iter()
                                .any(|neighbor| neighbor.markdown_html)
                    })
            })
        {
            return Ok(Regional::Declined("empty paragraph beside unclosed HTML"));
        }
        Ok(Regional::Verified(()))
    }

    /// The source of an explicit prose separator after the single edited
    /// paragraph row. It proves independence from the following paragraph,
    /// so the region captures this small contributor, never that body's
    /// potentially unbounded physical line.
    fn retained_paragraph_separator(
        &self,
        edits: &[TextEdit],
        source_patches: &[SourcePatch],
    ) -> Option<Range<usize>> {
        if self.format() == Format::Markdown {
            edits
                .first()
                .and_then(|edit| {
                    let line = self.projection().hard_line_at_offset(edit.range.start)?;
                    let row = self.projection().hard_line_range(line)?;
                    if !edits.iter().all(|edit| {
                        row.start <= edit.range.start
                            && edit.range.end <= row.end
                            && !edit.replacement.contains(['\n', '\r'])
                    }) {
                        return None;
                    }
                    let blocks = self.projection().blocks_for_region(&row);
                    if !blocks.iter().any(|block| {
                        block.range == row
                            && block.kind == super::super::BlockKind::Paragraph
                            && block.quote_depth == 0
                            && !block.markdown_html
                    }) {
                        return None;
                    }
                    self.projection()
                        .provenance_for_region(&(row.end..row.end + 1))
                        .into_iter()
                        .find(|span| {
                            span.formatted == (row.end..row.end + 1) && !span.source.is_empty()
                        })
                        .map(|span| span.source)
                })
                .filter(|boundary| {
                    markdown_block_styles::explicit_paragraph_separator(
                        self,
                        boundary,
                        source_patches,
                    )
                    .unwrap_or(false)
                })
        } else {
            None
        }
    }

    /// Declines patches that change line endings outside a retained
    /// separator, code, HTML or fence-delimiter edits, and edits that change
    /// hard-line topology.
    fn check_line_local_patches(
        &self,
        edits: &[TextEdit],
        source_patches: &[SourcePatch],
        authored_syntax: bool,
        fills_empty_item: bool,
        retained_separator: Option<&Range<usize>>,
    ) -> Result<Regional<()>, ModelTransactionError> {
        if self.format() == Format::Markdown {
            for patch in source_patches.iter().filter(|_| !authored_syntax) {
                let old = self
                    .state()
                    .source
                    .bytes_in(patch.range.clone())
                    .ok_or(DocumentError::InternalInconsistency)?;
                for bytes in [&old, &patch.replacement] {
                    let decoded = self.encoding().decode_region(bytes, patch.range.start)?;
                    if !normalize(&decoded, self.file_format()).endings.is_empty()
                        && !fills_empty_item
                        && !retained_separator.is_some_and(|separator| {
                            separator.start < patch.range.start && patch.range.end <= separator.end
                        })
                    {
                        return Ok(Regional::Declined(
                            "patch changes line endings outside a retained separator",
                        ));
                    }
                }
            }
        }
        if self.format().is_markdown()
            && edits.iter().any(|edit| {
                (!authored_syntax && edit.replacement.contains(['`', '~']))
                    || self
                        .projection()
                        .blocks_for_region(&edit.range)
                        .iter()
                        .any(|block| {
                            block.markdown_html
                                || super::super::edit_boundary::is_code_paragraph(self, block)
                                    .unwrap_or(true)
                        })
            })
        {
            return Ok(Regional::Declined("code, HTML or fence-delimiter edit"));
        }
        if edits.is_empty() {
            return Ok(Regional::Declined("no retained edits"));
        }
        for edit in edits.iter().filter(|_| !self.format().is_literal()) {
            let replaced = self
                .projection()
                .text_tree()
                .slice(edit.range.clone())
                .map_err(DocumentError::FormattedTextStorage)?;
            if edit.replacement.contains('\r')
                || replaced.contains('\r')
                || edit.replacement.contains('\n')
                || replaced.contains('\n')
            {
                // Edits that change hard-line topology require the whole pipeline.
                return Ok(Regional::Declined("edit changes hard-line topology"));
            }
        }
        Ok(Regional::Verified(()))
    }

    /// The first and last hard lines the edits touch.
    fn edited_hard_lines(
        &self,
        edits: &[TextEdit],
    ) -> Result<Regional<(usize, usize)>, ModelTransactionError> {
        let mut first_line = usize::MAX;
        let mut last_line = 0usize;
        for edit in edits {
            let Some(line) = self.projection().hard_line_at_offset(edit.range.start) else {
                return Ok(Regional::Declined("edited hard line not found"));
            };
            let Some(line_range) = self.projection().hard_line_range(line) else {
                return Ok(Regional::Declined("edited hard line not found"));
            };
            if edit.range.start < line_range.start
                || (!self.format().is_literal() && edit.range.end > line_range.end)
            {
                return Ok(Regional::Declined("edit spans hard lines"));
            }
            first_line = first_line.min(line);
            last_line = last_line.max(if self.format().is_literal() {
                self.projection()
                    .hard_line_at_offset(edit.range.end)
                    .unwrap_or(line)
            } else {
                line
            });
        }
        Ok(Regional::Verified((first_line, last_line)))
    }

    /// Widens a Markdown region over the blocks, neighbors and list grammar
    /// its edits depend on.
    fn widen_markdown_region(
        &self,
        edits: &[TextEdit],
        source_patches: &[SourcePatch],
        authored_syntax: bool,
        fills_empty_item: bool,
        region: &mut RegionLines,
    ) -> Result<Regional<()>, ModelTransactionError> {
        let start = self
            .projection()
            .hard_line_range(region.first)
            .unwrap()
            .start;
        let end = self.projection().hard_line_range(region.last).unwrap().end;
        let blocks = self.projection().blocks_for_region(&(start..end));
        if let (Some(first), Some(last)) = (blocks.first(), blocks.last()) {
            region.first = region.first.min(
                self.projection()
                    .hard_line_at_offset(first.range.start)
                    .unwrap(),
            );
            region.last = region.last.max(
                self.projection()
                    .hard_line_at_offset(last.range.end)
                    .unwrap(),
            );
        }
        // A setext heading's underline is a separate source row. When an
        // edit replaces the heading's whole text, the regional parse loses
        // the contributor that ties its row to that underline and would
        // publish a paragraph.
        if blocks.iter().any(|block| {
            matches!(block.kind, super::super::BlockKind::Heading(_))
                && !block.range.is_empty()
                && edits.iter().any(|edit| {
                    edit.range.start <= block.range.start && block.range.end <= edit.range.end
                })
                && self.markdown_setext_heading(block).unwrap_or(true)
        }) {
            return Ok(Regional::Declined(
                "edit replaces a setext heading's whole text",
            ));
        }
        // Authored rows added at an empty paragraph (an alert marker
        // above its empty body) leave no visible row for the regional row
        // map to pair with the neighbor captured below that paragraph.
        if authored_syntax
            && blocks.iter().any(|block| block.range.is_empty())
            && source_patches.iter().any(|patch| {
                patch.replacement.contains(&b'\n') || patch.replacement.contains(&b'\r')
            })
        {
            return Ok(Regional::Declined("authored rows at an empty paragraph"));
        }
        // New block syntax before blank rows can take ownership of them
        // (an item owns following blank lines), which the edited row's
        // parse cannot see.
        if authored_syntax
            && region.last + 1 < self.projection().hard_line_count()
            && self
                .projection()
                .blocks_for_region(&self.projection().hard_line_range(region.last + 1).unwrap())
                .iter()
                .any(|block| block.range.is_empty())
        {
            return Ok(Regional::Declined(
                "authored syntax precedes empty paragraphs",
            ));
        }
        if fills_empty_item && region.last + 1 < self.projection().hard_line_count() {
            // Filling an empty marker can change the ownership of the
            // following indented paragraph. Its support separator and the
            // affected neighbor are part of the same list grammar proof.
            let next = self.projection().hard_line_range(region.last + 1).unwrap();
            let neighbors = self.projection().blocks_for_region(&next);
            if neighbors.iter().any(|block| block.markdown_html) {
                return Ok(Regional::Declined("HTML follows a filled empty list item"));
            }
            // Filled, the item can also own the blank rows after it. The
            // block beyond them decides where it ends, which a parse that
            // stops at those rows cannot see.
            if neighbors.iter().any(|block| block.range.is_empty()) {
                return Ok(Regional::Declined(
                    "blank rows follow a filled empty list item",
                ));
            }
            if let Some(last) = neighbors.last() {
                region.last = self
                    .projection()
                    .hard_line_at_offset(last.range.end)
                    .unwrap();
                region.retained_separator = None;
            }
        }
        // Prose can absorb the next physical line as a setext underline
        // or continuation. Verify sensitive neighbors with the edit
        // instead of inheriting their old projection.
        if region.last + 1 < self.projection().hard_line_count() {
            let next = self.projection().hard_line_range(region.last + 1).unwrap();
            let neighbors = self.projection().blocks_for_region(&next);
            if region.retained_separator.is_none()
                && blocks.iter().any(|block| {
                    block.range.is_empty() && block.kind == super::super::BlockKind::Paragraph
                })
            {
                if neighbors.iter().any(|block| {
                    block.markdown_html
                        || super::super::edit_boundary::is_code_paragraph(self, block)
                            .unwrap_or(true)
                }) {
                    return Ok(Regional::Declined("code or HTML follows the edited prose"));
                }
                if let Some(last) = neighbors.last() {
                    region.last = self
                        .projection()
                        .hard_line_at_offset(last.range.end)
                        .unwrap();
                }
            }
        }
        // A quote marker added or removed at a row's start can join the
        // edited rows to an adjacent container, or split them from one.
        // That ownership change reaches beyond the edited rows. List
        // markers are covered by the list-context checks below.
        if self.patches_change_row_quote_prefix(source_patches)?
            && [region.first.checked_sub(1), Some(region.last + 1)]
                .into_iter()
                .flatten()
                .filter_map(|line| self.projection().hard_line_range(line))
                .any(|row| {
                    self.projection()
                        .blocks_for_region(&row)
                        .iter()
                        .any(|block| !block.containers.is_empty())
                })
        {
            return Ok(Regional::Declined("quote syntax beside another container"));
        }
        self.widen_to_list_grammar(edits, source_patches, authored_syntax, &blocks, region)
    }

    /// Widens the region over a list whose grammar the edits can change,
    /// with the owner before it when no explicit separator proves
    /// independence.
    fn widen_to_list_grammar(
        &self,
        edits: &[TextEdit],
        source_patches: &[SourcePatch],
        authored_syntax: bool,
        blocks: &[super::super::Block],
        region: &mut RegionLines,
    ) -> Result<Regional<()>, ModelTransactionError> {
        if !self.can_inherit_markdown_list_context(edits, source_patches) {
            let in_list = |line| {
                self.projection()
                    .hard_line_range(line)
                    .is_some_and(|range| {
                        self.projection()
                            .blocks_for_region(&range)
                            .iter()
                            .any(|block| {
                                matches!(block.kind, super::super::BlockKind::ListItem { .. })
                                    || block.containers.iter().any(|member| {
                                        matches!(
                                            member.container.kind,
                                            super::super::ContainerKind::List { .. }
                                        )
                                    })
                            })
                    })
            };
            let empty_beside_list = blocks.iter().any(|block| block.range.is_empty())
                && (region.first.checked_sub(1).is_some_and(in_list)
                    || (region.last + 1 < self.projection().hard_line_count()
                        && in_list(region.last + 1)));
            if authored_syntax || (region.first..=region.last).any(in_list) || empty_beside_list {
                // List grammar reaches adjacent items even when an editable
                // empty paragraph lies between them. Creation also changes
                // a neighboring list's first item and tight/loose spacing.
                // Only literal body edits can inherit those dependencies.
                let indexed = self.projection().list_indentation_blocks();
                let first = indexed
                    .index_touching_point(
                        self.projection()
                            .hard_line_range(region.first)
                            .unwrap()
                            .start,
                    )
                    .ok_or(DocumentError::InternalInconsistency)?;
                let last = indexed
                    .index_touching_point(
                        self.projection().hard_line_range(region.last).unwrap().end,
                    )
                    .ok_or(DocumentError::InternalInconsistency)?;
                let first = indexed
                    .find_navigation(0..first, true, |summary| summary.flags & 16 != 0)
                    .map_or(0, |index| index + 1);
                let end = indexed
                    .find_navigation(last + 1..indexed.len(), false, |summary| {
                        summary.flags & 16 != 0
                    })
                    .unwrap_or(indexed.len());
                // A complete list is a grammar dependency in its own right:
                // its item count is independent of the small paragraph-band
                // limit. The first unrelated owner still ends this region.
                region.list_grammar = indexed
                    .find_navigation(first..end, false, |summary| summary.maximum > 0)
                    .is_some();
                if region.list_grammar {
                    let list_first = self
                        .projection()
                        .hard_line_at_offset(indexed.get(first).unwrap().range.start)
                        .unwrap();
                    let list_last = self
                        .projection()
                        .hard_line_at_offset(indexed.get(end - 1).unwrap().range.end)
                        .unwrap();
                    if list_last != region.last {
                        region.retained_separator = None;
                    }
                    region.first = list_first;
                    region.last = list_last;
                }
            }
        }
        if region.list_grammar && region.first > 0 {
            let start = self
                .projection()
                .hard_line_range(region.first)
                .unwrap()
                .start;
            let boundary = self
                .projection()
                .source_range(start - 1..start)
                .ok_or(DocumentError::AmbiguousProjection)?;
            if !markdown_block_styles::explicit_paragraph_separator(self, &boundary, &[])?
                || !markdown_block_styles::explicit_paragraph_separator(
                    self,
                    &boundary,
                    source_patches,
                )?
            {
                // A nonempty marker may interrupt prose where an empty
                // marker cannot. Capture that preceding owner so a parse
                // cannot silently borrow a missing outer separator.
                let previous = self.projection().blocks_for_region(&(start - 1..start - 1));
                let Some(previous) = previous.iter().find(|block| block.range.end < start) else {
                    return Ok(Regional::Declined(
                        "list grammar region has no preceding owner",
                    ));
                };
                if previous.range.len() > 32768
                    || !previous.containers.is_empty()
                    || previous.markdown_html
                    || previous.quote_depth != 0
                {
                    return Ok(Regional::Declined(
                        "list grammar region follows a structural owner",
                    ));
                }
                region.first = self
                    .projection()
                    .hard_line_at_offset(previous.range.start)
                    .unwrap();
            }
        }
        Ok(Regional::Verified(()))
    }

    /// The physical source rows and source range of a region.
    fn region_source(
        &self,
        last_line: usize,
        retained_separator: Option<&Range<usize>>,
        hard_lines: &Range<usize>,
        old_formatted: &Range<usize>,
        first_formatted: &Range<usize>,
        last_formatted: &Range<usize>,
    ) -> Result<Regional<(Range<usize>, Range<usize>)>, ModelTransactionError> {
        let mut source_lines = if !self.format().is_markdown()
            && self.state().source_hard_lines.len() == self.projection().hard_line_count()
        {
            hard_lines.clone()
        } else if self.format().is_markdown() {
            let provenance = self.projection().provenance_for_region(old_formatted);
            let (source_start, source_end) = match (provenance.first(), provenance.last()) {
                (Some(first), Some(last)) => (first.source.start, last.source.end),
                _ => {
                    // An empty paragraph contributes no provenance span; its
                    // editable boundary still identifies the physical row.
                    let Ok(range) = super::super::rich_text::text_source_range(self, old_formatted)
                    else {
                        return Ok(Regional::Declined("empty paragraph source row not found"));
                    };
                    (range.start, range.end.max(range.start + 1))
                }
            };
            let Some(first) = self.state().source_hard_lines.line_at_offset(source_start) else {
                return Ok(Regional::Declined("region source row not found"));
            };
            let Some(last) = self
                .state()
                .source_hard_lines
                .line_at_offset(source_end.saturating_sub(1))
            else {
                return Ok(Regional::Declined("region source row not found"));
            };
            // An alert's hidden marker line opens its first paragraph's quote.
            // Parse it with that paragraph so the regional quote keeps its kind.
            let first = self
                .projection()
                .blocks_for_region(&(old_formatted.start..old_formatted.start))
                .iter()
                .filter(|block| block.range.start == old_formatted.start)
                .find_map(|block| self.alert_opening_line(block))
                .map_or(first, |opening| opening.min(first));
            // The final empty formatted line owns the terminal empty
            // physical source row as well; end-1 identifies its preceding
            // delimiter and would otherwise omit that source record.
            first..if last_line + 1 == self.projection().hard_line_count() {
                self.state().source_hard_lines.len()
            } else {
                last + 1
            }
        } else {
            return Ok(Regional::Declined("region does not map to source rows"));
        };
        let old_source_start = self
            .state()
            .source_hard_lines
            .get(source_lines.start)
            .ok_or(DocumentError::InternalInconsistency)?
            .start;
        let old_source_end = if let Some(separator) = retained_separator {
            source_lines.end = self
                .state()
                .source_hard_lines
                .line_at_offset(separator.end)
                .ok_or(DocumentError::InternalInconsistency)?;
            separator.end
        } else if last_line + 1 == self.projection().hard_line_count() {
            self.state()
                .source_hard_lines
                .get(source_lines.end - 1)
                .ok_or(DocumentError::InternalInconsistency)?
                .end
        } else {
            self.projection()
                .source_range(last_formatted.end..last_formatted.end + 1)
                .ok_or(DocumentError::AmbiguousProjection)?
                .start
        };
        // A trailing row without provenance, such as an empty list item's
        // marker, still lies in the regional source; replace its record too.
        if retained_separator.is_none() && old_source_end > old_source_start {
            let last = self
                .state()
                .source_hard_lines
                .line_at_offset(old_source_end - 1)
                .ok_or(DocumentError::InternalInconsistency)?;
            source_lines.end = source_lines.end.max(last + 1);
        }
        let mut old_source = old_source_start..old_source_end;
        if (self.format().is_literal())
            && (old_formatted.start != first_formatted.start
                || old_formatted.end != last_formatted.end)
        {
            old_source = self
                .projection()
                .source_range(old_formatted.clone())
                .ok_or(DocumentError::AmbiguousProjection)?;
        }
        Ok(Regional::Verified((source_lines, old_source)))
    }
}
/// What a Markdown parse determines inside `range`: block kinds and
/// styles and style spans, clipped to the range and made relative
/// to its start. Regional reparses are compared with the published
/// projection through this signature.
#[derive(Debug, PartialEq)]
pub(super) struct MarkdownRegionSignature {
    blocks: Vec<(
        Range<usize>,
        std::sync::Arc<super::super::projection::BlockAttributes>,
    )>,
    styles: Vec<(Range<usize>, super::super::StyleApplication)>,
}

fn markdown_regional_attributes(
    block: &super::super::Block,
) -> std::sync::Arc<super::super::projection::BlockAttributes> {
    if block.containers.is_empty() {
        return block.attributes.clone();
    }
    let mut attributes = (*block.attributes).clone();
    attributes.containers = attributes
        .containers
        .iter()
        .map(|member| {
            let mut member = member.clone();
            member.starts_here = false;
            member.ends_here = false;
            member
        })
        .collect::<Vec<_>>()
        .into();
    std::sync::Arc::new(attributes)
}

pub(super) fn markdown_region_signature(
    projection: &FormattedDocument,
    range: &Range<usize>,
) -> MarkdownRegionSignature {
    let clip = |inner: &Range<usize>| {
        inner.start.max(range.start) - range.start..inner.end.min(range.end) - range.start
    };
    MarkdownRegionSignature {
        blocks: projection
            .blocks_for_region(range)
            .into_iter()
            .map(|block| (clip(&block.range), markdown_regional_attributes(&block)))
            .collect(),
        styles: projection
            .style_spans_for_region(range)
            .into_iter()
            .map(|span| (clip(&span.range), span.application))
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::{measure_document_work, FORMATTED_TEXT_BUFFER_BYTES};

    #[test]
    fn paragraph_rejection_stops_before_complete_reprojection() {
        use crate::document::{trace_candidate_strategies, CandidateOutcome, Encoding};
        let mut doc =
            Document::from_bytes(b"alpha beta".to_vec(), Encoding::Utf8, Format::Markdown).unwrap();
        doc.next_projected_block_id = u64::MAX;
        let history = doc.history_status();
        let revision = doc.revision();
        let (result, events) = trace_candidate_strategies(|| doc.insert(5, "\n"));
        assert_eq!(
            result,
            Err(DocumentError::BlockIdentityExhausted),
            "{events:?}"
        );
        let last = events.last().unwrap();
        assert_eq!(last.strategy, Strategy::IndependentParagraph, "{events:?}");
        assert!(matches!(last.outcome, CandidateOutcome::Rejected(_)));
        assert!(!events
            .iter()
            .any(|event| event.strategy == Strategy::Complete));
        assert_eq!(doc.history_status(), history);
        assert_eq!(doc.revision(), revision);
        assert_eq!(doc.source_bytes(), b"alpha beta");
        assert_eq!(doc.owned_text(), "alpha beta");
    }

    #[test]
    fn full_candidate_checks_borrowed_text_and_hard_breaks_across_buffers() {
        let prefix = "x".repeat(FORMATTED_TEXT_BUFFER_BYTES);
        let text = format!("{prefix}\né");
        let other = format!("{prefix}\nè");
        let document = Document::new(&text);
        let verify = |expected_text: ExpectedText<'_>, breaks: &[usize]| {
            document
                .build_verified_candidate(
                    document.state().source.clone(),
                    document.file_format(),
                    document.file_format_origin(),
                    Revision(1),
                    CandidateVerification {
                        expected_text,
                        expected_hard_breaks: Some(breaks),
                        mismatch_error: DocumentError::HardLineTransferProjectionMismatch,
                    },
                )
                .map(|_| ())
        };
        let mismatch = Err(ModelTransactionError::Document(
            DocumentError::HardLineTransferProjectionMismatch,
        ));
        let breaks = [prefix.len()];
        let ((), work) = measure_document_work(|| {
            assert_eq!(verify(ExpectedText::Str(&text), &breaks), Ok(()));
            assert_eq!(verify(ExpectedText::Str(&other), &breaks), mismatch);
            assert_eq!(verify(ExpectedText::Str(&text), &[]), mismatch);
            let tree = document.projection().text_tree();
            assert_eq!(verify(ExpectedText::Tree(tree), &breaks), Ok(()));
        });
        assert_eq!(work.whole_text_copied_bytes(), 0);
    }
}
