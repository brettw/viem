use super::*;

impl FormattedDocument {
    /// Install a persistent text-tree splice after either a full or regional
    /// candidate has passed semantic verification. This preserves untouched
    /// leaf identities for downstream caches.
    pub(crate) fn install_persistent_text_edits(
        &mut self,
        previous: &Self,
        edits: &[TextEdit],
    ) -> Result<(), FormattedTextError> {
        // Splicing keeps unchanged leaves, and the stable anchors that name
        // them, but adds about two small leaves per edit. A dense edit set,
        // such as a whole-document view switch, would fragment the rope into
        // nodes that outweigh its text; keep this fresh compact rope instead.
        // Anchors then recover through block identity and source provenance.
        const EDITS_PER_LEAF: usize = 4;
        const EDIT_ALLOWANCE: usize = 32;
        if edits.len()
            > self
                .text
                .leaf_count()
                .saturating_mul(EDITS_PER_LEAF)
                .saturating_add(EDIT_ALLOWANCE)
        {
            return Ok(());
        }
        let edits: Vec<_> = edits
            .iter()
            .map(|edit| (edit.range.clone(), edit.replacement.as_str()))
            .collect();
        let persistent = previous.text.splice_prevalidated_batch(&edits)?;
        if !persistent.content_eq(&self.text) {
            return Err(FormattedTextError::ResultTextMismatch);
        }
        let first_change = edits.iter().map(|(range, _)| range.start).min();
        let before = first_change
            .and_then(|at| previous.hard_lines.index_touching_point(at))
            .unwrap_or(0);
        self.comment_context_cache =
            super::super::comment_context::prefix_cache(&previous.comment_context_cache, before);
        self.text = persistent;
        Ok(())
    }

    /// Reuse original contributor storage after a verified source permutation.
    /// Source lineage proves ownership; the local text comparison guards the
    /// disposable projection against transplanting an interpreted contributor.
    pub(crate) fn install_relocated_text_storage(
        &mut self,
        previous: &Self,
        relocations: &[(Range<usize>, usize)],
    ) -> Result<(), FormattedTextError> {
        let mut text = self.text.clone();
        for (source, target) in relocations {
            if source.is_empty() {
                continue;
            }
            let end = target
                .checked_add(source.len())
                .ok_or(FormattedTextError::ArithmeticOverflow)?;
            if previous.text.slice(source.clone())? != text.slice(*target..end)? {
                return Err(FormattedTextError::ResultTextMismatch);
            }
            let original = previous.text.subrope(source.clone())?;
            text = text.splice_subrope(*target..end, &original)?;
        }
        self.text = text;
        Ok(())
    }

    /// Retain complete literal paragraph identities after exact source moves.
    /// Empty paragraphs use these identities because they have no body slice.
    /// Donor IDs can survive an ordinary join at a patch edge; retire those
    /// local duplicates before installing the explicit owner correspondence.
    pub(crate) fn install_relocated_literal_line_ids(
        &mut self,
        previous: &Self,
        relocations: &[(Range<usize>, usize)],
        changed: &[Range<usize>],
        mut next_id: u64,
    ) -> Result<u64, BlockIdentityError> {
        if self.literal_encoding.is_none()
            || previous.literal_encoding.is_none()
            || self.blocks.len() != self.hard_lines.len()
        {
            return Err(BlockIdentityError::InvalidProjection);
        }
        let mut assignments = std::collections::BTreeMap::new();
        let mut transferred = std::collections::HashSet::new();
        for (source, destination) in relocations {
            for old in previous.blocks.query_touching(source) {
                if old.range.start < source.start
                    || old.range.end > source.end
                    || (!source.is_empty() && old.range.start == source.end)
                {
                    continue;
                }
                let start = destination
                    .checked_add(old.range.start - source.start)
                    .ok_or(BlockIdentityError::Exhausted)?;
                let end = start
                    .checked_add(old.range.len())
                    .ok_or(BlockIdentityError::Exhausted)?;
                let Some(index) = self.blocks.index_touching_point(start) else {
                    continue;
                };
                let Some(target) = self
                    .blocks
                    .get(index)
                    .filter(|block| block.range == (start..end))
                else {
                    continue;
                };
                if target.kind != old.kind {
                    continue;
                }
                if !transferred.insert(old.id) || assignments.insert(index, old.id).is_some() {
                    return Err(BlockIdentityError::InvalidProjection);
                }
            }
        }
        if assignments.is_empty() {
            return Ok(next_id);
        }
        let mut affected = std::collections::BTreeMap::new();
        for range in changed {
            for block in self.blocks.query_touching(range) {
                let index = self
                    .blocks
                    .index_touching_point(block.range.start)
                    .ok_or(BlockIdentityError::InvalidProjection)?;
                affected.insert(index, block);
            }
        }
        for index in assignments.keys() {
            affected.entry(*index).or_insert(
                self.blocks
                    .get(*index)
                    .ok_or(BlockIdentityError::InvalidProjection)?,
            );
        }
        let mut stats = RangeSpliceStats::default();
        for (index, mut block) in affected {
            let old_id = block.id;
            if let Some(id) = assignments.get(&index) {
                block.id = *id;
            } else if transferred.contains(&block.id) {
                block.id = next_id;
                next_id = next_id
                    .checked_add(1)
                    .ok_or(BlockIdentityError::Exhausted)?;
            }
            if block.id == old_id {
                continue;
            }
            let mut line = self
                .hard_lines
                .get(index)
                .ok_or(BlockIdentityError::InvalidProjection)?;
            if line.range != block.range {
                return Err(BlockIdentityError::InvalidProjection);
            }
            line.id = block.id;
            self.blocks = self
                .blocks
                .splice(index..index + 1, vec![block], 0, 0, &mut stats)
                .ok_or(BlockIdentityError::InvalidProjection)?;
            self.hard_lines = self
                .hard_lines
                .splice(index..index + 1, vec![line], 0, 0, &mut stats)
                .ok_or(BlockIdentityError::InvalidProjection)?;
        }
        super::super::work_statistics::record(|work| {
            work.projection_persistent_nodes_visited += stats.nodes_visited;
            work.projection_persistent_nodes_copied += stats.nodes_copied;
        });
        Ok(next_id)
    }

