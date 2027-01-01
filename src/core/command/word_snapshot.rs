//! Word motions over a snapshot. Only the traversed words are queried; no
//! whole-document text or per-grapheme vector is retained by a command.
use super::options::KeywordSet;
use super::text::{char_at, class_for, WordClass};
use crate::document::HardLineSnapshot;

#[derive(Clone, Copy)]
struct WordItem {
    at: usize,
    class: WordClass,
    newline: bool,
}

fn classify(c: char, keywords: &KeywordSet) -> WordClass {
    if c.is_whitespace() {
        WordClass::White
    } else if keywords.contains(c) {
        WordClass::Keyword
    } else {
        WordClass::Punctuation
    }
}

fn items<'a>(
    lines: &'a HardLineSnapshot,
    from: usize,
    to: usize,
    keywords: &'a KeywordSet,
) -> impl Iterator<Item = WordItem> + 'a {
    lines.logical_graphemes(from, to).map(move |item| WordItem {
        at: item.range.start,
        class: classify(item.first, keywords),
        newline: item.first == '\n',
    })
}

fn newline(lines: &HardLineSnapshot, at: usize) -> bool {
    lines.byte_chunk_at(at).first() == Some(&b'\n')
}

#[cfg(test)]
fn forward(lines: &HardLineSnapshot, at: usize, big: bool, count: usize) -> usize {
    forward_with_keywords(
        lines,
        at,
        big,
        count,
        super::options::VimOptions::default().keywords(),
    )
}

pub(super) fn forward_with_keywords(
    lines: &HardLineSnapshot,
    at: usize,
    big: bool,
    count: usize,
    keywords: &KeywordSet,
) -> usize {
    let mut items = items(lines, at, lines.text_length(), keywords).peekable();
    let mut preceding_newline = at == 0
        || lines
            .previous_grapheme_boundary(at)
            .is_some_and(|p| newline(lines, p));
    for _ in 0..count.max(1) {
        let Some(current) = items.peek().copied() else {
            return lines.text_length();
        };
        if current.newline && preceding_newline {
            preceding_newline = items.next().unwrap().newline;
        }
        if current.class != WordClass::White {
            let kind = class_for(big, current.class);
            while items
                .peek()
                .is_some_and(|item| class_for(big, item.class) == kind)
            {
                preceding_newline = items.next().unwrap().newline;
            }
        }
        while items.peek().is_some_and(|item| {
            item.class == WordClass::White && !(item.newline && preceding_newline)
        }) {
            preceding_newline = items.next().unwrap().newline;
        }
    }
    items.peek().map_or(lines.text_length(), |item| item.at)
}

#[cfg(test)]
fn end(lines: &HardLineSnapshot, at: usize, big: bool, count: usize, stop: bool) -> usize {
    end_with_keywords(
        lines,
        at,
        big,
        count,
        stop,
        super::options::VimOptions::default().keywords(),
    )
}

pub(super) fn end_with_keywords(
    lines: &HardLineSnapshot,
    at: usize,
    big: bool,
    count: usize,
    stop: bool,
    keywords: &KeywordSet,
) -> usize {
    let len = lines.text_length();
    if len == 0 {
        return 0;
    }
    let last = || lines.previous_grapheme_boundary(len).unwrap_or(0);
    let at = if at >= len { last() } else { at };
    let first = if stop {
        at
    } else {
        lines.next_grapheme_boundary(at).unwrap_or(len)
    };
    let mut items = items(lines, first, len, keywords).peekable();
    let mut last_nonwhite = at;
    for _ in 0..count.max(1) {
        while items
            .peek()
            .is_some_and(|item| item.class == WordClass::White)
        {
            items.next();
        }
        let Some(current) = items.next() else {
            let last = last();
            let trailing = if newline(lines, last) {
                lines
                    .previous_grapheme_boundary(last)
                    .filter(|p| !newline(lines, *p))
                    .unwrap_or(last)
            } else {
                last
            };
            return trailing.max(last_nonwhite);
        };
        let kind = class_for(big, current.class);
        last_nonwhite = current.at;
        while items
            .peek()
            .is_some_and(|item| class_for(big, item.class) == kind)
        {
            last_nonwhite = items.next().unwrap().at;
        }
    }
    last_nonwhite
}

#[cfg(test)]
fn backward(lines: &HardLineSnapshot, at: usize, big: bool, count: usize) -> usize {
    backward_with_keywords(
        lines,
        at,
        big,
        count,
        super::options::VimOptions::default().keywords(),
    )
}

