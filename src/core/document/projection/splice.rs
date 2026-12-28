use super::*;

/// Merge a freshly projected, delimiter-bounded hard-line region into an
/// existing formatted snapshot. The current plain-text and Markdown adapters
/// are line-local, so a region containing complete source lines is a semantic
/// restart boundary. Callers must fall back to full projection whenever an
/// edit changes that boundary topology.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct ProjectionSpliceStatistics {
    range_indexes: RangeSpliceStats,
}

impl ProjectionSpliceStatistics {
    pub(in crate::document) fn add_range_statistics(&mut self, stats: RangeSpliceStats) {
        self.range_indexes.nodes_visited += stats.nodes_visited;
        self.range_indexes.nodes_copied += stats.nodes_copied;
        self.range_indexes.leaves_copied += stats.leaves_copied;
        self.range_indexes.items_copied += stats.items_copied;
    }

    pub(crate) fn range_index_nodes_visited(self) -> usize {
        self.range_indexes.nodes_visited
    }

    pub(crate) fn range_index_nodes_copied(self) -> usize {
        self.range_indexes.nodes_copied
    }

    pub(crate) fn range_index_leaves_copied(self) -> usize {
        self.range_indexes.leaves_copied
    }

    pub(crate) fn range_index_records_copied(self) -> usize {
        self.range_indexes.items_copied
    }
}

#[allow(clippy::too_many_arguments)]
/// How the rows of a regional Source reparse correspond to the rows it
/// replaces. Rows before and including the first edited row keep their
/// index, rows after the edited rows move by `delta`, and the rows between
/// are new.
struct RegionalRowMap {
    first_edited: usize,
    last_edited: usize,
    delta: isize,
}

impl RegionalRowMap {
    fn new(
        previous: &FormattedDocument,
        old_hard_lines: &Range<usize>,
        regional: &FormattedDocument,
        edits: &[TextEdit],
        source_paragraphs: bool,
    ) -> Result<Self, SpliceError> {
        let delta = regional.hard_lines.len() as isize - old_hard_lines.len() as isize;
        if !source_paragraphs || delta == 0 {
            return Ok(Self {
                first_edited: 0,
                last_edited: 0,
                delta: 0,
            });
        }
        let (Some(first), Some(last)) = (edits.first(), edits.last()) else {
            return Err(BlockIdentityError::InvalidProjection.into());
        };
        let line_at = |at: usize| {
            previous
                .hard_line_at_offset(at)
                .and_then(|line| line.checked_sub(old_hard_lines.start))
                .filter(|&line| line < old_hard_lines.len())
                .ok_or(SpliceError::Declined(
                    "an edit lies outside the replaced rows",
                ))
        };
        let (first_edited, last_edited) = (line_at(first.range.start)?, line_at(last.range.end)?);
        if last_edited
            .checked_add_signed(delta)
            .is_none_or(|end| end < first_edited)
        {
            return Err(SpliceError::Declined(
                "the edited rows cannot absorb the row change",
            ));
        }
        Ok(Self {
            first_edited,
            last_edited,
            delta,
        })
    }

    /// The old region row for a regional row, or `None` for an added row.
    fn old_line(&self, line: usize) -> Option<usize> {
        if self.delta == 0 || line <= self.first_edited {
            Some(line)
        } else if (line as isize) > self.last_edited as isize + self.delta {
            line.checked_add_signed(-self.delta)
        } else {
            None
        }
    }
}

/// A regional parse cannot see an alert marker above its region, so its quote
/// looks plain. Whether the quote opens with a marker depends only on source
/// before its first body point; while no patch changes that source, the
/// clipped owner keeps its alert attributes.
fn retain_clipped_alert(
    previous: &FormattedDocument,
    old_blocks: &[Block],
    patches: &[super::super::SourcePatch],
    regional_blocks: &mut [Block],
) {
    let Some(first) = old_blocks.first() else {
        return;
    };
    let Some(member) = first
        .containers
        .first()
        .filter(|member| member.container.alert.is_some())
    else {
        return;
    };
    let body = previous
        .provenance_for_region(&first.range)
        .first()
        .map(|span| span.source.start)
        .or_else(|| {
            previous
                .provenance_touching(&first.range)
                .iter()
                .find(|span| span.formatted == first.range)
                .map(|span| span.source.start)
        });
    let unchanged_opening = !member.starts_here
        || body.is_some_and(|body| patches.iter().all(|patch| patch.range().start >= body));
    if !unchanged_opening {
        return;
    }
    for block in regional_blocks {
        let Some(top) = block.containers.first() else {
            continue;
        };
        if top.container.id != member.container.id
            || top.container.kind != super::super::ContainerKind::Quote
            || top.container.alert.is_some()
        {
            continue;
        }
        let mut path = block.containers.to_vec();
        path[0].container = member.container.clone();
        block.containers = path.into();
    }
}

