use viem_core::document::{BlockKind, BoundaryAffinity, HistoryNavigationRequest, ModelRequest};
use viem_core::{Document, Encoding, Format};

fn split(document: &mut Document, at: usize) {
    document
        .apply_model_request(ModelRequest::InsertListParagraph {
            document: document.id(),
            revision: document.revision(),
            at,
            affinity: BoundaryAffinity::Downstream,
        })
        .unwrap_or_else(|error| {
            panic!(
                "{error:?}; at={at}; source={:?}",
                String::from_utf8_lossy(&document.source_bytes())
            )
        });
}

fn verify_reopen(document: &Document) {
    let reopened = Document::from_bytes(
        document.source_bytes(),
        document.encoding(),
        Format::Markdown,
    )
    .unwrap();
    assert_eq!(reopened.owned_text(), document.owned_text());
    let blocks = |doc: &Document| {
        doc.projection()
            .blocks()
            .iter()
            .map(|block| {
                (
                    block.range.clone(),
                    block.kind.clone(),
                    block.style.clone(),
                    block.quote_depth,
                    block.list_loose,
                    block
                        .containers
                        .iter()
                        .map(|member| {
                            (
                                member.container.kind,
                                member.container.style.clone(),
                                member.starts_here,
                                member.ends_here,
                            )
                        })
                        .collect::<Vec<_>>(),
                )
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(blocks(&reopened), blocks(document));
    assert_eq!(
        reopened.projection().style_spans(),
        document.projection().style_spans()
    );
}

fn verify_regional_split(source: &str, expected: &str, at: usize, list_source_bytes: usize) {
    use viem_core::document::measure_document_work;
    let mut doc =
        Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, Format::Markdown).unwrap();
    let (_, work) = measure_document_work(|| split(&mut doc, at));
    assert_eq!(work.source_full_materializations, 0, "{work:?}");
    assert_eq!(work.formatted_full_materialized_bytes, 0, "{work:?}");
    assert_eq!(work.full_projection_candidates, 0, "{work:?}");
    assert!(
        work.source_decoded_bytes < list_source_bytes * 3 + 1024,
        "{work:?}"
    );
    assert!(
        work.projected_formatted_bytes < list_source_bytes + 1024,
        "{work:?}"
    );
    assert_eq!(doc.source_bytes(), expected.as_bytes());
    verify_reopen(&doc);
    doc.apply_model_request(ModelRequest::NavigateHistory {
        document: doc.id(),
        revision: doc.revision(),
        navigation: HistoryNavigationRequest::Undo,
    })
    .unwrap();
    assert_eq!(doc.source_bytes(), source.as_bytes());
    doc.apply_model_request(ModelRequest::NavigateHistory {
        document: doc.id(),
        revision: doc.revision(),
        navigation: HistoryNavigationRequest::Redo,
    })
    .unwrap();
    assert_eq!(doc.source_bytes(), expected.as_bytes());
    verify_reopen(&doc);
}

#[test]
fn list_paragraph_split_retains_owner_and_roundtrips() {
    for (source, at, expected) in [
        ("- first", 5, "first\n"),
        ("- first", 0, "\nfirst"),
        ("- first", 2, "fi\nrst"),
        ("- ", 0, "\n"),
        ("-", 0, "\n"),
        ("- first\n- second", 5, "first\n\nsecond"),
        ("- first\n\n  <span></span>", 6, "first\n\n"),
        ("- - first", 2, "fi\nrst"),
        ("-\tfirst", 2, "fi\nrst"),
        ("9) first\n1) second", 2, "fi\nrst\nsecond"),
        ("> - first\n> - second", 5, "first\n\nsecond"),
        ("- parent\n  - child\n- next", 12, "parent\nchild\n\nnext"),
        (
            "> - parent\n>   - child\n> - next",
            9,
            "parent\nch\nild\nnext",
        ),
        ("- first\n\n  second\n- next", 9, "first\nsec\nond\nnext"),
        ("- **first**", 2, "fi\nrst"),
        ("- [first](target)", 2, "fi\nrst"),
        ("- # first", 2, "fi\nrst"),
        ("- # first ##", 2, "fi\nrst"),
        ("- > first", 2, "fi\nrst"),
        ("- > - first", 2, "fi\nrst"),
    ] {
        let mut doc =
            Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, Format::Markdown)
                .unwrap();
        let before = doc
            .projection()
            .list_structure()
            .lists
            .iter()
            .map(|list| list.items.len())
            .sum::<usize>();
        split(&mut doc, at);
        assert_eq!(doc.owned_text(), expected, "{source:?}");
        assert_eq!(
            doc.projection()
                .list_structure()
                .lists
                .iter()
                .map(|list| list.items.len())
                .sum::<usize>(),
            before,
            "{source:?}"
        );
        assert!(matches!(
            doc.projection()
                .blocks()
                .iter()
                .find(|block| block.range.start == at + 1)
                .unwrap()
                .kind,
            BlockKind::ListItem {
                item_start: false,
                ..
            }
        ));
        verify_reopen(&doc);
        let result = doc.source_bytes();
        doc.apply_model_request(ModelRequest::NavigateHistory {
            document: doc.id(),
            revision: doc.revision(),
            navigation: HistoryNavigationRequest::Undo,
        })
        .unwrap();
        assert_eq!(doc.source_bytes(), source.as_bytes());
        doc.apply_model_request(ModelRequest::NavigateHistory {
            document: doc.id(),
            revision: doc.revision(),
            navigation: HistoryNavigationRequest::Redo,
        })
        .unwrap();
        assert_eq!(doc.source_bytes(), result);
    }
}

#[test]
fn list_paragraph_stale_or_ineligible_request_preserves_source() {
    for (source, format) in [
        ("ordinary", Format::Markdown),
        ("- item", Format::Code),
        ("- item", Format::PlainText),
    ] {
        let mut doc =
            Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, format).unwrap();
        assert!(!doc.can_insert_list_paragraph(1));
        assert!(doc
            .apply_model_request(ModelRequest::InsertListParagraph {
                document: doc.id(),
                revision: doc.revision(),
                at: 1,
                affinity: BoundaryAffinity::Downstream,
            })
            .is_err());
        assert_eq!(doc.source_bytes(), source.as_bytes());
    }
    let mut doc =
        Document::from_bytes(b"- item".to_vec(), Encoding::Utf8, Format::Markdown).unwrap();
    let request = ModelRequest::InsertListParagraph {
        document: doc.id(),
        revision: doc.revision(),
        at: 4,
        affinity: BoundaryAffinity::Downstream,
    };
    split(&mut doc, 4);
    let source = doc.source_bytes();
    assert!(doc.apply_model_request(request).is_err());
    assert_eq!(doc.source_bytes(), source);
}

