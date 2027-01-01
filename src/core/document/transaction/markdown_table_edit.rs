//! Verified table source transactions. Structural edits patch only affected
//! rows/cells; original source remains the serialization authority.
use super::*;
use crate::document::{BlockKind, MarkdownTable, TableAlignment, TableEditIntent};

pub(super) fn unsupported(reason: &'static str) -> ModelTransactionError {
    DocumentError::UnsupportedTableEdit(reason).into()
}
impl Document {
    /// Resolve a Preview sort inside one table to complete source body rows.
    /// Header spelling and delimiter syntax are never sortable records.
    pub fn preview_table_sort_range(
        &self,
        text: Range<usize>,
        source: Option<&Range<usize>>,
    ) -> Result<Option<Range<usize>>, DocumentError> {
        if !self.format().is_markdown() {
            return Ok(None);
        }
        self.validate_range(&text)?;
        let tables = self.projection().tables();
        let index = if let Some(source) = source {
            tables.partition_point(|table| table.source_range.end <= source.start)
        } else {
            tables.partition_point_end(text.start)
        };
        let Some(table) = tables.get(index).filter(|table| {
            if let Some(source) = source {
                table.source_range.start < source.end
            } else {
                table.range.start < text.end || text.is_empty() && table.range.contains(&text.start)
            }
        }) else {
            return Ok(None);
        };
        let contained = if let Some(source) = source {
            table.source_range.start <= source.start && source.end <= table.source_range.end
        } else {
            table.range.start <= text.start && text.end <= table.range.end
        };
        if !contained {
            return Err(DocumentError::UnsupportedTableEdit(
                "Sorting in Markdown Preview requires a range entirely inside one table or entirely outside tables.",
            ));
        }
        let source = if let Some(source) = source {
            source.clone()
        } else {
            let first = table.rows.partition_point(|row| row.range.end < text.start);
            let last = table
                .rows
                .partition_point(|row| row.range.start < text.end)
                .max(first + 1)
                - 1;
            table.rows[first].source_range.start..table.rows[last].source_range.end
        };
        if table.html.is_some() {
            return Err(DocumentError::UnsupportedTableEdit(
                "Sorting HTML table markup is unavailable in Preview.",
            ));
        }
        let body_start = table.source_rows[1].source_range.end;
        let start = source.start.max(body_start);
        Ok(Some(start..source.end.max(start)))
    }

    pub fn can_insert_table(&self, range: Range<usize>) -> bool {
        if !self.format().is_markdown() || self.validate_range(&range).is_err() {
            return false;
        }
        if self
            .projection()
            .tables()
            .iter()
            .any(|table| table.range.start <= range.end && range.start <= table.range.end)
        {
            return false;
        }
        let blocks = self.projection().blocks_for_region(&range);
        if blocks
            .iter()
            .any(|block| block.style.is_code_block() || block.markdown_html)
        {
            return false;
        }
        if let Some(first) = blocks.first() {
            if blocks.iter().any(|block| {
                block.containers != first.containers || block.quote_depth != first.quote_depth
            }) {
                return false;
            }
        }
        !self
            .projection()
            .style_spans_for_region(&range)
            .iter()
            .any(|span| {
                span.range.start <= range.start
                    && range.start < span.range.end
                    && matches!(
                        span.application,
                        StyleApplication::Semantic(SemanticInlineStyle::Code)
                    )
            })
    }
    /// Prepare one table action and its exact caret in the candidate snapshot.
    pub fn prepare_table_edit(
        &self,
        document: DocumentId,
        revision: Revision,
        intent: TableEditIntent,
    ) -> Result<(PreparedModelTransaction, usize), ModelTransactionError> {
        let result = self.prepare_table_edit_once(document, revision, intent.clone());
        // A table written without outer pipes can't always gain or lose a
        // column in place: one remaining column needs a pipe to stay a table,
        // and a new first cell would become a leading pipe. Spell the outer
        // pipes first, then retry the action on that table.
        let table = match &intent {
            TableEditIntent::InsertColumn { table, .. }
            | TableEditIntent::DeleteColumns { table, .. } => *table,
            _ => return result,
        };
        if !matches!(
            result,
            Err(ModelTransactionError::Document(
                DocumentError::VerificationFailed
            ))
        ) {
            return result;
        }
        let Some(index) = self
            .projection()
            .tables()
            .iter()
            .position(|value| value.id == table)
        else {
            return result;
        };
        if self.projection().tables()[index].html.is_some() {
            return result;
        }
        let pipes =
            self.table_outer_pipe_patches(self.projection().tables().get(index).expect("table"))?;
        if pipes.is_empty() {
            return result;
        }
        let mut scratch = self.scratch_document();
        let mut composition = super::replacement::PatchComposition::new(self.source_byte_len());
        let mut apply = |scratch: &mut Document,
                         prepared: PreparedModelTransaction|
         -> Result<(), ModelTransactionError> {
            for patch in prepared.summary.source_patches.iter().rev() {
                composition.splice(patch.range(), patch.replacement());
            }
            scratch.commit_model_transaction(prepared)?;
            Ok(())
        };
        let prepared = scratch.prepare_reprojected_source_patches(pipes)?;
        apply(&mut scratch, prepared)?;
        let piped = scratch
            .projection()
            .tables()
            .get(index)
            .ok_or(DocumentError::VerificationFailed)?
            .id;
        let retried = match intent {
            TableEditIntent::InsertColumn { column, after, .. } => TableEditIntent::InsertColumn {
                table: piped,
                column,
                after,
            },
            TableEditIntent::DeleteColumns { columns, .. } => TableEditIntent::DeleteColumns {
                table: piped,
                columns,
            },
            _ => unreachable!(),
        };
        let (prepared, caret) =
            scratch.prepare_table_edit_once(scratch.id(), scratch.revision(), retried)?;
        apply(&mut scratch, prepared)?;
        let prepared = self.prepare_reprojected_source_patches(composition.source_patches())?;
        let PreparedPublication::State(candidate) = &prepared.publication else {
            return Err(DocumentError::VerificationFailed.into());
        };
        if !candidate.projection.same_text(scratch.projection()) {
            return Err(DocumentError::VerificationFailed.into());
        }
        Ok((prepared, caret))
    }

    /// Insertions that give every row of a table its leading and trailing
    /// pipe, leaving rows that already have them unchanged.
    fn table_outer_pipe_patches(
        &self,
        table: &MarkdownTable,
    ) -> Result<Vec<SourcePatch>, ModelTransactionError> {
        let mut patches = Vec::new();
        for row in table.source_rows.iter() {
            let (Some(first), Some(last)) = (row.source_cells.first(), row.source_cells.last())
            else {
                continue;
            };
            if !self
                .table_source_text(row.source_body.start..first.start)?
                .contains('|')
            {
                patches.push(SourcePatch::primary(
                    row.source_body.start..row.source_body.start,
                    self.encoding().encode_fragment("| ")?,
                ));
            }
            if !self
                .table_source_text(last.end..row.source_body.end)?
                .contains('|')
            {
                let body = self.table_source_text(row.source_body.clone())?;
                let end = row.source_body.start
                    + self
                        .encoding()
                        .encode_fragment(body.trim_end_matches([' ', '\t']))?
                        .len();
                patches.push(SourcePatch::primary(
                    end..end,
                    self.encoding().encode_fragment(" |")?,
                ));
            }
        }
        Ok(patches)
    }

