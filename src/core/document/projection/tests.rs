use super::*;
use crate::document::history::History;
use crate::document::line_endings::{normalize, FileFormat};
use crate::document::{Encoding, Splice};

#[test]
fn owned_text_materializes_one_copy_per_call() {
    let document = crate::document::Document::new("café\n茶");
    let lines = document.hard_line_snapshot();
    let ((), work) = crate::document::measure_document_work(|| {
        assert_eq!(document.owned_text(), "café\n茶");
        assert_eq!(document.projection().owned_text(), "café\n茶");
        assert_eq!(lines.owned_text(), "café\n茶");
    });
    assert_eq!(
        work.formatted_compatibility_materialized_bytes,
        3 * document.text_len()
    );
    assert_eq!(work.formatted_full_range_copied_bytes, 0);
}

#[test]
fn whole_range_copies_include_snapshot_slices_and_appends_only_once() {
    use crate::document::{measure_document_work, Document, FORMATTED_TEXT_LEAF_BYTES};

    let text = format!("{}茶", "a".repeat(FORMATTED_TEXT_LEAF_BYTES));
    let document = Document::new(&text);
    let tree = document.projection().text_tree();
    let lines = document.hard_line_snapshot();
    let len = text.len();
    let ((), work) = measure_document_work(|| {
        assert_eq!(lines.slice_utf8(0..len).unwrap(), text);
        let ((), inner) = measure_document_work(|| {
            assert_eq!(tree.slice(0..len).unwrap(), text);
            let mut output = String::new();
            tree.append_to(0..len, &mut output).unwrap();
            tree.append_all_to(&mut output);
            assert_eq!(output, text.repeat(2));
        });
        assert_eq!(inner.formatted_full_range_copied_bytes, 3 * len);
        assert_eq!(inner.formatted_partial_range_copied_bytes, 0);
        assert_eq!(tree.slice(0..len - 3).unwrap(), &text[..len - 3]);
        assert_eq!(lines.slice_utf8(1..len).unwrap(), &text[1..]);
        assert!(tree.slice(0..len + 1).is_err());
        assert!(tree.slice(0..len - 1).is_err());
    });
    assert_eq!(work.formatted_full_range_copied_bytes, 4 * len);
    assert_eq!(work.formatted_partial_range_copied_bytes, (len - 3) + (len - 1));
    assert_eq!(work.formatted_compatibility_materialized_bytes, 0);
    assert_eq!(work.whole_text_copied_bytes(), 4 * len);
}

#[test]
fn scan_text_borrows_contiguous_leaves_and_copies_fragmented_text_per_scan() {
    use std::borrow::Cow;

    let mut text = "é".repeat(crate::document::FORMATTED_TEXT_LEAF_BYTES / 2 + 1);
    let mut projection = plain(text.clone(), Revision(0));
    assert!(matches!(projection.scan_text().text, Cow::Borrowed(s) if s == text));

    projection.text = projection.text.splice(2..4, "ø").unwrap();
    text.replace_range(2..4, "ø");
    let ((), work) = crate::document::measure_document_work(|| {
        for _ in 0..2 {
            assert_eq!(&*projection.scan_text(), text);
        }
    });
    assert_eq!(work.whole_text_copied_bytes(), 2 * text.len());
}

#[test]
fn shadow_verification_compares_equal_text_without_copying_it() {
    let body = "x".repeat(crate::document::FORMATTED_TEXT_BUFFER_BYTES + 1);
    let regional = plain(body.clone(), Revision(1));
    let complete = plain(body, Revision(1));
    let (difference, work) =
        crate::document::measure_document_work(|| regional.semantic_difference(&complete));
    assert_eq!(difference, None);
    assert_eq!(work.whole_text_copied_bytes(), 0);
}

#[test]
fn shadow_verification_reports_the_first_differing_byte_inside_a_scalar() {
    let left = plain("aé".into(), Revision(1));
    let right = plain("aê".into(), Revision(1));
    assert_eq!(
        left.semantic_difference(&right).as_deref(),
        Some(r#"text differs at byte 2: regional "aé", complete "aê""#)
    );
}

#[test]
fn projection_equality_keeps_text_tree_backed() {
    let prefix = "x".repeat(crate::document::FORMATTED_TEXT_BUFFER_BYTES);
    let left = crate::document::Document::new(format!("{prefix}a"));
    let equal = crate::document::Document::new(format!("{prefix}a"));
    let different = crate::document::Document::new(format!("{prefix}b"));

    let ((), work) = crate::document::measure_document_work(|| {
        assert_eq!(left.projection(), equal.projection());
        assert_ne!(left.projection(), different.projection());
    });
    assert_eq!(work.whole_text_copied_bytes(), 0);
}

#[test]
fn large_html_fragments_append_to_the_parent_without_flattening() {
    use crate::document::{measure_document_work, Document, FORMATTED_TEXT_BUFFER_BYTES};

    let body = format!("{}é", "a".repeat(FORMATTED_TEXT_BUFFER_BYTES - 1));
    for source in [
        format!("<p>{body}</p>"),
        format!("<table><tr><td><b>{body}</b></td></tr></table>"),
    ] {
        let (document, work) = measure_document_work(|| {
            Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, Format::Markdown)
                .unwrap()
        });
        // The parent receives the whole fragment directly, with no intermediate string.
        assert_eq!(work.formatted_compatibility_materialized_bytes, 0);
        assert_eq!(work.formatted_full_range_copied_bytes, body.len());
        assert!(document.projection().text_tree().content_eq_str(&body));
        assert_eq!(document.source_bytes(), source.as_bytes());
    }
}

#[test]
fn large_block_fingerprints_are_memoized_per_text_snapshot() {
    let text = "word ".repeat(4000);
    let mut document = crate::document::Document::new(text.clone());
    let projection = document.projection().clone();
    let anchor = projection
        .block_anchor_at(10_000, BoundaryAffinity::Downstream)
        .unwrap();
    assert!(anchor.block_len() >= 4096);
    let block = projection
        .blocks
        .items()
        .find(|block| block.id == anchor.block())
        .unwrap();
    assert_eq!(
        anchor.content_fingerprint(),
        stable_text_fingerprint(&text[block.range.clone()])
    );
    assert_eq!(projection.resolve_block_boundary(anchor), Some(10_000));
    // The same length and block, but different text, must not reuse the
    // memoized fingerprint of the earlier snapshot.
    document.replace(15_000..15_001, "W").unwrap();
    let edited = document.projection();
    if let Some(block) = edited
        .blocks
        .items()
        .find(|block| block.id == anchor.block())
    {
        assert_eq!(block.range.len(), anchor.block_len());
        assert_eq!(edited.resolve_block_boundary(anchor), None);
    }
    let current = edited
        .block_anchor_at(10_000, BoundaryAffinity::Downstream)
        .unwrap();
    assert_ne!(current.content_fingerprint(), anchor.content_fingerprint());
    assert_eq!(edited.resolve_block_boundary(current), Some(10_000));
}

