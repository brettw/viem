use super::*;

#[test]
fn visual_character_and_visual_line_edits_are_inclusive() {
    let mut document = Document::new("aé日z");
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut document, "v2ld");
    assert_eq!(document.owned_text(), "z");
    assert_eq!(commands.mode(), Mode::Normal);

    let mut document = Document::new("a\nb\nc");
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut document, "Vjd");
    assert_eq!(document.owned_text(), "c");
}

#[test]
fn characterwise_visual_delete_crossing_a_line_is_large() {
    let mut document = Document::new("ab\ncd");
    let mut commands = CommandInterpreter::new();

    keys(&mut commands, &mut document, "lvjd");
    assert_eq!(document.owned_text(), "a");
    assert_eq!(commands.register('1').unwrap().text, "b\ncd");
    assert_eq!(
        commands.register('1').unwrap().kind,
        RegisterKind::Characterwise
    );
    assert!(commands.register('-').is_none());
}

#[test]
fn gv_restores_the_last_directed_visual_selection() {
    let mut document = Document::new("abcd");
    let mut commands = CommandInterpreter::new();

    keys(&mut commands, &mut document, "v2l");
    key(&mut commands, &mut document, Key::Escape);
    assert_eq!(commands.mode(), Mode::Normal);
    keys(&mut commands, &mut document, "gv");
    assert_eq!(commands.mode(), Mode::VisualCharacter);
    assert_eq!(commands.visual_anchor(), Some(0));
    assert_eq!(commands.cursor(), 2);
}

#[test]
fn visual_inner_and_around_objects_replace_the_old_selection() {
    let mut document = Document::new("one two three");
    let mut commands = CommandInterpreter::new();

    keys(&mut commands, &mut document, "v2l");
    keys(&mut commands, &mut document, "wiw");
    assert_eq!(commands.mode(), Mode::VisualCharacter);
    assert_eq!(commands.visual_anchor(), Some(4));
    assert_eq!(commands.cursor(), 6);
    keys(&mut commands, &mut document, "d");
    assert_eq!(document.owned_text(), "one  three");

    let mut document = Document::new("one two three");
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut document, "wvawy");
    assert_eq!(commands.register('0').unwrap().text, "two ");
}

#[test]
fn operator_visual_row_motions_require_layout_and_stay_characterwise() {
    let mut document = Document::new("one two three");
    let mut commands = CommandInterpreter::new();
    let snapshot = layout_snapshot(&document, 55.0);
    let mut context =
        LayoutCommandContext::new(&snapshot, true, Viewport::new(0.0, 500.0).unwrap());

    for command in ['d', 'g', 'j'] {
        layout_key(
            &mut commands,
            &mut document,
            &mut context,
            Key::Char(command),
        );
    }
    assert_eq!(document.owned_text(), "two three");
    assert!(document.undo());
    assert_eq!(document.owned_text(), "one two three");

    let mut document = Document::new("one two three");
    let mut commands = CommandInterpreter::new();
    let headless = keys(&mut commands, &mut document, "dgj");
    assert!(matches!(
        headless.status,
        CommandStatus::Unsupported(message) if message.contains("requires layout context")
    ));
    assert_eq!(document.owned_text(), "one two three");
}

#[test]
fn operator_visual_row_edges_use_exact_soft_row_boundaries() {
    let mut document = Document::new("one two three");
    let mut commands = CommandInterpreter::new();
    assert!(commands.set_cursor(&document, 6));
    let snapshot = layout_snapshot(&document, 55.0);
    let mut context =
        LayoutCommandContext::new(&snapshot, true, Viewport::new(0.0, 500.0).unwrap());

    for command in ['d', 'g', '0'] {
        layout_key(
            &mut commands,
            &mut document,
            &mut context,
            Key::Char(command),
        );
    }
    assert_eq!(document.owned_text(), "one o three");
}

