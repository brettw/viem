# Remaining Markdown work

Audited November 15, 2026 against the implementation and regression tests.
The compatibility target is GitHub's rendering of repository Markdown, using
[GFM](https://github.github.com/gfm/) and GitHub's documented extensions.
This file contains only remaining feature, performance and validation work.
Deliberate presentation choices live in [AGENTS.md](AGENTS.md), supported
features in the [demo](docs/markdown_demo.md), and defects in supported behavior
in [BUGS.md](BUGS.md).

## Rendering and navigation

- **Large HTML tables.** Extend [bounded layout](tables.md#bounded-layout)
  to grids beyond the current 65,536-slot or 2 MiB parsing limits. Keep
  spanning origins available across distant layout regions. Preserve
  overlapping cells visibly when the grid cannot be mapped unambiguously.
- **Footnotes.** Add references, note presentation and backlinks.
- **Explicit HTML anchors.** Resolve fragment links to HTML `id`/`name` targets.
- <strong>HTML alignment.</strong> Honor passive HTML `align` attributes, including on
  paragraphs, divisions, headings and images.

## Authoring and performance

- **Editing inside tables.** Extend [cell editing](tables.md#source-edits)
  to recoverable omitted tags, nested pipe tables and mixed block edits
  whose source ownership can be proved. Preserve protected source on failure.
- **Image resizing handles.** Add drag handles for resizing previews.
- **Passive HTML links.** Add editing controls for `<a>` links; their
  destinations are exposed, but the link controls remain read-only.
- **Link labels with hard breaks.** Support authoring labels containing an
  explicit hard break within one paragraph.
- **Email links.** Support explicitly opening `mailto:` destinations.
- **Reference-sensitive edits.** Avoid complete reprojection when edits affect
  reference definitions or their uses. The revision-cached reference index
  supports inspection and navigation, but reference-sensitive changes still
  fall back to a complete parse. Track dependencies so large reference-heavy
  files can update only affected content.
- **Explicit bidi controls across shaping slices.** Carry embedding, override
  and isolate context into distant text slices. A control such as U+202E
  followed by thousands of characters can lose its effect in later slices,
  including ordinary unwrapped text and large table cells.