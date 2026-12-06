# macOS development

Requirements: macOS 26 or later, the Xcode command-line tools with Swift 6.2 or
later, and a Rust toolchain.

```sh
make run-debug    # build and launch a debug app with docs/markdown_demo.md
make run          # same, optimized (alias for make run-release)
make debug        # build .build/Viem.app without launching
make release      # optimized build; also packages .build/release-app/Viem.app
```

The run targets refuse to start while Viem is already running; quit it first.
`.build/release-app/Viem.app` stays a release build after later debug builds,
so use its `Contents/MacOS/viem-cli` and `blocking-viem` for everyday command-line
use ([launchers and Git](blocking-editor.md)).

After moving or renaming the checkout, run `make clean` before rebuilding:
Swift and Clang module caches retain absolute paths. `make clean` removes every
build output, including fuzz builds, but keeps fuzz corpora and findings.

## Tests

```sh
cargo test --all-targets
scripts/test-mac.sh
scripts/test-mac.sh --filter EVCodeBlockLanguageTests
make check-abi
```

Always run native tests through `scripts/test-mac.sh` (or
`python3 scripts/validate.py native`): it verifies the C ABI, rebuilds the Rust
core and runs the Swift tests with isolated settings. `--no-package` skips the
app bundle for tests that don't need it. `make check-abi` (or
`cargo run --locked --example check_c_abi`) compares the header's struct layouts
with the Rust core; ordinary Rust tests don't run it.

`swift scripts/test-blocking-editor-focus.swift` checks real foreground
activation for the command-line helpers. It needs Accessibility permission for
the invoking terminal.

## Startup commands

Viem creates an empty `~/.viem/startup.viem` on launch if it is missing. Edit it
to configure the editor with [Vim script](vimscript.md), then restart Viem:

```vim
map Y y$
set nowrap
set hlsearch incsearch
```

`VIEM_CONFIG_DIR` overrides the profile directory for `config.json`, `themes`
and `startup.viem` together.
