use super::*;

#[test]
fn counted_horizontal_commands_keep_large_projection_text_unmaterialized() {
    let mut document = Document::new("x".repeat(100_000));
    let mut commands = CommandInterpreter::new();
    let work = crate::document::WorkMeasurement::start();
    keys(&mut commands, &mut document, "80000l");
    assert_eq!(commands.cursor(), 80_000);
    keys(&mut commands, &mut document, "80000h");
    assert_eq!(commands.cursor(), 0);
    work.assert_no_text_flattening();
}

#[test]
fn counts_and_unicode_motions_use_graphemes() {
    let mut document = Document::new("a\u{301}é日z");
    let mut commands = CommandInterpreter::new();

    keys(&mut commands, &mut document, "2l");
    assert_eq!(commands.cursor(), "a\u{301}é".len());
    assert!(is_grapheme_boundary(
        &document.owned_text(),
        commands.cursor()
    ));

    keys(&mut commands, &mut document, "2h");
    assert_eq!(commands.cursor(), 0);
}

#[test]
fn multiplied_operator_counts_and_doubled_operator_are_linewise() {
    let mut document = Document::new("a\nb\nc\nd\ne");
    let mut commands = CommandInterpreter::new();

    keys(&mut commands, &mut document, "2d2d");
    assert_eq!(document.owned_text(), "e");
    assert_eq!(commands.register('1').unwrap().text, "a\nb\nc\nd\n");
}

#[test]
fn replace_character_count_is_atomic_and_checks_line_end() {
    let mut document = Document::new("aé日\nnext");
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut document, "2rX");
    assert_eq!(document.owned_text(), "XX日\nnext");
    keys(&mut commands, &mut document, "5rQ");
    assert_eq!(document.owned_text(), "XX日\nnext");
}

#[test]
fn absolute_line_motions_honor_explicit_counts() {
    let mut document = Document::new("one\ntwo\nthree");
    let mut commands = CommandInterpreter::new();

    keys(&mut commands, &mut document, "G");
    assert_eq!(commands.cursor(), 8);
    keys(&mut commands, &mut document, "1G");
    assert_eq!(commands.cursor(), 0);
    keys(&mut commands, &mut document, "2gg");
    assert_eq!(commands.cursor(), 4);
}

#[test]
fn percent_matches_nested_pairs_and_count_is_document_percentage() {
    let mut document = Document::new("a(b(c)d)e\nsecond\nthird\nfourth");
    let mut commands = CommandInterpreter::new();

    keys(&mut commands, &mut document, "%");
    assert_eq!(
        &document.owned_text()[commands.cursor()..=commands.cursor()],
        ")"
    );
    keys(&mut commands, &mut document, "%");
    assert_eq!(commands.cursor(), 1);

    keys(&mut commands, &mut document, "50%");
    assert_eq!(commands.cursor(), 10);
}

#[test]
fn jumplist_truncates_newer_branches_deduplicates_lines_and_clamps_counts() {
    let mut document = Document::new("a0\nb1\nc2\nd3\ne4");
    let mut commands = CommandInterpreter::new();

    keys(&mut commands, &mut document, "G2G");
    assert_eq!(commands.jumps, vec![0, 12, 3]);

    keys(&mut commands, &mut document, "2");
    key(&mut commands, &mut document, Key::Ctrl('o'));
    assert_eq!(commands.cursor(), 0);
    key(&mut commands, &mut document, Key::Ctrl('i'));
    assert_eq!(commands.cursor(), 12);

    keys(&mut commands, &mut document, "4G");
    assert_eq!(commands.cursor(), 9);
    assert_eq!(commands.jumps, vec![0, 12, 9]);
    let no_newer = key(&mut commands, &mut document, Key::Ctrl('i'));
    assert!(matches!(no_newer.status, CommandStatus::Error(_)));
    assert_eq!(commands.cursor(), 9);

    keys(&mut commands, &mut document, "99");
    key(&mut commands, &mut document, Key::Ctrl('o'));
    assert_eq!(commands.cursor(), 0);
    let no_older = key(&mut commands, &mut document, Key::Ctrl('o'));
    assert!(matches!(no_older.status, CommandStatus::Error(_)));
    assert_eq!(commands.cursor(), 0);
    keys(&mut commands, &mut document, "99");
    key(&mut commands, &mut document, Key::Ctrl('i'));
    assert_eq!(commands.cursor(), 9);

    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut document, "Ggg4G");
    assert_eq!(commands.jumps, vec![12, 0, 9]);
    let text = document.owned_text();
    let remembered_lines = commands.jumps[..commands.jumps.len() - 1]
        .iter()
        .map(|offset| line_start(&text, *offset))
        .collect::<Vec<_>>();
    assert_eq!(remembered_lines, vec![12, 0]);

    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut document, "G2G");
    key(&mut commands, &mut document, Key::Ctrl('o'));
    assert_eq!(commands.cursor(), 12);
    keys(&mut commands, &mut document, "l");
    assert_eq!(commands.cursor(), 13);
    key(&mut commands, &mut document, Key::Ctrl('o'));
    assert_eq!(commands.cursor(), 0);
    key(&mut commands, &mut document, Key::Ctrl('i'));
    assert_eq!(
        commands.cursor(),
        12,
        "motion during traversal does not rewrite a historical jump"
    );
}