    /// Share only the rope when the bytes match. Subsequent splice verification
    /// can then check root identity without walking the text again.
    pub(in crate::document) fn try_reuse_text_tree(&mut self, previous: &Self) -> bool {
        if !self.text.content_eq(&previous.text) {
            return false;
        }
        self.text = previous.text.clone();
        true
    }

    /// Share unchanged text and preserve comment context when the hard lines also match.
    pub(crate) fn install_unchanged_text_storage(
        &mut self,
        previous: &Self,
    ) -> Result<(), FormattedTextError> {
        if !self.try_reuse_text_tree(previous) {
            return Err(FormattedTextError::ResultTextMismatch);
        }
        if self.hard_lines == previous.hard_lines {
            self.comment_context_cache = super::super::comment_context::prefix_cache(
                &previous.comment_context_cache,
                usize::MAX,
            );
        }
        Ok(())
    }

    /// Rich adapters supply an independent paragraph partition after seeding
    /// their explicit hard-line records. Literal source newline characters in
    /// other adapters are never reinterpreted by this operation.
    pub(crate) fn install_paragraph_partition(&mut self, paragraphs: Vec<Block>) {
        self.try_install_paragraph_partition(paragraphs)
            .expect("rich projectors emit a valid paragraph partition");
    }

    /// Installs a partition derived from an earlier projection, which is only
    /// a candidate until it is validated against this projection's text.
    pub(crate) fn try_install_paragraph_partition(
        &mut self,
        paragraphs: Vec<Block>,
    ) -> Result<(), BlockIdentityError> {
        validate_block_partition(&self.text, &paragraphs)?;
        self.blocks = OrderedRangeStore::new(paragraphs);
        Ok(())
    }

    pub(crate) fn install_hard_line_partition(&mut self, ranges: Vec<Range<usize>>) {
        self.comment_context_cache = super::super::comment_context::fresh_cache();
        let line_blocks = blocks_for_hard_line_ranges(&ranges);
        self.hard_lines = OrderedRangeStore::new(
            seed_hard_lines_from_current_blocks(&line_blocks, &self.text)
                .expect("regional rich edits preserve a valid hard-line partition"),
        );
    }

    pub(super) fn rebuild_hard_lines_from_blocks(
        &mut self,
        previous: Option<&Self>,
    ) -> Result<(), BlockIdentityError> {
        let blocks = self.blocks.to_vec();
        let hard_lines = seed_hard_lines_from_current_blocks(&blocks, &self.text)?;
        self.hard_lines = OrderedRangeStore::new(hard_lines);
        if let Some(previous) = previous {
            self.hard_lines.reuse_equal_chunks(&previous.hard_lines);
        }
        Ok(())
    }

    fn assign_initial_line_ids_in_multiline_blocks(
        &mut self,
        mut next_id: u64,
    ) -> Result<u64, BlockIdentityError> {
        let blocks = self.blocks.to_vec();
        let mut lines = self.hard_lines.to_vec();
        for line in &mut lines {
            if let Some(block) = blocks
                .get(blocks.partition_point(|block| block.range.start < line.range.start))
                .filter(|block| block.range.start == line.range.start)
            {
                line.id = block.id;
            } else {
                line.id = next_id;
                next_id = next_id
                    .checked_add(1)
                    .ok_or(BlockIdentityError::Exhausted)?;
            }
        }
        self.hard_lines = OrderedRangeStore::new(lines);
        Ok(next_id)
    }

    fn install_unchanged_hard_line_ids(
        &mut self,
        previous: &Self,
    ) -> Result<(), BlockIdentityError> {
        let mut lines = self.hard_lines.to_vec();
        let old_lines = previous.hard_lines.to_vec();
        if lines.len() != old_lines.len()
            || lines.iter().zip(&old_lines).any(|(new, old)| {
                new.range != old.range || new.separator_length != old.separator_length
            })
        {
            return Err(BlockIdentityError::InvalidProjection);
        }
        for (line, old) in lines.iter_mut().zip(old_lines) {
            line.id = old.id;
        }
        self.hard_lines = OrderedRangeStore::new(lines);
        self.hard_lines.reuse_equal_chunks(&previous.hard_lines);
        Ok(())
    }