    fn prepare_table_edit_once(
        &self,
        document: DocumentId,
        revision: Revision,
        intent: TableEditIntent,
    ) -> Result<(PreparedModelTransaction, usize), ModelTransactionError> {
        self.require_modifiable()?;
        if document != self.id() {
            return Err(ModelTransactionError::WrongDocument {
                expected: document,
                actual: self.id(),
            });
        }
        if revision != self.revision() {
            return Err(ModelTransactionError::StaleRevision {
                expected: revision,
                actual: self.revision(),
            });
        }
        if !self.format().is_markdown() {
            return Err(unsupported("Tables are available in Markdown documents."));
        }
        match intent {
            TableEditIntent::Insert {
                range,
                columns,
                body_rows,
            } => return self.prepare_table_insertion(range, columns, body_rows, true),
            TableEditIntent::InsertHeaderless {
                range,
                columns,
                body_rows,
            } => return self.prepare_table_insertion(range, columns, body_rows, false),
            _ => {}
        }
        if let TableEditIntent::PasteCells {
            table,
            row,
            column,
            cells,
        } = intent
        {
            return self.prepare_table_matrix_paste(table, row, column, cells);
        }
        let id = match &intent {
            TableEditIntent::Merge { table, .. } | TableEditIntent::Split { table, .. } => *table,
            TableEditIntent::InsertRow { table, .. }
            | TableEditIntent::DeleteRows { table, .. }
            | TableEditIntent::InsertColumn { table, .. }
            | TableEditIntent::DeleteColumns { table, .. }
            | TableEditIntent::SetAlignment { table, .. }
            | TableEditIntent::ClearCells { table, .. }
            | TableEditIntent::ReplaceCells { table, .. }
            | TableEditIntent::SetCellsSemanticStyle { table, .. }
            | TableEditIntent::SetCellsInlineProperty { table, .. }
            | TableEditIntent::SetCellsStrikethrough { table, .. }
            | TableEditIntent::AssignCellsNamedStyle { table, .. } => *table,
            _ => unreachable!(),
        };
        let table = self
            .projection()
            .table_by_id(id)
            .ok_or_else(|| unsupported("The table changed. Choose the table action again."))?;
        if !self
            .projection()
            .table_at(table.range.start)
            .and_then(|root| root.at_offset_with_editability(table.range.start, Some(id)))
            .is_some_and(|(_, editable)| editable)
        {
            return Err(unsupported("Edit this table in source view."));
        }
        let style_action = matches!(
            intent,
            TableEditIntent::SetCellsSemanticStyle { .. }
                | TableEditIntent::SetCellsInlineProperty { .. }
                | TableEditIntent::SetCellsStrikethrough { .. }
                | TableEditIntent::AssignCellsNamedStyle { .. }
        );
        if table.html.is_some() && !style_action
            || matches!(
                intent,
                TableEditIntent::Merge { .. } | TableEditIntent::Split { .. }
            )
        {
            return self.prepare_grid_edit(table, intent);
        }
        if table.html.as_ref().is_some_and(|html| !html.editable) {
            return Err(unsupported("Edit this table in source view."));
        }
        let mut patches = Vec::new();
        let mut target_row = 0;
        let mut target_column = 0;
        let mut expected_rows = table.rows.len();
        let mut expected_columns = table.columns.len();
        let mut remove = false;
        let encode = |value: &str| {
            self.encoding()
                .encode_fragment(value)
                .map_err(ModelTransactionError::from)
        };
        let newline = self.file_format().spelling();
        match intent.clone() {
            TableEditIntent::InsertRow { row, after, .. } => {
                if row >= table.rows.len() || row == 0 && !after {
                    return Err(unsupported("A body row can be inserted below the header."));
                }
                let index = row + usize::from(after);
                target_row = index;
                let source = if row == 0 {
                    table.source_rows[1].source_range.end
                } else if after {
                    table.rows[row].source_range.end
                } else {
                    table.rows[row].source_range.start
                };
                let prototype = &table.source_rows[if row == 0 { 1 } else { row + 1 }];
                let prefix = self
                    .table_source_text(prototype.source_range.start..prototype.source_body.start)?;
                let mut body = format!("{prefix}|{}", "  |".repeat(table.columns.len()));
                let previous = self.table_source_text(if row == 0 {
                    table.source_rows[1].source_range.clone()
                } else {
                    table.rows[row].source_range.clone()
                })?;
                if after && !previous.ends_with(['\n', '\r']) {
                    body = format!("{newline}{body}");
                } else {
                    body.push_str(newline);
                }
                patches.push(SourcePatch::primary(source..source, encode(&body)?));
                expected_rows += 1;
            }
            TableEditIntent::DeleteRows { rows, .. } => {
                if rows.is_empty() || rows.end > table.rows.len() {
                    return Err(unsupported("The selected table rows no longer exist."));
                }
                if rows == (0..table.rows.len()) {
                    remove = true;
                } else if rows.start == 0 {
                    // GFM requires a header. Keep the surviving rows as data.
                    return self.prepare_grid_edit(table, intent);
                } else {
                    for row in rows.clone() {
                        patches.push(SourcePatch::primary(
                            table.rows[row].source_range.clone(),
                            Vec::new(),
                        ));
                    }
                    expected_rows -= rows.len();
                    target_row = rows.start.min(expected_rows - 1);
                }
            }
            TableEditIntent::InsertColumn { column, after, .. } => {
                if column >= table.columns.len() {
                    return Err(unsupported("The selected table column no longer exists."));
                }
                let index = column + usize::from(after);
                target_column = index;
                for row in &table.source_rows {
                    let spelling = if row.delimiter {
                        delimiter(table.columns[column])
                    } else {
                        " ".to_owned()
                    };
                    if let Some(cell) = row.source_cells.get(index) {
                        patches.push(SourcePatch::primary(
                            cell.start..cell.start,
                            encode(&format!(" {spelling} |"))?,
                        ));
                    } else {
                        let missing = index.saturating_sub(row.source_cells.len());
                        let filler = if row.delimiter { "---" } else { "" };
                        patches.push(
                            self.table_appended_cells_patch(row, missing, &spelling, filler)?,
                        );
                    }
                }
                expected_columns += 1;
            }
            TableEditIntent::DeleteColumns { columns, .. } => {
                if columns.is_empty() || columns.end > table.columns.len() {
                    return Err(unsupported("The selected table columns no longer exist."));
                }
                if columns == (0..table.columns.len()) {
                    remove = true;
                } else {
                    for row in &table.source_rows {
                        let cells = &row.source_cells;
                        if columns.start >= cells.len() {
                            continue;
                        }
                        let last = columns.end.min(cells.len()) - 1;
                        let range = if columns.start == 0 {
                            cells[0].start
                                ..cells
                                    .get(last + 1)
                                    .map_or(cells[last].end, |next| next.start)
                        } else {
                            cells[columns.start - 1].end..cells[last].end
                        };
                        patches.push(SourcePatch::primary(range, Vec::new()));
                    }
                }
                expected_columns -= columns.len();
                target_column = columns.start.min(expected_columns.saturating_sub(1));
            }
            TableEditIntent::SetAlignment {
                columns, alignment, ..
            } => {
                if columns.is_empty() || columns.end > table.columns.len() {
                    return Err(unsupported("The selected table columns no longer exist."));
                }
                let row = &table.source_rows[1];
                for column in columns.clone() {
                    if table.columns[column] == alignment {
                        continue;
                    }
                    let range = row.source_cells.get(column).ok_or_else(|| {
                        unsupported("The selected table column no longer exists.")
                    })?;
                    let raw = self.table_source_text(range.clone())?;
                    let leading = raw.len() - raw.trim_start_matches([' ', '\t']).len();
                    let trailing = raw.len() - raw.trim_end_matches([' ', '\t']).len();
                    let body = raw.trim_matches([' ', '\t']);
                    let dashes = body.bytes().filter(|b| *b == b'-').count().max(1);
                    let marker = match alignment {
                        TableAlignment::Unspecified => "-".repeat(dashes),
                        TableAlignment::Left => format!(":{}", "-".repeat(dashes)),
                        TableAlignment::Center => format!(":{}:", "-".repeat(dashes)),
                        TableAlignment::Right => format!("{}:", "-".repeat(dashes)),
                    };
                    patches.push(SourcePatch::primary(
                        range.clone(),
                        encode(&format!(
                            "{}{}{}",
                            &raw[..leading],
                            marker,
                            &raw[raw.len() - trailing..]
                        ))?,
                    ));
                }
                if patches.is_empty() {
                    return Ok((
                        self.no_op_prepared(),
                        table.rows[0].cells[columns.start].range.start,
                    ));
                }
                target_column = columns.start;
            }
            TableEditIntent::ClearCells { rows, columns, .. }
            | TableEditIntent::ReplaceCells { rows, columns, .. }
            | TableEditIntent::SetCellsSemanticStyle { rows, columns, .. }
            | TableEditIntent::SetCellsInlineProperty { rows, columns, .. }
            | TableEditIntent::SetCellsStrikethrough { rows, columns, .. }
            | TableEditIntent::AssignCellsNamedStyle { rows, columns, .. } => {
                if rows.is_empty()
                    || columns.is_empty()
                    || rows.end > table.rows.len()
                    || columns.end > table.columns.len()
                {
                    return Err(unsupported("The cell selection changed."));
                }
                target_row = rows.start;
                target_column = columns.start;
                if let TableEditIntent::ReplaceCells {
                    anchor_row,
                    anchor_column,
                    ..
                } = &intent
                {
                    if !rows.contains(anchor_row) || !columns.contains(anchor_column) {
                        return Err(unsupported(
                            "The replacement anchor is outside the cell selection.",
                        ));
                    }
                    target_row = *anchor_row;
                    target_column = *anchor_column;
                }
                for row_index in rows.clone() {
                    for column in columns.clone() {
                        let cell = &table.rows[row_index].cells[column];
                        let replacement = match &intent {
                            TableEditIntent::ReplaceCells {
                                text,
                                anchor_row,
                                anchor_column,
                                ..
                            } if row_index == *anchor_row && column == *anchor_column => {
                                Some(self.table_literal_text(text))
                            }
                            TableEditIntent::SetCellsSemanticStyle { style, enabled, .. } => {
                                if cell.range.is_empty() {
                                    continue;
                                }
                                let prepared = self.prepare_semantic_style(
                                    cell.range.clone(),
                                    *style,
                                    *enabled,
                                )?;
                                patches.extend(prepared.summary.source_patches);
                                None
                            }
                            TableEditIntent::SetCellsInlineProperty {
                                property, enabled, ..
                            } => {
                                if cell.range.is_empty() {
                                    continue;
                                }
                                let prepared = self.prepare_inline_property(
                                    cell.range.clone(),
                                    *property,
                                    *enabled,
                                )?;
                                patches.extend(prepared.summary.source_patches);
                                None
                            }
                            TableEditIntent::SetCellsStrikethrough { enabled, .. } => {
                                if cell.range.is_empty() {
                                    continue;
                                }
                                let prepared =
                                    self.prepare_strikethrough(cell.range.clone(), *enabled)?;
                                patches.extend(prepared.summary.source_patches);
                                None
                            }
                            TableEditIntent::AssignCellsNamedStyle { style, .. } => {
                                if cell.range.is_empty() {
                                    continue;
                                }
                                let prepared = self.prepare_character_style_choice(
                                    cell.range.clone(),
                                    style.clone(),
                                )?;
                                patches.extend(prepared.summary.source_patches);
                                None
                            }
                            _ => Some(String::new()),
                        };
                        if let Some(value) = replacement {
                            if !cell.range.is_empty() || !value.is_empty() {
                                patches.extend(
                                    self.table_cell_replacement(table, row_index, column, &value)?,
                                );
                            }
                        }
                    }
                }
            }
            _ => unreachable!(),
        }
        if remove {
            patches = vec![SourcePatch::primary(table.source_range.clone(), Vec::new())];
        }
        let prepared = self.prepare_reprojected_source_patches(patches)?;
        let candidate = match &prepared.publication {
            PreparedPublication::State(state) => &state.projection,
            _ => {
                return Ok((
                    prepared,
                    table.rows[target_row].cells[target_column].range.start,
                ))
            }
        };
        let caret = if remove {
            table.range.start.min(candidate.text_tree().byte_len())
        } else {
            let candidate_table = candidate
                .table_at(table.range.start)
                .and_then(|root| root.grid_starting_at(table.source_range.start))
                // The candidate must still hold the edited table here.
                .ok_or(DocumentError::VerificationFailed)?;
            if candidate_table.rows.len() != expected_rows
                || candidate_table.columns.len() != expected_columns
            {
                return Err(DocumentError::VerificationFailed.into());
            }
            let cell = &candidate_table.rows[target_row].cells[target_column];
            if matches!(intent, TableEditIntent::ReplaceCells { .. }) {
                cell.range.end
            } else {
                cell.range.start
            }
        };
        Ok((prepared, caret))
    }
    pub(super) fn require_editable_tables(
        &self,
        indices: impl IntoIterator<Item = usize>,
    ) -> Result<(), ModelTransactionError> {
        let tables = self.projection().tables();
        if indices
            .into_iter()
            .any(|i| tables[i].html.as_ref().is_some_and(|html| !html.editable))
        {
            return Err(unsupported(
                "The selection includes a protected HTML table.",
            ));
        }
        Ok(())
    }

