use super::*;

#[test]
fn visual_block_insert_is_deferred_counted_and_one_undo_unit() {
    let mut document = Document::new("abcd\nefgh");
    let original = document.owned_text();
    let mut commands = CommandInterpreter::new();
    let snapshot = layout_snapshot(&document, 500.0);
    let mut context =
        LayoutCommandContext::new(&snapshot, true, Viewport::new(0.0, 500.0).unwrap());

    for key in [
        Key::Ctrl('v'),
        Key::Char('l'),
        Key::Char('j'),
        Key::Char('2'),
        Key::Char('I'),
    ] {
        layout_key(&mut commands, &mut document, &mut context, key);
    }
    assert_eq!(commands.mode(), Mode::Insert);
    assert_eq!(
        commands.visual_block_insert_kind(),
        Some(VisualBlockInsertKind::Insert)
    );
    assert_eq!(commands.visual_block_insert_payload(), Some(""));
    assert_eq!(
        document.owned_text(),
        original,
        "payload collection is deferred"
    );

    commands
        .handle(&mut document, InputEvent::Text("X".into()))
        .unwrap();
    assert_eq!(commands.visual_block_insert_payload(), Some("X"));
    assert_eq!(document.owned_text(), original);
    let committed = key(&mut commands, &mut document, Key::Escape);
    assert!(committed.document_changed);
    assert_eq!(document.owned_text(), "XXabcd\nXXefgh");
    assert_eq!(commands.mode(), Mode::Normal);
    assert!(document.undo());
    assert_eq!(document.owned_text(), original);
    assert!(
        !document.undo(),
        "all row insertions share one history node"
    );
}

#[test]
fn visual_block_insert_skips_short_rows_but_append_uses_their_row_end() {
    fn select_block(
        commands: &mut CommandInterpreter,
        document: &mut Document,
        context: &mut LayoutCommandContext<'_>,
    ) {
        assert!(commands.set_cursor(document, 2));
        for key in [
            Key::Ctrl('v'),
            Key::Char('2'),
            Key::Char('l'),
            Key::Char('2'),
            Key::Char('j'),
        ] {
            layout_key(commands, document, context, key);
        }
    }

    let mut document = Document::new("abcd\nx\nwxyz");
    let mut commands = CommandInterpreter::new();
    let snapshot = layout_snapshot(&document, 500.0);
    let mut context =
        LayoutCommandContext::new(&snapshot, true, Viewport::new(0.0, 500.0).unwrap());
    select_block(&mut commands, &mut document, &mut context);
    layout_key(&mut commands, &mut document, &mut context, Key::Char('I'));
    commands
        .handle(&mut document, InputEvent::Text("Q".into()))
        .unwrap();
    key(&mut commands, &mut document, Key::Escape);
    assert_eq!(document.owned_text(), "abQcd\nx\nwxQyz");
    assert!(document.undo());

    let snapshot = layout_snapshot(&document, 500.0);
    let mut context =
        LayoutCommandContext::new(&snapshot, true, Viewport::new(0.0, 500.0).unwrap());
    select_block(&mut commands, &mut document, &mut context);
    layout_key(&mut commands, &mut document, &mut context, Key::Char('A'));
    commands
        .handle(&mut document, InputEvent::Text("Q".into()))
        .unwrap();
    key(&mut commands, &mut document, Key::Escape);
    assert_eq!(document.owned_text(), "abcdQ\nxQ\nwxyzQ");
    assert!(document.undo());
    assert_eq!(document.owned_text(), "abcd\nx\nwxyz");
}

