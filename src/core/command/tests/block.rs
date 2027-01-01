use super::*;

#[test]
fn unsupported_block_keys_consume_prefixes_without_moving_the_selection() {
    let mut document = Document::new("one two\nthree four");
    let mut commands = CommandInterpreter::new();
    let snapshot = layout_snapshot(&document, 500.0);
    let mut context =
        LayoutCommandContext::new(&snapshot, true, Viewport::new(0.0, 500.0).unwrap());
    for key in [Key::Ctrl('v'), Key::Char('j')] {
        layout_key(&mut commands, &mut document, &mut context, key);
    }
    let selection = commands.visual_block.clone();
    let cursor = commands.cursor();
    for (prefix, key) in [
        (None, Key::Char('Q')),
        (Some('g'), Key::Char('Z')),
        (Some('f'), Key::Enter),
        (Some('\''), Key::Enter),
    ] {
        if let Some(prefix) = prefix {
            let output = layout_key(
                &mut commands,
                &mut document,
                &mut context,
                Key::Char(prefix),
            );
            assert_eq!(output.status, CommandStatus::Pending);
        }
        let output = layout_key(&mut commands, &mut document, &mut context, key);
        assert!(
            matches!(output.status, CommandStatus::Unsupported(_)),
            "{prefix:?} {key:?}"
        );
        assert!(!commands.command_input_pending());
        assert_eq!(commands.visual_block, selection);
        assert_eq!(commands.cursor(), cursor);
    }
    layout_key(&mut commands, &mut document, &mut context, Key::Char('w'));
    assert_eq!(commands.cursor(), 14);
    assert_eq!(commands.mode(), Mode::VisualBlock);
}

#[test]
fn visual_block_register_failures_preserve_selection_and_memory() {
    for (suffix, expected_read) in [("+p", true), ("%d", false)] {
        let mut document = Document::new("ab\ncd");
        let mut commands = CommandInterpreter::new();
        let previous = VisualMemory {
            exclusive: false,
            mode: Mode::VisualLine,
            anchor: 0,
            active: 3,
            to_line_end: false,
            block: None,
        };
        commands.last_visual = Some(previous);
        let snapshot = layout_snapshot(&document, 500.0);
        let mut context =
            LayoutCommandContext::new(&snapshot, true, Viewport::new(0.0, 500.0).unwrap());
        for key in [Key::Ctrl('v'), Key::Char('l'), Key::Char('j')] {
            layout_key(&mut commands, &mut document, &mut context, key);
        }
        let selection = commands.visual_block.clone();
        let cursor = commands.cursor();
        let revision = document.revision();

        layout_key(&mut commands, &mut document, &mut context, Key::Char('"'));
        let output = layout_key(
            &mut commands,
            &mut document,
            &mut context,
            Key::Char(suffix.chars().next().unwrap()),
        );
        assert_eq!(output.status, CommandStatus::Pending);
        let output = layout_key(
            &mut commands,
            &mut document,
            &mut context,
            Key::Char(suffix.chars().nth(1).unwrap()),
        );
        if expected_read {
            assert!(matches!(
                output.status,
                CommandStatus::RegisterReadError(RegisterReadError::ClipboardUnavailable(_))
            ));
        } else {
            assert_eq!(
                output.status,
                CommandStatus::RegisterWriteError(RegisterWriteError::ReadOnly('%'))
            );
        }
        assert_eq!(commands.mode(), Mode::VisualBlock);
        assert_eq!(commands.visual_block, selection);
        assert_eq!(commands.cursor(), cursor);
        assert_eq!(commands.last_visual, Some(previous));
        assert_eq!(commands.requested_register, None);
        assert_eq!(document.revision(), revision);

        commands
            .registers
            .yank(Some('a'), RegisterValue::characterwise("X"));
        for key in [Key::Char('"'), Key::Char('a'), Key::Char('y')] {
            layout_key(&mut commands, &mut document, &mut context, key);
        }
        assert_eq!(commands.mode(), Mode::Normal);
        assert_eq!(document.revision(), revision);
        assert_eq!(
            commands.register('a').unwrap().kind,
            RegisterKind::Blockwise
        );
    }
}

