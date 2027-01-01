use super::*;

#[test]
fn named_yank_preserves_zero_and_linewise_put_preserves_register_kind() {
    let mut document = Document::new("one\ntwo");
    let mut commands = CommandInterpreter::new();
    commands
        .registers
        .yank(None, RegisterValue::characterwise("seed"));

    keys(&mut commands, &mut document, "\"ayyG\"ap");
    assert_eq!(document.owned_text(), "one\ntwo\none");
    assert_eq!(commands.register('a').unwrap().text, "one\n");
    assert_eq!(commands.register('a').unwrap().kind, RegisterKind::Linewise);
    assert_eq!(commands.register('0').unwrap().text, "seed");
    assert_eq!(commands.register('"'), commands.register('a'));
}

#[test]
fn unicode_small_deletes_respect_explicit_and_black_hole_register_rules() {
    let mut document = Document::new("a\u{301}😀bc");
    let mut commands = CommandInterpreter::new();

    keys(&mut commands, &mut document, "x");
    assert_eq!(commands.register('-').unwrap().text, "a\u{301}");
    assert_eq!(commands.register('"').unwrap().text, "a\u{301}");
    assert!(commands.register('1').is_none());

    keys(&mut commands, &mut document, "\"ax");
    assert_eq!(commands.register('a').unwrap().text, "😀");
    assert_eq!(commands.register('"').unwrap().text, "😀");
    assert_eq!(commands.register('-').unwrap().text, "a\u{301}");
    assert_eq!(commands.register('1').unwrap().text, "😀");

    keys(&mut commands, &mut document, "\"\"x");
    assert_eq!(commands.register('"').unwrap().text, "b");
    assert_eq!(commands.register('1').unwrap().text, "b");
    assert_eq!(
        commands.register('-').unwrap().text,
        "a\u{301}",
        "an explicit unnamed register suppresses only the small-delete register"
    );

    keys(&mut commands, &mut document, "\"_x");
    assert_eq!(document.owned_text(), "");
    assert_eq!(commands.register('"').unwrap().text, "b");
    assert_eq!(commands.register('-').unwrap().text, "a\u{301}");
}

#[test]
fn explicit_unnamed_yank_updates_zero_while_named_visual_yank_does_not() {
    let mut document = Document::new("a\u{301}😀\nlast");
    let mut commands = CommandInterpreter::new();

    keys(&mut commands, &mut document, "yiw");
    assert_eq!(commands.register('0').unwrap().text, "a\u{301}");

    keys(&mut commands, &mut document, "lv\"ay");
    assert_eq!(commands.register('a').unwrap().text, "😀");
    assert_eq!(commands.register('0').unwrap().text, "a\u{301}");

    keys(&mut commands, &mut document, "G\"\"yy");
    assert_eq!(commands.register('0').unwrap().text, "last\n");
    assert_eq!(commands.register('"').unwrap().text, "last\n");
}

#[test]
fn large_named_deletes_still_rotate_numbered_registers() {
    let mut document = Document::new("one\ntwo\nthree");
    let mut commands = CommandInterpreter::new();

    keys(&mut commands, &mut document, "dd\"add");
    assert_eq!(document.owned_text(), "three");
    assert_eq!(commands.register('a').unwrap().text, "two\n");
    assert_eq!(commands.register('1').unwrap().text, "two\n");
    assert_eq!(commands.register('2').unwrap().text, "one\n");
    assert_eq!(commands.register('"').unwrap().text, "two\n");
    assert!(commands.register('-').is_none());
}

#[test]
fn exceptional_operator_motions_use_numbered_and_conditionally_small_registers() {
    let mut document = Document::new("(a\u{301}😀) tail");
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut document, "d%");
    assert_eq!(document.owned_text(), " tail");
    assert_eq!(commands.register('1').unwrap().text, "(a\u{301}😀)");
    assert_eq!(commands.register('-').unwrap().text, "(a\u{301}😀)");

    let mut document = Document::new("One. Two.");
    let mut commands = CommandInterpreter::new();
    commands.registers.delete(
        None,
        RegisterValue::characterwise("keep"),
        DeletionClass::Small,
    );
    keys(&mut commands, &mut document, "\"ad)");
    assert_eq!(document.owned_text(), "Two.");
    assert_eq!(commands.register('a').unwrap().text, "One. ");
    assert_eq!(commands.register('1').unwrap().text, "One. ");
    assert_eq!(commands.register('-').unwrap().text, "keep");

    let mut document = Document::new("One. Two.");
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut document, "c)");
    assert_eq!(commands.mode(), Mode::Insert);
    assert_eq!(commands.register('1').unwrap().text, "One. ");
    assert_eq!(commands.register('-').unwrap().text, "One. ");
    key(&mut commands, &mut document, Key::Escape);
    assert_eq!(document.owned_text(), "Two.");

    let mut document = Document::new("One. Two! Three.\n\nNext paragraph.");
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut document, "d}");
    assert_eq!(document.owned_text(), "\nNext paragraph.");
    assert_eq!(commands.register('1').unwrap().text, "One. Two! Three.\n");
    assert_eq!(commands.register('1').unwrap().kind, RegisterKind::Linewise);
    assert!(commands.register('-').is_none());
}

