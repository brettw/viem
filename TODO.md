# Speed up diff opening

## Start Tree-sitter query compilation at launch

The first file on a cold command-line launch supplies a filename hint to
the existing detector, including configured filename associations. On
macOS a worker starts alongside Git and AppKit startup. On Windows it
starts during initial window construction. The worker prepares at most
one bundled query package in the shared cache. It reads no source,
creates no parser and makes no selection for the document. Normal
detection still applies the source markers and explicit language policy.

A nonempty `startup.viem` can change the language or turn off highlighting
when the file opens. Those profiles conservatively skip the hint, even
for unrelated commands. Ordinary Markdown Preview, folders, missing files
and subsequent files in the argument list also skip preparation.
The 100 ms grace period is unchanged.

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

## Follow-up

- [ ] Measure the cost of resizing the window for the line number gutter
  during the first sync. Main-thread samples showed another AppKit layout
  pass there. Check first draw and alignment at the final window size.
- [ ] Explore starting preparation after startup commands resolve for
  profiles that use them. Preserve the effects of file-open autocmds.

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