#[test]
fn indexed_interior_and_hidden_source_queries_match_contributor_scans() {
    let sources = [
        "# Title\n\nPara **bold** and _it_ &amp; `code` \\* x\n> quote\n> more\n\n- a\n- b\n  continued\n\n1. one\n2. two\n",
        "a  \nb\\\nc<br>d\n\n\n\n***\n\n[ref]: https://e.com\n\n[link](https://e.com) ![img](p.png)\n",
        "| a | b |\n| - | - |\n| 1 | 2 |\n\n```rust\nfn x() {}\n```\n\n    indented\n\n<b>html</b> &#x41; &copy;\n",
        "\u{e9}t\u{e9} \u{4e2d}\u{6587} **\u{1f600}**\r\n\r\nnext\r\n",
    ];
    let mut gaps = 0;
    for source in sources {
        for (encoding, format) in [
            (Encoding::Utf8, Format::Markdown),
            (Encoding::Utf16Le, Format::Markdown),
        ] {
            let bytes = encoding.encode_fragment(source).unwrap();
            let document =
                crate::document::Document::from_bytes(bytes.clone(), encoding, format).unwrap();
            let projection = document.projection();
            let spans = projection.provenance();
            for at in 0..=bytes.len() {
                let interior = spans
                    .iter()
                    .find(|span| span.source.start < at && at < span.source.end)
                    .cloned();
                assert_eq!(
                    projection
                        .provenance
                        .containing_source(at, &projection.text),
                    interior,
                    "{source:?} {format:?} {encoding:?} at {at}"
                );
                let edge = spans
                    .iter()
                    .any(|span| span.source.start == at || span.source.end == at);
                if interior.is_some() || edge || !projection.source_ordered {
                    continue;
                }
                // The formatted-order frontier scan this index replaces.
                let mut start = projection.source_content_start;
                let mut upstream = None;
                let mut expected = None;
                for span in projection.provenance.stored() {
                    if start < span.source.start && start <= at && at <= span.source.start {
                        expected = Some((
                            start..span.source.start,
                            upstream,
                            Some(span.formatted.start),
                        ));
                        break;
                    }
                    if span.source.end > start {
                        start = span.source.end;
                        upstream = Some(span.formatted.end);
                    }
                }
                let expected = expected.or_else(|| {
                    (start < projection.source_content_end
                        && start <= at
                        && at <= projection.source_content_end)
                        .then_some((start..projection.source_content_end, upstream, None))
                });
                assert_eq!(
                    projection.hidden_gap(at),
                    expected,
                    "{source:?} {format:?} {encoding:?} at {at}"
                );
                gaps += 1;
            }
        }
    }
    assert!(gaps > 100, "{gaps} hidden positions compared");
}

#[test]
fn literal_grapheme_ranges_stream_long_latin1_and_utf16_lines() {
    // A literal line is one contributor. Each boundary maps through the
    // text tree's UTF-16 aggregates; re-encoding the line's prefix for
    // every grapheme made this walk quadratic in the line length.
    for encoding in [Encoding::Latin1, Encoding::Utf16Le, Encoding::Utf16Be] {
        let unit = if encoding == Encoding::Latin1 {
            "aé"
        } else {
            "aé😀"
        };
        let line = unit.repeat(4_000);
        let bytes = encoding.encode_fragment(&line).unwrap();
        let decoded = encoding.decode(&bytes).unwrap();
        let normalized = super::super::line_endings::normalize_literal(&decoded, FileFormat::Unix);
        let projection = project_plain(&normalized, Revision(1), decoded.source_start, bytes.len());
        let mut source = 0;
        let mut graphemes = 0;
        for (_, item, range) in projection.scan_text().source_grapheme_ranges() {
            let width = encoding.encoded_text_len(item);
            assert_eq!(
                range,
                Some(source..source + width),
                "{encoding:?} at source {source}"
            );
            source += width;
            graphemes += 1;
        }
        assert_eq!(
            (graphemes, source),
            (line.chars().count(), bytes.len()),
            "{encoding:?}"
        );
    }
}

#[test]
fn compact_literal_mapping_matches_dense_oracle_at_every_source_boundary() {
    for encoding in [
        Encoding::Utf8,
        Encoding::Latin1,
        Encoding::Utf16Le,
        Encoding::Utf16Be,
    ] {
        let body = if encoding == Encoding::Latin1 {
            "aé\r\nz\rb\n"
        } else {
            "aé😀e\u{301}\r\nz\rb\n"
        };
        let mut bytes = encoding.bom_bytes().to_vec();
        bytes.extend(encoding.encode_fragment(body).unwrap());
        match encoding {
            Encoding::Utf8 => bytes.extend([0xff, b'x', 0xe2, 0x82]),
            Encoding::Utf16Le => bytes.extend([0x00, 0xd8, b'x', 0, 0x91]),
            Encoding::Utf16Be => bytes.extend([0xd8, 0x00, 0, b'x', 0x91]),
            Encoding::Latin1 => (),
        }
        let decoded = encoding.decode(&bytes).unwrap();
        for format in [FileFormat::Unix, FileFormat::Dos, FileFormat::Mac] {
            let compact = super::super::line_endings::normalize_literal(&decoded, format);
            let dense = normalize(&decoded, format);
            let compact = project_plain(&compact, Revision(7), decoded.source_start, bytes.len());
            let dense = project_plain(&dense, Revision(7), decoded.source_start, bytes.len());
            assert_eq!(compact.owned_text(), dense.owned_text());
            for source in 0..=bytes.len() {
                for affinity in [BoundaryAffinity::Upstream, BoundaryAffinity::Downstream] {
                    assert_eq!(
                        compact.map_source_boundary(Revision(7), source, affinity),
                        dense.map_source_boundary(Revision(7), source, affinity),
                        "{encoding:?} {format:?} source={source}"
                    );
                }
            }
            let boundaries = compact
                .owned_text()
                .char_indices()
                .map(|(at, _)| at)
                .chain(std::iter::once(compact.text_len()))
                .collect::<Vec<_>>();
            for &start in &boundaries {
                for &end in boundaries.iter().filter(|&&end| end >= start) {
                    assert_eq!(
                        compact.source_range(start..end),
                        dense.source_range(start..end)
                    );
                }
            }
        }
    }
}

#[test]
fn many_literal_hard_lines_do_not_create_scalar_or_line_mapping_tables() {
    let source = "x\n".repeat(100_000);
    let document = crate::document::Document::from_bytes(
        source.as_bytes().to_vec(),
        Encoding::Utf8,
        Format::PlainText,
    )
    .unwrap();
    let projection = document.projection();
    assert_eq!(projection.hard_line_count(), 100_001);
    assert!(
        projection.provenance.runs.len()
            <= source
                .len()
                .div_ceil(super::super::encoding::MAPPING_CHUNK_BYTES)
    );
    assert!(projection
        .provenance
        .boundaries
        .as_ref()
        .is_none_or(|boundaries| boundaries.len() <= projection.provenance.runs.len() * 2));
    assert_eq!(projection.source_range(12345..12346), Some(12345..12346));
}