#[test]
fn enter_from_empty_continuation_creates_next_item() {
    let mut doc =
        Document::from_bytes(b"- first".to_vec(), Encoding::Utf8, Format::Markdown).unwrap();
    split(&mut doc, 5);
    doc.apply_model_request(ModelRequest::ContinueList {
        document: doc.id(),
        revision: doc.revision(),
        at: 6,
    })
    .unwrap();
    assert_eq!(doc.owned_text(), "first\n\n");
    let lists = doc.projection().list_structure();
    assert_eq!(
        lists.lists[0].items.len(),
        2,
        "{:?}",
        String::from_utf8_lossy(&doc.source_bytes())
    );
    assert_eq!(lists.lists[0].items[0].paragraph_ids.len(), 2);
    verify_reopen(&doc);
}

#[test]
fn insertion_uses_original_encoding_and_current_fileformat() {
    use viem_core::document::FileFormat;
    for encoding in [
        Encoding::Utf8,
        Encoding::Utf16Le,
        Encoding::Utf16Be,
        Encoding::Latin1,
    ] {
        for format in [FileFormat::Unix, FileFormat::Dos, FileFormat::Mac] {
            let ending = match format {
                FileFormat::Unix => "\n",
                FileFormat::Dos => "\r\n",
                FileFormat::Mac => "\r",
            };
            let encode = |text: &str| match encoding {
                Encoding::Utf8 => text.as_bytes().to_vec(),
                Encoding::Utf16Le => text.encode_utf16().flat_map(u16::to_le_bytes).collect(),
                Encoding::Utf16Be => text.encode_utf16().flat_map(u16::to_be_bytes).collect(),
                Encoding::Latin1 => text.chars().map(|ch| ch as u8).collect(),
            };
            let source = format!("- café{ending}- next");
            let mut doc = Document::from_bytes_with_file_format(
                encode(&source),
                encoding,
                Format::Markdown,
                format,
            )
            .unwrap();
            split(&mut doc, "café".len());
            let expected = format!("- café{ending}{ending}  <span></span>{ending}- next");
            assert_eq!(
                doc.source_bytes(),
                encode(&expected),
                "{encoding:?} {format:?}"
            );
            let reopened = Document::from_bytes_with_file_format(
                doc.source_bytes(),
                encoding,
                Format::Markdown,
                format,
            )
            .unwrap();
            assert_eq!(reopened.owned_text(), doc.owned_text());
        }
    }
}

