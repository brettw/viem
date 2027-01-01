use super::*;

#[test]
fn dot_repeats_simple_delete_and_insert_changes() {
    let mut document = Document::new("abcdef");
    let mut commands = CommandInterpreter::new();

    keys(&mut commands, &mut document, "x2l.");
    assert_eq!(document.owned_text(), "bcef");

    let mut document = Document::new("one");
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut document, "A!");
    key(&mut commands, &mut document, Key::Escape);
    keys(&mut commands, &mut document, ".");
    assert_eq!(document.owned_text(), "one!!");
}

#[test]
fn dot_repeats_operator_change_indent_and_case_recipes() {
    let mut document = Document::new("one two three four");
    let mut commands = CommandInterpreter::new();
    commands
        .set_indentation_defaults(crate::document::IndentationOptions {
            shiftwidth: 4,
            ..Default::default()
        })
        .unwrap();
    keys(&mut commands, &mut document, "dw.");
    assert_eq!(document.owned_text(), "three four");
    keys(&mut commands, &mut document, "2.");
    assert_eq!(document.owned_text(), "");
    keys(&mut commands, &mut document, "u");
    assert_eq!(
        document.owned_text(),
        "three four",
        "one dot is one undo unit"
    );

    let mut document = Document::new("one two three four");
    let mut commands = CommandInterpreter::new();
    commands
        .set_indentation_defaults(crate::document::IndentationOptions {
            shiftwidth: 4,
            ..Default::default()
        })
        .unwrap();
    keys(&mut commands, &mut document, "cwX");
    key(&mut commands, &mut document, Key::Escape);
    keys(&mut commands, &mut document, "w.");
    assert_eq!(document.owned_text(), "X X three four");
    keys(&mut commands, &mut document, "u");
    assert_eq!(document.owned_text(), "X two three four");

    let mut document = Document::new("a\nb");
    let mut commands = CommandInterpreter::new();
    commands
        .set_indentation_defaults(crate::document::IndentationOptions {
            shiftwidth: 4,
            ..Default::default()
        })
        .unwrap();
    keys(&mut commands, &mut document, ">>j.");
    assert_eq!(document.owned_text(), "    a\n    b");

    let mut document = Document::new("one two");
    let mut commands = CommandInterpreter::new();
    commands
        .set_indentation_defaults(crate::document::IndentationOptions {
            shiftwidth: 4,
            ..Default::default()
        })
        .unwrap();
    keys(&mut commands, &mut document, "gUiww.");
    assert_eq!(document.owned_text(), "ONE TWO");

    let mut document = Document::new("one two");
    let mut commands = CommandInterpreter::new();
    commands
        .set_indentation_defaults(crate::document::IndentationOptions {
            shiftwidth: 4,
            ..Default::default()
        })
        .unwrap();
    keys(&mut commands, &mut document, "\"adw.");
    assert_eq!(document.owned_text(), "");
    assert_eq!(commands.register('a').unwrap().text, "two");
    keys(&mut commands, &mut document, "u");
    assert_eq!(document.owned_text(), "two");
}

#[test]
fn visual_dollar_repeat_extends_to_the_target_line_end() {
    let mut document = Document::new("ab\ncdef\nXX\nuvwxyz\nTAIL");
    let mut commands = CommandInterpreter::new();

    keys(&mut commands, &mut document, "v$jrQ");
    assert_eq!(document.owned_text(), "QQ\nQQQQ\nXX\nuvwxyz\nTAIL");
    assert!(commands.last_visual.unwrap().to_line_end);

    keys(&mut commands, &mut document, "2j9.");
    assert_eq!(document.owned_text(), "QQ\nQQQQ\nQQ\nQQQQQQ\nTAIL");
    assert!(
        document.undo(),
        "one repeated Visual replace is one undo unit"
    );
    assert_eq!(document.owned_text(), "QQ\nQQQQ\nXX\nuvwxyz\nTAIL");
}

