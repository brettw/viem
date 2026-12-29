use super::*;

fn history_semantic_kind(kind: ModelChangeKind) -> Option<HistorySemanticChangeKind> {
    match kind {
        ModelChangeKind::TextEdits => Some(HistorySemanticChangeKind::Text),
        ModelChangeKind::SemanticStyle => Some(HistorySemanticChangeKind::Style),
        ModelChangeKind::ConfigurationStyle => Some(HistorySemanticChangeKind::Style),
        ModelChangeKind::FileFormat => Some(HistorySemanticChangeKind::FileFormat),
        ModelChangeKind::HardLineTransfer => Some(HistorySemanticChangeKind::HardLineTransfer),
        ModelChangeKind::SourceMetadata => Some(HistorySemanticChangeKind::SourceMetadata),
        ModelChangeKind::HistoryNavigation
        | ModelChangeKind::Presentation
        | ModelChangeKind::NoOp => None,
    }
}

fn history_transaction_summary(
    before_revision: Revision,
    after_revision: Revision,
    summary: &ModelChangeSummary,
    layout_invalidation: Option<Range<usize>>,
) -> Option<HistoryTransactionSummary> {
    let semantic = history_semantic_kind(summary.kind)?;
    let source_patches = summary
        .source_patches
        .iter()
        .map(|patch| HistorySourcePatch::new(patch.part(), patch.range(), patch.replacement()))
        .collect();
    Some(HistoryTransactionSummary::new(
        before_revision,
        after_revision,
        semantic,
        source_patches,
        summary.formatted_splices.clone(),
        layout_invalidation,
    ))
}

pub(in crate::document) enum PreparedPublication {
    NoOp,
    State(DocumentState),
    /// Move to a history node; `state` is the live lineage's projection
    /// there, cached or followed from the current one.
    History {
        target: HistoryNodeId,
        state: std::sync::Arc<DocumentState>,
    },
    /// Replace the live lineage at the current history node, for example to
    /// show Preview instead of Literal. No history node or source change.
    Lineage(std::sync::Arc<DocumentState>),
}

impl Document {
    /// Isolated candidate editing state: share the immutable document snapshot,
    /// but do not inherit UI history groups, position captures or file writes.
    pub(in crate::document) fn scratch_document(&self) -> Self {
        super::super::work_statistics::record(|stats| stats.scratch_documents += 1);
        let live = if self.live().configuration_state.is_some() {
            std::sync::Arc::new(self.state().clone())
        } else {
            self.live().state.clone()
        };
        Document {
            id: self.id,
            history: super::super::history::History::transient(
                super::super::lineage::HistoryState::recording(&live),
            ),
            lineages: super::super::lineage::Lineages::single({
                let mut lineage = super::super::lineage::LiveLineage::new(live);
                lineage.code_base = self.live().code_base.clone();
                lineage
            }),
            markdown: self.markdown,
            default_presentation: self.default_presentation,
            open_work: self.open_work,
            next_revision: self.next_revision,
            next_projected_block_id: self.next_projected_block_id,
            edit_group_depth: 0,
            edit_group_generation: 0,
            suspended_edit_group: None,
            // Candidates never back a diff base.
            saved_source: None,
            artifact_binding: None,
            pending_artifact_writes: Default::default(),
            next_artifact_write_token: 1,
            next_save_sequence: 1,
            last_successful_save_sequence: 0,
            read_only: false,
            modifiable: true,
            recovered_dirty: false,
            literal_style: self.literal_style,
            focus: self.focus.clone(),
            kind_focus: Default::default(),
            code_sheet: self.code_sheet.clone(),
            code_views: self.code_views,
            configuration: self.configuration.clone(),
            view_format_prefetch: Default::default(),
            reference_cache: Default::default(),
        }
    }

    pub(crate) fn prepared_candidate_document(
        &self,
        prepared: &PreparedModelTransaction,
    ) -> Result<Document, DocumentError> {
        if prepared.document != self.id() || prepared.before_revision != self.revision() {
            return Err(DocumentError::VerificationFailed);
        }
        let mut scratch = self.scratch_document();
        match &prepared.publication {
            PreparedPublication::State(state) => {
                scratch.install_transient_state(state.clone());
            }
            PreparedPublication::History { state, .. } | PreparedPublication::Lineage(state) => {
                scratch.install_transient_state(state.as_ref().clone());
            }
            PreparedPublication::NoOp => {}
        }
        scratch.refresh_code_base();
        Ok(scratch)
    }

