use super::*;

impl Document {
    pub(super) fn prepare_physical_source(
        &self,
        range: Range<usize>,
        replacement: String,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        self.source_point(range.start)?;
        self.source_point(range.end)?;
        self.reject_byte_order_mark_edit(&range)?;
        if range.start > range.end {
            return Err(DocumentError::InvalidRange {
                start: range.start,
                end: range.end,
                length: self.source_byte_len(),
            }
            .into());
        }
        let encoded = self.encoding().encode_fragment(&replacement.replace(
            "\n",
            match self.file_format() {
                FileFormat::Unix => "\n",
                FileFormat::Dos => "\r\n",
                FileFormat::Mac => "\r",
            },
        ))?;
        if self
            .state()
            .source
            .bytes_in(range.clone())
            .is_some_and(|original| original == encoded)
        {
            return Ok(self.no_op_prepared());
        }
        let patches = vec![SourcePatch::primary(range.clone(), encoded)];
        // Identity text projections use the existing line-local incremental
        // path. Source syntax edits in rich/cooked formats may reinterpret
        // following grammar and therefore require authoritative reprojection.
        if matches!(self.format(), Format::PlainText | Format::Code) {
            let start = self
                .projection()
                .map_source_boundary(self.revision(), range.start, BoundaryAffinity::Downstream)
                .map_err(|_| DocumentError::AmbiguousProjection)?
                .formatted_offset;
            let end = self
                .projection()
                .map_source_boundary(self.revision(), range.end, BoundaryAffinity::Upstream)
                .map_err(|_| DocumentError::AmbiguousProjection)?
                .formatted_offset;
            return self.prepare_text_edits_with_patches(
                vec![TextEdit::new(start..end, replacement)],
                Some(patches),
            );
        }
        self.prepare_reprojected_source_patches(patches)
    }

    /// An artifact's byte-order mark is metadata that only the BOM policy
    /// changes. A source edit beginning inside it would split it or move it
    /// into the text as a visible U+FEFF.
    fn reject_byte_order_mark_edit(&self, range: &Range<usize>) -> Result<(), DocumentError> {
        let bom = if self.state().has_bom {
            self.encoding().bom_bytes().len()
        } else {
            0
        };
        if range.start < bom {
            return Err(DocumentError::InvalidRange {
                start: range.start,
                end: range.end,
                length: self.source_byte_len(),
            });
        }
        Ok(())
    }

    pub(super) fn prepare_physical_source_patches(
        &self,
        patches: Vec<SourcePatch>,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        for patch in patches
            .iter()
            .filter(|patch| patch.part == SourcePartId::PRIMARY)
        {
            self.reject_byte_order_mark_edit(&patch.range)?;
        }
        if self.format().is_literal() {
            self.prepare_visible_source_patches(patches)
        } else {
            if !self.protect_leading_feff(&mut patches.clone())? {
                if let Ok(Some(prepared)) =
                    self.prepare_regional_wysiwyg_prose_patches(patches.clone())
                {
                    return Ok(prepared);
                }
            }
            self.prepare_reprojected_source_patches(patches)
        }
    }

