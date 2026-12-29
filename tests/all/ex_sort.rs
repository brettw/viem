use viem_core::command::ex::{parse_ex, ExAction};
use viem_core::command::ex_execute::{
    commit_ex, execute_ex, prepare_ex, ExExecutionContext, ExExecutionState, ExOutcome,
};
use viem_core::command::{CommandInterpreter, InputEvent, Key};
use viem_core::document::{Document, Encoding, FileFormat, Format, ModelRequest};

fn run(document: &mut Document, command: &str) -> ExOutcome {
    execute_ex(
        document,
        &mut ExExecutionState::default(),
        &ExExecutionContext::default(),
        &parse_ex(command).unwrap(),
        &(),
    )
    .unwrap()
}
fn source(text: &str, format: Format) -> Document {
    Document::from_bytes(text.as_bytes().to_vec(), Encoding::Utf8, format).unwrap()
}
fn restored(mut document: Document, command: &str, expected: &str) {
    let original = document.source_bytes();
    let original_revision = document.revision();
    let outcome = run(&mut document, command);
    assert_eq!(document.owned_text(), expected);
    assert!(outcome.register_effects.is_empty());
    assert_ne!(document.revision(), original_revision);
    let sorted = document.source_bytes();
    assert!(document.undo());
    assert_eq!(document.source_bytes(), original);
    assert!(!document.undo(), "sort is one undo unit");
    assert!(document.redo());
    assert_eq!(document.source_bytes(), sorted);
}
#[test]
fn grammar_accepts_abbreviations_and_rejects_invalid_arguments_atomically() {
    for command in [
        ":sort",
        ":sor! iu",
        ":2,4sort n",
        ":%sort /[^,]*,/ ri",
        ":sort #a\\#b# x",
    ] {
        assert!(
            matches!(parse_ex(command).unwrap().action, ExAction::Sort(_)),
            "{command}"
        );
    }
    for command in [
        ":so",
        ":sort f",
        ":sort l",
        ":sort nx",
        ":sort nn",
        ":sort z",
        ":sort /open",
        ":sort /a/ /b/",
        ":sort 2",
        ":sort a",
        ":sort | quit",
        ":sort \"a",
        ":sort! !",
    ] {
        assert!(parse_ex(command).is_err(), "{command}");
    }
}
#[test]
fn default_all_lines_range_reverse_and_history() {
    restored(
        Document::new("pear\napple\nbanana"),
        ":sort",
        "apple\nbanana\npear",
    );
    restored(
        Document::new("outside\nc\na\nb\ntail"),
        ":2,4sor!",
        "outside\nc\nb\na\ntail",
    );
    restored(Document::new("B\n a\n  z"), ":sort", "  z\n a\nB");
}
#[test]
fn final_terminator_and_empty_lines_are_preserved() {
    for (before, after) in [
        ("b\na\n", "a\nb\n"),
        ("b\n\na\n", "\na\nb\n"),
        ("b\na", "a\nb"),
    ] {
        let mut doc = Document::new(before);
        run(&mut doc, ":sort");
        assert_eq!(doc.source_bytes(), after.as_bytes());
    }
    for text in ["", "\n", "a", "a\n", "a\nb"] {
        let mut doc = Document::new(text);
        let revision = doc.revision();
        run(&mut doc, ":sort");
        assert_eq!(doc.revision(), revision);
        assert!(!doc.undo());
    }
}
#[test]
fn unicode_case_insensitive_and_unique_use_full_lines() {
    restored(
        Document::new("Zèbre\nélan\nÉlan\naardvark"),
        ":sort iu",
        "aardvark\nZèbre\nélan",
    );
    restored(Document::new("x2\ny1\nx2\nx1"), ":sort nu", "y1\nx1\nx2");
    restored(Document::new("A\na\nB"), ":sort! iu", "B\na");
    restored(
        Document::new("z👩🏽‍💻\na🇳🇿\ne\u{301}"),
        ":sort",
        "a🇳🇿\ne\u{301}\nz👩🏽‍💻",
    );
}
#[test]
fn numeric_bases_signed_values_missing_numbers_and_stable_ties() {
    for (flag, before, after) in [
        (
            "n",
            "x10\nmissing\nz-2\nb2\na2",
            "missing\nz-2\nb2\na2\nx10",
        ),
        ("x", "0x10\n0x2\n-ff\nmissing", "missing\n-ff\n0x2\n0x10"),
        ("o", "10\n7\n9\n-2", "-2\n9\n7\n10"),
        ("b", "0b10\n1\n0b11\n-10", "-10\n1\n0b10\n0b11"),
    ] {
        restored(Document::new(before), &format!(":sort {flag}"), after);
    }
    restored(Document::new("a1\nb1\nc2"), ":sort! n", "c2\nb1\na1");
}
#[test]
fn pattern_keys_skip_or_match_and_missing_patterns_stay_separate() {
    restored(
        Document::new("z,apple\na,pear\nmissing\nnone\nb,banana"),
        ":sort /[^,]*,/",
        "missing\nnone\nz,apple\nb,banana\na,pear",
    );
    restored(Document::new("z9\na2\nb3"), ":sort r /[0-9]/", "a2\nb3\nz9");
    restored(
        Document::new("z,apple\na,pear\nmissing\nnone"),
        ":sort! /[^,]*,/",
        "a,pear\nz,apple\nnone\nmissing",
    );
}
#[test]
fn directional_word_assertions_select_complete_sort_keys() {
    restored(
        Document::new("z beta\na alpha\nb alphabet\nx beta_name"),
        r":sort r /\<(alpha|beta)\>/",
        "b alphabet\nx beta_name\na alpha\nz beta",
    );
}
#[test]
fn pattern_uses_ignorecase_without_smartcase_or_search_history_mutation() {
    let mut document = Document::new("X2\nx1\nx3");
    let mut context = ExExecutionContext::default();
    context.search_options.ignorecase = true;
    context.search_options.smartcase = true;
    context.last_search_pattern = Some("X".into());
    let mut state = ExExecutionState::default();
    execute_ex(
        &mut document,
        &mut state,
        &context,
        &parse_ex(":sort // n").unwrap(),
        &(),
    )
    .unwrap();
    assert_eq!(document.owned_text(), "x1\nX2\nx3");
    assert_eq!(context.last_search_pattern.as_deref(), Some("X"));
    assert!(!state.has_previous_substitute());
}
#[test]
fn invalid_pattern_range_and_stale_preparation_preserve_everything() {
    let mut document = Document::new("z\na");
    let original = document.source_bytes();
    for command in [
        ":sort /[/",
        ":sort /\\(a\\)/",
        ":sort //",
        ":0sort",
        ":3sort",
        ":2,1sort",
    ] {
        assert!(
            execute_ex(
                &mut document,
                &mut ExExecutionState::default(),
                &ExExecutionContext::default(),
                &parse_ex(command).unwrap(),
                &()
            )
            .is_err(),
            "{command}"
        );
        assert_eq!(document.source_bytes(), original);
        assert!(!document.undo());
    }
    let mut state = ExExecutionState::default();
    let plan = prepare_ex(
        &document,
        &state,
        &ExExecutionContext::default(),
        &parse_ex(":sort").unwrap(),
        &(),
    )
    .unwrap();
    document.replace(0..0, "other ").unwrap();
    let changed = document.source_bytes();
    assert!(commit_ex(&mut document, &mut state, plan).is_err());
    assert_eq!(document.source_bytes(), changed);
}
#[test]
fn source_delimiters_encoding_and_literal_lf_are_preserved() {
    let mut doc = Document::from_bytes_with_file_format(
        b"z\r\na\nb\r\n".to_vec(),
        Encoding::Utf8,
        Format::PlainText,
        FileFormat::Dos,
    )
    .unwrap();
    run(&mut doc, ":sort");
    assert_eq!(doc.source_bytes(), b"a\r\nb\nz\r\n");
    let mut doc = Document::from_bytes_with_file_format(
        b"z\ra\nb\rc".to_vec(),
        Encoding::Utf8,
        Format::PlainText,
        FileFormat::Mac,
    )
    .unwrap();
    run(&mut doc, ":sort");
    assert_eq!(doc.source_bytes(), b"a\nb\rc\rz");
    assert_eq!(doc.line_count(), 3);
    let mut bytes = vec![0xff, 0xfe];
    for unit in "z\na".encode_utf16() {
        bytes.extend(unit.to_le_bytes());
    }
    let mut doc =
        Document::from_bytes(bytes.clone(), Encoding::Utf16Le, Format::PlainText).unwrap();
    run(&mut doc, ":sort");
    assert_eq!(doc.owned_text(), "a\nz");
    assert_eq!(&doc.source_bytes()[..2], &[0xff, 0xfe]);
    assert!(doc.undo());
    assert_eq!(doc.source_bytes(), bytes);
}
#[test]
fn markdown_rich_paragraphs_keep_delimiters_and_styles() {
    let mut doc = source("__z__\n\n**a**\n\nplain", Format::Markdown);
    run(&mut doc, ":.,$sort");
    assert_eq!(doc.owned_text(), "a\nplain\nz");
    assert_eq!(doc.source_bytes(), b"**a**\n\nplain\n\n__z__");
}