    /// Validate a controller boundary in the prepared result before any source
    /// or history state is published. Position maps describe structural shifts;
    /// their numeric result alone does not prove a logical grapheme boundary.
    pub(crate) fn prepared_text_point(
        &self,
        prepared: &PreparedModelTransaction,
        offset: usize,
    ) -> Result<super::super::TextPoint, DocumentError> {
        if prepared.document != self.id {
            return Err(DocumentError::WrongDocument);
        }
        if prepared.before_revision != self.revision() {
            return Err(DocumentError::WrongSnapshot {
                expected: self.revision(),
                actual: prepared.before_revision,
            });
        }
        let state = match &prepared.publication {
            PreparedPublication::NoOp => self.state(),
            PreparedPublication::State(state) => state,
            PreparedPublication::History { state, .. } | PreparedPublication::Lineage(state) => {
                state.as_ref()
            }
        };
        let length = state.projection.text_tree().byte_len();
        if offset > length {
            return Err(DocumentError::InvalidRange {
                start: offset,
                end: offset,
                length,
            });
        }
        if !state
            .projection
            .is_logical_grapheme_boundary(offset)
            .map_err(|_| DocumentError::NotGraphemeBoundary(offset))?
        {
            return Err(DocumentError::NotGraphemeBoundary(offset));
        }
        Ok(super::super::TextPoint {
            document: self.id,
            revision: prepared.after_revision,
            offset,
        })
    }

    /// Structural generators and visible deletions can create an empty
    /// paragraph. Mark the exact spans in their new syntax. Retained
    /// authored spans and their attributes are never disposable.
    pub(in crate::document) fn record_structural_placeholders(
        &self,
        prepared: &mut PreparedModelTransaction,
    ) -> Result<(), DocumentError> {
        let PreparedPublication::State(state) = &mut prepared.publication else {
            return Ok(());
        };
        if !self.format().is_markdown() {
            return Ok(());
        }
        let marker = self
            .encoding()
            .encode_fragment(super::super::markdown_quotes::PLACEHOLDER)?;
        let mut delta = 0isize;
        for patch in &prepared.summary.source_patches {
            let start = patch
                .range
                .start
                .checked_add_signed(delta)
                .ok_or(DocumentError::InternalInconsistency)?;
            delta += patch.replacement.len() as isize - patch.range.len() as isize;
            for (offset, _) in patch
                .replacement
                .windows(marker.len())
                .enumerate()
                .filter(|(_, bytes)| *bytes == marker)
            {
                // A composed patch can copy existing syntax. In that case
                // its ownership is ambiguous, so keep it verbatim.
                if patch.range.len() >= marker.len()
                    && self
                        .source_bytes_in(patch.range())?
                        .windows(marker.len())
                        .any(|bytes| bytes == marker)
                {
                    break;
                }
                let position = start + offset;
                state
                    .source
                    .record_placeholder(position..position + marker.len());
            }
        }
        Ok(())
    }

