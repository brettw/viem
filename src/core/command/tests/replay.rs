use super::*;

#[test]
fn macro_enter_puts_a_literal_carriage_return_not_a_hard_break() {
    let mut document = Document::new("ab");
    let mut commands = CommandInterpreter::new();
    commands
        .registers
        .set_macro('a', vec![InputEvent::Key(Key::Enter)]);
    assert_eq!(commands.register('a').unwrap().text, "<Enter>");

    let put = keys(&mut commands, &mut document, "\"ap");
    assert_eq!(put.status, CommandStatus::Complete);
    assert_eq!(document.owned_text(), "a\rb");
    assert_eq!(document.hard_line_snapshot().line_count(), 1);
    assert!(commands
        .register('a')
        .unwrap()
        .hard_break_offsets()
        .is_empty());

    keys(&mut commands, &mut document, "u");
    assert_eq!(document.owned_text(), "ab");

    let mut mac = Document::from_bytes_with_file_format(
        b"a\rb".to_vec(),
        Encoding::Utf8,
        Format::PlainText,
        FileFormat::Mac,
    )
    .unwrap();
    let mut commands = CommandInterpreter::new();
    commands
        .registers
        .set_macro('a', vec![InputEvent::Key(Key::Enter)]);
    keys(&mut commands, &mut mac, "\"a");
    let rejected = commands.handle(&mut mac, InputEvent::key('p'));
    assert_eq!(
        rejected,
        Err(DocumentError::UnrepresentableFormattedCharacter {
            format: Format::PlainText,
            character: '\r',
        })
    );
    assert_eq!(mac.source_bytes(), b"a\rb");
    assert!(!mac.undo());
}

#[test]
fn maximum_count_noop_macro_is_rejected_by_typed_event_budget() {
    let mut document = Document::new("abc");
    let mut commands = CommandInterpreter::new();
    commands
        .registers
        .set_macro('a', vec![InputEvent::key('h')]);
    let revision = document.revision();

    let output = keys(&mut commands, &mut document, &format!("{}@a", usize::MAX));
    assert_eq!(
        output.status,
        CommandStatus::CountError(CountError::ReplayEventBudgetExceeded {
            count: usize::MAX,
            events_per_iteration: 1,
            limit: MACRO_REPLAY_EVENT_LIMIT,
        })
    );
    assert_eq!(commands.cursor(), 0);
    assert_eq!(commands.last_macro, None);
    assert_eq!(document.owned_text(), "abc");
    assert_eq!(document.revision(), revision);
    assert!(!document.undo());
}

#[test]
fn ex_command_line_edits_at_grapheme_boundaries_and_recalls_history() {
    let mut document = Document::new("text");
    let mut commands = CommandInterpreter::new();

    keys(&mut commands, &mut document, ":");
    assert_eq!(commands.command_line_kind(), Some(CommandLineKind::Ex));
    commands
        .handle(&mut document, InputEvent::text("set wrxp"))
        .unwrap();
    key(&mut commands, &mut document, Key::Left);
    key(&mut commands, &mut document, Key::Left);
    key(&mut commands, &mut document, Key::Delete);
    keys(&mut commands, &mut document, "a");
    assert_eq!(commands.command_line(), Some("set wrap"));
    assert_eq!(commands.command_line_cursor(), Some(7));
    key(&mut commands, &mut document, Key::Enter);
    assert!(commands.wrap_option());

    keys(&mut commands, &mut document, ":");
    key(&mut commands, &mut document, Key::Up);
    assert_eq!(commands.command_line(), Some("set wrap"));
    key(&mut commands, &mut document, Key::Down);
    assert_eq!(commands.command_line(), Some(""));
    key(&mut commands, &mut document, Key::Escape);
}