#[test]
fn compact_literal_edit_windows_match_dense_source_patches_across_chunks() {
    for encoding in [
        Encoding::Utf8,
        Encoding::Latin1,
        Encoding::Utf16Le,
        Encoding::Utf16Be,
    ] {
        for file_format in [FileFormat::Unix, FileFormat::Dos] {
            let body = if encoding == Encoding::Latin1 {
                "éabcd\r\n"
            } else {
                "é😀e\u{301}abcd\r\n"
            };
            let mut source = encoding.bom_bytes().to_vec();
            source.extend(encoding.encode_fragment(&body.repeat(900)).unwrap());
            let mut document = crate::document::Document::from_bytes_with_file_format(
                source.clone(),
                encoding,
                Format::PlainText,
                file_format,
            )
            .unwrap();
            let mut seed = 31_u64;
            for step in 0..24 {
                let decoded = encoding.decode(&source).unwrap();
                let normalized = normalize(&decoded, file_format);
                let oracle = project_plain(
                    &normalized,
                    document.revision(),
                    decoded.source_start,
                    source.len(),
                );
                let boundaries = oracle
                    .owned_text()
                    .char_indices()
                    .map(|(at, _)| at)
                    .chain(std::iter::once(oracle.text_len()))
                    .filter(|&at| oracle.is_logical_grapheme_boundary(at).unwrap())
                    .collect::<Vec<_>>();
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                let index = seed as usize % boundaries.len();
                let end = (index + step % 3).min(boundaries.len() - 1);
                let range = boundaries[index]..boundaries[end];
                let replacement = if step % 5 == 0 { "\n" } else { "é" };
                let patch = oracle.source_range(range.clone()).unwrap();
                let physical = if replacement == "\n" && file_format == FileFormat::Dos {
                    "\r\n"
                } else {
                    replacement
                };
                source.splice(patch, encoding.encode_fragment(physical).unwrap());
                document.replace(range, replacement).unwrap();
                assert_eq!(
                    document.source_bytes(),
                    source,
                    "{encoding:?} {file_format:?} step={step}"
                );
                let decoded = encoding.decode(&source).unwrap();
                let normalized = normalize(&decoded, file_format);
                assert_eq!(document.owned_text(), normalized.text);
                let source_at = source.len() / 2;
                let reopened = project_plain(
                    &normalized,
                    document.revision(),
                    decoded.source_start,
                    source.len(),
                );
                assert_eq!(
                    document.projection().map_source_boundary(
                        document.revision(),
                        source_at,
                        BoundaryAffinity::Downstream
                    ),
                    reopened.map_source_boundary(
                        document.revision(),
                        source_at,
                        BoundaryAffinity::Downstream
                    )
                );
            }
        }
    }
}

fn markdown_at(source: &str, revision: Revision) -> FormattedDocument {
    let decoded = Encoding::Utf8.decode(source.as_bytes()).unwrap();
    let normalized = normalize(&decoded, FileFormat::Unix);
    project(&normalized, Format::Markdown, revision, 0, source.len())
}

fn markdown(source: &str) -> FormattedDocument {
    markdown_at(source, Revision(1))
}

#[test]
fn markdown_front_matter_projects_literal_yaml_with_hidden_delimiters() {
    let source =
        "---\nname: **literal**\ndescription: [unfinished\n\n----\n> literal\n---\n\n# Heading";
    let projected = markdown(source);
    let expected = "name: **literal**\ndescription: [unfinished\n\n----\n> literal\nHeading";
    assert_eq!(projected.owned_text(), expected);
    assert_eq!(projected.blocks().len(), 2);
    let metadata = &projected.blocks()[0];
    assert!(metadata.is_front_matter());
    assert_eq!(metadata.style.0, "Code Block");
    assert_eq!(metadata.code_language.as_deref(), Some("yaml"));
    assert!(metadata.code_language_label);
    assert_eq!(metadata.quote_depth, 0);
    assert!(!projected.blocks()[1].is_front_matter());
    assert_eq!(projected.blocks()[1].kind, BlockKind::Heading(1));
    assert!(projected.default_code_language(0).is_none());
    assert_eq!(
        projected
            .map_source_boundary(Revision(1), 4, BoundaryAffinity::Downstream)
            .unwrap()
            .formatted_offset,
        0
    );
}

#[test]
fn markdown_front_matter_empty_body_has_an_owned_caret_boundary() {
    for source in ["---\n---", "---\n\n---"] {
        let projected = markdown(source);
        assert_eq!(projected.owned_text(), "");
        assert_eq!(projected.blocks().len(), 1);
        assert!(projected.blocks()[0].is_front_matter());
        assert_eq!(projected.blocks()[0].range, 0..0);
        assert_eq!(
            projected
                .map_source_boundary(Revision(1), 4, BoundaryAffinity::Downstream)
                .unwrap()
                .formatted_offset,
            0
        );
    }
}

#[test]
fn markdown_front_matter_recognition_is_disabled_in_nonleading_bands() {
    let source = "---\nname: Example\n---";
    let decoded = Encoding::Utf8.decode(source.as_bytes()).unwrap();
    let normalized = normalize(&decoded, FileFormat::Unix);
    let projected = project_band(
        &normalized,
        Format::Markdown,
        Revision(1),
        0,
        source.len(),
        false,
    );
    assert!(projected
        .blocks()
        .iter()
        .all(|block| !block.is_front_matter()));
    assert!(projected.blocks().iter().any(|block| block.thematic_break));
    assert!(projected
        .blocks()
        .iter()
        .any(|block| block.kind == BlockKind::Heading(2)));
}

#[test]
fn markdown_front_matter_preserves_normalized_encoded_body_provenance() {
    for file_format in [FileFormat::Unix, FileFormat::Dos, FileFormat::Mac] {
        let ending = match file_format {
            FileFormat::Unix => "\n",
            FileFormat::Dos => "\r\n",
            FileFormat::Mac => "\r",
        };
        let source = ["---", "name: café", "second: true", "---"].join(ending);
        let decoded = Encoding::Utf8.decode(source.as_bytes()).unwrap();
        let normalized = normalize(&decoded, file_format);
        let projected = project(&normalized, Format::Markdown, Revision(1), 0, source.len());
        assert_eq!(projected.owned_text(), "name: café\nsecond: true");
        assert!(projected.blocks()[0].is_front_matter());
        assert_eq!(
            projected
                .map_source_boundary(Revision(1), 3 + ending.len(), BoundaryAffinity::Downstream)
                .unwrap()
                .formatted_offset,
            0
        );
    }
}