#[test]
fn visual_block_change_collects_payload_and_updates_requested_register() {
    let mut document = Document::new("abcd\nefgh");
    let mut commands = CommandInterpreter::new();
    commands
        .registers
        .yank(Some('b'), RegisterValue::characterwise("Z"));
    let snapshot = layout_snapshot(&document, 500.0);
    let mut context =
        LayoutCommandContext::new(&snapshot, true, Viewport::new(0.0, 500.0).unwrap());
    for key in [
        Key::Ctrl('v'),
        Key::Char('2'),
        Key::Char('l'),
        Key::Char('j'),
        Key::Char('"'),
        Key::Char('a'),
        Key::Char('c'),
    ] {
        layout_key(&mut commands, &mut document, &mut context, key);
    }
    assert_eq!(
        commands.visual_block_insert_kind(),
        Some(VisualBlockInsertKind::Change)
    );
    commands
        .handle(&mut document, InputEvent::Text("a\u{301}".into()))
        .unwrap();
    key(&mut commands, &mut document, Key::Backspace);
    key(&mut commands, &mut document, Key::Ctrl('r'));
    key(&mut commands, &mut document, Key::Char('b'));
    assert_eq!(commands.visual_block_insert_payload(), Some("Z"));
    assert_eq!(document.owned_text(), "abcd\nefgh");
    key(&mut commands, &mut document, Key::Escape);

    assert_eq!(document.owned_text(), "Zd\nZh");
    let captured = commands.register('a').unwrap();
    assert_eq!(captured.kind, RegisterKind::Blockwise);
    assert_eq!(captured.text, "abc\nefg");
    assert!(document.undo());
    assert_eq!(document.owned_text(), "abcd\nefgh");
}

#[test]
fn deferred_visual_block_change_rejects_line_break_and_failed_encoding_is_atomic() {
    use crate::document::{Encoding, Format};

    let mut document =
        Document::from_bytes(b"ab\ncd".to_vec(), Encoding::Latin1, Format::PlainText).unwrap();
    let mut commands = CommandInterpreter::new();
    let snapshot = layout_snapshot(&document, 500.0);
    let mut context =
        LayoutCommandContext::new(&snapshot, true, Viewport::new(0.0, 500.0).unwrap());
    for key in [
        Key::Ctrl('v'),
        Key::Char('l'),
        Key::Char('j'),
        Key::Char('s'),
    ] {
        layout_key(&mut commands, &mut document, &mut context, key);
    }
    let line_break = key(&mut commands, &mut document, Key::Enter);
    assert!(matches!(
        line_break.status,
        CommandStatus::Unsupported(ref message) if message.contains("hard line break")
    ));
    assert_eq!(document.owned_text(), "ab\ncd");

    commands
        .handle(&mut document, InputEvent::Text("😀".into()))
        .unwrap();
    let result = commands.handle(&mut document, InputEvent::Key(Key::Escape));
    assert!(matches!(
        result,
        Err(DocumentError::UnrepresentableCharacter {
            encoding: Encoding::Latin1,
            ..
        })
    ));
    assert_eq!(document.owned_text(), "ab\ncd");
    assert_eq!(commands.mode(), Mode::Insert);
    assert_eq!(commands.visual_block_insert_payload(), Some("😀"));

    key(&mut commands, &mut document, Key::Backspace);
    key(&mut commands, &mut document, Key::Escape);
    assert_eq!(document.owned_text(), "\n");
    assert!(document.undo());
    assert_eq!(document.owned_text(), "ab\ncd");
}

