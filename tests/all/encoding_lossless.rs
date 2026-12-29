use viem_core::document::{
    DecodingDiagnosticKind, Document, DocumentError, Encoding, FileFormat, Format,
};

const REPLACEMENT: &str = "\u{fffd}";

#[test]
fn malformed_utf8_with_bom_is_visible_diagnosed_and_byte_exact() {
    let bytes = vec![0xef, 0xbb, 0xbf, b'a', 0xf0, 0x9f, b'b', 0x80, b'\n'];
    let document = Document::from_bytes_with_file_format(
        bytes.clone(),
        Encoding::Utf8,
        Format::PlainText,
        FileFormat::Unix,
    )
    .unwrap();

    assert_eq!(document.owned_text(), format!("a{REPLACEMENT}b{REPLACEMENT}\n"));
    assert_eq!(document.source_bytes(), bytes);
    assert!(document.has_bom());
    assert_eq!(document.decoding_diagnostics().len(), 2);
    assert_eq!(
        document.decoding_diagnostics()[0].revision,
        document.revision()
    );
    assert_eq!(
        document.decoding_diagnostics()[0].kind,
        DecodingDiagnosticKind::InvalidUtf8Sequence
    );
    assert_eq!(document.decoding_diagnostics()[0].source_range, 4..6);
    assert_eq!(document.decoding_diagnostics()[0].formatted_range, 1..4);
    assert_eq!(document.decoding_diagnostics()[1].source_range, 7..8);
    assert_eq!(document.decoding_diagnostics()[1].formatted_range, 5..8);
    assert!(document
        .projection()
        .provenance()
        .iter()
        .any(|span| span.formatted == (1..4) && span.source == (4..6)));
    assert_eq!(
        document.projection().decoding_diagnostics(),
        document.decoding_diagnostics()
    );
}

#[test]
fn malformed_utf16_in_both_byte_orders_is_visible_and_byte_exact() {
    let cases = [
        (
            Encoding::Utf16Le,
            vec![
                0xff, 0xfe, // BOM
                0x41, 0x00, // A
                0x00, 0xd8, // unpaired high surrogate
                0x42, 0x00, // B
                0x00, 0xdc, // unpaired low surrogate
                0xab, // truncated code unit
            ],
        ),
        (
            Encoding::Utf16Be,
            vec![
                0xfe, 0xff, // BOM
                0x00, 0x41, // A
                0xd8, 0x00, // unpaired high surrogate
                0x00, 0x42, // B
                0xdc, 0x00, // unpaired low surrogate
                0xab, // truncated code unit
            ],
        ),
    ];

    for (encoding, bytes) in cases {
        let document = Document::from_bytes_with_file_format(
            bytes.clone(),
            encoding,
            Format::PlainText,
            FileFormat::Unix,
        )
        .unwrap();
        assert_eq!(
            document.owned_text(),
            format!("A{REPLACEMENT}B{REPLACEMENT}{REPLACEMENT}")
        );
        assert_eq!(document.source_bytes(), bytes);
        assert_eq!(
            document
                .decoding_diagnostics()
                .iter()
                .map(|diagnostic| (diagnostic.kind, diagnostic.source_range.clone()))
                .collect::<Vec<_>>(),
            [
                (DecodingDiagnosticKind::UnpairedUtf16HighSurrogate, 4..6,),
                (DecodingDiagnosticKind::UnpairedUtf16LowSurrogate, 8..10,),
                (DecodingDiagnosticKind::TruncatedUtf16CodeUnit, 10..11),
            ]
        );
    }
}

#[test]
fn plain_text_edits_copy_opaque_bytes_until_the_item_is_explicitly_replaced() {
    let original = vec![b'A', 0xff, b'B'];
    let mut document = Document::from_bytes_with_file_format(
        original.clone(),
        Encoding::Utf8,
        Format::PlainText,
        FileFormat::Unix,
    )
    .unwrap();

    document.insert(0, "<").unwrap();
    document.replace(5..6, "C").unwrap();
    assert_eq!(document.owned_text(), format!("<A{REPLACEMENT}C"));
    assert_eq!(document.source_bytes(), vec![b'<', b'A', 0xff, b'C']);
    assert_eq!(document.decoding_diagnostics()[0].source_range, 2..3);
    assert_eq!(document.decoding_diagnostics()[0].formatted_range, 2..5);

    document.replace(2..5, "x").unwrap();
    assert_eq!(document.owned_text(), "<AxC");
    assert_eq!(document.source_bytes(), b"<AxC");
    assert!(document.decoding_diagnostics().is_empty());

    assert!(document.undo());
    assert_eq!(document.source_bytes(), vec![b'<', b'A', 0xff, b'C']);
    document.delete(2..5).unwrap();
    assert_eq!(document.source_bytes(), b"<AC");
    assert!(document.decoding_diagnostics().is_empty());
}

