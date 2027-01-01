use super::*;

#[test]
fn visual_block_dot_replays_two_by_two_operators_and_ignores_dot_count() {
    let mut document = Document::new("abcd\nefgh\nqrst\nuvwx");
    let mut commands = CommandInterpreter::new();
    layout_keys(
        &mut commands,
        &mut document,
        500.0,
        &[
            Key::Ctrl('v'),
            Key::Char('l'),
            Key::Char('j'),
            Key::Char('d'),
        ],
    );
    assert_eq!(document.owned_text(), "cd\ngh\nqrst\nuvwx");
    let after_source = document.owned_text();
    assert!(commands.set_cursor(&document, document.owned_text().find("qrst").unwrap()));
    let repeated = layout_keys(
        &mut commands,
        &mut document,
        500.0,
        &[Key::Char('9'), Key::Char('9'), Key::Char('.')],
    );
    assert_eq!(document.owned_text(), "cd\ngh\nst\nwx");
    assert!(
        !repeated.mode_changed,
        "dot never exposes its synthetic Visual mode"
    );
    assert_eq!(commands.register('"').unwrap().text, "qr\nuv");
    assert!(
        document.undo(),
        "the repeated multi-row edit is one undo unit"
    );
    assert_eq!(document.owned_text(), after_source);

    let mut document = Document::new("ab12\ncd34\nef56\ngh78");
    let mut commands = CommandInterpreter::new();
    layout_keys(
        &mut commands,
        &mut document,
        500.0,
        &[
            Key::Ctrl('v'),
            Key::Char('l'),
            Key::Char('j'),
            Key::Char('r'),
            Key::Char('X'),
        ],
    );
    assert!(commands.set_cursor(&document, document.owned_text().find("ef56").unwrap()));
    layout_keys(&mut commands, &mut document, 500.0, &[Key::Char('.')]);
    assert_eq!(document.owned_text(), "XX12\nXX34\nXX56\nXX78");

    let mut document = Document::new("ab12\ncd34\nef56\ngh78");
    let mut commands = CommandInterpreter::new();
    layout_keys(
        &mut commands,
        &mut document,
        500.0,
        &[
            Key::Ctrl('v'),
            Key::Char('l'),
            Key::Char('j'),
            Key::Char('U'),
        ],
    );
    assert!(commands.set_cursor(&document, document.owned_text().find("ef56").unwrap()));
    layout_keys(&mut commands, &mut document, 500.0, &[Key::Char('.')]);
    assert_eq!(document.owned_text(), "AB12\nCD34\nEF56\nGH78");
}

#[test]
fn visual_block_dot_rehits_one_cell_proportional_geometry() {
    let mut document = Document::new("i\ni\nW\nW");
    let mut commands = CommandInterpreter::new();
    layout_keys(
        &mut commands,
        &mut document,
        500.0,
        &[
            Key::Ctrl('v'),
            Key::Char('j'),
            Key::Char('r'),
            Key::Char('X'),
        ],
    );
    assert_eq!(document.owned_text(), "X\nX\nW\nW");
    assert!(commands.set_cursor(&document, document.owned_text().find('W').unwrap()));
    layout_keys(&mut commands, &mut document, 500.0, &[Key::Char('.')]);
    assert_eq!(
        document.owned_text(),
        "X\nX\nX\nX",
        "a zero endpoint span still includes each wide destination item"
    );
}