    pub(super) fn prepare_table_line_deletion(
        &self,
        range: &Range<usize>,
        content_end: usize,
    ) -> Result<Option<PreparedModelTransaction>, ModelTransactionError> {
        if self.format() != Format::Markdown {
            return Ok(None);
        }
        if let Some(grid) = self.projection().table_prelude_at(range.start) {
            let caption = grid.caption_range();
            if let Some(caption) =
                caption.filter(|c| c.start <= range.start && range.end <= c.end + 1)
            {
                if range.start == caption.start && range.end > caption.end {
                    if let Some(body) = grid
                        .html
                        .as_ref()
                        .and_then(|html| html.caption_body.as_ref())
                    {
                        let start = grid.source_range.start;
                        let patch =
                            SourcePatch::primary(start + body.start..start + body.end, Vec::new());
                        return self
                            .prepare_text_edits_with_patches(
                                vec![TextEdit::new(range.clone(), "")],
                                Some(vec![patch]),
                            )
                            .map(Some);
                    }
                } else if range.end <= caption.end {
                    return self
                        .prepare_text_edits(vec![TextEdit::new(range.clone(), "")])
                        .map(Some);
                }
            }
            return Err(unsupported(
                "The selected lines include protected HTML table content.",
            ));
        }
        let touched = self.line_deletion_tables(range);
        let Some(&first) = touched.first() else {
            return Ok(None);
        };
        self.require_editable_tables(touched.iter().copied())?;
        let table = self
            .projection()
            .tables()
            .get(first)
            .expect("touched table");
        // A complete table also leaves its separator and container lines to
        // ordinary line deletion, like any other selected block.
        if range.start <= table.range.start && content_end >= table.range.end
            || range.start < table.range.start
            || range.end > self.table_line_end(table)
        {
            return self
                .prepare_table_spanning_line_deletion(range, content_end, &touched)
                .map(Some);
        }
        let table_index = first;
        let first = table
            .rows
            .partition_point(|row| row.range.end < range.start);
        let last = table
            .rows
            .partition_point(|row| row.range.start < range.end);
        let mut full_rows = Vec::new();
        let mut partial = Vec::new();
        for index in first..last {
            let row = &table.rows[index];
            if !row.has_content_cells() {
                continue;
            }
            if range.start <= row.range.start && content_end >= row.range.end {
                full_rows.push(index);
                continue;
            }
            let first_cell = row
                .cells
                .partition_point(|cell| cell.range.end <= range.start);
            for cell in row.cells[first_cell..]
                .iter()
                .take_while(|cell| cell.range.start < range.end)
            {
                let selected = range.start.max(cell.range.start)..range.end.min(cell.range.end);
                if !selected.is_empty() {
                    partial.push(selected);
                }
            }
        }
        let mut scratch = self.scratch_document();
        let mut composition = super::replacement::PatchComposition::new(self.source_byte_len());
        let mut apply = |scratch: &mut Document,
                         prepared: PreparedModelTransaction|
         -> Result<(), ModelTransactionError> {
            for patch in prepared.summary.source_patches.iter().rev() {
                composition.splice(patch.range(), patch.replacement());
            }
            scratch.commit_model_transaction(prepared)?;
            Ok(())
        };
        // Later source/text ranges first; earlier immutable offsets stay valid.
        for selected in partial.into_iter().rev() {
            let prepared = scratch.prepare_text_edits(vec![TextEdit::new(selected, "")])?;
            apply(&mut scratch, prepared)?;
        }
        // Complete rows are contiguous. Delete them together so any
        // conversion to a headerless table sees only the surviving rows.
        if let (Some(&first), Some(&last)) = (full_rows.first(), full_rows.last()) {
            let table = scratch.projection().tables()[table_index].id;
            let (prepared, _) = scratch.prepare_table_edit(
                scratch.id(),
                scratch.revision(),
                TableEditIntent::DeleteRows {
                    table,
                    rows: first..last + 1,
                },
            )?;
            if !prepared.is_no_op() {
                apply(&mut scratch, prepared)?;
            }
        }
        self.prepare_reprojected_source_patches(composition.source_patches())
            .map(Some)
    }

    /// Ordinals of the tables a formatted line-deletion range touches. An
    /// empty table (one empty header cell) is touched when the range covers
    /// its boundary. At the end of the text, the range may instead begin with
    /// the separator after a table's final cell, which that table owns.
    fn line_deletion_tables(&self, range: &Range<usize>) -> Vec<usize> {
        let tables = self.projection().tables();
        let through_end =
            !range.is_empty() && range.end == self.projection().text_tree().byte_len();
        (tables.partition_point_end(range.start.saturating_sub(1))..tables.len())
            .map_while(|index| {
                let table = tables.get(index)?;
                (table.range.start < range.end).then_some((index, table))
            })
            .filter(|(_, table)| {
                range.start < table.range.end.max(table.range.start + 1)
                    || through_end && range.start == table.range.end
            })
            .map(|(index, _)| index)
            .collect()
    }

    /// The end of a table's last line, including the following block separator.
    fn table_line_end(&self, table: &MarkdownTable) -> usize {
        table.range.end + usize::from(table.range.end < self.projection().text_tree().byte_len())
    }

