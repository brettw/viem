# Table support in Markdown Preview

This proposal extends Viem's GFM pipe tables with **wrapping inside cells**
and **raw HTML tables**. Target the structure and wrapping of repository
Markdown on GitHub.com. A narrow view should wrap ordinary prose, keep
corresponding columns aligned and let the user reach every cell, including
one wider or taller than the viewport.

**Scrolling is a deliberate difference.** GitHub scrolls overflowing tables
individually. Viem keeps one horizontal scroll range for the whole view,
including nested tables. Prose keeps wrapping at the viewport width.

[AGENTS.md](AGENTS.md) describes today's product. Pipe tables already support
editing, explicit breaks and horizontal overflow. HTML blocks containing
tables currently display as literal source. The proposal adds support for
displaying spans, nested tables and effective width hints, creating tables
with or without headers, and merging and splitting cells. Source view
always edits the original Markdown, including all HTML.

## Scope and delivery order

| Stage | Outcome required before moving on |
| --- | --- |
| 1. Pipe tables | Test the observed grammar cases. Wrap headers and body cells in a wrapping view. Preserve editing, scrolling, accessibility and export in both modes. |
| 2. HTML grid | Render passive HTML with row groups, spans, inline content and effective presentation hints. Show caption text before the grid. Support navigation, selection, copy, accessibility and export. Protect the structure in Preview. |
| 3. Mixed content | Handle block content and nested tables, including Markdown between HTML blocks. Verify ownership across blank lines, containers and repairs. |
| 4. Editing | Edit unambiguously mapped HTML cell and caption text, including text in spanning cells. Support inline formatting in raw HTML and normal Markdown editing in Markdown regions. Start a Markdown region on first input in an empty cell. |
| 5. Table commands | Add the Header checkbox, Merge cells, Split horizontal and Split vertical. Offer the pipe-table row and column controls on HTML grids. Verify that the tables these commands produce remain editable after reopening. |

Until a stage can represent a construct, preserve the affected source
visibly and losslessly. Never show a partial table that drops content.
Read-only Preview content remains searchable, selectable and copyable.