#[test]
fn uppercase_zz_rejects_operator_pending_cancels_and_obeys_read_only() {
    let mut document = Document::new("one two");
    let mut commands = CommandInterpreter::new();
    key(&mut commands, &mut document, Key::Char('Z'));
    assert_eq!(
        key(&mut commands, &mut document, Key::Escape).status,
        CommandStatus::Cancelled
    );
    key(&mut commands, &mut document, Key::Char('d'));
    assert!(key(&mut commands, &mut document, Key::Char('Z'))
        .ex_outcome
        .is_none());
    assert_eq!(document.owned_text(), "one two");
    key(&mut commands, &mut document, Key::Escape);
    key(&mut commands, &mut document, Key::Char('Z'));
    let unsupported = key(&mut commands, &mut document, Key::Char('x'));
    assert!(matches!(unsupported.status, CommandStatus::Unsupported(_)));
    assert_eq!(document.owned_text(), "one two");
    document.set_read_only(true);
    key(&mut commands, &mut document, Key::Char('Z'));
    let failure = key(&mut commands, &mut document, Key::Char('Z'));
    assert_eq!(
        failure.status,
        CommandStatus::ExError(ExCommandError::Execute(ExExecuteError::ReadOnly))
    );
    assert!(failure.ex_outcome.is_none());
}

#[test]
fn ex_option_navigation_and_frontend_results_remain_typed() {
    let mut document = Document::new("one\ntwo");
    let mut commands = CommandInterpreter::new();

    keys(
        &mut commands,
        &mut document,
        ":set wrap ff=dos ffs=mac,unix",
    );
    let options = key(&mut commands, &mut document, Key::Enter);
    assert!(commands.wrap_option());
    assert_eq!(
        commands.fileformats_option(),
        &[FileFormat::Mac, FileFormat::Unix]
    );
    assert_eq!(document.file_format(), FileFormat::Dos);
    assert_eq!(options.ex_outcome.as_ref().unwrap().option_effects.len(), 3);

    keys(&mut commands, &mut document, ":2");
    let navigation = key(&mut commands, &mut document, Key::Enter);
    assert_eq!(commands.cursor(), 4);
    assert_eq!(
        navigation.ex_outcome.as_ref().unwrap().navigation,
        Some(ExNavigation::PhysicalSourceOffset(5))
    );

    keys(&mut commands, &mut document, ":write! copy.txt");
    let request = key(&mut commands, &mut document, Key::Enter);
    assert!(matches!(
        &request.ex_outcome.as_ref().unwrap().frontend_requests[0],
        ex_execute::ExFrontendRequest::File(ex_execute::ExFileRequest::Write {
            path: Some(path),
            force: true,
            ..
        }) if path == "copy.txt"
    ));
}

#[test]
fn ex_normal_executes_in_core_over_a_stable_range_and_groups_undo() {
    let mut document = Document::new("one\ntwo\n三");
    let mut commands = CommandInterpreter::new();

    keys(&mut commands, &mut document, ":%normal! A!");
    let output = key(&mut commands, &mut document, Key::Enter);

    assert_eq!(output.status, CommandStatus::Complete);
    assert!(output.document_changed);
    assert_eq!(document.owned_text(), "one!\ntwo!\n三!");
    assert_eq!(commands.mode(), Mode::Normal);
    assert!(output
        .ex_outcome
        .as_ref()
        .unwrap()
        .frontend_requests
        .is_empty());
    assert!(document.undo(), "the complete range is one undo unit");
    assert_eq!(document.owned_text(), "one\ntwo\n三");
    assert!(!document.undo());

    let mut document = Document::new("a\nb\nc");
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut document, ":%normal! OX");
    key(&mut commands, &mut document, Key::Enter);
    assert_eq!(
        document.owned_text(),
        "X\na\nX\nb\nX\nc",
        "new lines do not become additional range targets"
    );

    let mut document = Document::new("a\nb\nc\nd");
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut document, ":1,3normal! dd");
    key(&mut commands, &mut document, Key::Enter);
    assert_eq!(
        document.owned_text(),
        "d",
        "each originally targeted stable line is visited once"
    );
}

