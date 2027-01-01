//! Link recognition and on-demand destinations. Grammar-owned intervals select
//! Markdown links; source-local parsing retains their editable delimiters.
use super::html::TokenKind;
use super::line_endings::NormalizedText;
use super::*;

#[derive(Clone, Debug, serde::Serialize)]
pub struct LinkHeading {
    pub text: String,
    pub destination: String,
    pub level: u8,
    pub offset: usize,
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct LinkHeadingList {
    pub headings: Vec<LinkHeading>,
    pub truncated: bool,
}

#[derive(Debug)]
pub(super) struct InlineLink {
    pub range: Range<usize>,
    pub label: Range<usize>,
    pub destination: String,
    pub destination_range: Option<Range<usize>>,
}

fn escaped(bytes: &[u8], at: usize) -> bool {
    bytes[..at]
        .iter()
        .rev()
        .take_while(|&&b| b == b'\\')
        .count()
        % 2
        == 1
}
fn decode_destination(value: &str) -> String {
    let mut result = String::new();
    let mut at = 0;
    while at < value.len() {
        let bytes = value.as_bytes();
        if bytes[at] == b'\\' && bytes.get(at + 1).is_some_and(u8::is_ascii_punctuation) {
            result.push(bytes[at + 1] as char);
            at += 2;
        } else if bytes[at] == b'&' {
            if let Some((text, count)) = super::html::markdown_reference(&value[at..]) {
                result.push_str(&text);
                at += count;
            } else {
                result.push('&');
                at += 1;
            }
        } else {
            let ch = value[at..].chars().next().unwrap();
            result.push(ch);
            at += ch.len_utf8();
        }
    }
    result
}

fn label_contains_link(text: &str, start: usize, end: usize) -> bool {
    let bytes = text.as_bytes();
    let mut at = start;
    while at < end {
        match bytes[at] {
            b'\\' if at + 1 < end && bytes[at + 1].is_ascii_punctuation() => at += 2,
            b'`' => {
                let count = bytes[at..end].iter().take_while(|&&b| b == b'`').count();
                let mut scan = at + count;
                let mut close = None;
                while scan < end {
                    if bytes[scan] == b'`' {
                        let run = bytes[scan..end].iter().take_while(|&&b| b == b'`').count();
                        if run == count {
                            close = Some(scan + run);
                            break;
                        }
                        scan += run;
                    } else {
                        scan += 1;
                    }
                }
                at = close.unwrap_or(at + count);
            }
            b'[' if markdown_inline_at(text, at, end).is_some() => return true,
            _ => at += 1,
        }
    }
    false
}

pub(super) fn markdown_inline_at(text: &str, start: usize, end: usize) -> Option<InlineLink> {
    markdown_bracket_at(text, start, end, false)
}
pub(super) fn markdown_image_at(text: &str, start: usize, end: usize) -> Option<InlineLink> {
    if text.as_bytes().get(start) != Some(&b'!') || escaped(text.as_bytes(), start) {
        return None;
    }
    let mut image = markdown_bracket_at(text, start + 1, end, true)?;
    image.range.start = start;
    Some(image)
}
pub(super) fn markdown_label_end(text: &str, start: usize, end: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    if end > bytes.len() || bytes.get(start) != Some(&b'[') {
        return None;
    }
    // Brackets inside a grammar-recognized HTML tag or angle autolink do
    // not participate in the surrounding label's bracket balance.
    let source = format!("x {}", &text[start..end]);
    let atoms: Vec<_> = pulldown_cmark::Parser::new(&source)
        .into_offset_iter()
        .filter_map(|(event, range)| {
            (range.start >= 2
                && matches!(
                    event,
                    pulldown_cmark::Event::InlineHtml(_)
                        | pulldown_cmark::Event::Start(pulldown_cmark::Tag::Link {
                            link_type: pulldown_cmark::LinkType::Autolink
                                | pulldown_cmark::LinkType::Email,
                            ..
                        })
                ))
            .then(|| start + range.start - 2..start + range.end - 2)
        })
        .collect();
    let mut atom = 0;
    let mut at = start + 1;
    let mut depth = 1;
    let label_end = loop {
        if at >= end {
            return None;
        }
        while atom < atoms.len() && atoms[atom].end <= at {
            atom += 1;
        }
        if let Some(range) = atoms.get(atom).filter(|range| range.start == at) {
            at = range.end;
            continue;
        }
        match bytes[at] {
            b'\\' if at + 1 < end && bytes[at + 1].is_ascii_punctuation() => {
                at += 2;
                continue;
            }
            b'`' => {
                let count = bytes[at..end].iter().take_while(|&&b| b == b'`').count();
                let mut scan = at + count;
                let mut close = None;
                while scan < end {
                    if bytes[scan] == b'`' {
                        let n = bytes[scan..end].iter().take_while(|&&b| b == b'`').count();
                        if n == count {
                            close = Some(scan + n);
                            break;
                        }
                        scan += n;
                    } else {
                        scan += 1;
                    }
                }
                at = close.unwrap_or(at + count);
                continue;
            }
            b'[' => {
                depth += 1;
                if depth > 64 {
                    return None;
                }
            }
            b']' => {
                depth -= 1;
                if depth == 0 {
                    break at;
                }
            }
            _ => {}
        }
        at += 1;
    };
    Some(label_end)
}
fn markdown_bracket_at(text: &str, start: usize, end: usize, image: bool) -> Option<InlineLink> {
    let bytes = text.as_bytes();
    if end > bytes.len()
        || bytes.get(start) != Some(&b'[')
        || escaped(bytes, start)
        || (!image && start > 0 && bytes[start - 1] == b'!' && !escaped(bytes, start - 1))
    {
        return None;
    }
    let label_end = markdown_label_end(text, start, end)?;
    let mut at = label_end + 1;
    if bytes.get(at) != Some(&b'(') || at >= end {
        return None;
    }
    at += 1;
    while at < end && bytes[at].is_ascii_whitespace() {
        at += 1;
    }
    let destination_begin = at;
    let destination;
    if bytes.get(at) == Some(&b'<') {
        at += 1;
        let begin = at;
        while at < end && bytes[at] != b'>' {
            if matches!(bytes[at], b'<' | b'\n' | b'\r') {
                return None;
            }
            if bytes[at] == b'\\' && at + 1 < end && bytes[at + 1].is_ascii_punctuation() {
                at += 1;
            }
            at += 1;
        }
        if at == end {
            return None;
        }
        destination = decode_destination(&text[begin..at]);
        at += 1;
    } else {
        let begin = at;
        let mut nesting = 0;
        while at < end {
            match bytes[at] {
                b'\\' if at + 1 < end && bytes[at + 1].is_ascii_punctuation() => {
                    at += 2;
                    continue;
                }
                b'(' => {
                    nesting += 1;
                    if nesting > 64 {
                        return None;
                    }
                }
                b')' if nesting == 0 => break,
                b')' => nesting -= 1,
                b if b.is_ascii_whitespace() || b.is_ascii_control() => break,
                _ => {}
            }
            at += 1;
        }
        if nesting != 0 {
            return None;
        }
        destination = decode_destination(&text[begin..at]);
    }
    let destination_end = at;
    let before_space = at;
    while at < end && bytes[at].is_ascii_whitespace() {
        at += 1;
    }
    if at > before_space && at < end && matches!(bytes[at], b'\'' | b'"' | b'(') {
        let close = if bytes[at] == b'(' { b')' } else { bytes[at] };
        at += 1;
        while at < end && bytes[at] != close {
            if close == b')' && bytes[at] == b'(' {
                return None;
            }
            if bytes[at] == b'\\' && at + 1 < end && bytes[at + 1].is_ascii_punctuation() {
                at += 1;
            }
            at += 1;
        }
        if at == end {
            return None;
        }
        at += 1;
        while at < end && bytes[at].is_ascii_whitespace() {
            at += 1;
        }
    }
    if at >= end || bytes[at] != b')' {
        return None;
    }
    // Inline constructs cannot cross a paragraph break. Projection calls are
    // paragraph-bounded, but an on-demand source lookup may inspect more text:
    // an unmatched '[' in an earlier paragraph must not capture this link.
    if text[start..at + 1]
        .split('\n')
        .skip(1)
        .any(|line| line.trim_matches([' ', '\t', '\r']).is_empty())
    {
        return None;
    }
    // A valid inner link makes the surrounding link label ineligible. The
    // bracket-depth limit above also bounds this recursive recognition.
    if !image && label_contains_link(text, start + 1, label_end) {
        return None;
    }
    Some(InlineLink {
        range: start..at + 1,
        label: start + 1..label_end,
        destination,
        destination_range: Some(destination_begin..destination_end),
    })
}

pub(super) fn html_links(text: &str) -> Vec<InlineLink> {
    html_links_from_tokens(text.len(), &super::html::tokenize(text))
}

fn html_links_from_tokens(text_len: usize, tokens: &[super::html::Token]) -> Vec<InlineLink> {
    let mut result = Vec::new();
    let mut open: Option<(usize, String)> = None;
    for token in tokens {
        if let TokenKind::Tag(tag) = &token.kind {
            if tag.name != "a" {
                continue;
            }
            // A nested anchor implicitly closes the preceding anchor, matching
            // HTML recovery without applying the outer destination to the inner.
            if let Some((start, destination)) = open.take() {
                if start < token.range.start {
                    result.push(InlineLink {
                        range: start..token.range.start,
                        label: start..token.range.start,
                        destination,
                        destination_range: None,
                    });
                }
            }
            if !tag.end {
                open = tag
                    .attribute("href")
                    .map(|href| (token.range.end, href.to_owned()));
            }
        }
    }
    if let Some((start, destination)) = open {
        if start < text_len {
            result.push(InlineLink {
                range: start..text_len,
                label: start..text_len,
                destination,
                destination_range: None,
            });
        }
    }
    result
}

pub(super) fn style_html_links(
    document: &mut FormattedDocument,
    input: &NormalizedText,
    tokens: &[super::html::Token],
) {
    let ranges = html_links_from_tokens(input.text.len(), tokens)
        .into_iter()
        .filter_map(|link| input.source_hull(&link.range))
        .collect::<Vec<_>>();
    if ranges.is_empty() {
        return;
    }
    let mut spans: Vec<StyleSpan> = Vec::new();
    for provenance in document.provenance() {
        let i = ranges.partition_point(|r| r.end <= provenance.source.start);
        if ranges
            .get(i)
            .is_some_and(|r| r.start <= provenance.source.start && provenance.source.end <= r.end)
            && !provenance.formatted.is_empty()
            && !provenance.source.is_empty()
        {
            if let Some(previous) = spans
                .last_mut()
                .filter(|s| s.range.end == provenance.formatted.start)
            {
                previous.range.end = provenance.formatted.end;
            } else {
                spans.push(StyleSpan {
                    range: provenance.formatted.clone(),
                    application: StyleApplication::Automatic("Link".into()),
                });
            }
        }
    }
    document.append_link_styles(spans);
}

/// Hidden inline delimiters have no visible interior. A destination query can
/// use their single projected boundary, but never choose between two different
/// neighbors. The resulting extent is checked against an authored Link span.
fn link_boundary(document: &Document, source: usize, affinity: BoundaryAffinity) -> Option<usize> {
    match document
        .projection()
        .map_source_boundary(document.revision(), source, affinity)
    {
        Ok(point) => Some(point.formatted_offset),
        Err(SourceToTextError::InteriorHiddenSyntax {
            upstream_formatted,
            downstream_formatted,
            ..
        }) => match (upstream_formatted, downstream_formatted) {
            (Some(left), Some(right)) if left == right => Some(left),
            (Some(point), None) | (None, Some(point)) => Some(point),
            _ => None,
        },
        _ => None,
    }
}

/// A link resolved from one exact document projection. `range` covers the
/// complete inline construct in Source and its visible label in WYSIWYG.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LinkSnapshot {
    pub range: Range<usize>,
    pub text: String,
    pub destination: String,
    pub editable: bool,
    pub(super) source: Range<usize>,
    pub(super) label_source: Range<usize>,
    pub(super) destination_source: Option<Range<usize>>,
}