#[test]
fn counted_ctrl_d_u_preserve_a_visual_block_across_wrapped_rows() {
    let mut document = Document::new(
        "one two three four five six seven eight nine ten eleven twelve thirteen fourteen",
    );
    let snapshot = layout_snapshot(&document, 45.0);
    assert!(snapshot.rows.len() >= 7);
    let row_height = snapshot.rows[0].height();
    let initial_viewport = Viewport::new(0.0, row_height * 4.0).unwrap();
    let mut context = LayoutCommandContext::new(&snapshot, true, initial_viewport);
    let mut commands = CommandInterpreter::new();
    let origin = commands.current_visual_position(&snapshot).unwrap();
    let expected = gj(&snapshot, origin, 2, None).unwrap().position;

    layout_key(&mut commands, &mut document, &mut context, Key::Ctrl('v'));
    layout_key(&mut commands, &mut document, &mut context, Key::Char('2'));
    layout_key(&mut commands, &mut document, &mut context, Key::Ctrl('d'));
    assert_eq!(commands.mode(), Mode::VisualBlock);
    assert_eq!(
        commands.current_visual_position(&snapshot).unwrap(),
        expected
    );
    assert!((context.viewport.top - snapshot.rows[2].y).abs() < 0.001);

    layout_key(&mut commands, &mut document, &mut context, Key::Ctrl('u'));
    assert_eq!(commands.mode(), Mode::VisualBlock);
    assert_eq!(commands.current_visual_position(&snapshot).unwrap(), origin);
    assert_eq!(context.viewport, initial_viewport);
}

#[test]
fn control_q_alias_preserves_block_counts_registers_and_atomic_operators() {
    for control in ['q', 'Q', 'v', 'V'] {
        for operator in ['d', 'y', 'r'] {
            let mut document = Document::new("abcd\nefgh\nopqr");
            let mut commands = CommandInterpreter::new();
            let snapshot = layout_snapshot(&document, 500.0);
            let mut context =
                LayoutCommandContext::new(&snapshot, true, Viewport::new(0.0, 500.0).unwrap());
            for input in [
                Key::Char('2'),
                Key::Ctrl(control),
                Key::Char('2'),
                Key::Char('j'),
            ] {
                layout_key(&mut commands, &mut document, &mut context, input);
            }
            assert_eq!(commands.mode(), Mode::VisualBlock);
            for input in [Key::Char('"'), Key::Char('a'), Key::Char(operator)] {
                layout_key(&mut commands, &mut document, &mut context, input);
            }
            if operator == 'r' {
                layout_key(&mut commands, &mut document, &mut context, Key::Char('X'));
                assert_eq!(document.owned_text(), "XXcd\nXXgh\nXXqr");
                assert!(commands.register('a').is_none());
            } else {
                let value = commands.register('a').unwrap();
                assert_eq!(value.kind, RegisterKind::Blockwise);
                assert_eq!(value.text, "ab\nef\nop");
                assert_eq!(
                    document.owned_text(),
                    if operator == 'd' {
                        "cd\ngh\nqr"
                    } else {
                        "abcd\nefgh\nopqr"
                    }
                );
            }
            assert_eq!(commands.mode(), Mode::Normal);
            if operator != 'y' {
                assert!(document.undo());
                assert_eq!(document.owned_text(), "abcd\nefgh\nopqr");
                assert!(document.redo());
                assert!(document.undo());
            }
            assert!(!document.undo());
        }
    }
}

#[test]
fn control_q_requests_layout_and_toggles_from_each_visual_mode() {
    for previous in [None, Some('v'), Some('V')] {
        let mut document = Document::new("a\u{301}b\n\n😀z");
        let mut commands = CommandInterpreter::new();
        if let Some(previous) = previous {
            key(&mut commands, &mut document, Key::Char(previous));
        }
        assert!(commands.requires_layout_for_input(
            &document,
            &InputEvent::Key(Key::Ctrl('q')),
            None
        ));
        let snapshot = layout_snapshot(&document, 500.0);
        let mut context =
            LayoutCommandContext::new(&snapshot, true, Viewport::new(0.0, 500.0).unwrap());
        layout_key(&mut commands, &mut document, &mut context, Key::Ctrl('q'));
        assert_eq!(commands.mode(), Mode::VisualBlock);
        let cancelled = layout_key(&mut commands, &mut document, &mut context, Key::Ctrl('q'));
        assert_eq!(cancelled.status, CommandStatus::Cancelled);
        assert_eq!(commands.mode(), Mode::Normal);
        assert_eq!(document.owned_text(), "a\u{301}b\n\n😀z");
        assert!(!document.undo());
    }
}