#[test]
fn unsupported_normal_u_keeps_encoded_history_and_visual_uppercase() {
    for (source, encoding, format) in [
        (b"__bold__".to_vec(), Encoding::Utf8, Format::Markdown),
        (b"caf\xe9".to_vec(), Encoding::Latin1, Format::PlainText),
        (
            vec![0xff, 0xfe, b'a', 0, b'b', 0],
            Encoding::Utf16Le,
            Format::PlainText,
        ),
    ] {
        let mut document = Document::from_bytes(source.clone(), encoding, format).unwrap();
        let mut commands = CommandInterpreter::new();
        keys(&mut commands, &mut document, "rX");
        let edited = document.source_bytes();
        let revision = document.revision();
        let output = key(&mut commands, &mut document, Key::Char('U'));
        assert!(matches!(output.status, CommandStatus::Unsupported(_)));
        assert_eq!(document.revision(), revision);
        assert_eq!(document.source_bytes(), edited);
        keys(&mut commands, &mut document, "u");
        assert_eq!(document.source_bytes(), source);
        key(&mut commands, &mut document, Key::Ctrl('r'));
        assert_eq!(document.source_bytes(), edited);
    }
    let mut document = Document::new("one two");
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut document, "vllU");
    assert_eq!(document.owned_text(), "ONE two");
    keys(&mut commands, &mut document, "u");
    assert_eq!(document.owned_text(), "one two");
}

#[test]
fn visual_gv_exchanges_current_and_previous_directed_selections() {
    let mut document = Document::new("one\ntwo\nthree");
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut document, "vly");
    assert_eq!(commands.last_visual.unwrap().mode, Mode::VisualCharacter);

    keys(&mut commands, &mut document, "GVk");
    let current = VisualMemory {
        exclusive: false,
        mode: commands.mode,
        anchor: commands.visual_anchor.unwrap(),
        active: commands.cursor,
        to_line_end: commands.visual_to_line_end,
        block: None,
    };
    let previous = commands.last_visual.unwrap();
    keys(&mut commands, &mut document, "gv");
    assert_eq!(commands.mode(), previous.mode);
    assert_eq!(commands.visual_anchor, Some(previous.anchor));
    assert_eq!(commands.cursor(), previous.active);
    assert_eq!(commands.last_visual, Some(current));

    keys(&mut commands, &mut document, "gv");
    assert_eq!(commands.mode(), current.mode);
    assert_eq!(commands.visual_anchor, Some(current.anchor));
    assert_eq!(commands.cursor(), current.active);
}

#[test]
fn escape_cancels_visual_subcommands_without_discarding_the_selection() {
    let mut document = Document::new("abcdef");
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut document, "vlf");
    let cancelled = key(&mut commands, &mut document, Key::Escape);
    assert_eq!(cancelled.status, CommandStatus::Cancelled);
    assert!(!cancelled.mode_changed);
    assert_eq!(commands.mode(), Mode::VisualCharacter);
    keys(&mut commands, &mut document, "x");
    assert_eq!(document.owned_text(), "cdef");

    let mut document = Document::new("one\ntwo");
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut document, "Vg");
    key(&mut commands, &mut document, Key::Escape);
    assert_eq!(commands.mode(), Mode::VisualLine);
    keys(&mut commands, &mut document, "x");
    assert_eq!(document.owned_text(), "two");

    let mut document = Document::new("abcdef");
    let mut commands = CommandInterpreter::new();
    let snapshot = layout_snapshot(&document, 500.0);
    let mut context =
        LayoutCommandContext::new(&snapshot, true, Viewport::new(0.0, 500.0).unwrap());
    for input in [Key::Ctrl('v'), Key::Char('l'), Key::Char('f')] {
        layout_key(&mut commands, &mut document, &mut context, input);
    }
    let cancelled = layout_key(&mut commands, &mut document, &mut context, Key::Escape);
    assert!(!cancelled.mode_changed);
    assert_eq!(commands.mode(), Mode::VisualBlock);
    layout_key(&mut commands, &mut document, &mut context, Key::Char('d'));
    assert_eq!(document.owned_text(), "cdef");

    let mut document = Document::new("abcdef");
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut document, "vl3");
    key(&mut commands, &mut document, Key::Escape);
    assert_eq!(
        commands.mode(),
        Mode::Normal,
        "a count alone is not a subcommand"
    );
}
