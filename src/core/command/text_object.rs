//! Resolution of Vim text objects into checked, half-open UTF-8 ranges.

use std::ops::Range;

use unicode_segmentation::UnicodeSegmentation;

use crate::document::{Grapheme, HardLineSnapshot};

use super::delimiter_match::{find_delimiter, DelimiterSearch, MatchRules};
use super::options::KeywordSet;
use super::text::{is_east_asian_sentence_terminator, is_sentence_closer, is_sentence_terminator};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TextObjectScope {
    Inner,
    Around,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TextObjectKind {
    Word,
    BigWord,
    Sentence,
    Paragraph,
    Quote(QuoteKind),
    Pair(PairKind),
    /// `it`/`at`: an HTML or XML tag block in literal text.
    Tag,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum QuoteKind {
    Double,
    Single,
    Backtick,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PairKind {
    Parentheses,
    Brackets,
    Braces,
    Angles,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TextObject {
    pub scope: TextObjectScope,
    pub kind: TextObjectKind,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TextObjectError {
    ZeroCount,
    CursorOutOfBounds(usize),
    CursorNotGraphemeBoundary(usize),
    ResultNotGraphemeBoundary(usize),
    NotFound,
}

impl TextObjectKind {
    /// Translate the key following `i` or `a` in Vim's text-object grammar.
    pub fn from_vim_key(key: char) -> Option<Self> {
        match key {
            'w' => Some(Self::Word),
            'W' => Some(Self::BigWord),
            's' => Some(Self::Sentence),
            'p' => Some(Self::Paragraph),
            '"' => Some(Self::Quote(QuoteKind::Double)),
            '\'' => Some(Self::Quote(QuoteKind::Single)),
            '`' => Some(Self::Quote(QuoteKind::Backtick)),
            '(' | ')' | 'b' => Some(Self::Pair(PairKind::Parentheses)),
            '[' | ']' => Some(Self::Pair(PairKind::Brackets)),
            '{' | '}' | 'B' => Some(Self::Pair(PairKind::Braces)),
            '<' | '>' => Some(Self::Pair(PairKind::Angles)),
            't' => Some(Self::Tag),
            _ => None,
        }
    }
}

pub(super) fn resolve_document_text_object(
    document: &crate::document::Document,
    cursor: usize,
    object: TextObject,
    count: usize,
    keywords: &KeywordSet,
    rules: MatchRules,
) -> Result<Range<usize>, TextObjectError> {
    let lines = document.hard_line_snapshot();
    if object.kind != TextObjectKind::Paragraph || !document.format().is_markdown() {
        return resolve_text_object_with_keywords(
            || document.projection().scan_text(),
            &lines,
            cursor,
            object,
            count,
            keywords,
            rules,
        );
    }
    validate_cursor(&lines, cursor, count)?;
    let mut range = document
        .paragraph_range_at(cursor)
        .map_err(|_| TextObjectError::NotFound)?;
    for _ in 1..count {
        let at = lines
            .next_grapheme_boundary(range.end)
            .ok_or(TextObjectError::NotFound)?;
        range.end = document
            .paragraph_range_at(at)
            .map_err(|_| TextObjectError::NotFound)?
            .end;
    }
    if object.scope == TextObjectScope::Around {
        if let Some(after) = lines.next_grapheme_boundary(range.end) {
            range.end = after;
        } else if let Some(before) = lines.previous_grapheme_boundary(range.start) {
            range.start = before;
        }
    }
    Ok(range)
}

/// Resolve an object in one immutable projection. Both the cursor and returned
/// range use formatted UTF-8 byte offsets and legal grapheme boundaries.
pub fn resolve_text_object(
    text: &str,
    lines: &HardLineSnapshot,
    cursor: usize,
    object: TextObject,
    count: usize,
) -> Result<Range<usize>, TextObjectError> {
    resolve_text_object_with_keywords(
        || text,
        lines,
        cursor,
        object,
        count,
        &KeywordSet::default(),
        MatchRules::default(),
    )
}

fn resolve_text_object_with_keywords<S: std::ops::Deref<Target = str>>(
    text: impl FnOnce() -> S,
    lines: &HardLineSnapshot,
    cursor: usize,
    object: TextObject,
    count: usize,
    keywords: &KeywordSet,
    rules: MatchRules,
) -> Result<Range<usize>, TextObjectError> {
    validate_cursor(lines, cursor, count)?;
    let range = match object.kind {
        TextObjectKind::Word | TextObjectKind::BigWord => resolve_word(
            lines,
            cursor,
            object.scope,
            count,
            object.kind == TextObjectKind::BigWord,
            keywords,
        ),
        TextObjectKind::Sentence => resolve_sentence(lines, cursor, object.scope, count),
        TextObjectKind::Paragraph => resolve_paragraph(lines, cursor, object.scope, count),
        TextObjectKind::Quote(kind) => resolve_quote(lines, cursor, object.scope, count, kind),
        // Nested delimiters and tags may require the full projection.
        TextObjectKind::Pair(kind) => {
            resolve_pair(&text(), lines, cursor, object.scope, count, kind, rules)
        }
        TextObjectKind::Tag => resolve_tag_block(&text(), cursor, object.scope, count),
    }
    .ok_or(TextObjectError::NotFound)?;
    validate_result(range, |at| lines.is_text_grapheme_boundary(at))
}

fn validate_cursor(
    lines: &HardLineSnapshot,
    cursor: usize,
    count: usize,
) -> Result<(), TextObjectError> {
    if count == 0 {
        return Err(TextObjectError::ZeroCount);
    }
    if cursor > lines.text_length() {
        return Err(TextObjectError::CursorOutOfBounds(cursor));
    }
    if !lines.is_text_grapheme_boundary(cursor) {
        return Err(TextObjectError::CursorNotGraphemeBoundary(cursor));
    }
    Ok(())
}

fn validate_result(
    range: Range<usize>,
    is_boundary: impl Fn(usize) -> bool,
) -> Result<Range<usize>, TextObjectError> {
    if !is_boundary(range.start) {
        return Err(TextObjectError::ResultNotGraphemeBoundary(range.start));
    }
    if !is_boundary(range.end) {
        return Err(TextObjectError::ResultNotGraphemeBoundary(range.end));
    }
    Ok(range)
}

fn is_grapheme_boundary(text: &str, at: usize) -> bool {
    at == text.len()
        || text
            .grapheme_indices(true)
            .any(|(boundary, _)| boundary == at)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum WordClass {
    Space,
    Keyword,
    Punctuation,
}

fn word_class(item: &Grapheme<'_>, big: bool, keywords: &KeywordSet) -> WordClass {
    let ch = item.first;
    // A space with combining marks is not all whitespace. CRLF is the only
    // whitespace cluster containing more than one scalar.
    if ch.is_whitespace() && (item.range.len() == ch.len_utf8() || item.matches("\r\n")) {
        WordClass::Space
    } else if big || keywords.contains(ch) {
        WordClass::Keyword
    } else {
        WordClass::Punctuation
    }
}

/// Pointer word selection stays on the hit line and respects logical item
/// boundaries. A line's trailing boundary selects its final word.
pub(super) fn pointer_word_range(lines: &HardLineSnapshot, offset: usize) -> Option<Range<usize>> {
    let line = lines.line_at_offset(offset).ok()?.content_range();
    if line.is_empty() {
        return Some(line);
    }
    let at = if offset == line.end {
        lines.previous_grapheme_boundary(offset)?
    } else {
        offset
    };
    word_range(
        lines.logical_graphemes(at, line.start),
        lines.logical_graphemes(at, line.end),
        TextObjectScope::Inner,
        1,
        false,
        &KeywordSet::default(),
    )
}

fn resolve_word(
    lines: &HardLineSnapshot,
    cursor: usize,
    scope: TextObjectScope,
    count: usize,
    big: bool,
    keywords: &KeywordSet,
) -> Option<Range<usize>> {
    let mut bounds = 0..lines.text_length();
    // A single word on whitespace must leave adjacent line breaks intact.
    if count == 1
        && lines
            .text_graphemes(cursor, bounds.end)
            .next()
            .is_none_or(|item| word_class(&item, big, keywords) == WordClass::Space)
    {
        bounds = lines.line_at_offset(cursor).ok()?.content_range();
        if bounds.is_empty() {
            return Some(bounds);
        }
    }
    let at = if cursor == bounds.end {
        lines.previous_text_grapheme_boundary(cursor)?
    } else {
        cursor
    };
    word_range(
        lines.text_graphemes(at, bounds.start),
        lines.text_graphemes(at, bounds.end),
        scope,
        count,
        big,
        keywords,
    )
}

/// Keep just one lookahead grapheme on each side, even when the neighboring
/// run extends to the other end of the document.
fn word_range<'a>(
    before: impl Iterator<Item = Grapheme<'a>>,
    mut after: impl Iterator<Item = Grapheme<'a>>,
    scope: TextObjectScope,
    count: usize,
    big: bool,
    keywords: &KeywordSet,
) -> Option<Range<usize>> {
    let class = |item: &Grapheme<'_>| word_class(item, big, keywords);
    let mut before = before.map(|g| (g.range.start, class(&g))).peekable();
    let hit = after.next()?;
    let first = class(&hit);
    let mut after = after.map(|g| (g.range.end, class(&g))).peekable();
    let mut start = take_run(&mut before, first).unwrap_or(hit.range.start);
    let mut end = take_run(&mut after, first).unwrap_or(hit.range.end);
    if first == WordClass::Space {
        if scope == TextObjectScope::Inner && count == 1 {
            return Some(start..end);
        }
        if after.peek().is_none() {
            let previous = before.peek()?.1;
            return Some(take_run(&mut before, previous)?..end);
        }
    }
    let selected = usize::from(first != WordClass::Space);
    for _ in selected..count {
        take_run(&mut after, WordClass::Space);
        let next = after.peek()?.1;
        end = take_run(&mut after, next)?;
    }
    if scope == TextObjectScope::Around {
        if let Some(trailing) = take_run(&mut after, WordClass::Space) {
            end = trailing;
        } else if first != WordClass::Space {
            start = take_run(&mut before, WordClass::Space).unwrap_or(start);
        }
    }
    Some(start..end)
}

fn take_run(
    items: &mut std::iter::Peekable<impl Iterator<Item = (usize, WordClass)>>,
    class: WordClass,
) -> Option<usize> {
    let mut edge = None;
    while let Some((at, _)) = items.next_if(|(_, next)| *next == class) {
        edge = Some(at);
    }
    edge
}

/// Walk scalar-aligned fragments without copying a long hard line.
fn characters(
    lines: &HardLineSnapshot,
    range: Range<usize>,
) -> impl Iterator<Item = (usize, char)> + '_ {
    let mut at = range.start;
    std::iter::from_fn(move || {
        if at == range.end {
            return None;
        }
        let start = at;
        let chunk = lines.byte_chunk_at(start);
        at += chunk.len().min(range.end - start);
        let text = std::str::from_utf8(&chunk[..at - start]).expect("scalar-aligned text");
        Some(text.char_indices().map(move |(i, ch)| (start + i, ch)))
    })
    .flatten()
}

fn is_blank_line(lines: &HardLineSnapshot, index: usize) -> bool {
    let content = lines.line(index).unwrap().content_range();
    // Literal LF in a forced-Mac hard line is content, not a paragraph break.
    characters(lines, content).all(|(_, ch)| ch != '\n' && ch.is_whitespace())
}

/// Start in the cursor's paragraph or the next one. With only whitespace
/// remaining, fall back to the last object before the cursor.
fn paragraph_spans(
    lines: &HardLineSnapshot,
    cursor: usize,
    kind: TextObjectKind,
) -> Option<impl Iterator<Item = Range<usize>> + '_> {
    let current = lines.line_at_offset(cursor).ok()?.index();
    let limit = lines.line_count();
    let mut index = (current..limit).chain((0..current).rev()).find(|&i| {
        let content = lines.line(i).unwrap().content_range();
        characters(lines, content)
            .any(|(_, ch)| !ch.is_whitespace() || (kind == TextObjectKind::Paragraph && ch == '\n'))
    })?;
    while index > 0 && !is_blank_line(lines, index - 1) {
        index -= 1;
    }
    Some(std::iter::from_fn(move || {
        index = (index..limit).find(|&i| !is_blank_line(lines, i))?;
        let start = lines.line(index)?.content_range().start;
        index += 1;
        while index < limit && !is_blank_line(lines, index) {
            index += 1;
        }
        Some(start..lines.line(index - 1)?.content_range().end)
    }))
}

fn resolve_paragraph(
    lines: &HardLineSnapshot,
    cursor: usize,
    scope: TextObjectScope,
    count: usize,
) -> Option<Range<usize>> {
    let mut paragraphs = paragraph_spans(lines, cursor, TextObjectKind::Paragraph)?;
    let mut range = paragraphs.next()?;
    if range.end <= cursor {
        range = paragraphs.next().unwrap_or(range);
    }
    for _ in 1..count {
        range.end = paragraphs.next()?.end;
    }
    if scope == TextObjectScope::Around {
        let last = lines.line_at_offset(range.end).ok()?.index();
        if let Some(next) = (last + 1..lines.line_count()).find(|&i| !is_blank_line(lines, i)) {
            range.end = lines.line(next)?.content_range().start;
        } else {
            let first = lines.line_at_offset(range.start).ok()?.index();
            if let Some(previous) = (0..first).rev().find(|&i| !is_blank_line(lines, i)) {
                range.start = lines.line(previous)?.linewise_range().end;
            }
        }
    }
    Some(range)
}

struct Sentence {
    content: Range<usize>,
    before: usize,
    after: usize,
    paragraph_end: usize,
}

fn resolve_sentence(
    lines: &HardLineSnapshot,
    cursor: usize,
    scope: TextObjectScope,
    count: usize,
) -> Option<Range<usize>> {
    let mut sentences = paragraph_spans(lines, cursor, TextObjectKind::Sentence)?
        .flat_map(|paragraph| sentence_ranges(lines, paragraph, cursor));
    let mut first = sentences.next()?;
    while first.content.end <= cursor {
        let Some(next) = sentences.next() else { break };
        first = next;
    }
    let mut range = first.content;
    let mut after = first.after;
    for _ in 1..count {
        let last = sentences.next()?;
        range.end = last.content.end;
        after = last.after;
    }
    if scope == TextObjectScope::Around {
        if range.end < after && after <= first.paragraph_end {
            range.end = after;
        } else {
            range.start = first.before;
        }
    }
    Some(range)
}

/// Rewind to a complete sentence boundary. Leave at least one nonblank
/// scalar for the forward scan so trailing whitespace can select the last
/// sentence. A terminator's closing quotes belong to that sentence.
fn sentence_scan_start(lines: &HardLineSnapshot, paragraph: &Range<usize>, cursor: usize) -> usize {
    let mut at = cursor.min(paragraph.end);
    let mut followed_by_space = false;
    let mut after_closers = at;
    let mut has_content = false;
    while at > paragraph.start {
        let chunk = lines.byte_chunk_before(at);
        let len = chunk.len().min(at - paragraph.start);
        let text = std::str::from_utf8(&chunk[chunk.len() - len..]).expect("scalar-aligned text");
        at -= len;
        for (i, ch) in text.char_indices().rev() {
            if has_content
                && is_sentence_terminator(ch)
                && (followed_by_space || is_east_asian_sentence_terminator(ch))
            {
                return after_closers;
            }
            if !is_sentence_closer(ch) {
                followed_by_space = ch.is_whitespace();
                after_closers = at + i;
                has_content |= !ch.is_whitespace();
            }
        }
    }
    paragraph.start
}

fn sentence_ranges(
    lines: &HardLineSnapshot,
    paragraph: Range<usize>,
    cursor: usize,
) -> impl Iterator<Item = Sentence> + '_ {
    let mut before = sentence_scan_start(lines, &paragraph, cursor);
    let mut chars = characters(lines, before..paragraph.end).peekable();
    while chars.next_if(|(_, ch)| ch.is_whitespace()).is_some() {}
    std::iter::from_fn(move || {
        let start = chars.peek()?.0;
        let mut end = start;
        while let Some((at, ch)) = chars.next() {
            if !ch.is_whitespace() {
                end = at + ch.len_utf8();
            }
            if is_sentence_terminator(ch) {
                while let Some((at, closer)) = chars.next_if(|(_, c)| is_sentence_closer(*c)) {
                    end = at + closer.len_utf8();
                }
                if is_east_asian_sentence_terminator(ch)
                    || chars.peek().is_none_or(|(_, c)| c.is_whitespace())
                {
                    break;
                }
            }
        }
        while chars.next_if(|(_, ch)| ch.is_whitespace()).is_some() {}
        let after = chars.peek().map_or(paragraph.end, |&(at, _)| at);
        let sentence = Sentence {
            content: start..end,
            before,
            after,
            paragraph_end: paragraph.end,
        };
        before = end;
        Some(sentence)
    })
}

fn resolve_quote(
    lines: &HardLineSnapshot,
    cursor: usize,
    scope: TextObjectScope,
    count: usize,
    kind: QuoteKind,
) -> Option<Range<usize>> {
    let delimiter = match kind {
        QuoteKind::Double => b'"',
        QuoteKind::Single => b'\'',
        QuoteKind::Backtick => b'`',
    };
    let line = lines.line_at_offset(cursor).ok()?.content_range();
    let quoted = quote_pair(lines, line.clone(), cursor, delimiter)?;
    match scope {
        TextObjectScope::Inner if count == 1 => Some(quoted.start + 1..quoted.end - 1),
        // A larger count includes the delimiters of the same string.
        TextObjectScope::Inner => Some(quoted),
        TextObjectScope::Around => Some(quote_around_range(lines, line, quoted)),
    }
}

/// At a delimiter its parity decides which pair to use. Between delimiters
/// use the nearest one on each side, or the first pair ahead of the cursor.
fn quote_pair(
    lines: &HardLineSnapshot,
    line: Range<usize>,
    cursor: usize,
    delimiter: u8,
) -> Option<Range<usize>> {
    let mut previous = None;
    let mut opening = true;
    let mut escaped = false;
    let mut at = line.start;
    while at < line.end {
        let chunk = lines.byte_chunk_at(at);
        for &byte in &chunk[..chunk.len().min(line.end - at)] {
            if byte == delimiter && !escaped {
                if let Some(start) = previous {
                    if at > cursor || (at == cursor && !opening) {
                        return Some(start..at + 1);
                    }
                }
                previous = Some(at);
                opening = !opening;
            }
            escaped = byte == b'\\' && !escaped;
            at += 1;
        }
    }
    None
}

fn quote_around_range(
    lines: &HardLineSnapshot,
    line: Range<usize>,
    quoted: Range<usize>,
) -> Range<usize> {
    let mut end = quoted.end;
    while end < line.end {
        let chunk = lines.byte_chunk_at(end);
        let chunk = &chunk[..chunk.len().min(line.end - end)];
        let blanks = chunk
            .iter()
            .take_while(|&&b| matches!(b, b' ' | b'\t'))
            .count();
        end += blanks;
        if blanks < chunk.len() {
            break;
        }
    }
    if end != quoted.end {
        return quoted.start..end;
    }
    let mut start = quoted.start;
    while start > line.start {
        let chunk = lines.byte_chunk_before(start);
        let chunk = &chunk[chunk.len().saturating_sub(start - line.start)..];
        let blanks = chunk
            .iter()
            .rev()
            .take_while(|&&b| matches!(b, b' ' | b'\t'))
            .count();
        start -= blanks;
        if blanks < chunk.len() {
            break;
        }
    }
    start..quoted.end
}

#[derive(Clone, Debug)]
struct DelimiterPair {
    open: Range<usize>,
    close: Range<usize>,
}

/// One start or end tag, from its `<` through its `>`.
#[derive(Debug)]
struct Tag {
    range: Range<usize>,
    /// ASCII-lowercased; Vim matches tag names case-insensitively.
    name: String,
    end: bool,
}

/// Start tags (not comments, declarations or self-closing tags) and end tags.
fn scan_tags(text: &str) -> Vec<Tag> {
    let bytes = text.as_bytes();
    let mut tags = Vec::new();
    let mut at = 0;
    while let Some(relative) = text[at..].find('<') {
        let open = at + relative;
        at = open + 1;
        let Some(close) = text[at..].find('>').map(|relative| at + relative) else {
            break;
        };
        if bytes.get(at) == Some(&b'/') {
            let name = &text[at + 1..close];
            if !name.is_empty() && !name.contains('<') {
                tags.push(Tag {
                    range: open..close + 1,
                    name: name.to_ascii_lowercase(),
                    end: true,
                });
            }
            continue;
        }
        let name_end = text[at..close]
            .find(|character: char| {
                character.is_whitespace() || matches!(character, '/' | '!' | '<')
            })
            .map_or(close, |relative| at + relative);
        let name = &text[at..name_end];
        let self_closing = text[..close].ends_with('/');
        let separated = name_end == close || text[name_end..].starts_with(char::is_whitespace);
        if !name.is_empty() && separated && !self_closing && !text[name_end..close].contains('<') {
            tags.push(Tag {
                range: open..close + 1,
                name: name.to_ascii_lowercase(),
                end: false,
            });
        }
    }
    tags
}

/// The nearest start tag before `at` that no later end tag closes; like
/// Vim's backward `searchpair()`, any end tag closes any start tag here.
fn unclosed_start_before(tags: &[Tag], at: usize) -> Option<usize> {
    let mut depth = 0usize;
    for (index, tag) in tags
        .iter()
        .enumerate()
        .rev()
        .filter(|(_, tag)| tag.range.start < at)
    {
        if tag.end {
            depth += 1;
        } else if depth == 0 {
            return Some(index);
        } else {
            depth -= 1;
        }
    }
    None
}

/// The end tag with the same name that closes `tags[start]`.
fn matching_end_tag(tags: &[Tag], start: usize) -> Option<usize> {
    let name = &tags[start].name;
    let mut depth = 0usize;
    for (index, tag) in tags
        .iter()
        .enumerate()
        .skip(start + 1)
        .filter(|(_, tag)| &tag.name == name)
    {
        if !tag.end {
            depth += 1;
        } else if depth == 0 {
            return Some(index);
        } else {
            depth -= 1;
        }
    }
    None
}

/// Vim's `current_tagblock()` without a Visual selection: the [count]th
/// enclosing tag block. A start tag without a matching end tag, such as
/// `<br>`, is skipped in favor of the next enclosing one.
fn resolve_tag_block(
    text: &str,
    cursor: usize,
    scope: TextObjectScope,
    count: usize,
) -> Option<Range<usize>> {
    let tags = scan_tags(text);
    let mut cursor = cursor;
    // Leading indentation selects the block that starts after it.
    let line_start = text[..cursor].rfind('\n').map_or(0, |at| at + 1);
    if text[line_start..cursor]
        .chars()
        .all(|character| matches!(character, ' ' | '\t'))
    {
        cursor += text[cursor..].len() - text[cursor..].trim_start_matches([' ', '\t']).len();
    }
    // The end of the previous block must not fall before the cursor's
    // preceding character, Vim's inclusive `old_end`.
    let mut old_end = text[..cursor]
        .char_indices()
        .next_back()
        .map_or(0, |(at, _)| at);
    if let Some(tag) = tags
        .iter()
        .find(|tag| tag.range.start <= cursor && cursor < tag.range.end)
    {
        if tag.end {
            // On an end tag, select the block it closes.
            cursor = tag.range.start.saturating_sub(1);
            old_end = cursor;
        } else {
            cursor = tag.range.end - 1;
        }
    }
    tag_block(
        &tags,
        cursor + usize::from(cursor < text.len()),
        old_end,
        scope,
        count,
    )
}

/// Visual `it`/`at` over the selection `low..=high`, Vim's Visual branch of
/// `current_tagblock()`: the block must enclose the selection, and an inner
/// block that is already selected grows to include its tags.
pub(super) fn resolve_visual_tag_block(
    text: &str,
    low: usize,
    high: usize,
    scope: TextObjectScope,
    count: usize,
) -> Result<Range<usize>, TextObjectError> {
    let tags = scan_tags(text);
    let mut range = tag_block(&tags, low, high, scope, count).ok_or(TextObjectError::NotFound)?;
    let last = text[..range.end]
        .char_indices()
        .next_back()
        .map_or(range.start, |(at, _)| at);
    if scope == TextObjectScope::Inner && range.start == low && last == high {
        range = tag_block(&tags, low, high, TextObjectScope::Around, count)
            .ok_or(TextObjectError::NotFound)?;
    }
    validate_result(range, |at| is_grapheme_boundary(text, at))
}

/// Search outward from `from` for the [count]th unclosed start tag whose
/// matching end tag starts at or after `old_end`.
fn tag_block(
    tags: &[Tag],
    from: usize,
    old_end: usize,
    scope: TextObjectScope,
    count: usize,
) -> Option<Range<usize>> {
    let mut count = count.max(1);
    let mut from = from;
    loop {
        let mut start = None;
        for _ in 0..count {
            let found = unclosed_start_before(
                tags,
                start.map_or(from, |index: usize| tags[index].range.start),
            )?;
            start = Some(found);
        }
        let start = start?;
        match matching_end_tag(tags, start) {
            Some(end) if tags[end].range.start >= old_end => {
                return Some(match scope {
                    TextObjectScope::Around => tags[start].range.start..tags[end].range.end,
                    TextObjectScope::Inner => tags[start].range.end..tags[end].range.start,
                });
            }
            _ => {
                count = 1;
                from = tags[start].range.start;
            }
        }
    }
}

/// Vim's `current_block()`: the opening delimiter is found without quote
/// rules, then its partner with them, so a quoted closing delimiter inside
/// the block does not end it.
fn resolve_pair(
    text: &str,
    lines: &HardLineSnapshot,
    cursor: usize,
    scope: TextObjectScope,
    count: usize,
    kind: PairKind,
    rules: MatchRules,
) -> Option<Range<usize>> {
    let (open, close) = match kind {
        PairKind::Parentheses => ('(', ')'),
        PairKind::Brackets => ('[', ']'),
        PairKind::Braces => ('{', '}'),
        PairKind::Angles => ('<', '>'),
    };
    let pairs = delimiter_pairs(text, open, close);
    let mut enclosing: Vec<&DelimiterPair> = pairs
        .iter()
        .filter(|pair| pair.open.start <= cursor && cursor <= pair.close.start)
        .collect();
    enclosing.sort_by_key(|pair| pair.close.end - pair.open.start);
    let pair = if let Some(pair) = enclosing.get(count - 1) {
        *pair
    } else if enclosing.is_empty() {
        forward_delimiter_pair(text, cursor, open, close, &pairs, count)?
    } else {
        return None;
    };
    let close_start = find_delimiter(
        lines,
        pair.open.start,
        DelimiterSearch {
            target: close,
            nested: open,
            forward: true,
            escaped: false,
        },
        rules,
    )?;
    let pair = DelimiterPair {
        open: pair.open.clone(),
        close: close_start..close_start + close.len_utf8(),
    };
    match scope {
        // Keep the empty half-open interior representable.  Operator-pending
        // yank can observe it even though Vim rejects a fresh Visual `vi(`;
        // that context-specific distinction belongs to the caller.
        TextObjectScope::Inner => Some(pair.open.end..pair.close.start),
        TextObjectScope::Around => Some(pair.open.start..pair.close.end),
    }
}

fn forward_delimiter_pair<'a>(
    text: &str,
    cursor: usize,
    open: char,
    close: char,
    pairs: &'a [DelimiterPair],
    count: usize,
) -> Option<&'a DelimiterPair> {
    let next_open = text[cursor..].char_indices().find_map(|(relative, ch)| {
        let at = cursor + relative;
        (ch == open && !is_escaped(text, at, 0)).then_some(at)
    })?;
    let outer = pairs.iter().find(|pair| pair.open.start == next_open)?;
    if count == 1 {
        return Some(outer);
    }

    let mut depth = 0usize;
    for (relative, ch) in text[outer.open.start..outer.close.end].char_indices() {
        let at = outer.open.start + relative;
        if is_escaped(text, at, 0) {
            continue;
        }
        if ch == open {
            depth += 1;
            if depth == count {
                return pairs.iter().find(|pair| pair.open.start == at);
            }
        } else if ch == close {
            depth = depth.saturating_sub(1);
        }
    }
    None
}

