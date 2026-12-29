use viem_core::{Core, CoreEvent, Document, DocumentMode, Format, ViewId};
use viem_core::document::{BoundaryAffinity, Encoding};
use viem_core::layout::MockTextMeasurementProvider;

type Editor = Core<MockTextMeasurementProvider>;
fn editor(source: &[u8], format: Format, filename: &str) -> (Editor, ViewId) {
    let mut core = Core::new(Document::from_bytes(source.to_vec(), Encoding::Utf8, format).unwrap());
    core.initialize_code_detection(filename, true).unwrap();
    let view = core.add_view(MockTextMeasurementProvider::new(), 300., 120.);
    (core, view)
}
fn select(core: &mut Editor, view: ViewId, mode: DocumentMode) {
    // Each projection has its own revision: name the one this view shows.
    let revision = core.view_document(view).revision();
    core.handle(view, CoreEvent::SetDocumentMode { document: core.document().id(), revision, mode }).unwrap();
}

#[test]
fn all_view_formats_preserve_bytes_dirty_state_shared_cursors_and_history() {
    let bytes = "\u{feff}# Heading\r\n\r\n**café** tail\r\n".as_bytes();
    for from in [Format::PlainText, Format::Code, Format::Markdown] {
        for (mode, target) in [
            (DocumentMode::PlainText, Format::PlainText),
            (DocumentMode::CodeFormat, Format::Code),
            (DocumentMode::Code("rust".into()), Format::Code),
            (DocumentMode::Markdown, Format::Markdown),
        ] {
            let (mut core, first) = editor(bytes, from, "");
            let second = core.add_view(MockTextMeasurementProvider::new(), 180., 90.);
            let at = core.document().owned_text().find("café").unwrap();
            for view in [first, second] {
                core.handle(view, CoreEvent::PlaceCursor { document_revision: core.document().revision(), text_offset: at,
                    affinity: BoundaryAffinity::Downstream, extend_selection: false }).unwrap();
            }
            select(&mut core, first, mode);
            // Preview is per view; the language and Text or Code are
            // buffer-wide. Every view keeps its caret on the same text.
            assert_eq!(core.view_format(first).unwrap(), target, "{from:?} -> {target:?}");
            assert_eq!(core.document().source_bytes(), bytes);
            assert!(!core.document().is_dirty());
            for view in [first, second] {
                let expected = core.view_document(view).owned_text().find("café").unwrap();
                assert_eq!(core.command_state(view).unwrap().cursor(), expected, "{from:?} -> {target:?}");
            }
        }
    }
}

#[test]
fn overrides_preserve_detection_and_auto_falls_back_to_plain_text() {
    let (mut core, view) = editor(b"text", Format::PlainText, "notes.rs");
    assert_eq!(core.document().format(), Format::Code);
    assert_eq!(core.document_mode_state().detected_name, "Rust");
    select(&mut core, view, DocumentMode::PlainText);
    assert_eq!(core.document().format(), Format::PlainText);
    assert!(!core.document_mode_state().automatic);
    select(&mut core, view, DocumentMode::Code("python".into()));
    assert_eq!(core.document_mode_state().language.as_deref(), Some("python"));
    assert_eq!(core.document_mode_state().detected_name, "Rust");
    select(&mut core, view, DocumentMode::Automatic);
    assert_eq!(core.document().format(), Format::Code);
    assert!(core.document_mode_state().automatic);
    assert_eq!(core.code_language_detection().unwrap().language.as_deref(), Some("rust"));
    core.redetect_code_language(Some("notes.unknown"));
    select(&mut core, view, DocumentMode::Automatic);
    assert_eq!(core.document().format(), Format::PlainText);
    assert_eq!(core.document_mode_state().detected_name, "Plain Text");
    assert!(core.document_mode_state().automatic);
}