#[test]
fn visual_block_delete_and_replace_are_atomic_exact_layout_edits() {
    let mut document = Document::new("abcd\nefgh");
    let mut commands = CommandInterpreter::new();
    let snapshot = layout_snapshot(&document, 500.0);
    let mut context =
        LayoutCommandContext::new(&snapshot, true, Viewport::new(0.0, 500.0).unwrap());

    layout_key(&mut commands, &mut document, &mut context, Key::Ctrl('v'));
    assert_eq!(commands.mode(), Mode::VisualBlock);
    layout_key(&mut commands, &mut document, &mut context, Key::Char('l'));
    layout_key(&mut commands, &mut document, &mut context, Key::Char('j'));
    let deleted = layout_key(&mut commands, &mut document, &mut context, Key::Char('d'));
    assert!(deleted.document_changed);
    assert_eq!(commands.mode(), Mode::Normal);
    assert_eq!(document.owned_text(), "cd\ngh");
    assert_eq!(commands.register('"').unwrap().text, "ab\nef");
    assert_eq!(commands.register('1').unwrap().text, "ab\nef");
    assert_eq!(
        commands.register('1').unwrap().kind,
        RegisterKind::Blockwise
    );
    assert!(commands.register('-').is_none());
    assert!(document.undo(), "the rectangle is one undo transaction");
    assert_eq!(document.owned_text(), "abcd\nefgh");

    let snapshot = layout_snapshot(&document, 500.0);
    let mut context =
        LayoutCommandContext::new(&snapshot, true, Viewport::new(0.0, 500.0).unwrap());
    for key in [
        Key::Ctrl('v'),
        Key::Char('l'),
        Key::Char('j'),
        Key::Char('r'),
    ] {
        layout_key(&mut commands, &mut document, &mut context, key);
    }
    layout_key(&mut commands, &mut document, &mut context, Key::Char('X'));
    assert_eq!(document.owned_text(), "XXcd\nXXgh");
    assert!(document.undo(), "block replacement is one undo transaction");
    assert_eq!(document.owned_text(), "abcd\nefgh");
}

#[test]
fn visual_g_case_operators_share_character_line_and_block_extents() {
    for (prefix, operator, expected) in [
        ("vl", '~', "aBCd\nEfGh\nTail"),
        ("Vj", 'u', "abcd\nefgh\nTail"),
    ] {
        let mut document = Document::new("AbCd\nEfGh\nTail");
        let mut commands = CommandInterpreter::new();
        keys(&mut commands, &mut document, prefix);
        for event_key in [Key::Char('g'), Key::Char(operator)] {
            key(&mut commands, &mut document, event_key);
        }
        assert_eq!(
            document.owned_text(),
            expected,
            "g{operator} after {prefix}"
        );
        assert_eq!(commands.mode(), Mode::Normal);
        assert!(document.undo(), "Visual g-case is one undo unit");
        assert_eq!(document.owned_text(), "AbCd\nEfGh\nTail");
        assert!(!document.undo());
    }

    let mut document = Document::new("Abcd\neFGh");
    let mut commands = CommandInterpreter::new();
    let snapshot = layout_snapshot(&document, 500.0);
    let mut context =
        LayoutCommandContext::new(&snapshot, true, Viewport::new(0.0, 500.0).unwrap());
    for key in [
        Key::Ctrl('v'),
        Key::Char('l'),
        Key::Char('j'),
        Key::Char('g'),
        Key::Char('U'),
    ] {
        layout_key(&mut commands, &mut document, &mut context, key);
    }
    assert_eq!(document.owned_text(), "ABcd\nEFGh");
    assert_eq!(commands.mode(), Mode::Normal);
    assert!(document.undo(), "Visual Block gU is one undo unit");
    assert_eq!(document.owned_text(), "Abcd\neFGh");
    assert!(!document.undo());
}

#[test]
fn visual_block_selection_includes_the_current_and_active_graphemes() {
    let mut document = Document::new("abc");
    let mut commands = CommandInterpreter::new();
    let snapshot = layout_snapshot(&document, 500.0);
    let mut context =
        LayoutCommandContext::new(&snapshot, true, Viewport::new(0.0, 500.0).unwrap());

    layout_key(&mut commands, &mut document, &mut context, Key::Ctrl('v'));
    let deleted = layout_key(&mut commands, &mut document, &mut context, Key::Char('d'));
    assert!(deleted.document_changed);
    assert_eq!(document.owned_text(), "bc");
    assert_eq!(commands.register('"').unwrap().text, "a");
    assert_eq!(commands.register('-').unwrap().text, "a");
    assert_eq!(
        commands.register('-').unwrap().kind,
        RegisterKind::Blockwise
    );
    assert!(commands.register('1').is_none());

    let mut document = Document::new("abc");
    let mut commands = CommandInterpreter::new();
    let snapshot = layout_snapshot(&document, 500.0);
    let mut context =
        LayoutCommandContext::new(&snapshot, true, Viewport::new(0.0, 500.0).unwrap());
    for key in [Key::Ctrl('v'), Key::Char('l'), Key::Char('d')] {
        layout_key(&mut commands, &mut document, &mut context, key);
    }
    assert_eq!(document.owned_text(), "c");
    assert_eq!(commands.register('"').unwrap().text, "ab");
}

