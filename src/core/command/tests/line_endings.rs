use super::*;

#[test]
fn forced_mac_motions_keep_literal_lf_and_percent_uses_physical_lines() {
    for format in [Format::PlainText, Format::Markdown] {
        for encoding in [Encoding::Utf8, Encoding::Latin1] {
            let mut document = forced_mac_document(format, encoding);
            let mut commands = CommandInterpreter::new();
            assert_eq!(document.owned_text(), "a\nb\nc");
            assert_eq!(document.line_count(), 2);

            keys(&mut commands, &mut document, "j");
            assert_eq!(commands.cursor(), 2, "{format:?} {encoding:?}: j");
            keys(&mut commands, &mut document, "l");
            assert_eq!(commands.cursor(), 3, "literal LF is a movable grapheme");
            keys(&mut commands, &mut document, "l");
            assert_eq!(commands.cursor(), 4, "motion continues after literal LF");
            keys(&mut commands, &mut document, "0");
            assert_eq!(commands.cursor(), 2, "0 uses the Mac hard-line start");
            keys(&mut commands, &mut document, "fc");
            assert_eq!(commands.cursor(), 4, "find crosses a literal LF");
            keys(&mut commands, &mut document, "$");
            assert_eq!(commands.cursor(), 4, "$ uses the Mac hard-line end");
            keys(&mut commands, &mut document, "50%");
            assert_eq!(
                commands.cursor(),
                if format == Format::Markdown { 2 } else { 0 },
                "percentage includes the physical Markdown separator line"
            );
            keys(&mut commands, &mut document, "G");
            assert_eq!(commands.cursor(), 2, "G sees two hard lines");

            assert!(commands.set_cursor(&document, 4));
            keys(&mut commands, &mut document, "ma");
            assert!(commands.set_cursor(&document, 0));
            keys(&mut commands, &mut document, "`a");
            assert_eq!(
                commands.cursor(),
                4,
                "exact mark retains the literal-LF column"
            );
            assert!(commands.set_cursor(&document, 0));
            keys(&mut commands, &mut document, "'a");
            assert_eq!(
                commands.cursor(),
                2,
                "linewise mark uses projected first nonblank"
            );

            commands.jumps.clear();
            commands.jump_index = 0;
            commands.record_jump(&document, 2, 0);
            commands.record_jump(&document, 4, 0);
            assert_eq!(
                commands.jumps,
                vec![4, 0],
                "literal LF does not create a distinct jumplist line"
            );
        }
    }
}