    /// Reordering ordinary prose continuation lines changes folded text, but
    /// cannot affect another owner when both paragraph separators stay intact.
    /// Prove that one bounded body parses independently before deriving the
    /// visible edit; the declared source patches remain the mutation authority.
    fn prepare_regional_wysiwyg_prose_patches(
        &self,
        mut patches: Vec<SourcePatch>,
    ) -> Result<Option<PreparedModelTransaction>, ModelTransactionError> {
        if self.format() != Format::Markdown || patches.is_empty() {
            return Ok(None);
        }
        validate_source_patches(&mut patches)?;
        let start = self.visible_point_for_source(patches[0].range.start, false)?;
        let end = self.visible_point_for_source(patches.last().unwrap().range.end, true)?;
        if start > end {
            return Ok(None);
        }
        let projection = self.projection();
        let Some(line) = projection.hard_line_at_offset(start) else {
            return Ok(None);
        };
        let Some(row) = projection.hard_line_range(line) else {
            return Ok(None);
        };
        let Some(owner) = projection
            .blocks_for_region(&row)
            .into_iter()
            .find(|block| {
                block.range == row
                    && !row.is_empty()
                    && block.kind == super::super::BlockKind::Paragraph
                    && block.style.0 == "Paragraph"
                    && block.quote_depth == 0
                    && block.containers.is_empty()
                    && !block.markdown_html
                    && !block.thematic_break
            })
        else {
            return Ok(None);
        };
        if end > owner.range.end || owner.range.len() > 32768 {
            return Ok(None);
        }
        let Some(contributors) = projection.source_range(owner.range.clone()) else {
            return Ok(None);
        };
        if contributors.is_empty() {
            return Ok(None);
        }
        let first = self.physical_line_index_at_source(contributors.start)?;
        let last = self.physical_line_index_at_source(contributors.end - 1)?;
        // Include edge delimiters such as emphasis, while excluding the final
        // ending and the following blank separator row from the authored body.
        let body =
            self.physical_line_ranges(first)?.0.start..self.physical_line_ranges(last)?.1.end;
        if body.len() > 32768
            || patches.iter().any(|patch| {
                patch.part != SourcePartId::PRIMARY
                    || patch.range.start < body.start
                    || patch.range.end > body.end
            })
        {
            return Ok(None);
        }
        let new_end = rebase_source_boundary(body.end, &patches, Association::AfterInsertion)?;
        if new_end < body.start || new_end - body.start > 32768 {
            return Ok(None);
        }
        let old_bytes = self.source_bytes_in(body.clone())?;
        let old_decoded = self.encoding().decode_region(&old_bytes, body.start)?;
        // References and passive HTML need surrounding definition/ownership
        // context; this proof deliberately covers ordinary prose only.
        if old_decoded.text.contains(['[', '<']) {
            return Ok(None);
        }
        let at_start = body.start == self.projection().source_content_start();
        let old_local = project_band(
            &normalize(&old_decoded, self.file_format()),
            Format::Markdown,
            self.revision(),
            body.start,
            body.end,
            at_start,
        );
        let old = projection
            .text_tree()
            .slice(owner.range.clone())
            .map_err(DocumentError::FormattedTextStorage)?;
        if old_local.text() != old
            || old_local.block_records().len() != 1
            || old_local.block_records()[0].attributes != owner.attributes
            || markdown_region_signature(projection, &owner.range)
                != markdown_region_signature(&old_local, &(0..old.len()))
        {
            return Ok(None);
        }
        let source = apply_source_patches(&self.state().source, &patches)?;
        let Some(new_bytes) = source.bytes_in(body.start..new_end) else {
            return Ok(None);
        };
        let new_decoded = self.encoding().decode_region(&new_bytes, body.start)?;
        if new_decoded.text.contains(['[', '<']) {
            return Ok(None);
        }
        let new_local = project_band(
            &normalize(&new_decoded, self.file_format()),
            Format::Markdown,
            Revision(self.next_revision),
            body.start,
            new_end,
            at_start,
        );
        let new = new_local.text();
        if new.is_empty()
            || new.contains(['\n', '\r'])
            || new_local.blocks().len() != 1
            || new_local.blocks()[0].attributes != owner.attributes
        {
            return Ok(None);
        }
        let prefix = old
            .grapheme_indices(true)
            .zip(new.graphemes(true))
            .take_while(|((_, left), right)| left == right)
            .map(|((at, item), _)| at + item.len())
            .last()
            .unwrap_or(0);
        let suffix = old[prefix..]
            .graphemes(true)
            .rev()
            .zip(new[prefix..].graphemes(true).rev())
            .take_while(|(left, right)| left == right)
            .map(|(item, _)| item.len())
            .sum::<usize>();
        let edit = TextEdit::new(
            owner.range.start + prefix..owner.range.end - suffix,
            &new[prefix..new.len() - suffix],
        );
        if self.markdown_edit_needs_reference_context(std::slice::from_ref(&edit))
            || self
                .line_local_projection_region_with_context(
                    std::slice::from_ref(&edit),
                    &patches,
                    true,
                )?
                .is_none()
        {
            return Ok(None);
        }
        let prepared =
            self.prepare_text_edits_with_patch_policy(vec![edit], Some(patches.clone()), true)?;
        if prepared.summary.source_patches != patches {
            return Ok(None);
        }
        Ok(Some(prepared))
    }

