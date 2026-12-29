//! Keyboard and Shift-click cell selections, and Vim operators over them.
use viem_core::command::composition::{CompositionEvent, CompositionTarget, CompositionUpdate};
use viem_core::command::{
    CommandStatus, InputEvent, Key, Mode, NavigationKey, TableSelectionExtent,
};
use viem_core::document::{BoundaryAffinity, Document, Encoding, Format, HistoryNavigationRequest};
use viem_core::layout::MockTextMeasurementProvider;
use viem_core::{Core, CoreEvent, ViewId};

type Editor = Core<MockTextMeasurementProvider>;
const SOURCE: &str = "| A | B | C |\n| - | - | - |\n| x | **y** | z |\n";
const SPANS: &str = concat!(
    "<table><tr><td colspan='2'>ab</td><td>c</td></tr>\n",
    "<tr><td>d</td><td>e</td><td>f</td></tr></table>"
);

fn editor(source: &str) -> (Editor, ViewId) {
    let mut core = Core::new(
        Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, Format::Markdown).unwrap(),
    );
    let view = core.add_view(MockTextMeasurementProvider::new(), 600., 400.);
    (core, view)
}

fn input(core: &mut Editor, view: ViewId, event: InputEvent) -> Option<CommandStatus> {
    core.handle_with_layout(view, CoreEvent::Input(event))
        .unwrap()
        .command
        .map(|output| output.status)
}

fn keys(core: &mut Editor, view: ViewId, keys: &str) {
    for key in keys.chars() {
        let status = input(core, view, InputEvent::key(key));
        assert!(
            matches!(
                status,
                None | Some(CommandStatus::Complete | CommandStatus::Pending)
            ),
            "{keys}: {key}: {status:?}"
        );
    }
}

fn shift(core: &mut Editor, view: ViewId, key: NavigationKey) {
    let event = InputEvent::Key(Key::ModifiedNavigation { key, modifiers: 1 });
    assert_eq!(
        input(core, view, event),
        Some(CommandStatus::Complete),
        "{key:?}"
    );
}

fn place(core: &mut Editor, view: ViewId, at: usize, extend: bool) {
    core.handle(
        view,
        CoreEvent::PlaceCursor {
            document_revision: core.document().revision(),
            text_offset: at,
            affinity: BoundaryAffinity::Downstream,
            extend_selection: extend,
        },
    )
    .unwrap();
}

fn cells(core: &Editor, view: ViewId) -> Option<((usize, usize), (usize, usize))> {
    core.table_selection(view).unwrap().map(|s| {
        (
            (s.anchor_row, s.anchor_column),
            (s.active_row, s.active_column),
        )
    })
}

fn mode(core: &Editor, view: ViewId) -> Mode {
    core.command_state(view).unwrap().mode()
}

fn select(core: &mut Editor, view: ViewId, a: (usize, usize), b: (usize, usize)) {
    let table = core.document().projection().tables()[0].id;
    core.select_table_cells(
        view,
        core.document().id(),
        core.document().revision(),
        Some(TableSelectionExtent {
            table,
            anchor_row: a.0,
            anchor_column: a.1,
            active_row: b.0,
            active_column: b.1,
        }),
    )
    .unwrap();
}

fn undo(core: &mut Editor, view: ViewId) {
    core.handle(
        view,
        CoreEvent::NavigateHistory(HistoryNavigationRequest::Undo),
    )
    .unwrap();
}

#[test]
fn shift_click_into_another_cell_selects_cells_and_typing_replaces_them() {
    let (mut core, view) = editor(SOURCE);
    keys(&mut core, view, "i");
    let text = core.document().owned_text();
    place(&mut core, view, text.find('B').unwrap(), false);
    place(&mut core, view, text.find('z').unwrap(), true);
    assert_eq!(cells(&core, view), Some(((0, 1), (1, 2))));
    assert_eq!(
        input(&mut core, view, InputEvent::text("q")),
        Some(CommandStatus::Complete)
    );
    assert_eq!(
        core.document().source_bytes(),
        b"| A | q |  |\n| - | - | - |\n| x |  |  |\n"
    );
    assert_eq!(mode(&core, view), Mode::Insert);
    undo(&mut core, view);
    assert_eq!(core.document().source_bytes(), SOURCE.as_bytes());

    // From Normal the selection keeps Vim's policy, so `d` clears the cells.
    let (mut core, view) = editor(SOURCE);
    place(&mut core, view, text.find('x').unwrap(), false);
    place(&mut core, view, text.find('A').unwrap(), true);
    assert_eq!(cells(&core, view), Some(((1, 0), (0, 0))));
    keys(&mut core, view, "d");
    assert_eq!(
        core.document().source_bytes(),
        b"|  | B | C |\n| - | - | - |\n|  | **y** | z |\n"
    );
    assert_eq!(mode(&core, view), Mode::Normal);

    // Within one cell the selection stays text.
    let (mut core, view) = editor("| Alpha | B |\n| - | - |");
    keys(&mut core, view, "i");
    place(&mut core, view, 0, false);
    place(&mut core, view, 3, true);
    assert_eq!(cells(&core, view), None);
}