#[test]
fn short_list_split_does_not_scan_unrelated_suffix() {
    use viem_core::document::measure_document_work;
    for size in [100, 10_000] {
        for (list, at) in [("- item\n\n", 2), ("- first\n  second\n\n", 5)] {
            let source = format!("{list}{}", "unrelated prose\n\n".repeat(size));
            let mut doc =
                Document::from_bytes(source.into_bytes(), Encoding::Utf8, Format::Markdown)
                    .unwrap();
            let (_, work) = measure_document_work(|| split(&mut doc, at));
            assert_eq!(
                work.source_full_materializations, 0,
                "{size} {list:?}: {work:?}"
            );
            assert_eq!(
                work.formatted_full_materialized_bytes, 0,
                "{size} {list:?}: {work:?}"
            );
            assert!(
                work.source_decoded_bytes < 20_000,
                "{size} {list:?}: {work:?}"
            );
            assert!(
                work.projected_formatted_bytes < 2_000,
                "{size} {list:?}: {work:?}"
            );
        }
    }
}

#[test]
fn large_list_split_does_not_scan_unrelated_suffix() {
    let list = "- item\n".repeat(257);
    for size in [100, 10_000] {
        let source = format!("{list}\n{}", "unrelated prose\n\n".repeat(size));
        let expected = source.replacen("- item", "- it\n\n  em", 1);
        verify_regional_split(&source, &expected, 2, list.len());
    }
}

#[test]
fn list_split_source_size_does_not_expand_work_beyond_its_owner() {
    for body_bytes in [32768, 65536] {
        let list = format!("- item\n- {}\n", "x".repeat(body_bytes));
        for size in [100, 10_000] {
            let source = format!("{list}\n{}", "unrelated prose\n\n".repeat(size));
            let expected = source.replacen("- item", "- it\n\n  em", 1);
            verify_regional_split(&source, &expected, 2, list.len());
        }
    }
}

#[test]
fn list_split_retains_owned_empty_paragraphs_without_unrelated_work() {
    for (list, before, after) in [
        ("- alpha\n\n\n\n- beta\n", "- alpha", "- al\n\n  pha"),
        (
            "8. first\n\n   <span></span>\n9. \n\n\n\n10. last\n11. tail\n",
            "8. first",
            "8. fi\n\n   rst",
        ),
    ] {
        for size in [100, 10_000] {
            let source = format!("{list}\n{}", "unrelated prose\n\n".repeat(size));
            let expected = source.replacen(before, after, 1);
            verify_regional_split(&source, &expected, 2, list.len());
        }
    }
}

#[test]
fn terminal_list_split_retains_final_ending_without_scanning_unrelated_prefix() {
    let list = "- item\n";
    for size in [100, 10_000] {
        let source = format!("{}{list}", "unrelated prose\n\n".repeat(size));
        let expected = source.replacen(list, "- it\n\n  em\n", 1);
        verify_regional_split(
            &source,
            &expected,
            "unrelated prose\n".len() * size + 2,
            list.len(),
        );
    }
}

#[test]
fn list_paragraph_consumes_the_folded_source_ending() {
    let mut doc = Document::from_bytes(
        b"- first\n  second".to_vec(),
        Encoding::Utf8,
        Format::Markdown,
    )
    .unwrap();
    assert_eq!(doc.owned_text(), "first second");
    split(&mut doc, 5);
    assert_eq!(doc.owned_text(), "first\nsecond");
    assert_eq!(doc.projection().list_structure().lists[0].items.len(), 1);
    verify_reopen(&doc);
}

