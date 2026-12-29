use viem_core::command::{CommandStatus, InputEvent, Key, LineMode, Mode, NavigationKey};
use viem_core::command::composition::{CompositionEvent, CompositionTarget, CompositionUpdate};
use viem_core::document::{Encoding, Format};
use viem_core::layout::MockTextMeasurementProvider;
use viem_core::{Core, CoreEvent, Document, ViewId};

fn editor(document: Document, width: f32) -> (Core<MockTextMeasurementProvider>, ViewId) {
    let mut core = Core::new(document);
    let view = core.add_view(MockTextMeasurementProvider::new(), width, 200.0);
    (core, view)
}
fn key(core: &mut Core<MockTextMeasurementProvider>, view: ViewId, key: Key) {
    let result = core
        .handle(view, CoreEvent::Input(InputEvent::Key(key)))
        .unwrap();
    let status = result.command.unwrap().status;
    assert!(
        matches!(status, CommandStatus::Complete | CommandStatus::Pending),
        "{key:?}: {status:?}"
    );
}
fn keys(core: &mut Core<MockTextMeasurementProvider>, view: ViewId, input: &str) {
    for c in input.chars() {
        key(core, view, Key::Char(c));
    }
}

#[test]
fn geometry_line_selection_honors_command_selectmode_counts_and_shape_changes() {
    let source = "abcdef ghi jkl mno\nsecond line\nthird line";
    for mode in [LineMode::Visual, LineMode::PhysicalSource] {
        for count in [1, 2] {
            let (mut core, view) = editor(Document::new(source), 55.);
            core.handle(view, CoreEvent::SetLineMode(mode)).unwrap();
            keys(&mut core, view, ":set noautoselect selectmode=cmd keymodel=stopsel");
            key(&mut core, view, Key::Enter);
            let end = if mode == LineMode::Visual {
                core.layout(view).unwrap().snapshot().unwrap().rows[count - 1].text_range.end
            } else {
                source.match_indices('\n').nth(count - 1).unwrap().0 + 1
            };
            keys(&mut core, view, if count == 1 { "V" } else { "2V" });
            let state = core.command_state(view).unwrap();
            assert_eq!(state.mode(), Mode::VisualLine);
            assert!(state.is_select_mode(), "{mode:?}, count {count}");
            assert!(!state.is_native_selection());
            assert_eq!(core.list_selection_identity(view).unwrap().range(), 0..end);
            assert_eq!(core.document().source_bytes(), source.as_bytes());

            // Switching to Visual and back must retain the checked line range;
            // character shape then uses inclusive Vim boundaries.
            key(&mut core, view, Key::Ctrl('g'));
            assert!(!core.command_state(view).unwrap().is_text_selection());
            key(&mut core, view, Key::Char('v'));
            let active = core.command_state(view).unwrap().cursor();
            assert_eq!(core.list_selection_identity(view).unwrap().range(), 0..active + 1);
            key(&mut core, view, Key::Char('V'));
            key(&mut core, view, Key::Ctrl('g'));
            assert!(core.command_state(view).unwrap().is_select_mode());
            assert_eq!(core.list_selection_identity(view).unwrap().range(), 0..end);
            core.handle(view, CoreEvent::Input(InputEvent::Text("X".into()))).unwrap();
            assert_eq!(core.document().owned_text(), format!("X{}", &source[end..]));
            key(&mut core, view, Key::Escape);
            keys(&mut core, view, "u");
            assert_eq!(core.document().source_bytes(), source.as_bytes());
            key(&mut core, view, Key::Ctrl('r'));
            assert_eq!(core.document().owned_text(), format!("X{}", &source[end..]));
        }
    }
}

#[test]
fn command_line_selection_retires_prior_native_return_mode() {
    for mode in [LineMode::Visual, LineMode::PhysicalSource] {
        for insert in ['i', 'R'] {
            let (mut core, view) = editor(Document::new("abcdef ghi jkl\nsecond"), 55.);
            core.handle(view, CoreEvent::SetLineMode(mode)).unwrap();
            keys(&mut core, view, ":set autoselect selectmode=cmd keymodel=stopsel");
            key(&mut core, view, Key::Enter);
            key(&mut core, view, Key::Char(insert));
            key(&mut core, view, Key::ModifiedNavigation { key: NavigationKey::Right, modifiers: 1 });
            assert_eq!(core.command_state(view).unwrap().is_native_selection(), insert == 'i');
            let cancelled = core.handle(view, CoreEvent::Input(InputEvent::Key(Key::Escape))).unwrap();
            assert_eq!(cancelled.command.unwrap().status, CommandStatus::Cancelled);
            key(&mut core, view, Key::Char('V'));
            assert!(core.command_state(view).unwrap().is_select_mode(), "{mode:?}, {insert}");
            key(&mut core, view, Key::Right);
            assert_eq!(core.command_state(view).unwrap().mode(), Mode::Normal,
                "new command selection must not resume the previous {insert} session");
            assert!(!core.command_state(view).unwrap().is_text_selection());
            assert_eq!(core.document().owned_text(), "abcdef ghi jkl\nsecond");
        }
    }
}

#[test]
fn command_selectmode_keeps_unsupported_operator_line_forcing_atomic() {
    for mode in [LineMode::Visual, LineMode::PhysicalSource] {
        let source = "abcdef ghi jkl\nsecond\nthird";
        let (mut core, view) = editor(Document::new(source), 55.);
        core.handle(view, CoreEvent::SetLineMode(mode)).unwrap();
        keys(&mut core, view, ":set noautoselect selectmode=cmd");
        key(&mut core, view, Key::Enter);
        keys(&mut core, view, "\"ad");
        let rejected = core.handle(view, CoreEvent::Input(InputEvent::key('V'))).unwrap();
        assert!(matches!(rejected.command.unwrap().status, CommandStatus::Unsupported(_)));
        let state = core.command_state(view).unwrap();
        assert_eq!(state.mode(), Mode::Normal);
        assert!(!state.is_text_selection());
        assert!(state.register('a').is_none());
        assert_eq!(core.document().source_bytes(), source.as_bytes());
    }
}
#[test]
fn visual_row_end_delete_counts_repeat_and_exact_undo() {
    let original = "abc def ghi jkl mno\nsecond paragraph";
    let (mut core, view) = editor(Document::new(original), 55.0);
    let row = core.layout(view).unwrap().snapshot().unwrap().rows[0]
        .text_range
        .clone();
    assert!(row.end < original.find('\n').unwrap());
    keys(&mut core, view, "$");
    assert_eq!(core.command_state(view).unwrap().cursor(), row.end - 1);
    keys(&mut core, view, "0\"add");
    assert_eq!(core.document().owned_text(), &original[row.end..]);
    assert_eq!(
        core.command_state(view)
            .unwrap()
            .register('a')
            .unwrap()
            .text,
        &original[row.clone()]
    );
    keys(&mut core, view, "u");
    assert_eq!(core.document().owned_text(), original);
    keys(&mut core, view, "2dd");
    let after = core.document().owned_text();
    assert!(after.len() < original.len() - row.len());
    keys(&mut core, view, ".");
    assert!(core.document().text_len() < after.len());
    keys(&mut core, view, "u");
    assert_eq!(core.document().owned_text(), after);
}

