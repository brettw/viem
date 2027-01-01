use super::*;

pub(super) fn project_markdown(
    normalized: &NormalizedText,
    revision: Revision,
    source_content_start: usize,
    source_content_end: usize,
    document_start: bool,
) -> FormattedDocument {
    let syntax = super::super::markdown_syntax::Blocks::parse(
        &super::super::markdown_syntax::grammar_text(normalized),
        if document_start {
            super::super::markdown_syntax::ParseContext::Document
        } else {
            super::super::markdown_syntax::ParseContext::Interior
        },
    )
    .into_source_offsets(normalized);
    let definitions = super::super::markdown_syntax::definitions(
        &normalized.text,
        if document_start {
            super::super::markdown_syntax::ParseContext::Document
        } else {
            super::super::markdown_syntax::ParseContext::Interior
        },
    )
    .0;
    let quote_context =
        super::super::markdown_quotes::source_context_with_syntax(normalized, &syntax);
    let indented = super::super::markdown_indented_code::classify_with_syntax(normalized, &syntax);
    let list_context =
        super::super::markdown_blocks::source_context_with_syntax(normalized, &syntax);
    let (cooked, explicit) =
        super::super::paragraph_flow::markdown_with_syntax(normalized, document_start, &syntax);
    let mut projected = project_markdown_lines(
        &cooked,
        revision,
        source_content_start,
        source_content_end,
        &syntax,
        MarkdownBlockContext {
            list_context: &list_context,
            quote_context: &quote_context,
            indented: &indented,
            definitions: &definitions,
            explicit_breaks: &explicit,
            in_cell: false,
        },
    );
    if let Some(ending) = normalized
        .endings
        .last()
        .filter(|ending| ending.normalized.end == normalized.text.len())
    {
        // An empty task still contains nonblank marker syntax in the flow
        // parser. Once that syntax is hidden, its terminal caret belongs
        // before the final line ending, just like an empty ordinary item.
        let empty_task = projected
            .blocks
            .get(projected.blocks.len().saturating_sub(1))
            .is_some_and(|block| block.range.is_empty() && block.task_checkbox.is_some());
        if empty_task
            || cooked
                .last_unit()
                .is_none_or(|unit| unit.source.end <= ending.source.start)
        {
            projected.source_insertion_end = ending.source.start;
        }
    }
    if !explicit.is_empty() {
        let mut paragraphs: Vec<Block> = Vec::new();
        // Read the tree once; slice access would retain a flat copy.
        for block in &projected.blocks.to_vec() {
            let join = paragraphs.last().is_some_and(|previous| {
                (previous.kind == BlockKind::Paragraph && block.kind == BlockKind::Paragraph
                    || matches!((&previous.kind, &block.kind),
                        (BlockKind::ListItem { ordered:a, ordinal:b, level:c, .. }, BlockKind::ListItem { ordered:d, ordinal:e, level:f, item_start:false, .. })
                        if a == d && b == e && c == f))
                    && !previous.style.is_code_block()
                    && !block.style.is_code_block()
                    && !projected.range_intersects_table(&previous.range)
                    && !projected.range_intersects_table(&block.range)
                    && previous.quote_depth == block.quote_depth && previous.style == block.style
                    && projected
                        .provenance_for_region(&(previous.range.end..block.range.start))
                        .iter()
                        .any(|span| explicit.contains(&span.source.end))
            });
            if join {
                paragraphs.last_mut().unwrap().range.end = block.range.end;
            } else {
                paragraphs.push(block.clone());
            }
        }
        projected.install_paragraph_partition(paragraphs);
    }
    projected.install_source_containers(syntax.owners.clone());
    projected.assign_image_paragraph_styles();
    projected.share_block_attributes();
    projected
}

/// An alert whose hidden marker has been consumed but whose body is not yet
/// known: its quote end, the empty body's source point, the block count at
/// the marker, and the marker line's normalized ending.
struct PendingAlertBody {
    quote_end: usize,
    body: usize,
    blocks: usize,
    ending: Option<usize>,
}

/// Match an ordinary empty prose row, as a regional parse of a blank quote
/// row projects it.
fn push_empty_alert_body(builder: &mut MarkdownBuilder<'_>, source: usize) {
    let at = builder.output.len();
    builder.push_provenance(ProvenanceSpan {
        formatted: at..at,
        source: source..source,
    });
    let mut block = Block::new(0, at..at, BlockKind::Paragraph, "Paragraph".into(), None);
    block.quote_depth = 1;
    block.checkbox_insertable = true;
    builder.blocks.push(block);
}

fn markdown_presented_kind(mut kind: BlockKind) -> BlockKind {
    if let BlockKind::ListItem {
        marker_is_decoration,
        ..
    } = &mut kind
    {
        *marker_is_decoration = true;
    }
    kind
}

#[derive(Clone, Copy)]
pub(super) struct MarkdownBlockContext<'a> {
    pub(super) list_context: &'a [(Range<usize>, super::super::markdown_blocks::ListLine)],
    pub(super) quote_context: &'a [super::super::markdown_quotes::QuoteLine],
    pub(super) indented: &'a [super::super::markdown_indented_code::CodeBlock],
    pub(super) definitions: &'a str,
    pub(super) explicit_breaks: &'a std::collections::BTreeSet<usize>,
    pub(super) in_cell: bool,
}

pub(super) fn project_markdown_lines(
    normalized: &NormalizedText,
    revision: Revision,
    source_content_start: usize,
    source_content_end: usize,
    syntax: &super::super::markdown_syntax::Blocks,
    block_context: MarkdownBlockContext<'_>,
) -> FormattedDocument {
    let mut builder = MarkdownBuilder::new(normalized, revision, syntax, block_context);
    let input_lines = normalized_hard_line_ranges(normalized);
    let mut hard_breaks = Vec::new();
    let mut tables = Vec::new();
    let mut containers = OpenContainers::new(syntax, block_context.in_cell);
    let mut pending_alert: Option<PendingAlertBody> = None;
    let mut line_index = 0;
    while line_index < input_lines.len() {
        let position = RowPosition::locate(
            &builder,
            block_context.quote_context,
            &input_lines,
            line_index,
            source_content_end,
        );
        settle_pending_alert(
            &mut builder,
            &mut hard_breaks,
            &mut pending_alert,
            position.at,
        );
        containers.advance(position.at, position.source_end);
        let row = RowContext::new(
            normalized,
            &input_lines,
            line_index,
            &position,
            &containers,
            syntax,
            block_context,
            builder.output.len(),
            source_content_end,
        );
        if let Some(alert) = syntax.alert_marker_at(row.at) {
            pending_alert = Some(pending_alert_body(
                &builder,
                block_context.quote_context,
                alert,
                normalized,
                line_index,
            ));
            line_index += 1;
            continue;
        }
        line_index = match project_structured_block(
            &mut builder,
            &mut hard_breaks,
            &mut tables,
            &row,
            syntax,
            block_context,
            line_index,
            revision,
        ) {
            Some(next) => next,
            None => project_paragraph_row(
                &mut builder,
                &mut hard_breaks,
                &row,
                syntax,
                &containers.open,
                block_context,
                line_index,
            ),
        };
    }
    if let Some(pending) = pending_alert.filter(|pending| builder.blocks.len() == pending.blocks) {
        push_empty_alert_body(&mut builder, pending.body);
    }
    finish_projection(
        builder,
        hard_breaks,
        tables,
        revision,
        source_content_start,
        source_content_end,
    )
}

/// The open list and quote containers at the current row. Containers are
/// visited once each, in source order, as rows advance.
struct OpenContainers<'a> {
    syntax: &'a super::super::markdown_syntax::Blocks,
    next: usize,
    open: Vec<&'a super::super::markdown_syntax::Container>,
}

impl<'a> OpenContainers<'a> {
    fn new(syntax: &'a super::super::markdown_syntax::Blocks, in_cell: bool) -> Self {
        Self {
            syntax,
            // Cell fragments retain the original list/quote line lookup.
            // Replaying every outer container for each cell would be quadratic.
            next: if in_cell { syntax.containers.len() } else { 0 },
            open: Vec::new(),
        }
    }

    /// Close the containers that end at or before `at` and open those that
    /// start by `source_end`.
    fn advance(&mut self, at: usize, source_end: usize) {
        self.open.retain(|container| at < container.range.end);
        while let Some(container) = self
            .syntax
            .containers
            .get(self.next)
            .filter(|container| container.range.start <= source_end)
        {
            if container.range.end > at {
                self.open.push(container);
            }
            self.next += 1;
        }
    }

    fn quote_depth(&self) -> usize {
        self.open
            .iter()
            .map(|container| container.quote_depth)
            .max()
            .unwrap_or(0)
    }

    fn innermost_list(&self) -> Option<&'a super::super::markdown_syntax::Container> {
        self.open
            .iter()
            .rev()
            .find(|container| container.list.is_some())
            .copied()
    }
}

/// Where an input row lies in the source.
struct RowPosition {
    /// The row's first source byte.
    at: usize,
    /// The source byte at the row's end.
    source_end: usize,
    /// The source end of the last real row, standing in for a final empty
    /// row that has no unit.
    final_row: Option<usize>,
}