pub(crate) fn splice_line_local_projection(
    previous: &FormattedDocument,
    regional: FormattedDocument,
    revision: Revision,
    old_hard_lines: Range<usize>,
    old_formatted: Range<usize>,
    old_source: Range<usize>,
    new_source: Range<usize>,
    target_text: FormattedTextTree,
    new_source_content_end: usize,
    source_paragraphs: bool,
    literal_topology: bool,
    edits: &[TextEdit],
    source_patches: &[super::super::SourcePatch],
    retained_separator: Option<(Range<usize>, Range<usize>)>,
    next_projected_block_id: &mut u64,
) -> Result<(FormattedDocument, ProjectionSpliceStatistics), SpliceError> {
    if regional.revision != revision
        || regional.source_content_start != new_source.start
        || regional.source_content_end != new_source.end
        || old_hard_lines.start >= old_hard_lines.end
        || old_hard_lines.end > previous.hard_lines.len()
        || old_formatted.start > old_formatted.end
        || old_formatted.end > previous.text.byte_len()
        || old_source.start > old_source.end
        || old_source.end > previous.source_content_end
        || new_source.start > new_source.end
        || new_source.end > new_source_content_end
    {
        return Err(BlockIdentityError::InvalidProjection.into());
    }

    let comment_prefix_end = old_hard_lines.start;
    let row_map = RegionalRowMap::new(
        previous,
        &old_hard_lines,
        &regional,
        edits,
        source_paragraphs,
    )?;
    let first_block = previous
        .blocks
        .index_touching_point(old_formatted.start)
        .ok_or(BlockIdentityError::InvalidProjection)?;
    let last_block = previous
        .blocks
        .index_touching_point(old_formatted.end)
        .ok_or(BlockIdentityError::InvalidProjection)?;
    let old_block_indices = first_block..last_block + 1;
    let previous_region_blocks = previous
        .blocks
        .get_range(&old_block_indices)
        .ok_or(BlockIdentityError::InvalidProjection)?;
    let partial_preserved_block = check_region_block_shape(
        &previous_region_blocks,
        &regional,
        &old_formatted,
        literal_topology,
        source_paragraphs,
    )?;
    let mut regional_blocks = regional.blocks.to_vec();

    let new_formatted_end = regional_text_end(previous, &regional, &old_formatted, &target_text)?;

    if literal_topology {
        assign_literal_block_ids(
            previous,
            &previous_region_blocks,
            &mut regional_blocks,
            &old_formatted,
            new_formatted_end,
            &target_text,
            edits,
            next_projected_block_id,
        )?;
    } else if source_paragraphs {
        assign_source_paragraph_block_ids(
            previous,
            &regional,
            &row_map,
            &old_hard_lines,
            &previous_region_blocks,
            &mut regional_blocks,
            &old_formatted,
            new_formatted_end,
            next_projected_block_id,
        )?;
    } else {
        assign_matched_block_ids(
            previous,
            &regional,
            &previous_region_blocks,
            &mut regional_blocks,
            &old_formatted,
            partial_preserved_block,
        )?;
    }

    super::super::containers::reconcile(&mut regional_blocks, &previous_region_blocks, true);
    retain_clipped_alert(
        previous,
        &previous_region_blocks,
        source_patches,
        &mut regional_blocks,
    );
    let mut range_stats = RangeSpliceStats::default();
    let blocks = previous
        .blocks
        .splice(
            old_block_indices,
            regional_blocks.clone(),
            old_formatted.end,
            new_formatted_end,
            &mut range_stats,
        )
        .ok_or(BlockIdentityError::InvalidProjection)?;

    let old_lines = previous
        .hard_lines
        .get_range(&old_hard_lines)
        .ok_or(BlockIdentityError::InvalidProjection)?;
    let regional_lines = regional.hard_lines.to_vec();
    if !literal_topology
        && Some(regional_lines.len()) != old_lines.len().checked_add_signed(row_map.delta)
    {
        return Err(SpliceError::Declined(
            "the region's hard-line count changed",
        ));
    }
    let regional_hard_lines = regional_hard_lines(
        &regional_lines,
        &old_lines,
        &regional_blocks,
        &row_map,
        &old_formatted,
        new_formatted_end,
        literal_topology,
        next_projected_block_id,
    )?;
    let hard_lines = previous
        .hard_lines
        .splice(
            old_hard_lines,
            regional_hard_lines,
            old_formatted.end,
            new_formatted_end,
            &mut range_stats,
        )
        .ok_or(BlockIdentityError::InvalidProjection)?;

    let literal_mapping = previous.literal_encoding.is_some()
        && regional.literal_encoding == previous.literal_encoding;
    let styles = splice_styles(
        previous,
        &regional,
        &old_formatted,
        new_formatted_end,
        literal_mapping,
        &mut range_stats,
    )?;

    let (inline_images, inline_references) = splice_inline_objects(
        previous,
        &regional,
        &old_formatted,
        new_formatted_end,
        &old_source,
        &new_source,
        &mut range_stats,
    )?;

    let provenance = splice_provenance(
        previous,
        &regional,
        &old_formatted,
        new_formatted_end,
        &old_source,
        &new_source,
        new_source_content_end,
        &target_text,
        literal_mapping,
        literal_topology,
        source_paragraphs,
        retained_separator,
        &mut range_stats,
    )?;

    let decoding_diagnostics = splice_decoding_diagnostics(
        previous,
        &regional,
        revision,
        &old_formatted,
        new_formatted_end,
        &old_source,
        &new_source,
        &mut range_stats,
    )?;

    let mut candidate = FormattedDocument {
        revision,
        text: target_text,
        flat_text: Arc::new(OnceLock::new()),
        comment_context_cache: super::super::comment_context::prefix_cache(
            &previous.comment_context_cache,
            comment_prefix_end,
        ),
        block_fingerprints: previous.block_fingerprints.clone(),
        tables: Default::default(),
        table_lines: None,
        blocks,
        hard_lines,
        styles,
        inline_images,
        inline_references,
        provenance,
        literal_encoding: regional.literal_encoding,
        source_ordered: previous.source_ordered,
        decoding_diagnostics,
        markdown_code_presentation: None,
        style_sheet: previous.style_sheet.clone(),
        document_style: previous.document_style.clone(),
        source_content_start: previous.source_content_start,
        source_content_end: new_source_content_end,
        source_insertion_end: (previous.source_insertion_end as i128
            + new_source_content_end as i128
            - previous.source_content_end as i128) as usize,
    };
    let text_spans = edits
        .iter()
        .map(|edit| (edit.range.clone(), edit.replacement.len()))
        .collect::<Vec<_>>();
    let source_spans = source_patches
        .iter()
        .map(|patch| (patch.range(), patch.replacement().len()))
        .collect::<Vec<_>>();
    splice_tables(
        &mut candidate,
        previous,
        &regional,
        &old_formatted,
        new_formatted_end,
        &old_source,
        new_source_content_end,
        &text_spans,
        &source_spans,
        source_patches,
        next_projected_block_id,
        &mut range_stats,
    )?;
    splice_table_lines(
        &mut candidate,
        previous,
        &regional,
        &old_formatted,
        new_formatted_end,
        &text_spans,
        &mut range_stats,
    )?;
    Ok((
        candidate,
        ProjectionSpliceStatistics {
            range_indexes: range_stats,
        },
    ))
}

/// Check that the regional blocks can replace the region's old blocks, and
/// whether a single code block or quote is edited only partly.
fn check_region_block_shape(
    previous_region_blocks: &[Block],
    regional: &FormattedDocument,
    old_formatted: &Range<usize>,
    literal_topology: bool,
    source_paragraphs: bool,
) -> Result<bool, SpliceError> {
    // Code blocks retain their multi-line paragraph inside quote containers.
    // A regional text edit must extend that same paragraph rather than demand
    // that the captured physical line cover its entire source extent.
    let partial_preserved_block = previous_region_blocks.len() == 1
        && (previous_region_blocks[0].style.is_code_block()
            || previous_region_blocks[0].style.is_block_quote())
        && previous_region_blocks[0].range.start <= old_formatted.start
        && old_formatted.end <= previous_region_blocks[0].range.end
        && regional.blocks.len() == 1
        && regional
            .blocks
            .get(0)
            .is_some_and(|block| block.style == previous_region_blocks[0].style);
    if !partial_preserved_block
        && !literal_topology
        && !source_paragraphs
        && (previous_region_blocks
            .first()
            .map(|block| block.range.start)
            != Some(old_formatted.start)
            || previous_region_blocks.last().map(|block| block.range.end)
                != Some(old_formatted.end))
    {
        return Err(SpliceError::Declined(
            "block boundaries differ from the region",
        ));
    }
    if !source_paragraphs
        && !literal_topology
        && regional.blocks.len() != previous_region_blocks.len()
    {
        return Err(SpliceError::Declined("the region's block count changed"));
    }
    Ok(partial_preserved_block)
}

/// Where the regional text ends in the target, once it is proven to be
/// exactly the target's text for the region.
fn regional_text_end(
    previous: &FormattedDocument,
    regional: &FormattedDocument,
    old_formatted: &Range<usize>,
    target_text: &FormattedTextTree,
) -> Result<usize, SpliceError> {
    // A local reparse whose text differs from the requested target, for
    // example because new syntax consumed or exposed characters, cannot be
    // proven here; a broader strategy reprojects it.
    let new_formatted_end = old_formatted
        .start
        .checked_add(regional.text_len())
        .ok_or(BlockIdentityError::InvalidProjection)?;
    let expected_length = previous
        .text
        .byte_len()
        .checked_sub(old_formatted.len())
        .and_then(|length| length.checked_add(regional.text_len()));
    if new_formatted_end > target_text.byte_len() || expected_length != Some(target_text.byte_len())
    {
        return Err(SpliceError::Declined(
            "the regional text length differs from the target",
        ));
    }
    if !target_text
        .range_eq(&(old_formatted.start..new_formatted_end), regional.text_tree())
        .map_err(|_| BlockIdentityError::InvalidProjection)?
    {
        return Err(SpliceError::Declined(
            "the regional text differs from the target",
        ));
    }
    Ok(new_formatted_end)
}