#[test]
fn visual_block_single_cell_edges_cover_yank_change_paste_insert_and_append() {
    let mut document = Document::new("abc");
    let mut commands = CommandInterpreter::new();
    let snapshot = layout_snapshot(&document, 500.0);
    let mut context =
        LayoutCommandContext::new(&snapshot, true, Viewport::new(0.0, 500.0).unwrap());
    for key in [Key::Ctrl('v'), Key::Char('y')] {
        layout_key(&mut commands, &mut document, &mut context, key);
    }
    assert_eq!(document.owned_text(), "abc");
    assert_eq!(commands.register('"').unwrap().text, "a");

    let mut document = Document::new("abc");
    let mut commands = CommandInterpreter::new();
    let snapshot = layout_snapshot(&document, 500.0);
    let mut context =
        LayoutCommandContext::new(&snapshot, true, Viewport::new(0.0, 500.0).unwrap());
    for key in [Key::Ctrl('v'), Key::Char('c')] {
        layout_key(&mut commands, &mut document, &mut context, key);
    }
    commands
        .handle(&mut document, InputEvent::Text("X".into()))
        .unwrap();
    key(&mut commands, &mut document, Key::Escape);
    assert_eq!(document.owned_text(), "Xbc");

    let mut document = Document::new("abc");
    let mut commands = CommandInterpreter::new();
    commands
        .registers
        .yank(Some('a'), RegisterValue::characterwise("X"));
    let snapshot = layout_snapshot(&document, 500.0);
    let mut context =
        LayoutCommandContext::new(&snapshot, true, Viewport::new(0.0, 500.0).unwrap());
    for key in [
        Key::Ctrl('v'),
        Key::Char('"'),
        Key::Char('a'),
        Key::Char('p'),
    ] {
        layout_key(&mut commands, &mut document, &mut context, key);
    }
    assert_eq!(document.owned_text(), "Xbc");

    let mut document = Document::new("abc");
    let mut commands = CommandInterpreter::new();
    let snapshot = layout_snapshot(&document, 500.0);
    let mut context =
        LayoutCommandContext::new(&snapshot, true, Viewport::new(0.0, 500.0).unwrap());
    for key in [Key::Ctrl('v'), Key::Char('I')] {
        layout_key(&mut commands, &mut document, &mut context, key);
    }
    commands
        .handle(&mut document, InputEvent::Text("X".into()))
        .unwrap();
    key(&mut commands, &mut document, Key::Escape);
    assert_eq!(document.owned_text(), "Xabc");

    let mut document = Document::new("abc");
    let mut commands = CommandInterpreter::new();
    let snapshot = layout_snapshot(&document, 500.0);
    let mut context =
        LayoutCommandContext::new(&snapshot, true, Viewport::new(0.0, 500.0).unwrap());
    for key in [Key::Ctrl('v'), Key::Char('A')] {
        layout_key(&mut commands, &mut document, &mut context, key);
    }
    commands
        .handle(&mut document, InputEvent::Text("X".into()))
        .unwrap();
    key(&mut commands, &mut document, Key::Escape);
    assert_eq!(document.owned_text(), "aXbc");
}

#[test]
fn successful_noop_visual_block_commands_replace_a_stale_dot_recipe() {
    let mut document = Document::new("abcd\nefgh");
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut document, "x");
    assert!(document.undo());
    layout_keys(
        &mut commands,
        &mut document,
        500.0,
        &[Key::Ctrl('v'), Key::Char('r'), Key::Char('a')],
    );
    assert_eq!(document.owned_text(), "abcd\nefgh");
    assert!(commands.set_cursor(&document, document.owned_text().find("efgh").unwrap()));
    layout_keys(&mut commands, &mut document, 500.0, &[Key::Char('.')]);
    assert_eq!(
        document.owned_text(),
        "abcd\nafgh",
        "a successful same-character r replaces the older x recipe"
    );

    let mut document = Document::new("abcd\nefgh");
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut document, "x");
    assert!(document.undo());
    layout_keys(
        &mut commands,
        &mut document,
        500.0,
        &[Key::Ctrl('v'), Key::Char('I')],
    );
    key(&mut commands, &mut document, Key::Escape);
    assert!(commands.set_cursor(&document, document.owned_text().find("efgh").unwrap()));
    layout_keys(&mut commands, &mut document, 500.0, &[Key::Char('.')]);
    assert_eq!(
        document.owned_text(),
        "abcd\nefgh",
        "an empty block Insert publishes an explicit no-op"
    );

    let mut document = Document::new("abcd\nefgh");
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut document, "x");
    assert!(document.undo());
    commands
        .registers
        .yank(Some('a'), RegisterValue::characterwise("a"));
    layout_keys(
        &mut commands,
        &mut document,
        500.0,
        &[
            Key::Ctrl('v'),
            Key::Char('"'),
            Key::Char('a'),
            Key::Char('p'),
        ],
    );
    assert!(commands.set_cursor(&document, document.owned_text().find("efgh").unwrap()));
    layout_keys(&mut commands, &mut document, 500.0, &[Key::Char('.')]);
    assert_eq!(
        document.owned_text(),
        "abcd\nfgh",
        "a byte-identical block put still records its block-delete repeat"
    );
}