impl RowPosition {
    fn locate(
        builder: &MarkdownBuilder<'_>,
        quote_context: &[super::super::markdown_quotes::QuoteLine],
        input_lines: &[Range<usize>],
        line_index: usize,
        source_content_end: usize,
    ) -> Self {
        let line = &input_lines[line_index];
        // A final empty row has no unit. After a final line terminator it is
        // the last source row before that terminator (inside its quote, and
        // where typing belongs), not the boundary after the terminator.
        let final_row = quote_context
            .len()
            .checked_sub(1)
            .filter(|last| {
                line.is_empty()
                    && line_index + 1 == input_lines.len()
                    && quote_context[*last].range == (source_content_end..source_content_end)
            })
            .and_then(|last| quote_context.get(last.checked_sub(1)?))
            .map(|row| row.range.end);
        let at = builder.unit_at(line.start).map_or_else(
            || final_row.unwrap_or(source_content_end),
            |unit| unit.source.start,
        );
        let source_end = builder.unit_at(line.end).map_or_else(
            || final_row.unwrap_or(source_content_end),
            |unit| unit.source.start,
        );
        Self {
            at,
            source_end,
            final_row,
        }
    }
}

/// A hidden alert marker leaves its body undecided until a following row
/// either adds a block to the quote or lies beyond it. An alert without body
/// text then receives its empty paragraph.
fn settle_pending_alert(
    builder: &mut MarkdownBuilder<'_>,
    hard_breaks: &mut Vec<usize>,
    pending_alert: &mut Option<PendingAlertBody>,
    at: usize,
) {
    if let Some(pending) = pending_alert
        .take_if(|pending| builder.blocks.len() > pending.blocks || at >= pending.quote_end)
    {
        if builder.blocks.len() == pending.blocks {
            push_empty_alert_body(builder, pending.body);
            if let Some(ending) = pending.ending {
                hard_breaks.push(builder.output.len());
                builder.emit_unit_at(ending);
            }
        }
    }
}

/// The `[!TYPE]` line is hidden container syntax, like a fence opener, and
/// its ending separates nothing in the Preview text. Without body text the
/// alert still owns one editable empty paragraph: on its blank quote row, or
/// after the marker.
fn pending_alert_body(
    builder: &MarkdownBuilder<'_>,
    quote_context: &[super::super::markdown_quotes::QuoteLine],
    alert: &super::super::markdown_syntax::AlertSyntax,
    normalized: &NormalizedText,
    line_index: usize,
) -> PendingAlertBody {
    let row = quote_context
        .iter()
        .find(|row| row.range.start > alert.marker.end)
        .filter(|row| {
            row.range.start < alert.quote.end
                || row.range.start == alert.quote.end && row.range.is_empty()
        });
    PendingAlertBody {
        quote_end: alert.quote.end,
        body: row.map_or(alert.marker.end, |row| row.content_start),
        blocks: builder.blocks.len(),
        ending: normalized
            .endings
            .get(line_index)
            .map(|ending| ending.normalized.start),
    }
}

/// Project a row that starts a table, HTML block, indented code block, fenced
/// code block or front matter. Returns the input row after it, or `None` for
/// a prose row.
fn project_structured_block(
    builder: &mut MarkdownBuilder<'_>,
    hard_breaks: &mut Vec<usize>,
    tables: &mut Vec<super::super::MarkdownTable>,
    row: &RowContext<'_>,
    syntax: &super::super::markdown_syntax::Blocks,
    block_context: MarkdownBlockContext<'_>,
    line_index: usize,
    revision: Revision,
) -> Option<usize> {
    let RowContext {
        normalized,
        line,
        at,
        source_end,
        context,
        block_syntax,
        ..
    } = *row;
    if let Some(table) =
        first_ending_after(&syntax.tables, at, |table| &table.range).filter(|table| {
            !block_context.in_cell && table.range.start <= source_end && at < table.range.end
        })
    {
        return Some(project_pipe_table(
            builder,
            hard_breaks,
            tables,
            row,
            table,
            line_index,
        ));
    }
    if let Some(html) = block_syntax.filter(|block| {
        matches!(block.role, super::super::markdown_syntax::BlockRole::Html)
            && markdown_inline_break_length(
                &normalized.text
                    [normalized.normalized_at(block.range.start).min(line.end)..line.end],
            )
            .is_none()
    }) {
        return Some(project_html_block(
            builder,
            hard_breaks,
            tables,
            row,
            html,
            line_index,
            revision,
            block_context.in_cell,
        ));
    }
    let indented = block_context.indented;
    if let Some(code) = indented
        .get(
            indented
                .partition_point(|block| block.source.start <= at)
                .saturating_sub(1),
        )
        .filter(|block| block.source.start <= at && at <= block.source.end)
    {
        return Some(project_indented_code(
            builder,
            hard_breaks,
            row,
            code,
            line_index,
        ));
    }
    let fence_start = context
        .filter(|context| context.code && context.marker.is_some())
        .map_or(line.start, |context| {
            normalized
                .unit_at_or_after_source(context.content_start)
                .map_or(line.end, |unit| unit.normalized.start)
                .min(line.end)
        });
    let fence = first_ending_after(&syntax.code, at, |code| &code.range)
        .filter(|code| code.fenced && code.range.start <= source_end && at < code.range.end);
    let front_matter = syntax
        .front_matter
        .as_ref()
        .filter(|front| front.range.start == at);
    let fence_marker = front_matter
        .map(|_| (b'-', 3))
        .or_else(|| markdown_fence(&normalized.text[fence_start..line.end]));
    let ((delimiter, length), fence) = fence_marker.zip(fence)?;
    Some(project_fenced_code(
        builder,
        hard_breaks,
        row,
        fence,
        front_matter,
        (delimiter, length),
        fence_start,
        line_index,
    ))
}

/// How a prose row presents: its content range, block kind and the
/// structural syntax that shapes its block.
struct ParagraphShape<'a> {
    content: Range<usize>,
    kind: BlockKind,
    heading: Option<u8>,
    thematic_break: bool,
    task: Option<&'a (Range<usize>, bool)>,
    definition: bool,
}

/// Resolve a prose row's block prefix, heading or thematic break, quote
/// prefix, task marker and reference definition.
fn resolve_paragraph_shape<'a>(
    row: &RowContext<'_>,
    syntax: &'a super::super::markdown_syntax::Blocks,
) -> ParagraphShape<'a> {
    let RowContext {
        normalized,
        line,
        at,
        source_end,
        context,
        block_syntax,
        ..
    } = *row;
    let normalized_at = |at| normalized.normalized_at(at);
    let semantic_start = line.start;
    let (mut content_start, mut kind) =
        markdown_block_prefix(&normalized.text, semantic_start, line.end);
    if let Some(context) = context {
        kind = context.kind.clone();
        content_start = normalized
            .unit_at_or_after_source(context.content_start)
            .map_or(line.end, |unit| unit.normalized.start)
            .min(line.end);
    } else if matches!(kind, BlockKind::ListItem { .. }) {
        kind = BlockKind::Paragraph;
        content_start = semantic_start;
    }
    if context.is_none() {
        if let Some(paragraph) = first_ending_after(&syntax.paragraphs, at, |range| range)
            .filter(|range| at <= range.start && range.start <= source_end)
        {
            content_start = content_start.max(normalized_at(paragraph.start).min(line.end));
        }
    }
    let mut content_end = line.end;
    let mut heading = match kind {
        BlockKind::Heading(level) => Some(level),
        _ => None,
    };
    let mut thematic_break = false;
    if let Some(syntax) = block_syntax {
        match syntax.role {
            super::super::markdown_syntax::BlockRole::Heading(level) => {
                heading = Some(level);
                content_start = normalized_at(syntax.content.start).min(line.end);
                content_end = normalized_at(syntax.content.end).min(line.end);
                if !matches!(kind, BlockKind::ListItem { .. }) {
                    kind = BlockKind::Heading(level);
                }
            }
            super::super::markdown_syntax::BlockRole::Rule => {
                thematic_break = true;
                kind = BlockKind::Paragraph;
                content_end = content_start;
            }
            _ => {}
        }
    }
    // Quote markers after a list prefix belong to the container too.
    if row.quoted() && heading.is_none() {
        content_start +=
            super::super::markdown_quotes::prefix(&normalized.text[content_start..content_end]);
    }
    kind = row.presented_kind(kind);
    let task = first_ending_after(&syntax.tasks, at, |(range, _)| range)
        .filter(|(range, _)| range.start <= source_end && at <= range.start)
        .filter(|_| {
            matches!(
                kind,
                BlockKind::ListItem {
                    item_start: true,
                    ..
                }
            )
        });
    if let Some((marker, _)) = task {
        content_start = normalized_at(marker.end).min(content_end);
        while content_start < content_end
            && matches!(normalized.text.as_bytes()[content_start], b' ' | b'\t')
        {
            content_start += 1;
        }
    }
    let definition = first_ending_after(&syntax.definitions, at, |range| range)
        .is_some_and(|range| range.start <= source_end && at < range.end);
    ParagraphShape {
        content: content_start..content_end,
        kind,
        heading,
        thematic_break,
        task,
        definition,
    }
}

