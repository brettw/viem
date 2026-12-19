# Table support in Markdown Preview

This proposal extends Viem's GFM pipe tables with **wrapping inside cells**
and **raw HTML tables**. Target the structure and wrapping of repository
Markdown on GitHub.com. A narrow view should wrap ordinary prose, keep
corresponding columns aligned and let the user reach every cell, including
one wider or taller than the viewport.

[AGENTS.md](AGENTS.md) describes today's product. Pipe tables already support
editing, explicit breaks and horizontal overflow. HTML blocks containing
tables currently display as literal source. The proposal adds support for
displaying existing spans, nested tables and effective width hints. New tables
created in Preview remain pipe tables. Source view always edits the original
Markdown, including all HTML.

## Scope and delivery order

| Stage | Outcome required before moving on |
| --- | --- |
| 1. Pipe tables | Check parser differences against GitHub. Wrap headers and body cells in a wrapping view. Preserve editing, scrolling, accessibility and export in both modes. |
| 2. HTML grid | Render passive HTML with captions, row groups, spans, inline content and confirmed presentation hints. Support navigation, selection, copy, accessibility and export. Protect the structure in Preview. |
| 3. Mixed content | Handle block content and nested tables, including Markdown between HTML blocks. Verify ownership across blank lines, containers and repairs. |
| 4. Editing | Edit unambiguously mapped HTML cell and caption text, including text in spanning cells. Support existing Markdown operations within genuine Markdown regions where containment is provable. |

Until a stage can represent a construct, preserve the affected source
visibly and losslessly. Never show a partial table that drops content.
Read-only Preview content remains searchable, selectable and copyable.

**Outside this plan** are HTML row and column insertion or deletion,
header toggles, merge/split commands, width handles, format conversion,
a CSS engine and per-table scrollbars. Keep the pipe-table controls. Any later
proposal for HTML structural edits must settle content retention when a
span's origin is deleted, group boundaries, header references and undo.

## What counts as compatibility