#[test]
fn composed_text_replaces_the_whole_table_across_opposite_corners() {
    let source = "| **bold** | _it_ |\n| - | - |\n| [l](u) | `c` |";
    for (anchor, active) in [(7, 9), (9, 7)] {
        let (mut core, view) = editor(source);
        keys(&mut core, view, "i");
        place(&mut core, view, anchor, false);
        place(&mut core, view, active, true);
        let selection = cells(&core, view);
        assert!(selection.is_some());
        let range = core.list_selection_identity(view).unwrap().range();
        let target = CompositionTarget::at_offsets(core.document(), range).unwrap();
        for finish in [CompositionEvent::Cancel, CompositionEvent::Commit] {
            for event in [
                CompositionEvent::Begin(target.clone()),
                CompositionEvent::Update(CompositionUpdate::new("é", 2..2)),
                finish.clone(),
            ] {
                core.handle(view, CoreEvent::Composition(event)).unwrap();
            }
            if finish == CompositionEvent::Cancel {
                assert_eq!(core.document().source_bytes(), source.as_bytes());
                assert_eq!(cells(&core, view), selection);
            }
        }
        // Replacement inherits the first selected character's bold style.
        let expected = "**é**".as_bytes();
        assert_eq!(core.document().source_bytes(), expected);
        assert_eq!(core.document().owned_text(), "é");
        assert_eq!(mode(&core, view), Mode::Insert);
        assert_eq!(cells(&core, view), None);
        undo(&mut core, view);
        assert_eq!(core.document().source_bytes(), source.as_bytes());
        core.handle(
            view,
            CoreEvent::NavigateHistory(HistoryNavigationRequest::Redo),
        )
        .unwrap();
        assert_eq!(core.document().source_bytes(), expected);
    }
}

#[test]
fn shift_arrow_across_a_cell_edge_selects_cells_and_extends_the_rectangle() {
    let (mut core, view) = editor(SOURCE);
    keys(&mut core, view, "i");
    let text = core.document().owned_text();
    place(&mut core, view, text.find('x').unwrap() + 1, false);
    shift(&mut core, view, NavigationKey::Right);
    assert_eq!(cells(&core, view), Some(((1, 0), (1, 1))));
    shift(&mut core, view, NavigationKey::Right);
    assert_eq!(cells(&core, view), Some(((1, 0), (1, 2))));
    // The table's edge keeps the rectangle.
    shift(&mut core, view, NavigationKey::Right);
    shift(&mut core, view, NavigationKey::Down);
    assert_eq!(cells(&core, view), Some(((1, 0), (1, 2))));
    shift(&mut core, view, NavigationKey::Up);
    shift(&mut core, view, NavigationKey::Left);
    assert_eq!(cells(&core, view), Some(((1, 0), (0, 1))));
    shift(&mut core, view, NavigationKey::Home);
    assert_eq!(cells(&core, view), Some(((1, 0), (0, 0))));
    shift(&mut core, view, NavigationKey::End);
    assert_eq!(cells(&core, view), Some(((1, 0), (0, 2))));
    shift(&mut core, view, NavigationKey::Left);
    assert_eq!(
        input(&mut core, view, InputEvent::Key(Key::Delete)),
        Some(CommandStatus::Complete)
    );
    assert_eq!(
        core.document().source_bytes(),
        b"|  |  | C |\n| - | - | - |\n|  |  | z |\n"
    );
    assert_eq!(mode(&core, view), Mode::Insert);
    undo(&mut core, view);
    assert_eq!(core.document().source_bytes(), SOURCE.as_bytes());

    // Shift+Down from Normal starts the selection in the cell below.
    let (mut core, view) = editor(SOURCE);
    place(&mut core, view, text.find('B').unwrap(), false);
    shift(&mut core, view, NavigationKey::Down);
    assert_eq!(cells(&core, view), Some(((0, 1), (1, 1))));
    assert_eq!(mode(&core, view), Mode::VisualCharacter);
    input(&mut core, view, InputEvent::Key(Key::Escape));
    assert_eq!(mode(&core, view), Mode::Normal);
}

