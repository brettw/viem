//! Table navigation and semantic cell selections. Geometry never defines edits.
use super::*;
use crate::document::TableEditIntent;

#[derive(Clone, Debug)]
pub(crate) struct TableCellSelection {
    pub table: u64,
    anchor: CellCorner,
    active: CellCorner,
}

/// A covered slot has no independent text position or block identity. Keep
/// its coordinate inside the spanning origin. A hole belongs to its row.
#[derive(Clone, Copy, Debug)]
enum CellCorner {
    Origin { id: u64, down: usize, across: usize },
    Hole { row_id: u64, column: usize },
}

impl TableCellSelection {
    pub(super) fn new(
        table: &crate::document::MarkdownTable,
        extent: &TableSelectionExtent,
    ) -> Self {
        let corner = |r: usize, c: usize| {
            let cell = &table.rows[r].cells[c];
            if let Some(h) = &cell.html {
                CellCorner::Origin {
                    id: table.rows[h.row].cells[h.column].id,
                    down: r - h.row,
                    across: c - h.column,
                }
            } else if table.html.is_some() {
                CellCorner::Hole {
                    row_id: table.rows[r].id,
                    column: c,
                }
            } else {
                CellCorner::Origin {
                    id: cell.id,
                    down: 0,
                    across: 0,
                }
            }
        };
        Self {
            table: table.id,
            anchor: corner(extent.anchor_row, extent.anchor_column),
            active: corner(extent.active_row, extent.active_column),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TableSelectionExtent {
    pub table: u64,
    pub anchor_row: usize,
    pub anchor_column: usize,
    pub active_row: usize,
    pub active_column: usize,
}
impl TableSelectionExtent {
    pub fn rows(&self) -> Range<usize> {
        self.anchor_row.min(self.active_row)..self.anchor_row.max(self.active_row) + 1
    }
    pub fn columns(&self) -> Range<usize> {
        self.anchor_column.min(self.active_column)..self.anchor_column.max(self.active_column) + 1
    }

    /// Extend each edge over intersecting spans, including spans reached by
    /// a previous extension. Scan newly exposed slots only.
    pub(super) fn including_spans(
        &self,
        table: &crate::document::MarkdownTable,
    ) -> Result<Self, DocumentError> {
        let (mut rows, mut cols) = (self.rows(), self.columns());
        if rows.end > table.rows.len() || cols.end > table.columns.len() {
            return Err(DocumentError::UnsupportedFormatting);
        }
        if table.html.is_none() {
            return Ok(self.clone());
        }
        let mut pending = vec![(rows.clone(), cols.clone())];
        while let Some((rr, cc)) = pending.pop() {
            for r in rr {
                for cell in &table.rows[r].cells[cc.clone()] {
                    let Some(h) = &cell.html else { continue };
                    if h.row < rows.start {
                        pending.push((h.row..rows.start, cols.clone()));
                        rows.start = h.row;
                    }
                    if h.row + h.rowspan > rows.end {
                        pending.push((rows.end..h.row + h.rowspan, cols.clone()));
                        rows.end = h.row + h.rowspan;
                    }
                    if h.column < cols.start {
                        pending.push((rows.clone(), h.column..cols.start));
                        cols.start = h.column;
                    }
                    if h.column + h.colspan > cols.end {
                        pending.push((rows.clone(), cols.end..h.column + h.colspan));
                        cols.end = h.column + h.colspan;
                    }
                }
            }
        }
        let directed = |range: Range<usize>, reverse: bool| {
            if reverse {
                (range.end - 1, range.start)
            } else {
                (range.start, range.end - 1)
            }
        };
        let (anchor_row, active_row) = directed(rows, self.active_row < self.anchor_row);
        let (anchor_column, active_column) =
            directed(cols, self.active_column < self.anchor_column);
        Ok(Self {
            table: table.id,
            anchor_row,
            active_row,
            anchor_column,
            active_column,
        })
    }
}

impl CommandInterpreter {
    pub fn table_selection(&self, document: &Document) -> Option<TableSelectionExtent> {
        let selected = self.table_cells.as_ref()?;
        if document.format() != Format::Markdown {
            return None;
        }
        let table = document
            .projection()
            .table_at(self.cursor)
            .and_then(|t| t.at_offset(self.cursor, Some(selected.table)))
            .or_else(|| document.projection().table_by_id(selected.table))?;
        let locate_origin = |id, at| {
            let row = table
                .rows
                .partition_point(|row| row.range.start <= at)
                .checked_sub(1)?;
            let value = &table.rows[row];
            let column = value
                .cells
                .partition_point(|cell| cell.range.start <= at)
                .checked_sub(1)?;
            if value.cells[column].id == id {
                return Some((row, column));
            }
            // A structural action can move a surviving identity to a new
            // ordinal. Recovery scans only when the mapped endpoint changed
            // owners; ordinary paint/typing uses the logarithmic path above.
            table.rows.iter().enumerate().find_map(|(row, value)| {
                value
                    .cells
                    .iter()
                    .position(|cell| cell.id == id)
                    .map(|column| (row, column))
            })
        };
        let locate = |corner, at| match corner {
            CellCorner::Origin { id, down, across } => {
                let (r, c) = locate_origin(id, at)?;
                if down != 0 || across != 0 {
                    let origin = table.rows[r].cells[c].html.as_ref()?;
                    if down >= origin.rowspan || across >= origin.colspan {
                        return None;
                    }
                }
                Some((r + down, c + across))
            }
            CellCorner::Hole { row_id, column } => {
                let row = table.rows.iter().position(|row| row.id == row_id)?;
                table.rows[row]
                    .cells
                    .get(column)?
                    .html
                    .is_none()
                    .then_some((row, column))
            }
        };
        let (anchor_row, anchor_column) = locate(selected.anchor, self.visual_anchor?)?;
        let (active_row, active_column) = locate(selected.active, self.cursor)?;
        Some(TableSelectionExtent {
            table: table.id,
            anchor_row,
            anchor_column,
            active_row,
            active_column,
        })
    }

    pub(crate) fn select_table_cells(
        &mut self,
        document: &Document,
        extent: &TableSelectionExtent,
    ) -> Result<(), DocumentError> {
        if document.format() != Format::Markdown {
            return Err(DocumentError::UnsupportedFormatting);
        }
        let table = document
            .projection()
            .table_by_id(extent.table)
            .ok_or(DocumentError::UnsupportedFormatting)?;
        if extent.anchor_row >= table.rows.len()
            || extent.active_row >= table.rows.len()
            || extent.anchor_column >= table.columns.len()
            || extent.active_column >= table.columns.len()
        {
            return Err(DocumentError::UnsupportedFormatting);
        }
        let extent = extent.including_spans(table)?;
        let cell = |row: usize, column: usize| table.rows.get(row).and_then(|value| value.cells.get(column))
            .ok_or(DocumentError::UnsupportedFormatting);
        let (mut anchor, mut active) = (cell(extent.anchor_row, extent.anchor_column)?,
            cell(extent.active_row, extent.active_column)?);
        // A rectangle of every cell selects the table itself, whichever pair
        // of opposite corners named it. Name it by its first and last cells
        // so that its offsets span exactly the table's text.
        if extent.rows() == (0..table.rows.len()) && extent.columns() == (0..table.columns.len()) {
            let (first, last) = (cell(0, 0)?, cell(table.rows.len() - 1, table.columns.len() - 1)?);
            (anchor, active) = if active.range.start < anchor.range.start { (last, first) } else { (first, last) };
        }
        let return_mode = if self.table_cells.is_some() || self.is_native_selection() {
            self.selection_return_mode
        } else {
            self.mode
        };
        self.clear_pending();
        self.retire_typing_context();
        self.invalidate_replace_restoration();
        self.table_cells = Some(TableCellSelection::new(table, &extent));
        if table.single_origin(extent.rows(), extent.columns()) {
            anchor = cell(extent.rows().start, extent.columns().start)?;
            active = anchor;
        }
        self.table_tab_selection = false;
        // The offsets span both edge cells in the rectangle's direction, so a
        // rectangle of every cell spans exactly the table's text.
        let backward = active.range.start < anchor.range.start;
        self.visual_anchor = Some(if backward { anchor.range.end } else { anchor.range.start });
        self.cursor = if backward { active.range.start } else { active.range.end };
        self.position_revision = Some(document.revision());
        self.mode = Mode::VisualCharacter;
        self.selection_return_mode = if matches!(return_mode, Mode::Insert | Mode::Replace) {
            return_mode
        } else {
            Mode::Normal
        };
        self.set_selection_origin(SelectionOrigin::Mouse);
        self.selection_exclusive = true;
        self.visual_position = None;
        self.visual_block = None;
        self.desired_x = None;
        Ok(())
    }

    pub(crate) fn retire_invalid_table_selection(&mut self, document: &Document) {
        if self.table_cells.is_some() && self.table_selection(document).is_none()
            || self.table_tab_selection
                && (document.format() != Format::Markdown
                    || document.projection().table_cell_at(self.cursor).is_none())
        {
            self.retire_table_selection(document);
        }
    }

    pub(crate) fn retire_table_selection(&mut self, document: &Document) {
        if self.table_cells.take().is_none() && !self.table_tab_selection {
            return;
        }
        self.table_tab_selection = false;
        self.visual_anchor = None;
        self.visual_block = None;
        self.active_visual_block = None;
        self.select_visual_once = false;
        self.select_visual_just_started = false;
        self.clear_pending();
        self.retire_typing_context();
        self.mode = self.selection_return_mode;
        self.position_revision = Some(document.revision());
        self.visual_position = None;
        self.desired_x = None;
    }

    /// A Cell selection of every cell selects the table itself. Deleting or
    /// replacing it removes the table, so hand the ordinary text-selection
    /// path exactly the table's text.
    fn select_whole_table_text(&mut self, document: &Document, extent: &TableSelectionExtent) -> bool {
        let Some(table) = document.projection().table_by_id(extent.table) else {
            return false;
        };
        if extent.rows() != (0..table.rows.len()) || extent.columns() != (0..table.columns.len()) {
            return false;
        }
        // The rectangle's offsets already span the table in its direction.
        self.table_cells = None;
        true
    }

    /// Commit one table edit from command input and place the caret after it.
    /// An edit that enters Insert opens its undo unit first, as the change
    /// operator does, so the edit and the typing that follows are one unit
    /// whose restoration starts before the edit. Opening the unit afterward
    /// would make typing a separate unit that restores a pre-edit state.
    fn commit_table_edit(
        &mut self,
        document: &mut Document,
        intent: TableEditIntent,
        insert: bool,
    ) -> Result<usize, DocumentError> {
        let depth = document.edit_group_depth();
        if insert {
            document.begin_edit_group();
        }
        let committed = document
            .prepare_table_edit(document.id(), document.revision(), intent)
            .and_then(|(prepared, caret)| document.commit_model_transaction(prepared).map(|_| caret))
            .map_err(command_document_error);
        let caret = match committed {
            Ok(caret) => caret,
            Err(error) => {
                document.restore_edit_group_depth(depth);
                return Err(error);
            }
        };
        self.finish_native_table_edit(document, caret, insert);
        if insert {
            // Entering Insert nests another level in the unit opened above.
            document.restore_edit_group_depth(depth.max(1));
        }
        Ok(caret)
    }

    pub(crate) fn finish_native_table_edit(
        &mut self,
        document: &mut Document,
        caret: usize,
        insert: bool,
    ) {
        self.table_cells = None;
        self.table_tab_selection = false;
        self.visual_anchor = None;
        self.visual_block = None;
        self.active_visual_block = None;
        self.clear_pending();
        self.cursor = caret;
        self.position_revision = Some(document.revision());
        self.boundary_affinity = BoundaryAffinity::Downstream;
        self.visual_position = None;
        self.desired_x = None;
        if insert {
            if !matches!(self.mode, Mode::Insert | Mode::Replace) || self.insert_session.is_none() {
                self.enter_insert(document, InsertPlacement::Before, 1);
            }
            self.mode = Mode::Insert;
        } else if matches!(
            self.mode,
            Mode::VisualCharacter | Mode::VisualLine | Mode::VisualBlock
        ) {
            self.mode = Mode::Normal;
        }
    }

    fn table_edge_key_is_no_op(&self, document: &Document, event: &InputEvent) -> bool {
        if document.format() != Format::Markdown
            || !matches!(self.mode, Mode::Insert | Mode::Replace)
        {
            return false;
        }
        let lines = document.hard_line_snapshot();
        match event {
            InputEvent::Key(Key::Backspace | Key::Ctrl('w' | 'W' | 'u' | 'U'))
                if self.mode == Mode::Insert =>
            {
                lines
                    .previous_grapheme_boundary(self.cursor)
                    .and_then(|at| document.projection().table_at(at).map(|table| (at, table)))
                    .is_some_and(|(at, table)| at == table.range.end && self.cursor > at)
                    // Backspace may remove list/code treatment without
                    // joining the preceding table. Let that semantic action
                    // run before protecting the inter-owner separator.
                    && (!matches!(event, InputEvent::Key(Key::Backspace))
                        || matches!(self.paragraph_key_request(document, Key::Backspace), Ok(None)))
            }
            InputEvent::Key(Key::Delete) => lines
                .next_grapheme_boundary(self.cursor)
                .and_then(|at| document.projection().table_at(at).map(|table| (at, table)))
                .is_some_and(|(at, table)| at == table.range.start && self.cursor < at),
            _ => false,
        }
    }

    /// Private matrix payloads retain their rectangular meaning, and so does
    /// tab-separated plain text. Other plain text, including newlines,
    /// continues through ordinary one-cell input.
    pub(super) fn paste_table_matrix(
        &mut self,
        document: &mut Document,
        value: &RegisterValue,
        count: usize,
    ) -> Result<Option<CommandOutput>, DocumentError> {
        if document.format() != Format::Markdown {
            return Ok(None);
        }
        // Tab-separated text from a spreadsheet fills cells as a matrix does.
        let Some(cells) = value
            .clipboard_fragment()
            .and_then(|fragment| fragment.table_cells())
            .or_else(|| crate::document::tabular_table_cells(&value.text))
        else {
            return Ok(None);
        };
        let target = if let Some(extent) = self.table_selection(document) {
            if cells.len() != extent.rows().len() || cells[0].len() != extent.columns().len() {
                return Ok(Some(CommandOutput {
                    status: CommandStatus::Error(format!(
                        "Cannot paste {} × {} cells into a {} × {} selection.",
                        cells[0].len(),
                        cells.len(),
                        extent.columns().len(),
                        extent.rows().len()
                    )),
                    ..CommandOutput::complete()
                }));
            }
            Some((extent.table, extent.rows().start, extent.columns().start))
        } else {
            document
                .projection()
                .table_cell_at(self.cursor)
                .map(|(table, row, cell)| {
                    (
                        table.id,
                        table
                            .rows
                            .partition_point(|candidate| candidate.range.start < row.range.start),
                        row.cells
                            .partition_point(|candidate| candidate.range.start < cell.range.start),
                    )
                })
        };
        let Some((table, row, column)) = target else {
            return Ok(None);
        };
        if value
            .clipboard_fragment()
            .is_some_and(|fragment| fragment.has_complex_table())
        {
            return Ok(Some(CommandOutput::unsupported(
                "A grid containing merged or nested cells cannot be pasted into another table.",
            )));
        }
        if count != 1 {
            return Ok(Some(CommandOutput::unsupported(
                "Counted table matrix paste is not supported. Paste the matrix once.",
            )));
        }
        // Pasting over a selection ends where the selection returns:
        // Insert when it was made from Insert, otherwise Normal.
        let insert = matches!(self.mode, Mode::Insert | Mode::Replace)
            || self.is_text_selection() && matches!(self.selection_return_mode, Mode::Insert | Mode::Replace)
            || self.select_visual_once;
        self.commit_table_edit(
            document,
            TableEditIntent::PasteCells {
                table,
                row,
                column,
                cells,
            },
            insert,
        )?;
        Ok(Some(CommandOutput {
            document_changed: true,
            cursor_moved: true,
            mode_changed: true,
            ..CommandOutput::complete()
        }))
    }

    pub(crate) fn handle_table_input(
        &mut self,
        document: &mut Document,
        event: &InputEvent,
    ) -> Result<Option<CommandOutput>, DocumentError> {
        let line_delete = InputEvent::key('d');
        let event = if self.mode == Mode::VisualLine && self.selection_behavior == SelectionBehavior::Visual
            && matches!(event, InputEvent::Key(Key::Backspace | Key::Delete)) { &line_delete } else { event };
        if self.literal_input_pending() || self.register_pending || self.pending != Pending::None {
            return Ok(None);
        }
        if let Some(extent) = self.table_selection(document) {
            if matches!(event, InputEvent::Key(Key::Escape | Key::Ctrl('['))) {
                self.table_cells = None;
                self.visual_anchor = None;
                self.mode = self.selection_return_mode;
                return Ok(Some(CommandOutput {
                    mode_changed: true,
                    ..CommandOutput::complete()
                }));
            }
            // Native Cut/Paste use one Visual command with an explicit register.
            // Let the ordinary prefix parser retain its register and Ctrl-O grammar.
            if matches!(event, InputEvent::Key(Key::Ctrl('o'))) {
                return Ok(None);
            }
            if self.select_visual_once
                || self.selection_behavior == SelectionBehavior::Visual
                    && self.selection_return_mode == Mode::Normal
            {
                if matches!(event, InputEvent::Key(Key::Char(':'))) {
                    let output = self.enter_visual_ex(document);
                    if output.mode_changed { self.table_cells = None; }
                    return Ok(Some(output));
                }
                if matches!(event, InputEvent::Key(Key::Char('"'))) {
                    return Ok(None);
                }
                if let InputEvent::Key(Key::Char(digit @ '0'..='9')) = event {
                    if *digit != '0' || self.count.is_some() {
                        return Ok(Some(self.push_count(*digit)));
                    }
                }
                if let InputEvent::Key(Key::Char(operation @ ('d' | 'x' | 'y' | 'p' | 'P'))) = event
                {
                    let requested = self.requested_register;
                    if matches!(operation, 'p' | 'P') {
                        let value =
                            match self.require_register_value(document, requested.unwrap_or('"')) {
                                Ok(value) => value,
                                Err(output) => return Ok(Some(output)),
                            };
                        if let Some(output) =
                            self.paste_table_matrix(document, &value, self.count.unwrap_or(1))?
                        {
                            return Ok(Some(output));
                        }
                        // As Visual `p` does, the replaced cells become the
                        // unnamed register once the edit succeeds.
                        let (replaced, _) = document.table_clipboard_fragment(
                            extent.table,
                            extent.rows(),
                            extent.columns(),
                        )?;
                        let replaced = RegisterValue::from_clipboard_fragment(replaced)
                            .map_err(|_| DocumentError::UnsupportedFormatting)?;
                        let insert = self.select_visual_once
                            || matches!(self.selection_return_mode, Mode::Insert | Mode::Replace);
                        self.commit_table_edit(
                            document,
                            TableEditIntent::ReplaceCells {
                                table: extent.table,
                                rows: extent.rows(),
                                columns: extent.columns(),
                                text: value.text.clone(),
                                anchor_row: extent.anchor_row,
                                anchor_column: extent.anchor_column,
                            },
                            insert,
                        )?;
                        self.delete_register(None, replaced, DeletionClass::Large);
                        self.requested_register = None;
                        return Ok(Some(CommandOutput {
                            document_changed: true,
                            cursor_moved: true,
                            mode_changed: true,
                            ..CommandOutput::complete()
                        }));
                    }
                    if *operation != 'y' && self.select_whole_table_text(document, &extent) {
                        return Ok(None);
                    }
                    if let Err(output) = self.require_register_write_kind(requested, *operation == 'y') {
                        return Ok(Some(output));
                    }
                    let (fragment, _) = document.table_clipboard_fragment(
                        extent.table,
                        extent.rows(),
                        extent.columns(),
                    )?;
                    let value = RegisterValue::from_clipboard_fragment(fragment)
                        .map_err(|_| DocumentError::UnsupportedFormatting)?;
                    if *operation == 'y' {
                        self.yank_register(requested, value);
                        if let Some(table) = document.projection().table_by_id(extent.table) {
                            let start = table.rows[extent.rows().start].cells[extent.columns().start].range.start;
                            let end = table.rows[extent.rows().end - 1].cells[extent.columns().end - 1].range.end;
                            self.note_affected_range(document, start..end, false, false);
                        }
                        self.requested_register = None;
                        return Ok(Some(CommandOutput::complete()));
                    }
                    let insert = self.selection_return_mode == Mode::Insert;
                    self.commit_table_edit(
                        document,
                        TableEditIntent::ClearCells {
                            table: extent.table,
                            rows: extent.rows(),
                            columns: extent.columns(),
                        },
                        insert,
                    )?;
                    // Register publication follows successful source verification.
                    self.delete_register(requested, value, DeletionClass::Large);
                    return Ok(Some(CommandOutput {
                        document_changed: true,
                        cursor_moved: true,
                        mode_changed: true,
                        ..CommandOutput::complete()
                    }));
                }
                return Ok(Some(CommandOutput::unsupported(
                    "This command is unavailable for a cell selection.",
                )));
            }
            let replacement = match event {
                InputEvent::Text(text) => Some(text.clone()),
                InputEvent::Key(Key::Char(character)) => Some(character.to_string()),
                InputEvent::Key(Key::Enter | Key::ShiftEnter) => Some("\n".to_owned()),
                _ => None,
            };
            if replacement.is_some()
                || matches!(event, InputEvent::Key(Key::Delete | Key::Backspace))
            {
                if self.select_whole_table_text(document, &extent) {
                    return Ok(None);
                }
                let intent = match replacement.as_ref() {
                    Some(text) => TableEditIntent::ReplaceCells {
                        table: extent.table,
                        rows: extent.rows(),
                        columns: extent.columns(),
                        text: text.clone(),
                        anchor_row: extent.anchor_row,
                        anchor_column: extent.anchor_column,
                    },
                    None => TableEditIntent::ClearCells {
                        table: extent.table,
                        rows: extent.rows(),
                        columns: extent.columns(),
                    },
                };
                let insert = replacement.is_some() || self.is_native_selection();
                self.commit_table_edit(document, intent, insert)?;
                return Ok(Some(CommandOutput {
                    document_changed: true,
                    cursor_moved: true,
                    mode_changed: true,
                    ..CommandOutput::complete()
                }));
            }
            if matches!(event, InputEvent::Key(Key::Escape | Key::Ctrl('['))) {
                self.table_cells = None;
                self.visual_anchor = None;
                self.mode = self.selection_return_mode;
                return Ok(Some(CommandOutput {
                    mode_changed: true,
                    ..CommandOutput::complete()
                }));
            }
            if matches!(
                event,
                InputEvent::Key(
                    Key::Left
                        | Key::Right
                        | Key::Up
                        | Key::Down
                        | Key::Home
                        | Key::End
                        | Key::DocumentStart
                        | Key::DocumentEnd
                        | Key::SelectAll
                )
            ) {
                self.table_cells = None;
                self.visual_anchor = None;
                self.mode = self.selection_return_mode;
                return Ok(None);
            }
            return Ok(Some(CommandOutput::unsupported(
                "This command is unavailable for a cell selection.",
            )));
        } else if self.table_cells.is_some() {
            self.table_cells = None;
            self.visual_anchor = None;
            self.mode = self.selection_return_mode;
        }
        if document.format() != Format::Markdown {
            self.table_tab_selection = false;
            return Ok(None);
        }
        let tab = matches!(event, InputEvent::Key(Key::Tab | Key::BackTab));
        if self.table_tab_selection && !tab {
            self.table_tab_selection = false;
        }
        if !matches!(self.mode, Mode::Insert | Mode::Replace) && !self.table_tab_selection {
            return Ok(None);
        }
        // Paragraph/table separators are structural, just like separators
        // between cells. A single editing key cannot merge the owners from
        // either side; selections and row actions retain their own policies.
        if self.table_edge_key_is_no_op(document, event) {
            return Ok(Some(CommandOutput::complete()));
        }
        let Some((table, row, cell)) = document.projection().table_cell_at(self.cursor) else {
            return Ok(None);
        };
        let innermost = table.at_offset(self.cursor, None).unwrap_or(table);
        let range = innermost
            .cell_at(self.cursor)
            .map_or(cell, |(_, inner)| inner)
            .range
            .clone();
        if tab {
            let backwards = matches!(event, InputEvent::Key(Key::BackTab));
            // At a nested edge, continue with the containing cell's next
            // sibling. Only a forward Tab at the outer edge adds a row.
            let mut grids = vec![(table, row, cell)];
            while let Some(child) = grids
                .last()
                .and_then(|(_, _, cell)| cell.nested.as_ref())
                .and_then(|children| {
                    children.iter().find(|grid| {
                        grid.range.start <= self.cursor && self.cursor <= grid.range.end
                    })
                })
            {
                let Some((row, cell)) = child.cell_at(self.cursor) else {
                    break;
                };
                grids.push((child, row, cell));
            }
            let (table, columns, target) = loop {
                let (grid, row, cell) = grids.pop().expect("outer table");
                let (r, c) = if let Some(origin) = &cell.html {
                    (origin.row, origin.column)
                } else {
                    (
                        grid.rows
                            .partition_point(|candidate| candidate.range.start < row.range.start),
                        row.cells
                            .partition_point(|candidate| candidate.range.start < cell.range.start),
                    )
                };
                let columns = grid.columns.len();
                let ordinal = r * columns + c;
                let limit = grid.rows.len() * columns;
                let available = |n: &usize| {
                    grid.html.is_none() || !grid.rows[*n / columns].cells[*n % columns].missing
                };
                let next = if backwards {
                    (0..ordinal).rev().find(available)
                } else {
                    (ordinal + 1..limit).find(available)
                };
                if let Some(target) = next {
                    break (grid, columns, target);
                }
                if grids.is_empty() {
                    if backwards || grid.html.as_ref().is_some_and(|html| !html.editable) {
                        return Ok(Some(CommandOutput::complete()));
                    }
                    break (grid, columns, limit);
                }
            };
            let table_id = table.id;
            let append_row = target >= table.rows.len() * columns;
            document.end_edit_group();
            document.begin_edit_group();
            let appended = if append_row {
                let (prepared, caret) = document
                    .prepare_table_tab_append(self.cursor, table_id)
                    .map_err(command_document_error)?;
                document
                    .commit_model_transaction(prepared)
                    .map_err(command_document_error)?;
                Some(caret)
            } else {
                None
            };
            let table = document
                .projection()
                .table_by_id(table_id)
                .or_else(|| document.projection().table_at(range.start))
                .ok_or(DocumentError::UnsupportedFormatting)?;
            let next = if let Some(caret) = appended {
                table.cell_at(caret).map(|(_, cell)| cell)
            } else {
                table.rows.get(target / columns).and_then(|row| row.cells.get(target % columns))
            }.ok_or(DocumentError::UnsupportedFormatting)?;
            let mut next = next;
            while let Some(children) = &next.nested {
                let child = if backwards {
                    children.last()
                } else {
                    children.first()
                };
                let Some(child) = child else { break };
                let edge = if backwards {
                    child.range.end
                } else {
                    child.range.start
                };
                let Some((_, inner)) = child.cell_at(edge) else {
                    break;
                };
                next = inner;
            }
            let next_range = next.range.clone();
            self.retire_typing_context();
            self.invalidate_replace_restoration();
            self.table_tab_selection = !next_range.is_empty();
            self.selection_return_mode = Mode::Insert;
            self.mode = if next_range.is_empty() {
                Mode::Insert
            } else {
                Mode::VisualCharacter
            };
            self.selection_behavior = SelectionBehavior::Native;
            self.selection_exclusive = true;
            self.visual_anchor = (!next_range.is_empty()).then_some(next_range.start);
            self.cursor = next_range.end;
            self.position_revision = Some(document.revision());
            self.boundary_affinity = BoundaryAffinity::Downstream;
            if let Some(session) = self.insert_session.as_mut() {
                session.unit_floor = self.cursor;
            }
            return Ok(Some(CommandOutput {
                document_changed: append_row,
                cursor_moved: true,
                mode_changed: true,
                ..CommandOutput::complete()
            }));
        }
        if let InputEvent::Key(key @ (Key::Enter | Key::ShiftEnter)) = event {
            // Enter on an empty final row replaces it with a paragraph after
            // the table, as Enter on an empty list item leaves its list.
            if self.mode == Mode::Insert && matches!(event, InputEvent::Key(Key::Enter)) {
                if let Some((request, cursor)) = document.table_exit_request(self.cursor, true) {
                    self.cursor = super::commit_table_exit(document, request, cursor)?;
                    self.note_paragraph_key(Key::Enter);
                    return Ok(Some(CommandOutput {
                        document_changed: true, cursor_moved: true, ..CommandOutput::complete()
                    }));
                }
            }
            if let Some(prepared) = document.prepare_markdown_cell_break(
                self.cursor, self.insertion_boundary_affinity(), *key == Key::ShiftEnter,
            ).map_err(command_document_error)? {
                let cursor = prepared_cursor(document, &prepared, self.cursor, Association::AfterInsertion)?;
                let inserted = if cursor == self.cursor { "" } else { "\n" };
                let record = document.recorded_source_replacement(
                    &prepared, self.cursor, cursor, inserted.to_owned(), None,
                ).map_err(command_document_error)?;
                document.commit_model_transaction(prepared).map_err(command_document_error)?;
                self.cursor = cursor;
                if *key == Key::Enter {
                    document.note_generated_placeholder(cursor);
                }
                self.note_paragraph_key(*key);
                if let Some(session) = self.insert_session.as_mut() {
                    session.replace_journal.push(ReplaceJournalEntry {
                        autoindent: false, start: record.before_cursor, inserted: record.inserted.clone(),
                        original: record.original.clone(), source_record: Some(record),
                    });
                }
                return Ok(Some(CommandOutput {
                    document_changed: true, cursor_moved: true, ..CommandOutput::complete()
                }));
            }
            if self.mode == Mode::Replace {
                return self.insert_indented_break(document).map(Some);
            }
            return self.insert_text(document, "\n").map(Some);
        }
        // A cell edge is a boundary, as in a word processor: Backspace at a
        // cell's start and Delete at its end do nothing, so holding either
        // key to clear a cell never continues into its neighbor. Tab,
        // Shift-Tab and the arrow keys move between cells.
        if (matches!(
            event,
            InputEvent::Key(Key::Backspace | Key::Ctrl('w' | 'W' | 'u' | 'U'))
        ) && self.cursor == range.start)
            || (matches!(event, InputEvent::Key(Key::Delete)) && self.cursor == range.end)
        {
            return Ok(Some(CommandOutput::complete()));
        }
        Ok(None)
    }
}