const MAX_LINK_QUERY_BYTES: usize = 64 * 1024;

pub(super) fn plain_label(source: &str) -> String {
    use pulldown_cmark::Event;
    let mut result = String::new();
    for event in
        pulldown_cmark::Parser::new_ext(source, pulldown_cmark::Options::ENABLE_STRIKETHROUGH)
    {
        match event {
            Event::Text(text) | Event::Code(text) => result.push_str(&text),
            Event::SoftBreak | Event::HardBreak => result.push(' '),
            _ => {}
        }
    }
    result
}

/// The inline parser has already bounded the link by its cell, emphasis or
/// paragraph. Recheck just those literal source bytes. A scan of the physical
/// line could include a closing delimiter or even the next table cell.
pub(super) fn projected_bare_autolink(
    projection: &FormattedDocument,
    input: &NormalizedText,
    range: &Range<usize>,
) -> Option<(Range<usize>, String)> {
    if projection
        .inline_references_for_region(range)
        .iter()
        .any(|reference| reference.range == *range)
    {
        return None;
    }
    let source = projection.source_range(range.clone())?;
    let start = input.unit_with_source_start(source.start)?.normalized.start;
    let end = start.checked_add(range.len())?;
    let raw = input.text.get(start..end)?;
    if input.source_at(end) != source.end
        || !projection
            .text_tree()
            .subrope(range.clone())
            .ok()?
            .content_eq_str(raw)
    {
        return None;
    }
    let (finish, destination) = super::markdown_syntax::autolink(raw, 0, raw.len())?;
    (finish == raw.len()).then_some((source, destination))
}

impl Document {
    pub(crate) fn link_typing_end(&self, link: &LinkSnapshot) -> Result<usize, DocumentError> {
        Ok(link.range.end)
    }
    pub(crate) fn prepared_link_typing_caret(
        &self,
        prepared: &PreparedModelTransaction,
        caret: usize,
    ) -> Result<Option<usize>, DocumentError> {
        let candidate = self.prepared_candidate_document(prepared)?;
        candidate
            .link_at_boundary(caret, BoundaryAffinity::Upstream)?
            .map(|link| candidate.link_typing_end(&link))
            .transpose()
    }
    /// Bounded, source-local lookup. The projection's indexed Link interval is
    /// authoritative; unrelated source is neither copied nor decoded.
    pub fn link_snapshot_at(
        &self,
        point: TextPoint,
    ) -> Result<Option<LinkSnapshot>, DocumentError> {
        if point.document() != self.id() {
            return Err(DocumentError::WrongDocument);
        }
        if point.revision() != self.revision() {
            return Err(DocumentError::WrongSnapshot {
                expected: self.revision(),
                actual: point.revision(),
            });
        }
        self.text_point(point.offset())?;
        if !self.format().is_markdown() {
            return Ok(None);
        }
        let spans = self
            .projection()
            .style_spans_for_region(&(point.offset()..point.offset().saturating_add(1)));
        let Some(span) = spans.iter().find(|span| {
            span.range.contains(&point.offset())
                && span.application == StyleApplication::Automatic("Link".into())
        }) else {
            return Ok(None);
        };
        let Some(first) = self
            .projection()
            .source_insertion_point(span.range.start, false)
        else {
            return Ok(None);
        };
        let Some(last) = self
            .projection()
            .source_insertion_point(span.range.end, true)
        else {
            return Ok(None);
        };
        if last.saturating_sub(first) > MAX_LINK_QUERY_BYTES - 2048 {
            return Ok(None);
        }
        let mut start = first.saturating_sub(1024);
        let mut end = last.saturating_add(1024).min(self.source_byte_len());
        if matches!(self.encoding(), Encoding::Utf16Le | Encoding::Utf16Be) {
            start -= start % 2;
            end -= end % 2;
        }
        let bytes = self
            .state()
            .source
            .bytes_in(start..end)
            .ok_or(DocumentError::InternalInconsistency)?;
        let decoded = self.encoding().decode_region(&bytes, start)?;
        let input = super::line_endings::normalize(&decoded, self.file_format());
        let source_range = |range: &Range<usize>| -> Option<Range<usize>> {
            if let Some(hull) = input.source_hull(range) {
                Some(hull)
            } else if range.is_empty() {
                input
                    .unit(input.unit_partition_point(|unit| unit.normalized.end <= range.start))
                    .map(|unit| unit.source.start..unit.source.start)
                    .or_else(|| {
                        input
                            .last_unit()
                            .map(|unit| unit.source.end..unit.source.end)
                    })
            } else {
                None
            }
        };
        for link in markdown_links_in(&input.text, 0..input.text.len()) {
            let displayed = &link.label;
            let Some(physical) = source_range(displayed) else {
                continue;
            };
            if link_boundary(self, physical.start, BoundaryAffinity::Downstream)
                != Some(span.range.start)
                || link_boundary(self, physical.end, BoundaryAffinity::Upstream)
                    != Some(span.range.end)
            {
                continue;
            }
            let Some(source) = source_range(&link.range) else {
                continue;
            };
            let Some(label_source) = source_range(&link.label) else {
                continue;
            };
            let text = self
                .projection()
                .text_tree()
                .slice(span.range.clone())
                .map_err(DocumentError::FormattedTextStorage)?;
            return Ok(Some(LinkSnapshot {
                range: span.range.clone(),
                text,
                destination: link.destination,
                editable: true,
                source,
                label_source,
                destination_source: link.destination_range.as_ref().and_then(source_range),
            }));
        }
        // Passive HTML and angle links take precedence over a bare address
        // that happens to be their label.
        let Some(raw) = self
            .projection()
            .source_insertion_point(point.offset(), true)
        else {
            return Ok(None);
        };
        let Some(unit) = input.unit(input.unit_partition_point(|unit| unit.source.end <= raw))
        else {
            return Ok(None);
        };
        let at = unit.normalized.start;
        let mut destination = html_links(&input.text)
            .into_iter()
            .find(|link| link.range.contains(&at))
            .map(|link| link.destination);
        let mut autolink_range = None;
        if destination.is_none() {
            for (event, range) in pulldown_cmark::Parser::new(&input.text).into_offset_iter() {
                if !range.contains(&at) {
                    continue;
                }
                if let pulldown_cmark::Event::Start(pulldown_cmark::Tag::Link {
                    link_type,
                    dest_url,
                    ..
                }) = event
                {
                    destination = match link_type {
                        pulldown_cmark::LinkType::Email => Some(format!("mailto:{dest_url}")),
                        pulldown_cmark::LinkType::Autolink => Some(dest_url.into_string()),
                        _ => None,
                    };
                    if destination.is_some() {
                        autolink_range = source_range(&range);
                        break;
                    }
                }
            }
        }
        let destination = if let Some(destination) = destination {
            destination
        } else {
            let Some((source, value)) =
                projected_bare_autolink(self.projection(), &input, &span.range)
            else {
                return Ok(None);
            };
            autolink_range = Some(source);
            value
        };
        // The visible label is already projected. Parsing it again would
        // decode literal entities and emphasis characters inside URLs.
        let text = self.formatted_slice(span.range.clone())?;
        Ok(Some(LinkSnapshot {
            range: span.range.clone(),
            text,
            destination,
            editable: autolink_range.is_some(),
            source: autolink_range.clone().unwrap_or(first..last),
            label_source: autolink_range.unwrap_or(first..last),
            destination_source: None,
        }))
    }

