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

- **Stop `compat_document_error` collapsing unrelated errors.** In
  [commit.rs](src/core/document/transaction/commit.rs) it maps Position,
  History, Style, StaleDocumentState and RevisionExhausted errors to
  `VerificationFailed`, so spelling retries treat them as "try another
  spelling" and users see the wrong message. Map them to
  `InternalInconsistency` or more specific errors.
- **Separate lookups from verification on the remaining retry paths.** The two
  typing retries in [typing.rs](src/core/document/transaction/typing.rs), and
  the reparse and bracket-escape retries in
  [text_edits.rs](src/core/document/transaction/text_edits.rs), retry on
  `VerificationFailed`. They reach typing and list paths whose failed lookups
  still report it (24 in
  [markdown_list_edit.rs](src/core/document/transaction/markdown_list_edit.rs),
  11 in [styles.rs](src/core/document/transaction/styles.rs), and others).
  Convert those lookups to `InternalInconsistency` so the retries follow only
  genuine verification mismatches.
- **Finish the `VerificationFailed` sweep.** About 288 uses remain in other
  edit paths (tables, lists, links, images, references, reflow, styles), about
  110 of them failed `.ok_or`/`.map_err` lookups.
- **Record why a candidate was rejected.** The candidate trace records only
  `CandidateOutcome::Rejected`. Record the error kind, as declines record their
  reason, so failures can be diagnosed and asserted in tests without temporary
  logging.
- **Report the right error from the Markdown block-put fallback.** In
  [clipboard_fragment.rs](src/core/document/transaction/clipboard_fragment.rs),
  when the fallback after a failed rich linewise put also fails, its own error
  is dropped and the first attempt's is reported.
- **Trace internal failures in table availability checks.**
  `table_exit_request` and `is_on_final_table_row` in
  [markdown_table_exit.rs](src/core/document/transaction/markdown_table_exit.rs)
  turn any internal error into "not available" with no trace.

## Tests

- **Test the new declines directly.** Only the line-local "block count
  changed" decline has a trace test
  ([splice_decline_fallback.rs](tests/all/splice_decline_fallback.rs)). Add
  candidate-trace tests for "the regional text differs from the target"
  ([splice.rs](src/core/document/projection/splice.rs)) and "the paragraph's
  source rows do not cover the edited source"
  ([markdown_paragraph_projection.rs](src/core/document/transaction/markdown_paragraph_projection.rs)),
  showing which strategy picks up the edit. The paragraph decline has not
  appeared in a typed-key trace yet.
- **Cover or remove the pipe-table row splice decline.** No input reaches it
  (13 table shapes, edits at every offset) in
  [markdown_table_projection.rs](src/core/document/transaction/markdown_table_projection.rs).
  Add a test, a `debug_assert!`, or remove it.

## Performance

- **Avoid running every strategy twice while typing.** In 59 traced keystrokes
  (intraword underscores, autolinks) the speculative first spelling fails every
  strategy before the retry succeeds. Have the spelling guard rule these out
  first. Measure the cost before changing it.

## Structure

- **Break up the remaining giant projection functions:**
  `project_markdown_lines` (~880 lines) and `parse_inline_depth` (~340) in
  [markdown_builder.rs](src/core/document/projection/markdown_builder.rs), and
  `splice_line_local_projection` (~800) in
  [splice.rs](src/core/document/projection/splice.rs).
- **Add `StyleId::heading_level()`** ([style.rs](src/core/document/style.rs))
  for the ~15 places outside projection that test `starts_with("Heading")` or
  strip that prefix.
- **Drop `FormattedDocument`'s lazy flat-text copy** once its ~44 `.text()`
  callers use the tree. Measure the benefit first.
- **Move the remaining `#[path]` modules into folders:**
  [layout/engine.rs](src/core/layout/engine.rs) (7),
  [layout/tables.rs](src/core/layout/tables.rs) (4),
  [syntax/vim/regex.rs](src/core/document/syntax/vim/regex.rs) (4) and about 11
  single ones.
- **Tidy the repo root:** `eraseme.cc` and `cmds.txt` are committed there.
- **Reduce clippy warnings** (659 crate-wide).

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
