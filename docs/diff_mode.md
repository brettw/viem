# Diff mode

The macOS and Windows frontends share the comparison engine and Git base sources.

Diff mode shows a document beside an earlier version of itself so the writer
can review and edit their changes.

## Layout

Diff mode is side by side:

- **Base** (left): the earlier version selected in the diff toolbar. It is
  read-only.
- **New** (right): the document's live buffer, editable in Code mode. The
  comparison always uses the live buffer, including unsaved edits, never the
  file on disk.

The sides start at equal widths, separated by the same splitter as vertical
split views. Dragging it moves the boundary, stopping at each side's minimum
width (that of a view). The base keeps its share of the width while the
window resizes and while that window shows other files or bases.

Every split view in a diff window is such a pair. Splitting a view, either
horizontally or vertically, splits the pair: the new view gets its own base
beside it, compared with the same base version, and each pair keeps its own
alignment and scrolling. Closing a view ends its pair.

One status bar runs under both sides of a pair, and the splitter between the
sides ends at its top. Over the new side it shows the usual status. Over the
base side it shows `BASE @ <version>` in place of the mode (`saved`, `index`,
`HEAD` or the branch name; a chosen base file shows only `BASE`), then the
base's own file name where it differs from the document's (a chosen file, or
a renamed file's original name), then that view's own line and column.
Dragging the status bar resizes the pair as one view. While the base view
has a command line or command output of its own, the status bar shows that
instead.

The new side is a view of the buffer that always shows Code. That is a
property of that view only: the buffer keeps its format, and another view of
it, in another window, can stay in Preview or turn Preview on and off without
changing the comparison. Views in a diff window are Code from their first
frame, so a Markdown file chosen from the file popup never shows Preview
first. Nothing about the comparison enters undo history or converts the
source (see [source formats](../AGENTS.md#product)).

### Line numbers

Changed rows use the **Added line** or **Removed line** style in the gutter.
**Line number** declarations apply on top, followed by **Current line number**
on the caret row. Unchanged rows use their ordinary gutter styles.

Each view has its own line-number state. Diff mode and Code each keep an
application-wide saved setting, which records the last state set explicitly
in that mode. Entering diff mode uses the saved diff-mode setting, or shows
line numbers on both sides if none has been saved. Leaving diff mode uses the
saved Code setting. A line-number toggle on either side of any pair applies
to every pair.

### Word wrap

Code and diff mode share one remembered word-wrap setting (`code.wordWrap`),
the last state set explicitly in a Code view or on either side of a diff. It
is off until first set. A view takes it when it starts showing Code
(opening a Code file, turning Preview off, or entering diff mode), on both
sides of every pair, and a change on either side of a pair applies to the
other. Text and Markdown keep each view's own wrapping, which resumes when
the view leaves Code.

### Alignment

An **Align sides** toggle, in both the diff toolbar (an icon of two panes
sharing a row) and the Diff menu, controls
whether the two sides line up. Each diff view (a pair of sides) has its own
Align sides state. Changing it explicitly also saves that state in settings,
and new diff views start with the saved state, or on if none has been saved.
Changing one view's state does not change other open views.

- **On:** the two sides share a vertical scroll position and the larger of
  their scroll ranges, including space beyond the shorter file. Either
  scrollbar can scroll continuously through that space. Corresponding lines on the left and
  right start at the same height. Where one side has lines the other lacks,
  or a line takes more rows on one side (for example because it wraps), the
  other side gets blank filler space to keep them level. Filler is drawn by layout only: it is not source, cannot
  be edited, selected or given the caret, and never reaches the clipboard,
  search or line numbers.
- **Off:** each side is laid out as a normal file on its own, with additions
  and removals highlighted but no filler, and scrolls independently.

Both sides share page zoom regardless of the Align sides setting. The base
takes the live pane's scale when the comparison starts. Zooming either side
updates the pair and saves the chosen scale as the default for new views.

Edits keep the live pane's viewport anchored to its text across changes to
diff filler and collapsed runs. This includes Normal-mode operators such as
`dd`, Visual and Ex edits, and typing. If the resulting caret leaves the
viewport, reveal it by the minimum distance. The aligned base follows the
edited pane. A view receiving an edit from another view keeps its own place.

### Collapsed context

A **Collapse context** toggle, in both the diff toolbar (chevrons closing on a
line, left of the change buttons) and the Diff menu, hides unchanged lines that
are the same on both sides. It is on by default; like Align sides, each diff
view has its own state and an explicit change is saved in settings for new
diff views.

Each run of equal lines keeps `DIFF_CONTEXT_LINES` (3) visible lines next to
every change on either side of it; a run at the start or end of the file keeps
context only on the side that touches a change. The rest of the run collapses
only when that hides more than `DIFF_CONTEXT_LINES` lines. A file with no
changes collapses nothing.

A collapsed run is replaced, on both sides, by a horizontal divider drawn by
layout only, like filler: it is not source and cannot be edited, selected or
searched, has no line number, and never reaches the clipboard. Collapsed
lines are hidden from layout, not deleted, and stay in the buffer, search and
Ex ranges. Hidden lines cost no layout work, however many there are.

A collapsed region opens on both sides, and stays open until collapsing is
toggled, the base is refreshed or another file is shown, when:

- the user clicks its divider, or
- the caret of either side moves onto one of its lines, for example by `j`,
  a search, `:123` or undo.

Editing reflows the collapsed regions around the changed hunks; regions that
were opened stay open while their lines remain equal.

When a diff view starts (including after Refresh or another file), or the user
turns Collapse Context on, a Normal-mode caret inside a region that collapses
moves to the nearest line beside it. This makes the explicit toggle collapse
the same context as opening the file. Other modes preserve the caret and keep
its region open. An edit that makes the caret's lines equal also keeps its
region open instead of moving it.

## Styles

Diff mode adds four styles to the Code stylesheet:

| Style | Kind | Marks | Typical appearance |
| --- | --- | --- | --- |
| Added line | Paragraph | A line on the new side that is wholly or partly added | Green background |
| Removed line | Paragraph | A line on the base side that is wholly or partly removed | Red background |
| Added text | Character | The added parts of an Added line | Darker green background |
| Removed text | Character | The removed parts of a Removed line | Darker red background |

The layers resolve in this order, each overriding only what it explicitly
declares:

1. The diff paragraph style (Added line or Removed line).
2. The line's ordinary styles, such as syntax highlighting. A syntax style
   that sets only a foreground keeps the diff background.
3. The diff character style (Added text or Removed text), for the changed
   parts only.

For example, indenting a line marks the whole new line as Added line and only
the inserted whitespace as Added text. The old line on the base side is a
Removed line with no Removed text, since nothing in it was deleted. Aligned
filler is blank and takes no diff style.

A fifth built-in Code block style, **Collapsed context**, draws the divider
that replaces collapsed lines. The divider is one default Code row tall,
across the whole width; the style's background and top and bottom borders
draw it. By default it is a lightly tinted band with 1-point top and bottom
rules.

Diff mode is an exception to the rule that at most one named character style
applies at a point: Added text and Removed text apply on top of the named
syntax style beneath them.

These styles are separate from Vim's highlighting. They neither inherit from
nor change the existing `DiffAdd`, `DiffChange`, `DiffDelete`, `DiffText`,
`Added`, `Removed` and `Changed` Code styles, which syntax highlighting keeps
using for patch files and similar, and Vim color scheme import does not set
them.

Diff styling is a presentation layer: it never reaches source, the clipboard,
registers, dirty state or undo.

## Diff menu

A new top-level **Diff** menu sits immediately after **File**. Its first item,
**Diff Mode**, is a checkmark item. Diff mode has its own windows: each diff
window has its own base and file list.

- **On**, from an ordinary window, opens the comparison of the active
  document in a new diff window, using the diff window frame. The
  originating window and its views are unchanged. A new diff window appears
  only once its base is installed, so both sides arrive together; macOS keeps
  the window hidden until then, and Windows, which builds a pane's view only
  in a shown window, keeps its content transparent. A slow base still shows
  the window after 1.5 seconds, and a review dialog shows it at once.
- **Off**, in a diff window, shows the current file in an ordinary window
  (as **Open in New Editor Window** does) and closes the diff window. The buffer
  stays open throughout, so unsaved edits carry over without a save review.

Turning diff mode on selects the Unstaged (`git diff`) base using the window's
Git directory, and Last saved for a single document when Git is unavailable.
Outside a repository the Git bases are unavailable.

Two further items compare a whole folder:

- **Diff <directory>** names Viem's current directory (the one `:cd` and
  `:pwd` use), shortened from the left with a leading `…` to at most 40
  characters. It turns diff mode on with the Unstaged base for the files under
  that directory, as `git diff -- <directory>` lists them, and shows the first
  listed file.
- **Diff Folder…** does the same for a folder chosen in the native folder
  picker.

Both open a new window, except that a window holding only one empty,
untitled, unmodified buffer is reused and resized to the diff window size.

Diff windows remember their size and position separately from regular
windows (`windows.diffFrame` beside `windows.documentFrame` in
`config.json`), since a diff is normally about twice as wide. A new diff
window starts from the last diff window's frame, or, before there is one, a
regular window's frame at twice the width; later diff windows cascade from
it. Windows establishes the diff size, toolbar, and split layout before first
activation. Restored windows are fitted to an available monitor when activated
and when the display configuration changes. A window records its frame as a
diff frame while it shows a diff, including when it closes. The folder stays
the scope of the
window's file list when the base changes to HEAD or a branch. A folder
without changes still opens its window, with an empty untitled buffer; the
file dropdown is disabled and says *no changes* in italics. Choosing HEAD or
a branch then lists that folder's changes. A folder outside a git repository
also opens with no changes, without an error. Refresh checks again for a
repository and changes.

## Diff toolbar

The two leftmost buttons are **Open Folder** and **Open File**. Open Folder
chooses the Git directory for this diff window, selects Unstaged, and shows
its changes in the same window. A clean or non-Git folder shows an empty
comparison with *no changes*. Canceling the picker or save review keeps the
previous comparison. Open File runs the normal file-opening flow and compares
the selected file in this window.

Each diff window starts with the application's current directory as its Git
directory. Choosing a folder overrides it for this window only. Branch and
commit choices, file listings, and Refresh use that directory. This never
changes `:pwd`, `:cd`, ordinary file resolution, or the directory used to
shorten paths in the file popup and status bar.

Launch with `viem --diff` to compare the caller's working directory against
the Git index. Pass files or directories in any order to open one comparison
window per path. A file inside a Git working tree compares against the index.
A file outside a working tree uses Last saved. A directory scopes the Git
comparison to that subtree.

After Refresh, the toolbar shows the changed-file icon and count, then the
green `+N` and red `–N` line totals, followed by the file navigation controls.
Single-file comparisons omit the file icon and count. Git sets use the
on-disk totals for the selected base and scope, including when navigating
between files. Binary changes count as files and contribute zero lines.
Refresh Base updates the Git totals. An explicit file comparison includes
edits to the live buffer.

A new diff toolbar selects the base:

| Base | Compares the buffer with | Git equivalent |
| --- | --- | --- |
| Last saved | The saved copy Viem keeps in memory; Refresh reads the file on disk | — |
| Unstaged | The file's staged version (the index) | `git diff` |
| HEAD | The file in the current commit | `git diff HEAD` |
| Branch… | The file on a chosen local branch | `git diff <branch>` |
| Commit… | The file at a specific commit | `git diff <hash>` |
| Choose File… | Any file chosen in a file picker | — |

**Commit…** opens a hash field and the latest 50 commits reachable from the
current branch tip. Each row shows a monospaced short hash beside its title.
Choose a row, or paste a full
or unambiguous abbreviated commit hash. The selected base reads **Commit
\<short hash\>** and stays pinned to that commit.

"Unstaged" is a working name for the `git diff` base. Branch compares with the
branch tip, as `git diff main` does, not with the merge base.

**Choose File…** at the bottom of the base popup opens the native file picker.
Choosing a file compares it with the current document and clears any folder
scope and file navigation. Canceling keeps the current comparison.
The picker accepts every file, including extensionless files and dotfiles.
The base side shows the chosen file read-only; it is not opened as a document
and gains no buffer, history or dirty state.

A **Refresh** button reloads the selected base from its source; for Last
saved, that means reading the file on disk. The base otherwise stays fixed
while diff mode is open. Reloading an externally changed document updates
the live side in the existing split. The comparison uses the same base
snapshot, divider position and expanded context.

### Files

A diff can cover many files; for example, many files may differ from `main`.
The file dropdown lists up to 256 files. A disabled final row counts any
omitted files. Previous File, Next File and argument-list commands navigate the
full set. When one of those commands reaches an omitted file, the dropdown
uses its last file slot to show the current file.
Choosing one shows that file in diff mode against the same base. The picker
shows each file's full path relative to the current working directory, including
both paths of a rename. Files on another Windows drive or share use an absolute
path.

**Open in New Editor Window** at the right edge of the toolbar brings forward
an ordinary window that already shows the file, focusing its pane, or else
opens another view of the live buffer, including its unsaved edits. The diff
stays open.

For the git bases the list holds tracked files that differ from the base,
including files whose only differences are unsaved edits in an open buffer.
Untracked files are ignored. For Last saved the list holds only the current
file. With a chosen base file the comparison is explicit, so the list is
empty and the arrows do nothing. Opening another document keeps the chosen
base file, so the new document is compared with it.

The paired left and right arrow buttons before the dropdown move to the
previous and next file in the list, wrapping around at either end. Moving
away from a file with unsaved changes first shows the same native save prompt
as closing the window (Save, Don't Save, Cancel); Cancel stays on the current
file. Choosing a file from the dropdown behaves the same way. Entering diff
mode or choosing a new base keeps the active file when the new set includes
it. When a nonempty set excludes the active file, its first file opens after
the same save prompt. Cancel keeps the previous file, base and file list.

The button tooltips and Diff menu display the corresponding Ex commands,
`:N` for Previous File and `:n` for Next File.

In diff mode the argument-list commands (`:next`, `:Next`/`:previous`,
`:first`/`:rewind`, `:last`, `:argument N`, `:wnext` and their counts) move
the active pair through this list instead of the argument list, without
wrapping. They keep Vim's rules for a modified buffer: without `!` they fail
with E37 unless another view shows the document; `:wnext` saves first.

A file deleted since the base is listed like any other. Its base side shows
the base version and its new side is blank and not editable.

Renamed files appear as `git diff` shows them: git's own rename detection,
including the user's `diff.renames` setting, decides what counts as a rename.
A renamed file is listed once as `old → new`, with the old path's base
version on the base side and the new file's live buffer on the new side.

### Changes

**Previous change** and **Next change** buttons, to the right of Collapse
context, move both sides to the previous or next change (a run of added,
removed or changed lines), wrapping within the file. The new side is the
reference even when Align sides is off: it is positioned first, and the base
side is then positioned as if the sides were aligned, with the corresponding
change level with it.

The caret on the new side moves to the change's first added line or, for a
pure removal, to the line just after the removed lines. If the whole change
is already visible on the new side, only the caret moves. Otherwise:

- A change that fits in the view is centred vertically.
- A taller change starts `DIFF_CONTEXT_LINES` rows below the top of the view
  when more than four rows are visible, and at the top of the view when
  fewer are or when the caret would otherwise be off screen.

Rows here are default Code rows, the same unit as filler. Moving to a change
inside collapsed context opens that region first.

### Scrollbar

Each side's vertical scrollbar track marks where the changes are: the new
side's added lines and the base side's removed lines in the background colour
of Added line and Removed line, and the other side's changes at the position
where they line up (its filler, or the point between lines when unaligned).
The marks stay visible while overlay scrollers are hidden, follow the
current layout extent including collapsed context, and are never shorter
than a visible minimum.

Files that are not in the list can still be opened the usual ways (`:edit`,
the Open dialog, links and so on). They are shown in diff mode against the
selected base, and the dropdown shows that the current file is not one of the
listed files.

## Architecture

Diff mode has two layers below the views. It adds no new packages or
dependencies to the core or either frontend: the git source uses the
installed `git` program, and the diff algorithm is written in the core.

### Base sources

A base source supplies the base text for a document and hides which version
control system, if any, it comes from. For a document it reports which bases
are available and loads a chosen base as an immutable snapshot of bytes with
an identity. For a base it also lists the files that differ from it, which
fills the file dropdown. Refresh reloads both the base text and the file list.

Each toolbar entry is backed by a source:

- **Last saved** uses the saved copy Viem already keeps in memory to track
  unsaved changes. Refresh reads the file on disk instead.
- A **git** implementation provides Unstaged, HEAD and Branch.
- A **file** source reads a file chosen with Choose base file. Refresh reads it
  from disk again.

Other version control systems can be added as further implementations without
changing the diff layer or the toolbar.

Loading never blocks the UI. Sources run on workers, return immutable
snapshots, and install their results only if the window, file and base
selection still match; a stale or failed load changes nothing.

#### Git

The git source runs the `git` program directly rather than embedding a git
library. This is the first place Viem starts an external program, so it is a
deliberate exception to that policy, and it stays narrow:

- Run `git` with an argument list, never through a shell, from the file's
  repository.
- Use only read-only commands, with options that stop repository
  configuration from starting other programs (for example `--no-ext-diff`,
  `--no-textconv` and `core.fsmonitor=false`).
- Bound and cancel every invocation, and report a missing `git`, a file
  outside a repository or a failed command as an unavailable base rather
  than an error dialog.

Git bases apply git's line-ending conversion, so line endings that git
converts on checkout (`core.autocrlf`, `core.eol`, and the `.gitattributes`
`text` and `eol` attributes) do not show as differences, as with `git diff`.
Viem asks git for the file's attributes and settings and converts the base
itself. It does not use git's own filter pipeline, since clean and smudge
filters such as Git LFS run external programs.

### Diff computation

The diff layer compares the base snapshot with the live buffer and produces
the hunks the views draw. The new side is edited live, so the diff is updated
incrementally as changes happen rather than recomputed for the whole
document on each edit.

Edits tell the diff layer what the writer actually did, such as where text
was inserted. The incremental diff may use that knowledge, so it can differ
from a from-scratch diff of the same two texts. Reopening the document or
refreshing the base may therefore show a slightly different, equally valid
diff. Both must describe the two texts exactly: applying the hunks to the base
reproduces the buffer.

## Implementation status

This section is the hand-off point for resuming the work. Keep it current:
update it whenever a layer lands or a plan changes.

### Plan

Layers are built bottom-up; each has focused tests before the next starts.

1. **Diff computation** (`src/core/diff/`): line diff, inline (within-line)
   diff, the incremental diff state and per-side presentation. Pure logic with
   no document, command, layout or I/O dependencies.
2. **Base sources** (`src/core/diff/base/`): the source abstraction plus Last
   saved, chosen file and git implementations. Git runs the `git` program.
3. **Core integration** (`src/core/coordinator/diff.rs`, layout style
   cascade): per-view diff presentation installed like search matches. Diff
   lines substitute the paragraph style, changed spans overlay a character
   style, and aligned filler becomes paragraph margin. New Code styles in the
   default sheet and packaged themes.
4. **C ABI** (`include/viem_core.h`, `src/core/ffi/diff.rs`): diff sessions,
   base loading, file lists and shared vertical scrolling.
5. **macOS frontend**: Diff menu, diff toolbar, side-by-side panes, save
   prompt on navigation, settings persistence.
6. **Windows frontend**: the same behavior in WinUI.

### Progress

- [x] 1. Diff computation: `sequence.rs` (bounded Myers), `inline.rs`
  (word tokens narrowed to graphemes, bigram similarity for pairing lines),
  `state.rs` (`DiffState`: chunks, `apply_edit` windows, line
  correspondence), `presentation.rs` (per-side lines, spans, filler). Unit
  tests beside each file, including randomized edit sequences.
- [x] 2. Base sources: `base/mod.rs` (`BaseKind`, `BaseText`,
  `ChangedFile`, file bases, unsaved entries), `base/process.rs` (bounded,
  cancellable child processes), `base/git.rs` (`GitRepository`: discovery,
  index/HEAD/branch blobs, `git diff --name-status` lists, branches),
  `base/eol.rs` (checkout line endings). `Document::saved_source_bytes`
  returns the last loaded or saved source for Last saved; the document keeps
  it as a source snapshot shared with history, including after an
  asynchronous save, so it holds no flat copy. Git tests create temporary
  repositories and skip when `git` is missing.
- [x] 3. Core integration:
  - Styles: `StyleId::diff_added_line`/`diff_removed_line` (internal block
    styles "Added line"/"Removed line") and `diff_added_text`/
    `diff_removed_text` (internal character overlays "Added text"/"Removed
    text"), installed only in the default Code sheet
    (`code.rs::install_diff_styles`) with translucent green and red so they
    read in light and dark themes. Packaged themes inherit these defaults.
  - Layout: `layout/style.rs` `DiffLayoutInput` and `PresentationOverlays`;
    the cascade substitutes the diff line style for the paragraph (and the
    character context), adds filler to `margin_top`/`margin_bottom`, and
    overlays diff text after syntax and before search. The paragraph style
    cache keys on `DiffParagraphKey`. `ViewLayout::set_diff_presentation`
    invalidates only changed lines when told which. A shared scroll position
    lines the sides up only if both views agree on the height of every line
    above it, measured or not, so a diff view estimates an unmeasured line as
    layout will measure it: one default row (`DiffLayoutInput::row_points`,
    the filler unit) plus the margins in its height band
    (`DiffLayoutInput::band_margins`) and, for the first and last laid-out
    lines, the document's insets. A band runs from a line's first row to the
    next line's, so filler above a line counts in the line before it. These
    estimates are reapplied after every invalidation, including a regional
    install that resets the index, but never replace a measured or retained
    height, and wait for the next presentation while an edit has renumbered
    the lines. When a presentation changes a band's margins, the band's
    height moves by the difference (`ViewHeightIndex::adjust_line`), keeping
    what was measured of its text.
  - Balancing: wrapping (or an unmeasured line beside a measured one) can
    still make corresponding lines differ in height, so `DiffSession` levels
    them with extra filler, `Balance`, in unscaled points. An unchanged line
    taller on one side gets filler below it on the other, placed above the
    next shown line so it adds to (rather than collapses with) a change's
    filler there; a change gets filler on its shorter side beyond what line
    counts give, possibly negative. Each view's `ViewHeightIndex` records
    which lines changed height while diff mode presents it (`HeightChanges`,
    at most 32 ranges, merging the closest beyond that), and `sync` and every
    step of `sync_scroll` compare only those regions on both sides, walking
    equal runs of heights (`runs_in`) without the diff margins and insets.
    The divider below a balanced line is drawn below its filler
    (`CollapsedDivider::offset`), so dividers stay level too.
  - Coordinator: `coordinator/diff.rs` `DiffSession` (`new`, `update`,
    `sync`, `set_aligned`, `corresponding_line`, `sync_scroll`,
    `clear`),
    `DocumentLines`, `Core::install_diff_presentation`,
    `Core::diff_filler_line_height`. `Document::layout_change_chain` feeds
    incremental updates; anything else recomputes. Tests in
    `coordinator/diff_tests.rs`.
- [x] 4. C ABI: `src/core/ffi/diff.rs` and the "Diff mode" block at the end
  of `include/viem_core.h`. Sessions (`viem_diff_session_create`, `_sync`,
  `_set_aligned`, `_corresponding_line`, `_sync_scroll`, `_info`,
  `_destroy`),
  `viem_diff_clear_view`, `viem_core_copy_saved_source`; owned results for
  worker-thread loads (`viem_diff_load_base`, `viem_diff_list_files`,
  `viem_diff_list_branches`, `viem_diff_result_*`); cancellation tokens
  (`viem_diff_cancellation_*`). Settings: `config.json` gains
  `diff.alignSides`, `diff.lineNumbers` (default true) and an optional
  `code.lineNumbers`. Tests: `src/core/ffi/tests/diff_tests.rs`; the ABI
  checker asserts the new constants and signatures.
- [~] 5. macOS frontend (built and covered by native tests; not yet tried
  by hand):
  - `src/mac/AppShell/EVDiffMode.swift`: protocols (`EVDiffBackend`,
    `EVDiffSessionControlling`, `EVDiffLineNumberControlling`), `EVDiffBase`,
    `EVDiffFile`, `EVDiffBaseLoader` (worker-thread C ABI calls),
    `EVDiffSplitView`, `EVDiffToolbar` (title-bar accessory: base popup,
    Refresh, paired previous/next arrows before the file popup,
    Align Sides) and `EVDiffModeController` (per window: default base, file
    list, save review before moving files, line-number settings).
  - `EVDocumentWindowController.swift`: `EVDiffModeHost` conformance, Diff
    menu actions and validation, active-document hook, line-number toggles
    saved to `diff.lineNumbers` or `code.lineNumbers`.
    `EVMenuBuilder.swift`: the Diff menu right after File.
    `EVConfigurationStore.swift`: diff and Code line-number settings.
  - `src/mac/Editor/Sources/EVCoreDiffMode.swift`: backend conformance
    (`makeDiffBase` builds a read-only, non-modifiable Code buffer with the
    document's language; `beginDiff`), `EVCoreDiffSession` (shows its live
    view as Code with `viem_core_view_set_display` and gives that view back
    what it showed when the session ends; the buffer's format and other
    views never change; protects a deleted file's blank side, syncs in
    `noteSourceChange`, mirrors vertical scrolling while aligned). Mirroring
    uses `viem_diff_session_sync_scroll` to reconcile the shared range and
    vertical offset as either view scrolls or refines its layout.
    Diff windows (`EVDocumentWindowController.isDiffWindow`) create every
    pane's view with `VIEM_VIEW_DISPLAY_DIFF`.
  - Tests: `src/mac/Editor/Tests/EVDiffModeTests.swift`;
    `EVMenuBuilderTests` checks the Diff menu's position and first item.
- [x] 6. Windows frontend. `src/win/Shell/DiffMode.cs` owns the window’s
  comparison and toolbar. `src/win/Core/DiffComparison.cs` synchronizes the
  two editor views, and `DiffSources.cs` loads cancellable bases and lists.
  Run the Windows UI checks with `scripts/test-win.ps1 -Suite DiffMode`.

Second phase (folder diffs, change navigation, scrollbar marks, collapsed
context), built in this order:

- [x] 7. Change navigation and scrollbar marks. Core:
  `DiffSession::navigate_change` (picks the change relative to the new
  caret, places the caret with `CoreEvent::PlaceCursor`, then positions the
  new view and the base view with `materialize_requested_viewport`, retrying
  while heights refine) and `DiffSession::scrollbar_marks`;
  `crate::diff::DIFF_CONTEXT_LINES`; `code_style::diff_line_background`.
  ABI: `viem_diff_session_navigate`, `viem_diff_session_scrollbar_marks`,
  `viem_diff_line_colors`. macOS: Previous/Next Change toolbar buttons with
  drawn template icons (`EVDiffToolbar.changeIcon`),
  `EVCoreDiffSession.navigateChange` (suppresses mirroring while both views
  refresh), marks refreshed from `diffPresentationDidRefresh` when the layout
  or extent changes, drawn by `EVDocumentScrollbars.setChangeMarks` (legacy:
  in the knob slot; overlay: a paint-only view under the knob overlay).
- [x] 8. Folder diffs. `GitRepository::changed_files(kind, scope, …)` adds
  the folder as a literal pathspec (`relative_folder`; the root scopes
  nothing) and `discover` accepts a folder. `ViemDiffBaseRequest` gained
  `scope_path`; unsaved buffers join a scoped list only from inside the
  folder. macOS: `EVDiffFolder.menuTitle` (40-character left clip), the
  Diff menu's directory item retitled in `menuNeedsUpdate`,
  `EVDocumentWindowController.diffFolder(_:from:)` and `chooseDiffFolder`
  (window actions, with app-delegate fallbacks when no window is open),
  reusing a pristine untitled window through `captureUntitledReplacement`,
  and `EVDiffModeController.enable(folder:files:)`, whose `scope` follows
  base changes and Refresh. Tests: `EVFolderDiffTests` (temporary git
  repositories; documents open through `folderDiffDocumentOpener` because
  the test host registers no document types).
- [x] 9. Collapsed context in the core and both native frontends.
  - Core diff: `DiffState::collapsible_runs` (`src/core/diff/presentation.rs`)
    lists the equal runs less `DIFF_CONTEXT_LINES` of context beside each
    change. `DiffSession` keeps `collapsed`, the opened runs by base range
    (they survive edits that leave the lines equal) and the runs collapsed at
    the last install; `set_collapsed` and a new session close every opened
    run. `SidePresentation::collapsed` holds each side's hidden ranges.
  - Layout: `ViewLayout` keeps the hidden runs in an `ElidedLines`
    (`src/core/layout/elided.rs`), shifted through local edits and cleared
    by other document changes; every change that shows lines returns them
    so they get estimated heights again. Each is one exact
    zero-height run of `ViewHeightIndex` (`set_hidden_range`), restored after
    every height invalidation. A layout job whose region crosses hidden runs
    captures each shown segment separately (`CapturedLayoutInput::Segmented`)
    and joins the results across one zero-height `RegionalHardLineLayout`
    stand-in per run (`elided`), which the regional cache never stores, so
    hidden lines are never copied, styled, shaped or visited one by one.
    Viewport overscan and growth, input layout and prelayout count shown
    lines (`visible_line_count`, `step_visible_lines`).
  - The divider is margin on the neighbouring shown line, like filler: the
    bottom margin of the line before the run, or the top margin of the line
    after a run at the start of the file, which then lays out as the
    document's first line (`starts_document`); a line before a run reaching
    the end lays out as the last (`ends_document`). `DiffLayoutInput`
    carries each line's filler and divider as one `DiffMargin`, and the
    divider height (one default row); `BlockBoxStyle::collapsed_divider`
    carries the band from the **Collapsed
    context** style (`StyleId::diff_collapsed_context`), drawn as
    `DecorationKind::CollapsedContext` and exported with
    `VIEM_LAYOUT_DECORATION_COLLAPSED_CONTEXT` beside the background or
    border bit, so frontends paint it like any block box.
  - Caret entry: every immediate layout and direct caret reveal first opens
    a hidden run under the caret (or a search preview's destination) in that
    view and drops its divider (`Core::open_collapsed_at_caret`), so no
    caret geometry is requested for a hidden line; the session takes those
    runs on its next sync and opens them on both sides. On a session's first
    install or explicit collapse toggle a Normal-mode caret inside a collapsing
    run moves to the nearest line beside it instead. Ordinary synchronization,
    including an edit that makes the caret's lines equal, keeps its run open. A viewport anchored in
    a newly hidden run is anchored after it, with its divider just above.
  - ABI: `VIEM_DIFF_SESSION_COLLAPSED` (create flag and info),
    `viem_diff_session_set_collapsed`, `viem_diff_session_open_collapsed`
    (the run whose divider borders a line) and
    `viem_diff_view_opened_context` (whether a caret opened a run since the
    last sync). Settings: `diff.collapseContext`, default true.
  - macOS: a Collapse Context toggle (`EVDiffToolbar.collapseIcon`) left of
    the change buttons and in the Diff menu, applied to every pair and
    saved; `EVCoreDiffSession` syncs after a frame whose caret opened a run
    and after divider clicks, which `EVEditorView` hit-tests.
  - Windows uses the same session flags and settings. The Diff menu and toolbar
    toggle the current comparison. A divider click or caret entry in either
    pane opens the corresponding region in both panes.
  - Tests: `src/core/diff/presentation.rs` (runs) and
    `src/core/coordinator/diff_tests.rs` (both sides, aligned, unaligned and
    unwrapped; divider geometry and scrollbar marks; clicks and toggling;
    `j`, `:N`, search and base-side carets; caret placement; typing beside a
    run against a fresh diff; edits and undo reaching hidden lines; a
    million-line document caching and capturing only shown lines);
    `EVDiffModeTests` on macOS (both sides, divider clicks, caret entry and
    the toolbar toggle). On Windows, run
    `scripts/test-win.ps1 -Suite DiffCollapsedContext,DiffMode` for native
    pointer routing, caret entry, menu and toolbar controls, and persistence.

### Next steps

1. Try the macOS app by hand (`make run`): Diff menu (including Diff
   <directory> and Diff Folder…), toolbar, file navigation and its save
   review, Refresh, Choose Base File, Align Sides, Previous/Next Change,
   scrollbar marks, line-number memory, and leaving diff mode from a
   Markdown document.
   Automated coverage: `scripts/test-mac.sh --filter 'EVDiffModeTests'`.
   Two earlier full runs on
   2026-11-07 hung in the swift-testing phase inside Core Text font matching
   (a font-registry XPC reply that never arrived); later full runs of both a
   clean HEAD checkout and this branch completed, so that stall was
   environmental rather than caused by diff mode.
2. Apply the saved `code.lineNumbers` when a view enters Code outside diff
   mode (today it is applied when leaving diff mode and saved on explicit
   toggles).


### Implementation notes

- Switching files is fast because little is rebuilt:
  - A git base load is one `git cat-file --batch` round trip from the file's
    own folder (`:./name`, `HEAD:./name`, `<branch>:./name`) with
    `check-attr` and `config` running beside it, and no repository
    discovery (`GitRepository::load_file`; about 20 ms, against about 85 ms
    for discovery plus four sequential processes). Paths with a newline
    fall back to discovery.
  - `EVDiffBaseCache` keeps up to eight loaded bases (64 MiB) per window and
    shares in-flight loads. Selecting a file starts its load while the
    document opens; after each comparison the previous and next files'
    bases are prefetched. Refresh, a new base and a new folder scope discard
    it, matching the rule that the base stays fixed while diff mode is open.
  - The base buffer, its surface and the split view are reused: the base
    backend is refilled in place (`makeDiffBase(source:reusing:)` calls
    `read`, which swaps a new core under the existing surface).
  - On macOS, measured on a 28 KB Rust file: about 66 ms from choosing a prefetched
    file until both sides show it, all on the main thread, of which about
    35 ms is building the base buffer's new core, 16 ms starting the
    comparison (diff plus layout of both sides) and 8 ms ending the
    previous one. Syntax colours for the base arrive asynchronously.
  - Windows retains the two Win2D panes and their gutter surfaces. It opens
    the live document and prepares the base concurrently, configures both
    replacement views, then installs the pair with its diff styles and line
    numbers in one dispatcher turn. The previous pair remains visible while
    loading. Each window caches at most eight bases totaling 64 MiB and can
    prefetch two neighbouring bases. Live views and file contents are reopened
    through the normal document, recovery and unsaved-change paths.
  - The Windows `DiffMode` test switches twice through three changed 650-line
    Rust files. It records milliseconds to a completed frame in
    `*.diff-switch-ms.txt` next to the test report and checks that the first
    frame showing either file includes the text and gutters on both sides.
    On the Windows x64 test machine, the six-switch median for these 23 KB
    files went from 486 ms to 226 ms. The first Rust file still took 485 ms
    on the updated build. These are observed timings, not test thresholds.

- Code projections publish one block per hard line, so a diff line style can
  replace that line's paragraph style in the cascade without touching source.
- Search highlighting is the model for view-local presentation: matches are
  stored in `ViewLayout` keyed by document and revision, threaded into
  `DocumentLayoutStyles::resolve_region_for_presentation`, and included in the
  paragraph style cache key.
- The diff compares decoded hard lines, so line-ending differences between
  the base and the buffer never show as changes; git's checkout conversion
  still runs so the base pane's bytes match the working tree.
- Renames: the host loads a renamed file's base from `ChangedFile::base_path`.
  Copies are listed as added files whose base is the copy source.
- Listing changed files runs `git diff`, which may run clean filters the user
  configured (such as Git LFS) when it compares working-tree content. Base
  contents never do: they are read with `git cat-file blob`.
- Typing within an added line or a line with a stable base pairing can reuse
  the comparison in the first layout of the edited frame. The live view keeps
  at most one paired base line, up to the inline comparison limit (16 KiB).
  Splitting a line within a replacement rechecks the gap between surviving
  pairs. A line that becomes equal again can split the replacement into two
  hunks. A large replacement without established pairs can still require
  comparing the whole changed block. The base pane refreshes when its own
  geometry or viewport changes.
- Filler height is the measured default Code row with the base paragraph's
  line spacing, and balancing adds whatever wrapping
  needs beyond it. Balance follows the heights each side has now: a wrapped
  line one side has measured is balanced against the other side's estimate
  until that side measures it, which then moves the filler once. A change
  with lines measured on one side only is balanced the same way.
- Balancing costs one margin per unchanged line whose sides wrap
  differently, so after the sides are given different widths each sync
  rebuilds that many margins (like the per-hunk work it already does). A
  regrouping of either side's heights, such as a full relayout, compares
  every line once.
- A session is created synchronously from both cores' current documents,
  so a very large initial diff blocks the calling thread within the work
  budget. Moving the first diff to a worker needs a snapshot-based create.
- `include/viem_core.h` and `src/core/ffi.rs` use CRLF line endings; edit
  them in binary mode (or with tools that preserve CRLF).
- `Document::layout_change_chain` exposes the bounded formatted change of
  recent transactions; the diff session uses it to update incrementally and
  falls back to a full diff for anything unbounded (history navigation,
  reprojection).