#[test]
fn visual_block_p_and_uppercase_p_obey_register_and_count_semantics() {
    let mut document = Document::new("abcd\nefgh");
    let mut commands = CommandInterpreter::new();
    commands
        .registers
        .yank(Some('a'), RegisterValue::characterwise("Q"));
    let snapshot = layout_snapshot(&document, 500.0);
    let mut context =
        LayoutCommandContext::new(&snapshot, true, Viewport::new(0.0, 500.0).unwrap());
    for key in [
        Key::Ctrl('v'),
        Key::Char('2'),
        Key::Char('l'),
        Key::Char('j'),
        Key::Char('"'),
        Key::Char('a'),
        Key::Char('2'),
        Key::Char('p'),
    ] {
        layout_key(&mut commands, &mut document, &mut context, key);
    }
    assert_eq!(document.owned_text(), "QQd\nQQh");
    assert_eq!(
        commands.register('"').unwrap().kind,
        RegisterKind::Blockwise
    );
    assert_eq!(commands.register('"').unwrap().text, "abc\nefg");
    assert!(document.undo());
    assert_eq!(document.owned_text(), "abcd\nefgh");

    commands
        .registers
        .yank(Some('a'), RegisterValue::characterwise("Q"));
    commands
        .registers
        .yank(Some('b'), RegisterValue::characterwise("keep"));
    let snapshot = layout_snapshot(&document, 500.0);
    let mut context =
        LayoutCommandContext::new(&snapshot, true, Viewport::new(0.0, 500.0).unwrap());
    for key in [
        Key::Ctrl('v'),
        Key::Char('2'),
        Key::Char('l'),
        Key::Char('j'),
        Key::Char('"'),
        Key::Char('a'),
        Key::Char('P'),
    ] {
        layout_key(&mut commands, &mut document, &mut context, key);
    }
    assert_eq!(document.owned_text(), "Qd\nQh");
    assert_eq!(commands.register('"').unwrap().text, "keep");
    assert!(document.undo());
    assert!(!document.undo());
}

#[test]
fn visual_block_register_rows_round_trip_and_extend_past_the_selection() {
    let mut document = Document::new("abcd\nefgh");
    let mut commands = CommandInterpreter::new();
    let snapshot = layout_snapshot(&document, 500.0);
    let mut context =
        LayoutCommandContext::new(&snapshot, true, Viewport::new(0.0, 500.0).unwrap());
    for key in [
        Key::Ctrl('v'),
        Key::Char('2'),
        Key::Char('l'),
        Key::Char('j'),
        Key::Char('"'),
        Key::Char('a'),
        Key::Char('y'),
    ] {
        layout_key(&mut commands, &mut document, &mut context, key);
    }
    assert_eq!(
        commands.register('a').unwrap().kind,
        RegisterKind::Blockwise
    );
    assert_eq!(commands.register('a').unwrap().text, "abc\nefg");

    assert!(commands.set_cursor(&document, 1));
    let snapshot = layout_snapshot(&document, 500.0);
    let mut context =
        LayoutCommandContext::new(&snapshot, true, Viewport::new(0.0, 500.0).unwrap());
    for key in [
        Key::Ctrl('v'),
        Key::Char('2'),
        Key::Char('l'),
        Key::Char('j'),
        Key::Char('"'),
        Key::Char('a'),
        Key::Char('P'),
    ] {
        layout_key(&mut commands, &mut document, &mut context, key);
    }
    assert_eq!(document.owned_text(), "aabc\neefg");
    assert!(document.undo());

    commands
        .registers
        .yank(Some('a'), RegisterValue::blockwise("one\ntwo\nthree"));
    let snapshot = layout_snapshot(&document, 500.0);
    let mut context =
        LayoutCommandContext::new(&snapshot, true, Viewport::new(0.0, 500.0).unwrap());
    for key in [
        Key::Ctrl('v'),
        Key::Char('l'),
        Key::Char('j'),
        Key::Char('"'),
        Key::Char('a'),
    ] {
        layout_key(&mut commands, &mut document, &mut context, key);
    }
    let output = layout_key(&mut commands, &mut document, &mut context, Key::Char('p'));
    assert_eq!(output.status, CommandStatus::Complete);
    assert_eq!(commands.mode(), Mode::Normal);
    assert_eq!(document.owned_text(), "aoned\netwoh\nthree");
    assert!(document.undo());
    assert_eq!(document.owned_text(), "abcd\nefgh");
}