#[test]
fn reordered_source_bounds_include_distant_runs_after_a_lazy_suffix_shift() {
    let n = 2 * crate::document::range_index::RANGE_INDEX_LEAF_ITEMS + 1;
    let mut positions = (0..n).collect::<Vec<_>>();
    positions.swap(1, n - 2);
    let runs = IntervalRangeStore::new(
        positions
            .into_iter()
            .enumerate()
            .map(|(i, source)| {
                ProvenanceRun::indivisible(ProvenanceSpan {
                    formatted: i..i + 1,
                    source: source..source + 1,
                })
            })
            .collect(),
    );
    let shifted = runs
        .splice_transformed(
            1..1,
            vec![],
            1,
            1,
            Some((1, 4)),
            None,
            &mut RangeSpliceStats::default(),
        )
        .unwrap();
    assert_eq!(shifted.auxiliary_bounds(0..0), None);
    assert_eq!(shifted.auxiliary_bounds(0..n / 2), Some(0..n + 2));
    assert_eq!(shifted.auxiliary_bounds(n / 2..n), Some(4..n + 3));
    assert_eq!(shifted.auxiliary_bounds(2..n - 2), Some(5..n + 1));
}

#[test]
fn empty_caret_seeds_do_not_reorder_real_source_contributors() {
    let projected = markdown("- foo\n-   \n- bar\n");
    assert!(projected.source_ordered);
    for provenance in [
        vec![
            ProvenanceSpan {
                formatted: 0..1,
                source: 2..3,
            },
            ProvenanceSpan {
                formatted: 1..2,
                source: 0..1,
            },
        ],
        vec![
            ProvenanceSpan {
                formatted: 0..1,
                source: 2..3,
            },
            ProvenanceSpan {
                formatted: 1..1,
                source: 0..1,
            },
            ProvenanceSpan {
                formatted: 1..2,
                source: 3..4,
            },
        ],
    ] {
        let projected = FormattedDocument::from_parts(
            Revision(1),
            "ab".to_owned(),
            blocks_for_plain_text("ab"),
            Vec::new(),
            provenance,
            Vec::new(),
            StyleSheet::default(),
            0,
            4,
        );
        assert!(!projected.source_ordered);
    }
}

fn plain(text: String, revision: Revision) -> FormattedDocument {
    let length = text.len();
    FormattedDocument::from_parts(
        revision,
        text.clone(),
        blocks_for_plain_text(&text),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        StyleSheet::default(),
        0,
        length,
    )
}

fn add_direct_assignments(document: &mut FormattedDocument) {
    document.document_style.direct_canvas.padding_left = Some(17.0);
    document.document_style.direct_default_character.size = Some(16.0.into());
    let mut blocks = document.blocks.to_vec();
    blocks[0].direct_paragraph.margin_bottom = Some(9.0);
    blocks[0].direct_default_character.font_families = Some(vec!["Assigned Serif".to_owned()]);
    document.blocks = OrderedRangeStore::new(blocks);
}

#[test]
fn many_separate_paragraph_splits_inherit_direct_properties_locally() {
    const COUNT: usize = 5_000;
    let old_text = "a\n".repeat(COUNT);
    let new_text = "a\nb\n".repeat(COUNT);
    let mut before = plain(old_text.clone(), Revision(1));
    let next_id = before.assign_initial_block_ids(1).unwrap();
    let mut blocks = before.blocks().to_vec();
    for block in &mut blocks {
        block.direct_paragraph.margin_bottom = Some(9.0);
    }
    before.install_paragraph_partition(blocks);
    let mut after = plain(new_text.clone(), Revision(2));
    let edits = (0..COUNT)
        .map(|index| TextEdit::new(index * 2..index * 2 + 1, "a\nb"))
        .collect::<Vec<_>>();
    let map = PositionMap::for_text_snapshots(
        DocumentId(1),
        Revision(1),
        Revision(2),
        &before,
        &after,
        edits
            .iter()
            .map(|edit| {
                super::super::Splice::new(edit.range.clone(), edit.replacement.len()).unwrap()
            })
            .collect(),
    )
    .unwrap();
    after
        .install_reconciled_block_ids(&before, &edits, &map, next_id, &[])
        .unwrap();
    assert_eq!(after.blocks().len(), COUNT * 2 + 1);
    assert!(after
        .blocks()
        .iter()
        .all(|block| block.direct_paragraph.margin_bottom == Some(9.0)));
}

#[test]
fn batched_grapheme_provenance_matches_checked_point_queries() {
    for (format, source) in [
        (Format::PlainText, "A\r\nB e\u{301} क्‍ष 👩🏽‍💻 🇺🇸🇨🇦\n\u{301}end"),
        (
            Format::Markdown,
            "# e\u{301} **bold**\n\n- item\n  continuation\n\n```\ncode\n\n```",
        ),
    ] {
        let document = super::super::Document::from_bytes(
            source.as_bytes().to_vec(),
            super::super::Encoding::Utf8,
            format,
        )
        .unwrap();
        let projection = document.projection();
        let text = projection.owned_text();
        let expected = text
            .grapheme_indices(true)
            .map(|(at, item)| (at, item, projection.source_range(at..at + item.len())))
            .collect::<Vec<_>>();
        assert_eq!(
            projection
                .scan_text()
                .source_grapheme_ranges()
                .collect::<Vec<_>>(),
            expected,
            "{format:?}"
        );
    }
    for spans in [
        vec![],
        vec![
            ProvenanceSpan {
                formatted: 0..2,
                source: 0..2,
            },
            ProvenanceSpan {
                formatted: 1..1,
                source: 1..1,
            },
        ],
    ] {
        let base = plain("ab".into(), Revision(0));
        let projection = FormattedDocument::from_parts(
            Revision(0),
            "ab".into(),
            base.blocks().to_vec(),
            vec![],
            spans,
            vec![],
            StyleSheet::default(),
            0,
            2,
        );
        let text = projection.owned_text();
        let expected = text
            .grapheme_indices(true)
            .map(|(at, item)| (at, item, projection.source_range(at..at + item.len())))
            .collect::<Vec<_>>();
        assert_eq!(
            projection
                .scan_text()
                .source_grapheme_ranges()
                .collect::<Vec<_>>(),
            expected
        );
    }
}

#[test]
fn local_contributor_lookup_includes_whole_graphemes_and_reordered_children() {
    let document = super::super::Document::from_bytes(
        "before\n\ne\u{301} after".as_bytes().to_vec(),
        super::super::Encoding::Utf8,
        Format::Markdown,
    )
    .unwrap();
    let projection = document.projection();
    let ranges = projection.source_grapheme_lookup_ranges([9..11]).unwrap();
    assert_eq!(ranges.len(), 1);
    let items = projection.source_grapheme_ranges_in(&ranges[0]).unwrap();
    assert_eq!(items, vec![(7, "e\u{301}".into(), Some(8..11))]);

    let base = plain("ABC".into(), Revision(0));
    let projection = FormattedDocument::from_parts(
        Revision(0),
        "ABC".into(),
        base.blocks().to_vec(),
        vec![],
        vec![
            ProvenanceSpan {
                formatted: 0..1,
                source: 2..3,
            },
            ProvenanceSpan {
                formatted: 1..2,
                source: 0..1,
            },
            ProvenanceSpan {
                formatted: 2..3,
                source: 1..2,
            },
        ],
        vec![],
        StyleSheet::default(),
        0,
        3,
    );
    assert_eq!(
        projection.source_grapheme_lookup_ranges([0..2]).unwrap(),
        vec![1..3]
    );
    assert_eq!(
        projection.source_grapheme_ranges_in(&(1..3)).unwrap(),
        vec![(1, "B".into(), Some(0..1)), (2, "C".into(), Some(1..2))]
    );
}

