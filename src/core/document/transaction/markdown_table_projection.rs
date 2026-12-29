//! Structural edits confined to an existing table parse only that table. The
//! surrounding projection, text and source-line indexes retain shared subtrees.
use super::*;
use crate::document::{Block, BlockKind};
impl Document {
    pub(super) fn prepare_table_local_reprojection(
        &self,
        patches: &[SourcePatch],
    ) -> Result<Regional<PreparedModelTransaction>, ModelTransactionError> {
        if !self.format().is_markdown() {
            return Ok(Regional::Declined("not Markdown"));
        }
        let Some(first) = patches.first() else {
            return Ok(Regional::Declined("no patches"));
        };
        let Some(table) = self.projection().tables().iter().find(|table| {
            table.source_range.start <= first.range.start
                && patches.last().unwrap().range.end <= table.source_range.end
        }) else {
            return Ok(Regional::Declined("patches are not inside one table"));
        };
        if table.html.is_some() {
            // HTML cells can contain independent Markdown regions. A row or
            // delimiter-based proof cannot establish their parse boundaries.
            return Ok(Regional::Declined("HTML table"));
        }
        // A physical ending belongs to the table, but the caret after it
        // belongs to the following row. Parsing inserted text as a table
        // suffix would invent a break before that retained row and miss any
        // newly admitted table cells there.
        if first.range.start == table.source_range.end
            && table
                .source_rows
                .last()
                .is_some_and(|row| row.source_body.end < table.source_range.end)
        {
            return Ok(Regional::Declined("edit follows the table's final ending"));
        }
        // A table nested in a list or quote is parsed without its owners. Its
        // cells inherit their owner context from the old table, after proving
        // that the inheritance reproduces the old table exactly.
        let old_blocks = self
            .projection()
            .blocks_for_region(&table.range)
            .into_iter()
            .filter(|block| {
                table.range.start <= block.range.start && block.range.end <= table.range.end
            })
            .collect::<Vec<_>>();
        let nested = old_blocks.iter().any(|block| !block.containers.is_empty());
        // The final ending separates this table from the following source row
        // (or exposes the terminal empty row in Source). The table-only parse
        // omits that ending, so it cannot prove an edit which consumes it.
        if let Some(last) = table.source_rows.last() {
            let boundary = last.source_body.end..table.source_range.end;
            if patches
                .iter()
                .any(|patch| patch.range.start < boundary.end && boundary.start < patch.range.end)
            {
                return Ok(Regional::Declined("patches touch the table's final ending"));
            }
        }
        // Prefix/container grammar and destruction of the header need broader
        // context. Ordinary cells and row/column operations remain self-contained.
        let old_source = table.source_range.clone();
        let source = apply_source_patches(&self.state().source, patches)?;
        let new_source = old_source.start
            ..rebase_source_boundary(old_source.end, patches, Association::AfterInsertion)?;
        let revision = Revision(self.next_revision);
        let parse = |bytes: Vec<u8>,
                     range: Range<usize>|
         -> Result<
            (FormattedDocument, Vec<Range<usize>>, Range<usize>),
            ModelTransactionError,
        > {
            let decoded = self.encoding().decode_region(&bytes, range.start)?;
            let mut normalized = normalize(&decoded, self.file_format());
            let mut rows = Vec::new();
            let mut start = range.start;
            for ending in &normalized.endings {
                rows.push(start..ending.source.end);
                start = ending.source.end;
            }
            if start < range.end || rows.is_empty() {
                rows.push(start..range.end);
            }
            // The outer table ending belongs to the retained following boundary.
            // Excluding it from parser input avoids a fictitious trailing cell.
            let terminal = normalized
                .endings
                .last()
                .filter(|ending| ending.source.end == range.end)
                .cloned();
            if let Some(ending) = &terminal {
                normalized.truncate(ending.normalized.start);
            }
            let parsed_source = range.start
                ..terminal
                    .as_ref()
                    .map_or(range.end, |ending| ending.source.start);
            let mut projection = project(
                &normalized,
                self.format(),
                revision,
                parsed_source.start,
                parsed_source.end,
            );
            if terminal.is_some() {
                projection.extend_table_terminal_source(range.end);
            }
            Ok((projection, rows, parsed_source))
        };
        let old_bytes = self
            .state()
            .source
            .bytes_in(old_source.clone())
            .ok_or(DocumentError::InternalInconsistency)?;
        let new_bytes = source
            .bytes_in(new_source.clone())
            .ok_or(DocumentError::InternalInconsistency)?;
        let (mut old_local, _, old_parsed_source) = parse(old_bytes.clone(), old_source.clone())?;
        let (mut regional, source_ranges, new_parsed_source) =
            parse(new_bytes.clone(), new_source.clone())?;
        if nested {
            if old_local.tables().len() != 1
                || regional.tables().len() != 1
                || !inherit_table_owner_context(&mut old_local, &old_blocks)
                || !inherit_table_owner_context(&mut regional, &old_blocks)
            {
                return Ok(Regional::Declined(
                    "nested table owner context cannot be inherited",
                ));
            }
            let inherited = old_local.blocks_for_region(&(0..old_local.text_tree().byte_len()));
            let attributes = |block: &Block| {
                let mut attributes = (*block.attributes).clone();
                attributes.direct_formatting = None;
                attributes
            };
            if inherited.len() != old_blocks.len()
                || inherited.iter().zip(&old_blocks).any(|(new, old)| {
                    new.range.start + table.range.start != old.range.start
                        || new.range.end + table.range.start != old.range.end
                        || attributes(new) != attributes(old)
                })
            {
                return Ok(Regional::Declined(
                    "inherited owner context differs from the old table",
                ));
            }
            // Owner continuation depends only on each row's prefix. A row
            // keeps its owners when it reuses the spelling of a retained
            // continuation row; the first row's prefix may also open them.
            let prefix = |source: &super::super::source::SourceSnapshot,
                          row: &super::super::MarkdownTableSourceRow| {
                source.bytes_in(row.source_range.start..row.source_body.start)
            };
            let old_prefixes = table
                .source_rows
                .iter()
                .map(|row| prefix(&self.state().source, row))
                .collect::<Option<Vec<_>>>()
                .ok_or(DocumentError::InternalInconsistency)?;
            let rows = &regional.tables()[0].source_rows;
            for (index, row) in rows.iter().enumerate() {
                let spelling = prefix(&source, row).ok_or(DocumentError::InternalInconsistency)?;
                let retained = if index == 0 {
                    spelling == old_prefixes[0]
                } else {
                    old_prefixes[1..].contains(&spelling)
                };
                if !retained {
                    return Ok(Regional::Declined("a row's owner prefix changed"));
                }
            }
        }
        if old_local.tables().len() != 1
            || regional.tables().len() != 1
            || old_local.tables()[0].range != (0..old_local.text_tree().byte_len())
            || regional.tables()[0].range != (0..regional.text_tree().byte_len())
            || !self
                .projection()
                .text_tree()
                .range_eq(&table.range, old_local.text_tree())
                .map_err(DocumentError::FormattedTextStorage)?
        {
            return Ok(Regional::Declined(
                "table parse differs from the document or is not one table",
            ));
        }
        // Match source contributors inside the table so unchanged cells retain
        // their anchors even when rows or columns move to different ordinals.
        let edits = {
            // Cell refinement needs the same contiguous text as source matching.
            // Keep each scan only until both checks have finished.
            let old_text = old_local.scan_text();
            let new_text = regional.scan_text();
            let old = (&old_local, old_text.as_ref());
            let new = (&regional, new_text.as_ref());
            let edits = source_backed_edits_from_scans(old, new, patches);
            cell_local_edits(old, new, &edits).unwrap_or(edits)
        };
        let edits = edits
            .into_iter()
            .map(|edit| {
                TextEdit::new(
                    edit.range.start + table.range.start..edit.range.end + table.range.start,
                    edit.replacement,
                )
            })
            .collect::<Vec<_>>();
        let persistent = edits
            .iter()
            .map(|edit| (edit.range.clone(), edit.replacement.as_str()))
            .collect::<Vec<_>>();
        let (target_text, text_work) = self
            .projection()
            .text_tree()
            .splice_prevalidated_batch_with_stats(&persistent)
            .map_err(DocumentError::FormattedTextStorage)?;
        let first_line = self
            .projection()
            .hard_line_at_offset(table.range.start)
            .ok_or(DocumentError::InternalInconsistency)?;
        let last_line = self
            .projection()
            .hard_line_at_offset(table.range.end)
            .ok_or(DocumentError::InternalInconsistency)?;
        let mut next_id = self.next_projected_block_id;
        let projected_bytes = regional.text_tree().byte_len();
        let projected_lines = regional.hard_line_count();
        let (projection, range_work) = match splice_line_local_projection(
            self.projection(),
            regional,
            revision,
            first_line..last_line + 1,
            table.range.clone(),
            old_parsed_source,
            new_parsed_source,
            target_text,
            source.len(),
            false,
            true,
            &edits,
            patches,
            None,
            &mut next_id,
        ) {
            Ok(value) => value,
            Err(SpliceError::Declined(reason)) => return Ok(Regional::Declined(reason)),
            Err(SpliceError::Identity(error)) => {
                return Err(super::super::block_identity_document_error(error).into())
            }
        };
        if nested {
            // Every cell must reconcile to one owner path. An owner that also
            // holds paragraphs outside the table keeps its identity rather than
            // splitting from them; one wholly inside it may be renewed, as by
            // complete reprojection, when no cell text survives.
            let (first, last) = (&old_blocks[0], &old_blocks[old_blocks.len() - 1]);
            let shared = first
                .containers
                .iter()
                .zip(last.containers.iter())
                .map(|(start, end)| {
                    (!start.starts_here || !end.ends_here).then_some(start.container.id)
                })
                .collect::<Vec<_>>();
            let range = table.range.start..table.range.start + projected_bytes;
            let cells = projection
                .blocks_for_region(&range)
                .into_iter()
                .filter(|block| range.start <= block.range.start && block.range.end <= range.end)
                .collect::<Vec<_>>();
            let owners = |block: &Block| {
                block
                    .containers
                    .iter()
                    .map(|member| member.container.id)
                    .collect::<Vec<_>>()
            };
            let path = cells.first().map(owners).unwrap_or_default();
            if path.len() != shared.len()
                || path
                    .iter()
                    .zip(&shared)
                    .any(|(id, shared)| shared.is_some_and(|shared| shared != *id))
                || cells.iter().any(|block| owners(block) != path)
            {
                return Ok(Regional::Declined(
                    "cells do not reconcile to one owner path",
                ));
            }
        }
        let first_source = self
            .state()
            .source_hard_lines
            .line_at_offset(old_source.start)
            .ok_or(DocumentError::InternalInconsistency)?;
        let last_source = self
            .state()
            .source_hard_lines
            .line_at_offset(old_source.end.saturating_sub(1))
            .ok_or(DocumentError::InternalInconsistency)?;
        let (source_hard_lines, source_work) = self
            .state()
            .source_hard_lines
            .replace_ranges_with_stats(first_source..last_source + 1, &source_ranges)
            .ok_or(DocumentError::InternalInconsistency)?;
        let splices = grapheme_closed_snapshot_map_splices(self.projection(), &projection, &edits)?;
        let map = PositionMap::for_text_snapshots(
            self.id,
            self.revision(),
            revision,
            self.projection(),
            &projection,
            splices,
        )?;
        let formatted_splices = edits
            .iter()
            .map(|edit| Splice::new(edit.range.clone(), edit.replacement.len()))
            .collect::<Result<Vec<_>, _>>()?;
        let work = ProjectionWorkStatistics::regional(
            old_bytes.len() + new_bytes.len(),
            projected_bytes,
            projected_lines,
            text_work,
            range_work,
            source_work,
        );
        let state = self
            .state()
            .successor(revision, source, projection, source_hard_lines);
        Ok(Regional::Verified(self.prepared(
            revision,
            ModelChangeSummary {
                kind: ModelChangeKind::TextEdits,
                source_patches: patches.to_vec(),
                formatted_splices,
                projection_work: work,
                style_change: None,
                conversion_warnings: Vec::new(),
            },
            map,
            None,
            next_id,
            PreparedPublication::State(state.into()),
        )))
    }
}

