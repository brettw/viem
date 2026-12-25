use super::*;

impl Document {
    /// Visible extent of source-only formatting changed by history. Use the
    /// persistent source diff and indexed provenance, not a whole-paragraph
    /// guess for an inline style change. This query is presentation-only.
    pub(crate) fn history_formatting_change_range(
        &self,
        from: HistoryNodeId,
    ) -> Option<Range<usize>> {
        let previous = self.history.state_at_node(from)?;
        let changed = previous
            .source
            .source
            .changed_extents(&self.state().source)
            .into_iter()
            .map(|(_, new)| new)
            .reduce(|a, b| a.start.min(b.start)..a.end.max(b.end))?;
        let projection = self.projection();
        let start = projection.nearest_text_boundary_for_source(changed.start, true)?;
        let end = projection.nearest_text_boundary_for_source(changed.end, false)?;
        let range = start.min(end)..start.max(end);
        if range.is_empty() {
            // A changed block prefix has no body bytes of its own, but its
            // treatment affects the containing paragraph or code container.
            if let Some(block) = projection
                .blocks_for_region(&range)
                .into_iter()
                .find(|block| block.range.start == range.start)
            {
                return Some(block.range);
            }
        }
        Some(range)
    }

    pub(super) fn prepare_history_navigation(
        &self,
        request: HistoryNavigationRequest,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        self.require_modifiable()?;
        let current = self.history.status().current;
        let target = match request {
            HistoryNavigationRequest::Undo => self.history.status().parent.ok_or(
                HistoryError::Boundary(super::super::HistoryBoundary::Oldest),
            )?,
            HistoryNavigationRequest::Redo => {
                self.history
                    .status()
                    .preferred_redo
                    .ok_or(HistoryError::Boundary(
                        super::super::HistoryBoundary::NoPreferredRedo,
                    ))?
            }
            HistoryNavigationRequest::SelectNode(node) => self
                .history
                .location_for_node(node)
                .ok_or(HistoryError::NodeNotFound(node))?,
            HistoryNavigationRequest::SelectChange(change) => self
                .history
                .location_for_change(change)
                .ok_or(HistoryError::ChangeNotFound(change))?,
        };
        let resolved = self.resolve_history_node(target.node)?;
        let candidate = resolved.state.clone();
        let old_text = self.projection().text_tree();
        let new_text = candidate.projection.text_tree();
        // History restores persistent snapshots. Only their changed boundary
        // paths need comparison; neither source nor text is flattened for undo.
        let formatted_splices = match old_text.changed_extent(new_text) {
            None => Vec::new(),
            Some((old, new)) => vec![Splice::new(old, new.len())?],
        };
        let text_position_map = resolved.map;
        debug_assert_eq!(text_position_map.target_revision(), candidate.revision);
        debug_assert_eq!(text_position_map.target_len(), new_text.byte_len());
        let source_patches = self
            .state()
            .source
            .changed_extents(&candidate.source)
            .into_iter()
            .map(|(old, new)| {
                SourcePatch::primary(
                    old,
                    candidate
                        .source
                        .bytes_in(new)
                        .expect("validated source difference"),
                )
            })
            .collect();
        let navigation = HistoryNavigation {
            from: current,
            to: target,
        };
        let projection_work = if resolved.followed {
            ProjectionWorkStatistics::full(&candidate)
        } else {
            ProjectionWorkStatistics::none()
        };
        let mut prepared = self.prepared(
            candidate.revision,
            ModelChangeSummary {
                kind: ModelChangeKind::HistoryNavigation,
                source_patches,
                formatted_splices,
                projection_work,
                style_change: None,
                conversion_warnings: Vec::new(),
            },
            text_position_map,
            Some(navigation),
            resolved.next_projected_block_id,
            PreparedPublication::History {
                target: target.node,
                state: candidate,
            },
        );
        if resolved.followed {
            return Ok(prepared);
        }
        prepared.layout_invalidation = self
            .history
            .layout_invalidation_between(current.node, target.node);
        Ok(prepared)
    }
}