#[test]
fn named_operator_search_keeps_exceptional_numbered_register_policy() {
    let mut document = Document::new("cat xx cat");
    let mut commands = CommandInterpreter::new();
    commands.registers.delete(
        None,
        RegisterValue::characterwise("seed"),
        DeletionClass::Small,
    );

    keys(&mut commands, &mut document, "\"ad/cat");
    key(&mut commands, &mut document, Key::Enter);
    assert_eq!(document.owned_text(), "cat");
    assert_eq!(commands.register('a').unwrap().text, "cat xx ");
    assert_eq!(commands.register('1').unwrap().text, "cat xx ");
    assert_eq!(
        commands.register('-').unwrap().text,
        "seed",
        "an explicit destination suppresses the small-delete side write"
    );
}

#[test]
fn uppercase_yank_append_publishes_full_destination_and_promotes_linewise_kind() {
    let mut document = Document::new("one two\nthree");
    let mut commands = CommandInterpreter::new();

    keys(&mut commands, &mut document, "\"ayiw");
    keys(&mut commands, &mut document, "w\"Ayiw");
    assert_eq!(
        commands.register('a'),
        Some(&RegisterValue::characterwise("onetwo"))
    );
    assert_eq!(commands.register('"'), commands.register('a'));

    keys(&mut commands, &mut document, "G\"Ayy");
    assert_eq!(
        commands.register('a'),
        Some(&RegisterValue::linewise("onetwo\nthree\n"))
    );
    assert_eq!(commands.register('"'), commands.register('a'));
    assert!(
        commands.register('0').is_none(),
        "explicit named yanks, including append, do not publish register zero"
    );
}

#[test]
fn insert_ctrl_r_uses_a_register_as_its_own_undo_unit() {
    let mut document = Document::new("one\ntwo");
    let mut commands = CommandInterpreter::new();

    keys(&mut commands, &mut document, "yyGI");
    key(&mut commands, &mut document, Key::Ctrl('r'));
    keys(&mut commands, &mut document, "0");
    key(&mut commands, &mut document, Key::Escape);
    assert_eq!(document.owned_text(), "one\none\ntwo");

    keys(&mut commands, &mut document, "u");
    assert_eq!(document.owned_text(), "one\ntwo");
}

#[test]
fn visual_register_prefix_writes_the_requested_register() {
    let mut document = Document::new("one two");
    let mut commands = CommandInterpreter::new();

    keys(&mut commands, &mut document, "ve\"ay");
    assert_eq!(commands.register('a').unwrap().text, "one");
    assert_eq!(document.owned_text(), "one two");
}

#[test]
fn failed_normal_model_edit_consumes_its_explicit_register_prefix() {
    let mut document =
        Document::from_bytes(b"ab".to_vec(), Encoding::Latin1, Format::PlainText).unwrap();
    let mut commands = CommandInterpreter::new();
    commands
        .registers
        .yank(Some('a'), RegisterValue::characterwise("😀"));
    commands
        .registers
        .yank(None, RegisterValue::characterwise("X"));
    let revision = document.revision();

    keys(&mut commands, &mut document, "\"a");
    let failed = commands.handle(&mut document, InputEvent::key('p'));
    assert!(matches!(
        failed,
        Err(DocumentError::UnrepresentableCharacter {
            encoding: Encoding::Latin1,
            ..
        })
    ));
    assert_eq!(document.owned_text(), "ab");
    assert_eq!(document.revision(), revision);
    assert_eq!(commands.requested_register, None);

    let output = key(&mut commands, &mut document, Key::Char('p'));
    assert_eq!(output.status, CommandStatus::Complete);
    assert_eq!(
        document.owned_text(),
        "aXb",
        "the next command uses unnamed"
    );
}