#[test]
fn document_reorder_rejects_duplicate_or_outside_origins() {
    let doc = Document::new("z\na");
    for order in [vec![0, 0], vec![2], vec![]] {
        assert!(doc
            .prepare_model_request(ModelRequest::ReorderHardLines {
                document: doc.id(),
                revision: doc.revision(),
                source_lines: 0..2,
                order
            })
            .is_err());
    }
}
#[test]
fn command_prompt_sort_preserves_registers_and_undo_grouping() {
    let mut doc = Document::new("z\na");
    let mut commands = CommandInterpreter::default();
    for key in [Key::Char('y'), Key::Char('y')] {
        commands.handle(&mut doc, InputEvent::Key(key)).unwrap();
    }
    for key in ":sort".chars().map(Key::Char).chain([Key::Enter]) {
        commands.handle(&mut doc, InputEvent::Key(key)).unwrap();
    }
    assert_eq!(doc.owned_text(), "a\nz");
    commands
        .handle(&mut doc, InputEvent::Key(Key::Char('u')))
        .unwrap();
    assert_eq!(doc.owned_text(), "z\na");
    commands
        .handle(&mut doc, InputEvent::Key(Key::Char('p')))
        .unwrap();
    assert_eq!(doc.owned_text(), "z\nz\na");
}