#[test]
fn list_paragraph_split_retains_inline_and_heading_treatment() {
    for (source, expected) in [
        ("- **first**", "- **fi**\n\n  **rst**"),
        ("- `first`", "- `fi`\n\n  `rst`"),
        ("- # first", "- # fi\n\n  # rst"),
    ] {
        let mut doc =
            Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, Format::Markdown)
                .unwrap();
        split(&mut doc, 2);
        assert_eq!(doc.source_bytes(), expected.as_bytes());
        verify_reopen(&doc);
    }
}

#[test]
fn enter_at_continuation_start_keeps_empty_paragraph_with_original_item() {
    let mut doc = Document::from_bytes(
        b"- first\n\n  second".to_vec(),
        Encoding::Utf8,
        Format::Markdown,
    )
    .unwrap();
    doc.apply_model_request(ModelRequest::ContinueList {
        document: doc.id(),
        revision: doc.revision(),
        at: 6,
    })
    .unwrap();
    assert_eq!(doc.owned_text(), "first\n\nsecond");
    let lists = doc.projection().list_structure();
    assert_eq!(lists.lists[0].items.len(), 1);
    assert_eq!(lists.lists[0].items[0].paragraph_ids.len(), 3);
    verify_reopen(&doc);
}

#[test]
fn enter_on_empty_first_paragraph_does_not_exit_an_item_with_more_body() {
    for source in ["- <span></span>\n\n  first", "- <span></span>\n  - child"] {
        let mut doc =
            Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, Format::Markdown)
                .unwrap();
        let text = doc.owned_text();
        doc.apply_model_request(ModelRequest::ContinueList {
            document: doc.id(),
            revision: doc.revision(),
            at: 0,
        })
        .unwrap_or_else(|error| panic!("{source:?}: {error:?}"));
        assert_eq!(doc.owned_text(), format!("\n{text}"));
        let lists = doc.projection().list_structure();
        assert_eq!(lists.lists[0].items.len(), 2, "{source}");
        verify_reopen(&doc);
    }
}

#[test]
fn folded_quote_prefix_uses_encoded_boundaries_and_preserves_inline_scopes() {
    use viem_core::document::FileFormat;
    for encoding in [
        Encoding::Utf8,
        Encoding::Utf16Le,
        Encoding::Utf16Be,
        Encoding::Latin1,
    ] {
        let encode = |text: &str| match encoding {
            Encoding::Utf8 => text.as_bytes().to_vec(),
            Encoding::Utf16Le => text.encode_utf16().flat_map(u16::to_le_bytes).collect(),
            Encoding::Utf16Be => text.encode_utf16().flat_map(u16::to_be_bytes).collect(),
            Encoding::Latin1 => text.chars().map(|ch| ch as u8).collect(),
        };
        let source = "- > **first\r\n  > second**\r\n- tail";
        let mut doc = Document::from_bytes_with_file_format(
            encode(source),
            encoding,
            Format::Markdown,
            FileFormat::Dos,
        )
        .unwrap();
        split(&mut doc, 5);
        assert_eq!(doc.owned_text(), "first\nsecond\ntail");
        let result = doc.source_bytes();
        assert_eq!(
            result,
            encode("- > **first**\r\n  >\r\n  > **second**\r\n- tail")
        );
        let reopened = Document::from_bytes_with_file_format(
            result,
            encoding,
            Format::Markdown,
            FileFormat::Dos,
        )
        .unwrap();
        assert_eq!(reopened.owned_text(), doc.owned_text());
        assert_eq!(
            reopened.projection().style_spans(),
            doc.projection().style_spans()
        );
    }
}

#[test]
fn splitting_an_empty_nested_list_paragraph_preserves_equivalent_tab_indentation() {
    let source = "- parent\n  - a\n\n\t\n\n    b";
    let mut document =
        Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, Format::Markdown).unwrap();
    let at = document
        .projection()
        .blocks()
        .iter()
        .find(|block| block.range.is_empty())
        .unwrap()
        .range
        .start;
    split(&mut document, at);
    let saved = document.source_bytes();
    assert!(
        saved.starts_with(b"- parent\n  - a\n\n\t"),
        "{:?}",
        String::from_utf8_lossy(&saved)
    );
    assert!(saved.ends_with(b"\n\n    b"));
    verify_reopen(&document);
    assert!(document.undo());
    assert_eq!(document.source_bytes(), source.as_bytes());
    assert!(document.redo());
    assert_eq!(document.source_bytes(), saved);
}
