//! Standalone presentation export. The source adapters remain the persistence
//! authority; exporting resolves the same cascade as layout without editing it.
use super::{
    syntax::{service::SyntaxService, SyntaxInputSnapshot},
    BlockKind, BlockProperties, CharacterProperties, ContainerKind, Document, DocumentError,
    Encoding, FileFormat, FontSize, Format, FormattedDocument, WritingDirection,
};
use crate::layout::{
    BlockBoxStyle, ContainerLayoutStyle, DocumentLayoutStyles, DocumentStyleError,
    ParagraphLayoutStyle, ResolvedTextPaint, ResolvedTextStyle, TextDirection,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Range,
    sync::Arc,
};

#[derive(Debug)]
pub enum HtmlExportError {
    Document(DocumentError),
    Style(DocumentStyleError),
}
impl From<DocumentError> for HtmlExportError {
    fn from(value: DocumentError) -> Self {
        Self::Document(value)
    }
}
impl From<DocumentStyleError> for HtmlExportError {
    fn from(value: DocumentStyleError) -> Self {
        Self::Style(value)
    }
}

/// Immutable presentation capture. Rendering may wait for syntax workers and
/// therefore belongs outside the coordinator lease. No layout provider is used.
pub struct HtmlExport {
    projection: FormattedDocument,
    format: Format,
    source: Option<(super::source::SourceSnapshot, Encoding, FileFormat)>,
    syntax: Option<(SyntaxService, SyntaxInputSnapshot)>,
    tabstop: u32,
}
impl Document {
    pub fn prepare_html_export(&self) -> HtmlExport {
        HtmlExport {
            projection: self.projection().clone(),
            format: self.format(),
            source: self.format().is_markdown().then(|| {
                (
                    self.state().source.clone(),
                    self.encoding(),
                    self.file_format(),
                )
            }),
            syntax: None,
            tabstop: super::IndentationOptions::default().tabstop,
        }
    }
}
impl HtmlExport {
    pub(crate) fn with_tabstop(mut self, tabstop: u32) -> Self {
        self.tabstop = tabstop.max(1);
        self
    }
    pub(crate) fn with_syntax(
        mut self,
        service: SyntaxService,
        input: SyntaxInputSnapshot,
    ) -> Self {
        self.syntax = Some((service, input));
        self
    }

    pub fn render(mut self) -> Result<Vec<u8>, HtmlExportError> {
        let mut links = Vec::new();
        if let Some((source, encoding, endings)) = &self.source {
            let bytes = source.bytes();
            let decoded = encoding.decode(&bytes)?;
            let input = super::line_endings::normalize(&decoded, *endings);
            links = export_links(&self.projection, &input);
        }
        if let Some((service, input)) = self.syntax.take() {
            let sheet = Arc::new(self.projection.style_sheet().clone());
            let runs = service.export_runs(input);
            self.projection.install_code_styles(sheet, &runs);
        }
        render_projection(
            &self.projection,
            self.format.is_literal(),
            &links,
            self.tabstop,
        )
        .map(String::into_bytes)
        .map_err(Into::into)
    }
}

fn escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}
fn attribute(css: &str) -> String {
    format!(" style=\"{}\"", escape(css))
}

#[derive(Default)]
struct CssClasses {
    by_css: BTreeMap<String, usize>,
}
impl CssClasses {
    fn intern(&mut self, css: String) -> usize {
        let next = self.by_css.len();
        *self.by_css.entry(css).or_insert(next)
    }
    fn stylesheet(&self) -> String {
        let mut output = String::new();
        for (css, index) in &self.by_css {
            // Style elements are HTML raw text: CSS string quoting alone cannot
            // protect a family name containing </style>. CSS escapes preserve
            // the exact name without introducing an HTML tag boundary.
            let css = css.replace('<', "\\3c ").replace('>', "\\3e ");
            output.push_str(&format!(".c{index}{{{css}}}\n"));
        }
        output
    }
}

struct ExportLink {
    range: Range<usize>,
    destination: String,
}

fn safe_destination(destination: &str) -> bool {
    if destination.chars().any(char::is_control) {
        return false;
    }
    let prefix = destination.split(['/', '?', '#']).next().unwrap_or("");
    match prefix.split_once(':') {
        None => true, // Relative files and document fragments remain usable.
        Some((scheme, _)) => matches!(
            scheme.to_ascii_lowercase().as_str(),
            "http" | "https" | "file" | "mailto"
        ),
    }
}