#[test]
fn visual_block_dot_preserves_counted_shift_and_maxcol_intent() {
    let mut document = Document::new("ab\ncd\nef\ngh");
    let mut commands = CommandInterpreter::new();
    commands
        .set_indentation_defaults(crate::document::IndentationOptions {
            shiftwidth: 4,
            ..Default::default()
        })
        .unwrap();
    layout_keys(
        &mut commands,
        &mut document,
        500.0,
        &[
            Key::Ctrl('v'),
            Key::Char('j'),
            Key::Char('2'),
            Key::Char('>'),
        ],
    );
    assert!(commands.set_cursor(&document, document.owned_text().find("ef").unwrap()));
    layout_keys(
        &mut commands,
        &mut document,
        500.0,
        &[Key::Char('7'), Key::Char('.')],
    );
    assert_eq!(
        document.owned_text(),
        "        ab\n        cd\n        ef\n        gh"
    );

    let mut document = Document::new("ab\ncde\nwxyz\nmnopq");
    let mut commands = CommandInterpreter::new();
    commands
        .set_indentation_defaults(crate::document::IndentationOptions {
            shiftwidth: 4,
            ..Default::default()
        })
        .unwrap();
    layout_keys(
        &mut commands,
        &mut document,
        500.0,
        &[
            Key::Ctrl('v'),
            Key::Char('$'),
            Key::Char('j'),
            Key::Char('d'),
        ],
    );
    assert_eq!(document.owned_text(), "\n\nwxyz\nmnopq");
    assert!(commands.set_cursor(&document, document.owned_text().find("wxyz").unwrap()));
    layout_keys(&mut commands, &mut document, 500.0, &[Key::Char('.')]);
    assert_eq!(
        document.owned_text(),
        "\n\n\n",
        "MAXCOL is resolved against each longer destination row"
    );

    let mut document = Document::new("ab\ncde\nwxyz\nmnopq");
    let mut commands = CommandInterpreter::new();
    commands
        .set_indentation_defaults(crate::document::IndentationOptions {
            shiftwidth: 4,
            ..Default::default()
        })
        .unwrap();
    layout_keys(
        &mut commands,
        &mut document,
        500.0,
        &[
            Key::Ctrl('v'),
            Key::Char('$'),
            Key::Char('h'),
            Key::Char('j'),
            Key::Char('d'),
        ],
    );
    assert_eq!(document.owned_text(), "b\nde\nwxyz\nmnopq");
    assert!(commands.set_cursor(&document, document.owned_text().find("wxyz").unwrap()));
    layout_keys(&mut commands, &mut document, 500.0, &[Key::Char('.')]);
    assert_eq!(document.owned_text(), "b\nde\nxyz\nnopq");
}

#[test]
fn visual_block_dot_replays_insert_append_and_change_on_short_rows() {
    let mut document = Document::new("abcd\nefgh\nwxyz\nx");
    let mut commands = CommandInterpreter::new();
    assert!(commands.set_cursor(&document, 2));
    layout_keys(
        &mut commands,
        &mut document,
        500.0,
        &[
            Key::Ctrl('v'),
            Key::Char('l'),
            Key::Char('j'),
            Key::Char('2'),
            Key::Char('I'),
        ],
    );
    commands
        .handle(&mut document, InputEvent::Text("Q".into()))
        .unwrap();
    key(&mut commands, &mut document, Key::Escape);
    assert_eq!(document.owned_text(), "abQQcd\nefQQgh\nwxyz\nx");
    let after_source = document.owned_text();
    assert!(commands.set_cursor(&document, document.owned_text().find("wxyz").unwrap() + 2));
    layout_keys(
        &mut commands,
        &mut document,
        500.0,
        &[Key::Char('8'), Key::Char('.')],
    );
    assert_eq!(document.owned_text(), "abQQcd\nefQQgh\nwxQQyz\nx");
    assert!(document.undo());
    assert_eq!(document.owned_text(), after_source);

    let mut document = Document::new("abcd\nefgh\nwxyz\nx");
    let mut commands = CommandInterpreter::new();
    assert!(commands.set_cursor(&document, 2));
    layout_keys(
        &mut commands,
        &mut document,
        500.0,
        &[
            Key::Ctrl('v'),
            Key::Char('l'),
            Key::Char('j'),
            Key::Char('2'),
            Key::Char('A'),
        ],
    );
    commands
        .handle(&mut document, InputEvent::Text("Q".into()))
        .unwrap();
    key(&mut commands, &mut document, Key::Escape);
    assert_eq!(document.owned_text(), "abcdQQ\nefghQQ\nwxyz\nx");
    assert!(commands.set_cursor(&document, document.owned_text().find("wxyz").unwrap() + 2));
    layout_keys(&mut commands, &mut document, 500.0, &[Key::Char('.')]);
    assert_eq!(document.owned_text(), "abcdQQ\nefghQQ\nwxyzQQ\nxQQ");

    let mut document = Document::new("abcd\nefgh\nwxyz\nx");
    let mut commands = CommandInterpreter::new();
    assert!(commands.set_cursor(&document, 2));
    layout_keys(
        &mut commands,
        &mut document,
        500.0,
        &[
            Key::Ctrl('v'),
            Key::Char('l'),
            Key::Char('j'),
            Key::Char('3'),
            Key::Char('c'),
        ],
    );
    commands
        .handle(&mut document, InputEvent::Text("Z".into()))
        .unwrap();
    key(&mut commands, &mut document, Key::Escape);
    assert_eq!(document.owned_text(), "abZ\nefZ\nwxyz\nx");
    assert!(commands.set_cursor(&document, document.owned_text().find("wxyz").unwrap() + 2));
    layout_keys(&mut commands, &mut document, 500.0, &[Key::Char('.')]);
    assert_eq!(
        document.owned_text(),
        "abZ\nefZ\nwxZ\nx",
        "block change skips a destination row that does not reach the rectangle"
    );
}