#[test]
fn shift_arrow_steps_over_merged_cells() {
    let (mut core, view) = editor(SPANS);
    keys(&mut core, view, "i");
    select(&mut core, view, (1, 2), (1, 2));
    shift(&mut core, view, NavigationKey::Left);
    assert_eq!(cells(&core, view), Some(((1, 2), (1, 1))));
    // Row 0's first two slots are one cell, so reaching it covers both.
    shift(&mut core, view, NavigationKey::Up);
    assert_eq!(cells(&core, view), Some(((1, 2), (0, 0))));
    shift(&mut core, view, NavigationKey::Right);
    assert_eq!(cells(&core, view), Some(((1, 2), (0, 2))));
}

#[test]
fn vim_case_and_replace_operators_edit_every_selected_cell() {
    for (keys_after, expected) in [
        ("~", "| a | b | C |\n| - | - | - |\n| X | **Y** | z |\n"),
        ("U", "| A | B | C |\n| - | - | - |\n| X | **Y** | z |\n"),
        ("u", "| a | b | C |\n| - | - | - |\n| x | **y** | z |\n"),
        ("gU", "| A | B | C |\n| - | - | - |\n| X | **Y** | z |\n"),
        ("gu", "| a | b | C |\n| - | - | - |\n| x | **y** | z |\n"),
        ("g~", "| a | b | C |\n| - | - | - |\n| X | **Y** | z |\n"),
        ("rq", "| q | q | C |\n| - | - | - |\n| q | **q** | z |\n"),
        (
            "r|",
            "| \\| | \\| | C |\n| - | - | - |\n| \\| | **\\|** | z |\n",
        ),
    ] {
        let (mut core, view) = editor(SOURCE);
        select(&mut core, view, (0, 0), (1, 1));
        keys(&mut core, view, keys_after);
        assert_eq!(
            core.document().source_bytes(),
            expected.as_bytes(),
            "{keys_after}"
        );
        assert_eq!(cells(&core, view), None, "{keys_after}");
        assert_eq!(mode(&core, view), Mode::Normal, "{keys_after}");
        undo(&mut core, view);
        assert_eq!(
            core.document().source_bytes(),
            SOURCE.as_bytes(),
            "{keys_after}"
        );
    }
    // Merged cells change once, and an unchanged selection is no edit.
    let (mut core, view) = editor(SPANS);
    select(&mut core, view, (0, 0), (1, 2));
    keys(&mut core, view, "U");
    assert_eq!(core.document().owned_text(), "AB\nC\nD\nE\nF");
    let revision = core.document().revision();
    select(&mut core, view, (0, 0), (1, 2));
    keys(&mut core, view, "U");
    assert_eq!(core.document().revision(), revision);
}

#[test]
fn vim_change_clears_cells_and_types_into_the_first_as_one_undo_unit() {
    for change in ["c", "s"] {
        let (mut core, view) = editor(SOURCE);
        select(&mut core, view, (1, 1), (0, 0));
        keys(&mut core, view, change);
        assert_eq!(mode(&core, view), Mode::Insert, "{change}");
        assert_eq!(
            input(&mut core, view, InputEvent::text("n")),
            Some(CommandStatus::Complete)
        );
        input(&mut core, view, InputEvent::Key(Key::Escape));
        assert_eq!(
            core.document().source_bytes(),
            b"| n |  | C |\n| - | - | - |\n|  |  | z |\n",
            "{change}"
        );
        undo(&mut core, view);
        assert_eq!(
            core.document().source_bytes(),
            SOURCE.as_bytes(),
            "{change}"
        );
        // The cleared cells went to the unnamed register as `d` puts them.
        select(&mut core, view, (0, 1), (1, 2));
        keys(&mut core, view, "p");
        assert_eq!(core.document().owned_text(), "A\nA\nB\nx\nx\ny", "{change}");
    }
}

#[test]
fn vim_shifts_over_cells_end_the_selection_without_editing() {
    for shift in [">", "<", "3>"] {
        let (mut core, view) = editor(SOURCE);
        select(&mut core, view, (0, 0), (1, 1));
        keys(&mut core, view, shift);
        assert_eq!(core.document().source_bytes(), SOURCE.as_bytes(), "{shift}");
        assert_eq!(cells(&core, view), None, "{shift}");
        assert_eq!(mode(&core, view), Mode::Normal, "{shift}");
    }
}