#[test]
fn ex_normal_aborts_incomplete_commands_and_retains_a_failing_prefix() {
    let mut document = Document::new("ab\ncd");
    let mut commands = CommandInterpreter::new();

    keys(&mut commands, &mut document, ":%normal! d");
    let incomplete = key(&mut commands, &mut document, Key::Enter);
    assert_eq!(incomplete.status, CommandStatus::Complete);
    assert_eq!(document.owned_text(), "ab\ncd");
    assert_eq!(commands.mode(), Mode::Normal);
    assert_eq!(commands.pending, Pending::None);

    keys(&mut commands, &mut document, ":%normal! xQ");
    let failure = key(&mut commands, &mut document, Key::Enter);
    assert!(matches!(failure.status, CommandStatus::Unsupported(_)));
    assert_eq!(
        document.owned_text(),
        "b\ncd",
        "the successful prefix remains while later range targets are not visited"
    );
    assert_eq!(commands.mode(), Mode::Normal);
    assert_eq!(commands.pending, Pending::None);
    assert!(
        document.undo(),
        "the retained prefix is still one undo unit"
    );
    assert_eq!(document.owned_text(), "ab\ncd");
    assert!(!document.undo());
}

#[test]
fn ex_normal_mapping_and_layout_boundaries_are_explicit() {
    let mut document = Document::new("text");
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut document, ":normal A!");
    let non_literal = key(&mut commands, &mut document, Key::Enter);
    assert_eq!(non_literal.status, CommandStatus::Complete);
    assert_eq!(
        document.owned_text(),
        "text!",
        "without a mapping layer, non-bang uses the same built-in path as normal!"
    );

    keys(&mut commands, &mut document, ":normal! H");
    let layout_only = key(&mut commands, &mut document, Key::Enter);
    assert!(matches!(
        layout_only.status,
        CommandStatus::Unsupported(ref message) if message.contains("viewport command")
    ));
    assert_eq!(document.owned_text(), "text!");
}

#[test]
fn ex_normal_composes_an_exact_outer_position_map() {
    let mut document = Document::new("one\ntwo\n三");
    let second_line = TextAnchor::new(
        document.text_point(4).unwrap(),
        Association::AfterInsertion,
        BoundaryAffinity::Downstream,
        DeletionRecovery::PreferFollowingThenPreceding,
    );
    let source_revision = document.revision();
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut document, ":%normal! A!");

    let (result, map) = document
        .capture_position_maps(|document| commands.handle(document, InputEvent::Key(Key::Enter)));
    let output = result.unwrap();

    assert_eq!(output.status, CommandStatus::Complete);
    assert_eq!(map.source_revision(), source_revision);
    assert_eq!(map.target_revision(), document.revision());
    assert_eq!(
        map.map_text_anchor(second_line)
            .unwrap()
            .value()
            .unwrap()
            .offset(),
        5
    );
    assert_eq!(document.owned_text(), "one!\ntwo!\n三!");
}

#[test]
fn ex_normal_encoding_failures_are_event_atomic_but_keep_prior_events() {
    use crate::document::{Encoding, Format};

    let mut document =
        Document::from_bytes(b"a\nb".to_vec(), Encoding::Latin1, Format::PlainText).unwrap();
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut document, ":%normal! A😀");
    let failure = key(&mut commands, &mut document, Key::Enter);
    assert!(matches!(failure.status, CommandStatus::Error(_)));
    assert_eq!(document.owned_text(), "a\nb");
    assert_eq!(document.source_bytes(), b"a\nb");
    assert!(!document.undo());
    assert_eq!(commands.mode(), Mode::Normal);

    let mut document =
        Document::from_bytes(b"a\nb".to_vec(), Encoding::Latin1, Format::PlainText).unwrap();
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut document, ":%normal! Aé😀");
    let failure = key(&mut commands, &mut document, Key::Enter);
    assert!(matches!(failure.status, CommandStatus::Error(_)));
    assert_eq!(document.owned_text(), "aé\nb");
    assert_eq!(document.source_bytes(), &[b'a', 0xe9, b'\n', b'b']);
    assert!(document.undo());
    assert_eq!(document.source_bytes(), b"a\nb");

    let mut document = Document::new("é\nβ");
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut document, ":%normal! A😀");
    let success = key(&mut commands, &mut document, Key::Enter);
    assert_eq!(success.status, CommandStatus::Complete);
    assert_eq!(document.owned_text(), "é😀\nβ😀");
}

