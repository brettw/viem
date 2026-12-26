# Complete Markdown table cell selection

- **Turn text selections that cross cells into cell selections.** A pointer
  drag already switches to a cell selection once it leaves its first cell
  ([macOS](src/mac/Editor/Sources/EVTableInteraction.swift),
  [Windows](src/win/Editor/TableInteraction.cs)). Shift-click and
  Shift-extended keyboard selections still make a text selection across
  cells, and typing, Backspace or Delete over it fails with "Editing across
  table cell boundaries requires a cell selection or a row action." Convert
  such a selection to the matching cell rectangle instead.
- **Extend and edit cell selections from the keyboard.** In
  [table input](src/core/command/tables.rs), Shift+Arrow with a cell
  selection reports "This command is unavailable for a cell selection"
  instead of extending the rectangle, and no key starts a cell selection, so
  keyboard and VoiceOver users can't select cells. With Vim selection
  behavior only `d`, `x`, `y`, `p`, `P`, `:`, `"` and counts work; support
  `c`, `s`, `r`, `~`, `gu`/`gU` and `<`/`>` where Markdown can represent the
  result.

<span></span>

# Code quality follow-ups

## Error handling


## Tests


## Performance


## Structure

- **Break up the rest of `project_markdown_lines`** (~500 lines) in
  [markdown_builder.rs](src/core/document/projection/markdown_builder.rs).
  Partly done: the table, HTML, code and prose emitters are separate, and
  `splice_line_local_projection` and `parse_inline_depth` were split. The rest
  is the per-row context lookup and paragraph block construction, which share
  about 15 mutable locals; splitting them needs a row-state struct rather than
  a pure extraction.
- **Drop `FormattedDocument`'s lazy flat-text copy** once its callers use the
  tree. Measured on a 456 KB Markdown document: flattening costs ~25 µs per
  342 KB, so the cost is memory, not time. Each materializing edit keeps a
  second copy of the formatted text (342 KB) in that history snapshot. After
  `text_len()` replaced `.text().len()`, `cw` and typing no longer copy, and
  `dd` copies once instead of twice. Still copying: `normalize_normal_cursor`
  after linewise deletion (it needs a tree-based grapheme floor that matches
  UAX #29 on flat text), identity reconciliation of complete candidates
  (`install_reconciled_block_ids`) and `:%s` verification (two copies).
- **Reduce the remaining clippy warnings** (125, from 679). The mechanical
  ones are fixed, and four readability lints are allowed in `Cargo.toml`. The
  rest need judgment: `needless_update` in test fixtures (22, not
  machine-fixable), `large_enum_variant` (19, boxing changes allocation),
  `items_after_test_module` (16, moves code), `if_same_then_else` (8) and
  small groups.

# Potential code quality areas

Not started. These are the remaining critical components from the original
code quality review, after Markdown Preview mapping and edit transactions.

- **Source store and encoding.** It holds the bytes that are saved, so a bug
  there can corrupt or lose a file. Its files are already small and split
  ([source.rs](src/core/document/source.rs),
  [encoding.rs](src/core/document/encoding.rs),
  [pipeline.rs](src/core/document/pipeline.rs),
  [history.rs](src/core/document/history.rs)), so a pass would be a careful
  review rather than a cleanup.
- **Vim command interpreter.** [command/mod.rs](src/core/command/mod.rs) is the
  largest file in the repository (about 24,800 lines), and
  `handle_visual_block_layout_key` is about 600 lines. Splitting it would help
  readability most, but it touches every command path.
- **Coordinator and C bridge.** [coordinator.rs](src/core/coordinator.rs) and
  [ffi.rs](src/core/ffi.rs) are about 14,000 and 16,000 lines. Changes to
  `ffi.rs` need both native frontends rebuilt and tested.
- **Layout.** Large, but its bugs are visual and don't damage files, so it
  ranked below the others.