#[test]
fn code_views_default_to_physical_source_lines() {
    for (format, expected) in [
        (Format::Code, LineMode::PhysicalSource),
        (Format::PlainText, LineMode::Visual),
    ] {
        let document =
            Document::from_bytes(b"first\nsecond".to_vec(), Encoding::Utf8, format).unwrap();
        let (core, view) = editor(document, 200.0);
        assert_eq!(
            core.command_state(view).unwrap().line_mode(),
            expected,
            "{format:?}"
        );
    }
}

#[test]
fn native_vertical_arrows_follow_wrapped_rows_in_physical_line_mode() {
    for start in ["", "i", "R", "v", "V"] {
        let source = "alpha beta gamma delta epsilon zeta eta theta\nnext";
        let (mut core, view) = editor(Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, Format::Code).unwrap(), 90.);
        let second = core.layout(view).unwrap().snapshot().unwrap().rows[1].text_range.start;
        assert!(second < source.find('\n').unwrap());
        keys(&mut core, view, start);
        key(&mut core, view, Key::Down);
        assert_eq!(core.command_state(view).unwrap().cursor(), second, "{start:?}");
        key(&mut core, view, Key::Up);
        assert_eq!(core.command_state(view).unwrap().cursor(), 0, "{start:?}");
        assert_eq!(core.command_state(view).unwrap().line_mode(), LineMode::PhysicalSource);
        assert_eq!(core.document().source_bytes(), source.as_bytes());
    }
}

#[test]
fn row_change_and_physical_change_have_one_undo_unit() {
    for mode in [LineMode::Visual, LineMode::PhysicalSource] {
        let original = "abc def ghi jkl mno\nsecond";
        let (mut core, view) = editor(Document::new(original), 55.0);
        core.handle(view, CoreEvent::SetLineMode(mode)).unwrap();
        let end = if mode == LineMode::Visual {
            core.layout(view).unwrap().snapshot().unwrap().rows[0]
                .text_range
                .end
        } else {
            original.find('\n').unwrap()
        };
        keys(&mut core, view, "llC");
        core.handle(view, CoreEvent::Input(InputEvent::Text("XYZ".into())))
            .unwrap();
        key(&mut core, view, Key::Escape);
        assert_eq!(core.document().owned_text(), format!("abXYZ{}", &original[end..]));
        keys(&mut core, view, "u");
        assert_eq!(core.document().owned_text(), original);
    }
}

#[test]
fn macro_line_delete_relayouts_each_event_and_is_one_undo_unit() {
    let original = "abc def ghi jkl mno pqr stu vwx yzA BCD EFG HIJ KLM NOP QRSTUVWXYZ\nTail";
    let (mut core, view) = editor(Document::new(original), 55.0);
    keys(&mut core, view, "qaddq");
    let recorded = core.document().owned_text();
    keys(&mut core, view, "2@a");
    let played = core.document().owned_text();
    assert!(played.len() < recorded.len());
    keys(&mut core, view, "u");
    assert_eq!(core.document().owned_text(), recorded);
    keys(&mut core, view, "@@");
    assert!(core.document().text_len() < recorded.len());
}
#[test]
fn location_and_width_changes_keep_large_document_layout_local() {
    let original = (0..20_000)
        .map(|n| format!("row {n} abcdefghijklmnopqrstuvwxyz\n"))
        .collect::<String>();
    let (mut core, view) = editor(Document::new(original), 80.0);
    keys(&mut core, view, "G");
    let before = core.layout(view).unwrap().regional_cache_statistics();
    let physical = core.physical_line_location(view).unwrap();
    assert_eq!((physical.line, physical.column), (Some(20_000), 1));
    assert_eq!(physical.mode, LineMode::PhysicalSource);
    let location = core.line_location(view).unwrap();
    assert_eq!(location.line, None);
    assert_eq!(location.hard_line, 20_000);
    assert_eq!(location.fragment, 1);
    assert_eq!(
        core.layout(view).unwrap().regional_cache_statistics(),
        before
    );
    core.handle(view, CoreEvent::SetLineMode(LineMode::PhysicalSource))
        .unwrap();
    assert_eq!(core.line_location(view).unwrap().line, Some(20_000));
    assert!(
        core.layout(view)
            .unwrap()
            .regional_cache_statistics()
            .hard_line_count()
            < 500
    );
    core.handle(view, CoreEvent::SetLineMode(LineMode::Visual))
        .unwrap();
    keys(&mut core, view, "gg");
    assert_eq!(core.line_location(view).unwrap().line, Some(1));
    keys(&mut core, view, "dd");
    assert!(
        core.layout(view)
            .unwrap()
            .regional_cache_statistics()
            .hard_line_count()
            < 500
    );
}

#[test]
fn status_source_coordinates_ignore_wrapping_and_command_line_mode() {
    let (mut core, view) = editor(Document::new("first\ne\u{301} abc def ghi jkl mno pqr"), 55.0);
    keys(&mut core, view, "2ggll");
    let expected = core.physical_line_location(view).unwrap();
    assert_eq!((expected.line, expected.column), (Some(2), 3));
    assert_eq!(core.command_state(view).unwrap().line_mode(), LineMode::Visual);
    core.handle(view, CoreEvent::SetLineMode(LineMode::PhysicalSource)).unwrap();
    assert_eq!(core.physical_line_location(view).unwrap(), expected);
    core.handle(view, CoreEvent::SetLineMode(LineMode::Visual)).unwrap();
    assert_eq!(core.physical_line_location(view).unwrap(), expected);
}

