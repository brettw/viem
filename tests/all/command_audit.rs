use viem_core::command::{CommandStatus, InputEvent, Key, NavigationKey};
use viem_core::document::{Encoding, Format};
use viem_core::layout::MockTextMeasurementProvider;
use viem_core::{Core, CoreEvent, Document, ViewId};

fn editor(source: &str, format: Format) -> (Core<MockTextMeasurementProvider>, ViewId) {
    let document =
        Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, format).unwrap();
    let mut core = Core::new(document);
    let view = core.add_view(MockTextMeasurementProvider::new(), 700., 400.);
    (core, view)
}
fn key(core: &mut Core<MockTextMeasurementProvider>, view: ViewId, key: Key) {
    let result = core
        .handle_with_layout(view, CoreEvent::Input(InputEvent::Key(key)))
        .unwrap_or_else(|error| {
            panic!(
                "{key:?}: {error:?}; source {:?}",
                String::from_utf8_lossy(&core.document().source_bytes())
            )
        });
    let status = result.command.unwrap().status;
    assert!(
        matches!(status, CommandStatus::Complete | CommandStatus::Pending),
        "{key:?}: {status:?}"
    );
}
fn keys(core: &mut Core<MockTextMeasurementProvider>, view: ViewId, text: &str) {
    for ch in text.chars() {
        key(core, view, Key::Char(ch));
    }
}

#[test]
fn resolved_vim_failed_changes_keep_normal_and_existing_registers() {
    use viem_core::command::Mode;
    for command in ["cc", "C", "S", "cw"] {
        let (mut core, view) = editor("one two", Format::PlainText);
        keys(&mut core, view, "yiw\"%");
        let revision = core.document().revision();
        for (index, ch) in command.chars().enumerate() {
            let result = core
                .handle_with_layout(view, CoreEvent::Input(InputEvent::Key(Key::Char(ch))))
                .unwrap();
            if index + 1 == command.len() {
                assert!(
                    matches!(
                        result.command.unwrap().status,
                        CommandStatus::RegisterWriteError(_)
                    ),
                    "{command}"
                );
            }
        }
        assert_eq!(
            core.command_state(view).unwrap().mode(),
            Mode::Normal,
            "{command}"
        );
        assert_eq!(core.document().revision(), revision);
        assert_eq!(core.document().source_bytes(), b"one two");
        assert_eq!(
            core.command_state(view)
                .unwrap()
                .register('"')
                .unwrap()
                .text,
            "one"
        );
        keys(&mut core, view, "x");
        assert_eq!(
            core.document().owned_text(),
            "ne two",
            "following keys retain Vim Normal meaning"
        );
    }
    let (mut core, view) = editor("abc", Format::PlainText);
    keys(&mut core, view, "cf");
    let result = core
        .handle_with_layout(view, CoreEvent::Input(InputEvent::Key(Key::Char('Z'))))
        .unwrap();
    assert_eq!(
        result.command.unwrap().status,
        CommandStatus::SearchNotFound
    );
    keys(&mut core, view, "x");
    assert_eq!(
        core.document().owned_text(),
        "bc",
        "Vim also remains Normal after a failed find-motion change"
    );
}

#[test]
fn resolved_vim_terminal_enter_authors_a_persistent_empty_line() {
    use viem_core::document::FileFormat;
    let encode = |text: &str, encoding| match encoding {
        Encoding::Utf8 | Encoding::Latin1 => text.as_bytes().to_vec(),
        Encoding::Utf16Le => text.encode_utf16().flat_map(u16::to_le_bytes).collect(),
        Encoding::Utf16Be => text.encode_utf16().flat_map(u16::to_be_bytes).collect(),
    };
    for format in [Format::PlainText, Format::Code] {
        for file_format in [FileFormat::Unix, FileFormat::Dos, FileFormat::Mac] {
            let ending = match file_format {
                FileFormat::Unix => "\n",
                FileFormat::Dos => "\r\n",
                FileFormat::Mac => "\r",
            };
            for encoding in [
                Encoding::Utf8,
                Encoding::Latin1,
                Encoding::Utf16Le,
                Encoding::Utf16Be,
            ] {
                for source in ["body", "body\n", ""] {
                    for enter in [Key::Enter, Key::ShiftEnter] {
                        let bytes = encode(&source.replace('\n', ending), encoding);
                        let document = Document::from_bytes_with_file_format(
                            bytes.clone(),
                            encoding,
                            format,
                            file_format,
                        )
                        .unwrap();
                        let mut core = Core::new(document);
                        let view = core.add_view(MockTextMeasurementProvider::new(), 700., 400.);
                        keys(&mut core, view, "A");
                        key(&mut core, view, enter);
                        let body = source.trim_end_matches('\n');
                        let expected = encode(&format!("{body}{ending}{ending}"), encoding);
                        assert_eq!(
                            core.document().source_bytes(),
                            expected,
                            "{format:?} {file_format:?} {encoding:?} {source:?} {enter:?}"
                        );
                        assert_eq!(core.command_state(view).unwrap().cursor(), body.len() + 1);
                        key(&mut core, view, Key::Escape);
                        assert_eq!(core.command_state(view).unwrap().cursor(), body.len() + 1);
                        assert_eq!(
                            core.command_state(view)
                                .unwrap()
                                .register('.')
                                .unwrap()
                                .text,
                            "\n",
                            "the inserted-text register excludes supporting syntax"
                        );
                        assert_eq!(core.document().addressable_hard_line_count(), 2);
                        let reopened = Document::from_bytes_with_file_format(
                            expected.clone(),
                            encoding,
                            format,
                            file_format,
                        )
                        .unwrap();
                        assert_eq!(reopened.addressable_hard_line_count(), 2);
                        keys(&mut core, view, "u");
                        assert_eq!(core.document().source_bytes(), bytes);
                        key(&mut core, view, Key::Ctrl('r'));
                        assert_eq!(core.document().source_bytes(), expected);
                    }
                }
            }
        }
    }
}

#[test]
fn resolved_vim_terminal_enter_restores_exact_source_and_continues_typing() {
    for format in [Format::PlainText, Format::Code] {
        for source in ["body", "body\n", ""] {
            for enter in [Key::Enter, Key::ShiftEnter] {
                let (mut core, view) = editor(source, format);
                keys(&mut core, view, "A");
                key(&mut core, view, enter);
                key(&mut core, view, Key::Backspace);
                assert_eq!(
                    core.document().source_bytes(),
                    source.as_bytes(),
                    "{format:?} {source:?} {enter:?}"
                );
                key(&mut core, view, enter);
                keys(&mut core, view, "é");
                let expected = format!("{}\né\n", source.trim_end_matches('\n'));
                assert_eq!(core.document().source_bytes(), expected.as_bytes());
                key(&mut core, view, Key::Backspace);
                let before = core.document().source_bytes();
                key(&mut core, view, Key::Delete);
                assert_eq!(
                    core.document().source_bytes(),
                    before,
                    "Delete at the last empty line is EOF"
                );
                key(&mut core, view, Key::Backspace);
                assert_eq!(
                    core.document().source_bytes(),
                    format!("{}\n", source.trim_end_matches('\n')).as_bytes()
                );
                key(&mut core, view, Key::Escape);
                keys(&mut core, view, "u");
                assert_eq!(core.document().source_bytes(), source.as_bytes());
            }
        }
    }
    for source in ["body\n", "body\n\n"] {
        for format in [Format::PlainText, Format::Code] {
            let (mut core, view) = editor(source, format);
            keys(&mut core, view, "GA");
            let before = core.document().source_bytes();
            key(&mut core, view, Key::Delete);
            assert_eq!(
                core.document().source_bytes(),
                before,
                "{format:?} {source:?}"
            );
        }
    }
}

