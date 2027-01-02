use super::*;

fn referenced_text(arena: &[u8], reference: ViemEffectBytesRef) -> &str {
    let start = usize::try_from(reference.offset).unwrap();
    let length = usize::try_from(reference.length).unwrap();
    std::str::from_utf8(&arena[start..start + length]).unwrap()
}

#[test]
fn effect_batch_export_is_ordered_lossless_two_pass_and_owned() {
    use crate::command::clipboard::{ClipboardContent, ClipboardTarget, ClipboardWriteRequest};
    use crate::command::ex_execute::{
        ExFileRequest, ExNavigation, ExNormalRequest, ExOptionDisplay, ExOptionName, ExOptionValue,
        ResolvedExRange,
    };
    use crate::command::{RegisterKind, RegisterValue};
    use crate::document::{DocumentId, Revision};

    fn fixture_range(start: usize, end: usize) -> ResolvedExRange {
        use crate::command::ex_execute::{ExLineDomain, ResolvedExLine};
        let line = |index| ResolvedExLine {
            domain: ExLineDomain::PhysicalSource,
            index,
            content: index..index + 1,
            text: index..index + 1,
            source: Some(index..index + 1),
            source_content: Some(index..index + 1),
            position: crate::command::layout_motion::VisualPosition {
                text_offset: index,
                affinity: crate::document::BoundaryAffinity::Downstream,
            },
        };
        ResolvedExRange {
            document: DocumentId(0xdecaf),
            revision: Revision(42),
            start: line(start),
            end: line(end),
            text: start..end + 1,
            source: Some(start..end),
            lines: Vec::new(),
        }
    }
    let file_range = fixture_range(2, 4);
    let mut ex = CapturedEx::default();
    ex.document_changed = true;
    ex.navigation = Some(ExNavigation::TextOffset(37));
    ex.substitutions = 9;
    ex.requests = vec![
        CapturedRequest::File(ExFileRequest::Edit {
            path: Some("文章/é.md".into()),
            force: true,
        }),
        CapturedRequest::File(ExFileRequest::New { force: false }),
        CapturedRequest::File(ExFileRequest::Write {
            path: Some("写す.txt".into()),
            force: true,
            range: Some(Box::new(file_range)),
        }),
        CapturedRequest::File(ExFileRequest::SaveAs {
            path: "別名.md".into(),
            force: false,
        }),
        CapturedRequest::File(ExFileRequest::Quit { force: true }),
        CapturedRequest::File(ExFileRequest::QuitAll { force: false }),
        CapturedRequest::File(ExFileRequest::WriteQuit {
            path: None,
            force: true,
            range: Some(Box::new(fixture_range(0, 1))),
        }),
        CapturedRequest::File(ExFileRequest::Xit {
            path: Some("終了.txt".into()),
            force: false,
        }),
        CapturedRequest::File(ExFileRequest::WriteAll { force: true }),
        CapturedRequest::Info(CapturedInfo::Marks {
            names: vec!['a', 'é', 'λ'],
            marks: vec![OwnedResolvedMark {
                name: 'é',
                point: OwnedResolvedPoint {
                    utf8_offset: 12,
                    hard_line_index: 2,
                    hard_line_range: 10..19,
                    grapheme_column: 1,
                    line_text: "héllo λ".into(),
                },
            }],
        }),
        CapturedRequest::Info(CapturedInfo::Registers {
            names: vec!['"', '+', 'ß'],
            registers: vec![OwnedResolvedRegister {
                name: '+',
                value: RegisterValue::try_new(
                    "一\n二",
                    RegisterKind::Characterwise,
                    vec!["一".len()],
                )
                .unwrap(),
            }],
        }),
        CapturedRequest::Info(CapturedInfo::Jumps(vec![OwnedResolvedJump {
            list_index: 3,
            current: true,
            point: OwnedResolvedPoint {
                utf8_offset: 22,
                hard_line_index: 4,
                hard_line_range: 20..28,
                grapheme_column: 2,
                line_text: "jump 🦀".into(),
            },
        }])),
        CapturedRequest::Info(CapturedInfo::Options(vec![
            ExOptionDisplay {
                name: ExOptionName::Wrap,
                value: ExOptionValue::Boolean(true),
            },
            ExOptionDisplay {
                name: ExOptionName::IgnoreCase,
                value: ExOptionValue::Boolean(false),
            },
            ExOptionDisplay {
                name: ExOptionName::FileFormat,
                value: ExOptionValue::FileFormat(FileFormat::Dos),
            },
            ExOptionDisplay {
                name: ExOptionName::FileFormats,
                value: ExOptionValue::FileFormats(vec![
                    FileFormat::Unix,
                    FileFormat::Dos,
                    FileFormat::Mac,
                ]),
            },
        ])),
        CapturedRequest::Info(CapturedInfo::PrintLines {
            range: Box::new(fixture_range(5, 7)),
            number: true,
            list: true,
            lines: vec![
                OwnedResolvedTextLine {
                    hard_line_index: 5,
                    utf8_range: 30..38,
                    text: "print é".into(),
                },
                OwnedResolvedTextLine {
                    hard_line_index: 6,
                    utf8_range: 39..42,
                    text: "終".into(),
                },
            ],
        }),
        CapturedRequest::Normal(Box::new(ExNormalRequest {
            range: fixture_range(8, 9),
            commands: "gUiwé".into(),
            literal: true,
            at_cursor: false,
        })),
    ];
    let portable = RegisterValue::try_new("α\nβ", RegisterKind::Linewise, vec!["α".len()]).unwrap();
    let batch = OwnedEffectBatch {
        export: Default::default(),
        document_id: DocumentId(0xdecaf),
        document_revision: Revision(42),
        buffer_revision: Revision(42),
        ex_outcome: Some(ex),
        clipboard_writes: vec![
            ClipboardWriteRequest::new(
                ClipboardTarget::Clipboard,
                ClipboardContent::from_plain_text("plain 👋"),
            ),
            ClipboardWriteRequest::from_register(ClipboardTarget::Primary, portable),
        ],
    };
    let handle = reserve_effect_batch().unwrap().commit(batch).unwrap();

    let mut info = ViemEffectBatchInfo::default();
    assert_eq!(
        unsafe { viem_effect_batch_info(handle, &mut info) },
        ViemStatus::Ok
    );
    assert_eq!(info.batch_handle, handle);
    assert_eq!(info.document_id, 0xdecaf);
    assert_eq!(info.document_revision, 42);
    assert_eq!(info.clipboard_write_count, 2);
    assert_eq!(info.ex_request_count, 15);
    assert_eq!(info.ex_option_count, 4);
    assert_eq!(info.ex_mark_count, 1);
    assert_eq!(info.ex_register_count, 1);
    assert_eq!(info.ex_jump_count, 1);
    assert_eq!(info.ex_text_line_count, 2);
    assert_eq!(info.file_format_count, 3);
    assert_eq!(info.hard_break_count, 2);
    assert_eq!(info.navigation_utf8_offset, 37);
    assert_eq!(info.substitution_count, 9);
    assert_eq!(
        info.flags,
        VIEM_EFFECT_BATCH_HAS_EX_OUTCOME
            | VIEM_EFFECT_BATCH_EX_DOCUMENT_CHANGED
            | VIEM_EFFECT_BATCH_EX_HAS_NAVIGATION
    );

    let mut borrowed = ViemEffectBatchView::default();
    assert_eq!(
        unsafe { viem_effect_batch_read(handle, &mut borrowed) },
        ViemStatus::Ok
    );
    assert_eq!(borrowed.info, info);
    let mut second = ViemEffectBatchView::default();
    assert_eq!(
        unsafe { viem_effect_batch_read(handle, &mut second) },
        ViemStatus::Ok
    );
    assert_eq!(
        borrowed.strings, second.strings,
        "immutable storage survives repeated reads"
    );
    assert_eq!(
        unsafe { viem_effect_batch_read(handle, std::ptr::null_mut()) },
        ViemStatus::NullPointer
    );
    let writes = unsafe {
        std::slice::from_raw_parts(
            borrowed.clipboard_writes,
            info.clipboard_write_count as usize,
        )
    }
    .to_vec();
    let requests =
        unsafe { std::slice::from_raw_parts(borrowed.ex_requests, info.ex_request_count as usize) }
            .to_vec();
    let options =
        unsafe { std::slice::from_raw_parts(borrowed.ex_options, info.ex_option_count as usize) }
            .to_vec();
    let marks =
        unsafe { std::slice::from_raw_parts(borrowed.ex_marks, info.ex_mark_count as usize) }
            .to_vec();
    let registers = unsafe {
        std::slice::from_raw_parts(borrowed.ex_registers, info.ex_register_count as usize)
    }
    .to_vec();
    let jumps =
        unsafe { std::slice::from_raw_parts(borrowed.ex_jumps, info.ex_jump_count as usize) }
            .to_vec();
    let text_lines = unsafe {
        std::slice::from_raw_parts(borrowed.ex_text_lines, info.ex_text_line_count as usize)
    }
    .to_vec();
    let file_formats = unsafe {
        std::slice::from_raw_parts(borrowed.file_formats, info.file_format_count as usize)
    }
    .to_vec();
    let hard_breaks =
        unsafe { std::slice::from_raw_parts(borrowed.hard_breaks, info.hard_break_count as usize) }
            .to_vec();
    let strings =
        unsafe { std::slice::from_raw_parts(borrowed.strings, info.string_bytes as usize) }
            .to_vec();
    assert_eq!(writes[0].target, VIEM_CLIPBOARD_TARGET_CLIPBOARD);
    assert_eq!(writes[0].flags, 0);
    assert_eq!(writes[0].register_kind, VIEM_REGISTER_KIND_NONE);
    assert_eq!(referenced_text(&strings, writes[0].plain_text), "plain 👋");
    assert_eq!(writes[1].target, VIEM_CLIPBOARD_TARGET_PRIMARY);
    assert_eq!(writes[1].flags, VIEM_CLIPBOARD_WRITE_HAS_PORTABLE_REGISTER);
    assert_eq!(writes[1].register_kind, VIEM_REGISTER_KIND_LINE);
    assert_eq!(referenced_text(&strings, writes[1].plain_text), "α\nβ");
    assert_eq!(hard_breaks, vec![2, 3]);

    assert_eq!(
        requests
            .iter()
            .map(|request| request.kind)
            .collect::<Vec<_>>(),
        (VIEM_EX_FRONTEND_EDIT..=VIEM_EX_FRONTEND_NORMAL).collect::<Vec<_>>()
    );
    assert!(requests
        .iter()
        .all(|request| { request.document_id == 0xdecaf && request.document_revision == 42 }));
    assert_eq!(
        requests[0].flags,
        VIEM_EX_FRONTEND_FORCE | VIEM_EX_FRONTEND_HAS_PATH
    );
    assert_eq!(referenced_text(&strings, requests[0].text), "文章/é.md");
    assert_eq!(
        requests[2].flags,
        VIEM_EX_FRONTEND_FORCE | VIEM_EX_FRONTEND_HAS_PATH | VIEM_EX_FRONTEND_HAS_RANGE
    );
    assert_eq!(referenced_text(&strings, requests[2].text), "写す.txt");
    assert_eq!(
        (requests[2].hard_line_start, requests[2].hard_line_end),
        (2, 4)
    );
    assert_eq!(referenced_text(&strings, requests[3].text), "別名.md");
    assert_eq!(referenced_text(&strings, requests[7].text), "終了.txt");
    assert_eq!(referenced_text(&strings, requests[9].text), "aéλ");
    assert_eq!(referenced_text(&strings, requests[10].text), "\"+ß");
    assert_eq!(
        (requests[12].first_option, requests[12].option_count),
        (0, 4)
    );
    assert_eq!(
        (requests[9].first_payload, requests[9].payload_count),
        (0, 1)
    );
    assert_eq!(
        (requests[10].first_payload, requests[10].payload_count),
        (0, 1)
    );
    assert_eq!(
        (requests[11].first_payload, requests[11].payload_count),
        (0, 1)
    );
    assert_eq!(
        options.iter().map(|option| option.name).collect::<Vec<_>>(),
        vec![
            VIEM_EX_OPTION_WRAP,
            VIEM_EX_OPTION_IGNORECASE,
            VIEM_EX_OPTION_FILE_FORMAT,
            VIEM_EX_OPTION_FILE_FORMATS,
        ]
    );
    assert_eq!(options[0].scalar_value, 1);
    assert_eq!(options[1].scalar_value, 0);
    assert_eq!(options[2].scalar_value, VIEM_FILE_FORMAT_DOS);
    assert_eq!(
        (options[3].first_file_format, options[3].file_format_count),
        (0, 3)
    );
    assert_eq!(
        file_formats,
        vec![
            VIEM_FILE_FORMAT_UNIX,
            VIEM_FILE_FORMAT_DOS,
            VIEM_FILE_FORMAT_MAC,
        ]
    );
    assert_eq!(
        requests[13].flags,
        VIEM_EX_FRONTEND_HAS_RANGE | VIEM_EX_FRONTEND_NUMBER | VIEM_EX_FRONTEND_LIST
    );
    assert_eq!(
        (requests[13].hard_line_start, requests[13].hard_line_end),
        (5, 7)
    );
    assert_eq!(
        (requests[13].first_payload, requests[13].payload_count),
        (0, 2)
    );
    assert_eq!(
        requests[14].flags,
        VIEM_EX_FRONTEND_HAS_RANGE | VIEM_EX_FRONTEND_LITERAL
    );
    assert_eq!(referenced_text(&strings, requests[14].text), "gUiwé");
    assert_eq!(
        (requests[14].hard_line_start, requests[14].hard_line_end),
        (8, 9)
    );
    assert_eq!(marks[0].name, u32::from('é'));
    assert_eq!(marks[0].utf8_offset, 12);
    assert_eq!(marks[0].grapheme_column, 1);
    assert_eq!(referenced_text(&strings, marks[0].line_text), "héllo λ");
    assert_eq!(registers[0].name, u32::from('+'));
    assert_eq!(registers[0].register_kind, VIEM_REGISTER_KIND_CHARACTER);
    assert_eq!(referenced_text(&strings, registers[0].text), "一\n二");
    assert_eq!(
        (registers[0].first_hard_break, registers[0].hard_break_count),
        (1, 1)
    );
    assert_eq!(jumps[0].flags, VIEM_EX_JUMP_CURRENT);
    assert_eq!(jumps[0].list_index, 3);
    assert_eq!(referenced_text(&strings, jumps[0].line_text), "jump 🦀");
    assert_eq!(text_lines[0].hard_line_index, 5);
    assert_eq!(referenced_text(&strings, text_lines[0].text), "print é");
    assert_eq!(referenced_text(&strings, text_lines[1].text), "終");

    let mut history_ex = CapturedEx::default();
    history_ex.navigation = Some(ExNavigation::HistoryRestoration);
    let history_batch = OwnedEffectBatch {
        export: Default::default(),
        document_id: DocumentId(1),
        document_revision: Revision(2),
        buffer_revision: Revision(2),
        ex_outcome: Some(history_ex),
        clipboard_writes: Vec::new(),
    };
    let history = history_batch.view(99).unwrap();
    assert_eq!(
        history.info.flags,
        VIEM_EFFECT_BATCH_HAS_EX_OUTCOME
            | VIEM_EFFECT_BATCH_EX_HAS_NAVIGATION
            | VIEM_EFFECT_BATCH_EX_NAVIGATION_HISTORY
    );

    assert_eq!(viem_effect_batch_release(handle), ViemStatus::Ok);
    info.batch_handle = u64::MAX;
    assert_eq!(
        unsafe { viem_effect_batch_info(handle, &mut info) },
        ViemStatus::InvalidHandle
    );
    assert_eq!(info, ViemEffectBatchInfo::default());
    assert_eq!(viem_effect_batch_release(handle), ViemStatus::InvalidHandle);
    assert_eq!(viem_effect_batch_release(0), ViemStatus::InvalidHandle);
}