#[test]
fn width_change_invalidates_visual_command_rows_but_not_source_lines() {
    let original = "ab cd ef gh ij kl mn op qr st uv wx yz";
    let (mut core, view) = editor(Document::new(original), 100.0);
    let old = core.layout(view).unwrap().snapshot().unwrap().rows[0]
        .text_range
        .end;
    core.handle(
        view,
        CoreEvent::Resize {
            width: 45.0,
            height: 200.0,
        },
    )
    .unwrap();
    let new = core.layout(view).unwrap().snapshot().unwrap().rows[0]
        .text_range
        .end;
    assert!(new < old);
    keys(&mut core, view, "$");
    assert_eq!(core.command_state(view).unwrap().cursor(), new - 1);
    core.handle(view, CoreEvent::SetLineMode(LineMode::PhysicalSource))
        .unwrap();
    keys(&mut core, view, "$");
    assert_eq!(core.command_state(view).unwrap().cursor(), original.len() - 1);
}

#[test]
fn visual_line_selection_and_insert_placements_follow_row_boundaries() {
    let original = "abcdefgh ijklmnop qrstuvwxyz\nTail";
    let (mut core, view) = editor(Document::new(original), 90.0);
    let row = core.layout(view).unwrap().snapshot().unwrap().rows[0]
        .text_range
        .clone();
    keys(&mut core, view, "Vd");
    assert_eq!(core.document().owned_text(), &original[row.end..]);
    keys(&mut core, view, "uA");
    core.handle(view, CoreEvent::Input(InputEvent::Text("!".into())))
        .unwrap();
    key(&mut core, view, Key::Escape);
    assert_eq!(
        core.document().owned_text(),
        format!("{}!{}", &original[..row.end], &original[row.end..])
    );
    keys(&mut core, view, "u");
    assert_eq!(core.document().owned_text(), original);
}
#[test]
fn narrow_list_row_contains_body_text_and_partial_deletion_retains_decoration() {
    let source = "- abcdefgh ijklmnop qrstuvwxyz";
    let document =
        Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, Format::Markdown).unwrap();
    let (mut core, view) = editor(document, 80.0);
    let row = &core.layout(view).unwrap().snapshot().unwrap().rows[0];
    let end = row.text_range.end;
    assert!(!row.text_range.is_empty());
    assert_eq!(row.decorations.len(), 1);
    assert_eq!(row.clusters[0].text_range.start, 0);
    keys(&mut core, view, "dd");
    assert_eq!(core.document().owned_text(), &"abcdefgh ijklmnop qrstuvwxyz"[end..]);
    assert_eq!(core.document().projection().list_structure().lists.len(), 1);
    assert_eq!(
        core.layout(view).unwrap().snapshot().unwrap().rows[0]
            .decorations
            .len(),
        1
    );
    keys(&mut core, view, "u");
    assert_eq!(core.document().source_bytes(), source.as_bytes());
}

#[test]
fn counted_visual_line_uses_the_selected_domain() {
    let original = "abcdefgh ijklmnop qrstuv wxyz\nTail";
    let (mut core, view) = editor(Document::new(original), 90.0);
    let end = core.layout(view).unwrap().snapshot().unwrap().rows[1]
        .text_range
        .end;
    keys(&mut core, view, "2Vd");
    assert_eq!(core.document().owned_text(), &original[end..]);
    keys(&mut core, view, "u");
    assert_eq!(core.document().owned_text(), original);

}

#[test]
fn first_nonblank_operator_preserves_leading_indent() {
    for mode in [LineMode::Visual, LineMode::PhysicalSource] {
        let (mut core, view) = editor(Document::new("  abcdef"), 200.0);
        core.handle(view, CoreEvent::SetLineMode(mode)).unwrap();
        keys(&mut core, view, "5|d^");
        assert_eq!(core.document().owned_text(), "  cdef");
        keys(&mut core, view, "u");
        assert_eq!(core.document().owned_text(), "  abcdef");
    }
}
#[test]
fn indentation_of_visual_rows_is_batched_counted_and_repeatable() {
    let original = "abcdefgh ijklmnop qrstuv wxyz";
    let (mut core, view) = editor(Document::new(original), 100.0);
    let second = core.layout(view).unwrap().snapshot().unwrap().rows[1]
        .text_range
        .start;
    keys(&mut core, view, "2>>");
    assert_eq!(
        core.document().owned_text(),
        format!("  {}  {}", &original[..second], &original[second..])
    );
    keys(&mut core, view, "uV2>");
    assert!(core.document().owned_text().starts_with("    abcdefgh"));
    let after = core.document().owned_text();
    keys(&mut core, view, ".");
    assert!(core
        .document()
        .owned_text()
        .starts_with("        abcdefgh"));
    keys(&mut core, view, "u");
    assert_eq!(core.document().owned_text(), after);
}
#[test]
fn physical_utf16_dos_lines_preserve_encoding_bom_and_undo() {
    let source = "αβ\r\nγδ\r\n終";
    let mut bytes = vec![0xff, 0xfe];
    for unit in source.encode_utf16() {
        bytes.extend(unit.to_le_bytes());
    }
    let document = Document::from_bytes_with_file_format(
        bytes.clone(),
        Encoding::Utf16Le,
        Format::PlainText,
        viem_core::document::FileFormat::Dos,
    )
    .unwrap();
    let (mut core, view) = editor(document, 100.0);
    core.handle(view, CoreEvent::SetLineMode(LineMode::PhysicalSource))
        .unwrap();
    keys(&mut core, view, "jdd");
    assert_eq!(core.document().owned_text(), "αβ\n終");
    assert_eq!(&core.document().source_bytes()[..2], &[0xff, 0xfe]);
    keys(&mut core, view, "u");
    assert_eq!(core.document().source_bytes(), bytes);
}
#[test]
fn joins_use_actual_boundaries_in_the_selected_line_domain() {
    let original = "abcdefgh ijklmnop\nqrstuv\nwxyz";
    let (mut core, view) = editor(Document::new(original), 85.0);
    keys(&mut core, view, "J");
    assert_eq!(
        core.document().owned_text(),
        original,
        "soft wrap adds no separator to remove"
    );
    core.handle(view, CoreEvent::SetLineMode(LineMode::PhysicalSource))
        .unwrap();
    keys(&mut core, view, "J");
    assert_eq!(core.document().owned_text(), "abcdefgh ijklmnop qrstuv\nwxyz");
    keys(&mut core, view, ".");
    assert_eq!(core.document().owned_text(), "abcdefgh ijklmnop qrstuv wxyz");
    keys(&mut core, view, "u");
    assert_eq!(core.document().owned_text(), "abcdefgh ijklmnop qrstuv\nwxyz");
    keys(&mut core, view, "ugJ");
    assert_eq!(core.document().owned_text(), "abcdefgh ijklmnopqrstuv\nwxyz");
}

