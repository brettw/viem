//! Leave a Markdown table after its last row. The new paragraph keeps the
//! table's quote or list item, and the retained rows stay byte-exact.
use super::*;

/// The removed grid tail and new break are in pre-edit text coordinates.
/// A visible comment can separate them even on a single source line.
struct TableExit {
    tail: Range<usize>,
    break_at: usize,
    source: Range<usize>,
    separator: String,
    rows: usize,
    remove_row: Option<Range<usize>>,
}

impl TableExit {
    fn cursor(&self) -> usize {
        self.break_at - self.tail.len() + 1
    }
}

impl Document {
    /// A request to leave the table whose last row holds `at`, and the caret
    /// in the new paragraph after it. With `remove_empty_row` the row must be
    /// an empty body row, which the exit removes.
    pub(crate) fn table_exit_request(
        &self,
        at: usize,
        remove_empty_row: bool,
    ) -> Option<(ModelRequest, usize)> {
        let exit = self.queried_table_exit(at, remove_empty_row)?;
        Some((
            ModelRequest::ExitTable {
                document: self.id(),
                revision: self.revision(),
                at,
                remove_empty_row,
            },
            exit.cursor(),
        ))
    }

    /// Whether `at` is on the last row of a table with nothing after it in
    /// the document, where moving down has nowhere else to go.
    pub(crate) fn is_on_final_table_row(&self, at: usize) -> bool {
        self.format() == Format::Markdown
            && self
                .projection()
                .table_at(at)
                .and_then(|table| table.rows.last().map(|row| (table, row)))
                .is_some_and(|(table, row)| {
                    row.range.start <= at
                        && at <= row.range.end
                        && table.range.end == self.projection().text_tree().byte_len()
                })
    }

    /// A visible comment on the closing table line moves the structural
    /// separator after the comment. Check the same boundary used by `o`.
    pub(crate) fn is_table_exit_boundary(&self, at: usize) -> bool {
        let projection = self.projection();
        if let Some(table) = projection.table_at(at) {
            return table.range.end == at;
        }
        if projection.tables().is_empty()
            || projection.text_tree().byte_chunk_at(at).first() != Some(&b'\n')
        {
            return false;
        }
        projection
            .blocks_for_region(&(at..at))
            .iter()
            .find(|block| block.markdown_html && block.range.end == at)
            .and_then(|block| block.range.start.checked_sub(1))
            .and_then(|end| {
                projection
                    .table_at(end)
                    .filter(|table| table.html.is_some() && table.range.end == end)
            })
            .and_then(|table| self.queried_table_exit(table.range.end, false))
            .is_some_and(|exit| exit.break_at == at)
    }

    /// The table exit for an availability query, which cannot report an
    /// error. `table_exit` fails only when its own lookups disagree with
    /// the projection, so debug builds stop there instead of hiding it.
    fn queried_table_exit(&self, at: usize, remove_empty_row: bool) -> Option<TableExit> {
        self.table_exit(at, remove_empty_row)
            .inspect_err(|error| debug_assert!(false, "table exit query at {at} failed: {error:?}"))
            .ok()
            .flatten()
    }