impl Document {
    pub(super) fn build_table_row_candidate(
        &self,
        source: &super::super::source::SourceSnapshot,
        revision: Revision,
        target_text: &FormattedTextTree,
        text_work: FormattedTextSpliceStats,
        edits: &[TextEdit],
        patches: &[SourcePatch],
    ) -> Result<Regional<TextEditCandidate>, ModelTransactionError> {
        let Some(first) = edits.first() else {
            return Ok(Regional::Declined("no edits"));
        };
        let Some((table, _, cell)) = self.projection().table_cell_at(first.range.start) else {
            return Ok(Regional::Declined("edit is not in a table cell"));
        };
        let index = table
            .rows
            .partition_point(|row| row.range.start <= first.range.start)
            .saturating_sub(1);
        let row = &table.rows[index];
        if self
            .projection()
            .blocks_for_region(&row.range)
            .iter()
            .any(|block| !block.containers.is_empty())
        {
            return Ok(Regional::Declined("table row has owners"));
        }
        let html = table.html.is_some();
        let source_row = &table.source_rows[index + usize::from(!html && index != 0)];
        let physical_start = if html {
            let Some(first) = patches.first() else {
                return Ok(Regional::Declined("no patches"));
            };
            first.range.start
        } else {
            source_row.source_range.start
        };
        let physical = self
            .state()
            .source_hard_lines
            .line_at_offset(physical_start)
            .ok_or(DocumentError::InternalInconsistency)?;
        let line = self
            .state()
            .source_hard_lines
            .get(physical)
            .ok_or(DocumentError::InternalInconsistency)?;
        // An HTML row can occupy part of a physical line. Only reparse
        // it alone if the change is confined to character data and cannot
        // change the surrounding block grammar, slot map or group metadata.
        let old_range = if let Some(meta) = &table.html {
            let table_end = rebase_source_boundary(
                table.source_range.end,
                patches,
                Association::AfterInsertion,
            )?;
            if !meta.editable
                || !meta.isolated_rows
                || meta.footer_start.is_some()
                || meta.empty_body_end.is_some()
                || table_end
                    .checked_sub(table.source_range.start)
                    .is_none_or(|size| size > super::super::MAX_HTML_TABLE_BYTES - 4)
                || (index > 0 && table.rows[index - 1].range.end >= row.range.start)
                || table
                    .rows
                    .get(index + 1)
                    .is_some_and(|next| next.range.start <= row.range.end)
                || row.cells.iter().any(|c| {
                    c.missing
                        || c.nested.is_some()
                        || c.html
                            .as_ref()
                            .is_none_or(|h| h.rowspan != 1 || h.colspan != 1)
                })
                || edits.iter().any(|edit| {
                    edit.range.start < cell.range.start || edit.range.end > cell.range.end
                })
                || patches.iter().any(|patch| {
                    patch.range.start < cell.source_range.start
                        || patch.range.end > cell.source_range.end
                })
            {
                return Ok(Regional::Declined(
                    "HTML row is not isolated or the edit leaves its cell",
                ));
            }
            let body = cell.source_range.start
                ..rebase_source_boundary(
                    cell.source_range.end,
                    patches,
                    Association::AfterInsertion,
                )?;
            let bytes = source
                .bytes_in(body.clone())
                .ok_or(DocumentError::InternalInconsistency)?;
            let before = self.table_source_text(cell.source_range.clone())?;
            let after = self.encoding().decode_region(&bytes, body.start)?.text;
            if cell.html.as_ref().is_some_and(|h| h.markdown) {
                // First input in a new HTML cell writes a blank-delimited
                // Markdown paragraph. An ordinary word edit on its sole line
                // changes neither its block role nor document references.
                let gap = self.file_format().spelling().repeat(2);
                let simple = |text: &str| {
                    text.strip_prefix(&gap)
                        .and_then(|s| s.strip_suffix(&gap))
                        .is_some_and(|s| {
                            !s.is_empty()
                                && s.starts_with(char::is_alphabetic)
                                && s.chars().all(|c| c.is_alphanumeric() || c == ' ')
                        })
                };
                let (_, content) = self.physical_line_ranges(physical)?;
                let pad = self.encoding().encoded_text_len(&gap);
                if !simple(&before)
                    || !simple(&after)
                    || content != (cell.source_range.start + pad..cell.source_range.end - pad)
                    || patches
                        .iter()
                        .any(|p| p.range.start < content.start || p.range.end > content.end)
                {
                    return Ok(Regional::Declined(
                        "HTML Markdown cell is not a simple paragraph",
                    ));
                }
            } else if before.contains(['<', '\r', '\n']) || after.contains(['<', '\r', '\n']) {
                return Ok(Regional::Declined(
                    "HTML cell text has markup or line breaks",
                ));
            }
            source_row.source_range.clone()
        } else {
            if source_row.source_body.start != source_row.source_range.start {
                return Ok(Regional::Declined("row has an indentation prefix"));
            }
            source_row.source_body.clone()
        };
        if edits
            .iter()
            .any(|edit| edit.range.start < row.range.start || edit.range.end > row.range.end)
            || patches.iter().any(|patch| {
                patch.range.start < source_row.source_body.start
                    || patch.range.end > source_row.source_body.end
            })
        {
            return Ok(Regional::Declined("edits extend beyond the row"));
        }
        let new_start =
            rebase_source_boundary(old_range.start, patches, Association::BeforeInsertion)?;
        let new_end = rebase_source_boundary(old_range.end, patches, Association::AfterInsertion)?;
        let bytes = source
            .bytes_in(new_start..new_end)
            .ok_or(DocumentError::InternalInconsistency)?;
        let decoded = self.encoding().decode_region(&bytes, new_start)?;
        if decoded.text.contains(['\r', '\n'])
            && (!cell.html.as_ref().is_some_and(|h| h.markdown) || decoded.text.contains('['))
        {
            return Ok(Regional::Declined("row text gains line breaks"));
        }
        let columns = table.columns.len();
        let ending = self.file_format().spelling();
        let (prefix, suffix, stub_index) = if html {
            ("<table>".to_owned(), "</table>".to_owned(), 0)
        } else {
            let delimiter = format!("|{}", " --- |".repeat(columns));
            if index == 0 {
                (String::new(), format!("{ending}{delimiter}"), 0)
            } else {
                let header = format!("|{}", " h |".repeat(columns));
                (
                    format!("{header}{ending}{delimiter}{ending}"),
                    String::new(),
                    1,
                )
            }
        };
        let prefix_bytes = self.encoding().encode_fragment(&prefix)?;
        let mut stub = prefix_bytes.clone();
        stub.extend_from_slice(&bytes);
        stub.extend(self.encoding().encode_fragment(&suffix)?);
        let decoded = self.encoding().decode_region(&stub, 0)?;
        let normalized = normalize(&decoded, self.file_format());
        let projected = project(&normalized, self.format(), revision, 0, stub.len());
        let Some(parsed_table) = projected
            .tables()
            .first()
            .filter(|table| table.columns.len() == columns)
        else {
            return Ok(Regional::Declined(
                "stub does not parse as a table with the same columns",
            ));
        };
        if parsed_table.rows.len() != stub_index + 1 || parsed_table.html.is_some() != html {
            return Ok(Regional::Declined("stub parses a different row structure"));
        }
        let source_delta = new_start as i128 - prefix_bytes.len() as i128;
        let physical_end = rebase_source_boundary(line.end, patches, Association::AfterInsertion)?;
        let Some((regional, mut parsed_row, mut parsed_source_row)) =
            projected.extract_table_row(stub_index, source_delta, new_start..new_end)
        else {
            return Ok(Regional::Declined("stub row cannot be extracted"));
        };
        let delta: isize = edits
            .iter()
            .map(|edit| edit.replacement.len() as isize - edit.range.len() as isize)
            .sum();
        let new_row_end = row
            .range
            .end
            .checked_add_signed(delta)
            .ok_or(DocumentError::InternalInconsistency)?;
        if !target_text
            .range_eq(&(row.range.start..new_row_end), regional.text_tree())
            .map_err(DocumentError::FormattedTextStorage)?
        {
            return Ok(Regional::Declined("row text differs from the target"));
        }
        use super::super::range_index::RangedItem;
        parsed_row = parsed_row
            .with_transform(row.range.start..new_row_end, 0, None)
            .ok_or(DocumentError::InternalInconsistency)?;
        parsed_source_row = parsed_source_row
            .with_transform(row.range.start..new_row_end, 0, None)
            .ok_or(DocumentError::InternalInconsistency)?;
        if html {
            // The stub cannot infer header alignment from other rows or
            // inherit a group. Only the cell contents and ranges changed.
            parsed_row.html = row.html.clone();
            for (new, old) in parsed_row.cells.iter_mut().zip(&row.cells) {
                let (Some(new), Some(old)) = (&mut new.html, &old.html) else {
                    return Ok(Regional::Declined("parsed HTML cell has no HTML metadata"));
                };
                if new.direction != old.direction || new.header != old.header {
                    return Ok(Regional::Declined("HTML cell direction or header changed"));
                }
                new.row = index;
                new.row_header = old.row_header;
                new.alignment = old.alignment;
                new.vertical = old.vertical;
            }
        } else {
            parsed_row.source_range.end = physical_end;
            parsed_source_row.source_range.end = physical_end;
        }
        let first_line = self
            .projection()
            .hard_line_at_offset(row.range.start)
            .ok_or(DocumentError::InternalInconsistency)?;
        let last_line = self
            .projection()
            .hard_line_at_offset(row.range.end)
            .ok_or(DocumentError::InternalInconsistency)?;
        let projected_bytes = regional.text_tree().byte_len();
        let projected_lines = regional.hard_line_count();
        let mut next_id = self.next_projected_block_id;
        let splice = splice_line_local_projection(
            self.projection(),
            regional,
            revision,
            first_line..last_line + 1,
            row.range.clone(),
            old_range,
            new_start..new_end,
            target_text.clone(),
            source.len(),
            false,
            true,
            edits,
            patches,
            None,
            &mut next_id,
        );
        let (mut projection, mut range_work) = match splice {
            Ok(value) => value,
            // The row gates above admit only edits that keep the row's block
            // shape, and no known input reaches this. Debug builds stop so a
            // new case is noticed; release builds still decline safely.
            Err(SpliceError::Declined(reason)) => {
                debug_assert!(false, "table row splice declined: {reason}");
                return Ok(Regional::Declined(reason));
            }
            Err(SpliceError::Identity(error)) => {
                return Err(super::super::block_identity_document_error(error).into())
            }
        };
        range_work.add_range_statistics(
            projection
                .replace_table_row_metadata(table.id, index, parsed_row, parsed_source_row)
                .ok_or(DocumentError::InternalInconsistency)?,
        );
        let (source_hard_lines, source_work) = self
            .state()
            .source_hard_lines
            .replace_ranges_with_stats(physical..physical + 1, &[line.start..physical_end])
            .ok_or(DocumentError::InternalInconsistency)?;
        Ok(Regional::Verified(TextEditCandidate {
            state: self
                .state()
                .successor(revision, source.clone(), projection, source_hard_lines)
                .into(),
            work: ProjectionWorkStatistics::regional(
                stub.len(),
                projected_bytes,
                projected_lines,
                text_work,
                range_work,
                source_work,
            ),
            block_ids_already_reconciled: true,
            next_projected_block_id: next_id,
            reprojected_region: Some((
                row.range.clone(),
                row.range.start..row.range.start + projected_bytes,
            )),
        }))
    }
}