#[test]
fn physical_joins_retain_anchors_in_the_unchanged_first_line() {
    use viem_core::document::{Association, BoundaryAffinity, DeletionRecovery, MappingOutcome};
    let source = "header\nalpha 🙂\n  beta\n  gamma\ntail";
    for (prefix, expected, cursor) in [
        ("", "header\nalpha 🙂 beta\n  gamma\ntail", "header\nalpha 🙂".len()),
        ("g", "header\nalpha 🙂  beta\n  gamma\ntail", "header\nalpha 🙂".len()),
        ("3", "header\nalpha 🙂 beta gamma\ntail", "header\nalpha 🙂 beta".len()),
    ] {
        let document = Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, Format::Code).unwrap();
        let (mut core, view) = editor(document, 600.);
        keys(&mut core, view, "2G");
        let offsets = ["header\n".len(), "header\nalpha ".len()];
        let anchors = offsets.map(|at| core.document().text_anchor(
            core.document().text_point(at).unwrap(), Association::AfterInsertion,
            BoundaryAffinity::Downstream, DeletionRecovery::PreferFollowingThenPreceding,
        ).unwrap());
        keys(&mut core, view, prefix);
        let outcome = core.handle(view, CoreEvent::Input(InputEvent::key('J'))).unwrap();
        assert_eq!(outcome.command.unwrap().status, CommandStatus::Complete);
        assert_eq!(core.document().source_bytes(), expected.as_bytes());
        assert_eq!(core.command_state(view).unwrap().cursor(), cursor);
        let map = outcome.position_map.unwrap();
        for (anchor, expected_offset) in anchors.into_iter().zip(offsets) {
            let mapped = match map.map_text_anchor(anchor).unwrap() {
                MappingOutcome::Exact(anchor) | MappingOutcome::Moved(anchor) => anchor,
                outcome => panic!("{prefix}J lost unchanged first-line identity: {outcome:?}"),
            };
            assert_eq!(mapped.offset(), expected_offset, "{prefix}J moved unchanged first-line text");
        }
        keys(&mut core, view, "u");
        assert_eq!(core.document().source_bytes(), source.as_bytes());
        key(&mut core, view, Key::Ctrl('r'));
        assert_eq!(core.document().source_bytes(), expected.as_bytes());
    }
}

#[test]
fn location_in_resumed_first_hard_line_has_exact_global_and_fragment_ordinals() {
    use viem_core::command::CommandInterpreter;
    use viem_core::layout::{
        compute_layout_job, inspect_layout_provider, install_layout_job, prepare_layout_job,
        LayoutCancellationToken, LayoutEngine, LayoutExecutionContext, LayoutInstallTarget,
        LayoutJobId, LayoutJobPriority, LayoutJobRegion, ViewLayout, ViewportLayoutRegion,
        MAX_LONG_LINE_LAYOUT_SLICE_BYTES,
    };
    let document = Document::new("abcdef ".repeat(15_000));
    let mut engine = LayoutEngine::new(MockTextMeasurementProvider::new());
    let requirements = inspect_layout_provider(&engine);
    let mut view = ViewLayout::new(90.0, 200.0);
    let request = prepare_layout_job(
        &document,
        &mut view,
        requirements,
        LayoutJobId(1),
        LayoutJobPriority::ChangedVisibleRows,
        LayoutJobRegion::Viewport(ViewportLayoutRegion::new(0..1, 0.0, 200.0).unwrap()),
        LayoutCancellationToken::new(),
    )
    .unwrap();
    let candidate =
        compute_layout_job(&mut engine, &request, LayoutExecutionContext::WorkerPool).unwrap();
    let checkpoint = candidate.next_long_line_checkpoint().unwrap().clone();
    let first_fragment = checkpoint.completed_visual_rows();
    let source_offset = checkpoint.next_text_offset();
    let request = prepare_layout_job(
        &document,
        &mut view,
        requirements,
        LayoutJobId(2),
        LayoutJobPriority::NewlyExposedRows,
        LayoutJobRegion::Viewport(
            ViewportLayoutRegion::resume_long_line(checkpoint, 0.0, 200.0).unwrap(),
        ),
        LayoutCancellationToken::new(),
    )
    .unwrap();
    assert!(request.captured_text_len() <= MAX_LONG_LINE_LAYOUT_SLICE_BYTES + 256);
    let candidate =
        compute_layout_job(&mut engine, &request, LayoutExecutionContext::WorkerPool).unwrap();
    install_layout_job(
        &mut view,
        LayoutInstallTarget {
            document_id: document.id(),
            document_revision: document.revision(),
            measurement_environment_id: requirements.measurement_environment_id,
            metrics_generation: requirements.metrics_generation,
        },
        candidate,
    )
    .unwrap();
    let snapshot = view.snapshot().unwrap();
    assert_eq!(
        snapshot.rows.first().unwrap().fragment_index,
        first_fragment
    );
    assert!(first_fragment > 0);
    let mut commands = CommandInterpreter::new();
    assert!(commands.set_cursor(&document, source_offset));
    let location = commands.line_location(&document, Some(snapshot)).unwrap();
    assert_eq!(location.line, Some(first_fragment + 1));
    assert_eq!(location.hard_line, 1);
    assert_eq!(location.fragment, first_fragment + 1);
    assert_eq!(location.column, 1);
}

#[test]
fn document_edge_keys_ignore_line_policy_and_preserve_editing_modes() {
    use viem_core::command::Mode;
    let source = "αβ\nmiddle words\n👩‍💻z";
    for line_mode in [LineMode::Visual, LineMode::PhysicalSource] {
        for (entry, mode) in [
            (None, Mode::Normal),
            (Some(Key::Char('i')), Mode::Insert),
            (Some(Key::Char('R')), Mode::Replace),
            (Some(Key::Char('v')), Mode::VisualCharacter),
            (Some(Key::Char('V')), Mode::VisualLine),
            (Some(Key::Ctrl('v')), Mode::VisualBlock),
        ] {
            let (mut core, view) = editor(Document::new(source), 85.);
            // This fixture exercises Vim mode-preserving motions, without the
            // native stopsel policy that intentionally leaves a selection.
            assert!(core.set_selection_option(true, ""));
            core.handle(view, CoreEvent::SetLineMode(line_mode))
                .unwrap();
            keys(&mut core, view, "l");
            if let Some(entry) = entry {
                key(&mut core, view, entry);
            }
            let revision = core.document().revision();
            let history = core.document().history_status();
            key(&mut core, view, Key::DocumentEnd);
            assert_eq!(core.command_state(view).unwrap().mode(), mode);
            let expected = if matches!(mode, Mode::Insert | Mode::Replace) {
                source.len()
            } else {
                source.len() - 1
            };
            assert_eq!(
                core.command_state(view).unwrap().cursor(),
                expected,
                "{line_mode:?} {mode:?}"
            );
            core.document().text_point(expected).unwrap();
            key(&mut core, view, Key::DocumentStart);
            assert_eq!(core.command_state(view).unwrap().cursor(), 0);
            assert_eq!(core.command_state(view).unwrap().mode(), mode);
            assert_eq!(core.document().revision(), revision);
            assert_eq!(core.document().source_bytes(), source.as_bytes());
            let after = core.document().history_status();
            assert_eq!(
                (
                    after.current,
                    after.parent,
                    after.preferred_redo,
                    after.node_count,
                    after.redo_branch_count,
                    after.is_dirty
                ),
                (
                    history.current,
                    history.parent,
                    history.preferred_redo,
                    history.node_count,
                    history.redo_branch_count,
                    history.is_dirty
                )
            );
        }
    }
}

