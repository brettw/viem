use super::*;

#[test]
fn operator_mark_motions_distinguish_exact_and_linewise_extents() {
    let mut document = Document::new("abcdef");
    let mut commands = CommandInterpreter::new();

    keys(&mut commands, &mut document, "4lma0l2d`a");
    assert_eq!(document.owned_text(), "aef");
    assert_eq!(commands.register('1').unwrap().text, "bcd");
    assert_eq!(commands.register('-').unwrap().text, "bcd");
    assert_eq!(
        commands.register('1').unwrap().kind,
        RegisterKind::Characterwise
    );
    assert_eq!(commands.jumps, vec![1, 1]);
    assert!(document.undo());
    assert_eq!(document.owned_text(), "abcdef");
    assert!(!document.undo(), "the mark operator is one undo unit");

    let mut document = Document::new("one\n  two\nthree\nfour");
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut document, "3Gma1Gd2'a");
    assert_eq!(document.owned_text(), "four");
    assert_eq!(commands.register('1').unwrap().text, "one\n  two\nthree\n");
    assert_eq!(commands.register('1').unwrap().kind, RegisterKind::Linewise);
    assert!(commands.register('-').is_none());
    assert_eq!(commands.jumps, vec![0, 0]);
}

#[test]
fn indent_outdent_and_reindent_are_undoable_line_edits() {
    let mut document = Document::new("  a\n    b");
    let mut commands = CommandInterpreter::new();

    keys(&mut commands, &mut document, ">>");
    assert_eq!(document.owned_text(), "    a\n    b");
    keys(&mut commands, &mut document, "<<");
    assert_eq!(document.owned_text(), "  a\n    b");
    keys(&mut commands, &mut document, "==");
    assert_eq!(document.owned_text(), "a\n    b");
    keys(&mut commands, &mut document, "u");
    assert_eq!(document.owned_text(), "  a\n    b");
}

#[test]
fn backward_word_end_last_nonblank_column_and_line_offsets_work() {
    let mut document = Document::new("one   \n  two xyz  \nlast");
    let mut commands = CommandInterpreter::new();

    keys(&mut commands, &mut document, "wge");
    assert_eq!(commands.cursor(), 2);
    keys(&mut commands, &mut document, "g_");
    assert_eq!(commands.cursor(), 2);
    keys(&mut commands, &mut document, "+");
    assert_eq!(commands.cursor(), 9);
    keys(&mut commands, &mut document, "5|");
    assert_eq!(commands.cursor(), 11);
    keys(&mut commands, &mut document, "-");
    assert_eq!(commands.cursor(), 0);
}

#[test]
fn sentence_and_paragraph_motions_have_deterministic_boundaries() {
    let mut document = Document::new("One. Two! Three.\n\nNext paragraph.");
    let mut commands = CommandInterpreter::new();

    keys(&mut commands, &mut document, ")");
    assert_eq!(commands.cursor(), 5);
    keys(&mut commands, &mut document, ")");
    assert_eq!(commands.cursor(), 10);
    keys(&mut commands, &mut document, "(");
    assert_eq!(commands.cursor(), 5);
    keys(&mut commands, &mut document, "}");
    assert_eq!(commands.cursor(), 17);
    keys(&mut commands, &mut document, "{");
    assert_eq!(commands.cursor(), 0);
}

#[test]
fn marks_and_jump_list_distinguish_exact_and_linewise_jumps() {
    let mut document = Document::new("  one\n  two\nthree");
    let mut commands = CommandInterpreter::new();

    keys(&mut commands, &mut document, "2lmaG`a");
    assert_eq!(commands.cursor(), 2);
    key(&mut commands, &mut document, Key::Ctrl('o'));
    assert_eq!(commands.cursor(), 12);
    key(&mut commands, &mut document, Key::Ctrl('i'));
    assert_eq!(commands.cursor(), 2);

    keys(&mut commands, &mut document, "0maG'a");
    assert_eq!(commands.cursor(), 2);
}