/// Use the adapters' link recognition and authoritative Link spans. Source
/// provenance provides the label pieces. Code never calls this path.
fn export_links(
    document: &FormattedDocument,
    input: &super::line_endings::NormalizedText,
) -> Vec<ExportLink> {
    use super::links::InlineLink;
    use pulldown_cmark::{Event, LinkType, Parser, Tag};
    let spans = document
        .style_spans()
        .iter()
        .filter(|span| span.application == super::StyleApplication::Automatic("Link".into()))
        .collect::<Vec<_>>();
    if spans.is_empty() {
        return Vec::new();
    }
    let mut candidates = super::links::markdown_links_in(&input.text, 0..input.text.len());
    candidates.extend(super::links::html_links(&input.text));
    for (event, range) in Parser::new(&input.text).into_offset_iter() {
        if let Event::Start(Tag::Link {
            link_type: link_type @ (LinkType::Autolink | LinkType::Email),
            dest_url,
            ..
        }) = event
        {
            let email = link_type == LinkType::Email;
            candidates.push(InlineLink {
                destination_range: None,
                label: range.clone(),
                range,
                destination: if email {
                    format!("mailto:{dest_url}")
                } else {
                    dest_url.into_string()
                },
            });
        }
    }
    let normalized_at = |source: usize| {
        input
            .unit(input.unit_partition_point(|unit| unit.source.end <= source))
            .map(|unit| unit.normalized.start)
    };
    candidates.sort_by_key(|link| (link.label.start, std::cmp::Reverse(link.label.end)));
    let authored_at = |at| {
        let end = candidates.partition_point(|link| link.label.start <= at);
        candidates[..end]
            .last()
            .filter(|link| link.label.contains(&at))
    };
    let mut output: Vec<ExportLink> = Vec::new();
    for span in spans {
        let pieces = document.provenance_for_region(&span.range);
        // An address in an authored label must keep the author's target.
        // A bare link instead owns its whole literal span, including any
        // punctuation that looks like Markdown inside the URL.
        let authored = pieces
            .iter()
            .find(|p| !p.source.is_empty() && !p.formatted.is_empty())
            .and_then(|p| normalized_at(p.source.start))
            .and_then(authored_at);
        if authored.is_none() {
            if let Some((_, destination)) =
                super::links::projected_bare_autolink(document, input, &span.range)
            {
                if safe_destination(&destination) {
                    output.push(ExportLink {
                        range: span.range.clone(),
                        destination,
                    });
                }
                continue;
            }
        }
        for provenance in pieces {
            if provenance.source.is_empty() || provenance.formatted.is_empty() {
                continue;
            }
            let Some(at) = normalized_at(provenance.source.start) else {
                continue;
            };
            let Some(link) = authored_at(at) else {
                continue;
            };
            if !safe_destination(&link.destination) {
                continue;
            }
            let range = provenance.formatted.start.max(span.range.start)
                ..provenance.formatted.end.min(span.range.end);
            if range.is_empty() {
                continue;
            }
            if let Some(last) = output.last_mut().filter(|last| {
                last.range.end == range.start && last.destination == link.destination
            }) {
                last.range.end = range.end;
            } else {
                output.push(ExportLink {
                    range,
                    destination: link.destination.clone(),
                });
            }
        }
    }
    output.sort_by_key(|link| link.range.start);
    output
}

/// Adapt already-resolved layout values to the existing CSS writer. No cascade
/// or format-specific style interpretation is duplicated here.
fn character(shape: &ResolvedTextStyle, paint: &ResolvedTextPaint) -> CharacterProperties {
    CharacterProperties {
        font_families: Some(shape.font_families.clone()),
        font_face: Some(shape.font_face.clone()),
        font_axes: Some(shape.font_axes.clone()),
        size: Some(FontSize::Points(shape.size)),
        weight: Some(shape.weight.round() as u16),
        slant: Some(shape.slant),
        foreground: Some(paint.foreground),
        background: paint.background,
        underline: Some(paint.underline),
        strikethrough: Some(paint.strikethrough),
        superscript: (shape.baseline_offset > 0.0).then_some(true),
        subscript: (shape.baseline_offset < 0.0).then_some(true),
        direction: Some(match shape.direction {
            TextDirection::LeftToRight => WritingDirection::LeftToRight,
            TextDirection::RightToLeft => WritingDirection::RightToLeft,
            TextDirection::Auto => WritingDirection::Natural,
        }),
        open_type_features: Some(
            shape
                .features
                .iter()
                .map(|feature| {
                    (
                        String::from_utf8_lossy(&feature.tag).into_owned(),
                        feature.value,
                    )
                })
                .collect(),
        ),
        letter_spacing: Some(shape.letter_spacing),
        language: shape.language.clone(),
        ..Default::default()
    }
}
fn box_properties(value: &BlockBoxStyle) -> BlockProperties {
    BlockProperties {
        margin_top: Some(value.margin.top),
        margin_right: Some(value.margin.right),
        margin_bottom: Some(value.margin.bottom),
        margin_left: Some(value.margin.left),
        padding_top: Some(value.padding.top),
        padding_right: Some(value.padding.right),
        padding_bottom: Some(value.padding.bottom),
        padding_left: Some(value.padding.left),
        border_top_width: Some(value.border.top),
        border_right_width: Some(value.border.right),
        border_bottom_width: Some(value.border.bottom),
        border_left_width: Some(value.border.left),
        border_top_color: value.border_colors[0],
        border_right_color: value.border_colors[1],
        border_bottom_color: value.border_colors[2],
        border_left_color: value.border_colors[3],
        background: value.background,
        leading_indent: (value.inline_start != 0.).then_some(value.inline_start),
        trailing_indent: (value.inline_end != 0.).then_some(value.inline_end),
        ..Default::default()
    }
}
fn paragraph_css(paragraph: &ParagraphLayoutStyle) -> String {
    let mut block = box_properties(&paragraph.block_box);
    block.margin_top = Some(paragraph.margin_top);
    block.margin_bottom = Some(paragraph.margin_bottom);
    block.leading_indent = (paragraph.leading_indent != 0.).then_some(paragraph.leading_indent);
    block.trailing_indent = (paragraph.trailing_indent != 0.).then_some(paragraph.trailing_indent);
    block.first_line_indent = Some(paragraph.first_line_indent);
    block.line_spacing = Some(paragraph.line_spacing);
    block.alignment = Some(paragraph.alignment);
    block.base_direction = Some(paragraph.base_direction);
    let mut text = character(&paragraph.default_shaping_style, &paragraph.marker_paint);
    text.underline = None;
    text.strikethrough = None;
    format!(
        "{}; {}",
        super::html::character_css(&text),
        super::html_styles::block_css(&block)
    )
}
fn container_tag(kind: ContainerKind) -> &'static str {
    match kind {
        ContainerKind::Quote => "blockquote",
        ContainerKind::CodeBlock => "div",
        ContainerKind::List { ordered: true } => "ol",
        ContainerKind::List { ordered: false } => "ul",
        ContainerKind::ListItem => "li",
    }
}
fn close_containers(output: &mut String, containers: &[ContainerLayoutStyle]) {
    for container in containers.iter().rev() {
        output.push_str(&format!("</{}>\n", container_tag(container.kind)));
    }
}