#[test]
fn document_edge_keys_use_prompt_boundaries_and_split_insert_undo_units() {
    let (mut core, view) = editor(Document::new("abcd\ntail"), 85.);
    keys(&mut core, view, "l:edit path");
    let document_cursor = core.command_state(view).unwrap().cursor();
    key(&mut core, view, Key::DocumentStart);
    assert_eq!(
        core.command_state(view)
            .unwrap()
            .command_line_snapshot()
            .unwrap()
            .active,
        0
    );
    key(&mut core, view, Key::DocumentEnd);
    assert_eq!(
        core.command_state(view)
            .unwrap()
            .command_line_snapshot()
            .unwrap()
            .active,
        "edit path".len()
    );
    assert_eq!(core.command_state(view).unwrap().cursor(), document_cursor);
    core.handle(view, CoreEvent::Input(InputEvent::Key(Key::Escape)))
        .unwrap();
    keys(&mut core, view, "iX");
    key(&mut core, view, Key::DocumentEnd);
    keys(&mut core, view, "Y");
    key(&mut core, view, Key::Escape);
    assert_eq!(core.document().owned_text(), "aXbcd\ntailY");
    keys(&mut core, view, "u");
    assert_eq!(core.document().owned_text(), "aXbcd\ntail");
    keys(&mut core, view, "u");
    assert_eq!(core.document().owned_text(), "abcd\ntail");
}

#[test]
fn insert_and_replace_line_edge_keys_follow_visual_and_physical_line_policy() {
    use viem_core::command::Mode;
    use viem_core::document::BoundaryAffinity;
    for format in [Format::PlainText, Format::Markdown] {
        for mode in [Mode::Insert, Mode::Replace] {
            for line_mode in [LineMode::Visual, LineMode::PhysicalSource] {
                let source = "  alpha beta gamma delta epsilon zeta eta theta\nnext line";
                let document = Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, format).unwrap();
                let (mut core, view) = editor(document, 110.);
                core.handle(view, CoreEvent::SetLineMode(line_mode)).unwrap();
                let row = core.layout(view).unwrap().snapshot().unwrap().rows[1].clone();
                assert!(row.wraps_to_next);
                core.handle(view, CoreEvent::PlaceCursor {
                    document_revision: core.document().revision(),
                    text_offset: row.text_range.start + 1,
                    affinity: BoundaryAffinity::Downstream, extend_selection: false,
                }).unwrap();
                // Native Home is the same nonblank line start as ^.
                key(&mut core, view, Key::Char('^'));
                let start = core.command_state(view).unwrap().cursor();
                key(&mut core, view, Key::Char('$'));
                let end = if line_mode == LineMode::PhysicalSource {
                    core.document().visible_point_for_source(source.find('\n').unwrap(), false).unwrap()
                } else {
                    core.command_state(view).unwrap().visual_position().unwrap().text_offset
                };
                key(&mut core, view, Key::Char(if mode == Mode::Insert { 'i' } else { 'R' }));
                key(&mut core, view, Key::Home);
                assert_eq!(core.command_state(view).unwrap().cursor(), start, "{format:?} {mode:?} {line_mode:?}");
                key(&mut core, view, Key::End);
                assert_eq!(core.command_state(view).unwrap().cursor(), end, "{format:?} {mode:?} {line_mode:?}");
                assert_eq!(core.command_state(view).unwrap().mode(), mode);
                assert_eq!(core.command_state(view).unwrap().boundary_affinity(), BoundaryAffinity::Upstream);
                assert_eq!(core.document().source_bytes(), source.as_bytes());
                assert!(!core.document().history_status().is_dirty);
            }
        }
    }
}

#[test]
fn home_matches_caret_and_insert_line_navigation_splits_undo_units() {
    let (mut core, view) = editor(Document::new("  alpha beta gamma delta epsilon\ntail"), 120.);
    keys(&mut core, view, "lll");
    key(&mut core, view, Key::Home);
    assert_eq!(core.command_state(view).unwrap().cursor(), 2);
    keys(&mut core, view, "iX");
    key(&mut core, view, Key::End);
    keys(&mut core, view, "Y");
    key(&mut core, view, Key::Escape);
    keys(&mut core, view, "u");
    assert!(core.document().owned_text().contains("Xalpha"));
    assert!(!core.document().owned_text().contains('Y'));
    keys(&mut core, view, "u");
    assert_eq!(core.document().owned_text(), "  alpha beta gamma delta epsilon\ntail");
}

#[test]
fn smart_home_toggles_first_nonblank_and_line_start_in_each_mode_and_line_meaning() {
    let source = "    alpha beta\nnext";
    for line_mode in [LineMode::Visual, LineMode::PhysicalSource] {
        for mode in [Mode::Normal, Mode::VisualCharacter, Mode::VisualBlock, Mode::Insert] {
            for smart in [true, false] {
                let (mut core, view) = editor(Document::new(source), 400.);
                core.handle(view, CoreEvent::SetLineMode(line_mode)).unwrap();
                core.handle(view, CoreEvent::SetSmartHome(smart)).unwrap();
                keys(&mut core, view, "6|");
                match mode {
                    Mode::VisualCharacter => keys(&mut core, view, "v"),
                    Mode::VisualBlock => key(&mut core, view, Key::Ctrl('v')),
                    Mode::Insert => keys(&mut core, view, "i"),
                    _ => {}
                }
                let visited: Vec<_> = (0..3).map(|_| {
                    key(&mut core, view, Key::Home);
                    core.command_state(view).unwrap().cursor()
                }).collect();
                let expected = if smart { [4, 0, 4] } else { [4, 4, 4] };
                assert_eq!(visited, expected, "{line_mode:?} {mode:?} smart={smart}");
                assert_eq!(core.command_state(view).unwrap().mode(), mode);
                assert_eq!(core.document().source_bytes(), source.as_bytes());
            }
        }
    }
}