#[test]
fn jumplist_keeps_one_hundred_origins_plus_the_live_position() {
    let text = (1..=110)
        .map(|line| format!("line {line}"))
        .collect::<Vec<_>>()
        .join("\n");
    let mut document = Document::new(text);
    let mut commands = CommandInterpreter::new();

    for line in 2..=110 {
        keys(&mut commands, &mut document, &format!("{line}G"));
    }
    assert_eq!(commands.jumps.len(), 101);
    assert_eq!(commands.jump_index, 100);
    let text = document.owned_text();
    assert_eq!(
        line_start(&text, commands.jumps[0]),
        nth_line_start(&text, 10)
    );
    keys(&mut commands, &mut document, "200");
    key(&mut commands, &mut document, Key::Ctrl('o'));
    assert_eq!(commands.jump_index, 0);
}

#[test]
fn viewport_h_m_l_are_jumps_but_page_scrolling_is_not() {
    let text = "  a\n  b\n  c\n  d\n  e";
    for (command, target) in [('H', 6), ('M', 10), ('L', 14)] {
        let mut document = Document::new(text);
        let mut commands = CommandInterpreter::new();
        assert!(commands.set_cursor(&document, 2));
        let snapshot = layout_snapshot(&document, 500.0);
        let row_height = snapshot.rows[0].height();
        let mut context = LayoutCommandContext::new(
            &snapshot,
            true,
            Viewport::new(snapshot.rows[1].y, row_height * 3.0).unwrap(),
        );

        layout_key(
            &mut commands,
            &mut document,
            &mut context,
            Key::Char(command),
        );
        assert_eq!(commands.cursor(), target, "{command}");
        assert_eq!(commands.jumps, vec![2, target], "{command}");
    }

    let mut document = Document::new(text);
    let mut commands = CommandInterpreter::new();
    let snapshot = layout_snapshot(&document, 500.0);
    let row_height = snapshot.rows[0].height();
    let mut context = LayoutCommandContext::new(
        &snapshot,
        true,
        Viewport::new(0.0, row_height * 2.0).unwrap(),
    );
    layout_key(&mut commands, &mut document, &mut context, Key::PageDown);
    assert!(commands.jumps.is_empty());
}

#[test]
fn operator_pending_viewport_motions_are_inclusive_and_linewise() {
    let text = (0..9)
        .map(|index| index.to_string())
        .collect::<Vec<_>>()
        .join("\n");

    let mut document = Document::new(&text);
    let snapshot = layout_snapshot(&document, 500.0);
    let row_height = snapshot.rows[0].height();
    let viewport = Viewport::new(snapshot.rows[2].y, row_height * 5.0).unwrap();
    let mut commands = CommandInterpreter::new();
    assert!(commands.set_cursor(&document, snapshot.rows[6].text_range.start));
    let mut context = LayoutCommandContext::new(&snapshot, true, viewport);
    keys(&mut commands, &mut document, "\"ay");
    let yank = layout_key(&mut commands, &mut document, &mut context, Key::Char('H'));
    assert_eq!(yank.status, CommandStatus::Complete);
    assert!(!yank.document_changed);
    assert!(yank.cursor_moved);
    assert_eq!(document.owned_text(), text);
    assert_eq!(commands.cursor(), snapshot.rows[2].text_range.start);
    assert_eq!(commands.register('a').unwrap().kind, RegisterKind::Linewise);
    assert_eq!(commands.register('a').unwrap().text, "2\n3\n4\n5\n6\n");

    let mut document = Document::new(&text);
    let snapshot = layout_snapshot(&document, 500.0);
    let mut context = LayoutCommandContext::new(&snapshot, true, viewport);
    let mut commands = CommandInterpreter::new();
    assert!(commands.set_cursor(&document, snapshot.rows[6].text_range.start));
    key(&mut commands, &mut document, Key::Char('d'));
    let delete = layout_key(&mut commands, &mut document, &mut context, Key::Char('M'));
    assert!(delete.document_changed);
    assert_eq!(document.owned_text(), "0\n1\n2\n3\n7\n8");
    assert_eq!(commands.register('1').unwrap().text, "4\n5\n6\n");

    let mut document = Document::new(&text);
    let snapshot = layout_snapshot(&document, 500.0);
    let mut context = LayoutCommandContext::new(&snapshot, true, viewport);
    let mut commands = CommandInterpreter::new();
    assert!(commands.set_cursor(&document, snapshot.rows[2].text_range.start));
    key(&mut commands, &mut document, Key::Char('c'));
    let change = layout_key(&mut commands, &mut document, &mut context, Key::Char('L'));
    assert!(change.document_changed);
    assert_eq!(commands.mode(), Mode::Insert);
    assert_eq!(document.owned_text(), "0\n1\n\n7\n8");
    assert_eq!(commands.register('1').unwrap().text, "2\n3\n4\n5\n6\n");
}