#[test]
fn mixed_requests_keep_their_payloads_and_revisions_until_first_read_after_an_edit() {
    use crate::document::ViewPresentation;
    use crate::layout::MockTextMeasurementProvider;

    let document =
        Document::from_bytes(b"# old\nnext".to_vec(), Encoding::Utf8, Format::Markdown).unwrap();
    let mut core = Core::new(document);
    let preview = core.add_view(MockTextMeasurementProvider::new(), 300., 100.);
    let source = core.add_view(MockTextMeasurementProvider::new(), 300., 100.);
    core.set_view_presentation(source, ViewPresentation::literal())
        .unwrap();
    let key = |core: &mut Core<MockTextMeasurementProvider>, ch| {
        core.handle(source, CoreEvent::Input(InputEvent::key(ch)))
            .unwrap()
            .command
            .unwrap()
    };
    for ch in "0ma3lmb".chars() {
        key(&mut core, ch);
    }
    let mut command = key(&mut core, '0');
    let buffer_revision = core.view_document(preview).revision();
    let view_revision = core.view_document(source).revision();
    assert_ne!(view_revision, buffer_revision);
    let mut ex = ExOutcome::default();
    ex.frontend_requests = vec![
        ExFrontendRequest::Info(ExInfoRequest::Marks(vec!['b'])),
        ExFrontendRequest::File(ExFileRequest::Write {
            path: Some("copy.md".into()),
            force: true,
            range: None,
        }),
        ExFrontendRequest::Info(ExInfoRequest::Message("saved".into())),
        ExFrontendRequest::Info(ExInfoRequest::Marks(vec!['a'])),
        ExFrontendRequest::File(ExFileRequest::SaveAs {
            path: "new.md".into(),
            force: false,
        }),
        ExFrontendRequest::File(ExFileRequest::WriteQuit {
            path: None,
            force: false,
            range: None,
        }),
        ExFrontendRequest::File(ExFileRequest::Xit {
            path: None,
            force: false,
        }),
    ];
    command.ex_outcome = Some(ex);
    let batch = OwnedEffectBatch::from_command(
        core.view_document(source),
        core.command_state(source).unwrap(),
        &ClipboardCommandContext::new(),
        Some(command),
    )
    .unwrap();
    let handle = reserve_effect_batch().unwrap().commit(batch).unwrap();
    key(&mut core, 'x');
    assert_ne!(core.view_document(source).revision(), view_revision);
    drop(core);

    let mut view = ViemEffectBatchView::default();
    assert_eq!(
        unsafe { viem_effect_batch_read(handle, &mut view) },
        ViemStatus::Ok
    );
    assert_eq!(view.info.document_revision, view_revision.0);
    assert_eq!(view.info.ex_request_count, 7);
    assert_eq!(view.info.ex_mark_count, 2);
    let requests = unsafe { std::slice::from_raw_parts(view.ex_requests, 7) };
    let marks = unsafe { std::slice::from_raw_parts(view.ex_marks, 2) };
    let strings =
        unsafe { std::slice::from_raw_parts(view.strings, view.info.string_bytes as usize) };
    for (index, request) in requests.iter().enumerate() {
        let expected = match index {
            0 | 2 | 3 => view_revision,
            _ => buffer_revision,
        };
        assert_eq!(request.document_revision, expected.0, "request {index}");
    }
    assert_eq!(referenced_text(strings, requests[1].text), "copy.md");
    assert_eq!(referenced_text(strings, requests[2].text), "saved");
    for (request, payload, name, offset) in [(0, 0, 'b', 3), (3, 1, 'a', 0)] {
        assert_eq!(requests[request].first_payload, payload as u64);
        assert_eq!(requests[request].payload_count, 1);
        assert_eq!(marks[payload].name, u32::from(name));
        assert_eq!(marks[payload].utf8_offset, offset);
        assert_eq!(referenced_text(strings, marks[payload].line_text), "# old");
    }
    assert_eq!(viem_effect_batch_release(handle), ViemStatus::Ok);
}