#[test]
fn smart_home_operator_from_first_nonblank_deletes_indent_and_repeats_resolved_motion() {
    for line_mode in [LineMode::Visual, LineMode::PhysicalSource] {
        let (mut core, view) = editor(Document::new("    alpha\n    beta"), 400.);
        core.handle(view, CoreEvent::SetLineMode(line_mode)).unwrap();
        keys(&mut core, view, "^d");
        key(&mut core, view, Key::Home);
        assert_eq!(core.document().owned_text(), "alpha\n    beta", "{line_mode:?}");
        // The repeat replays the line-start motion Home resolved to; from `e`
        // a fresh Home would instead have meant the first nonblank.
        keys(&mut core, view, "j6|.");
        assert_eq!(core.document().owned_text(), "alpha\neta", "{line_mode:?}");
        keys(&mut core, view, "uu");
        assert_eq!(core.document().owned_text(), "    alpha\n    beta");
    }
}

#[test]
fn mapped_home_replaces_smart_home() {
    let (mut core, view) = editor(Document::new("    alpha beta"), 400.);
    keys(&mut core, view, ":nnoremap <Home> 0");
    key(&mut core, view, Key::Enter);
    keys(&mut core, view, "6|");
    key(&mut core, view, Key::Home);
    assert_eq!(core.command_state(view).unwrap().cursor(), 0);
}

#[test]
fn counted_registered_home_operator_matches_first_nonblank_and_undo() {
    for mode in [LineMode::Visual, LineMode::PhysicalSource] {
        let source = "  alpha beta gamma delta epsilon zeta\ntail";
        let mut results = Vec::new();
        for motion in [Key::Home, Key::Char('^')] {
            let (mut core, view) = editor(Document::new(source), 120.);
            core.handle(view, CoreEvent::SetLineMode(mode)).unwrap();
            keys(&mut core, view, "llllll\"a2d3");
            key(&mut core, view, motion);
            let deleted = core.command_state(view).unwrap().register('a').unwrap().text.clone();
            assert!(!deleted.is_empty());
            results.push((core.document().owned_text(), deleted));
            keys(&mut core, view, "u");
            assert_eq!(core.document().owned_text(), source);
        }
        assert_eq!(results[0], results[1], "{mode:?}");
    }
}

#[test]
fn counted_g_targets_physical_lines_in_every_selection_and_line_mode() {
    use viem_core::command::Mode;
    let source = "alpha\n  beta\n  gamma\n\nlast";
    for format in [Format::Markdown] {
        for line_mode in [LineMode::Visual, LineMode::PhysicalSource] {
            for mode in [Mode::Normal, Mode::VisualCharacter, Mode::VisualLine, Mode::VisualBlock] {
                let document = Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, format).unwrap();
                let (mut core, view) = editor(document, 50.);
                core.handle(view, CoreEvent::SetLineMode(line_mode)).unwrap();
                match mode {
                    Mode::VisualCharacter => keys(&mut core, view, "v"),
                    Mode::VisualLine => keys(&mut core, view, "V"),
                    Mode::VisualBlock => key(&mut core, view, Key::Ctrl('v')),
                    _ => {},
                }
                let target = core.document().visible_point_for_source(source.find("gamma").unwrap(), true).unwrap();
                keys(&mut core, view, "3G");
                let state = core.command_state(view).unwrap();
                assert_eq!(state.cursor(), target, "{format:?} {line_mode:?} {mode:?}");
                assert_eq!(state.mode(), mode);
                assert_eq!(state.physical_source_line_index(core.document()).unwrap(), 2);
                assert_eq!(core.document().source_bytes(), source.as_bytes());
                assert!(!core.document().history_status().is_dirty);
            }
        }
    }
}

#[test]
fn counted_and_uncounted_g_target_the_last_numbered_line() {
    for line_mode in [LineMode::Visual, LineMode::PhysicalSource] {
        let source = "first\n  last\n";
        let (mut core, view) = editor(Document::new(source), 50.);
        core.handle(view, CoreEvent::SetLineMode(line_mode)).unwrap();
        keys(&mut core, view, "999G");
        assert_eq!(core.command_state(view).unwrap().cursor(), source.find("last").unwrap());
        assert_eq!(core.command_state(view).unwrap().physical_source_line_index(core.document()).unwrap(), 1);
        keys(&mut core, view, "G");
        assert_eq!(core.command_state(view).unwrap().cursor(), source.find("last").unwrap());
    }
    let (mut core, view) = editor(Document::new(""), 100.);
    keys(&mut core, view, "999G");
    assert_eq!(core.command_state(view).unwrap().cursor(), 0);
}

#[test]
fn absolute_line_jumps_retain_hidden_physical_destinations() {
    let source = "# heading\n\n```text\nbody\n```\n\nafter";
    let document = Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, Format::Markdown).unwrap();
    let (mut core, view) = editor(document, 200.);
    keys(&mut core, view, "3G");
    assert_eq!(core.command_state(view).unwrap().physical_source_line_index(core.document()).unwrap(), 2);
    assert_eq!(core.command_state(view).unwrap().cursor(), core.document().owned_text().find("body").unwrap());
    core.handle(view, CoreEvent::SetLineMode(LineMode::PhysicalSource)).unwrap();
    keys(&mut core, view, "3Gj");
    assert_eq!(core.command_state(view).unwrap().physical_source_line_index(core.document()).unwrap(), 3);

    // Every absolute numeric jump names the same physical source line.
    keys(&mut core, view, "2G");
    let target = core.command_state(view).unwrap().cursor();
    keys(&mut core, view, "2gg");
    assert_eq!(core.command_state(view).unwrap().cursor(), target);
    assert_eq!(core.command_state(view).unwrap().physical_source_line_index(core.document()).unwrap(), 1);
    core.handle(view, CoreEvent::GoToLine {
        document: core.document().id(), revision: core.document().revision(), line: 2,
    }).unwrap();
    assert_eq!(core.command_state(view).unwrap().cursor(), target);
    assert_eq!(core.command_state(view).unwrap().physical_source_line_index(core.document()).unwrap(), 1);
}

