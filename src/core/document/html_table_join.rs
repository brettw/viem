//! Joining across a blank line that switches between raw HTML and Markdown
//! keeps the HTML context. Translate only proven inline delimiters on the
//! Markdown side, leaving the original text, entities and raw tags in place.
use super::*;
use crate::document::{
    html, rich_text, source_edit, HtmlTableBlock, HtmlTableBlockKind, MarkdownTableCell,
};

type ResultOf<T> = Result<T, ModelTransactionError>;

impl Document {
    pub(super) fn join_mixed_cell_paragraphs(
        &self,
        cell: &MarkdownTableCell,
        edit: &TextEdit,
        blocks: &[HtmlTableBlock],
    ) -> ResultOf<Option<Vec<SourcePatch>>> {
        let [left, right] = blocks else {
            return Ok(None);
        };
        let before = cell.range.start + left.range.end;
        let after = cell.range.start + right.range.start;
        if edit.range != (before..after)
            || !matches!(edit.replacement.as_str(), "" | " ")
            || blocks
                .iter()
                .any(|b| b.kind != HtmlTableBlockKind::Paragraph || b.range.is_empty())
        {
            return Ok(None);
        }
        let md = if left.markdown { left } else { right };
        let range = cell.range.start + md.range.start..cell.range.start + md.range.end;
        let mut patches = Vec::new();
        let Some(body) = self.inline_html_for_join(&range, &mut patches)? else {
            return Ok(None);
        };
        let raw = source_edit::insertion_point(
            self.projection(),
            if left.markdown { after } else { before },
            None,
        )
        .ok_or(DocumentError::AmbiguousProjection)?;
        let mut gap = if left.markdown {
            body.end..raw
        } else {
            raw..body.start
        };
        if gap.is_empty()
            || gap.start.min(body.start) < cell.source_range.start
            || gap.end.max(body.end) > cell.source_range.end
        {
            return Ok(None);
        }
        // Keep inline tags at their original boundary. A bare paragraph
        // wrapper extends around the newly joined content on its own side.
        let spelling = self.table_source_text(gap.clone())?;
        let whitespace = |ch| matches!(ch, ' ' | '\t' | '\r' | '\n');
        let tags = if left.markdown {
            spelling.trim_start_matches(whitespace)
        } else {
            spelling.trim_end_matches(whitespace)
        };
        if spelling.len() == tags.len() {
            return Ok(None);
        }
        let (wrapper, inline) = if left.markdown {
            let Some(inline) = tags.strip_prefix("<p>") else {
                return Ok(None);
            };
            ("<p>", inline)
        } else if let Some(inline) = tags.strip_suffix("</p>") {
            ("</p>", inline)
        } else {
            ("", tags)
        };
        if html::tokenize(inline).iter().any(|token| {
            !matches!(&token.kind, html::TokenKind::Tag(t)
                if t.end != left.markdown && super::html_table_edit::join_inline(t))
        }) {
            return Ok(None);
        }
        if left.markdown {
            gap.end -= self.encoding().encoded_text_len(inline);
        } else {
            gap.start += self.encoding().encoded_text_len(inline);
        }
        if !wrapper.is_empty() {
            let at = if left.markdown { body.start } else { body.end };
            patches.push(SourcePatch::primary(
                at..at,
                self.encoding().encode_fragment(wrapper)?,
            ));
        }
        patches.push(SourcePatch::primary(
            gap,
            self.encoding().encode_fragment(&edit.replacement)?,
        ));
        patches.sort_by_key(|p| (p.range.start, p.range.end));

        // A dangling raw style can otherwise silently absorb the converted
        // paragraph while the visible text still verifies.
        let prepared = self.prepare_text_edits_with_patch_policy(
            vec![edit.clone()],
            Some(patches.clone()),
            true,
        )?;
        let candidate = self.prepared_candidate_document(&prepared)?;
        for block in blocks {
            let old = cell.range.start + block.range.start..cell.range.start + block.range.end;
            let new = if block == left {
                old.start
            } else {
                before + edit.replacement.len()
            };
            let mut offsets = BTreeSet::from([0]);
            for (doc, start) in [(self, old.start), (&candidate, new)] {
                for span in doc
                    .projection()
                    .style_spans_for_region(&(start..start + old.len()))
                {
                    offsets.insert(span.range.start.saturating_sub(start));
                    offsets.insert(span.range.end.saturating_sub(start));
                }
            }
            for at in offsets.into_iter().filter(|at| *at < old.len()) {
                if rich_text::resolved_character_at(self.projection(), old.start + at)
                    != rich_text::resolved_character_at(candidate.projection(), new + at)
                    || self.link_at(self.text_point(old.start + at)?)?
                        != candidate.link_at(candidate.text_point(new + at)?)?
                {
                    return Ok(None);
                }
            }
        }
        Ok(Some(patches))
    }