    pub fn link_at(&self, point: TextPoint) -> Result<Option<String>, DocumentError> {
        // Reference destinations are already resolved in this exact projection.
        if point.document() == self.id() && point.revision() == self.revision() {
            self.text_point(point.offset())?;
            if let Some(reference) = self
                .projection()
                .inline_references_for_region(&(point.offset()..point.offset()))
                .into_iter()
                .find(|reference| reference.range.contains(&point.offset()))
            {
                return Ok(Some(reference.destination));
            }
        }
        if let Some(link) = self.link_snapshot_at(point)? {
            return Ok(Some(link.destination));
        }
        Ok(self
            .reference_context_at(point)?
            .filter(|reference| reference.definition_offset.is_some())
            .map(|reference| reference.destination))
    }

    /// Read only the bounded source owner selected by the link query. Titles
    /// are hidden metadata, so clipboard verification must check them apart
    /// from the label's visible text and character styles.
    pub(crate) fn link_title(&self, link: &LinkSnapshot) -> Result<String, DocumentError> {
        if link.destination_source.is_none() {
            return Ok(String::new());
        }
        let bytes = self
            .state()
            .source
            .bytes_in(link.source.clone())
            .ok_or(DocumentError::InternalInconsistency)?;
        let decoded = self.encoding().decode_region(&bytes, link.source.start)?;
        let input = super::line_endings::normalize(&decoded, self.file_format());
        pulldown_cmark::Parser::new(&input.text)
            .find_map(|event| match event {
                pulldown_cmark::Event::Start(pulldown_cmark::Tag::Link { title, .. }) => {
                    Some(title.into_string())
                }
                _ => None,
            })
            .ok_or(DocumentError::InternalInconsistency)
    }

    /// Author copied link metadata without rewriting its label or destination.
    /// The normalized clipboard adapter uses this after ordinary link insertion.
    pub(crate) fn prepare_link_title(
        &self,
        range: Range<usize>,
        title: &str,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        if self.format() != Format::Markdown
            || !self.is_modifiable()
            || self.is_read_only()
            || title.len() > MAX_LINK_QUERY_BYTES / 2
        {
            return Err(DocumentError::UnsupportedFormatting.into());
        }
        let link = self
            .link_snapshot_at(self.text_point(range.start)?)?
            .filter(|link| link.editable && link.range == range)
            .ok_or(DocumentError::UnsupportedFormatting)?;
        if self.link_title(&link)? == title {
            return self.prepare_reprojected_source_patches(Vec::new());
        }
        let destination = link
            .destination_source
            .clone()
            .ok_or(DocumentError::UnsupportedFormatting)?;
        let escaped = escape_destination(title)
            .replace('"', "&quot;")
            .replace('\n', "&#10;")
            .replace('\r', "&#13;");
        let escaped = super::projection::markdown_character_references(&escaped, self.encoding());
        let suffix = if title.is_empty() {
            ")".to_owned()
        } else {
            format!(" \"{escaped}\")")
        };
        let prepared = self.prepare_text_edits_with_patch_policy(
            vec![TextEdit::new(range.clone(), &link.text)],
            Some(vec![SourcePatch::primary(
                destination.end..link.source.end,
                self.encoding().encode_fragment(&suffix)?,
            )]),
            true,
        )?;
        let candidate = self.prepared_candidate_document(&prepared)?;
        let actual = candidate
            .link_snapshot_at(candidate.text_point(range.start)?)?
            .filter(|actual| {
                actual.range == range
                    && actual.text == link.text
                    && actual.destination == link.destination
            })
            .ok_or(DocumentError::VerificationFailed)?;
        if candidate.link_title(&actual)? != title {
            return Err(DocumentError::VerificationFailed.into());
        }
        Ok(prepared)
    }
}

/// Recognize complete source constructs through the grammar, including the
/// precedence of HTML, autolinks, code, and resolved reference links.
pub(super) fn markdown_links_in(text: &str, range: Range<usize>) -> Vec<InlineLink> {
    pulldown_cmark::Parser::new(&text[range.clone()])
        .into_offset_iter()
        .filter_map(|(event, span)| {
            if !matches!(
                event,
                pulldown_cmark::Event::Start(pulldown_cmark::Tag::Link {
                    link_type: pulldown_cmark::LinkType::Inline,
                    ..
                })
            ) {
                return None;
            }
            markdown_inline_at(text, range.start + span.start, range.start + span.end)
        })
        .collect()
}

/// Native link authoring is a document intention, independent of Vim grammar.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LinkEditIntent {
    Insert {
        range: Range<usize>,
        text: String,
        destination: String,
    },
    Edit {
        range: Range<usize>,
        text: String,
        destination: String,
    },
    Remove {
        range: Range<usize>,
    },
    RemoveSelection {
        range: Range<usize>,
    },
}

pub(super) fn escape_label(text: &str) -> String {
    let mut escaped = String::new();
    for ch in text.chars() {
        if ch.is_ascii_punctuation() {
            escaped.push('\\');
        }
        escaped.push(ch);
    }
    escaped
}
pub(super) fn escape_destination(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('\\', "&#92;")
}

impl Document {
    pub(crate) fn link_at_boundary(
        &self,
        at: usize,
        affinity: BoundaryAffinity,
    ) -> Result<Option<LinkSnapshot>, DocumentError> {
        let sample = if affinity == BoundaryAffinity::Upstream && at > 0 {
            self.hard_line_snapshot()
                .previous_grapheme_boundary(at)
                .unwrap_or(at)
        } else {
            at
        };
        self.link_snapshot_at(self.text_point(sample)?)
    }

    /// An inline link with an empty label has no text to carry the caret.
    /// Report it at the visible boundary whose hidden syntax contains it, so
    /// its popup can still open, edit or remove it in Preview. Typing context
    /// deliberately ignores such links.
    fn edited_link(&self, range: &Range<usize>) -> Result<LinkSnapshot, DocumentError> {
        let link = if range.is_empty() {
            self.empty_link_at(range.start)?
        } else {
            self.link_snapshot_at(self.text_point(range.start)?)?
        };
        link.filter(|link| link.editable && link.range == *range)
            .ok_or(DocumentError::UnsupportedFormatting)
    }

    pub fn empty_link_at(&self, at: usize) -> Result<Option<LinkSnapshot>, DocumentError> {
        self.text_point(at)?;
        if !self.format().is_markdown() {
            return Ok(None);
        }
        let projection = self.projection();
        let (Some(first), Some(last)) = (
            projection.source_insertion_point(at, false),
            projection.source_insertion_point(at, true),
        ) else {
            return Ok(None);
        };
        if first >= last || last - first > MAX_LINK_QUERY_BYTES {
            return Ok(None);
        }
        let bytes = self
            .state()
            .source
            .bytes_in(first..last)
            .ok_or(DocumentError::InternalInconsistency)?;
        let decoded = self.encoding().decode_region(&bytes, first)?;
        let input = super::line_endings::normalize(&decoded, self.file_format());
        let source_range = |range: &Range<usize>| -> Option<Range<usize>> {
            input.source_hull(range).or_else(|| {
                range.is_empty().then(|| {
                    input
                        .unit(input.unit_partition_point(|unit| unit.normalized.end <= range.start))
                        .map_or(last..last, |unit| unit.source.start..unit.source.start)
                })
            })
        };
        for link in markdown_links_in(&input.text, 0..input.text.len()) {
            if !link.label.is_empty() {
                continue;
            }
            let (Some(source), Some(label_source)) =
                (source_range(&link.range), source_range(&link.label))
            else {
                continue;
            };
            return Ok(Some(LinkSnapshot {
                range: at..at,
                text: String::new(),
                destination: link.destination,
                editable: true,
                source,
                label_source,
                destination_source: link.destination_range.as_ref().and_then(source_range),
            }));
        }
        Ok(None)
    }

    pub(crate) fn can_exit_link_typing(&self, at: usize, affinity: BoundaryAffinity) -> bool {
        if !self.is_modifiable() || self.is_read_only() || !self.format().is_markdown() {
            return false;
        }
        let Ok(Some(link)) = self.link_at_boundary(at, affinity) else {
            return false;
        };
        link.editable
    }

    pub(crate) fn can_remove_link_selection(&self, range: Range<usize>) -> bool {
        if range.is_empty() || range.len() > MAX_LINK_QUERY_BYTES / 2 {
            return false;
        }
        if !self.is_modifiable() || self.is_read_only() || !self.format().is_markdown() {
            return false;
        }
        let Ok(Some(link)) = self.link_snapshot_at(match self.text_point(range.start) {
            Ok(point) => point,
            Err(_) => return false,
        }) else {
            return false;
        };
        if !link.editable || range.end > link.range.end {
            return false;
        }
        true
    }