#[test]
fn numbered_navigation_uses_source_ordinals_in_normal_and_visual_modes() {
    use viem_core::command::Mode;
    let source = "alpha\ncontinuation\n  gamma\n\n```text\nbody\n```\n\nafter\nlast\n";
    for format in [Format::Markdown, Format::PlainText] {
        for line_mode in [LineMode::Visual, LineMode::PhysicalSource] {
            for mode in [Mode::Normal, Mode::VisualCharacter, Mode::VisualLine, Mode::VisualBlock] {
                for (command, needle, ordinal) in [("3gg", "gamma", 2), ("60%", "body", 5), ("100%", "last", 9)] {
                    let document = Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, format).unwrap();
                    let (mut core, view) = editor(document, 70.);
                    core.handle(view, CoreEvent::SetLineMode(line_mode)).unwrap();
                    match mode {
                        Mode::VisualCharacter => keys(&mut core, view, "v"),
                        Mode::VisualLine => keys(&mut core, view, "V"),
                        Mode::VisualBlock => key(&mut core, view, Key::Ctrl('v')),
                        _ => {},
                    }
                    keys(&mut core, view, command);
                    let state = core.command_state(view).unwrap();
                    assert_eq!(state.cursor(), core.document().owned_text().find(needle).unwrap(), "{format:?} {line_mode:?} {mode:?} {command}");
                    assert_eq!(state.physical_source_line_index(core.document()).unwrap(), ordinal);
                    assert_eq!(state.mode(), mode);
                    assert_eq!(core.document().source_bytes(), source.as_bytes());
                    assert!(!core.document().history_status().is_dirty);
                }
            }
        }
    }
}

#[test]
fn numbered_viewport_alignment_uses_physical_source_lines() {
    use viem_core::command::Mode;
    let source = format!("{}first\n  continuation\n\nafter", "before\n\n".repeat(20));
    for mode in [Mode::Normal, Mode::VisualCharacter, Mode::VisualLine, Mode::VisualBlock] {
        for line_mode in [LineMode::Visual, LineMode::PhysicalSource] {
            for suffix in ["zt", "zz", "zb"] {
                let document = Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, Format::Markdown).unwrap();
                let (mut core, view) = editor(document, 150.);
                core.handle(view, CoreEvent::SetLineMode(line_mode)).unwrap();
                match mode {
                    Mode::VisualCharacter => keys(&mut core, view, "v"),
                    Mode::VisualLine => keys(&mut core, view, "V"),
                    Mode::VisualBlock => key(&mut core, view, Key::Ctrl('v')),
                    _ => {},
                }
                for character in format!("42{suffix}").chars() {
                    let outcome = core.handle_with_layout(view,
                        CoreEvent::Input(InputEvent::key(character)))
                        .unwrap_or_else(|error| panic!("{mode:?} {line_mode:?} 42{suffix} at {character:?}: {error:?}"));
                    assert!(matches!(outcome.command.unwrap().status,
                        CommandStatus::Complete | CommandStatus::Pending),
                        "{mode:?} {line_mode:?} 42{suffix} at {character:?}");
                }
                let state = core.command_state(view).unwrap();
                assert_eq!(state.cursor(), core.document().owned_text().find("continuation").unwrap(), "{mode:?} {line_mode:?} {suffix}");
                assert_eq!(state.physical_source_line_index(core.document()).unwrap(), 41);
                assert_eq!(state.mode(), mode);
                assert_eq!(core.document().source_bytes(), source.as_bytes());
            }
        }
    }
}

#[test]
fn counted_g_preserves_utf16_bom_dos_endings_and_graphemes() {
    let source = "  e\u{301} first\r\n\t👩‍💻 second\r\n";
    let mut bytes = vec![0xff, 0xfe];
    for unit in source.encode_utf16() {
        bytes.extend(unit.to_le_bytes());
    }
    for line_mode in [LineMode::Visual, LineMode::PhysicalSource] {
        let document = Document::from_bytes_with_file_format(
            bytes.clone(), Encoding::Utf16Le, Format::PlainText,
            viem_core::document::FileFormat::Dos,
        ).unwrap();
        let (mut core, view) = editor(document, 50.);
        core.handle(view, CoreEvent::SetLineMode(line_mode)).unwrap();
        keys(&mut core, view, "1G");
        assert_eq!(core.command_state(view).unwrap().cursor(), 2);
        keys(&mut core, view, "2G");
        assert_eq!(core.command_state(view).unwrap().cursor(), core.document().owned_text().find('👩').unwrap());
        assert_eq!(core.command_state(view).unwrap().physical_source_line_index(core.document()).unwrap(), 1);
        key(&mut core, view, Key::Ctrl('o'));
        assert_eq!(core.command_state(view).unwrap().cursor(), 2);
        key(&mut core, view, Key::Ctrl('i'));
        assert_eq!(core.command_state(view).unwrap().cursor(), core.document().owned_text().find('👩').unwrap());
        assert_eq!(core.document().source_bytes(), bytes);
        assert!(!core.document().history_status().is_dirty);
    }
}

#[test]
fn counted_absolute_operators_edit_physical_lines_in_both_modes() {
    for mode in [LineMode::Visual, LineMode::PhysicalSource] {
        for command in ["d2G", "d2gg", "d66%"] {
            let original = "first\nsecond\nthird";
            let document = Document::from_bytes(original.as_bytes().to_vec(), Encoding::Utf8, Format::Markdown).unwrap();
            let (mut core, view) = editor(document, 45.);
            core.handle(view, CoreEvent::SetLineMode(mode)).unwrap();
            keys(&mut core, view, command);
            assert_eq!(core.document().source_bytes(), b"third", "{mode:?} {command}");
            assert_eq!(core.command_state(view).unwrap().register('"').unwrap().text, "first\nsecond\n");
            keys(&mut core, view, "u");
            assert_eq!(core.document().source_bytes(), original.as_bytes());
        }
        // Absolute addresses still choose physical lines, but Preview shifts
        // apply list treatment to that range rather than inserting spaces.
        for (command, expected) in [("gU2G", "FIRST\nSECOND\nthird"), (">2G", "first\nsecond\nthird")] {
            let document = Document::from_bytes(b"first\nsecond\nthird".to_vec(), Encoding::Utf8, Format::Markdown).unwrap();
            let (mut core, view) = editor(document, 45.);
            core.handle(view, CoreEvent::SetLineMode(mode)).unwrap();
            keys(&mut core, view, command);
            assert_eq!(core.document().source_bytes(), expected.as_bytes(), "{mode:?} {command}");
        }
    }
}