#[test]
fn resolved_vim_terminal_open_lines_have_stable_counts_and_repeat() {
    for format in [Format::PlainText, Format::Code] {
        for source in ["body", "body\n", ""] {
            for command in ["o", "O", "2o", "2O"] {
                let (mut core, view) = editor(source, format);
                keys(&mut core, view, command);
                key(&mut core, view, Key::Escape);
                let expected_lines = if command.starts_with('2') { 3 } else { 2 };
                assert_eq!(
                    core.document().addressable_hard_line_count(),
                    expected_lines,
                    "{format:?} {source:?} {command}"
                );
                let changed = core.document().source_bytes();
                let reopened =
                    Document::from_bytes(changed.clone(), Encoding::Utf8, format).unwrap();
                assert_eq!(reopened.addressable_hard_line_count(), expected_lines);
                keys(&mut core, view, "u");
                assert_eq!(core.document().source_bytes(), source.as_bytes());
                key(&mut core, view, Key::Ctrl('r'));
                assert_eq!(core.document().source_bytes(), changed);
                keys(&mut core, view, ".");
                assert_eq!(
                    core.document().addressable_hard_line_count(),
                    expected_lines * 2 - 1
                );
                keys(&mut core, view, "u");
                assert_eq!(core.document().source_bytes(), changed);
            }
        }
    }
}

#[test]
fn resolved_vim_counted_terminal_enter_repeats_semantic_breaks_only() {
    for format in [Format::PlainText, Format::Code] {
        let (mut core, view) = editor("body", format);
        keys(&mut core, view, "3A");
        key(&mut core, view, Key::Enter);
        key(&mut core, view, Key::Escape);
        let expected = b"body\n\n\n\n";
        assert_eq!(core.document().source_bytes(), expected);
        assert_eq!(core.document().addressable_hard_line_count(), 4);
        assert_eq!(
            core.command_state(view)
                .unwrap()
                .register('.')
                .unwrap()
                .text,
            "\n",
            "Vim records the user's one break, independently of its count"
        );
        keys(&mut core, view, ".");
        assert_eq!(core.document().addressable_hard_line_count(), 7);
        keys(&mut core, view, "u");
        assert_eq!(core.document().source_bytes(), expected);
    }
}

#[test]
fn resolved_vim_insert_word_and_line_delete_join_at_line_start() {
    use viem_core::command::Mode;
    for format in [Format::PlainText, Format::Code, Format::Markdown] {
        let source = if format.is_markdown() {
            "aé\n\n👩‍💻b"
        } else {
            "aé\n👩‍💻b"
        };
        for input in [Key::Ctrl('w'), Key::Ctrl('u')] {
            let (mut core, view) = editor(source, format);
            keys(&mut core, view, "ji");
            key(&mut core, view, input);
            assert_eq!(core.document().owned_text(), "aé👩‍💻b", "{format:?} {input:?}");
            assert_eq!(core.command_state(view).unwrap().cursor(), "aé".len());
            assert_eq!(core.command_state(view).unwrap().mode(), Mode::Insert);
            keys(&mut core, view, "x");
            key(&mut core, view, Key::Escape);
            let result = core.document().source_bytes();
            keys(&mut core, view, "u");
            assert_eq!(core.document().source_bytes(), source.as_bytes());
            key(&mut core, view, Key::Ctrl('r'));
            assert_eq!(core.document().source_bytes(), result);
        }
    }
    for input in [Key::Ctrl('w'), Key::Ctrl('u')] {
        let (mut core, view) = editor("a\nb\nc", Format::PlainText);
        keys(&mut core, view, "ji");
        key(&mut core, view, input);
        key(&mut core, view, Key::Escape);
        keys(&mut core, view, "j.");
        assert_eq!(
            core.document().owned_text(),
            "abc",
            "dot repeats the backward operation at its new line start"
        );
        keys(&mut core, view, "u");
        assert_eq!(core.document().owned_text(), "ab\nc");
        keys(&mut core, view, "ggi");
        let revision = core.document().revision();
        key(&mut core, view, input);
        assert_eq!(core.document().revision(), revision, "BOF is a no-op");
    }
}

#[test]
fn resolved_vim_visual_uppercase_operators_are_linewise_and_repeatable() {
    use viem_core::command::{Mode, RegisterKind};
    for format in [Format::PlainText, Format::Code] {
        for entry in ["lvjl", "lVj", "jlvkl"] {
            for operator in ['X', 'D', 'C', 'S', 'R'] {
                let source = "  abc\n  defg\n  hijkl\ntail";
                let (mut core, view) = editor(source, format);
                keys(&mut core, view, entry);
                keys(&mut core, view, "\"a");
                key(&mut core, view, Key::Char(operator));
                let changes = matches!(operator, 'C' | 'S' | 'R');
                assert_eq!(
                    core.command_state(view).unwrap().mode(),
                    if changes { Mode::Insert } else { Mode::Normal }
                );
                let register = core.command_state(view).unwrap().register('a').unwrap();
                assert_eq!(register.kind, RegisterKind::Linewise);
                assert_eq!(
                    register.text, "  abc\n  defg\n",
                    "{format:?} {entry}{operator}"
                );
                if changes {
                    keys(&mut core, view, "x");
                    key(&mut core, view, Key::Escape);
                }
                assert_eq!(
                    core.document().source_bytes(),
                    if changes {
                        b"  x\n  hijkl\ntail".as_slice()
                    } else {
                        b"  hijkl\ntail".as_slice()
                    },
                    "{format:?} {entry}{operator}"
                );
                let result = core.document().source_bytes();
                keys(&mut core, view, "u");
                assert_eq!(core.document().source_bytes(), source.as_bytes());
                key(&mut core, view, Key::Ctrl('r'));
                assert_eq!(core.document().source_bytes(), result);
            }
        }
    }
    let (mut core, view) = editor("a\nb\nc\nd\ne", Format::PlainText);
    keys(&mut core, view, "vjD4.");
    assert_eq!(core.document().owned_text(), "e");
}

#[test]
fn resolved_vim_visual_uppercase_failure_preserves_selection_mode_and_extent() {
    for entry in ["vjl", "Vj", "block"] {
        for operator in ['X', 'D', 'C', 'S', 'R'] {
            let (mut core, view) = editor("abc\ndef\nghi", Format::Code);
            if entry == "block" {
                key(&mut core, view, Key::Ctrl('v'));
                keys(&mut core, view, "jl");
            } else {
                keys(&mut core, view, entry);
            }
            let mode = core.command_state(view).unwrap().mode();
            let cursor = core.command_state(view).unwrap().cursor();
            let revision = core.document().revision();
            keys(&mut core, view, "\"%");
            let result = core
                .handle_with_layout(view, CoreEvent::Input(InputEvent::Key(Key::Char(operator))))
                .unwrap();
            assert!(matches!(
                result.command.unwrap().status,
                CommandStatus::RegisterWriteError(_)
            ));
            assert_eq!(
                core.command_state(view).unwrap().mode(),
                mode,
                "{entry}{operator}"
            );
            assert_eq!(
                core.command_state(view).unwrap().cursor(),
                cursor,
                "{entry}{operator}"
            );
            assert_eq!(core.document().revision(), revision);
            keys(&mut core, view, "d");
            assert_eq!(
                core.document().owned_text(),
                if entry == "block" {
                    "c\nf\nghi"
                } else if entry == "Vj" {
                    "ghi"
                } else {
                    "f\nghi"
                }
            );
        }
    }
}