    pub(super) fn prepare_table_exit(
        &self,
        at: usize,
        remove_empty_row: bool,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        let exit = self
            .table_exit(at, remove_empty_row)?
            .ok_or(DocumentError::UnsupportedFormatting)?;
        let nested = self.projection().table_at(at).is_some_and(|root| {
            root.at_offset(at, None)
                .is_some_and(|inner| inner.id != root.id)
        });
        let separator = self.encoding().encode_fragment(&exit.separator)?;
        let cursor = exit.cursor();
        let mut patches = Vec::new();
        if let Some(row) = exit.remove_row {
            patches.push(SourcePatch::primary(row, Vec::new()));
        }
        patches.push(SourcePatch::primary(exit.source, separator));
        let mut prepared = if exit.break_at == exit.tail.end {
            self.prepare_exit_split(exit.tail.clone(), patches)?
        } else {
            // Keep the comment outside both edits so its anchors survive
            // removal of the empty row and insertion of the new paragraph.
            let mut edits = Vec::new();
            if !exit.tail.is_empty() {
                edits.push(TextEdit::new(exit.tail.clone(), ""));
            }
            edits.push(TextEdit::new(exit.break_at..exit.break_at, "\n"));
            self.prepare_text_edits_with_patch_policy(edits, Some(patches), true)?
        };
        self.record_structural_placeholders(&mut prepared)?;
        let PreparedPublication::State(candidate) = &prepared.publication else {
            return Err(DocumentError::VerificationFailed.into());
        };
        // The table keeps its other rows and the new empty paragraph
        // remains in the table's own containers.
        let projection = &candidate.projection;
        if nested {
            let root = projection
                .table_at(cursor)
                .ok_or(DocumentError::VerificationFailed)?;
            let inner = root
                .at_offset(exit.tail.start, None)
                .ok_or(DocumentError::VerificationFailed)?;
            if inner.id == root.id
                || inner.range.end != exit.tail.start
                || inner.rows.len() != exit.rows
            {
                return Err(DocumentError::VerificationFailed.into());
            }
            self.prepared_text_point(&prepared, cursor)?;
            return Ok(prepared);
        }
        let table = projection
            .table_at(exit.tail.start)
            .filter(|table| table.range.end == exit.tail.start);
        let blocks = projection.blocks_for_region(&(exit.tail.start..cursor));
        let cell = blocks
            .iter()
            .find(|block| block.range.end == exit.tail.start);
        let paragraph = blocks.iter().find(|block| block.range == (cursor..cursor));
        if !table.is_some_and(|table| table.rows.len() == exit.rows)
            || projection.table_at(cursor).is_some()
            || !cell.zip(paragraph).is_some_and(|(cell, paragraph)| {
                !paragraph.style.is_code_block()
                    && paragraph.quote_depth == cell.quote_depth
                    && paragraph.list_level() == cell.list_level()
                    && paragraph.list_item_owner() == cell.list_item_owner()
            })
        {
            return Err(DocumentError::VerificationFailed.into());
        }
        self.prepared_text_point(&prepared, cursor)?;
        Ok(prepared)
    }