    /// Prepare and verify a revision-bound model operation without mutation.
    pub fn prepare_model_request(
        &self,
        request: ModelRequest,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        super::super::work_statistics::record(|stats| stats.model_requests += 1);
        self.validate_request_target(&request)?;
        if !matches!(request, ModelRequest::SetViewFormat { .. }) {
            self.require_modifiable()?;
        }
        let numbering = self
            .format()
            .is_markdown()
            .then(|| markdown_numbering::scope(&request))
            .flatten();
        let structural_paragraph = matches!(request, ModelRequest::OpenLine { .. }
            | ModelRequest::ContinueList { .. } | ModelRequest::JoinEmptyListItem { .. }
            | ModelRequest::InsertListParagraph { .. }
            | ModelRequest::IndentListParagraph { .. } | ModelRequest::IndentList { .. }
            | ModelRequest::SetListStyle { .. })
            // Backspace exits an empty list item through a paragraph reset.
            || matches!(&request, ModelRequest::SetParagraphStyle { range, .. } if range.is_empty());
        let prepared = match request {
            ModelRequest::ApplyFragmentEdits { edits, .. } => self.prepare_fragment_edits(edits),
            ModelRequest::SetInlineProperty {
                range,
                property,
                enabled,
                ..
            } => self.prepare_preserving_autolinks(&range, |document| {
                document.prepare_inline_property(range.clone(), property, enabled)
            }),
            ModelRequest::SetStrikethrough { range, enabled, .. } => self
                .prepare_preserving_autolinks(&range, |document| {
                    document.prepare_strikethrough(range.clone(), enabled)
                }),
            ModelRequest::ReplacePhysicalSource {
                range, replacement, ..
            } => self.prepare_physical_source(range, replacement),
            ModelRequest::InsertAtSource { at, payload, .. } => self
                .prepare_insertion_at_source(at, payload, None, &[])
                .map(|(prepared, _, _)| prepared),
            ModelRequest::ApplyPhysicalSourcePatches { patches, .. } => {
                self.prepare_physical_source_patches(patches)
            }
            ModelRequest::MovePhysicalSource {
                patches,
                source,
                destination,
                ..
            } => self.prepare_physical_source_relocation(patches, vec![(source, destination)]),
            ModelRequest::ReorderPhysicalSource {
                patches,
                relocations,
                ..
            } => self.prepare_physical_source_relocation(patches, relocations),
            ModelRequest::DeleteAddressedLines {
                range,
                source,
                physical_start,
                physical_end,
                ..
            } => self.prepare_addressed_line_deletion(range, source, physical_start, physical_end),
            ModelRequest::TransformPhysicalSource {
                range, transform, ..
            } => self.prepare_physical_source_transform(range, transform),
            ModelRequest::ApplyTextEdits { edits, .. } => self.prepare_text_edits(edits),
            ModelRequest::DeleteLines {
                range,
                last_visual_row,
                ..
            } => self.prepare_line_deletion(range, last_visual_row),
            ModelRequest::ClearDocumentContent { .. } => self.prepare_clear_document_content(),
            ModelRequest::SetSemanticStyle {
                range,
                style,
                enabled,
                ..
            } => self.prepare_preserving_autolinks(&range, |document| {
                document.prepare_semantic_style(range.clone(), style, enabled)
            }),
            ModelRequest::ToggleCheckbox { at, block_id, .. } => {
                self.prepare_toggle_checkbox(at, block_id)
            }
            ModelRequest::IndentList {
                range, unindent, ..
            } => self.prepare_list_indent(range, unindent),
            ModelRequest::IndentListParagraph { at, unindent, .. } => {
                self.prepare_list_paragraph_indent(at, unindent)
            }
            ModelRequest::SetListStyle { range, style, .. } => {
                self.prepare_list_style(range, style)
            }
            ModelRequest::SetBlockQuote { range, enabled, .. } => {
                if !self.format().is_markdown() || self.projection().range_intersects_table(&range)
                {
                    return Err(DocumentError::UnsupportedFormatting.into());
                }
                self.prepare_markdown_quote_style(range, enabled)
            }
            ModelRequest::SetAlert { range, kind, .. } => {
                if !self.format().is_markdown() || self.projection().range_intersects_table(&range)
                {
                    return Err(DocumentError::UnsupportedFormatting.into());
                }
                self.prepare_markdown_alert(range, kind)
            }
            ModelRequest::SetParagraphStyle { range, style, .. } => {
                self.prepare_markdown_paragraph_style(range, style)
            }
            ModelRequest::AssignNamedStyle {
                range,
                namespace,
                style,
                ..
            } => {
                if style.is_internal_in(namespace) {
                    return Err(DocumentError::UnsupportedFormatting.into());
                }
                let range =
                    TextRange::new(self.text_point(range.start)?, self.text_point(range.end)?)?;
                let intent = match namespace {
                    super::super::StyleNamespace::Block => {
                        PersistedStyleIntent::AssignBlockStyle { range, style }
                    }
                    super::super::StyleNamespace::Character => {
                        return self.prepare_character_style_choice(
                            range.start().offset()..range.end().offset(),
                            style,
                        );
                    }
                };
                self.prepare_persisted_style_intent(intent)
            }
            ModelRequest::JoinEmptyListItem { at, .. } => self.prepare_empty_list_item_join(at),
            ModelRequest::ContinueList { at, .. } => self.prepare_structural_list_enter(at),
            ModelRequest::ExitCodeBlock { at, .. } => self.prepare_code_block_exit(at),
            ModelRequest::ExitTable {
                at,
                remove_empty_row,
                ..
            } => self.prepare_table_exit(at, remove_empty_row),
            ModelRequest::InsertListParagraph { at, affinity, .. } => {
                self.prepare_list_paragraph(at, affinity)
            }
            ModelRequest::InsertHardBreak { at, affinity, .. } => {
                self.prepare_intra_paragraph_break(at, affinity)
            }
            ModelRequest::OpenLine {
                at, origin, after, ..
            } => self.prepare_open_line(at, origin, after),
            ModelRequest::SetFileFormat { target, .. } => self.prepare_file_format(target),

            ModelRequest::SetViewFormat { target, .. } => self.prepare_view_format_change(target),
            ModelRequest::SetEncoding { target, .. } => self.prepare_encoding(target),
            ModelRequest::SetBomPolicy { policy, .. } => self.prepare_bom_policy(policy),
            ModelRequest::ReorderHardLines {
                source_lines,
                order,
                ..
            } => match super::super::reorder::plan(self, source_lines, order)? {
                Some(plan) => self.prepare_hard_line_transfer_plan(plan),
                None => Ok(self.no_op_prepared()),
            },
            ModelRequest::TransferHardLines {
                operation,
                source_lines,
                destination,
                ..
            } => self.prepare_hard_line_transfer(operation, source_lines, destination),
            ModelRequest::NavigateHistory { navigation, .. } => {
                self.prepare_history_navigation(navigation)
            }
        }?;
        let mut prepared = if let Some(range) = numbering {
            self.prepare_markdown_numbering(prepared, range)?
        } else {
            prepared
        };
        if structural_paragraph {
            self.record_structural_placeholders(&mut prepared)?;
        }
        self.attach_prepared_source_map(&mut prepared)?;
        Ok(prepared)
    }

