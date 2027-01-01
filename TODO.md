# Instructions for this file

As you complete items, remove them from this file (don’t keep them marked “done” or similar). This file lists only TODO items.

# Potential code quality areas

These are the remaining critical components from the original code quality review.

- **Coordinator and C bridge.** [coordinator.rs](src/core/coordinator.rs) and
  [ffi.rs](src/core/ffi.rs) are about 14,000 and 16,000 lines. Changes to
  `ffi.rs` need both native frontends rebuilt and tested.
- **Layout.** [Bound work during editing and scrolling](#bound-work-during-editing-and-scrolling)
  and [simplify the implementation](#simplify-the-implementation).

## Layout

### Bound work during editing and scrolling

- **Avoid copying the regional cache to stage a viewport.**
  [Viewport and composition layout](src/core/coordinator.rs) clone
  `ViewLayout`, including its entire `BTreeMap` of retained lines. With the
  same eight rows visible, a release mock-provider probe on `"abc\n"` repeated
  8,192 times measured 9,288 bytes allocated per clone with 64 cached lines
  and 1,133,592 with 8,192. Stage just the affected entries and view changes,
  or share unchanged subtrees. Measure through the first write as well as
  the clone. A failed scroll or cancelled composition must leave the base
  view untouched.
- **Make cache rebasing local.** [`ViewLayout::rebase_document_change`](src/core/layout/engine.rs)
  defers copying row geometry but still scans the cached suffix, updates
  every later entry and reinserts the suffix when line numbers change.
  Compare first-line and last-line edits in a fully prelaid-out document.
  Count entries visited and rekeyed alongside the existing
  [retained-line tests](src/core/coordinator/prelayout.rs). Investigate
  range shifts like the splices in the [height index](src/core/layout/height_index.rs).
  Compare post-edit hits, eviction accounting and heights with fresh layout.
- **Join segmented regions in one pass.** For alternating visible and folded
  runs, [`compute_input`](src/core/layout/jobs.rs) repeatedly calls
  `append_adjacent_region`, which clones the growing result and sorts its
  accumulated grapheme boundaries again. Append ordered pieces once, dedupe
  seams and check cancellation between pieces. Extend the
  [region tests](src/core/layout/engine/adjacent_regions_tests.rs) to cover
  many folds, sparse horizontal gaps, paint and diagnostics. Count copied
  entries as the number of runs doubles.
- **Separate cold long-line work from retained geometry.** Use the
  [long-line probe](docs/performance.md#tools) to track bytes examined and
  shaped on first display, distant jumps and paging back from EOF. Check when
  [streamed layout](src/core/layout/engine/unwrapped.rs) can resume from a
  [checkpoint](src/core/layout/long_line_cache.rs). Compare with complete
  layout across bidi, ligatures, tabs and overflowing words before skipping
  any prefix. See [known cold costs](docs/performance.md#open-work).

### Simplify the implementation

- **Split by responsibility.** Move snapshot queries, regional cache rebasing
  and eviction, and shaping response validation out of the 11,900-line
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
- **Use one definition of layout work.** Replace the separate `add_statistics`
  in streamed layout with `LayoutWorkStatistics::merged`. Only the latter
  includes table cell and byte counts. Test sums and maxima across multiple
  segments so the counters used to catch regressions stay trustworthy.