#[test]
fn operator_pending_viewport_motions_honor_counts_and_wrapped_hard_lines() {
    let text = (0..9)
        .map(|index| index.to_string())
        .collect::<Vec<_>>()
        .join("\n");
    let mut document = Document::new(&text);
    let snapshot = layout_snapshot(&document, 500.0);
    let row_height = snapshot.rows[0].height();
    let viewport = Viewport::new(snapshot.rows[2].y, row_height * 5.0).unwrap();
    let mut context = LayoutCommandContext::new(&snapshot, true, viewport);
    let mut commands = CommandInterpreter::new();
    assert!(commands.set_cursor(&document, snapshot.rows[6].text_range.start));
    keys(&mut commands, &mut document, "\"a2y2");
    layout_key(&mut commands, &mut document, &mut context, Key::Char('H'));
    assert_eq!(commands.register('a').unwrap().text, "5\n6\n");
    assert_eq!(
        commands.cursor(),
        snapshot.rows[5].text_range.start,
        "operator and motion counts multiply before H applies its inset"
    );

    let mut document = Document::new(&text);
    let snapshot = layout_snapshot(&document, 500.0);
    let mut context = LayoutCommandContext::new(&snapshot, true, viewport);
    let mut commands = CommandInterpreter::new();
    assert!(commands.set_cursor(&document, snapshot.rows[6].text_range.start));
    keys(&mut commands, &mut document, "9y");
    layout_key(&mut commands, &mut document, &mut context, Key::Char('M'));
    assert_eq!(
        commands.register('0').unwrap().text,
        "4\n5\n6\n",
        "M ignores a count, including an operator count"
    );

    let mut document =
        Document::new("alpha beta gamma delta epsilon zeta eta theta iota kappa\nTAIL\nEND");
    let snapshot = layout_snapshot(&document, 45.0);
    assert!(
        snapshot
            .rows
            .iter()
            .take(3)
            .all(|row| row.hard_line_index == 0),
        "fixture must wrap its first hard line"
    );
    let row_height = snapshot.rows[0].height();
    let mut context = LayoutCommandContext::new(
        &snapshot,
        true,
        Viewport::new(0.0, row_height * 4.0).unwrap(),
    );
    let mut commands = CommandInterpreter::new();
    assert!(commands.set_cursor(&document, snapshot.rows[2].text_range.start));
    key(&mut commands, &mut document, Key::Char('d'));
    layout_key(&mut commands, &mut document, &mut context, Key::Char('H'));
    assert_eq!(document.owned_text(), "TAIL\nEND");
    assert_eq!(
        commands.register('1').unwrap().text,
        "alpha beta gamma delta epsilon zeta eta theta iota kappa\n",
        "a visual-row destination is promoted to its inclusive hard-line extent"
    );
}