/// Map a point through sorted `(old range, new length)` spans. `after`
/// places a point inside or at the start of a span after its replacement.
fn map_point(point: usize, spans: &[(Range<usize>, usize)], after: bool) -> usize {
    let mut delta = 0isize;
    for (range, length) in spans {
        if point < range.start || point == range.start && !after {
            break;
        }
        if point <= range.end {
            return (range.start as isize + delta) as usize + if after { *length } else { 0 };
        }
        delta += *length as isize - range.len() as isize;
    }
    point.checked_add_signed(delta).unwrap()
}

fn map_range(range: &Range<usize>, spans: &[(Range<usize>, usize)]) -> Range<usize> {
    map_point(range.start, spans, false)..map_point(range.end, spans, true)
}

/// Install the candidate's tables: untouched tables near the region keep
/// their structure with shifted coordinates, and the regional parse's
/// complete tables replace the ones it covers.
fn splice_tables(
    candidate: &mut FormattedDocument,
    previous: &FormattedDocument,
    regional: &FormattedDocument,
    old_formatted: &Range<usize>,
    new_formatted_end: usize,
    old_source: &Range<usize>,
    new_source_content_end: usize,
    text_spans: &[(Range<usize>, usize)],
    source_spans: &[(Range<usize>, usize)],
    source_patches: &[super::super::SourcePatch],
    next_projected_block_id: &mut u64,
    range_stats: &mut RangeSpliceStats,
) -> Result<(), SpliceError> {
    // Table structure is retained for grammar-proven cell edits and untouched
    // tables outside this local window. Regional parsing replaces complete tables.
    let table_start = old_formatted
        .start
        .checked_sub(1)
        .map_or(0, |at| previous.tables.partition_point_end(at));
    let table_indices = table_start
        ..previous
            .tables
            .partition_point_start(old_formatted.end.saturating_add(1));
    let mut tables = Vec::new();
    for old in previous
        .tables
        .get_range(&table_indices)
        .ok_or(BlockIdentityError::InvalidProjection)?
    {
        if !regional.tables.is_empty()
            && old_formatted.start <= old.range.start
            && old.range.end <= old_formatted.end
        {
            continue;
        }
        let mut table = old.clone();
        table.range = map_range(&table.range, text_spans);
        table.source_range = map_range(&table.source_range, source_spans);
        if let Some(range) = old.caption_range() {
            table.set_caption_range(map_range(&range, text_spans));
        }
        // Only records touching the changed interval are copied. Coordinates
        // on the persistent suffix shift together, including physical bytes.
        let changed_text = text_spans
            .first()
            .map_or(old_formatted.start, |span| span.0.start)
            ..text_spans
                .last()
                .map_or(old_formatted.end, |span| span.0.end);
        let changed_source = source_spans
            .first()
            .map_or(old_source.start, |span| span.0.start)
            ..source_spans
                .last()
                .map_or(old_source.end, |span| span.0.end);
        let rows = table.rows.partition_point(|row| {
            row.range.end < changed_text.start && row.source_range.end < changed_source.start
        })..table.rows.partition_point(|row| {
            row.range.start <= changed_text.end || row.source_range.start <= changed_source.end
        });
        let mut replacement = Vec::with_capacity(rows.len());
        for index in rows.clone() {
            let mut row = table.rows[index].clone();
            row.range = map_range(&row.range, text_spans);
            row.source_range = map_range(&row.source_range, source_spans);
            for cell in &mut row.cells {
                cell.range = map_range(&cell.range, text_spans);
                cell.source_range = map_range(&cell.source_range, source_spans);
                if let Some(html) = &mut cell.html {
                    html.opening = map_range(&html.opening, source_spans);
                    html.element = map_range(&html.element, source_spans);
                }
                if let Some(nested) = &mut cell.nested {
                    for child in Arc::make_mut(nested) {
                        let range = map_range(&child.range, text_spans);
                        let source = map_range(&child.source_range, source_spans);
                        let delta = source.start as i128 - child.source_range.start as i128;
                        *child = child
                            .with_transform(range, delta, None)
                            .ok_or(BlockIdentityError::InvalidProjection)?;
                    }
                }
            }
            replacement.push(row);
        }
        table.rows = table
            .rows
            .splice_transformed(
                rows,
                replacement,
                old_formatted.end,
                new_formatted_end,
                previous.source_content_end,
                new_source_content_end,
                range_stats,
            )
            .ok_or(BlockIdentityError::InvalidProjection)?;
        let rows = table
            .source_rows
            .partition_point(|row| row.source_range.end < changed_source.start)
            ..table
                .source_rows
                .partition_point(|row| row.source_range.start <= changed_source.end);
        let mut replacement = Vec::with_capacity(rows.len());
        for index in rows.clone() {
            let mut row = table.source_rows[index].clone();
            row.range = map_range(&row.range, text_spans);
            row.source_range = map_range(&row.source_range, source_spans);
            row.source_body = map_range(&row.source_body, source_spans);
            for cell in &mut row.source_cells {
                *cell = map_range(cell, source_spans);
            }
            replacement.push(row);
        }
        table.source_rows = table
            .source_rows
            .splice_transformed(
                rows,
                replacement,
                old_formatted.end,
                new_formatted_end,
                previous.source_content_end,
                new_source_content_end,
                range_stats,
            )
            .ok_or(BlockIdentityError::InvalidProjection)?;
        tables.push(table);
    }
    for mut table in regional.tables.iter().cloned() {
        table.range = shift_region_range(&table.range, old_formatted.start)?;
        for row in &mut table.rows {
            let range = shift_region_range(&row.range, old_formatted.start)?;
            *row = row
                .with_transform(range, 0, None)
                .ok_or(BlockIdentityError::InvalidProjection)?;
        }
        for row in &mut table.source_rows {
            row.range = shift_region_range(&row.range, old_formatted.start)?;
        }
        tables.push(table);
    }
    tables.sort_by_key(|table| table.range.start);
    let changed_tables = table_indices.start..table_indices.start + tables.len();
    candidate.tables = previous
        .tables
        .splice_transformed(
            table_indices.clone(),
            tables,
            old_formatted.end,
            new_formatted_end,
            previous.source_content_end,
            new_source_content_end,
            range_stats,
        )
        .ok_or(BlockIdentityError::InvalidProjection)?;
    if !regional.tables.is_empty() {
        *next_projected_block_id = candidate.install_table_ids_in(
            *next_projected_block_id,
            Some((previous, table_indices)),
            changed_tables,
            source_patches,
        )?;
    }
    Ok(())
}

/// Splice the table presentation lines around the region, or rebuild them
/// when the regional parse introduced the document's first table.
fn splice_table_lines(
    candidate: &mut FormattedDocument,
    previous: &FormattedDocument,
    regional: &FormattedDocument,
    old_formatted: &Range<usize>,
    new_formatted_end: usize,
    text_spans: &[(Range<usize>, usize)],
    range_stats: &mut RangeSpliceStats,
) -> Result<(), SpliceError> {
    if let Some(previous_lines) = &previous.table_lines {
        let start = previous_lines.partition_point(|line| line.range.end < old_formatted.start);
        let end = previous_lines.partition_point(|line| line.range.start <= old_formatted.end);
        let expanded_start = previous_lines
            .get(start)
            .map_or(old_formatted.start, |line| line.range.start);
        let expanded_end = previous_lines
            .get(end.saturating_sub(1))
            .map_or(old_formatted.end, |line| line.range.end);
        let new_start = map_point(expanded_start, text_spans, false);
        let new_end = map_point(expanded_end, text_spans, true);
        let mut index = candidate.hard_lines.partition_point_start(new_start);
        let mut lines = Vec::new();
        while let Some(line) = candidate
            .hard_lines
            .get(index)
            .filter(|line| line.range.start <= new_end)
        {
            if let Some(table) = candidate.table_at(line.range.start) {
                if let Some((row, _)) = table.cell_at(line.range.start) {
                    lines.push(HardLine {
                        id: row.id,
                        range: row.range.clone(),
                        separator_length: 1,
                    });
                    index = candidate
                        .hard_lines
                        .partition_point_start(row.range.end.saturating_add(1));
                    continue;
                }
            }
            lines.push(line);
            index += 1;
        }
        candidate.table_lines = Some(
            previous_lines
                .splice(
                    start..end,
                    lines,
                    old_formatted.end,
                    new_formatted_end,
                    range_stats,
                )
                .ok_or(BlockIdentityError::InvalidProjection)?,
        );
    } else if regional.table_lines.is_some() {
        candidate.rebuild_table_presentation_lines();
    }
    Ok(())
}