#[test]
fn dot_repeats_visual_line_change_and_replace_shapes() {
    let mut document = Document::new("aa\nbb\ncc\ndd\nee\nff");
    let mut commands = CommandInterpreter::new();

    keys(&mut commands, &mut document, "VjcX");
    key(&mut commands, &mut document, Key::Escape);
    assert_eq!(document.owned_text(), "X\ncc\ndd\nee\nff");
    keys(&mut commands, &mut document, "j4.");
    assert_eq!(document.owned_text(), "X\nX\nee\nff");
    assert!(
        document.undo(),
        "the repeated change and insert are one unit"
    );
    assert_eq!(document.owned_text(), "X\ncc\ndd\nee\nff");

    let mut document = Document::new("abc\ndefgh\nijkl\nmnop\nqrst");
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut document, "VjrX2j5.");
    assert_eq!(document.owned_text(), "XXX\nXXXXX\nXXXX\nXXXX\nqrst");
}

#[test]
fn empty_insert_and_failed_backward_deletions_replace_stale_dot_with_noop() {
    for deletion in [
        None,
        Some(Key::Backspace),
        Some(Key::Ctrl('w')),
        Some(Key::Ctrl('u')),
    ] {
        let mut document = Document::new("abcd");
        let mut commands = CommandInterpreter::new();
        keys(&mut commands, &mut document, "x");
        assert_eq!(document.owned_text(), "bcd");

        keys(&mut commands, &mut document, "i");
        if let Some(deletion_key) = deletion {
            let output = key(&mut commands, &mut document, deletion_key);
            assert!(!output.document_changed);
        }
        key(&mut commands, &mut document, Key::Escape);
        assert!(matches!(
            commands.last_repeat.as_ref(),
            Some(RepeatAction::Insert {
                program,
                ..
            }) if program.steps.is_empty()
        ));

        keys(&mut commands, &mut document, ".");
        assert_eq!(
            document.owned_text(),
            "bcd",
            "failed deletion: {deletion:?}"
        );
        assert!(document.undo(), "only the seeded delete is undoable");
        assert_eq!(document.owned_text(), "abcd");
        assert!(!document.undo());
    }
}

#[test]
fn insert_edit_program_replays_preexisting_backspace_delete_and_ctrl_w() {
    let mut document = Document::new("abcd efgh");
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut document, "lli");
    key(&mut commands, &mut document, Key::Backspace);
    key(&mut commands, &mut document, Key::Escape);
    keys(&mut commands, &mut document, "w.");
    assert_eq!(document.owned_text(), "acdefgh");
    assert!(document.undo());
    assert_eq!(document.owned_text(), "acd efgh");

    let mut document = Document::new("abcd efgh");
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut document, "i");
    key(&mut commands, &mut document, Key::Delete);
    keys(&mut commands, &mut document, "Q");
    key(&mut commands, &mut document, Key::Escape);
    keys(&mut commands, &mut document, "w.");
    assert_eq!(document.owned_text(), "Qbcd Qfgh");

    let mut document = Document::new("one two three four");
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut document, "wea");
    key(&mut commands, &mut document, Key::Ctrl('w'));
    key(&mut commands, &mut document, Key::Escape);
    keys(&mut commands, &mut document, "e.");
    assert_eq!(document.owned_text(), "one   four");
}

#[test]
fn insert_program_preserves_hard_breaks_and_ctrl_u_on_dot() {
    use crate::document::{Encoding, Format};

    let mut document = Document::from_bytes_with_file_format(
        b"one\rtwo".to_vec(),
        Encoding::Utf8,
        Format::PlainText,
        FileFormat::Mac,
    )
    .unwrap();
    let mut commands = CommandInterpreter::new();

    keys(&mut commands, &mut document, "Afoo");
    key(&mut commands, &mut document, Key::Enter);
    keys(&mut commands, &mut document, "bar");
    key(&mut commands, &mut document, Key::Ctrl('u'));
    keys(&mut commands, &mut document, "Z");
    key(&mut commands, &mut document, Key::Escape);
    keys(&mut commands, &mut document, "j.");

    assert_eq!(document.source_bytes(), b"onefoo\rZ\rtwofoo\rZ\r");
    assert_eq!(document.addressable_hard_line_count(), 4);
    assert!(document.undo(), "the compound dot is one undo unit");
    assert_eq!(document.source_bytes(), b"onefoo\rZ\rtwo");
}

