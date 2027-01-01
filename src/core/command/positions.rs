//! Capture, rebase and restore view positions across document revisions.
use super::*;

impl CommandInterpreter {
    pub(super) fn rebase_insert_source_positions(
        &mut self,
        map: &PositionMap,
    ) -> Result<bool, PositionError> {
        let Some(session) = self.insert_session.as_mut() else {
            return Ok(true);
        };
        for (point, association) in [
            (&mut session.source_destination, Association::AfterInsertion),
            (&mut session.source_floor, Association::BeforeInsertion),
        ] {
            let Some(previous) = *point else {
                continue;
            };
            if previous.revision() == map.target_revision() {
                continue;
            }
            if previous.revision() != map.source_revision() {
                return Ok(false);
            }
            let Some(source_map) = map.source_position_map() else {
                return Ok(false);
            };
            let Some(next) = source_map
                .map_source_point(
                    previous,
                    association,
                    DeletionRecovery::PreferFollowingThenPreceding,
                )?
                .value()
                .copied()
            else {
                return Ok(false);
            };
            *point = Some(next);
        }
        Ok(true)
    }

    pub(super) fn retire_source_destination(&mut self) {
        if let Some(session) = self.insert_session.as_mut() {
            session.source_destination = None;
            session.source_floor = None;
        }
    }

    pub fn position_revision(&self) -> Option<Revision> {
        self.position_revision
    }

    pub(crate) fn capture_position_anchors(
        &self,
        document: &Document,
    ) -> Result<CommandPositionAnchors, DocumentError> {
        if let Some(revision) = self.position_revision {
            if revision != document.revision() {
                return Err(DocumentError::WrongSnapshot {
                    expected: document.revision(),
                    actual: revision,
                });
            }
        }
        let make = |offset, association, affinity| {
            let point = document.text_point(offset)?;
            document
                .text_anchor(
                    point,
                    association,
                    affinity,
                    DeletionRecovery::PreferFollowingThenPreceding,
                )
                .map_err(command_position_document_error)
        };
        let (cursor_association, visual_anchor_association) = self
            .visual_anchor
            .map(|anchor| {
                if anchor <= self.cursor {
                    (Association::BeforeInsertion, Association::AfterInsertion)
                } else {
                    (Association::AfterInsertion, Association::BeforeInsertion)
                }
            })
            .unwrap_or((Association::AfterInsertion, Association::AfterInsertion));
        let active_visual_was_single_hard_line = self.mode == Mode::VisualCharacter
            && self.visual_anchor.is_some_and(|anchor| {
                let lines = document.hard_line_snapshot();
                lines.line_at_offset(anchor).map(|line| line.index())
                    == lines.line_at_offset(self.cursor).map(|line| line.index())
            });
        let marks = self.capture_mark_anchors(document)?;
        let jumps = self
            .jumps
            .iter()
            .map(|offset| {
                make(
                    *offset,
                    Association::AfterInsertion,
                    BoundaryAffinity::Downstream,
                )
            })
            .collect::<Result<_, _>>()?;
        let changes = self
            .changes
            .iter()
            .map(|offset| {
                make(
                    *offset,
                    Association::AfterInsertion,
                    BoundaryAffinity::Downstream,
                )
            })
            .collect::<Result<_, _>>()?;
        let last_visual = self
            .last_visual
            .map(|memory| {
                let (anchor_association, active_association) = if memory.anchor <= memory.active {
                    (Association::AfterInsertion, Association::BeforeInsertion)
                } else {
                    (Association::BeforeInsertion, Association::AfterInsertion)
                };
                Ok((
                    make(
                        memory.anchor,
                        anchor_association,
                        BoundaryAffinity::Downstream,
                    )?,
                    make(
                        memory.active,
                        active_association,
                        BoundaryAffinity::Downstream,
                    )?,
                ))
            })
            .transpose()?;
        let active_visual_block = if let Some(block) = self.active_visual_block {
            for anchor in [block.anchor, block.active] {
                if anchor.document() != document.id() {
                    return Err(DocumentError::WrongDocument);
                }
                if anchor.revision() != document.revision() {
                    return Err(DocumentError::WrongSnapshot {
                        expected: document.revision(),
                        actual: anchor.revision(),
                    });
                }
                document.text_point(anchor.offset())?;
            }
            Some((block.anchor, block.active))
        } else {
            None
        };
        let visual_block_memory = self
            .visual_block_memory()
            .map(|memory| {
                let block = memory
                    .block
                    .expect("Visual Block memory carries its visual geometry");
                let (anchor_association, active_association) = if memory.anchor <= memory.active {
                    (Association::AfterInsertion, Association::BeforeInsertion)
                } else {
                    (Association::BeforeInsertion, Association::AfterInsertion)
                };
                Ok((
                    make(memory.anchor, anchor_association, block.anchor_affinity)?,
                    make(memory.active, active_association, block.active_affinity)?,
                ))
            })
            .transpose()?;
        Ok(CommandPositionAnchors {
            revision: document.revision(),
            cursor: make(self.cursor, cursor_association, self.boundary_affinity)?,
            visual_anchor: self
                .visual_anchor
                .map(|offset| {
                    make(
                        offset,
                        visual_anchor_association,
                        BoundaryAffinity::Downstream,
                    )
                })
                .transpose()?,
            active_visual_was_single_hard_line,
            pointer_word_origin: self
                .pointer_word_origin
                .as_ref()
                .map(|range| {
                    Ok((
                        make(
                            range.start,
                            Association::AfterInsertion,
                            BoundaryAffinity::Downstream,
                        )?,
                        make(
                            range.end,
                            Association::BeforeInsertion,
                            BoundaryAffinity::Upstream,
                        )?,
                    ))
                })
                .transpose()?,
            pointer_character_origin: self
                .pointer_character_origin
                .as_ref()
                .map(|range| {
                    Ok((
                        make(
                            range.start,
                            Association::AfterInsertion,
                            BoundaryAffinity::Downstream,
                        )?,
                        make(
                            range.end,
                            Association::BeforeInsertion,
                            BoundaryAffinity::Upstream,
                        )?,
                    ))
                })
                .transpose()?,
            marks,
            jumps,
            changes,
            last_visual,
            visual_block_memory,
            active_visual_block,
            insert_unit_floor: self
                .insert_session
                .as_ref()
                .map(|session| {
                    make(
                        session.unit_floor,
                        Association::AfterInsertion,
                        BoundaryAffinity::Downstream,
                    )
                })
                .transpose()?,
        })
    }