#[test]
fn visual_character_and_line_register_failures_preserve_selection_and_memory() {
    for (entry, expected_mode) in [("vl", Mode::VisualCharacter), ("Vj", Mode::VisualLine)] {
        let mut document = Document::new("one\ntwo\nthree");
        let mut commands = CommandInterpreter::new();
        let previous = VisualMemory {
            exclusive: false,
            mode: Mode::VisualCharacter,
            anchor: 4,
            active: 6,
            to_line_end: false,
            block: None,
        };
        commands.last_visual = Some(previous);
        keys(&mut commands, &mut document, entry);
        let anchor = commands.visual_anchor;
        let cursor = commands.cursor();
        let revision = document.revision();

        let read = keys(&mut commands, &mut document, "\"+p");
        assert!(matches!(
            read.status,
            CommandStatus::RegisterReadError(RegisterReadError::ClipboardUnavailable(_))
        ));
        assert_eq!(commands.mode(), expected_mode, "{entry} read mode");
        assert_eq!(commands.visual_anchor, anchor, "{entry} read anchor");
        assert_eq!(commands.cursor(), cursor, "{entry} read cursor");
        assert_eq!(commands.last_visual, Some(previous), "{entry} read memory");
        assert_eq!(commands.requested_register, None, "{entry} read prefix");
        assert_eq!(document.revision(), revision, "{entry} read revision");

        commands
            .registers
            .yank(Some('a'), RegisterValue::characterwise("X"));
        let recovered = keys(&mut commands, &mut document, "\"ap");
        assert_eq!(recovered.status, CommandStatus::Complete, "{entry} paste");
        assert_eq!(commands.mode(), Mode::Normal, "{entry} paste mode");

        let mut document = Document::new("one\ntwo\nthree");
        let mut commands = CommandInterpreter::new();
        commands.last_visual = Some(previous);
        keys(&mut commands, &mut document, entry);
        let anchor = commands.visual_anchor;
        let cursor = commands.cursor();
        let revision = document.revision();

        let write = keys(&mut commands, &mut document, "\"%d");
        assert_eq!(
            write.status,
            CommandStatus::RegisterWriteError(RegisterWriteError::ReadOnly('%')),
            "{entry} write"
        );
        assert_eq!(commands.mode(), expected_mode, "{entry} write mode");
        assert_eq!(commands.visual_anchor, anchor, "{entry} write anchor");
        assert_eq!(commands.cursor(), cursor, "{entry} write cursor");
        assert_eq!(commands.last_visual, Some(previous), "{entry} write memory");
        assert_eq!(commands.requested_register, None, "{entry} write prefix");
        assert_eq!(document.revision(), revision, "{entry} write revision");

        let recovered = keys(&mut commands, &mut document, "\"ay");
        assert_eq!(recovered.status, CommandStatus::Complete, "{entry} yank");
        assert_eq!(commands.mode(), Mode::Normal, "{entry} yank mode");
        assert!(commands.register('a').is_some(), "{entry} yank register");
    }
}

#[test]
fn failed_encoded_visual_paste_changes_neither_document_nor_register_policy() {
    use crate::document::{Encoding, Format};

    let mut document =
        Document::from_bytes(b"abc".to_vec(), Encoding::Latin1, Format::PlainText).unwrap();
    let mut commands = CommandInterpreter::new();
    let previous_visual = VisualMemory {
        exclusive: false,
        mode: Mode::VisualLine,
        anchor: 0,
        active: 2,
        to_line_end: false,
        block: None,
    };
    commands.last_visual = Some(previous_visual);
    commands
        .registers
        .yank(None, RegisterValue::characterwise("seed"));
    commands.registers.delete(
        None,
        RegisterValue::characterwise("old-small"),
        DeletionClass::Small,
    );
    commands.registers.delete(
        None,
        RegisterValue::linewise("old-large\n"),
        DeletionClass::Large,
    );
    commands
        .registers
        .yank(Some('a'), RegisterValue::characterwise("😀"));
    let revision = document.revision();
    let source = document.source_bytes();

    keys(&mut commands, &mut document, "v\"a");
    let visual_anchor = commands.visual_anchor;
    let visual_cursor = commands.cursor();
    let result = commands.handle(&mut document, InputEvent::key('p'));
    assert!(matches!(
        result,
        Err(DocumentError::UnrepresentableCharacter {
            encoding: Encoding::Latin1,
            ..
        })
    ));
    assert_eq!(document.owned_text(), "abc");
    assert_eq!(document.source_bytes(), source);
    assert_eq!(document.revision(), revision);
    assert_eq!(commands.register('0').unwrap().text, "seed");
    assert_eq!(commands.register('a').unwrap().text, "😀");
    assert_eq!(commands.register('"').unwrap().text, "😀");
    assert_eq!(commands.register('-').unwrap().text, "old-small");
    assert_eq!(commands.register('1').unwrap().text, "old-large\n");
    assert_eq!(commands.mode(), Mode::VisualCharacter);
    assert_eq!(commands.visual_anchor, visual_anchor);
    assert_eq!(commands.cursor(), visual_cursor);
    assert_eq!(commands.last_visual, Some(previous_visual));
    assert_eq!(commands.requested_register, None);
    assert!(!document.undo());
}