    /// A GFM extended autolink: bare text whose link Markdown derives from
    /// that text, unlike explicit or `<...>` link syntax.
    pub(crate) fn is_bare_autolink(&self, link: &LinkSnapshot) -> Result<bool, DocumentError> {
        if !link.editable || link.destination_source.is_some() {
            return Ok(false);
        }
        let open = self.encoding().encode_fragment("<")?;
        Ok(self
            .state()
            .source
            .bytes_in(link.source.start..link.source.start + open.len())
            .as_deref()
            != Some(open.as_slice()))
    }

    /// Convert only an editable automatic-link construct to explicit Markdown
    /// before splitting its label. This is a speculative mutation, never a
    /// toolbar capability query; passive HTML anchors remain unavailable.
    pub(crate) fn prepare_canonical_autolink(
        &self,
        range: Range<usize>,
        affinity: BoundaryAffinity,
    ) -> Result<(PreparedModelTransaction, Range<usize>), ModelTransactionError> {
        self.prepare_canonical_autolink_spelled(range, affinity, true)
    }

    /// `plain` permits the URL itself as the label; otherwise its
    /// punctuation is escaped, so later inline syntax cannot pair with it.
    pub(crate) fn prepare_canonical_autolink_spelled(
        &self,
        range: Range<usize>,
        affinity: BoundaryAffinity,
        plain: bool,
    ) -> Result<(PreparedModelTransaction, Range<usize>), ModelTransactionError> {
        let link = self
            .link_at_boundary(range.start, affinity)?
            .filter(|link| {
                link.editable && link.destination_source.is_none() && range.end <= link.range.end
            })
            .ok_or(DocumentError::UnsupportedFormatting)?;
        let patch = self.canonical_autolink_patch(&link, plain)?;
        let prepared =
            self.prepare_text_edits_with_patch_policy(Vec::new(), Some(vec![patch]), true)?;
        Ok((prepared, range))
    }

    fn canonical_autolink_patch(
        &self,
        link: &LinkSnapshot,
        plain: bool,
    ) -> Result<SourcePatch, DocumentError> {
        let source = self
            .state()
            .source
            .bytes_in(link.source.clone())
            .ok_or(DocumentError::AmbiguousProjection)?;
        let original = Document::from_bytes_with_file_format(
            source,
            self.encoding(),
            Format::Markdown,
            self.file_format(),
        )?;
        // The URL itself is the plainest label: link text recognizes no
        // autolink. Escape it only when its punctuation would form syntax.
        let mut explicit = None;
        for label in [link.text.clone(), escape_label(&link.text)]
            .into_iter()
            .skip(usize::from(!plain))
        {
            let replacement = self.encoding().encode_fragment(&format!(
                "[{label}](<{}>)",
                escape_destination(&link.destination)
            ))?;
            let candidate = Document::from_bytes_with_file_format(
                replacement.clone(),
                self.encoding(),
                Format::Markdown,
                self.file_format(),
            )?;
            if original.projection().same_text(candidate.projection())
                && original.projection().style_spans() == candidate.projection().style_spans()
            {
                explicit = Some(replacement);
                break;
            }
        }
        let Some(replacement) = explicit else {
            return Err(DocumentError::VerificationFailed);
        };
        Ok(SourcePatch::primary(link.source.clone(), replacement))
    }

    /// If the source prefix scan ended inside a URL, use its indexed
    /// bounds. Only literal link text can replace the missing prefix.
    pub(super) fn literal_url_prefix(
        &self,
        source_at: usize,
    ) -> Result<Option<String>, DocumentError> {
        let Ok(point) = self.projection().map_source_boundary(
            self.revision(),
            source_at,
            BoundaryAffinity::Upstream,
        ) else {
            return Ok(None);
        };
        let at = point.formatted_offset;
        let Some(link) = self
            .link_at_boundary(at, BoundaryAffinity::Upstream)?
            .filter(|link| {
                link.editable
                    && link.destination_source.is_none()
                    && source_at > link.source.start
                    && source_at <= link.source.end
            })
        else {
            return Ok(None);
        };
        if !self.is_bare_autolink(&link)? && source_at == link.source.end {
            return Ok(None);
        }
        Ok(Some(self.formatted_slice(link.range.start..at)?))
    }

    /// Find a URL that can absorb source at this boundary, including
    /// across a short run of punctuation trimmed by the GFM parser.
    fn url_before(
        &self,
        at: usize,
        source_at: usize,
    ) -> Result<Option<(LinkSnapshot, String)>, DocumentError> {
        const MAX_PUNCTUATION_BYTES: usize = 128;
        let Some(span) = self
            .projection()
            .style_spans_for_region(&(at.saturating_sub(MAX_PUNCTUATION_BYTES)..at))
            .into_iter()
            .filter(|span| {
                matches!(&span.application, StyleApplication::Automatic(id) if id.0 == "Link")
                    && span.range.end <= at
            })
            .max_by_key(|span| span.range.end)
        else {
            return Ok(None);
        };
        let tail = self.formatted_slice(span.range.end..at)?;
        if !tail.bytes().all(|byte| byte.is_ascii_punctuation()) {
            return Ok(None);
        }
        let Some(link) = self
            .link_snapshot_at(self.text_point(span.range.start)?)?
            .filter(|link| link.editable && link.destination_source.is_none())
        else {
            return Ok(None);
        };
        let adjacent = if self.is_bare_autolink(&link)? {
            !link.destination.starts_with("mailto:")
                && link.source.end + self.encoding().encoded_text_len(&tail) == source_at
        } else {
            tail.is_empty() && source_at + self.encoding().encoded_text_len(">") == link.source.end
        };
        Ok(adjacent.then_some((link, tail)))
    }

    /// Whitespace exposed by deletion and literal-next input can require
    /// character references independently of ordinary text translation.
    pub(super) fn protect_url_before_reference(
        &self,
        at: usize,
        patch: SourcePatch,
        patches: &mut Vec<SourcePatch>,
    ) -> Result<(), DocumentError> {
        if let Some((link, _)) = self.url_before(at, patch.range().start)? {
            if link.source.end <= patch.range().start {
                return self.delimit_url(&link, patch.range(), patch.replacement(), patches);
            }
        }
        patches.push(patch);
        Ok(())
    }

    fn url_adjacent_prose(
        &self,
        source_at: usize,
        text: &str,
        prefix: &str,
    ) -> Result<String, DocumentError> {
        if self.markdown_cell_at_source(source_at).is_some() {
            return Ok(self.table_literal_text_after(Some(prefix), text));
        }
        self.escape_markdown_with_prefix(source_at, text, Some(prefix))
    }

    /// A bare URL can absorb trailing punctuation and even the escapes
    /// required by the containing paragraph or table. Check the translated
    /// spelling where it touches the actual source of an automatic link.
    pub(super) fn repair_markdown_url_boundary(
        &self,
        edit: &TextEdit,
        affinity: Option<BoundaryAffinity>,
        patches: &mut Vec<SourcePatch>,
    ) -> Result<(), DocumentError> {
        let [patch] = patches.as_mut_slice() else {
            return Ok(());
        };
        let at = edit.range.start;
        let source = patch.range();
        let text = edit.replacement.as_str();
        let Some((mut link, mut tail)) = self.url_before(at, source.start)? else {
            return Ok(());
        };
        if source.start < link.source.end {
            // At a line edge there may be no following contributor. Downstream
            // typing still belongs after the hidden '>' of an angle link.
            if edit.range.is_empty()
                && source.is_empty()
                && affinity != Some(BoundaryAffinity::Upstream)
            {
                let end = link.source.end;
                let mut syntax = self.url_adjacent_prose(end, text, ">")?;
                if syntax.ends_with([' ', '\t']) && end < self.source_byte_len() {
                    let trimmed = syntax.trim_end_matches([' ', '\t']).len();
                    let whitespace = syntax[trimmed..]
                        .replace(' ', "&#32;")
                        .replace('\t', "&#9;");
                    syntax.truncate(trimmed);
                    syntax.push_str(&whitespace);
                }
                *patch = SourcePatch::primary(end..end, self.encoding().encode_fragment(&syntax)?);
            }
            return Ok(());
        }
        let syntax = self
            .encoding()
            .decode_region(patch.replacement(), source.start)?
            .text;
        if syntax.starts_with(char::is_whitespace) {
            return Ok(());
        }
        // Replacing a gap with punctuation can also join the following
        // word. Check a bounded suffix including its leading punctuation.
        let following = if !source.is_empty() && tail.contains(')') || text.ends_with('\\') {
            let end = (source.end + 128).min(self.source_byte_len());
            let bytes = self
                .state()
                .source
                .bytes_in(source.end..end)
                .ok_or(DocumentError::AmbiguousProjection)?;
            self.encoding().decode_region(&bytes, source.end)?.text
        } else {
            String::new()
        };
        let token = syntax.split_whitespace().next().unwrap_or_default();
        let mut candidate = format!("{}{tail}{token}", link.text);
        if !source.is_empty() && token.len() == syntax.len() {
            candidate.push_str(&following);
        }
        let Some((finish, _)) = super::markdown_syntax::autolink(&candidate, 0, candidate.len())
        else {
            return Ok(());
        };
        let reference = candidate[finish..]
            .find('&')
            .and_then(|amp| super::html::markdown_reference(&candidate[finish + amp..]))
            .is_some();
        let absorbed = finish > link.text.len()
            && (tail.contains(')')
                || !text.starts_with(token)
                || text.ends_with('\\') && following.starts_with(['*', '_', '~', '\r', '\n', '|']));
        if !absorbed && !reference {
            return Ok(());
        }
        // A single space survives at the end of an ordinary paragraph,
        // including before a file's final terminator. Keep the URL bare.
        if matches!(text, " " | "\t")
            && self.projection().table_at(at - 1).is_none()
            && self
                .projection()
                .blocks_for_region(&(at - 1..at))
                .iter()
                .any(|block| block.range.end == at && block.heading_level().is_none())
        {
            *patch = SourcePatch::primary(source, self.encoding().encode_fragment(text)?);
            return Ok(());
        }

        // Completing a named reference can move the URL end backwards.
        // Keep the same target whether "&amp;" arrived at once or in pieces.
        if reference && finish < link.text.len() {
            tail.insert_str(0, &link.text[finish..]);
            link.text.truncate(finish);
            link.range.end = link.range.start + finish;
            link.source.end = link.source.start + self.encoding().encoded_text_len(&link.text);
            link.label_source = link.source.clone();
            link.destination = super::markdown_syntax::autolink(&link.text, 0, finish)
                .ok_or(DocumentError::AmbiguousProjection)?
                .1;
        }
        let insertion = self.url_adjacent_prose(source.start, text, &tail)?;
        patches.clear();
        self.delimit_url(
            &link,
            source,
            &self.encoding().encode_fragment(&insertion)?,
            patches,
        )
    }

