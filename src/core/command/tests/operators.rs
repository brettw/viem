use super::*;

#[test]
fn transaction_position_and_history_failures_keep_their_typed_errors() {
    let position = PositionError::ArithmeticOverflow;
    assert_eq!(
        command_document_error(ModelTransactionError::Position(position.clone())),
        DocumentError::Position(position)
    );
    let history = crate::document::HistoryError::NotModifiable;
    assert_eq!(
        command_document_error(ModelTransactionError::History(history.clone())),
        DocumentError::History(history)
    );
}

#[test]
fn horizontal_operators_keep_large_literal_snapshots_unmaterialized() {
    for operator in ["dh", "dl", "yh", "yl", "ch", "cl", "d0"] {
        let mut document = Document::new(format!("{}\nabcde", "x".repeat(128 * 1024)));
        let work = crate::document::WorkMeasurement::start();
        let mut commands = CommandInterpreter::new();
        assert!(commands.set_cursor(&document, 128 * 1024 + 3));
        assert_eq!(
            keys(&mut commands, &mut document, operator).status,
            CommandStatus::Complete
        );
        work.assert_no_text_flattening();
    }
}

#[test]
fn missing_and_cancelled_operator_targets_are_atomic() {
    let mut document = Document::new("one two");
    let mut commands = CommandInterpreter::new();
    let revision = document.revision();

    let missing_mark = keys(&mut commands, &mut document, "d`z");
    assert!(matches!(missing_mark.status, CommandStatus::Error(_)));
    assert_eq!(commands.mode(), Mode::Normal);
    assert_eq!(document.revision(), revision);
    assert_eq!(document.owned_text(), "one two");
    assert!(commands.register('1').is_none());
    assert!(commands.jumps.is_empty());

    keys(&mut commands, &mut document, "d/missing");
    assert_eq!(commands.mode(), Mode::CommandLine);
    let cancelled = key(&mut commands, &mut document, Key::Escape);
    assert_eq!(cancelled.status, CommandStatus::Cancelled);
    assert_eq!(commands.mode(), Mode::Normal);
    assert_eq!(document.revision(), revision);
    assert!(commands.last_search.is_none());
    assert!(commands.search_history.is_empty());
    assert!(commands.jumps.is_empty());
    assert!(!document.undo());
}

#[test]
fn word_operators_and_case_operators_compose() {
    let mut document = Document::new("ONE two THREE");
    let mut commands = CommandInterpreter::new();

    keys(&mut commands, &mut document, "guw");
    assert_eq!(document.owned_text(), "one two THREE");
    keys(&mut commands, &mut document, "w");
    keys(&mut commands, &mut document, "gUw");
    assert_eq!(document.owned_text(), "one TWO THREE");
    keys(&mut commands, &mut document, "de");
    assert_eq!(document.owned_text(), "one  THREE");
}

#[test]
fn joins_distinguish_j_and_gj_spacing() {
    let mut document = Document::new("one\n  two\nthree");
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut document, "J");
    assert_eq!(document.owned_text(), "one two\nthree");
    keys(&mut commands, &mut document, "gJ");
    assert_eq!(document.owned_text(), "one twothree");
}

#[test]
fn escape_cancels_pending_operator_and_unknown_prefix_is_non_destructive() {
    let mut document = Document::new("one two");
    let mut commands = CommandInterpreter::new();

    keys(&mut commands, &mut document, "d");
    let output = key(&mut commands, &mut document, Key::Escape);
    assert_eq!(output.status, CommandStatus::Cancelled);
    keys(&mut commands, &mut document, "w");
    assert_eq!(document.owned_text(), "one two");

    let output = keys(&mut commands, &mut document, "gz");
    assert!(matches!(output.status, CommandStatus::Unsupported(_)));
    assert_eq!(document.owned_text(), "one two");
}

#[test]
fn stale_position_map_is_rejected_without_controller_effects() {
    let document = Document::new("abc");
    let mut commands = CommandInterpreter::new();
    assert!(commands.set_cursor(&document, 1));
    commands.marks.insert('a', 1);
    let anchors = commands.capture_position_anchors(&document).unwrap();
    let map = PositionMap::for_text(
        document.id(),
        Revision(0),
        Revision(1),
        "abc",
        "Xabc",
        vec![crate::document::Splice::new(0..0, 1).unwrap()],
    )
    .unwrap();

    commands.note_document_revision(Revision(9));
    let before = format!("{commands:?}");
    assert!(!commands.apply_position_map(&anchors, &map).unwrap());
    assert_eq!(format!("{commands:?}"), before);
}

#[test]
fn wrong_document_position_map_has_no_partial_controller_effects() {
    let document = Document::new("abc");
    let other_document = Document::new("abc");
    let mut commands = CommandInterpreter::new();
    assert!(commands.set_cursor(&document, 1));
    commands.marks.insert('a', 2);
    commands.visual_anchor = Some(0);
    commands.mode = Mode::VisualCharacter;
    let anchors = commands.capture_position_anchors(&document).unwrap();
    let map = PositionMap::for_text(
        other_document.id(),
        Revision(0),
        Revision(1),
        "abc",
        "Xabc",
        vec![crate::document::Splice::new(0..0, 1).unwrap()],
    )
    .unwrap();

    let before = format!("{commands:?}");
    assert!(matches!(
        commands.apply_position_map(&anchors, &map),
        Err(PositionError::WrongDocument { .. })
    ));
    assert_eq!(format!("{commands:?}"), before);
}

#[test]
fn pending_text_commands_consume_one_complete_extended_grapheme() {
    let combined = "a\u{301}";
    let mut document = Document::new("xy");
    let mut commands = CommandInterpreter::new();
    key(&mut commands, &mut document, Key::Char('r'));
    let replaced = commands
        .handle(&mut document, InputEvent::text(combined))
        .unwrap();
    assert_eq!(replaced.status, CommandStatus::Complete);
    assert_eq!(document.owned_text(), "a\u{301}y");

    let mut document = Document::new("x a\u{301} y");
    let mut commands = CommandInterpreter::new();
    key(&mut commands, &mut document, Key::Char('f'));
    commands
        .handle(&mut document, InputEvent::text(combined))
        .unwrap();
    assert_eq!(commands.cursor(), 2);

    let mut document = Document::new("xy");
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut document, "vlr");
    commands
        .handle(&mut document, InputEvent::text(combined))
        .unwrap();
    assert_eq!(document.owned_text(), "a\u{301}a\u{301}");

    let mut document = Document::new("ab\ncd");
    let mut commands = CommandInterpreter::new();
    let snapshot = layout_snapshot(&document, 500.0);
    let mut context =
        LayoutCommandContext::new(&snapshot, true, Viewport::new(0.0, 500.0).unwrap());
    for key in [Key::Ctrl('v'), Key::Char('j'), Key::Char('r')] {
        layout_key(&mut commands, &mut document, &mut context, key);
    }
    commands
        .handle_with_layout(&mut document, InputEvent::text(combined), &mut context)
        .unwrap();
    assert_eq!(document.owned_text(), "a\u{301}b\na\u{301}d");
}