#[test]
fn structured_dot_encoding_failure_is_atomic_and_preserves_dot_register() {
    let mut document = Document::from_bytes_with_file_format(
        b"ab".to_vec(),
        Encoding::Latin1,
        Format::PlainText,
        FileFormat::Mac,
    )
    .unwrap();
    let mut commands = CommandInterpreter::new();
    let payload = RegisterValue::try_new("\n😀", RegisterKind::Characterwise, vec![0]).unwrap();
    commands.last_repeat = Some(RepeatAction::Insert {
        placement: InsertPlacement::Before,
        program: EditSessionProgram {
            // Encoding is preflighted for the complete program, so this
            // earlier destructive intention cannot commit by itself.
            steps: vec![EditSessionStep::Delete, EditSessionStep::Text(payload)],
        },
        count: 1,
    });
    commands
        .registers
        .set_last_insert(RegisterValue::characterwise("seed"));
    let revision = document.revision();
    let repeat = commands.last_repeat.clone();

    let result = commands.handle(&mut document, InputEvent::key('.'));
    assert!(matches!(
        result,
        Err(DocumentError::UnrepresentableCharacter {
            encoding: Encoding::Latin1,
            ..
        })
    ));
    assert_eq!(document.source_bytes(), b"ab");
    assert_eq!(document.revision(), revision);
    assert_eq!(commands.mode(), Mode::Normal);
    assert_eq!(commands.cursor(), 0);
    assert_eq!(commands.last_repeat, repeat);
    assert_eq!(commands.register('.').unwrap().text, "seed");
    assert!(!document.undo());
}

#[test]
fn text_objects_compose_with_yank_indent_and_case_operators() {
    let mut document = Document::new("word next");
    let mut commands = CommandInterpreter::new();
    commands
        .set_indentation_defaults(crate::document::IndentationOptions {
            shiftwidth: 4,
            ..Default::default()
        })
        .unwrap();
    keys(&mut commands, &mut document, "yiw");
    assert_eq!(commands.register('0').unwrap().text, "word");
    keys(&mut commands, &mut document, "gUiw");
    assert_eq!(document.owned_text(), "WORD next");

    let mut document = Document::new("first line\nsecond line\n\nthird");
    let mut commands = CommandInterpreter::new();
    commands
        .set_indentation_defaults(crate::document::IndentationOptions {
            shiftwidth: 4,
            ..Default::default()
        })
        .unwrap();
    keys(&mut commands, &mut document, ">ip");
    assert_eq!(
        document.owned_text(),
        "    first line\n    second line\n\nthird"
    );
}