#[test]
fn visual_block_shift_outdent_and_reindent_are_atomic() {
    let mut document = Document::new("ab cd\nab ef");
    let mut commands = CommandInterpreter::new();
    commands
        .set_indentation_defaults(crate::document::IndentationOptions {
            shiftwidth: 4,
            ..Default::default()
        })
        .unwrap();
    assert!(commands.set_cursor(&document, 2));
    let snapshot = layout_snapshot(&document, 500.0);
    let mut context =
        LayoutCommandContext::new(&snapshot, true, Viewport::new(0.0, 500.0).unwrap());
    for key in [
        Key::Ctrl('v'),
        Key::Char('2'),
        Key::Char('l'),
        Key::Char('j'),
        Key::Char('2'),
        Key::Char('>'),
    ] {
        layout_key(&mut commands, &mut document, &mut context, key);
    }
    assert_eq!(document.owned_text(), "ab         cd\nab         ef");
    assert!(document.undo());
    assert!(!document.undo());

    let mut document = Document::new("ab      cd\nab  ef");
    let mut commands = CommandInterpreter::new();
    commands
        .set_indentation_defaults(crate::document::IndentationOptions {
            shiftwidth: 4,
            ..Default::default()
        })
        .unwrap();
    assert!(commands.set_cursor(&document, 2));
    let snapshot = layout_snapshot(&document, 500.0);
    let mut context =
        LayoutCommandContext::new(&snapshot, true, Viewport::new(0.0, 500.0).unwrap());
    for key in [
        Key::Ctrl('v'),
        Key::Char('2'),
        Key::Char('l'),
        Key::Char('j'),
        Key::Char('<'),
    ] {
        layout_key(&mut commands, &mut document, &mut context, key);
    }
    assert_eq!(document.owned_text(), "ab  cd\nabef");
    assert!(document.undo());

    let mut document = Document::new("    one\n  two");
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
        Key::Char('='),
    ] {
        layout_key(&mut commands, &mut document, &mut context, key);
    }
    assert_eq!(document.owned_text(), "one\ntwo");
    assert!(document.undo());
    assert!(!document.undo());
}

#[test]
fn visual_block_edits_follow_proportional_and_wrapped_row_hit_tests() {
    let mut document = Document::new("iiii\nWWWW");
    let mut commands = CommandInterpreter::new();
    commands
        .set_indentation_defaults(crate::document::IndentationOptions {
            shiftwidth: 4,
            ..Default::default()
        })
        .unwrap();
    assert!(commands.set_cursor(&document, 1));
    let snapshot = layout_snapshot(&document, 500.0);
    let mut context =
        LayoutCommandContext::new(&snapshot, true, Viewport::new(0.0, 500.0).unwrap());
    for key in [
        Key::Ctrl('v'),
        Key::Char('2'),
        Key::Char('l'),
        Key::Char('j'),
    ] {
        layout_key(&mut commands, &mut document, &mut context, key);
    }
    let resolved = commands.resolved_visual_block(&document, &context).unwrap();
    let positions = resolved
        .rows
        .iter()
        .filter(|row| row.ranges.iter().any(|range| !range.is_empty()))
        .map(|row| row.visual_left.point.text_offset)
        .collect::<Vec<_>>();
    assert_ne!(
        positions[0] % 5,
        positions[1] % 5,
        "the same x intersects different proportional character columns"
    );
    let mut expected = document.owned_text();
    for at in positions.iter().rev() {
        expected.insert(*at, 'X');
    }
    layout_key(&mut commands, &mut document, &mut context, Key::Char('I'));
    commands
        .handle(&mut document, InputEvent::Text("X".into()))
        .unwrap();
    key(&mut commands, &mut document, Key::Escape);
    assert_eq!(document.owned_text(), expected);
    assert!(document.undo());

    let mut document = Document::new("one two three four five");
    let mut commands = CommandInterpreter::new();
    commands
        .set_indentation_defaults(crate::document::IndentationOptions {
            shiftwidth: 4,
            ..Default::default()
        })
        .unwrap();
    let snapshot = layout_snapshot(&document, 45.0);
    assert!(snapshot.rows.len() >= 3);
    let mut context =
        LayoutCommandContext::new(&snapshot, true, Viewport::new(0.0, 500.0).unwrap());
    for key in [
        Key::Ctrl('v'),
        Key::Char('l'),
        Key::Char('2'),
        Key::Char('j'),
    ] {
        layout_key(&mut commands, &mut document, &mut context, key);
    }
    let resolved = commands.resolved_visual_block(&document, &context).unwrap();
    assert_eq!(resolved.rows.len(), 3);
    let positions = resolved
        .rows
        .iter()
        .filter(|row| row.ranges.iter().any(|range| !range.is_empty()))
        .map(|row| row.visual_left.point.text_offset)
        .collect::<Vec<_>>();
    let mut expected = document.owned_text();
    for at in positions.iter().rev() {
        expected.insert_str(*at, "    ");
    }
    layout_key(&mut commands, &mut document, &mut context, Key::Char('>'));
    assert_eq!(document.owned_text(), expected);
    assert!(document.undo());
    assert!(!document.undo());
}