#[test]
fn counted_ctrl_d_u_use_and_remember_an_exact_visual_row_amount() {
    let text = (0..20)
        .map(|index| index.to_string())
        .collect::<Vec<_>>()
        .join("\n");
    let mut document = Document::new(&text);
    let snapshot = layout_snapshot(&document, 500.0);
    let row_height = snapshot.rows[0].height();
    let start_row = 5;
    let start = snapshot.rows[start_row].text_range.start;
    let initial_viewport = Viewport::new(snapshot.rows[start_row].y, row_height * 6.0).unwrap();
    let mut commands = CommandInterpreter::new();
    assert!(commands.set_cursor(&document, start));
    let mut context = LayoutCommandContext::new(&snapshot, true, initial_viewport);

    layout_key(&mut commands, &mut document, &mut context, Key::Char('3'));
    layout_key(&mut commands, &mut document, &mut context, Key::Ctrl('d'));
    assert_eq!(
        commands.cursor(),
        snapshot.rows[start_row + 3].text_range.start
    );
    assert_eq!(context.viewport.top, snapshot.rows[start_row + 3].y);

    layout_key(&mut commands, &mut document, &mut context, Key::Ctrl('u'));
    assert_eq!(commands.cursor(), start);
    assert_eq!(context.viewport, initial_viewport);

    layout_key(&mut commands, &mut document, &mut context, Key::Ctrl('d'));
    assert_eq!(
        commands.cursor(),
        snapshot.rows[start_row + 3].text_range.start
    );

    let mut fresh = CommandInterpreter::new();
    assert!(fresh.set_cursor(&document, start));
    let mut fresh_context = LayoutCommandContext::new(&snapshot, true, initial_viewport);
    layout_key(
        &mut fresh,
        &mut document,
        &mut fresh_context,
        Key::Ctrl('d'),
    );
    assert_eq!(
        fresh.cursor(),
        snapshot.rows[start_row + 3].text_range.start,
        "an unset amount defaults to half of six visible rows"
    );
}

#[test]
fn counted_z_targets_a_physical_line_before_aligning_the_viewport() {
    let text = "one\ntwo\nthree\n  four\nfive\nsix\nseven";
    for (command, alignment) in [
        ('t', ViewportAlignment::Top),
        ('z', ViewportAlignment::Middle),
        ('b', ViewportAlignment::Bottom),
    ] {
        let mut document = Document::new(text);
        let mut commands = CommandInterpreter::new();
        let snapshot = layout_snapshot(&document, 500.0);
        let row_height = snapshot.rows[0].height();
        let initial = Viewport::new(0.0, row_height * 3.0).unwrap();
        let target = nth_line_start(&document.owned_text(), 4) + 2;
        let expected = align_viewport(
            &snapshot,
            VisualPosition {
                text_offset: target,
                affinity: BoundaryAffinity::Downstream,
            },
            initial,
            alignment,
        )
        .unwrap();
        let mut context = LayoutCommandContext::new(&snapshot, true, initial);

        for key in [Key::Char('4'), Key::Char('z'), Key::Char(command)] {
            let output = layout_key(&mut commands, &mut document, &mut context, key);
            assert!(matches!(
                output.status,
                CommandStatus::Pending | CommandStatus::Complete
            ));
        }
        assert_eq!(commands.cursor(), target, "4z{command}");
        assert_eq!(context.viewport, expected, "4z{command}");
    }
}

#[test]
fn counted_g_dollar_uses_the_requested_visual_row_in_all_visual_modes() {
    for entry in [None, Some(Key::Char('v')), Some(Key::Ctrl('v'))] {
        let mut document = Document::new("one two three four five");
        let mut commands = CommandInterpreter::new();
        let snapshot = layout_snapshot(&document, 45.0);
        assert!(snapshot.rows.len() >= 3);
        let initial = commands.current_visual_position(&snapshot).unwrap();
        let third_row = gj(&snapshot, initial, 2, None).unwrap().position;
        let expected = layout_motion::g_dollar(&snapshot, third_row).unwrap();
        let mut context =
            LayoutCommandContext::new(&snapshot, true, Viewport::new(0.0, 500.0).unwrap());
        if let Some(entry) = entry {
            layout_key(&mut commands, &mut document, &mut context, entry);
        }
        for key in [Key::Char('3'), Key::Char('g'), Key::Char('$')] {
            layout_key(&mut commands, &mut document, &mut context, key);
        }

        assert_eq!(
            commands.current_visual_position(&snapshot).unwrap(),
            expected
        );
    }
}

#[test]
fn overflowing_layout_motion_count_does_not_move() {
    let mut document = Document::new("one\ntwo");
    let mut commands = CommandInterpreter::new();
    let snapshot = layout_snapshot(&document, 500.0);
    let mut context =
        LayoutCommandContext::new(&snapshot, true, Viewport::new(0.0, 500.0).unwrap());
    for _ in 0..128 {
        layout_key(&mut commands, &mut document, &mut context, Key::Char('9'));
    }
    let output = layout_key(&mut commands, &mut document, &mut context, Key::Char('j'));
    assert_eq!(
        output.status,
        CommandStatus::CountError(CountError::Overflow)
    );
    assert_eq!(commands.cursor(), 0);
}