/// The document's decoding diagnostics with the region's replaced by the
/// regional parse's. A diagnostic reaching outside the region declines.
fn splice_decoding_diagnostics(
    previous: &FormattedDocument,
    regional: &FormattedDocument,
    revision: Revision,
    old_formatted: &Range<usize>,
    new_formatted_end: usize,
    old_source: &Range<usize>,
    new_source: &Range<usize>,
    range_stats: &mut RangeSpliceStats,
) -> Result<IntervalRangeStore<DecodingDiagnostic>, SpliceError> {
    let diagnostic_indices =
        contained_interval_indices(&previous.decoding_diagnostics, old_formatted)?;
    let old_diagnostics = previous
        .decoding_diagnostics
        .get_range(&diagnostic_indices)
        .ok_or(BlockIdentityError::InvalidProjection)?;
    if old_diagnostics.iter().any(|diagnostic| {
        diagnostic.source_range.start < old_source.start
            || diagnostic.source_range.end > old_source.end
    }) {
        return Err(SpliceError::Declined(
            "a decoding diagnostic reaches outside the region source",
        ));
    }
    validate_source_neighbors(
        &previous.decoding_diagnostics,
        &diagnostic_indices,
        old_source,
        |diagnostic| &diagnostic.source_range,
    )?;
    let regional_diagnostics = regional
        .decoding_diagnostics
        .items()
        .map(|mut diagnostic| {
            diagnostic.revision = revision;
            diagnostic.formatted_range =
                shift_region_range(&diagnostic.formatted_range, old_formatted.start)?;
            Ok(diagnostic)
        })
        .collect::<Result<Vec<_>, BlockIdentityError>>()?;
    let decoding_diagnostics = previous
        .decoding_diagnostics
        .splice_transformed(
            diagnostic_indices,
            regional_diagnostics,
            old_formatted.end,
            new_formatted_end,
            Some((old_source.end, new_source.end)),
            Some(revision.0),
            range_stats,
        )
        .ok_or(BlockIdentityError::InvalidProjection)?;

    Ok(decoding_diagnostics)
}

/// The document's provenance with the region's contributors replaced by the
/// regional parse's, after proving that the untouched runs on both sides
/// keep their source order and boundaries.
fn splice_provenance(
    previous: &FormattedDocument,
    regional: &FormattedDocument,
    old_formatted: &Range<usize>,
    new_formatted_end: usize,
    old_source: &Range<usize>,
    new_source: &Range<usize>,
    new_source_content_end: usize,
    target_text: &FormattedTextTree,
    literal_mapping: bool,
    literal_topology: bool,
    source_paragraphs: bool,
    retained_separator: Option<(Range<usize>, Range<usize>)>,
    range_stats: &mut RangeSpliceStats,
) -> Result<ProvenanceIndex, SpliceError> {
    // Stored contributors: runs stay within a hard line, so a hard-line
    // region contains every run it touches and splices whole items.
    let runs = &previous.provenance.runs;
    let (provenance_indices, trailing_break) = region_provenance_indices(
        previous,
        old_formatted,
        new_formatted_end,
        old_source,
        new_source,
        new_source_content_end,
        target_text,
        literal_mapping,
        literal_topology,
        source_paragraphs,
        &retained_separator,
    )?;
    let old_provenance = runs
        .get_range(&provenance_indices)
        .ok_or(BlockIdentityError::InvalidProjection)?;
    if !literal_mapping
        && old_provenance
            .iter()
            .any(|span| span.source.start < old_source.start || span.source.end > old_source.end)
    {
        return Err(SpliceError::Declined(
            "region provenance reaches outside its source",
        ));
    }
    let mapping_source = if literal_mapping {
        old_provenance
            .first()
            .map_or(old_source.start, |span| span.source.start)
            ..old_provenance
                .last()
                .map_or(old_source.end, |span| span.source.end)
    } else {
        old_source.clone()
    };
    validate_source_neighbors(runs, &provenance_indices, &mapping_source, |span| {
        &span.source
    })?;
    let mut regional_provenance = regional
        .provenance
        .stored()
        .map(|run| Ok(run.with_range(shift_region_range(&run.formatted, old_formatted.start)?)))
        .collect::<Result<Vec<_>, BlockIdentityError>>()?;
    if let Some(boundary) = trailing_break {
        let at = provenance_content_end(&regional_provenance).unwrap_or(new_source.start);
        let formatted = shift_range_i128(
            &boundary.formatted,
            new_formatted_end as i128 - old_formatted.end as i128,
        )
        .ok_or(BlockIdentityError::InvalidProjection)?;
        regional_provenance.push(ProvenanceRun::indivisible(ProvenanceSpan {
            formatted,
            source: at..at,
        }));
    }
    if let Some((_, source)) = retained_separator {
        regional_provenance.push(ProvenanceRun::indivisible(ProvenanceSpan {
            formatted: new_formatted_end..new_formatted_end + 1,
            source,
        }));
    }
    if literal_mapping {
        if let Some(first) = old_provenance
            .first()
            .filter(|span| span.formatted.start < old_formatted.start)
        {
            let prefix = previous
                .clip_literal_span(first.hull(), &(first.formatted.start..old_formatted.start));
            if prefix.formatted.end != old_formatted.start {
                return Err(SpliceError::Declined(
                    "a literal prefix cannot be clipped at the region",
                ));
            }
            regional_provenance.insert(0, ProvenanceRun::indivisible(prefix));
        }
        if let Some(last) = old_provenance
            .last()
            .filter(|span| span.formatted.end > old_formatted.end)
        {
            let suffix =
                previous.clip_literal_span(last.hull(), &(old_formatted.end..last.formatted.end));
            if suffix.formatted.start != old_formatted.end {
                return Err(SpliceError::Declined(
                    "a literal suffix cannot be clipped at the region",
                ));
            }
            let formatted = shift_range_i128(
                &suffix.formatted,
                new_formatted_end as i128 - old_formatted.end as i128,
            )
            .ok_or(BlockIdentityError::InvalidProjection)?;
            let source = shift_range_i128(
                &suffix.source,
                new_source.end as i128 - old_source.end as i128,
            )
            .ok_or(BlockIdentityError::InvalidProjection)?;
            regional_provenance.push(ProvenanceRun::indivisible(ProvenanceSpan {
                formatted,
                source,
            }));
        }
    }
    if !regional.source_ordered {
        return Err(SpliceError::Declined(
            "the regional parse is not in source order",
        ));
    }
    // A distant HTML footer can be displayed after rows that follow it in
    // source. In that case checking just the neighboring runs is insufficient.
    // Prove that both indexes retain exactly the same prefix and suffix sets
    // without scanning them. Leave any reordering inside the edit to a full
    // parse so the document's orderedness flag cannot change here.
    if !previous.source_ordered
        && (previous.provenance.boundaries.is_none()
            || old_provenance
                .windows(2)
                .any(|pair| pair[0].source.start > pair[1].source.start)
            || runs
                .auxiliary_bounds(0..provenance_indices.start)
                .is_some_and(|before| before.end > mapping_source.start)
            || runs
                .auxiliary_bounds(provenance_indices.end..runs.len())
                .is_some_and(|after| after.start < mapping_source.end))
    {
        return Err(SpliceError::Declined(
            "unordered provenance cannot be proven outside the region",
        ));
    }
    let source_boundaries = splice_source_boundaries(
        previous,
        &regional_provenance,
        &provenance_indices,
        &mapping_source,
        old_formatted,
        new_formatted_end,
        old_source,
        new_source,
        range_stats,
    )?;
    let (provenance_prefix, provenance_suffix) = shared_transformed_edges(
        &old_provenance,
        &regional_provenance,
        |old, new| old == new,
        |old, new| {
            transformed_provenance_eq(
                old,
                new,
                old_formatted.end,
                new_formatted_end,
                old_source.end,
                new_source.end,
            )
        },
    );
    let narrowed_provenance_indices =
        provenance_indices.start + provenance_prefix..provenance_indices.end - provenance_suffix;
    let narrowed_regional_provenance = regional_provenance
        [provenance_prefix..regional_provenance.len() - provenance_suffix]
        .to_vec();
    let provenance = ProvenanceIndex {
        runs: runs
            .splice_transformed(
                narrowed_provenance_indices,
                narrowed_regional_provenance,
                old_formatted.end,
                new_formatted_end,
                Some((old_source.end, new_source.end)),
                None,
                range_stats,
            )
            .ok_or(BlockIdentityError::InvalidProjection)?,
        boundaries: source_boundaries,
    };

    Ok(provenance)
}