#[test]
fn replacing_opaque_item_with_literal_replacement_character_is_not_a_no_op() {
    let mut document = Document::from_bytes_with_file_format(
        vec![b'a', 0xff, b'b'],
        Encoding::Utf8,
        Format::PlainText,
        FileFormat::Unix,
    )
    .unwrap();
    let before = document.revision();

    document.replace(1..4, REPLACEMENT).unwrap();

    assert_eq!(document.owned_text(), format!("a{REPLACEMENT}b"));
    assert_eq!(document.source_bytes(), "a\u{fffd}b".as_bytes());
    assert!(document.decoding_diagnostics().is_empty());
    assert_ne!(document.revision(), before);
}

#[test]
fn utf16_edits_around_and_over_opaque_items_are_local() {
    let original = vec![
        0xff, 0xfe, // BOM
        0x41, 0x00, // A
        0x00, 0xdc, // unpaired low surrogate
        0x42, 0x00, // B
    ];
    let mut document = Document::from_bytes_with_file_format(
        original,
        Encoding::Utf16Le,
        Format::PlainText,
        FileFormat::Unix,
    )
    .unwrap();

    document.insert(0, "X").unwrap();
    document.replace(5..6, "C").unwrap();
    assert_eq!(
        document.source_bytes(),
        [0xff, 0xfe, 0x58, 0x00, 0x41, 0x00, 0x00, 0xdc, 0x43, 0x00]
    );
    assert_eq!(document.decoding_diagnostics()[0].source_range, 6..8);

    document.replace(2..5, "Y").unwrap();
    assert_eq!(document.owned_text(), "XAYC");
    assert_eq!(
        document.source_bytes(),
        [0xff, 0xfe, 0x58, 0x00, 0x41, 0x00, 0x59, 0x00, 0x43, 0x00]
    );
    assert!(document.decoding_diagnostics().is_empty());
}

#[test]
fn markdown_preserves_opaque_bytes_and_maps_diagnostic_to_visible_content() {
    let source = vec![
        b'#', b' ', b'A', b' ', b'*', b'*', 0xff, b' ', b'B', b'*', b'*', b'\n',
    ];
    let mut document = Document::from_bytes_with_file_format(
        source.clone(),
        Encoding::Utf8,
        Format::Markdown,
        FileFormat::Unix,
    )
    .unwrap();

    assert_eq!(document.owned_text(), format!("A {REPLACEMENT} B"));
    assert_eq!(document.source_bytes(), source);
    assert_eq!(document.decoding_diagnostics()[0].source_range, 6..7);
    assert_eq!(document.decoding_diagnostics()[0].formatted_range, 2..5);

    document.replace(6..7, "C").unwrap();
    assert_eq!(
        document.source_bytes(),
        vec![b'#', b' ', b'A', b' ', b'*', b'*', 0xff, b' ', b'C', b'*', b'*', b'\n',]
    );
    assert_eq!(document.decoding_diagnostics()[0].source_range, 6..7);

    document.replace(2..5, "x").unwrap();
    assert_eq!(document.owned_text(), "A x C");
    assert_eq!(document.source_bytes(), b"# A **x C**\n");
    assert!(document.decoding_diagnostics().is_empty());
}