#[test]
fn forced_mac_line_edits_preserve_literal_lf_and_final_line_delete_rules() {
    for format in [Format::PlainText, Format::Markdown] {
        for encoding in [Encoding::Utf8, Encoding::Latin1] {
            let mut document = forced_mac_document(format, encoding);
            let mut commands = CommandInterpreter::new();
            commands
                .set_indentation_defaults(crate::document::IndentationOptions {
                    shiftwidth: 4,
                    ..Default::default()
                })
                .unwrap();
            keys(&mut commands, &mut document, "dd");
            assert_eq!(
                document.owned_text(),
                "b\nc",
                "{format:?} {encoding:?}: first dd"
            );
            assert_eq!(document.line_count(), 1);
            assert_eq!(document.source_bytes(), forced_mac_source("b\nc", format));
            assert_eq!(commands.register('1').unwrap().text, "a\n");
            assert_eq!(commands.register('1').unwrap().hard_break_offsets(), &[1]);

            let mut document = forced_mac_document(format, encoding);
            let mut commands = CommandInterpreter::new();
            commands
                .set_indentation_defaults(crate::document::IndentationOptions {
                    shiftwidth: 4,
                    ..Default::default()
                })
                .unwrap();
            keys(&mut commands, &mut document, "Gdd");
            assert_eq!(
                document.owned_text(),
                "a",
                "{format:?} {encoding:?}: final dd"
            );
            assert_eq!(document.source_bytes(), forced_mac_source("a", format));
            assert_eq!(commands.register('1').unwrap().text, "b\nc\n");
            assert_eq!(commands.register('1').unwrap().hard_break_offsets(), &[3]);
            assert!(document.undo());
            assert_eq!(
                document.source_bytes(),
                forced_mac_source("a\rb\nc", format)
            );

            let mut document = forced_mac_document(format, encoding);
            let mut commands = CommandInterpreter::new();
            commands
                .set_indentation_defaults(crate::document::IndentationOptions {
                    shiftwidth: 4,
                    ..Default::default()
                })
                .unwrap();
            keys(&mut commands, &mut document, "GVd");
            assert_eq!(
                document.owned_text(),
                "a",
                "Visual Line final-line deletion"
            );

            let mut document = forced_mac_document(format, encoding);
            let mut commands = CommandInterpreter::new();
            commands
                .set_indentation_defaults(crate::document::IndentationOptions {
                    shiftwidth: 4,
                    ..Default::default()
                })
                .unwrap();
            keys(&mut commands, &mut document, "J");
            assert_eq!(
                document.owned_text(),
                "a b\nc",
                "J removes only the Mac separator"
            );
            assert_eq!(document.line_count(), 1);
            assert_eq!(document.source_bytes(), forced_mac_source("a b\nc", format));

            let mut document = forced_mac_document(format, encoding);
            let mut commands = CommandInterpreter::new();
            commands
                .set_indentation_defaults(crate::document::IndentationOptions {
                    shiftwidth: 4,
                    ..Default::default()
                })
                .unwrap();
            keys(&mut commands, &mut document, "G>>");
            assert_eq!(
                document.owned_text(),
                if format.is_markdown() {
                    "a\nb\nc"
                } else {
                    "a\n    b\nc"
                }
            );
            assert_eq!(
                document.source_bytes(),
                forced_mac_source(
                    if format.is_markdown() {
                        // Preview prose has no list treatment to indent.
                        "a\rb\nc"
                    } else {
                        "a\r    b\nc"
                    },
                    format
                )
            );
            if format.is_markdown() {
                assert!(!document.undo(), "disabled Preview shifts add no undo");
            }
        }
    }
}

#[test]
fn forced_mac_register_round_trips_preserve_literal_lf_and_semantic_breaks() {
    for format in [Format::PlainText, Format::Markdown] {
        for encoding in [Encoding::Utf8, Encoding::Latin1] {
            let mut characterwise = forced_mac_document(format, encoding);
            let mut commands = CommandInterpreter::new();
            keys(&mut commands, &mut characterwise, "jv$y");
            let captured = commands.register('0').unwrap();
            assert_eq!(captured.text, "b\nc");
            assert!(captured.hard_break_offsets().is_empty());

            keys(&mut commands, &mut characterwise, "ggP");
            assert_eq!(characterwise.owned_text(), "b\nca\nb\nc");
            assert_eq!(characterwise.line_count(), 2);
            assert_eq!(
                characterwise.source_bytes(),
                forced_mac_source("b\nca\rb\nc", format)
            );
            keys(&mut commands, &mut characterwise, "u");
            assert_eq!(
                characterwise.source_bytes(),
                forced_mac_source("a\rb\nc", format)
            );

            let mut linewise = forced_mac_document(format, encoding);
            let mut commands = CommandInterpreter::new();
            keys(&mut commands, &mut linewise, "jyy");
            let captured = commands.register('0').unwrap();
            assert_eq!(captured.text, "b\nc\n");
            assert_eq!(captured.hard_break_offsets(), &[3]);

            keys(&mut commands, &mut linewise, "ggP");
            assert_eq!(linewise.owned_text(), "b\nc\na\nb\nc");
            assert_eq!(linewise.line_count(), 3);
            assert_eq!(
                linewise.source_bytes(),
                forced_mac_source("b\nc\ra\rb\nc", format)
            );
            keys(&mut commands, &mut linewise, "u");
            assert_eq!(
                linewise.source_bytes(),
                forced_mac_source("a\rb\nc", format)
            );

            let mut counted = forced_mac_document(format, encoding);
            let mut commands = CommandInterpreter::new();
            keys(&mut commands, &mut counted, "jyygg2P");
            assert_eq!(counted.owned_text(), "b\nc\nb\nc\na\nb\nc");
            assert_eq!(counted.line_count(), 4);
            assert_eq!(
                counted.source_bytes(),
                forced_mac_source("b\nc\rb\nc\ra\rb\nc", format)
            );
        }
    }
}

