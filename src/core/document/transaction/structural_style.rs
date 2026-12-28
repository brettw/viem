//! Leaf style changes preserve enclosing containers. Container commands wrap
//! or unwrap selected leaves without replacing their inner paragraph styles.
use super::replacement::PatchComposition;
use super::*;

#[derive(Clone)]
pub(super) enum Assignment {
    Paragraph(StyleId),
    List(Option<super::super::ListStyle>),
}

impl Document {
    /// Paragraph assignments need an editable Markdown paragraph owner.
    /// Rules and passive HTML keep their own structure; trial edits are not
    /// capability checks and must not reach verification for these targets.
    pub fn can_set_paragraph_style(&self, range: Range<usize>, style: &StyleId) -> bool {
        self.format().is_markdown()
            && self.validate_range(&range).is_ok()
            && style.supports_markdown_paragraph_assignment()
            && !self.projection().range_intersects_table(&range)
            && !selected_blocks(self, &range).iter()
                .any(|block| block.thematic_break || block.markdown_html)
    }

    pub(super) fn prepare_markdown_heading_patches(
        &self,
        patches: Vec<SourcePatch>,
        range: &Range<usize>,
        style: &StyleId,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        // A Markdown heading is one native source line. Styling a paragraph
        // with internal hard breaks therefore creates several heading blocks.
        // Verify that structural intention explicitly; text-only preparation
        // correctly requires the original paragraph partition to survive.
        let mut prepared = self.prepare_reprojected_source_patches(patches)?;
        if prepared.is_no_op() {
            return Ok(prepared);
        }
        let PreparedPublication::State(candidate) = &prepared.publication else {
            return Err(DocumentError::VerificationFailed.into());
        };
        // Complete verification streams both snapshots; neither retains a
        // whole-store copy for it.
        let projection = &candidate.projection;
        if !projection.same_text(self.projection())
            || !projection.has_same_hard_line_structure(self.projection())
            || projection.style_span_items().ne(self.projection().style_span_items())
        {
            return Err(DocumentError::VerificationFailed.into());
        }
        let selected = |block: &super::super::Block| {
            if range.is_empty() {
                block.range.start == range.start && block.range.end == range.end
            } else {
                block.range.start < range.end && range.start < block.range.end
            }
        };
        for block in projection.block_items() {
            if selected(&block) {
                if block.style != *style
                    || block.range.start < range.start
                    || block.range.end > range.end
                {
                    return Err(DocumentError::VerificationFailed.into());
                }
            } else {
                let at = block.range.start;
                let matching = self.projection().blocks_for_region(&(at..at)).into_iter()
                    .find(|old| old.range.start == at);
                if !matching.is_some_and(|old| {
                    old.range == block.range
                        && old.kind == block.kind
                        && old.style == block.style
                        && old.direct_paragraph == block.direct_paragraph
                        && old.direct_default_character == block.direct_default_character
                }) {
                    return Err(DocumentError::VerificationFailed.into());
                }
            }
        }
        prepared.summary.kind = ModelChangeKind::SemanticStyle;
        Ok(prepared)
    }