    fn reconcile_hard_line_ids(
        &mut self,
        previous: &Self,
        edits: &[TextEdit],
        mut next_id: u64,
    ) -> Result<u64, BlockIdentityError> {
        if self.blocks.len() == self.hard_lines.len()
            && previous.blocks.len() == previous.hard_lines.len()
        {
            self.rebuild_hard_lines_from_blocks(Some(previous))?;
            return Ok(next_id);
        }
        let old_lines = previous.hard_lines.to_vec();
        let mut lines = self.hard_lines.to_vec();
        let mut line_blocks = blocks_for_hard_line_ranges(
            &lines
                .iter()
                .map(|line| line.range.clone())
                .collect::<Vec<_>>(),
        );
        let mappings = build_edit_mappings(previous.text_len(), self.text_len(), edits)?;
        for old in &old_lines {
            let block = Block::new(
                old.id,
                old.range.clone(),
                BlockKind::Paragraph,
                "Paragraph".into(),
                None,
            );
            let target =
                if let Some(witness) = block_identity_witness(&previous.text, &block, &mappings)? {
                    let mapped = map_surviving_byte(witness, &mappings)?;
                    block_index_for_witness(
                        &self.text,
                        &line_blocks,
                        mapped,
                        witness_side(&previous.text, &block, witness),
                    )?
                } else if let Some(mapped) =
                    deleted_empty_join_boundary(&previous.text, &block, &mappings)
                {
                    block_index_for_witness(
                        &self.text,
                        &line_blocks,
                        mapped,
                        BlockWitnessSide::PrecedingBreak,
                    )?
                } else if old_lines.len() == 1 {
                    0
                } else {
                    continue;
                };
            if line_blocks[target].id == 0 {
                line_blocks[target].id = old.id;
            }
        }
        next_id = allocate_unassigned_block_ids(&mut line_blocks, next_id)?;
        for (line, block) in lines.iter_mut().zip(line_blocks) {
            line.id = block.id;
        }
        self.hard_lines = OrderedRangeStore::new(lines);
        self.hard_lines.reuse_equal_chunks(&previous.hard_lines);
        Ok(next_id)
    }

    /// Assign identities to an initial projection. Zero is reserved for the
    /// projector's unpublished provisional blocks.
    pub(crate) fn assign_initial_block_ids(
        &mut self,
        next_id: u64,
    ) -> Result<u64, BlockIdentityError> {
        let mut blocks = self.blocks.to_vec();
        validate_block_partition(&self.text, &blocks)?;
        let next_id = allocate_unassigned_block_ids(&mut blocks, next_id)?;
        super::super::containers::reconcile(&mut blocks, &[], false);
        // Assigning identities leaves ranges intact. Reuse the validated
        // partition while we still have the blocks in hand.
        let shared_partition = blocks.len() == self.hard_lines.len();
        if shared_partition {
            self.hard_lines =
                OrderedRangeStore::new(hard_lines_from_validated_blocks(&blocks, self.text_len()));
        }
        self.blocks = OrderedRangeStore::new(blocks);
        let next_id = self.install_table_ids(next_id, None, &[])?;
        if shared_partition {
            Ok(next_id)
        } else {
            self.assign_initial_line_ids_in_multiline_blocks(next_id)
        }
    }

    /// Preserve every logical block identity when a fully verified
    /// reprojection has byte-identical formatted text and block boundaries.
    /// Block kind is deliberately not part of identity: a source-backed
    /// structural line that changes semantic interpretation may retain its ID.
    pub(crate) fn install_unchanged_block_ids(
        &mut self,
        previous: &Self,
    ) -> Result<(), BlockIdentityError> {
        let mut blocks = self.blocks.to_vec();
        let previous_blocks = previous.blocks.to_vec();
        if !self.text.content_eq(&previous.text)
            || blocks.len() != previous_blocks.len()
            || blocks
                .iter()
                .zip(&previous_blocks)
                .any(|(candidate, old)| candidate.range != old.range)
        {
            return Err(BlockIdentityError::InvalidProjection);
        }
        for (candidate, old) in blocks.iter_mut().zip(&previous_blocks) {
            candidate.id = old.id;
            if candidate.direct_formatting != old.direct_formatting {
                candidate.direct_formatting = old.direct_formatting.clone();
            }
            if previous
                .style_sheet
                .configuration_deleted(&candidate.style, true)
            {
                candidate.style = previous.style_sheet.base_paragraph.clone();
            }
        }
        self.style_sheet = previous.style_sheet.clone();
        self.document_style = previous.document_style.clone();
        super::super::containers::reconcile(&mut blocks, &previous_blocks, false);
        self.blocks = OrderedRangeStore::new(blocks);
        self.blocks.reuse_equal_chunks(&previous.blocks);
        self.install_table_ids(u64::MAX, Some(previous), &[])?;
        self.install_unchanged_hard_line_ids(previous)?;
        self.inline_images
            .reuse_equal_chunks(&previous.inline_images);
        self.inline_references
            .reuse_equal_chunks(&previous.inline_references);
        self.styles.reuse_equal_chunks(&previous.styles);
        Ok(())
    }