#[test]
fn code_format_without_a_detected_language_stays_code_and_retains_automatic_selection() {
    let bytes = b"\xef\xbb\xbf**text**\r\n";
    let (mut core, view) = editor(bytes, Format::PlainText, "notes.unknown");
    select(&mut core, view, DocumentMode::CodeFormat);
    assert_eq!(core.document().format(), Format::Code);
    assert!(core.document_mode_state().automatic);
    assert!(core.document_mode_state().language.is_none());
    assert!(core.code_language_detection().unwrap().language.is_none());
    assert_eq!(core.document().source_bytes(), bytes);
    assert!(!core.document().is_dirty());

    let revision = core.document().revision();
    select(&mut core, view, DocumentMode::CodeFormat);
    assert_eq!(core.document().revision(), revision);
}

#[test]
fn code_format_retains_language_policy_after_selecting_other_formats() {
    for language in [None, Some("python")] {
        for other in [DocumentMode::PlainText, DocumentMode::Markdown] {
            let bytes = b"**text**\r\n";
            let (mut core, view) = editor(bytes, Format::Code, "notes.rs");
            if let Some(language) = language {
                select(&mut core, view, DocumentMode::Code(language.into()));
            }
            select(&mut core, view, other);
            select(&mut core, view, DocumentMode::CodeFormat);
            assert_eq!(core.document().format(), Format::Code);
            assert_eq!(core.document_mode_state().automatic, language.is_none());
            assert_eq!(core.document_mode_state().language.as_deref(), language);
            assert_eq!(core.code_language_detection().unwrap().language.as_deref(), Some(language.unwrap_or("rust")));
            assert_eq!(core.document().source_bytes(), bytes);
            assert!(!core.document().is_dirty());
        }
    }
}

#[test]
fn code_auto_on_markdown_remains_code_and_top_level_markdown_uses_preference() {
    let (mut core, view) = editor(b"# heading", Format::Markdown, "notes.md");
    select(&mut core, view, DocumentMode::Automatic);
    assert_eq!(core.document().format(), Format::Code);
    assert_eq!(core.document().owned_text(), "# heading");
    assert_eq!(core.document_mode_state().detected_name, "Markdown");
    select(&mut core, view, DocumentMode::Markdown);
    assert_eq!(core.document().format(), Format::Markdown);
    assert_eq!(core.document().owned_text(), "heading");
}

#[test]
fn rejected_modes_and_stale_requests_leave_document_and_override_unchanged() {
    let (mut core, view) = editor(b"text", Format::PlainText, "notes.rs");
    let revision = core.document().revision();
    let before = serde_json::to_value(core.document_mode_state()).unwrap();
    assert!(core.handle(view, CoreEvent::SetDocumentMode { document: core.document().id(), revision,
        mode: DocumentMode::Code("not-a-bundled-language".into()) }).is_err());
    assert_eq!(serde_json::to_value(core.document_mode_state()).unwrap(), before);
    select(&mut core, view, DocumentMode::Markdown);
    let before = serde_json::to_value(core.document_mode_state()).unwrap();
    for mode in [DocumentMode::Code("rust".into()), DocumentMode::CodeFormat] {
        assert!(core.handle(view, CoreEvent::SetDocumentMode { document: core.document().id(), revision,
            mode }).is_err());
        assert_eq!(serde_json::to_value(core.document_mode_state()).unwrap(), before);
        assert_eq!(core.document().source_bytes(), b"text");
    }
}

#[test]
fn catalogue_is_complete_unique_sorted_and_excludes_runtime_utilities() {
    use viem_core::document::syntax::languages::supported_languages;
    let languages = supported_languages();
    assert!(languages.len() > 600);
    assert!(languages.windows(2).all(|pair| pair[0].name.to_lowercase() <= pair[1].name.to_lowercase()));
    let ids = languages.iter().map(|language| language.id.as_str()).collect::<std::collections::BTreeSet<_>>();
    assert_eq!(ids.len(), languages.len());
    for id in ["rust", "swift", "c_sharp", "tsx", "vim", "markdown", "python", "bash"] { assert!(ids.contains(id), "{id}"); }
    for id in ["2html", "syntax", "synload", "manual", "nosyntax", "syncolor", "markdown_inline"] { assert!(!ids.contains(id), "{id}"); }
}