    /// A line deletion that crosses table boundaries composes verified steps
    /// from the end backward, so each step's earlier offsets stay valid. A
    /// partially selected table at either edge keeps the in-table rules:
    /// complete rows are deleted and partial rows are cleared. Each completely
    /// selected table first becomes a one-line placeholder heading, so the
    /// ordinary line deletion owns the remaining lines together with their
    /// container, fence and separator syntax.
    fn prepare_table_spanning_line_deletion(
        &self,
        range: &Range<usize>,
        content_end: usize,
        touched: &[usize],
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        let tables = self.projection().tables();
        let first = tables.get(touched[0]).expect("touched table").clone();
        let last = tables
            .get(*touched.last().unwrap())
            .expect("touched table")
            .clone();
        let head = (range.start > first.range.start).then_some(&first);
        let tail =
            (content_end < last.range.end && range.start < last.range.start).then_some(&last);
        let mut scratch = self.scratch_document();
        let mut sources = super::replacement::PatchComposition::new(self.source_byte_len());
        let mut formatted =
            super::replacement::PatchComposition::new(self.projection().text_tree().byte_len());
        let mut record = |scratch: &mut Document,
                          prepared: PreparedModelTransaction|
         -> Result<(), ModelTransactionError> {
            for patch in prepared.summary.source_patches.iter().rev() {
                sources.splice(patch.range(), patch.replacement());
            }
            formatted.record_formatted(&prepared)?;
            scratch.commit_model_transaction(prepared)?;
            Ok(())
        };
        let mut lines = head.map_or(range.start, |table| self.table_line_end(table))
            ..tail.map_or(range.end, |table| table.range.start);
        if let Some(table) = tail {
            let prepared = scratch
                .prepare_table_line_deletion(&(table.range.start..range.end), content_end)?
                .ok_or(DocumentError::VerificationFailed)?;
            record(&mut scratch, prepared)?;
        }
        let placeholder = "x";
        let heading = format!("# {placeholder}");
        for &index in touched.iter().rev() {
            let table = tables.get(index).expect("touched table");
            if head.is_some_and(|head| head.id == table.id)
                || tail.is_some_and(|tail| tail.id == table.id)
            {
                continue;
            }
            // Row bodies exclude container prefixes and the final line ending.
            let (Some(first_row), Some(last_row)) =
                (table.source_rows.first(), table.source_rows.last())
            else {
                return Err(DocumentError::VerificationFailed.into());
            };
            let before = scratch.projection().text_tree().byte_len();
            let patch = if table.html.is_some() {
                scratch
                    .html_table_placeholder(table, &heading)?
                    .unwrap_or(SourcePatch::primary(
                        table.source_range.clone(),
                        self.encoding().encode_fragment(&heading)?,
                    ))
            } else {
                SourcePatch::primary(
                    first_row.source_body.start..last_row.source_body.end,
                    self.encoding().encode_fragment(&heading)?,
                )
            };
            let prepared = scratch.prepare_reprojected_source_patches(vec![patch])?;
            record(&mut scratch, prepared)?;
            let text = scratch.projection().text_tree();
            let end = table.range.start + placeholder.len();
            // The substitute grows an empty one-cell table by one character.
            if text.byte_len() != before - table.range.len() + placeholder.len()
                || text
                    .slice(table.range.start..end)
                    .map_err(DocumentError::FormattedTextStorage)?
                    != placeholder
                || scratch.projection().table_at(table.range.start).is_some()
            {
                return Err(DocumentError::VerificationFailed.into());
            }
            lines.end = lines.end - table.range.len() + placeholder.len();
        }
        let through_end = range.end == self.projection().text_tree().byte_len();
        if let Some(table) = head.filter(|table| through_end && range.end > table.range.end) {
            // Deleting through the end leaves this table last. The separator
            // after its final cell has no line of its own, so truncate the
            // source after that row, keeping the artifact's final terminator.
            let row = table
                .source_rows
                .last()
                .ok_or(DocumentError::InternalInconsistency)?;
            let end = scratch
                .physical_line_at_source(scratch.source_byte_len().saturating_sub(1))?
                .content_range
                .end;
            let rows = table.rows.len();
            let body_end = if table.html.is_some() {
                table.source_range.end
            } else {
                row.source_body.end
            };
            let prepared =
                scratch.prepare_reprojected_source_patches(vec![SourcePatch::primary(
                    body_end..end.max(body_end),
                    Vec::new(),
                )])?;
            record(&mut scratch, prepared)?;
            if scratch.projection().text_tree().byte_len() != table.range.end
                || scratch
                    .projection()
                    .table_at(table.range.start)
                    .is_none_or(|kept| kept.rows.len() != rows)
            {
                return Err(DocumentError::VerificationFailed.into());
            }
        } else if !lines.is_empty() {
            if !scratch.line_deletion_tables(&lines).is_empty() {
                return Err(DocumentError::VerificationFailed.into());
            }
            let prepared = scratch.prepare_line_deletion(lines, None)?;
            record(&mut scratch, prepared)?;
        }
        if let Some(table) = head.filter(|table| range.start < table.range.end) {
            let prepared = scratch
                .prepare_table_line_deletion(&(range.start..table.range.end), table.range.end)?
                .ok_or(DocumentError::VerificationFailed)?;
            record(&mut scratch, prepared)?;
        }
        // The composed edits verify the composed patches without copying
        // either text; the steps already verified each intermediate state.
        let result = self.prepare_text_edits_with_patches(
            formatted.formatted_edits(),
            Some(sources.source_patches()),
        )?;
        let PreparedPublication::State(candidate) = &result.publication else {
            return Err(DocumentError::VerificationFailed.into());
        };
        if candidate.projection.text_tree().byte_len()
            != scratch.projection().text_tree().byte_len()
        {
            return Err(DocumentError::VerificationFailed.into());
        }
        Ok(result)
    }
    pub(super) fn table_style_fragments(
        &self,
        range: &Range<usize>,
    ) -> Result<Vec<Range<usize>>, ModelTransactionError> {
        let text = self
            .projection()
            .text_tree()
            .slice(range.clone())
            .map_err(DocumentError::FormattedTextStorage)?;
        let mut boundaries = vec![range.start, range.end];
        for span in self.projection().style_spans_for_region(range) {
            boundaries.push(span.range.start.max(range.start));
            boundaries.push(span.range.end.min(range.end));
        }
        for (at, ch) in text.char_indices() {
            if ch == '\n' {
                boundaries.push(range.start + at);
                boundaries.push(range.start + at + 1);
            }
        }
        boundaries.sort_unstable();
        boundaries.dedup();
        Ok(boundaries
            .windows(2)
            .filter_map(|pair| {
                let part = pair[0]..pair[1];
                (!part.is_empty()
                    && &text[part.start - range.start..part.end - range.start] != "\n")
                    .then_some(part)
            })
            .collect())
    }
    pub(super) fn prepare_table_semantic_style(
        &self,
        range: Range<usize>,
        style: SemanticInlineStyle,
        enabled: bool,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        // Split at inline scope boundaries and internal breaks. Each fragment
        // has a uniform inherited context, so inserting/removing its trait
        // cannot cross another Markdown scope or consume a cell separator.
        let fragments = self.table_style_fragments(&range)?;
        let mut scratch = self.scratch_document();
        let mut composition = super::replacement::PatchComposition::new(self.source_byte_len());
        for selected in fragments {
            let prepared = scratch.prepare_typing_markdown_style(selected, style, enabled)?;
            for patch in prepared.summary.source_patches.iter().rev() {
                composition.splice(patch.range(), patch.replacement());
            }
            scratch.commit_model_transaction(prepared)?;
        }
        self.prepare_source_only_patches(composition.source_patches())
    }
    pub(super) fn table_source_text(
        &self,
        range: Range<usize>,
    ) -> Result<String, ModelTransactionError> {
        let bytes = self
            .state()
            .source
            .bytes_in(range.clone())
            .ok_or(DocumentError::AmbiguousProjection)?;
        Ok(self.encoding().decode_region(&bytes, range.start)?.text)
    }
    pub(super) fn table_literal_text(&self, text: &str) -> String {
        self.table_literal_text_after(Some(""), text)
    }

    /// Cell text following `preceding` on its row (see
    /// `autolink_literal_ranges`); later lines follow a `<br>`.
    pub(in crate::document) fn table_literal_text_after(
        &self,
        preceding: Option<&str>,
        text: &str,
    ) -> String {
        // CRLF and lone CR pasted from other apps break lines like LF.
        text.split("\r\n")
            .flat_map(|part| part.split(['\n', '\r']))
            .enumerate()
            .map(|(index, line)| {
                let leading = line.len() - line.trim_start_matches([' ', '\t']).len();
                let trailing = line.trim_end_matches([' ', '\t']).len().max(leading);
                let spaces = |value: &str| {
                    value
                        .chars()
                        .map(|ch| if ch == ' ' { "&#32;" } else { "&#9;" })
                        .collect::<String>()
                };
                let mut before = if index == 0 {
                    preceding.map(str::to_owned)
                } else {
                    Some("<br>".to_owned())
                };
                if let Some(before) = &mut before {
                    before.push_str(&spaces(&line[..leading]));
                }
                let mut body = super::super::projection::escape_markdown_prose_in_encoding(
                    before.as_deref(),
                    &line[leading..trailing],
                    self.encoding(),
                )
                .replace('|', "\\|");
                // GFM removes the backslash before a pipe ahead of inline
                // parsing, so an escaped backslash (`\\`) that meets the cell's
                // closing pipe would escape that pipe and merge two cells.
                // A character reference keeps a final backslash literal.
                if line[leading..trailing].ends_with('\\') && body.ends_with("\\\\") {
                    body.truncate(body.len() - 2);
                    body.push_str("&#92;");
                }
                format!(
                    "{}{}{}",
                    spaces(&line[..leading]),
                    body,
                    spaces(&line[trailing..])
                )
            })
            .collect::<Vec<_>>()
            .join("<br>")
    }

    fn table_cell_replacement(
        &self,
        table: &MarkdownTable,
        row: usize,
        column: usize,
        value: &str,
    ) -> Result<Vec<SourcePatch>, ModelTransactionError> {
        let cell = &table.rows[row].cells[column];
        let source_row = &table.source_rows[if row == 0 { 0 } else { row + 1 }];
        if !cell.missing {
            let first = column == 0
                && !self
                    .table_source_text(source_row.source_body.start..cell.source_range.start)?
                    .contains('|');
            let last = column + 1 == source_row.source_cells.len()
                && !self
                    .table_source_text(cell.source_range.end..source_row.source_body.end)?
                    .contains('|');
            let value = format!(
                "{}{}{}",
                if first { "| " } else { "" },
                value,
                if last { " |" } else { "" }
            );
            return Ok(vec![SourcePatch::primary(
                cell.source_range.clone(),
                self.encoding().encode_fragment(&value)?,
            )]);
        }
        let missing = column.saturating_sub(source_row.source_cells.len());
        Ok(vec![self.table_appended_cells_patch(
            source_row, missing, value, "",
        )?])
    }

