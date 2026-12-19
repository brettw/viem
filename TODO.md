# Speed up editor startup

## Windows startup investigation

Windows x64, `1f0a829a`, December 16, 2026. This investigation covers
ordinary files, Git diffs and Markdown Preview. The macOS measurements
below are historical and come from a different machine.

### Priorities from the original measurements

1. **Start the first file and Git work while WinUI builds the window.** Done
   in [launch preparation](src/win/Shell/LaunchPreparation.cs).
   Extending the title bar originally took 263 ms. The
   [title bar follow-up](#follow-up-on-the-windows-title-bar) uses part
   of that time for menus and window placement. The
   [first pane](#follow-up-on-the-first-windows-pane) now uses it for
   the document input control too. [Pane and toolbar preparation](#follow-up-on-windows-pane-measurement-and-toolbars)
   overlaps the vertical scrollbar, diff controls and Markdown toolbar
   with graphics initialization. [Recovery and recent files](#follow-up-on-windows-recovery-and-recent-files)
   covers the disk work that still follows the open decision.
   Keep the window, dialogs, live views and publication on the UI thread.
   Give workers immutable inputs and discard stale results.
2. **Install the diff before presenting either pane.** Done in
   [diff setup](src/win/Shell/DiffMode.cs) and
   [pane attachment](src/win/Editor/EditorPane.cs). The initial comparison
   keeps the split in place and waits for syntax on the final viewports.
   [Diff syntax preparation](#follow-up-on-windows-diff-syntax) starts
   both parsers while WinUI builds the window.
3. **Finish setup before refreshing an ordinary view.** Implemented in
   [pane attachment](src/win/Editor/EditorPane.cs) and
   [launch preparation](src/win/Shell/LaunchPreparation.cs). The first
   refresh includes wrap, zoom and line numbers. Eligible Code files
   start syntax analysis while WinUI builds the window. [DirectWrite
   shaping](#follow-up-on-windows-directwrite-shaping) now shares the
   ink measurement session across fragments in a batch. [Background
   work](#follow-up-on-windows-background-work) covers highlighting and
   repeated layout after the first draw.
4. **Keep Preview's single layout export and draw.** Implemented in
   [process startup](src/win/Program.cs) and the
   [formatting toolbar](src/win/Shell/FormattingToolbar.cs). The primary
   process starts file preparation during WinUI initialization. Preview
   updates the toolbar once at attachment and builds paragraph menu rows
   and the table picker on first use.

### Follow-up on overlapping document preparation

Compared with `cea650db` in five randomized pairs per case, using the same
Release core, warm caches, isolated profiles and draw endpoints described
below. Before and after are medians in ms from process start. Savings are
the median of the five paired differences. The new build won all 25 pairs,
with substantial variation on smaller files.

| First useful draw | Before | After | Saved | Savings in run order |
|---|---:|---:|---:|---|
| C++, 5,000 lines | 834 | 805 | 36 | 42, 48, 36, 3, 7 |
| Distant C++ changes, both panes | 1,519 | 1,295 | 224 | 160, 224, 434, 135, 245 |
| Folder, 256 changes, syntax off, both panes | 1,466 | 1,252 | 245 | 330, 213, 215, 245, 261 |
| Preview, 5,000 mixed lines | 879 | 724 | 125 | 7, 249, 155, 117, 125 |
| Preview, 50,000 mixed lines | 1,493 | 993 | 446 | 446, 528, 405, 562, 380 |

The interval from entering `OpenPath` to configuring the new document
fell from 21 to 3 ms for C++ and from 68 to 3 and 623 to 213 ms for the
two Preview cases. Both kept one geometry export and one draw. Median
peak working set for large Preview rose from 277 to 282 MiB. Recovery
discovery still runs at handoff so a newly created slot can prompt.
Blocking opens wait for the completion pipe. Later arguments stay lazy.

File diff listing started at 77 ms instead of 1,037 ms. The prepared base
was ready at 315 ms. Keeping the launch guard through live pane attachment
prevented focus from starting another lookup. All five launches used one
listing and one base read, with all 12 visible rows colored on each side
of the installed comparison. Median editor draws through that pair fell
from seven to five. The initial live draw alone barely changed. Folder
launches overlap the scoped listing and still open the selected file
through the usual comparison path. Local reports are under
`target/windows-validation/overlap-cea650db/final/` until build cleanup.

### Follow-up on presenting the installed comparison

December 17, 2026. Five randomized pairs per case against `2ac69dcb`
with warm caches, isolated profiles and the same Release x64 core.
Times are median ms from process creation through the later of the two
Win2D draws of the installed comparison. Savings are paired by round.
The new build won all 30 pairs.

| Diff, both panes | Before | After | Saved | Savings in run order |
|---|---:|---:|---:|---|
| Close C++ changes, collapsed | 1,331 | 987 | 330 | 319, 405, 344, 193, 330 |
| Distant C++ changes, collapsed | 1,320 | 952 | 366 | 401, 320, 368, 366, 294 |
| 249 C++ changes, expanded | 1,328 | 961 | 346 | 346, 368, 464, 263, 280 |
| Distant changes, collapsed, syntax off | 1,192 | 878 | 317 | 317, 396, 328, 192, 142 |
| Folder, 256 changed files | 1,270 | 921 | 369 | 369, 304, 376, 399, 274 |
| Same folder, syntax off | 1,248 | 866 | 375 | 406, 352, 370, 375, 382 |

All 30 launches created two views and kept the split. Both canvases
resized for gutters before sync and first drew at 676 DIP. Neither pane
waited for syntax before comparison creation or drew before installation.
Median draws through the pair fell from five to two and refreshes from
24 to two. In 29 runs the panes aligned once and each exported geometry
once. In one close diff the base reached the 100 ms syntax deadline.
Two more base exports and alignments ran before its first draw.

Hunk counts, alignment, collapse state, first lines and viewport geometry
matched the control. Every nonempty visible row had color on both sides
with highlighting enabled and none did with it disabled. Preparing syntax
as soon as Git listed the first file fixed late folder coloring in all five
runs. The live pane can still appear alone after 1.5 seconds or immediately
for a dialog or error.

With syntax off, the 200 ms after both draws still had a median of 26
fresh exports and two command-list rebuilds. Both medians were zero with
highlighting on. See the background notifications investigation below.
Local reports are under `target/windows-validation/diff-2ac69dcb/verified/`
until build cleanup.

### Follow-up on ordinary file opens

December 17, 2026. Five randomized pairs per case against `7285463c`
with warm caches, isolated profiles and Release x64 NativeAOT builds,
each with its matching core. Times are median ms from process creation
through the first Win2D editor draw, or both installed panes for the diff.
Saved is the median of the paired differences. Text and diff timings
varied too much to infer a speedup.

| First useful draw | Before | After | Saved | Savings in run order |
|---|---:|---:|---:|---|
| C++, 5,000 lines | 799 | 583 | 206 | 158, 258, 217, 168, 206 |
| Same with line numbers | 755 | 599 | 167 | 196, 137, 116, 248, 167 |
| Same with syntax off | 716 | 651 | 47 | 47, 30, 56, 129, 11 |
| Same bytes as Text | 664 | 673 | 1 | 7, −146, −43, 23, 1 |
| One-line C++ | 656 | 611 | 18 | −6, 18, 10, 71, 122 |
| Preview, 5,000 mixed lines | 785 | 725 | 60 | 64, 60, 21, 100, −69 |
| Distant C++ changes, collapsed, both panes | 957 | 901 | 21 | 21, −90, 112, 98, −11 |

Eligible Code opens now queue syntax work for the first 100 lines,
capped at 8 KiB, while WinUI builds the window.
The first view still checks coverage with the usual 100 ms grace period.
For highlighted C++, median foreground syntax time fell from 109 to
0.07 ms and median peak working set from 197.5 to 191.6 MiB. All 18
nonempty rows had color on the first draw in all ten launches with
and without numbers.

Every ordinary launch now took one pane refresh, one fresh geometry export
and one editor draw. C++ previously took six refreshes (seven with numbers)
and two exports. Numbered launches also avoided two more exports and a
command-list rebuild in the next 200 ms. Three extra pairs with wrapping,
numbers and 150% zoom kept the same geometry and colored all 12 rows.
Preview toolbar refreshes fell from six to two.

Heading choices now populate on menu validation in Preview. In three
additional pairs per case, median time from expanding Insert through its
last item loading went from 34 to 35 ms in Code and 67 to 61 ms in Preview.
Total menu validation time in Preview rose from 2 to 13 ms. All six
heading choices were available on first open. Local reports are under
`target/windows-validation/single-7285463c/{paired,menus}/` until build cleanup.

### Follow-up on Markdown Preview

December 17, 2026. Five randomized pairs per case against `e61f66f3`,
with isolated profiles, warm caches, Release x64 NativeAOT builds and the
same Rust DLL. Before and after are medians in ms from process creation
through the first Win2D editor draw. Saved is the median of the paired
differences. The new build was faster in 30 of 40 pairs across the first
eight cases. The last three rows check other launch settings.

| First draw | Before | After | Saved | Savings in run order |
|---|---:|---:|---:|---|
| Mixed, 100 lines | 704 | 671 | 14 | 13, 73, −16, 14, 62 |
| Mixed, 5,000 lines | 677 | 632 | 45 | 71, 95, 45, 45, −7 |
| Mixed, 25,000 lines | 679 | 615 | 69 | 1, 62, 70, 88, 69 |
| Mixed, 50,000 lines | 925 | 855 | 108 | 110, 108, 70, 8, 118 |
| Markdown demo | 755 | 657 | 98 | 118, −2, 98, 111, 41 |
| Prose, 5,000 lines | 704 | 609 | 90 | 35, 90, 99, −10, 118 |
| Tables, 5,000 lines | 677 | 664 | 31 | −110, 31, −87, 78, 38 |
| C++ fences, 5,000 lines | 684 | 689 | −13 | −13, 129, −43, −5, −34 |
| Mixed, 5,000 lines, toolbar hidden | 655 | 615 | 33 | 33, 14, 91, 44, 27 |
| Mixed, 5,000 lines, no config | 716 | 642 | 61 | 61, 154, 37, 115, 3 |
| Mixed, 5,000 lines, Preview off | 812 | 793 | 20 | 32, 20, 25, −81, −27 |

Tables and fenced code varied enough to warrant ten more pairs each.
Across all 15 pairs, tables opened faster in ten and saved a median
31 ms. Fenced C++ opened faster in seven and took a median 5 ms longer.
The latter spent 28 ms less initializing the pane and 14 ms less on
the toolbar, but title-bar setup took 25 ms longer. There was no
consistent improvement in first draw for fenced code.

The primary process starts the first file as soon as the preferences
worker has read the profile. If the shell is ready before Preview, the
dispatcher builds the collapsed toolbar while projection finishes.
File version checks and recovery prompts still precede publication.
The pane updates the title and toolbar together when ready. The current
paragraph label and buttons update immediately, while sorting and native
menu item creation wait until the paragraph selector opens.

Across the 40 Preview pairs, document creation started at 35 ms instead
of 66 ms. All five 50,000-line launches finished building the toolbar
before the file was ready. From file handoff to first draw, that case
fell from 276 to 210 ms. Median peak working set went from 277.5 to
277.0 MiB.

All 40 kept one initial view layout, one fresh geometry export, one
command list and one draw, with matching geometry and colored row counts.
In the next 200 ms both builds rebuilt the command list once for the
demo and the 100-line file. Neither resized the editor. The demo sometimes
exported geometry twice during that interval (two runs before, three after).

Toolbar refreshes through first draw fell from two to one, taking 4.0 ms
instead of 18.2 ms. Hidden toolbars and source mode had none. In five
extra pairs on the 5,000-line mixed file, the first paragraph menu took
60 ms to open instead of 50 ms, measured from `ShowAt` to `Opened`.
All 14 rows loaded with one checked in both builds.

An initial experiment prepared the shared Win2D device on the dispatcher
only while waiting for a projection. The 50,000-line file saved a median
60 ms in five pairs. At 25,000 lines the document was ready before the
window needed it. All five launches were slower (median 22 ms) despite
spending 13 ms less on toolbar updates. Starting Win2D on a worker during
title-bar setup also cost time. Across 35 pairs on the seven smaller
inputs, the title bar took a median 46 ms longer and pane initialization
saved 33 ms. First draw was 7 ms later.

The revised [launch preparation](src/win/Shell/LaunchPreparation.cs)
starts device creation on a worker just after title-bar setup for ordinary
Markdown files. It overlaps window placement, menus and activation.
[Win2D's shared device lookup](https://github.com/microsoft/Win2D/blob/winappsdk/main/winrt/lib/drawing/CanvasDevice.cpp#L137-L187)
holds a weak reference and checks for device loss. Preparation keeps the
device alive through attachment. The dispatcher still acquires the current
device from Win2D and owns all controls and drawing. The worker finished
before pane initialization in all 40 Preview runs. Device preparation
took 39 ms and pane initialization dropped from 44 to 15 ms.

Three extra runs started a second process in the same profile 47–94 ms
after launching the 50,000-line file. In all three, the primary process
drew the forwarded file. Only the initial file had a speculative read
and each document was created once. Local reports are under
`target/windows-validation/preview-e61f66f3/` until build cleanup.

**Large document breakdown.** Five in-process opens per fixture in an
instrumented Release copy of the Rust reader. Times are medians in ms.
The input bytes were already in memory. The rows show selected phases
and exclude Windows setup, configuration, layout and drawing.

| Reader phase | 5,000 mixed lines | 50,000 mixed lines |
|---|---:|---:|
| Detect and decode | 0.1 | 0.5 |
| Normalize line endings | 1.5 | 14.5 |
| Parse block syntax and map to source | 3.3 | 32.7 |
| Quote and list context | 3.9 | 43.0 |
| Paragraph flow | 6.6 | 78.6 |
| Project lines, including inline parsing | 18.3 | 215.6 |
| Build run stores | 1.5 | 15.6 |
| Install line and table indices | 0.2 | 2.5 |
| Attach source containers | 5.2 | 67.6 |
| Assign initial block and line identities | 3.1 | 41.4 |
| Opening statistics and history setup | 3.0 | 37.1 |
| Total document creation | 48.5 | 562.3 |

The line loop in [project_markdown_lines](src/core/document/projection.rs)
was the largest cost. See the [follow-up](#follow-up-on-large-markdown-preview)
for measurements after optimizing inline parsing and source mapping.

### Follow-up on Win2D device preparation

The [launch worker](src/win/Shell/LaunchPreparation.cs) now prepares
Win2D for ordinary files and Git diffs at the same point as Preview,
just after title-bar setup. A bare `--diff` can start with only a Git
listing. Both panes use the same shared device. Empty and blocking
launches skip preparation.

December 18, 2026. Randomized pairs against `775b9bce` with warm caches,
isolated profiles, Release x64 NativeAOT builds and the same Rust DLL.
Times are median ms from process creation to the first editor draw or
the later of the two draws of the installed diff. Saved is the median
of the paired differences. The Markdown control already prepared Win2D.

| First useful draw | Faster pairs | Before | After | Saved | Savings in run order |
|---|---:|---:|---:|---:|---|
| C++, 5,000 lines | 10/10 | 608 | 591 | 29 | 0.4, 33, 61, 7, 52, 5, 59, 38, 25, 14 |
| Same with line numbers | 3/5 | 605 | 605 | 10 | −39, 39, 29, −1, 10 |
| Same bytes as Text | 8/10 | 667 | 622 | 39 | 70, 2, −6, 14, −34, 43, 45, 65, 103, 35 |
| One-line C++ | 4/5 | 646 | 578 | 16 | 16, −4, 7, 96, 80 |
| Distant C++ changes, collapsed | 5/5 | 910 | 880 | 23 | 62, 20, 28, 23, 10 |
| Same with syntax off | 5/5 | 889 | 787 | 49 | 126, 134, 49, 22, 42 |
| Folder, 256 changes | 13/20 | 895 | 864 | 32 | −3, −21, 129, −8, −22, 44, 40, 44, −1, −15, 24, 23, 76, 61, 24, 118, −23, 66, 40, 40 |
| Bare `--diff` in the same folder | 8/10 | 885 | 867 | 19 | 24, −34, 10, 14, −16, 73, 3, 32, 66, 61 |
| Preview, 5,000 mixed lines | 3/5 | 641 | 642 | 3 | 83, 3, −10, −89, 39 |

Across the 70 newly eligible launches, device preparation took a median
30 ms and finished at least 101 ms before first-pane initialization.
For ordinary files that initialization fell from 45 to 14 ms and for
file diffs from 49 to 13 ms. Median paired savings to first draw were
27 and 35 ms respectively. Median peak working set for 5,000-line C++
rose from 192.1 to 196.0 MiB. File diffs went from 167.5 to 167.3 MiB.

In folder diffs the interval around the asynchronous file read fell
from 38.5 to 5.8 ms, while first-pane initialization grew from 13.5 to
18 ms. The explicit folder path won four of the first ten pairs. One
base pane reached the 100 ms syntax deadline and showed color on six
of 12 rows at first draw. The next draw colored all 12 rows 71 ms later.
Ten additional pairs all had full color at first draw. Across both
folder commands, the median paired saving was 24 ms including the wait
for all visible rows to have color.

All ordinary files kept one refresh, geometry export and draw. All diffs
drew each pane once through the first pair, with matching viewport
geometry and hunk counts. Syntax-off diffs still had a median 25 fresh
exports in the next 200 ms. Local reports are under
`target/windows-validation/win2d-775b9bce/` until build cleanup.

### Follow-up on Windows theme preparation

[Preferences](src/win/Shell/PreferencesThemes.cs) captures the three
style families together so a change in a parent family also invalidates
its dependents. Palette-only changes can reuse identical style data.
The primary launch prepares Code defaults and the status bar's Text
stylesheet during window setup. The dispatcher still resolves fonts,
applies global Code styles and checks the core's Code revision before
reusing them. A second diff pane no longer needs to serialize the theme.

December 18, 2026. Randomized pairs of Release x64 NativeAOT launches against
`3a4dbab8` with the same Rust DLL, isolated profiles and warm caches.
Times are median ms from process creation through the first editor
draw or both draws of the installed comparison. Saved is the median
of the paired differences. The last column counts UI-thread time spent
resolving status styles, attaching theme defaults and handling overrides,
counting nested calls once.

| First useful draw | Faster pairs | Before | After | Saved | UI theme work, before → after |
|---|---:|---:|---:|---:|---:|
| C++, 5,000 lines | 8/10 | 579 | 554 | 23 | 25.0 → 7.6 |
| Same bytes as Text | 5/10 | 628 | 623 | 1 | 33.7 → 14.7 |
| Distant C++ changes, collapsed | 7/10 | 905 | 877 | 32 | 32.3 → 7.7 |
| Folder, 256 changes | 6/10 | 859 | 853 | 3 | 38.7 → 10.8 |
| Preview, 5,000 mixed lines | 6/10 | 652 | 646 | 14 | 33.8 → 18.9 |
| Preview, 50,000 mixed lines | 8/20 | 850 | 833 | −2 | 49.6 → 41.4 |
| C++, Paper | 5/5 | 550 | 528 | 23 | 17.4 → 4.4 |
| Distant changes, Midnight | 4/5 | 928 | 842 | 97 | 33.1 → 7.7 |
| C++, startup font and spacing overrides | 4/5 | 681 | 659 | 47 | 64.2 → 37.7 |
| C++, fresh profile | 2/5 | 545 | 568 | −5 | 24.6 → 7.8 |

The new build won 55 of 90 pairs. Median paired savings were 14 ms
to first draw and 18 ms of UI-thread theme work. Building the combined
input took 0.4 ms. The worker took 20 ms and finished at least 215 ms
before the status bar needed its sheet on every launch. If preparation
is late or fails, the UI can resolve the current theme immediately.

Foreground context builds fell from three to zero for C++ and Text,
five to zero for diffs and three to one for Preview. Markdown builds
its own context on first use. Theme setup for the second diff pane
fell from 6.9 to 0.02 ms. Each unchanged theme needed one
combined serialization and one global Code install. The two startup
overrides (`guifont` and `linespace`) each triggered a new serialization
and install as intended.

Large Preview showed no clear first-draw improvement. Paired savings
were −31 and +52 ms in the two five-pair batches and +17 ms in ten
isolated pairs. File preparation took 614 and 608 ms, respectively,
in the old and new builds across all 20 pairs. It outlasted status bar
setup in every run. The earlier projection profile remains relevant.

Both builds drew once per editor pane. Visible color counts, viewport
geometry and hunk counts matched in every pair. Two of 25 diffs per
build needed a third geometry export. Median peak working set across
the full set went from 196.1 to 196.3 MiB. The default theme's combined
input and cached Code and Text contexts total 163 KiB across both
diff panes. Preview adds 84 KiB. Local reports are under
`target/windows-validation/theme-3a4dbab8/` until build cleanup.

### Follow-up on the Windows title bar

December 18, 2026, Windows 10 build 19045, 150% scaling, RTX 2060 SUPER.
The long call is `ExtendsContentIntoTitleBar = true`. In three diagnostic
launches, 203 of 259 UI thread samples during caption setup showed a
critical section wait inside `D3D11CreateDevice`, called by
`Microsoft.UI.Windowing.Core`. Separate samples of Viem's other threads
showed WinUI initializing the NVIDIA driver while the UI and compositor
waited in Direct3D. The drag region took about 0.1 ms to register.
The size of this wait may vary with the graphics driver and Windows version.

[Window setup](src/win/Shell/EditorWindow.cs) now builds the menus and
restores the outer frame while WinUI prepares graphics. Both operations
stay on the dispatcher. The window then extends its title bar, sets the
drag region and starts the Win2D worker, all before activation.
The new `window.extendTitleBar` timer isolates the setter. The interval
from `window.attachContent` to `window.chromeReady` now includes menus and
placement, so compare total window construction and first draw across builds.

[WinUI sets transparent button backgrounds](https://github.com/microsoft/microsoft-ui-xaml/blob/fce9db16349395cd9617ed8dc08ab40df1f46415/src/dxaml/xcp/components/WindowChrome/CWindowChrome.cpp#L65-L87)
when it first extends the title bar. Viem checks the current colors
before writing and keeps the [default standard height](https://learn.microsoft.com/en-us/windows/windows-app-sdk/api/winrt/microsoft.ui.windowing.appwindowtitlebar.preferredheightoption?view=windows-app-sdk-2.0).
In four randomized rounds of eight startup variants, the old redundant
height and background writes cost a median 8 ms. All 32 C++ launches
had a 48 px caption, a 207 px right inset and the same canvas geometry.
Resolving status fonts before extending the title bar reduced the setter
to 100 ms but introduced a 124 ms font wait. Starting Win2D before
WinUI made device preparation take 251 ms instead of 28 ms.

Six randomized pairs per input against `e5e9e18c`, Release x64 NativeAOT,
same Rust DLL, warm caches and isolated profiles. Times are median ms
from process creation to the first editor draw or both draws of the
installed comparison. Saved is the median of paired differences.

| First useful draw | Faster pairs | Before | After | Saved |
|---|---:|---:|---:|---:|
| C++, 5,000 lines | 4/6 | 553.5 | 539.2 | 14.4 |
| Same bytes as Text | 5/6 | 613.5 | 558.5 | 55.1 |
| Distant C++ changes, collapsed | 4/6 | 863.2 | 842.8 | 5.6 |
| Same diff, syntax off | 5/6 | 762.7 | 740.7 | 48.6 |
| Folder, 256 changes | 3/6 | 830.5 | 813.4 | 6.4 |
| Preview, 5,000 mixed lines | 5/6 | 682.1 | 620.7 | 60.7 |
| Preview, 50,000 mixed lines | 3/6 | 822.7 | 815.5 | −0.4 |

Window construction improved in 35 of 42 pairs, saving a median 23 ms.
Placement fell from 6.6 to 2.3 ms and applying window preferences from
7.1 to 2.9 ms. The title bar setter still took 253 ms. First draw
improved in 29 pairs, saving a median 22 ms. Folder diff and large
Preview showed no clear win. Preparing the large Markdown file took
605 and 617 ms respectively and finished after activation in all 12 runs.

Both builds drew once per pane through first display. Geometry, visible
color counts and hunks matched in all pairs. Two of 18 updated diffs
refreshed the base again after a 100 ms syntax wait, with unchanged
dimensions and no extra draw. Median peak working set was 194.6 MiB
in both builds. Local reports are under
`target/windows-validation/title-e5e9e18c/` until build cleanup.

### Follow-up on Windows diff syntax

The first diff sync already requests both visible ranges with a shared
100 ms deadline. Most of the wait came from starting the parsers late.
In three randomized rounds of the distant collapsed C++ diff, the median
combined foreground wait was 93 ms with filename hints alone, 95 ms
with early analysis of just the live document, 17 ms with just the base
and 0.8 ms with both.

[Launch preparation](src/win/Shell/LaunchPreparation.cs) now sends the
same initial request as an ordinary Code open to both private documents.
It covers at most 100 lines or 8 KiB. For a folder, Git's first listed
path starts the live and index reads independently. The live side can
still open while the base loads. The first visible changes may be far
outside the initial request. [Diff sync](src/core/coordinator/diff.rs)
still follows the live language after startup commands and requests any
missing visible ranges, excluding collapsed gaps. The deadline is unchanged.

December 18, 2026. Five randomized pairs per case against `97dd5454`
using Release x64 NativeAOT, identical Rust DLLs, isolated profiles and
warm caches. Times are median ms through the later of the two installed
draws. Saved is the median of paired differences. Wait counts time spent
in both foreground syntax calls.

| Highlighted C++ diff | Before | After | Saved | Wait, before → after |
|---|---:|---:|---:|---:|
| Nearby changes, collapsed | 909 | 753 | 156 | 104.9 → 0.1 |
| Distant changes, collapsed | 904 | 755 | 171 | 105.1 → 0.7 |
| 249 changes, expanded | 894 | 794 | 106 | 99.0 → 0.1 |
| Folder, 256 changes | 879 | 776 | 114 | 95.6 → 4.2 |
| Same folder, bare `--diff` | 847 | 747 | 113 | 102.1 → 15.8 |

All 25 highlighted pairs improved. Median paired savings were 132 ms
through both draws and 116 ms from activation. The median wait fell
from 102.1 to 0.7 ms. Only folder launches waited over 2 ms, up to
36 ms. They needed the Git listing before either parser could start.
Both builds colored all 640 nonempty visible rows at first draw. Viewport
geometry, hunk counts and collapse state matched. Each pane drew once.
Five earlier launches needed extra geometry exports before these draws.
Every updated launch exported once per pane. Median peak working set
rose from 178.8 to 179.5 MiB, with the largest difference on expanded
diffs (234.6 to 243.5 MiB).

The controls were mixed. Ordinary C++ saved 3 ms and the folder with
syntax off saved 15 ms in five pairs each. The syntax-off file diff and
5,000-line Preview were slower by 54 ms and 19 ms respectively. Ten
additional pairs each gave a tie and an 8 ms slowdown. Across all 15
pairs per control the median paired slowdowns were 14 ms and 15 ms.
The file diff lost 26 ms through activation and issued no early syntax
requests. Preview's file preparation changed by under 1 ms and always
finished at least 309 ms before activation. The cause of the control
differences remains uncertain. See the [syntax-off follow-up](#follow-up-on-disabled-syntax)
for the separate issue of post-draw geometry exports. Reports are under
`target/windows-validation/diff-syntax-97dd5454/` until build cleanup.

### Follow-up on large Markdown Preview

In five instrumented Release opens of the 50,000-line mixed file, the
inline grammar took a median 47 ms. Of that, 23 ms went to bodies with
no recognized grammar spans. Emitting ordinary characters and finding
the next boundary took 122 ms. Per-character timing inflated the loop
to 290 ms, so these measurements identify costs but overstate the time
available to save.

The shared reader now skips inline parsing when the body rules out
markup, escapes, entities and extended autolinks. It advances through
the existing source mapping in order and seeks when markup skips input.
The first view still uses the complete document, including references
defined after the viewport.

Five randomized Windows pairs per file used the same x64 NativeAOT
executable with the original or updated Release Rust DLL, warm caches
and isolated profiles. Times are medians in ms. Preparation overlaps
window setup. Draw measures process creation through the first editor
draw. Saved is the median paired difference in draw time.

| Preview input | Preparation before → after | Draw before → after | Saved | Faster draws |
|---|---:|---:|---:|---:|
| Mixed, 50,000 lines | 606.5 → 499.5 | 847.6 → 729.5 | 121.5 | 5/5 |
| Unique paragraphs, 50,000 lines | 643.3 → 501.5 | 901.6 → 743.5 | 160.9 | 5/5 |
| Mixed, 25,000 lines | 306.3 → 243.4 | 654.3 → 642.6 | 20.9 | 3/5 |
| Mixed, 5,000 lines | 58.2 → 47.9 | 643.1 → 647.5 | −4.4 | 2/5 |
| Prose | 68.6 → 31.3 | 647.1 → 639.0 | −7.6 | 2/5 |
| Tables | 50.5 → 37.2 | 633.1 → 646.5 | 11.9 | 3/5 |
| Fenced code | 20.2 → 19.6 | 671.8 → 661.4 | 10.5 | 3/5 |
| Markdown demo | 10.2 → 8.5 | 650.8 → 691.5 | −11.5 | 2/5 |

Preparation improved in 39 of 40 pairs. Numbering the repeated paragraphs,
list items and link destinations in the large mixed fixture preserved the
gain. Smaller files showed no consistent first-draw improvement. Both
builds exported geometry and drew once through first display, with matching
geometry and visible color counts in every pair. Median peak working set
changed from 214.4 to 213.7 MiB overall and from 268.1 to 271.7 MiB on
the large mixed file. Local reports are under
`target/windows-validation/markdown-5556ba0e/` until build cleanup.

### Follow-up on disabled syntax

A separate Release trace logged the accepted request range, coverage,
diagnostics and changes to displayed styles. With syntax off, opening
the 167,322-byte C++ file produced 22 publications. One covered the
viewport and 21 came from idle requests in line-aligned chunks of
about 8 KiB. A collapsed diff of the same file produced 48 publications
across both panes. All 70 results reported missing coverage with no
styles, diagnostics or visual changes. Each new range still counted as a
publication and invalidated the presentation.

The [Code coordinator](src/core/coordinator/syntax.rs) now skips visible
and idle analysis when no language is selected. A language change still
publishes the cleared styles to all Code views and retires the previous
diagnostics. Real provider failures with a selected language retain their
normal coverage and notification behavior.

Five randomized pairs per case used the same x64 NativeAOT executable
and compared the Release core from `15713970` with the updated DLL.
Counts below are medians after the first editor draw or both installed
diff draws. The probe recorded about one second after first draw for
ordinary files and 1.8 seconds for diffs. Refresh time sums the measured
pane refresh calls over that interval, including resizes and exports.

| Syntax off | Fresh exports in 200 ms | Fresh exports in full trace after draw | Command-list rebuilds after draw | Refresh time after draw |
|---|---:|---:|---:|---:|
| Distant changes, collapsed | 25 → 0 | 46 → 0 | 3 → 0 | 96.9 → 0 ms |
| Folder, 256 changes | 25 → 0 | 46 → 0 | 3 → 0 | 80.3 → 0 ms |
| 249 changes, expanded | 24 → 0 | 44 → 0 | 3 → 0 | 74.5 → 0 ms |
| Single C++ file | 0 → 0 | 11 → 0 | 1 → 0 | 27.6 → 0 ms |

Across the 15 syntax-off diff pairs, median time through both draws
was 770 ms before and 769 ms after. Eight pairs improved. The first
200 ms lost a median 25 resizes and two command-list rebuilds. Across
the full trace each updated diff exported geometry only once per pane.
The ten highlighted diff pairs retained a median two later exports in
both builds. Their median time through both draws was 773 and 775 ms.
First-frame viewport geometry, color counts, hunks and collapse state
matched across all 40 pairs, including the highlighted single-file and
Markdown Preview controls.

The syntax-off single file drew later in the first five pairs, by a
median 38 ms. Twelve more warm pairs gave eight faster draws and a
median 5 ms saving. Across all 17 warm pairs the median paired slowdown
was 5 ms, with no clear first-draw benefit. A separate 12-pair test
alternated launch order and copied each DLL to the same path before
launch. Both builds then took over a second to draw, with a median
paired slowdown of 37 ms. All 29 syntax-off single-file comparisons
went from 12 fresh exports to one over the full trace. Reports are under
`target/windows-validation/syntax-off-15713970/` until build cleanup.

### Follow-up on the first Windows pane

The expensive part of constructing a [pane](src/win/Editor/EditorPane.cs)
often happened before the constructor's first timing scope. Tracing
individual controls showed about 13 ms for the first WinUI text box in
a single-file launch. [Window setup](src/win/Shell/EditorWindow.cs)
now creates the actual input host on the dispatcher during WinUI graphics
initialization. It stays detached until the first pane takes it.

Warming DirectWrite with a generic string saved about 2 ms on the UI
thread. Instead, the [Win2D worker](src/win/Shell/LaunchPreparation.cs)
now measures the [status font and mode labels](src/win/Editor/StatusPresentation.cs)
using the resolved style. Both sides of a diff can use those two numbers.
The UI falls back to local measurement if the result is unfinished or
the device or style has changed. The pane still accounts for its own
padding, bottom border and diff title.

Skipping the first forced layout alone moved the work into
[split equalization](src/win/Shell/Startup.cs). A lone pane now takes
focus at canvas attachment and skips equalization. Splits, replacements
and panes that attached synchronously still complete focus after layout.

December 18, 2026, Windows x64, 150% scaling. I compared instrumented
NativeAOT Release builds against `8f3339d4` with fresh profiles and warm
file caches. Each case had seven randomized pairs and nine alternating
pairs after tightening input ownership and the synchronous focus check.
Times are medians in ms from process start to the target draw or both
installed diff draws. Savings are the median of pairwise differences.

| Launch | Before | After | Paired saving | Faster pairs | Pane measure/arrange passes |
|---|---:|---:|---:|---:|---:|
| C++ | 584.3 | 554.3 | 34.0 | 13/16 | 4 → 3 |
| Distant changes, collapsed | 780.1 | 751.6 | 27.6 | 12/16 | 5 → 5 |
| 5,000-line mixed Preview | 651.8 | 641.4 | 10.4 | 9/16 | 4 → 3 |

The dispatcher spent a median 9.8 → 1.6 ms applying status styles.
The worker finished in time in all 48 updated launches. The removed
layout pass was cheap. Total pane measurement still took about 10–11 ms.
Time from activation to target draw improved in 41 of 48 pairs, by a
median 29 ms. End-to-end timing varied more, especially in Preview.
Median peak working set changed by less than 1 MiB in diffs and fell
by about 2 MiB in C++ and 3 MiB in Preview.

The three fixtures made 31, 71 and 11 foreground shaping requests
respectively in both builds. None repeated the same text, range, scale
and style-run count within a provider before first draw. Both builds
drew once per pane through that point and exported no new geometry
in the next 200 ms. Keep the diff gutter resize and final layout check
until the gutter can be known before attaching the view.

First-frame geometry, color counts, hunks and collapse state matched in
all 48 pairs and nine extra pairs covering wrapping, line numbers, zoom,
syntax off, folder and expanded diffs, a hidden toolbar, Midnight, plain
text and a tiny file. The 100-line hidden-toolbar case still had one
later export within 200 ms in both builds, with stable geometry.
Reports are under `target/windows-validation/pane-8f3339d4/` until cleanup.

### Follow-up on Windows pane measurement and toolbars

Most of the first [pane measurement](src/win/Shell/PaneStackPanel.cs)
was WinUI building the vertical scrollbar template. Measuring a detached
scrollbar did little because the implicit style was still missing.
[Window setup](src/win/Shell/EditorWindow.cs) now applies WinUI's default
template to the actual launch scrollbar while the graphics worker runs.
Diff launches prepare both input hosts and scrollbars and build the
diff toolbar during that interval.

For one pane, repeated measurement uses the core's minimum dimensions
and leaves the last arranged frame intact. At 150% scaling the measure
constraint and the final bounds can differ by a pixel. Updating the core
on every pass used to alternate between those sizes. A change of bounds,
status height or split tree still updates the layout. The first pane
also starts with the correct status border.

For likely Markdown Preview opens with a visible toolbar, the window
builds the [formatting controls](src/win/Shell/FormattingToolbarChrome.cs)
in the same interval. The row stays collapsed until the document and
display mode are known. The table picker, popup and scroll viewer are
created on the first request from the toolbar or menu.

I also tried attaching an empty base pane alongside the live pane, with
its canvas ready to accept the validated base. In ten pairs this removed
a median 37 ms wait but delayed the two completed draws by a median
30 ms per pair. In another eight randomized rounds, attaching the base
at activation or at live open added 21 or 29 ms respectively from sync
to both draws. Preparing just the controls keeps the existing view
attachment, timeout and cancellation paths.

Instrumented x64 NativeAOT Release launches against `500c60fe` used
the same core, isolated profiles and warm file caches. Each pair ran
in alternating order for the fixtures below. The single-file and
Preview samples include ten pairs before the last diff-only revision
and two after. Times are medians in ms through the first target draw
or both installed diff draws. Paired savings use the individual
differences, so they can differ from the change in medians.

| Launch | Before | After | Paired saving | Faster pairs | Pane measurement |
|---|---:|---:|---:|---:|---:|
| C++ | 559.9 | 551.9 | 20.9 | 8/12 | 10.4 → 3.9 |
| Distant changes, collapsed | 761.0 | 748.0 | 4.8 | 6/10 | 10.6 → 4.1 |
| Nearby changes | 741.2 | 720.4 | 8.6 | 4/4 | 10.6 → 4.2 |
| Folder diff | 780.3 | 759.0 | 36.1 | 2/4 | 10.7 → 4.2 |
| 5,000-line mixed Preview | 619.1 | 607.8 | 8.7 | 7/12 | 10.8 → 4.1 |

The measurement saving was more consistent than elapsed startup time.
In particular, individual folder pairs ranged from 49 ms slower to
95 ms faster. Formatting toolbar construction took 10.0 → 7.2 ms
and refresh took 14.7 → 11.4 ms. The distant diff still waited about
36 ms for the base canvas. Median peak working set fell 4.3 MiB for
C++ and rose 0.4 MiB for Preview and 1.1 MiB for the distant diff.

Each case above drew once per pane through the target draw and exported
no new geometry in the following 200 ms. Across all 52 pairs, including
ten additional variations, first-frame geometry, format, color counts,
hunks and collapse state matched. No diff drew document content before
installation. Reports are under `target/windows-validation/ui-500c60fe/`
until build cleanup.

### Follow-up on Windows recovery and recent files

The first [recovery claim](src/win/Shell/DocumentRecovery.cs) spent
about 6 ms flushing the slot and under 1 ms building the record and
creating the file in a separate three-round trace. A recent-file update
spent about 4–5 ms writing, flushing and replacing the configuration.

- Check for matching local and profile swap names at open time. A
  directory with a match still gets the bounded, ordered slot checks.
  Fall back to individual checks if listing is denied. A foreign Vim
  swap still triggers the prompt and never supplies recovery bytes.
- Start one exclusive claim for a validated launch file after the last
  check for another open view. Overlap its write and flush with document
  settings, theme setup and the saved-source hash. The dispatcher waits
  for completion before attaching recovery and publishing the document.
  An abandoned claim can remove only its unchanged record through a
  verified file handle. Speculative reads never create slots.
- [Recent files](src/win/Shell/Preferences.cs) still read and validate
  the on-disk configuration. Skip the replacement when the edited list
  matches disk. Compare separately with the published list so external
  changes still reach the menu. Populate file rows when File opens.
  A changed list still commits synchronously before open returns.

Two rounds compared instrumented x64 NativeAOT Release builds with
`73073716` using identical core binaries, isolated profiles, alternating
launch order and warm file caches. Bookkeeping below sums the dispatcher
time for discovery, claiming the slot (including any remaining wait)
and remembering the file. Elapsed times run from process start through
the first target draw or both installed diff draws. All times are in ms.

Before deferring the recent menu, 38 pairs included eight per primary
mode. Median paired time saved after activation was 6.7 for C++, 16.2
for a collapsed diff and 10.1 for mixed Preview. From process start the
diff and Preview saved 23.2 and 13.2 respectively. C++ took 22.4 longer
and won only one pair. By activation it was already 20.0 slower.

The final round added more C++ pairs. Both time columns show medians.
The saving is the median of the individual elapsed-time differences.

| Launch | Bookkeeping | Elapsed | Paired saving | Faster pairs |
|---|---:|---:|---:|---:|
| C++ | 18.8 → 7.5 | 554.1 → 539.0 | 29.9 | 8/12 |
| Distant changes, collapsed | 18.4 → 6.0 | 742.1 → 718.4 | 23.7 | 3/4 |
| Mixed Preview | 16.7 → 7.1 | 598.9 → 616.4 | 0.0 | 2/4 |
| C++, already first of ten | 20.3 → 7.3 | 583.2 → 545.6 | 25.8 | 3/4 |
| C++, new to a full list | 18.3 → 12.6 | 549.8 → 574.0 | −26.3 | 1/4 |

Discovery on a clean open fell from about 2.7 to 0.25. Remembering the
first of ten took 7.2 → 1.2 and performed no replacement. A new file
with a full list was slower overall in this small sample, with only
0.2 saved after activation. The consistent gain was less bookkeeping
on the dispatcher. Elapsed times and peak working sets were noisier.
Median peak working set changed by less than 1 MiB for ordinary C++ and
diff, rose 6.8 MiB for Preview and fell 8.6 MiB for a new file with a
full list. Preview changed by less than 1 MiB in the first round.

Across all 66 pairs the saved recent order and first-frame checks
matched, with one flushed recovery claim per launch, no early diff
paint and no new geometry export in the following 200 ms. Reports
are in `target/windows-validation/ui-500c60fe/book/` until build cleanup.

### Follow-up on Windows DirectWrite shaping

The [Windows shaper](src/win/Rendering/DirectWriteProvider.cs) created a
Win2D drawing session per text fragment. The 5,000-line C++ fixture had
31 fragments in a typical first layout. Of 874 glyph bounds lookups,
804 hit the cache. Only the 70 misses needed a session. The shaper now
opens one on the first miss in a batch and closes it when the callback
returns, including on failure. Each worker retains its own measuring
surface. The cache key, size limit and invalidation rules are unchanged.

The shaper also walks grapheme boundaries in text order, finds the next
distinct cluster start in glyph order without sorting, sizes the cluster
list up front and collects font metrics in one pass. The run lookups
themselves were cheap. Detailed timings on a typical C++ open put origin
lookup and glyph extraction together below 0.5 ms.

Six alternating pairs per primary mode against `d941fdd9`, with isolated
profiles, warm caches, x64 NativeAOT Release and identical Rust binaries.
Times are medians in ms. Shaping sums foreground callbacks up to the
target draw or both installed diff draws. Paired savings are the median
differences for shaping alone. The elapsed column includes process startup.

| Launch | Shaping | Paired saving | Measurement sessions | Elapsed | Faster draws |
|---|---:|---:|---:|---:|---:|
| C++ | 24.0 → 10.4 | 12.9 | 34.5 → 5 | 587.9 → 562.0 | 5/6 |
| Distant changes, collapsed | 34.6 → 20.5 | 14.5 | 71 → 14 | 749.4 → 733.0 | 4/6 |
| Mixed Preview | 18.1 → 16.7 | 1.1 | 11 → 5 | 636.5 → 614.6 | 4/6 |

Shaping improved in all 18 pairs. The work counts differed in two C++
pairs with an extra resize on the baseline and one diff pair with an
extra fragment. Restricting the comparison to equal counts gave paired
savings of 11.8 and 13.7 ms respectively. All 27 pairs, including nine
extra inputs and settings, matched on first-frame geometry, format,
visible color counts, draw counts and diff content. The elapsed times
varied more than shaping, especially for Preview.

Separate allocation probes around foreground text shaping showed about
1,780 → 1,174 KiB for C++, 4,030 → 2,540 KiB for diff and 683 → 566 KiB
for Preview. These are managed bytes allocated during the calls, including
probe overhead. Process memory also depends on background work. Through
the startup recorder's one-second follow-up, median worker batch counts
rose from 2,176 to 3,394 for C++ and 635 to 868 for Preview. Median peak
working sets rose from 208 to 237 MiB and 217 to 236 MiB respectively.
Diff had no worker shaping in that interval and went from 181 to 178 MiB.

In three more pairs without startup tracing, Preview settled at 257 MiB
in both builds. Median CPU time to settle fell from 5.84 to 4.63 seconds.
C++ was still using about two cores at 12 seconds, when its median working
set was 240 → 269 MiB. In one extended C++ pair, both builds settled at
27.5 seconds with working sets of 315 → 322 MiB. These measurements
counted the process as settled once it used less than 110 ms of CPU over
two seconds, sampled every 250 ms after the first six seconds. Reports are in
`target/windows-validation/ui-500c60fe/shape/` until build cleanup.

### Follow-up on Windows background work

The 5,000-line C++ fixture is 167,322 bytes, below the 256 KiB threshold
for complete background highlighting and layout. On `cee269b7`, the same
bytes used 55.2 CPU seconds as C++, 5.4 with syntax off and 3.6 as Text
in isolated Windows launches. Two costs interacted.

* An 8 KiB [background query](src/core/coordinator/syntax.rs) frequently
  exceeded Tree-sitter's 4 ms slice. In a separate release probe the first
  three queries took 1.55–1.80 seconds each including Vim fallback. C++
  now uses line-aligned chunks of about 2 KiB after visible work. Initial
  preparation and the visible grace period are unchanged. New primary
  query ranges have their own bounded retries. When a Vim predicate
  stops on a deadline, it preserves that reason for the retry decision.
* When highlighting changed font metrics, indentation alignment could
  invalidate the whole suffix beyond the indexed lines. Even a fully
  indexed change spanning more than 128 lines had that effect. A nonblank
  line starting at column zero breaks this dependency. The
  [indentation snapshot](src/core/layout/indent_alignment.rs) now finds
  that boundary in the index or checks the first byte of up to 128 more
  lines. Without a proven boundary it still invalidates through EOF.

Publishing each small result separately caused 79 geometry exports in
the first second after drawing C++ and 162 across both panes of a diff.
Instead, adjacent exact offscreen results publish together at about
16 KiB or 4,096 runs, with the existing result memory limit. The batch
also flushes at EOF, on a gap or when a view moves into it. Results for
an obsolete input or configuration are discarded before publication.

One instrumented pair counted work from launch through idle. The same
syntax-off control ran 40 layout jobs in both builds.

| Highlighted C++ | Before | After |
|---|---:|---:|
| Layout jobs started / installed | 320 / 311 | 53 / 43 |
| Worker shaping batches | 81,217 | 11,307 |
| Bytes requested from the shaper | 1,380,860 | 180,098 |
| Layout worker computation | 21.15 s | 3.21 s |
| Background work polls | 3,983 | 116 |
| UI time collecting background work | 605 ms | 86 ms |
| Syntax notifications | 19 | 11 |
| Time from first to last syntax notification | 23.14 s | 0.44 s |

Three alternating x64 NativeAOT release pairs without startup tracing
used the DirectWrite follow-up's idle criterion. The same Windows binary
loaded each Rust DLL, with isolated profiles and warm caches.

| 5,000-line C++, median | Before | After |
|---|---:|---:|
| Process start to idle | 29.76 s | 7.76 s |
| CPU time to idle | 56.06 s | 6.58 s |
| Working set at idle | 329 MiB | 317 MiB |

In separate first-draw traces, median elapsed time in three pairs was
541 → 523 ms for C++, 772 → 729 ms for the distant diff and 591 → 619 ms
for mixed Preview. The change targets background work. The small sample
does not establish a first-draw improvement. All 12 pairs including
nearby changes, disabled syntax and a wrapped, zoomed view with line
numbers matched on initial geometry, format, visible color counts and
diff contents. No comparison drew before installation.

Highlighting now finishes during the recorder's first second. That
concentrates updates near launch. Median geometry exports through that
interval rose from 1 to 11 for C++ and 3 to 23 for diff. Draws rose
from 3 to 10 and 6 to 20 respectively. Preview kept one geometry export
and three draws. Median peak working set during these traces went from
238 to 219 MiB for C++, 178 to 200 MiB for diff and 237 to 234 MiB
for Preview.

The diff memory increase persisted through idle. In two untraced repeats
of the distant diff, time to idle went from 26.51 and 26.77 seconds to
8.26 and 8.27 seconds. CPU time went from 51.64 and 51.19 seconds to
4.25 and 4.09 seconds. Settled working sets were 187 and 187 MiB before,
201 and 198 MiB after. The repeats used a longer shutdown allowance
because the first baseline launch timed out while closing after sampling.
Reports are under
`target/windows-validation/ui-500c60fe/shape/` until build cleanup.

### Windows refreshes during background highlighting

On `6ec69c72`, each publication retired the displayed layout even when
it changed only hidden diff lines. The Windows pane repaired it with a
same-size resize, copied rows, clusters and carets, updated controls and
asked Win2D to draw again.

For incremental Code analysis on unchanged text and the same style sheet,
the [core](src/core/coordinator/syntax.rs) now checks each view separately.
It still advances the configuration and invalidates affected measurements.
The [layout snapshot](src/core/layout/engine.rs) keeps its row revision
when the changed metrics and indentation dependencies miss every materialized
row and the origin and extent remain stable. Paint resolution skips collapsed
gaps and includes search and diff overlays. Stale snapshots, composition,
unbounded changes and paint beyond the layout slice budget take the usual
layout path.

The [Windows pane](src/win/Editor/EditorPane.cs) checks the current viewport
and retained geometry before requesting paint under the new identity.
It keeps the drawing cache for identical paint and requests one Win2D draw
for pending color changes. The document still notifies all views and
speculative layout can refill invalidated lines.

Nine alternating pairs per case used instrumented NativeAOT builds, warm
caches and isolated profiles. Counts are medians from launch through the
recorder's delay of one second after first draw, summed over both diff panes.

| Case | Full geometry exports | Core resizes | Editor draws | Drawing cache builds |
|---|---:|---:|---:|---:|
| C++ | 11 → 3 | 10 → 1 | 11 → 5 | 9 → 3 |
| Distant collapsed diff | 23 → 5 | 25 → 7 | 23 → 8 | 20 → 5 |
| Mixed Markdown Preview | 1 → 1 | 0 → 0 | 3 → 3 | 1 → 1 |

Median cumulative time inside full pane refreshes fell from 39 to 13 ms
for C++ and from 69 to 16 ms for diff. This scope excludes the new paint
check. Editor draw time fell from 22 to 13 ms and 24 to 6 ms respectively.
Initial geometry, format, visible colored row counts and diff hunks matched
in all 30 pairs including the nearby diff, syntax-off and wrapped zoomed
line-number controls. Neither pane drew before diff installation.

The work saved came after launch. Median time to the first useful draw
was 533 → 548 ms for C++, 741 → 750 ms for diff and 586 → 640 ms for
Preview. The median paired Preview delay was 34 ms, with 28 ms already
present at window activation. The title-bar extension alone varied by
a paired median of 28 ms. Median traced peak working sets were
214 → 220 MiB, 202 → 197 MiB and 236 → 236 MiB respectively.

To control for the launch directory, two repeats swapped the executable
and core DLL in one folder. Replacing both before every launch added
roughly 500 ms to both builds in eight pairs per mode. With a warm-up
after each swap, six more pairs gave first-draw medians of 559 → 539 ms
for C++, 720 → 714 ms for diff and 614 → 603 ms for Preview. Both repeats
reproduced the geometry export counts above and matched the first-frame
checks. The timing differences changed direction across batches. There
is no consistent first-draw gain or regression.

With tracing disabled, three C++ pairs reached idle in a median 8.01 s
on both builds. CPU time went from 6.86 to 6.72 s and settled working
set from 313 to 316 MiB. Two diff pairs took 8.00 and 8.25 s before,
8.01 and 8.25 s after. CPU time changed from 4.64 and 4.19 s to 3.36 and
4.39 s. Settled working sets went from 199 and 201 MiB to 194 and 196 MiB.

The standard and rich-paste memory checks passed. The supplemental plain
text large-delete probes retained 100.31 and 1.97 MiB against a 1 MiB
limit, matching the previous revision. The Windows document-mode menu
test missed a native pointer press in the combined run and passed alone.
Reports are under `target/validation/20261218-160401-420316` and
`target/validation/20261218-162041-375395`. Launch traces are in
`target/windows-validation/ui-500c60fe/shape/ui_*` until build cleanup.

### Original Windows measurements

Five randomized rounds of 31 cases, each in a fresh process with an
isolated profile and warm caches. Times are medians in milliseconds.
The range is the fastest to slowest of the five launches. These are
elapsed times through the Win2D draw callback, before physical display
presentation. Overlapping and nested phases cannot be added, and none of
the timings is a prediction of savings.

| Command-line open | First target draw | Both diff panes ready | Range to useful draw |
|---|---:|---:|---:|
| C++, 5,000 lines | 803 | — | 765–839 |
| Same bytes as Text | 691 | — | 660–800 |
| Two distant C++ changes, collapsed | 904 | 1,389 | 1,338–1,414 |
| Markdown Preview, 5,000 mixed lines | 765 | — | 725–804 |
| Markdown Preview, 50,000 mixed lines | 1,389 | — | 1,253–1,459 |

The built-in trace stops its launch clock at the first draw whose path
matches the request. For a file diff, that is a normal-looking Code pane
without the comparison. Across 30 highlighted launches it preceded the
first usable pair by **468 ms** (range 414–519). The comparison endpoint
below requires both base and live draw callbacks after sync, presentation
refresh and base reveal. The first of the two callbacks alone is insufficient.

The counts below distinguish a call to `EditorPane.Refresh`, a miss in the
view's exported geometry cache, a WinUI layout pass, a Win2D command-list
build and an editor draw. A fresh export can reuse core layout. Multiple
refreshes can produce one draw. Through first draw, the ordinary cases
had no canvas size changes.

### Common costs before opening

Across all 155 launches, median time from process creation to the trace
origin near `Main` was 24 ms. `App.OnLaunched` ran 44 ms after that origin.
The first window's base constructor and field initializers took 26 ms.
The interval from setting `Content` to `window.chromeReady` took **266 ms**.
Window placement itself took 5.5 ms, status style resolution 13.8 ms,
menu construction 6.6 ms and `Activate` 29 ms.

**Title bar.** In 21 additional launches with closer timing around
[window setup](src/win/Shell/EditorWindow.cs), the interval took 264 ms.
The single assignment `ExtendsContentIntoTitleBar = true` took **263 ms**
of elapsed time and about 47 ms of UI thread CPU time (coarse
`GetThreadTimes` samples). `SetTitleBar(titleDrag)` took 0.07 ms.
The difference warrants a system trace of thread waits, loaded modules
and work on other threads. The timings alone cannot identify the wait.
Keep all XAML work on the UI thread. This is a substantial opportunity
to overlap independent document work even if the call itself must stay.

I tested two changes in an isolated diagnostic build. Each of five rounds
randomized the three cases and, within each case, the order of three
launches of the same executable. Early moved the assignment before
`Content = root`. The control omitted extension, `SetTitleBar` and the
dependent caption height setting. WinUI rejected setting the height alone
in a preliminary run. Savings are medians of within-round differences
from the current order. Negative values mean slower.

| Time to useful draw | Current | Early | Early savings | Control | Control savings |
|---|---:|---:|---:|---:|---:|
| C++ | 762 | 766 | 7 | 639 | 123 |
| Distant collapsed diff, both panes | 1,406 | 1,392 | −2 | 1,232 | 179 |
| Mixed 5,000-line Preview | 776 | 837 | −81 | 652 | 124 |

Early preserved canvas dimensions but won only 6 of 15 comparisons.
The control won all 15 (median 124 ms, range 52–234), **with different
chrome and a 29 DIP shorter canvas**. Font matching rose from 2.6 to
140 ms as the UI reached the unfinished font workers earlier. Keep the
current presentation. If pursuing a cheaper title bar path, compare with
identical client bounds, drag regions, caption buttons, menu access,
theme, scaling and maximize behavior on Windows 10 and 11. Measure the
font join and first real input alongside the first draw.

**Pane creation.** In the same runs, the first `EditorPane` constructor
took 67 ms, including 20 ms before the constructor body and 38 ms in
the final `ApplyTheme` step. Clipboard subscription took 1.5 ms and
building the context menu took 0.2 ms. The 15 current-order launches in
the title bar experiment split [status theme application](src/win/Editor/StatusPresentation.cs)
further. The first `CanvasDevice.GetSharedDevice()` call took 28.5 ms,
the font probe 5.2 ms and sizing the mode label 2.6 ms. Investigate
whether Win2D device initialization can safely overlap launch, as Metal
discovery did on macOS. Confirm device identity, thread ownership and
device loss handling first. Keep control creation and attachment on the
dispatcher. Caching mode widths alone has little potential here.

The [pane stack](src/win/Shell/PaneStackPanel.cs) ran four measure and
four arrange passes through first draw for ordinary C++ and mixed Preview
(about 12 ms measuring and under 1 ms arranging). The highlighted distant
diff ran ten of each through the pair (23 and 2 ms). These are totals in
that panel's overrides, including children. Instrument the reason for each
pass before removing the forced layout that supplies the first canvas size.

[Program.Main](src/win/Program.cs) already overlaps preferences and both
font indices with WinUI startup. System font discovery took 190 ms and
resource matching 35 ms, ending about 228 ms after entry. All launches
used three installed designs, loaded no bundled font files and left the
font picker unloaded. The language menu is already lazy. A new profile
without a config file installed the bundled themes and spent 52 ms joining
preferences, versus under 1 ms for ordinary C++. First draw was 814 vs
803 ms. Count this separately from a repeat launch.

In the original [theme preparation](src/win/Shell/PreferencesThemes.cs),
`StatusStyles` built a temporary empty core to resolve chrome. Each new
document ran `ApplyCodeStyles` and built its own context, even when a Code
document skipped applying document defaults. The revision check came
after serialization. [CoreThemes.StyleDefaults](src/win/Core/CoreThemes.cs)
parsed the three serialized families and serialized them together again.
Context construction ran three times (11 ms) for the C++ file and seven
times (26 ms) for highlighted file diffs. The
[theme preparation follow-up](#follow-up-on-windows-theme-preparation)
measures the remaining work after caching. The temporary chrome core
has no editor view and is excluded from the blank editor count.

### Single file

| Case | First draw | File core creation | Initial view add | Foreground syntax calls | Refreshes | Fresh geometry exports |
|---|---:|---:|---:|---:|---:|---:|
| Empty editor | 583 | — | 2.5 | 0.1 | 5 | 1 |
| One-line C++ | 662 | 0.3 | 5.4 | 0.3 | 6 | 2 |
| 5,000 lines as Text | 691 | 6.9 | 29.8 | 0.1 | 5 | 1 |
| C++, syntax off | 687 | 7.9 | 27.5 | 0.4 | 6 | 2 |
| C++, highlighted | 803 | 6.1 | 25.2 | 106.8 | 6 | 2 |
| C++, highlighted with numbers | 783 | 5.9 | 24.7 | 93.5 | 7 | 2 |

For the highlighted file, `OpenPath` began 457 ms after process start.
The read including dispatcher resumption took 10 ms, recovery discovery
2.7 ms, the durable slot claim 7.4 ms and remembering the path 6.8 ms.
In the additional traces a synchronous continuation observed the read
task complete after 0.3 ms across cases. Another 10 ms typically passed
before the UI continuation ran, rising to 30 ms in the highlighted diff.
Chain private work directly to the read where possible.
Adding the pane took 86 ms including 12 ms in `paneGrid.UpdateLayout()`.
The editor drew once in 3.1 ms. Every ordinary case drew once through
the target frame. A refresh does not imply a new layout or a paint.

- **Start visible analysis sooner.** [PrepareLaunchSyntax](src/win/Shell/Startup.cs)
  already compiled C++ queries on a worker, starting 71 ms after entry
  and finishing at 358 ms, before the first view add at 574 ms.
  This hint does not parse the file. The foreground syntax figure sums
  calls including polling and publication. The per-request grace period
  remains 100 ms. Four of five first draws had a nondefault foreground
  on all 18 nonempty rows. One had none and colored all 18 later.
  Measure provider setup, parse, coverage and publication separately.
  Try preparing a bounded initial range on the private document while the
  pane is built. Revalidate the language, script effects, projection,
  viewport and source before reuse. Keep the shared deadline and asynchronous
  fallback. Shortening the wait alone risks more visibly unstyled frames.
- **Batch presentation during attachment.** [EditorPane.Attach](src/win/Editor/EditorPane.cs)
  subscribes to changes before taking startup effects. In
  [CoreView.Send](src/win/Core/CoreView.cs), `publish: false` still calls
  `Finish`, which notifies the view. Taking effects, VimEnter and GUIEnter
  can each refresh. Padding refreshes again, then `Attach` explicitly
  refreshes. `FollowCodeWordWrap` applies remembered wrapping and numbers
  after a snapshot already exists. Keep each event and its effects, defer
  redundant presentation notifications and flush once with current state.
  Supply the effective initial wrap, scale, padding and number policy before
  the first layout where known. Respect script overrides and split inheritance.
  Recheck the gutter after final styles and DPI. Numbered launches had two
  more fresh exports in the next 200 ms despite stable drawn geometry.
- **Defer heading menu population.** [RefreshStyleMenus](src/win/Shell/Menus.cs)
  asks for selected styles, a sheet and formatting choices even in Code.
  It cost 18.5 ms through first draw and 38 ms across a highlighted file
  diff. Populate at first relevant menu validation, preserving access keys,
  accessibility and the revision captured for a tracked menu. Measure
  the first menu open as well.

### Git diff

The [Mac runner's C++ fixture](scripts/measure-mac-diff-startup.py) uses
167,322 bytes, 5,000 LF lines and one changed numeric literal per hunk.
These are real `--diff` launches against a local Git index. Live and pair
times both start at process creation. Alignment is on, with three lines
of context when collapsed.

| Changed lines | Context | C++ live | C++ pair | Syntax off live | Syntax off pair |
|---|---|---:|---:|---:|---:|
| 13 and 33 | Collapsed | 934 | 1,392 | 788 | 1,287 |
| 13 and 33 | Expanded | 933 | 1,402 | 799 | 1,285 |
| 13 and 4,973 | Collapsed | 904 | 1,389 | 880 | 1,373 |
| 13 and 4,973 | Expanded | 922 | 1,373 | 845 | 1,341 |
| 249 changes, 20 lines apart | Collapsed | 905 | 1,414 | 852 | 1,455 |
| 249 changes, 20 lines apart | Expanded | 918 | 1,405 | 814 | 1,293 |

Across the 30 highlighted file diffs, Git listing started **946 ms after
launch**. Listing took 128 ms and loading the base 73 ms. Another 209 ms
elapsed from the load finishing to comparison creation, including base
setup and syntax. Creating the comparison took 4.9 ms, core sync 3.4 ms
and the interval from sync return to both draws 23 ms. The first place
to work is the scheduling around the comparison.

1. **Remove the placeholder from the normal launch.**
   [HasLaunchFiles](src/win/Shell/Startup.cs) excludes diffs. The initial
   blank editor must reach `OnPaneReady` before `OpenLaunchDiffFile`
   replaces it, waits for the live pane and calls `EnableDiff`.
   This creates three views plus the separate status-style core. The
   placeholder also consumes the first application options and enter
   events. Test their order and target when opening directly into the
   real Code view. Keep an empty fallback for errors and empty folders.
2. **Overlap Git with window and live-document setup.** Start a cancellable
   list for the first operand as soon as the primary invocation is known.
   Use its selected base path for renames, then load bytes and construct
   the private base on a worker. [Git load](src/core/diff/base/git.rs)
   already runs object, attribute and line-ending config reads concurrently.
   Keep the protected Git command options and limits. Validate scope, base,
   file identity, unsaved buffers, generation and ownership before installing.
   The existing `OpenPath` path for a selected comparison already overlaps
   private live and base work. Reuse it where possible.
3. **Keep the split stable.** [LoadDiff](src/win/Shell/DiffMode.cs) calls
   `DetachDiff` on the first live assignment. That removes the splitter
   just attached by the constructor. `AttachFirstBase` adds it back.
   [Line numbers](src/win/Editor/LineNumbers.cs) start at zero width and
   size during refresh. All 60 file diffs painted the live canvas at
   roughly **709 → 1,405 → 676 → 676** device-independent pixels. Keep
   the split through first install, reserve each gutter from its own
   physical line count and both ordinary and diff underlays, then verify
   actual widths. Keep the existing small style exports.
4. **Defer initial presentation on both sides.** Every file diff made
   five pre-install editor draws and rebuilt the drawing cache each time.
   One was blank, three were live and one was the transparent base.
   Two more builds drew the pair. Across highlighted runs there were five
   size-change callbacks, 27–29 refreshes, 14–16 fresh exports and 24
   median refreshes before comparison creation. The five early draw bodies
   cost only 6.1 ms total. Avoid the work that feeds them, including
   speculative layout for discarded widths. A transparent window still
   runs layout, highlighting and draw callbacks.
5. **Wait only on final viewports.** Before comparison creation the live
   and base syntax calls cost 107 and 95 ms respectively. Afterward they
   totaled 0.4 ms at the median. [Core sync](src/core/coordinator/diff.rs)
   already makes the base follow the live language, omits folded gaps
   from demand and starts both final requests under a shared deadline.
   Use [the Mac presentation deferral](src/mac/Editor/Sources/EVCoreDiffMode.swift)
   as the model. Let WinUI activate and create resources, separate view
   readiness from presentation, sync and mirror once, then refresh both.
   Preserve the 1.5 s slow-base escape and immediate dialog/error reveal.
   The launch constructor checks `diffWindow` for the hold even though
   a CLI launch sets `IsDiffWindow` from the arguments. Cover both entry
   paths and do not block the dispatcher waiting for a canvas to attach.

All 60 pairs matched the expected hunk count, alignment and collapse
flags, Code format, first hard line and vertical origin. In the first
installed pair, every nonempty visible row had a nondefault foreground
in both panes with syntax enabled and none did with it disabled.
This checks color presence only. Preserve that coverage when removing
the early waits, since they also give the workers time.

**Why disabling syntax saves less than expected.** Two effects show up
in the 30 syntax-off file diffs.

- Before comparison creation, live syntax calls fell to 0.4 ms while
  base calls still took **111 ms**. `PrepareDiff` creates Code from the
  original path independently of the live startup script, then clears
  the base file path. In 25 of 30 runs the transparent base drew color
  on all 16 rows before sync. Only the first sync calls `follow_code_language`.
  Defer base demand until it inherits the live choice, including explicit
  None. Check with an override to a different language as well.
- Refreshes rose to 45 (40–68) and fresh exports to 33 (27–57) through
  the pair. Another 21 core resizes, 21 fresh exports and one command-list
  rebuild followed within 200 ms at the median, versus zero of each with
  syntax enabled.
  With 249 collapsed changes the syntax-off pair was even slower.

In three additional distant syntax-off diffs, the median number of
[background change notifications](src/win/Core/BackgroundWork.cs) reaching
the pane was 20 live and 21 base over the full trace, versus two and zero
with highlighting. The notification goes through `DocumentChanged` and
`View.Refresh`. An unavailable layout can trigger a same-size resize
and a fresh export. This is a separate source of work from XAML resizing.

The [follow-up](#follow-up-on-disabled-syntax) confirmed that
[complete highlighting](src/core/coordinator/syntax.rs) was responsible.
[The wait](src/core/document/syntax/service.rs) already skipped a missing
language, but polling still requested coverage. After 250 ms, files up to 256 KiB
qualify for line-aligned chunks of about 8 KiB each. The fixture spans
about 21 chunks. Single-file syntax-off controls at 40,960, 167,322 and
334,644 bytes produced four, twelve and one notifications respectively
in the shorter trace.

The 256-file folder control (distant changes plus 255 changed text files,
collapsed, syntax off) took 1,261 ms. Listing started at 670 ms and took
233 ms. The toolbar update calls totaled 6 ms. This route lists first,
then uses `selectedDiff` and `SwitchDiffFile`. It had no early draw of
the target file, but still drew the blank and base before installation.
Keep folder and file benchmarks separate.

### Markdown Preview

| Input | Bytes | First draw | File core creation | Initial view add | Foreground syntax calls |
|---|---:|---:|---:|---:|---:|
| Mixed, 100 lines | 1,820 | 728 | 1.7 | 30.4 | 0.1 |
| Markdown demo, 419 lines | 15,863 | 788 | 10.8 | 22.6 | 0.2 |
| AGENTS.md, 962 lines | 61,789 | 754 | 15.6 | 23.8 | 0.1 |
| Mixed, 5,000 lines | 92,780 | 765 | 48.6 | 31.6 | 0.1 |
| Tables, 5,000 lines | 60,000 | 744 | 40.2 | 23.7 | 0.1 |
| C++ fences, 5,000 lines | 33,322 | 701 | 18.3 | 26.6 | 7.7 |
| Prose, 5,000 lines | 217,500 | 757 | 67.4 | 14.9 | 0.1 |
| Mixed, 25,000 lines | 467,780 | 1,036 | 287.0 | 31.3 | 0.1 |
| Mixed, 50,000 lines | 937,780 | 1,389 | 582.4 | 32.9 | 0.1 |

Across all 45 toolbar-visible launches there was one view add, one
fresh geometry export, no canvas size change through first draw, one
command-list build and one draw. Every launch had five presentation
refreshes and six toolbar refreshes. No link or image popup was built.
Windows already reserves toolbar space, creates those panels on demand
and includes the shared Markdown parser improvements from `7af500fc`.

- **Small and medium files.** On mixed 5,000 lines the toolbar took
  13.3 ms to create and 20.7 ms to refresh, including 17.1 ms on the first
  refresh. Each editor refresh calls `UpdateTitle`, which synchronizes
  [the formatting toolbar](src/win/Shell/FormattingToolbarChrome.cs).
  Coalesce unchanged formatting queries and control updates, including
  the extra `PaneReady` pass. Invalidate on selection, style, mode,
  permission and view changes. Keep the final height reserved. Hiding
  the toolbar took 755 ms versus 765 ms visible, with a taller viewport
  and overlapping ranges. It also moved style work into the menu.
  Removing the toolbar would not recover the sum of its timings.
- **Large files.** Core creation grew by 534 ms from 5,000 to 50,000
  mixed lines while the first view add stayed near 32 ms. Start the
  existing private creation earlier. Then measure decode, parse,
  projection and indexing separately before attempting incremental
  first display. [Whole-input parsing](docs/performance.md#open-work)
  still limits opening. A prefix alone cannot decide reference links,
  open containers or document-level syntax. Keep exact bytes, source
  mappings, anchors and edits valid from the first interactive frame.
- **Preview off is a different path.** The same 5,000-line Markdown file
  opened as source took 1,008 ms with 222 ms across foreground syntax
  calls. It still paid 53 ms for initial file core creation. Investigate
  the requested display's initial projection and repeated syntax requests
  separately. Preserve the buffer's Markdown identity and per-view toggle.

### How to overlap opening safely

- [App.OnLaunched](src/win/App.xaml.cs) knows the invocation and whether
  this is the primary process before constructing `EditorWindow`. Parse once
  there and pass the same result through launch. Today the constructor,
  `HasLaunchFiles` and `OpenArguments` parse it independently. The point of
  doing this early is to schedule the work. Parsing itself is cheap.
- For an unambiguous existing first file, start the read and recovery
  discovery together. [OpenPath](src/win/Shell/EditorWindow.cs) already
  constructs a private core on a worker. Start that stage when the bytes
  and recovery decision allow it, without waiting for XAML `Loaded`.
  Keep one open path that can consume prepared work or do the normal read.
  Check the file identity and disk version again, then reuse the existing
  checks for aliases, another window winning the open, generation, closure
  and cancellation. Dispose unused cores. A changed recovery choice must
  supersede prepared disk bytes. Never claim a second swap slot.
- Keep forwarding, blocking opens, directory pickers, missing files,
  split sizing, initial line jumps and startup script ordering intact.
  Do not read the rest of the ordinary argument list speculatively.
  [DocumentRecovery](src/win/Shell/DocumentRecovery.cs) checks up to 200
  Viem slots and a foreign swap. Its exclusive claim flushes a file.
  [Preferences.Remember](src/win/Shell/Preferences.cs) reads, normalizes
  and durably replaces the configuration. If moving these writes, serialize
  by owner, preserve external edits and handle failure and close explicitly.
  Start with overlapping reads, which requires no change to durability.

### How to verify a Windows change

- Extend [the Windows startup runner](scripts/test-win-startup.ps1) and
  [Release trace](src/win/Diagnostics/StartupPerformance.cs) to keep both
  the first target draw and the first installed pair. Record pane, document,
  comparison generation, dimensions, top, first line, baseline, hunk count,
  flags and visible color counts. A draw of a blank, a transparent base or
  an earlier comparison must never satisfy the pair. Start the observation
  tail from the useful frame so slow Git cannot fall outside the report.
- Trace actual measure/arrange, core view adds and resizes, fresh versus
  cached geometry exports, syntax calls, invalidations, command-list builds
  and draws separately. Keep a short post-draw sample for late coloring,
  geometry shifts and input latency. Distinguish focus and caret replay
  from rebuilding text. Use a separate presentation trace for claims
  about what reached the display.
- Compare the same bytes, settings, fonts, DPI and viewport in randomized
  back-to-back Release pairs. Report individual paired savings, spread and
  how often each candidate wins. Recheck first-run and previously used
  profiles, a second-process handoff and immediate typing and scrolling.
  A shorter internal phase can just move work into activation or the first
  draw, as several of the Mac experiments below did.
- Exercise [native tests](src/win/README.md#code-boundaries-and-validation)
  for startup fonts, chrome, menus and access keys, toolbar, presentation,
  diff alignment and zoom, blocking edits, directory opens and recovery.
  Add startup cases for stale work and close during load, a slow or failed
  Git request, renames and deleted files, no repository, zero context,
  Markdown in a diff, explicit language overrides and simultaneous views.
  Verify both panes' cached output against fresh rendering after reflow.
  Follow the [validation workflow](docs/development-workflow.md) if an
  experiment changes shared layout, syntax or projection logic.

### Measurement details and reproduction

- Windows 10 build 19045 x64, Xeon E5-1650 v3 at 3.5 GHz, .NET SDK
  10.0.402, Rust 1.98.1 and Git 2.55.0.windows.5. Release NativeAOT,
  offline build, installed fonts, one process at a time. The compiler
  package `Microsoft.DotNet.ILCompiler` 10.0.13 emitted NU1903 during
  publish. No package changes were made. These results cover primary
  command-line opens on this machine. A forwarded open, cold boot and a
  different Windows version or graphics stack need separate measurements.
- The main matrix used a temporary copy of the Windows frontend with
  extra timestamps and counters and the same Release core DLL. Each
  round shuffled all 31 cases (seed 1234). The first run after publishing
  an executable was excluded. For scale, the rebuilt unmodified executable
  first drew C++ in 1,912 ms. The first instrumented launch was a distant
  diff at 1,880 ms live and 2,371 ms paired. These are individual observations.
- Five more launches per case on the unmodified Release build gave
  **763 ms** (737–821) for C++, **913 ms** (885–977) for the distant
  collapsed diff's live draw and **837 ms** (790–862) for mixed 5,000-line
  Preview. All five diffs changed geometry and neither other case did.
  These separate batches show why small differences in the tables need
  a paired experiment. The built-in trace cannot time both diff panes.
- Use `ProcessMs` for launch time. `FirstDrawMs` starts at the trace
  origin. For a diff, add the elapsed time from `editor.firstDraw` to
  the later of the first post-install draws on each side. The probe marked
  install at the synchronous base reveal and recorded both canvases,
  including pre-install draws. Color coverage counts nonempty visible
  rows intersecting a paint run with a nondefault foreground. Trace tails
  were one second after the target draw, extended to 1.8 seconds for diffs.
  The 200 ms comparisons start at the useful draw in each case.
- Launch hidden as in the Windows runner, with distinct `VIEM_CONFIG_DIR`
  and `VIEM_STARTUP_REPORT` paths, `VIEM_STARTUP_EXIT=1` and the absolute
  target path in `VIEM_STARTUP_DOCUMENT`. Use default settings with a
  version 1 config setting `diff.collapseContext` for the case. The new
  profile control omitted the config. Only syntax-off runs supplied a
  startup command, `autocmd BufReadPost * set syntax=OFF`. The C++ canvas
  measured 705 × 429 DIPs, mixed Preview 705 × 387 and each installed
  diff side about 676 × 387.
- Generate C++ with `source(set())` from the Mac diff runner and copy
  the same bytes to a `.txt` file. For each diff, initialize a local
  repo, stage the unchanged file, then write `source(CHANGES[case])` to
  the working tree. Run `Viem.exe --diff <path>` with global and system
  Git settings isolated. Use LF for generated files. Mixed Markdown
  repeats ten-line units with a numbered heading, formatted paragraph
  with a link and inline code, three list items including a task, a quote
  and blank separators. The demo and guide are byte copies of
  [the demo](docs/markdown_demo.md) and [AGENTS.md](AGENTS.md).
- Verified all 155 main reports against the expected formats and diff
  properties and rechecked fixture lengths and hashes. Local traces,
  generators, the manifest, probe sources and summaries are under
  `target/windows-validation/launch-1f0a829a/` until build cleanup.
  The ordinary runner can reproduce a first-draw sample in a new profile.

```powershell
.\scripts\build-win.ps1 -Configuration Release -Offline
.\scripts\test-win-startup.ps1 -NoBuild -Runs 5 -ProfileDocument docs/markdown_demo.md
```

## Markdown Preview opening on macOS

Preview used to construct link and image editing panels on every window
attachment. On a 5,000-line mixed Markdown file that cost 38 ms, then
AppKit laid out the hidden forms during its first display cycle. In a
separate seven-pair release experiment, deferring the panels alone cut
median time to first draw from 510 to 424 ms. Drawing the editor itself
took about 1 ms. Preview waited less than 1 ms for syntax on this file.

- Focus and menu validation can now check the caret without constructing
  either panel. An automatic summary needs a visible anchor. An explicit
  edit still opens the requested form. An image inside a link takes priority
  when showing a summary.
- The formatting toolbar now takes its natural width before attachment.
  In the same experiment this cut first draw from 424 to 412 ms. Laying
  the controls out manually took 403 ms, but would require maintaining
  a separate layout for control groups, spacing and visibility.
- The core skips indented code classification when the grammar contains
  no indented code. Quote stripping and paragraph folding copy unchanged
  runs with their source mappings and line endings. Exact normalized
  offsets can look up the containing run directly.

### Paired release results

Median milliseconds from process launch to first editor draw, comparing
`e35eeefb` with all three changes. Each document used seven pairs of
fresh processes with isolated profiles, warm caches, randomized order
and the toolbar visible. Core creation includes decoding, projection
and indexing. The mixed file repeats ten-line sections with a heading,
prose, lists, a task, inline code, a link and a quote.

| Document | First draw before | After | Core before | After |
|---|---:|---:|---:|---:|
| Mixed, 100 lines | 466 | 364 | 0.9 | 0.7 |
| Markdown demo, 419 lines | 482 | 367 | 4.0 | 2.8 |
| AGENTS.md, 962 lines | 491 | 387 | 10.7 | 6.9 |
| Mixed, 5,000 lines | 514 | 393 | 46.6 | 26.5 |
| Tables, 5,000 lines | 513 | 397 | 36.1 | 22.0 |
| C++ fences, 5,000 lines | 500 | 388 | 26.8 | 13.8 |
| Prose, 5,000 lines | 523 | 396 | 52.2 | 31.2 |
| Mixed, 25,000 lines | 739 | 525 | 266.0 | 149.8 |
| Mixed, 50,000 lines | 1,045 | 711 | 562.1 | 317.0 |

## Ordinary C++ opening on macOS

A 5,000-line C++ file spent about 2 ms waiting for syntax highlighting
at startup. Most of the wait happened before opening the document.
In six instrumented baseline launches, the median time from app entry
to document opening was 192 ms.

- Registering bundled fonts took 11 ms. Only the primary process needs
  them. It now registers them while AppKit starts and finishes before
  any document or editor can use them.
- Building the Code language list took about 4 ms, plus AppKit's cost
  of installing and updating the items. The initial menu keeps Auto.
  The first menu update with a document adds the choices and captures
  that document's revision before tracking starts.
- Automatic C++ detection took under 0.1 ms but looked like a later
  switch from Text to Code. The editor prepared the same theme data
  twice, about 6 ms each time. It now reads the initial document state
  after detection. Later format changes still update styles.
- Deferring the native window moved work into showing it and increased
  the syntax wait. The window still follows its existing creation path.

### Paired release results

Median milliseconds from process launch to first draw for the same
5,000-line C++ file. Each pair ran both builds in random order with
fresh processes and isolated profiles. The previous build was 47b04bad.

| Scenario | Pairs | Before | After | Faster pairs |
|---|---:|---:|---:|---:|
| Ordinary open, C++ | 15 | 332.2 | 317.6 | 15 |
| Ordinary open, syntax off | 15 | 328.4 | 308.6 | 15 |
| All diff cases, C++ | 30 | 404.5 | 389.4 | 27 |
| All diff cases, syntax off | 30 | 392.0 | 371.9 | 29 |

For ordinary highlighted opens, the median time from app entry to
document opening fell from 178 to 167 ms. Reading and configuring the
document fell from 24 to 18 ms. The syntax wait stayed at 1.8 ms.
Across all 90 launches the longest wait for fonts after creating
NSApplication was under 0.02 ms. In five separate launches per build,
median peak footprint for an ordinary highlighted open went from
71.3 to 70.1 MiB.

The six diff cases each ran five times per highlighting setting.
Pane sizes, alignment and visible colored row counts matched the
previous build. The ordinary-open trace measures the syntax wait
without counting colored rows.

The remaining 167 ms before document opening includes about 93 ms
through NSApplication creation and 74 ms until the document starts
opening.

### First window on macOS

AppKit enumerated Metal devices on the main thread while creating the
first window's backing store. Starting discovery during launch cut the
median native window initializer from 29 to 21 ms in eight instrumented
launches per variant. AppKit still chooses the device.

The editor now gets its frame before joining the window and waits until
attachment to force layout. Ordinary opens went from three editor layouts
to one before first draw. Code and Text also skip building the Markdown
title bar controls until a view needs them.

Paired release launches against b21bbfb0 used the same 5,000-line file
and isolated profiles. Times are median milliseconds.

| Scenario | Pairs | Before | After | Faster pairs |
|---|---:|---:|---:|---:|
| Ordinary open, C++ | 15 | 305.8 | 295.0 | 12 |
| Ordinary open, syntax off | 15 | 300.0 | 286.4 | 14 |
| All diff cases, C++ | 30 | 377.3 | 369.8 | 25 |
| All diff cases, syntax off | 30 | 367.0 | 359.4 | 24 |

For ordinary highlighted opens, the interval from document read to
window creation fell from 83.7 to 67.9 ms. Showing the window through
first draw rose from 35.6 to 41.3 ms. The combined interval fell from
120.1 to 110.7 ms. Syntax waits stayed at 1.8 ms. Median peak footprint
in five separate launches per build was 69.9 and 69.8 MiB respectively.

All diff pairs matched on pane sizes, alignment and visible colored rows.
With syntax off, 4 of 30 diff launches before and 7 of 30 after refreshed
again between showing the window and first draw. Those refreshes added
no further editor layouts or syntax waits.

### Theme and font preparation on macOS

The launch interval labelled menu creation included resolving the status
bar style. In ten instrumented runs, that work took 25 of 33 ms. A second
probe traced about 23 ms to the first lookup of Recursive. Discovering the
configured status bar and Code font families after font registration lets
that lookup overlap AppKit startup. The menu commands remain available
at launch.

The style families now cross the native bridge as one JSON object.
In nine instrumented launches, preparing the Code context alongside
AppKit reduced foreground style setup from 4.7 to 3.1 ms at an upfront
snapshot cost of 0.6 ms. The second diff pane can reuse the initialized
stylesheet as long as the configuration and theme revision still match.

Paired release launches against 463465f5 used the same 5,000-line file
and isolated profiles. Times are median milliseconds to first draw.

| Scenario | Pairs | Before | After | Faster pairs |
|---|---:|---:|---:|---:|
| Ordinary open, C++ | 15 | 292.9 | 267.9 | 15 |
| Ordinary open, syntax off | 15 | 292.0 | 269.9 | 15 |
| All diff cases, C++ | 30 | 380.8 | 337.8 | 30 |
| All diff cases, syntax off | 30 | 370.2 | 334.0 | 30 |

For ordinary highlighted opens, the menu interval fell from 34.7 to
10.8 ms and Code style setup fell from 8.5 to 3.2 ms. The syntax wait
rose from 1.8 to 4.1 ms. Median peak footprint over five separate
launches per build went from 65.6 to 65.2 MiB. For highlighted diffs,
the second pane's Code style setup fell from 5.8 to 0.01 ms. All diff
pairs matched on geometry, alignment and visible colored rows.

The gain depends on the configured fonts. In six additional pairs per
theme, ordinary highlighted opens fell from 300 to 265 ms with Midnight,
298 to 273 ms with Midnight Proportional, and 283 to 271 ms with Paper.
The new build was faster in 17 of those 18 pairs. The slower launch
spent 405 ms before entering the app's main function.

### Between menu installation and opening the document on macOS

At cc6816cf the median gap for the 5,000-line C++ file was 38.8 ms in
15 release launches. Ten fresh launches with extra timestamps measured
37.3 ms. The measurements below are separate medians.

| Interval | ms |
|---|---:|
| Menu installed to return from `finishLaunching()` | 16.6 |
| Install the instance handler and request activation | 0.4 |
| Enter `run()` to `applicationDidFinishLaunching` | 19.8 |
| Viem argument handling and file checks to `document.open.begin` | 0.1 |

AppKit customizes the menu after Viem installs it. In a separate trial,
asking about Writing Tools availability first took 8.6 ms and left 8.4 ms
inside `finishLaunching()`. The query moved work within the gap. Stack
samples also showed an initial display transaction and delivery of the
open Apple event before the delegate callback. Sampling greatly slowed
framework loading, so the times above come from runs without a sampler.

Keep the normal delegate ordering. Opening synchronously just before
`run()` reduced the highlighted file's gap from 39.2 to 17.6 ms. The wait
from showing its window to first draw rose from 13.6 to 29.1 ms, and
the syntax wait rose from 2.9 to 8.6 ms. The table shows first draw in
15 randomized pairs per case. The last column is the median of the
individual paired savings. Positive values favor opening early.

| Scenario | Normal ms | Early ms | Faster pairs | Paired saving ms |
|---|---:|---:|---:|---:|
| Ordinary C++ | 266.8 | 264.0 | 9 | 3.9 |
| Ordinary, syntax off | 259.3 | 251.0 | 11 | 6.1 |
| Two distant C++ changes, collapsed | 332.9 | 332.5 | 5 | -5.1 |

For ordinary C++, the median paired time from menu installation through
first draw increased by 0.4 ms. Queuing the open on the main thread
before `run()` saved only 0.4 ms from process launch to first draw.
Neither experiment gave a reliable improvement for highlighted files.

### Creating NSApplication on macOS

The 85 ms startup milestone included Viem's setup. In eight instrumented
launches, the median time before calling `NSApplication.shared` was 9.2 ms.
The call itself took 75.2 ms of elapsed time and 16.4 ms of main-thread
CPU time. A minimal AppKit executable with no editor or background work
took 77.5 ms for the same call across 15 launches.

Main-thread samples showed display setup waiting on WindowServer. In a
separate trial, calling `CGMainDisplayID()` synchronously just before
AppKit took 43.1 ms and shortened the initializer by about 40 ms. First
draw barely changed. Starting the lookup on a worker after primary
process selection let it overlap profile loading and AppKit startup.
The result is discarded. AppKit still chooses the screen for each window.

In 15 paired trials on the 5,000-line C++ file, the median duration of
`NSApplication.shared` fell from 74.1 to 64.9 ms. Starting AppKit before
the existing font, theme and syntax preparations was slower in a separate
eight-run trial. It delayed first draw from 265 to 334 ms.

Paired release launches against 8a95d611 used the same fixture and
isolated profiles. Times are median milliseconds to first draw.

| Scenario | Pairs | Before | After | Faster pairs |
|---|---:|---:|---:|---:|
| Ordinary open, C++ | 15 | 273.1 | 266.8 | 13 |
| Ordinary open, syntax off | 15 | 272.9 | 259.8 | 12 |
| All diff cases, C++ | 30 | 345.5 | 334.9 | 22 |
| All diff cases, syntax off | 30 | 338.7 | 324.5 | 23 |

For highlighted files the median of the individual paired savings was
9.6 ms for both ordinary opens and diffs. Time from app entry through
application creation fell from 86.0 to 77.4 ms on ordinary highlighted
opens. The new trace separates the call itself, which took 67.7 ms.
All diff pairs matched on geometry, alignment and visible colored rows.
Median peak footprint in five separate highlighted launches per build
was 65.4 MiB before and 64.7 MiB after.

### From showing the window to first draw on macOS

In nine instrumented release launches of the 5,000-line C++ file, the
median interval was 44.9 ms. Preparing the frame took 5.4 ms, ordering
the window through AppKit took 23.3 ms and the remaining placement and
focus work took 2.1 ms. After the first show returned, 11.0 ms passed
before AppKit called the editor's draw method. Drawing took 3.2 ms,
including 2.9 ms for text. Main-thread samples during ordering showed
AppKit laying out the window before making it visible.

The next two show calls together took about 0.3 ms. Skipping them in
a test build moved median launch to first draw from 269.8 to 271.7 ms.
Suppressing the two refreshes after VimEnter and GUIEnter reduced the
refresh count from five to three, with one editor layout in both cases,
and took 274.0 ms. Disabling animation took 269.4 ms and omitting the
represented file URL from the active document update took 270.3 ms.
Each variant ran nine times in randomized order. None justified changing
window placement, focus or event handling.

### Status bar and diff toolbar layout on macOS

The first call to `statusBar.layoutSubtreeIfNeeded()` triggered a window-wide
constraint update. In six instrumented launches with two distant C++ changes
and context collapsed, forcing status layout took a median 20.5 ms. Measuring
the diff toolbar's two popups took 9.6 ms and its icon buttons took 6.6 ms.
All five calls to the status bar's own layout method totaled 1.1 ms.

Skipping the status bar call moved the work into editor layout, which rose
from 8.3 to 28.7 ms. Substituting fixed sizes for the native controls moved
work into showing the window. Borderless popups reduced the time but shrank
their height from 24 to 16 points. The toolbar keeps its native controls.

The pane now sizes the split and status bar together once both gutters
are configured. Resizing the split refits the original path without
resetting the label text first. When the comparison arrives, the toolbar
updates the change counts and navigation buttons without rebuilding the
base and file menus.

Paired release trials against acfba77d used fresh processes and isolated
profiles. Each pair ran both builds in random order. Times are medians in
milliseconds. Paired saving is the median of the differences within pairs.

| Scenario | Pairs | Before | After | Paired saving | Faster pairs |
|---|---:|---:|---:|---:|---:|
| Single-file diff, install comparison | 80 | 56.0 | 53.7 | 2.2 | 76 |
| Single-file diff, launch to first draw | 80 | 365.1 | 363.8 | <0.1 | 41 |
| 256-file folder, install comparison | 13 | 47.6 | 37.4 | 11.8 | 13 |
| 256-file folder, launch to first draw | 13 | 545.9 | 534.6 | 14.9 | 11 |

The single-file runs covered all six C++ diff cases with syntax on and
off, with ten extra pairs per setting for distant collapsed changes.
Pane dimensions, alignment, starting line and visible colored row counts
matched. The improvement in setup did not translate into a reliable
first-draw gain for one file.

The folder opened the same distant collapsed changes with syntax off.
The interval from session readiness to the end of installation fell
from 9.0 to 1.0 ms with the full 256-entry file menu.

## Size the gutters before the first macOS diff layout

A new file comparison now measures the live gutter before creating the
window and the base gutter before attaching the split. Each uses its own
physical line count and diff styles. The first comparison still checks
the actual widths. Both frontends now request just the two line-number
styles for unchanged rows, as they already did for changed rows.

### Where the resize time went

Six randomized launches per variant with lines 13 and 4,973 changed and
context collapsed. Times are medians in milliseconds from an instrumented
release build with C++ highlighting. The window-show interval covers
AppKit ordering the window between the two placement checks.

| Work | Original | Smaller style export | Smaller export and early sizing |
|---|---:|---:|---:|
| Export ordinary gutter styles, both panes | 6.3 | 0.3 | 0.6 |
| Resize window during first sync | 24.0 | 22.9 | 0 |
| Show window | 10.3 | 11.1 | 31.4 |
| Editor refreshes before first draw | 5 | 5 | 3 |
| Launch to first draw, C++ | 431 | 422 | 422 |
| Launch to first draw, syntax off | 421 | 416 | 408 |

Most of the apparent 24 ms saving moved into showing the window.
In a separate trial, early sizing alone changed highlighted first draw
from 414 to 419 ms. It also made the full style sheet export run again
when highlighting arrived. Limiting the export made that recheck cheap.
The combined change avoided two editor refreshes and helped most in the
syntax-off trial.

### Paired macOS release results

Five fresh launches per build and case on the same 5,000-line C++ fixture.
Each pair ran back to back in randomized order. The table gives median
milliseconds from launch to first draw.
The previous binary matches the one used for the query preparation
experiment below. Launch times varied between sessions.

| Changes | Context | C++ before | C++ after | Syntax off before | Syntax off after |
|---|---|---:|---:|---:|---:|
| Lines 13 and 33 | Collapsed | 404 | 396 | 392 | 379 |
| Lines 13 and 33 | Expanded | 414 | 394 | 404 | 389 |
| Lines 13 and 4,973 | Collapsed | 401 | 395 | 397 | 379 |
| Lines 13 and 4,973 | Expanded | 402 | 393 | 397 | 373 |
| 249 changes, 20 lines apart | Collapsed | 430 | 410 | 422 | 399 |
| 249 changes, 20 lines apart | Expanded | 411 | 388 | 393 | 388 |
| Ordinary open | — | 325 | 331 | 313 | 312 |

- Median launch to first draw across the 30 highlighted comparisons
  fell from 413 to 396 ms. The new build won 28 of those pairs. With
  highlighting disabled it won 27 of 30, with medians of 399.5 and 387.2 ms.
- Median editor layout calls before first draw fell from five to two,
  and refreshes fell from four to two. The panes matched the previous
  build in size, starting line, alignment and visible nonempty row counts.
  Both sides colored every visible nonempty row with highlighting on
  and none with it off.
- In five separate launches per build and setting, the distant collapsed
  comparison's median peak process footprint went from 88.2 to 86.7 MiB
  with highlighting and 75.0 to 73.4 MiB without it. Whole-process
  measurements include other startup allocations.

The five ordinary C++ pairs suggested a 6 ms slowdown. In 15 additional
pairs the medians went from 338 to 334 ms. Across all 20 the median
within-pair difference was under 0.1 ms, with each build faster ten times.
For the distant collapsed diff with highlighting, the same 20-pair
comparison favored the new build 18 times. Median first draw fell from
410 to 400 ms, with a 9 ms median saving within pairs.

## Start Tree-sitter query compilation at launch

The first file on a cold command-line launch supplies a filename hint to
the existing detector, including configured filename associations. On
macOS a worker starts alongside Git and AppKit startup. On Windows it
starts during initial window construction. The worker prepares at most
one bundled query package in the shared cache. It reads no source,
creates no parser and makes no selection for the document. Normal
detection still applies the source markers and explicit language policy.

Both frontends ask the core whether a nonempty `startup.viem` permits a
filename hint. It recognizes comments, ordinary settings and mappings
without running the script. Profiles with autocmds, explicit syntax or
filetype settings, other script logic or more than 16 KiB of commands
skip the hint. Startup commands still run once per buffer. Ordinary
Markdown Preview, folders, missing files and subsequent files in the
argument list also skip preparation. The 100 ms grace period is unchanged.

### macOS release results

Median milliseconds from process launch to the live pane's first draw
for the same 5,000-line C++ fixture, five fresh launches per case. The
baseline already deferred hidden AppKit panels.

| Changes | Context | C++ before | C++ after | Syntax off before | Syntax off after |
|---|---|---:|---:|---:|---:|
| Lines 13 and 33 | Collapsed | 488 | 414 | 401 | 409 |
| Lines 13 and 33 | Expanded | 499 | 421 | 400 | 407 |
| Lines 13 and 4,973 | Collapsed | 496 | 427 | 414 | 408 |
| Lines 13 and 4,973 | Expanded | 490 | 418 | 405 | 419 |
| 249 changes, 20 lines apart | Collapsed | 515 | 440 | 422 | 430 |
| 249 changes, 20 lines apart | Expanded | 491 | 418 | 407 | 413 |
| Ordinary open | — | 434 | 332 | 328 | 322 |

- Across 30 highlighted comparisons the median synchronous syntax wait
  fell from 75.5 to 0.2 ms. The longest was 2.2 ms. Median preparation
  started 17 ms after app entry and finished at 149 ms. Document opening
  began at 180 ms. For ordinary opens the median wait fell from 102 to
  1.8 ms.
- All 30 comparisons showed color on every visible nonempty row in both
  panes at first draw. Each pane had 12 such rows with two collapsed
  changes, 22 with 249 collapsed changes and 27 with context expanded.
  Total colored rows can differ because layout includes offscreen text.
- No syntax-off launch scheduled query preparation. Across the 30
  comparisons with highlighting disabled the median changed from 407 to
  411 ms. Individual case medians ranged from 6 ms faster to 14 ms slower.
- A filename hint can leave an unused package cached when a modeline
  selects another language. In a separate three-launch sample per case,
  the median peak process footprint for the distant collapsed C++ diff
  was 87 MiB before and 85 MiB after. A Rust modeline overrode C++ in
  every run (114 to 94 MiB). A configured association for Rust also
  worked (98 to 109 MiB). These small samples of whole-process peaks
  cannot isolate retained query bytes.

### Startup commands and file-open autocmds

Waiting until the script finishes leaves little time for preparation.
In an ordinary C++ trace the core finished setup at 142 ms and began
attaching the first view at 151 ms. Attachment already requests syntax
before firing BufReadPost. Compiling the C++ queries took about 126 ms
in isolation. Simple profiles can use the same early start as an empty
profile, leaving the file's actual language choice to the normal open.

Paired macOS release launches against 74f0a3ab used the same 5,000-line
C++ file with `set number nowrap` and `nnoremap j gj` in each isolated
profile. Times are median milliseconds from process launch to first draw.

| Scenario | Pairs | Before | After | Faster pairs |
|---|---:|---:|---:|---:|
| Ordinary open | 15 | 373.8 | 271.8 | 15 |
| Two nearby changes, collapsed | 5 | 418.6 | 328.1 | 5 |
| Two nearby changes, expanded | 5 | 423.9 | 333.4 | 5 |
| Two distant changes, collapsed | 5 | 420.0 | 335.0 | 5 |
| Two distant changes, expanded | 5 | 419.7 | 335.5 | 5 |
| 249 changes, collapsed | 5 | 428.8 | 352.8 | 5 |
| 249 changes, expanded | 5 | 421.0 | 333.9 | 5 |

Across all 30 diff pairs, median first draw fell from 420.1 to 334.8 ms.
Total synchronous syntax waits fell from 91.3 to 0.5 ms for diffs and
from 105.1 to 0.1 ms for ordinary opens. Both panes colored every visible
nonempty row at first draw in all 30 comparisons. Pane dimensions, starting
line and alignment matched. With 249 changes collapsed the snapshot had
50 rows instead of 52, still with 22 visible nonempty rows per pane.

In five more pairs per case, a comment-only startup file went from 354.2
to 272.2 ms on ordinary opens. A BufReadPost command disabling syntax on
the distant collapsed diff went from 317.7 to 316.8 ms. Switching to Rust
on that event went from 423.6 to 423.8 ms. Both builds selected Rust but
exhausted the grace period and drew the first frame without colors.
Neither autocmd scheduled a filename hint.

An empty startup file already used the hint. In 50 ordinary C++ pairs
the medians were 273.8 and 273.5 ms. The new build was faster 23 times,
with a median within-pair slowdown of 1.8 ms. The distant collapsed diff
with the empty file took 340.9 and 339.8 ms in five pairs.

In five separate ordinary launches per build with the settings and mapping,
median peak process footprint was 66.8 MiB before and 66.7 MiB after.
When a Rust modeline overrode the C++ filename, the peak went from 85.5
to 90.2 MiB. An unused C++ query package can remain cached in this case.
The whole-process peaks include other allocations.

## Hidden editor panels on macOS

Main-thread samples traced split attachment to caret refresh in
`viewDidMoveToWindow`. Each editor built two hidden Markdown panels, each
with a form, just to check whether it should show one. Each also created
a word completion panel during initialization. A C++ diff paid for six
unused panels. After the window appeared, AppKit spent most of the sampled
time updating constraints and laying out views during the first Core
Animation transaction.

In a separate release experiment, five launches per variant used the two
distant changes with context collapsed and highlighting off. Skipping
the four Markdown panels cut median first draw from 551 to 422 ms.
Skipping both completion panels as well took it to 400 ms.

| Phase (ms) | Original | All six panels deferred |
|---|---:|---:|
| Attach split to pane | 52.0 | 0.7 |
| Force status bar layout | 15.1 | 17.7 |
| Force editor layout | 3.9 | 3.8 |
| Update status after layout | 0.1 | 0.1 |
| Window shown to start of editor drawing | 107.1 | 13.8 |
| Start of editor drawing to live pane's first draw | 1.8 | 1.9 |

Laying out the complete split before attachment and skipping two later
layout requests gave mixed results once the panels were gone. First draw
went from 400 to 398 ms with syntax off and from 482 to 487 ms with C++
highlighting. Keep the existing layout order so the split uses the
window's backing scale and final geometry.

### Release results

Medians in milliseconds from launch to the live pane's first draw, five
fresh processes per case. The previous build and the new build used the
same 5,000-line C++ files. These runs exclude the temporary probes above.

| Changes | Context | C++ before | C++ after | Syntax off before | Syntax off after |
|---|---|---:|---:|---:|---:|
| Lines 13 and 33 | Collapsed | 632 | 488 | 587 | 401 |
| Lines 13 and 33 | Expanded | 623 | 499 | 588 | 400 |
| Lines 13 and 4,973 | Collapsed | 609 | 496 | 588 | 414 |
| Lines 13 and 4,973 | Expanded | 624 | 490 | 584 | 405 |
| 249 changes, 20 lines apart | Collapsed | 647 | 515 | 602 | 422 |
| 249 changes, 20 lines apart | Expanded | 620 | 491 | 588 | 407 |
| Ordinary open | — | 527 | 434 | 421 | 328 |

- For distant collapsed changes with syntax off, the interval between
  loading the views and starting editor layout fell from 70 to 19 ms.
  The interval from showing the window to first draw fell from 135 to
  17 ms. The gap against an ordinary open fell from 167 to 85 ms.
- All 60 comparisons opened aligned at the same pane size as before.
  All 30 highlighted launches had color on both sides at first draw.
  Both distant collapsed panes had all 12 nonblank rows colored every
  time. The 30 syntax-off controls had no colors. The layout snapshot
  includes offscreen rows, so the full snapshot's color count can vary.
- With less AppKit work overlapping syntax setup, the median synchronous
  wait across highlighted diffs rose from 19 to 76 ms. The longest wait
  was 87 ms. First draw still improved in all six highlighted scenarios.

## Direct opening and shared query compilation

These medians compare the earlier Git and viewport improvements with the
next round of changes. Both runs used the same 5,000-line C++ source, five
fresh macOS release processes per case, and measured milliseconds from
launch to the live pane's first draw.

| Changes | Context | C++ before | C++ after | Syntax off before | Syntax off after |
|---|---|---:|---:|---:|---:|
| Lines 13 and 33 | Collapsed | 616 | 632 | 588 | 587 |
| Lines 13 and 33 | Expanded | 714 | 623 | 597 | 588 |
| Lines 13 and 4,973 | Collapsed | 696 | 609 | 600 | 588 |
| Lines 13 and 4,973 | Expanded | 703 | 624 | 605 | 584 |
| 249 changes, 20 lines apart | Collapsed | 646 | 647 | 618 | 602 |
| 249 changes, 20 lines apart | Expanded | 712 | 620 | 603 | 588 |
| Ordinary open | — | 535 | 527 | 429 | 421 |

Expanded C++ comparisons opened 79–92 ms faster. Distant collapsed changes
improved by 87 ms. The 249-change collapsed case was essentially unchanged,
and nearby collapsed changes took 16 ms longer. With five runs per case
and overlapping ranges for the nearby pair, recheck that difference before
drawing a conclusion.

- A file comparison created two cores instead of four. An ordinary open
  created one instead of two. Creating the base buffer and editor surface
  took about 14 ms, down from 28 ms.
- The earlier build refreshed editor presentations seven times before
  synchronizing the comparison. The new build did that zero times across
  all 60 diff launches. AppKit can still trigger refreshes after sync as
  it adjusts the final gutter and window sizes.
- Across the 30 C++ comparisons, median synchronous syntax time fell from
  92.6 to 18.9 ms. The longest wait was 29.2 ms. Every highlighted diff
  had colors in both panes at first draw, including all 12 nonblank rows
  on both sides of every distant collapsed diff. Controls had no colors.

### Why the previous diff sometimes waited 100 ms

In a separate trace of 12 highlighted diff launches, each worker started
within a fraction of a millisecond. The first worker took about 130 ms to
configure C++ highlighting. The base requested the same bundled queries
before they were ready. Both workers compiled them and the cache discarded
one copy. In those runs the live side first had exact coverage about
175 ms after its initial request, and the base about 295 ms after that
same request.

Viem now compiles a bundled language's immutable queries once per process.
In a second 12-launch trace the two workers finished configuration together
and both had exact coverage about 195 ms after the first request. They still
parse the two versions independently. The 100 ms grace period is unchanged.
These traces used temporary worker instrumentation, separate from the
release timings above.

## Earlier results from overlapping Git and limiting visible syntax

The macOS file launch starts Git before AppKit initialization. Listing and
reading the index share one worker because the listing identifies the base
path for a rename. A normal launch assembles the two panes together. If
Git takes more than 1.5 seconds after the live document opens, Viem shows
the live editor and uses the pending result when it arrives.

Collapsed Code views now request separate visible ranges. The highlighter
works through uncovered ranges using its one pending slot. Both sides start
their final viewport requests at the first sync and share a 100 ms deadline.
The comparison itself remains on the main thread.

Release build on macOS arm64, five fresh processes per case. The benchmark
opens a 5,000-line C++ file against a temporary Git index. Times are medians
in milliseconds from launch to the live pane's first draw.

| Changes | Context | C++ before | C++ after | Syntax off before | Syntax off after |
|---|---|---:|---:|---:|---:|
| Lines 13 and 33 | Collapsed | 867 | 616 | 717 | 588 |
| Lines 13 and 33 | Expanded | 870 | 714 | 727 | 597 |
| Lines 13 and 4,973 | Collapsed | 1,078 | 696 | 737 | 600 |
| Lines 13 and 4,973 | Expanded | 867 | 703 | 710 | 605 |
| 249 changes, 20 lines apart | Collapsed | 962 | 646 | 770 | 618 |
| 249 changes, 20 lines apart | Expanded | 926 | 712 | 766 | 603 |
| Ordinary open | — | 541 | 535 | 447 | 429 |

For distant collapsed changes, the median fell by 382 ms (35%) with C++
highlighting and 137 ms (19%) without it. Both panes had color on all 12
nonblank rows at the first draw in all five C++ launches. All 30 highlighted
diff launches had color in both panes. All 30 controls had none.

- Git finished before document opening began in all 60 diff launches.
  For the distant collapsed C++ case, median Git start and finish were
  14 and 55 ms after entering the app. Document opening began at 179 ms.
- Creating the base buffer and editor surface took about 28 ms, excluding
  loading the AppKit view. Computing the comparison took 1.8–4.7 ms.
- Synchronous syntax time in the distant collapsed case fell from a median
  of 332 ms to 0.5 ms. Three runs waited under 1 ms and two took about
  100 ms. The five launch times were 976, 623, 699, 696 and 621 ms.
  The first included 349 ms before app entry. The phase medians do not add
  up to the median launch time.

## Original diagnosis

Before the change, 14 visible rows in the distant comparison triggered a
166,426-byte request spanning the collapsed gap. Both panes waited 100 ms
in sequence after sync, on top of waits for temporary layouts. In a release
probe with parsed input, the continuous request hit Tree-sitter's deadline
and took 710 ms to settle. The two visible regions totaled 472 bytes and
took about 0.1 ms.

## Original macOS delay before Git started

The hidden diff window went through an AppKit layout and display pass
before the main actor started the queued Git task. With syntax off, the
median queue delay was 132 ms, including 127 ms of main-thread CPU time.
Run-loop observations and stack samples placed most of that work in
Core Animation's first transaction. Forcing `CATransaction.flush()` while
the window was hidden moved 125 ms into that call and left 4 ms at run-loop
entry. Forcing the flush did not improve startup. Detaching the toolbar
alone still left 111 ms of queue delay.

Temporary release experiments on the distant collapsed case gave these
first-draw medians. Each variant ran five times. Compare each experiment
with its own control because launch times vary between batches.

| Git scheduling experiment | Syntax | Control | Experiment | Saved |
|---|---|---:|---:|---:|
| Start a worker during window setup | Off | 708 ms | 684 ms | 24 ms |
| Load the base before creating the window | Off | 711 ms | 654 ms | 57 ms |
| Start a worker during window setup | C++ | 1,063 ms | 1,027 ms | 36 ms |
| Load the base before creating the window | C++ | 1,063 ms | 1,017 ms | 46 ms |

Preparing the base first shifted some work to installing and showing the
comparison. Budget for the measured end-to-end improvement. The experiments
used one known modified file and did not exercise recovery or slow Git.

Rerun the [macOS diff benchmark](scripts/measure-mac-diff-startup.py) using
the [performance guide](docs/performance.md). Compare the full matrix and
check first-frame colors and responsiveness. The phases can overlap and
the first draw can precede completion of background work.