    /// Reconcile provisional block IDs after the candidate has been fully
    /// parsed and semantically verified. The exact position map establishes
    /// the snapshot transition; edit ranges decide which source-backed line
    /// structure survived. Surviving content is preferred as the witness; if
    /// none remains, a non-final block uses its following hard break and the
    /// final block uses its preceding break. This retains identity across
    /// complete content replacement while allowing a whole-line deletion to
    /// retire the deleted ID. An insertion at a block start leaves the old ID
    /// with the original content, a join gives a collision to the first
    /// surviving block in document order, and a split copies sparse direct
    /// declarations to each child without replacing projector-derived named
    /// styles. Parsing itself is still a full reprojection.
    pub(crate) fn install_reconciled_block_ids(
        &mut self,
        previous: &Self,
        edits: &[TextEdit],
        position_map: &PositionMap,
        next_id: u64,
        source_patches: &[super::super::SourcePatch],
    ) -> Result<u64, BlockIdentityError> {
        if position_map.domain() != PositionDomain::FormattedText
            || position_map.source_revision() != previous.revision
            || position_map.target_revision() != self.revision
            || position_map.source_len() != previous.text_len()
            || position_map.target_len() != self.text_len()
        {
            return Err(BlockIdentityError::InvalidProjection);
        }
        let previous_blocks = previous.blocks.to_vec();
        let mut blocks = self.blocks.to_vec();
        validate_block_partition(&previous.text, &previous_blocks)?;
        validate_block_partition(&self.text, &blocks)?;
        if next_id == 0
            || previous_blocks
                .iter()
                .any(|block| block.id == 0 || block.id >= next_id)
        {
            return Err(BlockIdentityError::InvalidProjection);
        }

        let edit_mappings = build_edit_mappings(previous.text_len(), self.text_len(), edits)?;
        for block in &mut blocks {
            block.id = 0;
        }

        for old in &previous_blocks {
            inherit_split_direct_assignments(&self.text, &mut blocks, old, &edit_mappings)?;
            let witness = block_identity_witness(&previous.text, old, &edit_mappings)?;
            let target = if let Some(old_offset) = witness {
                let mapped_offset = map_surviving_byte(old_offset, &edit_mappings)?;
                let side = witness_side(&previous.text, old, old_offset);
                block_index_for_witness(&self.text, &blocks, mapped_offset, side)?
            } else if let Some(mapped_break) =
                deleted_empty_join_boundary(&previous.text, old, &edit_mappings)
            {
                // Removing the separator after an empty block is still a
                // join. Preserve the first block's ID even though that block
                // has no content byte to serve as a witness.
                block_index_for_witness(
                    &self.text,
                    &blocks,
                    mapped_break,
                    BlockWitnessSide::PrecedingBreak,
                )?
            } else if previous_blocks.len() == 1 {
                // The document's sole structural block survives a complete
                // content replacement or deletion even though no old byte can
                // witness it. If it was split, it remains the first block.
                0
            } else {
                continue;
            };
            if blocks[target].id == 0 {
                // Multiple surviving blocks can map into one block after a
                // join. Iteration is in document order, so the first ID wins.
                let target = &mut blocks[target];
                target.id = old.id;
                if target.direct_formatting != old.direct_formatting {
                    target.direct_formatting = old.direct_formatting.clone();
                }
            }
        }

        self.style_sheet = previous.style_sheet.clone();
        self.document_style = previous.document_style.clone();
        for block in &mut blocks {
            if self.style_sheet.configuration_deleted(&block.style, true) {
                block.style = self.style_sheet.base_paragraph.clone();
            }
        }
        let next_id = allocate_unassigned_block_ids(&mut blocks, next_id)?;
        super::super::containers::reconcile(&mut blocks, &previous_blocks, false);
        self.blocks = OrderedRangeStore::new(blocks);
        self.blocks.reuse_equal_chunks(&previous.blocks);
        let next_id = self.install_table_ids(next_id, Some(previous), source_patches)?;
        let next_id = self.reconcile_hard_line_ids(previous, edits, next_id)?;
        self.inline_images
            .reuse_equal_chunks(&previous.inline_images);
        self.inline_references
            .reuse_equal_chunks(&previous.inline_references);
        self.styles.reuse_equal_chunks(&previous.styles);
        Ok(next_id)
    }

    /// Install move-aware block identities after a verified source-backed
    /// hard-line transfer. The initial adapters publish exactly one block per
    /// hard line; refusing any other shape keeps this temporary contract
    /// explicit until nested/multi-line block transfer is modeled directly.
    pub(crate) fn install_reconciled_format_block_ids(
        &mut self,
        _format: Format,
        previous: &Self,
        edits: &[TextEdit],
        position_map: &PositionMap,
        next_id: u64,
        source_patches: &[super::super::SourcePatch],
    ) -> Result<u64, BlockIdentityError> {
        self.install_reconciled_block_ids(previous, edits, position_map, next_id, source_patches)
    }

    /// Reprojection may replace the format's complete style interpretation.
    /// Preserve newly parsed properties while recovering logical identities.
    pub(crate) fn install_reconciled_source_block_ids(
        &mut self,
        previous: &Self,
        edits: &[TextEdit],
        position_map: &PositionMap,
        next_id: u64,
        source_patches: &[super::super::SourcePatch],
    ) -> Result<u64, BlockIdentityError> {
        let parsed_blocks = self.blocks.to_vec();
        let parsed_sheet = self.style_sheet.clone();
        let parsed_document = self.document_style.clone();
        let next_id = self.install_reconciled_block_ids(
            previous,
            edits,
            position_map,
            next_id,
            source_patches,
        )?;
        let mut blocks = self.blocks.to_vec();
        for (block, parsed) in blocks.iter_mut().zip(parsed_blocks) {
            if block.direct_formatting != parsed.direct_formatting {
                block.direct_formatting = parsed.direct_formatting.clone();
            }
            if previous
                .style_sheet
                .configuration_deleted(&block.style, true)
            {
                block.style = previous.style_sheet.base_paragraph.clone();
            }
        }
        self.blocks = OrderedRangeStore::new(blocks);
        self.style_sheet = parsed_sheet;
        Arc::make_mut(&mut self.style_sheet).retain_configuration_deletions(&previous.style_sheet);
        self.document_style = parsed_document;
        self.document_style.direct_canvas = previous.document_style.direct_canvas.clone();
        self.document_style.direct_default_character =
            previous.document_style.direct_default_character.clone();
        Ok(next_id)
    }

