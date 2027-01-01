# Instructions for this file

As you complete items, remove them from this file (don’t keep them marked “done” or similar). This file lists only TODO items.

# Potential code quality areas

These are the remaining critical components from the original code quality review.

- **Avoid copying the clipboard on every keystroke.** Both frontends supply
  the same clipboard under `+` and `*`. With 1 MiB of plain text on the
  clipboard, a cursor move allocates 2 MiB more in Rust than with an empty
  clipboard. Reduce native capture and [bridge](src/core/ffi.rs) decoding
  costs while preserving distinct targets, write permissions and the exact
  snapshot used by retries, mappings, autocommands and `:registers`.
  Measure cursor motion with empty, 1 MiB and 10 MiB clipboards. Changes to
  `ffi.rs` need both native frontends rebuilt and tested.
- **Layout.** [Simplify the implementation](#simplify-the-implementation).

## Layout

### Simplify the implementation

- **Split by responsibility.** Move snapshot queries and shaping response
  validation out of the 11,700-line
  [engine.rs](src/core/layout/engine.rs). Keep a single publication path.
  Break `layout_hard_line_slices_cancellable` into input and reuse checks,
  batch shaping, row construction and region assembly. Move the inline test
  modules in the engine and [jobs.rs](src/core/layout/jobs.rs) alongside
  their subjects in separate files. Keep mechanical moves separate from fixes.
- **Share table measurement dependencies.** [`table_line_reusable` and
  `table_line`](src/core/layout/engine/tables.rs) build the same `WidthKey`
  independently. Give them one constructor. Keep the stricter checks for
  reusing positioned rows explicit. Test widening one cell, resizing a table
  with images and completing older worker measurements after a newer edit.