#[test]
fn unique_keeps_terminal_newline_and_one_source_row() {
    for (before, after) in [("b\na\nb\n", "a\nb\n"), ("x\nx\n", "x\n"), ("x\nx", "x")] {
        restored(Document::new(before), ":sort u", after);
    }
    let mut doc = Document::from_bytes_with_file_format(
        b"x\r\nx\r\n".to_vec(),
        Encoding::Utf8,
        Format::PlainText,
        FileFormat::Dos,
    )
    .unwrap();
    run(&mut doc, ":sort u");
    assert_eq!(doc.source_bytes(), b"x\r\n");
}
#[test]
fn sorted_line_identity_keeps_anchor_and_large_document_history() {
    use viem_core::document::{Association, BoundaryAffinity, DeletionRecovery, MappingOutcome};
    let before = (0..2_000)
        .rev()
        .map(|n| format!("row{n:05}"))
        .collect::<Vec<_>>()
        .join("\n");
    let mut doc = Document::new(&before);
    let anchor = doc
        .text_anchor(
            doc.text_point(2).unwrap(),
            Association::AfterInsertion,
            BoundaryAffinity::Downstream,
            DeletionRecovery::PreferFollowingThenPreceding,
        )
        .unwrap();
    run(&mut doc, ":sort");
    assert!(doc.owned_text().starts_with("row00000\nrow00001\n"));
    assert!(
        matches!(doc.resolve_text_anchor(anchor).unwrap(), MappingOutcome::Moved(point) if point.offset()==1_999*9+2)
    );
    assert!(doc.undo());
    assert_eq!(doc.owned_text(), before);
}