#[test]
fn resolved_vim_block_uppercase_operators_keep_rectangle_and_end_of_line_distinctions() {
    use viem_core::command::RegisterKind;
    for operator in ['X', 'D', 'C', 'S', 'R'] {
        let source = "  abc\n  defg\n  hijkl\ntail";
        let (mut core, view) = editor(source, Format::Code);
        keys(&mut core, view, "l");
        key(&mut core, view, Key::Ctrl('v'));
        keys(&mut core, view, "jl\"a");
        key(&mut core, view, Key::Char(operator));
        let changes = matches!(operator, 'C' | 'S' | 'R');
        if changes {
            keys(&mut core, view, "x");
            key(&mut core, view, Key::Escape);
        }
        let (expected, register, kind) = match operator {
            'X' => (
                " bc\n efg\n  hijkl\ntail",
                " a\n d",
                RegisterKind::Blockwise,
            ),
            'D' => (
                " \n \n  hijkl\ntail",
                " abc\n defg",
                RegisterKind::Blockwise,
            ),
            'C' => (
                " x\n x\n  hijkl\ntail",
                " abc\n defg",
                RegisterKind::Blockwise,
            ),
            _ => (
                "  x\n  hijkl\ntail",
                "  abc\n  defg\n",
                RegisterKind::Linewise,
            ),
        };
        assert_eq!(
            core.document().source_bytes(),
            expected.as_bytes(),
            "{operator}"
        );
        let actual = core.command_state(view).unwrap().register('a').unwrap();
        assert_eq!(actual.text, register, "{operator}");
        assert_eq!(actual.kind, kind, "{operator}");
        keys(&mut core, view, "u");
        assert_eq!(
            core.document().source_bytes(),
            source.as_bytes(),
            "{operator}"
        );
        key(&mut core, view, Key::Ctrl('r'));
        assert_eq!(
            core.document().source_bytes(),
            expected.as_bytes(),
            "{operator}"
        );
    }
}

#[test]
fn resolved_vim_number_changes_follow_default_bases_width_sign_cursor_and_overflow() {
    for (source, at, input, expected, cursor) in [
        ("é 009 end", 0, Key::Ctrl('a'), "é 010 end", 5),
        ("007", 0, Key::Ctrl('a'), "010", 2),
        ("-001", 0, Key::Ctrl('a'), "-002", 3),
        ("-001", 0, Key::Ctrl('x'), "-000", 3),
        ("-0x00f", 0, Key::Ctrl('a'), "-0x010", 5),
        ("0x100", 0, Key::Ctrl('x'), "0x0ff", 4),
        ("0b0011", 0, Key::Ctrl('a'), "0b0100", 5),
        ("0x00af", 0, Key::Ctrl('a'), "0x00b0", 5),
        ("0X009", 0, Key::Ctrl('a'), "0X00A", 4),
        ("0xabc", 3, Key::Ctrl('a'), "0xabd", 4),
        ("abc123def45", 6, Key::Ctrl('a'), "abc123def46", 10),
        ("abc123def", 4, Key::Ctrl('a'), "abc124def", 5),
        ("0b012", 4, Key::Ctrl('a'), "0b102", 3),
        (
            "18446744073709551616",
            0,
            Key::Ctrl('x'),
            "18446744073709551615",
            19,
        ),
        (
            "18446744073709551615",
            0,
            Key::Ctrl('a'),
            "-18446744073709551615",
            20,
        ),
        (
            "-18446744073709551615",
            0,
            Key::Ctrl('x'),
            "18446744073709551615",
            19,
        ),
        (
            "0xffffffffffffffff",
            0,
            Key::Ctrl('a'),
            "0x0000000000000000",
            17,
        ),
        ("1\u{301}", 0, Key::Ctrl('a'), "2\u{301}", 0),
        ("1", 0, Key::Ctrl('a'), "2", 0),
    ] {
        for format in [Format::PlainText, Format::Code, Format::Markdown] {
            let (mut core, view) = editor(source, format);
            core.handle(
                view,
                CoreEvent::PlaceCursor {
                    document_revision: core.document().revision(),
                    text_offset: at,
                    affinity: viem_core::layout::BoundaryAffinity::Downstream,
                    extend_selection: false,
                },
            )
            .unwrap();
            key(&mut core, view, input);
            assert_eq!(
                core.document().owned_text(),
                expected,
                "{format:?} {source:?} {at} {input:?}"
            );
            assert_eq!(
                core.command_state(view).unwrap().cursor(),
                cursor,
                "{source:?}"
            );
            let bytes = core.document().source_bytes();
            keys(&mut core, view, "u");
            assert_eq!(core.document().source_bytes(), source.as_bytes());
            key(&mut core, view, Key::Ctrl('r'));
            assert_eq!(core.document().source_bytes(), bytes);
        }
    }
}

#[test]
fn resolved_vim_number_counts_dot_registers_and_missing_targets() {
    let (mut core, view) = editor("a 10\nb 20\nc 30", Format::PlainText);
    keys(&mut core, view, "yiw\"a3");
    key(&mut core, view, Key::Ctrl('a'));
    assert_eq!(core.document().owned_text(), "a 13\nb 20\nc 30");
    assert_eq!(
        core.command_state(view)
            .unwrap()
            .register('"')
            .unwrap()
            .text,
        "a"
    );
    assert!(core.command_state(view).unwrap().register('a').is_none());
    keys(&mut core, view, "j0.j02.");
    assert_eq!(core.document().owned_text(), "a 13\nb 23\nc 32");
    keys(&mut core, view, "gg0");
    // A missing target does not edit or search the next hard line.
    keys(&mut core, view, "Oword");
    key(&mut core, view, Key::Escape);
    let revision = core.document().revision();
    key(&mut core, view, Key::Ctrl('x'));
    assert_eq!(core.document().revision(), revision);
    assert_eq!(core.document().owned_text(), "word\na 13\nb 23\nc 32");
    let (mut core, view) = editor("nothing\n10", Format::PlainText);
    keys(&mut core, view, "j");
    key(&mut core, view, Key::Ctrl('a'));
    keys(&mut core, view, "gg");
    key(&mut core, view, Key::Ctrl('x'));
    keys(&mut core, view, "j.");
    assert_eq!(
        core.document().owned_text(),
        "nothing\n12",
        "a missing target retains the previous dot recipe"
    );
    let (mut core, view) = editor("10\n20\n30\n40", Format::Code);
    keys(&mut core, view, "qa");
    key(&mut core, view, Key::Ctrl('a'));
    keys(&mut core, view, "jq2@a");
    assert_eq!(core.document().owned_text(), "11\n21\n31\n40");
    keys(&mut core, view, "u");
    assert_eq!(
        core.document().owned_text(),
        "11\n20\n30\n40",
        "the counted macro is one undo unit"
    );
    keys(&mut core, view, "d");
    let revision = core.document().revision();
    let result = core
        .handle_with_layout(view, CoreEvent::Input(InputEvent::Key(Key::Ctrl('a'))))
        .unwrap();
    assert!(matches!(
        result.command.unwrap().status,
        CommandStatus::Unsupported(_)
    ));
    assert_eq!(
        core.document().revision(),
        revision,
        "number change is a complete Normal command, not an operator motion"
    );
}

