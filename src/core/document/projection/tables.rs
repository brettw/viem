use super::*;

impl FormattedDocument {
    pub fn tables(&self) -> &super::super::TableRows<super::super::MarkdownTable> {
        &self.tables
    }
    pub(in crate::document) fn extract_table_row(
        &self,
        index: usize,
        source_delta: i128,
        source: Range<usize>,
    ) -> Option<(
        Self,
        super::super::MarkdownTableRow,
        super::super::MarkdownTableSourceRow,
    )> {
        let table = self.tables.first()?;
        let row = table.rows.get(index)?;
        let range = row.range.clone();
        let source_row = table
            .source_rows
            .get(if index == 0 { 0 } else { index + 1 })?;
        let text = self.text.slice(range.clone()).ok()?;
        let mut blocks = self.blocks.query_touching(&range);
        blocks.retain(|block| range.start <= block.range.start && block.range.end <= range.end);
        for block in &mut blocks {
            block.range = shift_range_i128(&block.range, -(range.start as i128))?;
        }
        let mut styles = self.styles.query_touching(&range);
        styles.retain(|span| range.start <= span.range.start && span.range.end <= range.end);
        for span in &mut styles {
            span.range = shift_range_i128(&span.range, -(range.start as i128))?;
        }
        let mut provenance = self.provenance.query_touching(&range, &self.text);
        provenance
            .retain(|span| range.start <= span.formatted.start && span.formatted.end <= range.end);
        for span in &mut provenance {
            span.formatted = shift_range_i128(&span.formatted, -(range.start as i128))?;
            span.source = shift_range_i128(&span.source, source_delta)?;
        }
        let diagnostics = self
            .decoding_diagnostics
            .query_touching(&range)
            .into_iter()
            .filter(|item| {
                range.start <= item.formatted_range.start && item.formatted_range.end <= range.end
            })
            .map(|item| {
                item.with_transform(
                    shift_range_i128(&item.formatted_range, -(range.start as i128))?,
                    source_delta,
                    None,
                )
            })
            .collect::<Option<Vec<_>>>()?;
        // A row must own complete blocks. Otherwise reject this local
        // candidate so the caller reprojects the ordinary edit instead.
        validate_block_partition(text.as_str(), &blocks).ok()?;
        let mut projection = Self::from_parts(
            self.revision,
            text,
            blocks,
            styles,
            provenance,
            diagnostics,
            self.style_sheet.as_ref().clone(),
            source.start,
            source.end,
        );
        projection.inline_images = IntervalRangeStore::new(
            self.inline_images
                .query_overlapping(&range)
                .into_iter()
                .map(|image| {
                    image.with_transform(
                        shift_range_i128(&image.range, -(range.start as i128))?,
                        source_delta,
                        None,
                    )
                })
                .collect::<Option<Vec<_>>>()?,
        );
        projection.inline_references = IntervalRangeStore::new(
            self.inline_references
                .query_overlapping(&range)
                .into_iter()
                .map(|item| {
                    item.with_transform(
                        shift_range_i128(&item.range, -(range.start as i128))?,
                        source_delta,
                        None,
                    )
                })
                .collect::<Option<Vec<_>>>()?,
        );
        let lines = self
            .hard_lines
            .query_touching(&range)
            .into_iter()
            .filter(|line| range.start <= line.range.start && line.range.end <= range.end)
            .map(|line| shift_range_i128(&line.range, -(range.start as i128)))
            .collect::<Option<Vec<_>>>()?;
        projection.install_hard_line_partition(lines);
        let mut row = row.with_transform(0..range.len(), source_delta, None)?;
        row.source_range = source.clone();
        let mut source_row = source_row.with_transform(0..range.len(), source_delta, None)?;
        source_row.source_range = source;
        Some((projection, row, source_row))
    }
    pub(in crate::document) fn replace_table_row_metadata(
        &mut self,
        table_id: u64,
        index: usize,
        mut row: super::super::MarkdownTableRow,
        source_row: super::super::MarkdownTableSourceRow,
    ) -> Option<RangeSpliceStats> {
        let table_index = self.tables.index_touching_point(row.range.start)?;
        let mut table = self
            .tables
            .get(table_index)
            .filter(|table| table.id == table_id)?
            .clone();
        let old = table.rows.get(index)?;
        row.id = old.id;
        for (new, old) in row.cells.iter_mut().zip(&old.cells) {
            new.id = old.id;
        }
        let mut stats = RangeSpliceStats::default();
        table.rows =
            table
                .rows
                .splice_transformed(index..index + 1, vec![row], 0, 0, 0, 0, &mut stats)?;
        let source_index = index + usize::from(table.html.is_none() && index != 0);
        table.source_rows = table.source_rows.splice_transformed(
            source_index..source_index + 1,
            vec![source_row],
            0,
            0,
            0,
            0,
            &mut stats,
        )?;
        self.tables = self.tables.splice_transformed(
            table_index..table_index + 1,
            vec![table],
            0,
            0,
            0,
            0,
            &mut stats,
        )?;
        Some(stats)
    }
    pub(in crate::document) fn extend_table_terminal_source(&mut self, end: usize) {
        // A local parse of a pipe-table edit can produce HTML on promotion.
        // Its source ranges already end at </tr> and </table>. Only pipe
        // rows own their line endings, including a final delimiter row.
        let Some(table) = self
            .tables
            .iter_mut()
            .last()
            .filter(|table| table.html.is_none())
        else {
            return;
        };
        table.source_range.end = end;
        if let Some(source_row) = table.source_rows.iter_mut().last() {
            source_row.source_range.end = end;
            if !source_row.delimiter {
                if let Some(row) = table.rows.iter_mut().last() {
                    row.source_range.end = end;
                }
            }
        }
    }
    pub fn table_at(&self, offset: usize) -> Option<&super::super::MarkdownTable> {
        self.tables.get(self.tables.index_touching_point(offset)?)
    }
    /// A caption or foster-parented block is outside the cell grid but
    /// inside the table's source. It never supplies a cell target.
    pub fn table_prelude_at(&self, offset: usize) -> Option<&super::super::MarkdownTable> {
        let grid = self.tables.get(self.tables.partition_point_start(offset))?;
        let back = grid.range.start.checked_sub(offset)?;
        (back > 0 && back <= grid.html.as_ref()?.prelude_len).then_some(grid)
    }
    /// Lookup for a table selection with no surviving text location. For a
    /// known offset, descend from table_at instead of walking nested grids.
    pub(crate) fn table_by_id(&self, id: u64) -> Option<&super::super::MarkdownTable> {
        fn nested(
            parent: &super::super::MarkdownTable,
            id: u64,
        ) -> Option<&super::super::MarkdownTable> {
            parent
                .rows
                .iter()
                .flat_map(|row| &row.cells)
                .filter_map(|cell| cell.nested.as_ref())
                .flat_map(|tables| tables.iter())
                .find_map(|table| {
                    if table.id == id {
                        Some(table)
                    } else {
                        nested(table, id)
                    }
                })
        }
        self.tables
            .iter()
            .find(|table| table.id == id)
            .or_else(|| self.tables.iter().find_map(|table| nested(table, id)))
    }
    pub fn table_cell_at(
        &self,
        offset: usize,
    ) -> Option<(
        &super::super::MarkdownTable,
        &super::super::MarkdownTableRow,
        &super::super::MarkdownTableCell,
    )> {
        let table = self.table_at(offset)?;
        let (row, cell) = table.cell_at(offset)?;
        Some((table, row, cell))
    }
    /// Include source-only table syntax such as pipes and the delimiter row.
    pub fn range_intersects_table(&self, range: &Range<usize>) -> bool {
        if range.is_empty() {
            return self.table_at(range.start).is_some();
        }
        self.tables
            .get(self.tables.partition_point_end(range.start))
            .is_some_and(|table| table.range.start < range.end)
    }
    pub(super) fn rebuild_table_presentation_lines(&mut self) {
        if self.tables.is_empty() {
            self.table_lines = None;
            return;
        }
        let tables = (0..self.tables.len()).map(|ordinal| {
            let table = self.tables.get_owned(ordinal).expect("table ordinal");
            // This full scan needs transient records, not a borrowed cache
            // entry and lookup path for every row in the snapshot.
            let rows = table
                .rows
                .get_range(&(0..table.rows.len()))
                .expect("table row range");
            (
                table.range,
                rows.into_iter()
                    .filter(|row| row.has_content_cells())
                    .map(|row| HardLine {
                        id: row.id,
                        range: row.range,
                        separator_length: 1,
                    }),
            )
        });
        self.table_lines = Some(table_presentation_lines(&self.hard_lines, tables));
    }
    pub(super) fn install_table_ids(
        &mut self,
        next_id: u64,
        previous: Option<&Self>,
        patches: &[super::super::SourcePatch],
    ) -> Result<u64, BlockIdentityError> {
        self.install_table_ids_in(
            next_id,
            previous.map(|previous| (previous, 0..previous.tables.len())),
            0..self.tables.len(),
            patches,
        )
    }
    pub(super) fn install_table_ids_in(
        &mut self,
        mut next_id: u64,
        previous: Option<(&Self, Range<usize>)>,
        indices: Range<usize>,
        patches: &[super::super::SourcePatch],
    ) -> Result<u64, BlockIdentityError> {
        let mut nested_locations = None;
        let replacing_all = indices == (0..self.tables.len());
        let mut tables = if replacing_all {
            std::mem::take(&mut self.tables).into_vec()
        } else {
            self.tables
                .get_range(&indices)
                .ok_or(BlockIdentityError::InvalidProjection)?
        };
        let mut previous_cells = std::collections::HashMap::new();
        let mut previous_table_rows = Vec::new();
        let mut previous_empty_rows = std::collections::HashMap::new();
        // A structural edit can split one table into several tables whose
        // retained rows all name the same former owner. Only one successor
        // may inherit that table identity.
        let mut table_ids = tables
            .iter()
            .filter(|table| table.rows.is_frozen())
            .map(|table| table.id)
            .collect::<std::collections::HashSet<_>>();
        if let Some((previous, previous_indices)) = previous {
            // Source and formatted coordinates can both move during an edit.
            // The caller supplies the old region; matching new offsets against
            // old tables would lose untouched row and cell identities.
            // Keep the borrowed identity maps tied to one-off row vectors so
            // reconciliation does not populate the previous snapshot's cache.
            for table in previous
                .tables
                .get_range(&previous_indices)
                .ok_or(BlockIdentityError::InvalidProjection)?
            {
                let rows = table
                    .rows
                    .get_range(&(0..table.rows.len()))
                    .ok_or(BlockIdentityError::InvalidProjection)?;
                previous_table_rows.push((table.id, rows));
            }
            for (table_id, rows) in &previous_table_rows {
                for (index, row) in rows.iter().enumerate() {
                    if !row.has_content_cells() {
                        previous_empty_rows.insert((*table_id, index), row.id);
                    }
                    for cell in &row.cells {
                        if row.html.is_none() || !cell.missing {
                            previous_cells.insert(cell.id, (*table_id, row));
                        }
                    }
                }
            }
        }
        for table in &mut tables {
            if table.rows.is_frozen() {
                continue;
            }
            let mut table_previous = None;
            let mut empty_rows = Vec::new();
            for (index, row) in table.rows.iter_mut().enumerate() {
                if !row.has_content_cells() {
                    empty_rows.push(index);
                    continue;
                }
                let old_row = row
                    .cells
                    .iter()
                    .filter(|cell| row.html.is_none() || !cell.missing)
                    .find_map(|cell| {
                        self.blocks
                            .get(
                                self.blocks
                                    .partition_point_start(cell.range.start + 1)
                                    .saturating_sub(1),
                            )
                            .and_then(|block| previous_cells.get(&block.id).copied())
                    });
                if let Some((old_table, _)) = old_row {
                    table_previous = Some(old_table);
                }
                for cell in &mut row.cells {
                    if row.html.is_some() && cell.missing {
                        continue;
                    }
                    cell.id = self
                        .blocks
                        .get(
                            self.blocks
                                .partition_point_start(cell.range.start + 1)
                                .saturating_sub(1),
                        )
                        .map_or(0, |block| block.id);
                    if cell.nested.is_some() {
                        let previous = previous_cells
                            .get(&cell.id)
                            .and_then(|(_, row)| row.cells.iter().find(|old| old.id == cell.id));
                        let locations = nested_locations.get_or_insert_with(|| {
                            markdown_html_tables::NestedLocations::new(patches)
                        });
                        markdown_html_tables::assign_nested_ids(
                            cell,
                            previous,
                            locations,
                            &mut next_id,
                        )?;
                    }
                }
                row.id = if let Some((_, previous)) = old_row {
                    previous.id
                } else if let Some(cell) = row
                    .cells
                    .iter()
                    .find(|cell| row.html.is_none() || !cell.missing)
                {
                    cell.id
                } else {
                    return Err(BlockIdentityError::InvalidProjection);
                };
            }
            // Empty and entirely covered HTML rows have no block of their
            // own. Resolve their owner from the surviving cell blocks first,
            // including when the grid starts with an empty row. Hidden syntax
            // edits before a table can shift every source range without
            // changing any of these identities.
            for index in empty_rows {
                table.rows[index].id = if let Some(id) =
                    table_previous.and_then(|owner| previous_empty_rows.remove(&(owner, index)))
                {
                    id
                } else {
                    let id = next_id;
                    next_id = next_id
                        .checked_add(1)
                        .ok_or(BlockIdentityError::Exhausted)?;
                    id
                };
            }
            table.id = table_previous
                .filter(|id| !table_ids.contains(id))
                .unwrap_or_else(|| table.rows.first().map_or(0, |row| row.id));
            if !table_ids.insert(table.id) {
                table.id = next_id;
                next_id = next_id
                    .checked_add(1)
                    .ok_or(BlockIdentityError::Exhausted)?;
                table_ids.insert(table.id);
            }
            table.rows.freeze();
            table.source_rows.freeze();
        }
        if replacing_all {
            self.tables = tables.into();
            self.tables.freeze();
        } else {
            self.tables = self
                .tables
                .splice_transformed(
                    indices,
                    tables,
                    0,
                    0,
                    0,
                    0,
                    &mut RangeSpliceStats::default(),
                )
                .ok_or(BlockIdentityError::InvalidProjection)?;
        }
        Ok(next_id)
    }
}

/// Presentation lines: the hard lines with each table's lines replaced by its
/// content rows.
pub(super) fn table_presentation_lines<R: IntoIterator<Item = HardLine>>(
    hard_lines: &OrderedRangeStore<HardLine>,
    tables: impl IntoIterator<Item = (Range<usize>, R)>,
) -> OrderedRangeStore<HardLine> {
    let mut presentation = Vec::new();
    let mut index = 0;
    for (range, rows) in tables {
        while let Some(line) = hard_lines
            .get(index)
            .filter(|line| line.range.start < range.start)
        {
            presentation.push(line);
            index += 1;
        }
        presentation.extend(rows);
        while hard_lines
            .get(index)
            .is_some_and(|line| line.range.start <= range.end)
        {
            index += 1;
        }
    }
    presentation.extend((index..hard_lines.len()).map(|index| hard_lines.get(index).unwrap()));
    OrderedRangeStore::new(presentation)
}