#[test]
fn substitute_jump_origin_uses_the_committed_position_map() {
    let mut document = Document::new("aa\nmiddle");
    let mut commands = CommandInterpreter::new();
    assert!(commands.set_cursor(&document, 5));
    assert!(matches!(
        parse_ex("%s/a/ZZ/").unwrap().action,
        ExAction::Substitute(_)
    ));
    let origin_anchor = TextAnchor::new(
        document.text_point(5).unwrap(),
        Association::AfterInsertion,
        BoundaryAffinity::Downstream,
        DeletionRecovery::PreferFollowingThenPreceding,
    );

    keys(&mut commands, &mut document, ":%s/a/ZZ/");
    let output = key(&mut commands, &mut document, Key::Enter);
    assert!(output.document_changed);
    assert_eq!(
        mapped_anchor(
            output
                .ex_outcome
                .as_ref()
                .unwrap()
                .model_transaction()
                .unwrap()
                .text_position_map(),
            origin_anchor,
        )
        .unwrap(),
        Some(6)
    );
    assert_eq!(document.owned_text(), "ZZa\nmiddle");
    assert_eq!(commands.cursor(), 0);
    assert_eq!(commands.jumps, vec![6, 0]);

    key(&mut commands, &mut document, Key::Ctrl('o'));
    assert_eq!(commands.cursor(), 6);
    key(&mut commands, &mut document, Key::Ctrl('i'));
    assert_eq!(commands.cursor(), 0);

    let before_jumps = commands.jumps.clone();
    keys(&mut commands, &mut document, ":s/missing/x/");
    let failure = key(&mut commands, &mut document, Key::Enter);
    assert!(matches!(failure.status, CommandStatus::ExError(_)));
    assert_eq!(commands.jumps, before_jumps);

    let mut document = Document::new("aa xx");
    let mut commands = CommandInterpreter::new();
    assert!(commands.set_cursor(&document, 4));
    keys(&mut commands, &mut document, ":s/a/ZZ/");
    key(&mut commands, &mut document, Key::Enter);
    assert_eq!(
        commands.jumps,
        vec![5, 0],
        "an origin after the substituted character follows the exact committed splice"
    );
}

#[test]
fn operator_jump_origins_publish_only_after_successful_execution() {
    let mut document = Document::new("one\ntwo\nthree");
    let mut commands = CommandInterpreter::new();
    assert!(commands.set_cursor(&document, 4));
    keys(&mut commands, &mut document, "yG");
    assert_eq!(commands.cursor(), 4);
    assert_eq!(commands.jumps, vec![4, 4]);

    let mut document = Document::new("One. Two.");
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut document, "d)");
    assert_eq!(document.owned_text(), "Two.");
    assert_eq!(commands.jumps, vec![0, 0]);

    use crate::document::{Encoding, Format};
    let mut document = Document::from_bytes(
        vec![0xff, b'.', b' ', b'a'],
        Encoding::Latin1,
        Format::PlainText,
    )
    .unwrap();
    let mut commands = CommandInterpreter::new();
    let revision = document.revision();
    keys(&mut commands, &mut document, "gU");
    let result = commands.handle(&mut document, InputEvent::key(')'));
    assert!(matches!(
        result,
        Err(DocumentError::UnrepresentableCharacter {
            encoding: Encoding::Latin1,
            ..
        })
    ));
    assert_eq!(document.owned_text(), "ÿ. a");
    assert_eq!(document.revision(), revision);
    assert!(commands.jumps.is_empty());
}

#[test]
fn pair_text_object_aliases_all_reach_the_shared_resolver() {
    for (text, aliases, expected) in [
        ("(inside)", vec!['(', ')', 'b'], "()"),
        ("[inside]", vec!['[', ']'], "[]"),
        ("{inside}", vec!['{', '}', 'B'], "{}"),
        ("<inside>", vec!['<', '>'], "<>"),
    ] {
        for alias in aliases {
            let mut document = Document::new(text);
            let mut commands = CommandInterpreter::new();
            keys(&mut commands, &mut document, "l");
            keys(&mut commands, &mut document, "di");
            key(&mut commands, &mut document, Key::Char(alias));
            assert_eq!(document.owned_text(), expected, "alias {alias}");
        }
    }
}