#[test]
fn both_language_picker_tiers_preserve_the_catalogue_and_shared_policy() {
    use viem_core::document::syntax::languages::supported_languages;
    let languages = supported_languages();
    let primary = languages.iter().filter(|language| language.primary).collect::<Vec<_>>();
    let obscure = languages.iter().filter(|language| !language.primary).collect::<Vec<_>>();
    assert_eq!(primary.len() + obscure.len(), languages.len());
    assert!(primary.len() < 60, "the main menu must remain curated");
    assert!(obscure.len() > 600, "specialist choices remain available");
    for id in ["objc", "astro", "bash", "c", "c_sharp", "cmake", "cpp", "css", "dart",
        "diff", "dockerfile", "dosbatch", "dosini", "gitcommit", "go", "graphql", "html",
        "java", "javascript", "json", "jsonc", "kotlin", "lua", "make", "markdown",
        "mermaid", "php", "ps1", "python", "r", "ruby", "rust", "scss", "sh", "sql", "swift",
        "terraform", "tex", "toml", "tsx", "typescript", "typst", "vim", "vue", "xml", "yaml"] {
        assert!(primary.iter().any(|language| language.id == id), "main menu: {id}");
    }
    for id in ["ada", "clojure", "cobol", "hcl", "json5", "julia", "matlab", "nix",
        "perl", "proto", "scala", "zig", "zsh", "ksh", "dash", "mksh", "colortest", "hitest", "qf"] {
        assert!(obscure.iter().any(|language| language.id == id), "overflow menu: {id}");
    }
    // The same classification travels through the C ABI JSON catalogue.
    let json = serde_json::to_value(languages).unwrap();
    let objective_c = json.as_array().unwrap().iter().find(|language| language["id"] == "objc").unwrap();
    assert_eq!(objective_c["name"], "Objective-C");
    assert_eq!(objective_c["primary"], true);
}

#[test]
fn auto_detects_bounded_physical_source_in_every_view_and_encoding() {
    use viem_core::document::syntax::detection::DETECTION_BYTE_LIMIT;
    for format in [Format::PlainText, Format::Code, Format::Markdown] {
        for (source, language) in [
            ("#!/usr/bin/env **python**\r\n", None),
            ("#!/usr/bin/env python3\r\n", Some("python")),
            ("vim: ft=rust\r\n", Some("rust")),
        ] {
            for encoding in [Encoding::Utf8, Encoding::Utf16Le, Encoding::Utf16Be] {
                let bytes = match encoding {
                    Encoding::Utf8 => source.as_bytes().to_vec(),
                    Encoding::Utf16Le => source.encode_utf16().flat_map(u16::to_le_bytes).collect(),
                    Encoding::Utf16Be => source.encode_utf16().flat_map(u16::to_be_bytes).collect(),
                    _ => unreachable!(),
                };
                let mut core = Editor::new(Document::from_bytes(bytes.clone(), encoding, format).unwrap());
                core.initialize_code_detection("unknown", false).unwrap();
                let view = core.add_view(MockTextMeasurementProvider::new(), 300., 120.);
                select(&mut core, view, DocumentMode::Automatic);
                assert_eq!(core.document_mode_state().detected_language.as_deref(), language, "{format:?} {encoding:?} {source}");
                assert_eq!(core.document().format(), if language.is_some() { Format::Code } else { Format::PlainText });
                assert_eq!(core.document().source_bytes(), bytes);
            }
        }
    }
    let source = format!("{} vim: ft=rust\n", "x".repeat(DETECTION_BYTE_LIMIT * 2));
    let (mut core, view) = editor(source.as_bytes(), Format::PlainText, "unknown");
    select(&mut core, view, DocumentMode::Automatic);
    assert_eq!(core.document().format(), Format::PlainText);
    assert!(core.code_language_detection().unwrap().bytes_inspected <= DETECTION_BYTE_LIMIT);

    let mut bytes = vec![0xe9; 30_000];
    bytes.push(b'\n');
    bytes.extend(std::iter::repeat_n(0xe9, 30_000));
    let mut core = Editor::new(Document::from_bytes(bytes, Encoding::Latin1, Format::PlainText).unwrap());
    core.initialize_code_detection("unknown", false).unwrap();
    assert!(core.code_language_detection().unwrap().bytes_inspected <= DETECTION_BYTE_LIMIT);
}

