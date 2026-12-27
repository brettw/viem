use super::*;

impl Document {
    /// Swap the structure between Literal and Preview. Text and Code are
    /// styling of the same Literal structure, so choosing between them is
    /// never a transaction.
    pub(super) fn prepare_view_format_change(
        &self,
        target: Format,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        if target.projection_kind() == self.state().kind {
            return Ok(self.no_op_prepared());
        }
        let target = target.projection_kind().structure_format();
        let revision = Revision(self.next_revision);
        let (mut candidate, edits) = match self.take_prefetched_view_format(target) {
            Some(prefetched) => (prefetched.candidate, prefetched.edits),
            None => {
                let candidate = build_state_from_decoded(
                    self.state().source.clone(),
                    self.encoding().decode(&self.source_bytes())?,
                    target,
                    self.file_format(),
                    self.state().file_format_origin,
                    self.state().line_ending_evidence,
                    revision,
                )?;
                let edits =
                    source_backed_reprojection_edits(self.projection(), &candidate.projection);
                (candidate, edits)
            }
        };
        candidate
            .projection
            .install_persistent_text_edits(self.projection(), &edits)
            .map_err(DocumentError::FormattedTextStorage)?;
        let formatted_splices = edits
            .iter()
            .map(|edit| Splice::new(edit.range.clone(), edit.replacement.len()))
            .collect::<Result<Vec<_>, _>>()?;
        let map = self.projection_switch_map(&candidate.projection, revision, &edits)?;
        let next_id = candidate
            .projection
            .install_reconciled_source_block_ids(
                self.projection(),
                &edits,
                &map,
                self.next_projected_block_id,
                &[],
            )
            .map_err(super::super::block_identity_document_error)?;
        let work = ProjectionWorkStatistics::full(&candidate);
        Ok(self.prepared(
            revision,
            ModelChangeSummary {
                kind: ModelChangeKind::Presentation,
                source_patches: Vec::new(),
                formatted_splices,
                projection_work: work,
                style_change: None,
                conversion_warnings: Vec::new(),
            },
            map,
            None,
            next_id,
            PreparedPublication::Lineage(std::sync::Arc::new(candidate)),
        ))
    }

    /// The exact map from the focused projection to another projection of
    /// the same source, given the text edits between them.
    fn projection_switch_map(
        &self,
        target: &FormattedDocument,
        revision: Revision,
        edits: &[TextEdit],
    ) -> Result<PositionMap, ModelTransactionError> {
        let source_markdown = self.state().kind == super::super::ProjectionKind::Preview;
        let map_splices = if edits.is_empty() {
            Vec::new()
        } else {
            grapheme_closed_snapshot_map_splices(self.projection(), target, edits)?
        };
        // Empty semantic owners have no grapheme to retain in the source diff.
        // Their exact typing boundaries nevertheless survive this source-only
        // reinterpretation, in both directions and through composed history.
        let (semantic, literal, reverse) = if source_markdown {
            (self.projection(), target, false)
        } else {
            (target, self.projection(), true)
        };
        // One side of a switch is always Preview. Cells a short table row
        // lacks have no source of their own and share the row's end; the
        // literal side keeps only the first of them, the row's next cell.
        let mut boundaries: Vec<(usize, usize)> = Vec::new();
        for point in semantic.empty_paragraph_source_points() {
            let (formatted, source) = point?;
            let mapped = literal
                .map_source_boundary(literal.revision(), source, BoundaryAffinity::Downstream)
                .map_err(|_| DocumentError::AmbiguousProjection)?
                .formatted_offset;
            match boundaries.last() {
                Some(&(previous_formatted, previous_literal))
                    if formatted <= previous_formatted || mapped < previous_literal =>
                {
                    return Err(DocumentError::AmbiguousProjection.into())
                }
                Some(&(_, previous_literal)) if mapped == previous_literal => continue,
                _ => boundaries.push((formatted, mapped)),
            }
        }
        if reverse {
            boundaries
                .iter_mut()
                .for_each(|pair| *pair = (pair.1, pair.0));
        }
        Ok(PositionMap::for_projection_switch(
            self.id,
            self.revision(),
            revision,
            self.projection(),
            target,
            map_splices,
            boundaries,
        )?)
    }