    fn delimit_url(
        &self,
        link: &LinkSnapshot,
        source: Range<usize>,
        insertion: &[u8],
        patches: &mut Vec<SourcePatch>,
    ) -> Result<(), DocumentError> {
        let mut replacement = Vec::new();
        let insert = |at, value: &str| {
            self.encoding()
                .encode_fragment(value)
                .map(|bytes| SourcePatch::primary(at..at, bytes))
        };
        if link.destination == link.text && !link.text.contains('>') {
            let Range { start, end } = link.source.clone();
            patches.push(insert(start, "<")?);
            if end == source.start {
                replacement = self.encoding().encode_fragment(">")?;
            } else {
                patches.push(insert(end, ">")?);
            }
        } else {
            // A www. address needs an explicit destination with its scheme.
            if self
                .projection()
                .has_decoding_diagnostic_overlapping(&link.range)
            {
                return Err(DocumentError::AmbiguousProjection);
            }
            patches.push(self.canonical_autolink_patch(link, true)?);
        }
        replacement.extend_from_slice(insertion);
        patches.push(SourcePatch::primary(source, replacement));
        Ok(())
    }

    /// Once an edit would cease to be automatic-link syntax, retain its
    /// visible label and destination in the smallest explicit link construct.
    /// Ordinary edits that still parse with the requested text keep their
    /// original spelling. Each probe is bounded by the link-query budget.
    pub(crate) fn markdown_autolink_support(
        &self,
        edits: &[TextEdit],
    ) -> Result<Vec<SourcePatch>, ModelTransactionError> {
        let mut patches = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        for edit in edits {
            let Some(link) = self
                .link_at_boundary(edit.range.start, BoundaryAffinity::Downstream)?
                .filter(|link| {
                    link.editable
                        && link.destination_source.is_none()
                        && link.range.start <= edit.range.start
                        && edit.range.end <= link.range.end
                        && edit.range != link.range
                })
            else {
                continue;
            };
            if !seen.insert(link.source.start) {
                continue;
            }
            let Some(selected) =
                self.projection()
                    .source_range(edit.range.clone())
                    .filter(|source| {
                        link.source.start <= source.start && source.end <= link.source.end
                    })
            else {
                continue;
            };
            let mut candidate = self
                .state()
                .source
                .bytes_in(link.source.clone())
                .ok_or(DocumentError::AmbiguousProjection)?;
            let syntax = self.escape_markdown_source_text(selected.start, &edit.replacement)?;
            candidate.splice(
                selected.start - link.source.start..selected.end - link.source.start,
                self.encoding().encode_fragment(&syntax)?,
            );
            let mut expected = link.text.clone();
            let local = edit.range.start - link.range.start..edit.range.end - link.range.start;
            // A label whose text does not span its displayed range cannot be
            // simulated in place; fail the edit rather than index past it.
            if expected.get(local.clone()).is_none() {
                return Err(DocumentError::AmbiguousProjection.into());
            }
            expected.replace_range(local, &edit.replacement);
            let candidate = Document::from_bytes_with_file_format(
                candidate,
                self.encoding(),
                Format::Markdown,
                self.file_format(),
            )?;
            if candidate.projection().text_tree().content_eq_str(&expected) {
                continue;
            }
            let (canonical, _) =
                self.prepare_canonical_autolink(edit.range.clone(), BoundaryAffinity::Downstream)?;
            patches.extend_from_slice(canonical.summary().source_patches());
        }
        Ok(patches)
    }

    fn link_label_document(&self, link: &LinkSnapshot) -> Result<Document, DocumentError> {
        let mut bytes = self.encoding().encode_fragment("[")?;
        bytes.extend(
            self.state()
                .source
                .bytes_in(link.label_source.clone())
                .ok_or(DocumentError::AmbiguousProjection)?,
        );
        bytes.extend(self.encoding().encode_fragment("](viem-label)")?);
        Document::from_bytes_with_file_format(
            bytes,
            self.encoding(),
            Format::Markdown,
            self.file_format(),
        )
    }

    fn link_label_logical_range(
        &self,
        link: &LinkSnapshot,
        range: Range<usize>,
    ) -> Result<Range<usize>, DocumentError> {
        if range.start < link.range.start || range.end > link.range.end {
            return Err(DocumentError::UnsupportedFormatting);
        }
        Ok(range.start - link.range.start..range.end - link.range.start)
    }

    /// Slice one bounded link label through ordinary verified deletion, so
    /// retained emphasis/code scopes receive the same local delimiter repairs.
    fn link_label_fragment(
        &self,
        link: &LinkSnapshot,
        range: Range<usize>,
        unlink: bool,
    ) -> Result<Vec<u8>, ModelTransactionError> {
        if range.is_empty() {
            return Ok(Vec::new());
        }
        let mut fragment = self.link_label_document(link)?;
        let length = fragment.projection().text_tree().byte_len();
        fragment.text_point(range.start)?;
        fragment.text_point(range.end)?;
        let expected = fragment
            .projection()
            .text_tree()
            .slice(range.clone())
            .map_err(DocumentError::FormattedTextStorage)?;
        let mut edits = Vec::new();
        if range.start > 0 {
            edits.push(TextEdit::new(0..range.start, ""));
        }
        if range.end < length {
            edits.push(TextEdit::new(range.end..length, ""));
        }
        if !edits.is_empty() {
            let prepared = fragment.prepare_model_request(ModelRequest::ApplyTextEdits {
                document: fragment.id(),
                revision: fragment.revision(),
                edits,
            })?;
            fragment.commit_model_transaction(prepared)?;
        }
        if !fragment.projection().text_tree().content_eq_str(&expected) {
            return Err(DocumentError::VerificationFailed.into());
        }
        let item = fragment
            .link_snapshot_at(fragment.text_point(0)?)?
            .ok_or(DocumentError::VerificationFailed)?;
        if unlink {
            let (prepared, _) = fragment.prepare_link_edit(
                fragment.id(),
                fragment.revision(),
                LinkEditIntent::Remove { range: item.range },
            )?;
            fragment.commit_model_transaction(prepared)?;
            Ok(fragment.source_bytes())
        } else {
            fragment
                .state()
                .source
                .bytes_in(item.label_source)
                .ok_or(DocumentError::VerificationFailed.into())
        }
    }

    fn split_link_replacement(
        &self,
        link: &LinkSnapshot,
        selected: Range<usize>,
        middle: Vec<u8>,
    ) -> Result<Vec<u8>, ModelTransactionError> {
        if link.destination_source.is_none() {
            return Err(DocumentError::UnsupportedFormatting.into());
        }
        let logical = self.link_label_logical_range(link, selected)?;
        let length = self
            .link_label_document(link)?
            .projection()
            .text_tree()
            .byte_len();
        let prefix = self
            .state()
            .source
            .bytes_in(link.source.start..link.label_source.start)
            .ok_or(DocumentError::AmbiguousProjection)?;
        let suffix = self
            .state()
            .source
            .bytes_in(link.label_source.end..link.source.end)
            .ok_or(DocumentError::AmbiguousProjection)?;
        let mut replacement = Vec::new();
        if logical.start > 0 {
            replacement.extend_from_slice(&prefix);
            replacement.extend(self.link_label_fragment(link, 0..logical.start, false)?);
            replacement.extend_from_slice(&suffix);
        }
        replacement.extend_from_slice(&middle);
        if logical.end < length {
            replacement.extend(prefix);
            replacement.extend(self.link_label_fragment(link, logical.end..length, false)?);
            replacement.extend(suffix);
        }
        Ok(replacement)
    }