#[test]
fn jump_operator_rebases_retained_multibyte_locations_before_deduplicating() {
    for format in [Format::PlainText] {
        let (mut core, view) = editor(" 中文", format);
        keys(&mut core, view, "$gg=G");
        assert_eq!(core.document().owned_text(), "中文");
        keys(&mut core, view, "ix");
        key(&mut core, view, Key::Escape);
        keys(&mut core, view, "uu");
        assert_eq!(core.document().source_bytes(), " 中文".as_bytes());
    }
}

#[test]
fn terminal_line_changes_keep_valid_ranges_and_literal_final_terminators() {
    for format in [Format::PlainText, Format::Code] {
        for change in ["cc", "S", "Vc"] {
            let (mut core, view) = editor("a\nb\n", format);
            keys(&mut core, view, &format!("G{change}x"));
            key(&mut core, view, Key::Escape);
            assert_eq!(
                core.document().source_bytes(),
                b"a\nx\n".as_slice(),
                "{format:?} {change}"
            );
            keys(&mut core, view, "u");
            assert_eq!(core.document().source_bytes(), b"a\nb\n");
        }
    }
}

#[test]
fn selecting_generated_indentation_accepts_it_before_navigation() {
    for format in [Format::PlainText, Format::Code] {
        for nav in [
            NavigationKey::Left,
            NavigationKey::Right,
            NavigationKey::Up,
            NavigationKey::Down,
            NavigationKey::Home,
            NavigationKey::End,
        ] {
            let (mut core, view) = editor("fn f() {\n    foo();\n}", format);
            keys(&mut core, view, "jo");
            key(
                &mut core,
                view,
                Key::ModifiedNavigation {
                    key: nav,
                    modifiers: 1,
                },
            );
            assert!(core
                .document()
                .text_point(core.command_state(view).unwrap().cursor())
                .is_ok());
        }
    }
}

#[test]
fn word_end_advances_from_word_end_and_operators_include_next_word() {
    for format in [Format::PlainText, Format::Code, Format::Markdown] {
        for motion in ['e', 'E'] {
            let (mut core, view) = editor("alpha beta gamma", format);
            keys(&mut core, view, &format!("{motion}{motion}"));
            assert_eq!(core.command_state(view).unwrap().cursor(), 9);
            keys(&mut core, view, &format!("gg{motion}d{motion}"));
            assert_eq!(core.document().owned_text(), "alph gamma");
            keys(&mut core, view, "u");
            assert_eq!(core.document().owned_text(), "alpha beta gamma");
        }
    }
}

#[test]
fn whitespace_word_objects_preserve_adjacent_line_breaks() {
    for (source, motion, expected) in [
        ("x\n   b\n", "jdiw", "x\nb\n"),
        ("x\n   b\n", "jdaw", "x\n\n"),
        ("x\n\ny\n", "jdiw", "x\n\ny\n"),
    ] {
        for format in [Format::PlainText, Format::Code] {
            let (mut core, view) = editor(source, format);
            keys(&mut core, view, motion);
            assert_eq!(
                core.document().source_bytes(),
                expected.as_bytes(),
                "{format:?} {motion}"
            );
        }
    }
}

#[test]
fn replace_backspace_and_word_delete_never_remove_preexisting_prefix() {
    for format in [Format::PlainText, Format::Code, Format::Markdown] {
        let (mut core, view) = editor("First paragraph.", format);
        keys(&mut core, view, "w6lRxyz");
        for _ in 0..5 {
            key(&mut core, view, Key::Backspace);
        }
        key(&mut core, view, Key::Escape);
        assert_eq!(core.document().owned_text(), "First paragraph.");
        keys(&mut core, view, "ggw6lRxyz");
        key(&mut core, view, Key::Ctrl('w'));
        key(&mut core, view, Key::Escape);
        assert_eq!(core.document().owned_text(), "First paragraph.");
    }
}

#[test]
fn command_text_with_multiple_mutations_is_rejected_without_changing_history() {
    let (mut core, view) = editor("abcdef\nghij", Format::PlainText);
    keys(&mut core, view, "iq");
    key(&mut core, view, Key::Escape);
    for text in ["xx", "~~"] {
        let output = core
            .handle_with_layout(view, CoreEvent::Input(InputEvent::Text(text.into())))
            .unwrap();
        assert!(matches!(
            output.command.unwrap().status,
            CommandStatus::Unsupported(_)
        ));
        assert_eq!(core.document().owned_text(), "qabcdef\nghij");
    }
    keys(&mut core, view, "u");
    assert_eq!(core.document().owned_text(), "abcdef\nghij");
}

#[test]
fn change_line_preserves_indentation_and_undo() {
    for format in [Format::PlainText, Format::Code] {
        for command in ["cc", "S", "Vc"] {
            let (mut core, view) = editor("if a {\n    b();\n}\n", format);
            keys(&mut core, view, &format!("j{command}x"));
            key(&mut core, view, Key::Escape);
            assert_eq!(
                core.document().source_bytes(),
                b"if a {\n    x\n}\n",
                "{format:?} {command}"
            );
            keys(&mut core, view, "u");
            assert_eq!(core.document().source_bytes(), b"if a {\n    b();\n}\n");
        }
    }
}

#[test]
fn layout_line_indentation_uses_buffer_options() {
    for format in [Format::PlainText, Format::Code] {
        for (source, command, expected) in [
            ("a", ">>", "  a"),
            ("\tb", ">>", "    b"),
            ("\t\tb", "<<", "  b"),
            ("  a\n      b", "j==", "  a\n  b"),
        ] {
            let (mut core, view) = editor(source, format);
            keys(&mut core, view, command);
            assert_eq!(
                core.document().source_bytes(),
                expected.as_bytes(),
                "{format:?} {command}"
            );
            keys(&mut core, view, "u");
            assert_eq!(core.document().source_bytes(), source.as_bytes());
        }
    }
}

#[test]
fn insert_indentation_changes_keep_ctrl_u_floor_and_history_valid() {
    for format in [Format::PlainText, Format::Code] {
        for indent in [4, 8] {
            for actions in [
                vec![Key::Ctrl('d')],
                vec![Key::Ctrl('t')],
                vec![Key::Backspace],
                vec![Key::Char('0'), Key::Ctrl('d')],
                vec![Key::Char('^'), Key::Ctrl('d')],
            ] {
                let source = format!("{}abcdefgh\nnext", " ".repeat(indent));
                let (mut core, view) = editor(&source, format);
                keys(&mut core, view, ":set sw=4 sts=4 et");
                key(&mut core, view, Key::Enter);
                core.handle_with_layout(
                    view,
                    CoreEvent::PlaceCursor {
                        document_revision: core.document().revision(),
                        text_offset: indent,
                        affinity: viem_core::document::BoundaryAffinity::Downstream,
                        extend_selection: false,
                    },
                )
                .unwrap();
                key(&mut core, view, Key::Char('i'));
                for action in &actions {
                    key(&mut core, view, *action);
                }
                key(&mut core, view, Key::Char('x'));
                key(&mut core, view, Key::Ctrl('u'));
                assert_eq!(
                    core.document().source_bytes(),
                    b"abcdefgh\nnext",
                    "{format:?} {indent} {actions:?}"
                );
                key(&mut core, view, Key::Char('y'));
                key(&mut core, view, Key::Escape);
                assert_eq!(core.document().source_bytes(), b"yabcdefgh\nnext");
                key(&mut core, view, Key::Char('u'));
                assert_eq!(core.document().source_bytes(), source.as_bytes());
                key(&mut core, view, Key::Ctrl('r'));
                assert_eq!(core.document().source_bytes(), b"yabcdefgh\nnext");
            }
        }
    }
}