#[test]
fn operator_pending_text_objects_support_counts_and_change_grouping() {
    let mut document = Document::new("one two three");
    let mut commands = CommandInterpreter::new();

    keys(&mut commands, &mut document, "d2iw");
    assert_eq!(document.owned_text(), " three");
    assert_eq!(commands.register('"').unwrap().text, "one two");

    let mut document = Document::new("say \"hello\" now");
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut document, "f\"lci\"");
    assert_eq!(commands.mode(), Mode::Insert);
    keys(&mut commands, &mut document, "world");
    key(&mut commands, &mut document, Key::Escape);
    assert_eq!(document.owned_text(), "say \"world\" now");
    keys(&mut commands, &mut document, "u");
    assert_eq!(document.owned_text(), "say \"hello\" now");
}

#[test]
fn explicit_one_dot_overrides_a_recorded_count() {
    let mut document = Document::new("abcdef");
    let mut commands = CommandInterpreter::new();

    keys(&mut commands, &mut document, "2x1.");
    assert_eq!(document.owned_text(), "def");
    keys(&mut commands, &mut document, ".");
    assert_eq!(
        document.owned_text(),
        "f",
        "plain dot retains the recorded count"
    );
}

#[test]
fn insert_and_replace_entry_counts_repeat_payload_in_one_undo_unit() {
    for (command, original, expected, cursor) in [
        ("3i", "ab", "XXXab", 2),
        ("3a", "ab", "aXXXb", 3),
        ("3I", "  ab", "  XXXab", 4),
        ("3A", "ab", "abXXX", 4),
    ] {
        let mut document = Document::new(original);
        let mut commands = CommandInterpreter::new();
        keys(&mut commands, &mut document, command);
        commands
            .handle(&mut document, InputEvent::text("X"))
            .unwrap();
        key(&mut commands, &mut document, Key::Escape);
        assert_eq!(document.owned_text(), expected, "{command}");
        assert_eq!(commands.cursor(), cursor, "{command}");
        assert!(document.undo(), "{command}");
        assert_eq!(document.owned_text(), original, "{command}");
        assert!(!document.undo(), "{command} must be one undo unit");
    }

    let mut document = Document::new("abcdefghij");
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut document, "3R");
    commands
        .handle(&mut document, InputEvent::text("XY"))
        .unwrap();
    key(&mut commands, &mut document, Key::Escape);
    assert_eq!(document.owned_text(), "XYXYXYghij");
    assert_eq!(commands.cursor(), 5);
    assert!(document.undo());
    assert_eq!(document.owned_text(), "abcdefghij");
    assert!(!document.undo());
}

#[test]
fn counted_open_line_repeats_whole_lines_and_dot_retains_its_count() {
    for (command, expected, cursor) in [
        ("3o", "one\nX\nX\nX\ntwo", 8),
        ("3O", "X\nX\nX\none\ntwo", 4),
    ] {
        let mut document = Document::new("one\ntwo");
        let mut commands = CommandInterpreter::new();
        keys(&mut commands, &mut document, command);
        commands
            .handle(&mut document, InputEvent::text("X"))
            .unwrap();
        key(&mut commands, &mut document, Key::Escape);
        assert_eq!(document.owned_text(), expected, "{command}");
        assert_eq!(commands.cursor(), cursor, "{command}");
        assert!(document.undo(), "{command}");
        assert_eq!(document.owned_text(), "one\ntwo", "{command}");
        assert!(!document.undo(), "{command} must be one undo unit");
    }

    let mut document = Document::new("one\ntwo");
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut document, "2oX");
    key(&mut commands, &mut document, Key::Escape);
    keys(&mut commands, &mut document, ".");
    assert_eq!(document.owned_text(), "one\nX\nX\nX\nX\ntwo");
    assert!(document.undo());
    assert_eq!(document.owned_text(), "one\nX\nX\ntwo");
}