/// Give the cells of a table parsed without its owners the owner context of
/// the old table's cells. Corresponding cells keep their own context; after a
/// structural change the first and last cells keep the old edge memberships
/// and interior cells share the old interior context, which must be uniform.
fn inherit_table_owner_context(projection: &mut FormattedDocument, old: &[Block]) -> bool {
    let mut blocks = projection.blocks_for_region(&(0..projection.text_tree().byte_len()));
    let (count, old_count) = (blocks.len(), old.len());
    if count == 0 || old_count == 0 || count != old_count && (count < 2 || old_count < 2) {
        return false;
    }
    let context = |block: &Block| {
        (
            block.kind.clone(),
            block.quote_depth,
            block.list_loose,
            block.list_editing,
            block.task_checkbox,
            block.checkbox_insertable,
            block
                .containers
                .iter()
                .map(|member| (member.container.id, member.starts_here, member.ends_here))
                .collect::<Vec<_>>(),
        )
    };
    let interior = old.get(1..old_count.saturating_sub(1)).unwrap_or_default();
    if interior
        .iter()
        .any(|block| context(block) != context(&interior[0]))
    {
        return false;
    }
    for (index, block) in blocks.iter_mut().enumerate() {
        let source = if count == old_count {
            &old[index]
        } else if index == 0 {
            &old[0]
        } else if index + 1 == count {
            &old[old_count - 1]
        } else if let Some(source) = interior.first() {
            source
        } else {
            return false;
        };
        if matches!(source.kind, BlockKind::ListItem { .. }) {
            block.kind = source.kind.clone();
        }
        block.quote_depth = source.quote_depth;
        block.list_loose = source.list_loose;
        block.list_editing = source.list_editing;
        block.task_checkbox = source.task_checkbox;
        block.checkbox_insertable = source.checkbox_insertable;
        block.containers = source.containers.clone();
    }
    projection.try_install_paragraph_partition(blocks).is_ok()
}

