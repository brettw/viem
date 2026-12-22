# Markdown feature contracts

A new syntax owner changes how editing interprets source, even when the visible
request is small. Before implementing it, identify the affected rows below and
choose a small representative for each. Write down any deliberate unsupported
operation. Finish this integration review before calling the candidate frozen.

| Contract | Representative | Verification |
| --- | --- | --- |
| Recognition | Leading, nonleading, incomplete, quoted and fenced spellings | Intended owner kind; unchanged bytes on open/save |
| Literal versus formatted body | Punctuation, comments, nested Markdown lookalikes | Text and semantic styles, not text alone |
| Empty and complete owners | Insert into empty body; delete the complete owner | Usable caret, retained surrounding source, exact undo |
| Syntax activated by another edit | Introduce or expose a delimiter elsewhere | Reopened appearance; retained rules/containers |
| Preview boundary changes | Open with the boundary present, create it with an edit, and remove it with an edit | Reopened text and exact undo |
| Source transfer | Move/copy an owner to the document start | Source identity and semantic structure |
| Clipboard | Whole, partial and cross-owner selections | Destination representation; donor unchanged |
| Encoding | One BOM case first, then UTF-8/UTF-16/Latin-1 and endings as applicable | Exact bytes, typed U+FEFF distinct from BOM |
| Navigation and view switching | Heading-like text in literal owners; switch both ways | Same targets, source and anchors |
| Authoring capabilities | Language, style removal, default inheritance and creation | Allowed actions succeed; disabled actions are atomic |
| Incremental work | Small edit beside a large unrelated suffix | Work counters and fresh/incremental equivalence |
| Native interaction | Actual hover/click and popup lifecycle | Observable readiness, completion, preserved caret |

`python3 scripts/validate.py contract --contract front-matter` runs the existing
representative tests selected by `scripts/fixtures/markdown-contracts.json`.
Add a feature matrix there when useful, selecting existing tests where possible.
The contract stage complements the focused suites; it does not replace required
consistency, full-suite, or native checks.

## Tables