#[test]
fn operator_pending_g_and_percent_distinguish_default_and_explicit_counts() {
    let original = "1\n2\n3\n4\n5\n6\n7\n8\n9\n10";
    let mut document = Document::new(original);
    let mut commands = CommandInterpreter::new();
    assert!(commands.set_cursor(&document, nth_line_start(&document.owned_text(), 4)));
    keys(&mut commands, &mut document, "2d3G");
    assert_eq!(document.owned_text(), "1\n2\n3\n7\n8\n9\n10");
    assert_eq!(commands.register('1').unwrap().text, "4\n5\n6\n");
    assert!(document.undo());

    assert!(commands.set_cursor(&document, nth_line_start(&document.owned_text(), 4)));
    keys(&mut commands, &mut document, "d2G");
    assert_eq!(document.owned_text(), "1\n5\n6\n7\n8\n9\n10");
    assert!(document.undo());

    assert!(commands.set_cursor(&document, nth_line_start(&document.owned_text(), 8)));
    keys(&mut commands, &mut document, "2d25%");
    assert_eq!(document.owned_text(), "1\n2\n3\n4\n9\n10");
    assert_eq!(commands.register('1').unwrap().text, "5\n6\n7\n8\n");

    let mut document = Document::new(original);
    let mut commands = CommandInterpreter::new();
    let revision = document.revision();
    let output = keys(&mut commands, &mut document, "d101%");
    assert!(matches!(
        output.status,
        CommandStatus::Error(ref message) if message.contains("between 1 and 100")
    ));
    assert_eq!(document.owned_text(), original);
    assert_eq!(document.revision(), revision);
    assert!(commands.register('1').is_none());

    let output = keys(&mut commands, &mut document, "101%");
    assert!(matches!(output.status, CommandStatus::Error(_)));
    assert_eq!(document.owned_text(), original);
}

#[test]
fn counted_g_does_not_record_noop_or_source_only_jumps() {
    let mut document = Document::from_bytes(
        b"# heading\n\n```text\nbody\n```\n\nafter".to_vec(),
        crate::document::Encoding::Utf8,
        crate::document::Format::Markdown,
    )
    .unwrap();
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut document, "1G");
    assert!(commands.jumps.is_empty());
    keys(&mut commands, &mut document, "3G");
    let jumps = commands.jumps.clone();
    let jump_index = commands.jump_index;
    keys(&mut commands, &mut document, "4G");
    assert_eq!(commands.physical_source_line_index(&document).unwrap(), 3);
    assert_eq!(commands.jumps, jumps);
    assert_eq!(commands.jump_index, jump_index);
    key(&mut commands, &mut document, Key::Ctrl('o'));
    assert_eq!(commands.cursor(), 0);
    key(&mut commands, &mut document, Key::Ctrl('i'));
    assert_eq!(
        commands.cursor(),
        document.owned_text().find("body").unwrap()
    );
}

#[test]
fn late_counted_g_queries_only_its_source_line_after_a_local_edit() {
    let mut document = Document::new("row text\n".repeat(100_000));
    let work = crate::document::WorkMeasurement::start();
    document.insert(0, "X").unwrap();
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut document, "90000G");
    assert_eq!(
        commands.physical_source_line_index(&document).unwrap(),
        89_999
    );
    work.assert_no_text_flattening();
}

#[test]
fn saturated_repeat_counts_report_errors_without_mutation_or_panics() {
    let huge = "9".repeat(128);

    let mut document = Document::new("ab");
    let mut commands = CommandInterpreter::new();
    commands
        .registers
        .yank(Some('a'), RegisterValue::characterwise("X"));
    let revision = document.revision();
    let output = keys(&mut commands, &mut document, &format!("\"a{huge}p"));
    assert_eq!(
        output.status,
        CommandStatus::CountError(CountError::Overflow)
    );
    assert_eq!(document.owned_text(), "ab");
    assert_eq!(document.revision(), revision);

    let output = keys(&mut commands, &mut document, &format!("{huge}i"));
    assert_eq!(
        output.status,
        CommandStatus::CountError(CountError::Overflow)
    );
    assert_eq!(commands.mode(), Mode::Normal);
    assert_eq!(document.owned_text(), "ab");

    keys(&mut commands, &mut document, "iX");
    key(&mut commands, &mut document, Key::Escape);
    assert!(commands.set_cursor(&document, 2));
    let before = document.owned_text();
    let revision = document.revision();
    let output = keys(&mut commands, &mut document, &format!("{huge}."));
    assert_eq!(
        output.status,
        CommandStatus::CountError(CountError::Overflow)
    );
    assert_eq!(document.owned_text(), before);
    assert_eq!(document.revision(), revision);
}