    /// The exact map from the focused lineage to the live lineage of `to`,
    /// both projections of the current source. A view changing presentation
    /// carries its positions through it.
    pub(crate) fn lineage_translation(
        &self,
        to: super::super::ProjectionKind,
    ) -> Result<PositionMap, ModelTransactionError> {
        let target = self.with_kind_focus(to, |document| document.projection().clone());
        let edits = source_backed_reprojection_edits(self.projection(), &target);
        self.projection_switch_map(&target, target.revision(), &edits)
    }

    /// [`Self::lineage_translation`] from the live lineage of `from`.
    pub(crate) fn lineage_translation_from(
        &self,
        from: super::super::ProjectionKind,
        to: super::super::ProjectionKind,
    ) -> Result<PositionMap, ModelTransactionError> {
        self.with_kind_focus(from, |document| document.lineage_translation(to))
    }

    /// [`Self::add_lineage`] built from the live lineage of `from`.
    pub(crate) fn add_lineage_from(
        &mut self,
        from: super::super::ProjectionKind,
        kind: super::super::ProjectionKind,
    ) -> Result<Option<PositionMap>, ModelTransactionError> {
        self.with_kind_focus_mut(from, |document| document.add_lineage(kind))
    }

    /// Build the lineage of `kind` beside the live ones, at the current
    /// history node, and return the map from the focused projection to it.
    /// No history node, revision of another lineage, or source changes.
    pub(crate) fn add_lineage(
        &mut self,
        kind: super::super::ProjectionKind,
    ) -> Result<Option<PositionMap>, ModelTransactionError> {
        if self.lineages.has(kind) {
            return Ok(None);
        }
        let prepared = self.prepare_view_format_change(kind.structure_format())?;
        let PreparedPublication::Lineage(state) = prepared.publication else {
            return Ok(None);
        };
        self.next_revision = state.revision.0 + 1;
        self.next_projected_block_id = prepared.next_projected_block_id_after;
        self.install_live_state(state);
        self.refresh_configuration();
        Ok(Some(prepared.text_position_map))
    }

    pub(super) fn prepare_bom_policy(
        &self,
        policy: super::super::BomPolicy,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        let should_have = match policy {
            super::super::BomPolicy::Preserve => return Ok(self.no_op_prepared()),
            super::super::BomPolicy::Always => true,
            super::super::BomPolicy::Never => false,
        };
        if should_have == self.state().has_bom {
            return Ok(self.no_op_prepared());
        }
        let bom = self.state().encoding.bom_bytes();
        if should_have && bom.is_empty() {
            return Err(DocumentError::UnsupportedBom(self.state().encoding).into());
        }
        let source = if should_have {
            self.state().source.replace(0, 0, bom.to_vec()).unwrap()
        } else {
            self.state()
                .source
                .replace(0, bom.len(), Vec::new())
                .unwrap()
        };
        self.prepare_source_metadata_candidate(
            source,
            self.state().file_format,
            self.text().to_owned(),
        )
    }