#[test]
fn global_deletes_every_adjacent_empty_target() {
    for format in [Format::PlainText, Format::Code] {
        for (source, command, expected) in [
            ("a\n\n\nb", ":g/^$/d", "a\nb"),
            ("a\n\n\nb\n", ":g/^$/d", "a\nb\n"),
            ("a\n\nb\n\n\nc\n", ":v/a/d", "a\n"),
            ("a\n\nb\n\n\nc", ":v/a/d", "a"),
        ] {
            let (mut core, view) = editor(source, format);
            keys(&mut core, view, command);
            key(&mut core, view, Key::Enter);
            assert_eq!(
                core.document().source_bytes(),
                expected.as_bytes(),
                "{format:?} {command}"
            );
            keys(&mut core, view, "u");
            assert_eq!(core.document().source_bytes(), source.as_bytes());
        }
    }
}

#[test]
fn literal_word_operator_edges_preserve_separators_and_put_on_empty_line() {
    for format in [Format::PlainText, Format::Code] {
        for (source, command, expected) in [
            ("one two\nthree\n", "wdw", "one \nthree\n"),
            ("one two\n  three\n", "j0db", "one \n  three\n"),
            ("alpha\n", "$dl", "alph\n"),
            ("ab\n\ncd\n", "yljp", "ab\na\ncd\n"),
            ("{\nab\n", "xp", "{\nab\n"),
        ] {
            let (mut core, view) = editor(source, format);
            keys(&mut core, view, command);
            assert_eq!(
                core.document().source_bytes(),
                expected.as_bytes(),
                "{format:?} {command}"
            );
        }
    }
}

#[test]
fn partial_last_visual_row_deletion_retains_the_following_separator() {
    use viem_core::document::BoundaryAffinity;
    for command in ["dd", "Vd", "cc", "S"] {
        let (mut core, view) = editor("First paragraph.\nSecond line.", Format::PlainText);
        core.handle(
            view,
            CoreEvent::Resize {
                width: 140.,
                height: 400.,
            },
        )
        .unwrap();
        let row = core
            .layout(view)
            .unwrap()
            .snapshot()
            .unwrap()
            .rows
            .iter()
            .find(|row| row.hard_line_index == 0 && !row.wraps_to_next)
            .unwrap()
            .text_range
            .clone();
        assert!(row.start > 0);
        core.handle(
            view,
            CoreEvent::PlaceCursor {
                document_revision: core.document().revision(),
                text_offset: row.start,
                affinity: BoundaryAffinity::Downstream,
                extend_selection: false,
            },
        )
        .unwrap();
        keys(&mut core, view, command);
        if command == "cc" || command == "S" {
            keys(&mut core, view, "x");
            key(&mut core, view, Key::Escape);
        }
        assert!(
            core.document().owned_text().contains("\nSecond line."),
            "{command}: {:?}",
            core.document().owned_text()
        );
    }
}

#[test]
fn visual_join_reaches_its_handler_in_physical_line_mode() {
    for format in [Format::PlainText, Format::Code] {
        for command in ["VjJ", "VJ", "vJ", "vlJ"] {
            let (mut core, view) = editor("one\ntwo\nthree\n", format);
            core.handle(
                view,
                CoreEvent::SetLineMode(viem_core::command::LineMode::PhysicalSource),
            )
            .unwrap();
            keys(&mut core, view, command);
            assert_eq!(
                core.document().source_bytes(),
                b"one two\nthree\n",
                "{format:?} {command}"
            );
            assert_eq!(
                core.command_state(view).unwrap().mode(),
                viem_core::command::Mode::Normal
            );
        }
    }
}

#[test]
fn line_case_changes_only_letters_and_keeps_source_break_spelling() {
    for (format, source, keys_value, expected) in [
        (Format::Markdown, "x\ny\n\nb", "gUU", "X\nY\n\nb"),
        (
            Format::Markdown,
            "- a\n  ```\n  code\n  ```\n- b",
            "jgUU",
            "- a\n  ```\n  CODE\n  ```\n- b",
        ),
    ] {
        let (mut core, view) = editor(source, format);
        keys(&mut core, view, keys_value);
        assert_eq!(
            core.document().source_bytes(),
            expected.as_bytes(),
            "{format:?} {keys_value}"
        );
        keys(&mut core, view, "u");
        assert_eq!(core.document().source_bytes(), source.as_bytes());
    }
}

#[test]
fn replace_structural_enter_and_tab_restore_original_source() {
    for source in ["*it*", "**bold**", "a\nb\n\nc", "\n", "   \n  \n"] {
        for replacement in [Key::Enter, Key::Tab] {
            let (mut core, view) = editor(source, Format::Code);
            if source.starts_with('*') {
                keys(&mut core, view, "l");
            }
            if source == "a\nb\n\nc" {
                keys(&mut core, view, "j");
            }
            keys(&mut core, view, "R");
            key(&mut core, view, replacement);
            key(&mut core, view, Key::Backspace);
            key(&mut core, view, Key::Escape);
            assert_eq!(
                core.document().source_bytes(),
                source.as_bytes(),
                "{source:?} {replacement:?}"
            );
        }
    }
    for (source, prefix) in [("- a\n  b\n  c", "j2l"), ("> a\n>\n> b", "j")] {
        let (mut core, view) = editor(source, Format::Code);
        keys(&mut core, view, &format!("{prefix}R"));
        key(&mut core, view, Key::Tab);
        key(&mut core, view, Key::Backspace);
        key(&mut core, view, Key::Escape);
        assert_eq!(core.document().source_bytes(), source.as_bytes());
    }
    for source in ["&amp;", "\\*", "\\[", "a\nb", "a  \nb"] {
        let (mut core, view) = editor(source, Format::Markdown);
        if source.starts_with('a') {
            keys(&mut core, view, "l");
        }
        keys(&mut core, view, "Rx");
        key(&mut core, view, Key::Backspace);
        key(&mut core, view, Key::Escape);
        assert_eq!(core.document().source_bytes(), source.as_bytes());
    }
    for source in ["*it*", "\na", "# Heading #"] {
        let (mut core, view) = editor(source, Format::Markdown);
        keys(&mut core, view, "R");
        key(&mut core, view, Key::Enter);
        key(&mut core, view, Key::Backspace);
        key(&mut core, view, Key::Escape);
        assert_eq!(core.document().source_bytes(), source.as_bytes());
    }
}