    /// Prepare a typed style operation against one exact formatted snapshot.
    /// Persisted-content operations validate their Markdown representation.
    /// Generated configuration operations use their distinct authority and
    /// never modify source bytes.
    pub fn prepare_style_request(
        &self,
        request: StyleModelRequest,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        if matches!(request.intent, StyleModelIntent::Persisted(_)) {
            self.require_modifiable()?;
        }
        if self.format().is_code() {
            return Err(DocumentError::UnsupportedFormatting.into());
        }
        if request.document != self.id {
            return Err(ModelTransactionError::WrongDocument {
                expected: self.id,
                actual: request.document,
            });
        }
        if request.revision != self.revision() {
            return Err(ModelTransactionError::StaleRevision {
                expected: request.revision,
                actual: self.revision(),
            });
        }
        let mut prepared = match request.intent {
            StyleModelIntent::Persisted(intent) => self.prepare_persisted_style_intent(intent),
            StyleModelIntent::Configuration(intent) => {
                self.prepare_configuration_style_intent(intent)
            }
        }?;
        self.attach_prepared_source_map(&mut prepared)?;
        Ok(prepared)
    }

    pub fn apply_style_request(
        &mut self,
        request: StyleModelRequest,
    ) -> Result<CommittedModelTransaction, ModelTransactionError> {
        let prepared = self.prepare_style_request(request)?;
        self.commit_model_transaction(prepared)
    }

    /// Reuse verified source/projection work after the coordinator closes an
    /// Insert/Replace undo group. Closing a group changes publication grouping,
    /// not source, projection, allocation, revision, or history-node identity.
    /// Every other captured precondition remains exact; this is not a rebase.
    pub(crate) fn rebind_prepared_after_group_close(
        &self,
        mut prepared: PreparedModelTransaction,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        if prepared.document != self.id {
            return Err(ModelTransactionError::WrongDocument {
                expected: self.id,
                actual: prepared.document,
            });
        }
        if prepared.before_revision != self.revision() {
            return Err(ModelTransactionError::StaleRevision {
                expected: prepared.before_revision,
                actual: self.revision(),
            });
        }
        if self.edit_group_depth != 0
            || prepared.expected_next_revision != self.next_revision
            || prepared.expected_next_projected_block_id != self.next_projected_block_id
            || prepared.expected_history != self.history.status().current
            || prepared.expected_edit_group_generation != self.edit_group_generation
            || !matches!(
                prepared.publication,
                PreparedPublication::State(_) | PreparedPublication::Lineage(_)
            )
        {
            return Err(ModelTransactionError::StaleDocumentState);
        }
        prepared.expected_edit_group_depth = 0;
        Ok(prepared)
    }

    pub(crate) fn attach_prepared_source_map(
        &self,
        prepared: &mut PreparedModelTransaction,
    ) -> Result<(), ModelTransactionError> {
        if prepared.text_position_map.source_position_map().is_some() {
            return Ok(());
        }
        let source_len = self.source_byte_len();
        let mut target_len = source_len;
        let mut splices = Vec::new();
        for patch in prepared.summary.source_patches() {
            if patch.part() != SourcePartId::PRIMARY {
                continue;
            }
            let range = patch.range();
            target_len = target_len
                .checked_sub(range.len())
                .and_then(|len| len.checked_add(patch.replacement().len()))
                .ok_or(PositionError::ArithmeticOverflow)?;
            splices.push(Splice::new(range, patch.replacement().len())?);
        }
        let map = PositionMap::for_source_part(
            self.id(),
            SourcePartId::PRIMARY,
            prepared.before_revision,
            prepared.after_revision,
            source_len,
            target_len,
            splices,
        )?;
        prepared.text_position_map = prepared
            .text_position_map
            .clone()
            .with_source_position_map(map);
        Ok(())
    }