/// Project a prose row (with any rows its inline grammar or setext underline
/// spans) as a paragraph, heading, list item or thematic break. Returns the
/// input row after it.
fn project_paragraph_row(
    builder: &mut MarkdownBuilder<'_>,
    hard_breaks: &mut Vec<usize>,
    row: &RowContext<'_>,
    syntax: &super::super::markdown_syntax::Blocks,
    containers: &[&super::super::markdown_syntax::Container],
    block_context: MarkdownBlockContext<'_>,
    mut line_index: usize,
) -> usize {
    let mut shape = resolve_paragraph_shape(row, syntax);
    if shape.definition {
        let start = builder.output.len();
        builder.emit_range(shape.content.start, shape.content.end);
        if start < builder.output.len() {
            builder.styles.push(StyleSpan {
                range: start..builder.output.len(),
                application: StyleApplication::Automatic("Markdown reference".into()),
            });
        }
    } else {
        (line_index, shape.content.end) = project_prose_content(
            builder,
            hard_breaks,
            row,
            syntax,
            containers,
            block_context.quote_context,
            block_context.explicit_breaks,
            shape.content.clone(),
            line_index,
            row.quoted(),
            shape.thematic_break,
        );
    }
    // Setext underlines are part of the same heading; the formatted view
    // hides the whole annotation.
    if let Some(syntax) = row.block_syntax.filter(|syntax| {
        matches!(
            syntax.role,
            super::super::markdown_syntax::BlockRole::Heading(_)
        )
    }) {
        while row.input_lines.get(line_index + 1).is_some_and(|next| {
            builder
                .unit_at(next.start)
                .is_some_and(|unit| unit.source.start < syntax.range.end)
        }) {
            line_index += 1;
        }
    }
    if shape.thematic_break {
        builder.push_provenance(ProvenanceSpan {
            formatted: row.output_start..row.output_start,
            source: row.at..row.at,
        });
    }
    let output_end = builder.output.len();
    if row.output_start == output_end
        && (matches!(
            shape.kind,
            BlockKind::ListItem { .. } | BlockKind::Heading(_)
        ) || row.quoted())
    {
        seed_empty_structural_block(builder, row, &shape);
    }
    push_paragraph_block(builder, row, shape, output_end);
    if let Some(ending) = row.normalized.endings.get(line_index) {
        hard_breaks.push(builder.output.len());
        builder.emit_unit_at(ending.normalized.start);
    }
    line_index + 1
}

/// Structural prefixes are source syntax. Empty blocks retain the boundary
/// after their prefix, including an empty ATX heading.
fn seed_empty_structural_block(
    builder: &mut MarkdownBuilder<'_>,
    row: &RowContext<'_>,
    shape: &ParagraphShape<'_>,
) {
    let (content_start, content_end) = (shape.content.start, shape.content.end);
    let content_at = builder.unit_at(content_start).map_or_else(
        || {
            row.block_syntax.map_or_else(
                || row.final_row.unwrap_or(row.source_content_end),
                |syntax| syntax.content.start,
            )
        },
        |unit| unit.source.start,
    );
    let at = if shape.task.is_some() && content_start == content_end {
        // Flow can retain the marker's terminal ending while its parser
        // paragraph starts after that ending. The empty task caret still
        // belongs to the marker's physical source row.
        row.quote.map_or(content_at, |quote| quote.range.end)
    } else if shape.heading.is_some()
        || row.quoted()
        || shape.task.is_some()
        || content_start < content_end
    {
        content_at
    } else {
        row.context.map_or_else(
            || row.quote.map_or(content_at, |quote| quote.content_start),
            |context| context.content_start,
        )
    };
    builder.push_provenance(ProvenanceSpan {
        formatted: row.output_start..row.output_start,
        source: at..at,
    });
}

/// Push a prose row's block, split around any inline thematic breaks, with
/// its inline syntax installed.
fn push_paragraph_block(
    builder: &mut MarkdownBuilder<'_>,
    row: &RowContext<'_>,
    shape: ParagraphShape<'_>,
    output_end: usize,
) {
    let output_start = row.output_start;
    let style = paragraph_style(shape.heading, &shape.kind);
    let loose = matches!(shape.kind, BlockKind::ListItem { .. })
        && row.list.is_some_and(|container| container.loose);
    let mut block = Block::new(0, output_start..output_end, shape.kind, style, None);
    block.task_checkbox = shape.task.map(|(_, checked)| *checked);
    block.checkbox_insertable =
        shape.heading.is_none() && !shape.thematic_break && !shape.definition;
    block.list_loose = loose;
    block.quote_depth = row.quote_depth;
    block.thematic_break = shape.thematic_break;
    let first_rule = builder
        .inline_rules
        .partition_point(|at| *at < output_start);
    let rules: Vec<_> = builder.inline_rules[first_rule..]
        .iter()
        .copied()
        .take_while(|at| *at <= output_end)
        .collect();
    if !rules.is_empty() {
        push_blocks_around_rules(
            builder,
            block,
            &rules,
            output_start..output_end,
            row.quote_depth,
        );
        return;
    }
    if !shape.definition && !shape.thematic_break {
        let (content_start, content_end) = (shape.content.start, shape.content.end);
        let body = row.normalized.source_at(content_start);
        let heading_prefix = row
            .block_syntax
            .filter(|s| matches!(s.role, super::super::markdown_syntax::BlockRole::Heading(_)))
            .map_or(0, |s| body.saturating_sub(s.range.start));
        // Headings, quotes and list items already have the content seed
        // emitted above. Only unseeded prose needs a row offset.
        let empty_start = (output_start == output_end
            && content_start < content_end
            && !row.quoted()
            && matches!(block.kind, BlockKind::Paragraph))
        .then(|| body.saturating_sub(row.quote.map_or(row.at, |quote| quote.range.start)));
        builder.install_inline_syntax(&mut block, body, empty_start, heading_prefix);
    }
    builder.blocks.push(block);
}

/// Build the projection from the emitted text, blocks, hard breaks and
/// tables.
fn finish_projection(
    mut builder: MarkdownBuilder<'_>,
    mut hard_breaks: Vec<usize>,
    mut tables: Vec<super::super::MarkdownTable>,
    revision: Revision,
    source_content_start: usize,
    source_content_end: usize,
) -> FormattedDocument {
    hard_breaks.append(&mut builder.inline_hard_breaks);
    hard_breaks.sort_unstable();
    hard_breaks.dedup();
    let text_len = builder.output.len();
    builder.styles.retain(|span| {
        !span.range.is_empty() || !matches!(span.application, StyleApplication::Direct(_))
    });
    let mut projection = FormattedDocument::from_run_parts(
        revision,
        builder.output,
        builder.blocks,
        builder.styles,
        builder.provenance,
        builder.decoding_diagnostics,
        StyleSheet::for_format(Format::Markdown),
        source_content_start,
        source_content_end,
    );
    projection.inline_images = IntervalRangeStore::new(builder.inline_images);
    projection.inline_references = IntervalRangeStore::new(builder.inline_references);
    let mut start = 0;
    let mut lines = Vec::with_capacity(hard_breaks.len() + 1);
    for at in hard_breaks {
        lines.push(start..at);
        start = at + 1;
    }
    lines.push(start..text_len);
    projection.install_hard_line_partition(lines);
    if !tables.is_empty() {
        // Row identities are installed after projection.
        let rows = tables.iter().map(|table| {
            (
                table.range.clone(),
                (&table.rows)
                    .into_iter()
                    .filter(|row| row.has_content_cells())
                    .map(|row| HardLine {
                        id: 0,
                        range: row.range.clone(),
                        separator_length: 1,
                    }),
            )
        });
        projection.table_lines = Some(table_presentation_lines(&projection.hard_lines, rows));
    }
    // The construction vector can have nearly twice the final table count.
    // Release that spare storage before later projection passes, as the
    // previous exact-length table slice did.
    tables.shrink_to_fit();
    projection.tables = tables.into();
    projection
}

/// The paragraph style for a prose block of `kind`; a heading role found by
/// the block grammar wins.
fn paragraph_style(heading: Option<u8>, kind: &BlockKind) -> StyleId {
    if let Some(level) = heading {
        StyleId::heading(level)
    } else {
        match *kind {
            BlockKind::Heading(level) => StyleId::heading(level),
            BlockKind::Paragraph => "Paragraph".into(),
            BlockKind::ListItem { ordered, level, .. } => StyleId(format!(
                "{}{}",
                if ordered {
                    "NumberedList"
                } else {
                    "BulletedList"
                },
                u16::from(level).min(3) + 1
            )),
        }
    }
}

/// Push `block` split around the thematic breaks at `rules`, each of which
/// becomes its own empty rule block.
fn push_blocks_around_rules(
    builder: &mut MarkdownBuilder<'_>,
    mut block: Block,
    rules: &[usize],
    output: Range<usize>,
    quote_depth: usize,
) {
    let (output_start, output_end) = (output.start, output.end);
    let mut start = output_start;
    for &at in rules {
        if start < at {
            let mut before = block.clone();
            before.range = start..at - 1;
            builder.blocks.push(before);
        }
        let mut rule = Block::new(0, at..at, BlockKind::Paragraph, "Paragraph".into(), None);
        rule.quote_depth = quote_depth;
        rule.thematic_break = true;
        builder.blocks.push(rule);
        start = at + 1;
    }
    if start < output_end {
        block.range = start..output_end;
        builder.blocks.push(block);
    }
}