#[test]
fn visual_paste_shift_reindent_and_case_counts_have_vim_semantics() {
    for (paste, preserve_unnamed) in [('p', false), ('P', true)] {
        let mut document = Document::new("abcdef");
        let mut commands = CommandInterpreter::new();
        commands
            .set_indentation_defaults(crate::document::IndentationOptions {
                shiftwidth: 4,
                ..Default::default()
            })
            .unwrap();
        commands
            .registers
            .yank(Some('a'), RegisterValue::characterwise("XY"));
        commands
            .registers
            .yank(None, RegisterValue::characterwise("old"));
        keys(&mut commands, &mut document, &format!("vl\"a3{paste}"));
        assert_eq!(document.owned_text(), "XYXYXYcdef");
        assert_eq!(commands.mode(), Mode::Normal);
        if preserve_unnamed {
            assert_eq!(commands.register('"').unwrap().text, "old");
        } else {
            assert_eq!(commands.register('"').unwrap().text, "ab");
        }
        assert!(document.undo());
        assert_eq!(document.owned_text(), "abcdef");
        assert!(!document.undo());
    }

    let mut document = Document::new("aa\nbb\ncc");
    let mut commands = CommandInterpreter::new();
    commands
        .set_indentation_defaults(crate::document::IndentationOptions {
            shiftwidth: 4,
            ..Default::default()
        })
        .unwrap();
    keys(&mut commands, &mut document, "Vj3>");
    assert_eq!(document.owned_text(), "            aa\n            bb\ncc");
    assert!(document.undo());
    assert_eq!(document.owned_text(), "aa\nbb\ncc");
    assert!(!document.undo());

    let mut document = Document::new("            aa\n        bb\ncc");
    let mut commands = CommandInterpreter::new();
    commands
        .set_indentation_defaults(crate::document::IndentationOptions {
            shiftwidth: 4,
            ..Default::default()
        })
        .unwrap();
    keys(&mut commands, &mut document, "Vj2<");
    assert_eq!(document.owned_text(), "    aa\nbb\ncc");
    assert!(document.undo());

    let mut document = Document::new("    aa\n  bb\ncc");
    let mut commands = CommandInterpreter::new();
    commands
        .set_indentation_defaults(crate::document::IndentationOptions {
            shiftwidth: 4,
            ..Default::default()
        })
        .unwrap();
    keys(&mut commands, &mut document, "Vj7=");
    assert_eq!(document.owned_text(), "aa\nbb\ncc");
    assert!(document.undo());

    let mut document = Document::new("AbCd");
    let mut commands = CommandInterpreter::new();
    commands
        .set_indentation_defaults(crate::document::IndentationOptions {
            shiftwidth: 4,
            ..Default::default()
        })
        .unwrap();
    keys(&mut commands, &mut document, "vl2~");
    assert_eq!(
        document.owned_text(),
        "aBCd",
        "a Visual case count is consumed once"
    );

    let mut document = Document::new("Abcd\neFGh");
    let mut commands = CommandInterpreter::new();
    commands
        .set_indentation_defaults(crate::document::IndentationOptions {
            shiftwidth: 4,
            ..Default::default()
        })
        .unwrap();
    let snapshot = layout_snapshot(&document, 500.0);
    let mut context =
        LayoutCommandContext::new(&snapshot, true, Viewport::new(0.0, 500.0).unwrap());
    for key in [
        Key::Ctrl('v'),
        Key::Char('l'),
        Key::Char('j'),
        Key::Char('9'),
        Key::Char('g'),
        Key::Char('U'),
    ] {
        layout_key(&mut commands, &mut document, &mut context, key);
    }
    assert_eq!(document.owned_text(), "ABcd\nEFGh");
    assert_eq!(commands.mode(), Mode::Normal);
}

#[test]
fn dot_repeats_named_register_paste_and_open_line_as_single_units() {
    let mut document = Document::new("ab");
    let mut commands = CommandInterpreter::new();
    commands
        .registers
        .yank(Some('a'), RegisterValue::characterwise("X"));
    keys(&mut commands, &mut document, "\"ap.2.");
    assert_eq!(document.owned_text(), "aXXXXb");
    keys(&mut commands, &mut document, "u");
    assert_eq!(document.owned_text(), "aXXb");

    let mut document = Document::new("a");
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut document, "ox");
    key(&mut commands, &mut document, Key::Escape);
    keys(&mut commands, &mut document, ".");
    assert_eq!(document.owned_text(), "a\nx\nx\n");
    keys(&mut commands, &mut document, "u");
    assert_eq!(document.owned_text(), "a\nx\n");
}

#[test]
fn counted_change_word_dot_repeats_the_semantic_motion_and_named_register() {
    let mut document = Document::new("one two three four");
    let mut commands = CommandInterpreter::new();

    keys(&mut commands, &mut document, "\"a2cwX");
    key(&mut commands, &mut document, Key::Escape);
    keys(&mut commands, &mut document, "w.");
    assert_eq!(document.owned_text(), "X X");
    assert_eq!(commands.register('a').unwrap().text, "three four");
    assert!(document.undo());
    assert_eq!(document.owned_text(), "X three four");
}