#[test]
fn numeric_overflow_saturates_and_pattern_resource_failure_is_atomic() {
    restored(
        Document::new("999999999999999999999999\n-999999999999999999999999\n0"),
        ":sort n",
        "-999999999999999999999999\n0\n999999999999999999999999",
    );
    let mut doc = Document::new("z\na");
    let original = doc.source_bytes();
    let command = parse_ex(&format!(":sort /{}/", "a".repeat(17_000))).unwrap();
    assert!(execute_ex(
        &mut doc,
        &mut ExExecutionState::default(),
        &ExExecutionContext::default(),
        &command,
        &()
    )
    .is_err());
    assert_eq!(doc.source_bytes(), original);
    assert!(!doc.undo());
    let invalid = viem_core::command::ex::ExCommand {
        range: None,
        bang: false,
        action: ExAction::Sort(viem_core::command::ex::SortOptions {
            radix: Some(1),
            ..Default::default()
        }),
    };
    assert!(execute_ex(
        &mut doc,
        &mut ExExecutionState::default(),
        &ExExecutionContext::default(),
        &invalid,
        &()
    )
    .is_err());
}
#[test]
fn markdown_multiline_soft_paragraph_reorders_as_one_styled_line() {
    let mut doc = source("__zebra\nlast__\n\n**apple**", Format::Markdown);
    run(&mut doc, ":.,$sort");
    assert_eq!(doc.owned_text(), "apple\nzebra last");
    assert_eq!(doc.source_bytes(), b"**apple**\n\n__zebra\nlast__");
}

#[test]
fn preview_table_sort_preserves_header_and_sorts_complete_source_body_rows() {
    for prefix in ["", "> ", "  "] {
        let before = format!("{prefix}| Z header | other |\n{prefix}| :--- | ---: |\n{prefix}| zebra | **z** |\n{prefix}| apple | _a_ |");
        let expected = format!("{prefix}| Z header | other |\n{prefix}| :--- | ---: |\n{prefix}| apple | _a_ |\n{prefix}| zebra | **z** |");
        for command in [":sort", ":%sort", ":.,$sort", ":1,4sort"] {
            let mut document = source(&before, Format::Markdown);
            let outcome = run(&mut document, command);
            assert!(outcome.register_effects.is_empty());
            assert_eq!(document.source_bytes(), expected.as_bytes(), "{command} {prefix:?}");
            assert_eq!(document.projection().tables().len(), 1);
            let reopened = source(&expected, Format::Markdown);
            assert_eq!(document.owned_text(), reopened.owned_text());
            assert!(document.undo());
            assert_eq!(document.source_bytes(), before.as_bytes());
            assert!(!document.undo());
            assert!(document.redo());
            assert_eq!(document.source_bytes(), expected.as_bytes());
        }
    }
}

#[test]
fn preview_table_sort_flags_partial_ranges_and_header_only_are_source_preserving() {
    let before = "| z |\n| :-- |\n| b |\n| A |\n| a |\n| c |";
    for (command, expected) in [
        (":sort! iu", "| z |\n| :-- |\n| c |\n| b |\n| a |"),
        (":3,5sort", "| z |\n| :-- |\n| A |\n| a |\n| b |\n| c |"),
        (":1,2sort", before),
    ] {
        let mut document = source(before, Format::Markdown);
        run(&mut document, command);
        assert_eq!(document.source_bytes(), expected.as_bytes(), "{command}");
    }
    let mut header = source("| z |\n| - |", Format::Markdown);
    run(&mut header, ":sort");
    assert_eq!(header.source_bytes(), b"| z |\n| - |");
    assert!(!header.undo());
    let mut encoded = vec![0xff, 0xfe];
    encoded.extend("| z |\r\n| - |\r\n| b |\n| a |\r\n".encode_utf16().flat_map(u16::to_le_bytes));
    let mut document = Document::from_bytes_with_file_format(encoded.clone(), Encoding::Utf16Le, Format::Markdown, FileFormat::Dos).unwrap();
    run(&mut document, ":sort");
    let mut expected = vec![0xff, 0xfe];
    expected.extend("| z |\r\n| - |\r\n| a |\n| b |\r\n".encode_utf16().flat_map(u16::to_le_bytes));
    assert_eq!(document.source_bytes(), expected);
    assert!(document.undo());
    assert_eq!(document.source_bytes(), encoded);
}