#[test]
fn forced_mac_insert_dot_preserves_semantic_and_literal_line_feeds() {
    let new_document = || {
        Document::from_bytes_with_file_format(
            b"a".to_vec(),
            Encoding::Utf8,
            Format::PlainText,
            FileFormat::Mac,
        )
        .unwrap()
    };
    let graphemes = "e\u{301}👩‍💻";

    let mut semantic = new_document();
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut semantic, "A");
    key(&mut commands, &mut semantic, Key::Enter);
    commands
        .handle(&mut semantic, InputEvent::Text(graphemes.to_owned()))
        .unwrap();
    key(&mut commands, &mut semantic, Key::Escape);
    assert_eq!(
        semantic.source_bytes(),
        format!("a\r{graphemes}\r").as_bytes()
    );
    assert_eq!(
        commands.register('.').unwrap().text,
        format!("\n{graphemes}")
    );
    assert_eq!(commands.register('.').unwrap().hard_break_offsets(), &[0]);

    keys(&mut commands, &mut semantic, "2.");
    assert_eq!(
        semantic.source_bytes(),
        format!("a\r{graphemes}\r{graphemes}\r{graphemes}\r").as_bytes()
    );
    assert_eq!(semantic.addressable_hard_line_count(), 4);
    assert!(semantic.undo(), "counted dot is one undo unit");
    assert_eq!(
        semantic.source_bytes(),
        format!("a\r{graphemes}\r").as_bytes()
    );

    let mut literal = new_document();
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut literal, "A");
    commands
        .handle(&mut literal, InputEvent::Text("\nX".to_owned()))
        .unwrap();
    key(&mut commands, &mut literal, Key::Escape);
    assert_eq!(literal.source_bytes(), b"a\nX");
    assert!(commands
        .register('.')
        .unwrap()
        .hard_break_offsets()
        .is_empty());

    keys(&mut commands, &mut literal, "2.");
    assert_eq!(literal.source_bytes(), b"a\nX\nX\nX");
    assert_eq!(literal.line_count(), 1);
}

#[test]
fn forced_mac_counted_open_line_dot_marks_only_synthetic_separators() {
    let mut document = Document::from_bytes_with_file_format(
        b"ab".to_vec(),
        Encoding::Utf8,
        Format::PlainText,
        FileFormat::Mac,
    )
    .unwrap();
    let mut commands = CommandInterpreter::new();

    keys(&mut commands, &mut document, "2o");
    commands
        .handle(&mut document, InputEvent::Text("x\ny".to_owned()))
        .unwrap();
    key(&mut commands, &mut document, Key::Escape);
    assert_eq!(document.source_bytes(), b"ab\rx\ny\rx\ny\r");
    assert_eq!(document.addressable_hard_line_count(), 3);
    assert!(commands
        .register('.')
        .unwrap()
        .hard_break_offsets()
        .is_empty());

    keys(&mut commands, &mut document, "2.");
    assert_eq!(document.source_bytes(), b"ab\rx\ny\rx\ny\rx\ny\rx\ny\r");
    assert_eq!(document.addressable_hard_line_count(), 5);
}