#[test]
fn macro_document_errors_retain_controller_and_document_prefixes() {
    use crate::document::{Encoding, Format};

    let mut document =
        Document::from_bytes(b"abc".to_vec(), Encoding::Latin1, Format::PlainText).unwrap();
    let mut commands = CommandInterpreter::new();
    commands.registers.set_macro(
        'a',
        vec![
            InputEvent::key('i'),
            InputEvent::text("é"),
            InputEvent::text("😀"),
        ],
    );

    let output = keys(&mut commands, &mut document, "@a");
    assert!(matches!(
        output.status,
        CommandStatus::Error(ref message) if message.contains("successful prefix")
    ));
    assert_eq!(document.owned_text(), "éabc");
    assert_eq!(document.source_bytes(), &[0xe9, b'a', b'b', b'c']);
    assert_eq!(commands.mode(), Mode::Normal);
    assert_eq!(commands.pending, Pending::None);
    assert!(document.undo());
    assert_eq!(document.owned_text(), "abc");
    assert!(!document.undo());

    keys(&mut commands, &mut document, ".");
    assert_eq!(
        document.owned_text(),
        "éabc",
        "Escape finalizes the successful insert prefix for dot replay"
    );

    let mut document =
        Document::from_bytes(b"abc".to_vec(), Encoding::Latin1, Format::PlainText).unwrap();
    let mut commands = CommandInterpreter::new();
    commands
        .registers
        .set_macro('b', vec![InputEvent::key('i'), InputEvent::text("é😀")]);
    let output = keys(&mut commands, &mut document, "@b");
    assert!(matches!(output.status, CommandStatus::Error(_)));
    assert_eq!(
        document.owned_text(),
        "abc",
        "one text event commits atomically"
    );
    assert!(!document.undo());
}

#[test]
fn macro_and_ex_normal_share_a_bounded_recursion_guard() {
    let mut document = Document::new("text");
    let mut commands = CommandInterpreter::new();
    let mut events = vec![InputEvent::key(':')];
    events.extend("normal! @a".chars().map(InputEvent::key));
    events.push(InputEvent::Key(Key::Enter));
    commands.registers.set_macro('a', events);

    let output = keys(&mut commands, &mut document, "@a");
    assert!(matches!(
        output.status,
        CommandStatus::Error(ref message)
            if message.contains("recursion limit") && message.contains("32")
    ));
    assert_eq!(document.owned_text(), "text");
    assert_eq!(commands.mode(), Mode::Normal);
    assert_eq!(commands.pending, Pending::None);
    assert_eq!(commands.compound_replay_depth, 0);
    assert!(!document.undo());
}

#[test]
fn ex_parse_and_execution_errors_are_typed_and_non_destructive() {
    let mut document = Document::new("unchanged");
    let mut commands = CommandInterpreter::new();

    keys(&mut commands, &mut document, ":notacommand");
    let parse = key(&mut commands, &mut document, Key::Enter);
    assert!(matches!(
        parse.status,
        CommandStatus::ExError(ExCommandError::Parse(_))
    ));
    assert_eq!(document.owned_text(), "unchanged");

    keys(&mut commands, &mut document, ":put z");
    let execute = key(&mut commands, &mut document, Key::Enter);
    assert!(matches!(
        execute.status,
        CommandStatus::ExError(ExCommandError::Execute(ExExecuteError::EmptyRegister(
            Some('z')
        )))
    ));
    assert_eq!(document.owned_text(), "unchanged");
}

#[test]
fn normalized_macro_events_replay_atomically_and_at_at_reuses_register() {
    let mut document = Document::new("x");
    let mut commands = CommandInterpreter::new();

    keys(&mut commands, &mut document, "qaA!");
    key(&mut commands, &mut document, Key::Escape);
    keys(&mut commands, &mut document, "q@a");
    assert_eq!(document.owned_text(), "x!!");
    keys(&mut commands, &mut document, "@@");
    assert_eq!(document.owned_text(), "x!!!");

    keys(&mut commands, &mut document, "u");
    assert_eq!(document.owned_text(), "x!!");
}