    /// Capture a format-change caret with the text on its chosen side. A
    /// Markdown view switch exposes or hides wrappers; it does not type those wrappers
    /// at the caret. An upstream insertion caret therefore stays before new
    /// closing syntax. Ordinary editing keeps its AfterInsertion association.
    pub(crate) fn capture_format_position_anchors(
        &self,
        document: &Document,
    ) -> Result<CommandPositionAnchors, DocumentError> {
        let mut anchors = self.capture_position_anchors(document)?;
        if matches!(self.mode, Mode::Insert | Mode::Replace)
            && self.boundary_affinity == BoundaryAffinity::Upstream
        {
            anchors.cursor = document
                .text_anchor(
                    document.text_point(self.cursor)?,
                    Association::BeforeInsertion,
                    BoundaryAffinity::Upstream,
                    DeletionRecovery::PreferPrecedingThenFollowing,
                )
                .map_err(command_position_document_error)?;
        }
        Ok(anchors)
    }

    /// Install a prepared set of anchors through one checked revision map.
    /// Every result is resolved before any controller field is published.
    pub(crate) fn apply_position_map(
        &mut self,
        anchors: &CommandPositionAnchors,
        map: &PositionMap,
    ) -> Result<bool, PositionError> {
        if anchors.revision != map.source_revision()
            || self
                .position_revision
                .is_some_and(|revision| revision != anchors.revision)
        {
            return Ok(false);
        }
        let mut next = self.clone();
        let Some(cursor) = mapped_anchor(map, anchors.cursor)? else {
            return Ok(false);
        };
        next.cursor = cursor;
        next.pointer_word_origin = match anchors.pointer_word_origin {
            Some((start, end)) => match (mapped_anchor(map, start)?, mapped_anchor(map, end)?) {
                (Some(start), Some(end)) if start <= end => Some(start..end),
                _ => None,
            },
            None => None,
        };
        next.pointer_character_origin = match anchors.pointer_character_origin {
            Some((start, end)) => match (mapped_anchor(map, start)?, mapped_anchor(map, end)?) {
                (Some(start), Some(end)) if start <= end => Some(start..end),
                _ => None,
            },
            None => None,
        };
        next.visual_anchor = match anchors.visual_anchor {
            Some(anchor) => {
                let Some(offset) = mapped_anchor(map, anchor)? else {
                    return Ok(false);
                };
                Some(offset)
            }
            None => None,
        };
        let mut marks = BTreeMap::new();
        for (name, anchor) in &anchors.marks {
            let Some(offset) = mapped_anchor(map, *anchor)? else {
                return Ok(false);
            };
            marks.insert(*name, offset);
        }
        next.marks = marks;
        next.previous_jump_anchor = None;
        let mut jumps = Vec::with_capacity(anchors.jumps.len());
        for anchor in &anchors.jumps {
            let Some(offset) = mapped_anchor(map, *anchor)? else {
                return Ok(false);
            };
            jumps.push(offset);
        }
        next.jumps = jumps;
        next.jumps_revision = Some(map.target_revision());
        let mut changes = Vec::with_capacity(anchors.changes.len());
        for anchor in &anchors.changes {
            let Some(offset) = mapped_anchor(map, *anchor)? else {
                return Ok(false);
            };
            changes.push(offset);
        }
        next.changes = changes;
        next.last_visual = match anchors.last_visual {
            Some((anchor, active)) => {
                let (Some(anchor), Some(active)) =
                    (mapped_anchor(map, anchor)?, mapped_anchor(map, active)?)
                else {
                    return Ok(false);
                };
                next.last_visual.map(|mut memory| {
                    memory.anchor = anchor;
                    memory.active = active;
                    memory
                })
            }
            None => None,
        };
        if let (Some(session), Some(anchor)) =
            (next.insert_session.as_mut(), anchors.insert_unit_floor)
        {
            let Some(offset) = mapped_anchor(map, anchor)? else {
                return Ok(false);
            };
            session.unit_floor = offset;
        }
        if next.mode == Mode::VisualBlock {
            let geometry = next.visual_block_memory().and_then(|memory| memory.block);
            match (anchors.active_visual_block, geometry) {
                (Some((anchor, active)), Some(geometry)) => {
                    let anchor = map_visual_block_anchor(map, VisualBlockEndpoint::Anchor, anchor)?;
                    let active = map_visual_block_anchor(map, VisualBlockEndpoint::Active, active)?;
                    match (anchor, active) {
                        (Ok(anchor), Ok(active)) => {
                            next.active_visual_block = Some(ActiveVisualBlock {
                                anchor,
                                active,
                                anchor_x: geometry.anchor_x,
                                active_x: geometry.active_x,
                            });
                            // Exact caret identities belong to the superseded
                            // layout. The coordinator reconstructs them after
                            // installing this view's target-revision layout.
                            next.visual_block = None;
                        }
                        (Err(error), _) | (_, Err(error)) => {
                            next.cancel_visual_block_rebind(error);
                        }
                    }
                }
                _ => next.cancel_visual_block_rebind(VisualBlockRebindError::EndpointNotInLayout {
                    endpoint: VisualBlockEndpoint::Anchor,
                    offset: next.cursor,
                    affinity: next.boundary_affinity,
                }),
            }
        }
        // A deferred block edit stores a whole revision-bound row plan, not
        // merely one anchor. An edit from another view invalidates that plan;
        // cancel it rather than trying to rebase only its endpoints.
        if next.visual_block_insert.is_some() {
            next.visual_block_insert = None;
            next.insert_session = None;
            next.mode = Mode::Normal;
            next.register_pending = false;
        }
        next.visual_position = None;
        next.desired_x = None;
        // Line undo is buffer-owned and source-backed. The invoking command
        // publishes its validated post-change slot to every view after this
        // position-map preparation, so an inactive view must not discard the
        // shared pre-publication value here.
        if !next.rebase_insert_source_positions(map)? {
            return Ok(false);
        }
        next.rebase_physical_cursor(map, anchors.cursor.association())?;
        let source_positions = next
            .insert_session
            .as_ref()
            .map(|session| (session.source_destination, session.source_floor));
        next.retire_typing_context();
        if let (Some(session), Some((destination, floor))) =
            (next.insert_session.as_mut(), source_positions)
        {
            session.source_destination = destination;
            session.source_floor = floor;
        }
        next.position_revision = Some(map.target_revision());
        *self = next;
        Ok(true)
    }

