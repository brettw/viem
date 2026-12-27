use std::ops::Range;
use viem_core::command::{InputEvent, Key, LineMode, Mode};
use viem_core::document::{BoundaryAffinity, Document, Encoding, Format, MarkdownTable};
use viem_core::layout::MockTextMeasurementProvider;
use viem_core::{Core, CoreEvent, ViewId};

type Editor = Core<MockTextMeasurementProvider>;

const GRIDS: [&str; 4] = [
    "| A | B |\n| - | - |\n| one two three four | |\n| C | D<br>E |",
    "<table><tr><th>A</th><th>B</th></tr><tr><td>one two three four</td><td></td></tr><tr><td>C</td><td>D<br>E</td></tr></table>",
    "<table><tr><td>A</td><td>B</td></tr><tr><td colspan='2'>one two three four</td></tr><tr><td>C</td><td>D</td></tr></table>",
    "<table><tr><td>A</td><td>B</td></tr><tr><td rowspan='2'>C<br>D</td><td>E</td></tr><tr><td>F</td></tr></table>",
];

fn editor(source: &str, width: f32, lines: LineMode, column: usize) -> (Editor, ViewId) {
    let doc =
        Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, Format::Markdown).unwrap();
    let at = doc.projection().tables()[0].rows[0].cells[column]
        .range
        .start;
    let mut core = Core::new(doc);
    let view = core.add_view(MockTextMeasurementProvider::new(), width, 600.);
    core.handle(view, CoreEvent::SetLineMode(lines)).unwrap();
    core.handle_with_layout(
        view,
        CoreEvent::PlaceCursor {
            document_revision: core.document().revision(),
            text_offset: at,
            affinity: BoundaryAffinity::Downstream,
            extend_selection: false,
        },
    )
    .unwrap();
    (core, view)
}

fn press(core: &mut Editor, view: ViewId, key: Key, case: &str) {
    core.handle_with_layout(view, CoreEvent::Input(InputEvent::Key(key)))
        .unwrap_or_else(|err| panic!("{case}, {key:?}: {err:?}"));
}

fn origins(grid: &MarkdownTable, out: &mut Vec<Range<usize>>) {
    for row in &grid.rows {
        for cell in row.cells.iter().filter(|cell| !cell.missing) {
            if let Some(nested) = &cell.nested {
                for child in nested.iter() {
                    origins(child, out);
                }
            } else {
                out.push(cell.range.clone());
            }
        }
    }
}

#[test]
fn tab_visits_each_origin_once_in_both_directions_then_stops_at_the_first() {
    for grid in GRIDS.into_iter().chain([
        "<table><tfoot><tr><td>F</td></tr></tfoot><tbody><tr><td>A</td><td>B</td></tr></tbody></table>",
        "<table><tr><td>A</td><td><table><tr><td>B</td><td>C</td></tr></table></td><td>D</td></tr></table>",
    ]) {
        for width in [100., 600.] {
            for lines in [LineMode::Visual, LineMode::PhysicalSource] {
                let case = format!("{grid:?}, {width}, {lines:?}");
                let (mut core, view) = editor(grid, width, lines, 0);
                let mut cells = Vec::new();
                origins(&core.document().projection().tables()[0], &mut cells);
                press(&mut core, view, Key::Char('i'), &case);
                for (key, expected) in cells.iter().skip(1).map(|r| (Key::Tab, r))
                    .chain(cells.iter().rev().skip(1).map(|r| (Key::BackTab, r)))
                {
                    press(&mut core, view, key, &case);
                    let state = core.command_state(view).unwrap();
                    let selection = (!expected.is_empty()).then_some(expected.start);
                    assert_eq!((state.visual_anchor(), state.cursor()), (selection, expected.end),
                        "{case}, {key:?}, {cells:?}");
                    assert_eq!(state.mode(), if expected.is_empty() { Mode::Insert } else { Mode::VisualCharacter }, "{case}");
                }
                press(&mut core, view, Key::BackTab, &case);
                assert_eq!(core.command_state(view).unwrap().cursor(), cells[0].end, "{case}");
                assert_eq!(core.document().source_bytes(), grid.as_bytes(), "{case}");
            }
        }
    }
}

#[test]
fn vertical_walks_from_prose_through_each_column_follow_only_its_displayed_lines() {
    for grid in GRIDS {
        let source = format!("top\n\n{grid}\n\nend");
        for width in [100., 600.] {
            for column in 0..2 {
                for (lines, motion) in [
                    (LineMode::Visual, "j"),
                    (LineMode::PhysicalSource, "gj"),
                    (LineMode::PhysicalSource, "arrow"),
                    (LineMode::Visual, "insert"),
                ] {
                    let case = format!("{grid:?}, {width}, column {column}, {motion}");
                    let (mut core, view) = editor(&source, width, lines, column);
                    if motion == "insert" {
                        press(&mut core, view, Key::Char('i'), &case);
                    }
                    // Keep the prose at each edge and the actual displayed lines
                    // of every cell covering this column, including spanning cells.
                    let path: Vec<_> = core
                        .layout(view)
                        .unwrap()
                        .snapshot()
                        .unwrap()
                        .rows
                        .iter()
                        .filter(|row| {
                            row.table_cell.as_ref().is_none_or(|cell| {
                                (cell.column..cell.column + cell.column_span).contains(&column)
                            })
                        })
                        .map(|row| row.text_range.clone())
                        .collect();
                    // Start in the chosen column. Reverse in each adjacent paragraph.
                    for (down, target) in std::iter::once((false, &path[0]))
                        .chain(path.iter().skip(1).map(|r| (true, r)))
                        .chain(path.iter().rev().skip(1).map(|r| (false, r)))
                    {
                        if motion == "gj" {
                            press(&mut core, view, Key::Char('g'), &case);
                        }
                        let key = match motion {
                            "j" | "gj" => Key::Char(if down { 'j' } else { 'k' }),
                            _ if down => Key::Down,
                            _ => Key::Up,
                        };
                        press(&mut core, view, key, &case);
                        let state = core.command_state(view).unwrap();
                        let snapshot = core.layout(view).unwrap().snapshot().unwrap();
                        let caret = snapshot
                            .logical_endpoint_geometry(state.cursor(), state.boundary_affinity())
                            .or_else(|_| {
                                snapshot.logical_endpoint_geometry(
                                    state.cursor(),
                                    BoundaryAffinity::Upstream,
                                )
                            })
                            .unwrap_or_else(|err| panic!("{case}, {target:?}: {err:?}"));
                        assert_eq!(
                            &snapshot.rows[caret.row_index].text_range, target,
                            "{case}, down={down}, path={path:?}"
                        );
                    }
                    assert_eq!(core.document().source_bytes(), source.as_bytes(), "{case}");
                }
            }
        }
    }
}