    pub(super) fn prepare_physical_source_relocation(
        &self,
        patches: Vec<SourcePatch>,
        relocations: Vec<(Range<usize>, usize)>,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        for (source, _) in &relocations {
            self.source_point(source.start)?;
            self.source_point(source.end)?;
            if source.start > source.end {
                return Err(DocumentError::InvalidRange {
                    start: source.start,
                    end: source.end,
                    length: self.source_byte_len(),
                }
                .into());
            }
        }
        let mut prepared = self.prepare_physical_source_patches(patches)?;
        if prepared.before_revision == prepared.after_revision {
            return Ok(prepared);
        }
        let candidate = self.prepared_candidate_document(&prepared)?;
        // A BOM added for leading U+FEFF content shifts every destination.
        let bom_shift = if candidate.has_bom() && !self.has_bom() {
            self.encoding().bom_bytes().len()
        } else {
            0
        };
        let relocations = relocations
            .into_iter()
            .map(|(source, destination)| (source, destination + bom_shift))
            .collect::<Vec<_>>();
        for (source, destination) in &relocations {
            let destination_end = destination
                .checked_add(source.len())
                .ok_or(PositionError::ArithmeticOverflow)?;
            if candidate.source_bytes_in(*destination..destination_end)?
                != self.source_bytes_in(source.clone())?
            {
                return Err(DocumentError::HardLineTransferProjectionMismatch.into());
            }
        }
        self.attach_prepared_source_map(&mut prepared)?;
        let source_map = prepared
            .text_position_map
            .source_position_map()
            .ok_or(DocumentError::AmbiguousProjection)?
            .clone()
            .with_relocated_content(relocations.clone())?;

        if self.format().is_literal() {
            // Literal contributors are affine within each selected source
            // interval. Resolve only those local ranges, avoiding flattening
            // the entire document to recover a small moved/sorted region.
            let mut formatted = Vec::new();
            for (source, destination) in relocations {
                let boundary = |projection: &FormattedDocument, revision, at, affinity| {
                    projection
                        .map_source_boundary(revision, at, affinity)
                        .map(|point| point.formatted_offset)
                        .map_err(|_| DocumentError::AmbiguousProjection)
                };
                let start = boundary(
                    self.projection(),
                    self.revision(),
                    source.start,
                    BoundaryAffinity::Downstream,
                )?;
                let end = boundary(
                    self.projection(),
                    self.revision(),
                    source.end,
                    BoundaryAffinity::Upstream,
                )?;
                let new_start = boundary(
                    candidate.projection(),
                    candidate.revision(),
                    destination,
                    BoundaryAffinity::Downstream,
                )?;
                let new_end = boundary(
                    candidate.projection(),
                    candidate.revision(),
                    destination + source.len(),
                    BoundaryAffinity::Upstream,
                )?;
                self.text_point(start)?;
                self.text_point(end)?;
                candidate.text_point(new_start)?;
                candidate.text_point(new_end)?;
                if end - start != new_end - new_start
                    || self
                        .projection()
                        .text_tree()
                        .slice(start..end)
                        .map_err(DocumentError::FormattedTextStorage)?
                        != candidate
                            .projection()
                            .text_tree()
                            .slice(new_start..new_end)
                            .map_err(DocumentError::FormattedTextStorage)?
                {
                    return Err(DocumentError::HardLineTransferProjectionMismatch.into());
                }
                formatted.push((start..end, new_start));
            }
            let mut changed = Vec::new();
            let mut shift = 0i128;
            for patch in &prepared.summary.source_patches {
                let start = usize::try_from(patch.range.start as i128 + shift)
                    .map_err(|_| PositionError::ArithmeticOverflow)?;
                let end = start
                    .checked_add(patch.replacement.len())
                    .ok_or(PositionError::ArithmeticOverflow)?;
                let projection = candidate.projection();
                if let Some((first, last)) = projection
                    .nearest_text_boundary_for_source(start, true)
                    .zip(projection.nearest_text_boundary_for_source(end, false))
                {
                    changed.push(first.min(last)..first.max(last));
                }
                shift += patch.replacement.len() as i128 - patch.range.len() as i128;
            }
            if let PreparedPublication::State(state) = &mut prepared.publication {
                state
                    .projection
                    .install_relocated_text_storage(self.projection(), &formatted)
                    .map_err(DocumentError::FormattedTextStorage)?;
                prepared.next_projected_block_id_after = state
                    .projection
                    .install_relocated_literal_line_ids(
                        self.projection(),
                        &formatted,
                        &changed,
                        prepared.next_projected_block_id_after,
                    )
                    .map_err(super::super::block_identity_document_error)?;
            }
            prepared.text_position_map = prepared
                .text_position_map
                .clone()
                .with_relocated_content(formatted)?
                .with_source_position_map(source_map);
            prepared.summary.kind = ModelChangeKind::HardLineTransfer;
            return Ok(prepared);
        }

        // A derived visible edit can also cover unchanged source contributors
        // displaced within the same folded paragraph. Recover them inside the
        // actual changed bands alongside the explicitly relocated bodies;
        // never inspect their unrelated prefix or the gap between bands.
        let mut old_ranges = self
            .projection()
            .source_grapheme_lookup_ranges(relocations.iter().map(|(source, _)| source.clone()))
            .map_err(DocumentError::FormattedTextStorage)?;
        old_ranges.extend(
            prepared
                .summary
                .formatted_splices
                .iter()
                .map(Splice::old_range),
        );
        let old_ranges = self
            .projection()
            .grapheme_lookup_ranges(old_ranges)
            .map_err(DocumentError::FormattedTextStorage)?;
        let mut preserved = Vec::new();
        for range in old_ranges {
            for (at, item, source) in self
                .projection()
                .source_grapheme_ranges_in(&range)
                .map_err(DocumentError::FormattedTextStorage)?
            {
                let Some(source) = source else {
                    continue;
                };
                let Some(mapped) = source_map.preserved_content_ranges(source)? else {
                    continue;
                };
                let [mapped] = mapped.as_slice() else {
                    continue;
                };
                preserved.push((at, item, mapped.clone()));
            }
        }
        // An unchanged folded ending may now render just outside the new edit
        // band. Its exact mapped source contributor supplies the lookup scope.
        let new_ranges = candidate
            .projection()
            .source_grapheme_lookup_ranges(preserved.iter().map(|(_, _, source)| source.clone()))
            .map_err(DocumentError::FormattedTextStorage)?;
        let mut targets = std::collections::HashMap::new();
        for range in new_ranges {
            for (at, item, source) in candidate
                .projection()
                .source_grapheme_ranges_in(&range)
                .map_err(DocumentError::FormattedTextStorage)?
            {
                if let Some(source) = source {
                    let key = (source.start, source.end);
                    targets
                        .entry(key)
                        .and_modify(|entry| *entry = None)
                        .or_insert(Some((at, item)));
                }
            }
        }
        let mut relocated: Vec<(Range<usize>, usize)> = Vec::new();
        for (at, item, mapped) in preserved {
            let Some(Some((new_at, new_item))) = targets.get(&(mapped.start, mapped.end)) else {
                continue;
            };
            if item != *new_item {
                continue;
            }
            if let Some((previous, target)) = relocated.last_mut() {
                if previous.end == at && *target + previous.len() == *new_at {
                    previous.end += item.len();
                    continue;
                }
            }
            relocated.push((at..at + item.len(), *new_at));
        }
        if let PreparedPublication::State(state) = &mut prepared.publication {
            state
                .projection
                .install_relocated_text_storage(self.projection(), &relocated)
                .map_err(DocumentError::FormattedTextStorage)?;
        }
        prepared.text_position_map = prepared
            .text_position_map
            .clone()
            .with_relocated_content(relocated)?
            .with_source_position_map(source_map);
        prepared.summary.kind = ModelChangeKind::HardLineTransfer;
        Ok(prepared)
    }