#[test]
fn non_text_macro_keys_replay_but_cannot_be_put_as_inspection_notation() {
    let mut document = Document::new("ab");
    let mut commands = CommandInterpreter::new();
    commands
        .registers
        .set_macro('a', vec![InputEvent::Key(Key::Left)]);
    assert_eq!(commands.register('a').unwrap().text, "<Left>");
    assert!(commands.set_cursor(&document, 1));
    let revision = document.revision();

    let rejected = keys(&mut commands, &mut document, "\"ap");
    assert_eq!(
        rejected.status,
        CommandStatus::RegisterReadError(RegisterReadError::MacroContainsNonTextKeys {
            register: 'a',
        })
    );
    assert_eq!(document.owned_text(), "ab");
    assert_eq!(document.revision(), revision);
    assert_eq!(commands.cursor(), 1);
    assert!(!document.undo());

    let replayed = keys(&mut commands, &mut document, "@a");
    assert_eq!(replayed.status, CommandStatus::Complete);
    assert_eq!(commands.cursor(), 0, "playback uses the stored Left event");

    commands
        .registers
        .yank(Some('b'), RegisterValue::characterwise("<Left>"));
    let literal = keys(&mut commands, &mut document, "\"bp");
    assert_eq!(literal.status, CommandStatus::Complete);
    assert_eq!(document.owned_text(), "a<Left>b");
}

#[test]
fn macro_put_rejection_is_shared_by_ctrl_r_and_ex_put() {
    let mut document = Document::new("one\ntwo");
    let mut commands = CommandInterpreter::new();
    commands
        .registers
        .set_macro('a', vec![InputEvent::Key(Key::Down)]);
    let revision = document.revision();

    keys(&mut commands, &mut document, "i");
    key(&mut commands, &mut document, Key::Ctrl('r'));
    let ctrl_r = keys(&mut commands, &mut document, "a");
    assert_eq!(
        ctrl_r.status,
        CommandStatus::RegisterReadError(RegisterReadError::MacroContainsNonTextKeys {
            register: 'a',
        })
    );
    assert_eq!(commands.mode(), Mode::Insert);
    assert_eq!(document.revision(), revision);
    key(&mut commands, &mut document, Key::Escape);

    keys(&mut commands, &mut document, ":put a");
    let ex_put = key(&mut commands, &mut document, Key::Enter);
    assert_eq!(
        ex_put.status,
        CommandStatus::RegisterReadError(RegisterReadError::MacroContainsNonTextKeys {
            register: 'a',
        })
    );
    assert_eq!(document.owned_text(), "one\ntwo");
    assert_eq!(document.revision(), revision);
    assert!(!document.undo());
}

#[test]
fn uppercase_macro_register_appends_normalized_events() {
    let mut document = Document::new("abcdef");
    let mut commands = CommandInterpreter::new();

    keys(&mut commands, &mut document, "qaxq");
    assert_eq!(document.owned_text(), "bcdef");
    keys(&mut commands, &mut document, "qAxq");
    assert_eq!(document.owned_text(), "cdef");
    keys(&mut commands, &mut document, "@a");
    assert_eq!(document.owned_text(), "ef");
}

#[test]
fn ex_delete_commits_atomically_then_publishes_register_effects() {
    let mut document = Document::new("one\ntwo\nthree");
    let mut commands = CommandInterpreter::new();
    commands.registers.delete(
        None,
        RegisterValue::linewise("older\n"),
        DeletionClass::Large,
    );

    keys(&mut commands, &mut document, ":2delete a");
    let output = key(&mut commands, &mut document, Key::Enter);
    assert_eq!(document.owned_text(), "one\nthree");
    assert_eq!(commands.register('a').unwrap().text, "two\n");
    assert_eq!(commands.register('1').unwrap().text, "two\n");
    assert_eq!(commands.register('2').unwrap().text, "older\n");
    assert!(output.document_changed);
    assert_eq!(
        output.ex_outcome.as_ref().unwrap().register_effects.len(),
        1
    );

    keys(&mut commands, &mut document, "u");
    assert_eq!(document.owned_text(), "one\ntwo\nthree");
}