#[test]
fn markdown_with_malformed_utf16_keeps_syntax_bom_and_history_losslessly() {
    let cases = [
        (
            Encoding::Utf16Le,
            vec![
                0xff, 0xfe, // BOM
                0x23, 0x00, // #
                0x20, 0x00, // space
                0x2a, 0x00, 0x2a, 0x00, // **
                0x00, 0xdc, // unpaired low surrogate
                0x2a, 0x00, 0x2a, 0x00, // **
                0x0a, 0x00, // newline
            ],
            vec![
                0xff, 0xfe, 0x23, 0x00, 0x20, 0x00, 0x2a, 0x00, 0x2a, 0x00, 0x78, 0x00, 0x2a, 0x00,
                0x2a, 0x00, 0x0a, 0x00,
            ],
        ),
        (
            Encoding::Utf16Be,
            vec![
                0xfe, 0xff, // BOM
                0x00, 0x23, // #
                0x00, 0x20, // space
                0x00, 0x2a, 0x00, 0x2a, // **
                0xdc, 0x00, // unpaired low surrogate
                0x00, 0x2a, 0x00, 0x2a, // **
                0x00, 0x0a, // newline
            ],
            vec![
                0xfe, 0xff, 0x00, 0x23, 0x00, 0x20, 0x00, 0x2a, 0x00, 0x2a, 0x00, 0x78, 0x00, 0x2a,
                0x00, 0x2a, 0x00, 0x0a,
            ],
        ),
    ];

    for (encoding, source, edited) in cases {
        let mut document = Document::from_bytes_with_file_format(
            source.clone(),
            encoding,
            Format::Markdown,
            FileFormat::Unix,
        )
        .unwrap();

        assert_eq!(document.owned_text(), REPLACEMENT.to_string());
        assert_eq!(document.source_bytes(), source);
        assert_eq!(document.decoding_diagnostics()[0].source_range, 10..12);
        assert_eq!(document.decoding_diagnostics()[0].formatted_range, 0..3);

        document.replace(0..3, "x").unwrap();
        assert_eq!(document.owned_text(), "x");
        assert_eq!(document.source_bytes(), edited);
        assert!(document.decoding_diagnostics().is_empty());

        assert!(document.undo());
        assert_eq!(document.owned_text(), REPLACEMENT.to_string());
        assert_eq!(document.source_bytes(), source);
        assert_eq!(document.decoding_diagnostics()[0].source_range, 10..12);

        assert!(document.redo());
        assert_eq!(document.owned_text(), "x");
        assert_eq!(document.source_bytes(), edited);
        assert!(document.decoding_diagnostics().is_empty());
    }
}

#[test]
fn attempts_to_split_an_opaque_item_are_structured_and_non_destructive() {
    let mut document = Document::from_bytes_with_file_format(
        vec![b'a', 0xff, b'b'],
        Encoding::Utf8,
        Format::Markdown,
        FileFormat::Unix,
    )
    .unwrap();
    let bytes = document.source_bytes();
    let revision = document.revision();

    assert_eq!(
        document.replace(2..4, "x"),
        Err(DocumentError::NotGraphemeBoundary(2))
    );
    assert_eq!(document.source_bytes(), bytes);
    assert_eq!(document.revision(), revision);
    assert_eq!(document.decoding_diagnostics().len(), 1);
}