#[test]
fn visual_block_replace_is_per_grapheme_and_noop_aware() {
    let mut document = Document::new("a\u{301}b\na\u{301}b");
    let mut commands = CommandInterpreter::new();
    let snapshot = layout_snapshot(&document, 500.0);
    let mut context =
        LayoutCommandContext::new(&snapshot, true, Viewport::new(0.0, 500.0).unwrap());
    for key in [
        Key::Ctrl('v'),
        Key::Char('l'),
        Key::Char('j'),
        Key::Char('r'),
    ] {
        layout_key(&mut commands, &mut document, &mut context, key);
    }
    let replaced = layout_key(&mut commands, &mut document, &mut context, Key::Char('X'));
    assert!(replaced.document_changed);
    assert_eq!(document.owned_text(), "XX\nXX");
    assert!(document.undo(), "all per-grapheme replacements are atomic");
    assert!(!document.undo());

    let mut document = Document::new("aa\naa");
    let before_revision = document.revision();
    let mut commands = CommandInterpreter::new();
    let snapshot = layout_snapshot(&document, 500.0);
    let mut context =
        LayoutCommandContext::new(&snapshot, true, Viewport::new(0.0, 500.0).unwrap());
    for key in [
        Key::Ctrl('v'),
        Key::Char('l'),
        Key::Char('j'),
        Key::Char('r'),
    ] {
        layout_key(&mut commands, &mut document, &mut context, key);
    }
    let noop = layout_key(&mut commands, &mut document, &mut context, Key::Char('a'));
    assert!(!noop.document_changed);
    assert_eq!(document.revision(), before_revision);
    assert_eq!(document.owned_text(), "aa\naa");
    assert!(!document.undo());
}

#[test]
fn visual_block_uppercase_o_moves_the_active_horizontal_corner() {
    let mut document = Document::new("abcd\nefgh");
    let mut commands = CommandInterpreter::new();
    let snapshot = layout_snapshot(&document, 500.0);
    let mut context =
        LayoutCommandContext::new(&snapshot, true, Viewport::new(0.0, 500.0).unwrap());
    for key in [Key::Ctrl('v'), Key::Char('l'), Key::Char('j')] {
        layout_key(&mut commands, &mut document, &mut context, key);
    }
    let before = commands.resolved_visual_block(&document, &context).unwrap();
    let old_active = commands.visual_block().unwrap().active;

    let switched = layout_key(&mut commands, &mut document, &mut context, Key::Char('O'));
    let after = commands.resolved_visual_block(&document, &context).unwrap();
    assert!(switched.cursor_moved);
    assert_ne!(commands.visual_block().unwrap().active, old_active);
    assert_eq!(commands.cursor(), 5, "the active corner moved from f to e");
    assert_eq!(after.anchor_row, before.anchor_row);
    assert_eq!(after.active_row, before.active_row);
    assert_eq!(after.range_set, before.range_set);

    layout_key(&mut commands, &mut document, &mut context, Key::Char('l'));
    let contracted = commands.resolved_visual_block(&document, &context).unwrap();
    assert_eq!(contracted.rows[0].ranges, vec![1..2]);
    assert_eq!(contracted.rows[1].ranges, vec![6..7]);
}

#[test]
fn visual_block_replace_skips_rows_shorter_than_the_rectangle() {
    let mut document = Document::new("abcd\nx\nwxyz");
    let mut commands = CommandInterpreter::new();
    assert!(commands.set_cursor(&document, 2));
    let snapshot = layout_snapshot(&document, 500.0);
    let mut context =
        LayoutCommandContext::new(&snapshot, true, Viewport::new(0.0, 500.0).unwrap());
    for key in [
        Key::Ctrl('v'),
        Key::Char('l'),
        Key::Char('2'),
        Key::Char('j'),
        Key::Char('r'),
        Key::Char('Q'),
    ] {
        layout_key(&mut commands, &mut document, &mut context, key);
    }
    assert_eq!(document.owned_text(), "abQQ\nx\nwxQQ");
    assert!(document.undo());
    assert!(!document.undo());
}