/// Emit a prose paragraph's inline content, extending it over physical hard
/// breaks that inline grammar spans. Returns the paragraph's last input row
/// and content end.
fn project_prose_content(
    builder: &mut MarkdownBuilder<'_>,
    hard_breaks: &mut Vec<usize>,
    row: &RowContext<'_>,
    syntax: &super::super::markdown_syntax::Blocks,
    containers: &[&super::super::markdown_syntax::Container],
    quote_context: &[super::super::markdown_quotes::QuoteLine],
    explicit_breaks: &std::collections::BTreeSet<usize>,
    content: Range<usize>,
    mut line_index: usize,
    quoted: bool,
    thematic_break: bool,
) -> (usize, usize) {
    let RowContext {
        normalized,
        input_lines,
        ..
    } = *row;
    let content_start = content.start;
    let mut content_end = content.end;
    if quoted {
        let limit = containers
            .iter()
            .map(|container| normalized.normalized_at(container.range.end))
            .min()
            .unwrap_or(content_end);
        let mut start = content_start;
        while let Some(image) = builder.multiline_image(start, content_end, limit, quote_context) {
            let last = image.range.end;
            while input_lines
                .get(line_index + 1)
                .is_some_and(|next| next.start < last)
            {
                line_index += 1;
            }
            content_end = input_lines[line_index].end;
            start = last;
        }
    }
    // Inline grammar spans the whole prose paragraph, including
    // physical hard breaks. Parsing one visual hard line at a time
    // would turn valid emphasis, links and code spans into literals.
    if !thematic_break {
        while normalized.endings.get(line_index).is_some_and(|ending| {
            let html = first_ending_after(&syntax.inline_html, ending.source.start, |range| range)
                .is_some_and(|range| {
                    range.start <= ending.source.start && ending.source.end < range.end
                });
            html || explicit_breaks.contains(&ending.source.end)
        }) {
            let Some(next) = input_lines.get(line_index + 1) else {
                break;
            };
            line_index += 1;
            content_end = next.end;
        }
    }
    let inline_start = builder.output.len();
    let provenance_start = builder.provenance.mark(&builder.output);
    builder.parse_inline(content_start, content_end);
    for span in builder.provenance.indivisible_since(provenance_start) {
        if span.formatted.start < inline_start {
            continue;
        }
        if span.formatted.len() == 1
            && explicit_breaks.contains(&span.source.end)
            && builder.output.as_bytes().get(span.formatted.start) == Some(&b'\n')
        {
            hard_breaks.push(span.formatted.start);
        }
    }
    (line_index, content_end)
}

/// The input row being projected, with the context that decides how its
/// block is presented.
#[derive(Clone, Copy)]
struct RowContext<'a> {
    normalized: &'a NormalizedText,
    input_lines: &'a [Range<usize>],
    line: &'a Range<usize>,
    output_start: usize,
    /// The row's first source byte.
    at: usize,
    source_end: usize,
    final_row: Option<usize>,
    quote_depth: usize,
    quote: Option<&'a super::super::markdown_quotes::QuoteLine>,
    list: Option<&'a super::super::markdown_syntax::Container>,
    context: Option<&'a super::super::markdown_blocks::ListLine>,
    block_syntax: Option<&'a super::super::markdown_syntax::BlockSyntax>,
    source_content_end: usize,
}

impl<'a> RowContext<'a> {
    fn new(
        normalized: &'a NormalizedText,
        input_lines: &'a [Range<usize>],
        line_index: usize,
        position: &RowPosition,
        containers: &OpenContainers<'a>,
        syntax: &'a super::super::markdown_syntax::Blocks,
        block_context: MarkdownBlockContext<'a>,
        output_start: usize,
        source_content_end: usize,
    ) -> Self {
        let RowPosition {
            at,
            source_end,
            final_row,
        } = *position;
        let quote_context = block_context.quote_context;
        let list_context = block_context.list_context;
        let block_syntax = first_ending_after(&syntax.blocks, at, |block| &block.range)
            .filter(|block| block.range.start <= source_end);
        let quote = quote_context
            .get(
                quote_context
                    .partition_point(|line| line.range.start <= at)
                    .saturating_sub(1),
            )
            .filter(|line| line.range.start <= at && at <= line.range.end);
        let quote_depth = containers
            .quote_depth()
            .max(quote.map_or(0, |line| line.depth));
        let context_at = quote.map_or(at, |quote| at.max(quote.content_start));
        let context = list_context
            .get(
                list_context
                    .partition_point(|(range, _)| range.start <= context_at)
                    .saturating_sub(1),
            )
            .filter(|(range, _)| range.start <= context_at && context_at <= range.end)
            .map(|(_, context)| context);
        Self {
            normalized,
            input_lines,
            line: &input_lines[line_index],
            output_start,
            at,
            source_end,
            final_row,
            quote_depth,
            quote,
            list: containers.innermost_list(),
            context,
            block_syntax,
            source_content_end,
        }
    }

    fn quoted(&self) -> bool {
        self.quote_depth > 0
    }

    /// The presented kind of a block on this row: its list context's kind,
    /// a quoted row's enclosing list item, or `fallback`.
    fn presented_kind(&self, fallback: BlockKind) -> BlockKind {
        let kind = if let Some(context) = self.context {
            context.kind.clone()
        } else if self.quote_depth > 0 && !self.normalized.text[self.line.clone()].trim().is_empty()
        {
            self.list
                .and_then(|container| container.list.clone())
                .map(|mut kind| {
                    if let BlockKind::ListItem {
                        item_start,
                        container_start,
                        ..
                    } = &mut kind
                    {
                        *item_start = self.at <= self.list.unwrap().range.start;
                        *container_start &= *item_start;
                    }
                    kind
                })
                .unwrap_or(fallback)
        } else {
            fallback
        };
        markdown_presented_kind(kind)
    }
}

/// Project a GFM pipe table and return the input row after it.
fn project_pipe_table(
    builder: &mut MarkdownBuilder<'_>,
    hard_breaks: &mut Vec<usize>,
    tables: &mut Vec<super::super::MarkdownTable>,
    row: &RowContext<'_>,
    table: &crate::document::markdown_tables::TableSyntax,
    mut line_index: usize,
) -> usize {
    let RowContext {
        normalized,
        input_lines,
        quote_depth,
        ..
    } = *row;
    // All table rows belong to the same enclosing list item. Only
    // its first projected block can own an authored list marker.
    let table_kind = |first: bool| {
        let mut kind = row.presented_kind(BlockKind::Paragraph);
        if !first {
            if let BlockKind::ListItem {
                item_start,
                container_start,
                ..
            } = &mut kind
            {
                *item_start = false;
                *container_start = false;
            }
        }
        kind
    };
    let projected =
        markdown_html_tables::pipe_grid(builder, table, table_kind, quote_depth, hard_breaks);
    while line_index < input_lines.len()
        && builder
            .unit_at(input_lines[line_index].start)
            .is_some_and(|unit| unit.source.start < table.range.end)
    {
        line_index += 1;
    }
    // The table's final physical ending separates it from subsequent prose.
    if let Some(ending) = line_index
        .checked_sub(1)
        .and_then(|index| normalized.endings.get(index))
    {
        hard_breaks.push(builder.output.len());
        builder.emit_unit_at(ending.normalized.start);
    }
    tables.push(projected);
    line_index
}