    /// Append `missing` cells spelled `filler` (a delimiter row's cells need
    /// their dashes) and then one cell spelled `value` to a
    /// row. After a trailing pipe the new cells follow it in the row's own
    /// `| value |` spelling; a row without one gains it, so that its last
    /// cell can't be read as the outer pipe.
    fn table_appended_cells_patch(
        &self,
        row: &crate::document::MarkdownTableSourceRow,
        missing: usize,
        value: &str,
        filler: &str,
    ) -> Result<SourcePatch, ModelTransactionError> {
        let at = row
            .source_cells
            .last()
            .map_or(row.source_body.end, |cell| cell.end);
        let rest = self.table_source_text(at..row.source_body.end)?;
        let skipped = format!(" {filler} |").repeat(missing);
        let (at, text) = if let Some(pipe) = rest.rfind('|') {
            let after = at + self.encoding().encode_fragment(&rest[..pipe + 1])?.len();
            (after, format!("{skipped} {value} |"))
        } else {
            (at, format!(" |{skipped} {value} |"))
        };
        Ok(SourcePatch::primary(
            at..at,
            self.encoding().encode_fragment(&text)?,
        ))
    }
    fn prepare_table_insertion(
        &self,
        range: Range<usize>,
        columns: usize,
        body_rows: usize,
        include_header: bool,
    ) -> Result<(PreparedModelTransaction, usize), ModelTransactionError> {
        self.validate_range(&range)?;
        if columns == 0 || columns > 20 || body_rows == 0 || body_rows > 50 {
            return Err(unsupported("Choose 1–20 columns and 1–50 body rows."));
        }
        if !self.can_insert_table(range.clone()) {
            return Err(unsupported(
                "A table cannot be inserted inside another table or literal code.",
            ));
        }
        let block = self
            .projection()
            .blocks_for_region(&(range.start..range.start))
            .into_iter()
            .find(|block| block.range.start <= range.start && range.start <= block.range.end);
        let source = if range.is_empty() {
            let owner = block.as_ref().ok_or(DocumentError::AmbiguousProjection)?;
            let at = self.insertion_site(
                owner,
                range.start,
                BoundaryAffinity::Downstream,
                InsertionKind::Block,
            )?;
            at..at
        } else {
            self.projection()
                .source_range(range.clone())
                .ok_or(DocumentError::AmbiguousProjection)?
        };
        let newline = "\n";
        let mut prefix = String::new();
        let mut bare_item_start = false;
        if let Some(block) = &block {
            prefix = "> ".repeat(block.quote_depth);
            if block.list_level().is_some() {
                let (owner, decoded, continuation) =
                    self.markdown_list_continuation_context(range.start)?;
                prefix = continuation;
                bare_item_start = block.range.is_empty()
                    && owner.id == block.id
                    && !decoded.text.ends_with([' ', '\t']);
            }
        }
        let physical = self
            .state()
            .source_hard_lines
            .line_at_offset(source.start)
            .and_then(|index| self.state().source_hard_lines.get(index))
            .ok_or(DocumentError::AmbiguousProjection)?;
        let at_paragraph_start = block.as_ref().is_some_and(|block| {
            range.is_empty()
                && range.start == block.range.start
                && matches!(
                    block.kind,
                    BlockKind::Paragraph | BlockKind::Heading(_) | BlockKind::ListItem { .. }
                )
        });
        let mut body = if bare_item_start {
            " ".to_owned()
        } else {
            String::new()
        };
        let needs_before = !at_paragraph_start
            && source.start
                > self
                    .state()
                    .source_hard_lines
                    .get(0)
                    .map_or(0, |range| range.start);
        // HTML table tags after a task checkbox are inline text. Start
        // that block on a continuation line in the same item.
        let after_task = !include_header
            && at_paragraph_start
            && block
                .as_ref()
                .is_some_and(|block| block.task_checkbox.is_some());
        if after_task {
            // A checkbox alone followed by a blank line ends the item.
            // Keep its first paragraph so the table and the retained
            // continuation belong to the original task.
            body.push_str("<span></span>");
        }
        if needs_before || after_task {
            body.push_str(newline);
            body.push_str(&prefix);
            body.push_str(newline);
            body.push_str(&prefix);
        }
        let physical_start = physical.start;
        if !needs_before && source.start == physical_start {
            body.push_str(&prefix);
        }
        let line = format!("{newline}{prefix}");
        let header = if include_header {
            format!(
                "|{}{line}|{}",
                "  |".repeat(columns),
                " --- |".repeat(columns)
            )
        } else {
            "<table><tbody>".to_owned()
        };
        body.push_str(&header);
        let row = if include_header {
            format!("|{}", "  |".repeat(columns))
        } else {
            format!("<tr>{}</tr>", "<td></td>".repeat(columns))
        };
        for _ in 0..body_rows {
            body.push_str(&line);
            body.push_str(&row);
        }
        if !include_header {
            body.push_str(&line);
            body.push_str("</tbody></table>");
        }
        body.push_str(newline);
        body.push_str(&prefix);
        body.push_str(newline);
        body.push_str(&prefix);
        if range.end == self.projection().text_tree().byte_len()
            && block
                .as_ref()
                .is_some_and(|block| block.list_level().is_some())
            && self.markdown_inline_suffix(source.end)?.is_none()
        {
            // Indentation alone cannot establish a final item paragraph.
            // Give the caret a real leaf in the table's own container.
            body.push_str("<span></span>");
        }
        let edit = TextEdit::new(range.clone(), "\n");
        let mut patches = markdown_split::separator_patches(self, &range, source, &body)?;
        self.preserve_markdown_edit_boundaries(
            std::slice::from_ref(&edit),
            std::iter::once(&edit.range),
            &mut patches,
        )?;
        self.repair_markdown_reference_dependents(std::slice::from_ref(&edit), &mut patches)?;
        patches.sort_by_key(|patch| (patch.range.start, patch.range.end));
        let header = self
            .encoding()
            .encode_fragment(&spell_logical_breaks(&header, self.file_format()))?;
        let mut delta = 0isize;
        let mut header_source = None;
        for patch in &patches {
            if let Some(offset) = patch
                .replacement
                .windows(header.len())
                .position(|window| window == header)
            {
                header_source = patch
                    .range
                    .start
                    .checked_add_signed(delta)
                    .and_then(|start| start.checked_add(offset));
            }
            delta += patch.replacement.len() as isize - patch.range.len() as isize;
        }
        let header_source = header_source.ok_or(DocumentError::InternalInconsistency)?;
        let prepared = self.prepare_reprojected_source_patches(patches)?;
        let PreparedPublication::State(state) = &prepared.publication else {
            return Err(DocumentError::VerificationFailed.into());
        };
        let table = state
            .projection
            .tables()
            .iter()
            .find(|table| {
                table.source_range.start <= header_source
                    && table
                        .source_rows
                        .first()
                        .is_some_and(|row| header_source <= row.source_body.end)
            })
            .ok_or(DocumentError::VerificationFailed)?;
        if table.columns.len() != columns
            || table.rows.len() != body_rows + usize::from(include_header)
            || table.html.is_some() == include_header
        {
            return Err(DocumentError::VerificationFailed.into());
        }
        // Only the intersected paragraphs can change around these local
        // patches. Comparing the entire document prefix/suffix would make
        // inserting a small table scale with unrelated document length.
        let before_start = block
            .as_ref()
            .map_or(range.start, |block| block.range.start);
        let after_end = self
            .projection()
            .blocks_for_region(&(range.end..range.end))
            .into_iter()
            .find(|block| block.range.start <= range.end && range.end <= block.range.end)
            .map_or(range.end, |block| block.range.end);
        let mapped = |at, association| -> Result<usize, ModelTransactionError> {
            Ok(prepared
                .text_position_map()
                .map_text_point(
                    self.text_point(at)?,
                    association,
                    BoundaryAffinity::Downstream,
                    DeletionRecovery::PreferFollowingThenPreceding,
                )?
                .value()
                .ok_or(DocumentError::AmbiguousProjection)?
                .offset())
        };
        let slice = |projection: &FormattedDocument, range| {
            projection
                .text_tree()
                .slice(range)
                .map_err(DocumentError::FormattedTextStorage)
        };
        let before = slice(self.projection(), before_start..range.start)?;
        let after = slice(self.projection(), range.end..after_end)?;
        // An empty paragraph's retained source boundary can map before the
        // inserted table, even with AfterInsertion association. It has no
        // surviving prose to compare and must not form a reversed text slice.
        let before_preserved = before.is_empty()
            || slice(
                &state.projection,
                mapped(before_start, Association::BeforeInsertion)?..table.range.start,
            )?
            .trim_end_matches('\n')
                == before.trim_end_matches('\n');
        let after_preserved = after.is_empty()
            || slice(
                &state.projection,
                table.range.end..mapped(after_end, Association::AfterInsertion)?,
            )?
            .trim_start_matches('\n')
                == after.trim_start_matches('\n');
        if !before_preserved || !after_preserved {
            return Err(unsupported(
                "This insertion cannot preserve the surrounding inline structure.",
            ));
        }
        let caret = table.rows[0].cells[0].range.start;
        let heading = block.filter(|block| block.heading_level().is_some());
        let mut prepared = if let Some(block) = heading {
            let mut points = Vec::new();
            if block.range.start < range.start {
                points.push(
                    self.previous_grapheme_boundary(range.start)
                        .ok_or(DocumentError::AmbiguousProjection)?,
                );
            }
            if range.end < block.range.end {
                points.push(
                    prepared
                        .text_position_map()
                        .map_text_point(
                            self.text_point(range.end)?,
                            Association::AfterInsertion,
                            BoundaryAffinity::Downstream,
                            DeletionRecovery::PreferFollowingThenPreceding,
                        )?
                        .value()
                        .ok_or(DocumentError::AmbiguousProjection)?
                        .offset(),
                );
            }
            let mut scratch = self.scratch_document();
            let mut sources = replacement::PatchComposition::new(self.source_byte_len());
            for patch in prepared.summary.source_patches.iter().rev() {
                sources.splice(patch.range(), patch.replacement());
            }
            // The table was prepared for the live view's undo group. Continue
            // from its verified immutable candidate in private history rather
            // than publishing those live-group preconditions on scratch.
            scratch.next_revision = prepared
                .after_revision
                .0
                .checked_add(1)
                .ok_or(ModelTransactionError::RevisionExhausted)?;
            scratch.next_projected_block_id = prepared.next_projected_block_id_after;
            let PreparedPublication::State(state) = prepared.publication else {
                unreachable!()
            };
            scratch.install_transient_state(state);
            for point in points {
                let paragraph = super::super::edit_boundary::paragraph_at(&scratch, point)?
                    .ok_or(DocumentError::AmbiguousProjection)?;
                if paragraph.style == block.style {
                    continue;
                }
                let styled = scratch
                    .prepare_markdown_paragraph_style(paragraph.range, block.style.clone())?;
                for patch in styled.summary.source_patches.iter().rev() {
                    sources.splice(patch.range(), patch.replacement());
                }
                scratch.commit_model_transaction(styled)?;
            }
            let prepared = self.prepare_reprojected_source_patches(sources.source_patches())?;
            let PreparedPublication::State(candidate) = &prepared.publication else {
                return Err(DocumentError::VerificationFailed.into());
            };
            if !candidate.projection.same_text(scratch.projection())
                || candidate.projection.style_spans() != scratch.projection().style_spans()
            {
                return Err(DocumentError::VerificationFailed.into());
            }
            prepared
        } else {
            prepared
        };
        markdown_split::verify_survivors(self, &prepared, &range)?;
        self.record_structural_placeholders(&mut prepared)?;
        Ok((prepared, caret))
    }
}
fn delimiter(alignment: TableAlignment) -> String {
    match alignment {
        TableAlignment::Unspecified => "---",
        TableAlignment::Left => ":---",
        TableAlignment::Center => ":---:",
        TableAlignment::Right => "---:",
    }
    .to_owned()
}