    fn table_exit(
        &self,
        at: usize,
        remove_empty_row: bool,
    ) -> Result<Option<TableExit>, DocumentError> {
        if self.format() != Format::Markdown {
            return Ok(None);
        }
        let Some(root) = self.projection().table_at(at) else {
            return Ok(None);
        };
        let Some((table, true)) = root.at_offset_with_editability(at, None) else {
            return Ok(None);
        };
        let Some(row) = table.rows.last() else {
            return Ok(None);
        };
        if at < row.range.start || at > row.range.end {
            return Ok(None);
        }
        if remove_empty_row
            && (table.rows.len() < 2 || row.cells.iter().any(|cell| !cell.range.is_empty()))
        {
            return Ok(None);
        }
        let Some(cell) = super::super::edit_boundary::paragraph_at(self, row.range.start)? else {
            return Ok(None);
        };
        let lines = &self.state().source_hard_lines;
        // A table without body rows ends with its delimiter row.
        let Some(last) = table.source_rows.last() else {
            return Ok(None);
        };
        let html = table.html.is_some();
        if table.html.as_ref().is_some_and(|h| !h.editable)
            || remove_empty_row
                && html
                && (row.html.as_ref().is_some_and(|h| h.head || h.foot)
                    || row.cells.iter().any(|c| c.missing))
        {
            return Ok(None);
        }
        let exit_at = table.source_range.end + table.html.as_ref().map_or(0, |h| h.exit_offset);
        let remove_row = if html && remove_empty_row {
            Some(self.html_row_removal_range(row.source_range.clone())?)
        } else {
            None
        };
        if table.id != root.id || table.html.as_ref().is_some_and(|h| h.inside_details) {
            let end = exit_at;
            return Ok(Some(TableExit {
                break_at: table.range.end,
                tail: if remove_empty_row {
                    row.range.start.saturating_sub(1)..table.range.end
                } else {
                    table.range.end..table.range.end
                },
                source: end..end,
                separator: "<p></p>".into(),
                rows: table.rows.len() - usize::from(remove_empty_row),
                remove_row,
            }));
        }
        let position = if html {
            exit_at.saturating_sub(1)
        } else {
            last.source_range.start
        };
        let Some(index) = lines.line_at_offset(position) else {
            return Ok(None);
        };
        let Some((content_source, content, terminated)) = self.table_row_line(index)? else {
            return Ok(None);
        };
        let prefix = &content[..self.markdown_container_prefix_len(&content)];
        // A list item keeps its whole continuation indent; outside lists,
        // only quote markers carry over to the new paragraph.
        let continuation = if cell.list_level().is_some() {
            prefix
        } else {
            &prefix[..super::super::markdown_quotes::prefix(prefix)]
        };
        let ending = self.file_format().spelling();
        let separator = if continuation.is_empty() {
            // An unterminated last row also gains the ending that keeps the
            // new paragraph.
            ending.repeat(if terminated { 2 } else { 3 })
        } else {
            format!(
                "{ending}{}{ending}{continuation}<span></span>",
                continuation.trim_end_matches([' ', '\t'])
            )
        };
        let encoded = |text: &str| {
            self.encoding()
                .encode_fragment(text)
                .map(|bytes| bytes.len())
        };
        // Source offsets come from the physical line, never from re-encoding
        // decoded text: invalid bytes decode to U+FFFD, whose encoding has a
        // different length.
        let end = content_source.end;
        if html {
            // A row and its closing table tag can share a physical line.
            // Delete only the row, and insert the exit after the entire grid.
            let trailing = content.len() - content.trim_end_matches([' ', '\t']).len();
            let break_at = if end - encoded(&content[content.len() - trailing..])? == exit_at {
                table.range.end
            } else {
                let bytes = self.source_bytes_in(exit_at..end)?;
                let suffix = super::super::line_endings::normalize_literal(
                    &self.encoding().decode_region(&bytes, exit_at)?,
                    self.file_format(),
                );
                let Some(last) = super::super::html::table_line_comment_end(&suffix.text) else {
                    return Ok(None);
                };
                let point = suffix.source_at(last);
                let mapped = self
                    .projection()
                    .map_source_boundary(self.revision(), point, BoundaryAffinity::Upstream)
                    .map_err(|_| DocumentError::AmbiguousProjection)?;
                if mapped.formatted_offset <= table.range.end {
                    return Ok(None);
                }
                mapped.formatted_offset
            };
            return Ok(Some(TableExit {
                break_at,
                tail: if remove_empty_row {
                    row.range.start.saturating_sub(1)..table.range.end
                } else {
                    table.range.end..table.range.end
                },
                source: end..end,
                separator,
                rows: table.rows.len() - usize::from(remove_empty_row),
                remove_row,
            }));
        }
        let (tail, start) = if remove_empty_row {
            let Some(previous) = index.checked_sub(1) else {
                return Ok(None);
            };
            let Some((previous, _, _)) = self.table_row_line(previous)? else {
                return Ok(None);
            };
            (row.range.start - 1..table.range.end, previous.end)
        } else {
            (table.range.end..table.range.end, end)
        };
        Ok(Some(TableExit {
            break_at: table.range.end,
            tail,
            source: start..end,
            separator,
            remove_row: None,
            rows: table.rows.len() - usize::from(remove_empty_row),
        }))
    }

    /// A physical source line's content range without its ending, the
    /// decoded content, and whether the line had an ending.
    fn table_row_line(
        &self,
        index: usize,
    ) -> Result<Option<(Range<usize>, String, bool)>, DocumentError> {
        if index >= self.state().source_hard_lines.len() {
            return Ok(None);
        }
        // Only this file format's delimiter ends the line; other CR/LF bytes
        // are content.
        let (line, content) = self.physical_line_ranges(index)?;
        let bytes = self.source_bytes_in(content.clone())?;
        // A line that does not decode as a whole has no exit to offer.
        let Ok(decoded) = self.encoding().decode_region(&bytes, content.start) else {
            return Ok(None);
        };
        Ok(Some((
            content.clone(),
            decoded.text,
            content.end < line.end,
        )))
    }
}
