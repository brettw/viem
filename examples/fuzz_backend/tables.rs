//! Exercise real Preview commands against the current grid. Record offsets and
//! coordinates, never the process-local identities assigned to rows and cells.
use super::*;
use viem_core::document::{MarkdownTable, TableEditIntent};

const GRIDS: &[&str] = &[
    "| Name | Value |\n| --- | ---: |\n| a | b |\n| c | d |",
    "| A | B | C |\n| - | - | - |\n| **bold** | | a<br>b |\n| é | [link](url) | 中 |",
    "> | A | B |\n> | - | - |\n> | left | right |",
    "<table><tr><td>a</td><td>b</td></tr><tr><td>c</td><td>d</td></tr></table>",
    "<p><table><tr><td>solo</td></tr></table></p><!-- note -->",
    "<table>\n<tr><th>Head</th><th>Info</th></tr>\n<tr><td>one<br>two</td><td><b>three</b></td></tr>\n<tr><td></td><td></td></tr>\n</table>",
    "<table><tr><td rowspan='2'>long text to wrap over multiple lines</td><td>x</td></tr><tr><td>y</td></tr><tr><td colspan='2'>z</td></tr></table>",
    "<table><tr><td>\n\n**Markdown** text\n\n</td><td>a &amp; b</td></tr></table>",
    "<table><tbody><tr><td>🌱</td><td>e\u{301}</td></tr></tbody><tfoot><tr><td colspan='2'>end</td></tr></tfoot></table>",
    "<table><tr><td>outer<table><tr><td>in</td><td>entry</td></tr></table></td><td>other</td></tr></table>",
];