    /// Rebase persistent positions which an invoking command did not itself
    /// change while that command committed a document revision.
    ///
    /// Applying [`Self::apply_position_map`] to the invoking controller would
    /// be incorrect: it would replace the cursor and active selection chosen
    /// by the command with their pre-command locations. Marks, jump entries,
    /// and remembered Visual endpoints are different. They denote persistent
    /// document locations and still need to follow the committed edit. This
    /// method maps only values which remain byte-for-byte equal to their
    /// pre-command values. Newly assigned values are already expressed in the
    /// target revision and are left alone.
    ///
    /// Every selected anchor is resolved into a clone before anything is
    /// installed, so failure cannot partially rebase controller state.
    pub(crate) fn rebase_unchanged_persistent_positions(
        &mut self,
        document: &Document,
        before: &Self,
        anchors: &CommandPositionAnchors,
        map: &PositionMap,
        cursor_was_moved: bool,
    ) -> Result<bool, PositionError> {
        if anchors.revision != map.source_revision()
            || before
                .position_revision
                .is_some_and(|revision| revision != anchors.revision)
            || self
                .position_revision
                .is_some_and(|revision| revision != map.target_revision())
        {
            return Ok(false);
        }

        let mut next = self.clone();
        if !next.rebase_insert_source_positions(map)? {
            return Ok(false);
        }

        if !cursor_was_moved && self.cursor == before.cursor {
            let Some(mapped) = mapped_anchor(map, anchors.cursor)? else {
                return Ok(false);
            };
            next.cursor = mapped;
            next.boundary_affinity = anchors.cursor.affinity();
        }
        next.rebase_physical_cursor(map, anchors.cursor.association())?;

        if let (Some(previous), Some(current), Some(anchor)) = (
            before.insert_session.as_ref(),
            next.insert_session.as_mut(),
            anchors.insert_unit_floor,
        ) {
            if current.unit_floor == previous.unit_floor
                && document.text_point(current.unit_floor).is_err()
            {
                let Some(mapped) = mapped_anchor(map, anchor)? else {
                    return Ok(false);
                };
                current.unit_floor = mapped;
            }
        }

        if self.visual_anchor == before.visual_anchor {
            next.visual_anchor = match anchors.visual_anchor {
                Some(anchor) => {
                    let Some(mapped) = mapped_anchor(map, anchor)? else {
                        return Ok(false);
                    };
                    Some(mapped)
                }
                None => None,
            };
        }

        if self.pointer_word_origin == before.pointer_word_origin {
            next.pointer_word_origin = match anchors.pointer_word_origin {
                Some((start, end)) => {
                    match (mapped_anchor(map, start)?, mapped_anchor(map, end)?) {
                        (Some(start), Some(end)) if start <= end => Some(start..end),
                        _ => None,
                    }
                }
                None => None,
            };
        }

        if self.pointer_character_origin == before.pointer_character_origin {
            next.pointer_character_origin = match anchors.pointer_character_origin {
                Some((start, end)) => {
                    match (mapped_anchor(map, start)?, mapped_anchor(map, end)?) {
                        (Some(start), Some(end)) if start <= end => Some(start..end),
                        _ => None,
                    }
                }
                None => None,
            };
        }

        if !next.rebase_unchanged_marks(before, &anchors.marks, map)? {
            return Ok(false);
        }

        // Jump-list operations only truncate a suffix, append entries, or
        // move the current index. Thus the equal prefix is exactly the set of
        // pre-command entries that survived this command unchanged.
        let unchanged_jump_prefix = before
            .jumps
            .iter()
            .zip(&self.jumps)
            .take_while(|(old, current)| old == current)
            .count();
        for (index, anchor) in anchors
            .jumps
            .iter()
            .take(if self.jumps_revision == Some(map.target_revision()) {
                0
            } else {
                unchanged_jump_prefix
            })
            .enumerate()
        {
            let Some(mapped) = mapped_anchor(map, *anchor)? else {
                return Ok(false);
            };
            next.jumps[index] = mapped;
        }
        next.jumps_revision = Some(map.target_revision());
        // Commands never edit the change list; the coordinator records the
        // committed change after every view has been rebased.
        if self.changes == before.changes {
            for (index, anchor) in anchors.changes.iter().enumerate() {
                let Some(mapped) = mapped_anchor(map, *anchor)? else {
                    return Ok(false);
                };
                next.changes[index] = mapped;
            }
        }

        if self.last_visual == before.last_visual {
            next.last_visual = match anchors.last_visual {
                Some((anchor, active)) => {
                    let (Some(anchor), Some(active)) =
                        (mapped_anchor(map, anchor)?, mapped_anchor(map, active)?)
                    else {
                        return Ok(false);
                    };
                    self.last_visual.map(|mut memory| {
                        memory.anchor = anchor;
                        memory.active = active;
                        memory
                    })
                }
                None => None,
            };
        } else if matches!(before.mode, Mode::VisualCharacter | Mode::VisualLine)
            && before.visual_anchor.is_some()
            && self.last_visual
                == before.visual_anchor.map(|anchor| VisualMemory {
                    exclusive: before.selection_exclusive,
                    mode: self
                        .last_visual
                        .filter(|memory| memory.mode == Mode::VisualLine)
                        .map_or(before.mode, |memory| memory.mode),
                    anchor,
                    active: before.cursor,
                    to_line_end: before.visual_to_line_end,
                    block: None,
                })
        {
            // A successful linear Visual operator remembers the selection it
            // just consumed for `gv`. That memory is newly installed command
            // state, but its endpoints still name the source revision: map
            // the pre-command active selection anchors before publishing the
            // target-revision controller. Without this branch a deletion can
            // leave `last_visual` beyond the shortened document and make the
            // otherwise successful Core turn fail while capturing history.
            if let (Some(mut memory), Some(anchor)) = (self.last_visual, anchors.visual_anchor) {
                if anchors.active_visual_was_single_hard_line
                    && memory.mode == Mode::VisualCharacter
                {
                    // Vim's same-line delete/change marks retain their old
                    // columns, so `gv` reselects as much of that directed
                    // shape as remains. This is intentionally not the anchor
                    // map behavior used for cross-line selections, whose
                    // deleted endpoints collapse to the surviving boundary.
                    let lines = document.hard_line_snapshot();
                    memory.anchor = normalize_normal_cursor_document(
                        document,
                        &lines,
                        memory
                            .anchor
                            .min(document.projection().text_tree().byte_len()),
                    );
                    memory.active = normalize_normal_cursor_document(
                        document,
                        &lines,
                        memory
                            .active
                            .min(document.projection().text_tree().byte_len()),
                    );
                } else {
                    let (Some(mapped_anchor), Some(active)) = (
                        mapped_anchor(map, anchor)?,
                        mapped_anchor(map, anchors.cursor)?,
                    ) else {
                        return Ok(false);
                    };
                    memory.anchor = mapped_anchor;
                    memory.active = active;
                }
                next.last_visual = Some(memory);
            }
        } else if self.last_visual == before.visual_block_memory()
            || before.mode == Mode::VisualBlock
                && self.last_visual.is_some_and(|memory| {
                    before.visual_block_memory().is_some_and(|old| {
                        memory.anchor == old.anchor
                            && memory.active == old.active
                            && (memory.mode == Mode::VisualLine
                                || memory.mode == Mode::VisualBlock && memory.block == old.block)
                    })
                })
        {
            if let (Some(mut memory), Some((anchor, active))) =
                (self.last_visual, anchors.visual_block_memory)
            {
                let (Some(anchor), Some(active)) =
                    (mapped_anchor(map, anchor)?, mapped_anchor(map, active)?)
                else {
                    return Ok(false);
                };
                memory.anchor = anchor;
                memory.active = active;
                next.last_visual = Some(memory);
            }
        }

        if matches!(
            before.mode,
            Mode::VisualCharacter | Mode::VisualLine | Mode::VisualBlock
        ) && next.last_visual.is_some()
        {
            // Recreated memory can have the same numeric extent as an older
            // selection while its freshly assigned marks still name the old
            // snapshot. Always derive those marks from the mapped memory.
            next.update_visual_marks();
        }

        if self.mode == Mode::VisualBlock && self.active_visual_block == before.active_visual_block
        {
            match (anchors.active_visual_block, self.active_visual_block) {
                (Some((anchor, active)), Some(block)) => {
                    let anchor = map_visual_block_anchor(map, VisualBlockEndpoint::Anchor, anchor)?;
                    let active = map_visual_block_anchor(map, VisualBlockEndpoint::Active, active)?;
                    match (anchor, active) {
                        (Ok(anchor), Ok(active)) => {
                            next.active_visual_block = Some(ActiveVisualBlock {
                                anchor,
                                active,
                                anchor_x: block.anchor_x,
                                active_x: block.active_x,
                            });
                            next.visual_block = None;
                            next.visual_position = None;
                        }
                        (Err(error), _) | (_, Err(error)) => {
                            next.cancel_visual_block_rebind(error);
                        }
                    }
                }
                _ => next.cancel_visual_block_rebind(VisualBlockRebindError::EndpointNotInLayout {
                    endpoint: VisualBlockEndpoint::Anchor,
                    offset: next.cursor,
                    affinity: next.boundary_affinity,
                }),
            }
        }

        *self = next;
        Ok(true)
    }