#[test]
fn global_literal_line_deletions_publish_one_bounded_transaction() {
    for format in [Format::PlainText, Format::Code] {
        let source = "alpha line\nbeta line\n".repeat(1000);
        let (mut core, view) = editor(&source, format);
        core.handle(
            view,
            CoreEvent::SetLineMode(viem_core::command::LineMode::PhysicalSource),
        )
        .unwrap();
        let before = core.document().revision();
        keys(&mut core, view, ":g/al/d");
        key(&mut core, view, Key::Enter);
        assert_eq!(
            core.document().source_bytes(),
            "beta line\n".repeat(1000).as_bytes()
        );
        assert_eq!(core.document().revision().0, before.0 + 1);
        assert_eq!(
            core.command_state(view)
                .unwrap()
                .register('1')
                .unwrap()
                .text,
            "alpha line\n"
        );
        keys(&mut core, view, "u");
        assert_eq!(core.document().source_bytes(), source.as_bytes());
    }
}

#[test]
fn editing_last_nonempty_line_preserves_existing_final_terminator() {
    for format in [Format::PlainText, Format::Code] {
        for (command, expected) in [
            ("jjdd", "a\nb\n"),
            ("jdj", "a\n"),
            ("jddp", "a\nc\nb\n"),
            ("jjyyp", "a\nb\nc\nc\n"),
            ("jjccx", "a\nb\nx\n"),
        ] {
            let (mut core, view) = editor("a\nb\nc\n", format);
            keys(&mut core, view, command);
            if command.contains('x') {
                key(&mut core, view, Key::Escape);
            }
            assert_eq!(
                core.document().source_bytes(),
                expected.as_bytes(),
                "{format:?} {command}"
            );
        }
        let (mut core, view) = editor("if a {\n    b();\n}\n", format);
        keys(&mut core, view, "j2ccx");
        key(&mut core, view, Key::Escape);
        assert_eq!(
            core.document().source_bytes(),
            b"if a {\n    x\n",
            "{format:?} counted change"
        );
    }
}

#[test]
fn whitespace_objects_and_insert_word_delete_keep_session_and_line_boundaries() {
    for format in [Format::PlainText, Format::Code] {
        for (source, prefix, expected) in [
            ("x\n\ny\n", "jviwd", "x\ny\n"),
            ("a\n\n\nb\n", "jjciwx", "a\n\nx\nb\n"),
            ("a\n\n\nb\n", "jjcwx", "a\n\nx\nb\n"),
        ] {
            let (mut core, view) = editor(source, format);
            keys(&mut core, view, prefix);
            if prefix.contains('x') {
                key(&mut core, view, Key::Escape);
            }
            assert_eq!(
                core.document().source_bytes(),
                expected.as_bytes(),
                "{format:?} {prefix}"
            );
        }
        let (mut core, view) = editor("paragraph", format);
        keys(&mut core, view, "5lixyz");
        key(&mut core, view, Key::Ctrl('w'));
        assert_eq!(core.document().owned_text(), "paragraph");
        key(&mut core, view, Key::Ctrl('w'));
        assert_eq!(core.document().owned_text(), "raph");
    }
    let (mut core, view) = editor("x\n\n   y", Format::Code);
    keys(&mut core, view, "2j0diw");
    assert_eq!(core.document().source_bytes(), b"x\n\ny");
    let (mut core, view) = editor("a<br>b", Format::Code);
    keys(&mut core, view, "3lRxyz");
    key(&mut core, view, Key::Ctrl('w'));
    key(&mut core, view, Key::Escape);
    assert_eq!(core.document().source_bytes(), b"a<br>b");
}

#[test]
fn literal_remaining_boundary_commands_follow_vim_without_touching_terminal_breaks() {
    for format in [Format::PlainText, Format::Code] {
        for (source, command, expected) in [
            ("one.\ntwo\n", "v$d", "two\n"),
            ("p1 a.\np1 b.\n\np2\n", "dip", "\np2\n"),
            ("a\n   \n", "jIx", "a\n   x\n"),
            ("ab\ncd\n", "l~x", "a\ncd\n"),
            ("ab\ncd\n", "l~.", "ab\ncd\n"),
        ] {
            let (mut core, view) = editor(source, format);
            keys(&mut core, view, command);
            if command == "jIx" {
                key(&mut core, view, Key::Escape);
            }
            assert_eq!(
                core.document().source_bytes(),
                expected.as_bytes(),
                "{format:?} {command}"
            );
        }
        let (mut core, view) = editor("alpha beta\n", format);
        keys(&mut core, view, "4lr");
        key(&mut core, view, Key::Enter);
        assert_eq!(core.document().source_bytes(), b"alph\nbeta\n");
        let (mut core, view) = editor("ab\n\ncd\n", format);
        keys(&mut core, view, "w");
        assert_eq!(core.command_state(view).unwrap().cursor(), 3);
        keys(&mut core, view, "wb");
        assert_eq!(core.command_state(view).unwrap().cursor(), 3);
    }
}

#[test]
fn rich_open_above_preserves_consecutive_heading_and_reference_owners() {
    for (source, target) in [
        ("# A\n## B\n### C\n#### D\n##### E\n###### F", "B"),
        ("\na", "a"),
        ("[ref]: /url \"title\"\n[other]: <x y>", "[other]"),
    ] {
        let (mut core, view) = editor(source, Format::Markdown);
        let cursor = core.document().owned_text().find(target).unwrap();
        core.handle(
            view,
            CoreEvent::PlaceCursor {
                document_revision: core.document().revision(),
                text_offset: cursor,
                affinity: viem_core::layout::BoundaryAffinity::Downstream,
                extend_selection: false,
            },
        )
        .unwrap();
        keys(&mut core, view, "Ox");
        key(&mut core, view, Key::Escape);
        let reopened = Document::from_bytes(
            core.document().source_bytes(),
            Encoding::Utf8,
            Format::Markdown,
        )
        .unwrap();
        assert_eq!(reopened.owned_text(), core.document().owned_text(), "{source:?}");
        keys(&mut core, view, "u");
        assert_eq!(core.document().source_bytes(), source.as_bytes());
    }
}

#[test]
fn rich_linewise_put_preserves_markdown_owners_and_exact_undo() {
    for (source, operation) in [
        ("```\ncode\n```", "ddp"),
        ("**[bold link](u)**", "ddp"),
        ("# Heading #", "yyP"),
        ("# Heading #", "yyp"),
        ("# Heading #", "ddP"),
        ("``code with ` tick``", "yyp"),
        ("\n\na", "yyp"),
        ("`**not bold**`", "yyp"),
    ] {
        let (mut core, view) = editor(source, Format::Markdown);
        let original = core.document().owned_text();
        keys(&mut core, view, operation);
        let expected = if operation.starts_with("dd") {
            original.clone()
        } else if source == "\n\na" {
            "\n\na".to_owned()
        } else {
            format!("{original}\n{original}")
        };
        assert_eq!(core.document().owned_text(), expected, "{source:?} {operation}");
        let reopened = Document::from_bytes(
            core.document().source_bytes(),
            Encoding::Utf8,
            Format::Markdown,
        )
        .unwrap();
        assert_eq!(
            reopened.owned_text(),
            core.document().owned_text(),
            "{source:?} {operation}"
        );
        if source.starts_with("# ") {
            assert!(reopened
                .projection()
                .blocks()
                .iter()
                .filter(|block| !block.range.is_empty())
                .all(|block| block.style.0 == "Heading1"));
        }
        if source.starts_with('`') && !source.starts_with("```") {
            assert_eq!(
                reopened
                    .projection()
                    .style_spans()
                    .iter()
                    .filter(|span| span.application
                        == viem_core::document::StyleApplication::Semantic(
                            viem_core::document::SemanticInlineStyle::Code
                        ))
                    .map(|span| span.range.len())
                    .sum::<usize>(),
                original.len() * 2
            );
        }
        keys(
            &mut core,
            view,
            if operation.starts_with("dd") {
                "uu"
            } else {
                "u"
            },
        );
        assert_eq!(
            core.document().source_bytes(),
            source.as_bytes(),
            "{source:?} {operation}"
        );
    }
}