    fn prepare_split_link(
        &self,
        link: &LinkSnapshot,
        range: Range<usize>,
        middle: Vec<u8>,
        text: &str,
    ) -> Result<(PreparedModelTransaction, usize), ModelTransactionError> {
        let replacement = self.split_link_replacement(link, range.clone(), middle)?;
        let original = self
            .state()
            .source
            .bytes_in(link.source.clone())
            .ok_or(DocumentError::AmbiguousProjection)?;
        let prefix = original
            .iter()
            .zip(&replacement)
            .take_while(|(old, new)| old == new)
            .count();
        let suffix = original[prefix..]
            .iter()
            .rev()
            .zip(replacement[prefix..].iter().rev())
            .take_while(|(old, new)| old == new)
            .count();
        let decoded = self
            .encoding()
            .decode_region(&original, link.source.start)?;
        // Keep the patch at complete encoded scalar boundaries, while retaining
        // every unchanged label byte and its source-position identity.
        let prefix = decoded
            .scalar_spans()
            .take_while(|unit| unit.source.end <= link.source.start + prefix)
            .last()
            .map_or(0, |unit| unit.source.end - link.source.start);
        let suffix_start = decoded
            .scalar_spans()
            .find(|unit| unit.source.start >= link.source.end - suffix)
            .map_or(link.source.end, |unit| unit.source.start);
        let suffix = link.source.end - suffix_start;
        let patch = SourcePatch::primary(
            link.source.start + prefix..suffix_start,
            replacement[prefix..replacement.len() - suffix].to_vec(),
        );
        let prepared = self.prepare_text_edits_with_patch_policy(
            vec![TextEdit::new(range.clone(), text)],
            Some(vec![patch]),
            true,
        )?;
        let candidate = self.prepared_candidate_document(&prepared)?;
        let caret = range.start + text.len();
        candidate.text_point(caret)?;
        Ok((prepared, caret))
    }

    pub(crate) fn prepare_new_link_at_unlinked_caret(
        &self,
        range: Range<usize>,
        text: String,
        destination: String,
        affinity: BoundaryAffinity,
        named: Option<&StyleId>,
        values: &[(StyleProperty, StylePropertyValue)],
    ) -> Result<(PreparedModelTransaction, usize), ModelTransactionError> {
        if !range.is_empty() || !self.can_exit_link_typing(range.start, affinity) {
            return Err(DocumentError::UnsupportedFormatting.into());
        }
        let payload = FormattedTextPayload::new(&self.hard_line_snapshot(), text, Vec::new())
            .map_err(|_| DocumentError::FormattedPayloadCannotReproject)?;
        self.prepare_link_after_unlinked_typing(
            FormattedPayloadEdit::new(range, payload).with_boundary_affinity(affinity),
            named,
            values,
            destination,
        )
    }

    fn prepare_link_selection_removal(
        &self,
        range: Range<usize>,
    ) -> Result<(PreparedModelTransaction, usize), ModelTransactionError> {
        if !self.is_modifiable()
            || self.is_read_only()
            || !self.format().is_markdown()
            || range.is_empty()
            || range.len() > MAX_LINK_QUERY_BYTES / 2
        {
            return Err(DocumentError::UnsupportedFormatting.into());
        }
        let link = self
            .link_snapshot_at(self.text_point(range.start)?)?
            .filter(|link| link.editable && range.end <= link.range.end)
            .ok_or(DocumentError::UnsupportedFormatting)?;
        if range == link.range {
            return self.prepare_link_edit(
                self.id(),
                self.revision(),
                LinkEditIntent::Remove { range },
            );
        }
        if link.destination_source.is_none() {
            return self.prepare_autolink_selection_removal(range);
        }
        let logical = self.link_label_logical_range(&link, range.clone())?;
        let middle = self.link_label_fragment(&link, logical, true)?;
        let text = self
            .projection()
            .text_tree()
            .slice(range.clone())
            .map_err(DocumentError::FormattedTextStorage)?;
        let (prepared, caret) = self.prepare_split_link(&link, range.clone(), middle, &text)?;
        let candidate = self.prepared_candidate_document(&prepared)?;
        if candidate
            .projection()
            .style_spans_for_region(&range)
            .iter()
            .any(|span| {
                span.application == StyleApplication::Automatic("Link".into())
                    && span.range.start < range.end
                    && range.start < span.range.end
            })
        {
            return Err(DocumentError::VerificationFailed.into());
        }

        Ok((prepared, caret))
    }

    pub(crate) fn prepare_unlinked_typing_boundary(
        &self,
        range: Range<usize>,
    ) -> Result<(PreparedModelTransaction, usize), ModelTransactionError> {
        let link = self
            .link_snapshot_at(self.text_point(range.start)?)?
            .ok_or(DocumentError::UnsupportedFormatting)?;
        let logical = self.link_label_logical_range(&link, range.clone())?;
        let middle = self.link_label_fragment(&link, logical, true)?;
        let text = self
            .projection()
            .text_tree()
            .slice(range.clone())
            .map_err(DocumentError::FormattedTextStorage)?;
        let (prepared, _) = self.prepare_split_link(&link, range.clone(), middle, &text)?;
        Ok((prepared, range.start))
    }

    pub(crate) fn prepare_insertion_without_link(
        &self,
        edit: FormattedPayloadEdit,
        named: Option<&StyleId>,
        values: &[(StyleProperty, StylePropertyValue)],
        inherited: Option<&super::ReplacementTypingContext>,
    ) -> Result<(PreparedModelTransaction, usize, usize), ModelTransactionError> {
        self.validate_typing_payload(&edit)?;
        // Replacement consumes the first selected character regardless of the
        // previous insertion side, just like ordinary replacement inheritance.
        let affinity = if edit.range.is_empty() {
            edit.boundary_affinity
                .unwrap_or(BoundaryAffinity::Downstream)
        } else {
            BoundaryAffinity::Downstream
        };
        let edit = edit.with_boundary_affinity(affinity);
        let Some(link) = self.link_at_boundary(edit.range.start, affinity)? else {
            return self.prepare_typing_without_automatic_links(edit, named, values, inherited);
        };
        if !self.can_exit_link_typing(edit.range.start, affinity) || edit.range.end > link.range.end
        {
            return Err(DocumentError::UnsupportedFormatting.into());
        }
        if link.destination_source.is_none() {
            return self.prepare_typing_after_canonical_link(edit, named, values);
        }
        let (prepared, caret, start) = self.prepare_typing_after_link_split(edit, named, values)?;
        let candidate = self.prepared_candidate_document(&prepared)?;
        if candidate.link_at(candidate.text_point(start)?)?.is_some() {
            return Err(DocumentError::VerificationFailed.into());
        }
        let actual =
            crate::layout::DocumentLayoutStyles::character_at(candidate.projection(), start, false)
                .map_err(|_| DocumentError::VerificationFailed)?;
        let requested = self.validate_typing_properties(values)?;
        if requested.bold.is_some_and(|value| value != actual.bold)
            || requested.slant.is_some_and(|value| value != actual.slant)
            || requested
                .strikethrough
                .is_some_and(|value| value != actual.strikethrough)
            || named.is_some_and(|style| style.0 == "Code")
                && !candidate.is_code_at(start, BoundaryAffinity::Downstream)?
        {
            return Err(DocumentError::VerificationFailed.into());
        }
        Ok((prepared, caret, start))
    }