    pub(crate) fn install_transferred_block_ids(
        &mut self,
        previous: &Self,
        origins: &[TransferredLineOrigin],
        next_id: u64,
    ) -> Result<u64, BlockIdentityError> {
        let previous_blocks = previous.blocks.to_vec();
        let mut blocks = self.blocks.to_vec();
        if self.hard_lines.len() == origins.len()
            && (previous_blocks.len() != previous.hard_lines.len()
                || blocks.len() != self.hard_lines.len())
        {
            validate_block_partition(&previous.text, &previous_blocks)?;
            validate_block_partition(&self.text, &blocks)?;
            let old_lines = previous.hard_lines.to_vec();
            if next_id == 0
                || old_lines
                    .iter()
                    .any(|line| line.id == 0 || line.id >= next_id)
            {
                return Err(BlockIdentityError::InvalidProjection);
            }
            let mut next_id = next_id;
            let mut lines = self.hard_lines.to_vec();
            for (line, origin) in lines.iter_mut().zip(origins) {
                line.id = match origin {
                    TransferredLineOrigin::Existing(index) => {
                        old_lines
                            .get(*index)
                            .ok_or(BlockIdentityError::InvalidProjection)?
                            .id
                    }
                    TransferredLineOrigin::Copied(index) => {
                        if old_lines.get(*index).is_none() {
                            return Err(BlockIdentityError::InvalidProjection);
                        }
                        let id = next_id;
                        next_id = next_id
                            .checked_add(1)
                            .ok_or(BlockIdentityError::Exhausted)?;
                        id
                    }
                };
            }
            for block in &mut blocks {
                let first = lines.partition_point(|line| line.range.start < block.range.start);
                let line = lines
                    .get(first)
                    .filter(|line| line.range.start == block.range.start)
                    .ok_or(BlockIdentityError::InvalidProjection)?;
                let source_index = match origins[first] {
                    TransferredLineOrigin::Existing(index)
                    | TransferredLineOrigin::Copied(index) => index,
                };
                let source_line = &old_lines[source_index];
                let source_index = previous_blocks
                    .partition_point(|block| block.range.start <= source_line.range.start)
                    .saturating_sub(1);
                let source = previous_blocks
                    .get(source_index)
                    .filter(|block| {
                        block.range.start <= source_line.range.start
                            && source_line.range.end <= block.range.end
                    })
                    .ok_or(BlockIdentityError::InvalidProjection)?;
                block.id = line.id;
                block.direct_formatting = source.direct_formatting.clone();
            }
            self.style_sheet = previous.style_sheet.clone();
            self.document_style = previous.document_style.clone();
            self.blocks = OrderedRangeStore::new(blocks);
            self.blocks.reuse_equal_chunks(&previous.blocks);
            self.hard_lines = OrderedRangeStore::new(lines);
            self.hard_lines.reuse_equal_chunks(&previous.hard_lines);
            let next_id = self.install_table_ids(next_id, Some(previous), &[])?;
            self.rebuild_table_presentation_lines();
            self.inline_images
                .reuse_equal_chunks(&previous.inline_images);
            self.inline_references
                .reuse_equal_chunks(&previous.inline_references);
            self.styles.reuse_equal_chunks(&previous.styles);
            return Ok(next_id);
        }
        if previous_blocks.len() != previous.hard_lines.len()
            || blocks.len() != self.hard_lines.len()
            || blocks.len() != origins.len()
        {
            return Err(BlockIdentityError::InvalidProjection);
        }
        validate_block_partition(&previous.text, &previous_blocks)?;
        validate_block_partition(&self.text, &blocks)?;
        if next_id == 0
            || previous_blocks
                .iter()
                .any(|block| block.id == 0 || block.id >= next_id)
        {
            return Err(BlockIdentityError::InvalidProjection);
        }

        for (candidate, origin) in blocks.iter_mut().zip(origins) {
            let source_index = match origin {
                TransferredLineOrigin::Existing(index) | TransferredLineOrigin::Copied(index) => {
                    *index
                }
            };
            let source = previous_blocks
                .get(source_index)
                .ok_or(BlockIdentityError::InvalidProjection)?;
            candidate.direct_formatting = source.direct_formatting.clone();
            candidate.id = match origin {
                TransferredLineOrigin::Existing(_) => source.id,
                TransferredLineOrigin::Copied(_) => 0,
            };
        }

        self.style_sheet = previous.style_sheet.clone();
        self.document_style = previous.document_style.clone();
        let next_id = allocate_unassigned_block_ids(&mut blocks, next_id)?;
        self.blocks = OrderedRangeStore::new(blocks);
        self.blocks.reuse_equal_chunks(&previous.blocks);
        self.rebuild_hard_lines_from_blocks(Some(previous))?;
        let next_id = self.install_table_ids(next_id, Some(previous), &[])?;
        self.rebuild_table_presentation_lines();
        self.inline_images
            .reuse_equal_chunks(&previous.inline_images);
        self.inline_references
            .reuse_equal_chunks(&previous.inline_references);
        self.styles.reuse_equal_chunks(&previous.styles);
        Ok(next_id)
    }
}
const FINGERPRINT_SEED: u64 = 0xcbf2_9ce4_8422_2325;