/// The provenance runs the region replaces: those it contains, plus empty
/// caret seeds and a moved trailing break or retained separator at its end.
/// Also returns that trailing break.
fn region_provenance_indices(
    previous: &FormattedDocument,
    old_formatted: &Range<usize>,
    new_formatted_end: usize,
    old_source: &Range<usize>,
    new_source: &Range<usize>,
    new_source_content_end: usize,
    target_text: &FormattedTextTree,
    literal_mapping: bool,
    literal_topology: bool,
    source_paragraphs: bool,
    retained_separator: &Option<(Range<usize>, Range<usize>)>,
) -> Result<(Range<usize>, Option<ProvenanceRun>), SpliceError> {
    let runs = &previous.provenance.runs;
    let mut provenance_indices = if literal_mapping {
        let mut first = runs.partition_point_start(old_formatted.start);
        if first > 0
            && runs
                .get(first - 1)
                .is_some_and(|span| span.formatted.end > old_formatted.start)
        {
            first -= 1;
        }
        first..runs.partition_point_start(old_formatted.end)
    } else {
        contained_interval_indices(runs, old_formatted)?
    };
    // A table row can end in an empty cell. Its caret contributor belongs to
    // this row even though it occupies the half-open formatted endpoint.
    if literal_topology && previous.table_at(old_formatted.start).is_some() {
        while runs.get(provenance_indices.end).is_some_and(|span| {
            span.formatted == (old_formatted.end..old_formatted.end)
                && old_source.start <= span.source.start
                && span.source.end <= old_source.end
        }) {
            provenance_indices.end += 1;
        }
    }
    // A final empty paragraph's seed lies on its row before the document's
    // final line terminator, inside the region, at its half-open end. A full
    // tail reparse also replaces a seed exactly at EOF: no untouched suffix
    // owns that point, and the regional projection supplies its new owner.
    if !literal_mapping {
        let replaces_eof = literal_topology
            && old_source.end == previous.source_content_end
            && old_formatted.end == previous.text.byte_len()
            && new_source.end == new_source_content_end
            && new_formatted_end == target_text.byte_len();
        while runs.get(provenance_indices.end).is_some_and(|span| {
            span.formatted == (old_formatted.end..old_formatted.end)
                && span.source.is_empty()
                && old_source.start <= span.source.start
                && (span.source.end < old_source.end
                    || replaces_eof && span.source.end == old_source.end)
                && old_formatted.end == previous.text.byte_len()
        }) {
            provenance_indices.end += 1;
        }
    }
    // A paragraph that ends inside inline markup, such as `<b>…</b></p>`,
    // records its following break as an empty source span at the end of its
    // last content, which lies inside the region. The break moves with that
    // content: replace it at the regional parse's content end.
    let trailing_break = if literal_mapping {
        None
    } else {
        let old_content = runs
            .get_range(&provenance_indices)
            .ok_or(BlockIdentityError::InvalidProjection)?;
        runs.get(provenance_indices.end).filter(|span| {
            span.source.is_empty()
                && span.formatted.start >= old_formatted.end
                && old_source.start < span.source.start
                && span.source.start < old_source.end
                && provenance_content_end(&old_content) == Some(span.source.start)
        })
    };
    if trailing_break.is_some() {
        provenance_indices.end += 1;
    }
    if let Some((old, new)) = retained_separator {
        let boundary = runs
            .get(provenance_indices.end)
            .ok_or(SpliceError::Declined(
                "the retained separator has no provenance",
            ))?;
        if source_paragraphs
            || literal_topology
            || boundary.formatted != (old_formatted.end..old_formatted.end + 1)
            || boundary.source != *old
            || old.start < old_source.start
            || old.end > old_source.end
            || new.start < new_source.start
            || new.end > new_source.end
        {
            return Err(SpliceError::Declined(
                "the retained separator does not match its boundary",
            ));
        }
        provenance_indices.end += 1;
    }
    Ok((provenance_indices, trailing_break))
}

/// Where the last run with source content ends.
fn provenance_content_end(spans: &[ProvenanceRun]) -> Option<usize> {
    spans
        .iter()
        .rev()
        .find(|span| !span.source.is_empty())
        .map(|span| span.source.end)
}

