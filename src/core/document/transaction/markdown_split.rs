//! Keep inline delimiter scopes valid when edits split or join formatted lines.
use super::*;
use crate::document::BlockKind;

/// Work from the actual formatted splices, independent of which command or
/// source spelling produced them. Only added logical boundaries split prose.
/// A move, an undo or a change to the view is not an insertion.
pub(super) fn verify_inserted_breaks(
    document: &Document,
    prepared: &PreparedModelTransaction,
) -> Result<(), DocumentError> {
    if !document.format().is_markdown()
        || !matches!(
            prepared.summary.kind,
            ModelChangeKind::TextEdits | ModelChangeKind::SemanticStyle
        )
    {
        return Ok(());
    }
    let PreparedPublication::State(state) = &prepared.publication else {
        return Ok(());
    };
    // Cheap rejection for the common single-character edit. Compound
    // edits can insert and delete breaks at different locations.
    let splices = prepared.summary.formatted_splices();
    if splices.len() == 1
        && state.projection.hard_line_count() <= document.projection().hard_line_count()
    {
        return Ok(());
    }
    let mut delta = 0isize;
    for (index, splice) in splices.iter().enumerate() {
        let old = splice.old_range();
        let start = old
            .start
            .checked_add_signed(delta)
            .ok_or(DocumentError::InternalInconsistency)?;
        let new = start..start + splice.inserted_len();
        delta += new.len() as isize - old.len() as isize;
        let breaks = |projection: &FormattedDocument, range: &Range<usize>| {
            let line = |at| {
                projection
                    .hard_line_at_offset(at)
                    .ok_or(DocumentError::InternalInconsistency)
            };
            Ok::<_, DocumentError>(line(range.end)? - line(range.start)?)
        };
        if new.is_empty()
            || breaks(&state.projection, &new)? <= breaks(document.projection(), &old)?
        {
            continue;
        }
        let left = if index == 0 {
            0
        } else {
            splices[index - 1].old_range().end
        };
        let right = splices
            .get(index + 1)
            .map_or(document.projection().text_tree().byte_len(), |s| {
                s.old_range().start
            });
        verify_retained_sides(document, prepared, &old, left..right)?;
    }
    Ok(())
}

/// A split may add a separator, a whole table or pasted blocks. The
/// retained sides keep their inline properties and link targets even when
/// the new owner or the spelling of the delimiters changes. Compare style
/// boundaries within the touched paragraph only, never the entire buffer.
pub(super) fn verify_survivors(
    document: &Document,
    prepared: &PreparedModelTransaction,
    range: &Range<usize>,
) -> Result<(), DocumentError> {
    verify_retained_sides(
        document,
        prepared,
        range,
        0..document.projection().text_tree().byte_len(),
    )
}

fn verify_retained_sides(
    document: &Document,
    prepared: &PreparedModelTransaction,
    range: &Range<usize>,
    bounds: Range<usize>,
) -> Result<(), DocumentError> {
    let PreparedPublication::State(state) = &prepared.publication else {
        return Ok(());
    };
    let before = document.projection();
    let after = &state.projection;
    let mut candidate = None;
    for (at, left) in [(range.start, true), (range.end, false)] {
        let Some(block) = crate::document::edit_boundary::paragraph_at(document, at)? else {
            continue;
        };
        if block.markdown_html
            || block.style.is_code_block()
            || block.thematic_break
            || before.table_cell_at(at).is_some()
        {
            continue;
        }
        let region = if left {
            block.range.start.max(bounds.start)..at
        } else {
            at..block.range.end.min(bounds.end)
        };
        if region.is_empty() {
            continue;
        }
        // Map the outer edge inward. The split itself can have several
        // source-backed destinations (for example a newly inserted table).
        let edge = if left { region.start } else { region.end };
        let mapped = prepared
            .text_position_map()
            .map_text_point(
                document.text_point(edge)?,
                if left {
                    Association::AfterInsertion
                } else {
                    Association::BeforeInsertion
                },
                if left {
                    BoundaryAffinity::Downstream
                } else {
                    BoundaryAffinity::Upstream
                },
                DeletionRecovery::PreferFollowingThenPreceding,
            )
            .map_err(|_| DocumentError::InternalInconsistency)?
            .value()
            .ok_or(DocumentError::InternalInconsistency)?
            .offset();
        let start = mapped
            .checked_sub(if left { 0 } else { region.len() })
            .ok_or(DocumentError::InternalInconsistency)?;
        // An item split deliberately creates a new sibling. Compare the
        // enclosing path, not snapshot-local container IDs or ordinals.
        // The list paragraph operation additionally verifies item identity.
        let retained = after
            .blocks_for_region(&(start..start + region.len()))
            .into_iter()
            .find(|b| b.range.contains(&start))
            .ok_or(DocumentError::VerificationFailed)?;
        // A recognized fence converts prose to literal code. An ordered
        // marker beyond CommonMark's nine digits becomes literal text.
        if retained.style.is_code_block()
            || matches!(
                block.kind,
                BlockKind::ListItem {
                    ordered: true,
                    ordinal: 999_999_999..,
                    ..
                }
            ) && retained.list_level().is_none()
        {
            continue;
        }
        // A replacement that consumes an old paragraph boundary first
        // joins the selected paragraphs under their surviving owner.
        // The right tail inherits that owner, but keeps its inline style.
        let joined = !left && range.start < block.range.start;
        if !joined
            && (retained.style != block.style
                || retained.quote_depth != block.quote_depth
                || retained.list_level() != block.list_level()
                || !retained
                    .containers
                    .iter()
                    .map(|m| &m.container.kind)
                    .eq(block.containers.iter().map(|m| &m.container.kind)))
        {
            return Err(DocumentError::VerificationFailed);
        }
        super::list_indent::verify_shifted_character_styles(before, after, &region, start)?;

        // Check actual retained labels. "Markdown reference" also decorates
        // editable definition text, which may legitimately cease to be a
        // definition, or turn its dependent reference into an inline link.
        let to = start..start + region.len();
        let links = |projection: &FormattedDocument, band: &Range<usize>| {
            projection.style_spans_for_region(band).into_iter().filter_map(|span| {
                matches!(span.application, StyleApplication::Automatic(ref id) if id.0 == "Link")
                    .then(|| span.range.start.saturating_sub(band.start)..span.range.end.min(band.end) - band.start)
            }).collect::<Vec<_>>()
        };
        let original = links(before, &region);
        if original.is_empty() {
            continue;
        }
        let mut current = links(after, &to).into_iter();
        let new = match &candidate {
            Some(new) => new,
            None => candidate.insert(document.prepared_candidate_document(prepared)?),
        };
        for link in original {
            if !current.any(|span| span == link)
                || document.link_at(document.text_point(region.start + link.start)?)?
                    != new.link_at(new.text_point(start + link.start)?)?
            {
                return Err(DocumentError::VerificationFailed);
            }
        }
    }
    Ok(())
}