/// Project an HTML block (a comment, table or passive HTML) and return the
/// input row after it.
fn project_html_block(
    builder: &mut MarkdownBuilder<'_>,
    hard_breaks: &mut Vec<usize>,
    tables: &mut Vec<super::super::MarkdownTable>,
    row: &RowContext<'_>,
    html: &super::super::markdown_syntax::BlockSyntax,
    mut line_index: usize,
    revision: Revision,
    in_cell: bool,
) -> usize {
    let RowContext {
        normalized,
        input_lines,
        output_start,
        quote_depth,
        source_content_end,
        ..
    } = *row;
    let first = line_index;
    while input_lines.get(line_index + 1).is_some_and(|next| {
        builder
            .unit_at(next.start)
            .is_some_and(|unit| unit.source.start < html.range.end)
    }) {
        line_index += 1;
    }
    let range = input_lines[first].start..input_lines[line_index].end;
    let contains_table = markdown_html::contains_table(&normalized.text[range.clone()]);
    if contains_table && !in_cell {
        if let Some(end) = markdown_html_tables::project(
            builder,
            html.range.start,
            row.presented_kind(BlockKind::Paragraph),
            quote_depth,
            hard_breaks,
            tables,
        ) {
            while input_lines
                .get(line_index + 1)
                .is_some_and(|next| normalized.source_at(next.start) < end)
            {
                line_index += 1;
            }
            if let Some(ending) = normalized.endings.get(line_index) {
                hard_breaks.push(builder.output.len());
                builder.emit_unit_at(ending.normalized.start);
            }
            return line_index + 1;
        }
    }
    let pre_ending = !contains_table
        && normalized.endings.get(line_index).is_some_and(|ending| {
            ending.source.end == source_content_end
                && markdown_html::open_pre(&normalized.text[range.clone()])
        });
    let body_start = normalized.normalized_at(html.range.start).max(range.start);
    let comment = normalized.text[body_start..range.end].starts_with("<!--");
    if comment || contains_table {
        // Comments are visible literal source, including whitespace
        // and hard lines. The paragraph-flow pass has already removed
        // surrounding Markdown owner prefixes.
        let start = if comment { body_start } else { range.start };
        builder.emit_range(start, range.end);
        let first_ending = normalized
            .endings
            .partition_point(|ending| ending.normalized.start < start);
        for ending in normalized.endings[first_ending..]
            .iter()
            .take_while(|ending| ending.normalized.start < range.end)
        {
            hard_breaks.push(output_start + ending.normalized.start - start);
        }
        builder.blocks.push(Block::new(
            0,
            output_start..builder.output.len(),
            row.presented_kind(BlockKind::Paragraph),
            "Paragraph".into(),
            None,
        ));
        let block = builder.blocks.last_mut().unwrap();
        block.quote_depth = quote_depth;
        block.markdown_html = comment && body_start != range.start;
        if comment && output_start < builder.output.len() {
            builder.styles.push(StyleSpan {
                range: output_start..builder.output.len(),
                application: StyleApplication::Automatic("Comment".into()),
            });
        }
    } else {
        // The grammar's HTML range begins after an enclosing list
        // marker; that source prefix remains a list decoration.
        let end = if pre_ending {
            normalized.endings[line_index].normalized.end
        } else {
            range.end
        };
        let range = body_start..end;
        let fragment = markdown_html::block(normalized, range, revision);
        fragment.text_tree().append_all_to(&mut builder.output);
        builder
            .blocks
            .extend(fragment.blocks().iter().cloned().map(|mut block| {
                block.range = block.range.start + output_start..block.range.end + output_start;
                block.kind = row.presented_kind(block.kind.clone());
                block.quote_depth = quote_depth;
                block.markdown_html = true;
                block
            }));
        builder
            .styles
            .extend(fragment.style_spans().iter().cloned().map(|mut span| {
                span.range = span.range.start + output_start..span.range.end + output_start;
                span
            }));
        builder.inline_images.extend(
            fragment
                .inline_images_for_region(&(0..fragment.text_len()))
                .into_iter()
                .map(|mut image| {
                    image.range = image.range.start + output_start..image.range.end + output_start;
                    image
                }),
        );
        for mut span in fragment.provenance() {
            span.formatted = span.formatted.start + output_start..span.formatted.end + output_start;
            builder.push_provenance(span);
        }
        for index in 0..fragment.hard_line_count().saturating_sub(1) {
            hard_breaks.push(output_start + fragment.hard_line_range(index).unwrap().end);
        }
    }
    if !pre_ending {
        if let Some(ending) = normalized.endings.get(line_index) {
            hard_breaks.push(builder.output.len());
            builder.emit_unit_at(ending.normalized.start);
        }
    }
    // A still-open pre scope owns the final ending and its empty
    // trailing line; the fragment already supplied that paragraph.
    if pre_ending {
        input_lines.len()
    } else {
        line_index + 1
    }
}

/// Project an indented code block and return the input row after it.
fn project_indented_code(
    builder: &mut MarkdownBuilder<'_>,
    hard_breaks: &mut Vec<usize>,
    row: &RowContext<'_>,
    code: &super::super::markdown_indented_code::CodeBlock,
    mut line_index: usize,
) -> usize {
    let RowContext {
        normalized,
        input_lines,
        output_start,
        quote_depth,
        context,
        source_content_end,
        ..
    } = *row;
    let first = line_index;
    while line_index < input_lines.len() {
        let row = &input_lines[line_index];
        let at = builder
            .unit_at(row.start)
            .map_or(source_content_end, |unit| unit.source.start);
        if at > code.source.end {
            break;
        }
        let owner = &code.lines[(line_index - first).min(code.lines.len() - 1)];
        let content = normalized
            .unit_at_or_after_source(owner.content_start)
            .map_or(row.end, |unit| unit.normalized.start)
            .min(row.end);
        let output = builder.output.len();
        if owner.padding > 0 {
            let index =
                normalized.unit_partition_point(|unit| unit.source.start < owner.content_start);
            if let Some(unit) = index
                .checked_sub(1)
                .and_then(|index| normalized.unit(index))
            {
                builder.output.push_str(&" ".repeat(owner.padding));
                builder.push_provenance(ProvenanceSpan {
                    formatted: output..builder.output.len(),
                    source: unit.source.clone(),
                });
            }
        }
        builder.emit_range(content, row.end);
        if output == builder.output.len() {
            builder.push_provenance(ProvenanceSpan {
                formatted: output..output,
                source: owner.content_start..owner.content_start,
            });
        }
        builder.push_semantic_style(output, SemanticInlineStyle::Code);
        line_index += 1;
        if line_index - first >= code.lines.len() {
            break;
        }
        if let Some(ending) = normalized.endings.get(line_index - 1) {
            hard_breaks.push(builder.output.len());
            builder.emit_unit_at(ending.normalized.start);
        }
    }
    builder.blocks.push(Block::new(
        0,
        output_start..builder.output.len(),
        markdown_presented_kind(
            context.map_or(BlockKind::Paragraph, |context| context.kind.clone()),
        ),
        StyleId::CODE_BLOCK.into(),
        None,
    ));
    if let Some(block) = builder.blocks.last_mut() {
        block.kind = row.presented_kind(block.kind.clone());
        block.quote_depth = quote_depth;
        block.code_language_label = true;
    }
    if let Some(ending) = normalized.endings.get(line_index - 1) {
        hard_breaks.push(builder.output.len());
        builder.emit_unit_at(ending.normalized.start);
    }
    line_index
}

/// Project a fenced code block or front matter and return the input row
/// after its closing fence.
fn project_fenced_code(
    builder: &mut MarkdownBuilder<'_>,
    hard_breaks: &mut Vec<usize>,
    row: &RowContext<'_>,
    fence: &super::super::markdown_syntax::CodeSyntax,
    front_matter: Option<&super::super::markdown_front_matter::FrontMatter>,
    (delimiter, length): (u8, usize),
    fence_start: usize,
    line_index: usize,
) -> usize {
    let RowContext {
        normalized,
        input_lines,
        line,
        output_start,
        quote_depth,
        context,
        source_content_end,
        ..
    } = *row;
    let mut closing = line_index + 1;
    let mut closed = false;
    while closing < input_lines.len() {
        let source = builder
            .unit_at(input_lines[closing].start)
            .map_or(source_content_end, |unit| unit.source.start);
        // The parser's half-open range omits the editable empty row
        // after a terminal ending in an unclosed fence.
        let terminal_body = source == source_content_end
            && source == fence.range.end
            && input_lines[closing].is_empty();
        if source >= fence.range.end && !terminal_body {
            break;
        }
        let raw = &normalized.text[input_lines[closing].clone()];
        if front_matter.map_or_else(
            || super::super::markdown_syntax::fence_close(raw, delimiter, length),
            |front| source == front.body.end,
        ) {
            closed = true;
            break;
        }
        closing += 1;
    }
    let language = if front_matter.is_some() {
        Some("yaml".to_owned())
    } else {
        normalized.text[fence_start..line.end].trim_start_matches([' ', '\t'])[length..]
            .split_whitespace()
            .next()
            .filter(|value| !value.is_empty())
            .map(super::super::syntax::detection::canonical_language)
    };
    let after = (closing + usize::from(closed)).min(input_lines.len());
    let body_start = line_index + 1;
    let body_end = closing;
    if body_start < body_end {
        let indent = normalized.text[fence_start..line.end]
            .bytes()
            .take_while(|byte| *byte == b' ')
            .count();
        for (index, row) in input_lines[..body_end].iter().enumerate().skip(body_start) {
            let output_start = builder.output.len();
            let trim = normalized.text[row.clone()]
                .bytes()
                .take_while(|byte| *byte == b' ')
                .take(indent)
                .count();
            builder.emit_range(row.start + trim, row.end);
            if row.start + trim == row.end {
                // Optional fence indentation is hidden even on a
                // blank row. Its caret belongs after that prefix,
                // just as it does after a quote or list prefix.
                let at = builder
                    .unit_at(row.end)
                    .map_or(source_content_end, |unit| unit.source.start);
                builder.push_provenance(ProvenanceSpan {
                    formatted: output_start..output_start,
                    source: at..at,
                });
            }
            builder.push_semantic_style(output_start, SemanticInlineStyle::Code);
            if index + 1 < body_end {
                if let Some(ending) = normalized.endings.get(index) {
                    hard_breaks.push(builder.output.len());
                    builder.emit_unit_at(ending.normalized.start);
                }
            }
        }
        builder.blocks.push(Block::new(
            0,
            output_start..builder.output.len(),
            markdown_presented_kind(
                context.map_or(BlockKind::Paragraph, |context| context.kind.clone()),
            ),
            StyleId::CODE_BLOCK.into(),
            None,
        ));
    } else {
        let body_at = input_lines
            .get(line_index + 1)
            .map_or(line.end, |line| line.start);
        let source_at = builder
            .unit_at(body_at)
            .map_or(source_content_end, |unit| unit.source.start);
        builder.push_provenance(ProvenanceSpan {
            formatted: output_start..output_start,
            source: source_at..source_at,
        });
        builder.blocks.push(Block::new(
            0,
            output_start..output_start,
            markdown_presented_kind(
                context.map_or(BlockKind::Paragraph, |context| context.kind.clone()),
            ),
            StyleId::CODE_BLOCK.into(),
            None,
        ));
    }
    if let Some(block) = builder.blocks.last_mut() {
        block.kind = row.presented_kind(block.kind.clone());
        block.quote_depth = quote_depth;
        block.code_language = language;
        block.code_language_label = true;
        block.code_kind = if front_matter.is_some() {
            CodeBlockKind::FrontMatter
        } else {
            CodeBlockKind::Ordinary
        };
    }
    if let Some(ending) = normalized.endings.get(after - 1) {
        hard_breaks.push(builder.output.len());
        builder.emit_unit_at(ending.normalized.start);
    }
    after
}