    pub(in crate::document) fn prepare_reprojected_source_patches(
        &self,
        mut patches: Vec<SourcePatch>,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        if patches.is_empty() {
            return Ok(self.no_op_prepared());
        }
        validate_source_patches(&mut patches)?;
        // A source intention has no expected formatted text: the bounded
        // reprojection is the result, and complete reprojection is the
        // fallback. Errors from a bounded attempt only decline it. A new BOM
        // shifts every content offset, so it uses complete reprojection.
        let added_bom = self.protect_leading_feff(&mut patches)?;
        if !added_bom {
            if let Attempt::Verified(prepared) = Attempt::optional_or_declined(
                Strategy::TableLocal,
                self.prepare_table_local_reprojection(&patches),
                "table reprojection failed",
            )
            .record(Strategy::TableLocal)
            {
                self.shadow_check_source_candidate(Strategy::TableLocal, &prepared, &patches);
                return Ok(prepared);
            }
            if let Attempt::Verified((prepared, _, _)) = Attempt::optional_or_declined(
                Strategy::IndependentParagraph,
                self.prepare_independent_paragraph_reprojection(&patches, None),
                "paragraph reprojection failed",
            )
            .record(Strategy::IndependentParagraph)
            {
                self.shadow_check_source_candidate(
                    Strategy::IndependentParagraph,
                    &prepared,
                    &patches,
                );
                return Ok(prepared);
            }
        }
        let _ = Attempt::Verified(()).record(Strategy::Complete);
        let source = apply_source_patches(&self.state().source, &patches)?;
        let decoded = self.encoding().decode(&source.bytes())?;
        let revision = Revision(self.next_revision);
        let candidate = build_state_from_decoded(
            source,
            decoded,
            self.format(),
            self.file_format(),
            self.file_format_origin(),
            self.line_ending_evidence(),
            revision,
        )?;
        self.prepare_reprojected_source_candidate(patches, candidate, ModelChangeKind::TextEdits)
    }