#[test]
fn normal_case_join_and_put_commands_leave_vim_compatible_cursors() {
    let mut document = Document::new("ab cd");
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut document, "~");
    assert_eq!(document.owned_text(), "Ab cd");
    assert_eq!(commands.cursor(), 1);
    keys(&mut commands, &mut document, "2~");
    assert_eq!(document.owned_text(), "AB cd");
    assert_eq!(commands.cursor(), 3);

    let mut document = Document::new("one\ntwo");
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut document, "J");
    assert_eq!(document.owned_text(), "one two");
    assert_eq!(commands.cursor(), 3);

    let mut document = Document::new("one\ntwo");
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut document, "gJ");
    assert_eq!(document.owned_text(), "onetwo");
    assert_eq!(commands.cursor(), 3);

    for (command, expected, cursor) in [
        ("\"ap", "aXYb", 2),
        ("\"aP", "XYab", 1),
        ("\"agp", "aXYb", 3),
        ("\"agP", "XYab", 2),
        ("\"a2p", "aXYXYb", 4),
    ] {
        let mut document = Document::new("ab");
        let mut commands = CommandInterpreter::new();
        commands
            .registers
            .yank(Some('a'), RegisterValue::characterwise("XY"));
        keys(&mut commands, &mut document, command);
        assert_eq!(document.owned_text(), expected, "{command}");
        assert_eq!(commands.cursor(), cursor, "{command}");
    }

    let mut document = Document::new("one\ntwo");
    let mut commands = CommandInterpreter::new();
    commands
        .registers
        .yank(Some('a'), RegisterValue::linewise("  X\n"));
    keys(&mut commands, &mut document, "\"ap");
    assert_eq!(document.owned_text(), "one\n  X\ntwo");
    assert_eq!(commands.cursor(), 6);

    let mut document = Document::new("one\ntwo");
    let mut commands = CommandInterpreter::new();
    commands
        .registers
        .yank(Some('a'), RegisterValue::linewise("  X\n"));
    keys(&mut commands, &mut document, "\"agp");
    assert_eq!(commands.cursor(), 8);
}

#[test]
fn visual_character_and_line_put_shapes_follow_vim_and_upper_p_preserves_unnamed() {
    let mut document = Document::new("abcd");
    let mut commands = CommandInterpreter::new();
    commands
        .registers
        .yank(Some('a'), RegisterValue::characterwise("XY"));
    keys(&mut commands, &mut document, "lvl\"ap");
    assert_eq!(document.owned_text(), "aXYd");
    assert_eq!(commands.cursor(), 2);
    assert_eq!(commands.register('"').unwrap().text, "bc");
    assert_eq!(commands.register('-').unwrap().text, "bc");

    let mut document = Document::new("abcd");
    let mut commands = CommandInterpreter::new();
    commands
        .registers
        .yank(Some('a'), RegisterValue::characterwise("XY"));
    commands
        .registers
        .yank(Some('b'), RegisterValue::characterwise("keep"));
    keys(&mut commands, &mut document, "lvl\"aP");
    assert_eq!(document.owned_text(), "aXYd");
    assert_eq!(commands.cursor(), 2);
    assert_eq!(commands.register('"').unwrap().text, "keep");
    assert!(commands.register('-').is_none());

    let mut document = Document::new("abcd\nefgh\nijkl");
    let mut commands = CommandInterpreter::new();
    commands
        .registers
        .yank(Some('a'), RegisterValue::linewise("XX\nYY\n"));
    keys(&mut commands, &mut document, "lvl\"aP");
    assert_eq!(document.owned_text(), "a\nXX\nYY\nd\nefgh\nijkl");
    assert_eq!(commands.cursor(), 2);

    let mut document = Document::new("abcd\nefgh\nijkl");
    let mut commands = CommandInterpreter::new();
    commands
        .registers
        .yank(Some('a'), RegisterValue::characterwise("XY"));
    keys(&mut commands, &mut document, "Vj\"ap");
    assert_eq!(document.owned_text(), "XY\nijkl");
    assert_eq!(commands.cursor(), 0);
    assert_eq!(commands.register('1').unwrap().text, "abcd\nefgh\n");

    let mut document = Document::new("abcd\nefgh\nijkl");
    let mut commands = CommandInterpreter::new();
    commands
        .registers
        .yank(Some('a'), RegisterValue::linewise("XX\nYY\n"));
    keys(&mut commands, &mut document, "Vj\"aP");
    assert_eq!(document.owned_text(), "XX\nYY\nijkl");
    assert_eq!(commands.cursor(), 0);
}

#[test]
fn visual_put_dot_repeats_its_internal_delete_register_policy() {
    let mut document = Document::new("abcdef uvwxyz");
    let mut commands = CommandInterpreter::new();
    commands
        .registers
        .yank(Some('a'), RegisterValue::characterwise("XY"));
    keys(&mut commands, &mut document, "vl\"ap0f l7.");
    assert_eq!(document.owned_text(), "XYcdef wxyz");
    assert_eq!(commands.register('a').unwrap().text, "XY");
    assert_eq!(commands.register('"').unwrap().text, "uv");

    let mut document = Document::new("abcdef uvwxyz");
    let mut commands = CommandInterpreter::new();
    commands
        .registers
        .yank(Some('a'), RegisterValue::characterwise("XY"));
    commands
        .registers
        .yank(Some('b'), RegisterValue::characterwise("keep"));
    keys(&mut commands, &mut document, "vl\"aP0f l7.");
    assert_eq!(document.owned_text(), "XYcdef wxyz");
    assert_eq!(commands.register('a').unwrap().text, "XY");
    assert_eq!(commands.register('"').unwrap().text, "keep");
}