fn fingerprint_bytes(hash: u64, bytes: &[u8]) -> u64 {
    // FNV-1a is sufficient here: the stable block ID and byte length are also
    // checked, and this fingerprint is a stale-anchor guard rather than a
    // persistence or security digest.
    bytes.iter().fold(hash, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

pub(super) fn stable_text_fingerprint(text: &str) -> u64 {
    fingerprint_bytes(FINGERPRINT_SEED, text.as_bytes())
}

/// [`stable_text_fingerprint`] of a range of the tree, without copying it.
pub(super) fn stable_tree_fingerprint(tree: &FormattedTextTree, range: Range<usize>) -> u64 {
    let mut hash = FINGERPRINT_SEED;
    let mut at = range.start;
    while at < range.end {
        let chunk = tree.byte_chunk_at(at);
        if chunk.is_empty() {
            break;
        }
        let chunk = &chunk[..chunk.len().min(range.end - at)];
        hash = fingerprint_bytes(hash, chunk);
        at += chunk.len();
    }
    hash
}

/// Recent large-block fingerprints. Entries name the text snapshot they were
/// computed from, so projections of any revision may share the cache.
#[derive(Clone, Debug, Default)]
pub(super) struct BlockFingerprintCache(
    Arc<
        std::sync::Mutex<
            std::collections::VecDeque<(FormattedTextSnapshotIdentity, u64, Range<usize>, u64)>,
        >,
    >,
);

impl BlockFingerprintCache {
    const CAPACITY: usize = 8;

    pub(super) fn get(
        &self,
        text: &FormattedTextSnapshotIdentity,
        id: u64,
        range: &Range<usize>,
    ) -> Option<u64> {
        let entries = self.0.lock().ok()?;
        entries
            .iter()
            .find(|(cached, cached_id, cached_range, _)| {
                cached == text && *cached_id == id && cached_range == range
            })
            .map(|entry| entry.3)
    }

    pub(super) fn insert(
        &self,
        text: FormattedTextSnapshotIdentity,
        id: u64,
        range: Range<usize>,
        fingerprint: u64,
    ) {
        let Ok(mut entries) = self.0.lock() else {
            return;
        };
        if entries.len() == Self::CAPACITY {
            entries.pop_front();
        }
        entries.push_back((text, id, range, fingerprint));
    }
}

#[derive(Clone, Copy)]
enum BlockWitnessSide {
    Containing,
    PrecedingBreak,
    FollowingBreak,
}

#[derive(Clone, Debug)]
pub(super) struct EditMapping {
    pub(super) old: Range<usize>,
    pub(super) new: Range<usize>,
}

pub(super) fn allocate_unassigned_block_ids(
    blocks: &mut [Block],
    next_id: u64,
) -> Result<u64, BlockIdentityError> {
    if next_id == 0 {
        return Err(BlockIdentityError::InvalidProjection);
    }
    let needed = blocks.iter().filter(|block| block.id == 0).count();
    let needed = u64::try_from(needed).map_err(|_| BlockIdentityError::Exhausted)?;
    let next_after = next_id
        .checked_add(needed)
        .ok_or(BlockIdentityError::Exhausted)?;
    let mut allocated = next_id;
    for block in blocks.iter_mut().filter(|block| block.id == 0) {
        block.id = allocated;
        allocated = allocated
            .checked_add(1)
            .ok_or(BlockIdentityError::Exhausted)?;
    }
    debug_assert_eq!(allocated, next_after);
    Ok(next_after)
}

/// Transitional seed used by the two current adapters, whose paragraph and
/// hard-line partitions coincide. The persistent hard-line index itself does
/// not depend on this equivalence; adapters with nested or multiline blocks
/// must provide their own explicit hard-line records.
pub(super) fn seed_hard_lines_from_current_blocks(
    blocks: &[Block],
    text: &(impl PartitionText + ?Sized),
) -> Result<Vec<HardLine>, BlockIdentityError> {
    validate_block_partition(text, blocks)?;
    Ok(hard_lines_from_validated_blocks(blocks, text.len()))
}

fn hard_lines_from_validated_blocks(blocks: &[Block], text_len: usize) -> Vec<HardLine> {
    blocks
        .iter()
        .map(|block| HardLine {
            id: block.id,
            range: block.range.clone(),
            separator_length: usize::from(block.range.end < text_len),
        })
        .collect()
}

/// Byte-level reads that block partitions need, from either a construction
/// string or a published text tree, so validation never flattens a snapshot.
pub(super) trait PartitionText {
    fn len(&self) -> usize;
    /// Bytes from `offset` to the end of its chunk, empty at or past EOF.
    fn byte_chunk_at(&self, offset: usize) -> &[u8];

    fn byte_at(&self, offset: usize) -> Option<u8> {
        self.byte_chunk_at(offset).first().copied()
    }
}

impl PartitionText for str {
    fn len(&self) -> usize {
        str::len(self)
    }

    fn byte_chunk_at(&self, offset: usize) -> &[u8] {
        self.as_bytes().get(offset..).unwrap_or_default()
    }
}

impl PartitionText for FormattedTextTree {
    fn len(&self) -> usize {
        self.byte_len()
    }

    fn byte_chunk_at(&self, offset: usize) -> &[u8] {
        FormattedTextTree::byte_chunk_at(self, offset)
    }
}

/// Whether a replacement's formatted range contains U+000A, reading only the
/// tree leaves it covers.
fn contains_newline(text: &FormattedTextTree, range: Range<usize>) -> bool {
    let mut at = range.start;
    while at < range.end.min(text.byte_len()) {
        let chunk = text.byte_chunk_at(at);
        let length = chunk.len().min(range.end - at);
        if length == 0 {
            return false;
        }
        if chunk[..length].contains(&b'\n') {
            return true;
        }
        at += length;
    }
    false
}

pub(super) fn validate_block_partition(
    text: &(impl PartitionText + ?Sized),
    blocks: &[Block],
) -> Result<(), BlockIdentityError> {
    if blocks.is_empty() {
        return Err(BlockIdentityError::InvalidProjection);
    }
    // Each boundary is at a text edge or immediately beside an ASCII LF,
    // which proves UTF-8 alignment. Separators advance monotonically, so
    // many short blocks in one leaf need just one tree descent.
    let mut chunk_start = 0;
    let mut chunk = &[][..];
    let mut expected_start = 0;
    for (index, block) in blocks.iter().enumerate() {
        if block.range.start != expected_start
            || block.range.start > block.range.end
            || block.range.end > text.len()
        {
            return Err(BlockIdentityError::InvalidProjection);
        }
        if block.range.end == text.len() {
            if index + 1 != blocks.len() {
                return Err(BlockIdentityError::InvalidProjection);
            }
            expected_start = block.range.end;
        } else {
            if block.range.end - chunk_start >= chunk.len() {
                chunk_start = block.range.end;
                chunk = text.byte_chunk_at(chunk_start);
            }
            if chunk.get(block.range.end - chunk_start) != Some(&b'\n') {
                return Err(BlockIdentityError::InvalidProjection);
            }
            expected_start = block
                .range
                .end
                .checked_add(1)
                .ok_or(BlockIdentityError::InvalidProjection)?;
        }
    }
    if expected_start != text.len() {
        return Err(BlockIdentityError::InvalidProjection);
    }
    Ok(())
}

pub(super) fn build_edit_mappings(
    old_len: usize,
    new_len: usize,
    edits: &[TextEdit],
) -> Result<Vec<EditMapping>, BlockIdentityError> {
    let mut mappings = Vec::with_capacity(edits.len());
    let mut old_cursor: usize = 0;
    let mut new_cursor: usize = 0;
    for edit in edits {
        if edit.range.start < old_cursor
            || edit.range.start > edit.range.end
            || edit.range.end > old_len
        {
            return Err(BlockIdentityError::InvalidProjection);
        }
        let unchanged = edit
            .range
            .start
            .checked_sub(old_cursor)
            .ok_or(BlockIdentityError::InvalidProjection)?;
        new_cursor = new_cursor
            .checked_add(unchanged)
            .ok_or(BlockIdentityError::InvalidProjection)?;
        let new_start = new_cursor;
        new_cursor = new_cursor
            .checked_add(edit.replacement.len())
            .ok_or(BlockIdentityError::InvalidProjection)?;
        mappings.push(EditMapping {
            old: edit.range.clone(),
            new: new_start..new_cursor,
        });
        old_cursor = edit.range.end;
    }
    new_cursor = new_cursor
        .checked_add(
            old_len
                .checked_sub(old_cursor)
                .ok_or(BlockIdentityError::InvalidProjection)?,
        )
        .ok_or(BlockIdentityError::InvalidProjection)?;
    if new_cursor != new_len {
        return Err(BlockIdentityError::InvalidProjection);
    }
    Ok(mappings)
}

/// Carry sparse direct declarations to every child created by splitting one
/// old paragraph. Named styles remain projector-owned because a child may have
/// distinct source-derived semantics (for example, Markdown Heading followed
/// by Paragraph).
fn inherit_split_direct_assignments(
    new_text: &FormattedTextTree,
    new_blocks: &mut [Block],
    old: &Block,
    edits: &[EditMapping],
) -> Result<(), BlockIdentityError> {
    if old.direct_paragraph == BlockProperties::default()
        && old.direct_default_character == CharacterProperties::default()
    {
        return Ok(());
    }
    let first = edits.partition_point(|edit| edit.old.end < old.range.start);
    let last = edits.partition_point(|edit| edit.old.start <= old.range.end);
    let local_edits = &edits[first..last];
    let split_inside_old = local_edits.iter().any(|edit| {
        old.range.start <= edit.old.start
            && edit.old.end <= old.range.end
            && contains_newline(new_text, edit.new.clone())
    });
    if !split_inside_old {
        return Ok(());
    }

    // An edit crossing a paragraph boundary does not have one unambiguous
    // parent assignment. The normal retained-ID rule still handles the
    // surviving block; only a self-contained split fans declarations out.
    if local_edits.iter().any(|edit| {
        (edit.old.start < old.range.start && old.range.start < edit.old.end)
            || (edit.old.start < old.range.end && old.range.end < edit.old.end)
    }) {
        return Ok(());
    }

    let mapped_start = map_old_boundary_before(old.range.start, edits)?;
    let mut mapped_end = map_old_boundary_before(old.range.end, edits)?;
    for edit in local_edits
        .iter()
        .filter(|edit| edit.old.is_empty() && edit.old.start == old.range.end)
    {
        mapped_end = mapped_end.max(edit.new.end);
    }
    if mapped_start > mapped_end || mapped_end > new_text.byte_len() {
        return Err(BlockIdentityError::InvalidProjection);
    }

    let first = new_blocks.partition_point(|candidate| candidate.range.start < mapped_start);
    let last = new_blocks.partition_point(|candidate| candidate.range.start <= mapped_end);
    for candidate in new_blocks[first..last]
        .iter_mut()
        .filter(|candidate| candidate.range.end <= mapped_end)
    {
        candidate.direct_formatting = old.direct_formatting.clone();
    }
    Ok(())
}

pub(super) fn map_old_boundary_before(
    old_offset: usize,
    edits: &[EditMapping],
) -> Result<usize, BlockIdentityError> {
    let index = edits.partition_point(|edit| edit.old.end < old_offset);
    if let Some(edit) = edits.get(index).filter(|edit| edit.old.start <= old_offset) {
        if old_offset == edit.old.start {
            return Ok(edit.new.start);
        }
        if old_offset == edit.old.end {
            return Ok(edit.new.end);
        }
        return Err(BlockIdentityError::InvalidProjection);
    }
    match index.checked_sub(1).and_then(|index| edits.get(index)) {
        Some(edit) => edit
            .new
            .end
            .checked_add(
                old_offset
                    .checked_sub(edit.old.end)
                    .ok_or(BlockIdentityError::InvalidProjection)?,
            )
            .ok_or(BlockIdentityError::InvalidProjection),
        None => Ok(old_offset),
    }
}

fn block_identity_witness(
    text: &FormattedTextTree,
    block: &Block,
    edits: &[EditMapping],
) -> Result<Option<usize>, BlockIdentityError> {
    if let Some(content) = first_surviving_byte(&block.range, edits) {
        return Ok(Some(content));
    }
    let delimiter = if text.byte_at(block.range.end) == Some(b'\n') {
        block.range.end
            ..block
                .range
                .end
                .checked_add(1)
                .ok_or(BlockIdentityError::InvalidProjection)?
    } else if block.range.start > 0 && text.byte_at(block.range.start - 1) == Some(b'\n') {
        block.range.start - 1..block.range.start
    } else {
        block.range.start..block.range.start
    };
    Ok(first_surviving_byte(&delimiter, edits))
}

pub(super) fn first_surviving_byte(extent: &Range<usize>, edits: &[EditMapping]) -> Option<usize> {
    if extent.is_empty() {
        return None;
    }
    let mut cursor = extent.start;
    let first = edits.partition_point(|edit| edit.old.end <= cursor);
    for edit in &edits[first..] {
        if edit.old.start >= extent.end {
            break;
        }
        if edit.old.is_empty() || edit.old.end <= cursor {
            continue;
        }
        if edit.old.start > cursor {
            return Some(cursor);
        }
        cursor = cursor.max(edit.old.end);
        if cursor >= extent.end {
            return None;
        }
    }
    Some(cursor)
}

fn deleted_empty_join_boundary(
    text: &FormattedTextTree,
    block: &Block,
    edits: &[EditMapping],
) -> Option<usize> {
    if !block.range.is_empty() || text.byte_at(block.range.end) != Some(b'\n') {
        return None;
    }
    edits
        .iter()
        .find(|edit| {
            !edit.old.is_empty()
                && edit.old.start <= block.range.end
                && block.range.end < edit.old.end
        })
        .map(|edit| edit.new.start)
}

pub(super) fn map_surviving_byte(
    old_offset: usize,
    edits: &[EditMapping],
) -> Result<usize, BlockIdentityError> {
    let completed = edits.partition_point(|edit| edit.old.end <= old_offset);
    let Some(edit) = completed.checked_sub(1).and_then(|index| edits.get(index)) else {
        return Ok(old_offset);
    };
    edit.new
        .end
        .checked_add(
            old_offset
                .checked_sub(edit.old.end)
                .ok_or(BlockIdentityError::InvalidProjection)?,
        )
        .ok_or(BlockIdentityError::InvalidProjection)
}

fn witness_side(text: &FormattedTextTree, block: &Block, offset: usize) -> BlockWitnessSide {
    if offset == block.range.end && text.byte_at(offset) == Some(b'\n') {
        BlockWitnessSide::PrecedingBreak
    } else if offset
        .checked_add(1)
        .is_some_and(|after| after == block.range.start)
        && text.byte_at(offset) == Some(b'\n')
    {
        BlockWitnessSide::FollowingBreak
    } else {
        BlockWitnessSide::Containing
    }
}

fn block_index_for_witness(
    text: &FormattedTextTree,
    blocks: &[Block],
    mapped_offset: usize,
    side: BlockWitnessSide,
) -> Result<usize, BlockIdentityError> {
    let probe = match side {
        BlockWitnessSide::Containing | BlockWitnessSide::PrecedingBreak => mapped_offset,
        BlockWitnessSide::FollowingBreak => mapped_offset
            .checked_add(1)
            .ok_or(BlockIdentityError::InvalidProjection)?,
    };
    if probe > text.byte_len() {
        return Err(BlockIdentityError::InvalidProjection);
    }
    blocks
        .partition_point(|block| block.range.start <= probe)
        .checked_sub(1)
        .ok_or(BlockIdentityError::InvalidProjection)
}

pub(super) fn unique_candidate(
    source_offset: usize,
    candidates: &[usize],
) -> Result<Option<usize>, SourceToTextError> {
    match candidates {
        [] => Ok(None),
        [candidate] => Ok(Some(*candidate)),
        _ => Err(SourceToTextError::AmbiguousBoundary {
            source_offset,
            candidates: candidates.to_vec(),
        }),
    }
}