#[test]
fn preview_shift_leaves_prose_and_literal_reference_definitions_unchanged() {
    for source in [
        "[ref]: /url \"title\"\n[other]: <x y>",
        "[ref]\n\n[ref]: /url",
        "[a][ref]\n\n[ref]: https://example.com",
    ] {
        let (mut core, view) = editor(source, Format::Markdown);
        let history = core.document().history_status();
        keys(&mut core, view, ">>");
        let reopened = Document::from_bytes(
            core.document().source_bytes(),
            Encoding::Utf8,
            Format::Markdown,
        )
        .unwrap();
        assert_eq!(reopened.owned_text(), core.document().owned_text(), "{source:?}");
        assert_eq!(core.document().source_bytes(), source.as_bytes());
        assert_eq!(core.document().history_status(), history);
    }
}

#[test]
fn rich_linewise_register_count_and_repeat_preserve_copied_treatments() {
    for source in ["# Heading #\n\nuntouched", "*italic*\n\nuntouched"] {
        let (mut core, view) = editor(source, Format::Markdown);
        let first = core
            .document()
            .owned_text()
            .split('\n')
            .next()
            .unwrap()
            .to_owned();
        keys(&mut core, view, "\"ayy\"a2p");
        assert_eq!(
            core.document().owned_text(),
            format!("{first}\n{first}\n{first}\nuntouched")
        );
        keys(&mut core, view, ".");
        assert_eq!(
            core.document().owned_text(),
            format!("{first}\n{first}\n{first}\n{first}\n{first}\nuntouched")
        );
        keys(&mut core, view, "uu");
        assert_eq!(core.document().source_bytes(), source.as_bytes());
    }
}

#[test]
fn global_independent_edits_batch_once_and_preserve_registers_history() {
    for (format, separator, body, expected_word) in [
        (Format::PlainText, "\n", "d", "beta"),
        (Format::Code, "\n", "d", "beta"),
        (Format::Markdown, "\n\n", "d", "beta"),
        (Format::PlainText, "\n", "s/a/z/g", "zlphz"),
    ] {
        let source = (0..200)
            .flat_map(|_| ["alpha", "beta"])
            .collect::<Vec<_>>()
            .join(separator);
        let (mut core, view) = editor(&source, format);
        keys(&mut core, view, ":set nowrap");
        key(&mut core, view, Key::Enter);
        let before = core.document().revision();
        keys(&mut core, view, &format!(":g/alpha/{body}"));
        key(&mut core, view, Key::Enter);
        assert_eq!(
            core.document().revision().0,
            before.0 + 1,
            "{format:?} {body}"
        );
        if body == "d" {
            assert_eq!(
                core.document().owned_text().split('\n').collect::<Vec<_>>(),
                vec![expected_word; 200]
            );
            assert_eq!(
                core.command_state(view)
                    .unwrap()
                    .register('"')
                    .unwrap()
                    .text,
                "alpha\n"
            );
        } else {
            assert_eq!(
                core.document().owned_text().split('\n').next(),
                Some(expected_word)
            );
        }
        let reopened =
            Document::from_bytes(core.document().source_bytes(), Encoding::Utf8, format).unwrap();
        assert_eq!(reopened.owned_text(), core.document().owned_text());
        keys(&mut core, view, "u");
        assert_eq!(core.document().source_bytes(), source.as_bytes());
    }
}

#[test]
fn rich_linewise_put_inside_multiline_code_retains_the_code_owner() {
    for (target, command, expected) in [
        ("one", "yyp", "one\none\ntwo"),
        ("two", "yyp", "one\ntwo\ntwo"),
        ("one", "ddp", "two\none"),
    ] {
        let source = "```\none\ntwo\n```";
        let (mut core, view) = editor(source, Format::Markdown);
        let cursor = core.document().owned_text().find(target).unwrap();
        core.handle(
            view,
            CoreEvent::PlaceCursor {
                document_revision: core.document().revision(),
                text_offset: cursor,
                affinity: viem_core::layout::BoundaryAffinity::Downstream,
                extend_selection: false,
            },
        )
        .unwrap();
        keys(&mut core, view, command);
        assert_eq!(core.document().owned_text(), expected);
        let reopened = Document::from_bytes(
            core.document().source_bytes(),
            Encoding::Utf8,
            Format::Markdown,
        )
        .unwrap();
        assert_eq!(reopened.owned_text(), expected);
        assert_eq!(reopened.projection().blocks().len(), 1);
        assert_eq!(reopened.projection().blocks()[0].style.0, "Code Block");
        keys(
            &mut core,
            view,
            if command.starts_with("dd") { "uu" } else { "u" },
        );
        assert_eq!(core.document().source_bytes(), source.as_bytes());
    }
}

#[test]
fn fix_verification_word_changes_keep_the_current_word_and_line_ending() {
    for format in [Format::PlainText, Format::Code, Format::Markdown] {
        for (source, command, expected) in [
            ("I saw a cat.\n", "wwcwx", "I saw x cat.\n"),
            ("ab\ncd\nef\n", "lcwx", "ax\ncd\nef\n"),
            ("ab\ncd\nef\n", "lc2wx", "ax\nef\n"),
            ("a\n", "cwx", "x\n"),
        ] {
            let (mut core, view) = editor(source, format);
            keys(&mut core, view, command);
            key(&mut core, view, Key::Escape);
            assert_eq!(
                core.document().source_bytes(),
                expected.as_bytes(),
                "{format:?} {command}"
            );
            keys(&mut core, view, "u");
            assert_eq!(core.document().source_bytes(), source.as_bytes());
        }
    }
}

#[test]
fn fix_verification_literal_operators_preserve_paragraph_and_eof_boundaries() {
    for format in [Format::PlainText, Format::Code] {
        for (source, command, expected) in [
            (
                "First paragraph.\nSecond line.\n\nLast line.",
                "Gdap",
                "First paragraph.\nSecond line.",
            ),
            ("a\nb\n\nc\n", "Gkdap", "a\nb\n"),
            ("ab\n", "$de", "a\n"),
            ("ab\n", "$dE", "a\n"),
            ("word   \n", "4lde", "word\n"),
            ("one\n\n", "2de", ""),
            ("ab\n", "$yeP", "abb\n"),
            ("ab\ncd\n", "jv$d", "ab\n\n"),
            ("s = '''\nmulti\nline\n'''\n", "jd2w", "s = '''\n'''\n"),
            (
                "s = '''\nmulti\nline\n'''\n",
                "jjdb",
                "s = '''\nline\n'''\n",
            ),
            ("plain\n\ttext\n", "jdd.", ""),
            ("P.\nS.\n\nL.\n", "2jdw", "P.\nS.\nL.\n"),
        ] {
            let (mut core, view) = editor(source, format);
            keys(&mut core, view, command);
            assert_eq!(
                core.document().source_bytes(),
                expected.as_bytes(),
                "{format:?} {command}"
            );
        }
    }
}