#[test]
fn physical_change_types_at_hidden_source_destination_and_repeats() {
    for mode in [LineMode::Visual, LineMode::PhysicalSource] {
        let original = b"first\nsecond\nthird";
        let document = Document::from_bytes(original.to_vec(), Encoding::Utf8, Format::Markdown).unwrap();
        let (mut core, view) = editor(document, 45.);
        core.handle(view, CoreEvent::SetLineMode(mode)).unwrap();
        keys(&mut core, view, "c2G");
        assert_eq!(core.document().source_bytes(), b"\nthird");
        keys(&mut core, view, "X");
        key(&mut core, view, Key::Escape);
        assert_eq!(core.document().source_bytes(), b"X\nthird");
        keys(&mut core, view, ".");
        assert_eq!(core.document().source_bytes(), b"X");
        keys(&mut core, view, "u");
        assert_eq!(core.document().source_bytes(), b"X\nthird");
        keys(&mut core, view, "u");
        assert_eq!(core.document().source_bytes(), original);
    }
}

#[test]
fn hidden_physical_change_breaks_backspace_and_explicit_movement_are_bounded() {
    let document = Document::from_bytes(b"first\nsecond\nthird".to_vec(), Encoding::Utf8, Format::Markdown).unwrap();
    let (mut core, view) = editor(document, 45.);
    keys(&mut core, view, "c2G");
    key(&mut core, view, Key::Backspace);
    assert_eq!(core.document().source_bytes(), b"\nthird");
    key(&mut core, view, Key::Enter);
    assert_eq!(core.document().source_bytes(), b"\n\nthird");
    key(&mut core, view, Key::Backspace);
    assert_eq!(core.document().source_bytes(), b"\nthird");
    assert_eq!(core.command_state(view).unwrap().cursor(), 0);
    // The single leading ending is trivia, so the cursor moves within "third".
    key(&mut core, view, Key::Right);
    assert_eq!(core.command_state(view).unwrap().cursor(), 1);
    keys(&mut core, view, "X");
    key(&mut core, view, Key::Escape);
    assert_eq!(core.document().source_bytes(), b"\ntXhird");
}

#[test]
fn physical_address_operator_counts_registers_and_dot_stay_physical() {
    let document = Document::from_bytes(b"a\nb\nc\nd\ne\nf\ng".to_vec(), Encoding::Utf8, Format::Markdown).unwrap();
    let (mut core, view) = editor(document, 40.);
    keys(&mut core, view, "\"a2d2G");
    assert_eq!(core.document().source_bytes(), b"e\nf\ng");
    assert_eq!(core.command_state(view).unwrap().register('a').unwrap().text, "a\nb\nc\nd\n");
    keys(&mut core, view, "2.");
    assert_eq!(core.document().source_bytes(), b"g");
    keys(&mut core, view, "u");
    assert_eq!(core.document().source_bytes(), b"e\nf\ng");
}

#[test]
fn counted_g_reads_only_the_prefix_of_a_giant_physical_target() {
    let source = format!("first\n \t{}\nlast", "x".repeat(200_000));
    for mode in [LineMode::Visual, LineMode::PhysicalSource] {
        let document = Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, Format::PlainText).unwrap();
        let (mut core, view) = editor(document, 100.);
        core.handle(view, CoreEvent::SetLineMode(mode)).unwrap();
        let (_, work) = viem_core::document::measure_document_work(|| keys(&mut core, view, "2G"));
        assert_eq!(core.command_state(view).unwrap().cursor(), 8);
        assert_eq!(work.source_full_materializations, 0, "{mode:?}: {work:?}");
        assert!(work.source_range_materialized_bytes < 4096, "{mode:?}: {work:?}");
        assert!(work.source_decoded_bytes < 64, "{mode:?}: {work:?}");
    }
}

#[test]
fn counted_g_insert_keeps_visible_markdown_owner_and_affinity() {
    for (source, line, before, after) in [
        ("# H\ntail", "1G", "# XH\ntail", "# HX\ntail"),
        ("**H**\ntail", "1G", "**XH**\ntail", "**HX**\ntail"),
        ("> H\ntail", "1G", "> XH\ntail", "> HX\ntail"),
        ("```\nH\n```\ntail", "2G", "```\nXH\n```\ntail", "```\nHX\n```\ntail"),
    ] {
        for (placement, expected) in [("i", before), ("a", after)] {
            let document = Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, Format::Markdown).unwrap();
            let (mut core, view) = editor(document, 150.);
            keys(&mut core, view, &format!("{line}{placement}X"));
            key(&mut core, view, Key::Escape);
            assert_eq!(core.document().source_bytes(), expected.as_bytes(), "{source:?} {placement}");
            keys(&mut core, view, "u");
            assert_eq!(core.document().source_bytes(), source.as_bytes());
        }
    }
}

#[test]
fn hidden_physical_change_ime_cancel_commit_and_subsequent_typing_preserve_exact_source() {
    for mode in [LineMode::Visual, LineMode::PhysicalSource] {
        let original = b"first\nsecond\nthird";
        let document = Document::from_bytes(original.to_vec(), Encoding::Utf8, Format::Markdown).unwrap();
        let (mut core, view) = editor(document, 150.);
        core.handle(view, CoreEvent::SetLineMode(mode)).unwrap();
        keys(&mut core, view, "c2G");
        for cancel in [true, false] {
            let at = core.command_state(view).unwrap().cursor();
            let target = CompositionTarget::at_offsets(core.document(), at..at).unwrap();
            core.handle(view, CoreEvent::Composition(CompositionEvent::Begin(target))).unwrap();
            core.handle(view, CoreEvent::Composition(CompositionEvent::Update(
                CompositionUpdate::new("猫", 3..3)))).unwrap();
            assert_eq!(core.document().source_bytes(), b"\nthird", "{mode:?}");
            core.handle(view, CoreEvent::Composition(if cancel { CompositionEvent::Cancel } else {
                CompositionEvent::Commit
            })).unwrap();
            if cancel { assert_eq!(core.document().source_bytes(), b"\nthird"); }
        }
        assert_eq!(core.document().source_bytes(), "猫\nthird".as_bytes(), "{mode:?}");
        assert_eq!(core.command_state(view).unwrap().cursor(), 3);
        keys(&mut core, view, "Y");
        key(&mut core, view, Key::Escape);
        assert_eq!(core.document().source_bytes(), "猫Y\nthird".as_bytes());
        keys(&mut core, view, "u");
        assert_eq!(core.document().source_bytes(), "猫\nthird".as_bytes());
        keys(&mut core, view, "u");
        assert_eq!(core.document().source_bytes(), b"\nthird", "IME commit is one native undo unit");
        keys(&mut core, view, "u");
        assert_eq!(core.document().source_bytes(), original);
        for _ in 0..3 { key(&mut core, view, Key::Ctrl('r')); }
        assert_eq!(core.document().source_bytes(), "猫Y\nthird".as_bytes());
    }
}