#[test]
fn preview_sort_rejects_table_ranges_mixed_with_other_content_atomically() {
    let before = "before\n\n| z |\n| - |\n| b |\n| a |\n\nafter";
    for command in [":sort", ":%sort", ":.,$sort", ":1,6sort", ":3,8sort", ":2,7sort"] {
        let mut document = source(before, Format::Markdown);
        let revision = document.revision();
        let result = execute_ex(&mut document, &mut ExExecutionState::default(), &ExExecutionContext::default(),
            &parse_ex(command).unwrap(), &());
        assert!(matches!(result, Err(viem_core::command::ex_execute::ExExecuteError::Document(
            viem_core::document::DocumentError::UnsupportedTableEdit(_)))), "{command}: {result:?}");
        assert_eq!(document.source_bytes(), before.as_bytes());
        assert_eq!(document.revision(), revision);
        assert!(!document.undo());
    }
    let mut document = source(before, Format::Markdown);
    run(&mut document, ":3,6sort");
    assert_eq!(document.source_bytes(), before.replace("| b |\n| a |", "| a |\n| b |").as_bytes());
    // Code's literal source semantics retain the ordinary unrestricted sort.
    let mut document = source("| z |\n| - |\n| b |\n| a |", Format::Code);
    run(&mut document, ":sort");
    assert_eq!(document.source_bytes(), b"| - |\n| a |\n| b |\n| z |");
}