- Use [GFM tables, examples 198–205](https://github.github.com/gfm/#example-198)
  and [HTML blocks](https://github.github.com/gfm/#html-blocks) for grammar.
  The [cmark-gfm cases](https://github.com/github/cmark-gfm/blob/master/test/extensions.txt)
  clarify edge cases. Viem uses its existing Markdown parser.
- For raw HTML, distinguish parser output, the HTML kept by
  [GitHub's rendering pipeline](https://github.com/github/markup#github-markup)
  and the final layout. [Primer's table rules](https://github.com/primer/css/blob/main/src/markdown/tables.scss)
  and [code rules](https://github.com/primer/css/blob/main/src/markdown/code.scss)
  guide presentation. Neither the parser nor a stylesheet establishes the
  deployed sanitizer's allowlist.
- Treat the [demo cases](docs/markdown_demo.md#table-compatibility-tests)
  as probes. For uncertain cases, compare the rendered repository file at
  a recorded revision, date, browser and content width. Record surviving
  elements and attributes separately from computed styles, breaks and
  overflow. Pair each hint with an otherwise identical control. Save small
  local regression fixtures so tests run offline.
- Compare structure, alignment, break opportunities and the transition to
  overflow. Exact pixels depend on native fonts, zoom and Viem styles.
  Preserve Viem's visible comments, passive links, local-only image policy,
  Unicode breaking rules and single view scroll range. A table uses the
  same inline features as surrounding content. Math, footnotes, mentions,
  emoji expansion and interactive disclosures need no table-specific work.

## Recognition and source ownership

### Pipe tables

Keep the shared block grammar and [lossless row data](src/core/document/markdown_tables.rs).
The [existing tests](tests/all/markdown_tables.rs) cover GFM 198–205.
Only change recognition for a demonstrated difference.

- The header and delimiter must have equal cell counts. Allow optional
  outer pipes, empty cells, one or more hyphens per delimiter cell and
  optional alignment colons. Dash count never sets width. Preserve the
  distinction between unspecified and explicit left alignment.
- Check the last line of a paragraph as a possible header. Respect block
  precedence for one-column tables, Setext headings, rules and indentation
  relative to list and quote prefixes. Test lazy continuations and an
  apparent second header without a separating blank line.
- A header and delimiter need no body. A body line can lack pipes. A blank
  line or another block starter ends the table. Check reference definitions just
  after rows and references resolved elsewhere in the document.
- Pad short rows with **editable missing cells**. Typing materializes only
  the separators needed. Ignore surplus cells in Preview and retain their
  source. Adding a column must not accidentally reveal ignored text.
- Split before inline parsing. A backslash immediately before a pipe
  protects it, even inside code, links and HTML attributes. Remove one
  protecting backslash before interpreting inlines, as in the
  [cmark-gfm scanner](https://github.com/github/cmark-gfm/blob/master/extensions/ext_scanners.re)
  and [row parser](https://github.com/github/cmark-gfm/blob/master/extensions/table.c).
  Test one, two and three backslashes in prose and code, a terminal
  backslash before a separator, entities and unescaped pipes in backticks.
- Trim cell-edge padding before inline processing. Preserve meaningful
  spaces, including nonbreaking spaces. A cell accepts inline Markdown.
  A real `<br>` adds a hard break. A literal or escaped tag, trailing spaces
  and a soft wrap do not. Block Markdown cannot start in a pipe cell.
  Probe a one-line raw HTML table inside a pipe cell separately. If GitHub
  keeps it, use the same nested HTML handling as in an HTML cell.

### Raw HTML and Markdown together

1. Classify Markdown **first**, in its actual enclosing context. Table tags
   can occur in a larger HTML block, inline, or alongside other tables.
   Fenced or indented code, code spans, comments, escaped tags and attribute
   values cannot open or close a table. Never scan for a matching end tag.
2. A type 6 HTML block ends at a blank line or the enclosing block's end.
   Even a closing `</table>` does not itself resume Markdown parsing.
   Within raw HTML, `<td>**x**</td>` shows the asterisks. After a blank
   line the normal grammar can yield paragraphs, lists, quotes, code,
   a pipe table or more raw HTML. Four-space indentation can make tags
   code ([GFM example 160](https://github.github.com/gfm/#example-160)).
   It does not itself close the HTML table.
3. Use the existing [HTML tree builder](src/core/document/html5_tree.rs)
   for [HTML tree construction](https://html.spec.whatwg.org/multipage/parsing.html#tree-construction).
   Feed raw HTML and the intervening Markdown structure in order, retaining
   the origin of each. Never feed decoded literal text back as markup.
   A blank line can end a Markdown HTML block while a cell stays open.
   Preserve normal document-wide references and enclosing list, quote,
   alert and details context. A cell fragment cannot start front matter.
4. Handle case, multiline tags, quoted and unquoted values, duplicates,
   omitted end tags, implied rows and bodies, stray tags and unclosed
   tables. Misplaced content may move before the table (foster parenting).
   Keep it visible once. Test adjacent tables and prose after a malformed
   table so repairs cannot silently consume a sibling.
5. Keep passive HTML safe throughout Preview, clipboard and export. Never
   run active content, load remote resources or install authored CSS.
   Preserve ignored attributes and unsupported syntax in source. Use
   Viem's literal fallback where passive content cannot be represented.

### One grid, two source syntaxes

Share geometry and navigation. Keep syntax-specific source records and
editing rules. Distinguish **source order**, **display order** and **grid
coordinates**. In particular a footer can precede a body in source.

- Track stable table, group, row and cell identities, parent cell for a
  nested table, caption content, header/data role, origin, spans, applicable
  hints and content blocks. A `th` can occur in a body and a `td` in a head.
  Preserve multiple bodies, empty rows, empty tables and caption-only tables.
- Keep actual source contributions, including tags, attributes, whitespace,
  entities and container prefixes. Mark implied structure separately.
  An implied `tbody` does not prevent editing an authored cell. A missing
  tag supplies no writable bytes. Never infer a source interval from the
  first and last displayed characters.
- Follow the [HTML table model](https://html.spec.whatwg.org/multipage/tables.html#table-model).
  Start at the next uncovered slot. Parse spans using HTML integer rules.
  Missing or invalid spans default to one. Clamp `colspan` to 1–1000 and
  `rowspan` to at most 65534. Zero row span grows to the group's end.
  Positive spans may extend the model's height within a group. Never carry
  them into the next group or invent editable rows.
- Resolve covered slots to their origin. A ragged HTML row may leave a
  **hole** with no authored cell, text or caret. Extra HTML cells
  widen the grid. A later colspan can intersect an earlier rowspan even
  when its start slot is free. Treat this as a model error. Preserve both
  contents, disable ambiguous targets and fall back locally if needed.
  No browser-specific overlap painting is required.
- Use sparse intervals and checked arithmetic. Bound nesting, implied
  cells, span work, text, geometry and retained state. A tiny input with
  a huge span must never allocate a dense rectangle.

## Presentation and wrapping

### Fixed rules and hints

Use the existing **Table** container, **Table cell** and **Table header**
styles, including inheritance and user overrides. Preserve container
insets, perimeter, padding and collapsed edges. Count a shared edge once.
Primer's reference includes 6px vertical and 13px horizontal cell padding,
emphasized headers, tabular figures, alternate even rows within each group
and removal of the final child's bottom margin in a `td`. Check block
spacing before and after the table and behind row spans. Compare these
against Viem's defaults before changing styles. No new style editor or
persisted setting is required.

Apply GFM alignment directly. The HTML defaults and attribute effects below
are predictions to check against rendered GitHub pages. Implement only the
effects that survive sanitization and affect the result.

| Case | Expected behavior or comparison to make |
| --- | --- |
| Pipe colons | Apply left, center or right to every wrapped line in header and body. Compare an unmarked header with explicit left over a wide body cell. |
| HTML defaults | Check centered `th`, start-aligned `td`, middle vertical alignment and a centered caption above the grid. Compare mixed roles in the same row. |
| `align`, `valign` | Check cell overrides of row and group values, top/middle/bottom and first-baseline alignment. Keep table placement separate from text alignment. Justification stays a separate product decision. |
| `dir` | Check inherited direction, `auto`, and cell overrides. A reversed grid changes visual column positions. RTL text alone must not reverse the grid or stored order. |
| `width`, `height`, `nowrap` | Test pixel and percentage hints, invalid and zero values, conflicting rows, spans and forced breaks. Compare absent `nowrap` with `nowrap="false"` and bare `nowrap`. |
| Table-level attributes, `col` and `colgroup` | Compare placement, width, borders, spacing and column effects. Check `border`, `frame`, `rules`, `cellpadding`, `cellspacing` and `bgcolor` individually. |

Retain semantic header relationships for accessibility independently of
visual effects. Keep authored styles, classes, event handlers and unknown
attributes inert. Confirmed rendering differences belong in
[MARKDOWN_GAPS.md](MARKDOWN_GAPS.md) until addressed.

### Width and height

1. Compute available width from the view's text area after enclosing
   insets and the table perimeter. For a child table use the containing
   cell's content box. **Never** feed the horizontal scroll extent back
   into available width.
2. Measure each cell with its actual shaped runs and box edges. Its minimum
   is the widest unbreakable segment. Its preferred width is the widest
   line with only forced breaks. Include block insets, inline objects and
   nested tables. For ordinary pipe columns take the maximum of each
   measure across cells, including the header.
3. For a wrapping pipe table let `L` and `H` be the sums of column minima
   and preferred widths, with the same box accounting as available width
   `A`. Use `W = clamp(A, L, H)`. Start each column at its minimum and
   distribute `W − L` proportionally to its preferred width minus its
   minimum. If `L = H`, use the minima. Round shared boundaries consistently.
   Below `L` the grid overflows. Above `H` it stays at content width.
   An unwrapped view uses preferred widths and retains forced breaks.
   For example, two columns with minima of 40 and 60 and preferred widths
   of 60 and 140 get 50 and 100 units at an available width of 150.
4. For HTML, measure children before parents and assign widths from parent
   to child. Include caption constraints. Satisfy spanning cells across
   their combined tracks without double-counting internal edges. Handle
   all-spanning and zero-width columns deterministically. Resolve effective
   percentage hints against the table's assignable space, including totals
   above 100%. Reconcile competing hints without violating content minima.
   Use the [CSS Tables sizing draft](https://drafts.csswg.org/css-tables-3/)
   and measured examples for these cases. The simple pipe interpolation
   alone does not model them.
5. Wrap each cell independently at its final inner width. Compute row
   heights from its cells, respecting padding, baseline and minimum height.
   Distribute a spanning cell's excess across its covered rows using the
   reference cases. Align content within the resulting rectangle. Retain
   a usable caret in an empty authored cell. Draw borders and backgrounds
   once per box, even across clipping and soft wraps.

### Breaks, images and overflow

- Use Viem's UAX #14 opportunities and native shaping, preserving graphemes,
  bidi context and ligatures. Check CJK, Thai, combining marks, emoji,
  nonbreaking spaces, zero-width opportunities and `<wbr>`. A style
  boundary creates no break. URLs and hyphenated words can have legal
  breaks. Include a genuinely unbreakable control.
- Collapse ordinary HTML whitespace. Allow breaks at preserved spaces in
  inline code. Keep preformatted lines unwrapped. Check leading, repeated and
  trailing `<br>`, including caret placement after a final break. A
  confirmed `nowrap` suppresses soft breaks in ordinary text only. Hard
  breaks always survive.
- Fit images to the final content width, preserving aspect ratio. Check
  intrinsic size separately from the fitted size. A percentage
  cap alone does not imply zero minimum width. Test text around images,
  multiple images, missing files, placeholders and a resource size change.
- Overflow extends the **view's** horizontal range. Keep surrounding prose
  wrapped to the viewport. Reveal the caret minimally, including on return
  to prose. Shrink the range when the widest content disappears or the
  view widens. Nested tables and preformatted blocks share this behavior.

### Bounded layout

Extend [table layout](src/core/layout/tables.rs) and its
[progressive measurement](src/core/layout/tables_progress.rs). Separate
intrinsic measurements from per-view width allocation and wrapped heights.

- Reuse valid shaping across resizes. Invalidate changed dependencies
  including font metrics, zoom, style geometry, resources, references and
  child sizes. Paint changes alone never rewrap. Track competing maxima
  so deleting the widest cell can reveal the next without a full scan.
- A changed column can reflow distant cells. Update affected visible
  geometry first, propagate height changes through spans and enclosing
  cells, and refine offscreen estimates without walking every row per key.
  Horizontal clipping must not collapse a row whose tallest cell is offscreen.
- Pre-render small documents to exact widths. On large tables use bounded
  discovery in both axes, including a span whose origin is outside the
  viewport. Slice huge cells with continuation context. Avoid repeated
  recursive measurement of nested content. Preserve the viewport anchor
  and offset during refinement. Cancel obsolete work, reject stale results
  and stop when settled. Missing coverage never means end of cell or table.

## Navigation, selection and editing

### Navigation

Keep [Viem's line meanings](AGENTS.md#line-meaning). A grid row, a displayed
line within one cell and a physical source line are distinct.

- Native Up/Down and `gj`/`gk` traverse displayed lines in the active cell.
  So do `j`/`k` when line meaning is Visual. At the edge keep desired x.
  Move beyond the current span to the cell in the target column, entering
  its first line going down or its last line going up. When leaving a
  colspan, use desired x to recover the column the user came from.
  Skip holes and padding. A taller neighbor creates no phantom lines.
  Preserve wrap affinity for clicks, line ends, counts and reverse motion.
- Physical Source commands and absolute addresses still use source lines.
  One HTML line can contain several rows and a cell can span many lines.
  Hidden tags and the pipe delimiter row supply no independent caret.
  Keep physical status positions and source anchors through Preview toggles.
- Left/Right follow existing caret and bidi rules. Cell traversal visits
  each origin once in reading order. Tab/Shift-Tab in pipe cells keep
  their selection, first-cell stop and last-cell append behavior. In HTML
  traverse without appending rows. At a nested edge resume in the enclosing
  content. Preserve code and list editing keys inside Markdown blocks.
- Hit test the innermost cell using current geometry, including padding,
  shared edges, wrapped links, images and checkboxes. Keep row and column
  controls on grid edges. Never duplicate them on continuation lines.

### Selection and commands

- Preserve text, Visual Block, whole-row gutter and cell selections as
  distinct operations. Expand a cell rectangle until it contains every
  intersected span in full. Preserve anchor, direction and active cell.
  Cover each origin once. A rectangle stays in one grid. Crossing into a
  nested grid from its parent includes the containing cell as a unit.
- Keep [pipe-table command behavior](tests/all/markdown_table_commands.rs).
  With Visual line meaning, `dd` on a soft line removes its text without
  adding a newline or deleting a neighbor. Follow the
  [deletion caret policy](docs/markdown-feature-contracts.md#line-deletion-caret-policy)
  as the remaining text reflows. Reject unsupported cross-cell line
  operations. Gutter selection covers a complete grid row. Deleting just
  the header row clears it when body rows remain. Deleting a selection
  of every cell removes the table and its hidden delimiter. Clearing the
  text of the sole cell in a one-cell table keeps the cell. Preserve
  whole-table selection when a drag reaches into a table from outside.
- Preserve [pipe exits](tests/all/markdown_table_exit.rs). `o` on the last
  grid row opens a paragraph after the table. Enter on an empty last
  **body** row removes that row and exits. Elsewhere these add cell lines.
  Shift-Enter adds a hard break where representable. Only Insert Down
  past the final displayed line of the last row at document end can open
  a temporary paragraph. Escape or Up before further changes restores the
  clean state. Keep list and quote ownership. Never trigger a pipe exit
  from an HTML grid or let a nested exit escape its parent cell.
- Backspace and Delete stop at cell edges and can remove an internal hard
  break. A soft wrap adds no character to delete, search, yank or copy.
  Reflow commands must not rewrite a table to match the viewport.

### Source edits

Use the existing [table transactions](src/core/document/markdown_table_edit.rs)
and [passive HTML editing](src/core/document/markdown_html_edit.rs). Check
capabilities consistently for commands, toolbar, mouse, IME, accessibility,
paste and replay. A protected grid cannot be bypassed by selecting from
outside it.

- In pipe cells protect literal pipes, boundary spaces and punctuation.
  Preserve outer pipes, ignored cells, inline spellings, delimiter alignment
  and container prefixes. Reject an unrepresentable code-span break.
- In HTML edit only uniquely mapped text and empty authored insertion
  points. Escape literal text for its context. Preserve entity spellings
  outside the patch, omitted tags, attributes, comments and hidden bytes.
  Check whitespace collapse and tag activation on both sides. Use `<br>`
  for representable inline breaks and literal endings in preformatted text.
  Never introduce a blank line that silently switches parsing mode.
- In Markdown regions keep the inner block's commands, typing context and
  syntax protections. Verify the resulting HTML ownership too. Disable
  structural HTML actions, writes across HTML cells and ambiguous edits
  involving holes, overlaps or relocated content. Offer source view for
  those edits.
- Apply minimal source patches in one transaction. Recheck both sides of
  the affected region, especially neighboring rows, container prefixes,
  reference uses and the HTML parser's open elements. Editing a distant
  definition or deleting a blank line can change cell contents or ownership.
  Reproject and verify the requested text, grid, styles, neighbors and
  other live views before publication. Reject unsupported edits atomically
  with a useful explanation. A failed edit leaves history, registers,
  selection, composition and scroll position intact.

## Clipboard, export and native access

- Keep quoted TSV, native rich text and the versioned private fragment.
  Keep spans and header roles in representations that support them.
  On rectangular copy emit spanning content at its origin and empty
  fields for covered slots and holes. Quote embedded tabs, hard breaks
  and quotes. Bound expanded output before allocating it, including empty
  fields for huge spans. Keep plain paste usable when private data is invalid.
- Preserve literal cell paste and [matrix paste](tests/all/markdown_table_audit_fixes.rs)
  in pipe tables, including growth from a caret, exact selected dimensions,
  size limits and undo. In an editable HTML cell paste ordinary text
  literally for its context. Reject a matrix targeting HTML cells before any
  deletion. Never flatten spans silently on rich transfer or convert syntax
  to make a paste fit.
- [HTML export](src/core/document/html_export.rs) currently forces
  `white-space:pre`, top alignment and a header first row. Export semantic
  groups, captions, roles, spans, alignment, nested blocks and explicit
  breaks. Allow normal content to wrap. Never serialize soft wraps, stale
  view dimensions or untrusted raw markup. Keep code whitespace intact.
- Expose one accessible cell per origin, with its extent, role, associated
  headers, value, selection, bounds and editability. Resolve valid `scope`
  and `headers` relationships within the same table. Test missing and
  duplicate IDs. Use the same snapshot for native controls, accessibility,
  caret and selection geometry on macOS and Windows.

## Acceptance checks

Extend the existing [layout](tests/all/markdown_table_layout.rs),
[coordinator](tests/all/markdown_table_coordinator.rs) and
[ABI](tests/all/markdown_table_ffi.rs) suites. Keep the no-wrap regression
in an explicitly unwrapped view. Add small fixtures for these interactions.

| Fixture | Required result |
| --- | --- |
| Same buffer, wide and narrow Preview views | Different wraps, identical logical text. Toggle one to source, edit, undo and return to the same anchors. |
| Short cell beside three soft lines, then a hard break | Down from the short cell changes rows immediately. Down in the long cell visits each line first. Test gutter drag, IME, Tab and Down at EOF independently. |
| A two-column span under two separate cells | Down from the right cell and back Up returns to the right cell. Reverse selection includes the entire span. |
| Width just below, at and above each threshold | Stable shared edges, no spurious scrollbar, no clipping. Repeat after zoom and deletion of the widest value. |
| Two bodies, early footer, `rowspan="0"` and ragged rows | No span leaks into another group. Hit test, reverse-select, copy and announce each origin once. |
| Overlapping spans, stray text and implied end tags | All text survives once. Reject ambiguous edits without touching adjacent editable cells. |
| Markdown list, code and nested grid in a quoted HTML cell | Edit across a blank-line boundary in source. Incremental projection matches reopening, including surrounding prose. |
| Very wide table, giant cell, deep nesting and extreme spans | Bounded work, memory and queues. Resize, scroll, cancel and edit during discovery. No stale geometry or repeated effects. |

For each editing stage apply the [Markdown contracts](docs/markdown-feature-contracts.md)
and [validation workflow](docs/development-workflow.md). Include exact
patches and undo/redo with BOMs, UTF-16, Latin-1, malformed bytes and mixed
endings. Compare incremental and fresh results and measure unrelated work.
Update [AGENTS.md](AGENTS.md), the gaps list, contracts and demo as each
capability lands. Keep unverified GitHub behavior labeled as such.