    fn inline_html_for_join(
        &self,
        range: &Range<usize>,
        patches: &mut Vec<SourcePatch>,
    ) -> ResultOf<Option<Range<usize>>> {
        let projection = self.projection();
        if !projection.inline_references_for_region(range).is_empty()
            || !projection.inline_images_for_region(range).is_empty()
        {
            return Ok(None);
        }
        let mut parts = Vec::new();
        for run in source_edit::visible_runs(projection, range)? {
            if self
                .table_source_text(run.source.clone())?
                .contains(['<', '\\', '\r', '\n'])
            {
                return Ok(None);
            }
            parts.push(run.source);
        }
        for span in projection.style_spans_for_region(range) {
            if span.range.start < range.start || span.range.end > range.end {
                return Ok(None);
            }
            let Some(content) = projection.source_range(span.range.clone()) else {
                return Ok(None);
            };
            let (markers, tag) = match span.application {
                StyleApplication::Semantic(style) => {
                    let tag = match style {
                        SemanticInlineStyle::Strong => "strong",
                        SemanticInlineStyle::Emphasis => "em",
                        SemanticInlineStyle::Code => "code",
                    };
                    (self.markdown_style_removal_patches(&content, style), tag)
                }
                StyleApplication::Named(id) if id.0 == "Code" => continue,
                StyleApplication::Direct(p) if p.strikethrough == Some(true) => {
                    (self.markdown_strike_removal_patches(&content), "del")
                }
                StyleApplication::Automatic(id) if id.0 == "Link" => {
                    let Some(link) = self.link_snapshot_at(self.text_point(span.range.start)?)?
                    else {
                        return Ok(None);
                    };
                    if link.destination_source.is_none() || !self.link_title(&link)?.is_empty() {
                        return Ok(None);
                    }
                    patches.push(SourcePatch::primary(
                        link.source.start..link.label_source.start,
                        self.html_link_opening(&link.destination)?,
                    ));
                    patches.push(SourcePatch::primary(
                        link.label_source.end..link.source.end,
                        self.encoding().encode_fragment("</a>")?,
                    ));
                    continue;
                }
                _ => return Ok(None),
            };
            let Ok(markers) = markers else {
                return Ok(None);
            };
            for (patch, html) in markers
                .into_iter()
                .zip([format!("<{tag}>"), format!("</{tag}>")])
            {
                if !self
                    .table_source_text(patch.range.clone())?
                    .starts_with('<')
                {
                    patches.push(SourcePatch::primary(
                        patch.range,
                        self.encoding().encode_fragment(&html)?,
                    ));
                } else {
                    parts.push(patch.range);
                }
            }
        }
        // Unknown gaps could be comments, hidden tags or unrecognized
        // syntax. Require exact coverage by visible text and known scopes.
        parts.extend(patches.iter().map(|patch| patch.range.clone()));
        parts.sort_by_key(|part| part.start);
        if parts.windows(2).any(|pair| pair[0].end != pair[1].start) {
            return Ok(None);
        }
        Ok(parts
            .first()
            .zip(parts.last())
            .map(|(first, last)| first.start..last.end))
    }
}