#[test]
fn saturated_visual_block_counts_report_errors_without_mutation() {
    let mut document = Document::new("ab\ncd");
    let original = document.owned_text();
    let mut commands = CommandInterpreter::new();
    let snapshot = layout_snapshot(&document, 500.0);
    let mut context =
        LayoutCommandContext::new(&snapshot, true, Viewport::new(0.0, 500.0).unwrap());
    layout_key(&mut commands, &mut document, &mut context, Key::Ctrl('v'));
    for _ in 0..128 {
        layout_key(&mut commands, &mut document, &mut context, Key::Char('9'));
    }
    let output = layout_key(&mut commands, &mut document, &mut context, Key::Char('I'));
    assert_eq!(
        output.status,
        CommandStatus::CountError(CountError::Overflow)
    );
    assert_eq!(document.owned_text(), original);
    assert_eq!(commands.mode(), Mode::VisualBlock);
    assert_eq!(commands.visual_block_insert_payload(), None);
    assert!(!document.undo());

    let mut document = Document::new("ab\ncd");
    let mut commands = CommandInterpreter::new();
    commands
        .registers
        .yank(Some('a'), RegisterValue::characterwise("XX"));
    let snapshot = layout_snapshot(&document, 500.0);
    let mut context =
        LayoutCommandContext::new(&snapshot, true, Viewport::new(0.0, 500.0).unwrap());
    for key in [Key::Ctrl('v'), Key::Char('"'), Key::Char('a')] {
        layout_key(&mut commands, &mut document, &mut context, key);
    }
    for _ in 0..128 {
        layout_key(&mut commands, &mut document, &mut context, Key::Char('9'));
    }
    let output = layout_key(&mut commands, &mut document, &mut context, Key::Char('p'));
    assert_eq!(
        output.status,
        CommandStatus::CountError(CountError::Overflow)
    );
    assert_eq!(document.owned_text(), "ab\ncd");
    assert_eq!(commands.mode(), Mode::VisualBlock);
    assert!(!document.undo());

    let mut document = Document::new("ab");
    let mut commands = CommandInterpreter::new();
    let snapshot = layout_snapshot(&document, 500.0);
    let mut context =
        LayoutCommandContext::new(&snapshot, true, Viewport::new(0.0, 500.0).unwrap());
    layout_key(&mut commands, &mut document, &mut context, Key::Ctrl('v'));
    for _ in 0..128 {
        layout_key(&mut commands, &mut document, &mut context, Key::Char('9'));
    }
    let output = layout_key(&mut commands, &mut document, &mut context, Key::Char('r'));
    assert_eq!(
        output.status,
        CommandStatus::CountError(CountError::Overflow)
    );
    assert_eq!(document.owned_text(), "ab");
    assert_eq!(commands.mode(), Mode::VisualBlock);
    // The failed replacement retired its pending key. X now performs its
    // ordinary Visual Block deletion instead of becoming replacement text.
    let output = layout_key(&mut commands, &mut document, &mut context, Key::Char('X'));
    assert!(output.document_changed);
    assert_eq!(document.owned_text(), "b");
    assert_eq!(commands.mode(), Mode::Normal);
    assert!(document.undo());
    assert_eq!(document.owned_text(), "ab");
}

#[test]
fn visual_block_replace_is_register_pure_and_counted_change_inserts_once() {
    let mut document = Document::new("abcd\nefgh");
    let mut commands = CommandInterpreter::new();
    commands
        .registers
        .yank(None, RegisterValue::characterwise("seed"));
    commands
        .registers
        .set_last_insert(RegisterValue::characterwise("inserted"));
    let before = ['"', '0', '1', '-', 'a', '.'].map(|name| commands.register(name).cloned());
    let snapshot = layout_snapshot(&document, 500.0);
    let mut context =
        LayoutCommandContext::new(&snapshot, true, Viewport::new(0.0, 500.0).unwrap());
    for input in [
        Key::Ctrl('v'),
        Key::Char('l'),
        Key::Char('j'),
        Key::Char('"'),
        Key::Char('%'),
        Key::Char('r'),
        Key::Char('X'),
    ] {
        layout_key(&mut commands, &mut document, &mut context, input);
    }
    assert_eq!(document.owned_text(), "XXcd\nXXgh");
    let after = ['"', '0', '1', '-', 'a', '.'].map(|name| commands.register(name).cloned());
    assert_eq!(after, before);
    assert!(document.undo());
    assert_eq!(document.owned_text(), "abcd\nefgh");
    assert!(!document.undo());

    let snapshot = layout_snapshot(&document, 500.0);
    let mut context =
        LayoutCommandContext::new(&snapshot, true, Viewport::new(0.0, 500.0).unwrap());
    for input in [
        Key::Ctrl('v'),
        Key::Char('l'),
        Key::Char('j'),
        Key::Char('3'),
        Key::Char('c'),
    ] {
        layout_key(&mut commands, &mut document, &mut context, input);
    }
    commands
        .handle(&mut document, InputEvent::text("X"))
        .unwrap();
    key(&mut commands, &mut document, Key::Escape);
    assert_eq!(document.owned_text(), "Xcd\nXgh");
    assert_eq!(commands.register('"').unwrap().text, "ab\nef");
    assert_eq!(commands.register('.').unwrap().text, "X");
    assert!(document.undo());
    assert_eq!(document.owned_text(), "abcd\nefgh");
}