/// The source-boundary index with the region's items replaced. Without that
/// index, prove instead that source starts stay ordered across the splice.
fn splice_source_boundaries(
    previous: &FormattedDocument,
    regional_provenance: &[ProvenanceRun],
    provenance_indices: &Range<usize>,
    mapping_source: &Range<usize>,
    old_formatted: &Range<usize>,
    new_formatted_end: usize,
    old_source: &Range<usize>,
    new_source: &Range<usize>,
    range_stats: &mut RangeSpliceStats,
) -> Result<Option<IntervalRangeStore<provenance_runs::BoundaryItem>>, SpliceError> {
    let runs = &previous.provenance.runs;
    let formatted_delta = new_formatted_end as i128 - old_formatted.end as i128;
    let source_delta = new_source.end as i128 - old_source.end as i128;
    Ok(if let Some(boundaries) = &previous.provenance.boundaries {
        let boundary_indices = boundaries.partition_point_start(mapping_source.start)
            ..mapping_source
                .end
                .checked_add(1)
                .map_or(boundaries.len(), |end| {
                    boundaries.partition_point_start(end)
                });
        let old_boundaries = boundaries
            .get_range(&boundary_indices)
            .ok_or(BlockIdentityError::InvalidProjection)?;
        // Replaced items include other contributors' edges at the region's source
        // endpoints; retain those outside the formatted region.
        let mut regional_boundaries =
            provenance_runs::boundary_items(regional_provenance.iter().cloned());
        regional_boundaries.extend(
            old_boundaries
                .iter()
                .filter(|item| {
                    item.source.start == mapping_source.start
                        && item.formatted.end <= old_formatted.start
                })
                .cloned(),
        );
        regional_boundaries.extend(
            old_boundaries
                .iter()
                .filter(|item| {
                    item.source.start == mapping_source.end
                        && item.formatted.start >= old_formatted.end
                })
                .filter_map(|item| {
                    item.with_transform(
                        shift_range_i128(&item.source, source_delta)?,
                        formatted_delta,
                        None,
                    )
                }),
        );
        provenance_runs::normalize_boundary_items(&mut regional_boundaries);
        let (boundary_prefix, boundary_suffix) = shared_transformed_edges(
            &old_boundaries,
            &regional_boundaries,
            |old, new| old == new,
            |old, new| old.transformed_eq(new, source_delta, formatted_delta),
        );
        let narrowed_boundary_indices =
            boundary_indices.start + boundary_prefix..boundary_indices.end - boundary_suffix;
        let narrowed_regional_boundaries = regional_boundaries
            [boundary_prefix..regional_boundaries.len() - boundary_suffix]
            .to_vec();
        Some(
            boundaries
                .splice_transformed(
                    narrowed_boundary_indices,
                    narrowed_regional_boundaries,
                    old_source.end,
                    new_source.end,
                    Some((old_formatted.end, new_formatted_end)),
                    None,
                    range_stats,
                )
                .ok_or(BlockIdentityError::InvalidProjection)?,
        )
    } else {
        // Reverse queries share the formatted tree only while source starts
        // stay ordered, including empty caret seeds and both splice seams.
        let before = provenance_indices
            .start
            .checked_sub(1)
            .and_then(|at| runs.get(at));
        let after = runs.get(provenance_indices.end);
        let starts = before
            .as_ref()
            .map(|run| run.source.start as i128)
            .into_iter()
            .chain(
                regional_provenance
                    .iter()
                    .map(|run| run.source.start as i128),
            )
            .chain(
                after
                    .as_ref()
                    .map(|run| run.source.start as i128 + source_delta),
            );
        let mut previous = None;
        for start in starts {
            if previous.is_some_and(|previous| previous > start) {
                return Err(SpliceError::Declined(
                    "source starts are not ordered across the region",
                ));
            }
            previous = Some(start);
        }
        None
    })
}

/// The document's inline images and references with the region's replaced
/// by the regional parse's.
fn splice_inline_objects(
    previous: &FormattedDocument,
    regional: &FormattedDocument,
    old_formatted: &Range<usize>,
    new_formatted_end: usize,
    old_source: &Range<usize>,
    new_source: &Range<usize>,
    range_stats: &mut RangeSpliceStats,
) -> Result<
    (
        IntervalRangeStore<InlineImage>,
        IntervalRangeStore<InlineReference>,
    ),
    SpliceError,
> {
    let image_indices = contained_interval_indices(&previous.inline_images, old_formatted)?;
    let regional_images = regional
        .inline_images
        .items()
        .map(|image| {
            Ok(InlineImage {
                range: shift_region_range(&image.range, old_formatted.start)?,
                ..image
            })
        })
        .collect::<Result<Vec<_>, BlockIdentityError>>()?;
    let inline_images = previous
        .inline_images
        .splice_transformed(
            image_indices,
            regional_images,
            old_formatted.end,
            new_formatted_end,
            Some((old_source.end, new_source.end)),
            None,
            range_stats,
        )
        .ok_or(BlockIdentityError::InvalidProjection)?;

    let reference_indices = contained_interval_indices(&previous.inline_references, old_formatted)?;
    let regional_references = regional
        .inline_references
        .items()
        .map(|item| {
            Ok(InlineReference {
                range: shift_region_range(&item.range, old_formatted.start)?,
                ..item
            })
        })
        .collect::<Result<Vec<_>, BlockIdentityError>>()?;
    let inline_references = previous
        .inline_references
        .splice_transformed(
            reference_indices,
            regional_references,
            old_formatted.end,
            new_formatted_end,
            Some((old_source.end, new_source.end)),
            None,
            range_stats,
        )
        .ok_or(BlockIdentityError::InvalidProjection)?;

    Ok((inline_images, inline_references))
}

/// The document's style spans with the region's replaced by the regional
/// parse's. Literal mappings keep the outer parts of spans crossing the
/// region's edges.
fn splice_styles(
    previous: &FormattedDocument,
    regional: &FormattedDocument,
    old_formatted: &Range<usize>,
    new_formatted_end: usize,
    literal_mapping: bool,
    range_stats: &mut RangeSpliceStats,
) -> Result<IntervalRangeStore<StyleSpan>, SpliceError> {
    let style_indices = if literal_mapping {
        let first = previous
            .styles
            .query_overlapping(old_formatted)
            .iter()
            .map(|span| span.range.start)
            .min()
            .unwrap_or(old_formatted.start);
        previous.styles.partition_point_start(first)
            ..previous.styles.partition_point_start(old_formatted.end)
    } else {
        contained_interval_indices(&previous.styles, old_formatted)?
    };
    let mut regional_styles = regional
        .styles
        .items()
        .map(|span| {
            Ok(StyleSpan {
                range: shift_region_range(&span.range, old_formatted.start)?,
                application: span.application.clone(),
            })
        })
        .collect::<Result<Vec<_>, BlockIdentityError>>()?;
    if literal_mapping {
        for span in previous
            .styles
            .get_range(&style_indices)
            .ok_or(BlockIdentityError::InvalidProjection)?
        {
            if span.range.start < old_formatted.start {
                regional_styles.push(StyleSpan {
                    range: span.range.start..span.range.end.min(old_formatted.start),
                    application: span.application.clone(),
                });
            }
            if span.range.end > old_formatted.end {
                let range = span.range.start.max(old_formatted.end)..span.range.end;
                regional_styles.push(StyleSpan {
                    range: shift_range_i128(
                        &range,
                        new_formatted_end as i128 - old_formatted.end as i128,
                    )
                    .ok_or(BlockIdentityError::InvalidProjection)?,
                    application: span.application,
                });
            }
        }
    }
    let styles = previous
        .styles
        .splice(
            style_indices,
            regional_styles,
            old_formatted.end,
            new_formatted_end,
            range_stats,
        )
        .ok_or(BlockIdentityError::InvalidProjection)?;

    Ok(styles)
}