pub(super) fn backward_with_keywords(
    lines: &HardLineSnapshot,
    at: usize,
    big: bool,
    count: usize,
    keywords: &KeywordSet,
) -> usize {
    let mut previous = items(lines, at, 0, keywords).peekable();
    let Some(mut current) = previous.next() else {
        return 0;
    };
    for iteration in 0..count.max(1) {
        if iteration > 0 {
            let Some(next) = previous.next() else {
                return 0;
            };
            current = next;
        }
        while current.at > 0 && current.class == WordClass::White {
            if current.newline && previous.peek().is_some_and(|item| item.newline) {
                break;
            }
            current = previous
                .next()
                .expect("nonzero boundary has a preceding grapheme");
        }
        if current.newline && (current.at == 0 || previous.peek().is_some_and(|item| item.newline))
        {
            if current.at == 0 {
                return 0;
            }
            continue;
        }
        let current_class = class_for(big, current.class);
        while previous
            .peek()
            .is_some_and(|item| class_for(big, item.class) == current_class)
        {
            current = previous.next().unwrap();
        }
        if current.at == 0 {
            return 0;
        }
    }
    current.at
}

#[cfg(test)]
fn end_backward(lines: &HardLineSnapshot, at: usize, big: bool, count: usize) -> usize {
    end_backward_with_keywords(
        lines,
        at,
        big,
        count,
        super::options::VimOptions::default().keywords(),
    )
}

pub(super) fn end_backward_with_keywords(
    lines: &HardLineSnapshot,
    mut at: usize,
    big: bool,
    count: usize,
    keywords: &KeywordSet,
) -> usize {
    let mut previous = items(lines, at, 0, keywords);
    let mut current_class =
        char_at(lines, at).map_or(WordClass::White, |c| class_for(big, classify(c, keywords)));
    for _ in 0..count.max(1) {
        let mut candidate = previous.next();
        if current_class != WordClass::White {
            while candidate.is_some_and(|item| class_for(big, item.class) == current_class) {
                candidate = previous.next();
            }
        }
        while candidate.is_some_and(|item| item.class == WordClass::White) {
            candidate = previous.next();
        }
        let Some(item) = candidate else {
            return 0;
        };
        at = item.at;
        current_class = class_for(big, item.class);
    }
    at
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::text;
    use crate::document::{Document, Encoding, Format};
    use unicode_segmentation::UnicodeSegmentation;

    #[test]
    fn forward_word_end_keeps_indicator_parity_across_a_leaf_boundary() {
        let prefix = "a".repeat(crate::document::FORMATTED_TEXT_LEAF_BYTES - " 🇦".len());
        let source = format!("{prefix} 🇦🇧🇨 z");
        let document = Document::new(&source);
        let lines = document.hard_line_snapshot();
        let expected = source.find('🇨').unwrap();
        for big in [false, true] {
            assert_eq!(end(&lines, prefix.len() - 1, big, 1, false), expected);
        }
    }

    #[test]
    fn leaf_cursors_match_word_motion_reference() {
        let cases = [
            String::new(),
            "a".into(),
            "one two ++ three\n\nfour\n".into(),
            " \t\n\n \n".into(),
            "a\u{301}b café—漢字 👩🏽‍💻!! end\n\nnext".into(),
            "\u{600}ab !! 🇺🇸🇨🇦 next".into(),
            format!("start {}é{} end", "a".repeat(4093), "\u{301}".repeat(20)),
            format!("start {} end", "🇺".repeat(1101)),
            format!("{} 👩\u{200d}👧 z", "a".repeat(4091)),
        ];
        for source in cases {
            let document = Document::from_bytes(
                source.as_bytes().to_vec(),
                Encoding::Utf8,
                Format::PlainText,
            )
            .unwrap();
            let lines = document.hard_line_snapshot();
            let mut points = source
                .grapheme_indices(true)
                .map(|(at, _)| at)
                .collect::<Vec<_>>();
            points.push(source.len());
            for &at in points.iter().step_by((points.len() / 32).max(1)) {
                for big in [false, true] {
                    for count in [0, 1, 2, 3, 40] {
                        assert_eq!(
                            forward(&lines, at, big, count),
                            text::move_word_forward(&source, at, big, count),
                            "w {at} {big} {count}: {source:?}"
                        );
                        assert_eq!(
                            end(&lines, at, big, count, false),
                            text::move_word_end(&source, at, big, count),
                            "e {at} {big} {count}: {source:?}"
                        );
                        assert_eq!(
                            backward(&lines, at, big, count),
                            text::move_word_backward(&source, at, big, count),
                            "b {at} {big} {count}: {source:?}"
                        );
                        assert_eq!(
                            end_backward(&lines, at, big, count),
                            text::move_word_end_backward(&source, at, big, count),
                            "ge {at} {big} {count}: {source:?}"
                        );
                    }
                }
            }
        }
    }
}