impl Document {
    /// Downstream at the end of a code span lies past the backticks,
    /// even on the last visible character of a cell.
    pub(super) fn markdown_cell_insertion_point(
        &self,
        at: usize,
        affinity: Option<BoundaryAffinity>,
    ) -> Result<usize, DocumentError> {
        if affinity == Some(BoundaryAffinity::Downstream) {
            if let Some(closing) = super::super::markdown_code::closing_boundary(self, at)? {
                return Ok(closing.end);
            }
        }
        super::super::source_edit::document_insertion_point(self, at, affinity)?
            .ok_or(DocumentError::AmbiguousProjection)
    }

    /// Cell breaks are markup outside the literal span. Both GFM and
    /// Markdown regions in HTML cells use the same delimiter transitions.
    pub(super) fn table_code_breaks(
        &self,
        range: &Range<usize>,
        source: usize,
        replacement: &str,
    ) -> Result<Option<Vec<SourcePatch>>, ModelTransactionError> {
        let patches =
            markdown_split::patches_with_separator(self, range, replacement, "<br>", Some(source))?
                .ok_or_else(|| {
                    unsupported("A literal code span cannot contain a table cell line break.")
                })?;
        Ok(Some(patches))
    }

    /// A Markdown placeholder must stand outside raw HTML. Include only
    /// balanced presentation wrappers enclosing the table alone, and put a
    /// same-line comment on its own line to preserve its displayed boundary.
    fn html_table_placeholder(
        &self,
        table: &MarkdownTable,
        text: &str,
    ) -> Result<Option<SourcePatch>, ModelTransactionError> {
        use crate::document::html::{self, TokenKind};
        let source = &table.source_range;
        let content = |at| {
            let index = self
                .state()
                .source_hard_lines
                .line_at_offset(at)
                .ok_or(DocumentError::AmbiguousProjection)?;
            self.physical_line_ranges(index).map(|(_, content)| content)
        };
        let start = content(source.start)?.start;
        let end = content(source.end - 1)?.end;
        let opening = self.table_source_text(start..source.start)?;
        let closing = self.table_source_text(source.end..end)?;
        let prefix = &opening[..self.markdown_container_prefix_len(&opening)];
        let wrappers = &opening[prefix.len()..];
        let mut stack = Vec::new();
        if wrappers.is_empty() && closing.trim().is_empty() {
            return Ok(None);
        }
        for token in html::tokenize(wrappers) {
            match token.kind {
                TokenKind::Tag(tag) if !tag.end && matches!(tag.name.as_str(), "p" | "div") => {
                    stack.push(tag.name)
                }
                TokenKind::Text if wrappers[token.range].trim().is_empty() => {}
                _ => return Ok(None),
            }
        }
        let mut through = 0;
        for token in html::tokenize(&closing) {
            if stack.is_empty() {
                break;
            }
            match token.kind {
                TokenKind::Tag(tag) if tag.end && stack.last() == Some(&tag.name) => {
                    stack.pop();
                }
                TokenKind::Text if closing[token.range.clone()].trim().is_empty() => {}
                _ => return Ok(None),
            }
            through = token.range.end;
        }
        if !stack.is_empty() {
            return Ok(None);
        }
        let tail = &closing[through..];
        if text.is_empty() && tail.trim().is_empty() {
            return Ok(None);
        }
        let mut body = text.to_owned();
        if !tail.trim().is_empty() {
            if html::table_line_comment_end(tail).is_none() {
                return Ok(None);
            }
            // Deleting the visible range leaves a real empty paragraph
            // between the preceding prose and the comment.
            if body.is_empty() {
                body.push_str("<span></span>");
            }
            let newline = self.file_format().spelling();
            body.push_str(&format!("{newline}{}{newline}{prefix}", prefix.trim_end()));
        }
        let start = start + self.encoding().encode_fragment(prefix)?.len();
        let end = source.end + self.encoding().encode_fragment(&closing[..through])?.len();
        Ok(Some(SourcePatch::primary(
            start..end,
            self.encoding().encode_fragment(&body)?,
        )))
    }

    /// A whole table and the text beside it are two supported changes: the
    /// table is replaced by an empty paragraph, which the text edit then joins
    /// to its neighbor. Compose their patches; the caller verifies the result.
    /// Replace all of a table's text literally. The first row's owner prefix
    /// (a list indent or quote marker) owns the replacement, and the physical
    /// ending after the last row separates it from what follows or ends the
    /// file, as it does after a replaced paragraph. Keep both spellings.
    fn whole_table_text_patch(
        &self,
        table: &crate::document::MarkdownTable,
        replacement: &str,
    ) -> Result<SourcePatch, ModelTransactionError> {
        if table.html.as_ref().is_some_and(|h| !h.editable) {
            return Err(unsupported(
                "The selection includes a protected HTML table.",
            ));
        }
        if table.html.is_some() {
            // An immediately following comment has its own displayed line.
            // Keep that line separate when only the grid text is selected.
            if replacement.is_empty() {
                if let Some(patch) = self.html_table_placeholder(table, "")? {
                    return Ok(patch);
                }
            }
            return Ok(SourcePatch::primary(
                table.source_range.clone(),
                self.encoding()
                    .encode_fragment(&self.table_literal_text(replacement))?,
            ));
        }
        let start = table
            .source_rows
            .first()
            .map_or(table.source_range.start, |row| row.source_body.start);
        let end = table
            .source_rows
            .last()
            .map_or(table.source_range.end, |row| row.source_body.end);
        Ok(SourcePatch::primary(
            start..end,
            self.encoding()
                .encode_fragment(&self.table_literal_text(replacement))?,
        ))
    }