#[test]
fn forced_mac_change_dot_preserves_structured_insert_payload() {
    let new_document = || {
        Document::from_bytes_with_file_format(
            b"aa bb".to_vec(),
            Encoding::Utf8,
            Format::PlainText,
            FileFormat::Mac,
        )
        .unwrap()
    };

    let mut semantic = new_document();
    let mut commands = CommandInterpreter::new();
    commands
        .set_indentation_defaults(crate::document::IndentationOptions {
            autoindent: false,
            ..Default::default()
        })
        .unwrap();
    keys(&mut commands, &mut semantic, "cw");
    key(&mut commands, &mut semantic, Key::Enter);
    commands
        .handle(&mut semantic, InputEvent::Text("X".to_owned()))
        .unwrap();
    key(&mut commands, &mut semantic, Key::Escape);
    assert_eq!(semantic.source_bytes(), b"\rX bb");
    assert!(commands.set_cursor(&semantic, semantic.owned_text().rfind("bb").unwrap()));
    keys(&mut commands, &mut semantic, ".");
    assert_eq!(semantic.source_bytes(), b"\rX \rX\r");
    assert_eq!(semantic.addressable_hard_line_count(), 3);

    let mut literal = new_document();
    let mut commands = CommandInterpreter::new();
    commands
        .set_indentation_defaults(crate::document::IndentationOptions {
            autoindent: false,
            ..Default::default()
        })
        .unwrap();
    keys(&mut commands, &mut literal, "cw");
    commands
        .handle(&mut literal, InputEvent::Text("\nX".to_owned()))
        .unwrap();
    key(&mut commands, &mut literal, Key::Escape);
    assert_eq!(literal.source_bytes(), b"\nX bb");
    assert!(commands.set_cursor(&literal, literal.owned_text().rfind("bb").unwrap()));
    keys(&mut commands, &mut literal, ".");
    assert_eq!(literal.source_bytes(), b"\nX \nX");
    assert_eq!(literal.line_count(), 1);
}

#[test]
fn forced_mac_visual_paste_and_insert_ctrl_r_use_structured_register_payloads() {
    let mut visual = forced_mac_document(Format::PlainText, Encoding::Latin1);
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut visual, "jv$yggvp");
    assert_eq!(visual.owned_text(), "b\nc\nb\nc");
    assert_eq!(visual.line_count(), 2);
    assert_eq!(visual.source_bytes(), b"b\nc\rb\nc");
    keys(&mut commands, &mut visual, "u");
    assert_eq!(visual.source_bytes(), b"a\rb\nc");

    let mut inserted = forced_mac_document(Format::PlainText, Encoding::Latin1);
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut inserted, "jyyggI");
    key(&mut commands, &mut inserted, Key::Ctrl('r'));
    keys(&mut commands, &mut inserted, "0");
    key(&mut commands, &mut inserted, Key::Escape);
    assert_eq!(inserted.owned_text(), "b\nc\na\nb\nc");
    assert_eq!(inserted.line_count(), 3);
    assert_eq!(inserted.source_bytes(), b"b\nc\ra\rb\nc");
    keys(&mut commands, &mut inserted, "u");
    assert_eq!(inserted.source_bytes(), b"a\rb\nc");
}

#[test]
fn forced_mac_ex_yank_put_bridge_preserves_register_break_metadata() {
    let mut document = forced_mac_document(Format::PlainText, Encoding::Utf8);
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut document, ":2yank");
    key(&mut commands, &mut document, Key::Enter);
    let register = commands.register('0').unwrap();
    assert_eq!(register.text, "b\nc\n");
    assert_eq!(register.hard_break_offsets(), &[3]);

    keys(&mut commands, &mut document, ":1put");
    key(&mut commands, &mut document, Key::Enter);
    assert_eq!(document.owned_text(), "a\nb\nc\nb\nc");
    assert_eq!(document.line_count(), 3);
    assert_eq!(document.source_bytes(), b"a\rb\nc\rb\nc");
    keys(&mut commands, &mut document, "u");
    assert_eq!(document.source_bytes(), b"a\rb\nc");
}