#[test]
fn overflowing_counts_are_typed_and_non_destructive_across_command_families() {
    let huge = "9".repeat(128);

    let mut document = Document::new("one two three");
    let mut commands = CommandInterpreter::new();
    assert!(commands.set_cursor(&document, 4));
    let revision = document.revision();
    let output = keys(&mut commands, &mut document, &format!("{huge}h"));
    assert_eq!(
        output.status,
        CommandStatus::CountError(CountError::Overflow)
    );
    assert_eq!(
        commands.cursor(),
        4,
        "an overflowing count cannot reverse h"
    );
    assert_eq!(document.revision(), revision);

    let output = keys(&mut commands, &mut document, &format!("d{huge}w"));
    assert_eq!(
        output.status,
        CommandStatus::CountError(CountError::Overflow)
    );
    assert_eq!(commands.cursor(), 4);
    assert_eq!(document.owned_text(), "one two three");
    assert_eq!(document.revision(), revision);
    assert!(!document.undo());

    let output = keys(&mut commands, &mut document, &format!("{huge}/"));
    assert_eq!(
        output.status,
        CommandStatus::CountError(CountError::Overflow)
    );
    assert_eq!(commands.mode(), Mode::Normal);
    assert!(commands.command_line_state.is_none());
    assert_eq!(commands.cursor(), 4);

    let output = keys(&mut commands, &mut document, &format!("{huge}x"));
    assert_eq!(
        output.status,
        CommandStatus::CountError(CountError::Overflow)
    );
    assert_eq!(document.owned_text(), "one two three");
    assert_eq!(document.revision(), revision);
}

#[test]
fn maximum_valid_counts_stay_directional_and_finish_at_reachable_edges() {
    let maximum = usize::MAX.to_string();
    let mut document = Document::new("abc");
    let mut commands = CommandInterpreter::new();
    assert!(commands.set_cursor(&document, 1));

    let output = keys(&mut commands, &mut document, &format!("{maximum}l"));
    assert_eq!(output.status, CommandStatus::Complete);
    assert_eq!(
        commands.cursor(),
        2,
        "a large positive count cannot reverse"
    );

    assert!(commands.set_cursor(&document, 1));
    let output = keys(&mut commands, &mut document, &format!("{maximum}h"));
    assert_eq!(output.status, CommandStatus::Complete);
    assert_eq!(
        commands.cursor(),
        0,
        "a large negative motion cannot reverse"
    );

    let mut document = Document::new("one two. three four.\n\nlast");
    let mut commands = CommandInterpreter::new();
    for motion in ["w", ")", "}"] {
        assert!(commands.set_cursor(&document, 0));
        let output = keys(&mut commands, &mut document, &format!("{maximum}{motion}"));
        assert_eq!(output.status, CommandStatus::Complete, "{motion}");
        assert!(
            commands.cursor() <= document.projection().text_tree().byte_len(),
            "{motion}"
        );
    }

    let mut document = Document::new("one two three");
    let mut commands = CommandInterpreter::new();
    let output = keys(&mut commands, &mut document, &format!("d{maximum}w"));
    assert_eq!(output.status, CommandStatus::Complete);
    assert_eq!(document.owned_text(), "");

    let mut document = Document::new("ab");
    let mut commands = CommandInterpreter::new();
    commands
        .registers
        .yank(Some('a'), RegisterValue::characterwise(""));
    let revision = document.revision();
    let output = keys(&mut commands, &mut document, &format!("\"a{maximum}p"));
    assert_eq!(output.status, CommandStatus::Complete);
    assert_eq!(document.owned_text(), "ab");
    assert_eq!(document.revision(), revision);
}

#[test]
fn long_and_short_doubled_case_operators_are_linewise() {
    for command in ["g~~", "g~g~"] {
        let mut document = Document::new("Ab C\nDe F");
        let mut commands = CommandInterpreter::new();
        keys(&mut commands, &mut document, command);
        assert_eq!(document.owned_text(), "aB c\nDe F", "{command}");
    }
    for command in ["guu", "gugu"] {
        let mut document = Document::new("AB C\nDE F");
        let mut commands = CommandInterpreter::new();
        keys(&mut commands, &mut document, command);
        assert_eq!(document.owned_text(), "ab c\nDE F", "{command}");
    }
    for command in ["2gUU", "2gUgU"] {
        let mut document = Document::new("ab c\nde f\ngh i");
        let mut commands = CommandInterpreter::new();
        keys(&mut commands, &mut document, command);
        assert_eq!(document.owned_text(), "AB C\nDE F\ngh i", "{command}");
    }
}

#[test]
fn dot_repeats_visual_character_replace_by_graphemes_and_ignores_dot_count() {
    let mut document = Document::new("a\u{301}b😀c xxYYz");
    let mut commands = CommandInterpreter::new();

    keys(&mut commands, &mut document, "vlrX");
    assert_eq!(document.owned_text(), "XX😀c xxYYz");
    keys(&mut commands, &mut document, "f l3.");
    assert_eq!(document.owned_text(), "XX😀c XXYYz");

    assert!(document.undo(), "one Visual dot is one undo unit");
    assert_eq!(document.owned_text(), "XX😀c xxYYz");
    assert!(document.undo());
    assert_eq!(document.owned_text(), "a\u{301}b😀c xxYYz");
}

