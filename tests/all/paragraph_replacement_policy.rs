use std::ops::Range;
use viem_core::command::composition::{CompositionEvent, CompositionTarget, CompositionUpdate};
use viem_core::command::{InputEvent, Key};
use viem_core::document::{BoundaryAffinity, Document, Encoding, Format};
use viem_core::layout::{DocumentLayoutStyles, MockTextMeasurementProvider};
use viem_core::{Core, CoreEvent, ViewId};
type Editor = Core<MockTextMeasurementProvider>;
fn fixture(source: &str, format: Format) -> (Editor, ViewId) {
    let mut core = Core::new(
        Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, format).unwrap(),
    );
    let view = core.add_view(MockTextMeasurementProvider::new(), 300., 200.);
    key(&mut core, view, Key::Char('i'));
    (core, view)
}
fn select(core: &mut Editor, view: ViewId, range: Range<usize>, reverse: bool) {
    let (anchor, active) = if reverse {
        (range.end, range.start)
    } else {
        (range.start, range.end)
    };
    for (text_offset, extend_selection) in [(anchor, false), (active, true)] {
        core.handle(
            view,
            CoreEvent::PlaceCursor {
                document_revision: core.document().revision(),
                text_offset,
                affinity: BoundaryAffinity::Downstream,
                extend_selection,
            },
        )
        .unwrap();
    }
    assert_eq!(core.list_selection_identity(view).unwrap().range(), range);
}
fn text(core: &mut Editor, view: ViewId, text: &str) {
    core.handle(view, CoreEvent::Input(InputEvent::text(text)))
        .unwrap_or_else(|error| {
            panic!(
                "{error:?}: {:?}",
                String::from_utf8_lossy(&core.document().source_bytes())
            )
        });
}
fn key(core: &mut Editor, view: ViewId, key: Key) {
    core.handle(view, CoreEvent::Input(InputEvent::Key(key)))
        .unwrap();
}

fn owner(document: &Document, at: usize) -> viem_core::document::Block {
    document
        .projection()
        .blocks()
        .iter()
        .find(|block| block.range.start <= at && at <= block.range.end)
        .unwrap()
        .clone()
}
fn character(
    document: &Document,
    at: usize,
    upstream: bool,
) -> viem_core::document::ResolvedCharacterStyle {
    DocumentLayoutStyles::semantic_character_at(document.projection(), at, upstream).unwrap()
}
fn ime(core: &mut Editor, view: ViewId, range: Range<usize>) {
    let target = CompositionTarget::at_offsets(core.document(), range).unwrap();
    for event in [
        CompositionEvent::Begin(target),
        CompositionEvent::Update(CompositionUpdate::new("X", 1..1)),
        CompositionEvent::Commit,
    ] {
        core.handle(view, CoreEvent::Composition(event)).unwrap();
    }
}

#[test]
fn replacement_preserves_the_first_paragraph_and_skips_leading_separators_for_characters() {
    for (format, source) in [
        (Format::Markdown, "# A\n\n## BC\n\nD"),
        (Format::Markdown, "**A**\n\nBC\n\nD"),

    ] {
        for (range, sample, upstream) in [
            (2..4, 2, false),
            (2..5, 2, false),
            (1..4, 2, false),
            (1..2, 1, true),
            (0..6, 0, false),
        ] {
            for reverse in [false, true] {
                for composition in [false, true] {
                    let (mut core, view) = fixture(source, format);
                    let original = core.document().owned_text();
                    let expected = character(core.document(), sample, upstream);
                    let expected_owner = owner(core.document(), range.start);
                    select(&mut core, view, range.clone(), reverse);
                    if composition {
                        ime(&mut core, view, range.clone());
                    } else {
                        text(&mut core, view, "X");
                    }
                    text(&mut core, view, "Y");
                    assert_eq!(
                        core.document().owned_text(),
                        format!("{}XY{}", &original[..range.start], &original[range.end..])
                    );
                    let reopened = Document::from_bytes(
                        core.document().source_bytes(),
                        Encoding::Utf8,
                        format,
                    )
                    .unwrap();
                    for document in [core.document(), &reopened] {
                        let actual_owner = owner(document, range.start);
                        assert_eq!(
                            actual_owner.style, expected_owner.style,
                            "{format:?} {range:?}, reverse={reverse}, ime={composition}"
                        );
                        assert_eq!(
                            actual_owner.direct_paragraph, expected_owner.direct_paragraph,
                            "{format:?} {range:?}"
                        );
                        assert_eq!(
                            actual_owner.direct_default_character,
                            expected_owner.direct_default_character,
                            "{format:?} {range:?}"
                        );
                        for at in range.start..range.start + 2 {
                            let mut actual = character(document, at, false);
                            let expected = expected.clone();
                            if format == Format::Markdown {
                                actual.size = expected.size;
                                actual.base_weight = expected.base_weight;
                                actual.weight = expected.weight;
                                actual.font_families = expected.font_families.clone();
                            }
                            assert_eq!(
                                actual,
                                expected,
                                "{format:?} {range:?}, reverse={reverse}, ime={composition}: {:?}",
                                String::from_utf8_lossy(&document.source_bytes())
                            );
                        }
                    }
                    key(&mut core, view, Key::Escape);
                    key(&mut core, view, Key::Char('u'));
                    if composition {
                        key(&mut core, view, Key::Char('u'));
                    }
                    assert_eq!(core.document().source_bytes(), source.as_bytes());
                }
            }
        }
    }
}