#[test]
fn register_paste_spells_marked_breaks_with_forced_dos_file_format() {
    let new_document = || {
        Document::from_bytes_with_file_format(
            b"a\r\nb".to_vec(),
            Encoding::Utf8,
            Format::PlainText,
            FileFormat::Dos,
        )
        .unwrap()
    };

    let mut normal = new_document();
    let mut commands = CommandInterpreter::new();
    commands.registers.yank(
        Some('a'),
        RegisterValue::try_new("x\ny\n", RegisterKind::Linewise, vec![1, 3]).unwrap(),
    );
    keys(&mut commands, &mut normal, "\"aP");
    assert_eq!(normal.owned_text(), "x\ny\na\nb");
    assert_eq!(normal.line_count(), 4);
    assert_eq!(normal.source_bytes(), b"x\r\ny\r\na\r\nb");

    let mut inserted = new_document();
    let mut commands = CommandInterpreter::new();
    commands.registers.yank(
        Some('a'),
        RegisterValue::try_new("x\ny", RegisterKind::Characterwise, vec![1]).unwrap(),
    );
    keys(&mut commands, &mut inserted, "i");
    key(&mut commands, &mut inserted, Key::Ctrl('r'));
    keys(&mut commands, &mut inserted, "a");
    key(&mut commands, &mut inserted, Key::Escape);
    assert_eq!(inserted.owned_text(), "x\nya\nb");
    assert_eq!(inserted.line_count(), 3);
    assert_eq!(inserted.source_bytes(), b"x\r\nya\r\nb");
}

#[test]
fn impossible_literal_lf_register_paste_rolls_back_document_and_insert_state() {
    let new_document = || {
        Document::from_bytes_with_file_format(
            b"a\r\nb".to_vec(),
            Encoding::Utf8,
            Format::PlainText,
            FileFormat::Dos,
        )
        .unwrap()
    };
    let literal = RegisterValue::try_new("x\ny", RegisterKind::Characterwise, Vec::new()).unwrap();

    let mut normal = new_document();
    let revision = normal.revision();
    let mut commands = CommandInterpreter::new();
    commands.registers.yank(None, literal.clone());
    let result = commands.handle(&mut normal, InputEvent::key('p'));
    assert_eq!(result, Err(DocumentError::FormattedPayloadCannotReproject));
    assert_eq!(normal.source_bytes(), b"a\r\nb");
    assert_eq!(normal.revision(), revision);
    assert_eq!(commands.register('"'), Some(&literal));
    assert!(!normal.undo());

    let mut inserted = new_document();
    let revision = inserted.revision();
    let mut commands = CommandInterpreter::new();
    commands.registers.yank(Some('a'), literal.clone());
    keys(&mut commands, &mut inserted, "i");
    key(&mut commands, &mut inserted, Key::Ctrl('r'));
    let result = commands.handle(&mut inserted, InputEvent::key('a'));
    assert_eq!(result, Err(DocumentError::FormattedPayloadCannotReproject));
    assert_eq!(inserted.source_bytes(), b"a\r\nb");
    assert_eq!(inserted.revision(), revision);
    assert_eq!(commands.mode(), Mode::Insert);
    assert!(!commands.register_pending);
    key(&mut commands, &mut inserted, Key::Escape);
    assert!(!inserted.undo());
}

#[test]
fn forced_mac_visual_character_replace_changes_literal_lf_but_not_the_separator() {
    let mut document = forced_mac_document(Format::PlainText, Encoding::Latin1);
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut document, "jv2lrX");
    assert_eq!(document.owned_text(), "a\nXXX");
    assert_eq!(document.line_count(), 2);
    assert_eq!(document.source_bytes(), b"a\rXXX");
}