#[test]
fn plain_and_markdown_project_default_root_and_paragraph_assignments() {
    let plain = plain("plain".to_owned(), Revision(1));
    let markdown = markdown("# heading\nbody");

    for projection in [&plain, &markdown] {
        assert_eq!(
            projection.document_style.style,
            projection.style_sheet.base_paragraph
        );
        assert_eq!(
            projection.document_style.direct_canvas,
            BlockProperties::default()
        );
        assert_eq!(
            projection.document_style.direct_default_character,
            CharacterProperties::default()
        );
        assert!(projection.blocks().iter().all(|block| {
            block.direct_paragraph == BlockProperties::default()
                && block.direct_default_character == CharacterProperties::default()
        }));
    }
    assert_eq!(plain.blocks()[0].style, plain.style_sheet.base_paragraph);
    assert_eq!(markdown.blocks()[0].style, StyleId::from("Heading1"));
    assert_eq!(
        markdown.blocks()[1].style,
        markdown.style_sheet.base_paragraph
    );
}

#[test]
fn html_table_empty_and_covered_rows_keep_ids_after_earlier_syntax_shifts() {
    let table = "<table><tr></tr><tr><td rowspan=3>A</td></tr><tr></tr><tr></tr></table>";
    let mut previous = markdown(&format!("# Title\n\n{table}"));
    previous.assign_initial_block_ids(1).unwrap();
    let mut candidate = markdown_at(&format!("## Title\n\n{table}"), Revision(2));
    candidate.install_unchanged_block_ids(&previous).unwrap();

    let old = &previous.tables()[0];
    let new = &candidate.tables()[0];
    assert_ne!(old.source_range, new.source_range);
    assert_eq!(new.id, old.id);
    assert_eq!(new.rows.len(), 4);
    for (before, after) in old.rows.iter().zip(new.rows.iter()) {
        assert_eq!(before.id, after.id);
    }
}

#[test]
fn unchanged_projection_and_history_preserve_all_direct_assignments() {
    let mut previous = plain("first\nsecond".to_owned(), Revision(1));
    previous.assign_initial_block_ids(1).unwrap();
    add_direct_assignments(&mut previous);
    let expected_root = previous.document_style.clone();
    let expected_block = previous.blocks()[0].clone();

    let mut candidate = plain("first\nsecond".to_owned(), Revision(2));
    candidate.install_unchanged_block_ids(&previous).unwrap();
    assert_eq!(candidate.document_style, expected_root);
    assert_eq!(candidate.blocks()[0], expected_block);

    let mut history = History::new(previous);
    history.commit(candidate, false);
    assert!(history.undo());
    assert_eq!(history.current().document_style, expected_root);
    assert_eq!(history.current().blocks()[0], expected_block);
    assert!(history.redo());
    assert_eq!(history.current().document_style, expected_root);
    assert_eq!(history.current().blocks()[0], expected_block);
}

#[test]
fn text_reconciliation_carries_assignments_with_the_retained_block() {
    let old_text = "first\nsecond".to_owned();
    let new_text = "prefix first\nsecond".to_owned();
    let mut previous = plain(old_text.clone(), Revision(1));
    let next_id = previous.assign_initial_block_ids(1).unwrap();
    add_direct_assignments(&mut previous);
    let expected_root = previous.document_style.clone();
    let expected_id = previous.blocks()[0].id;
    let expected_paragraph = previous.blocks()[0].direct_paragraph.clone();
    let expected_character = previous.blocks()[0].direct_default_character.clone();
    let mut candidate = plain(new_text.clone(), Revision(2));
    let edits = vec![TextEdit::new(0..0, "prefix ")];
    let map = PositionMap::for_text(
        DocumentId(1),
        Revision(1),
        Revision(2),
        &old_text,
        &new_text,
        vec![Splice::new(0..0, 7).unwrap()],
    )
    .unwrap();

    candidate
        .install_reconciled_block_ids(&previous, &edits, &map, next_id, &[])
        .unwrap();
    assert_eq!(candidate.document_style, expected_root);
    assert_eq!(candidate.blocks()[0].id, expected_id);
    assert_eq!(candidate.blocks()[0].direct_paragraph, expected_paragraph);
    assert_eq!(
        candidate.blocks()[0].direct_default_character,
        expected_character
    );
}

#[test]
fn paragraph_splits_inherit_direct_assignments_at_start_middle_and_end() {
    for (old_text, new_text, edit) in [
        ("styled", "\nstyled", TextEdit::new(0..0, "\n")),
        ("styled", "sty\nled", TextEdit::new(3..3, "\n")),
        ("styled", "styled\n", TextEdit::new(6..6, "\n")),
    ] {
        let mut previous = plain(old_text.to_owned(), Revision(1));
        let next_id = previous.assign_initial_block_ids(1).unwrap();
        add_direct_assignments(&mut previous);
        let old_id = previous.blocks()[0].id;
        let expected_paragraph = previous.blocks()[0].direct_paragraph.clone();
        let expected_character = previous.blocks()[0].direct_default_character.clone();
        let mut candidate = plain(new_text.to_owned(), Revision(2));
        let map = PositionMap::for_text(
            DocumentId(1),
            Revision(1),
            Revision(2),
            old_text,
            new_text,
            vec![Splice::new(edit.range.clone(), edit.replacement.len()).unwrap()],
        )
        .unwrap();

        candidate
            .install_reconciled_block_ids(&previous, &[edit], &map, next_id, &[])
            .unwrap();
        assert_eq!(candidate.blocks.len(), 2);
        assert!(candidate.blocks().iter().all(|block| {
            block.direct_paragraph == expected_paragraph
                && block.direct_default_character == expected_character
        }));
        let retained_index = if new_text.starts_with('\n') { 1 } else { 0 };
        assert_eq!(candidate.blocks()[retained_index].id, old_id);
    }
}