#[test]
fn separators_alone_do_not_extend_links_and_empty_paragraphs_supply_their_own_defaults() {
    for (format, source, range, sample, expected_link) in [
        (
            Format::Markdown,
            "[**A**](https://example.test/)\n\nBC",
            1..2,
            1,
            None,
        ),
    ] {
        for reverse in [false, true] {
            let (mut core, view) = fixture(source, format);
            let expected = character(core.document(), sample, expected_link.is_none());
            let expected_owner = owner(core.document(), range.start);
            select(&mut core, view, range.clone(), reverse);
            text(&mut core, view, "X");
            text(&mut core, view, "Y");
            for at in range.start..range.start + 2 {
                assert_eq!(
                    character(core.document(), at, false),
                    expected,
                    "{source}, at={at}: {:?}",
                    String::from_utf8_lossy(&core.document().source_bytes())
                );
                assert_eq!(
                    core.document()
                        .link_at(core.document().text_point(at).unwrap())
                        .unwrap()
                        .as_deref(),
                    expected_link,
                    "{source}"
                );
            }
            assert_eq!(
                owner(core.document(), range.start).style,
                expected_owner.style
            );
            key(&mut core, view, Key::Escape);
            key(&mut core, view, Key::Char('u'));
            assert_eq!(core.document().source_bytes(), source.as_bytes());
        }
    }
}

#[test]
fn vim_whole_final_paragraph_change_preserves_its_style() {
    for (format, source) in [
        (Format::Markdown, "A\n\n## BC"),

    ] {
        for native in [false, true] {
            let (mut core, view) = fixture(source, format);
            let expected_owner = owner(core.document(), 2);
            let expected_character = character(core.document(), 2, false);
            if native {
                select(&mut core, view, 2..4, true);
            } else {
                key(&mut core, view, Key::Escape);
                core.handle(
                    view,
                    CoreEvent::PlaceCursor {
                        document_revision: core.document().revision(),
                        text_offset: 2,
                        affinity: BoundaryAffinity::Downstream,
                        extend_selection: false,
                    },
                )
                .unwrap();
                key(&mut core, view, Key::Char('V'));
                key(&mut core, view, Key::Char('c'));
            }
            text(&mut core, view, "X");
            text(&mut core, view, "Y");
            assert_eq!(
                core.document().owned_text(),
                "A\nXY",
                "{format:?} native={native}"
            );
            let reopened =
                Document::from_bytes(core.document().source_bytes(), Encoding::Utf8, format)
                    .unwrap();
            for document in [core.document(), &reopened] {
                assert_eq!(owner(document, 2).style, expected_owner.style);
                assert_eq!(
                    owner(document, 2).direct_paragraph,
                    expected_owner.direct_paragraph
                );
                assert_eq!(character(document, 2, false), expected_character);
            }
            key(&mut core, view, Key::Escape);
            key(&mut core, view, Key::Char('u'));
            assert_eq!(core.document().source_bytes(), source.as_bytes());
        }
    }
}

#[test]
fn whole_document_replacement_keeps_structural_paragraph_styles() {
    for (format, source) in [
        (Format::Markdown, "> A"),
        (Format::Markdown, "- A"),
        (Format::Markdown, "```\nA\n```"),
    ] {
        let (mut core, view) = fixture(source, format);
        let expected = owner(core.document(), 0);
        key(&mut core, view, Key::SelectAll);
        text(&mut core, view, "X");
        text(&mut core, view, "Y");
        assert_eq!(core.document().owned_text(), "XY", "{source}");
        assert_eq!(owner(core.document(), 0).style, expected.style, "{source}");
        assert_eq!(owner(core.document(), 0).kind, expected.kind, "{source}");
        let reopened =
            Document::from_bytes(core.document().source_bytes(), Encoding::Utf8, format).unwrap();
        assert_eq!(owner(&reopened, 0).style, expected.style, "{source}");
        key(&mut core, view, Key::Escape);
        key(&mut core, view, Key::Char('u'));
        assert_eq!(core.document().source_bytes(), source.as_bytes());
    }
}

#[test]
fn replacing_a_code_block_keeps_new_markdown_syntax_literal() {
    let source = "```\nA\n```";
    let (mut core, view) = fixture(source, Format::Markdown);
    key(&mut core, view, Key::SelectAll);
    text(&mut core, view, "`*<");
    text(&mut core, view, "Y");
    assert_eq!(core.document().owned_text(), "`*<Y");
    assert_eq!(owner(core.document(), 0).style.0, "Code Block");
    let reopened = Document::from_bytes(
        core.document().source_bytes(),
        Encoding::Utf8,
        Format::Markdown,
    )
    .unwrap();
    assert_eq!(reopened.owned_text(), core.document().owned_text());
    key(&mut core, view, Key::Escape);
    key(&mut core, view, Key::Char('u'));
    assert_eq!(core.document().source_bytes(), source.as_bytes());
}