#[test]
fn visual_block_paste_and_append_use_proportional_and_wrapped_outer_edges() {
    let mut document = Document::new("iiii\nWWWW");
    let mut commands = CommandInterpreter::new();
    commands
        .registers
        .yank(Some('a'), RegisterValue::characterwise("Q"));
    assert!(commands.set_cursor(&document, 1));
    let snapshot = layout_snapshot(&document, 500.0);
    let mut context =
        LayoutCommandContext::new(&snapshot, true, Viewport::new(0.0, 500.0).unwrap());
    for key in [
        Key::Ctrl('v'),
        Key::Char('2'),
        Key::Char('l'),
        Key::Char('j'),
        Key::Char('"'),
        Key::Char('a'),
        Key::Char('p'),
    ] {
        layout_key(&mut commands, &mut document, &mut context, key);
    }
    assert_eq!(document.owned_text(), "iQ\nQWW");
    assert!(document.undo());
    assert!(!document.undo());

    let mut document = Document::new("one two three four five");
    let mut commands = CommandInterpreter::new();
    let snapshot = layout_snapshot(&document, 45.0);
    assert!(snapshot.rows.len() >= 3);
    let mut context =
        LayoutCommandContext::new(&snapshot, true, Viewport::new(0.0, 500.0).unwrap());
    for key in [
        Key::Ctrl('v'),
        Key::Char('l'),
        Key::Char('2'),
        Key::Char('j'),
    ] {
        layout_key(&mut commands, &mut document, &mut context, key);
    }
    let resolved = commands.resolved_visual_block(&document, &context).unwrap();
    assert_eq!(resolved.rows.len(), 3);
    let mut insertion_offsets = resolved
        .rows
        .iter()
        .map(|row| row.visual_right.point.text_offset)
        .collect::<Vec<_>>();
    let mut expected = document.owned_text();
    insertion_offsets.sort_unstable();
    for offset in insertion_offsets.into_iter().rev() {
        expected.insert(offset, 'X');
    }
    layout_key(&mut commands, &mut document, &mut context, Key::Char('A'));
    commands
        .handle(&mut document, InputEvent::Text("X".into()))
        .unwrap();
    key(&mut commands, &mut document, Key::Escape);
    assert_eq!(document.owned_text(), expected);
    assert!(document.undo());
    assert!(!document.undo());
}