**Outside this plan** are toggling the header role of existing rows,
a general format converter, width handles, a CSS engine and per-table
scrollbars. HTML grids get the same row and column controls as pipe
tables (see [row and column controls](#row-and-column-controls)), and
can be left the same way.

## Creating tables and choosing syntax

| Action | Source to write |
| --- | --- |
| Insert with **Header** checked | A GFM pipe table with one header, a delimiter and the requested body rows. |
| Insert with **Header** unchecked | An HTML `table` with a `tbody` of `tr` and `td` elements. No `thead`, `th` or placeholder row. |
| Edit a pipe table | Keep pipes while the result fits GFM. Merge always needs HTML. A split needs HTML if it introduces spans or a second header row. Removing the header converts any remaining rows to a headerless HTML table. |
| Edit an HTML table | Keep HTML, even after splitting the last span. Undo restores the exact prior source. |

[GFM §4.10](https://github.github.com/gfm/#example-198) requires a
header. An empty header is still a header. Wrapping, Preview changes,
opening and saving never choose a different syntax. The checkbox affects
only insertion. It has no effect on pasted or existing tables.

### Insert Table popup

- Put a native **Header** checkbox at the upper right beside the title,
  above the scrolling grid, in both the toolbar and menu pickers on
  [macOS](src/mac/Editor/Sources/EVTablePicker.swift) and
  [Windows](src/win/Shell/TablePicker.cs). Keep the current range of
  1–20 columns and 1–50 **body** rows. A 3 × 2 choice always inserts two
  body rows, plus one header row only when checked. Start the caret in the
  first cell of the first actual row.
- Keep the title and dimension preview. Use “Choose columns and body rows”
  and “3 columns, 2 body rows” with normal singular forms. Remove both
  “+ header” and “a header is added”. Expose the checkbox name and checked
  state separately to accessibility.
- Start checked on each app launch. Remember changes immediately, including
  after cancelling the popup. Share the value across documents, windows
  and picker entry points for the running app. Never save it to settings,
  session restoration, the clipboard or undo history.
- Toggling by click or Space keeps the picker open and preserves the
  highlighted dimensions. Tab and Shift-Tab move focus between controls.
  Preserve grid arrows, Enter to insert and Escape to cancel. Keep checkbox
  events out of grid tracking, including toolbar drags and menu mouse-up.
  Only acceptance sends the dimensions and header choice to the core.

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
- The observations below come from the [rendered demo at c0a3801d](https://github.com/brettw/viem/blob/c0a3801d60561c9645497b9b40facf3486f00196/docs/markdown_demo.md#table-compatibility-tests)
  on December 19, 2026. We inspected the resulting elements, computed styles
  and geometry in the Codex in-app browser at content widths of 239, 319,
  560, 875 and 1012 CSS pixels. These results describe the tested cases in
  one browser. Use the [local demo](docs/markdown_demo.md#table-compatibility-tests)
  to repeat comparisons and extract small offline regression fixtures.
- Compare structure, alignment, break opportunities and the transition to
  overflow. Exact pixels depend on native fonts, zoom and Viem styles.
  Preserve Viem's column-aligned headers, visible comments, passive links,
  local-only image policy, Unicode breaking rules and single view scroll
  range. A table uses the same inline features as surrounding content.
  Math, footnotes, mentions, emoji expansion and interactive disclosures
  need no table-specific work.

## Recognition and source ownership

### Pipe tables

Keep the shared block grammar and [lossless row data](src/core/document/markdown_tables.rs).
The [existing tests](tests/all/markdown_tables.rs) cover GFM 198–205.
Only change recognition for a demonstrated difference.

- The header and delimiter must have equal cell counts. Allow optional
  outer pipes, empty cells, one or more hyphens per delimiter cell and
  optional alignment colons. Dash count never sets width. Preserve the
  distinction between unspecified and explicit left alignment.
- The last line of a paragraph can become a header without a blank line.
  A single column with a trailing delimiter pipe works. A bare line of
  hyphens under ordinary text makes a Setext heading. A second apparent
  header and delimiter without a separating blank line become body rows.
- A header and delimiter need no body. A body line can lack pipes. A blank
  line or another block starter ends the table. In the demo an adjacent
  reference definition becomes a row and the link stays unresolved.
  With a blank line the definition resolves the link.
- Tables survive inside lists, nested quotes, alerts and details. Omitting
  the quote prefix on the delimiter leaves a quoted paragraph. Omitting
  it only on the body leaves a header-only table and outside prose.
- Pad short rows with **editable missing cells**. Typing materializes only
  the separators needed. Ignore surplus cells in Preview and retain their
  source. Adding a column must not accidentally reveal ignored text.
- Split before inline parsing. A backslash immediately before a pipe
  protects it, even inside code, links and HTML attributes. Remove one
  protecting backslash before interpreting inlines, as in the
  [cmark-gfm scanner](https://github.com/github/cmark-gfm/blob/master/extensions/ext_scanners.re)
  and [row parser](https://github.com/github/cmark-gfm/blob/master/extensions/table.c).
  With one, two or three backslashes before a pipe, GitHub displays zero,
  zero or one backslash in prose and zero, one or two in code. A terminal
  backslash touching a separator consumes it. Space padding or `&#92;`
  keeps the separator. An unescaped pipe splits even inside backticks.
- Trim cell-edge padding before inline processing. Preserve meaningful
  spaces, including nonbreaking spaces. A cell accepts inline Markdown.
  A real `<br>` adds a hard break. A literal or escaped tag, trailing spaces
  and a soft wrap do not. Block Markdown cannot start in a pipe cell.
  A one-line raw HTML table **does** render inside a pipe cell. Preserve
  the outer row and following cells. Use the same nested HTML handling
  as in an HTML cell.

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
   GitHub moved that code before the table and kept the surrounding rows
   in one grid. At two spaces all three rows stayed in the grid.
3. Use the existing [HTML tree builder](src/core/document/html5_tree.rs)
   for [HTML tree construction](https://html.spec.whatwg.org/multipage/parsing.html#tree-construction).
   Feed raw HTML and the intervening Markdown structure in order, retaining
   the origin of each. Never feed decoded literal text back as markup.
   A blank line can end a Markdown HTML block while a cell stays open.
   In the demo a single newline left asterisks literal. A blank line
   enabled emphasis, paragraphs, a list, a quote, fenced code and a nested
   pipe table in the cell. Nested HTML tables also survived.
   Preserve normal document-wide references and enclosing list, quote,
   alert and details context. A cell fragment cannot start front matter.
4. Handle case, multiline tags, quoted and unquoted values, duplicates,
   omitted end tags, implied rows and bodies, stray tags and unclosed
   tables. Misplaced content may move before the table (foster parenting).
   Keep it visible once. GitHub inserted the missing row around bare cells
   and closed the first malformed table at the next table start. Following
   prose stayed outside both.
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
  In the repeated-groups demo the first footer moved to the end. Additional
  heads and feet stayed among the ordinary groups (display order 1, 3, 4,
  5, 6, 2). Do not sort all groups by tag.
- Keep actual source contributions, including tags, attributes, whitespace,
  entities and container prefixes. Mark implied structure separately.
  An implied `tbody` does not prevent editing an authored cell. When row
  and cell starts are explicit, their optional end tags may stay omitted.
  Keep an implied row or a recovered unclosed table read-only. Recover an
  unclosed grid within its raw HTML block once at least one cell has a
  known end. Until then keep the unfinished fragment editable as source. A missing
  tag supplies no writable bytes. Never infer a source interval from the
  first and last displayed characters.
- Follow the [HTML table model](https://html.spec.whatwg.org/multipage/tables.html#table-model).
  Start at the next uncovered slot. Parse spans using HTML integer rules.
  Missing or invalid spans default to one. Clamp `colspan` to 1–1000 and
  `rowspan` to at most 65534. Zero row span grows to the group's end.
  For display, an oversized positive span stopped at the last actual row
  in the group. No extra visible rows appeared. Zero, negative and invalid
  column spans each occupied one column.
- Resolve covered slots to their origin. A ragged HTML row may leave a
  **hole** with no authored cell, text or caret. Extra HTML cells
  widen the grid. A later colspan can intersect an earlier rowspan even
  when its start slot is free. GitHub drew overlapping rectangles with
  both texts visible. Treat this as a model error. Preserve both contents,
  clip the later span at the first occupied slot for display and keep
  that grid read-only.
  No browser-specific overlap painting is required.
- Use sparse intervals and checked arithmetic. Bound nesting, implied
  cells, span work, text, geometry and retained state. A tiny input with
  a huge span must never allocate a dense rectangle.
- Flat logical text follows **display order**: caption, then each origin
  once in row-major reading order, with nested content inside its cell.
  Search, `n`/`N`, word and sentence motions, yanks and accessibility
  reading use that order, so a footer that precedes a body in source is
  still found last. Every cell boundary is a hard-line boundary for `^`,
  `$` and line text objects. No match, motion or text object crosses a
  cell boundary as if the cells were adjacent prose.

## Presentation and wrapping

### Fixed rules and hints

Use the existing **Table** container, **Table cell** and **Table header**
styles, including inheritance and user overrides. The cell's role chooses
between them: every `th`, including a row label in a body, uses Table
header, and every `td`, including one in a head or the first row of a
headerless table, uses Table cell. Position never makes a cell a header. Preserve container
insets, perimeter, padding and collapsed edges. Count a shared edge once.
On GitHub, cells used 6 px vertical and 13 px horizontal padding with
collapsed 1 px borders. Text was 16 px on a 24 px line, with tabular
figures and weights of 600 for headers and 400 for data. Even rows were
shaded, restarting in each group; Viem deliberately doesn't shade rows.
Tables had a 16 px bottom margin and the last paragraph in a data
cell had none. These are reference values for Viem's existing styles.

| Case | Observed on GitHub |
| --- | --- |
| Default alignment | Both syntaxes centered headers, aligned data to the start and vertically centered both. Explicit left, center and right applied to headers and data, including padded pipe cells. |
| Cell, row and group | Cell `align` and `valign` overrode row values, which overrode group values. Top, middle, bottom, baseline and justified text all survived as computed styles. |
| Table placement | `align="center"` centered the table. Left and right floated it, so following prose could sit alongside it. |
| Direction | Table `dir="rtl"` reversed column positions. Arabic content alone did not. Cell `dir="ltr"` and `dir="auto"` changed text direction independently. |
| Caption | GitHub removed `caption` and displayed its text at the start edge above the grid. The long caption left a 147 px grid. A caption-only table displayed just the text. |
| Cell width | Pixel and percentage widths affected layout. The larger of 120 and 240 px in one column won when space allowed. The 240 px column shrank to 201 px in a 239 px area. Zero and invalid widths matched the control. |
| Height | An 80 px height on either the cell or the row raised the first row from 37 to 80 px. |
| No wrapping | Both `nowrap` and `nowrap="false"` prevented soft wrapping. The authored break remained. |
| Retained with no size change | Table `width="480"` and `width="100%"` left the control at 114 px. `cellpadding="30"` and `cellspacing="20"` left padding and spacing unchanged. `frame="void"` and `rules="none"` left the cell grid intact. |
| Removed | `border="8"`, authored `style`, `class`, `bgcolor`, `col`, `colgroup` and `wbr` disappeared. Keep their source without implementing layout for them. |

**Viem keeps tables in normal block flow.** Ignore `align="left"` and
`align="right"` on the table itself. Following prose starts below the
grid. Keep table centering and ordinary left, center and right text
alignment. Treat `align="justify"` on a cell, row or row group as absent,
so inherited or default alignment applies. Preserve all attributes in source.

**Headers follow the column's text alignment in Viem.** The GitHub
centering in the observations above is a deliberate difference.

- Apply the pipe delimiter's alignment to every line of header and body
  text, including wrapped lines. Unspecified columns use start alignment.
  Keep the header's distinct typography. Centering the table in the view
  has no effect on alignment inside it.
- For HTML, honor explicit cell, row and group alignment in that order.
  Use start alignment for unaligned data. An unaligned column header
  follows the common alignment of the data cells below it. If they
  disagree, there are no data cells, or a span covers differently aligned
  columns, use start. A `th` used as a row label follows ordinary cell
  rules. Never infer center from `th` or `thead` alone.
- Recompute affected headers when data alignment changes. Keep per-column
  alignment counts so an edit never rescans a column. Keep inferred
  alignment out of the source. Promotion carries authored pipe alignment
  to header and data cells alike. Splitting an unaligned spanning header
  lets each new header follow its own column.

Preserve caption provenance for editing and semantic export. Lay its
visible text out separately from the grid. No dedicated caption style
or column sizing rule is needed.

GitHub kept `summary`, `scope`, `abbr`, `headers`, `title` and `lang`.
It prefixed IDs with `user-content-` but left the references in `headers`
unchanged. Resolve associations against the original IDs in Viem.

### Measured widths

Values below are rounded CSS pixels for the [width examples](docs/markdown_demo.md#width-and-wrapping).
The first four rows give column widths. The shared grid leaves one pixel
for the two outer half borders.

| Example | 319 px available | 560 px available | 875 px available |
| --- | ---: | ---: | ---: |
| Short label and prose, pipe and HTML | 69 / 249 | 69 / 490 | 69 / 805 |
| Prose with twice as much text on the right | 135 / 183 | 214 / 345 | 317 / 557 |
| Same with a long unbroken value on the left | 232 / 90 (overflow) | 302 / 257 | 396 / 478 |
| Equal prose with first cell at 25% | 86 / 232 | 140 / 419 | 219 / 656 |
| Natural image, 1306 px wide | 207 | 442 | 749 |

The fixed label kept its width. The two long columns shared extra space
without a fixed ratio. A 25% hint gave way to the first cell's minimum.
On the tiny A/B table, 75% on one or both cells left the table at 76 px.
At 1012 px available, equal prose with a 25% hint occupied 929 px total.
Resolve percentages against the table's own space. These measurements
guide the algorithm below without prescribing exact native glyph widths.

### Layout contract

Use one automatic layout algorithm for both syntaxes. Pipe tables supply
the simplest inputs. Separate these responsibilities in the core.

- [HTML grid formation](https://html.spec.whatwg.org/multipage/tables.html#forming-a-table)
  assigns slots, origins and spans after tree construction. Keep logical
  coverage separate from visible rows and physical column positions.
  Apply [HTML presentation hints](https://html.spec.whatwg.org/multipage/rendering.html#tables-2)
  only where effective in the GitHub profile above.
- [CSS 2.2 chapter 17](https://www.w3.org/TR/CSS22/tables.html) describes
  anonymous table boxes, group ordering, layers, vertical alignment and
  collapsed borders. GitHub's block wrapper caps the width of the inner
  grid's containing block. The grid itself can overflow that block.
  Model these two widths directly. No fixed layout or general CSS cascade
  is needed.
- [CSS 2.2 §17.5.2.2](https://www.w3.org/TR/CSS22/tables.html#auto-table-layout)
  permits different automatic sizing algorithms. Use the
  [CSS Tables Level 3 draft, §§3.7–3.11](https://drafts.csswg.org/css-tables-3/#width-distribution)
  for the sizing steps below. The draft flags unresolved span behavior.
  Where algorithms diverge, reproduce the deployed GitHub cases, record
  the browser and add a reduced geometry test before changing the rule.

#### Column widths

1. Resolve shared borders before measuring. Include padding and half of
   each winning collapsed edge in the cell's measures. Reserve the outer
   halves once at the perimeter. Viem can keep one owner for painting and
   hit testing each edge. A span has no internal edges. Use the same
   accumulated boundaries for layout, drawing and hit testing, rounding
   only once per boundary at the target scale.
2. Measure from children to parents. For each cell find the widest
   unbreakable segment and the widest line with only forced breaks. Use
   actual shaped runs, block insets, objects and nested grid contributions
   as described below. With wrapping off or effective `nowrap`, both
   measures use forced breaks only. Keep an empty cell's box. Exclude
   caption text from column sizing.
3. Start with single-column cells across **all** rows. Take the maximum
   minimum and preferred contributions per column. A valid pixel width
   supplies a preference bounded below by the content minimum. Competing
   pixel hints use the largest. Accept positive integer pixel sizes with
   or without `px` and fractional percentage widths such as `12.5%`.
   Record the largest percentage separately.
   Classify columns with percentage first, then pixel, then automatic.
4. Process colspans in increasing span length. Within a length, compute
   each cell's deficits against the same previous measures, then take
   per-column maxima. Distribute only the missing minimum and preferred
   widths across the covered columns, keeping preferred ≥ minimum. For a
   spanning percentage, subtract existing shares and apportion the positive
   remainder among columns without a percentage by nonspanning preferred
   width, equally if all weights are zero. Cap cumulative shares at 100%
   in logical column order, starting on the right for RTL.
5. Allocate from parents to children. Let `A` be the view's text width
   after enclosing insets and perimeter, or the parent cell's inner width.
   Never use the scroll extent. For column minimum and preferred sums
   `L` and `H`, use assignable width `W = clamp(A, L, H)` when wrapping
   and `W = H` otherwise. Below `L` the grid overflows. Percentages refer
   to `W`, so a small grid can stay narrow in a wide view.
6. Form four successive width assignments. Start at all minima, raise
   percentage columns to `max(minimum, share × W)`, then raise pixel
   columns to preferred, then automatic columns to preferred. Retain
   earlier assignments at each step. Take an exact sum match or interpolate
   each column between the two distinct sums bracketing `W`, using the
   same fraction of the interval for every column. For plain pipe tables
   this gives each column the fraction `(W − L) / (H − L)` of its own
   available growth. If `L = H`, use the minima.
7. For excess above the final assignment or a span deficit, prefer
   automatic columns with originating cells, weighted by preferred width.
   If all their weights are zero, share equally. When no such columns
   exist, try positive pixel preferences, then percentage shares,
   then equal shares among columns with origins, finally all covered
   columns. Never lose width when all cells span or a weight sum is zero.

#### Row heights and placement

- Wrap independently at the allocated inner widths. Measure each cell's
  block stack including padding and edges. Row and cell height hints are
  minima. A spanning cell constrains the combined height of its rows.
- Resolve baseline alignment first. Use the first in-flow line or nested
  table row's baseline, falling back to the bottom content edge. Align
  cells starting in a row to the largest baseline offset. Allow for the
  largest distance below it among nonspanning baseline cells. Compare
  that combined height with the other nonspanning heights and row minimum.
- Resolve row spans within each group. Include baseline offsets and count
  growth shared by several spans toward every affected constraint. For
  example, two 90-high cells spanning rows 1–2 and 2–3 in different
  columns need only the shared row to grow from 20 to 70. Distributing
  each deficit independently makes the table too tall.
- For an isolated span, grow automatic rows before rows with an explicit
  height. Distribute the deficit in proportion to eligible row heights,
  equally if all are zero. The symmetric six-line demo grew both rows to
  78.5 px. Test more complex combinations against the browser before
  generalizing the shared-row rule.
- Place top, middle and bottom content in the completed rectangle. Retain
  a usable caret in empty authored cells. Paint group, row and cell
  backgrounds in that order, then shared edges once across clips and wraps.
  Reversing physical columns for RTL preserves logical cell ownership.

### Breaks, images and overflow

- Use Viem's UAX #14 opportunities and native shaping, preserving graphemes,
  bidi context and ligatures. A style boundary creates no break. On GitHub,
  CJK and Thai wrapped. Ordinary and zero-width spaces allowed breaks.
  Nonbreaking spaces and the sample with stripped `<wbr>` overflowed.
- Both URL forms wrapped at 875 px but needed 751 px of grid width at
  319 px. The hyphenated example broke into three lines and still needed
  424 px. The uninterrupted word needed 1118 px. Wide columns of multiple
  words could wrap even when the table as a whole overflowed.
- Collapse ordinary HTML whitespace. Inline code used `break-spaces`.
  Spaced code wrapped at 319 px. The identifier without spaces needed
  904 px. A `pre` kept its line and widened the outer grid to 1548 px.
- A leading `<br>` added a line. Two between words left a blank line.
  At the end, one gave the same height as the control and two added one
  line. A break alone occupied one line. Preserve each authored break and
  an editable caret after it, even when the browser paints no extra line.
  The extra line after a single trailing break is a deliberate height
  difference from GitHub.
- Fit images proportionally to the final cell. The natural image shrank
  before overflow. Two 120 px images stacked at 319 px. Even a single
  120 px image shrank to 111 px at 239 px. Keep intrinsic size distinct
  from fitted size and handle placeholders and changed resources.
- In the nested prose example the inner table stayed at its preferred
  width of 1199 px. The outer grid needed 1295 px even at 319 px available.
  The directly embedded prose wrapped at that width. The nested unbroken
  word also overflowed the outer table. GitHub gives every table
  `width: max-content`, so a nested table contributes its preferred width
  as both the parent cell's minimum and preferred measure and never wraps
  its own cells. Match that: allocate a nested table its preferred width
  and let the parent overflow instead.
- Overflow extends the **view's** horizontal range. Keep surrounding prose
  wrapped to the viewport. Reveal the caret minimally, including on return
  to prose. Shrink the range when the widest content disappears or the
  view widens. Nested tables and preformatted blocks share this behavior.

### Bounded layout

Extend [table layout](src/core/layout/engine/tables.rs) and its
[progressive measurement](src/core/layout/engine/tables/progress.rs). Separate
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
  A physical line motion inside an HTML grid lands on the first caret stop
  at or after the target line's start, skipping lines of only hidden
  tags, and keeps desired x within the cell it reaches. A physical
  linewise operator inside an HTML grid affects only the cell text on
  those lines; it never deletes tags, and it is rejected where that text
  spans cells, as cross-cell line operations are in pipe tables.
  Explicit source ranges for Ex yank and delete can include whole tables
  and surrounding lines in either line mode. Check every table touched.
  A partial range must resolve to text in one cell. A tags-only line
  inside the grid supplies no such text.
- Left/Right follow existing caret and bidi rules. Cell traversal visits
  each origin once in reading order. Tab/Shift-Tab in pipe cells keep
  their selection, first-cell stop and last-cell append behavior, and
  HTML cells behave the same way. Tab from the last footer cell appends
  to the final body and moves to its new row. Create a body before the
  footer if needed. Explicit row insertion stays in the targeted group.
  At a nested edge resume in the enclosing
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
- A Shift-click or Shift-extended keyboard selection from one cell into
  another of the same grid becomes the rectangle of those cells and keeps
  its Visual, Select or native policy. Shift+Arrow then moves the active
  cell, stepping past whole spans; Shift+Home and Shift+End reach the
  row's edges; the table's edge leaves the rectangle unchanged. With Vim
  selection behavior, `c` and `s` clear the cells as `d` does and insert
  in the first. `r`, `~`, `u`, `U`, `g~`, `gu`, `gU` and `g?` edit the
  text of every selected origin in one transaction, keeping cell lines.
  Markdown cannot indent table content, so `<` and `>` end the selection
  without an edit, as unavailable Preview shifts do.
- Keep [pipe-table command behavior](tests/all/markdown_table_commands.rs).
  With Visual line meaning, `dd` on a soft line removes its text without
  adding a newline or deleting a neighbor. Follow the
  [deletion caret policy](docs/markdown-feature-contracts.md#line-deletion-caret-policy)
  as the remaining text reflows. Reject unsupported cross-cell line
  operations. Gutter selection covers a complete grid row. Delete row
  removes a header row just like a body row, alone or as part of a group.
  Clearing cell contents keeps the row and its role. Deleting a selection
  of every cell removes the table and its hidden delimiter. Clearing the
  text of the sole cell in a one-cell table keeps the cell. Preserve
  whole-table selection when a drag reaches into a table from outside.
- Preserve [table exits](tests/all/markdown_table_exit.rs) and apply them
  to HTML grids too. `o` adds a cell line on every row, including the
  last. Enter on an empty last
  **body** row removes that row and exits. Elsewhere Enter adds cell lines.
  Shift-Enter adds a hard break where representable. Down, or `j` in
  Normal, past the final displayed line of the last row at document end
  opens a temporary paragraph; a counted `j` stops there when it runs out
  of rows. Leaving it before further changes restores the clean state:
  Escape or Up in Insert, any motion away in Normal. Keep list and quote ownership. Leaving an HTML grid writes
  the paragraph after its closing tag, with the blank line that resumes
  Markdown. Pass trailing `</div>` and `</p>` wrappers but stay inside
  `<details>`. Keep complete same-line HTML comments visible and open
  the paragraph after them. Never skip unrelated content to find a closing tag.
  A nested exit opens a paragraph after the nested table inside
  its parent cell and never escapes that cell.
- In a raw HTML cell, Enter, Shift-Enter, `o` and `O` add a line within
  the cell, written as `<br>` (or a literal ending in preformatted text),
  just as they add cell lines in pipe cells. In a Markdown region they
  follow that region's block rules and stay inside the cell. Linewise
  puts open lines the same way. `J` joins only lines of one cell.
- Backspace and Delete stop at cell edges and can remove an internal hard
  break. A soft wrap adds no character to delete, search, yank or copy.
  Reflow commands must not rewrite a table to match the viewport.

### Cell context menu

Follow the [Google Docs selection and right-click interaction](https://support.google.com/docs/answer/1696711?hl=en&co=GENIE.Platform%3DDesktop)
and its [rectangular merge and leading cell rules](https://developers.google.com/workspace/docs/api/reference/rest/v1/documents/request#mergetablecellsrequest).
Viem offers two direct splits. Each adds one cell without a dialog.

| Current target | Commands to show |
| --- | --- |
| A mergeable selection of two or more distinct cells, right-click inside it | **Merge cells** |
| One selected cell, right-click inside it | **Split horizontal**, **Split vertical** |
| No selection, right-click on cell content | The two splits for the clicked cell, even if the caret is elsewhere. Include the insertion area of an empty cell. |
| Several cells that cannot merge, a text selection, a click outside the selection or a non-cell target | None of these commands. Never reduce a multiple selection to one cell to offer a split. |

Count cell origins, so a selected 2 × 2 span is **one** cell. Resolve
covered slots to their owner. Preserve ordinary rectangular selections on
right-click as well as full rows and columns. A header control, gutter,
caption or hole supplies no cell content. Keep nested targets in their
own grid. Keyboard context menus use the selection or caret cell.
Use the same rules for keyboard cell selections and native
accessibility actions. Dismissing the menu leaves selection and caret intact.

#### Merge cells

1. Require the selected cells to tile one rectangle in one editable row
   group. Use the displayed selection after expansion over whole spans.
   Include existing spans once. Reject holes, overlaps, partial spans,
   mixed header/data roles and crossings between head, bodies or foot.
   Do not silently widen the selection when the command runs.
2. Keep the first cell in logical reading order (top left in LTR, top
   right in RTL), its role and authored alignment. Set its column and row spans to
   the rectangle's dimensions. Remove the other selected cell elements.
   Keep every row, including a row now wholly covered from above. Leave
   cells outside the rectangle in their original grid positions.
3. Visit origins row by row from the logical start, independently of drag
   direction. Give each nonempty cell's inline content its own paragraph.
   Separate promoted pipe content and existing Markdown paragraphs with
   blank lines. Wrap bare raw HTML inline content in `<p>`. Keep existing
   blocks in sequence without wrapping them again. Preserve formatting,
   links, images, explicit breaks, nested tables and authored empty
   paragraphs. Skip truly empty cells. An all-empty merge leaves one
   editable empty cell. Verify that Markdown and raw HTML retain their
   respective parsing contexts across every join. Never substitute spaces,
   soft wraps or `<br>` for paragraph boundaries.
4. Select the merged cell. A subsequent split keeps the combined content
   together. Undo is the way to recover the original distribution.

#### Split horizontal and Split vertical

Name each command for the divider it draws. **Split horizontal** creates
top and bottom cells. **Split vertical** creates side-by-side cells.
Both work on ordinary cells and spans. Keep all content and the caret
in the top or logical first part, with an empty editable second part.
Both retain the original role and authored alignment. Keep the perpendicular span.
Do not duplicate IDs, content or header associations by cloning raw tags.

- If the target already covers multiple rows or columns along the split
  axis, reuse an interior boundary nearest the middle. Give an odd extra
  row or column to the first part. A 2 × 2 span splits into two rectangles,
  never four cells. Actual pixel sizes follow automatic layout.
- Otherwise subdivide that one grid row or column. For a horizontal split,
  add a row immediately below in the same group. Extend the rowspan of
  every other cell covering the old row once, including cells starting
  above it. For a vertical split, add a column immediately after the old
  logical column and extend every other cell covering it once across
  **all** groups, including headers. Shift later positions as needed.
  Only the target gains a visible divider. Never add blank neighbor cells.
- Resolve `rowspan="0"` against the group before the change. Keep its
  spelling when its new coverage is still correct. Explicitly bound the
  first part when dividing such a span. Verify group ends, holes and
  clamped spans after any new row or column. Reject an axis that cannot
  be represented within the HTML span limits.

#### Row and column controls

HTML grids use the same row and column popup as pipe tables, with the same
availability rules from the core: insert a row above or below, insert a
column before or after, delete rows and columns, and set column alignment.

- A new row goes in the target's row group and has one empty cell per
  column it doesn't inherit from a span. Every cell spanning across the
  insertion point grows its `rowspan` once instead of gaining a cell. A new
  column likewise adds one cell per row in **all** groups, growing the
  `colspan` of each cell that spans across it. New cells copy the role
  of their row's neighbors (`th` in a head) but not IDs or `headers`.
- Deleting a row or column removes the cells that originate only in it and
  shrinks spans that cross it. A spanning cell that originates in a deleted
  row or column moves its origin to the next surviving slot, keeping its
  content. Deleting the last row or column removes the table, as for pipes.
  When deleting rows, remove references to their deleted header cells
  from explicit `headers` lists. Keep an emptied list explicit to avoid
  inferring new associations. Preserve authored row group tags.
- Column alignment writes `align` on each single-column origin in the
  column. Default removes its explicit alignment and restores inheritance.
  Preserve row and group values and multi-column cells. Splitting and
  inserting cells copy only alignment authored on the cell itself.
- Keep compact rows compact. For a standalone row preserve the indentation
  and container prefix on insertion and remove the complete line on
  deletion, including when Enter removes the final empty row.
- Pasting a grid of cells into an HTML grid stays rejected; only the
  controls and Tab grow the table.

### Writing structural changes

- Only promote a pipe table when the requested operation needs HTML.
  For example, horizontally splitting a body cell in a one-column pipe
  table only requires another body row. For promotion, rewrite just the
  affected table and any necessary block separators in the same transaction
  as the command. Use a `thead` with `th` cells only when headers remain.
  Put surviving data in a `tbody` with `td` cells. Never turn a data row
  into a replacement header.
  Preserve column alignment on the corresponding cells. Use the existing
  insertion rules for quote and list prefixes, surrounding prose and EOF.
- Write **every nonempty promoted cell** as a Markdown region, including
  headers, plain text and cells outside the selection. Leave a blank line
  after the opening cell tag and before the closing tag. Keep the content
  at the enclosing container's indentation. Keep empty cells compact as
  `<th></th>` or `<td></td>`. See the [merged example](docs/markdown_demo.md#headerless-tables-and-cell-edits).
- Start from the original inline Markdown. Preserve reference uses and
  their live definitions, autolinks, math, footnotes and inline formatting.
  Never flatten to rendered text or use clipboard export. Repair only
  syntax whose meaning changes outside a pipe row. For example, protect
  a leading `# Title` as `\# Title` to keep a paragraph, and remove the
  table escape from `a\|b` inside a code span so the code still reads `a|b`.
  Reparse the whole affected table in context and verify the grid and
  every cell's content, formatting and references. Reject the transaction
  if ignored surplus cells or other retained data would be lost.
- In HTML patch only affected tags, contents and row boundaries. Preserve
  unrelated bytes. Preserve unique IDs and valid `headers` links, updating
  affected associations when unambiguous. Reject edits that would orphan
  references or discard unknown attributes or hidden content. Check the
  result after parsing, including offscreen neighbors and nested grids.
- Extend the [table ABI](include/viem_core.h) with the insertion choice,
  three actions and per-action availability from the core. Both
  [macOS](src/mac/Editor/Sources/EVTableInteraction.swift) and
  [Windows](src/win/Editor/TableInteraction.cs) need to target arbitrary
  selected rectangles. Keep existing row, column and alignment actions'
  targeting unchanged, and offer them on HTML grids. Revalidate view, revision, selection, table and
  target at invocation. A stale menu must never edit a different cell.
  Use one verified model transaction and undo unit per accepted command.

### Formatting and first input in HTML cells

Use the source context at the edit, including in a cell that mixes raw
HTML and Markdown. Editing existing raw HTML keeps it HTML. Existing
Markdown regions use the normal Markdown commands and spellings.

| Inline action in raw HTML prose | New source |
| --- | --- |
| Bold, italic | `<strong>text</strong>`, `<em>text</em>` |
| Inline code, strikethrough | `<code>text</code>`, `<del>text</del>` |
| Link | `<a href="destination">label</a>` |
| Hard break | `<br>` |

- Use the same spellings for explicit commands and enabled inline
  autoformatting. Typing `**hello**` in raw HTML prose writes
  `<strong>hello</strong>` in the same undo unit. Opening a file containing
  `<td>**hello**</td>` still shows the literal asterisks. Preserve existing
  alternatives such as `<b>` and `<i>` when editing their contents.
- Escape text and attribute values in their own contexts. Keep link safety
  checks. Smart quotes apply to prose only, never to tags, attributes,
  code or preformatted text. Respect literal-next and protected contexts.
  Disable paragraph styles and block autoformatting in raw HTML.
- On the first committed content in a truly empty `td` or `th`, create
  the same Markdown region used for promotion, even in an imported table.
  Include the blank lines and container prefixes in that edit's undo unit.
  Preserve attributes and neighboring markup. Apply pending formatting
  using Markdown syntax. Focus, pending styles and uncommitted IME text
  leave the source untouched. Table exits still take precedence.
- Decide from the source on every open. No private flag is needed. An
  authored empty paragraph, inline wrapper, comment or hidden content
  already has a context. Preserve it even when the cell looks empty.

### Source edits

Use the existing [table transactions](src/core/document/transaction/markdown_table_edit.rs)
and [passive HTML editing](src/core/document/transaction/markdown_html_edit.rs). Check
capabilities consistently for commands, toolbar, mouse, IME, accessibility,
paste and replay. A protected grid cannot be bypassed by selecting from
outside it.

- In pipe cells protect literal pipes, boundary spaces and punctuation.
  Preserve outer pipes, ignored cells, inline spellings, delimiter alignment
  and container prefixes. Reject an unrepresentable code-span break.
- In HTML edit only uniquely mapped text and empty authored insertion
  points. Escape literal text for its context. Preserve entity spellings
  outside the patch, omitted tags, attributes, comments and hidden bytes.
  Check whitespace collapse and tag activation on both sides. In raw HTML
  use `<br>` for inline breaks and literal endings in preformatted text.
  Write ordinary interword spaces and backslashes literally. Protect
  typed spaces at line edges and in repeated runs with `&#32;` so they
  remain editable. Return a single space to literal spelling when typing
  continues. GitHub may collapse those references. Never substitute a
  nonbreaking space, which would also change wrapping.
  Never introduce a blank line that silently switches parsing mode.
- In Markdown regions keep the inner block's commands, typing context and
  syntax protections. Verify the resulting HTML ownership too. Reserve
  structural changes for the explicit commands above. Reject ordinary text
  writes across HTML cells and ambiguous edits involving holes, overlaps
  or relocated content. Offer source view for those edits.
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
  fields for huge spans. A nested table's text becomes one quoted field of
  its containing cell, rows separated by hard breaks and cells by tabs.
  Keep plain paste usable when private data is invalid.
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

### Reference geometry

Open [the standalone browser checks](scripts/fixtures/table-layout.html)
locally with JavaScript enabled. The file needs no server or network.
It reproduces the GitHub wrapper with fixed-size inline boxes so a font
change cannot move a line break. The expected values below are CSS pixels
checked in the Codex in-app browser. Only the last case adds padding and
borders. The browser's scroll width measures overflow for Viem's whole view.

| Inputs | Expected geometry |
| --- | --- |
| Two cells with boxes of widths (40, 20) and (60, 60, 20), each 20 high. Resize through 99, 100, 150, 200, 201, 100. | Columns (40, 60), (40, 60), (50, 100), (60, 140), (60, 140), (40, 60). Row heights 60, 60, 40, 20, 20, 60. Only 99 overflows. |
| Four 20-wide boxes per cell. First requests 120 at width 100, then 50% against 80 at width 120. | (80, 20), then (60, 60). |
| Same boxes. First requests 25% at width 60, then both request 75% at width 120. | (20, 40), then (90, 30). |
| Table width 100% around the first example at 240. Two lines separated by a break in a cell with `nowrap="false"`. | Grid stays 200 wide. The separate break case stays two lines high. |
| A 120-wide box spans columns of 20 and 40, then two of 20 with the first requesting 40. | Both produce (40, 80) even with only 100 available. |
| A 90-high box spans rows of 20 and 40. A zero rowspan in a separate two-body example. | Heights (30, 60). Zero span covers both rows in the first body and frees the first column in the next. |
| A 90-high box spans an explicit 40 and an automatic 20. Two 90-high boxes span rows 1–2 and 2–3 of three 20-high rows. | Heights (40, 50) in the first case and (20, 70, 20) in the second. |
| Baselines at 30 and 10 with another 20 below the second. RTL cells of widths 20 and 40. | Baselines coincide in a 50-high row. RTL left edges are 40 and 0. |
| Two rows of 20-high boxes, columns 20 and 40, GitHub padding and borders. | Column widths 47 and 67, row heights 33 and 33, outside dimensions 115 × 67. |

The page checks browser behavior independently. Before completing stage 1,
port the automatic widths, resize sequence and wrapping results to ordinary
Rust layout tests with controlled metrics. The existing
[box tests](tests/all/markdown_table_boxes.rs) already check the total
collapsed grid size at two scales. Before completing stage 2, run the same
width cases through HTML and add the hint, span, baseline and RTL cases.
Assert boundaries, line counts and overflow as well as total size. Compare
resized and fresh layouts. Keep browsers out of the editor and test suite.

Use the Web Platform Tests for additional small cases covering
[width distribution](https://github.com/web-platform-tests/wpt/tree/master/css/css-tables/width-distribution),
[colspans](https://github.com/web-platform-tests/wpt/blob/master/css/css-tables/colspan-001.html)
and [changing cell heights](https://github.com/web-platform-tests/wpt/blob/master/css/css-tables/dynamic-table-cell-height.html).
Select only cases expressible by the supported inputs. Check real text
and nested content against the GitHub demo alongside the numeric tests.

### Authoring checks

Use the [before and after examples](docs/markdown_demo.md#headerless-tables-and-cell-edits)
as source fixtures. Test the commands through the core, ABI and both native
frontends. Compare the resulting grid, content and command availability
after reopening, undo and redo. Include these cases before shipping stage 5.

| Fixture | Required result |
| --- | --- |
| [Picker on macOS](src/mac/Editor/Tests/EVTablePickerTests.swift) and [Windows](src/win/Diagnostics/TablePickerTests.cs) | Toggle with pointer and keyboard, cancel, reopen via the other entry point and another window. Only a new app run resets Header to checked. No accidental insertion or lost dimensions. |
| Insert 1 × 1 and 20 × 50 with both settings, also inside a quote or list | Correct syntax, body count, first caret, header roles and accessible names. Headerless row zero supports ordinary data editing. Export never invents a header. |
| [Header alignment](docs/markdown_demo.md#alignment) | Verify text start, center or end against the cell content box on every line, including after promotion, resize, merging and splitting. Cover default, explicit, uniform and conflicting data alignments. |
| Reverse 2 × 2 merge with an empty cell, styled text, a hard break and a link | Same paragraph order as forward selection. No blank separator for the empty cell. Preserve the hard break inside its paragraph and the live link. Repeat in RTL and with an existing span. |
| Select a span, two origins, a whole row, a hole or cells across a group boundary | Show exactly the applicable menu items. Test pointer inside and outside, keyboard invocation, dismissal and a selection or revision change while open. |
| Split an ordinary body cell on either axis, then split its spanning neighbor on the same axis | First split adds one grid line. Second reuses it. One new cell per action, unchanged neighbor contents and a usable caret in each empty cell. Repeat with a header, odd spans, zero rowspan and RTL. |
| Row and column controls and exits on an HTML grid with spans, two bodies and a head | Inserted and deleted lines grow or shrink crossing spans once and leave other cells' bytes untouched. Tab appends a row. Enter on an empty last row and Down at EOF leave the table as in a pipe table, including inside a quote, list or parent cell. |
| Merge then split a pipe table next to prose, with a source view open | Promotion and merge undo together. Split retains HTML and combined content. Verify anchors, exact original bytes, register stability and no mutation on failed conversion. |
| Promote a table with a reference link, an escaped pipe in code, literal `# Title` and an empty header | Reopen and check inline semantics in selected and untouched cells. Changing the definition still updates the link. The empty header remains a compact `th`. |
| Format raw HTML and Markdown in one cell, then merge with another cell | Commands and typed shortcuts use each region's spelling. Verify paragraph boundaries, existing tags, literal markers, straight attribute quotes and protected code after reopening. |
| First input in a new, imported, split or merged empty cell | Typing, IME commit and literal paste create Markdown with the intended visible text. Cancelled composition changes nothing. One undo restores the original empty source. Repeat inside a quote. A comment-only cell retains its original context. |

### Editor interactions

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
| Wide table between paragraphs, then a nested table | A horizontal gesture over either grid scrolls the whole view. Both paragraphs move with it and retain their original wraps. No table gets a separate scrollbar. |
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
