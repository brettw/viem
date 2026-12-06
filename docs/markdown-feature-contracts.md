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

For a change to paragraph or row boundaries, start with the smallest source
that exercises all three cases. The `preview-line-endings` contract covers
opening a mixed-ending document with a literal CR row, exposing a lone CR by
deleting its preceding text, and editing the lone CR itself.
An exact, unconfirmed carriage-return deletion with physically addressed Ex
lines removes literal source CRs and lets Preview reflow. Include a CR in
hidden fence syntax, preserve recognized line endings, and check exact undo.

## Comment authoring

Applying the Comment character style wraps a selection in a visible `<!-- … -->`
span. Wrapping keeps the original body selected in its existing direction, in
Visual and native selection. At a caret it immediately inserts `<!--  -->` and enters Insert mode
between the two spaces. This insertion is undoable before any body text is typed.
The body is literal, and continued Insert or Replace input stays
before the closing delimiter. Creating a comment preserves surrounding paragraph,
list, quote and table context; supporting passive inline markup may be needed to
avoid turning a line's unselected suffix into an HTML block. Code blocks, atomic
objects and selections containing comment delimiters cannot be wrapped.

`tests/all/comment_style.rs` covers recognition, literal bodies, immediate caret
creation,
selection and table actions, Insert-mode entry, exact history, encoding and
ending preservation, and bounded work beside an unrelated suffix. Existing HTML
editing regressions cover editing already-authored comments. Native character
menu tests exercise capability, dispatch, immediate delimiters, caret placement
and reopened styles.

## Shared fixtures and diagnostics

Leading hyphens typed into existing bullet bodies remain literal; ordinary
paragraphs still recognize new list prefixes. Table boundary Backspace/Delete
moves between cells without a source edit, while internal cell breaks remain
deletable. Preview sorting preserves a table's header/delimiter and refuses
ranges crossing outside that table. Paragraph-style availability and request
validation both exclude thematic breaks and passive HTML blocks, before source
preparation or verification. Representatives live in `markdown_autodetect`,
`markdown_table_boundary_keys`, `ex_sort`, and `formatting_actions`; native
`EVStyleMenuBridgeTests` checks menu availability.

Preview `>`/`<` commands use the formatting buttons' list-indent capabilities
and transactions. A wrapped row targets its whole owning item and descendants;
non-list content and structurally unavailable moves are no-ops. Unindent also
lifts a top-level item out of its list (a continuation paragraph lifts its
whole item) and a quoted paragraph out of its innermost quote or alert; each
run of like selected paragraphs uses that button's own transaction, composed
latest first into one verified source edit, so plain prose between them is
untouched. Code blocks are never lifted, and neither are unassigned list
separators. A selection entirely of code lines shifts like Code instead: the
commands and the buttons rewrite each nonempty line's leading whitespace by
`shiftwidth` (honoring `shiftround`, `expandtab` and `tabstop`) in one text
transaction, and availability reports whether any line can move. Linear Visual
selections use the same selected-item range as the buttons. Line counts choose
the addressed rows/items; Visual application counts repeat the structural move
up to its limit in one undo unit. `tests/all/preview_shifts.rs` compares command
and button results, wrapped-row caret retention, no-op history, counts, repeat
and exact undo/redo. Text and Code retain their literal shift behavior.

Code lines also take Code's indentation editing: autoindent on Enter, `o`,
`O` and `r<Enter>`, soft tabs and soft-tab Backspace, Insert Ctrl-T/Ctrl-D,
and the indentation retained by linewise `cc`/`S`, all measured on the
formatted code line so container prefixes stay intact. A quoted code line
keeps its quote's own Enter continuation and code-exit rule, then adds the
indent; replay regenerates that indent rather than repeating it. Generated
indentation on a blank line is removed by the next Enter, so two blank lines
still leave the block. Comment continuation (`formatoptions` `r`/`o`) and
automatic block-comment closing use the comment profile of the block's own
language, front matter as YAML, rather than the buffer's Markdown options.
With Physical Source line meaning, a whole-line change keeps the line's quote
and list markup and replaces only its content, so the new text stays in its
containers. `tests/all/preview_code_indentation.rs` compares each key with a
Code view of the same lines.

Leaving a code block inside a quote or list item (Enter or the paragraph-style
button) writes an empty `<span></span>` to keep the new paragraph contained.
The document records that placeholder at the exit's revision, and only the
very next typed text replaces it. Authored placeholders are hidden source and
always survive.

Indented code cannot end with a blank row, so an Enter, `o` or `O` that adds
one at the end of an indented block rewrites it as a supporting fence. The
Insert session remembers that block; when Insert ends with the block still
owning the caret, starting where it did and no longer ending (or starting)
with a blank row, the block returns to indented spelling in the same undo
unit. The rewrite reprojects to verify identical text and block structure and
otherwise keeps the fence. Labelled or authored fences are never rewritten.

`tests/all/markdown_test_support.rs` supplies encoded fixtures, reopen/history
assertions and explicit Insert-boundary placement. A Normal-mode character
position can differ from an Insert boundary at the end of a paragraph. Assert
the actual mode and cursor before applying an operation; do not assume a
successful cursor-setting call preserved the requested offset. Failures should
include the encoding, ending, BOM, source/selection and requested operation.
Check owner kinds or container identities when two structures have the same
visible text, such as a rule and an empty paragraph.