#[test]
fn pending_replace_over_cells_cancels_with_escape_and_rejects_other_keys() {
    let (mut core, view) = editor(SOURCE);
    select(&mut core, view, (0, 0), (1, 1));
    keys(&mut core, view, "r");
    assert_eq!(
        input(&mut core, view, InputEvent::Key(Key::Escape)),
        Some(CommandStatus::Complete)
    );
    assert_eq!(cells(&core, view), Some(((0, 0), (1, 1))));
    keys(&mut core, view, "g");
    assert!(matches!(
        input(&mut core, view, InputEvent::key('j')),
        Some(CommandStatus::Unsupported(_))
    ));
    assert_eq!(core.document().source_bytes(), SOURCE.as_bytes());
    assert_eq!(cells(&core, view), Some(((0, 0), (1, 1))));
}

#[test]
fn case_and_replace_over_cells_keep_inline_formatting() {
    let html = "<table><tr><td>a<b>b</b>c</td><td>z</td></tr></table>";
    let html_link = "<table><tr><td>a<a href='u'>b</a>c</td><td>z</td></tr></table>";
    let link = "| [ab](u) | z |\n| - | - |\n";
    for (source, keys_after, expected) in [
        (
            html,
            "U",
            "<table><tr><td>A<b>B</b>C</td><td>z</td></tr></table>",
        ),
        (
            html,
            "rq",
            "<table><tr><td>q<b>q</b>q</td><td>z</td></tr></table>",
        ),
        (
            html_link,
            "U",
            "<table><tr><td>A<a href='u'>B</a>C</td><td>z</td></tr></table>",
        ),
        (
            html_link,
            "rq",
            "<table><tr><td>q<a href='u'>q</a>q</td><td>z</td></tr></table>",
        ),
        (link, "U", "| [AB](u) | z |\n| - | - |\n"),
        (link, "rq", "| [qq](u) | z |\n| - | - |\n"),
    ] {
        let (mut core, view) = editor(source);
        select(&mut core, view, (0, 0), (0, 0));
        keys(&mut core, view, keys_after);
        assert_eq!(
            String::from_utf8(core.document().source_bytes()).unwrap(),
            expected,
            "{source}: {keys_after}"
        );
    }
}

#[test]
fn replace_over_cells_accepts_one_extended_grapheme() {
    for grapheme in ["\u{1F1E8}\u{1F1E6}", "e\u{301}"] {
        let (mut core, view) = editor(SOURCE);
        select(&mut core, view, (0, 0), (0, 1));
        keys(&mut core, view, "r");
        assert_eq!(
            input(&mut core, view, InputEvent::text(grapheme)),
            Some(CommandStatus::Complete)
        );
        assert_eq!(
            String::from_utf8(core.document().source_bytes()).unwrap(),
            format!("| {grapheme} | {grapheme} | C |\n| - | - | - |\n| x | **y** | z |\n")
        );
    }
}

#[test]
fn shift_arrow_out_of_a_merged_cell_restores_the_original_corners() {
    let (mut core, view) = editor(SPANS);
    select(&mut core, view, (1, 1), (1, 1));
    // `e` is under the merged `ab`, so reaching it widens to `d` too.
    shift(&mut core, view, NavigationKey::Up);
    assert_eq!(cells(&core, view), Some(((1, 0), (0, 1))));
    shift(&mut core, view, NavigationKey::Down);
    assert_eq!(cells(&core, view), Some(((1, 1), (1, 1))));
    keys(&mut core, view, "d");
    assert_eq!(core.document().owned_text(), "ab\nc\nd\n\nf");
}

#[test]
fn typing_after_shift_up_into_a_merged_cell_replaces_at_the_starting_cell() {
    let (mut core, view) = editor(SPANS);
    let at = core.document().owned_text().find('e').unwrap();
    place(&mut core, view, at, false);
    keys(&mut core, view, "i");
    shift(&mut core, view, NavigationKey::Up);
    assert_eq!(
        input(&mut core, view, InputEvent::text("x")),
        Some(CommandStatus::Complete)
    );
    assert_eq!(core.document().owned_text(), "\nc\n\nx\nf");
    undo(&mut core, view);
    assert_eq!(core.document().source_bytes(), SPANS.as_bytes());
}