#[test]
fn preview_table_selection_sorts_source_rows_through_the_command_prompt() {
    use viem_core::command::{CommandStatus, TableSelectionExtent};
    use viem_core::layout::MockTextMeasurementProvider;
    use viem_core::{Core, CoreEvent};
    let before = "| z | q |\n| - | - |\n| b | **two** |\n| a | _one_ |";
    for first_row in [0, 1] {
        for reverse in [false, true] {
            let mut core = Core::new(source(before, Format::Markdown));
            let view = core.add_view(MockTextMeasurementProvider::new(), 500., 400.);
            let (anchor_row, active_row) = if reverse { (2, first_row) } else { (first_row, 2) };
            core.select_table_cells(view, core.document().id(), core.document().revision(), Some(TableSelectionExtent {
                table: core.document().projection().tables()[0].id,
                anchor_row, active_row, anchor_column: if reverse { 1 } else { 0 }, active_column: if reverse { 0 } else { 1 },
            })).unwrap();
            for key in ":sort".chars().map(Key::Char).chain([Key::Enter]) {
                let result = core.handle_with_layout(view, CoreEvent::Input(InputEvent::Key(key))).unwrap();
                assert!(matches!(result.command.unwrap().status, CommandStatus::Pending | CommandStatus::Complete));
            }
            assert_eq!(core.document().source_bytes(), b"| z | q |\n| - | - |\n| a | _one_ |\n| b | **two** |");
            core.handle_with_layout(view, CoreEvent::Input(InputEvent::key('u'))).unwrap();
            assert_eq!(core.document().source_bytes(), before.as_bytes());
        }
    }
    let before = format!("before\n\n{before}\n\nafter");
    let mut core = Core::new(source(&before, Format::Markdown));
    let view = core.add_view(MockTextMeasurementProvider::new(), 500., 400.);
    let history = core.document().history_status();
    let mut status = None;
    for key in "VG:sort".chars().map(Key::Char).chain([Key::Enter]) {
        status = core.handle_with_layout(view, CoreEvent::Input(InputEvent::Key(key))).unwrap().command.map(|out| out.status);
    }
    assert!(matches!(status, Some(CommandStatus::ExError(_))), "{status:?}");
    assert_eq!(core.document().source_bytes(), before.as_bytes());
    assert_eq!(core.document().history_status(), history);
}
#[test]
fn coordinator_obeys_sort_cursor_even_when_new_ordinal_equals_old_zero() {
    use viem_core::layout::MockTextMeasurementProvider;
    use viem_core::{Core, CoreEvent};
    for (format, before, command, expected_cursor) in [
        (
            Format::PlainText,
            "pear\nApple\nbanana\napple\n10\n2\n",
            ":sort iu",
            0,
        ),
    ] {
        let mut core = Core::new(source(before, format));
        let view = core.add_view(MockTextMeasurementProvider::new(), 300., 200.);
        for key in command.chars().map(Key::Char).chain([Key::Enter]) {
            core.handle(view, CoreEvent::Input(InputEvent::Key(key)))
                .unwrap();
        }
        assert_eq!(
            core.command_state(view).unwrap().cursor(),
            expected_cursor,
            "{format:?}"
        );
    }
}
#[test]
fn visual_line_sort_uses_selected_hard_line_range_and_one_undo() {
    let mut document = Document::new("z\na\noutside");
    let mut commands = CommandInterpreter::new();
    for key in "Vj:sort".chars().map(Key::Char).chain([Key::Enter]) {
        commands
            .handle(&mut document, InputEvent::Key(key))
            .unwrap();
    }
    assert_eq!(document.owned_text(), "a\nz\noutside");
    assert_eq!(commands.cursor(), 0);
    assert!(document.undo());
    assert_eq!(document.owned_text(), "z\na\noutside");
    assert!(!document.undo());
}
#[test]
fn visual_character_line_and_block_enter_checked_hard_line_ex_ranges() {
    use viem_core::command::Mode;
    use viem_core::layout::MockTextMeasurementProvider;
    use viem_core::{Core, CoreEvent};
    for (prefix, block, expected_range, expected) in [
        ("v2j", false, "'<,'>", "a\nb\nz\noutside"),
        ("Vj", false, "'<,'>", "a\nz\nb\noutside"),
        ("j", true, "'<,'>", "a\nz\nb\noutside"),
    ] {
        let mut core = Core::new(Document::new("z\na\nb\noutside"));
        let view = core.add_view(MockTextMeasurementProvider::new(), 250., 200.);
        if block {
            core.handle(view, CoreEvent::Input(InputEvent::Key(Key::Ctrl('q'))))
                .unwrap();
        }
        for key in prefix.chars().chain([':']).map(Key::Char) {
            core.handle(view, CoreEvent::Input(InputEvent::Key(key)))
                .unwrap();
        }
        assert_eq!(
            core.command_state(view).unwrap().command_line(),
            Some(expected_range)
        );
        assert_eq!(core.document().owned_text(), "z\na\nb\noutside");
        for key in "sort".chars().map(Key::Char).chain([Key::Enter]) {
            core.handle(view, CoreEvent::Input(InputEvent::Key(key)))
                .unwrap();
        }
        assert_eq!(core.document().owned_text(), expected);
        assert_eq!(core.command_state(view).unwrap().mode(), Mode::Normal);
        assert_eq!(core.command_state(view).unwrap().cursor(), 0);
        core.handle(view, CoreEvent::Input(InputEvent::Key(Key::Char('u'))))
            .unwrap();
        assert_eq!(core.document().owned_text(), "z\na\nb\noutside");
    }
}
#[test]
fn visual_ex_escape_remembers_selection_and_foreign_edit_makes_prefill_stale() {
    use viem_core::command::{CommandStatus, Mode};
    use viem_core::layout::MockTextMeasurementProvider;
    use viem_core::{Core, CoreEvent};
    let mut core = Core::new(Document::new("z\na\noutside"));
    let first = core.add_view(MockTextMeasurementProvider::new(), 250., 200.);
    let second = core.add_view(MockTextMeasurementProvider::new(), 250., 200.);
    for key in "Vj:".chars().map(Key::Char).chain([Key::Escape]) {
        core.handle(first, CoreEvent::Input(InputEvent::Key(key)))
            .unwrap();
    }
    assert_eq!(core.document().owned_text(), "z\na\noutside");
    assert_eq!(core.command_state(first).unwrap().mode(), Mode::Normal);
    for key in "gv:".chars().map(Key::Char) {
        core.handle(first, CoreEvent::Input(InputEvent::Key(key)))
            .unwrap();
    }
    assert_eq!(
        core.command_state(first).unwrap().command_line(),
        Some("'<,'>")
    );
    for key in "iX".chars().map(Key::Char).chain([Key::Escape]) {
        core.handle(second, CoreEvent::Input(InputEvent::Key(key)))
            .unwrap();
    }
    for key in "sort".chars().map(Key::Char) {
        core.handle(first, CoreEvent::Input(InputEvent::Key(key)))
            .unwrap();
    }
    let output = core
        .handle(first, CoreEvent::Input(InputEvent::Key(Key::Enter)))
        .unwrap();
    assert!(
        matches!(output.command.unwrap().status,
            CommandStatus::ExError(viem_core::command::ExCommandError::Execute(
                viem_core::command::ex_execute::ExExecuteError::StalePlan { expected, actual }
            )) if expected != actual)
    );
    assert_eq!(core.document().owned_text(), "Xz\na\noutside");
    assert_eq!(core.command_state(first).unwrap().mode(), Mode::Normal);
}