    pub(super) fn html_link_opening(&self, destination: &str) -> Result<Vec<u8>, DocumentError> {
        let escaped = destination
            .replace('&', "&amp;")
            .replace('"', "&quot;")
            .replace('<', "&lt;")
            .replace('>', "&gt;");
        self.encoding()
            .encode_fragment(&format!(r#"<a href="{escaped}">"#))
    }

    pub fn can_insert_link(&self, range: Range<usize>) -> bool {
        if !self.format().is_markdown()
            || !self.is_modifiable()
            || self.is_read_only()
            || range.start > range.end
            || range.len() > MAX_LINK_QUERY_BYTES / 2
            || self.text_point(range.start).is_err()
            || self.text_point(range.end).is_err()
            || self
                .projection()
                .markdown_replacement_begins_in_code(&range)
            || self
                .projection()
                .has_decoding_diagnostic_overlapping(&range)
        {
            return false;
        }
        let Ok(text) = self.projection().text_tree().slice(range.clone()) else {
            return false;
        };
        if text.contains(['\n', '\r']) {
            return false;
        }
        if self
            .projection()
            .blocks_for_region(&range)
            .iter()
            .any(|block| {
                (block.markdown_html
                    && !self.raw_table_prose(&range)
                    && !self.is_standalone_html_image_edge(&range, block))
                    || block.thematic_break
            })
        {
            return false;
        }
        if self
            .projection()
            .style_spans_for_region(&range)
            .iter()
            .any(|span| {
                span.application == StyleApplication::Automatic("Link".into())
                    && if range.is_empty() {
                        span.range.start < range.start && range.start < span.range.end
                    } else {
                        span.range.start < range.end && range.start < span.range.end
                    }
            })
        {
            return false;
        }
        self.projection().source_range(range).is_some()
    }

    /// Prepare exact local source patches, then verify the requested label,
    /// destination and surrounding visible text before any history publication.
    pub fn prepare_link_edit(
        &self,
        document: DocumentId,
        revision: Revision,
        intent: LinkEditIntent,
    ) -> Result<(PreparedModelTransaction, usize), ModelTransactionError> {
        self.require_modifiable()?;
        if document != self.id() {
            return Err(DocumentError::WrongDocument.into());
        }
        if revision != self.revision() {
            return Err(DocumentError::WrongSnapshot {
                expected: self.revision(),
                actual: revision,
            }
            .into());
        }
        if !self.is_modifiable() || self.is_read_only() || !self.format().is_markdown() {
            return Err(DocumentError::UnsupportedFormatting.into());
        }
        if let LinkEditIntent::RemoveSelection { range } = intent {
            return self.prepare_link_selection_removal(range);
        }
        let (range, text, destination, remove, existing) = match intent {
            LinkEditIntent::Insert {
                range,
                text,
                destination,
            } => {
                if !self.can_insert_link(range.clone()) {
                    return Err(DocumentError::UnsupportedFormatting.into());
                }
                (range, text, destination, false, None)
            }
            LinkEditIntent::Edit {
                range,
                text,
                destination,
            } => {
                let link = self.edited_link(&range)?;
                (range, text, destination, false, Some(link))
            }
            LinkEditIntent::Remove { range } => {
                let link = self.edited_link(&range)?;
                (range, link.text.clone(), String::new(), true, Some(link))
            }
            LinkEditIntent::RemoveSelection { .. } => unreachable!("handled above"),
        };
        if (!remove && text.is_empty())
            || text.len() + destination.len() > MAX_LINK_QUERY_BYTES / 2
            || text.contains(['\n', '\r'])
            || destination.chars().any(char::is_control)
        {
            return Err(DocumentError::UnsupportedFormatting.into());
        }
        if !remove
            && existing
                .as_ref()
                .is_some_and(|link| link.text == text && link.destination == destination)
        {
            return Ok((
                self.prepare_reprojected_source_patches(Vec::new())?,
                range.end,
            ));
        }
        let old_text = self
            .projection()
            .text_tree()
            .slice(range.clone())
            .map_err(DocumentError::FormattedTextStorage)?;
        let mut source_range = existing
            .as_ref()
            .map(|link| link.source.clone())
            .or_else(|| self.projection().source_range(range.clone()))
            .ok_or(DocumentError::AmbiguousProjection)?;
        if existing.is_none() && range.is_empty() {
            // An adjacent link is a new owner, not text inserted into the
            // existing label. Its outer source boundary includes the hidden
            // brackets/destination which an ordinary caret insertion omits.
            if let Some(link) = self
                .link_at_boundary(range.start, BoundaryAffinity::Downstream)?
                .filter(|link| link.editable && link.range.start == range.start)
            {
                source_range = link.source.start..link.source.start;
            } else if let Some(link) = self
                .link_at_boundary(range.start, BoundaryAffinity::Upstream)?
                .filter(|link| link.editable && link.range.end == range.start)
            {
                source_range = link.source.end..link.source.end;
            }
        }
        let raw_cell = existing.is_none() && self.raw_table_prose(&range);
        let preserved_label = if let Some(link) = &existing {
            (text == link.text).then(|| link.label_source.clone())
        } else if text == old_text {
            Some(source_range.clone())
        } else {
            None
        };
        let label_bytes = if let Some(label) = preserved_label {
            self.state()
                .source
                .bytes_in(label)
                .ok_or(DocumentError::InternalInconsistency)?
        } else if let Some(link) = existing
            .as_ref()
            .filter(|link| link.destination_source.is_some() && !link.text.is_empty())
        {
            self.replacement_link_label(link, &text)?
        } else if raw_cell {
            self.encoding()
                .encode_fragment(&self.html_cell_literal(&text))?
        } else {
            self.encoding().encode_fragment(&escape_label(&text))?
        };
        let mut replacement = Vec::new();
        if let Some(link) = &existing {
            if link.destination_source.is_none() {
                let label = self.encoding().encode_fragment(&escape_label(&text))?;
                if !remove {
                    replacement.extend(self.encoding().encode_fragment("[")?);
                }
                replacement.extend(label);
                if !remove {
                    replacement.extend(
                        self.encoding().encode_fragment(&format!(
                            "](<{}>)",
                            escape_destination(&destination)
                        ))?,
                    );
                }
            } else if !remove {
                let dest = link
                    .destination_source
                    .clone()
                    .ok_or(DocumentError::UnsupportedFormatting)?;
                replacement.extend(
                    self.state()
                        .source
                        .bytes_in(source_range.start..link.label_source.start)
                        .ok_or(DocumentError::InternalInconsistency)?,
                );
                replacement.extend(label_bytes);
                replacement.extend(
                    self.state()
                        .source
                        .bytes_in(link.label_source.end..dest.start)
                        .ok_or(DocumentError::InternalInconsistency)?,
                );
                if destination == link.destination {
                    replacement.extend(
                        self.state()
                            .source
                            .bytes_in(dest.clone())
                            .ok_or(DocumentError::InternalInconsistency)?,
                    );
                } else {
                    replacement.extend(
                        self.encoding()
                            .encode_fragment(&format!("<{}>", escape_destination(&destination)))?,
                    );
                }
                replacement.extend(
                    self.state()
                        .source
                        .bytes_in(dest.end..source_range.end)
                        .ok_or(DocumentError::InternalInconsistency)?,
                );
            } else {
                let label = self.encoding().decode_region(&label_bytes, 0)?.text;
                let protected = protect_unlinked_label(&label);
                replacement.extend(self.encoding().encode_fragment(&protected)?);
            }
        } else if raw_cell {
            replacement.extend(self.html_link_opening(&destination)?);
            replacement.extend(label_bytes);
            replacement.extend(self.encoding().encode_fragment("</a>")?);
        } else {
            replacement.extend(self.encoding().encode_fragment("[")?);
            replacement.extend(label_bytes);
            replacement.extend(
                self.encoding()
                    .encode_fragment(&format!("](<{}>)", escape_destination(&destination)))?,
            );
        }
        let mut link_source_start = source_range.start;
        if !raw_cell && existing.is_none() && text == old_text {
            if let Some((source, balanced, start)) = self.wrapped_inline_source(
                &range,
                "[",
                &format!("](<{}>)", escape_destination(&destination)),
            )? {
                source_range = source;
                replacement = balanced;
                link_source_start = start;
            }
        }
        let expected_replacement = text.clone();
        // The shared authored-syntax path verifies a persistent text splice and
        // reparses the affected region, preserving unrelated document storage.
        let authored = source_range.start == link_source_start;
        let prepared = self.prepare_text_edits_with_patch_policy(
            vec![TextEdit::new(range.clone(), expected_replacement.clone())],
            Some(vec![SourcePatch::primary(
                source_range.clone(),
                replacement.clone(),
            )]),
            true,
        )?;
        if authored {
            link_source_start = prepared
                .summary()
                .authored_source_start(&source_range, &replacement);
        }
        let candidate = self.prepared_candidate_document(&prepared)?;
        if candidate
            .projection()
            .text_tree()
            .slice(range.start..range.start + expected_replacement.len())
            .map_err(DocumentError::FormattedTextStorage)?
            != expected_replacement
        {
            return Err(DocumentError::VerificationFailed.into());
        }
        if !remove {
            let at = range.start;
            let link = candidate
                .link_snapshot_at(candidate.text_point(at)?)?
                .ok_or(DocumentError::VerificationFailed)?;
            if link.destination != destination
                || link.text != text
                || if raw_cell {
                    link.range != (range.start..range.start + text.len())
                } else {
                    link.source.start != link_source_start
                }
            {
                return Err(DocumentError::VerificationFailed.into());
            }
        }
        let caret = range.start + expected_replacement.len();
        self.prepared_text_point(&prepared, caret)?;
        Ok((prepared, caret))
    }

    /// Run the existing semantic replacement policy on a bounded inline
    /// fragment. The wrapper keeps label punctuation in inline context and
    /// supplies a stable owner while the first character's styles are retained.
    pub(super) fn reference_label_replacement(
        &self,
        range: Range<usize>,
        text: &str,
    ) -> Result<Vec<u8>, ModelTransactionError> {
        let reference = self
            .projection()
            .inline_references_for_region(&range)
            .into_iter()
            .find(|r| r.range == range)
            .ok_or(DocumentError::UnsupportedFormatting)?;
        let link = LinkSnapshot {
            range,
            text: String::new(),
            destination: reference.destination,
            source: reference.source,
            label_source: reference.label_source,
            destination_source: None,
            editable: true,
        };
        self.replacement_link_label(&link, text)
    }

    fn replacement_link_label(
        &self,
        link: &LinkSnapshot,
        text: &str,
    ) -> Result<Vec<u8>, ModelTransactionError> {
        let mut bytes = self.encoding().encode_fragment("[")?;
        bytes.extend(
            self.state()
                .source
                .bytes_in(link.label_source.clone())
                .ok_or(DocumentError::InternalInconsistency)?,
        );
        bytes.extend(self.encoding().encode_fragment("](viem-label)")?);
        let mut fragment = Document::from_bytes_with_file_format(
            bytes,
            self.encoding(),
            Format::Markdown,
            self.file_format(),
        )?;
        let range = 0..fragment.projection().text_tree().byte_len();
        let inherited = fragment.replacement_typing_context(range.clone())?;
        let payload = FormattedTextPayload::new(&fragment.hard_line_snapshot(), text, Vec::new())
            .map_err(|_| DocumentError::FormattedPayloadCannotReproject)?;
        let (prepared, _, _) = fragment.prepare_insertion_with_typing_context(
            FormattedPayloadEdit::new(range, payload),
            None,
            &[],
            inherited.as_ref(),
        )?;
        fragment.commit_model_transaction(prepared)?;
        let label = fragment
            .link_snapshot_at(fragment.text_point(0)?)?
            .ok_or(DocumentError::VerificationFailed)?;
        if label.text != text {
            return Err(DocumentError::VerificationFailed.into());
        }
        fragment
            .state()
            .source
            .bytes_in(label.label_source)
            .ok_or(DocumentError::VerificationFailed.into())
    }

    /// Explicit navigation and destination-picker queries share fragment names.
    /// Passive caret refresh never enumerates headings.
    fn visit_link_headings(
        &self,
        byte_budget: usize,
        mut visit: impl FnMut(LinkHeading) -> bool,
    ) -> Result<bool, DocumentError> {
        if !self.format().is_markdown() {
            return Ok(false);
        }
        let mut slugs = std::collections::HashMap::<String, usize>::new();
        let mut index = 0;
        let mut decoded_bytes = 0usize;
        while let Some((found, block)) = self.projection().heading_after(index) {
            index = found + 1;
            let level = match block.kind {
                BlockKind::Heading(level) => level,
                _ => block
                    .style
                    .heading_level()
                    .ok_or(DocumentError::AmbiguousProjection)?,
            };
            let source_start = self
                .projection()
                .source_insertion_point(block.range.start, true)
                .ok_or(DocumentError::AmbiguousProjection)?;
            let source_end = self
                .projection()
                .source_insertion_point(block.range.end, false)
                .ok_or(DocumentError::AmbiguousProjection)?;
            let lines = &self.state().source_hard_lines;
            let first = lines
                .line_at_offset(source_start)
                .and_then(|line| lines.get(line))
                .ok_or(DocumentError::AmbiguousProjection)?;
            let last = lines
                .line_at_offset(source_end.saturating_sub(1).max(source_start))
                .and_then(|line| lines.get(line))
                .ok_or(DocumentError::AmbiguousProjection)?;
            let source = first.start..last.end;
            decoded_bytes = decoded_bytes.saturating_add(source.len());
            if decoded_bytes > byte_budget {
                return Ok(true);
            }
            let bytes = self
                .state()
                .source
                .bytes_in(source.clone())
                .ok_or(DocumentError::AmbiguousProjection)?;
            let decoded = self.encoding().decode_region(&bytes, source.start)?;
            let input = super::line_endings::normalize(&decoded, self.file_format());
            // Each owner is already classified as a heading. Remove its local
            // list/quote prefix so a nested heading parses independently of its
            // unvisited ancestors. Authored body whitespace remains escaped.
            let body = input
                .text
                .lines()
                .map(|line| {
                    let line = &line[super::markdown_quotes::prefix(line)..];
                    let line = line.trim_start_matches([' ', '\t']);
                    let prefix = super::markdown_blocks::marker_prefix_length(line).unwrap_or(0);
                    &line[prefix..]
                })
                .collect::<Vec<_>>()
                .join("\n");
            let mut label = String::new();
            use pulldown_cmark::{Event, Options};
            for event in pulldown_cmark::Parser::new_ext(&body, Options::ENABLE_STRIKETHROUGH) {
                match event {
                    Event::Text(text) | Event::Code(text) => label.push_str(&text),
                    Event::SoftBreak | Event::HardBreak => label.push(' '),
                    _ => {}
                }
            }
            let slug = unique_heading_slug(&label, &mut slugs);
            if !visit(LinkHeading {
                text: label,
                destination: format!("#{slug}"),
                level,
                offset: block.range.start,
            }) {
                break;
            }
        }
        Ok(false)
    }

    pub(crate) fn link_fragment_source_line(fragment: &str) -> Option<usize> {
        let ordinal = |digits: &str| {
            (!digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit()))
                .then(|| digits.parse::<usize>().ok()?.checked_sub(1))
                .flatten()
        };
        let digits = fragment.strip_prefix('L')?;
        if let Some((first, last)) = digits.split_once("-L") {
            let first = ordinal(first)?;
            let last = ordinal(last)?;
            return (first <= last).then_some(first);
        }
        ordinal(digits)
    }

    /// Literal Markdown (Code with the Markdown language) has no formatted
    /// heading blocks. Explicit navigation resolves its GitHub heading
    /// fragments from source with the same names as Preview, placing the
    /// caret at the start of the heading's first physical line.
    pub fn find_markdown_source_fragment(
        &self,
        fragment: &str,
    ) -> Result<Option<usize>, DocumentError> {
        use pulldown_cmark::{Event, Options, Tag, TagEnd};
        if fragment.is_empty() {
            return Ok(Some(0));
        }
        let bytes = self.state().source.bytes();
        let decoded = self.encoding().decode(&bytes)?;
        let input = super::line_endings::normalize(&decoded, self.file_format());
        let grammar = super::markdown_syntax::grammar_text(&input);
        let parse_start =
            super::markdown_front_matter::recognize(&grammar).map_or(0, |front| front.range.end);
        let mut slugs = std::collections::HashMap::<String, usize>::new();
        let mut heading: Option<(usize, String)> = None;
        let options = Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TABLES;
        for (event, range) in
            pulldown_cmark::Parser::new_ext(&grammar[parse_start..], options).into_offset_iter()
        {
            match event {
                Event::Start(Tag::Heading { .. }) => {
                    heading = Some((range.start + parse_start, String::new()))
                }
                Event::Text(value) | Event::Code(value) => {
                    if let Some((_, label)) = heading.as_mut() {
                        label.push_str(&value);
                    }
                }
                Event::SoftBreak | Event::HardBreak => {
                    if let Some((_, label)) = heading.as_mut() {
                        label.push(' ');
                    }
                }
                Event::End(TagEnd::Heading(_)) => {
                    let Some((start, label)) = heading.take() else {
                        continue;
                    };
                    if unique_heading_slug(&label, &mut slugs) != fragment {
                        continue;
                    }
                    let line = input
                        .endings
                        .partition_point(|ending| ending.normalized.start < start);
                    return self
                        .state()
                        .source_hard_lines
                        .get(line)
                        .map(|range| self.visible_point_for_source(range.start, true))
                        .transpose();
                }
                _ => {}
            }
        }
        Ok(None)
    }

    pub fn find_link_fragment(&self, fragment: &str) -> Result<Option<usize>, DocumentError> {
        if let Some(line) = Self::link_fragment_source_line(fragment) {
            return self
                .state()
                .source_hard_lines
                .get(line)
                .map(|range| self.visible_point_for_source(range.start, true))
                .transpose();
        }
        if !self.format().is_markdown() {
            return Ok(None);
        }
        if fragment.is_empty() {
            return Ok(Some(0));
        }
        let mut result = None;
        self.visit_link_headings(usize::MAX, |heading| {
            if heading.destination.strip_prefix('#') == Some(fragment) {
                result = Some(heading.offset);
                false
            } else {
                true
            }
        })?;
        Ok(result)
    }

    /// An explicit picker request, with finite native menu/label retention.
    pub fn link_headings(&self) -> Result<LinkHeadingList, DocumentError> {
        let mut result = LinkHeadingList {
            headings: Vec::new(),
            truncated: false,
        };
        let mut retained = 0usize;
        let input_truncated = self.visit_link_headings(256 * 1024, |heading| {
            // Empty headings still participate in fragment numbering, but
            // offer no label to choose in the destination picker.
            if heading.text.trim().is_empty() {
                return true;
            }
            retained = retained
                .saturating_add(heading.text.len())
                .saturating_add(heading.destination.len());
            if result.headings.len() == 1024 || retained > 256 * 1024 {
                result.truncated = true;
                return false;
            }
            result.headings.push(heading);
            true
        })?;
        result.truncated |= input_truncated;
        Ok(result)
    }
}

/// GitHub's heading anchor: lowercase, spaces to hyphens, punctuation other
/// than `-` and `_` removed, with `-1`, `-2`, ... for repeated names.
fn unique_heading_slug(
    label: &str,
    slugs: &mut std::collections::HashMap<String, usize>,
) -> String {
    let base: String = label
        .trim()
        .to_lowercase()
        .chars()
        .filter_map(|ch| {
            if ch == ' ' {
                Some('-')
            } else if ch == '-' || ch == '_' || ch.is_alphanumeric() {
                Some(ch)
            } else {
                None
            }
        })
        .collect();
    let mut slug = base.clone();
    while slugs.contains_key(&slug) {
        let suffix = slugs.entry(base.clone()).or_default();
        *suffix += 1;
        slug = format!("{base}-{suffix}");
    }
    slugs.insert(slug.clone(), 0);
    slug
}

/// Preserve label formatting while preventing bare URLs from relinking on removal.
pub(super) fn protect_unlinked_label(label: &str) -> String {
    let mut protected = label.to_owned();
    let code: Vec<_> = pulldown_cmark::Parser::new(label)
        .into_offset_iter()
        .filter_map(|(event, range)| {
            matches!(event, pulldown_cmark::Event::Code(_)).then_some(range)
        })
        .collect();
    let mut links = Vec::new();
    let mut consumed = 0;
    for (at, _) in label.char_indices() {
        if at < consumed || code.iter().any(|range| range.contains(&at)) {
            continue;
        }
        if let Some((end, _)) = super::markdown_syntax::autolink(label, at, label.len()) {
            links.push(at..end);
            consumed = end;
        }
    }
    for range in links.iter().rev() {
        protected.replace_range(range.clone(), &escape_label(&label[range.clone()]));
    }
    protected
}