#[test]
fn views_follow_the_format_line_mode_default_unless_explicitly_changed() {
    use viem_core::command::LineMode;
    let (mut core, following) = editor(b"# heading\n\ntext\n", Format::Code, "notes.md");
    let explicit = core.add_view(MockTextMeasurementProvider::new(), 300., 120.);
    let line_mode = |core: &Editor, view| core.command_state(view).unwrap().line_mode();
    assert_eq!(line_mode(&core, following), LineMode::PhysicalSource);
    assert!(core.handle(explicit, CoreEvent::SetLineMode(LineMode::Visual)).is_err(),
        "Code always uses physical source lines");
    assert_eq!(line_mode(&core, explicit), LineMode::PhysicalSource);
    // Preview is per view: the other view keeps showing Code.
    select(&mut core, following, DocumentMode::Markdown);
    assert_eq!(line_mode(&core, following), LineMode::Visual);
    assert_eq!(line_mode(&core, explicit), LineMode::PhysicalSource);
    select(&mut core, explicit, DocumentMode::Markdown);
    assert_eq!(line_mode(&core, explicit), LineMode::Visual);
    core.handle(explicit, CoreEvent::SetLineMode(LineMode::PhysicalSource)).unwrap();
    select(&mut core, explicit, DocumentMode::Code("markdown".into()));
    assert_eq!(line_mode(&core, explicit), LineMode::PhysicalSource);
    assert_eq!(line_mode(&core, following), LineMode::Visual);
    // Leaving Code restores the default of the shown format, and an explicit
    // choice resumes outside Code.
    select(&mut core, explicit, DocumentMode::Markdown);
    assert_eq!(core.view_format(explicit).unwrap(), Format::Markdown);
    assert_eq!(line_mode(&core, explicit), LineMode::PhysicalSource);
    // Choosing the default again resumes following it.
    core.handle(explicit, CoreEvent::SetLineMode(LineMode::Visual)).unwrap();
    select(&mut core, explicit, DocumentMode::Code("markdown".into()));
    assert_eq!(line_mode(&core, explicit), LineMode::PhysicalSource);
    select(&mut core, explicit, DocumentMode::Markdown);
    assert_eq!(line_mode(&core, explicit), LineMode::Visual);
}

#[test]
fn preview_toggles_with_cells_missing_from_a_short_table_row() {
    let source = b"a|b|c\n-|-|-\ny";
    for from in [Format::Markdown, Format::Code] {
        let mut document = Document::from_bytes(source.to_vec(), Encoding::Utf8, from).unwrap();
        let other = if from == Format::Markdown { Format::Code } else { Format::Markdown };
        document.set_view_format(other).unwrap();
        document.set_view_format(from).unwrap();
        assert_eq!(document.source_bytes(), source);
    }
    // The missing cells have no source of their own: a caret in either one
    // keeps the row's end in Code and returns to the first missing cell.
    let (mut core, view) = editor(source, Format::Markdown, "");
    let text = core.view_document(view).owned_text();
    let first_missing = text.rfind('y').unwrap() + 2;
    for at in [first_missing, first_missing + 1] {
        core.handle(view, CoreEvent::PlaceCursor { document_revision: core.view_document(view).revision(),
            text_offset: at, affinity: BoundaryAffinity::Downstream, extend_selection: false }).unwrap();
        assert_eq!(core.command_state(view).unwrap().cursor(), at);
        select(&mut core, view, DocumentMode::Code("markdown".into()));
        assert_eq!(core.command_state(view).unwrap().cursor(), source.len());
        select(&mut core, view, DocumentMode::Markdown);
        assert_eq!(core.command_state(view).unwrap().cursor(), first_missing);
        assert_eq!(core.document().source_bytes(), source);
    }
}