    pub(super) fn prepare_exclusive_structural_style(
        &self,
        range: Range<usize>,
        assignment: Assignment,
    ) -> Result<Option<PreparedModelTransaction>, ModelTransactionError> {
        if self.format() != Format::Markdown {
            return Ok(None);
        }
        self.validate_range(&range)?;
        let wants_quote =
            matches!(&assignment, Assignment::Paragraph(style) if style.is_block_quote());
        if wants_quote {
            return Ok(None);
        }
        let wants_plain = matches!(&assignment, Assignment::Paragraph(style)
            if style == &self.projection().style_sheet().base_paragraph);
        if wants_plain {
            return self.prepare_contextual_base_style(range).map(Some);
        }
        let wants_code =
            matches!(&assignment, Assignment::Paragraph(style) if style.is_code_block());
        let wants_list = matches!(&assignment, Assignment::List(_));
        let selected = selected_blocks(self, &range);
        let needs_normalization = selected.iter().any(|block| {
            if wants_quote {
                structural_body(block)
            } else {
                wants_plain && (block.style.is_block_quote() || block.quote_depth > 0)
                    || self.format().is_markdown() && !wants_code && !wants_list
                        && block.style.is_code_block()
                    || (wants_plain || wants_code && !block.style.is_code_block()
                        && !list_continuation(block))
                        && structural_body(block)
            }
        });
        if !needs_normalization {
            return Ok(None);
        }
        let mut scratch = self.scratch_document();
        let mut sources = PatchComposition::new(self.source_byte_len());
        let mut formatted = PatchComposition::new(self.projection().text_tree().byte_len());
        let mut selected_range = range;
        // Removing an outer quote may expose an imported heading or list.
        // Normalize those exposed styles before assigning the requested one.
        let mut remaining_layers = selected.iter().map(|block|
            block.containers.len().saturating_add(block.quote_depth).saturating_add(2))
            .sum::<usize>();
        loop {
            let blocks = selected_blocks(&scratch, &selected_range);
            let incompatible = |block: &&super::super::Block| {
                (wants_plain || wants_code || block.style.is_code_block())
                    && structural_body(block)
                    && !(wants_code && block.style.is_code_block())
                    && !(wants_code && list_continuation(block))
                    || wants_plain && (block.style.is_block_quote() || block.quote_depth > 0)
            };
            let Some(first) = blocks.iter().position(|block| incompatible(&block)) else {
                break;
            };
            // Preserve compatible selected quotes, including their original
            // cite/class spelling, while normalizing each adjoining run that
            // needs a different native body structure.
            let last = blocks[first..]
                .iter()
                .take_while(incompatible)
                .last()
                .unwrap();
            let normalize = blocks[first].range.start..last.range.end;
            // Each plain-style adapter must remove a structural layer. Bound
            // normalization by the selected owners, without copying the full
            // source on every pass to detect a cycle.
            if remaining_layers == 0 {
                return Err(DocumentError::UnsupportedFormatting.into());
            }
            remaining_layers -= 1;
            let plain = scratch.projection().style_sheet().base_paragraph.clone();
            let prepared = scratch
                .prepare_structural_assignment_raw(normalize, Assignment::Paragraph(plain))?;
            if prepared.is_no_op() {
                return Err(DocumentError::UnsupportedFormatting.into());
            }
            publish(
                &mut scratch,
                prepared,
                &mut selected_range,
                &mut sources,
                &mut formatted,
            )?;
        }
        let prepared =
            scratch.prepare_structural_assignment_raw(selected_range.clone(), assignment)?;
        let insertion_caret = prepared.insertion_caret;
        publish(
            &mut scratch,
            prepared,
            &mut selected_range,
            &mut sources,
            &mut formatted,
        )?;
        let source_patches = sources.source_patches();
        let edits = formatted.formatted_edits();
        let mut prepared = if scratch.projection().same_text(self.projection()) {
            self.prepare_reprojected_source_patches(source_patches)?
        } else {
            self.prepare_text_edits_with_patches(edits, Some(source_patches))?
        };
        let PreparedPublication::State(candidate) = &prepared.publication else {
            return Err(DocumentError::VerificationFailed.into());
        };
        let actual = &candidate.projection;
        let expected = scratch.projection();
        if !actual.same_text(expected)
            || !actual.has_same_hard_line_structure(expected)
            || actual.style_spans() != expected.style_spans()
            || actual.blocks().len() != expected.blocks().len()
            || actual
                .blocks()
                .iter()
                .zip(expected.blocks())
                .any(|(actual, expected)| {
                    actual.range != expected.range
                        || actual.kind != expected.kind
                        || actual.style != expected.style
                        || actual.direct_paragraph != expected.direct_paragraph
                        || actual.direct_default_character != expected.direct_default_character
                })
        {
            return Err(DocumentError::VerificationFailed.into());
        }
        prepared.insertion_caret = insertion_caret;
        prepared.summary.kind = ModelChangeKind::SemanticStyle;
        Ok(Some(prepared))
    }