fn delimiter_pairs(text: &str, open: char, close: char) -> Vec<DelimiterPair> {
    let mut stack = Vec::<Range<usize>>::new();
    let mut pairs = Vec::new();
    for (at, ch) in text.char_indices() {
        if ch != open && ch != close {
            continue;
        }
        if is_escaped(text, at, 0) {
            continue;
        }
        let marker = at..at + ch.len_utf8();
        if ch == open {
            stack.push(marker);
        } else if let Some(opening) = stack.pop() {
            pairs.push(DelimiterPair {
                open: opening,
                close: marker,
            });
        }
    }
    pairs
}

fn is_escaped(text: &str, at: usize, lower_bound: usize) -> bool {
    let mut slashes = 0;
    let mut before = at;
    while before > lower_bound && text.as_bytes()[before - 1] == b'\\' {
        slashes += 1;
        before -= 1;
    }
    slashes % 2 == 1
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::{Document, Encoding, FileFormat, Format};

    fn resolve_text_object(
        text: &str,
        cursor: usize,
        object: TextObject,
        count: usize,
    ) -> Result<Range<usize>, TextObjectError> {
        let document = Document::new(text);
        super::resolve_text_object(text, &document.hard_line_snapshot(), cursor, object, count)
    }

    fn inner(kind: TextObjectKind) -> TextObject {
        TextObject {
            scope: TextObjectScope::Inner,
            kind,
        }
    }

    fn around(kind: TextObjectKind) -> TextObject {
        TextObject {
            scope: TextObjectScope::Around,
            kind,
        }
    }

    fn selected(text: &str, range: Result<Range<usize>, TextObjectError>) -> &str {
        &text[range.unwrap()]
    }

    #[test]
    fn vim_keys_include_closing_delimiters_and_aliases() {
        assert_eq!(
            TextObjectKind::from_vim_key(')'),
            Some(TextObjectKind::Pair(PairKind::Parentheses))
        );
        assert_eq!(
            TextObjectKind::from_vim_key('b'),
            Some(TextObjectKind::Pair(PairKind::Parentheses))
        );
        assert_eq!(
            TextObjectKind::from_vim_key('B'),
            Some(TextObjectKind::Pair(PairKind::Braces))
        );
        assert_eq!(TextObjectKind::from_vim_key('x'), None);
    }

    #[test]
    fn word_objects_read_only_the_requested_runs_on_a_fragmented_line() {
        use crate::command::{CommandInterpreter, InputEvent};
        use crate::document::{measure_document_work, FORMATTED_TEXT_BUFFER_BYTES};

        for size in [
            FORMATTED_TEXT_BUFFER_BYTES,
            10 * FORMATTED_TEXT_BUFFER_BYTES,
        ] {
            let source = format!("{} alpha.beta next {}", "x".repeat(size), "y".repeat(size));
            let mut doc = Document::new(&source);
            for (keys, expected) in [
                ("yiw", "alpha"),
                ("yaW", "alpha.beta "),
                ("y2iw", "alpha."),
                ("viWy", "alpha.beta"),
            ] {
                let mut commands = CommandInterpreter::new();
                assert!(commands.set_cursor(&doc, size + 3));
                let ((), work) = measure_document_work(|| {
                    for key in keys.chars() {
                        commands.handle(&mut doc, InputEvent::key(key)).unwrap();
                    }
                });
                assert_eq!(commands.register('"').unwrap().text, expected, "{keys}");
                assert_eq!(work.whole_text_copied_bytes(), 0, "{keys}: {work:?}");
                assert!(work.command_grapheme_scan_bytes < 128, "{keys}: {work:?}");
            }
        }
    }

    #[test]
    fn word_classification_crosses_a_leaf_with_custom_keywords() {
        use crate::document::FORMATTED_TEXT_LEAF_BYTES;
        let prefix = " ".repeat(FORMATTED_TEXT_LEAF_BYTES - 1);
        let doc = Document::new(&format!("{prefix}a\u{301}-b \u{301}!"));
        let keywords = KeywordSet::parse("@,45").unwrap();
        let word = |at| {
            let range = resolve_document_text_object(
                &doc,
                at,
                inner(TextObjectKind::Word),
                1,
                &keywords,
                MatchRules::default(),
            )
            .unwrap();
            doc.hard_line_snapshot().slice_utf8(range).unwrap()
        };
        assert_eq!(word(prefix.len() + "a\u{301}-".len()), "a\u{301}-b");
        assert_eq!(word(prefix.len() + "a\u{301}-b".len()), " \u{301}!");
    }

    #[test]
    fn counted_prose_objects_cross_paragraphs_without_copying_the_document() {
        use crate::document::{measure_document_work, FORMATTED_TEXT_BUFFER_BYTES};
        let flank = "x".repeat(FORMATTED_TEXT_BUFFER_BYTES / 2);
        let source = format!("{flank}\n\nOne.  Two!\n  \nThree? Four.\n\n{flank}");
        let doc = Document::new(&source);
        let cursor = source.find("Two").unwrap() + 1;
        for (object, expected) in [
            (inner(TextObjectKind::Sentence), "Two!\n  \nThree?"),
            (around(TextObjectKind::Sentence), "  Two!\n  \nThree?"),
            (
                inner(TextObjectKind::Paragraph),
                "One.  Two!\n  \nThree? Four.",
            ),
            (
                around(TextObjectKind::Paragraph),
                "One.  Two!\n  \nThree? Four.\n\n",
            ),
        ] {
            let (range, work) = measure_document_work(|| {
                resolve_document_text_object(
                    &doc,
                    cursor,
                    object,
                    2,
                    &KeywordSet::default(),
                    MatchRules::default(),
                )
            });
            assert_eq!(selected(&source, range), expected);
            assert_eq!(work.whole_text_copied_bytes(), 0, "{object:?}: {work:?}");
        }
    }

    #[test]
    fn trailing_blank_lines_fall_back_to_the_last_prose_object() {
        let text = "First.\n\n  Next. Last!\n \n";
        for (kind, expected) in [
            (TextObjectKind::Sentence, " Last!"),
            (TextObjectKind::Paragraph, "\n  Next. Last!"),
        ] {
            let range = resolve_text_object(text, text.len(), around(kind), 1);
            assert_eq!(selected(text, range), expected);
        }
    }

    #[test]
    fn inner_and_around_word_choose_whitespace_like_vim() {
        let text = "one two";
        assert_eq!(
            selected(
                text,
                resolve_text_object(text, 1, inner(TextObjectKind::Word), 1)
            ),
            "one"
        );
        assert_eq!(
            selected(
                text,
                resolve_text_object(text, 1, around(TextObjectKind::Word), 1)
            ),
            "one "
        );
        assert_eq!(
            selected(
                text,
                resolve_text_object(text, 5, around(TextObjectKind::Word), 1)
            ),
            " two"
        );
    }

    #[test]
    fn word_and_big_word_treat_punctuation_differently() {
        let text = "alpha.beta next";
        assert_eq!(
            selected(
                text,
                resolve_text_object(text, 0, inner(TextObjectKind::Word), 2)
            ),
            "alpha."
        );
        assert_eq!(
            selected(
                text,
                resolve_text_object(text, 0, inner(TextObjectKind::BigWord), 1)
            ),
            "alpha.beta"
        );
    }

    #[test]
    fn whitespace_inner_word_and_counts_are_deterministic() {
        let text = "one   two three";
        assert_eq!(
            selected(
                text,
                resolve_text_object(text, 3, inner(TextObjectKind::Word), 1)
            ),
            "   "
        );
        assert_eq!(
            selected(
                text,
                resolve_text_object(text, 3, inner(TextObjectKind::Word), 2)
            ),
            "   two three"
        );
    }

    #[test]
    fn words_never_split_unicode_graphemes() {
        let text = "a\u{301}bc 😀 ok";
        assert_eq!(
            selected(
                text,
                resolve_text_object(text, 0, inner(TextObjectKind::Word), 1)
            ),
            "a\u{301}bc"
        );
        let emoji = text.find('😀').unwrap();
        assert_eq!(
            selected(
                text,
                resolve_text_object(text, emoji, inner(TextObjectKind::Word), 1)
            ),
            "😀"
        );
        assert_eq!(
            resolve_text_object(text, 1, inner(TextObjectKind::Word), 1),
            Err(TextObjectError::CursorNotGraphemeBoundary(1))
        );
    }

    #[test]
    fn sentences_include_closers_and_ignore_decimal_periods() {
        let text = "It is 3.14. \"Really?\" Yes!";
        assert_eq!(
            selected(
                text,
                resolve_text_object(text, 3, inner(TextObjectKind::Sentence), 1)
            ),
            "It is 3.14."
        );
        let really = text.find("Really").unwrap();
        assert_eq!(
            selected(
                text,
                resolve_text_object(text, really, inner(TextObjectKind::Sentence), 1)
            ),
            "\"Really?\""
        );
    }

    #[test]
    fn sentences_split_after_unspaced_east_asian_terminators() {
        let text = "甲。乙！丙？丁";
        let second = text.find('乙').unwrap();
        let third = text.find('丙').unwrap();
        assert_eq!(
            selected(
                text,
                resolve_text_object(text, second, inner(TextObjectKind::Sentence), 1)
            ),
            "乙！"
        );
        assert_eq!(
            selected(
                text,
                resolve_text_object(text, third, inner(TextObjectKind::Sentence), 1)
            ),
            "丙？"
        );
    }

    #[test]
    fn sentence_count_and_around_include_intervening_space() {
        let text = "One.  Two? Three!";
        assert_eq!(
            selected(
                text,
                resolve_text_object(text, 0, inner(TextObjectKind::Sentence), 2)
            ),
            "One.  Two?"
        );
        assert_eq!(
            selected(
                text,
                resolve_text_object(text, 0, around(TextObjectKind::Sentence), 1)
            ),
            "One.  "
        );
    }

    #[test]
    fn paragraphs_use_blank_lines_and_counts() {
        let text = "first\nline\n\n  \nsecond\n\nthird";
        assert_eq!(
            selected(
                text,
                resolve_text_object(text, 2, inner(TextObjectKind::Paragraph), 1)
            ),
            "first\nline"
        );
        assert_eq!(
            selected(
                text,
                resolve_text_object(text, 2, around(TextObjectKind::Paragraph), 1)
            ),
            "first\nline\n\n  \n"
        );
        assert_eq!(
            selected(
                text,
                resolve_text_object(text, 2, inner(TextObjectKind::Paragraph), 2)
            ),
            "first\nline\n\n  \nsecond"
        );
    }

    #[test]
    fn cursor_on_blank_selects_following_paragraph() {
        let text = "one\n\nnext";
        let blank = text.find("\n\n").unwrap() + 1;
        assert_eq!(
            selected(
                text,
                resolve_text_object(text, blank, inner(TextObjectKind::Paragraph), 1)
            ),
            "next"
        );
    }

    #[test]
    fn quotes_honor_escaping_and_vim_around_whitespace() {
        let text = "x \"a \\\"quoted\\\" value\" y\n\"next\"";
        let value = text.find("value").unwrap();
        assert_eq!(
            selected(
                text,
                resolve_text_object(
                    text,
                    value,
                    inner(TextObjectKind::Quote(QuoteKind::Double)),
                    1
                )
            ),
            "a \\\"quoted\\\" value"
        );
        assert_eq!(
            selected(
                text,
                resolve_text_object(
                    text,
                    value,
                    around(TextObjectKind::Quote(QuoteKind::Double)),
                    1
                )
            ),
            "\"a \\\"quoted\\\" value\" "
        );
    }

    #[test]
    fn quote_objects_use_cursor_relative_delimiters_and_do_not_search_backward() {
        let text = "aa  \"one\"  bb  \"two\"  cc";
        let kind = TextObjectKind::Quote(QuoteKind::Double);
        let first_open = text.find("\"one").unwrap();
        let first_close = text.find("\"  bb").unwrap();
        let second_open = text.find("\"two").unwrap();
        let second_close = text.find("\"  cc").unwrap();

        for cursor in [0, first_open, text.find("one").unwrap(), first_close] {
            assert_eq!(
                selected(text, resolve_text_object(text, cursor, inner(kind), 1)),
                "one"
            );
            assert_eq!(
                selected(text, resolve_text_object(text, cursor, around(kind), 1)),
                "\"one\"  "
            );
        }

        let between = text.find("bb").unwrap();
        assert_eq!(
            selected(text, resolve_text_object(text, between, inner(kind), 1)),
            "  bb  "
        );
        assert_eq!(
            selected(text, resolve_text_object(text, between, around(kind), 1)),
            "\"  bb  \""
        );

        for cursor in [second_open, text.find("two").unwrap(), second_close] {
            assert_eq!(
                selected(text, resolve_text_object(text, cursor, inner(kind), 1)),
                "two"
            );
        }
        for cursor in [second_close + 1, text.find("cc").unwrap()] {
            assert_eq!(
                resolve_text_object(text, cursor, inner(kind), 1),
                Err(TextObjectError::NotFound)
            );
        }
    }

    #[test]
    fn quote_counts_follow_vim_and_do_not_advance_to_another_string() {
        let text = "aa  \"one\"  bb  \"two\"  cc";
        let kind = TextObjectKind::Quote(QuoteKind::Double);
        let one = text.find("one").unwrap();
        assert_eq!(
            selected(text, resolve_text_object(text, one, inner(kind), 1)),
            "one"
        );
        for count in [2, 3, usize::MAX] {
            assert_eq!(
                selected(text, resolve_text_object(text, one, inner(kind), count)),
                "\"one\""
            );
            assert_eq!(
                selected(text, resolve_text_object(text, one, around(kind), count)),
                "\"one\"  "
            );
        }

        let between = text.find("bb").unwrap();
        assert_eq!(
            selected(text, resolve_text_object(text, between, inner(kind), 2)),
            "\"  bb  \""
        );
    }

    #[test]
    fn around_quote_prefers_trailing_ascii_blank_then_leading_ascii_blank() {
        let kind = TextObjectKind::Quote(QuoteKind::Double);
        let trailing = "x \"one\"\t  y";
        assert_eq!(
            selected(
                trailing,
                resolve_text_object(trailing, trailing.find("one").unwrap(), around(kind), 1)
            ),
            "\"one\"\t  "
        );

        let leading = "x\t  \"one\"";
        assert_eq!(
            selected(
                leading,
                resolve_text_object(leading, leading.find("one").unwrap(), around(kind), 1)
            ),
            "\t  \"one\""
        );

        let non_breaking = "x \"one\"\u{a0}y";
        assert_eq!(
            selected(
                non_breaking,
                resolve_text_object(
                    non_breaking,
                    non_breaking.find("one").unwrap(),
                    around(kind),
                    1
                )
            ),
            " \"one\""
        );
    }

    #[test]
    fn quote_delimiter_variants_share_pairing_and_escape_rules() {
        for (text, kind, expected) in [
            (
                "x 'a \\'quoted\\' value' y",
                QuoteKind::Single,
                "a \\'quoted\\' value",
            ),
            (
                "x `a \\`quoted\\` value` y",
                QuoteKind::Backtick,
                "a \\`quoted\\` value",
            ),
        ] {
            assert_eq!(
                selected(
                    text,
                    resolve_text_object(
                        text,
                        text.find("value").unwrap(),
                        inner(TextObjectKind::Quote(kind)),
                        1
                    )
                ),
                expected
            );
        }
    }

    #[test]
    fn quote_yank_honors_escapes_across_leaves_without_copying_the_document() {
        use crate::command::{CommandInterpreter, CommandStatus, InputEvent};
        use crate::document::{
            measure_document_work, FORMATTED_TEXT_BUFFER_BYTES, FORMATTED_TEXT_LEAF_BYTES,
        };

        let prefix = "v".repeat(FORMATTED_TEXT_LEAF_BYTES - 4);
        let tail = "t".repeat(FORMATTED_TEXT_BUFFER_BYTES - prefix.len());
        let source = format!("{prefix}\n\"x\\\"é\"\t  {tail}");
        let mut doc =
            Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, Format::Code).unwrap();
        let mut commands = CommandInterpreter::new();
        for (keys, expected) in [("yi\"", "x\\\"é"), ("ya\"", "\"x\\\"é\"\t  ")] {
            assert!(commands.set_cursor(&doc, prefix.len() + 2));
            let ((), work) = measure_document_work(|| {
                for key in keys.chars() {
                    let out = commands.handle(&mut doc, InputEvent::key(key)).unwrap();
                    assert!(matches!(
                        out.status,
                        CommandStatus::Pending | CommandStatus::Complete
                    ));
                }
            });
            assert_eq!(commands.register('"').unwrap().text, expected);
            assert_eq!(work.whole_text_copied_bytes(), 0, "{work:?}");
        }
        assert_eq!(doc.source_bytes(), source.as_bytes());
    }

    #[test]
    fn quote_objects_stop_at_semantic_hard_lines() {
        let text = "x \"open\nclose\"";
        assert_eq!(
            resolve_text_object(
                text,
                text.find("open").unwrap(),
                inner(TextObjectKind::Quote(QuoteKind::Double)),
                1
            ),
            Err(TextObjectError::NotFound)
        );
    }

    #[test]
    fn quote_object_crosses_literal_lf_inside_a_forced_mac_hard_line() {
        let document = Document::from_bytes_with_file_format(
            b"a\r\"b\nc\"".to_vec(),
            Encoding::Latin1,
            Format::PlainText,
            FileFormat::Mac,
        )
        .unwrap();
        assert_eq!(document.owned_text(), "a\n\"b\nc\"");
        let cursor = document.owned_text().find('c').unwrap();
        let range = super::resolve_text_object(
            &document.owned_text(),
            &document.hard_line_snapshot(),
            cursor,
            inner(TextObjectKind::Quote(QuoteKind::Double)),
            1,
        )
        .unwrap();
        assert_eq!(&document.owned_text()[range], "b\nc");
    }

    #[test]
    fn quote_objects_search_forward_and_ignore_around_count() {
        let text = "before 'one' and 'two'";
        assert_eq!(
            selected(
                text,
                resolve_text_object(text, 0, around(TextObjectKind::Quote(QuoteKind::Single)), 2)
            ),
            "'one' "
        );
    }

    #[test]
    fn pair_objects_search_forward_from_before_the_next_opening() {
        for (text, kind, expected) in [
            ("x (one) y", PairKind::Parentheses, ("one", "(one)")),
            ("x [one] y", PairKind::Brackets, ("one", "[one]")),
            ("x {one} y", PairKind::Braces, ("one", "{one}")),
            ("x <one> y", PairKind::Angles, ("one", "<one>")),
        ] {
            let kind = TextObjectKind::Pair(kind);
            let open = text.find(['(', '[', '{', '<']).unwrap();
            let close = text.find([')', ']', '}', '>']).unwrap();
            for cursor in [0, open, text.find("one").unwrap(), close] {
                assert_eq!(
                    selected(text, resolve_text_object(text, cursor, inner(kind), 1)),
                    expected.0
                );
                assert_eq!(
                    selected(text, resolve_text_object(text, cursor, around(kind), 1)),
                    expected.1
                );
            }
            assert_eq!(
                resolve_text_object(text, text.find('y').unwrap(), inner(kind), 1),
                Err(TextObjectError::NotFound)
            );
        }
    }

    #[test]
    fn counted_forward_pair_descends_but_counted_enclosing_pair_climbs() {
        let text = "x (a (b (c) d) e) y";
        let kind = TextObjectKind::Pair(PairKind::Parentheses);
        for (count, expected) in [(1, "a (b (c) d) e"), (2, "b (c) d"), (3, "c")] {
            assert_eq!(
                selected(text, resolve_text_object(text, 0, inner(kind), count)),
                expected
            );
        }
        assert_eq!(
            resolve_text_object(text, 0, inner(kind), 4),
            Err(TextObjectError::NotFound)
        );

        let c = text.find('c').unwrap();
        assert_eq!(
            selected(text, resolve_text_object(text, c, inner(kind), 2)),
            "b (c) d"
        );
        assert_eq!(
            selected(text, resolve_text_object(text, c, inner(kind), 3)),
            "a (b (c) d) e"
        );

        let sequential = "x (a) (b) y";
        assert_eq!(
            resolve_text_object(sequential, 0, inner(kind), 2),
            Err(TextObjectError::NotFound)
        );
    }

    #[test]
    fn nested_pair_count_climbs_outward() {
        let text = "outer(a + (b * c)) tail";
        let cursor = text.find('b').unwrap();
        assert_eq!(
            selected(
                text,
                resolve_text_object(
                    text,
                    cursor,
                    inner(TextObjectKind::Pair(PairKind::Parentheses)),
                    1
                )
            ),
            "b * c"
        );
        assert_eq!(
            selected(
                text,
                resolve_text_object(
                    text,
                    cursor,
                    around(TextObjectKind::Pair(PairKind::Parentheses)),
                    2
                )
            ),
            "(a + (b * c))"
        );
    }

    #[test]
    fn escaped_pair_delimiters_do_not_participate() {
        let text = "\\(ignored\\) then (chosen)";
        assert_eq!(
            selected(
                text,
                resolve_text_object(
                    text,
                    0,
                    around(TextObjectKind::Pair(PairKind::Parentheses)),
                    1
                )
            ),
            "(chosen)"
        );
    }

    #[test]
    fn unmatched_and_insufficient_nesting_fail_cleanly() {
        let text = "before (inside) after";
        assert_eq!(
            resolve_text_object(
                text,
                text.find("inside").unwrap(),
                inner(TextObjectKind::Pair(PairKind::Parentheses)),
                2
            ),
            Err(TextObjectError::NotFound)
        );
        assert_eq!(
            resolve_text_object(
                "unmatched ( text",
                12,
                inner(TextObjectKind::Pair(PairKind::Parentheses)),
                1
            ),
            Err(TextObjectError::NotFound)
        );
    }

    #[test]
    fn delimiters_that_split_graphemes_are_rejected() {
        let text = "(\u{301}x)";
        assert_eq!(
            resolve_text_object(
                text,
                text.find('x').unwrap(),
                inner(TextObjectKind::Pair(PairKind::Parentheses)),
                1
            ),
            Err(TextObjectError::ResultNotGraphemeBoundary(1))
        );
    }

    #[test]
    fn invalid_count_and_cursor_are_explicit() {
        assert_eq!(
            resolve_text_object("word", 0, inner(TextObjectKind::Word), 0),
            Err(TextObjectError::ZeroCount)
        );
        assert_eq!(
            resolve_text_object("word", 9, inner(TextObjectKind::Word), 1),
            Err(TextObjectError::CursorOutOfBounds(9))
        );
    }
}