#[test]
fn visual_block_put_dot_repeats_delete_with_p_and_black_hole_with_upper_p() {
    let mut document = Document::new("ab12\ncd34\nef56\ngh78");
    let mut commands = CommandInterpreter::new();
    commands
        .registers
        .yank(Some('a'), RegisterValue::characterwise("Q"));
    layout_keys(
        &mut commands,
        &mut document,
        500.0,
        &[
            Key::Ctrl('v'),
            Key::Char('l'),
            Key::Char('j'),
            Key::Char('"'),
            Key::Char('a'),
            Key::Char('p'),
        ],
    );
    assert_eq!(document.owned_text(), "Q12\nQ34\nef56\ngh78");
    assert!(commands.set_cursor(&document, document.owned_text().find("ef56").unwrap()));
    layout_keys(&mut commands, &mut document, 500.0, &[Key::Char('.')]);
    assert_eq!(document.owned_text(), "Q12\nQ34\n56\n78");
    assert_eq!(commands.register('"').unwrap().text, "ef\ngh");

    let mut document = Document::new("ab12\ncd34\nef56\ngh78");
    let mut commands = CommandInterpreter::new();
    commands
        .registers
        .yank(Some('a'), RegisterValue::characterwise("Q"));
    commands
        .registers
        .yank(None, RegisterValue::characterwise("seed"));
    layout_keys(
        &mut commands,
        &mut document,
        500.0,
        &[
            Key::Ctrl('v'),
            Key::Char('l'),
            Key::Char('j'),
            Key::Char('"'),
            Key::Char('a'),
            Key::Char('P'),
        ],
    );
    assert_eq!(commands.register('"').unwrap().text, "seed");
    assert!(commands.set_cursor(&document, document.owned_text().find("ef56").unwrap()));
    layout_keys(&mut commands, &mut document, 500.0, &[Key::Char('.')]);
    assert_eq!(document.owned_text(), "Q12\nQ34\n56\n78");
    assert_eq!(
        commands.register('"').unwrap().text,
        "seed",
        "P records a black-hole block deletion for dot"
    );
}