/// The first of `items`, ordered by range, whose range ends after `at`.
fn first_ending_after<T>(
    items: &[T],
    at: usize,
    range: impl Fn(&T) -> &Range<usize>,
) -> Option<&T> {
    items.get(items.partition_point(|item| range(item).end <= at))
}

pub(in crate::document) fn markdown_fence(line: &str) -> Option<(u8, usize)> {
    let indent = line.bytes().take_while(|c| *c == b' ').count();
    if indent > 3 {
        return None;
    }
    let tail = &line[indent..];
    let delimiter = *tail.as_bytes().first()?;
    if !matches!(delimiter, b'`' | b'~') {
        return None;
    }
    let length = tail.bytes().take_while(|c| *c == delimiter).count();
    (length >= 3 && (delimiter != b'`' || !tail[length..].contains('`')))
        .then_some((delimiter, length))
}

pub(crate) fn markdown_block_prefix(text: &str, start: usize, end: usize) -> (usize, BlockKind) {
    let line = &text.as_bytes()[start..end];
    let hashes = line.iter().take_while(|byte| **byte == b'#').count();
    if (1..=6).contains(&hashes) && line.get(hashes) == Some(&b' ') {
        (start + hashes + 1, BlockKind::Heading(hashes as u8))
    } else {
        let indent = line.iter().take_while(|byte| **byte == b' ').count();
        let body = &line[indent..];
        let level = u8::try_from(indent / 2).unwrap_or(u8::MAX);
        if matches!(body.first(), Some(b'-' | b'+' | b'*')) && body.get(1) == Some(&b' ') {
            return (
                start + indent + 2,
                BlockKind::ListItem {
                    ordered: false,
                    ordinal: 1,
                    level,
                    container_start: false,
                    item_start: true,
                    marker_is_decoration: false,
                },
            );
        }
        let digits = body.iter().take_while(|byte| byte.is_ascii_digit()).count();
        if digits > 0
            && matches!(body.get(digits), Some(b'.' | b')'))
            && body.get(digits + 1) == Some(&b' ')
        {
            if let Ok(ordinal) = text[start + indent..start + indent + digits].parse() {
                return (
                    start + indent + digits + 2,
                    BlockKind::ListItem {
                        ordered: true,
                        ordinal,
                        level,
                        container_start: false,
                        item_start: true,
                        marker_is_decoration: false,
                    },
                );
            }
        }
        (start, BlockKind::Paragraph)
    }
}

pub(super) struct MarkdownBuilder<'a> {
    pub(super) in_table: bool,
    pub(super) html_stack: Vec<(String, usize, StyleApplication, Option<usize>)>,
    pub(super) html_raw_text: Option<String>,
    /// GFM recognizes no extended autolink inside a link's text.
    link_label_depth: usize,
    inline_syntax: std::collections::BTreeMap<usize, super::super::markdown_syntax::Inline>,
    pub(super) block_context: MarkdownBlockContext<'a>,
    pub(super) source_syntax: &'a super::super::markdown_syntax::Blocks,
    pub(super) source_text: &'a str,
    pub(super) input: &'a NormalizedText,
    emission: super::super::line_endings::Units<'a>,
    pub(super) output: String,
    pub(super) inline_hard_breaks: Vec<usize>,
    pub(super) inline_rules: Vec<usize>,
    pub(super) inline_paragraph_start: usize,
    pub(super) first_inline_source: Option<usize>,
    pub(super) inline_pairs: Vec<InlinePair>,
    pub(super) tag_openings: Vec<(String, Range<usize>, usize)>,
    pub(super) blocks: Vec<Block>,
    pub(super) styles: Vec<StyleSpan>,
    pub(super) inline_images: Vec<InlineImage>,
    pub(super) inline_references: Vec<InlineReference>,
    pub(super) provenance: provenance_runs::RunBuilder,
    decoding_diagnostics: Vec<DecodingDiagnostic>,
    encoding: super::super::Encoding,
    pub(super) revision: Revision,
}

impl<'a> MarkdownBuilder<'a> {
    fn new(
        input: &'a NormalizedText,
        revision: Revision,
        source_syntax: &'a super::super::markdown_syntax::Blocks,
        block_context: MarkdownBlockContext<'a>,
    ) -> Self {
        Self {
            in_table: false,
            html_stack: Vec::new(),
            html_raw_text: None,
            link_label_depth: 0,
            inline_syntax: Default::default(),
            block_context,
            source_syntax,
            source_text: &input.text,
            input,
            emission: input.units(),
            output: String::new(),
            inline_hard_breaks: Vec::new(),
            inline_rules: Vec::new(),
            inline_paragraph_start: 0,
            first_inline_source: None,
            inline_pairs: Vec::new(),
            tag_openings: Vec::new(),
            blocks: Vec::new(),
            styles: Vec::new(),
            inline_images: Vec::new(),
            inline_references: Vec::new(),
            provenance: Default::default(),
            decoding_diagnostics: Vec::new(),
            encoding: input.encoding,
            revision,
        }
    }

    pub(super) fn parse_inline(&mut self, start: usize, end: usize) {
        self.html_raw_text = None;
        self.first_inline_source = None;
        self.inline_pairs.clear();
        self.tag_openings.clear();
        self.inline_paragraph_start = self.output.len();
        // Without a grammar opener, an escape, an entity, a code span
        // or an extended autolink, only source mapping remains. Keep
        // emitting logical units for folded breaks and decoding errors.
        let body = &self.source_text[start..end];
        if !body.bytes().any(|byte| {
            matches!(
                byte,
                b'*' | b'_' | b'~' | b'[' | b'<' | b'\\' | b'&' | b'`' | b'@' | b':'
            )
        }) && !body.contains("www.")
        {
            self.inline_syntax.clear();
            self.emit_range(start, end);
            return;
        }
        self.inline_syntax = super::super::markdown_syntax::inlines(
            self.source_text,
            start..end,
            self.block_context.definitions,
        );
        let first_style = self.styles.len();
        let first_rule = self.inline_rules.len();
        self.parse_inline_depth(start, end, 0);
        // A terminal rule owns its empty paragraph without manufacturing a
        // following empty paragraph or an implicit final newline.
        if self.inline_rules.len() > first_rule
            && self
                .inline_rules
                .last()
                .is_some_and(|rule| *rule + 1 == self.output.len())
        {
            self.output.pop();
            self.inline_hard_breaks.pop();
            self.provenance.pop();
            let end = self.output.len();
            for span in &mut self.styles[first_style..] {
                span.range.start = span.range.start.min(end);
                span.range.end = span.range.end.min(end);
            }
            for (_, start, _, _) in &mut self.html_stack {
                *start = (*start).min(end);
            }
        }
        let entries: Vec<_> = std::mem::take(&mut self.html_stack);
        for (_, start, application, slot) in entries {
            self.finish_html_scope(start, self.output.len(), application, slot);
        }
    }

    pub(super) fn install_inline_syntax(
        &mut self,
        block: &mut Block,
        body: usize,
        empty_start: Option<usize>,
        heading_prefix: usize,
    ) {
        let output_start = block.range.start;
        let leading = self
            .first_inline_source
            .unwrap_or(body)
            .saturating_sub(body);
        if empty_start.is_some()
            || leading != 0
            || heading_prefix != 0
            || !self.inline_pairs.is_empty()
        {
            let mut pairs = std::mem::take(&mut self.inline_pairs);
            pairs.sort_unstable_by_key(|pair| pair.opening.start);
            let mut max_end = 0;
            pairs.retain_mut(|pair| {
                if pair.opening.start < body || pair.text.start < output_start {
                    return false;
                }
                pair.text = pair.text.start - output_start..pair.text.end - output_start;
                pair.opening = pair.opening.start - body..pair.opening.end - body;
                pair.closing = pair.closing.start - body..pair.closing.end - body;
                max_end = max_end.max(pair.text.end);
                pair.max_end = max_end;
                true
            });
            pairs.shrink_to_fit();
            block.syntax = Some(Arc::new(ParagraphSyntax {
                leading,
                empty_start,
                heading_prefix,
                pairs,
            }));
        }
    }

