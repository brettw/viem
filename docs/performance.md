# Performance measurement

Keep measurement output in `target/` or a temporary directory. Compare identical
fixture bytes, build modes, view sizes and provider settings, record the
source/build identity, and run without concurrent compilation. An old result is
not evidence of current performance. Checked-in limits are regression inputs:
don't relax them to make a change pass.

## Tools

**Large-file memory.** The [allocator probe](../examples/large_file_memory.rs)
measures requested Rust heap (not RSS or native allocations) with mock shaping.
The runner enforces the [limits](../scripts/fixtures/large-file-memory-limits.json),
which were set for arm64 release builds; `--supplemental` and `--rich-paste`
select the other fixture sets.

```sh
python3 scripts/measure-large-file-memory.py --output /tmp/viem-memory.json --limits scripts/fixtures/large-file-memory-limits.json
```

**Core latency.** The [editor probe](../examples/editor_perf.rs) opens, scrolls,
types, undoes and attaches views with mock shaping. Its Markdown fixture is
built from `AGENTS.md`, so pin those bytes when comparing builds.

```sh
cargo run --release --offline --example editor_perf -- markdown 4194304 /tmp/viem-editor.json
```

**Long lines.** The [long-line probe](../examples/long_line_perf.rs) opens one
hard line (1 MiB by default) of prose, a single word, JSON or JavaScript, or
short lines around one long line. The `tail` scenario puts a short final line
after long prose so paging back from EOF crosses into the wrapped paragraph.
The probe scrolls, moves, types, undoes and waits
for syntax, wrapped and unwrapped, with mock shaping:

```sh
cargo run --release --offline --example long_line_perf -- js 1048576 /tmp/viem-long-line.json
cargo run --release --offline --example long_line_perf -- tail 1048576 /tmp/viem-tail.json
```

Compare `first_view_work`, `jump_work` and `page_back_from_end` separately.
`formatted_bytes_visited` counts formatted tree range reads, including repeated
visits. `shaped_bytes` counts provider payloads excluding surrounding context.
A shaping cache hit can still require reading and wrapping text.

**Code pipeline.** Setting the report variable switches the bounded-interaction
test to million-line and 100 MiB fixtures and records timings:

```sh
VIEM_CODE_PIPELINE_REPORT=target/code-pipeline-benchmark.json cargo test --release --offline --lib pinned_code_pipeline_performance -- --nocapture --test-threads=1
```

**macOS scrolling and typing.** The opt-in
[pre-rendering benchmark](../src/mac/Editor/Tests/EVPrelayoutBenchmarkTests.swift)
uses real Core Text shaping and drawing. Build it optimized:

```sh
VIEM_RUST_PROFILE=release VIEM_PRELAYOUT_BENCHMARK=1 scripts/test-mac.sh -c release -Xswiftc -enable-testing --filter EVPrelayoutBenchmarkTests
```

**macOS shaping.** The xctest host can't be sampled, so
[viem-shape-bench](../src/mac/ShapeBench/main.swift) runs the release core with
Core Text in an ordinary process; attach `sample <pid>` while it runs. Its
`response_digest` checks that provider changes keep identical output.

```sh
cargo build --release --lib
touch src/mac/CViemCore/shim.c
VIEM_RUST_PROFILE=release swift build -c release --product viem-shape-bench
.build/release/viem-shape-bench --iterations 3 --typing 400
```

**macOS startup** to the first editor draw, in fresh release processes:

```sh
scripts/build-mac-app.sh release
python3 scripts/measure-mac-startup.py --document AGENTS.md --output target/mac-startup
python3 scripts/measure-mac-diff-startup.py --output target/mac-diff-startup
```

The diff runner opens a generated 5,000-line C++ file against a temporary
Git index. It compares two nearby changes, two distant changes and 249
separate changes with context collapsed and expanded. It repeats each case
with syntax disabled and includes ordinary opens. Choose a new output
directory for each run. `summary.json` records medians and individual
timings in milliseconds. `syntaxAfterSync` is the portion of `syntaxWait`
spent after installing the comparison. Git listing and loading can overlap
application startup. `diff.base` measures creating the base buffer and
editor surface. The `syntax.prepare` events bracket optional filename-based
query preparation, which overlaps launch and is separate from `syntaxWait`.
`baseColoredRows` and `liveColoredRows` count rows with a nondefault
foreground in each pane’s layout, including offscreen rows. To check the
first frame, compare `baseVisibleColoredRows` with `baseVisibleNonemptyRows`
and the corresponding `live` counts. Later updates can still add colors.

**Windows** input, drawing and startup profiles; see the
[Windows guide](../src/win/README.md) for other scenarios:

```powershell
.\scripts\test-win.ps1 -NativeAot -ProfileDocument docs/markdown_demo.md -ProfileScenario page -ProfileIntervalMs 100
.\scripts\test-win-startup.ps1 -ProfileDocument docs/markdown_demo.md
```

## Open work

- **Lagging followers:** typing with Preview and Code views of one large
  Markdown file pays a follow of the other projection per keystroke, or a
  complete reprojection when regional strategies decline. If that becomes
  slow, publish without the other projection and let a worker reproject it from
  the immutable source snapshot.
- **Presentation translation:** switching a view between Literal and Preview
  still diffs the two projections; translating positions through source
  provenance would make it logarithmic.
- **Progressive first display:** opening still decodes and builds the complete
  initial state before returning, and pulldown-cmark parses complete input.
- **Whole-text scans:** word, sentence, pair and tag objects, literal paragraph
  objects and the complete reprojection diff still need contiguous text.
  A fragmented document requires a temporary copy per scan.
- **Structural edits:** guarded bands don't make every Markdown structural edit
  regional (large containers, global references, table-adjacent edits, a blank
  final row). Emptied structural owners use the full fallback.
- **Cold giant lines:** computing the exact width and visual order of an
  unwrapped line can still require shaping the whole line on first display.
  A distant wrapped jump must discover line breaks up to the target from
  the nearest valid checkpoint, or from the start on a cold view.
- **Native memory accounting:** the allocator probe omits native shapers, glyph
  storage and syntax trees; there is no whole-app memory measurement.
- **Lazy table caches:** borrowed table and row lookups can grow caches after
  the allocation ledger records them.