/// The regional hard lines placed in the document, keeping the identities
/// of retained rows and giving new rows their paragraph's or a fresh one.
fn regional_hard_lines(
    regional_lines: &[HardLine],
    old_lines: &[HardLine],
    regional_blocks: &[Block],
    row_map: &RegionalRowMap,
    old_formatted: &Range<usize>,
    new_formatted_end: usize,
    literal_topology: bool,
    next_projected_block_id: &mut u64,
) -> Result<Vec<HardLine>, BlockIdentityError> {
    Ok(if literal_topology {
        regional_lines
            .iter()
            .enumerate()
            .map(|(index, line)| {
                let mut range = shift_region_range(&line.range, old_formatted.start)?;
                // A literal reparse can capture only a bounded piece of a
                // giant line. Keep its untouched outer extent, while retaining
                // the regional boundaries of newly inserted/internal breaks.
                if index == 0 {
                    range.start = old_lines.first().unwrap().range.start;
                }
                if index + 1 == regional_lines.len() {
                    range.end = old_lines
                        .last()
                        .unwrap()
                        .range
                        .end
                        .checked_sub(old_formatted.end)
                        .and_then(|tail| tail.checked_add(new_formatted_end))
                        .ok_or(BlockIdentityError::InvalidProjection)?;
                }
                let owner = regional_blocks.get(
                    regional_blocks
                        .partition_point(|block| block.range.start <= range.start)
                        .saturating_sub(1),
                );
                let id = if let Some(block) = owner.filter(|block| block.range.start == range.start)
                {
                    block.id
                } else {
                    let id = *next_projected_block_id;
                    *next_projected_block_id =
                        id.checked_add(1).ok_or(BlockIdentityError::Exhausted)?;
                    id
                };
                Ok(HardLine {
                    id,
                    range,
                    separator_length: if index + 1 == regional_lines.len() {
                        old_lines.last().unwrap().separator_length
                    } else {
                        line.separator_length
                    },
                })
            })
            .collect::<Result<Vec<_>, BlockIdentityError>>()?
    } else if row_map.delta != 0 {
        // Rows kept from before the edit retain their identities. A row the
        // edit adds shares the identity of the paragraph it starts, and
        // otherwise gets its own.
        let mut lines = Vec::with_capacity(regional_lines.len());
        for (index, line) in regional_lines.iter().enumerate() {
            let range = shift_region_range(&line.range, old_formatted.start)?;
            let id = match row_map.old_line(index) {
                Some(old) => old_lines[old].id,
                None => match regional_blocks
                    .iter()
                    .find(|block| block.range.start == range.start)
                {
                    Some(block) => block.id,
                    None => {
                        let id = *next_projected_block_id;
                        *next_projected_block_id =
                            id.checked_add(1).ok_or(BlockIdentityError::Exhausted)?;
                        id
                    }
                },
            };
            // A retained row identity does not retain its old EOF status.
            // Splitting the last row gives it a real separator; only the
            // region's outer boundary is inherited from the untouched suffix.
            let separator_length = if index + 1 == regional_lines.len() {
                old_lines.last().unwrap().separator_length
            } else {
                line.separator_length
            };
            lines.push(HardLine {
                id,
                range,
                separator_length,
            });
        }
        lines
    } else {
        regional_lines
            .iter()
            .zip(old_lines)
            .map(|(line, old)| {
                Ok(HardLine {
                    id: old.id,
                    range: shift_region_range(&line.range, old_formatted.start)?,
                    separator_length: old.separator_length,
                })
            })
            .collect::<Result<Vec<_>, BlockIdentityError>>()?
    })
}

/// Give literal-topology regional blocks the identities and direct
/// formatting of the old blocks whose content survives into them.
fn assign_literal_block_ids(
    previous: &FormattedDocument,
    previous_region_blocks: &[Block],
    regional_blocks: &mut Vec<Block>,
    old_formatted: &Range<usize>,
    new_formatted_end: usize,
    target_text: &FormattedTextTree,
    edits: &[TextEdit],
    next_projected_block_id: &mut u64,
) -> Result<(), SpliceError> {
    for block in regional_blocks.iter_mut() {
        block.range = shift_region_range(&block.range, old_formatted.start)?;
        block.id = 0;
    }
    if let (Some(first), Some(old)) = (regional_blocks.first_mut(), previous_region_blocks.first())
    {
        first.range.start = old.range.start;
    }
    if let (Some(last), Some(old)) = (regional_blocks.last_mut(), previous_region_blocks.last()) {
        last.range.end = old.range.end - old_formatted.end + new_formatted_end;
    }
    let mappings = build_edit_mappings(previous.text.byte_len(), target_text.byte_len(), edits)?;
    for old in previous_region_blocks {
        if old.direct_formatting.is_some() {
            let local = mappings
                .iter()
                .zip(edits)
                .filter(|(mapping, _)| {
                    mapping.old.end >= old.range.start && mapping.old.start <= old.range.end
                })
                .collect::<Vec<_>>();
            if local.iter().any(|(mapping, edit)| {
                old.range.start <= mapping.old.start
                    && mapping.old.end <= old.range.end
                    && edit.replacement.contains('\n')
            }) && !local.iter().any(|(mapping, _)| {
                mapping.old.start < old.range.start && old.range.start < mapping.old.end
                    || mapping.old.start < old.range.end && old.range.end < mapping.old.end
            }) {
                let start = map_old_boundary_before(old.range.start, &mappings)?;
                let mut end = map_old_boundary_before(old.range.end, &mappings)?;
                for (mapping, _) in &local {
                    if mapping.old.is_empty() && mapping.old.start == old.range.end {
                        end = end.max(mapping.new.end);
                    }
                }
                for block in regional_blocks
                    .iter_mut()
                    .filter(|block| start <= block.range.start && block.range.end <= end)
                {
                    block.direct_formatting = old.direct_formatting.clone();
                }
            }
        }
        let follows_break = old.range.end < previous.text.byte_len()
            && previous.text.byte_chunk_at(old.range.end).first() == Some(&b'\n');
        let precedes_break = old.range.start > 0
            && previous.text.byte_chunk_at(old.range.start - 1).first() == Some(&b'\n');
        let witness = first_surviving_byte(&old.range, &mappings)
            .map(|at| (at, false))
            .or_else(|| {
                if follows_break {
                    first_surviving_byte(&(old.range.end..old.range.end + 1), &mappings)
                        .map(|at| (at, false))
                } else if precedes_break {
                    first_surviving_byte(&(old.range.start - 1..old.range.start), &mappings)
                        .map(|at| (at, true))
                } else {
                    None
                }
            });
        let at = if let Some((witness, after_break)) = witness {
            map_surviving_byte(witness, &mappings)? + usize::from(after_break)
        } else if old.range.is_empty() && follows_break {
            let Some(mapping) = mappings.iter().find(|mapping| {
                !mapping.old.is_empty()
                    && mapping.old.start <= old.range.end
                    && old.range.end < mapping.old.end
            }) else {
                continue;
            };
            mapping.new.start
        } else if previous.blocks.len() == 1 {
            regional_blocks[0].range.start
        } else {
            continue;
        };
        let index = regional_blocks
            .partition_point(|block| block.range.start <= at)
            .saturating_sub(1);
        if let Some(block) = regional_blocks
            .get_mut(index)
            .filter(|block| block.id == 0 && at <= block.range.end)
        {
            block.id = old.id;
            block.direct_formatting = old.direct_formatting.clone();
        }
    }
    *next_projected_block_id =
        allocate_unassigned_block_ids(regional_blocks, *next_projected_block_id)?;
    Ok(())
}