#[test]
fn ime_after_shift_up_into_a_merged_cell_previews_and_commits_at_the_starting_cell() {
    let (mut core, view) = editor(SPANS);
    let at = core.document().owned_text().find('e').unwrap();
    place(&mut core, view, at, false);
    keys(&mut core, view, "i");
    shift(&mut core, view, NavigationKey::Up);
    let selection = core.list_selection_identity(view).unwrap();
    assert_eq!(selection.anchor(), at);
    assert_eq!(selection.active(), 0);
    let target = CompositionTarget::at_offsets(core.document(), selection.range()).unwrap();
    for event in [
        CompositionEvent::Begin(target),
        CompositionEvent::Update(CompositionUpdate::new("é", 2..2)),
    ] {
        core.handle(view, CoreEvent::Composition(event)).unwrap();
    }
    let overlay = core.composition_overlay(view).unwrap().unwrap();
    assert_eq!(overlay.replacement_range(), at..at + 1);
    assert_eq!(overlay.formatted_text(), "ab\nc\nd\né\nf");
    assert_eq!(core.document().source_bytes(), SPANS.as_bytes());
    core.handle(view, CoreEvent::Composition(CompositionEvent::Commit))
        .unwrap();
    assert_eq!(core.document().owned_text(), "\nc\n\né\nf");
    undo(&mut core, view);
    assert_eq!(core.document().source_bytes(), SPANS.as_bytes());
}

#[test]
fn reversing_the_first_shift_arrow_into_a_merged_cell_keeps_the_starting_column() {
    for insert in [false, true] {
        let (mut core, view) = editor(SPANS);
        let at = core.document().owned_text().find('e').unwrap();
        place(&mut core, view, at, false);
        if insert {
            keys(&mut core, view, "i");
        }
        shift(&mut core, view, NavigationKey::Up);
        assert_eq!(cells(&core, view), Some(((1, 0), (0, 1))));
        shift(&mut core, view, NavigationKey::Down);
        assert_eq!(cells(&core, view), Some(((1, 1), (1, 1))));
        assert_eq!(
            input(&mut core, view, InputEvent::Key(Key::Delete)),
            Some(CommandStatus::Complete)
        );
        assert_eq!(core.document().owned_text(), "ab\nc\nd\n\nf");
        undo(&mut core, view);
        assert_eq!(core.document().source_bytes(), SPANS.as_bytes());
    }
}

#[test]
fn reversing_a_shift_click_into_a_rowspan_keeps_the_starting_row() {
    let source = concat!(
        "<table><tr><td rowspan='2'>a</td><td>b</td></tr>",
        "<tr><td>c</td></tr></table>"
    );
    let (mut core, view) = editor(source);
    let at = core.document().owned_text().find('c').unwrap();
    place(&mut core, view, at, false);
    place(&mut core, view, 0, true);
    shift(&mut core, view, NavigationKey::Right);
    assert_eq!(cells(&core, view), Some(((1, 1), (1, 1))));
}

#[test]
fn typing_after_escaping_a_keyboard_cell_selection_is_one_undo_unit() {
    let (mut core, view) = editor(SOURCE);
    let text = core.document().owned_text();
    place(&mut core, view, text.find('B').unwrap(), false);
    keys(&mut core, view, "i");
    shift(&mut core, view, NavigationKey::Down);
    assert!(cells(&core, view).is_some());
    input(&mut core, view, InputEvent::Key(Key::Escape));
    assert_eq!(mode(&core, view), Mode::Insert);
    input(&mut core, view, InputEvent::text("1"));
    input(&mut core, view, InputEvent::text("2"));
    input(&mut core, view, InputEvent::Key(Key::Escape));
    assert_ne!(core.document().source_bytes(), SOURCE.as_bytes());
    undo(&mut core, view);
    assert_eq!(core.document().source_bytes(), SOURCE.as_bytes());
}

#[test]
fn backspace_and_delete_clear_a_cell_selection_started_in_normal() {
    for key in [Key::Backspace, Key::Delete] {
        let (mut core, view) = editor(SOURCE);
        let text = core.document().owned_text();
        place(&mut core, view, text.find('B').unwrap(), false);
        shift(&mut core, view, NavigationKey::Down);
        assert_eq!(mode(&core, view), Mode::VisualCharacter);
        assert_eq!(
            input(&mut core, view, InputEvent::Key(key)),
            Some(CommandStatus::Complete),
            "{key:?}"
        );
        assert_eq!(
            core.document().source_bytes(),
            b"| A |  | C |\n| - | - | - |\n| x |  | z |\n",
            "{key:?}"
        );
        assert_eq!(mode(&core, view), Mode::Normal, "{key:?}");
    }
}
