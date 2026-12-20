# Fuzzing

## Backend campaigns

`scripts/fuzz-backend.py` builds the release `fuzz_backend` example once and
runs a fresh, memory- and time-limited process per suite and seed (macOS and
Linux only). `--cases` is per suite; see `--help` for the other options.

```sh
python3 scripts/fuzz-backend.py --suite all --seed 1 --cases 100 --steps 1000
python3 scripts/fuzz-backend.py --no-build --replay target/fuzz-campaigns/CAMPAIGN/00001-core-seed-1/trace.jsonl
```

Results go to `target/fuzz-campaigns/`, one directory per case with its trace,
output and replay command. Exit status 1 is a finding, 2 a build or
configuration problem. On Windows, run the example directly:

```sh
cargo run --release --example fuzz_backend -- --suite core --seed 1 --steps 1000 --trace trace.jsonl
cargo run --release --example fuzz_backend -- --replay trace.jsonl --trace replay.jsonl
```

Use `python3 scripts/fuzz-backend.py --suite tables --cases 40 --steps 160 --keep-going`
to exercise Preview commands in pipe and HTML tables. The generator chooses
positions from the current grid after edits, moves between cells and prose,
and mixes text selections, cell rectangles and structural edits in two views.
Reopening checks the visible text, grid geometry and source ranges. A trace
records the individual input events so it can be replayed after the generator
changes. Use the ordinary table tests for exact command results.

`cargo run --release --example history_memory -- --policy default --steps 1500`
measures undo retention in isolation; run each policy in its own process.

## Consistency probe

`fuzz_consistency` edits a corpus of small Markdown, Code and Text seeds through
the real core, then requires the saved bytes to reopen as the edited projection
and checks exact undo/redo. The baseline already has known findings, so judge a
run by comparing it with the baseline (`scripts/validate.py consistency` does
this), not by a clean result.

```sh
cargo build --release --example fuzz_consistency
target/release/examples/fuzz_consistency probe --quick --out target/consistency/quick
target/release/examples/fuzz_consistency compare BASE_DIR NEW_DIR
target/release/examples/fuzz_consistency replay FINDING.json
```

## Coverage-guided parser fuzzing

`fuzz/` is a separate crate of libFuzzer targets for untrusted input: opened
files, clipboard data and syntax-highlighted text. The build uses
AddressSanitizer for Rust and the Tree-sitter C code, and needs Homebrew LLVM
on macOS.

```sh
fuzz/build.sh                         # instrumented binaries in fuzz/target
fuzz/run.sh treesitter 4 3600         # target, workers, seconds
CARGO_TARGET_DIR=fuzz/target-plain fuzz/build.sh --plain
fuzz/target-plain/aarch64-apple-darwin/release/open_document INPUT
```

Findings go to `fuzz/artifacts/` and corpora to `fuzz/corpus/<target>`.
`fuzz/clean.sh` removes the builds and keeps corpora and findings. Replay with
the plain build to time a case: sanitizers make it about ten times slower.

Known upstream issue: tree-sitter-swift (through 0.7.4) reads past a directive
string literal at end of input. The `treesitter` target skips documents ending
in `#if`, `#else`, `#elseif` or `#endif`; drop the skip after an upgrade.