/// Map source-paragraph regional blocks to the old paragraphs of the rows
/// they came from; rows a break adds get fresh identities.
fn assign_source_paragraph_block_ids(
    previous: &FormattedDocument,
    regional: &FormattedDocument,
    row_map: &RegionalRowMap,
    old_hard_lines: &Range<usize>,
    previous_region_blocks: &[Block],
    regional_blocks: &mut Vec<Block>,
    old_formatted: &Range<usize>,
    new_formatted_end: usize,
    next_projected_block_id: &mut u64,
) -> Result<(), SpliceError> {
    let regional_lines = regional.hard_lines.to_vec();
    let mut used = std::collections::BTreeSet::new();
    let last = regional_blocks.len().saturating_sub(1);
    for (index, candidate) in regional_blocks.iter_mut().enumerate() {
        let line = regional_lines
            .partition_point(|line| line.range.start <= candidate.range.start)
            .saturating_sub(1);
        // A row a break adds takes its paragraph properties from the row
        // it was split from, and a fresh identity.
        let mapped = row_map.old_line(line);
        let old_line = previous
            .hard_lines
            .get(old_hard_lines.start + mapped.unwrap_or(row_map.first_edited))
            .ok_or(BlockIdentityError::InvalidProjection)?;
        let old = previous_region_blocks
            .iter()
            .find(|block| {
                block.range.start <= old_line.range.start && old_line.range.start <= block.range.end
            })
            .ok_or(BlockIdentityError::InvalidProjection)?;
        candidate.range = shift_region_range(&candidate.range, old_formatted.start)?;
        if index == 0 && old.range.start < old_formatted.start {
            candidate.range.start = old.range.start;
        }
        if index == last {
            let tail = previous_region_blocks
                .last()
                .ok_or(BlockIdentityError::InvalidProjection)?;
            if tail.range.end > old_formatted.end {
                candidate.range.end = tail.range.end - old_formatted.end + new_formatted_end;
            }
        }
        candidate.id = if mapped.is_none() {
            0
        } else if used.insert(old.id) {
            old.id
        } else {
            old_line.id
        };
        used.insert(candidate.id);
        candidate.direct_formatting = old.direct_formatting.clone();
        if previous
            .style_sheet
            .configuration_deleted(&candidate.style, true)
        {
            candidate.style = previous.style_sheet.base_paragraph.clone();
        }
    }
    *next_projected_block_id =
        allocate_unassigned_block_ids(regional_blocks, *next_projected_block_id)?;
    Ok(())
}

/// Pair regional blocks one-to-one with the old blocks of the region.
fn assign_matched_block_ids(
    previous: &FormattedDocument,
    regional: &FormattedDocument,
    previous_region_blocks: &[Block],
    regional_blocks: &mut [Block],
    old_formatted: &Range<usize>,
    partial_preserved_block: bool,
) -> Result<(), SpliceError> {
    for (candidate, old) in regional_blocks.iter_mut().zip(previous_region_blocks) {
        candidate.range = shift_region_range(&candidate.range, old_formatted.start)?;
        if partial_preserved_block {
            candidate.range =
                old.range.start..old.range.end - old_formatted.len() + regional.text_len();
        }
        candidate.id = old.id;
        candidate.direct_formatting = old.direct_formatting.clone();
        if previous
            .style_sheet
            .configuration_deleted(&candidate.style, true)
        {
            candidate.style = previous.style_sheet.base_paragraph.clone();
        }
    }
    Ok(())
}

fn contained_interval_indices<T>(
    store: &IntervalRangeStore<T>,
    region: &Range<usize>,
) -> Result<Range<usize>, SpliceError>
where
    T: RangedItem + Clone,
{
    if store
        .query_overlapping(region)
        .iter()
        .any(|item| item.range().start < region.start || item.range().end > region.end)
    {
        return Err(SpliceError::Declined(
            "a record crosses the region boundary",
        ));
    }
    let start = store.partition_point_start(region.start);
    let mut end = store.partition_point_start(region.end);
    if region.is_empty() {
        // An empty paragraph has real point annotations even though its
        // character extent is empty. Replacing that body consumes its caret
        // seed; retaining it would shift it past generated closing tags and
        // send continued typing outside the original inline formatting.
        while store.get(end).is_some_and(|item| item.range() == region) {
            end += 1;
        }
    }
    let indices = start..end;
    if store
        .get_range(&indices)
        .ok_or(BlockIdentityError::InvalidProjection)?
        .iter()
        .any(|item| item.range().start < region.start || item.range().end > region.end)
    {
        return Err(SpliceError::Declined(
            "a record crosses the region boundary",
        ));
    }
    Ok(indices)
}

/// Find records which can remain on the persistent index's shared prefix and
/// lazily shifted suffix. A line-local parser deliberately sees complete hard
/// lines, but changing one scalar must not consequently replace every
/// per-scalar provenance record in a long line.
fn shared_transformed_edges<T>(
    old: &[T],
    new: &[T],
    prefix_matches: impl Fn(&T, &T) -> bool,
    suffix_matches: impl Fn(&T, &T) -> bool,
) -> (usize, usize) {
    let prefix = old
        .iter()
        .zip(new)
        .take_while(|(old, new)| prefix_matches(old, new))
        .count();
    let suffix_limit = old.len().min(new.len()).saturating_sub(prefix);
    let suffix = old[prefix..]
        .iter()
        .rev()
        .zip(new[prefix..].iter().rev())
        .take(suffix_limit)
        .take_while(|(old, new)| suffix_matches(old, new))
        .count();
    (prefix, suffix)
}

fn transformed_provenance_eq(
    old: &ProvenanceRun,
    new: &ProvenanceRun,
    old_formatted_end: usize,
    new_formatted_end: usize,
    old_source_end: usize,
    new_source_end: usize,
) -> bool {
    let formatted_shift = new_formatted_end as i128 - old_formatted_end as i128;
    let source_shift = new_source_end as i128 - old_source_end as i128;
    old.is_divisible() == new.is_divisible()
        && old
            .with_transform(
                shift_range_i128(&old.formatted, formatted_shift).unwrap_or(0..0),
                source_shift,
                None,
            )
            .is_some_and(|shifted| shifted == *new)
}

fn validate_source_neighbors<T>(
    store: &IntervalRangeStore<T>,
    replaced: &Range<usize>,
    old_source: &Range<usize>,
    source_range: impl Fn(&T) -> &Range<usize>,
) -> Result<(), SpliceError>
where
    T: RangedItem + Clone,
{
    if replaced.start > 0 {
        let preceding = store
            .get(replaced.start - 1)
            .ok_or(BlockIdentityError::InvalidProjection)?;
        if source_range(&preceding).end > old_source.start {
            return Err(SpliceError::Declined(
                "a neighbor's source overlaps the region",
            ));
        }
    }
    if replaced.end < store.len() {
        let following = store
            .get(replaced.end)
            .ok_or(BlockIdentityError::InvalidProjection)?;
        if source_range(&following).start < old_source.end {
            return Err(SpliceError::Declined(
                "a neighbor's source overlaps the region",
            ));
        }
    }
    Ok(())
}

fn shift_region_range(
    range: &Range<usize>,
    destination_start: usize,
) -> Result<Range<usize>, BlockIdentityError> {
    Ok(destination_start
        .checked_add(range.start)
        .ok_or(BlockIdentityError::InvalidProjection)?
        ..destination_start
            .checked_add(range.end)
            .ok_or(BlockIdentityError::InvalidProjection)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::{measure_document_work, Document, FORMATTED_TEXT_BUFFER_BYTES};

    #[test]
    fn regional_text_proof_checks_the_last_byte_without_flattening_the_fragment() {
        let prefix = "x".repeat(FORMATTED_TEXT_BUFFER_BYTES);
        let previous = Document::new("é!🙂");
        let target = Document::new(format!("é{prefix}a🙂"));
        let region = Document::new(format!("{prefix}a"));
        let changed = Document::new(format!("{prefix}b"));
        let verify = |doc: &Document| {
            regional_text_end(
                previous.projection(),
                doc.projection(),
                &(2..3),
                target.projection().text_tree(),
            )
        };
        let (_, work) = measure_document_work(|| {
            assert_eq!(verify(&region), Ok(2 + prefix.len() + 1));
            assert!(matches!(verify(&changed), Err(SpliceError::Declined(_))));
        });
        assert_eq!(work.formatted_compatibility_materialized_bytes, 0);
    }
}