#[test]
fn visual_block_paste_matches_vim_for_short_long_and_counted_block_rows() {
    let run = |register: RegisterValue, selection_rows: usize, count: usize| {
        let mut document = Document::new("abcd\nefgh\nijkl\nmnop");
        let mut commands = CommandInterpreter::new();
        commands.registers.yank(Some('a'), register);
        let snapshot = layout_snapshot(&document, 500.0);
        let mut context =
            LayoutCommandContext::new(&snapshot, true, Viewport::new(0.0, 500.0).unwrap());
        layout_key(&mut commands, &mut document, &mut context, Key::Ctrl('v'));
        layout_key(&mut commands, &mut document, &mut context, Key::Char('l'));
        for _ in 1..selection_rows {
            layout_key(&mut commands, &mut document, &mut context, Key::Char('j'));
        }
        layout_key(&mut commands, &mut document, &mut context, Key::Char('"'));
        layout_key(&mut commands, &mut document, &mut context, Key::Char('a'));
        if count > 1 {
            layout_key(
                &mut commands,
                &mut document,
                &mut context,
                Key::Char(char::from_digit(count as u32, 10).unwrap()),
            );
        }
        layout_key(&mut commands, &mut document, &mut context, Key::Char('p'));
        document
    };

    let mut short = run(RegisterValue::blockwise("XY"), 3, 1);
    assert_eq!(short.owned_text(), "XYcd\ngh\nkl\nmnop");
    assert!(short.undo());
    assert_eq!(short.owned_text(), "abcd\nefgh\nijkl\nmnop");

    let mut long = run(RegisterValue::blockwise("one\ntwo\nthree"), 2, 1);
    assert_eq!(long.owned_text(), "onecd\ntwogh\nthreeijkl\nmnop");
    assert!(long.undo());
    assert!(!long.undo());

    let counted = run(RegisterValue::blockwise("one\ntwo\nthree"), 2, 2);
    assert_eq!(
        counted.owned_text(),
        "oneonecd\ntwotwogh\nthreethreeijkl\nmnop"
    );
}

#[test]
fn visual_block_multiline_characterwise_and_linewise_puts_match_vim() {
    let mut document = Document::new("abcd\nefgh\nijkl\nmnop");
    let mut commands = CommandInterpreter::new();
    commands
        .registers
        .yank(Some('a'), RegisterValue::characterwise("X\nY"));
    let snapshot = layout_snapshot(&document, 500.0);
    let mut context =
        LayoutCommandContext::new(&snapshot, true, Viewport::new(0.0, 500.0).unwrap());
    for key in [
        Key::Ctrl('v'),
        Key::Char('l'),
        Key::Char('j'),
        Key::Char('"'),
        Key::Char('a'),
        Key::Char('p'),
    ] {
        layout_key(&mut commands, &mut document, &mut context, key);
    }
    assert_eq!(document.owned_text(), "X\nYcd\ngh\nijkl\nmnop");
    assert_eq!(commands.register('"').unwrap().text, "ab\nef");
    assert_eq!(commands.cursor(), 0);
    assert!(document.undo());

    for (put, expected) in [
        ('p', "cd\ngh\nXX\nYY\nijkl\nmnop"),
        ('P', "XX\nYY\ncd\ngh\nijkl\nmnop"),
    ] {
        let mut document = Document::new("abcd\nefgh\nijkl\nmnop");
        let mut commands = CommandInterpreter::new();
        commands
            .registers
            .yank(Some('a'), RegisterValue::linewise("XX\nYY\n"));
        commands
            .registers
            .yank(Some('b'), RegisterValue::characterwise("keep"));
        let snapshot = layout_snapshot(&document, 500.0);
        let mut context =
            LayoutCommandContext::new(&snapshot, true, Viewport::new(0.0, 500.0).unwrap());
        for key in [
            Key::Ctrl('v'),
            Key::Char('l'),
            Key::Char('j'),
            Key::Char('"'),
            Key::Char('a'),
            Key::Char(put),
        ] {
            layout_key(&mut commands, &mut document, &mut context, key);
        }
        assert_eq!(document.owned_text(), expected, "Visual Block {put}");
        assert_eq!(commands.cursor(), if put == 'P' { 0 } else { 6 });
        if put == 'P' {
            assert_eq!(commands.register('"').unwrap().text, "keep");
        } else {
            assert_eq!(commands.register('"').unwrap().text, "ab\nef");
        }
        assert!(document.undo());
        assert!(!document.undo());
    }
}