#[test]
fn split_inheritance_does_not_replace_projected_markdown_block_styles() {
    let old_text = "title";
    let new_text = "title\nbody";
    let mut previous = markdown_at("# title", Revision(1));
    let next_id = previous.assign_initial_block_ids(1).unwrap();
    add_direct_assignments(&mut previous);
    let expected_paragraph = previous.blocks()[0].direct_paragraph.clone();
    let expected_character = previous.blocks()[0].direct_default_character.clone();
    let mut candidate = markdown_at("# title\nbody", Revision(2));
    let edit = TextEdit::new(5..5, "\nbody");
    let map = PositionMap::for_text(
        DocumentId(1),
        Revision(1),
        Revision(2),
        old_text,
        new_text,
        vec![Splice::new(edit.range.clone(), edit.replacement.len()).unwrap()],
    )
    .unwrap();

    candidate
        .install_reconciled_block_ids(&previous, &[edit], &map, next_id, &[])
        .unwrap();
    assert_eq!(candidate.blocks()[0].style, StyleId::from("Heading1"));
    assert_eq!(candidate.blocks()[1].style, StyleId::from("Paragraph"));
    assert!(candidate.blocks().iter().all(|block| {
        block.direct_paragraph == expected_paragraph
            && block.direct_default_character == expected_character
    }));
}

#[test]
fn unchanged_source_backed_block_may_retain_id_when_kind_changes() {
    let mut previous = plain("title\nbody".to_owned(), Revision(1));
    previous.assign_initial_block_ids(1).unwrap();
    let mut candidate = plain("title\nbody".to_owned(), Revision(2));
    let mut blocks = candidate.blocks.to_vec();
    blocks[0].kind = BlockKind::Heading(1);
    blocks[0].style = "Heading1".into();
    candidate.blocks = OrderedRangeStore::new(blocks);

    candidate.install_unchanged_block_ids(&previous).unwrap();
    assert_eq!(candidate.blocks()[0].id, previous.blocks()[0].id);
    assert_eq!(candidate.blocks()[0].kind, BlockKind::Heading(1));
}

#[test]
fn large_block_reconciliation_preserves_all_shifted_ids_without_pairwise_diffing() {
    const LINES: usize = 100_000;
    let old_text = format!("{}tail", "x\n".repeat(LINES));
    let new_text = format!("new\n{old_text}");
    let mut previous = plain(old_text.clone(), Revision(1));
    let next_id = previous.assign_initial_block_ids(1).unwrap();
    let previous_last = previous.blocks().last().unwrap().id;
    let mut candidate = plain(new_text.clone(), Revision(2));
    let edits = vec![TextEdit::new(0..0, "new\n")];
    let map = PositionMap::for_text(
        DocumentId(1),
        Revision(1),
        Revision(2),
        &old_text,
        &new_text,
        vec![Splice::new(0..0, 4).unwrap()],
    )
    .unwrap();

    let after = candidate
        .install_reconciled_block_ids(&previous, &edits, &map, next_id, &[])
        .unwrap();
    assert_eq!(candidate.blocks.len(), LINES + 2);
    assert_eq!(candidate.blocks()[0].id, next_id);
    assert_eq!(candidate.blocks()[1].id, previous.blocks()[0].id);
    assert_eq!(candidate.blocks().last().unwrap().id, previous_last);
    assert_eq!(after, next_id + 1);
}

#[test]
fn markdown_plain_paragraphs_keep_encoded_ranges_across_inline_markup() {
    let source = "café 中文\r\n\r\n**α**β\r\n\r\n尾😀";
    for encoding in [Encoding::Utf8, Encoding::Utf16Le, Encoding::Utf16Be] {
        let bytes = encoding.encode_fragment(source).unwrap();
        let normalized = normalize(&encoding.decode(&bytes).unwrap(), FileFormat::Dos);
        let projected = project(&normalized, Format::Markdown, Revision(1), 0, bytes.len());
        let text = projected.owned_text();
        assert_eq!(text, "café 中文\nαβ\n尾😀");
        for word in ["café 中文", "α", "β", "尾😀"] {
            let at = text.find(word).unwrap();
            let start = encoding.encoded_text_len(&source[..source.find(word).unwrap()]);
            assert_eq!(
                projected.source_range(at..at + word.len()),
                Some(start..start + encoding.encoded_text_len(word))
            );
        }
    }
}

#[test]
fn markdown_recognizes_each_inline_construct_in_otherwise_plain_prose() {
    for (body, visible) in [
        ("*one*", "one"),
        ("_two_", "two"),
        ("~~three~~", "three"),
        ("`four`", "four"),
        ("\\!", "!"),
        ("&amp;", "&"),
        ("<br>", "\n"),
        ("[label](dest)", "label"),
    ] {
        assert_eq!(
            markdown(&format!("before {body} after")).owned_text(),
            format!("before {visible} after")
        );
    }
    for url in ["http://a.b", "https://a.b", "www.a.b", "a@b.c"] {
        let projected = markdown(&format!("before {url} after"));
        let text = projected.owned_text();
        assert!(
            projected.style_spans().iter().any(|span| span.application
                == StyleApplication::Automatic("Link".into())
                && &text[span.range.clone()] == url),
            "{url}"
        );
    }
}

#[test]
fn markdown_projects_headings_and_inline_styles() {
    let projected = markdown("# A **bold** and *soft* with `code`\nplain");
    assert_eq!(projected.owned_text(), "A bold and soft with code\nplain");
    assert_eq!(projected.text_tree().hard_line_count(), 2);
    assert_eq!(projected.text_tree().hard_line_start(1).unwrap(), 26);
    assert_eq!(projected.blocks()[0].kind, BlockKind::Heading(1));
    assert_eq!(projected.blocks()[1].kind, BlockKind::Paragraph);
    assert_eq!(projected.styles.len(), 4);
    assert_eq!(projected.style_spans()[0].range, 2..6);
    assert_eq!(
        projected.style_spans()[0].application,
        StyleApplication::Semantic(SemanticInlineStyle::Strong)
    );
}

#[test]
fn escaped_markdown_is_visible_but_escape_has_provenance() {
    let projected = markdown("\\*literal\\*");
    assert_eq!(projected.owned_text(), "*literal*");
    assert_eq!(projected.provenance()[0].source, 0..2);
}

#[test]
fn formatted_range_maps_inside_delimiters() {
    let projected = markdown("**bold** next");
    assert_eq!(projected.source_range(0..4), Some(2..6));
    assert_eq!(projected.source_insertion_point(4, false), Some(6));
    assert_eq!(projected.source_insertion_point(4, true), Some(8));
}

#[test]
fn markdown_visible_source_ranges_exclude_adjacent_style_delimiters() {
    let projected = markdown("**ab**_cd_ tail");
    assert_eq!(projected.owned_text(), "abcd tail");
    assert_eq!(projected.source_range(1..3), Some(3..8));
    assert_eq!(
        projected.line_local_visible_source_runs(1..3),
        Some(vec![
            VisibleSourceRun {
                formatted: 1..2,
                source: 3..4,
            },
            VisibleSourceRun {
                formatted: 2..3,
                source: 7..8,
            },
        ])
    );
    assert!(!projected.markdown_replacement_begins_in_code(&(1..3)));
}