#[test]
fn normalized_tab_replaces_a_visual_block_without_register_effects() {
    let mut document = Document::new("abcd\nefgh");
    let mut commands = CommandInterpreter::new();
    commands
        .registers
        .yank(Some('a'), RegisterValue::characterwise("KEEP"));
    let snapshot = layout_snapshot(&document, 500.0);
    let mut context =
        LayoutCommandContext::new(&snapshot, true, Viewport::new(0.0, 500.0).unwrap());
    for key in [
        Key::Ctrl('v'),
        Key::Char('l'),
        Key::Char('j'),
        Key::Char('r'),
        Key::Tab,
    ] {
        layout_key(&mut commands, &mut document, &mut context, key);
    }
    assert_eq!(document.owned_text(), "\t\tcd\n\t\tgh");
    assert_eq!(commands.register('a').unwrap().text, "KEEP");
    assert!(document.undo());
    assert_eq!(document.owned_text(), "abcd\nefgh");
}

#[test]
fn normalized_enter_visual_block_splits_each_nonempty_row_once_and_dots() {
    let mut document = Document::new("abc\nDEF\nghi\nJKL");
    let mut commands = CommandInterpreter::new();
    commands
        .registers
        .yank(Some('a'), RegisterValue::characterwise("KEEP"));
    commands
        .registers
        .set_last_insert(RegisterValue::characterwise("seed"));
    let registers = ['"', '0', '1', '-', 'a', '.'].map(|name| commands.register(name).cloned());
    let snapshot = layout_snapshot(&document, 500.0);
    let mut context =
        LayoutCommandContext::new(&snapshot, true, Viewport::new(0.0, 500.0).unwrap());
    for input in [
        Key::Ctrl('v'),
        Key::Char('l'),
        Key::Char('j'),
        Key::Char('r'),
        Key::Enter,
    ] {
        layout_key(&mut commands, &mut document, &mut context, input);
    }
    assert_eq!(document.owned_text(), "\nc\n\nF\nghi\nJKL");
    assert_eq!(document.line_count(), 6);
    assert_eq!(
        commands.cursor(),
        0,
        "Vim leaves the cursor on the first split row"
    );
    assert_eq!(
        ['"', '0', '1', '-', 'a', '.'].map(|name| commands.register(name).cloned()),
        registers,
        "Visual Block r is register-pure"
    );

    assert!(commands.set_cursor(&document, document.owned_text().find("ghi").unwrap()));
    let snapshot = layout_snapshot(&document, 500.0);
    let mut context =
        LayoutCommandContext::new(&snapshot, true, Viewport::new(0.0, 500.0).unwrap());
    layout_key(&mut commands, &mut document, &mut context, Key::Char('.'));
    assert_eq!(document.owned_text(), "\nc\n\nF\n\ni\n\nL");
    assert_eq!(document.line_count(), 8);
    assert!(document.undo(), "block dot is one undo unit");
    assert_eq!(document.owned_text(), "\nc\n\nF\nghi\nJKL");
    assert!(document.undo(), "block replacement is one undo unit");
    assert_eq!(document.owned_text(), "abc\nDEF\nghi\nJKL");
    assert!(!document.undo());
}

#[test]
fn normalized_enter_visual_block_skips_short_and_empty_rows() {
    let mut document = Document::new("abcd\nx\n\nwxyz");
    let mut commands = CommandInterpreter::new();
    assert!(commands.set_cursor(&document, 2));
    let snapshot = layout_snapshot(&document, 500.0);
    let mut context =
        LayoutCommandContext::new(&snapshot, true, Viewport::new(0.0, 500.0).unwrap());
    for input in [
        Key::Ctrl('v'),
        Key::Char('l'),
        Key::Char('3'),
        Key::Char('j'),
        Key::Char('r'),
        Key::Enter,
    ] {
        layout_key(&mut commands, &mut document, &mut context, input);
    }
    assert_eq!(document.owned_text(), "ab\n\nx\n\nwx\n");
    assert_eq!(document.line_count(), 6);
    assert!(document.undo());
    assert_eq!(document.owned_text(), "abcd\nx\n\nwxyz");
    assert!(!document.undo());
}

