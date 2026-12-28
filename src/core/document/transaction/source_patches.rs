use super::*;

pub(super) fn rebase_source_boundary(
    boundary: usize,
    patches: &[SourcePatch],
    association: Association,
) -> Result<usize, ModelTransactionError> {
    let mut mapped = boundary;
    for patch in patches {
        let precedes = patch.range.end < boundary
            || (patch.range.end == boundary
                && (!patch.range.is_empty() || association == Association::AfterInsertion));
        if precedes {
            mapped = mapped
                .checked_sub(patch.range.len())
                .and_then(|value| value.checked_add(patch.replacement.len()))
                .ok_or(PositionError::ArithmeticOverflow)?;
        }
    }
    Ok(mapped)
}

pub(super) fn validate_source_patches(
    patches: &mut [SourcePatch],
) -> Result<(), ModelTransactionError> {
    patches.sort_by_key(|patch| (patch.range.start, patch.range.end));
    for pair in patches.windows(2) {
        if pair[0].range.end > pair[1].range.start
            || (pair[0].range.is_empty()
                && pair[1].range.is_empty()
                && pair[0].range.start == pair[1].range.start)
        {
            return Err(DocumentError::AmbiguousProjection.into());
        }
    }
    Ok(())
}

pub(super) fn apply_source_patches(
    source: &super::super::source::SourceSnapshot,
    patches: &[SourcePatch],
) -> Result<super::super::source::SourceSnapshot, ModelTransactionError> {
    let mut candidate = source.clone();
    for patch in patches.iter().rev() {
        candidate = candidate
            .replace(
                patch.range.start,
                patch.range.end,
                patch.replacement.clone(),
            )
            .ok_or(DocumentError::AmbiguousProjection)?;
    }
    Ok(candidate)
}

/// Match unchanged graphemes by their exact source extent, so changing format
/// interpretation retains anchors throughout the document, including between
/// distant delimiter edits. Equal spelling alone never establishes identity.
pub(in crate::document) fn source_backed_reprojection_edits(
    before: &FormattedDocument,
    after: &FormattedDocument,
) -> Vec<TextEdit> {
    source_backed_reprojection_edits_with_patches(before, after, &[])
}

pub(super) fn source_backed_reprojection_edits_with_patches(
    before: &FormattedDocument,
    after: &FormattedDocument,
    patches: &[SourcePatch],
) -> Vec<TextEdit> {
    source_backed_edits_from_scans(
        (before, &before.scan_text()),
        (after, &after.scan_text()),
        patches,
    )
}

/// The text paired with each projection is its complete, transient scan.
pub(super) fn source_backed_edits_from_scans(
    (before, before_text): (&FormattedDocument, &str),
    (after, after_text): (&FormattedDocument, &str),
    patches: &[SourcePatch],
) -> Vec<TextEdit> {
    let mut deltas = Vec::with_capacity(patches.len() + 1);
    deltas.push(0i128);
    for patch in patches {
        deltas.push(
            deltas.last().unwrap() + patch.replacement.len() as i128 - patch.range.len() as i128,
        );
    }
    // Only unchanged source-backed graphemes retain identity. Rebase their
    // physical ranges before matching the new projection; equal ordinal
    // ranges on opposite sides of an insertion are unrelated source bytes.
    let rebase = |source: Range<usize>| {
        let index = patches.partition_point(|patch| patch.range.end <= source.start);
        if patches
            .get(index)
            .is_some_and(|patch| patch.range.start < source.end)
        {
            return None;
        }
        let delta = deltas[index];
        Some((
            (source.start as i128 + delta) as usize,
            (source.end as i128 + delta) as usize,
        ))
    };
    let mut edits = Vec::new();
    let mut old_start = 0;
    let mut new_start = 0;
    let mut retain = |offset: usize, item: &str, new_offset: usize, new_item: &str| {
        if new_offset < new_start || item != new_item {
            return;
        }
        if old_start != offset || new_start != new_offset {
            edits.push(TextEdit::new(
                old_start..offset,
                &after_text[new_start..new_offset],
            ));
        }
        old_start = offset + item.len();
        new_start = new_offset + item.len();
    };
    if before.has_monotonic_grapheme_provenance() && after.has_monotonic_grapheme_provenance() {
        // Both adapters retain source order: merge the two frontiers directly.
        // Reordered or genuinely relational projections use exact-key lookup.
        let mut target = after
            .source_grapheme_ranges(after_text)
            .filter_map(|(at, item, source)| {
                source.map(|source| ((source.start, source.end), at, item))
            })
            .peekable();
        for (at, item, source) in before.source_grapheme_ranges(before_text) {
            let Some(key) = source.and_then(&rebase) else {
                continue;
            };
            while target.peek().is_some_and(|next| next.0 < key) {
                target.next();
            }
            if target.peek().is_some_and(|next| next.0 == key) {
                let (_, new_at, new_item) = target.next().unwrap();
                retain(at, item, new_at, new_item);
            }
        }
    } else {
        let mut new_items = std::collections::HashMap::new();
        for (offset, item, source) in after.source_grapheme_ranges(after_text) {
            if let Some(source) = source {
                new_items.insert((source.start, source.end), (offset, item));
            }
        }
        for (offset, item, source) in before.source_grapheme_ranges(before_text) {
            let Some(key) = source.and_then(&rebase) else {
                continue;
            };
            if let Some(&(new_offset, new_item)) = new_items.get(&key) {
                retain(offset, item, new_offset, new_item);
            }
        }
    }
    if old_start != before.text_len() || new_start != after.text_len() {
        edits.push(TextEdit::new(
            old_start..before.text_len(),
            &after_text[new_start..],
        ));
    }
    edits
}