    /// The picker exposes one active treatment. Reset that treatment once per
    /// leaf, preserving enclosing owners instead of repeatedly flattening them.
    fn prepare_contextual_base_style(
        &self,
        range: Range<usize>,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        if let Some(prepared) = self.prepare_code_block_final_row_exit(&range)? {
            return Ok(prepared);
        }
        let selected = selected_blocks(self, &range);
        let empty_list_reset = selected.len() == 1 && selected[0].range.is_empty()
            && matches!(selected[0].kind, super::super::BlockKind::ListItem { item_start: true, .. });
        if selected.len() == 1 && selected[0].range.is_empty() && selected[0].style.is_code_block() {
            // This adapter removes exactly one code treatment and verifies
            // the retained paragraph and its enclosing containers itself.
            // Replaying it through a scratch document adds no proof and would
            // compare every unrelated paragraph after a local Backspace.
            return self.prepare_structural_assignment_raw(
                range,
                Assignment::Paragraph(self.projection().style_sheet().base_paragraph.clone()),
            );
        }
        if !selected.is_empty()
            && selected.iter().all(|block| {
                block.quote_depth > 0
                    && matches!(block.kind, super::super::BlockKind::Paragraph)
                    && (block.style == self.projection().style_sheet().base_paragraph
                        || block.style.is_block_quote())
            })
        {
            return self.prepare_structural_assignment_raw(
                range,
                Assignment::Paragraph(self.projection().style_sheet().base_paragraph.clone()),
            );
        }
        let mut scratch = self.scratch_document();
        let mut sources = PatchComposition::new(self.source_byte_len());
        let mut formatted = PatchComposition::new(self.projection().text_tree().byte_len());
        for block in selected.into_iter().rev() {
            let mut target = block.range;
            let style = scratch.projection().style_sheet().base_paragraph.clone();
            let prepared = scratch
                .prepare_structural_assignment_raw(target.clone(), Assignment::Paragraph(style))?;
            publish(
                &mut scratch,
                prepared,
                &mut target,
                &mut sources,
                &mut formatted,
            )?;
        }
        let patches = sources.source_patches();
        if patches.is_empty() {
            return Ok(self.no_op_prepared());
        }
        let mut prepared = if empty_list_reset {
            // Removing an empty item's marker changes only its treatment.
            // Keep the verified formatted map when an explicit empty body is
            // added; source-derived recovery would move its caret to the next
            // item instead of retaining this paragraph's boundary.
            self.prepare_text_edits_with_patches(formatted.formatted_edits(), Some(patches))?
        } else {
            self.prepare_reprojected_source_patches(patches)?
        };
        let PreparedPublication::State(candidate) = &prepared.publication else {
            return Err(DocumentError::VerificationFailed.into());
        };
        if !candidate.projection.same_text(scratch.projection())
            || !candidate
                .projection
                .has_same_hard_line_structure(scratch.projection())
            || candidate.projection.style_span_items().ne(scratch.projection().style_span_items())
            || candidate
                .projection
                .block_items()
                .map(|block| (block.range.clone(), block.attributes.clone()))
                .ne(scratch
                    .projection()
                    .block_items()
                    .map(|block| (block.range.clone(), block.attributes.clone())))
        {
            return Err(DocumentError::VerificationFailed.into());
        }
        prepared.summary.kind = ModelChangeKind::SemanticStyle;
        Ok(prepared)
    }

    fn prepare_structural_assignment_raw(
        &self,
        range: Range<usize>,
        assignment: Assignment,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        match assignment {
            Assignment::List(style) => self.prepare_list_style_raw(range, style),
            Assignment::Paragraph(style) => {
                if style == self.projection().style_sheet().base_paragraph {
                    if let Some(prepared) = self.prepare_markdown_code_as_prose(&range)? {
                        return Ok(prepared);
                    }
                }
                self.prepare_markdown_paragraph_style_raw(range, style)
            }
        }
    }

    fn prepare_markdown_code_as_prose(
        &self,
        range: &Range<usize>,
    ) -> Result<Option<PreparedModelTransaction>, ModelTransactionError> {
        if !self.format().is_markdown()
            || !selected_blocks(self, range)
                .iter()
                .any(|block| block.style.is_code_block())
        {
            return Ok(None);
        }
        Ok(Some(self.prepare_markdown_code_style(range, false)?))
    }
}

pub(super) fn selected_blocks(
    document: &Document,
    range: &Range<usize>,
) -> Vec<super::super::Block> {
    document
        .projection()
        .blocks_for_region(range)
        .into_iter()
        .filter(|block| {
            if range.is_empty() {
                block.range.start <= range.start && range.start <= block.range.end
            } else {
                block.range.start < range.end && range.start < block.range.end
            }
        })
        .collect()
}

fn structural_body(block: &super::super::Block) -> bool {
    matches!(
        block.kind,
        super::super::BlockKind::ListItem { .. } | super::super::BlockKind::Heading(_)
    ) || block.style.is_code_block()
}

fn list_continuation(block: &super::super::Block) -> bool {
    matches!(block.kind, super::super::BlockKind::ListItem { item_start: false, .. })
}

fn publish(
    scratch: &mut Document,
    prepared: PreparedModelTransaction,
    selection: &mut Range<usize>,
    sources: &mut PatchComposition,
    formatted: &mut PatchComposition,
) -> Result<(), ModelTransactionError> {
    if prepared.is_no_op() {
        return Ok(());
    }
    let map = prepared.text_position_map();
    let map_point = |at, association, affinity| -> Result<usize, ModelTransactionError> {
        Ok(map
            .map_text_point(
                scratch.text_point(at)?,
                association,
                affinity,
                DeletionRecovery::PreferFollowingThenPreceding,
            )?
            .value()
            .ok_or(DocumentError::AmbiguousProjection)?
            .offset())
    };
    let start = map_point(
        selection.start,
        Association::BeforeInsertion,
        BoundaryAffinity::Downstream,
    )?;
    let end = map_point(
        selection.end,
        Association::AfterInsertion,
        BoundaryAffinity::Upstream,
    )?;
    for patch in prepared.summary.source_patches.iter().rev() {
        sources.splice(patch.range(), patch.replacement());
    }
    formatted.record_formatted(&prepared)?;
    scratch.commit_model_transaction(prepared)?;
    *selection = start..end;
    Ok(())
}
