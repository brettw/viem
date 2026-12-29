# Instructions for this file

As you complete items, remove them from this file (don’t keep them marked “done” or similar). This file lists only TODO items.

# Code quality follow-ups

## Structure

- **Reduce the remaining clippy warnings** (125, from 679). The mechanical
  ones are fixed, and four readability lints are allowed in `Cargo.toml`. The
  rest need judgment: `needless_update` in test fixtures (22, not
  machine-fixable), `large_enum_variant` (19, boxing changes allocation),
  `items_after_test_module` (16, moves code), `if_same_then_else` (8) and
  small groups.

## Formatted text

- **Share forward and reverse grapheme traversal** across the text tree,
  hard-line snapshots, commands and word motions. Make the boundary rules for
  hard breaks and inline objects explicit. Check that splitting an emoji
  across leaves preserves operator ranges and that counted motions scan long
  runs of regional indicators in linear time.
- **Reuse temporary text scans during full reprojection and verification.**
  Bind each scan to its originating projection so callers cannot pair text
  with the wrong revision. Share the scan within one operation and keep it
  out of snapshots and undo history.
- **Limit text-object reads to the ranges they need.** Start with quotes on
  the current hard line and words near the cursor in
  [text_object.rs](src/core/command/text_object.rs). Reserve whole-document
  scans for objects that require them.
- **Measure cumulative work on partial ranges.** Extend
  [work_statistics.rs](src/core/document/work_statistics.rs) and locality
  tests to cover partial text copies, repeated tree traversal and source
  decoding. Include batches of edits to a single Markdown reference
  definition, where repeated suffix reads can escape whole-text counters.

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