#[test]
fn normalized_enter_visual_block_uses_source_file_format() {
    for format in [Format::PlainText, Format::Markdown] {
        for (file_format, source, expected) in [
            (
                FileFormat::Unix,
                b"ab\ncd".as_slice(),
                b"\nb\n\nd".as_slice(),
            ),
            (
                FileFormat::Dos,
                b"ab\r\ncd".as_slice(),
                b"\r\nb\r\n\r\nd".as_slice(),
            ),
            (
                FileFormat::Mac,
                b"ab\rcd".as_slice(),
                b"\rb\r\rd".as_slice(),
            ),
        ] {
            let source = if format == Format::Markdown {
                String::from_utf8(source.to_vec())
                    .unwrap()
                    .replace(file_format.spelling(), &file_format.spelling().repeat(2))
                    .into_bytes()
            } else {
                source.to_vec()
            };
            let expected = if format == Format::Markdown {
                String::from_utf8(expected.to_vec())
                    .unwrap()
                    .replace(file_format.spelling(), &file_format.spelling().repeat(2))
                    .into_bytes()
            } else {
                expected.to_vec()
            };
            let mut document = Document::from_bytes_with_file_format(
                source.clone(),
                Encoding::Utf8,
                format,
                file_format,
            )
            .unwrap();
            let mut commands = CommandInterpreter::new();
            let snapshot = layout_snapshot(&document, 500.0);
            let mut context =
                LayoutCommandContext::new(&snapshot, true, Viewport::new(0.0, 500.0).unwrap());
            for input in [Key::Ctrl('v'), Key::Char('j'), Key::Char('r'), Key::Enter] {
                layout_key(&mut commands, &mut document, &mut context, input);
            }
            assert_eq!(document.owned_text(), "\nb\n\nd");
            assert_eq!(
                document.source_bytes(),
                expected,
                "{format:?}/{file_format:?}"
            );
            assert!(document.undo());
            assert_eq!(document.source_bytes(), source);
        }
    }
}

#[test]
fn visual_block_text_lf_stays_literal_through_dot_in_forced_mac() {
    let mut document = Document::from_bytes_with_file_format(
        b"ab\rcd\ref".to_vec(),
        Encoding::Utf8,
        Format::PlainText,
        FileFormat::Mac,
    )
    .unwrap();
    let mut commands = CommandInterpreter::new();
    let snapshot = layout_snapshot(&document, 500.0);
    let mut context =
        LayoutCommandContext::new(&snapshot, true, Viewport::new(0.0, 500.0).unwrap());
    for input in [Key::Ctrl('v'), Key::Char('j'), Key::Char('r')] {
        layout_key(&mut commands, &mut document, &mut context, input);
    }
    commands
        .handle_with_layout(&mut document, InputEvent::Text("\n".into()), &mut context)
        .unwrap();
    assert_eq!(document.source_bytes(), b"\nb\r\nd\ref");
    assert_eq!(document.line_count(), 3);
    let Some(RepeatAction::VisualBlock(VisualBlockRepeat {
        action: VisualBlockRepeatAction::Replace { replacement },
        ..
    })) = commands.last_repeat.as_ref()
    else {
        panic!("Visual Block replacement records a repeat recipe")
    };
    assert_eq!(replacement.text, "\n");
    assert!(replacement.hard_break_offsets().is_empty());

    assert!(commands.set_cursor(&document, document.owned_text().find("ef").unwrap()));
    let snapshot = layout_snapshot(&document, 500.0);
    let mut context =
        LayoutCommandContext::new(&snapshot, true, Viewport::new(0.0, 500.0).unwrap());
    layout_key(&mut commands, &mut document, &mut context, Key::Char('.'));
    assert_eq!(document.source_bytes(), b"\nb\r\nd\r\nf");
    assert_eq!(document.line_count(), 3, "dot retained literal LF metadata");
}

#[test]
fn logical_motions_reach_the_same_grapheme_in_normal_and_visual_modes() {
    for (motion, expected) in [
        ("2w", 8),
        ("2fe", 11),
        ("Wge", 2),
        ("g_", 12),
        ("$0", 0),
        ("2G", 14),
        ("Ggg", 0),
    ] {
        for entry in [None, Some(Key::Char('v')), Some(Key::Ctrl('v'))] {
            let mut document = Document::new("one two three\nfour");
            let mut commands = CommandInterpreter::new();
            let input = entry
                .into_iter()
                .chain(motion.chars().map(Key::Char))
                .collect::<Vec<_>>();
            let output = layout_keys(&mut commands, &mut document, 500.0, &input);
            assert_eq!(output.status, CommandStatus::Complete, "{entry:?} {motion}");
            assert_eq!(commands.cursor(), expected, "{entry:?} {motion}");
            if entry == Some(Key::Ctrl('v')) {
                assert_eq!(
                    commands.active_visual_block_endpoint_offsets(),
                    Some((0, expected))
                );
            }
        }
    }
}

#[test]
fn block_count_survives_either_register_prefix_order() {
    for input in ["2\"ap", "\"a2p"] {
        let mut document = Document::new("abcd");
        let mut commands = CommandInterpreter::new();
        commands
            .registers
            .yank(Some('a'), RegisterValue::characterwise("Q"));
        commands
            .registers
            .yank(Some('b'), RegisterValue::characterwise("R"));
        let keys = std::iter::once(Key::Ctrl('v'))
            .chain(input.chars().map(Key::Char))
            .collect::<Vec<_>>();
        let output = layout_keys(&mut commands, &mut document, 500.0, &keys);
        assert_eq!(output.status, CommandStatus::Complete);
        assert_eq!(document.owned_text(), "QQbcd");
    }
}