    pub(crate) fn note_document_revision(&mut self, revision: Revision) {
        self.position_revision = Some(revision);
    }

    pub(crate) fn capture_history_restoration(
        &self,
        document: &Document,
    ) -> Result<HistoryRestorationSnapshot, DocumentError> {
        Ok(self.capture_position_anchors(document)?.history_snapshot())
    }

    /// Apply history-owned state to the invoking view while deliberately
    /// retaining registers, repeat/search/macro state, jumps, and view options.
    pub(crate) fn apply_history_restoration(
        &mut self,
        document: &Document,
        restoration: &HistoryRestorationSnapshot,
    ) -> Result<(), DocumentError> {
        let validate = |anchor: TextAnchor| -> Result<usize, DocumentError> {
            if anchor.document() != document.id() {
                return Err(DocumentError::WrongDocument);
            }
            if anchor.revision() != document.revision() {
                return Err(DocumentError::WrongSnapshot {
                    expected: document.revision(),
                    actual: anchor.revision(),
                });
            }
            document.text_point(anchor.offset())?;
            Ok(anchor.offset())
        };

        let cursor = validate(restoration.cursor())?;
        let marks = restoration
            .marks()
            .iter()
            .map(|(name, anchor)| validate(*anchor).map(|offset| (*name, offset)))
            .collect::<Result<BTreeMap<_, _>, _>>()?;

        self.table_cells = None;
        self.table_tab_selection = false;
        self.retire_typing_context();
        self.mode = Mode::Normal;
        self.cursor =
            normalize_normal_cursor_document(document, &document.hard_line_snapshot(), cursor);
        self.boundary_affinity = restoration.cursor().affinity();
        self.visual_position = None;
        self.desired_x = None;
        self.preferred_column = None;
        self.visual_anchor = None;
        self.pointer_word_origin = None;
        self.pointer_character_origin = None;
        self.visual_block = None;
        self.active_visual_block = None;
        self.command_line_state = None;
        self.insert_session = None;
        self.visual_block_insert = None;
        self.insert_normal_once = None;
        self.ctrl_o_just_started = false;
        self.marks = marks;
        self.clear_pending();
        self.position_revision = Some(document.revision());
        Ok(())
    }
}

pub(super) fn mapped_anchor(
    map: &PositionMap,
    anchor: TextAnchor,
) -> Result<Option<usize>, PositionError> {
    Ok(map
        .map_text_anchor(anchor)?
        .value()
        .copied()
        .map(TextAnchor::offset))
}

fn map_visual_block_anchor(
    map: &PositionMap,
    endpoint: VisualBlockEndpoint,
    anchor: TextAnchor,
) -> Result<Result<TextAnchor, VisualBlockRebindError>, PositionError> {
    Ok(match map.map_text_anchor(anchor)? {
        MappingOutcome::Exact(anchor)
        | MappingOutcome::Moved(anchor)
        | MappingOutcome::CollapsedByDeletion(anchor)
        | MappingOutcome::RecoveredFromProvenance(anchor) => Ok(anchor),
        MappingOutcome::Ambiguous(candidates) => Err(VisualBlockRebindError::AmbiguousAnchor {
            endpoint,
            candidate_count: candidates.len(),
        }),
        MappingOutcome::Unresolvable(reason) => {
            Err(VisualBlockRebindError::UnresolvableAnchor { endpoint, reason })
        }
    })
}