#[test]
fn visual_block_dot_replays_join_and_g_join() {
    let mut document = Document::new("a\nb\nc\nd");
    let mut commands = CommandInterpreter::new();
    layout_keys(
        &mut commands,
        &mut document,
        500.0,
        &[Key::Ctrl('v'), Key::Char('j'), Key::Char('J')],
    );
    assert_eq!(document.owned_text(), "a b\nc\nd");
    assert!(commands.set_cursor(&document, document.owned_text().find("c\nd").unwrap()));
    layout_keys(&mut commands, &mut document, 500.0, &[Key::Char('.')]);
    assert_eq!(document.owned_text(), "a b\nc d");

    let mut document = Document::new("a\nb\nc\nd");
    let mut commands = CommandInterpreter::new();
    layout_keys(
        &mut commands,
        &mut document,
        500.0,
        &[
            Key::Ctrl('v'),
            Key::Char('j'),
            Key::Char('g'),
            Key::Char('J'),
        ],
    );
    assert_eq!(document.owned_text(), "ab\nc\nd");
    assert!(commands.set_cursor(&document, document.owned_text().find("c\nd").unwrap()));
    layout_keys(&mut commands, &mut document, 500.0, &[Key::Char('.')]);
    assert_eq!(document.owned_text(), "ab\ncd");
}

#[test]
fn visual_block_dot_rehits_wrapped_visual_rows() {
    let mut document = Document::new("aa aa aa aa aa aa aa aa aa aa");
    let mut commands = CommandInterpreter::new();
    let before = document.owned_text();
    layout_keys(
        &mut commands,
        &mut document,
        45.0,
        &[
            Key::Ctrl('v'),
            Key::Char('l'),
            Key::Char('j'),
            Key::Char('U'),
        ],
    );
    let after_source_uppercase = document
        .owned_text()
        .chars()
        .filter(|character| character.is_uppercase())
        .count();
    let destination = {
        let snapshot = layout_snapshot(&document, 45.0);
        assert!(snapshot.rows.len() >= 4);
        snapshot.rows[2]
            .clusters
            .first()
            .expect("the destination wrapped row contains text")
            .text_range
            .start
    };
    assert!(commands.set_cursor(&document, destination));
    let after_source = document.owned_text();
    layout_keys(&mut commands, &mut document, 45.0, &[Key::Char('.')]);
    assert!(
        document
            .owned_text()
            .chars()
            .filter(|character| character.is_uppercase())
            .count()
            > after_source_uppercase
    );
    assert!(document.undo());
    assert_eq!(document.owned_text(), after_source);
    assert!(document.undo());
    assert_eq!(document.owned_text(), before);
}

#[test]
fn visual_block_dot_encoding_failure_is_atomic() {
    let mut document =
        Document::from_bytes(b"a\nb".to_vec(), Encoding::Latin1, Format::PlainText).unwrap();
    let mut commands = CommandInterpreter::new();
    let repeat = RepeatAction::VisualBlock(VisualBlockRepeat {
        shape: VisualBlockRepeatShape {
            visual_row_count: 2,
            endpoint_x_span_bits: 0.0_f32.to_bits(),
            to_line_end: false,
        },
        action: VisualBlockRepeatAction::Insert {
            kind: VisualBlockInsertKind::Insert,
            payload: "😀".to_owned(),
            literal_ranges: Vec::new(),
            cancel_collection: false,
            application_count: 1,
            register: None,
        },
    });
    commands.last_repeat = Some(repeat.clone());
    let revision = document.revision();
    let snapshot = layout_snapshot(&document, 500.0);
    let mut context =
        LayoutCommandContext::new(&snapshot, true, Viewport::new(0.0, 500.0).unwrap());

    let result =
        commands.handle_with_layout(&mut document, InputEvent::Key(Key::Char('.')), &mut context);
    assert!(matches!(
        result,
        Err(DocumentError::UnrepresentableCharacter {
            encoding: Encoding::Latin1,
            ..
        })
    ));
    assert_eq!(document.owned_text(), "a\nb");
    assert_eq!(document.source_bytes(), b"a\nb");
    assert_eq!(document.revision(), revision);
    assert_eq!(commands.mode(), Mode::Normal);
    assert_eq!(commands.last_repeat, Some(repeat));
    assert!(!document.undo());
}

