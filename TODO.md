# Instructions for this file

As you complete items, remove them from this file (don’t keep them marked “done” or similar). This file lists only TODO items.

# Duplicate implementations

- **Use one style cascade with optional contribution tracking.**
  [style.rs](src/core/document/style.rs) repeats validation, inheritance
  order and relative font sizing in the plain and traced resolvers. Share the
  traversal without allocating contribution records during ordinary layout.
  Extend the randomized parity test to percentage sizes, container defaults
  and explicit resets. Check line-number underlays and which declaration
  wins each property separately.

- **Share HTML text emission.** The `Text` and `MappedText` branches of
  [project_tokens](src/core/document/html.rs) duplicate whitespace folding,
  pending styles and paragraph setup. Feed both through one emitter while
  keeping entity decoding and read-only source mappings explicit. Stream
  literal [Markdown HTML](src/core/document/projection/markdown_html.rs)
  instead of collecting a token and string per character. Test styled spaces
  across tags, numeric references, initial newlines in `pre` and source
  ranges for comments and unsupported tags.

- **Keep Ex requests and their captured data together in the C bridge.**
  [ffi.rs](src/core/ffi.rs) pairs requests with `ex_info_payloads` by index
  and passes eight mutable output vectors to `export_ex_frontend_request`.
  Move effect capture and export into a focused module. Pair each request
  with its payload at capture and let one builder own the arrays and checked
  offsets. Preserve the batched ABI and borrowed lifetimes. Test mixed
  requests after another edit, including file writes from a view whose
  projection revision differs from the buffer's.

# Native verification

- **Verify save checks on Windows.** Run the [native tests](src/win/README.md)
  with `python scripts/validate.py native --native-filter ExternalFileChange,SaveLifecycle,HomePath,RenameAndLaunch`.
  Check Save As through symlinks and hard links, forced and ranged writes,
  a second disk change during confirmation, and `:wall` across windows.
  Retarget a real symlink during the temporary write and close the initiating
  split during Save As. Verify recovery follows the surviving buffer,
  `BufWritePre` edits reach disk and later edits stay dirty. Test shared and
  exclusive writers. Benchmark large alternate destinations with many open
  documents and check that the UI stays responsive.

- **Verify clipboard payload reuse on Windows.** Rebuild and run
  [the Windows native tests](src/win/README.md) against the new clipboard ABI.