    /// Install an already verified candidate after checking all captured model
    /// preconditions. No decoding, projection, adapter, provider, or callback
    /// work occurs after the first mutation.
    pub fn commit_model_transaction(
        &mut self,
        mut prepared: PreparedModelTransaction,
    ) -> Result<CommittedModelTransaction, ModelTransactionError> {
        if prepared.document != self.id {
            return Err(ModelTransactionError::WrongDocument {
                expected: self.id,
                actual: prepared.document,
            });
        }
        if prepared.before_revision != self.revision() {
            return Err(ModelTransactionError::StaleRevision {
                expected: prepared.before_revision,
                actual: self.revision(),
            });
        }
        if prepared.expected_next_revision != self.next_revision
            || prepared.expected_next_projected_block_id != self.next_projected_block_id
            || prepared.expected_history != self.history.status().current
            || prepared.expected_edit_group_depth != self.edit_group_depth
            || prepared.expected_edit_group_generation != self.edit_group_generation
        {
            return Err(ModelTransactionError::StaleDocumentState);
        }

        if !self.is_modifiable() {
            match &prepared.publication {
                PreparedPublication::History { .. } => self.require_modifiable()?,
                PreparedPublication::State(state)
                    if state.source.identity() != self.state().source.identity()
                        || state.encoding != self.encoding()
                        || state.file_format != self.file_format()
                        || state.has_bom != self.has_bom() =>
                {
                    self.require_modifiable()?
                }
                _ => {}
            }
        }

        // Verify the final composition, including authored syntax, clipboard
        // payloads and source reprojections. Intermediate patches can lack
        // the paragraph style that a subsequent step of this edit restores.
        markdown_split::verify_inserted_breaks(self, &prepared)?;

        // Validate every remaining fallible condition before publishing.
        if let PreparedPublication::History { target, .. } = &prepared.publication {
            if self.history.state_at_node(*target).is_none() {
                return Err(ModelTransactionError::History(HistoryError::NodeNotFound(
                    *target,
                )));
            }
        }
        // A new projection takes the next revision: an edit, a lineage
        // swap, or a history node reached by following its source.
        let allocates_revision = prepared.after_revision.0 == self.next_revision;
        let incremented_revision = match &prepared.publication {
            PreparedPublication::State(_) | PreparedPublication::Lineage(_) => Some(
                self.next_revision
                    .checked_add(1)
                    .ok_or(ModelTransactionError::RevisionExhausted)?,
            ),
            PreparedPublication::History { .. } if allocates_revision => Some(
                self.next_revision
                    .checked_add(1)
                    .ok_or(ModelTransactionError::RevisionExhausted)?,
            ),
            PreparedPublication::NoOp | PreparedPublication::History { .. } => None,
        };
        match &prepared.publication {
            PreparedPublication::State(_)
            | PreparedPublication::Lineage(_)
            | PreparedPublication::History { .. }
                if prepared.next_projected_block_id_after
                    < prepared.expected_next_projected_block_id =>
            {
                return Err(ModelTransactionError::StaleDocumentState);
            }
            PreparedPublication::NoOp
                if prepared.next_projected_block_id_after
                    != prepared.expected_next_projected_block_id =>
            {
                return Err(ModelTransactionError::StaleDocumentState);
            }
            _ => {}
        }
        // Every other live lineage catches up with the new source before
        // anything publishes, so all live projections share one history
        // position. A follower's revisions follow the acting one's.
        let followers = match &prepared.publication {
            PreparedPublication::State(candidate) => {
                let source = super::super::lineage::SourceState::of(candidate);
                self.prepare_followers(
                    super::super::lineage::FollowTarget::Source(&source),
                    candidate.revision.0 + 1,
                    prepared.next_projected_block_id_after,
                )?
            }
            PreparedPublication::History { target, state } => self.prepare_followers(
                super::super::lineage::FollowTarget::Node(*target),
                self.next_revision.max(state.revision.0 + 1),
                prepared.next_projected_block_id_after,
            )?,
            PreparedPublication::NoOp | PreparedPublication::Lineage(_) => Vec::new(),
        };
        // A compatibility command may issue several independently prepared
        // model operations during one input event (for example a macro). Fold
        // this transition into the coordinator's short-lived capture before
        // the first authoritative mutation so publication remains infallible.
        self.attach_prepared_source_map(&mut prepared)?;
        let next_position_capture = self.composed_position_capture(&prepared.text_position_map)?;
        let old_line_count = self.projection().presentation_line_count();
        let history_record = match &prepared.publication {
            PreparedPublication::State(_) => Some((
                history_transaction_summary(
                    prepared.before_revision,
                    prepared.after_revision,
                    &prepared.summary,
                    prepared.layout_invalidation.clone(),
                )
                .expect("a state publication has a source-changing semantic kind"),
                self.default_history_restoration(&prepared.summary, &prepared.text_position_map)?,
            )),
            PreparedPublication::NoOp
            | PreparedPublication::History { .. }
            | PreparedPublication::Lineage(_) => None,
        };

        let history_navigation = match prepared.publication {
            PreparedPublication::NoOp => None,
            PreparedPublication::State(candidate) => {
                debug_assert_eq!(candidate.revision, prepared.after_revision);
                let (transaction, restoration) =
                    history_record.expect("a state publication prepared history metadata");
                let candidate = std::sync::Arc::new(candidate);
                let record = super::super::lineage::HistoryState::recording_all(
                    std::iter::once(&candidate)
                        .chain(followers.iter().map(|follower| &follower.state)),
                );
                let maps = followers.iter().fold(
                    super::super::lineage::LineageMaps::single(
                        candidate.kind,
                        prepared.text_position_map.clone(),
                    ),
                    |maps, follower| maps.with(follower.state.kind, follower.map.clone()),
                );
                self.history.commit_with_maps(
                    record,
                    self.edit_group_depth > 0,
                    maps,
                    transaction,
                    restoration,
                )?;
                self.live_mut().state = candidate;
                self.next_revision =
                    incremented_revision.expect("state commit increments revision");
                self.next_projected_block_id = prepared.next_projected_block_id_after;
                self.publish_followers(followers, false);
                None
            }
            PreparedPublication::History { target, state } => {
                self.edit_group_depth = 0;
                self.history.end_group();
                let navigation = self
                    .history
                    .select_node(target)
                    .expect("history target was validated before publication");
                self.install_live_state(state);
                if let Some(next) = incremented_revision {
                    self.next_revision = next;
                }
                self.next_projected_block_id = prepared.next_projected_block_id_after;
                self.publish_followers(followers, true);
                Some(navigation)
            }
            PreparedPublication::Lineage(state) => {
                // A buffer-wide switch: every view now shows `kind`, so the
                // other lineages and the projections they cached are dropped.
                let kind = state.kind;
                self.install_live_state(state);
                for other in [
                    super::super::ProjectionKind::Literal,
                    super::super::ProjectionKind::Preview,
                ] {
                    if other != kind {
                        self.release_lineage(other);
                    }
                }
                self.next_revision = incremented_revision.expect("a lineage swap takes a revision");
                self.next_projected_block_id = prepared.next_projected_block_id_after;
                None
            }
        };
        self.refresh_configuration();
        self.live_mut().position_map_capture = next_position_capture;
        self.advance_code_presentation(&prepared.text_position_map);
        if prepared.after_revision != prepared.before_revision {
            let local = local_layout_change(
                &prepared.summary,
                prepared.layout_invalidation.as_ref(),
                old_line_count,
                self.projection().presentation_line_count(),
            );
            self.record_layout_change(super::super::LayoutChangeRecord {
                before: prepared.before_revision,
                after: prepared.after_revision,
                local,
            });
        }

        debug_assert_eq!(self.revision(), prepared.after_revision);
        super::super::work_statistics::record(|stats| stats.transaction_commits += 1);
        Ok(CommittedModelTransaction {
            before_revision: prepared.before_revision,
            after_revision: prepared.after_revision,
            summary: prepared.summary,
            text_position_map: prepared.text_position_map,
            history_navigation,
        })
    }