#[test]
fn counts_before_visual_entry_select_characters_lines_newlines_and_block_width() {
    let mut document = Document::new("abcdef");
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut document, "3vd");
    assert_eq!(document.owned_text(), "def");

    let mut document = Document::new("ab\ncd");
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut document, "3vd");
    assert_eq!(document.owned_text(), "cd");

    let mut document = Document::new("a\nb\nc\nd");
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut document, "3Vd");
    assert_eq!(document.owned_text(), "d");

    let mut document = Document::new("abcdef");
    let mut commands = CommandInterpreter::new();
    let snapshot = layout_snapshot(&document, 500.0);
    let mut context =
        LayoutCommandContext::new(&snapshot, true, Viewport::new(0.0, 500.0).unwrap());
    for input in [Key::Char('3'), Key::Ctrl('v'), Key::Char('d')] {
        layout_key(&mut commands, &mut document, &mut context, input);
    }
    assert_eq!(document.owned_text(), "def");
}

#[test]
fn counted_visual_restart_multiplies_block_width_and_height_in_layout_space() {
    let mut document =
        Document::new("iiiiiiii\niiiiiiii\niiiiiiii\niiiiiiii\niiiiiiii\niiiiiiii\niiiiiiii");
    let mut commands = CommandInterpreter::new();
    let snapshot = layout_snapshot(&document, 500.0);
    let mut context =
        LayoutCommandContext::new(&snapshot, true, Viewport::new(0.0, 500.0).unwrap());
    for key in [
        Key::Ctrl('v'),
        Key::Char('l'),
        Key::Char('j'),
        Key::Char('y'),
    ] {
        layout_key(&mut commands, &mut document, &mut context, key);
    }
    assert_eq!(commands.register('0').unwrap().text, "ii\nii");
    assert!(commands.set_cursor(&document, nth_line_start(&document.owned_text(), 3)));
    layout_key(&mut commands, &mut document, &mut context, Key::Char('2'));
    assert!(commands.requires_layout_for_input(&document, &InputEvent::Key(Key::Char('v')), None,));

    layout_key(&mut commands, &mut document, &mut context, Key::Char('v'));
    assert_eq!(commands.mode(), Mode::VisualBlock);
    let resolved = commands.resolved_visual_block(&document, &context).unwrap();
    assert_eq!(resolved.rows.len(), 4);
    let counts = resolved
        .range_set
        .segments
        .iter()
        .map(|segment| segment.grapheme_count)
        .collect::<Vec<_>>();
    assert_eq!(counts, vec![4; 4]);
}

#[test]
fn rejected_visual_block_literal_lf_restores_selection_and_repeat_state() {
    let mut document = Document::from_bytes_with_file_format(
        b"ab\r\ncd".to_vec(),
        Encoding::Utf8,
        Format::Markdown,
        FileFormat::Dos,
    )
    .unwrap();
    let mut commands = CommandInterpreter::new();
    commands.last_repeat = Some(RepeatAction::Noop);
    commands
        .registers
        .yank(Some('a'), RegisterValue::characterwise("KEEP"));
    let snapshot = layout_snapshot(&document, 500.0);
    let mut context =
        LayoutCommandContext::new(&snapshot, true, Viewport::new(0.0, 500.0).unwrap());
    for input in [Key::Ctrl('v'), Key::Char('j'), Key::Char('r')] {
        layout_key(&mut commands, &mut document, &mut context, input);
    }
    let selection = commands.visual_block.clone();
    let revision = document.revision();

    let failed =
        commands.handle_with_layout(&mut document, InputEvent::Text("\n".into()), &mut context);
    assert_eq!(failed, Err(DocumentError::FormattedPayloadCannotReproject));
    assert_eq!(document.source_bytes(), b"ab\r\ncd");
    assert_eq!(document.revision(), revision);
    assert_eq!(commands.mode(), Mode::VisualBlock);
    assert_eq!(commands.visual_block, selection);
    assert_eq!(commands.pending, Pending::None);
    assert_eq!(commands.last_repeat, Some(RepeatAction::Noop));
    assert_eq!(commands.register('a').unwrap().text, "KEEP");
    assert!(!document.undo());
}
