use viem_core::document::{ContainerKind, Document, Encoding, Format};
fn open(text: &str, format: Format) -> Document {
    Document::from_bytes(text.as_bytes().to_vec(), Encoding::Utf8, format).unwrap()
}
fn path(doc: &Document, index: usize) -> Vec<ContainerKind> {
    doc.projection().blocks()[index].containers.iter().map(|member| member.container.kind).collect()
}

#[test]
fn markdown_quotes_own_multiple_independent_paragraphs_and_nested_blocks() {
    let source = "> first\n>\n> ## Heading\n>\n> > inner one\n> >\n> > inner two\n>\n> last\n\nOutside";
    let doc = open(source, Format::Markdown);
    assert_eq!(doc.owned_text(), "first\nHeading\ninner one\ninner two\nlast\nOutside");
    assert_eq!(doc.projection().blocks()[0].style.0, "Paragraph");
    assert_eq!(doc.projection().blocks()[1].style.0, "Heading2");
    assert_eq!(path(&doc, 0), [ContainerKind::Quote]);
    assert_eq!(path(&doc, 2), [ContainerKind::Quote, ContainerKind::Quote]);
    assert_eq!(path(&doc, 5), []);
    let structure = doc.projection().container_structure();
    assert_eq!(structure.containers.len(), 2);
    assert_eq!(structure.containers[0].paragraph_ids.len(), 5);
    assert_eq!(structure.containers[1].parent, Some(structure.containers[0].attributes.id));
    assert_eq!(structure.containers[1].paragraph_ids.len(), 2);
    assert!(doc.projection().blocks()[0].containers[0].starts_here);
    assert!(!doc.projection().blocks()[2].containers[0].starts_here);
    assert!(doc.projection().blocks()[4].containers[0].ends_here);
    assert_eq!(doc.source_bytes(), source.as_bytes());
}

#[test]
fn literal_code_and_list_item_are_distinct_nested_owners() {
    let doc = open("> - first\n>\n>   second\n>\n>   ```rust\n>   a\n>\n>   b\n>   ```", Format::Markdown);
    let owners = doc.projection().container_structure();
    assert!(owners.containers.iter().any(|node| node.attributes.kind == ContainerKind::CodeBlock));
    let code = owners.containers.iter().find(|node| node.attributes.kind == ContainerKind::CodeBlock).unwrap();
    let parent = owners.containers.iter().find(|node| Some(node.attributes.id) == code.parent).unwrap();
    assert_eq!(parent.attributes.kind, ContainerKind::ListItem);
    assert_eq!(&doc.owned_text()[code.range.clone()], "a\n\nb");
    assert!(owners.containers.iter().any(|node| node.attributes.kind == ContainerKind::List { ordered: false }));
}

#[test]
fn container_identity_survives_typing_deleting_first_paragraph_and_history() {
    for (format, source) in [
        (Format::Markdown, "> first\n>\n> second\n>\n> > inner"),
    ] {
        let mut doc = open(source, format);
        let initial = doc.projection().container_structure();
        let id = initial.containers[0].attributes.id;
        doc.replace(8..8, "X").unwrap();
        assert_eq!(doc.projection().container_structure().containers[0].attributes.id, id);
        assert!(doc.undo()); assert_eq!(doc.projection().container_structure(), initial);
        assert!(doc.redo());
        doc.replace(0..6, "").unwrap();
        assert_eq!(doc.projection().container_structure().containers[0].attributes.id, id);
        let reopened = Document::from_bytes(doc.source_bytes(), Encoding::Utf8, format).unwrap();
        assert_eq!(doc.owned_text(), reopened.owned_text());
        assert_eq!(path(&doc, 0), path(&reopened, 0));
    }
}

#[test]
fn quote_wrap_and_heading_assignment_keep_inner_and_outer_structure() {
    for format in [Format::Markdown,] {
        let source = if format == Format::Markdown { "## Heading" } else { "<h2>Heading</h2>" };
        let mut doc = open(source, format);
        doc.set_paragraph_style(0..0, "Block quote".into()).unwrap();
        assert_eq!(doc.owned_text(), "Heading");
        assert_eq!(doc.projection().blocks()[0].style.0, "Heading2");
        assert_eq!(path(&doc, 0), [ContainerKind::Quote]);
        doc.set_paragraph_style(0..0, "Heading3".into()).unwrap();
        assert_eq!(doc.projection().blocks()[0].style.0, "Heading3");
        assert_eq!(path(&doc, 0), [ContainerKind::Quote]);
        let reopened = Document::from_bytes(doc.source_bytes(), Encoding::Utf8, format).unwrap();
        assert_eq!(path(&doc, 0), path(&reopened, 0));
        assert!(doc.undo()); assert!(doc.undo()); assert_eq!(doc.source_bytes(), source.as_bytes());
    }
}

