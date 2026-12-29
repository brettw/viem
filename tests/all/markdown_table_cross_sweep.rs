//! Sweep directed text selections between prose and grid interiors. The
//! literal drag endpoints stay put even when the selected range expands.
use viem_core::command::clipboard::{
    ClipboardCommandContext, ClipboardContent, ClipboardGeneration, ClipboardSnapshot, ClipboardTarget,
};
use viem_core::command::{CommandStatus, InputEvent, Key};
use viem_core::document::{BoundaryAffinity, DocumentError, Encoding, Format, HistoryNavigationRequest};
use viem_core::layout::MockTextMeasurementProvider;
use viem_core::{Core, CoreError, CoreEvent, Document};

const PIPE: &str = "| Ab | **B** |\n| - | - |\n| c | d |";
const HTML: &str = "<table><tr><td colspan='2'>Ab</td></tr><tr><td>c</td><td>d</td></tr></table>";
const OVERLAP: &str = "<table><tr><td>Ab</td><td rowspan='2'>B</td></tr><tr><td colspan='2'>cd</td></tr></table>";

fn open(bytes: &[u8]) -> Document {
    Document::from_bytes(bytes.to_vec(), Encoding::Utf8, Format::Markdown).unwrap()
}

fn sweep(grids: &[&str]) {
    let source = format!("before\n\n{}\n\nafter", grids.join("\n\nbetween\n\n"));
    let original = open(source.as_bytes());
    let tables = original.projection().tables();
    assert_eq!(tables.len(), grids.len());
    let after = original.text_len() - 2;
    let mut points = vec![(2, 2..2)];
    for table in tables.iter() {
        points.push((table.range.start + 1, table.range.clone()));
    }
    points.push((after, after..after));

    for (i, (left, first)) in points.iter().enumerate() {
        for (right, last) in &points[i + 1..] {
            let range = first.start..last.end;
            let protected = tables.iter().zip(grids).any(|(table, grid)| {
                *grid == OVERLAP && range.start <= table.range.start && table.range.end <= range.end
            });
            for (anchor, active) in [(*left, *right), (*right, *left)] {
                check(&source, &original, anchor, active, range.clone(), protected);
            }
        }
    }
}

fn check(
    source: &str,
    original: &Document,
    anchor: usize,
    active: usize,
    range: std::ops::Range<usize>,
    protected: bool,
) {
    let untouched: Vec<_> = original.projection().tables().iter()
        .filter(|t| t.range.end <= range.start || range.end <= t.range.start)
        .map(|t| &source.as_bytes()[t.source_range.clone()]).collect();
    for (input, replacement) in [
        (InputEvent::Key(Key::Delete), ""),
        (InputEvent::Key(Key::Backspace), ""),
        (InputEvent::text("é"), "é"),
        (InputEvent::Key(Key::PasteClipboard), "paste"),
    ] {
        let case = format!("{source:?} {anchor} -> {active} {input:?}");
        let mut core = Core::new(open(source.as_bytes()));
        let view = core.add_view(MockTextMeasurementProvider::new(), 240., 400.);
        core.handle(view, CoreEvent::Input(InputEvent::key('i'))).unwrap();
        for (text_offset, extend_selection) in [(anchor, false), (active, true)] {
            core.handle(view, CoreEvent::PlaceCursor {
                document_revision: core.document().revision(),
                text_offset,
                affinity: BoundaryAffinity::Downstream,
                extend_selection,
            }).unwrap();
        }
        let selected = core.list_selection_identity(view).unwrap();
        assert_eq!((selected.anchor(), selected.active()), (anchor, active), "{case}");
        assert_eq!(selected.range(), range, "{case}");
        if matches!(input, InputEvent::Key(Key::Delete)) {
            let copied = core.handle(view, CoreEvent::InputWithClipboard {
                input: InputEvent::Key(Key::CopySelection),
                clipboard: ClipboardCommandContext::new().with_write(ClipboardTarget::Clipboard),
            }).unwrap_or_else(|e| panic!("{case} copy: {e:?}")).command.unwrap();
            assert_eq!(copied.clipboard_writes.len(), 1, "{case}: {:?}", copied.status);
            let register = copied.clipboard_writes[0].content().portable_register().unwrap();
            assert_eq!(register.text, original.owned_text()[range.clone()], "{case}");
            assert_eq!(core.list_selection_identity(view).unwrap(), selected, "{case}");
        }
        let history = core.document().history_status();
        let event = if input == InputEvent::Key(Key::PasteClipboard) {
            CoreEvent::InputWithClipboard {
                input,
                clipboard: ClipboardCommandContext::new().with_read(ClipboardSnapshot::new(
                    ClipboardTarget::Clipboard, ClipboardGeneration(1),
                    ClipboardContent::from_plain_text(replacement),
                )),
            }
        } else {
            CoreEvent::Input(input)
        };
        let outcome = core.handle_with_layout(view, event).map(|out| out.command.unwrap().status);
        if protected {
            assert!(matches!(outcome,
                Err(CoreError::Document(DocumentError::UnsupportedTableEdit(_)))
                | Ok(CommandStatus::Unsupported(_) | CommandStatus::Error(_))
            ), "{case}: {outcome:?}");
            assert_eq!(core.document().source_bytes(), source.as_bytes(), "{case}");
            assert_eq!(core.document().history_status(), history, "{case}");
            assert_eq!(core.list_selection_identity(view).unwrap(), selected, "{case}");
            continue;
        }
        let status = outcome.unwrap_or_else(|e| panic!("{case}: {e:?}"));
        assert_eq!(status, CommandStatus::Complete, "{case}");
        let mut expected = original.owned_text();
        expected.replace_range(range.clone(), replacement);
        let edited = core.document().source_bytes();
        let fresh = open(&edited);
        for document in [core.document(), &fresh] {
            assert_eq!(document.owned_text(), expected, "{case}");
            let retained: Vec<_> = document.projection().tables().iter()
                .map(|t| &edited[t.source_range.clone()]).collect();
            assert_eq!(retained, untouched, "{case}");
        }
        core.handle(view, CoreEvent::NavigateHistory(HistoryNavigationRequest::Undo)).unwrap();
        assert_eq!(core.document().source_bytes(), source.as_bytes(), "{case}");
        core.handle(view, CoreEvent::NavigateHistory(HistoryNavigationRequest::Redo)).unwrap();
        assert_eq!(core.document().source_bytes(), edited, "{case}");
    }
}

#[test]
fn dragging_across_editable_grids_replaces_exactly_the_expanded_selection() {
    for first in [PIPE, HTML] {
        sweep(&[first]);
        for second in [PIPE, HTML] {
            sweep(&[first, second]);
        }
    }
}

#[test]
fn dragging_across_a_protected_grid_cannot_bypass_its_edit_guard() {
    sweep(&[OVERLAP]);
    sweep(&[PIPE, OVERLAP]);
    sweep(&[OVERLAP, HTML]);
}