#[test]
fn normal_yanks_preserve_or_follow_the_motion_column() {
    for command in ["yy", "Y", "yj"] {
        let mut document = Document::new("abcd\nefgh\nijkl");
        let mut commands = CommandInterpreter::new();
        assert!(commands.set_cursor(&document, 2));
        let output = keys(&mut commands, &mut document, command);
        assert_eq!(commands.cursor(), 2, "{command}");
        assert!(!output.cursor_moved, "{command}");
    }

    let mut document = Document::new("abcd\nxy\nijkl");
    let mut commands = CommandInterpreter::new();
    let third_column_four = document.owned_text().find("ijkl").unwrap() + 3;
    assert!(commands.set_cursor(&document, third_column_four));
    let output = keys(&mut commands, &mut document, "yk");
    assert_eq!(
        commands.cursor(),
        document.owned_text().find("xy").unwrap() + 1
    );
    assert!(output.cursor_moved);

    let mut document = Document::new("one two three");
    let mut commands = CommandInterpreter::new();
    assert!(commands.set_cursor(&document, document.owned_text().find("three").unwrap()));
    keys(&mut commands, &mut document, "yge");
    assert_eq!(
        commands.cursor(),
        document.owned_text().find("two").unwrap() + 2
    );
}

#[test]
fn rejected_insert_and_replace_ctrl_r_do_not_split_the_surrounding_typed_undo_unit() {
    let mut document =
        Document::from_bytes(Vec::new(), Encoding::Latin1, Format::PlainText).unwrap();
    let mut commands = CommandInterpreter::new();
    commands
        .registers
        .yank(Some('a'), RegisterValue::characterwise("😀"));
    keys(&mut commands, &mut document, "ia");
    key(&mut commands, &mut document, Key::Ctrl('r'));
    let failed = commands.handle(&mut document, InputEvent::key('a'));
    assert!(matches!(
        failed,
        Err(DocumentError::UnrepresentableCharacter {
            encoding: Encoding::Latin1,
            ..
        })
    ));
    keys(&mut commands, &mut document, "b");
    key(&mut commands, &mut document, Key::Escape);
    assert_eq!(document.owned_text(), "ab");
    assert!(document.undo());
    assert_eq!(document.owned_text(), "");
    assert!(!document.undo());

    let mut document =
        Document::from_bytes(Vec::new(), Encoding::Latin1, Format::PlainText).unwrap();
    let mut commands = CommandInterpreter::new();
    commands
        .registers
        .yank(Some('a'), RegisterValue::characterwise("😀"));
    keys(&mut commands, &mut document, "Ra");
    key(&mut commands, &mut document, Key::Ctrl('r'));
    let failed = commands.handle(&mut document, InputEvent::key('a'));
    assert!(matches!(
        failed,
        Err(DocumentError::UnrepresentableCharacter {
            encoding: Encoding::Latin1,
            ..
        })
    ));
    keys(&mut commands, &mut document, "b");
    key(&mut commands, &mut document, Key::Escape);
    assert_eq!(document.owned_text(), "ab");
    assert!(document.undo());
    assert_eq!(document.owned_text(), "");
    assert!(!document.undo());
}

#[test]
fn explicit_register_prefix_is_consumed_by_the_next_complete_command() {
    let seeded = RegisterValue::characterwise("KEEP");

    let mut document = Document::new("abcd");
    let mut commands = CommandInterpreter::new();
    commands.registers.yank(Some('a'), seeded.clone());
    keys(&mut commands, &mut document, "\"alx");
    assert_eq!(document.owned_text(), "acd");
    assert_eq!(commands.register('a'), Some(&seeded));

    let mut document = Document::new("abcd");
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut document, "x");
    commands.registers.yank(Some('a'), seeded.clone());
    keys(&mut commands, &mut document, "\"au");
    assert_eq!(document.owned_text(), "abcd");
    keys(&mut commands, &mut document, "x");
    assert_eq!(commands.register('a'), Some(&seeded));

    let mut document = Document::new("zero target tail");
    let mut commands = CommandInterpreter::new();
    commands.registers.yank(Some('a'), seeded.clone());
    keys(&mut commands, &mut document, "\"a/target");
    assert_eq!(commands.requested_register, Some('a'));
    key(&mut commands, &mut document, Key::Enter);
    keys(&mut commands, &mut document, "x");
    assert_eq!(commands.register('a'), Some(&seeded));

    let mut document = Document::new("abcd");
    let mut commands = CommandInterpreter::new();
    commands.registers.yank(Some('a'), seeded.clone());
    commands
        .registers
        .set_macro('b', vec![InputEvent::key('l')]);
    keys(&mut commands, &mut document, "\"a@b");
    keys(&mut commands, &mut document, "x");
    assert_eq!(document.owned_text(), "acd");
    assert_eq!(commands.register('a'), Some(&seeded));

    let mut document = Document::new("abcd");
    let mut commands = CommandInterpreter::new();
    commands.registers.yank(Some('a'), seeded.clone());
    keys(&mut commands, &mut document, "v\"alx");
    assert_eq!(document.owned_text(), "cd");
    assert_eq!(commands.register('a'), Some(&seeded));
}