#[test]
fn search_anchors_follow_semantic_hard_lines_not_literal_lf_content() {
    let mut document = Document::from_bytes_with_file_format(
        b"one\nliteral\rtwo\nliteral\rthree".to_vec(),
        Encoding::Utf8,
        Format::PlainText,
        FileFormat::Mac,
    )
    .unwrap();
    let mut commands = CommandInterpreter::new();

    keys(&mut commands, &mut document, "/^literal");
    let missing = key(&mut commands, &mut document, Key::Enter);
    assert_eq!(missing.status, CommandStatus::SearchNotFound);

    keys(&mut commands, &mut document, "/^two");
    let found = key(&mut commands, &mut document, Key::Enter);
    assert_eq!(found.status, CommandStatus::Complete);
    assert_eq!(
        document
            .hard_line_snapshot()
            .line_at_offset(commands.cursor())
            .unwrap()
            .index(),
        1
    );

    assert!(commands.set_cursor(&document, 0));
    keys(&mut commands, &mut document, "/one$");
    let missing = key(&mut commands, &mut document, Key::Enter);
    assert_eq!(missing.status, CommandStatus::SearchNotFound);
    keys(&mut commands, &mut document, "/literal$");
    let found = key(&mut commands, &mut document, Key::Enter);
    assert_eq!(found.status, CommandStatus::Complete);
    assert_eq!(commands.cursor(), "one\n".len());

    assert!(commands.set_cursor(&document, document.projection().text_tree().byte_len()));
    keys(&mut commands, &mut document, "?^two");
    let backward = key(&mut commands, &mut document, Key::Enter);
    assert_eq!(backward.status, CommandStatus::Complete);
    assert_eq!(
        commands.last_search.as_ref().unwrap().0,
        SearchDirection::Backward
    );
    assert_eq!(
        document
            .hard_line_snapshot()
            .line_at_offset(commands.cursor())
            .unwrap()
            .index(),
        1
    );
}

#[test]
fn normalized_tab_is_a_repeatable_normal_and_visual_replacement() {
    let mut document = Document::new("abcd");
    let mut commands = CommandInterpreter::new();
    key(&mut commands, &mut document, Key::Char('r'));
    key(&mut commands, &mut document, Key::Tab);
    assert_eq!(document.owned_text(), "\tbcd");
    assert!(commands.set_cursor(&document, 2));
    key(&mut commands, &mut document, Key::Char('.'));
    assert_eq!(document.owned_text(), "\tb\td");
    assert!(document.undo());
    assert_eq!(document.owned_text(), "\tbcd");

    let mut document = Document::new("abcd");
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut document, "vlr");
    key(&mut commands, &mut document, Key::Tab);
    assert_eq!(document.owned_text(), "\t\tcd");
    assert!(commands.set_cursor(&document, 2));
    key(&mut commands, &mut document, Key::Char('.'));
    assert_eq!(document.owned_text(), "\t\t\t\t");

    let mut document = Document::new("ab\ncd");
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut document, "Vjr");
    key(&mut commands, &mut document, Key::Tab);
    assert_eq!(document.owned_text(), "\t\t\n\t\t");
}

#[test]
fn normalized_enter_normal_replace_inserts_one_break_and_repeats_typed_operand() {
    let mut document = Document::new("abcdef ghijkl");
    let mut commands = CommandInterpreter::new();
    assert!(commands.set_cursor(&document, 1));

    keys(&mut commands, &mut document, "3r");
    let replaced = key(&mut commands, &mut document, Key::Enter);
    assert!(replaced.document_changed);
    assert_eq!(document.owned_text(), "a\nef ghijkl");
    assert_eq!(commands.cursor(), 2, "cursor starts the following line");
    assert_eq!(document.line_count(), 2);
    assert_eq!(commands.register('.').unwrap().text, "\n");
    assert_eq!(commands.register('.').unwrap().hard_break_offsets(), &[0]);

    key(&mut commands, &mut document, Key::Char('.'));
    assert_eq!(document.owned_text(), "a\n\nghijkl");
    assert_eq!(commands.cursor(), 3);
    assert!(document.undo(), "dot is one undo unit");
    assert_eq!(document.owned_text(), "a\nef ghijkl");

    assert!(commands.set_cursor(&document, 2));
    keys(&mut commands, &mut document, "2.");
    assert_eq!(document.owned_text(), "a\n\nghijkl");
    assert_eq!(document.line_count(), 3);
    assert!(document.undo(), "counted dot is one undo unit");
    assert_eq!(document.owned_text(), "a\nef ghijkl");
    assert!(document.undo(), "the original replacement is one undo unit");
    assert_eq!(document.owned_text(), "abcdef ghijkl");
    assert!(!document.undo());

    let mut document = Document::new("abc");
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut document, "3r");
    key(&mut commands, &mut document, Key::Enter);
    assert_eq!(document.owned_text(), "\n");
    assert_eq!(commands.cursor(), 1, "the trailing empty line owns EOF");
    assert_eq!(
        document
            .hard_line_snapshot()
            .line_at_offset(commands.cursor())
            .unwrap()
            .index(),
        1
    );
}