Code-row deletion must keep following paragraphs outside retained code, including
when the final body row is empty. Test fenced, indented, nested and passive HTML
code through Vim and native line selections; keep explicit `J` joining distinct.

Keep shared demo fixtures structurally stable when tests consume them. New
syntax that must appear at document start belongs in a linked standalone demo.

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

The comments and tests in `tests/all/markdown_deletion_caret.rs` protect these
deliberate distinctions. Before changing this behavior, warn the user about any
conflict and its consequences as required by AGENTS.md; update the requirement,
this contract, code comments and tests together when the policy changes.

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
- `o`, `O` and Enter at a line's end keep the new line in the container.

- The Block quote and Code Block buttons put several selected paragraphs in
  one container. Quoting writes `>` on the blank lines between them; Code Block
  turns each paragraph into one code line, so Preview text is unchanged.
  Selected list items lose their list first. Selections that mix containers,
  include code, rules or HTML, or span unselected source keep one code block
  per paragraph.
- Complete Markdown blocks pasted (Native Paste or a `*`/`+` put) into a
  quote or alert go inside it, writing its prefix on every line and blank
  separator. A quote inside a list item, like a paragraph outside quotes,
  takes them at the top level.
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

Before changing the source-only guarantee or mode-specific selection/caret
rules, warn the user about the conflict and consequences as required by
AGENTS.md. Update that requirement, this contract, explanatory comments and
regression tests together when the user chooses a different policy.

The representative matrix is available through
`python3 scripts/validate.py contract --contract preview-reflow`.

## Architecture boundaries

`markdown_syntax::ParseContext` makes input origin explicit. `Document` admits
document-leading syntax; `source_region` chooses the appropriate context from
mapped source coordinates, including a BOM's content offset. `Interior` and
`ContainerFragment` cannot acquire document metadata. Container-stripped input
must not be passed as a new whole document. Inline body parsing uses the fragment
context; full-source grammar callers state their document context explicitly.

`CodeBlockKind` owns language editability, treatment removal (including empty
owners), the blank-line threshold for Enter to exit, default-language eligibility,
creation eligibility, fixed labels and clipboard representation.
Layout and authoring consume these queries. Low-level delimiter parsers still
inspect the concrete owner kind because source spelling is their responsibility.
Do not infer authoring capabilities from a presentation label or style name.

Whole encoded clipboard artifacts enter `prepare_artifact_replacement`, which
fully decodes BOM metadata and verifies the projected text and break structure
before preparing publication. Ordinary text enters the text-edit path, where a
leading U+FEFF remains content. Clipboard-specific style verification remains at
the clipboard boundary. Neither path bypasses atomic publication or exact undo.

## Reference labels

Resolved reference uses hide their brackets and definition identifier, render
inline label formatting, and retain explicit source and label ownership.
Definitions remain visible. Editing shortcut or collapsed labels promotes the
use to a full reference to retain its destination. Removing a definition through
ordinary editing preserves surviving visible uses as inline links. Toolbar
insertion preserves selected formatting and adds any new shared definition in
one transaction. Literal text that would form a defined label, whether inserted
or left behind by removing a code span, keeps its brackets escaped. Spelling
cleanup proves escapes unnecessary only within the edited paragraphs; when
complete verification shows that a definition elsewhere resolves the label, the
bracket escapes stay. See
[reference controls](markdown-references.md).

## Task-list checkboxes

GFM task markers are hidden syntax at the start of a list item's first prose
paragraph. Both bullet and numbered items accept `[ ]`, `[x]`, and `[X]`; inline
occurrences, escaped markers, code, and ordinary paragraphs remain literal.
Opening and saving retain the exact authored marker spelling. Task List is the
third semantic list style beside Bulleted List and Numbered List. Creating or
converting ordinary items uses `- [ ] ` without changing visible text. Applying
Task List to an existing task preserves its checked state and authored source,
including imported ordered markers. Choosing the active list style again removes
the owning item's treatment; choosing Bullet or Numbered removes its checkbox.
A caret in a continuation paragraph targets its first paragraph, while descendants
retain their own kinds and move with the enclosing item. Mixed selections apply
the chosen style to each selected owning item in one undo transaction.
Headings, code, front matter, tables, definitions, passive HTML, and items whose
first block is a nested quote do not offer Task List creation. Availability reads parsed block metadata and indexed item ownership;
it never decodes source, prepares a candidate, or enumerates a complete list.

Clicking a checkbox changes only its marker state in one verified transaction;
new checked markers use lowercase `x`. Exact Undo restores even an authored
uppercase `X`. Block clipboard fragments retain the original task marker; HTML
export emits a disabled checkbox with its checked state. Enter, `o`, and `O`
create unchecked siblings, preserving the ordered numbering and delimiter of
imported tasks and the checked spelling of retained bodies. The checkbox
is a square from the paragraph font's baseline to its cap height and follows
platform control appearance. Rendering and pointer actions carry exact layout
and paragraph identities; stale clicks cannot modify another item. A drag that
starts on a checkbox leaves the caret and selection alone while it stays on the
box; once it leaves, pointer selection begins at the press and follows the
pointer.

`tests/all/markdown_tasks.rs` and `markdown_task_structure.rs` cover syntax, list styles, source and history,
encoding and endings, unsupported contexts, and bounded capability queries.