#[test]
fn line_local_source_ranges_decline_cross_line_and_relational_mappings() {
    let projected = markdown("**a**\n\n_b_");
    assert_eq!(projected.line_local_visible_source_runs(0..3), None);

    let relational = FormattedDocument::from_parts(
        Revision(7),
        "ab".to_owned(),
        blocks_for_plain_text("ab"),
        Vec::new(),
        vec![
            ProvenanceSpan {
                formatted: 0..1,
                source: 0..2,
            },
            ProvenanceSpan {
                formatted: 1..2,
                source: 1..3,
            },
        ],
        Vec::new(),
        StyleSheet::default(),
        0,
        3,
    );
    assert_eq!(relational.line_local_visible_source_runs(0..2), None);
}

#[test]
fn markdown_replacement_context_uses_the_downstream_start_style() {
    let projected = markdown("`ab`plain`cd`");
    assert!(projected.markdown_replacement_begins_in_code(&(1..3)));
    assert!(!projected.markdown_replacement_begins_in_code(&(2..4)));
    assert!(projected.markdown_replacement_begins_in_code(&(7..7)));
    assert!(!projected.markdown_replacement_begins_in_code(&(2..2)));
}

#[test]
fn source_boundary_affinity_selects_distinct_projection_sides() {
    let projected = FormattedDocument::from_parts(
        Revision(7),
        "abc".to_owned(),
        blocks_for_plain_text("abc"),
        Vec::new(),
        vec![
            ProvenanceSpan {
                formatted: 0..1,
                source: 0..1,
            },
            ProvenanceSpan {
                formatted: 2..3,
                source: 1..2,
            },
        ],
        Vec::new(),
        StyleSheet::default(),
        0,
        2,
    );
    assert_eq!(
        projected
            .map_source_boundary(Revision(7), 1, BoundaryAffinity::Upstream)
            .unwrap()
            .formatted_offset,
        1
    );
    assert_eq!(
        projected
            .map_source_boundary(Revision(7), 1, BoundaryAffinity::Downstream)
            .unwrap()
            .formatted_offset,
        2
    );
}

#[test]
fn source_boundary_unique_preferred_side_ignores_ambiguous_opposite_side() {
    for (source_ranges, source_offset, affinity, expected, ambiguous) in [
        (
            [0..1, 1..2, 1..3],
            1,
            BoundaryAffinity::Upstream,
            1,
            vec![1, 2],
        ),
        (
            [0..2, 1..2, 2..3],
            2,
            BoundaryAffinity::Downstream,
            2,
            vec![1, 2],
        ),
    ] {
        let projected = FormattedDocument::from_parts(
            Revision(7),
            "abc".to_owned(),
            blocks_for_plain_text("abc"),
            Vec::new(),
            source_ranges
                .into_iter()
                .enumerate()
                .map(|(at, source)| ProvenanceSpan {
                    formatted: at..at + 1,
                    source,
                })
                .collect(),
            Vec::new(),
            StyleSheet::default(),
            0,
            3,
        );
        assert_eq!(
            projected
                .map_source_boundary(Revision(7), source_offset, affinity)
                .unwrap()
                .formatted_offset,
            expected
        );
        let opposite = match affinity {
            BoundaryAffinity::Upstream => BoundaryAffinity::Downstream,
            BoundaryAffinity::Downstream => BoundaryAffinity::Upstream,
        };
        assert_eq!(
            projected.map_source_boundary(Revision(7), source_offset, opposite),
            Err(SourceToTextError::AmbiguousBoundary {
                source_offset,
                candidates: ambiguous
            })
        );
    }
}

#[test]
fn implicit_html_paragraph_close_keeps_its_downstream_source_boundary() {
    for (source, boundary, expected) in [("<p>a<p>b", 4, 1), ("<p><p>b", 3, 0)] {
        let projected = markdown(source);
        assert_eq!(
            projected
                .map_source_boundary(projected.revision(), boundary, BoundaryAffinity::Downstream)
                .unwrap()
                .formatted_offset,
            expected,
            "{source}"
        );
    }
}

#[test]
fn source_boundary_mapping_reports_ambiguity_staleness_and_bounds() {
    let projected = FormattedDocument::from_parts(
        Revision(7),
        "abc".to_owned(),
        blocks_for_plain_text("abc"),
        Vec::new(),
        vec![
            ProvenanceSpan {
                formatted: 0..1,
                source: 1..2,
            },
            ProvenanceSpan {
                formatted: 2..3,
                source: 1..3,
            },
        ],
        Vec::new(),
        StyleSheet::default(),
        0,
        3,
    );
    assert_eq!(
        projected.map_source_boundary(Revision(7), 1, BoundaryAffinity::Downstream),
        Err(SourceToTextError::AmbiguousBoundary {
            source_offset: 1,
            candidates: vec![0, 2]
        })
    );
    assert!(matches!(
        projected.map_source_boundary(Revision(6), 1, BoundaryAffinity::Downstream),
        Err(SourceToTextError::WrongSnapshot { .. })
    ));
    assert_eq!(
        projected.map_source_boundary(Revision(7), 4, BoundaryAffinity::Downstream),
        Err(SourceToTextError::SourceOffsetOutOfBounds {
            offset: 4,
            length: 3
        })
    );
}

#[test]
fn block_validation_seeks_once_per_leaf_for_short_lines() {
    use crate::document::FORMATTED_TEXT_LEAF_BYTES;
    use std::cell::Cell;

    struct CountingText {
        tree: FormattedTextTree,
        seeks: Cell<usize>,
    }
    impl PartitionText for CountingText {
        fn len(&self) -> usize {
            self.tree.byte_len()
        }
        fn byte_chunk_at(&self, offset: usize) -> &[u8] {
            self.seeks.set(self.seeks.get() + 1);
            self.tree.byte_chunk_at(offset)
        }
    }

    let row = "é\n";
    let text = row.repeat(FORMATTED_TEXT_LEAF_BYTES / row.len() + 1);
    let blocks = blocks_for_plain_text(&text);
    let counted = CountingText {
        tree: FormattedTextTree::try_from_text(text).unwrap(),
        seeks: Cell::new(0),
    };
    validate_block_partition(&counted, &blocks).unwrap();
    assert_eq!(counted.tree.leaf_count(), 2);
    assert_eq!(counted.seeks.get(), 2);
}

#[test]
fn initial_line_ids_follow_checked_blocks_including_empty_lines() {
    let mut projection = plain("é\n\n茶\n".to_owned(), Revision(1));
    assert_eq!(projection.assign_initial_block_ids(7), Ok(11));
    let lines = projection.hard_lines.to_vec();
    assert_eq!(lines.len(), 4);
    for (index, (line, block)) in lines.iter().zip(projection.blocks.items()).enumerate() {
        assert_eq!(line.id, 7 + index as u64);
        assert_eq!(line.id, block.id);
        assert_eq!(line.range, block.range);
        assert_eq!(line.separator_length, usize::from(index < 3));
    }

    // Keep the ranges contiguous around a purported separator inside é.
    let mut malformed = projection.blocks.to_vec();
    malformed[0].range.end = 1;
    malformed[1].range.start = 2;
    projection.blocks = OrderedRangeStore::new(malformed);
    assert_eq!(
        projection.assign_initial_block_ids(11),
        Err(BlockIdentityError::InvalidProjection)
    );
    assert_eq!(projection.hard_lines.to_vec(), lines);
}