pub(super) fn byte_difference(before: &[u8], after: &[u8]) -> Vec<SourcePatch> {
    if before == after {
        return Vec::new();
    }
    let prefix = before
        .iter()
        .zip(after)
        .take_while(|(left, right)| left == right)
        .count();
    let suffix = before[prefix..]
        .iter()
        .rev()
        .zip(after[prefix..].iter().rev())
        .take_while(|(left, right)| left == right)
        .count();
    vec![SourcePatch::primary(
        prefix..before.len() - suffix,
        after[prefix..after.len() - suffix].to_vec(),
    )]
}

#[derive(Clone, Copy, Debug)]
struct GraphemeMapCut {
    old: usize,
    new: usize,
}

#[derive(Clone, Copy, Debug)]
struct GraphemeMapGap {
    first_stable: Option<GraphemeMapCut>,
    last_stable: Option<GraphemeMapCut>,
}

/// Snapshot-backed grapheme closure for formatted edits. The supplied
/// snapshots define logical item boundaries, including forced boundaries
/// around semantic hard breaks, without materializing either complete text.
/// The exact bounded formatted change of a prepared transaction, when its
/// projection was rebuilt only for a region; `None` when anything outside
/// the hull may also have changed.
pub(in crate::document) fn local_layout_change(
    summary: &ModelChangeSummary,
    layout_invalidation: Option<&Range<usize>>,
    old_line_count: usize,
    new_line_count: usize,
) -> Option<super::super::LocalFormattedChange> {
    let splices = summary.formatted_splices();
    layout_invalidation
        .cloned()
        .map(|range| super::super::LocalFormattedChange {
            new: range.clone(),
            old: range,
            old_line_count,
            new_line_count,
        })
        .or_else(|| {
            (summary.projection_work().scope() == ProjectionWorkScope::RegionalHardLines
                && !splices.is_empty())
            .then(|| {
                let old = splices
                    .iter()
                    .map(|s| s.old_range().start)
                    .min()
                    .unwrap_or(0)
                    ..splices.iter().map(|s| s.old_range().end).max().unwrap_or(0);
                let delta = splices.iter().fold(0i128, |sum, s| {
                    sum + s.inserted_len() as i128 - s.old_range().len() as i128
                });
                let new_end = usize::try_from(old.end as i128 + delta).ok()?;
                Some(super::super::LocalFormattedChange {
                    new: old.start..new_end,
                    old,
                    old_line_count,
                    new_line_count,
                })
            })
            .flatten()
        })
}