#[test]
fn dot_repeats_multiline_visual_character_shape_not_a_flat_count() {
    let mut document = Document::new("abcdef\nghijkl\nmnopqr\nstuvwx\nyzABCD");
    let mut commands = CommandInterpreter::new();

    keys(&mut commands, &mut document, "2lvj2ld");
    assert_eq!(document.owned_text(), "abl\nmnopqr\nstuvwx\nyzABCD");
    keys(&mut commands, &mut document, "2j3.");
    assert_eq!(document.owned_text(), "abl\nmnopqr\nstD");

    assert!(document.undo());
    assert_eq!(document.owned_text(), "abl\nmnopqr\nstuvwx\nyzABCD");
    assert!(document.undo());
    assert_eq!(
        document.owned_text(),
        "abcdef\nghijkl\nmnopqr\nstuvwx\nyzABCD"
    );
}

#[test]
fn visual_shift_retains_its_application_count_while_dot_ignores_its_count() {
    let mut document = Document::new("aa\nbb\ncc\ndd\nee");
    let mut commands = CommandInterpreter::new();
    commands
        .set_indentation_defaults(crate::document::IndentationOptions {
            shiftwidth: 4,
            ..Default::default()
        })
        .unwrap();

    keys(&mut commands, &mut document, "Vj3>2j2.");
    let padding = " ".repeat(12);
    assert_eq!(
        document.owned_text(),
        format!("{padding}aa\n{padding}bb\n{padding}cc\n{padding}dd\nee")
    );
    assert!(document.undo());
    assert_eq!(
        document.owned_text(),
        format!("{padding}aa\n{padding}bb\ncc\ndd\nee")
    );
}

#[test]
fn dot_repeats_visual_case_and_join_shapes_without_count_override() {
    let mut document = Document::new("abCD efGH");
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut document, "vl~w3.");
    assert_eq!(document.owned_text(), "ABCD EFGH");

    let mut document = Document::new("aa\nbb\ncc\ndd\nee\nff");
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut document, "VjJj3.");
    assert_eq!(document.owned_text(), "aa bb\ncc dd\nee\nff");
    assert!(document.undo());
    assert_eq!(document.owned_text(), "aa bb\ncc\ndd\nee\nff");

    let mut document = Document::new("aa\nbb\ncc\ndd");
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut document, "VjgJj9.");
    assert_eq!(document.owned_text(), "aabb\nccdd");
}

#[test]
fn insert_program_entry_count_and_dot_override_replay_semantic_delete() {
    let mut document = Document::new("abcdef ghijkl mnopqr");
    let mut commands = CommandInterpreter::new();

    keys(&mut commands, &mut document, "3i");
    key(&mut commands, &mut document, Key::Delete);
    keys(&mut commands, &mut document, "Q");
    key(&mut commands, &mut document, Key::Escape);
    assert_eq!(document.owned_text(), "QQQdef ghijkl mnopqr");

    keys(&mut commands, &mut document, "w2.");
    assert_eq!(document.owned_text(), "QQQdef QQijkl mnopqr");
    keys(&mut commands, &mut document, "w.");
    assert_eq!(document.owned_text(), "QQQdef QQijkl QQQpqr");
    assert!(document.undo());
    assert_eq!(document.owned_text(), "QQQdef QQijkl mnopqr");
}

#[test]
fn replace_program_replays_unicode_restoration_and_counts() {
    let mut document = Document::new("a\u{301}👩‍💻z αβγ");
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut document, "R");
    commands
        .handle(&mut document, InputEvent::text("é日"))
        .unwrap();
    key(&mut commands, &mut document, Key::Backspace);
    key(&mut commands, &mut document, Key::Escape);
    keys(&mut commands, &mut document, "W.");
    assert_eq!(document.owned_text(), "é👩‍💻z éβγ");

    let mut document = Document::new("abcdefghij KLMNOPQRST uvwxyz");
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut document, "3R");
    commands
        .handle(&mut document, InputEvent::text("XY"))
        .unwrap();
    key(&mut commands, &mut document, Key::Backspace);
    key(&mut commands, &mut document, Key::Escape);
    assert_eq!(document.owned_text(), "XXXdefghij KLMNOPQRST uvwxyz");
    keys(&mut commands, &mut document, "w.");
    assert_eq!(document.owned_text(), "XXXdefghij XXXNOPQRST uvwxyz");
    keys(&mut commands, &mut document, "w2.");
    assert_eq!(document.owned_text(), "XXXdefghij XXXNOPQRST XXwxyz");
}