#[test]
fn normalized_enter_normal_replace_preflights_count_atomically() {
    let mut document = Document::new("ab\ncd");
    let mut commands = CommandInterpreter::new();
    commands.last_repeat = Some(RepeatAction::Noop);
    let revision = document.revision();

    keys(&mut commands, &mut document, "3r");
    let failed = key(&mut commands, &mut document, Key::Enter);
    assert_eq!(
        failed.status,
        CommandStatus::Error("not enough characters on line".into())
    );
    assert_eq!(document.owned_text(), "ab\ncd");
    assert_eq!(document.revision(), revision);
    assert_eq!(commands.cursor(), 0);
    assert_eq!(commands.pending, Pending::None);
    assert_eq!(commands.last_repeat, Some(RepeatAction::Noop));
    assert!(!document.undo());
}

#[test]
fn normalized_enter_normal_replace_spells_each_source_format_and_encoding() {
    for format in [Format::PlainText, Format::Markdown] {
        for encoding in [Encoding::Utf8, Encoding::Latin1, Encoding::Utf16Le] {
            for (file_format, delimiter) in [
                (FileFormat::Unix, "\n"),
                (FileFormat::Dos, "\r\n"),
                (FileFormat::Mac, "\r"),
            ] {
                let delimiter = if format == Format::Markdown {
                    delimiter.repeat(2)
                } else {
                    delimiter.to_owned()
                };
                let original = encoding.encode_fragment("abcdef").unwrap();
                let mut document = Document::from_bytes_with_file_format(
                    original.clone(),
                    encoding,
                    format,
                    file_format,
                )
                .unwrap();
                let mut commands = CommandInterpreter::new();
                assert!(commands.set_cursor(&document, 1));

                keys(&mut commands, &mut document, "3r");
                key(&mut commands, &mut document, Key::Enter);
                assert_eq!(document.owned_text(), "a\nef");
                assert_eq!(
                    document.source_bytes(),
                    encoding
                        .encode_fragment(&format!("a{delimiter}ef"))
                        .unwrap(),
                    "{format:?}/{encoding:?}/{file_format:?}"
                );
                assert_eq!(commands.cursor(), 2);
                assert!(document.text_point(1).is_ok());
                assert!(document.text_point(2).is_ok());
                assert!(document.undo());
                assert_eq!(document.source_bytes(), original);
                assert!(!document.undo());
            }
        }
    }
}

#[test]
fn normalized_enter_visual_character_and_line_insert_literal_cr() {
    let mut document = Document::new("abc\ndef");
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut document, "vllr");
    key(&mut commands, &mut document, Key::Enter);
    assert_eq!(document.owned_text(), "\r\r\r\ndef");
    assert_eq!(document.source_bytes(), b"\r\r\r\ndef");
    assert_eq!(document.line_count(), 2);
    assert!(document.text_point(3).is_ok());
    assert_eq!(commands.register('.').unwrap().text, "\r");
    assert!(commands
        .register('.')
        .unwrap()
        .hard_break_offsets()
        .is_empty());

    assert!(commands.set_cursor(&document, document.owned_text().find('d').unwrap()));
    key(&mut commands, &mut document, Key::Char('.'));
    assert_eq!(document.owned_text(), "\r\r\r\n\r\r\r");
    assert_eq!(document.line_count(), 2);
    assert!(document.undo());
    assert_eq!(document.owned_text(), "\r\r\r\ndef");
    assert!(document.undo());
    assert_eq!(document.owned_text(), "abc\ndef");

    let mut document = Document::new("ab\ncd");
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut document, "Vjr");
    key(&mut commands, &mut document, Key::Enter);
    assert_eq!(document.owned_text(), "\r\r\n\r\r");
    assert_eq!(document.line_count(), 2);
    assert!(document.undo(), "Visual Line replacement is one undo unit");
    assert_eq!(document.owned_text(), "ab\ncd");
}

