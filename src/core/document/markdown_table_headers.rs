//! Header associations are queried lazily by accessibility clients. HTML
//! grids are bounded at parse time. A pipe query needs only the header row,
//! irrespective of the length of its body.
use super::MarkdownTable;
use std::collections::HashMap;

impl MarkdownTable {
    pub(crate) fn associated_headers(&self, row: usize, column: usize) -> Vec<(usize, usize)> {
        let Some(grid) = &self.html else {
            return if row == 0 {
                Vec::new()
            } else {
                vec![(0, column)]
            };
        };
        let principal = &self.rows[row];
        let Some(target) = principal.cells[column].html.as_deref() else {
            return Vec::new();
        };
        if let Some(headers) = &target.headers {
            // An explicit list overrides inference, including an empty list.
            // Do not guess between duplicate IDs. Covered slots carry the
            // same source metadata as their origin and are not new elements.
            let mut ids = HashMap::new();
            for cell in self.rows.iter().flat_map(|row| &row.cells) {
                if cell.missing {
                    continue;
                }
                let Some(h) = cell.html.as_deref() else {
                    continue;
                };
                let Some(id) = h.id.as_deref() else { continue };
                ids.entry(id)
                    .and_modify(|value| *value = None)
                    .or_insert_with(|| h.header.then_some((h.row, h.column)));
            }
            return headers
                .split_ascii_whitespace()
                .filter_map(|id| ids.remove(id).flatten())
                .filter(|&origin| origin != (row, column))
                .collect();
        }

        let group = grid.column_groups.partition_point(|g| g.end <= column);
        let columns = grid
            .column_groups
            .get(group)
            .filter(|g| g.contains(&column));
        let mut headers = Vec::new();
        for candidate in self.rows.iter().take(row + target.rowspan) {
            for cell in &candidate.cells {
                if cell.missing {
                    continue;
                }
                let Some(h) = cell.html.as_deref() else {
                    continue;
                };
                if !h.header || (h.row, h.column) == (row, column) {
                    continue;
                }
                let applies = match h.scope.as_deref() {
                    Some("rowgroup") => {
                        candidate.html.as_ref().map(|r| r.group)
                            == principal.html.as_ref().map(|r| r.group)
                            && h.column < column + target.colspan
                    }
                    Some("colgroup") => {
                        columns.is_some_and(|g| g.contains(&h.column))
                            && h.column < column + target.colspan
                    }
                    _ if h.row_header => h.column < column && row < h.row + h.rowspan,
                    _ => {
                        h.row < row
                            && h.column < column + target.colspan
                            && column < h.column + h.colspan
                    }
                };
                if applies {
                    headers.push((h.row, h.column));
                }
            }
        }
        headers
    }
}
