//! Every directed pair of slots on small grids, including covered endpoints.
use viem_core::command::clipboard::{
    ClipboardCommandContext, ClipboardContent, ClipboardGeneration, ClipboardSnapshot,
    ClipboardTarget,
};
use viem_core::command::{CommandStatus, InputEvent, Key, TableSelectionExtent};
use viem_core::document::{Document, DocumentError, Encoding, Format, HistoryNavigationRequest};
use viem_core::layout::MockTextMeasurementProvider;
use viem_core::{Core, CoreError, CoreEvent};

const PIPE: &str = "| A | β | C |\r\n| :- | - | -: |\r\n| D | E<br>Z | F |";
const HTML: &str = concat!(
    "<table><tr><th>A</th><th align='left'>β</th><th>C</th></tr>\n",
    "<tr><td>D</td><td>E<br>Z</td><td>F</td></tr></table>"
);
const SPANS: &str = concat!(
    "<table><tr><td rowspan='2'>A</td><td colspan='2'>β</td></tr>\n",
    "<tr><td>E<br>Z</td><td>F</td></tr></table>"
);

fn fields(selection: &TableSelectionExtent, values: [&str; 6]) -> String {
    selection.rows().map(|row| {
        selection.columns().map(|col| values[3 * row + col]).collect::<Vec<_>>().join("\t")
    }).collect::<Vec<_>>().join("\n")
}

fn exercise(source: &str, anchor: usize, active: usize, input: InputEvent) {
    let label = format!("{source:?} {anchor} -> {active} {input:?}");
    let mut core = Core::new(Document::from_bytes(
        source.as_bytes().to_vec(), Encoding::Utf8, Format::Markdown,
    ).unwrap());
    let view = core.add_view(MockTextMeasurementProvider::new(), 210., 400.);
    let mut selection = TableSelectionExtent {
        table: core.document().projection().tables()[0].id,
        anchor_row: anchor / 3, anchor_column: anchor % 3,
        active_row: active / 3, active_column: active % 3,
    };
    core.handle(view, CoreEvent::Input(InputEvent::key('i'))).unwrap();
    let revision = core.document().revision();
    core.select_table_cells(view, core.document().id(), revision, Some(selection.clone())).unwrap();

    // On the spanning grid touching the left column reaches both rows.
    // Reaching either upper right slot then includes both of them.
    let mut copied = ["A", "β", "C", "D", "\"E\nZ\"", "F"];
    if source == SPANS {
        copied[2] = "";
        copied[3] = "";
        if selection.columns().start == 0 && selection.rows().len() == 1 {
            selection.anchor_row = 0;
            selection.active_row = 1;
        }
        if selection.rows().start == 0 && selection.columns().end > 1 {
            let left = selection.columns().start.min(1);
            (selection.anchor_column, selection.active_column) =
                if anchor % 3 > active % 3 { (2, left) } else { (left, 2) };
        }
    }
    assert_eq!(core.table_selection(view).unwrap().as_ref(), Some(&selection), "{label}");
    if input == InputEvent::Key(Key::Delete) {
        let out = core.handle(view, CoreEvent::InputWithClipboard {
            input: InputEvent::Key(Key::CopySelection),
            clipboard: ClipboardCommandContext::new().with_write(ClipboardTarget::Clipboard),
        }).unwrap().command.unwrap();
        assert_eq!(out.clipboard_writes[0].content().plain_text(), fields(&selection, copied), "{label}");
        assert_eq!(core.document().revision(), revision, "{label}");
        assert_eq!(core.table_selection(view).unwrap().as_ref(), Some(&selection), "{label}");
    }

    let values = ["m", "n", "o", "p", "q", "r"];
    let paste = input == InputEvent::Key(Key::PasteClipboard);
    let matrix = paste && selection.columns().len() > 1;
    let text = if input == InputEvent::Key(Key::Delete) { "" } else { "ζ" };
    let event = if paste {
        let payload = if matrix { fields(&selection, values) } else { text.into() };
        CoreEvent::InputWithClipboard {
            input,
            clipboard: ClipboardCommandContext::new().with_read(ClipboardSnapshot::new(
                ClipboardTarget::Clipboard, ClipboardGeneration(1), ClipboardContent::from_plain_text(payload),
            )),
        }
    } else {
        CoreEvent::Input(input)
    };
    let result = core.handle_with_layout(view, event).map(|out| out.command.unwrap().status);
    if matrix && source != PIPE {
        assert!(matches!(result,
            Err(CoreError::Document(DocumentError::UnsupportedTableEdit(_)))
            | Ok(CommandStatus::Unsupported(_) | CommandStatus::Error(_))
        ), "{label}: {result:?}");
        assert_eq!(core.document().revision(), revision, "{label}");
        assert_eq!(core.document().source_bytes(), source.as_bytes(), "{label}");
        assert_eq!(core.table_selection(view).unwrap().as_ref(), Some(&selection), "{label}");
        return;
    }
    assert_eq!(result.unwrap_or_else(|e| panic!("{label}: {e:?}")), CommandStatus::Complete, "{label}");
    assert_eq!(core.table_selection(view).unwrap(), None, "{label}");
    let edited = core.document().source_bytes();
    let fresh = Document::from_bytes(edited.clone(), Encoding::Utf8, Format::Markdown).unwrap();
    assert_eq!(core.document().owned_text(), fresh.owned_text(), "{label}");
    if !paste && selection.rows().len() * selection.columns().len() == 6 {
        assert!(fresh.projection().tables().is_empty(), "{label}");
        assert_eq!(fresh.owned_text(), text, "{label}");
    } else {
        let mut expected = source.to_owned();
        // Expansion changes the selected slots, never the replacement cell.
        let mut target = anchor;
        if source == SPANS {
            target = [0, 1, 1, 0, 4, 5][target];
        }
        for r in selection.rows() {
            for c in selection.columns() {
                let slot = 3 * r + c;
                let value = if matrix { values[slot] } else if slot == target { text } else { "" };
                expected = expected.replace(["A", "β", "C", "D", "E<br>Z", "F"][slot], value);
            }
        }
        assert_eq!(String::from_utf8(edited.clone()).unwrap(), expected, "{label}");
    }
    for (action, bytes) in [(HistoryNavigationRequest::Undo, source.as_bytes()),
                            (HistoryNavigationRequest::Redo, &edited)] {
        core.handle(view, CoreEvent::NavigateHistory(action)).unwrap();
        assert_eq!(core.document().source_bytes(), bytes, "{label}");
    }
}

#[test]
fn every_cell_rectangle_copies_and_edits_only_its_origins() {
    for source in [PIPE, HTML, SPANS] {
        for anchor in 0..6 {
            for active in 0..6 {
                for input in [InputEvent::Key(Key::Delete), InputEvent::text("ζ"), InputEvent::Key(Key::PasteClipboard)] {
                    exercise(source, anchor, active, input);
                }
            }
        }
    }
}