#[test]
fn fix_verification_ex_unicode_global_and_jump_targets() {
    for format in [Format::PlainText, Format::Code, Format::Markdown] {
        for command in [":d", ":.,$d", ":t0", ":m0"] {
            let (mut core, view) = editor("a\n\nbé", format);
            keys(&mut core, view, "G");
            keys(&mut core, view, command);
            key(&mut core, view, Key::Enter);
        }
        let (mut core, view) = editor("xyz", format);
        keys(&mut core, view, ":v/a/d");
        key(&mut core, view, Key::Enter);
        keys(&mut core, view, "Aéé");
        key(&mut core, view, Key::Escape);
        keys(&mut core, view, ":s/^/#/");
        key(&mut core, view, Key::Enter);
        assert!(core
            .document()
            .text_point(core.command_state(view).unwrap().cursor())
            .is_ok());
    }
    for format in [Format::PlainText, Format::Code] {
        let (mut core, view) = editor("a\nb\na", format);
        keys(&mut core, view, ":g/a/d");
        key(&mut core, view, Key::Enter);
        assert_eq!(core.document().source_bytes(), b"b");
        keys(&mut core, view, "u");
        assert_eq!(core.document().source_bytes(), b"a\nb\na");
    }
}

#[test]
fn fix_verification_replace_enter_keeps_indentation_and_source_cursor() {
    for (source, format, command, expected) in [
        (" * star\n", Format::PlainText, "lr", " \n star\n"),
        ("a\né👩‍💻", Format::Code, "G0r", "a\n\n👩‍💻"),
    ] {
        let (mut core, view) = editor(source, format);
        keys(&mut core, view, command);
        key(&mut core, view, Key::Enter);
        assert_eq!(core.document().source_bytes(), expected.as_bytes());
        assert!(core
            .document()
            .text_point(core.command_state(view).unwrap().cursor())
            .is_ok());
        keys(&mut core, view, "u");
        assert_eq!(core.document().source_bytes(), source.as_bytes());
    }
}

#[test]
fn fix_verification_markdown_paragraph_objects_use_semantic_owners() {
    let source = "# Title\n\nFirst para line one\nline two.\n\n- item a\n- item b\n\nLast para.";
    for format in [Format::Markdown] {
        for command in ["dap", "dip", "cipX", "d}", ">ap", "yap", "}"] {
            let (mut core, view) = editor(source, format);
            let at = core.document().owned_text().find("First").unwrap();
            core.handle(
                view,
                CoreEvent::PlaceCursor {
                    document_revision: core.document().revision(),
                    text_offset: at,
                    affinity: viem_core::document::BoundaryAffinity::Downstream,
                    extend_selection: false,
                },
            )
            .unwrap();
            keys(&mut core, view, command);
            let after = String::from_utf8(core.document().source_bytes()).unwrap();
            assert!(
                after.contains("item a") && after.contains("Last para."),
                "{format:?} {command}: {after:?}"
            );
            assert!(core.command_state(view).unwrap().cursor() < core.document().text_len() - 10);
        }
    }
}

#[test]
fn fix_verification_global_reveals_its_last_affected_line() {
    for format in [Format::PlainText, Format::Code, Format::Markdown] {
        let source = if format == Format::Markdown {
            "alpha\n\nbeta\n\n".repeat(100)
        } else {
            "alpha\nbeta\n".repeat(100)
        };
        let (mut core, view) = editor(&source, format);
        keys(&mut core, view, ":g/al/d");
        key(&mut core, view, Key::Enter);
        let state = core.command_state(view).unwrap();
        let layout = core.layout(view).unwrap();
        let geometry = layout
            .snapshot()
            .unwrap()
            .logical_endpoint_geometry(state.cursor(), state.boundary_affinity())
            .unwrap();
        assert!(
            geometry.rect.y >= layout.viewport_top()
                && geometry.rect.y < layout.viewport_top() + layout.height()
        );
    }
}

#[test]
fn fix_verification_page_keys_move_when_document_fits_the_viewport() {
    for format in [Format::PlainText, Format::Code, Format::Markdown] {
        for insert in [false, true] {
            let (mut core, view) = editor("a\n\nb\n\nc", format);
            if insert {
                keys(&mut core, view, "i");
            }
            key(&mut core, view, Key::PageDown);
            assert!(core.command_state(view).unwrap().cursor() > 0);
            key(&mut core, view, Key::PageUp);
            assert_eq!(core.command_state(view).unwrap().cursor(), 0);
        }
    }
}

#[test]
fn fix_verification_wrapped_heading_transfer_accepts_before_document_destination() {
    let source = "# A heading containing enough words to wrap across multiple rows\n\nend";
    for command in [":m0", ":t0"] {
        let document =
            Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, Format::Markdown)
                .unwrap();
        let mut core = Core::new(document);
        let view = core.add_view(MockTextMeasurementProvider::new(), 140., 400.);
        keys(&mut core, view, command);
        key(&mut core, view, Key::Enter);
        assert!(core
            .document()
            .text_point(core.command_state(view).unwrap().cursor())
            .is_ok());
        let reopened = Document::from_bytes(
            core.document().source_bytes(),
            Encoding::Utf8,
            Format::Markdown,
        )
        .unwrap();
        assert_eq!(core.document().owned_text(), reopened.owned_text());
        if command == ":t0" {
            assert_eq!(
                core.document()
                    .projection()
                    .blocks()
                    .iter()
                    .filter(|block| block.style.0 == "Heading1")
                    .count(),
                2
            );
            let changed = core.document().source_bytes();
            keys(&mut core, view, "u");
            assert_eq!(core.document().source_bytes(), source.as_bytes());
            key(&mut core, view, Key::Ctrl('r'));
            assert_eq!(core.document().source_bytes(), changed);
        } else {
            assert_eq!(core.document().source_bytes(), source.as_bytes());
        }
    }
}

#[test]
fn fix_verification_wide_table_ex_endpoints_finish_layout_resolution() {
    let source = "| one | two | three | four | five | six |\n|---|---|---|---|---|---|\n| 1 | 2 | 3 | 4 | 5 | 6 |\n| alpha | beta | gamma | delta | epsilon | zeta |";
    for command in [":$d", ":.,$d", ":m$", ":t$"] {
        let document =
            Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, Format::Markdown)
                .unwrap();
        let mut core = Core::new(document);
        let view = core.add_view(MockTextMeasurementProvider::new(), 140., 400.);
        keys(&mut core, view, command);
        let result = core
            .handle_with_layout(view, CoreEvent::Input(InputEvent::Key(Key::Enter)))
            .unwrap();
        assert!(!matches!(
            result.command.unwrap().status,
            CommandStatus::NeedsMoreLayout(_)
        ));
        assert!(core
            .document()
            .text_point(core.command_state(view).unwrap().cursor())
            .is_ok());
    }
}

#[test]
fn markdown_counted_paragraph_objects_keep_exact_undo_units() {
    for format in [Format::Markdown] {
        for command in ["2dap", "d2ap"] {
            let source = "one\n\ntwo\n\nthree";
            let (mut core, view) = editor(source, format);
            keys(&mut core, view, command);
            assert_eq!(core.document().owned_text(), "three", "{format:?} {command}");
            keys(&mut core, view, "u");
            assert_eq!(core.document().source_bytes(), source.as_bytes());
        }
    }
}