    pub(super) fn prepare_encoding(
        &self,
        target: super::super::Encoding,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        if target == self.state().encoding {
            return Ok(self.no_op_prepared());
        }
        let original = self.state().source.bytes();
        let decoded = self.state().encoding.decode(&original)?;
        if let Some(opaque) = decoded.spans.iter().find(|span| span.diagnostic.is_some()) {
            return Err(DocumentError::OpaqueDecodingConflict {
                source_range: opaque.source.clone(),
            }
            .into());
        }
        let mut bytes = if self.state().has_bom {
            target.bom_bytes().to_vec()
        } else {
            Vec::new()
        };
        // Explicit conversion to Latin-1 authorizes substitution. Ordinary
        // edits continue using the strict encoder and never substitute.
        let lost = if target == super::super::Encoding::Latin1 {
            decoded.text.chars().filter(|c| *c as u32 > 255).count()
        } else {
            0
        };
        let converted_text = if lost > 0 {
            decoded
                .text
                .chars()
                .map(|c| if c as u32 > 255 { '?' } else { c })
                .collect::<String>()
        } else {
            decoded.text.clone()
        };
        bytes.extend(target.encode_fragment(&converted_text)?);
        let source_patches = byte_difference(&original, &bytes);
        let source = apply_source_patches(&self.state().source, &source_patches)?;
        let revision = Revision(self.next_revision);
        let new_decoded = target.decode(&bytes)?;
        if new_decoded.text != converted_text {
            return Err(DocumentError::VerificationFailed.into());
        }
        let mut candidate = build_state_from_decoded(
            source,
            new_decoded,
            self.state().structure_format(),
            self.state().file_format,
            self.state().file_format_origin,
            self.state().line_ending_evidence,
            revision,
        )?;
        let edits = formatted_text_difference(self.text(), candidate.projection.text());
        candidate
            .projection
            .install_persistent_text_edits(self.projection(), &edits)
            .map_err(DocumentError::FormattedTextStorage)?;
        let formatted_splices = edits
            .iter()
            .map(|edit| Splice::new(edit.range.clone(), edit.replacement.len()))
            .collect::<Result<Vec<_>, _>>()?;
        let map = PositionMap::for_text_snapshots(
            self.id,
            self.revision(),
            revision,
            self.projection(),
            &candidate.projection,
            formatted_splices.clone(),
        )?;
        let next_id = candidate
            .projection
            .install_reconciled_source_block_ids(
                self.projection(),
                &edits,
                &map,
                self.next_projected_block_id,
                &source_patches,
            )
            .map_err(super::super::block_identity_document_error)?;
        let work = ProjectionWorkStatistics::full(&candidate);
        Ok(self.prepared(
            revision,
            ModelChangeSummary {
                kind: ModelChangeKind::SourceMetadata,
                source_patches,
                formatted_splices,
                projection_work: work,
                style_change: None,
                conversion_warnings: if lost == 0 {
                    Vec::new()
                } else {
                    vec![super::super::ConversionWarning::UnrepresentableCharacters {
                        encoding: target,
                        count: lost,
                    }]
                },
            },
            map,
            None,
            next_id,
            PreparedPublication::State(candidate),
        ))
    }

    pub(super) fn prepare_file_format(
        &self,
        target: FileFormat,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        if target == self.state().file_format {
            return Ok(self.no_op_prepared());
        }
        let bytes = self.state().source.bytes();
        let decoded = self.state().encoding.decode(&bytes)?;
        let current = if self.format().is_literal() {
            normalize_literal(&decoded, self.state().file_format)
        } else {
            normalize(&decoded, self.state().file_format)
        };
        debug_assert!(current
            .endings
            .iter()
            .all(|ending| &current.text[ending.normalized.clone()] == "\n"));
        let replacement = self.state().encoding.encode_fragment(target.spelling())?;
        let mut source_patches = current
            .endings
            .iter()
            .filter(|ending| ending.original != target)
            .map(|ending| SourcePatch::primary(ending.source.clone(), replacement.clone()))
            .collect::<Vec<_>>();
        validate_source_patches(&mut source_patches)?;
        let source = apply_source_patches(&self.state().source, &source_patches)?;
        let after_revision = Revision(self.next_revision);
        let candidate = self.build_verified_candidate(
            source,
            target,
            FileFormatOrigin::Forced,
            after_revision,
            CandidateVerification {
                expected_text: self.projection().text_tree().clone(),
                expected_hard_breaks: None,
                mismatch_error: DocumentError::LineEndingConversionWouldReinterpretContent,
            },
        )?;
        let text_position_map = PositionMap::for_text_snapshots(
            self.id,
            self.revision(),
            after_revision,
            self.projection(),
            &candidate.projection,
            Vec::new(),
        )?;
        let projection_work = ProjectionWorkStatistics::full(&candidate);
        Ok(self.prepared(
            after_revision,
            ModelChangeSummary {
                kind: ModelChangeKind::FileFormat,
                source_patches,
                formatted_splices: Vec::new(),
                projection_work,
                style_change: None,
                conversion_warnings: Vec::new(),
            },
            text_position_map,
            None,
            self.next_projected_block_id,
            PreparedPublication::State(candidate),
        ))
    }
}
fn formatted_text_difference(before: &str, after: &str) -> Vec<TextEdit> {
    if before == after {
        Vec::new()
    } else {
        vec![TextEdit::new(0..before.len(), after)]
    }
}