struct Scope {
    formatted: Range<usize>,
    opening: Range<usize>,
    closing: Range<usize>,
    marker: String,
    closing_marker: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ScopeStyle {
    Semantic(SemanticInlineStyle),
    Strike,
    Character(StyleProperty),
}

/// Balance the inline scopes cut by a newly authored wrapper. The source hull
/// of visible text can begin after an opening marker or end before its closing
/// marker; placing link brackets around that hull alone changes delimiter
/// nesting. Only crossed scopes are split, with complete selected delimiters
/// carried into the wrapper and enclosing scopes left in place.
impl Document {
    pub(crate) fn wrapped_inline_source(
        &self,
        range: &Range<usize>,
        opening: &str,
        closing: &str,
    ) -> Result<Option<(Range<usize>, Vec<u8>, usize)>, ModelTransactionError> {
        let document = self;
        if document.format() != Format::Markdown || range.is_empty() {
            return Ok(None);
        }
        let projection = document.projection();
        let Some(line) = projection
            .hard_line_at_offset(range.start)
            .and_then(|index| projection.hard_line_range(index))
        else {
            return Ok(None);
        };
        if range.end > line.end {
            return Ok(None);
        }
        let Some(mut scopes) = inline_scopes(document, range, &line)? else {
            return Ok(None);
        };
        scopes
            .retain(|scope| scope.formatted.start < range.end && range.start < scope.formatted.end);
        if !scopes.iter().any(|scope| {
            (scope.formatted.start < range.start
                && range.start < scope.formatted.end
                && scope.formatted.end < range.end)
                || (range.start < scope.formatted.start
                    && scope.formatted.start < range.end
                    && range.end < scope.formatted.end)
                || range.start <= scope.formatted.start && scope.formatted.end <= range.end
        }) {
            return Ok(None);
        }
        scopes.sort_by_key(|scope| (scope.opening.start, std::cmp::Reverse(scope.closing.end)));
        let mut source = projection
            .source_range(range.clone())
            .ok_or(DocumentError::AmbiguousProjection)?;
        for scope in &scopes {
            if range.start <= scope.formatted.start {
                source.start = source.start.min(scope.opening.start);
            }
            if scope.formatted.end <= range.end {
                source.end = source.end.max(scope.closing.end);
            }
        }
        let left: Vec<_> = scopes
            .iter()
            .filter(|scope| {
                scope.opening.end <= source.start
                    && source.start <= scope.closing.start
                    && scope.formatted.end < range.end
            })
            .collect();
        let right: Vec<_> = scopes
            .iter()
            .filter(|scope| {
                scope.opening.end <= source.end
                    && source.end <= scope.closing.start
                    && range.start < scope.formatted.start
            })
            .collect();
        let mut syntax = String::new();
        for scope in left.iter().rev() {
            syntax.push_str(&scope.closing_marker);
        }
        let wrapper_source = source.start + document.encoding().encode_fragment(&syntax)?.len();
        syntax.push_str(opening);
        for scope in &left {
            syntax.push_str(&scope.marker);
        }
        let mut replacement = document.encoding().encode_fragment(&syntax)?;
        replacement.extend(
            document
                .state()
                .source
                .bytes_in(source.clone())
                .ok_or(DocumentError::AmbiguousProjection)?,
        );
        syntax.clear();
        for scope in right.iter().rev() {
            syntax.push_str(&scope.closing_marker);
        }
        syntax.push_str(closing);
        for scope in &right {
            syntax.push_str(&scope.marker);
        }
        replacement.extend(document.encoding().encode_fragment(&syntax)?);
        Ok(Some((source, replacement, wrapper_source)))
    }
}

fn scope_style(application: &StyleApplication) -> Option<ScopeStyle> {
    match application {
        StyleApplication::Semantic(style) => Some(ScopeStyle::Semantic(*style)),
        StyleApplication::Direct(p) if p.strikethrough == Some(true) => Some(ScopeStyle::Strike),
        StyleApplication::Direct(properties) => [
            (StyleProperty::CharacterUnderline, properties.underline),
            (StyleProperty::CharacterSuperscript, properties.superscript),
            (StyleProperty::CharacterSubscript, properties.subscript),
        ]
        .into_iter()
        .find_map(|(property, enabled)| {
            (enabled == Some(true)).then_some(ScopeStyle::Character(property))
        }),
        _ => None,
    }
}

pub(super) fn patches(
    document: &Document,
    range: &Range<usize>,
    replacement: &str,
) -> Result<Option<Vec<SourcePatch>>, ModelTransactionError> {
    if document.format().is_markdown() && replacement.contains('\n') {
        if let Some(block) = crate::document::edit_boundary::paragraph_at(document, range.start)?
            .filter(|block| {
                range.end < block.range.end
                    && !block.markdown_html
                    && !block.style.is_code_block()
                    && (block.heading_level().is_some()
                        || block.list_level().is_some()
                        || block.quote_depth > 0)
            })
        {
            let prefix = document.markdown_continuation_prefix(&block, range.start)?;
            let mut separator = prose_separator(&block, true, &prefix);
            // A marker with no body cannot own an indented continuation
            // after a blank line. Materialize the empty left paragraph.
            if range.start == block.range.start
                && block.list_level().is_some()
                && replacement.starts_with('\n')
            {
                separator.insert_str(0, "<span></span>");
            }
            return patches_with_separator(document, range, replacement, &separator, None);
        }
    }
    patches_with_separator(document, range, replacement, "\n\n", None)
}

pub(super) fn hard_break_patches(
    document: &Document,
    at: usize,
    source_at: usize,
    separator: &str,
) -> Result<Option<Vec<SourcePatch>>, ModelTransactionError> {
    patches_with_scope_policy(document, &(at..at), "\n", separator, Some(source_at), true)
}

/// A heading marker is part of the leaf, not its container. At the
/// start it already follows the insertion site. At the end the new
/// paragraph gets the following style. Only a split repeats the marker.
pub(super) fn paragraph_separator(
    block: &crate::document::Block,
    at: usize,
    prefix: &str,
) -> String {
    prose_separator(
        block,
        block.range.start < at && at < block.range.end,
        prefix,
    )
}

pub(super) fn prose_separator(
    block: &crate::document::Block,
    resume_body: bool,
    prefix: &str,
) -> String {
    let mut separator = format!("\n{}\n{prefix}", prefix.trim_end_matches([' ', '\t']));
    if let Some(level) = block.heading_level().filter(|_| resume_body) {
        separator.push_str(&"#".repeat(level as usize));
        separator.push(' ');
    }
    separator
}

/// All structural separators, including a whole inserted table, make the
/// same transition across inline scopes. The owner supplies only the spelling
/// to write between the closed left side and the reopened right side.
pub(super) fn separator_patches(
    document: &Document,
    range: &Range<usize>,
    source: Range<usize>,
    separator: &str,
) -> Result<Vec<SourcePatch>, ModelTransactionError> {
    // A complete source replacement (such as an empty paragraph's
    // placeholder) already owns the bytes on both sides of its body.
    if !range.is_empty() || source.is_empty() {
        if let Some(patches) =
            patches_with_separator(document, range, "\n", separator, Some(source.start))?
        {
            return Ok(patches);
        }
    }
    let spelling = spell_logical_breaks(separator, document.file_format());
    Ok(vec![SourcePatch::primary(
        source,
        document.encoding().encode_fragment(&spelling)?,
    )])
}

pub(super) fn patches_with_separator(
    document: &Document,
    range: &Range<usize>,
    replacement: &str,
    separator: &str,
    insertion_source: Option<usize>,
) -> Result<Option<Vec<SourcePatch>>, ModelTransactionError> {
    patches_with_scope_policy(
        document,
        range,
        replacement,
        separator,
        insertion_source,
        false,
    )
}

fn patches_with_scope_policy(
    document: &Document,
    range: &Range<usize>,
    replacement: &str,
    separator: &str,
    insertion_source: Option<usize>,
    hard_break: bool,
) -> Result<Option<Vec<SourcePatch>>, ModelTransactionError> {
    if document.format() != Format::Markdown {
        return Ok(None);
    }
    let projection = document.projection();
    let crosses_break = !projection.hard_breaks_for_region(range).is_empty();
    if !replacement.contains('\n') && !crosses_break {
        return Ok(None);
    }
    let Some(mut line) = projection
        .hard_line_at_offset(range.start)
        .and_then(|index| projection.hard_line_range(index))
    else {
        return Ok(None);
    };
    if crosses_break {
        // An inline hard break belongs to the same paragraph on both sides.
        // Its source hull can include an emphasis/link closing delimiter;
        // perform the same scope transition as a split so retained text on
        // either side keeps its original inline context.
        if !projection
            .blocks_for_region(range)
            .iter()
            .any(|block| block.range.start <= range.start && range.end <= block.range.end)
        {
            return Ok(None);
        }
        let Some(last) = projection
            .hard_line_at_offset(range.end)
            .and_then(|index| projection.hard_line_range(index))
        else {
            return Ok(None);
        };
        line.end = last.end;
    } else if range.end > line.end {
        return Ok(None);
    }
    // Inline pairs may straddle a <br> or a physical hard break. Resolve
    // both delimiters in their owning paragraph, even when the insertion
    // itself touches just one of its lines.
    if !hard_break && replacement.contains('\n') {
        if let Some(block) = crate::document::edit_boundary::paragraph_at(document, range.start)?
            .filter(|block| {
                !block.markdown_html
                    && !block.style.is_code_block()
                    && block.range.start <= line.start
                    && line.end <= block.range.end
            })
        {
            line = block.range;
        }
    }
    let mut scopes = split_scopes(document, range, &line)?;
    if hard_break {
        // Emphasis, passive inline formatting and links can cross a hard
        // break. Only literal code must close around the break's syntax.
        scopes.retain(|scope| scope.marker.starts_with('`'));
    }
    let mut source = if range.is_empty() {
        let Some(at) =
            insertion_source.or_else(|| projection.source_insertion_point(range.start, true))
        else {
            return Ok(None);
        };
        if insertion_source.is_none() && replacement == "\n" {
            if let Some(block) =
                crate::document::edit_boundary::paragraph_at(document, range.start)?
                    .filter(|b| !b.range.is_empty() && b.range.start == range.start)
            {
                let outer = document.insertion_site(
                    &block,
                    range.start,
                    BoundaryAffinity::Downstream,
                    InsertionKind::Split,
                )?;
                if outer < at {
                    return Ok(Some(vec![SourcePatch::primary(
                        outer..outer,
                        document.encoding().encode_fragment(&spell_logical_breaks(
                            separator,
                            document.file_format(),
                        ))?,
                    )]));
                }
            }
        }
        at..at
    } else {
        let Some(mut source) = projection.source_range(range.clone()) else {
            return Ok(None);
        };
        // A folded source ending contributes one selected space. Its
        // continuation prefix is outside the visible hull. Reuse the
        // existing prefix when replacing that ending with a paragraph.
        if insertion_source.is_none() && replacement.contains('\n') && range.end < line.end {
            if let Some(next) = projection
                .source_boundary_downstream(range.end)
                .filter(|&next| next > source.end)
            {
                let (_, row) =
                    document.physical_line_ranges(document.physical_line_index_at_source(next)?)?;
                if source.end == row.start {
                    let bytes = document.source_bytes_in(source.end..next)?;
                    let gap = document.encoding().decode_region(&bytes, source.end)?.text;
                    let prefix = crate::document::markdown_quotes::prefix(&gap);
                    if prefix > 0 && separator.ends_with(&gap[..prefix]) {
                        source.end += document.encoding().encode_fragment(&gap[..prefix])?.len();
                    }
                }
            }
        }
        source
    };
    scopes.retain(|scope| scope.opening.end <= source.end && source.start <= scope.closing.start);
    if scopes.is_empty() && (insertion_source.is_some() || separator == "\n\n") {
        return Ok(None);
    }
    scopes.sort_by_key(|scope| (scope.opening.start, std::cmp::Reverse(scope.closing.end)));
    let original_source = source.clone();
    for scope in &scopes {
        if range.start <= scope.formatted.start && scope.opening.end <= original_source.end {
            source.start = source.start.min(scope.opening.start);
        }
        if scope.formatted.end <= range.end && original_source.start <= scope.closing.start {
            source.end = source.end.max(scope.closing.end);
        }
    }
    let active = |at: usize| {
        scopes
            .iter()
            .enumerate()
            .filter_map(|(index, scope)| {
                (scope.opening.end <= at && at <= scope.closing.start).then_some(index)
            })
            .collect::<Vec<_>>()
    };
    let mut current = active(source.start);
    let right = active(source.end);
    let inherited = scopes
        .iter()
        .enumerate()
        .filter_map(|(index, scope)| {
            (scope.formatted.start <= range.start && range.start < scope.formatted.end)
                .then_some(index)
        })
        .collect::<Vec<_>>();
    let mut syntax = String::new();
    let mut supporting = Vec::new();
    if replacement.starts_with('\n')
        && current
            .iter()
            .any(|&index| scopes[index].marker.starts_with(['*', '_', '~']))
    {
        // A source space immediately before a split remains visible.
        // Closing emphasis after whitespace cannot close the delimiter;
        // a folded ending also leaves it on a separate source row. Spell only
        // the retained contributor as a reference so the local closing
        // delimiter keeps its original inline meaning.
        if let Some(previous) = document.previous_grapheme_boundary(range.start) {
            let retained = previous..range.start;
            if projection.text_tree().slice(retained.clone()).as_deref() == Ok(" ") {
                if let Some(span) = projection
                    .source_range(retained)
                    .filter(|span| span.end <= source.start)
                {
                    let bytes = document
                        .state()
                        .source
                        .bytes_in(span.clone())
                        .ok_or(DocumentError::AmbiguousProjection)?;
                    let decoded = document.encoding().decode_region(&bytes, span.start)?;
                    let normalized = normalize(&decoded, document.file_format());
                    if normalized.text == " "
                        || normalized.text.contains('\n') && !normalized.endings.is_empty()
                    {
                        supporting.push(SourcePatch::primary(
                            span,
                            document.encoding().encode_fragment("&#32;")?,
                        ));
                    }
                }
            }
        }
    }
    let mut line_start = false;
    for (index, segment) in replacement.split('\n').enumerate() {
        if index > 0 {
            transition(&scopes, &mut current, &[], &mut syntax);
            syntax.push_str(separator);
            line_start = true;
        }
        if !segment.is_empty() {
            if line_start {
                avoid_list_prefix(
                    document,
                    &mut scopes,
                    &inherited,
                    segment,
                    source.end,
                    &mut supporting,
                )?;
            }
            transition(&scopes, &mut current, &inherited, &mut syntax);
            let in_code = inherited
                .iter()
                .any(|&index| scopes[index].marker.starts_with('`'));
            if in_code && segment.contains('`') {
                return Ok(None);
            }
            if in_code {
                syntax.push_str(segment);
            } else {
                // A paragraph start strips leading whitespace, and a reopened
                // delimiter before it would no longer open its scope.
                let leading = if line_start {
                    segment.len() - segment.trim_start_matches([' ', '\t']).len()
                } else {
                    0
                };
                for character in segment[..leading].chars() {
                    syntax.push_str(if character == ' ' { "&#32;" } else { "&#9;" });
                }
                syntax.push_str(
                    &document.escape_markdown_source_text(source.start, &segment[leading..])?,
                );
            }
            line_start = false;
        }
    }
    if line_start && range.end < line.end {
        let tail = projection
            .text_tree()
            .slice(range.end..(range.end + 1).min(line.end))
            .unwrap_or_default();
        avoid_list_prefix(
            document,
            &mut scopes,
            &right,
            &tail,
            source.end,
            &mut supporting,
        )?;
    }
    transition(&scopes, &mut current, &right, &mut syntax);
    let syntax = spell_logical_breaks(&syntax, document.file_format());
    supporting.push(SourcePatch::primary(
        source,
        document.encoding().encode_fragment(&syntax)?,
    ));
    Ok(Some(supporting))
}

/// Splitting needs physical pairs even for unstyled HTML and tags with
/// attributes. Keep these out of delimiter cleanup: an authored empty tag
/// is source content, never a disposable emphasis delimiter.
fn split_scopes(
    document: &Document,
    range: &Range<usize>,
    line: &Range<usize>,
) -> Result<Vec<Scope>, ModelTransactionError> {
    use crate::document::html;
    let Some(block) = crate::document::edit_boundary::paragraph_at(document, range.start)?
        .filter(|block| range.end <= block.range.end)
    else {
        return Ok(Vec::new());
    };
    let Some(syntax) = &block.syntax else {
        // Raw cells have their own fragment parser and source coordinates.
        if document.projection().table_cell_at(range.start).is_some() {
            return Ok(inline_scopes(document, range, line)?.unwrap_or_default());
        }
        return Ok(Vec::new());
    };
    let body = document.markdown_body_start(&block)?;
    let spelling = |span: &Range<usize>| -> Result<String, DocumentError> {
        let bytes = document.source_bytes_in(span.clone())?;
        let decoded = document.encoding().decode_region(&bytes, span.start)?;
        Ok(normalize(&decoded, document.file_format()).text)
    };
    let mut scopes = Vec::new();
    let start = range.start - block.range.start;
    let end = range.end - block.range.start;
    let first = syntax.pairs.partition_point(|pair| pair.max_end < start);
    for pair in syntax.pairs[first..]
        .iter()
        .take_while(|pair| pair.text.start <= end)
    {
        if pair.text.end < start {
            continue;
        }
        let formatted = block.range.start + pair.text.start..block.range.start + pair.text.end;
        let opening = body + pair.opening.start..body + pair.opening.end;
        let closing = body + pair.closing.start..body + pair.closing.end;
        let mut marker = spelling(&opening)?;
        // Only an opener we actually duplicate needs attribute processing.
        // Its original side retains the unique identity of a named anchor.
        if formatted.start < range.start && marker.starts_with('<') {
            if let Some(html::Token {
                kind: html::TokenKind::Tag(tag),
                ..
            }) = html::tokenize(&marker).into_iter().next()
            {
                if tag.attribute("id").is_some() || tag.attribute("name").is_some() {
                    let raw = marker;
                    marker = format!("<{}", tag.name);
                    for (name, value) in &tag.attribute_ranges {
                        if matches!(name.as_str(), "id" | "name") {
                            continue;
                        }
                        marker.push(' ');
                        marker.push_str(name);
                        if !value.is_empty() {
                            marker.push('=');
                            marker.push_str(&raw[value.clone()]);
                        }
                    }
                    marker.push('>');
                }
            }
        }
        let closing_marker = spelling(&closing)?;
        scopes.push(Scope {
            formatted,
            opening,
            closing,
            marker,
            closing_marker,
        });
    }
    Ok(scopes)
}

fn inline_scopes(
    document: &Document,
    range: &Range<usize>,
    line: &Range<usize>,
) -> Result<Option<Vec<Scope>>, ModelTransactionError> {
    let projection = document.projection();
    let mut pending = projection
        .style_spans_for_region(
            &(range.start.saturating_sub(1)
                ..range
                    .end
                    .saturating_add(1)
                    .min(projection.text_tree().byte_len())),
        )
        .into_iter()
        .filter_map(|span| scope_style(&span.application).map(|style| (span.range, style)))
        .collect::<Vec<_>>();
    let mut index = 0;
    while index < pending.len() {
        let extent = pending[index].0.clone();
        for at in [extent.start, extent.end] {
            for span in projection.style_spans_for_region(
                &(at.saturating_sub(1)
                    ..at.saturating_add(1).min(projection.text_tree().byte_len())),
            ) {
                let Some(style) = scope_style(&span.application) else {
                    continue;
                };
                if extent.start <= span.range.start
                    && span.range.end <= extent.end
                    && !pending
                        .iter()
                        .any(|(range, old_style)| range == &span.range && *old_style == style)
                {
                    pending.push((span.range, style));
                }
            }
        }
        index += 1;
    }
    // Visible style endpoints alone do not identify a delimiter pair. One `_`
    // from an inner `__` pair can otherwise be mistaken for outer emphasis,
    // and asymmetric nesting can pair an inner opening with an outer closing.
    let mut recognized_pairs = Vec::new();
    if pending
        .iter()
        .any(|(_, style)| *style != ScopeStyle::Semantic(SemanticInlineStyle::Code))
    {
        let source = projection
            .source_range(line.clone())
            .ok_or(DocumentError::AmbiguousProjection)?;
        let lines = &document.state().source_hard_lines;
        let first = lines
            .line_at_offset(source.start)
            .and_then(|at| lines.get(at))
            .ok_or(DocumentError::AmbiguousProjection)?;
        let last = lines
            .line_at_offset(source.end.saturating_sub(1).max(source.start))
            .and_then(|at| lines.get(at))
            .ok_or(DocumentError::AmbiguousProjection)?;
        let bytes = document
            .state()
            .source
            .bytes_in(first.start..last.end)
            .ok_or(DocumentError::AmbiguousProjection)?;
        let decoded = document.encoding().decode_region(&bytes, first.start)?;
        let input = normalize(&decoded, document.file_format());
        let mapper = super::super::rich_text::Builder::new(&input, document.revision());
        // A paragraph-body parse suppresses an owner's opening marker, but
        // cannot carry emphasis across a raw quote continuation prefix. Also
        // recognize exact pairs in the physical source's container grammar.
        // The semantic span and exact source delimiters below must still
        // agree, so neither parse can invent an unrelated inline scope.
        for inline in super::super::markdown_syntax::inlines(&input.text, 0..input.text.len(), "")
            .into_values()
            .chain(super::super::markdown_syntax::source_inlines(&input.text).into_values())
        {
            use super::super::markdown_syntax::InlineKind;
            let style = match inline.kind {
                InlineKind::Strong => ScopeStyle::Semantic(SemanticInlineStyle::Strong),
                InlineKind::Emphasis => ScopeStyle::Semantic(SemanticInlineStyle::Emphasis),
                InlineKind::Strike => ScopeStyle::Strike,
                _ => continue,
            };
            recognized_pairs.push((
                mapper.source_range(inline.range.clone()),
                mapper.source_range(inline.inner.clone()),
                style,
            ));
        }
    }
    let mut scopes = link_scopes(document, line)?;
    // Inner scopes can share a visible endpoint with outer scopes. Resolve the
    // adjacent delimiters first, then step over them to recover outer spelling.
    while !pending.is_empty() {
        let mut progress = false;
        for index in (0..pending.len()).rev() {
            let (formatted, style) = &pending[index];
            let Some(source) = projection.source_range(formatted.clone()) else {
                continue;
            };
            let mut opening_end = source.start;
            let mut closing_start = source.end;
            loop {
                let Some(inner) = scopes.iter().find(|scope| {
                    scope.opening.end == opening_end && scope.formatted.start == formatted.start
                }) else {
                    break;
                };
                opening_end = inner.opening.start;
            }
            loop {
                let Some(inner) = scopes.iter().find(|scope| {
                    scope.closing.start == closing_start && scope.formatted.end == formatted.end
                }) else {
                    break;
                };
                closing_start = inner.closing.end;
            }
            let mut matched = None;
            if *style == ScopeStyle::Semantic(SemanticInlineStyle::Code) {
                if let Some((opening, closing)) =
                    super::super::markdown_code::delimiter_ranges(document, &source)?
                {
                    let bytes = document
                        .state()
                        .source
                        .bytes_in(opening.clone())
                        .ok_or(DocumentError::AmbiguousProjection)?;
                    let marker = document
                        .encoding()
                        .decode_region(&bytes, opening.start)?
                        .text;
                    matched = Some((opening, closing, marker));
                }
            } else {
                let markers = match style {
                    ScopeStyle::Semantic(style) => markdown_style_markers(*style),
                    ScopeStyle::Strike => &["~~", "~"][..],
                    ScopeStyle::Character(_) => &[],
                };
                for marker in markers {
                    let bytes = document.encoding().encode_fragment(marker)?;
                    let Some(start) = opening_end.checked_sub(bytes.len()) else {
                        continue;
                    };
                    let opening = start..opening_end;
                    let closing = closing_start..closing_start + bytes.len();
                    if document.state().source.bytes_in(opening.clone()).as_ref() == Some(&bytes)
                        && document.state().source.bytes_in(closing.clone()).as_ref()
                            == Some(&bytes)
                        && recognized_pairs.iter().any(|(range, inner, recognized)| {
                            recognized == style
                                && range.start == opening.start
                                && inner.start == opening.end
                                && inner.end == closing.start
                                && range.end == closing.end
                        })
                    {
                        matched = Some((opening, closing, (*marker).to_owned()));
                        break;
                    }
                }
            }
            let mut html_closing = None;
            if matched.is_none() {
                let tags: &[(&str, &str)] = match style {
                    ScopeStyle::Semantic(SemanticInlineStyle::Strong) => {
                        &[("<strong>", "</strong>"), ("<b>", "</b>")]
                    }
                    ScopeStyle::Semantic(SemanticInlineStyle::Emphasis) => {
                        &[("<em>", "</em>"), ("<i>", "</i>")]
                    }
                    ScopeStyle::Strike => &[
                        ("<del>", "</del>"),
                        ("<s>", "</s>"),
                        ("<strike>", "</strike>"),
                    ],
                    ScopeStyle::Character(StyleProperty::CharacterUnderline) => {
                        &[("<ins>", "</ins>"), ("<u>", "</u>")]
                    }
                    ScopeStyle::Character(StyleProperty::CharacterSuperscript) => {
                        &[("<sup>", "</sup>")]
                    }
                    ScopeStyle::Character(StyleProperty::CharacterSubscript) => {
                        &[("<sub>", "</sub>")]
                    }
                    _ => &[],
                };
                for (open, close) in tags {
                    let a = document.encoding().encode_fragment(open)?;
                    let b = document.encoding().encode_fragment(close)?;
                    if let Some(start) = opening_end.checked_sub(a.len()) {
                        let opening = start..opening_end;
                        let closing = closing_start..closing_start + b.len();
                        if document.state().source.bytes_in(opening.clone()).as_ref() == Some(&a)
                            && document.state().source.bytes_in(closing.clone()).as_ref()
                                == Some(&b)
                        {
                            matched = Some((opening, closing, (*open).to_owned()));
                            html_closing = Some((*close).to_owned());
                            break;
                        }
                    }
                }
            }
            if let Some((opening, closing, marker)) = matched {
                scopes.push(Scope {
                    formatted: formatted.clone(),
                    opening,
                    closing,
                    closing_marker: html_closing.unwrap_or_else(|| marker.clone()),
                    marker,
                });
                pending.remove(index);
                progress = true;
            }
        }
        if !progress {
            // Fenced code and other block-owned styles have no inline pair.
            // Their structural adapter owns them; keep the resolved inline scopes.
            break;
        }
    }
    Ok(Some(scopes))
}

/// Once every byte of an emphasis body is consumed, its paired delimiters
/// have no content to style. Remove them in the same local source transaction
/// so a following typing event cannot combine them with its new delimiters.
pub(super) fn remove_empty_emphasis(
    document: &Document,
    edits: &[TextEdit],
    patches: &mut Vec<SourcePatch>,
) -> Result<(), ModelTransactionError> {
    for edit in edits.iter().filter(|edit| !edit.range.is_empty()) {
        let projection = document.projection();
        let first = projection
            .hard_line_at_offset(edit.range.start)
            .and_then(|index| projection.hard_line_range(index))
            .ok_or(DocumentError::AmbiguousProjection)?;
        let last = projection
            .hard_line_at_offset(edit.range.end)
            .and_then(|index| projection.hard_line_range(index))
            .ok_or(DocumentError::AmbiguousProjection)?;
        let Some(mut scopes) = inline_scopes(document, &edit.range, &(first.start..last.end))?
        else {
            continue;
        };
        scopes.sort_by_key(|scope| std::cmp::Reverse(scope.opening.start));
        for scope in scopes {
            if !scope.marker.starts_with(['*', '_', '~', '<']) {
                continue;
            }
            let body = scope.opening.end..scope.closing.start;
            if super::super::markdown_code::edited_source_fragment(document, &body, patches)?
                .is_empty()
            {
                let mut support = Vec::new();
                super::super::source_edit::append_uncovered_deletions(
                    &scope.opening,
                    patches,
                    &mut support,
                );
                super::super::source_edit::append_uncovered_deletions(
                    &scope.closing,
                    patches,
                    &mut support,
                );
                patches.extend(support);
            }
        }
    }
    Ok(())
}

/// A link label cannot contain a paragraph separator. Split its original
/// delimiters just like emphasis, retaining the destination's exact spelling
/// on both surviving labels and dropping wrappers around an empty label.
fn link_scopes(document: &Document, line: &Range<usize>) -> Result<Vec<Scope>, DocumentError> {
    let projection = document.projection();
    let spans = projection
        .style_spans_for_region(line)
        .into_iter()
        .filter(|span| span.application == StyleApplication::Automatic("Link".into()))
        .collect::<Vec<_>>();
    if spans.is_empty() {
        return Ok(Vec::new());
    }
    let source = projection
        .source_range(line.clone())
        .ok_or(DocumentError::AmbiguousProjection)?;
    let physical = &document.state().source_hard_lines;
    let first = physical
        .line_at_offset(source.start)
        .and_then(|at| physical.get(at))
        .ok_or(DocumentError::AmbiguousProjection)?;
    let last = physical
        .line_at_offset(source.end.saturating_sub(1).max(source.start))
        .and_then(|at| physical.get(at))
        .ok_or(DocumentError::AmbiguousProjection)?;
    let bytes = document
        .state()
        .source
        .bytes_in(first.start..last.end)
        .ok_or(DocumentError::AmbiguousProjection)?;
    let decoded = document.encoding().decode_region(&bytes, first.start)?;
    let normalized = normalize(&decoded, document.file_format());
    let mapper = super::super::rich_text::Builder::new(&normalized, document.revision());
    let mut scopes = Vec::new();
    for reference in projection.inline_references_for_region(&line) {
        let opening = reference.source.start..reference.label_source.start;
        let closing = reference.label_source.end..reference.source.end;
        scopes.push(Scope {
            formatted: reference.range,
            marker: document
                .encoding()
                .decode_region(
                    &document
                        .state()
                        .source
                        .bytes_in(opening.clone())
                        .ok_or(DocumentError::AmbiguousProjection)?,
                    opening.start,
                )?
                .text,
            closing_marker: document
                .encoding()
                .decode_region(
                    &document
                        .state()
                        .source
                        .bytes_in(closing.clone())
                        .ok_or(DocumentError::AmbiguousProjection)?,
                    closing.start,
                )?
                .text,
            opening,
            closing,
        });
    }
    for link in super::super::links::markdown_links_in(&normalized.text, 0..normalized.text.len()) {
        let label = mapper.source_range(link.label.clone());
        let Some(span) = spans.iter().find(|span| {
            projection
                .source_range(span.range.clone())
                .is_some_and(|source| label.start <= source.start && source.end <= label.end)
        }) else {
            continue;
        };
        let opening = link.range.start..link.label.start;
        let closing = link.label.end..link.range.end;
        scopes.push(Scope {
            formatted: span.range.clone(),
            opening: mapper.source_range(opening.clone()),
            closing: mapper.source_range(closing.clone()),
            marker: normalized.text[opening].to_owned(),
            closing_marker: normalized.text[closing].to_owned(),
        });
    }
    Ok(scopes)
}

// A reopened `*` followed by whitespace at physical line start is a list
// label. Its alternate spelling keeps the inline role, including in malformed
// input where a second adjacent `*` was previously literal visible content.
fn avoid_list_prefix(
    document: &Document,
    scopes: &mut [Scope],
    active: &[usize],
    text: &str,
    source_end: usize,
    patches: &mut Vec<SourcePatch>,
) -> Result<(), DocumentError> {
    let [index] = active else {
        return Ok(());
    };
    let scope = &mut scopes[*index];
    if scope.marker == "*" && text.starts_with([' ', '\t']) {
        scope.marker = "_".to_owned();
        scope.closing_marker = "_".to_owned();
        if source_end <= scope.closing.start {
            patches.push(SourcePatch::primary(
                scope.closing.clone(),
                document.encoding().encode_fragment("_")?,
            ));
        }
    }
    Ok(())
}

fn transition(scopes: &[Scope], current: &mut Vec<usize>, next: &[usize], syntax: &mut String) {
    let shared = current
        .iter()
        .zip(next)
        .take_while(|(left, right)| left == right)
        .count();
    for &index in current[shared..].iter().rev() {
        syntax.push_str(&scopes[index].closing_marker);
    }
    for &index in &next[shared..] {
        syntax.push_str(&scopes[index].marker);
    }
    current.clear();
    current.extend_from_slice(next);
}

/// Keep affected emphasis semantic when an edit invalidates GFM flanking.
/// Use passive HTML pairs when Markdown markers can no longer express it, and
/// compose those local repairs with the original patches in one transaction.
pub(super) fn repair_flanking(
    document: &Document,
    edits: &[TextEdit],
    patches: &mut Vec<SourcePatch>,
) -> Result<(), ModelTransactionError> {
    let Some(scopes) = repair_flanking_pass(document, edits, patches)? else {
        return Ok(());
    };
    // Each changing pass replaces at least one original delimiter pair.
    // Already replaced pairs are skipped, so their count bounds convergence,
    // including ancestor pairs affected by a later inner repair or escape.
    for _ in 0..scopes {
        if repair_flanking_pass(document, edits, patches)?.is_none() {
            break;
        }
    }
    Ok(())
}

fn repair_flanking_pass(
    document: &Document,
    edits: &[TextEdit],
    patches: &mut Vec<SourcePatch>,
) -> Result<Option<usize>, ModelTransactionError> {
    let mut scopes = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for edit in edits {
        let projection = document.projection();
        let Some(first) = projection
            .hard_line_at_offset(edit.range.start)
            .and_then(|index| projection.hard_line_range(index))
        else {
            continue;
        };
        let Some(last) = projection
            .hard_line_at_offset(edit.range.end)
            .and_then(|index| projection.hard_line_range(index))
        else {
            continue;
        };
        let Some(affected) =
            flanking_scope_query_range(document, &edit.range, &(first.start..last.end), |_| {})?
        else {
            continue;
        };
        if let Some(found) = inline_scopes(document, &affected, &(first.start..last.end))? {
            scopes.extend(found.into_iter().filter(|scope| {
                scope.marker.starts_with(['*', '_', '~'])
                    && seen.insert((scope.opening.start, scope.closing.end))
            }));
        }
    }
    if scopes.is_empty() {
        return Ok(None);
    }
    let scope_count = scopes.len();
    let regions = scopes
        .iter()
        .map(|scope| scope.formatted.clone())
        .collect::<Vec<_>>();
    scopes.sort_by_key(|scope| (scope.opening.start, std::cmp::Reverse(scope.closing.end)));
    let mut ordered = patches.clone();
    validate_source_patches(&mut ordered)?;
    let primary_candidate = apply_source_patches(&document.state().source, &ordered)?;
    let map_primary = |at, association| rebase_source_boundary(at, &ordered, association);
    let mut support = Vec::new();
    for scope in scopes {
        if ordered.iter().any(|patch| {
            [&scope.opening, &scope.closing]
                .iter()
                .any(|marker| patch.range.start < marker.end && marker.start < patch.range.end)
        }) {
            continue;
        }
        // Removing an outer delimiter changes the length of a shared run,
        // which can invalidate an inner pair through GFM's rule of three.
        // Check each inner scope against the repairs already made around it.
        let mut supporting = support
            .iter()
            .map(|(range, bytes): &(Range<usize>, Vec<u8>)| {
                SourcePatch::primary(range.clone(), bytes.clone())
            })
            .collect::<Vec<_>>();
        validate_source_patches(&mut supporting)?;
        let candidate = apply_source_patches(&primary_candidate, &supporting)?;
        let map = |at, association| {
            rebase_source_boundary(map_primary(at, association)?, &supporting, association)
        };
        let primary_opening = map_primary(scope.opening.start, Association::AfterInsertion)?
            ..map_primary(scope.opening.end, Association::BeforeInsertion)?;
        let primary_closing = map_primary(scope.closing.start, Association::AfterInsertion)?
            ..map_primary(scope.closing.end, Association::BeforeInsertion)?;
        let opening = map(scope.opening.start, Association::AfterInsertion)?
            ..map(scope.opening.end, Association::BeforeInsertion)?;
        let closing = map(scope.closing.start, Association::AfterInsertion)?
            ..map(scope.closing.end, Association::BeforeInsertion)?;
        if opening.start > opening.end || closing.start > closing.end || opening.end > closing.start
        {
            continue;
        }
        let marker = document.encoding().encode_fragment(&scope.marker)?;
        if candidate.bytes_in(opening.clone()).as_ref() != Some(&marker)
            || candidate.bytes_in(closing.clone()).as_ref() != Some(&marker)
        {
            continue;
        }
        let body = candidate
            .bytes_in(opening.end..closing.start)
            .ok_or(DocumentError::AmbiguousProjection)?;
        let body = document.encoding().decode_region(&body, opening.end)?.text;
        // A separator between already balanced halves may include
        // continuation indentation. The two outer markers no longer form
        // a pair that flanking repair should rewrite.
        let ending = document.file_format().spelling();
        let has_separator = body
            .split_once(ending)
            .and_then(|(_, rest)| rest.rsplit_once(ending))
            .is_some_and(|(between, _)| {
                between
                    .split(ending)
                    .any(|line| line.trim_matches([' ', '\t']).is_empty())
            });
        if body.is_empty() || has_separator {
            continue;
        }
        // Recognize this exact scope in its edited physical context. Entities
        // and nested closing markers count as punctuation in GFM flanking;
        // whitespace escaping alone cannot keep every such scope representable.
        let mut first = document
            .state()
            .source_hard_lines
            .line_at_offset(scope.opening.start)
            .unwrap();
        let mut last = document
            .state()
            .source_hard_lines
            .line_at_offset(scope.closing.end)
            .unwrap();
        for edit in edits.iter().filter(|edit| !edit.replacement.contains('\n')) {
            if !document
                .projection()
                .text_tree()
                .slice(edit.range.clone())
                .is_ok_and(|text| text.contains('\n'))
            {
                continue;
            }
            if let Some(source) = document.projection().source_range(edit.range.clone()) {
                // Removing a paragraph boundary changes delimiter pairing
                // across both old physical lines. Parsing either former line
                // alone would certify a pair that the joined run consumes.
                if let Some(index) = document
                    .state()
                    .source_hard_lines
                    .line_at_offset(source.start)
                {
                    first = first.min(index);
                }
                if let Some(index) = document
                    .state()
                    .source_hard_lines
                    .line_at_offset(source.end)
                {
                    last = last.max(index);
                }
            }
        }
        let context_boundary = |at, after| {
            let boundary = ordered
                .iter()
                .find(|patch| patch.range.start < at && at < patch.range.end)
                .map_or(at, |patch| {
                    if after {
                        patch.range.end
                    } else {
                        patch.range.start
                    }
                });
            map(
                boundary,
                if after {
                    Association::AfterInsertion
                } else {
                    Association::BeforeInsertion
                },
            )
        };
        let start = context_boundary(
            document.state().source_hard_lines.get(first).unwrap().start,
            false,
        )?
        .min(opening.start);
        let end = context_boundary(
            document.state().source_hard_lines.get(last).unwrap().end,
            true,
        )?
        .max(closing.end)
        .min(candidate.len());
        let bytes = candidate
            .bytes_in(start..end)
            .ok_or(DocumentError::AmbiguousProjection)?;
        let decoded = document.encoding().decode_region(&bytes, start)?;
        let input = normalize(&decoded, document.file_format());
        let normalized_at = |at| input.normalized_at(at);
        let extent = normalized_at(opening.start)..normalized_at(closing.end);
        let recognized =
            super::super::markdown_syntax::inlines(&input.text, 0..input.text.len(), "");
        let same_role = |kind: &super::super::markdown_syntax::InlineKind| {
            use super::super::markdown_syntax::InlineKind;
            matches!(
                (kind, scope.marker.as_bytes()[0], scope.marker.len()),
                (InlineKind::Strike, b'~', _)
                    | (InlineKind::Strong, b'*' | b'_', 2)
                    | (InlineKind::Emphasis, b'*' | b'_', 1)
            )
        };
        if recognized.values().any(|inline| {
            same_role(&inline.kind)
                && inline.range == extent
                && inline.inner == (normalized_at(opening.end)..normalized_at(closing.start))
        }) {
            continue;
        }
        // An indented list continuation can parse as literal code in
        // isolation. Test its exact pair with the paragraph's owner prefix
        // removed, only when the marker starts the retained leaf.
        if document
            .projection()
            .blocks_for_region(&scope.formatted)
            .iter()
            .any(|block| block.list_level().is_some() && block.range.start == scope.formatted.start)
            && input.text[..extent.start].ends_with([' ', '\t'])
        {
            let leaf = &input.text[extent.start..];
            if super::super::markdown_syntax::inlines(leaf, 0..leaf.len(), "")
                .get(&0)
                .is_some_and(|pair| same_role(&pair.kind) && pair.range.end == extent.len())
            {
                continue;
            }
        }
        // An explicit typing choice may intentionally split this pair into
        // two scopes. Accept that spelling only when the original markers
        // stay hidden and every retained neighboring contributor keeps its role.
        let hidden = |range: Range<usize>| {
            (range.start..range.end).all(|at| {
                recognized.values().any(|inline| {
                    (inline.range.start <= at && at < inline.inner.start
                        || inline.inner.end <= at && at < inline.range.end)
                        && matches!(
                            inline.kind,
                            super::super::markdown_syntax::InlineKind::Emphasis
                                | super::super::markdown_syntax::InlineKind::Strong
                                | super::super::markdown_syntax::InlineKind::Strike
                        )
                })
            })
        };
        if hidden(extent.start..normalized_at(opening.end))
            && hidden(normalized_at(closing.start)..extent.end)
        {
            let projection = document.projection();
            let band = document
                .previous_grapheme_boundary(scope.formatted.start)
                .unwrap_or(scope.formatted.start)
                ..document
                    .next_grapheme_boundary(scope.formatted.end)
                    .unwrap_or(scope.formatted.end);
            let mut retained_roles_match = true;
            for span in projection.provenance_for_region(&band) {
                if span.formatted.is_empty()
                    || span.source.is_empty()
                    || ordered.iter().any(|patch| {
                        patch.range.start < span.source.end && span.source.start < patch.range.end
                    })
                    || edits.iter().any(|edit| {
                        edit.range.start < span.formatted.end
                            && span.formatted.start < edit.range.end
                    })
                {
                    continue;
                }
                let before = projection
                    .style_spans_for_region(&span.formatted)
                    .iter()
                    .any(|style| {
                        style.range.start <= span.formatted.start
                            && span.formatted.end <= style.range.end
                            && match (
                                &style.application,
                                scope.marker.as_bytes()[0],
                                scope.marker.len(),
                            ) {
                                (StyleApplication::Direct(p), b'~', _) => {
                                    p.strikethrough == Some(true)
                                }
                                (
                                    StyleApplication::Semantic(SemanticInlineStyle::Strong),
                                    b'*' | b'_',
                                    2,
                                )
                                | (
                                    StyleApplication::Semantic(SemanticInlineStyle::Emphasis),
                                    b'*' | b'_',
                                    1,
                                ) => true,
                                _ => false,
                            }
                    });
                let source = normalized_at(map(span.source.start, Association::AfterInsertion)?)
                    ..normalized_at(map(span.source.end, Association::BeforeInsertion)?);
                let after = recognized.values().any(|inline| {
                    same_role(&inline.kind)
                        && inline.inner.start <= source.start
                        && source.end <= inline.inner.end
                });
                if before != after {
                    retained_roles_match = false;
                    break;
                }
            }
            if retained_roles_match {
                continue;
            }
        }
        if let Some(newline) = body.find(document.file_format().spelling()) {
            let tail = &body[newline + document.file_format().spelling().len()..];
            let quote = super::super::markdown_quotes::prefix(tail);
            let marker =
                super::super::markdown_blocks::marker_prefix_length(&tail[quote..]).unwrap_or(0);
            if marker > 0 && tail[quote + marker..].trim().is_empty() && !body[..newline].is_empty()
            {
                let at = primary_opening.end
                    + document.encoding().encode_fragment(&body[..newline])?.len();
                support.push((
                    at..at,
                    document.encoding().encode_fragment(&scope.closing_marker)?,
                ));
                support.push((primary_closing, Vec::new()));
                continue;
            }
        }
        let (open, close) = match (scope.marker.as_bytes()[0], scope.marker.len()) {
            (b'~', _) => ("<del>", "</del>"),
            (_, 2) => ("<strong>", "</strong>"),
            _ => ("<em>", "</em>"),
        };
        support.push((primary_opening, document.encoding().encode_fragment(open)?));
        support.push((primary_closing, document.encoding().encode_fragment(close)?));
    }
    if support.is_empty() {
        return Ok(None);
    }
    support.sort_by_key(|(range, _)| (range.start, range.end));
    support.dedup_by(|a, b| a.0 == b.0);
    let mut composition = replacement::PatchComposition::new(document.source_byte_len());
    for patch in ordered.iter().rev() {
        composition.splice(patch.range.clone(), &patch.replacement);
    }
    for (range, bytes) in support.into_iter().rev() {
        composition.splice(range, &bytes);
    }
    *patches = composition
        .patches()
        .into_iter()
        .map(|(range, bytes)| SourcePatch::primary(range, bytes))
        .collect();
    // Replacing a delimiter pair can activate neighboring unmatched markers.
    // Check their original visible contributors against the repaired candidate.
    markdown_block_styles::preserve_retained_literals_in_regions(
        document, edits, &regions, patches,
    )?;
    Ok(Some(scope_count))
}

enum FlankingScopeWork {
    Grapheme,
    LineStyles,
}

fn flanking_scope_query_range(
    document: &Document,
    range: &Range<usize>,
    line: &Range<usize>,
    mut inspected: impl FnMut(FlankingScopeWork),
) -> Result<Option<Range<usize>>, DocumentError> {
    let projection = document.projection();
    let is_eligible = |span: &StyleSpan| {
        matches!(
            scope_style(&span.application),
            Some(ScopeStyle::Semantic(
                SemanticInlineStyle::Strong | SemanticInlineStyle::Emphasis
            )) | Some(ScopeStyle::Strike)
        )
    };
    let neighborhood = range.start.saturating_sub(1)
        ..range
            .end
            .saturating_add(1)
            .min(projection.text_tree().byte_len());
    let nearby = projection
        .style_spans_for_region(&neighborhood)
        .iter()
        .any(is_eligible);
    // Only an uninterrupted delimiter run can share flanking with a hidden
    // pair farther away. Whitespace and other punctuation already determine
    // that pair's adjacent character, so crossing them adds unrelated work.
    let marker = |range: Range<usize>| -> Result<bool, DocumentError> {
        Ok(projection
            .text_tree()
            .slice(range)
            .map_err(DocumentError::FormattedTextStorage)?
            .chars()
            .all(|ch| matches!(ch, '*' | '_' | '~')))
    };
    let left_marker = if range.start > line.start {
        if let Some(previous) = document.previous_grapheme_boundary(range.start) {
            inspected(FlankingScopeWork::Grapheme);
            previous >= line.start && marker(previous..range.start)?
        } else {
            false
        }
    } else {
        false
    };
    let right_marker = if range.end < line.end {
        if let Some(next) = document.next_grapheme_boundary(range.end) {
            inspected(FlankingScopeWork::Grapheme);
            next <= line.end && marker(range.end..next)?
        } else {
            false
        }
    } else {
        false
    };
    if !left_marker && !right_marker {
        return Ok(nearby.then(|| range.clone()));
    }
    // Ordinary prose needs only the neighborhood query above. Query the row
    // only when a visible delimiter run could reach a more distant scope.
    inspected(FlankingScopeWork::LineStyles);
    let eligible = projection
        .style_spans_for_region(line)
        .into_iter()
        .filter(is_eligible)
        .map(|span| span.range)
        .collect::<Vec<_>>();
    if eligible.is_empty() {
        return Ok(None);
    }
    let mut affected = range.clone();
    while affected.start > line.start {
        let Some(previous) = document.previous_grapheme_boundary(affected.start) else {
            break;
        };
        inspected(FlankingScopeWork::Grapheme);
        if previous < line.start || !marker(previous..affected.start)? {
            break;
        }
        affected.start = previous;
    }
    while affected.end < line.end {
        let Some(next) = document.next_grapheme_boundary(affected.end) else {
            break;
        };
        inspected(FlankingScopeWork::Grapheme);
        if next > line.end || !marker(affected.end..next)? {
            break;
        }
        affected.end = next;
    }
    let query = affected.start.saturating_sub(1)
        ..affected
            .end
            .saturating_add(1)
            .min(projection.text_tree().byte_len());
    Ok(eligible
        .iter()
        .any(|span| span.start < query.end && query.start < span.end)
        .then_some(affected))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::Encoding;

    #[test]
    fn only_concealed_inline_suffixes_need_a_retained_paragraph() {
        for (suffix, hidden) in [
            ("<span id='keep'></span>", true),
            ("<br>", false),
            ("<https://example.com>", false),
            ("<!-- visible -->", false),
            ("<span></span><br>", false),
        ] {
            let doc = Document::from_bytes(
                format!("a{suffix}").into_bytes(),
                Encoding::Utf8,
                Format::Markdown,
            )
            .unwrap();
            assert_eq!(
                doc.markdown_inline_suffix(1).unwrap().is_some(),
                hidden,
                "{suffix}"
            );
        }
    }

    #[test]
    fn authored_and_reprojected_splits_cannot_drop_the_surviving_heading() {
        use ModelChangeKind::{SemanticStyle, TextEdits};
        for (authored, transient, kind) in [
            (false, false, TextEdits),
            (true, false, TextEdits),
            (false, false, SemanticStyle),
            (true, true, SemanticStyle),
            (false, true, TextEdits),
        ] {
            let source = b"> # abc";
            let mut doc =
                Document::from_bytes(source.to_vec(), Encoding::Utf8, Format::Markdown).unwrap();
            if transient {
                doc = doc.scratch_document();
            }
            let revision = doc.revision();
            let patches = vec![SourcePatch::primary(5..5, b"\n>\n> ".to_vec())];
            let mut prepared = if authored {
                doc.prepare_text_edits_with_patch_policy(
                    vec![TextEdit::new(1..1, "\n")],
                    Some(patches),
                    true,
                )
            } else {
                doc.prepare_reprojected_source_patches(patches)
            }
            .unwrap();
            prepared.summary.kind = kind;
            assert!(matches!(
                doc.commit_model_transaction(prepared),
                Err(ModelTransactionError::Document(
                    DocumentError::VerificationFailed
                ))
            ));
            assert_eq!(doc.revision(), revision);
            assert_eq!(doc.source_bytes(), source);
        }
    }

    #[test]
    fn survivor_positions_ignore_changes_in_other_paragraphs() {
        let doc = Document::from_bytes(b"**ab**\n\nz".to_vec(), Encoding::Utf8, Format::Markdown)
            .unwrap();
        let prepared = doc
            .prepare_text_edits(vec![
                TextEdit::new(1..1, "\n"),
                TextEdit::new(4..4, "extra"),
            ])
            .unwrap();
        verify_survivors(&doc, &prepared, &(1..1)).unwrap();
    }

    #[test]
    fn split_reads_only_intersecting_delimiters_in_a_long_paragraph() {
        use crate::document::measure_document_work;
        let mut costs = Vec::new();
        for count in [64, 1024] {
            let padding = "unrelated <em>text</em> ".repeat(count);
            let doc = Document::from_bytes(
                format!("{padding}<u>**ab**</u> {padding}").into_bytes(),
                Encoding::Utf8,
                Format::Markdown,
            )
            .unwrap();
            let at = "unrelated text ".len() * count + 1;
            let (patches, work) = measure_document_work(|| patches(&doc, &(at..at), "\n"));
            let patches = patches.unwrap().unwrap();
            assert_eq!(patches.len(), 1);
            assert_eq!(patches[0].replacement, b"**</u>\n\n<u>**");
            assert_eq!(work.source_full_materializations, 0);
            assert_eq!(work.formatted_full_materialized_bytes, 0);
            costs.push((
                work.source_range_materialized_bytes,
                work.source_decoded_bytes,
            ));
        }
        assert_eq!(costs[0], costs[1]);
        assert!(costs[0].0 < 128, "{costs:?}");
    }

    #[test]
    fn flanking_scope_discovery_does_not_walk_unrelated_long_islands() {
        for padding in [
            " ".repeat(100_000),
            ".".repeat(100_000),
            "*".repeat(100_000),
        ] {
            let plain = Document::from_bytes(
                format!("a{padding}b").into_bytes(),
                Encoding::Utf8,
                Format::Markdown,
            )
            .unwrap();
            let at = 50_001;
            let mut inspected = 0;
            let mut row_queries = 0;
            assert_eq!(
                flanking_scope_query_range(
                    &plain,
                    &(at..at),
                    &(0..plain.projection().text_tree().byte_len()),
                    |work| match work {
                        FlankingScopeWork::Grapheme => inspected += 1,
                        FlankingScopeWork::LineStyles => row_queries += 1,
                    },
                )
                .unwrap(),
                None
            );
            assert!(inspected <= 2, "inspected {inspected} graphemes");
            assert_eq!(row_queries, usize::from(padding.starts_with('*')));
        }
        for padding in [" ".repeat(100_000), ".".repeat(100_000)] {
            let distant = Document::from_bytes(
                format!("**a**{padding}**b**").into_bytes(),
                Encoding::Utf8,
                Format::Markdown,
            )
            .unwrap();
            let at = 50_001;
            let mut inspected = 0;
            let mut row_queries = 0;
            assert_eq!(
                flanking_scope_query_range(
                    &distant,
                    &(at..at),
                    &(0..distant.projection().text_tree().byte_len()),
                    |work| match work {
                        FlankingScopeWork::Grapheme => inspected += 1,
                        FlankingScopeWork::LineStyles => row_queries += 1,
                    },
                )
                .unwrap(),
                None
            );
            assert!(inspected <= 2, "inspected {inspected} graphemes");
            assert_eq!(row_queries, 0);
        }
        let bordering =
            Document::from_bytes(b"**foo*".to_vec(), Encoding::Utf8, Format::Markdown).unwrap();
        let affected = flanking_scope_query_range(
            &bordering,
            &(0..0),
            &(0..bordering.projection().text_tree().byte_len()),
            |_| {},
        )
        .unwrap();
        assert_eq!(affected, Some(0..1));
    }
}