#[test]
fn an_edit_exposing_leading_feff_content_adds_a_bom_in_the_same_undoable_edit() {
    use crate::support::Editor;
    use viem_core::command::{InputEvent, Key};
    use viem_core::document::HistoryNavigationRequest;
    use viem_core::CoreEvent;
    // Decoding reads a leading encoded U+FEFF as a BOM. Keeping the visible
    // character therefore also writes a BOM before it, in every encoding.
    for format in [Format::Markdown, Format::PlainText, Format::Code] {
        for encoding in [Encoding::Utf8, Encoding::Utf16Le, Encoding::Utf16Be] {
            // A Markdown paragraph owns its separating blank line.
            let lines = if format.is_markdown() {
                "a\n\n\u{feff}b"
            } else {
                "a\n\u{feff}b"
            };
            let range = if format.is_markdown() {
                ":1,2d\n"
            } else {
                ":1d\n"
            };
            for (text, keys, expected) in [
                ("a\u{feff}b", "x", "\u{feff}b"),
                (lines, "dd", "\u{feff}b"),
                ("a\u{feff}b", ":s/a//\n", "\u{feff}b"),
                (lines, range, "\u{feff}b"),
            ] {
                let bytes: Vec<u8> = match encoding {
                    Encoding::Utf16Le => text.encode_utf16().flat_map(u16::to_le_bytes).collect(),
                    Encoding::Utf16Be => text.encode_utf16().flat_map(u16::to_be_bytes).collect(),
                    _ => text.as_bytes().to_vec(),
                };
                let mut editor = Editor::open("", format);
                editor.core = viem_core::Core::new(
                    Document::from_bytes(bytes.clone(), encoding, format).unwrap(),
                );
                editor.view = editor.core.add_view(
                    viem_core::layout::MockTextMeasurementProvider::new(),
                    600.,
                    400.,
                );
                for key in keys.chars() {
                    let event = if key == '\n' {
                        InputEvent::Key(Key::Enter)
                    } else {
                        InputEvent::key(key)
                    };
                    editor
                        .core
                        .handle(editor.view, CoreEvent::Input(event))
                        .unwrap();
                }
                let context = format!("{format:?} {encoding:?} {text:?} {keys:?}");
                let document = editor.core.document();
                assert_eq!(document.owned_text(), expected, "{context}");
                assert!(document.has_bom(), "{context}");
                let reopened =
                    Document::from_bytes(document.source_bytes(), encoding, format).unwrap();
                assert_eq!(reopened.owned_text(), expected, "{context}");
                editor
                    .core
                    .handle(
                        editor.view,
                        CoreEvent::NavigateHistory(HistoryNavigationRequest::Undo),
                    )
                    .unwrap();
                assert_eq!(editor.core.document().source_bytes(), bytes, "{context}");
                assert!(!editor.core.document().has_bom(), "{context}");
            }
        }
    }
}

#[test]
fn physical_source_edits_inside_the_byte_order_mark_are_rejected_without_changes() {
    use viem_core::document::{ModelRequest, ModelTransactionError, SourcePatch};
    // The BOM is artifact metadata: inserting before it would turn it into a
    // visible U+FEFF, and replacing part of it would split it.
    for format in [Format::Markdown, Format::PlainText, Format::Code] {
        for (encoding, bytes) in [
            (Encoding::Utf8, b"\xef\xbb\xbfa\nb".to_vec()),
            (
                Encoding::Utf16Le,
                [0xff, 0xfe]
                    .into_iter()
                    .chain("a\nb".encode_utf16().flat_map(u16::to_le_bytes))
                    .collect(),
            ),
            (
                Encoding::Utf16Be,
                [0xfe, 0xff]
                    .into_iter()
                    .chain("a\nb".encode_utf16().flat_map(u16::to_be_bytes))
                    .collect(),
            ),
        ] {
            let bom = if encoding == Encoding::Utf8 { 3 } else { 2 };
            let mut document = Document::from_bytes(bytes.clone(), encoding, format).unwrap();
            for range in [0..0, 0..bom, 1..bom] {
                let context = format!("{format:?} {encoding:?} {range:?}");
                let revision = document.revision();
                let replaced = document.apply_model_request(ModelRequest::ReplacePhysicalSource {
                    document: document.id(),
                    revision,
                    range: range.clone(),
                    replacement: " ".into(),
                });
                let patched =
                    document.apply_model_request(ModelRequest::ApplyPhysicalSourcePatches {
                        document: document.id(),
                        revision,
                        patches: vec![SourcePatch::primary(range.clone(), b" ".to_vec())],
                    });
                for result in [replaced.map(|_| ()), patched.map(|_| ())] {
                    assert!(
                        matches!(
                            result,
                            Err(ModelTransactionError::Document(
                                DocumentError::InvalidRange { .. }
                            ))
                        ),
                        "{context}: {result:?}"
                    );
                }
                assert_eq!(document.source_bytes(), bytes, "{context}");
                assert_eq!(document.revision(), revision, "{context}");
            }
            // The first content boundary after the mark still accepts edits.
            document
                .apply_model_request(ModelRequest::ReplacePhysicalSource {
                    document: document.id(),
                    revision: document.revision(),
                    range: bom..bom,
                    replacement: "x".into(),
                })
                .unwrap();
            assert!(document.has_bom(), "{format:?} {encoding:?}");
            assert!(document.owned_text().starts_with("xa"), "{format:?} {encoding:?}");
        }
    }
}