    /// An edit covering a whole table and text beside it removes the table,
    /// then replaces the text. Remove it explicitly: an ordinary deletion of a
    /// one-cell table's text only clears its cell, which would leave the same
    /// whole-table edit to split again forever.
    fn text_with_whole_table_patches(
        &self,
        edit: &TextEdit,
        table: Range<usize>,
    ) -> Result<Vec<SourcePatch>, ModelTransactionError> {
        let mut text = if edit.range.start < table.start {
            edit.range.start..table.start
        } else {
            table.start..edit.range.end - table.len()
        };
        let mut scratch = self.scratch_document();
        let mut composition = super::replacement::PatchComposition::new(self.source_byte_len());
        let owner = scratch
            .projection()
            .table_at(table.start)
            .filter(|owner| owner.range == table)
            .ok_or(DocumentError::VerificationFailed)?;
        let mut apply = |scratch: &mut Document,
                         prepared: PreparedModelTransaction|
         -> Result<(), ModelTransactionError> {
            for patch in prepared.summary.source_patches.iter().rev() {
                composition.splice(patch.range(), patch.replacement());
            }
            scratch.commit_model_transaction(prepared)?;
            Ok(())
        };
        let placeholder = match &owner.html {
            Some(html) if !html.editable => {
                return Err(unsupported(
                    "The selection includes a protected HTML table.",
                ))
            }
            Some(_) => scratch.html_table_placeholder(owner, "x")?,
            None => None,
        };
        let removal = if let Some(patch) = placeholder {
            // Include the temporary character in the second edit so it
            // replaces the same paragraph even when a comment follows.
            text.end += 1;
            scratch.prepare_text_edits_with_patches(
                vec![TextEdit::new(table.clone(), "x")],
                Some(vec![patch]),
            )?
        } else {
            scratch.prepare_reprojected_source_patches(vec![
                scratch.whole_table_text_patch(owner, "")?
            ])?
        };
        apply(&mut scratch, removal)?;
        // The text edit must not reach the removed table's position again.
        if scratch
            .projection()
            .table_at(table.start)
            .is_some_and(|other| other.range.start == table.start)
        {
            return Err(DocumentError::VerificationFailed.into());
        }
        let replacement =
            scratch.prepare_text_edits(vec![TextEdit::new(text, edit.replacement.clone())])?;
        apply(&mut scratch, replacement)?;
        Ok(composition.source_patches())
    }
    pub(super) fn table_text_patches(
        &self,
        edit: &TextEdit,
        affinity: Option<BoundaryAffinity>,
    ) -> Result<Option<Vec<SourcePatch>>, ModelTransactionError> {
        if self.format() != Format::Markdown {
            return Ok(None);
        }
        let Some((table, row, cell)) = self.projection().table_cell_at(edit.range.start) else {
            // Removing only the boundary before a table would join the
            // retained text of the preceding paragraph with its first row.
            if !edit.range.is_empty()
                && self
                    .projection()
                    .table_cell_at(edit.range.end)
                    .is_some_and(|(table, _, _)| edit.range.end == table.range.start)
                && self
                    .projection()
                    .blocks_for_region(&(edit.range.start..edit.range.start))
                    .iter()
                    .any(|block| {
                        block.range.start < edit.range.start && edit.range.start <= block.range.end
                    })
            {
                return Err(unsupported(
                    "Editing across a table boundary requires a row action.",
                ));
            }
            if let Some((table, _, _)) =
                self.projection()
                    .table_cell_at(edit.range.end)
                    .filter(|(table, _, _)| {
                        edit.range.start < table.range.start && edit.range.end == table.range.end
                    })
            {
                return self
                    .text_with_whole_table_patches(edit, table.range.clone())
                    .map(Some);
            }
            return self.table_following_literal_pipe_patches(edit, affinity);
        };
        if edit.range == table.range && edit.range != cell.range && !edit.range.is_empty() {
            // A one-cell table's text range is also its only cell's range.
            // Ordinary text replacement still edits that cell; removing the
            // table is an explicit line/row or whole-document intention.
            return Ok(Some(vec![
                self.whole_table_text_patch(table, &edit.replacement)?
            ]));
        }
        if edit.range.start == table.range.start && edit.range.end > table.range.end {
            return self
                .text_with_whole_table_patches(edit, table.range.clone())
                .map(Some);
        }
        if edit.range.end > cell.range.end {
            return Err(unsupported(
                "Editing across table cell boundaries requires a cell selection or a row action.",
            ));
        }
        let row_index = table
            .rows
            .partition_point(|value| value.range.start < row.range.start);
        let column = row
            .cells
            .partition_point(|value| value.range.start < cell.range.start);
        if table.html.is_some() {
            let (inner, editable) = table
                .at_offset_with_editability(edit.range.start, None)
                .ok_or(DocumentError::AmbiguousProjection)?;
            let (_, origin) = inner
                .cell_at(edit.range.start)
                .ok_or(DocumentError::AmbiguousProjection)?;
            if !editable
                || edit.range.end > origin.range.end
                || origin.nested.as_ref().is_some_and(|children| {
                    children.iter().any(|child| {
                        edit.range.start < child.range.end && child.range.start < edit.range.end
                    })
                })
            {
                return Err(unsupported(
                    "This change crosses a protected table boundary.",
                ));
            }
            return self.html_cell_text_patches(inner, origin, edit, affinity);
        }
        if cell.range.is_empty() && !cell.missing {
            // Empty-cell provenance can share a visible boundary with hidden
            // container syntax. The table's physical cell is authoritative.
            // Keep its authored padding on both sides when typing resumes.
            let source_row = &table.source_rows[if row_index == 0 { 0 } else { row_index + 1 }];
            let raw = &source_row.source_cells[column];
            let spelling = self.table_source_text(raw.clone())?;
            if spelling.chars().all(|ch| matches!(ch, ' ' | '\t')) {
                let left = spelling.chars().next().map_or(0, char::len_utf8);
                let at = raw.start + self.encoding().encode_fragment(&spelling[..left])?.len();
                return Ok(Some(vec![SourcePatch::primary(
                    at..at,
                    self.encoding()
                        .encode_fragment(&self.table_literal_text(&edit.replacement))?,
                )]));
            }
        }
        if cell.missing
            || edit.range == cell.range && !edit.range.is_empty() && edit.replacement.is_empty()
        {
            return self
                .table_cell_replacement(
                    table,
                    row_index,
                    column,
                    &self.table_literal_text(&edit.replacement),
                )
                .map(Some);
        }
        // A cell break is syntax outside literal backticks, even when
        // insertion affinity names the code side of the boundary.
        let at = edit.range.start;
        if edit.range.is_empty()
            && edit.replacement == "\n"
            && self
                .projection()
                .style_spans_touching(&edit.range)
                .iter()
                .any(|span| {
                    (span.range.start == at || span.range.end == at)
                        && span.application == StyleApplication::Semantic(SemanticInlineStyle::Code)
                })
        {
            if let Some(block) = super::super::edit_boundary::paragraph_at(self, at)? {
                let source = self.insertion_site(
                    &block,
                    at,
                    affinity.unwrap_or(BoundaryAffinity::Downstream),
                    InsertionKind::HardBreak,
                )?;
                if let Some(patches) = markdown_split::hard_break_patches(self, at, source, "<br>")?
                {
                    return Ok(Some(patches));
                }
            }
        }
        let in_code = match affinity.filter(|_| edit.range.is_empty()) {
            Some(affinity) => self.is_code_at(edit.range.start, affinity)?,
            None => self
                .projection()
                .markdown_replacement_begins_in_code(&edit.range),
        };
        // A final backslash needs the literal cell spelling below, which keeps
        // it from escaping a following cell pipe.
        let literal = edit.replacement.contains(['|', '\n', '\r'])
            || !in_code && edit.replacement.ends_with('\\');
        if !in_code && !literal {
            return self.table_whitespace_patches(edit, cell.range.clone(), affinity);
        }
        if !literal {
            return Ok(None);
        }
        let source = if edit.range.is_empty() {
            let at = self.markdown_cell_insertion_point(edit.range.start, affinity)?;
            at..at
        } else {
            self.projection()
                .source_range(edit.range.clone())
                .ok_or(DocumentError::AmbiguousProjection)?
        };
        if in_code && edit.replacement.contains('\n') {
            let replacement = edit.replacement.replace('|', "\\|");
            return self.table_code_breaks(&edit.range, source.start, &replacement);
        }
        let syntax = if in_code {
            edit.replacement.replace('|', "\\|")
        } else {
            self.table_literal_text_after(
                self.autolink_prefix(source.start)?.as_deref(),
                &edit.replacement,
            )
        };
        Ok(Some(vec![SourcePatch::primary(
            source,
            self.encoding().encode_fragment(&syntax)?,
        )]))
    }
}

impl Document {
    /// A lone pipe is prose after a completed table. Adding text can make it
    /// a body row, so retain its paragraph ownership with one separator ending.
    fn table_following_literal_pipe_patches(
        &self,
        edit: &TextEdit,
        affinity: Option<BoundaryAffinity>,
    ) -> Result<Option<Vec<SourcePatch>>, ModelTransactionError> {
        if !edit.range.is_empty()
            || edit.replacement.is_empty()
            || edit.replacement.contains(['\r', '\n'])
        {
            return Ok(None);
        }
        let Some(block) = self
            .projection()
            .blocks_for_region(&edit.range)
            .into_iter()
            .find(|block| {
                block.range.len() == 1
                    && block.range.start <= edit.range.start
                    && edit.range.start <= block.range.end
            })
        else {
            return Ok(None);
        };
        if self
            .projection()
            .text_tree()
            .slice(block.range.clone())
            .map_err(DocumentError::FormattedTextStorage)?
            != "|"
        {
            return Ok(None);
        }
        let tables = self.projection().tables();
        let Some(table) = tables
            .partition_point(|table| table.range.end < block.range.start)
            .checked_sub(1)
            .and_then(|index| tables.get(index))
            .filter(|table| table.range.end + 1 == block.range.start)
        else {
            return Ok(None);
        };
        let pipe = self
            .projection()
            .source_range(block.range.clone())
            .ok_or(DocumentError::AmbiguousProjection)?;
        if table.source_range.end != pipe.start || self.table_source_text(pipe.clone())? != "|" {
            return Ok(None);
        }
        let at = super::super::source_edit::insertion_point(
            self.projection(),
            edit.range.start,
            affinity,
        )
        .ok_or(DocumentError::AmbiguousProjection)?;
        let syntax = escape_markdown_insert_in_encoding(&edit.replacement, self.encoding());
        let ending = self
            .encoding()
            .encode_fragment(self.file_format().spelling())?;
        if at == pipe.start {
            let mut syntax = self.encoding().encode_fragment(&syntax)?;
            syntax.splice(0..0, ending);
            Ok(Some(vec![SourcePatch::primary(at..at, syntax)]))
        } else {
            Ok(Some(vec![
                SourcePatch::primary(pipe.start..pipe.start, ending),
                SourcePatch::primary(at..at, self.encoding().encode_fragment(&syntax)?),
            ]))
        }
    }

    /// Protect whitespace that Markdown would trim at a pipe cell or HTML
    /// cell paragraph edge. Only whitespace touching the edit can change from
    /// interior to edge or vice versa, even for a very large cell.
    pub(super) fn table_whitespace_patches(
        &self,
        edit: &TextEdit,
        content: Range<usize>,
        affinity: Option<BoundaryAffinity>,
    ) -> Result<Option<Vec<SourcePatch>>, ModelTransactionError> {
        let text = self.projection().text_tree();
        let blank = |at| matches!(text.byte_chunk_at(at).first(), Some(b' ' | b'\t'));
        let mut left = edit.range.start;
        let mut right = edit.range.end;
        while left > content.start && blank(left - 1) {
            left -= 1;
        }
        while right < content.end && blank(right) {
            right += 1;
        }
        let leading = left == content.start;
        let trailing = right == content.end;
        if !leading && !trailing {
            return Ok(None);
        }

        let inserted = edit.replacement.as_str();
        let authored_edge = leading && inserted.starts_with([' ', '\t'])
            || trailing && inserted.ends_with([' ', '\t']);
        let only_blanks = inserted.bytes().all(|b| matches!(b, b' ' | b'\t'));
        let mut supporting = Vec::new();
        let mut adjust = |run: Range<usize>, protect: bool| -> Result<(), ModelTransactionError> {
            for at in run {
                let source = self
                    .projection()
                    .source_range(at..at + 1)
                    .ok_or(DocumentError::AmbiguousProjection)?;
                let (literal, reference) = if text.byte_chunk_at(at)[0] == b' ' {
                    (" ", "&#32;")
                } else {
                    ("\t", "&#9;")
                };
                // Preserve alternative entity spellings. Only restore the
                // ordinary spelling for references we emit at these edges.
                let (from, to) = if protect {
                    (literal, reference)
                } else {
                    (reference, literal)
                };
                if self.table_source_text(source.clone())? == from {
                    let patch = SourcePatch::primary(source, self.encoding().encode_fragment(to)?);
                    if protect && at == left {
                        self.protect_url_before_reference(at, patch, &mut supporting)?;
                    } else {
                        supporting.push(patch);
                    }
                }
            }
            Ok(())
        };
        if only_blanks {
            // Removing the last word can expose spaces on the opposite side.
            if trailing {
                adjust(left..edit.range.start, true)?;
            }
            if leading {
                adjust(edit.range.end..right, true)?;
            }
        } else if edit.range.is_empty() && !authored_edge {
            if trailing && !leading && !inserted.starts_with([' ', '\t']) {
                adjust(left..edit.range.start, false)?;
            } else if leading && !trailing && !inserted.ends_with([' ', '\t']) {
                adjust(edit.range.end..right, false)?;
            }
        }
        if supporting.is_empty() && !authored_edge {
            return Ok(None);
        }
        let mut primary = if edit.range.is_empty() {
            let at = super::super::source_edit::insertion_point(
                self.projection(),
                edit.range.start,
                affinity,
            )
            .ok_or(DocumentError::AmbiguousProjection)?;
            // When we restore the preceding space, escape a pasted URL
            // against the new word boundary, not the old entity spelling.
            let preceding = if !only_blanks && supporting.last().is_some_and(|p| p.range.end == at)
            {
                Some(" ".to_owned())
            } else {
                self.autolink_prefix(at)?
            };
            vec![SourcePatch::primary(
                at..at,
                self.encoding().encode_fragment(
                    &self.table_literal_text_after(preceding.as_deref(), inserted),
                )?,
            )]
        } else {
            self.markdown_line_local_text_rewrite_patches(&edit.range, &edit.replacement)?
                .ok_or(DocumentError::AmbiguousProjection)?
        };
        if authored_edge {
            for patch in &mut primary {
                let syntax = self
                    .encoding()
                    .decode_region(&patch.replacement, patch.range.start)?
                    .text;
                let left = syntax.len() - syntax.trim_start_matches([' ', '\t']).len();
                let right = syntax.trim_end_matches([' ', '\t']).len().max(left);
                let protect = |value: &str| {
                    value
                        .chars()
                        .map(|ch| if ch == ' ' { "&#32;" } else { "&#9;" })
                        .collect::<String>()
                };
                patch.replacement = self.encoding().encode_fragment(&format!(
                    "{}{}{}",
                    protect(&syntax[..left]),
                    &syntax[left..right],
                    protect(&syntax[right..])
                ))?;
            }
        }
        primary.extend(supporting);
        primary.sort_by_key(|patch| patch.range.start);
        Ok(Some(primary))
    }

