# Development workflow

## Validation stages

Run the cheapest stage that can find a problem first, and use
`scripts/validate.py` even for focused work: it records a manifest under
`target/validation/` and finds binaries from Cargo's JSON output. Never run a
test binary by guessing a path under `target/`; a stale artifact from another
profile or worktree silently invalidates the result.

| Stage | Command | Use it for |
| --- | --- | --- |
| Tooling tests | `python3 scripts/validate.py tooling` | Python validation/build tooling changes |
| Type check | `python3 scripts/validate.py check` | Every edit loop |
| Focused tests | `python3 scripts/validate.py focused --filter module::` | The tests nearest the change |
| Feature contract | `python3 scripts/validate.py contract --contract front-matter` | Representatives across a Markdown feature's boundaries |
| Quick consistency | `python3 scripts/validate.py consistency --baseline main` | Any change to transactions, projection, typing or paste |
| Suites | `python3 scripts/validate.py suites` | Before measurements or review |
| Native | `python3 scripts/validate.py native` | Frontend, ABI or rendering changes |
| Full consistency | `python3 scripts/validate.py consistency-full --baseline main` | Large or risky refactors, or a request to run all tests |
| Backend fuzzing | `python3 scripts/fuzz-backend.py` ([guide](fuzzing.md)) | Large or risky refactors, or a request to run all tests |
| Memory | `python3 scripts/validate.py memory` | A request about memory, or a change with plausible memory impact |

For shared editing changes, start with a focused regression test, then run the
ordered workflow (focused tests, quick consistency, both Rust suites; it stops
at the first failure):

```sh
python3 scripts/validate.py shared-editing --filter line_ending_open_policy::
```

Add `--with-native` for frontend changes and `--native-filter` to select native
suites. `--reuse-from path/to/manifest.json` reuses unaffected evidence.

After a small edit, `cargo check` is several times faster than rebuilding a test
binary. Run one test binary at a time (`cargo test --test all module::` or
`cargo test --lib path::`); running both rebuilds the core twice. Don't time
anything while another build, test suite or fuzz run is using the machine.

Builds, native tests and fuzz runs share a lock at
`target/validation/build.lock`. Don't delete a held lock or run raw Cargo/Swift
commands around it.

## Shadow verification

Processes started by Cargo compare every regionally verified candidate with
complete reprojection and panic on a difference (`.cargo/config.toml`,
`src/core/document/transaction/candidate.rs`). Set `VIEM_SHADOW_PROJECTION=log` to report
mismatches without stopping, or `off` to disable it; documents larger than
`VIEM_SHADOW_PROJECTION_LIMIT` bytes (1 MiB by default) are not checked. A
shadow panic is a bug in the named strategy's proof: fix the proof or make the
strategy decline that case.

To see why an edit was not regional:

```rust
let (result, events) = trace_candidate_strategies(|| document.insert(at, "x"));
for event in &events {
    eprintln!("{:?} {:?}", event.strategy, event.outcome);
}
```

## Test design

A test asserts the behavior its name states. A name joined by several "and"s
usually means it should be several tests.

- Size a large-document fixture just beyond the limits the behavior depends on
  (the 256 KiB full-prelayout size, the 64 KiB long-line slice, the 4,096-line
  comment-context slice, the 2,048-line regional layout cache), not at a million
  lines. To show that work does not grow with a document, compare the same
  operation at two sizes about ten times apart.
- Test a budget with a small explicit limit, not by exhausting a production
  default.
- The slowest test sets a suite's wall time; split exhaustive sweeps so the
  parts run in parallel.
- Tests that suspend the shared syntax workers hold
  `package_registry_test_guard()`; keep that work short.

## Consistency and measurements

Compare consistency results by case, not by signature counts: a newly failing
case can share a signature with a repaired one. Before naming the cause of a
memory or performance change, measure the isolated change in a fresh process
against the baseline build. Checked-in limits are regression inputs; don't raise
them to make a change pass. See [performance](performance.md).

Native macOS tests need a logged-in GUI session (`launchctl managername` reports
`Aqua`). A failure that passes on rerun remains an unresolved intermittent
failure until its cause is established.