#[test]
fn visual_literal_cr_acceptance_and_rejection_follow_line_ending_projection() {
    for format in [Format::PlainText] {
        let mut dos = Document::from_bytes_with_file_format(
            b"a\r\nb".to_vec(),
            Encoding::Utf8,
            format,
            FileFormat::Dos,
        )
        .unwrap();
        let mut commands = CommandInterpreter::new();
        keys(&mut commands, &mut dos, "vr");
        key(&mut commands, &mut dos, Key::Enter);
        assert_eq!(dos.owned_text(), "\r\nb");
        assert_eq!(dos.source_bytes(), b"\r\r\nb");
        assert_eq!(dos.line_count(), 2);
        assert!(dos.text_point(1).is_ok());

        for (source, file_format) in [
            (b"a\nb".as_slice(), FileFormat::Dos),
            (b"a\rb".as_slice(), FileFormat::Mac),
        ] {
            let mut document = Document::from_bytes_with_file_format(
                source.to_vec(),
                Encoding::Utf8,
                format,
                file_format,
            )
            .unwrap();
            let mut commands = CommandInterpreter::new();
            commands.last_repeat = Some(RepeatAction::Noop);
            keys(&mut commands, &mut document, "vr");
            let revision = document.revision();
            let visual_anchor = commands.visual_anchor;
            let cursor = commands.cursor();

            let failed = commands.handle(&mut document, InputEvent::Key(Key::Enter));
            let expected_error = match file_format {
                // Mac projection consumes every source CR, so the scalar
                // itself cannot be represented as literal formatted text.
                FileFormat::Mac => DocumentError::UnrepresentableFormattedCharacter {
                    format,
                    character: '\r',
                },
                // DOS can retain a literal CR, but here it would combine
                // with the following bare LF and change the hard break.
                FileFormat::Dos => DocumentError::FormattedPayloadCannotReproject,
                FileFormat::Unix => unreachable!(),
            };
            assert_eq!(failed, Err(expected_error));
            assert_eq!(document.source_bytes(), source);
            assert_eq!(document.revision(), revision);
            assert_eq!(commands.mode(), Mode::VisualCharacter);
            assert_eq!(commands.visual_anchor, visual_anchor);
            assert_eq!(commands.cursor(), cursor);
            assert_eq!(commands.pending, Pending::None);
            assert_eq!(commands.last_repeat, Some(RepeatAction::Noop));
            assert!(!document.undo());
        }
    }
}

#[test]
fn structured_ctrl_r_payload_survives_insert_dot_in_forced_mac() {
    let mut document = Document::from_bytes_with_file_format(
        b"x\ry".to_vec(),
        Encoding::Utf8,
        Format::PlainText,
        FileFormat::Mac,
    )
    .unwrap();
    let mut commands = CommandInterpreter::new();
    commands.registers.yank(
        Some('a'),
        RegisterValue::try_new("\nβ", RegisterKind::Characterwise, vec![0]).unwrap(),
    );

    keys(&mut commands, &mut document, "iA");
    key(&mut commands, &mut document, Key::Ctrl('r'));
    key(&mut commands, &mut document, Key::Char('a'));
    keys(&mut commands, &mut document, "B");
    key(&mut commands, &mut document, Key::Escape);
    assert_eq!(document.source_bytes(), "A\rβBx\ry".as_bytes());
    keys(&mut commands, &mut document, "G.");
    assert_eq!(document.source_bytes(), "A\rβBx\rA\rβBy".as_bytes());
    assert_eq!(document.line_count(), 4);
}