#[test]
fn failed_latin1_insert_is_omitted_and_cannot_revive_stale_dot() {
    use crate::document::{Encoding, Format};

    let mut document =
        Document::from_bytes(b"abcd".to_vec(), Encoding::Latin1, Format::PlainText).unwrap();
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut document, "x");
    keys(&mut commands, &mut document, "i");
    let failed = commands.handle(&mut document, InputEvent::text("😀"));
    assert!(matches!(
        failed,
        Err(DocumentError::UnrepresentableCharacter {
            encoding: Encoding::Latin1,
            ..
        })
    ));
    assert_eq!(document.source_bytes(), b"bcd");
    key(&mut commands, &mut document, Key::Escape);
    keys(&mut commands, &mut document, ".");
    assert_eq!(document.source_bytes(), b"bcd");
    assert!(document.undo());
    assert_eq!(document.source_bytes(), b"abcd");
}

#[test]
fn edit_mode_motion_rebuilds_dot_from_only_the_post_motion_fragment() {
    let mut document = Document::new("abcd efgh");
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut document, "iX");
    key(&mut commands, &mut document, Key::Right);
    commands
        .handle(&mut document, InputEvent::text("β"))
        .unwrap();
    key(&mut commands, &mut document, Key::Escape);
    assert_eq!(document.owned_text(), "Xaβbcd efgh");
    assert!(commands.set_cursor(&document, document.owned_text().find('e').unwrap()));
    key(&mut commands, &mut document, Key::Char('.'));
    assert_eq!(document.owned_text(), "Xaβbcd βefgh");

    let mut document = Document::new("ab\ncd");
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut document, "iX");
    let snapshot = layout_snapshot(&document, 500.0);
    let mut context =
        LayoutCommandContext::new(&snapshot, true, Viewport::new(0.0, 500.0).unwrap());
    layout_key(&mut commands, &mut document, &mut context, Key::Down);
    keys(&mut commands, &mut document, "Y");
    key(&mut commands, &mut document, Key::Escape);
    assert!(commands.set_cursor(&document, 0));
    key(&mut commands, &mut document, Key::Char('.'));
    assert!(document.owned_text().starts_with('Y'));
    assert!(!document.owned_text().starts_with("XY"));
}

#[test]
fn ctrl_o_normal_change_owns_dot_until_later_inserted_text() {
    let mut document = Document::new("abcd efgh");
    let mut commands = CommandInterpreter::new();
    key(&mut commands, &mut document, Key::Char('i'));
    key(&mut commands, &mut document, Key::Ctrl('o'));
    key(&mut commands, &mut document, Key::Char('x'));
    assert_eq!(commands.mode(), Mode::Insert);
    key(&mut commands, &mut document, Key::Escape);
    assert!(commands.set_cursor(&document, document.owned_text().find('e').unwrap()));
    key(&mut commands, &mut document, Key::Char('.'));
    assert_eq!(document.owned_text(), "bcd fgh");

    let mut document = Document::new("abcd efgh");
    let mut commands = CommandInterpreter::new();
    key(&mut commands, &mut document, Key::Char('i'));
    key(&mut commands, &mut document, Key::Ctrl('o'));
    key(&mut commands, &mut document, Key::Char('x'));
    commands
        .handle(&mut document, InputEvent::text("β"))
        .unwrap();
    key(&mut commands, &mut document, Key::Escape);
    assert!(commands.set_cursor(&document, document.owned_text().find('e').unwrap()));
    key(&mut commands, &mut document, Key::Char('.'));
    assert_eq!(document.owned_text(), "βbcd βefgh");
}