    /// Convenience for non-coordinator callers that do not need a publication
    /// gap. Coordinators should retain the explicit prepare/commit boundary.
    pub fn apply_model_request(
        &mut self,
        request: ModelRequest,
    ) -> Result<CommittedModelTransaction, ModelTransactionError> {
        let prepared = self.prepare_model_request(request)?;
        self.commit_model_transaction(prepared)
    }

    /// Prepare a revision-bound set of structured formatted-text replacements.
    /// Preparation verifies both flat UTF-8 and semantic hard-break identity
    /// before returning a publishable transaction.
    pub fn prepare_formatted_payload_request(
        &self,
        request: FormattedPayloadEditRequest,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        self.require_modifiable()?;
        if request.document != self.id {
            return Err(ModelTransactionError::WrongDocument {
                expected: self.id,
                actual: request.document,
            });
        }
        if request.revision != self.revision() {
            return Err(ModelTransactionError::StaleRevision {
                expected: request.revision,
                actual: self.revision(),
            });
        }
        for edit in &request.edits {
            if edit.payload.document() != self.id {
                return Err(ModelTransactionError::WrongDocument {
                    expected: self.id,
                    actual: edit.payload.document(),
                });
            }
            if edit.payload.revision() != self.revision() {
                return Err(ModelTransactionError::StaleRevision {
                    expected: edit.payload.revision(),
                    actual: self.revision(),
                });
            }
        }
        let mut prepared = self.prepare_formatted_payload_edits(request.edits)?;
        self.attach_prepared_source_map(&mut prepared)?;
        Ok(prepared)
    }