    /// Compare a bounded source-intent reprojection with complete reprojection
    /// when shadow verification is enabled. This never changes the result.
    fn shadow_check_source_candidate(
        &self,
        strategy: Strategy,
        prepared: &PreparedModelTransaction,
        patches: &[SourcePatch],
    ) {
        let PreparedPublication::State(state) = &prepared.publication else {
            return;
        };
        if !candidate::shadow_enabled(state.source.len()) {
            return;
        }
        let detail = candidate::unobserved(|| -> Option<String> {
            let complete = (|| -> Result<DocumentState, ModelTransactionError> {
                let source = apply_source_patches(&self.state().source, patches)?;
                let decoded = self.encoding().decode(&source.bytes())?;
                Ok(build_state_from_decoded(
                    source,
                    decoded,
                    self.format(),
                    self.file_format(),
                    self.file_format_origin(),
                    self.line_ending_evidence(),
                    state.revision,
                )?)
            })();
            match complete {
                Ok(complete) => state.projection.semantic_difference(&complete.projection),
                Err(error) => Some(format!("complete reprojection failed: {error}")),
            }
        });
        if let Some(detail) = detail {
            candidate::report_shadow_mismatch(strategy, detail);
        }
    }

    /// Replace the complete encoded artifact, including its BOM metadata.
    /// Visible-text insertion must use `prepare_text_edits_with_patches`: a
    /// leading U+FEFF in typed content is not an artifact BOM. Complete imports
    /// intentionally reproject the entire artifact and verify their semantics.
    pub(super) fn prepare_artifact_replacement(
        &self,
        bytes: Vec<u8>,
        verification: CandidateVerification<'_>,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        if self.is_read_only() {
            return Err(DocumentError::UnsupportedFormatting.into());
        }
        let mut patches = vec![SourcePatch::primary(0..self.source_byte_len(), bytes)];
        self.prevent_accidental_front_matter(&mut patches)?;
        let source = apply_source_patches(&self.state().source, &patches)?;
        let candidate = self.build_verified_candidate(
            source,
            self.file_format(),
            self.file_format_origin(),
            Revision(self.next_revision),
            verification,
        )?;
        self.prepare_reprojected_source_candidate(patches, candidate, ModelChangeKind::TextEdits)
    }

    fn prepare_reprojected_source_candidate(
        &self,
        patches: Vec<SourcePatch>,
        mut candidate: DocumentState,
        kind: ModelChangeKind,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        let revision = candidate.revision;
        let edits = source_backed_reprojection_edits_with_patches(
            self.projection(),
            &candidate.projection,
            &patches,
        );
        candidate
            .projection
            .install_persistent_text_edits(self.projection(), &edits)
            .map_err(DocumentError::FormattedTextStorage)?;
        let formatted_splices = edits
            .iter()
            .map(|edit| Splice::new(edit.range.clone(), edit.replacement.len()))
            .collect::<Result<Vec<_>, _>>()?;
        let splices =
            grapheme_closed_snapshot_map_splices(self.projection(), &candidate.projection, &edits)?;
        let map = PositionMap::for_text_snapshots(
            self.id,
            self.revision(),
            revision,
            self.projection(),
            &candidate.projection,
            splices,
        )?;
        let next_id = candidate
            .projection
            .install_reconciled_source_block_ids(
                self.projection(),
                &edits,
                &map,
                self.next_projected_block_id,
                &patches,
            )
            .map_err(super::super::block_identity_document_error)?;
        let work = ProjectionWorkStatistics::full(&candidate);
        Ok(self.prepared(
            revision,
            ModelChangeSummary {
                kind,
                source_patches: patches,
                formatted_splices,
                projection_work: work,
                style_change: None,
                conversion_warnings: Vec::new(),
            },
            map,
            None,
            next_id,
            PreparedPublication::State(candidate),
        ))
    }
}
