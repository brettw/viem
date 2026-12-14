# Speed up diff opening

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