#[test]
fn malformed_current_adapter_partition_is_rejected_before_line_index_rebuild() {
    let mut projection = plain("a\nb".to_owned(), Revision(1));
    let original_lines = projection.hard_lines.clone();
    let mut malformed = projection.blocks.to_vec();
    malformed[1].range = 3..3;
    projection.blocks = OrderedRangeStore::new(malformed);

    assert_eq!(
        projection.rebuild_hard_lines_from_blocks(None),
        Err(BlockIdentityError::InvalidProjection)
    );
    assert_eq!(projection.hard_lines, original_lines);
}

#[test]
fn many_style_spans_are_queried_through_a_bounded_interval_frontier() {
    const SPANS: usize = 100_000;
    let text = "x ".repeat(SPANS);
    let styles = (0..SPANS)
        .map(|index| StyleSpan {
            range: index * 2..index * 2 + 1,
            application: StyleApplication::Semantic(SemanticInlineStyle::Strong),
        })
        .collect();
    let projection = FormattedDocument::from_parts(
        Revision(1),
        text.clone(),
        blocks_for_plain_text(&text),
        styles,
        Vec::new(),
        Vec::new(),
        StyleSheet::default(),
        0,
        text.len(),
    );
    let query_start = (SPANS - 2) * 2;
    let (matches, stats) = projection
        .styles
        .query_overlapping_with_stats(&(query_start..query_start + 1));

    assert_eq!(matches.len(), 1);
    assert_eq!(matches[0].range, query_start..query_start + 1);
    assert!(stats.nodes_visited <= 40, "{stats:?}");
    assert!(stats.items_examined <= 64, "{stats:?}");
    assert!(projection.styles.invariant_holds());
}

#[test]
fn extremely_long_single_block_has_constant_size_regional_result() {
    let projection = plain("x".repeat(4 * 1024 * 1024), Revision(1));
    let middle = projection.text_len() / 2;
    let (blocks, stats) = projection
        .blocks
        .query_touching_with_stats(&(middle..middle));

    assert_eq!(blocks.len(), 1);
    assert_eq!(blocks[0].range, 0..projection.text_len());
    assert_eq!(stats.nodes_visited, 1);
    assert_eq!(stats.items_examined, 1);
    assert!(projection.blocks.invariant_holds());
}

#[test]
fn hard_line_snapshot_batches_match_a_random_flat_oracle() {
    const LINES: usize = 20_000;
    let mut seed = 0x6a09_e667_f3bc_c909_u64;
    let mut text = String::new();
    let mut expected = Vec::with_capacity(LINES);
    for line in 0..LINES {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        let length = usize::try_from(seed % 9).unwrap();
        let start = text.len();
        text.extend(std::iter::repeat_n('x', length));
        expected.push(start..text.len());
        if line + 1 != LINES {
            text.push('\n');
        }
    }
    let projection = plain(text, Revision(7));
    let snapshot = HardLineSnapshot::new(DocumentId(91), &projection);

    for _ in 0..2_000 {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        let start = usize::try_from(seed % u64::try_from(LINES + 1).unwrap()).unwrap();
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        let remaining = LINES - start;
        let count = usize::try_from(seed % u64::try_from(remaining + 1).unwrap()).unwrap();
        let end = start + count;
        let actual = snapshot.lines(start..end).unwrap();
        assert_eq!(actual.len(), count);
        for (relative, info) in actual.iter().enumerate() {
            let index = start + relative;
            assert_eq!(info.document(), DocumentId(91));
            assert_eq!(info.revision(), Revision(7));
            assert_eq!(info.index(), index);
            assert_eq!(info.content_range(), expected[index]);
            let separator =
                (index + 1 != LINES).then(|| expected[index].end..expected[index].end + 1);
            assert_eq!(info.separator_range(), separator);
        }

        let expected_extent = if start == end {
            let boundary = expected
                .get(start)
                .map_or(snapshot.text_length(), |line| line.start);
            boundary..boundary
        } else {
            let final_end = if end == LINES {
                expected[end - 1].end
            } else {
                expected[end - 1].end + 1
            };
            expected[start].start..final_end
        };
        assert_eq!(
            snapshot.linewise_extent(start..end).unwrap(),
            expected_extent
        );
    }

    for _ in 0..2_000 {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        let offset =
            usize::try_from(seed % u64::try_from(snapshot.text_length() + 1).unwrap()).unwrap();
        let expected_index = expected
            .iter()
            .rposition(|line| line.start <= offset && offset <= line.end)
            .unwrap();
        let actual = snapshot.line_at_offset(offset).unwrap();
        assert_eq!(actual.index(), expected_index);
        assert_eq!(actual.content_range(), expected[expected_index]);
    }
}

#[test]
fn million_line_snapshot_batch_visits_only_the_requested_frontier() {
    const LINES: usize = 1_000_000;
    const REQUESTED: usize = 7;
    let mut text = "x\n".repeat(LINES - 1);
    text.push('x');
    let hard_lines = (0..LINES)
        .map(|index| HardLine {
            id: u64::try_from(index + 1).unwrap(),
            range: index * 2..index * 2 + 1,
            separator_length: usize::from(index + 1 != LINES),
        })
        .collect();
    let snapshot = HardLineSnapshot {
        document: DocumentId(1),
        revision: Revision(2),
        comment_context_cache: crate::document::comment_context::fresh_cache(),
        text_tree: FormattedTextTree::try_from_text(text).unwrap(),
        hard_lines: OrderedRangeStore::new(hard_lines),
        inline_images: IntervalRangeStore::new(Vec::new()),
    };
    let start = LINES - REQUESTED;
    let (lines, stats) = snapshot.lines_with_stats(start..LINES).unwrap();

    assert_eq!(lines.len(), REQUESTED);
    assert_eq!(lines[0].index(), start);
    assert_eq!(lines.last().unwrap().index(), LINES - 1);
    assert!(stats.nodes_visited <= 48, "{stats:?}");
    assert_eq!(stats.items_examined, REQUESTED);
}

/// Pin the format vocabulary by membership. Adding a format must be a
/// deliberate decision about every predicate, not an inherited default.
#[test]
fn format_predicates_have_exact_membership() {
    const ALL: [Format; 3] = [Format::PlainText, Format::Markdown, Format::Code];

    fn members(predicate: fn(Format) -> bool) -> Vec<Format> {
        ALL.into_iter()
            .filter(|format| predicate(*format))
            .collect()
    }

    assert_eq!(members(Format::is_markdown), [Format::Markdown]);
    assert_eq!(members(Format::is_code), [Format::Code]);
    assert_eq!(
        members(Format::is_literal),
        [Format::PlainText, Format::Code]
    );
    // Every format is exactly one of literal or Markdown.
    for format in ALL {
        assert_ne!(format.is_markdown(), format.is_literal(), "{format:?}");
    }
}