/// Cell separators are structural and have no source contributor, so a change
/// to adjacent cells matches as one edit spanning them. When the table keeps
/// its shape, confine each change to its own cell so that every cell keeps its
/// identity and anchors, as the separators between them do.
fn cell_local_edits(
    (old, old_text): (&FormattedDocument, &str),
    (new, new_text): (&FormattedDocument, &str),
    edits: &[TextEdit],
) -> Option<Vec<TextEdit>> {
    let cells = |projection: &FormattedDocument| {
        projection.tables().first().map(|table| {
            table
                .rows
                .iter()
                .map(|row| {
                    row.cells
                        .iter()
                        .map(|cell| cell.range.clone())
                        .collect::<Vec<_>>()
                })
                .collect::<Vec<_>>()
        })
    };
    let (old_rows, new_rows) = (cells(old)?, cells(new)?);
    if old_rows.len() != new_rows.len()
        || old_rows
            .iter()
            .zip(&new_rows)
            .any(|(old, new)| old.len() != new.len())
    {
        return None;
    }
    let (old_cells, new_cells) = (old_rows.concat(), new_rows.concat());
    let contained = |edit: &TextEdit, cell: &Range<usize>| {
        cell.start <= edit.range.start && edit.range.end <= cell.end
    };
    if edits
        .iter()
        .all(|edit| old_cells.iter().any(|cell| contained(edit, cell)))
    {
        return None;
    }
    let mut result = Vec::new();
    for (old_cell, new_cell) in old_cells.iter().zip(&new_cells) {
        let crossing = edits.iter().any(|edit| {
            !contained(edit, old_cell)
                && edit.range.start <= old_cell.end
                && old_cell.start <= edit.range.end
        });
        if !crossing {
            result.extend(
                edits
                    .iter()
                    .filter(|edit| contained(edit, old_cell))
                    .cloned(),
            );
            continue;
        }
        let (before, after) = (&old_text[old_cell.clone()], &new_text[new_cell.clone()]);
        let prefix = before
            .char_indices()
            .zip(after.chars())
            .find(|((_, a), b)| a != b)
            .map_or(before.len().min(after.len()), |((at, _), _)| at);
        let suffix = before[prefix..]
            .chars()
            .rev()
            .zip(after[prefix..].chars().rev())
            .take_while(|(a, b)| a == b)
            .map(|(a, _)| a.len_utf8())
            .sum::<usize>();
        if prefix + suffix < before.len().max(after.len()) {
            result.push(TextEdit::new(
                old_cell.start + prefix..old_cell.end - suffix,
                &after[prefix..after.len() - suffix],
            ));
        }
    }
    // The cells changed only as these edits say, and everything between them
    // is identical, exactly when they reproduce the new table text.
    let mut remaining = new_text;
    let mut at = 0;
    for edit in &result {
        remaining = remaining
            .strip_prefix(&old_text[at..edit.range.start])?
            .strip_prefix(&edit.replacement)?;
        at = edit.range.end;
    }
    (remaining == &old_text[at..]).then_some(result)
}
