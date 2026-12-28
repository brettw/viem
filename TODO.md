# Instructions for this file

As you complete items, remove them from this file (don’t keep them marked “done” or similar). This file lists only TODO items.

# Code quality follow-ups

## Structure

- **Drop `FormattedDocument`'s lazy flat-text copy** so history can't retain
  a second copy of each flattened snapshot. There are 68 production calls
  remaining in 52 functions across 30 files. Keep each step
  independently testable and mergeable. Remove completed steps as you go.

  2. **Local Markdown queries (23 calls).** Use tree slices and byte lookups
     for typing, named character styles, code formatting, reference edits
     and paragraph handling. Keep the editing algorithms unchanged.
  3. **Commands and line operations (14 calls).** Migrate the eight command
     calls, line transfer and reordering, and FFI selection extraction. Reuse
     existing line and grapheme helpers. Check Unicode boundaries, Visual
     replacement and paste placement.
  4. **Regional projection and verification (16 calls).** Isolate this
     high-risk change. Migrate paragraph and table reprojection, temporary
     HTML and Markdown fragments, structural paste and link verification.
     Preserve every proof condition and run full consistency against `main`.
  5. **Whole-document consumers (15 calls).** Migrate HTML export, Markdown
     serialization, clipboard and encoding conversion, layout style input
     and FFI snapshot copying. Where an operation needs all the text, allow
     one transient copy per snapshot and reuse it across loops.
  6. **Tests and diagnostics.** Migrate the 4,361 test calls, examples and
     diagnostic tools to an explicit owned-text accessor in a separate
     mechanical change. Integration tests use the ordinary library, so the
     accessor must be available outside `#[cfg(test)]`.
  7. **Remove the cache.** Delete the borrowed whole-text accessors, shared
     `flat_text` storage in `FormattedDocument` and `HardLineSnapshot`, and
     associated initialization and memory accounting. Replace cache-specific
     assertions with work counters that detect whole-text copies. Run
     [full validation and memory measurements](docs/development-workflow.md)
     before removing this item.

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