    pub(super) fn record_pair(
        &mut self,
        start: usize,
        opening: Range<usize>,
        closing: Range<usize>,
    ) {
        if start >= self.output.len() || opening.end > closing.start {
            return;
        }
        self.inline_pairs.push(InlinePair {
            text: start..self.output.len(),
            opening,
            closing,
            max_end: 0,
        });
    }

    fn parse_inline_depth(&mut self, start: usize, end: usize, depth: usize) {
        if depth >= 64 {
            self.emit_range_with_escapes(start, end);
            return;
        }
        // A pipe cell has its own inline input. Its opening pipe must not
        // disqualify an address just because the cell has no padding.
        let origin = if self.in_table && depth == 0 {
            start
        } else {
            0
        };
        let mut at = start;
        while at < end {
            if self.in_table && self.source_text[at..].starts_with('\\') {
                let slashes = self.source_text.as_bytes()[at..end]
                    .iter()
                    .take_while(|byte| **byte == b'\\')
                    .count();
                let pipe = at + slashes;
                if pipe < end && self.source_text.as_bytes()[pipe] == b'|' {
                    // Table grammar removes the final pipe escape first.
                    // Ordinary inline parsing pairs the remaining slashes;
                    // an odd remainder also escapes the literal pipe.
                    let pairs = (slashes - 1) / 2;
                    for pair in 0..pairs {
                        self.emit_escaped(at + pair * 2, at + pair * 2 + 1);
                    }
                    self.emit_escaped(at + pairs * 2, pipe);
                    at = pipe + 1;
                    continue;
                }
            }
            if self.source_text[at..].starts_with('\\') {
                if let Some(next) = self.next_boundary(at) {
                    if next < end {
                        let escaped = self.source_text[next..].chars().next().unwrap();
                        if escaped.is_ascii_punctuation() {
                            self.emit_escaped(at, next);
                            at = next + escaped.len_utf8();
                            continue;
                        }
                    }
                }
            }

            if let Some(inline) = self
                .inline_syntax
                .get(&at)
                .filter(|inline| {
                    if inline.range.end > end {
                        return false;
                    }
                    if matches!(inline.kind, super::super::markdown_syntax::InlineKind::Link) {
                        // Prose folding can turn an invalid destination newline
                        // into a legal space. Only original grammar intervals can
                        // authorize a link in the disposable cooked projection.
                        let first = self.unit_at(inline.range.start).unwrap().source.start;
                        let last = self.unit_at(inline.range.end - 1).unwrap().source.end;
                        return self.source_syntax.recognizes_inline_link(&(first..last));
                    }
                    true
                })
                .cloned()
            {
                let next = inline.range.end;
                self.emit_inline_construct(at, inline, depth);
                at = next;
                continue;
            }

            if let Some((length, character)) =
                markdown_inline_character_reference(&self.source_text[at..end])
            {
                if let (Some(first), Some(last)) = (self.unit_at(at), self.unit_at(at + length - 1))
                {
                    let source = first.source.start..last.source.end;
                    let output_start = self.output.len();
                    self.output.push_str(&character);
                    self.push_provenance(ProvenanceSpan {
                        formatted: output_start..self.output.len(),
                        source,
                    });
                    at += length;
                    continue;
                }
            }
            if let Some(length) = markdown_inline_break_length(&self.source_text[at..end]) {
                if let (Some(first), Some(last)) = (self.unit_at(at), self.unit_at(at + length - 1))
                {
                    let source = first.source.start..last.source.end;
                    let output_start = self.output.len();
                    self.inline_hard_breaks.push(output_start);
                    self.output.push('\n');
                    self.push_provenance(ProvenanceSpan {
                        formatted: output_start..self.output.len(),
                        source,
                    });
                    at += length;
                    continue;
                }
            }

            if self.source_text[at..].starts_with('`') {
                let length = self.source_text.as_bytes()[at..end]
                    .iter()
                    .take_while(|byte| **byte == b'`')
                    .count();
                let mut probe = at + length;
                let mut close = None;
                while probe < end {
                    if self.source_text.as_bytes()[probe] == b'`' {
                        let run = self.source_text.as_bytes()[probe..end]
                            .iter()
                            .take_while(|byte| **byte == b'`')
                            .count();
                        if run == length {
                            close = Some(probe);
                            break;
                        }
                        probe += run;
                    } else {
                        probe += self.source_text[probe..].chars().next().unwrap().len_utf8();
                    }
                }
                if let Some(close) = close {
                    self.emit_code_span(at, length, close);
                    at = close + length;
                    continue;
                }
                self.emit_range(at, at + length);
                at += length;
                continue;
            }

            if let Some((finish, _)) = (self.link_label_depth == 0)
                .then(|| {
                    super::super::markdown_syntax::autolink(
                        &self.source_text[origin..],
                        at - origin,
                        end - origin,
                    )
                })
                .flatten()
            {
                let finish = origin + finish;
                let output = self.output.len();
                self.emit_range(at, finish);
                self.styles.push(StyleSpan {
                    range: output..self.output.len(),
                    application: StyleApplication::Automatic("Link".into()),
                });
                at = finish;
                continue;
            }

            at = self.emit_unit_at(at).unwrap_or(end);
        }
    }

    /// Emit one recognized inline construct (image, reference, link,
    /// emphasis or inline HTML) that starts at `at`.
    fn emit_inline_construct(
        &mut self,
        at: usize,
        inline: super::super::markdown_syntax::Inline,
        depth: usize,
    ) {
        use super::super::markdown_syntax::InlineKind;
        let output = self.output.len();
        let paired = matches!(
            inline.kind,
            InlineKind::Strong
                | InlineKind::Emphasis
                | InlineKind::Strike
                | InlineKind::Link
                | InlineKind::Reference { .. }
        );
        match inline.kind {
            InlineKind::Image {
                destination,
                text,
                title,
                inline: is_inline,
            } => {
                let source = self.unit_at(at).unwrap().source.start
                    ..self.unit_at(inline.range.end - 1).unwrap().source.end;
                self.output.push('\u{fffc}');
                self.push_provenance(ProvenanceSpan {
                    formatted: output..self.output.len(),
                    source: source.clone(),
                });
                self.inline_images.push(InlineImage {
                    range: output..self.output.len(),
                    text,
                    destination,
                    title,
                    source,
                    inline: is_inline,
                    width: None,
                    height: None,
                    html: false,
                });
            }
            InlineKind::Reference {
                name,
                destination,
                title,
            } => {
                let source = self.unit_at(at).unwrap().source.start
                    ..self.unit_at(inline.range.end - 1).unwrap().source.end;
                // The closing bracket is a scalar boundary even when the
                // label ends in multibyte text (or the label is empty).
                let label_source = self.unit_at(inline.inner.start).unwrap().source.start
                    ..self.unit_at(inline.inner.end).unwrap().source.start;
                self.link_label_depth += 1;
                self.parse_inline_depth(inline.inner.start, inline.inner.end, depth + 1);
                self.link_label_depth -= 1;
                let range = output..self.output.len();
                if !range.is_empty() {
                    self.styles.push(StyleSpan {
                        range: range.clone(),
                        application: StyleApplication::Automatic("Link".into()),
                    });
                    self.styles.push(StyleSpan {
                        range: range.clone(),
                        application: StyleApplication::Automatic("Markdown reference".into()),
                    });
                }
                self.inline_references.push(InlineReference {
                    range,
                    source,
                    label_source,
                    name,
                    destination,
                    title,
                });
            }
            InlineKind::Autolink => {
                self.emit_range(inline.inner.start, inline.inner.end);
                self.styles.push(StyleSpan {
                    range: output..self.output.len(),
                    application: StyleApplication::Automatic("Link".into()),
                });
            }
            InlineKind::Link => {
                self.link_label_depth += 1;
                self.parse_inline_depth(inline.inner.start, inline.inner.end, depth + 1);
                self.link_label_depth -= 1;
                if output < self.output.len() {
                    self.styles.push(StyleSpan {
                        range: output..self.output.len(),
                        application: StyleApplication::Automatic("Link".into()),
                    });
                }
            }
            InlineKind::Emphasis | InlineKind::Strong | InlineKind::Strike => {
                self.parse_inline_depth(inline.inner.start, inline.inner.end, depth + 1);
                match inline.kind {
                    InlineKind::Emphasis => {
                        self.push_semantic_style(output, SemanticInlineStyle::Emphasis)
                    }
                    InlineKind::Strong => {
                        self.push_semantic_style(output, SemanticInlineStyle::Strong)
                    }
                    _ => self.styles.push(StyleSpan {
                        range: output..self.output.len(),
                        application: StyleApplication::direct(CharacterProperties {
                            strikethrough: Some(true),
                            ..Default::default()
                        }),
                    }),
                }
            }
            InlineKind::Html
                if markdown_inline_break_length(&self.source_text[inline.range.clone()])
                    .is_some() =>
            {
                let first = self.unit_at(at).unwrap().source.start;
                let last = self.unit_at(inline.range.end - 1).unwrap().source.end;
                self.inline_hard_breaks.push(output);
                self.output.push('\n');
                self.push_provenance(ProvenanceSpan {
                    formatted: output..self.output.len(),
                    source: first..last,
                });
            }
            InlineKind::Html => {
                // Comments remain editable, visible source by product policy.
                if self.source_text[inline.range.clone()].starts_with("<!--") {
                    self.emit_range(at, inline.range.end);
                    // A newline inside a visible inline comment is
                    // literal comment content and a hard line, just as
                    // in a comment recognized as an HTML block.
                    let first = self
                        .input
                        .endings
                        .partition_point(|ending| ending.normalized.end <= at);
                    self.inline_hard_breaks.extend(
                        self.input.endings[first..]
                            .iter()
                            .take_while(|ending| ending.normalized.start < inline.range.end)
                            .map(|ending| output + ending.normalized.start - at),
                    );
                    self.styles.push(StyleSpan {
                        range: output..self.output.len(),
                        application: StyleApplication::Automatic("Comment".into()),
                    });
                } else {
                    self.html_tag(inline.range.clone());
                }
            }
        }
        if paired {
            if let (Some(opening), Some(closing)) = (
                self.input
                    .source_hull(&(inline.range.start..inline.inner.start)),
                self.input
                    .source_hull(&(inline.inner.end..inline.range.end)),
            ) {
                self.record_pair(output, opening, closing);
            }
        }
    }