#[test]
fn visual_block_characterwise_literal_lf_stays_literal_in_forced_mac() {
    let mut document = Document::from_bytes_with_file_format(
        b"ab\rcd\nz".to_vec(),
        Encoding::Utf8,
        Format::PlainText,
        FileFormat::Mac,
    )
    .unwrap();
    let mut commands = CommandInterpreter::new();
    let literal = RegisterValue::try_new("X\nY", RegisterKind::Characterwise, Vec::new()).unwrap();
    commands.registers.yank(Some('a'), literal);
    let snapshot = layout_snapshot(&document, 500.0);
    let mut context =
        LayoutCommandContext::new(&snapshot, true, Viewport::new(0.0, 500.0).unwrap());
    for key in [
        Key::Ctrl('v'),
        Key::Char('j'),
        Key::Char('"'),
        Key::Char('a'),
        Key::Char('p'),
    ] {
        layout_key(&mut commands, &mut document, &mut context, key);
    }
    assert_eq!(document.owned_text(), "X\nYb\nX\nYd\nz");
    assert_eq!(document.source_bytes(), b"X\nYb\rX\nYd\nz");
    assert_eq!(document.line_count(), 2);
}

#[test]
fn normal_block_put_uses_layout_for_p_upper_p_follow_count_and_dot() {
    for (command, expected, cursor) in [
        ('p', "abcXYd\nefgZZh\nijkl\nmnop", 3),
        ('P', "abXYcd\nefZZgh\nijkl\nmnop", 2),
    ] {
        let mut document = Document::new("abcd\nefgh\nijkl\nmnop");
        let mut commands = CommandInterpreter::new();
        commands
            .registers
            .yank(Some('a'), RegisterValue::blockwise("XY\nZZ"));
        assert!(commands.set_cursor(&document, 2));
        let snapshot = layout_snapshot(&document, 500.0);
        let mut context =
            LayoutCommandContext::new(&snapshot, true, Viewport::new(0.0, 500.0).unwrap());
        for key in [Key::Char('"'), Key::Char('a'), Key::Char(command)] {
            layout_key(&mut commands, &mut document, &mut context, key);
        }
        assert_eq!(document.owned_text(), expected, "{command}");
        assert_eq!(commands.cursor(), cursor, "{command}");
        assert!(document.undo());
        assert!(!document.undo());
    }

    let mut document = Document::new("abcd\nefgh\nijkl\nmnop");
    let mut commands = CommandInterpreter::new();
    commands
        .registers
        .yank(Some('a'), RegisterValue::blockwise("X\nY"));
    let snapshot = layout_snapshot(&document, 500.0);
    let mut context =
        LayoutCommandContext::new(&snapshot, true, Viewport::new(0.0, 500.0).unwrap());
    for key in [Key::Char('"'), Key::Char('a'), Key::Char('P')] {
        layout_key(&mut commands, &mut document, &mut context, key);
    }
    assert_eq!(document.owned_text(), "Xabcd\nYefgh\nijkl\nmnop");

    assert!(commands.set_cursor(&document, document.line_start(2).unwrap()));
    let snapshot = layout_snapshot(&document, 500.0);
    let mut context =
        LayoutCommandContext::new(&snapshot, true, Viewport::new(0.0, 500.0).unwrap());
    layout_key(&mut commands, &mut document, &mut context, Key::Char('2'));
    layout_key(&mut commands, &mut document, &mut context, Key::Char('.'));
    assert_eq!(document.owned_text(), "Xabcd\nYefgh\nXXijkl\nYYmnop");
    assert!(document.undo());
    assert_eq!(document.owned_text(), "Xabcd\nYefgh\nijkl\nmnop");
    assert!(document.undo());
    assert_eq!(document.owned_text(), "abcd\nefgh\nijkl\nmnop");

    for (put, expected, cursor) in [
        ('p', "abcXYd\nefgZZh\nijkl", 12),
        ('P', "abXYcd\nefZZgh\nijkl", 11),
    ] {
        let mut document = Document::new("abcd\nefgh\nijkl");
        let mut commands = CommandInterpreter::new();
        commands
            .registers
            .yank(Some('a'), RegisterValue::blockwise("XY\nZZ"));
        assert!(commands.set_cursor(&document, 2));
        let snapshot = layout_snapshot(&document, 500.0);
        let mut context =
            LayoutCommandContext::new(&snapshot, true, Viewport::new(0.0, 500.0).unwrap());
        for key in [
            Key::Char('"'),
            Key::Char('a'),
            Key::Char('g'),
            Key::Char(put),
        ] {
            layout_key(&mut commands, &mut document, &mut context, key);
        }
        assert_eq!(document.owned_text(), expected, "g{put}");
        assert_eq!(commands.cursor(), cursor, "g{put} follows the final row");
    }
}