#[test]
fn register_prefix_survives_valid_pending_command_grammar() {
    let mut document = Document::new("one two");
    let mut commands = CommandInterpreter::new();

    keys(&mut commands, &mut document, "\"a");
    let pending = key(&mut commands, &mut document, Key::Char('d'));
    assert_eq!(pending.status, CommandStatus::Pending);
    let changed = key(&mut commands, &mut document, Key::Char('w'));
    assert_eq!(changed.status, CommandStatus::Complete);
    assert_eq!(commands.register('a').unwrap().text, "one ");
    assert_eq!(commands.requested_register, None);
}

#[test]
fn insert_and_replace_ctrl_r_remain_dot_repeatable_and_split_undo() {
    let mut document = Document::new("abcd efgh");
    let mut commands = CommandInterpreter::new();
    commands
        .registers
        .yank(Some('a'), RegisterValue::characterwise("λ"));
    keys(&mut commands, &mut document, "iA");
    key(&mut commands, &mut document, Key::Ctrl('r'));
    key(&mut commands, &mut document, Key::Char('a'));
    keys(&mut commands, &mut document, "B");
    key(&mut commands, &mut document, Key::Escape);
    assert_eq!(document.owned_text(), "AλBabcd efgh");
    assert!(commands.set_cursor(&document, document.owned_text().find('e').unwrap()));
    key(&mut commands, &mut document, Key::Char('.'));
    assert_eq!(document.owned_text(), "AλBabcd AλBefgh");
    assert!(document.undo(), "dot is one undo unit");
    assert_eq!(document.owned_text(), "AλBabcd efgh");
    assert!(document.undo(), "post-register typing is its own unit");
    assert_eq!(document.owned_text(), "Aλabcd efgh");
    assert!(document.undo(), "Ctrl-R payload is its own unit");
    assert_eq!(document.owned_text(), "Aabcd efgh");
    assert!(document.undo(), "pre-register typing is its own unit");
    assert_eq!(document.owned_text(), "abcd efgh");

    let mut document = Document::new("abcd wxyz");
    let mut commands = CommandInterpreter::new();
    commands
        .registers
        .yank(Some('a'), RegisterValue::characterwise("XY"));
    key(&mut commands, &mut document, Key::Char('R'));
    key(&mut commands, &mut document, Key::Ctrl('r'));
    key(&mut commands, &mut document, Key::Char('a'));
    key(&mut commands, &mut document, Key::Escape);
    assert_eq!(document.owned_text(), "XYcd wxyz");
    assert!(commands.set_cursor(&document, document.owned_text().find('w').unwrap()));
    key(&mut commands, &mut document, Key::Char('.'));
    assert_eq!(document.owned_text(), "XYcd XYyz");
}

#[test]
fn rejected_latin1_ctrl_r_is_absent_from_the_surviving_dot_recipe() {
    let mut document =
        Document::from_bytes(b"cd".to_vec(), Encoding::Latin1, Format::PlainText).unwrap();
    let mut commands = CommandInterpreter::new();
    commands
        .registers
        .yank(Some('a'), RegisterValue::characterwise("😀"));
    keys(&mut commands, &mut document, "iA");
    key(&mut commands, &mut document, Key::Ctrl('r'));
    let failed = commands.handle(&mut document, InputEvent::key('a'));
    assert!(matches!(
        failed,
        Err(DocumentError::UnrepresentableCharacter {
            encoding: Encoding::Latin1,
            ..
        })
    ));
    keys(&mut commands, &mut document, "B");
    key(&mut commands, &mut document, Key::Escape);
    assert_eq!(document.source_bytes(), b"ABcd");
    assert!(commands.set_cursor(&document, 2));
    key(&mut commands, &mut document, Key::Char('.'));
    assert_eq!(document.source_bytes(), b"ABABcd");
}