    pub fn apply_formatted_payload_request(
        &mut self,
        request: FormattedPayloadEditRequest,
    ) -> Result<CommittedModelTransaction, ModelTransactionError> {
        let prepared = self.prepare_formatted_payload_request(request)?;
        self.commit_model_transaction(prepared)
    }

    pub(in crate::document) fn execute_compat_request(
        &mut self,
        request: ModelRequest,
    ) -> Result<(), DocumentError> {
        self.apply_model_request(request)
            .map(|_| ())
            .map_err(compat_document_error)
    }

    pub(in crate::document) fn execute_compat_formatted_payload_request(
        &mut self,
        request: FormattedPayloadEditRequest,
    ) -> Result<(), DocumentError> {
        self.apply_formatted_payload_request(request)
            .map(|_| ())
            .map_err(compat_document_error)
    }

    /// Prepare a source-metadata-only candidate used by explicit artifact
    /// operations such as BOM policy changes. The formatted projection must
    /// remain semantically and structurally identical.
    pub(in crate::document) fn prepare_source_metadata_candidate(
        &self,
        source: super::super::source::SourceSnapshot,
        file_format: FileFormat,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        if source.bytes() == self.state().source.bytes() && file_format == self.state().file_format
        {
            return Ok(self.no_op_prepared());
        }
        let after_revision = Revision(self.next_revision);
        let bytes = source.bytes();
        let decoded = self.state().encoding.decode(&bytes)?;
        let evidence = detect(&decoded.text).1;
        let mut candidate = build_state_from_decoded(
            source,
            decoded,
            self.state().structure_format(),
            file_format,
            self.state().file_format_origin,
            evidence,
            after_revision,
        )?;
        if !candidate
            .projection
            .has_same_hard_line_structure(self.projection())
        {
            return Err(DocumentError::VerificationFailed.into());
        }
        candidate
            .projection
            .install_unchanged_text_storage(self.projection())
            .map_err(|error| match error {
                crate::document::FormattedTextError::ResultTextMismatch => {
                    DocumentError::VerificationFailed
                }
                other => DocumentError::FormattedTextStorage(other),
            })?;
        candidate
            .projection
            .install_unchanged_block_ids(self.projection())
            .map_err(super::super::block_identity_document_error)?;
        let projection_work = ProjectionWorkStatistics::full(&candidate);
        let text_position_map = PositionMap::for_text_snapshots(
            self.id,
            self.revision(),
            after_revision,
            self.projection(),
            &candidate.projection,
            Vec::new(),
        )?;
        Ok(self.prepared(
            after_revision,
            ModelChangeSummary {
                kind: ModelChangeKind::SourceMetadata,
                source_patches: byte_difference(
                    &self.state().source.bytes(),
                    &candidate.source.bytes(),
                ),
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

    fn validate_request_target(&self, request: &ModelRequest) -> Result<(), ModelTransactionError> {
        if request.document() != self.id {
            return Err(ModelTransactionError::WrongDocument {
                expected: self.id,
                actual: request.document(),
            });
        }
        if request.revision() != self.revision() {
            return Err(ModelTransactionError::StaleRevision {
                expected: request.revision(),
                actual: self.revision(),
            });
        }
        Ok(())
    }

    pub(super) fn prepared(
        &self,
        after_revision: Revision,
        summary: ModelChangeSummary,
        text_position_map: PositionMap,
        planned_history_navigation: Option<HistoryNavigation>,
        next_projected_block_id_after: u64,
        mut publication: PreparedPublication,
    ) -> PreparedModelTransaction {
        if let PreparedPublication::State(state) = &mut publication {
            state.transient_list_separator =
                self.state()
                    .transient_list_separator
                    .as_ref()
                    .filter(|range| {
                        !summary.source_patches.iter().any(|patch| {
                            patch.range.start < range.end && range.start < patch.range.end
                        })
                    })
                    .and_then(|range| {
                        Some(
                            rebase_source_boundary(
                                range.start,
                                &summary.source_patches,
                                Association::AfterInsertion,
                            )
                            .ok()?
                                ..rebase_source_boundary(
                                    range.end,
                                    &summary.source_patches,
                                    Association::BeforeInsertion,
                                )
                                .ok()?,
                        )
                    });
        }
        PreparedModelTransaction {
            document: self.id,
            before_revision: self.revision(),
            after_revision,
            expected_next_revision: self.next_revision,
            expected_next_projected_block_id: self.next_projected_block_id,
            next_projected_block_id_after,
            expected_history: self.history.status().current,
            expected_edit_group_depth: self.edit_group_depth,
            expected_edit_group_generation: self.edit_group_generation,
            summary,
            text_position_map,
            insertion_caret: None,
            layout_invalidation: None,
            reprojected_region: None,
            planned_history_navigation,
            publication,
        }
    }

    /// Seed a complete stable-anchor restoration record for model-only users.
    /// The serial command coordinator replaces this deterministic fallback
    /// with the invoking command's authentic cursor and mark snapshots before
    /// the turn is published.
    fn default_history_restoration(
        &self,
        summary: &ModelChangeSummary,
        map: &PositionMap,
    ) -> Result<HistoryRestoration, ModelTransactionError> {
        let offset = summary
            .formatted_splices
            .first()
            .map(|splice| splice.old_range().start)
            .unwrap_or(0);
        let before = self.text_anchor(
            self.text_point(offset)?,
            Association::AfterInsertion,
            BoundaryAffinity::Downstream,
            DeletionRecovery::PreferFollowingThenPreceding,
        )?;
        let after = match map.map_text_anchor(before)? {
            MappingOutcome::Exact(anchor)
            | MappingOutcome::Moved(anchor)
            | MappingOutcome::CollapsedByDeletion(anchor)
            | MappingOutcome::RecoveredFromProvenance(anchor) => anchor,
            MappingOutcome::Ambiguous(_) | MappingOutcome::Unresolvable(_) => {
                return Err(ModelTransactionError::StaleDocumentState);
            }
        };
        Ok(HistoryRestoration::new(
            HistoryRestorationSnapshot::new(before, BTreeMap::new()),
            HistoryRestorationSnapshot::new(after, BTreeMap::new()),
        ))
    }

    pub(super) fn no_op_prepared(&self) -> PreparedModelTransaction {
        self.prepared(
            self.revision(),
            ModelChangeSummary {
                kind: ModelChangeKind::NoOp,
                source_patches: Vec::new(),
                formatted_splices: Vec::new(),
                projection_work: ProjectionWorkStatistics::none(),
                style_change: None,
                conversion_warnings: Vec::new(),
            },
            PositionMap::identity(
                self.id,
                super::super::PositionDomain::FormattedText,
                self.revision(),
                self.projection().text_tree().byte_len(),
            ),
            None,
            self.next_projected_block_id,
            PreparedPublication::NoOp,
        )
    }
}
pub(super) fn compat_document_error(error: ModelTransactionError) -> DocumentError {
    match error {
        ModelTransactionError::Document(error) => error,
        ModelTransactionError::WrongDocument { .. } => DocumentError::WrongDocument,
        ModelTransactionError::StaleRevision { expected, actual } => {
            // The model-transaction error names the requested/prepared revision
            // as `expected` and the live document as `actual`. The older
            // compatibility error uses those field names in the opposite
            // sense: `expected` is the live revision and `actual` is the stale
            // snapshot carried by the caller.
            DocumentError::WrongSnapshot {
                expected: actual,
                actual: expected,
            }
        }
        ModelTransactionError::Position(_)
        | ModelTransactionError::History(_)
        | ModelTransactionError::Style(_)
        | ModelTransactionError::StaleDocumentState
        | ModelTransactionError::RevisionExhausted => DocumentError::InternalInconsistency,
    }
}