#[test]
fn normal_block_put_hit_tests_ligature_bidi_and_emoji_rows() {
    let mut document = Document::new("fix\nאבג\n😀z");
    let mut commands = CommandInterpreter::new();
    commands
        .registers
        .yank(Some('a'), RegisterValue::blockwise("X\nY\nZ"));
    let snapshot = layout_snapshot(&document, 500.0);
    let current = commands.current_visual_position(&snapshot).unwrap();
    let (row, first, x) = normal_block_insertion_origin(&snapshot, current, false).unwrap();
    assert_eq!(
        first, 2,
        "p advances past the indivisible fi shaping cluster"
    );
    let second = nearest_layout_caret_offset(&snapshot.rows[row + 1], x).unwrap();
    let third = nearest_layout_caret_offset(&snapshot.rows[row + 2], x).unwrap();
    for boundary in [first, second, third] {
        assert!(is_grapheme_boundary(&document.owned_text(), boundary));
    }
    let mut expected = document.owned_text();
    for (at, value) in [(third, "Z"), (second, "Y"), (first, "X")] {
        expected.insert_str(at, value);
    }
    let mut context =
        LayoutCommandContext::new(&snapshot, true, Viewport::new(0.0, 500.0).unwrap());
    for key in [Key::Char('"'), Key::Char('a'), Key::Char('p')] {
        layout_key(&mut commands, &mut document, &mut context, key);
    }
    assert_eq!(document.owned_text(), expected);
}

#[test]
fn failed_normal_block_put_is_atomic_for_document_cursor_and_registers() {
    let mut document =
        Document::from_bytes(b"ab\ncd".to_vec(), Encoding::Latin1, Format::PlainText).unwrap();
    let mut commands = CommandInterpreter::new();
    commands
        .registers
        .yank(Some('a'), RegisterValue::blockwise("\u{e9}\n😀"));
    let before_register = commands.register('"').cloned();
    let before_revision = document.revision();
    let snapshot = layout_snapshot(&document, 500.0);
    let mut context =
        LayoutCommandContext::new(&snapshot, true, Viewport::new(0.0, 500.0).unwrap());
    layout_key(&mut commands, &mut document, &mut context, Key::Char('"'));
    layout_key(&mut commands, &mut document, &mut context, Key::Char('a'));
    let result = commands.handle_with_layout(&mut document, InputEvent::key('p'), &mut context);
    assert!(matches!(
        result,
        Err(DocumentError::UnrepresentableCharacter {
            encoding: Encoding::Latin1,
            ..
        })
    ));
    assert_eq!(document.source_bytes(), b"ab\ncd");
    assert_eq!(document.revision(), before_revision);
    assert_eq!(commands.cursor(), 0);
    assert_eq!(commands.register('"'), before_register.as_ref());
    assert!(!document.undo());
}