    /// Emit a code span whose `length`-backtick delimiters start at `at` and
    /// `close`.
    fn emit_code_span(&mut self, at: usize, length: usize, close: usize) {
        let output_start = self.output.len();
        let mut body = at + length..close;
        let text = &self.source_text[body.clone()];
        if text.starts_with(' ') && text.ends_with(' ') && text.bytes().any(|byte| byte != b' ') {
            body.start += 1;
            body.end -= 1;
        }
        if self.in_table {
            let mut point = body.start;
            while point < body.end {
                if self.source_text[point..body.end].starts_with("\\|") {
                    self.emit_escaped(point, point + 1);
                    point += 2;
                } else {
                    point = self.emit_unit_at(point).unwrap_or(body.end);
                }
            }
        } else {
            self.emit_range(body.start, body.end);
        }

        self.push_semantic_style(output_start, SemanticInlineStyle::Code);
        if output_start < self.output.len() {
            self.styles.push(StyleSpan {
                range: output_start..self.output.len(),
                application: StyleApplication::Named("Code".into()),
            });
        }
        if let (Some(opening), Some(closing)) = (
            self.input.source_hull(&(at..at + length)),
            self.input.source_hull(&(close..close + length)),
        ) {
            self.record_pair(output_start, opening, closing);
        }
    }

    fn emit_range_with_escapes(&mut self, start: usize, end: usize) {
        let mut at = start;
        while at < end {
            if self.source_text[at..].starts_with('\\') {
                if let Some(next) = self.next_boundary(at) {
                    if next < end {
                        let escaped = self.source_text[next..].chars().next().unwrap();
                        if escaped.is_ascii_punctuation() {
                            self.emit_escaped(at, next);
                            at = next + escaped.len_utf8();
                            continue;
                        }
                    }
                }
            }
            at = self.emit_unit_at(at).unwrap_or(end);
        }
    }

    pub(super) fn emit_range(&mut self, start: usize, end: usize) {
        let mut at = start;
        while at < end {
            at = self.emit_unit_at(at).unwrap_or(end);
        }
    }

    fn emit_escaped(&mut self, slash: usize, escaped: usize) {
        let Some(slash_source_start) = self.unit_at(slash).map(|unit| unit.source.start) else {
            return;
        };
        let Some((normalized, source_end)) = self
            .unit_at(escaped)
            .map(|unit| (unit.normalized.clone(), unit.source.end))
        else {
            return;
        };
        let output_start = self.output.len();
        self.output.push_str(&self.source_text[normalized]);
        self.push_provenance(ProvenanceSpan {
            formatted: output_start..self.output.len(),
            source: slash_source_start..source_end,
        });
    }

    fn emit_unit_at(&mut self, at: usize) -> Option<usize> {
        let LogicalUnit {
            normalized,
            source,
            decoding_diagnostic,
        } = self.emission.next_at(at)?;
        let next = normalized.end;
        let output_start = self.output.len();
        self.output.push_str(&self.source_text[normalized]);
        let formatted = output_start..self.output.len();
        self.push_provenance(ProvenanceSpan {
            formatted: formatted.clone(),
            source: source.clone(),
        });
        if let Some(kind) = decoding_diagnostic {
            self.decoding_diagnostics.push(DecodingDiagnostic {
                revision: self.revision,
                encoding: self.encoding,
                kind,
                source_range: source,
                formatted_range: formatted,
            });
        }
        Some(next)
    }

    fn push_semantic_style(&mut self, output_start: usize, style: SemanticInlineStyle) {
        if output_start != self.output.len() {
            self.styles.push(StyleSpan {
                range: output_start..self.output.len(),
                application: StyleApplication::Semantic(style),
            });
        }
    }

    pub(super) fn push_provenance(&mut self, span: ProvenanceSpan) {
        if self.first_inline_source.is_none() && !span.formatted.is_empty() {
            self.first_inline_source = Some(span.source.start);
        }
        self.provenance.push(span, &self.output);
    }

    pub(super) fn unit_at(&self, normalized: usize) -> Option<LogicalUnit> {
        self.input.unit_starting_at(normalized)
    }

    fn next_boundary(&self, normalized: usize) -> Option<usize> {
        self.unit_at(normalized).map(|unit| unit.normalized.end)
    }
}

/// The native inline HTML spelling for a hard break. Escapes and code spans
/// are consumed before their contents reach this recognizer; attributes and
/// other HTML remain literal source content in this Markdown adapter.
pub(in crate::document) fn markdown_inline_break_length(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    if !bytes.get(..3)?.eq_ignore_ascii_case(b"<br") {
        return None;
    }
    let mut at = 3;
    while matches!(bytes.get(at), Some(b' ' | b'\t')) {
        at += 1;
    }
    if bytes.get(at) == Some(&b'/') {
        at += 1;
        while matches!(bytes.get(at), Some(b' ' | b'\t')) {
            at += 1;
        }
    }
    if bytes.get(at) == Some(&b'>') {
        return Some(at + 1);
    }
    if !matches!(bytes.get(3), Some(b' ' | b'\t' | b'\n' | b'\r')) {
        return None;
    }
    let tokens = super::super::html::tokenize(text);
    tokens.first().and_then(|token| match &token.kind {
        super::super::html::TokenKind::Tag(tag) if tag.name == "br" && !tag.end => {
            Some(token.range.end)
        }
        _ => None,
    })
}

/// Markdown references require the semicolon (unlike HTML text recovery).
fn markdown_inline_character_reference(text: &str) -> Option<(usize, String)> {
    super::super::html::markdown_reference(text).map(|(value, length)| (length, value))
}

pub(crate) fn escape_markdown_insert(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for ch in text.chars() {
        if matches!(
            ch,
            '\\' | '*' | '_' | '`' | '#' | '>' | '~' | '[' | ']' | '<' | '&'
        ) {
            escaped.push('\\');
        }
        escaped.push(ch);
    }
    escaped
}

/// Markdown prose and link destinations can represent an otherwise
/// unencodable scalar with a character reference. Code spans, code blocks and
/// source-visible text must not use this: references are literal there.
pub(crate) fn markdown_character_references(
    text: &str,
    encoding: super::super::Encoding,
) -> String {
    if encoding != super::super::Encoding::Latin1 {
        return text.to_owned();
    }
    let mut escaped = String::with_capacity(text.len());
    for ch in text.chars() {
        if !encoding.can_encode(ch) {
            escaped.push_str(&format!("&#x{:X};", ch as u32));
        } else {
            escaped.push(ch);
        }
    }
    escaped
}

pub(crate) fn escape_markdown_insert_in_encoding(
    text: &str,
    encoding: super::super::Encoding,
) -> String {
    markdown_character_references(&escape_markdown_insert(text), encoding)
}

/// Escape prose that follows `prefix` on its physical line (see
/// `autolink_literal_ranges`). Text inside an extended autolink stays
/// literal, since an escape there would become part of the link.
pub(crate) fn escape_markdown_prose_in_encoding(
    prefix: Option<&str>,
    text: &str,
    encoding: super::super::Encoding,
) -> String {
    let mut escaped = String::with_capacity(text.len());
    let mut at = 0;
    let literals = super::super::markdown_syntax::autolink_literal_ranges(prefix, text);
    // When a reference is typed in pieces, its '&' may already be literal
    // source. Protect the new semicolon if it would decode that prose.
    if text.starts_with(';') && !literals.first().is_some_and(|range| range.start == 0) {
        if let Some((_, name)) = prefix.and_then(|word| word.rsplit_once('&')) {
            if name.len() <= 32
                && !name.contains(';')
                && super::super::html::markdown_reference(&format!("&{name};")).is_some()
            {
                escaped.push('\\');
            }
        }
    }
    for literal in literals {
        escaped.push_str(&escape_markdown_insert_in_encoding(
            &text[at..literal.start],
            encoding,
        ));
        let address = &text[literal.clone()];
        if encoding == super::super::Encoding::Latin1 && !address.is_ascii() {
            escaped.push_str(&markdown_character_references(address, encoding));
        } else {
            escaped.push_str(address);
        }
        at = literal.end;
    }
    escaped.push_str(&escape_markdown_insert_in_encoding(&text[at..], encoding));
    escaped
}