#[test]
fn counted_history_navigation_is_atomic_at_both_boundaries_and_on_branches() {
    let mut document = Document::new("");
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut document, "ia");
    key(&mut commands, &mut document, Key::Escape);

    let revision = document.revision();
    let output = keys(&mut commands, &mut document, "2u");
    assert!(matches!(output.status, CommandStatus::Error(_)));
    assert_eq!(document.owned_text(), "a");
    assert_eq!(document.revision(), revision);

    keys(&mut commands, &mut document, "u");
    assert_eq!(document.owned_text(), "");
    key(&mut commands, &mut document, Key::Char('2'));
    let output = key(&mut commands, &mut document, Key::Ctrl('r'));
    assert!(matches!(output.status, CommandStatus::Error(_)));
    assert_eq!(document.owned_text(), "");
    key(&mut commands, &mut document, Key::Ctrl('r'));
    assert_eq!(document.owned_text(), "a");

    keys(&mut commands, &mut document, "ib");
    key(&mut commands, &mut document, Key::Escape);
    keys(&mut commands, &mut document, "uic");
    key(&mut commands, &mut document, Key::Escape);
    keys(&mut commands, &mut document, "u");
    assert_eq!(document.owned_text(), "a");

    key(&mut commands, &mut document, Key::Char('2'));
    let output = key(&mut commands, &mut document, Key::Ctrl('r'));
    assert!(matches!(output.status, CommandStatus::Error(_)));
    assert_eq!(document.owned_text(), "a");
    key(&mut commands, &mut document, Key::Ctrl('r'));
    assert_eq!(
        document.owned_text(),
        "ca",
        "failed over-count preserves the preferred branch"
    );
}

#[test]
fn counted_visual_restart_reuses_prior_linear_mode_and_shape() {
    let mut document = Document::new("αa\u{301}日bcdefghijklmnop");
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut document, "v2ly");
    let origin = advance_graphemes(&document.hard_line_snapshot(), 0, 4);
    assert!(commands.set_cursor(&document, origin));

    keys(&mut commands, &mut document, "2V");
    assert_eq!(commands.mode(), Mode::VisualCharacter);
    assert_eq!(commands.visual_anchor, Some(origin));
    let extent = commands.visual_extent(&document);
    assert_eq!(
        document.owned_text()[extent.range].graphemes(true).count(),
        6,
        "the combining sequence remains one selected character"
    );

    let text = (1..=12)
        .map(|line| format!("line{line}"))
        .collect::<Vec<_>>()
        .join("\n");
    let mut document = Document::new(&text);
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut document, "Vjy");
    assert!(commands.set_cursor(&document, nth_line_start(&document.owned_text(), 3)));
    keys(&mut commands, &mut document, "3v");
    assert_eq!(commands.mode(), Mode::VisualLine);
    let extent = commands.visual_extent(&document);
    assert_eq!(document.owned_text()[extent.range].lines().count(), 6);

    let mut document = Document::new("aa\nbbbb\ncccc\ndddd\neeee\nffff\ngggg");
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut document, "vjly");
    assert!(commands.set_cursor(&document, nth_line_start(&document.owned_text(), 3)));
    let snapshot = layout_snapshot(&document, 500.0);
    let mut context =
        LayoutCommandContext::new(&snapshot, true, Viewport::new(0.0, 500.0).unwrap());
    layout_key(&mut commands, &mut document, &mut context, Key::Char('2'));
    layout_key(&mut commands, &mut document, &mut context, Key::Ctrl('v'));
    assert_eq!(commands.mode(), Mode::VisualCharacter);
    let active_line = document
        .hard_line_snapshot()
        .line_at_offset(commands.cursor())
        .unwrap();
    assert_eq!(active_line.index(), 5);
    assert_eq!(
        grapheme_column(&document.hard_line_snapshot(), commands.cursor()),
        1
    );
}

#[test]
fn percent_ignores_angle_brackets_but_angle_text_objects_remain_supported() {
    let mut document = Document::new("<one> (two)");
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut document, "%");
    assert_eq!(commands.cursor(), document.owned_text().find(')').unwrap());

    let mut document = Document::new("<inside>");
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut document, "ldi<");
    assert_eq!(document.owned_text(), "<>");
}