#[test]
fn empty_owners_keep_a_real_editable_leaf() {
    for (format, source, expected) in [
        (Format::Markdown, "> ", ContainerKind::Quote),
        (Format::Markdown, "```\n```", ContainerKind::CodeBlock),
    ] {
        let mut doc = open(source, format);
        assert_eq!(doc.owned_text(), "");
        assert_eq!(path(&doc, 0), [expected], "{format:?}: {source}");
        doc.replace(0..0, "new").unwrap();
        assert_eq!(doc.owned_text(), "new");
        assert_eq!(path(&doc, 0), [expected], "{format:?}: {source}");
        assert!(doc.undo()); assert_eq!(doc.source_bytes(), source.as_bytes());
    }
}

#[test]
fn ordinary_edits_keep_container_paths_and_projection_work_local() {
    use viem_core::document::{ModelRequest, TextEdit};
    for format in [Format::Markdown] {
        let source = format!("> first\n>\n{}> target\n>\n> > inner", "> body\n>\n".repeat(10_000));
        let mut doc = open(&source, format);
        let at = doc.owned_text().find("target").unwrap() + 2;
        let before = doc.projection().blocks().iter().find(|block| block.range.contains(&at)).unwrap().containers[0].container.id;
        let prepared = doc.prepare_model_request(ModelRequest::ApplyTextEdits {
            document: doc.id(), revision: doc.revision(), edits: vec![TextEdit::new(at..at, "x")],
        }).unwrap();
        assert!(prepared.summary().projection_work().decoded_source_bytes() < 1024, "{format:?}: {:?}", prepared.summary().projection_work());
        doc.commit_model_transaction(prepared).unwrap();
        assert_eq!(doc.projection().blocks().iter().find(|block| block.range.contains(&at)).unwrap().containers[0].container.id, before);
        assert_eq!(doc.projection().container_structure().containers.len(), 2, "{format:?} {:?}", doc.projection().blocks().last());
    }
}

#[test]
fn plain_style_clears_the_active_leaf_or_one_quote_level() {
    for (format, source) in [
        (Format::Markdown, "> > ## Heading"),
        (Format::Markdown, "> > ```\n> > literal\n> > ```"),
        (Format::Markdown, "> > - item"),
    ] {
        let mut doc = open(source, format);
        let text = doc.owned_text();
        doc.set_paragraph_style(0..0, "Paragraph".into()).unwrap_or_else(|error| panic!("{format:?} {source}: {error:?}"));
        assert_eq!(doc.owned_text(), text);
        assert_eq!(path(&doc, 0), [ContainerKind::Quote, ContainerKind::Quote], "{format:?} {source}: {}", String::from_utf8_lossy(&doc.source_bytes()));
        assert_eq!(doc.projection().blocks()[0].style.0, "Paragraph");
        doc.set_paragraph_style(0..0, "Paragraph".into()).unwrap();
        assert_eq!(path(&doc, 0), [ContainerKind::Quote]);
        assert_eq!(doc.owned_text(), text);
        let fresh = Document::from_bytes(doc.source_bytes(), Encoding::Utf8, format).unwrap();
        assert_eq!(path(&fresh, 0), [ContainerKind::Quote]);
        assert!(doc.undo()); assert!(doc.undo());
        assert_eq!(doc.source_bytes(), source.as_bytes());
    }
}

#[test]
fn adjacent_empty_quote_owners_remain_distinct_when_edited() {
    let source = ">\n\n>";
    let mut doc = open(source, Format::Markdown);
    assert_eq!(doc.owned_text(), "\n");
    let before = doc.projection().container_structure();
    assert_eq!(before.containers.len(), 2);
    assert_ne!(before.containers[0].attributes.id, before.containers[1].attributes.id);
    doc.insert(1, "second").unwrap();
    assert_eq!(doc.owned_text(), "\nsecond");
    let after = doc.projection().container_structure();
    assert_eq!(before.containers[0].attributes.id, after.containers[0].attributes.id);
    assert_eq!(before.containers[1].attributes.id, after.containers[1].attributes.id);
    assert!(doc.undo());
    assert_eq!(doc.projection().container_structure(), before);
}