#[test]
fn normal_backspace_is_a_motion_while_upper_x_is_a_delete() {
    let mut document = Document::new("abc");
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut document, "2l");

    let moved = key(&mut commands, &mut document, Key::Backspace);
    assert!(moved.cursor_moved);
    assert!(!moved.document_changed);
    assert_eq!(commands.cursor(), 1);
    assert_eq!(document.owned_text(), "abc");

    keys(&mut commands, &mut document, "X");
    assert_eq!(document.owned_text(), "bc");
}

#[test]
fn operator_line_offset_column_and_backspace_motions_are_composable() {
    let mut document = Document::new("a\nb\nc");
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut document, "d+");
    assert_eq!(document.owned_text(), "c");
    keys(&mut commands, &mut document, "u");
    keys(&mut commands, &mut document, "jd-");
    assert_eq!(document.owned_text(), "c");

    let mut document = Document::new("abcdef");
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut document, "4ld3|");
    assert_eq!(document.owned_text(), "abef");
    keys(&mut commands, &mut document, "l");
    key(&mut commands, &mut document, Key::Backspace);
    keys(&mut commands, &mut document, "d");
    key(&mut commands, &mut document, Key::Backspace);
    assert_eq!(document.owned_text(), "aef");
}

#[test]
fn change_word_uses_end_motion_on_nonblank_but_forward_motion_on_blank() {
    let mut document = Document::new("one two three four");
    let mut commands = CommandInterpreter::new();

    keys(&mut commands, &mut document, "\"a2cwX");
    key(&mut commands, &mut document, Key::Escape);
    assert_eq!(document.owned_text(), "X three four");
    assert_eq!(commands.register('a').unwrap().text, "one two");
    assert!(document.undo());
    assert_eq!(document.owned_text(), "one two three four");
    assert!(
        !document.undo(),
        "the change and insertion are one undo unit"
    );

    let mut document = Document::new("one two");
    let mut commands = CommandInterpreter::new();
    assert!(commands.set_cursor(&document, 3));
    keys(&mut commands, &mut document, "cwX");
    key(&mut commands, &mut document, Key::Escape);
    assert_eq!(document.owned_text(), "oneXtwo");
    assert_eq!(commands.register('"').unwrap().text, " ");

    let mut document = Document::new("one,two three four");
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut document, "2cWX");
    key(&mut commands, &mut document, Key::Escape);
    assert_eq!(document.owned_text(), "X four");
    assert_eq!(commands.register('"').unwrap().text, "one,two three");
}

#[test]
fn normal_case_operators_leave_the_cursor_at_the_range_start() {
    for (text, command, expected) in [
        ("one two", "g~w", "ONE two"),
        ("ONE two", "guw", "one two"),
        ("one two", "gUw", "ONE two"),
    ] {
        let mut document = Document::new(text);
        let mut commands = CommandInterpreter::new();
        keys(&mut commands, &mut document, command);
        assert_eq!(document.owned_text(), expected, "{command}");
        assert_eq!(commands.cursor(), 0, "{command}");
    }

    let mut document = Document::new("one two");
    let mut commands = CommandInterpreter::new();
    assert!(commands.set_cursor(&document, 4));
    keys(&mut commands, &mut document, "gUb");
    assert_eq!(document.owned_text(), "ONE two");
    assert_eq!(commands.cursor(), 0);
}

#[test]
fn joins_use_ascii_indentation_and_leave_cursor_at_final_boundary() {
    for (source, command, expected, cursor) in [
        ("a\nb\nc", "3J", "a b c", 3),
        ("a\n b\n c", "3gJ", "a b c", 3),
        ("one\n.two", "J", "one .two", 3),
        ("\n  two", "J", "two", 0),
        ("one\n\u{a0}two", "J", "one \u{a0}two", 3),
    ] {
        let mut document = Document::new(source);
        let mut commands = CommandInterpreter::new();
        keys(&mut commands, &mut document, command);
        assert_eq!(document.owned_text(), expected, "{command} on {source:?}");
        assert_eq!(commands.cursor(), cursor, "{command} on {source:?}");
    }
}
