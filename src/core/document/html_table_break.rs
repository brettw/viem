//! A cell has one outer presentation block. Enter follows the inner
//! Markdown block that actually owns the insertion point.
use super::super::{markdown_blocks, markdown_quotes, source_edit, HtmlTableBlockKind as Kind};
use super::*;

impl Document {
    pub(crate) fn prepare_markdown_cell_break(
        &self,
        at: usize,
        affinity: BoundaryAffinity,
        hard: bool,
    ) -> Result<Option<PreparedModelTransaction>, ModelTransactionError> {
        let Some(root) = self.projection().table_at(at) else {
            return Ok(None);
        };
        let Some((grid, editable)) = root.at_offset_with_editability(at, None) else {
            return Ok(None);
        };
        let Some((_, cell)) = grid.cell_at(at) else {
            return Ok(None);
        };
        let Some(meta) = &cell.html else {
            return Ok(None);
        };
        let offset = at - cell.range.start;
        let index = meta.blocks.partition_point(|b| b.range.end < offset);
        let Some(block) = meta
            .blocks
            .get(index)
            .filter(|b| b.markdown && b.range.start <= offset)
        else {
            return Ok(None);
        };
        if !editable {
            return Err(markdown_table_edit::unsupported(
                "Edit this table in source view.",
            ));
        }
        let point = |pos| {
            source_edit::insertion_point(self.projection(), pos, Some(affinity))
                .filter(|at| (cell.source_range.start..=cell.source_range.end).contains(at))
                .ok_or(DocumentError::AmbiguousProjection)
        };
        let source = point(at)?;
        let start = cell.range.start + block.range.start;
        let end = cell.range.start + block.range.end;
        let code = block.kind == Kind::Code;
        let mut extra = Vec::new();
        let mut separator = if code {
            // A fenced code body already has its own physical lines.
            let line = self.table_content_line(root)?;
            format!("\n{}", &line[self.file_format().spelling().len()..])
        } else if hard {
            "<br>".to_owned()
        } else {
            let line = self.table_content_line(root)?;
            let outer = &line[self.file_format().spelling().len()..];
            let mut prefix = outer.to_owned();
            let first = point(start)?;
            let row = self.physical_line_at_source(first)?;
            // A quote on a single source line can be projected as an
            // ordinary paragraph. Its physical prefix still owns the split.
            let quote = markdown_quotes::prefix(row.content_text());
            if quote > outer.len() {
                prefix = row.content_text()[..quote].to_owned();
            }
            if let Kind::Item { ordered } = block.kind {
                let leading = self.table_source_text(row.content_range.start..first)?;
                let content = leading
                    .strip_prefix(&prefix)
                    .ok_or(DocumentError::AmbiguousProjection)?;
                let marker = markdown_blocks::marker_prefix_length(content)
                    .ok_or(DocumentError::AmbiguousProjection)?;
                let task = markdown_blocks::task_prefix_length(&content[marker..]);
                let next = if ordered {
                    let digits = content
                        .trim_start_matches([' ', '\t'])
                        .split_once(['.', ')'])
                        .ok_or(DocumentError::AmbiguousProjection)?
                        .0;
                    digits
                        .parse::<u64>()
                        .ok()
                        .and_then(|n| n.checked_add(1))
                        .ok_or(DocumentError::AmbiguousProjection)?
                } else {
                    0
                };
                let mut sibling =
                    markdown_blocks::ListPrefix::parse(content, start != end)
                        .ok_or(DocumentError::AmbiguousProjection)?.sibling(ordered, next);
                if task.is_some() {
                    sibling.push_str("[ ] ");
                }
                if start == end {
                    // Enter on an empty item removes its marker, keeping
                    // a real paragraph even at the edge of the region.
                    let from = row.content_range.start + self.encoding().encoded_text_len(&prefix);
                    let to = from
                        + self
                            .encoding()
                            .encoded_text_len(&content[..marker + task.unwrap_or(0)]);
                    if from < cell.source_range.start || to > cell.source_range.end {
                        return Err(DocumentError::AmbiguousProjection.into());
                    }
                    let mut replacement = String::new();
                    if index > 0 && matches!(meta.blocks[index - 1].kind, Kind::Item { .. }) {
                        replacement.push_str(&line);
                    }
                    if !row.content_text().contains("<span></span>") {
                        replacement.push_str("<span></span>");
                    }
                    let patch = SourcePatch::primary(
                        from..to,
                        self.encoding().encode_fragment(&replacement)?,
                    );
                    let mut prepared = self.prepare_text_edits_with_patch_policy(
                        vec![TextEdit::new(at..at, "")], Some(vec![patch]), true,
                    )?;
                    self.record_structural_placeholders(&mut prepared)?;
                    return Ok(Some(prepared));
                }
                if ordered {
                    // Only the following siblings using this marker and
                    // indentation belong to the same ordered run.
                    let mut number = next;
                    let indent = content.len() - content.trim_start_matches([' ', '\t']).len();
                    let base = format!("{prefix}{}", &content[..indent]);
                    let delimiter = content[indent..].bytes().find(|b| !b.is_ascii_digit());
                    for following in &meta.blocks[index + 1..] {
                        if !following.markdown || following.kind != block.kind {
                            break;
                        }
                        let body = point(cell.range.start + following.range.start)?;
                        let line = self.physical_line_at_source(body)?;
                        let Some(marker) = line.content_text().strip_prefix(&base) else {
                            break;
                        };
                        let digits = marker.bytes().take_while(u8::is_ascii_digit).count();
                        if digits == 0 || marker.as_bytes().get(digits).copied() != delimiter {
                            break;
                        }
                        number += 1;
                        let spelling = number.to_string();
                        if spelling != marker[..digits] {
                            let from =
                                line.content_range.start + self.encoding().encoded_text_len(&base);
                            let to = from + self.encoding().encoded_text_len(&marker[..digits]);
                            if to > body {
                                return Err(DocumentError::AmbiguousProjection.into());
                            }
                            extra.push(SourcePatch::primary(
                                from..to,
                                self.encoding().encode_fragment(&spelling)?,
                            ));
                        }
                    }
                }
                format!("\n{prefix}{sibling}")
            } else {
                format!("\n{}\n{prefix}", prefix.trim_end_matches([' ', '\t']))
            }
        };
        if !hard && !code {
            if at == start {
                separator.insert_str(0, "<span></span>");
            }
            if at == end {
                separator.push_str("<span></span>");
            }
            // Splitting either side of a space makes it paragraph-edge
            // whitespace. Protect only the exposed literal contributors.
            let text = self.projection().text_tree();
            let blank = |pos| matches!(text.byte_chunk_at(pos).first(), Some(b' ' | b'\t'));
            let mut left = at;
            let mut right = at;
            while left > start && blank(left - 1) {
                left -= 1;
            }
            while right < end && blank(right) {
                right += 1;
            }
            for pos in left..right {
                let raw = self
                    .projection()
                    .source_range(pos..pos + 1)
                    .ok_or(DocumentError::AmbiguousProjection)?;
                let spelling = self.table_source_text(raw.clone())?;
                if spelling == " " || spelling == "\t" {
                    let escaped = if spelling == " " { "&#32;" } else { "&#9;" };
                    extra.push(SourcePatch::primary(
                        raw,
                        self.encoding().encode_fragment(escaped)?,
                    ));
                }
            }
        }
        let scopes = if code {
            None
        } else if hard {
            markdown_split::hard_break_patches(self, at, source, &separator)?
        } else {
            markdown_split::patches_with_separator(self, &(at..at), "\n", &separator, Some(source))?
        };
        let mut patches = if let Some(patches) = scopes {
            patches
        } else {
            let syntax = spell_logical_breaks(&separator, self.file_format());
            vec![SourcePatch::primary(
                source..source,
                self.encoding().encode_fragment(&syntax)?,
            )]
        };
        patches.append(&mut extra);
        patches.sort_by_key(|patch| (patch.range.start, patch.range.end));
        patches.dedup();
        if patches
            .iter()
            .any(|p| p.range.start < cell.source_range.start || p.range.end > cell.source_range.end)
        {
            return Err(DocumentError::AmbiguousProjection.into());
        }
        let mut prepared = self.prepare_exit_split(at..at, patches)?;
        self.record_structural_placeholders(&mut prepared)?;
        let PreparedPublication::State(candidate) = &prepared.publication else {
            return Err(DocumentError::VerificationFailed.into());
        };
        let new_cell = candidate
            .projection
            .table_at(at)
            .and_then(|root| root.at_offset(at, None))
            .and_then(|table| table.cell_at(at))
            .map(|(_, cell)| cell)
            .ok_or(DocumentError::VerificationFailed)?;
        let new_meta = new_cell
            .html
            .as_ref()
            .ok_or(DocumentError::VerificationFailed)?;
        let owner = new_meta
            .blocks
            .get(index)
            .ok_or(DocumentError::VerificationFailed)?;
        if new_cell.range.start != cell.range.start
            || new_cell.range.end != cell.range.end + 1
            || !owner.markdown
            || (code || hard) && owner.range.end < offset + 1
            || (!code
                && !hard
                && (owner.range.end != offset
                    || !new_meta
                        .blocks
                        .get(index + 1)
                        .is_some_and(|b| b.markdown && b.range.start == offset + 1)))
        {
            return Err(DocumentError::VerificationFailed.into());
        }
        Ok(Some(prepared))
    }
}