#[test]
fn ex_yank_shares_normal_register_zero_policy() {
    let mut document = Document::new("one\ntwo");
    let mut commands = CommandInterpreter::new();
    commands
        .registers
        .yank(None, RegisterValue::characterwise("seed"));

    keys(&mut commands, &mut document, ":1yank a");
    key(&mut commands, &mut document, Key::Enter);
    assert_eq!(commands.register('a').unwrap().text, "one\n");
    assert_eq!(commands.register('0').unwrap().text, "seed");
    assert_eq!(commands.register('"').unwrap().text, "one\n");

    keys(&mut commands, &mut document, ":2yank");
    key(&mut commands, &mut document, Key::Enter);
    assert_eq!(commands.register('0').unwrap().text, "two\n");
    assert_eq!(commands.register('"').unwrap().text, "two\n");
}

#[test]
fn uppercase_zz_emits_one_save_quit_without_changing_registers_or_undo() {
    for prefix in ["", "3", "\"a", "\"a3"] {
        let mut document = Document::new("one two");
        let mut commands = CommandInterpreter::new();
        key(&mut commands, &mut document, Key::Char('x'));
        let deleted = commands.register('"').unwrap().clone();
        let source = document.source_bytes();
        keys(&mut commands, &mut document, prefix);
        let pending = key(&mut commands, &mut document, Key::Char('Z'));
        assert_eq!(pending.status, CommandStatus::Pending);
        let output = key(&mut commands, &mut document, Key::Char('Z'));
        assert_eq!(output.status, CommandStatus::Complete);
        assert_eq!(
            output.ex_outcome.unwrap().frontend_requests,
            vec![ExFrontendRequest::File(
                ex_execute::ExFileRequest::WriteQuit {
                    path: None,
                    force: false,
                    range: None,
                }
            ),]
        );
        assert_eq!(document.source_bytes(), source);
        assert_eq!(commands.register('"').unwrap(), &deleted);
        assert_eq!(commands.mode(), Mode::Normal);
        key(&mut commands, &mut document, Key::Char('u'));
        assert_eq!(document.owned_text(), "one two", "ZZ creates no undo entry");
    }
}

#[test]
fn macros_share_named_register_storage_with_text_commands() {
    let mut document = Document::new("abc");
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut document, "qalq");
    assert_eq!(commands.register('a').unwrap().text, "l");

    assert!(commands.set_cursor(&document, 0));
    keys(&mut commands, &mut document, "@a");
    assert_eq!(commands.cursor(), 1);

    commands
        .registers
        .yank(Some('a'), RegisterValue::characterwise("x"));
    assert!(commands.set_cursor(&document, 0));
    keys(&mut commands, &mut document, "@a");
    assert_eq!(
        document.owned_text(),
        "bc",
        "text overwrite changes macro playback"
    );
}

#[test]
fn compound_ex_output_retains_ordered_committed_transactions() {
    let mut document = Document::new("a\nb\nc");
    let mut commands = CommandInterpreter::new();
    let mut events = Vec::new();
    for _ in 0..2 {
        events.push(InputEvent::Key(Key::Char(':')));
        events.extend("delete".chars().map(InputEvent::key));
        events.push(InputEvent::Key(Key::Enter));
    }
    commands.registers.set_macro('a', events);

    let output = keys(&mut commands, &mut document, "@a");

    assert_eq!(output.status, CommandStatus::Complete);
    assert!(output.document_changed);
    assert_eq!(document.owned_text(), "c");
    let outcome = output
        .ex_outcome
        .as_ref()
        .expect("the compound output retains its Ex effects");
    assert!(
        outcome.model_transaction().is_none(),
        "an aggregate must not masquerade as one transaction"
    );
    let transactions = outcome.model_transactions();
    assert_eq!(transactions.len(), 2);
    assert_eq!(
        transactions[0].after_revision(),
        transactions[1].before_revision(),
        "the two exact publications remain in commit order"
    );
    assert_eq!(transactions[0].summary().source_patches().len(), 1);
    assert_eq!(transactions[1].summary().source_patches().len(), 1);
    assert!(document.undo(), "the macro remains one undo unit");
    assert_eq!(document.owned_text(), "a\nb\nc");
}