Run `python3 scripts/validate.py contract --contract tables` for examples
of the [table editing and layout contracts](../tables.md#acceptance-checks).
A table has separate source, grid and display coordinates. Check authored
origins and groups after reopening, including empty cells, a row covered
entirely by a span and nested tables sharing a text position. A soft wrap
changes none of the offsets used for commands, copy or undo. Exercise both
directions of a cell selection, then repeat the action with stale geometry.

## Line deletion caret policy

Preview linewise deletion follows the next surviving character, even if paragraph
reflow puts it on an earlier displayed row. At a shared wrap boundary, choose the
start of the following row (downstream affinity). Never skip surviving text just
to preserve the old screen row. If no following character remains, use normal
backward recovery.

Deleting the final wrapped row of ordinary prose can leave its paragraph
separator intact. Step across that separator to the next paragraph instead of
normalizing backward to the preceding character. A following empty paragraph is
an editable destination and is not skipped. Apply code/quote containment after
choosing this forward destination; end-of-document still falls back backward.

There is one containment exception: when all selected rows are inside a code
block or quote and that owner survives, do not implicitly leave it. If ordinary
recovery would leave, use the last surviving editable position before the
deletion, preferring the innermost surviving protected owner. A whole inner code
block can disappear while its enclosing quote survives. Compare owner identities,
not style names, and use selected-row ownership rather than the source patch hull
or the exclusive range end. The separator after a selected row does not itself
select the following paragraph. Lists are not protected owners.

Apply this to `dd`, linewise operator motions, counts, Visual Line deletion and
equivalent native line selection deletion/Cut, including replay. Explicitly
selecting outside content (`dj`, `d` + Down, counts or selections crossing the
boundary) permits leaving that owner. Deleting an entire owner permits normal
recovery; never recreate an empty owner to retain a caret. Thus repeated `dd` or
`.` at the bottom works backward through the owner, while one counted deletion
can select outside rows. Undo/redo restores the recorded caret without rerunning
the policy. Other views and general anchor deletion recovery are unchanged.

Change commands, characterwise deletion, `J`/`gJ`, Insert boundary joins, explicit
container exits, ordinary navigation and Ex address navigation retain their own
contracts. Physical source selections that include hidden syntax retain their
explicit source-edit semantics.

`tests/all/markdown_deletion_caret.rs` protects these distinctions.

## Container parity

Quotes, alerts, code blocks (fenced, indented, quoted and front matter) and lists
follow the same line-placement rules unless a rule below or in AGENTS.md names a
difference. A line that a command adds beside the caret's line belongs to that
line's container, whichever command adds it and wherever the line sits in its
container, including its first and last lines.

- Linewise puts (`p`, `P`, counts, plain or rich registers) open each new line
  with the same open-line intention as `o`/`O`; only how a copy is inserted
  differs. Rich rows are inserted with their copied formatting; code receives
  them, and plain registers everywhere, as literal lines.
- A characterwise put at the start of a list continuation keeps the
  inserted paragraphs and retained text in the same item. At the start
  of an item's first paragraph, additional paragraphs may open siblings.
  The original text keeps its inline markup.
- `o`, `O` and Enter at a line's end keep the new line in the container.
- Opening above a list continuation keeps the new paragraph and the
  continuation in the same item. A heading inside a list is a paragraph of
  that item. Opening beside it keeps the heading on its text and creates
  ordinary item prose.
- In every container, Enter before the first character of a nonempty Markdown
  heading leaves an empty heading of the same level above it. The caret stays
  at the start of the original text. If the heading starts a list item, the
  new heading starts a sibling item. A continuation stays in the same item.
  Immediate Backspace restores the original source. `O` opens ordinary prose
  above the heading. Splitting inside retains the level on both halves.
  A hard break stays inside the heading.
- Markdown separators cannot split a passive HTML element such as `<h2>` or
  `<p>`. In every container, Enter, `o` and `O` in one add a `<br>` inside the
  element, keeping its tags, style and containers.
- An ATX heading, quote or fence can interrupt item prose on the next row.
  A paragraph opened or pasted before it gets a blank row (with the
  container's quote markers), or it would continue that prose lazily.
- A code fence needs its own line. When converting prose with a standalone
  HTML anchor at either edge, keep that anchor in an editable empty paragraph
  on its original side of the fence. For example, converting
  `<span id='keep'></span>abc` leaves one empty paragraph above the code
  and places the caret in the code. If an anchor wraps the text or lies
  inside it, decline conversion so its target is preserved.

- The Block quote and Code Block buttons put several selected paragraphs in
  one container. Quoting writes `>` on the blank lines between them; Code Block
  turns each paragraph into one code line, so Preview text is unchanged.
  Selected list items lose their list first. Selections that mix containers,
  include code, rules or HTML, or span unselected source keep one code block
  per paragraph.
- Paste and `*`/`+` puts keep complete Markdown blocks inside every quote
  or alert enclosing the first list, including its blank separators. A quote
  opened inside the list does not count. At the start of `> - > abc` the
  blocks go in the outer quote, and at the start of `- > abc` they go at
  document level. With no list, keep the full quote depth.
- Keep complete blocks within the item when inserting before retained text
  in a continuation or nested item, or between the halves of an item
  heading. At the start of a nested task, insert before the task marker
  inside its parent. The checkbox stays with the original task text.
- Inserting a pipe or HTML table at the end of the document leaves an
  editable paragraph after it in the same list item and quotes as the
  table. An empty inline span can hold that place when indentation alone
  would end the item.
- Typing or pasting blocks into an empty paragraph replaces the span
  generated to hold it open, keeping the surrounding list item and quotes.
  Deleting the last character restores the span in the same edit when
  the paragraph needs it. Joining it with text or deleting the paragraph
  itself removes the generated span. These rules also apply after editing
  elsewhere or undoing input. Spans already in a file when opened remain
  authored source.
- Turning either button off with the caret on an empty final line of a quote
  or code block that has other lines ends the container before that line, as
  Enter's exit does.

Deliberate code differences include literal line endings, Enter's exit after
blank code lines, and Shift-Enter adding a literal code line. Lists differ only
in that a new line can be a new item of the same list.

`tests/all/container_parity.rs` runs each line command on the first, a middle
and the last line of every container kind and checks the new line's container
path, container count, reopening and exact undo/redo. A new container kind or
line command joins that matrix; a deliberate difference is an entry in its
`EXCEPTIONS` table that names the rule requiring it.

## Preview source reflow

`gq` and `gw` in Preview tidy the underlying Markdown source while preserving
exact visible text, styles, hard breaks, paragraph/container ownership, links
and objects. Source line wrapping is the intended change; it must never change
what the reader sees. Compare semantic structure as well as text, including
empty paragraphs and different owner kinds with identical text.

Resolve the motion in Preview before mapping its extent to source. Implicit
line motions and doubled/count forms use displayed rows even if the view's
other commands use Physical Source line meaning: `gqq` selects one row and
`gqj` selects two. Text and Code retain hard-line counts even when soft-wrapped.
Explicit physical addresses retain their source-address meaning; existing
Visual selections retain their selected domain. Visual Block reflow covers
complete touched displayed rows in Preview, and complete hard lines in literal
formats. Replay resolves the command again against current content and layout.

The selected visible fragment is authoritative. Two Preview rows may occupy
part of one long source line; never round that selection outward to complete
source lines or paragraphs. Account for the fragment's original source column
and preserve bytes outside the selected fragment, apart from minimal required
continuation prefixes. `gqip` is the whole-paragraph cleanup operation. Output
width uses `textwidth` in Unicode source columns, including syntax and prefixes;
changing the window width changes the rows selected, not that output width.

Reflow eligible prose independently within paragraphs, quotes and list items.
Preserve paragraph boundaries, editable empty paragraphs, explicit hard breaks,
list nesting and tight/loose structure. Leave code blocks, front matter,
HTML blocks (including preformatted HTML), headings, tables and opaque content
fixed. Mixed selections
format eligible prose and skip fixed structures; selections containing only
fixed content succeed without a source edit. Never split protected inline
syntax or activate new Markdown at a line start merely to meet `textwidth`;
indivisible constructs may exceed it. Do not normalize unrelated delimiter,
link, bullet or heading spellings. Preserve encoding, untouched line endings,
and final-terminator state.

`gq` finishes at the first nonblank of the original last selected displayed row;
`gw` preserves its original visible caret and affinity. A selected empty final
row remains the destination even though it contributes no text character.
Invisible new source breaks never determine the Preview caret. Other views,
marks and viewport anchors retain their visible locations. The source edit is
one verified transaction and undo unit, leaves registers unchanged, and exact
undo/redo restores its source and view state. Already-formatted content creates
no history entry. Failed verification publishes no partial edits or view state.

The representative matrix is available through
`python3 scripts/validate.py contract --contract preview-reflow`.