pub(in crate::document) fn grapheme_closed_snapshot_map_splices<B, A>(
    before: &B,
    after: &A,
    edits: &[TextEdit],
) -> Result<Vec<Splice>, PositionError>
where
    B: LogicalGraphemeSnapshot,
    A: LogicalGraphemeSnapshot,
{
    let mut target_ranges = Vec::with_capacity(edits.len());
    let mut old_cursor = 0usize;
    let mut new_cursor = 0usize;
    for edit in edits {
        let unchanged = edit
            .range
            .start
            .checked_sub(old_cursor)
            .ok_or(PositionError::ArithmeticOverflow)?;
        new_cursor = new_cursor
            .checked_add(unchanged)
            .ok_or(PositionError::ArithmeticOverflow)?;
        let target_start = new_cursor;
        new_cursor = new_cursor
            .checked_add(edit.replacement.len())
            .ok_or(PositionError::ArithmeticOverflow)?;
        target_ranges.push(target_start..new_cursor);
        old_cursor = edit.range.end;
    }
    let trailing = before
        .text_len()
        .checked_sub(old_cursor)
        .ok_or(PositionError::ArithmeticOverflow)?;
    let computed_after_len = new_cursor
        .checked_add(trailing)
        .ok_or(PositionError::ArithmeticOverflow)?;
    if computed_after_len != after.text_len() {
        return Err(PositionError::TargetLengthMismatch {
            computed: computed_after_len,
            actual: after.text_len(),
        });
    }
    // A source-only change can leave every projected grapheme intact. Its
    // empty edit list is the identity map, including for an empty document.
    if edits.is_empty() {
        return Ok(Vec::new());
    }

    let mut gaps = Vec::with_capacity(edits.len() + 1);
    gaps.push(stable_snapshot_gap_cuts(
        0..edits[0].range.start,
        0..target_ranges[0].start,
        before,
        after,
    )?);
    for index in 0..edits.len().saturating_sub(1) {
        gaps.push(stable_snapshot_gap_cuts(
            edits[index].range.end..edits[index + 1].range.start,
            target_ranges[index].end..target_ranges[index + 1].start,
            before,
            after,
        )?);
    }
    let last = edits.len() - 1;
    gaps.push(stable_snapshot_gap_cuts(
        edits[last].range.end..before.text_len(),
        target_ranges[last].end..after.text_len(),
        before,
        after,
    )?);

    let mut left = gaps[0]
        .last_stable
        .expect("the document-start boundary is stable");
    let mut splices = Vec::with_capacity(edits.len());
    for gap in gaps.iter().take(edits.len()).skip(1) {
        let Some(right) = gap.first_stable else {
            continue;
        };
        splices.push(Splice::new(
            left.old..right.old,
            right
                .new
                .checked_sub(left.new)
                .ok_or(PositionError::ArithmeticOverflow)?,
        )?);
        left = gap
            .last_stable
            .expect("a gap with a first stable cut also has a last one");
    }
    let right = gaps
        .last()
        .and_then(|gap| gap.first_stable)
        .expect("the document-end boundary is stable");
    splices.push(Splice::new(
        left.old..right.old,
        right
            .new
            .checked_sub(left.new)
            .ok_or(PositionError::ArithmeticOverflow)?,
    )?);
    Ok(splices)
}

fn stable_snapshot_gap_cuts<B, A>(
    old: Range<usize>,
    new: Range<usize>,
    old_text: &B,
    new_text: &A,
) -> Result<GraphemeMapGap, PositionError>
where
    B: LogicalGraphemeSnapshot,
    A: LogicalGraphemeSnapshot,
{
    debug_assert_eq!(old.end - old.start, new.end - new.start);
    let cut_at = |old_offset| -> Result<Option<GraphemeMapCut>, PositionError> {
        let new_offset = new
            .start
            .checked_add(old_offset - old.start)
            .ok_or(PositionError::ArithmeticOverflow)?;
        Ok(new_text
            .is_logical_grapheme_boundary(new_offset)
            .map_err(|_| PositionError::InvalidUnicodeBoundary { offset: new_offset })?
            .then_some(GraphemeMapCut {
                old: old_offset,
                new: new_offset,
            }))
    };

    let mut old_offset = old.start;
    let first_stable = loop {
        if let Some(cut) = cut_at(old_offset)? {
            break Some(cut);
        }
        if old_offset == old.end {
            break None;
        }
        let Some(next) = old_text
            .next_logical_grapheme_boundary(old_offset)
            .map_err(|_| PositionError::InvalidUnicodeBoundary { offset: old_offset })?
        else {
            break None;
        };
        if next > old.end {
            break None;
        }
        old_offset = next;
    };

    let mut old_offset = old.end;
    let last_stable = loop {
        if let Some(cut) = cut_at(old_offset)? {
            break Some(cut);
        }
        if old_offset == old.start {
            break None;
        }
        let Some(previous) = old_text
            .previous_logical_grapheme_boundary(old_offset)
            .map_err(|_| PositionError::InvalidUnicodeBoundary { offset: old_offset })?
        else {
            break None;
        };
        if previous < old.start {
            break None;
        }
        old_offset = previous;
    };
    Ok(GraphemeMapGap {
        first_stable,
        last_stable,
    })
}