    fn prepare_table_matrix_paste(
        &self,
        id: u64,
        row: usize,
        column: usize,
        cells: Vec<Vec<crate::document::TableClipboardCell>>,
    ) -> Result<(PreparedModelTransaction, usize), ModelTransactionError> {
        /// A paste may widen a table to this many columns, and may write at
        /// most this many cells, so that one paste can't freeze the editor.
        const MAX_COLUMNS: usize = 50;
        const MAX_CELLS: usize = 10_000;
        let width = cells.first().map_or(0, Vec::len);
        if width == 0 || cells.iter().any(|row| row.len() != width) {
            return Err(unsupported("The clipboard cell matrix is empty or ragged."));
        }
        if cells
            .len()
            .checked_mul(width)
            .is_none_or(|count| count > MAX_CELLS)
        {
            return Err(unsupported("Paste at most 10,000 table cells at once."));
        }
        let table = self
            .projection()
            .tables()
            .iter()
            .find(|table| table.id == id)
            .ok_or_else(|| unsupported("The table changed."))?;
        if row >= table.rows.len() || column >= table.columns.len() {
            return Err(unsupported("The destination cell changed."));
        }
        if table.html.is_some() {
            return Err(unsupported(
                "Pasting a grid into an HTML table is unsupported.",
            ));
        }
        let columns = table.columns.len().max(column + width);
        if columns > table.columns.len() && columns > MAX_COLUMNS {
            return Err(unsupported(
                "A paste can widen a table to at most 50 columns.",
            ));
        }
        let table_index = self
            .projection()
            .tables()
            .iter()
            .position(|table| table.id == id)
            .unwrap();
        let mut scratch = self.scratch_document();
        let mut composition = super::replacement::PatchComposition::new(self.source_byte_len());
        let mut apply = |scratch: &mut Document,
                         prepared: PreparedModelTransaction|
         -> Result<(), ModelTransactionError> {
            for patch in prepared.summary.source_patches.iter().rev() {
                composition.splice(patch.range(), patch.replacement());
            }
            scratch.commit_model_transaction(prepared)?;
            Ok(())
        };
        let missing_rows = (row + cells.len()).saturating_sub(table.rows.len());
        // Grow the table in two verified steps, columns and then rows, rather
        // than one structural edit per added column or row.
        if columns > table.columns.len() {
            // New columns take the last column's alignment, as inserting a
            // column beside it does.
            let aligned = delimiter(table.columns.last().copied().unwrap_or_default());
            let mut patches = Vec::new();
            for source in table.source_rows.iter() {
                let present = source.source_cells.len().min(table.columns.len());
                let added = columns - present;
                let spelling = if source.delimiter {
                    aligned.as_str()
                } else {
                    ""
                };
                if added > 0 {
                    patches.push(scratch.table_appended_cells_patch(
                        source,
                        added - 1,
                        spelling,
                        spelling,
                    )?);
                }
            }
            let prepared = scratch.prepare_reprojected_source_patches(patches)?;
            apply(&mut scratch, prepared)?;
            if scratch
                .projection()
                .tables()
                .get(table_index)
                .is_none_or(|table| table.columns.len() != columns)
            {
                return Err(DocumentError::VerificationFailed.into());
            }
        }
        if missing_rows > 0 {
            let table = scratch
                .projection()
                .tables()
                .get(table_index)
                .ok_or(DocumentError::VerificationFailed)?;
            let last = table
                .source_rows
                .last()
                .ok_or(DocumentError::InternalInconsistency)?;
            let prefix =
                scratch.table_source_text(last.source_range.start..last.source_body.start)?;
            let newline = scratch.file_format().spelling();
            let previous = scratch.table_source_text(last.source_range.clone())?;
            let mut body = String::new();
            for index in 0..missing_rows {
                if index > 0 || !previous.ends_with(['\n', '\r']) {
                    body.push_str(newline);
                }
                body.push_str(&format!("{prefix}|{}", "  |".repeat(columns)));
            }
            if previous.ends_with(['\n', '\r']) {
                body.push_str(newline);
            }
            let at = last.source_range.end;
            let prepared =
                scratch.prepare_reprojected_source_patches(vec![SourcePatch::primary(
                    at..at,
                    scratch.encoding().encode_fragment(&body)?,
                )])?;
            let expected = table.rows.len() + missing_rows;
            apply(&mut scratch, prepared)?;
            if scratch
                .projection()
                .tables()
                .get(table_index)
                .is_none_or(|table| table.rows.len() != expected)
            {
                return Err(DocumentError::VerificationFailed.into());
            }
        }
        // Plain cells (spreadsheet text) are written together in one verified
        // edit. Rich cells keep their formatting through one fragment insertion
        // each, after their destination's old scopes are retired.
        let mut plain = Vec::new();
        {
            let table = scratch
                .projection()
                .tables()
                .get(table_index)
                .ok_or(DocumentError::VerificationFailed)?;
            for (row_offset, values) in cells.iter().enumerate() {
                for (column_offset, value) in values.iter().enumerate() {
                    if !value.fragment.is_plain() {
                        continue;
                    }
                    let (target_row, target_column) = (row + row_offset, column + column_offset);
                    let target = &table.rows[target_row].cells[target_column];
                    if target.range.is_empty() && value.text.is_empty() {
                        continue;
                    }
                    let literal = scratch.table_literal_text(&value.text);
                    // A blank cell takes the value between single spaces,
                    // like the cells the table actions write.
                    let source =
                        &table.source_rows[if target_row == 0 { 0 } else { target_row + 1 }];
                    if let Some(raw) = source
                        .source_cells
                        .get(target_column)
                        .filter(|_| target.range.is_empty() && !target.missing)
                    {
                        if scratch
                            .table_source_text(raw.clone())?
                            .chars()
                            .all(|ch| matches!(ch, ' ' | '\t'))
                        {
                            plain.push(SourcePatch::primary(
                                raw.clone(),
                                scratch
                                    .encoding()
                                    .encode_fragment(&format!(" {literal} "))?,
                            ));
                            continue;
                        }
                    }
                    plain.extend(scratch.table_cell_replacement(
                        table,
                        target_row,
                        target_column,
                        &literal,
                    )?);
                }
            }
        }
        if !plain.is_empty() {
            plain.sort_by_key(|patch| patch.range.start);
            let prepared = scratch.prepare_reprojected_source_patches(plain)?;
            apply(&mut scratch, prepared)?;
        }
        for (row_offset, values) in cells.iter().enumerate() {
            for (column_offset, value) in values.iter().enumerate() {
                if value.fragment.is_plain() {
                    continue;
                }
                let target = &scratch.projection().tables()[table_index].rows[row + row_offset]
                    .cells[column + column_offset];
                let mut range = target.range.clone();
                // A matrix supplies complete cell values, including their inline
                // formatting. Retire the destination's old scopes before rich
                // insertion so an old bold/code scope cannot leak into the copy.
                if !range.is_empty() {
                    let prepared = scratch.prepare_text_edits(vec![TextEdit::new(range, "")])?;
                    apply(&mut scratch, prepared)?;
                    range = scratch.projection().tables()[table_index].rows[row + row_offset].cells
                        [column + column_offset]
                        .range
                        .clone();
                }
                if value.text.is_empty() {
                    continue;
                }
                let prepared = match scratch.prepare_clipboard_fragment(
                    range.clone(),
                    &value.fragment,
                    &value.text,
                )? {
                    Some(prepared) => prepared,
                    None => scratch.prepare_text_edits(vec![TextEdit::new(range, &value.text)])?,
                };
                apply(&mut scratch, prepared)?;
            }
        }
        let prepared = self.prepare_reprojected_source_patches(composition.source_patches())?;
        let PreparedPublication::State(candidate) = &prepared.publication else {
            return Ok((prepared, table.rows[row].cells[column].range.start));
        };
        let grown = &candidate.projection.tables()[table_index];
        if grown.columns.len() != columns || grown.rows.len() != table.rows.len() + missing_rows {
            return Err(DocumentError::VerificationFailed.into());
        }
        let caret = grown.rows[row].cells[column].range.start;
        Ok((prepared, caret))
    }
}