fn initial(rng: &mut Rng) -> Action {
    let mut source = GRIDS[rng.usize(GRIDS.len())].to_owned();
    if rng.chance(1, 4) {
        source.push_str("\n\nmiddle\n\n");
        source.push_str(GRIDS[rng.usize(GRIDS.len())]);
    }
    if rng.chance(2, 3) {
        source = format!("before\n\n{source}\n\nafter");
    }
    if rng.chance(1, 5) {
        source = source.replace('\n', "\r\n");
    }
    Action::Init {
        source,
        format: "markdown".into(),
        width: [120., 240., 600.][rng.usize(3)],
        height: 240.,
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub(super) enum Edit {
    Row,
    Column,
    SplitHorizontal,
    SplitVertical,
    MergeRight,
}

impl Edit {
    pub(super) fn intent(self, table: u64, row: usize, column: usize) -> TableEditIntent {
        match self {
            Self::Row => TableEditIntent::InsertRow {
                table,
                row,
                after: true,
            },
            Self::Column => TableEditIntent::InsertColumn {
                table,
                column,
                after: true,
            },
            Self::SplitHorizontal | Self::SplitVertical => TableEditIntent::Split {
                table,
                row,
                column,
                horizontal: matches!(self, Self::SplitHorizontal),
            },
            Self::MergeRight => TableEditIntent::Merge {
                table,
                rows: row..row + 1,
                columns: column..column + 2,
            },
        }
    }
}

pub(super) fn generate(
    rng: &mut Rng,
    core: Option<&Core<MockTextMeasurementProvider>>,
    q: &mut VecDeque<Action>,
) {
    let Some(doc) = core.map(|c| c.document()) else {
        q.push_back(initial(rng));
        return;
    };
    let grids = doc.projection().tables();
    let grid = rng.usize(grids.len());
    let Some(table) = grids
        .get(grid)
        .filter(|t| t.rows.len() * t.columns.len() <= 120 && doc.source_byte_len() <= 8192)
    else {
        q.push_back(initial(rng));
        return;
    };
    let origins = table
        .rows
        .iter()
        .enumerate()
        .flat_map(|(r, row)| {
            row.cells
                .iter()
                .enumerate()
                .filter(|(_, c)| !c.missing)
                .map(move |(c, _)| (r, c))
        })
        .collect::<Vec<_>>();
    if origins.is_empty() {
        q.push_back(initial(rng));
        return;
    }
    let view = rng.usize(2);
    let (row, column) = origins[rng.usize(origins.len())];
    let range = &table.rows[row].cells[column].range;
    let text = &doc.owned_text()[range.clone()];
    let mut stops = text
        .grapheme_indices(true)
        .map(|(i, _)| range.start + i)
        .collect::<Vec<_>>();
    stops.push(range.end);
    let offset = stops[rng.usize(stops.len())];
    let token = [
        "z", " ", " | ", "é", "🪴", "中", "&", "<", "**", "\\", "ab cd",
    ];
    let typed = Action::Text {
        view,
        text: token[rng.usize(token.len())].into(),
    };
    let kind = rng.usize(16);
    match kind {
        0..=2 => {
            let active = origins[rng.usize(origins.len())];
            q.push_back(Action::Cells {
                view,
                grid,
                anchor: (row, column),
                active,
            });
            selection_action(q, rng, view, typed);
        }
        3..=4 => {
            // Extend to/from surrounding prose, a different cell or another table.
            let (other_row, other_col) = origins[rng.usize(origins.len())];
            let edge = match rng.usize(5) {
                0 => 0,
                1 => doc.text_len(),
                2 => grids[(grid + 1) % grids.len()].range.start,
                3 => table.rows[other_row].cells[other_col].range.end,
                _ => stops[rng.usize(stops.len())],
            };
            let (a, b) = if rng.chance(1, 2) {
                (offset, edge)
            } else {
                (edge, offset)
            };
            q.push_back(Action::Place {
                view,
                offset: a,
                extend: false,
            });
            q.push_back(Action::Place {
                view,
                offset: b,
                extend: true,
            });
            selection_action(q, rng, view, typed);
        }
        5 => {
            use Edit::*;
            let mut edit = [Row, Column, SplitHorizontal, SplitVertical, MergeRight][rng.usize(5)];
            if matches!(edit, MergeRight) && column + 1 >= table.columns.len() {
                edit = Row;
            }
            q.push_back(Action::GridEdit {
                view,
                grid,
                row,
                column,
                edit,
            });
        }
        6 => q.push_back(Action::Resize {
            view,
            width: [90., 180., 700.][rng.usize(3)],
            height: 240.,
        }),
        7 => q.push_back(Action::UndoRedo { view }),
        _ => {
            q.push_back(Action::Place {
                view,
                offset,
                extend: false,
            });
            match kind {
                8..=10 => {
                    let commands = [
                        "x", "X", "dd", "dw", "cw", "ciw", "D", "s", "J", "yy", "p", "P", "vld",
                        "Vjy", "rQ", "~", "w", "b", "j", "k", "gj", "gk", "2j", "0", "$",
                    ];
                    let cmd = commands[rng.usize(commands.len())];
                    push_keys(q, view, cmd);
                    if matches!(cmd, "cw" | "ciw" | "s") {
                        q.push_back(typed);
                    }
                }
                11..=12 => {
                    push_keys(q, view, "i");
                    let moves = [
                        "Up", "Down", "Left", "Right", "Tab", "BackTab", "Home", "End",
                    ];
                    for _ in 0..1 + rng.usize(5) {
                        special(q, view, moves[rng.usize(moves.len())]);
                    }
                    if rng.chance(1, 2) {
                        q.push_back(typed);
                    }
                }
                _ => {
                    push_keys(q, view, ["i", "a", "A", "I", "o", "O", "R"][rng.usize(7)]);
                    let keys = [
                        "Enter",
                        "ShiftEnter",
                        "Backspace",
                        "Delete",
                        "Ctrl-w",
                        "Ctrl-u",
                        "Tab",
                        "BackTab",
                    ];
                    if rng.chance(1, 2) {
                        special(q, view, keys[rng.usize(keys.len())]);
                    }
                    q.push_back(typed);
                }
            }
        }
    }
    special(q, view, "Escape");
    q.push_back(Action::Reopen);
}

fn selection_action(q: &mut VecDeque<Action>, rng: &mut Rng, view: usize, typed: Action) {
    let keys = [
        "Delete",
        "Backspace",
        "Tab",
        "BackTab",
        "Left",
        "Right",
        "Up",
        "Down",
    ];
    match rng.usize(4) {
        0 => q.push_back(typed),
        1 => push_keys(q, view, ["y", "d", "x", "p"][rng.usize(4)]),
        _ => special(q, view, keys[rng.usize(keys.len())]),
    }
}

// New projections get independent IDs. Compare the actual ownership, source
// mappings, spans, cell contexts and nested structure instead.
fn same_table(a: &MarkdownTable, b: &MarkdownTable) -> bool {
    a.range == b.range
        && a.source_range == b.source_range
        && a.html == b.html
        && a.columns == b.columns
        && a.source_rows.iter().eq(b.source_rows.iter())
        && a.rows.len() == b.rows.len()
        && a.rows.iter().zip(b.rows.iter()).all(|(r, s)| {
            r.range == s.range
                && r.source_range == s.source_range
                && r.html == s.html
                && r.cells.len() == s.cells.len()
                && r.cells.iter().zip(&s.cells).all(|(x, y)| {
                    x.range == y.range
                        && x.source_range == y.source_range
                        && x.missing == y.missing
                        && x.html == y.html
                        && match (x.nested.as_deref(), y.nested.as_deref()) {
                            (None, None) => true,
                            (Some(l), Some(r)) => {
                                l.len() == r.len() && l.iter().zip(r).all(|(u, v)| same_table(u, v))
                            }
                            _ => false,
                        }
                })
        })
}

pub(super) fn same_grids(current: &Document, reopened: &Document) -> bool {
    let a = current.projection().tables();
    let b = reopened.projection().tables();
    a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| same_table(x, y))
}