struct RenderContext<'a> {
    document: &'a FormattedDocument,
    text: &'a str,
    styles: &'a DocumentLayoutStyles,
    links: &'a [ExportLink],
}

fn render_projection(
    document: &FormattedDocument,
    literal: bool,
    links: &[ExportLink],
    tabstop: u32,
) -> Result<String, DocumentStyleError> {
    let styles = DocumentLayoutStyles::resolve(document)?;
    let text = document.scan_text();
    let context = RenderContext {
        document,
        text: &text,
        styles: &styles,
        links,
    };
    let mut classes = CssClasses::default();
    let mut root = character(&styles.default_shaping_style, &styles.default_paint);
    root.background = Some(styles.canvas_background);
    // Decorations propagate through descendants in CSS and cannot be reset on
    // a child. Apply them only to the fully resolved text spans.
    root.underline = None;
    root.strikethrough = None;
    let root_box = BlockProperties {
        padding_top: Some(styles.document_insets.top),
        padding_right: Some(styles.document_insets.right),
        padding_bottom: Some(styles.document_insets.bottom),
        padding_left: Some(styles.document_insets.left),
        ..Default::default()
    };
    let mut output = String::from("<!DOCTYPE html>\n<html><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"><title>Exported document</title>\n<style>\nhtml{color-scheme:light}body{margin:2rem auto;max-width:72rem;padding:0 1.5rem}main{box-sizing:border-box}p,h1,h2,h3,h4,h5,h6,pre{white-space:pre-wrap;overflow-wrap:anywhere}li::marker{color:currentColor}hr{border:0;border-top:1px solid currentColor}\n</style></head>\n");
    output = output.replace("</style>", &format!("pre{{tab-size:{tabstop}}}\n</style>"));
    output.push_str(&format!(
        "<body dir=\"auto\"{}><main{}>\n",
        attribute(&super::html::character_css(&root)),
        attribute(&super::html_styles::block_css(&root_box))
    ));
    if literal {
        let css = styles
            .paragraphs
            .first()
            .map(paragraph_css)
            .unwrap_or_default();
        output.push_str(&format!("<pre dir=\"auto\"{}><code>", attribute(&css)));
        write_runs(&mut output, &context, 0..document.text_len(), &mut classes);
        output.push_str("</code></pre>\n");
    } else {
        let numbers = super::markdown_serialization::containers::numbering(document.blocks());
        let mut previous: &[ContainerLayoutStyle] = &[];
        // A caption is projected as a paragraph before the grid. Write it
        // once in its semantic position, even if a footer moved in Preview.
        let captions: BTreeSet<_> = document
            .tables()
            .iter()
            .filter_map(|table| table.caption_range().map(|r| r.start))
            .collect();
        for (block, paragraph) in document.blocks().iter().zip(&styles.paragraphs) {
            if captions.contains(&block.range.start) {
                continue;
            }
            let table = document.table_at(block.range.start);
            if table.is_some_and(|table| block.range.start != table.range.start) {
                continue;
            }
            let path = paragraph.containers.as_ref();
            let common = previous
                .iter()
                .zip(path)
                .take_while(|(a, b)| a.id == b.id)
                .count();
            close_containers(&mut output, &previous[common..]);
            // Counted incrementally: recounting ancestors for each opened
            // container made one deeply nested paragraph quadratic.
            let mut list_ancestors = path[..common]
                .iter()
                .filter(|ancestor| matches!(ancestor.kind, ContainerKind::List { .. }))
                .count();
            for (depth, container) in path.iter().enumerate().skip(common) {
                let mut extra = String::new();
                if let ContainerKind::List { ordered: true } = container.kind {
                    let ordinal = path[depth + 1..]
                        .iter()
                        .find_map(|child| numbers.get(&child.id).map(|n| n.1))
                        .unwrap_or(1);
                    extra.push_str(&format!(" start=\"{ordinal}\""));
                }
                if container.kind == ContainerKind::ListItem {
                    if let Some((true, ordinal)) = numbers.get(&container.id) {
                        extra.push_str(&format!(" value=\"{ordinal}\""));
                    }
                }
                let alert = container
                    .style
                    .alert
                    .as_ref()
                    .filter(|_| container.kind == ContainerKind::Quote);
                if let Some(alert) = alert {
                    extra.push_str(&format!(
                        " class=\"markdown-alert markdown-alert-{}\"",
                        alert.kind.marker_name().to_ascii_lowercase()
                    ));
                }
                let mut css = super::html_styles::block_css(&box_properties(&container.style));
                if block.task_checkbox.is_some()
                    && container.kind == ContainerKind::ListItem
                    && path
                        .iter()
                        .rev()
                        .find(|owner| owner.kind == ContainerKind::ListItem)
                        .is_some_and(|owner| owner.id == container.id)
                {
                    css.push_str("list-style-type:none; ");
                }
                if let ContainerKind::List { ordered } = container.kind {
                    let level = list_ancestors.min(3) as u8;
                    list_ancestors += 1;
                    css.push_str(&format!(
                        "list-style-type:{}; ",
                        ParagraphLayoutStyle::list_marker_type(ordered, level)
                    ));
                }
                css.push_str(&super::html::character_css(&CharacterProperties {
                    foreground: Some(container.style.foreground),
                    ..Default::default()
                }));
                output.push_str(&format!(
                    "<{}{}{}>\n",
                    container_tag(container.kind),
                    extra,
                    attribute(&css)
                ));
                if let Some(alert) = alert {
                    // Shown as a Heading 4 inside the alert, as Preview draws it.
                    let css = super::html::character_css(&character(&alert.style, &alert.paint));
                    output.push_str(&format!(
                        "<p class=\"markdown-alert-title\"{}>{}</p>\n",
                        attribute(&format!("{css}; margin:0 0 0.5em")),
                        alert.kind.title()
                    ));
                }
            }
            if let Some(table) = table {
                write_table(&mut output, &context, table, &mut classes);
                previous = path;
                continue;
            }
            let heading = match block.kind {
                BlockKind::Heading(level) => Some(level),
                _ => block.style.heading_level(),
            };
            let code = block.style.is_code_block()
                || path.iter().any(|c| c.kind == ContainerKind::CodeBlock);
            let tag = if paragraph.thematic_break {
                "hr".to_owned()
            } else if code {
                "pre".to_owned()
            } else if let Some(level) = heading {
                format!("h{level}")
            } else {
                "p".to_owned()
            };
            let direction = if paragraph.base_direction == WritingDirection::Natural {
                " dir=\"auto\""
            } else {
                ""
            };
            let mut css = paragraph_css(paragraph);
            if paragraph.thematic_break && paragraph.block_box.border.top == 0. {
                css.push_str("; border-top-width:1px; border-top-style:solid");
            }
            output.push_str(&format!("<{tag}{direction}{}>", attribute(&css)));
            if !paragraph.thematic_break {
                if code {
                    output.push_str("<code>");
                }
                if let Some(checked) = block.task_checkbox {
                    output.push_str(&format!(
                        "<input type=\"checkbox\" disabled{} style=\"width:1cap;height:1cap;margin:0 .5ch 0 0;vertical-align:baseline\"> ",
                        if checked { " checked" } else { "" },
                    ));
                }
                if paragraph.text_range.is_empty() {
                    output.push_str("<br>");
                } else {
                    write_runs(
                        &mut output,
                        &context,
                        paragraph.text_range.clone(),
                        &mut classes,
                    );
                }
                if code {
                    output.push_str("</code>");
                }
                output.push_str(&format!("</{tag}>\n"));
            }
            previous = path;
        }
        close_containers(&mut output, previous);
    }
    output.push_str("</main></body></html>\n");
    Ok(output.replacen("</style>", &(classes.stylesheet() + "</style>"), 1))
}

fn write_table(
    output: &mut String,
    context: &RenderContext<'_>,
    table: &super::MarkdownTable,
    classes: &mut CssClasses,
) {
    use super::{TableAlignment, TableVerticalAlignment, TableWidth};
    let styles = context.styles;
    let html = table.html.as_ref();
    let direction = if html.is_some_and(|t| t.rtl) {
        " dir=\"rtl\""
    } else {
        ""
    };
    let placement = if html.is_some_and(|t| t.centered) {
        ";margin-inline:auto"
    } else {
        ""
    };
    output.push_str(&format!(
        "<table{direction} style=\"border-collapse:collapse{placement}\">"
    ));
    if let Some(range) = table.caption_range() {
        output.push_str("<caption>");
        write_cell_content(output, context, range, classes);
        output.push_str("</caption>\n");
    }
    if let Some(html) = html {
        for columns in &html.column_groups {
            if columns.start >= table.columns.len() {
                break;
            }
            let count = columns.end.min(table.columns.len()) - columns.start;
            output.push_str(&format!("<colgroup span=\"{count}\"></colgroup>"));
        }
    }
    let mut group: Option<(usize, &str)> = None;
    for (index, row) in table.rows.iter().enumerate() {
        let current = if let Some(r) = &row.html {
            (
                r.group,
                if r.head {
                    "thead"
                } else if r.foot {
                    "tfoot"
                } else {
                    "tbody"
                },
            )
        } else if index == 0 {
            (0, "thead")
        } else {
            (1, "tbody")
        };
        if group != Some(current) {
            if let Some((_, tag)) = group {
                output.push_str(&format!("</{tag}>"));
            }
            output.push_str(&format!("<{}>\n", current.1));
            group = Some(current);
        }
        if let Some(height) = row.html.as_ref().and_then(|r| r.height) {
            output.push_str(&format!("<tr style=\"height:{height}px\">"));
        } else {
            output.push_str("<tr>");
        }
        for (column, cell) in row.cells.iter().enumerate() {
            if html.is_some() && cell.missing {
                continue;
            }
            let meta = cell.html.as_deref();
            let tag = if table.cell_header(index, column) {
                "th"
            } else {
                "td"
            };
            let alignment = match table.cell_alignment(index, column) {
                TableAlignment::Unspecified => "start",
                TableAlignment::Left => "left",
                TableAlignment::Center => "center",
                TableAlignment::Right => "right",
            };
            let vertical = match meta.map(|c| c.vertical).unwrap_or_default() {
                TableVerticalAlignment::Top => "top",
                TableVerticalAlignment::Middle => "middle",
                TableVerticalAlignment::Bottom => "bottom",
                TableVerticalAlignment::Baseline => "baseline",
            };
            let paragraph_index = styles
                .paragraphs
                .partition_point(|p| p.text_range.start < cell.range.start);
            let mut css = styles
                .paragraphs
                .get(paragraph_index)
                .filter(|p| p.text_range.start == cell.range.start)
                .map(paragraph_css)
                .unwrap_or_default();
            let whitespace = if meta.is_some_and(|c| c.nowrap) {
                "pre"
            } else {
                "pre-wrap"
            };
            css.push_str(&format!(
                ";text-align:{alignment};vertical-align:{vertical};white-space:{whitespace}"
            ));
            if let Some(width) = meta.and_then(|cell| cell.width) {
                match width {
                    TableWidth::Pixels(value) => css.push_str(&format!(";width:{value}px")),
                    TableWidth::PercentMillionths(value) => {
                        css.push_str(&format!(";width:{}%", value as f64 / 1_000_000.))
                    }
                }
            }
            if let Some(height) = meta.and_then(|cell| cell.height) {
                css.push_str(&format!(";height:{height}px"));
            }
            output.push_str(&format!("<{tag}{}", attribute(&css)));
            if let Some(meta) = meta {
                if let Some(direction) = meta.direction {
                    let direction = match direction {
                        WritingDirection::Natural => "auto",
                        WritingDirection::LeftToRight => "ltr",
                        WritingDirection::RightToLeft => "rtl",
                    };
                    output.push_str(&format!(" dir=\"{direction}\""));
                }
                if meta.rowspan > 1 {
                    output.push_str(&format!(" rowspan=\"{}\"", meta.rowspan));
                }
                if meta.colspan > 1 {
                    output.push_str(&format!(" colspan=\"{}\"", meta.colspan));
                }
                for (name, value) in [
                    ("scope", &meta.scope),
                    ("id", &meta.id),
                    ("headers", &meta.headers),
                ] {
                    if let Some(value) = value {
                        output.push_str(&format!(" {name}=\"{}\"", escape(value)));
                    }
                }
            } else if index == 0 {
                output.push_str(" scope=\"col\"");
            }
            output.push('>');
            let mut start = cell.range.start;
            for nested in cell.nested.iter().flat_map(|tables| tables.iter()) {
                let child_start = nested
                    .caption_range()
                    .map_or(nested.range.start, |caption| caption.start);
                let text = context.text.as_bytes();
                let end = if child_start > start && text[child_start - 1] == b'\n' {
                    child_start - 1
                } else {
                    child_start
                };
                write_cell_blocks(output, context, cell, start..end, classes);
                write_table(output, context, nested, classes);
                start = nested.range.end;
                if start < cell.range.end && text[start] == b'\n' {
                    start += 1;
                }
            }
            write_cell_blocks(output, context, cell, start..cell.range.end, classes);
            output.push_str(&format!("</{tag}>"));
        }
        output.push_str("</tr>\n");
    }
    if let Some((_, tag)) = group {
        output.push_str(&format!("</{tag}>"));
    }
    output.push_str("</table>\n");
}

fn write_cell_blocks(
    output: &mut String,
    context: &RenderContext<'_>,
    cell: &super::MarkdownTableCell,
    range: Range<usize>,
    classes: &mut CssClasses,
) {
    use super::HtmlTableBlockKind as Kind;
    if range.is_empty() {
        return;
    }
    let blocks = cell.html.as_ref().map_or(&[][..], |html| &html.blocks[..]);
    let start = range.start - cell.range.start;
    let end = range.end - cell.range.start;
    let first = blocks.partition_point(|b| b.range.end < start);
    let last = blocks.partition_point(|b| b.range.start <= end);
    let blocks = &blocks[first..last];
    // A plain cell also covers explicit inline breaks, which remain <br>.
    if blocks.is_empty() || blocks.iter().all(|b| b.kind == Kind::Paragraph) {
        write_cell_content(output, context, range, classes);
        return;
    }
    let mut list = None;
    for block in blocks {
        let next = match block.kind {
            Kind::Item { ordered: true } => Some("ol"),
            Kind::Item { ordered: false } => Some("ul"),
            _ => None,
        };
        if list != next {
            if let Some(tag) = list {
                output.push_str(&format!("</{tag}>"));
            }
            if let Some(tag) = next {
                output.push_str(&format!("<{tag}>"));
            }
            list = next;
        }
        let tag = match block.kind {
            Kind::Heading(level) => format!("h{level}"),
            Kind::Code => "pre".to_owned(),
            Kind::Quote => "blockquote".to_owned(),
            Kind::Item { .. } => "li".to_owned(),
            Kind::Paragraph => "p".to_owned(),
        };
        let part = cell.range.start + block.range.start..cell.range.start + block.range.end;
        output.push_str(&format!("<{tag}>"));
        if block.kind == Kind::Code {
            output.push_str("<code>");
            write_runs(output, context, part, classes);
            output.push_str("</code>");
        } else {
            write_cell_content(output, context, part, classes);
        }
        output.push_str(&format!("</{tag}>"));
    }
    if let Some(tag) = list {
        output.push_str(&format!("</{tag}>"));
    }
}

fn write_cell_content(
    output: &mut String,
    context: &RenderContext<'_>,
    range: Range<usize>,
    classes: &mut CssClasses,
) {
    if range.is_empty() {
        return;
    }
    let mut start = range.start;
    for at in context.document.hard_breaks_for_region(&range) {
        write_runs(output, context, start..at, classes);
        output.push_str("<br>");
        start = at + 1;
    }
    write_runs(output, context, start..range.end, classes);
}

fn write_runs(
    output: &mut String,
    context: &RenderContext<'_>,
    range: Range<usize>,
    classes: &mut CssClasses,
) {
    let styles = context.styles;
    let links = context.links;
    let mut boundaries = BTreeSet::from([range.start, range.end]);
    let shape_start = styles
        .shaping_runs
        .partition_point(|run| run.text_range.end <= range.start);
    for run in styles.shaping_runs[shape_start..]
        .iter()
        .take_while(|run| run.text_range.start < range.end)
    {
        boundaries.insert(run.text_range.start.max(range.start));
        boundaries.insert(run.text_range.end.min(range.end));
    }
    let paint_start = styles
        .paint_runs
        .partition_point(|run| run.text_range.end <= range.start);
    for run in styles.paint_runs[paint_start..]
        .iter()
        .take_while(|run| run.text_range.start < range.end)
    {
        boundaries.insert(run.text_range.start.max(range.start));
        boundaries.insert(run.text_range.end.min(range.end));
    }
    let link_start = links.partition_point(|link| link.range.end <= range.start);
    for link in links[link_start..]
        .iter()
        .take_while(|link| link.range.start < range.end)
    {
        boundaries.insert(link.range.start.max(range.start));
        boundaries.insert(link.range.end.min(range.end));
    }
    let images = context.document.inline_images_for_region(&range);
    for image in &images {
        boundaries.insert(image.range.start);
        boundaries.insert(image.range.end);
    }
    let boundaries = boundaries.into_iter().collect::<Vec<_>>();
    for pair in boundaries.windows(2) {
        if pair[0] == pair[1] {
            continue;
        }
        if let Some(image) = images
            .iter()
            .find(|image| image.range.start == pair[0] && image.range.end == pair[1])
        {
            // Export remains passive: an image location is explicit text, never
            // an <img src> that could make an external reader fetch resources.
            output.push_str(&escape(&format!(
                "![{}]({})",
                image.text, image.destination
            )));
            continue;
        }
        let shape = styles
            .shaping_runs
            .get(
                styles
                    .shaping_runs
                    .partition_point(|run| run.text_range.end <= pair[0]),
            )
            .filter(|run| run.text_range.contains(&pair[0]))
            .map_or(&styles.default_shaping_style, |run| &run.style);
        let paint = styles
            .paint_runs
            .get(
                styles
                    .paint_runs
                    .partition_point(|run| run.text_range.end <= pair[0]),
            )
            .filter(|run| run.text_range.contains(&pair[0]))
            .map_or(&styles.default_paint, |run| &run.paint);
        let properties = character(shape, paint);
        let language = properties
            .language
            .as_ref()
            .map_or(String::new(), |language| {
                format!(" lang=\"{}\"", escape(language))
            });
        let link = links
            .get(links.partition_point(|link| link.range.end <= pair[0]))
            .filter(|link| link.range.contains(&pair[0]));
        if let Some(link) = link {
            output.push_str(&format!(
                "<a href=\"{}\" style=\"color:inherit;text-decoration:none\">",
                escape(&link.destination)
            ));
        }
        output.push_str(&format!(
            "<span class=\"c{}\"{}>{}</span>",
            classes.intern(super::html::character_css(&properties)),
            language,
            escape(&context.text[pair[0]..pair[1]])
        ));
        if link.is_some() {
            output.push_str("</a>");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{
        code_style,
        syntax::{
            service::{SyntaxProvider, SyntaxRequest, SyntaxResult, MAX_REGION_BYTES},
            Coverage, SyntaxInputIdentity, SyntaxRun,
        },
        Color, StyleId,
    };
    use super::*;
    use crate::{coordinator::Core, layout::MockTextMeasurementProvider};
    use std::sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Mutex,
    };

    fn open(source: &str, format: Format) -> Document {
        Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, format).unwrap()
    }
    fn html(document: &Document) -> String {
        String::from_utf8(document.prepare_html_export().render().unwrap()).unwrap()
    }

    #[test]
    fn html_export_reuses_one_transient_scan_across_paragraphs_and_tables() {
        use crate::document::{measure_document_work, FORMATTED_TEXT_BUFFER_BYTES};

        let body = "x".repeat(FORMATTED_TEXT_BUFFER_BYTES);
        let source = format!("**first**\n\n{body}é\n\n| last |\n| --- |\n| a & b |");
        let doc = open(&source, Format::Markdown);
        let (output, work) = measure_document_work(|| html(&doc));
        assert!(output.contains("first"));
        assert!(output.contains(&format!("{body}é")));
        assert!(output.contains("<table"));
        assert!(output.contains("a &amp; b"));
        assert!(work.whole_text_copied_bytes() <= doc.text_len());
    }

    #[test]
    fn export_uses_the_layout_cascade_and_safe_css_strings() {
        let document = open("# Heading\n\nA **bold** paragraph", Format::Markdown);
        let mut sheet = document.projection().style_sheet().clone();
        let mut heading = sheet
            .block_style(&StyleId::from("Heading1"))
            .unwrap()
            .clone();
        heading.character.size = Some(FontSize::Points(31.));
        heading.character.open_type_features = Some(BTreeMap::from([("a'b\\".into(), 1)]));
        heading.character.foreground = Some(Color {
            red: 0.25,
            green: 0.5,
            blue: 0.75,
            alpha: 1.,
        });
        heading.character.font_families = Some(vec![
            "Evil'</style><script>bad()</script>\"\r\u{c}".into(),
            "serif".into(),
        ]);
        let metadata = sheet.block_style_metadata(&heading.id).unwrap().clone();
        sheet.insert_block_style(heading, metadata).unwrap();
        let mut export = document.prepare_html_export();
        export.projection.install_configuration_styles(
            document.revision(),
            sheet,
            document.projection().document_style().clone(),
        );
        let styles = DocumentLayoutStyles::resolve(&export.projection).unwrap();
        let output = String::from_utf8(export.render().unwrap()).unwrap();
        assert!(output.contains(&format!(
            "font-size: {}pt",
            styles.paragraphs[0].default_shaping_style.size
        )));
        assert!(output.contains("font-size: 31pt"));
        assert!(output.contains("color(srgb 0.25 0.5 0.75 / 1)"));
        assert!(!output.contains("<script>"));
        assert_eq!(output.matches("</style>").count(), 1);
        assert!(output.contains("\\d ") && output.contains("\\c "));
        assert!(output.contains(", serif"));
    }

    struct WholeDocumentProvider {
        regions: Arc<Mutex<Vec<Range<usize>>>>,
        calls: Arc<AtomicUsize>,
        mode: u8,
    }
    impl SyntaxProvider for WholeDocumentProvider {
        fn analyze(&mut self, request: &SyntaxRequest, _: &AtomicBool) -> SyntaxResult {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.regions.lock().unwrap().push(request.range.clone());
            assert!(std::thread::current()
                .name()
                .unwrap_or("")
                .contains("syntax"));
            if self.mode == 1 {
                return SyntaxResult::missing(request, "unknown language");
            }
            if self.mode == 2 {
                panic!("fixture provider failure");
            }
            let mut range = request.range.clone();
            if self.mode == 3 && range.len() > 2 {
                range.end = range.start + 2;
            }
            SyntaxResult {
                input: request.input.identity(),
                configuration: request.configuration.clone(),
                range: range.clone(),
                coverage: Coverage::Exact,
                diagnostics: vec![],
                continuation: false,
                runs: vec![SyntaxRun {
                    range,
                    name: super::super::syntax::SyntaxStyleName("Comment".into()),
                    origin: "test".into(),
                    priority: 0,
                }],
            }
        }
    }

    #[test]
    fn code_export_analyzes_every_region_uses_custom_styles_and_never_mutates_session() {
        let source = format!(
            "<!-- <script>alert(1)</script> & -->\n{}TAIL",
            "éabc ".repeat(MAX_REGION_BYTES / 3)
        );
        let mut document = open(&source, Format::Code);
        let mut sheet = code_style::default_sheet();
        let mut base = sheet.block_style(&sheet.base_paragraph).unwrap().clone();
        base.block.line_spacing = Some(super::super::LineSpacing::Multiplier(1.7));
        sheet
            .apply_configuration_edit(
                &super::super::StyleDefinitionEdit::UpdateBlock(base),
                super::super::StyleSheetRevision(sheet.revision.0 + 1),
                true,
            )
            .unwrap();
        let comment_id = code_style::resolve_name(&sheet, "Comment").unwrap().clone();
        let mut comment = sheet.character_style(&comment_id).unwrap().clone();
        comment.properties.foreground = Some(Color {
            red: 1.,
            green: 0.,
            blue: 0.,
            alpha: 1.,
        });
        comment.properties.slant = Some(super::super::FontSlant::Italic);
        let metadata = sheet.character_style_metadata(&comment.id).unwrap().clone();
        sheet.insert_character_style(comment, metadata).unwrap();
        let sheet = Arc::new(sheet);
        document.install_code_presentation(sheet.clone(), &[]);
        let mut core = Core::<MockTextMeasurementProvider>::new(document);
        let calls = Arc::new(AtomicUsize::new(0));
        let regions = Arc::new(Mutex::new(Vec::new()));
        let calls_clone = calls.clone();
        let regions_clone = regions.clone();
        core.set_syntax_provider_factory(Arc::new(move || {
            Box::new(WholeDocumentProvider {
                regions: regions_clone.clone(),
                calls: calls_clone.clone(),
                mode: 0,
            })
        }));
        let view = core.add_view(MockTextMeasurementProvider::default(), 600., 100.);
        let revision = core.document().revision();
        let history = core.document().history_status();
        let mut export = core.prepare_html_export(view).unwrap();
        // Keep this test independent of the process-wide Code stylesheet.
        export.projection.install_code_styles(sheet, &[]);
        let output = String::from_utf8(export.render().unwrap()).unwrap();
        assert!(calls.load(Ordering::SeqCst) >= 2);
        let recorded = regions.lock().unwrap();
        let mut start = 0;
        while start < source.len() {
            let mut end = (start + MAX_REGION_BYTES).min(source.len());
            while !source.is_char_boundary(end) {
                end -= 1;
            }
            assert!(
                recorded.contains(&(start..end)),
                "export skipped {start}..{end}: {recorded:?}"
            );
            start = end;
        }
        assert!(output.contains("font-family: monospace"));
        assert!(output.contains("line-height: 1.7"));
        assert!(output.contains("&lt;script&gt;alert(1)&lt;/script&gt; &amp;"));
        assert!(!output.contains("<script>"));
        let tail = output.rfind("TAIL").unwrap();
        assert!(output[..tail].rfind("color: #ff0000ff").is_some());
        assert_eq!(core.document().revision(), revision);
        assert_eq!(core.document().history_status(), history);
        assert_eq!(core.document().source_bytes(), source.as_bytes());
        assert!(!core.document().is_dirty());
    }

    #[test]
    fn missing_or_panicking_syntax_and_unknown_language_still_export_literal_text() {
        for mode in [1, 2] {
            let mut core =
                Core::<MockTextMeasurementProvider>::new(open("<unknown>&", Format::Code));
            core.set_syntax_provider_factory(Arc::new(move || {
                Box::new(WholeDocumentProvider {
                    regions: Arc::default(),
                    calls: Arc::default(),
                    mode,
                })
            }));
            let view = core.add_view(MockTextMeasurementProvider::default(), 400., 100.);
            let output =
                String::from_utf8(core.prepare_html_export(view).unwrap().render().unwrap())
                    .unwrap();
            assert!(output.contains("&lt;unknown&gt;&amp;"));
        }
        let input = SyntaxInputSnapshot::new(
            SyntaxInputIdentity {
                document: 1,
                revision: 1,
                generation: 1,
            },
            open("anything", Format::Code)
                .projection()
                .text_tree()
                .clone(),
        );
        assert!(SyntaxService::default().export_runs(input).is_empty());
    }

    #[test]
    fn literal_text_retains_empty_lines_unicode_and_final_line_boundary() {
        let source = "\n  A\t<&> é\n\nlast\n";
        let output = html(&open(source, Format::PlainText));
        let decoded = Encoding::Utf8.decode(output.as_bytes()).unwrap();
        let input = super::super::line_endings::normalize(&decoded, FileFormat::Unix);
        let reopened = super::super::html::project_fragment(
            &input,
            super::super::Revision(0),
            0,
            output.len(),
        );
        assert_eq!(reopened.owned_text(), source);
    }

    #[test]
    fn final_syntax_subsets_visit_uncovered_text() {
        let input = SyntaxInputSnapshot::new(
            SyntaxInputIdentity {
                document: 987,
                revision: 1,
                generation: 1,
            },
            open("one two three", Format::Code)
                .projection()
                .text_tree()
                .clone(),
        );
        let service = SyntaxService::with_factory(Arc::new(|| {
            Box::new(WholeDocumentProvider {
                regions: Arc::default(),
                calls: Arc::default(),
                mode: 3,
            })
        }));
        let runs = service.export_runs(input.clone());
        assert_eq!(runs.first().unwrap().range.start, 0);
        assert_eq!(runs.last().unwrap().range.end, input.byte_len());
        assert!(runs
            .windows(2)
            .all(|pair| pair[0].range.end == pair[1].range.start));
    }

    #[test]
    fn links_keep_destinations_while_images_references_and_unsafe_schemes_stay_passive() {
        let source = "[**site** & label](https://example.com/?a=1&b=2) <mailto:writer@example.com> <reader@example.com> https://example.org/page [bad](javascript:alert) [relative](other.html#part) ![img](image.png) [ref][id]\n\n[id]: https://example.net/";
        let output = html(&open(source, Format::Markdown));
        assert!(
            output.contains("href=\"https://example.com/?a=1&amp;b=2\""),
            "{output}"
        );
        assert!(
            output.contains("href=\"mailto:writer@example.com\""),
            "{output}"
        );
        assert!(output.contains("href=\"mailto:reader@example.com\""));
        assert!(output.contains("href=\"https://example.org/page\""));
        assert!(output.contains("href=\"other.html#part\""));
        assert!(!output.contains("href=\"javascript:"));
        assert!(!output.contains("href=\"https://example.net/"));
        assert!(!output.contains("<img"));
    }

    #[test]
    fn bundled_tree_sitter_and_html_vim_syntax_export_styled_code() {
        for (filename, source) in [
            ("example.rs", "// An exported Rust document\nfn main() {\n\tlet answer = 42;\n\tprintln!(\"<hello> & world\");\n}\n"),
            ("example.html", "<!doctype html>\n<!-- Editable HTML source -->\n<html lang=\"en\">\n  <body><h1>Hello &amp; welcome</h1></body>\n</html>\n"),
        ] {
            let mut core = Core::<MockTextMeasurementProvider>::new(open(source, Format::Code));
            core.initialize_code_detection(filename, false).unwrap();
            core.configure_syntax(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/vim/runtime/syntax"));
            let view = core.add_view(MockTextMeasurementProvider::default(), 700., 200.);
            core.set_indentation_defaults(super::super::IndentationOptions { tabstop: 8, ..Default::default() }).unwrap();
            let output = String::from_utf8(core.prepare_html_export(view).unwrap().render().unwrap()).unwrap();
            assert!(output.matches(".c").count() > 2, "{filename}: {output}");
            assert!(output.contains("tab-size:8"));
            assert!(output.contains("font-family: monospace"));
            assert!(!output.contains("<h1>Hello"));
            if std::env::var_os("VIEM_EXPORT_REVIEW").is_some() {
                std::fs::write(if filename.ends_with(".rs") { "/tmp/viem-export-code.html" } else { "/tmp/viem-export-html-code.html" }, &output).unwrap();
            }
        }
        if std::env::var_os("VIEM_EXPORT_REVIEW").is_some() {
            let source = std::fs::read_to_string(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/docs/markdown_demo.md"
            ))
            .unwrap();
            std::fs::write(
                "/tmp/viem-export-markdown.html",
                html(&open(&source, Format::Markdown)),
            )
            .unwrap();
        }
    }
}
