# Vim script support

Viem supports legacy Vim script and Vim9 script for configuration and editor
automation. `startup.viem`, `:source`, `:` commands, mappings, `:normal`, syntax
setup and color schemes share one engine (`src/core/vimscript/`). It is not a
complete Vim runtime or a plugin host.

## Loading and state

The profile directory is `~/.viem` on macOS and `%USERPROFILE%\.viem` on
Windows; `VIEM_CONFIG_DIR` overrides it. Viem creates an empty `startup.viem`
there when missing, reads it once per launch and evaluates it for each buffer
after the JSON preferences. It must be UTF-8 and at most 1 MiB.

Startup may set options and define mappings, abbreviations, functions, commands
and autocmds. Immediate edits, file and window actions, and encoding or
`fileformat` changes are rejected there, though definitions may perform them
when invoked later.

Viem never loads `.vimrc`, `.gvimrc`, runtime directories or plugins
automatically. You can source a compatible file explicitly; `has('viem')` lets a
shared configuration guard Viem-specific choices:

```vim
source ~/.vimrc

let mapleader = ','
nnoremap <Leader>w <Cmd>write<CR>
inoreabbrev teh the

if has('viem')
  set timeoutlen=400
  set clipboard=unnamedplus
endif
```

Script state (`g:` variables, functions, user commands, mappings, autocmds)
belongs to the buffer and is shared by its views; `w:` variables belong to the
view. Vim keeps this state process-global.

## Host differences from Vim

- **Files and processes.** Script builtins can read files (`readfile`, `glob`,
  `filereadable`) but cannot write, delete or rename them, change the
  environment, or start processes, jobs or timers. `mkdir()` returns 0. Editor
  commands such as `:write` and `:edit` use the normal native workflow. Shell
  commands and filters, `:source!` and terminal jobs are unsupported.
- **Buffers and windows.** Scripts see a single-buffer compatibility view, not
  the application's windows. Window identifiers and dimensions are
  placeholders, and there is no cross-buffer editing or `bufadd`.
- **Interaction.** Input and confirmation functions return defaults instead of
  prompting, interactive `:s///c` is unsupported inside scripts, and functions
  can't be defined interactively. `strftime()` formats in UTC only.
- **Autocmds.** Save and other native-callback handlers may edit the buffer but
  can't run file or window operations or change application settings (E565).
  Delete/change notifications and `FileWritePre`/`FileWritePost` are not
  supported. The recognized events are listed in
  [`autocmd.rs`](../src/core/vimscript/autocmd.rs).
- **Mappings.** All mappings are buffer-owned; `lmap` and terminal mappings are
  accepted but dormant. F8 and Shift-F10 keep their native actions.
- **Language.** Dictionaries iterate in sorted key order. Function-reference
  `is` comparisons compare names. Calling a recognized but unimplemented builtin
  reports an unsupported-function error.
- **Limits.** Scripts, recursion, globbing, file reads, regex input and output
  sizes all have finite budgets; exceeding one fails explicitly.

## Options and native settings

`:set`, `:setlocal`, `:setglobal` and `let &option` share one implementation.
Canonical names, abbreviations, scopes, defaults and treatment are in
[`command/options.rs`](../src/core/command/options.rs). Options with a fixed
Viem behavior (`nocompatible`, `hidden`, `linebreak`) accept the matching value
and give a notice otherwise; terminal, plugin, backup and swap options are
accepted silently without effect; unknown names report E518.
`exists('&name')` tests whether an option is recognized and `exists('+name')`
whether it works.

These map onto native settings for the session, without rewriting the user's
settings or theme files:

| Vim setting | Native mapping |
| --- | --- |
| `colorscheme` | A Viem theme by case-insensitive name; E185 if absent. |
| `background` | `light` selects Paper, `dark` selects Midnight. |
| `timeout`, `timeoutlen` | Mapping-prefix timer in milliseconds (default 1000). |
| `belloff`, `visualbell`, `errorbells` | Suppress editor beeps; no visual flash. |
| `guifont` | Shared Code font: comma-separated families, `_` for spaces, `:h<size>`, `:b`, `:i`. |
| `linespace` | Extra Code line height, 0–1000 pixels. |
| `breakindent`, `breakindentopt` | Code continuation margin; `breakindentopt` accepts only `shift:N`. |
| `scrolloff` | Reveal margins in default line heights. |
| `laststatus` | 0 hides the status bar; 1–3 show it. |
| `lines`, `columns` | Window size in default line/column units. |
| `guioptions` | `m` toggles the Windows menu bar; `a` controls automatic selection. |

`K` runs `keywordprg` only when it starts with `:`; Viem never starts an
external program.

### Deliberately unsupported options

These are outside Viem's supported behavior, not pending work. The names are
recognized and readable, but a nondefault value produces a notice and never
enables the feature:

| Options | Unsupported behavior |
| --- | --- |
| `guicursor` | Vim cursor shapes; Viem draws its own mode-aware caret. |
| `cursorline`, `cursorlineopt` | Current-line highlighting. |
| `colorcolumn` | Column guides. |
| `relativenumber` | Relative line numbers. |
| `statusline` | Custom status lines; Viem owns its status bar. |
| `wrapmargin` | Margin-relative automatic wrapping. |
| `fold*` | Folding. |
| `spell*`, `mkspellmem` | Spell checking. |

## Oracle fixtures

Language fixtures in `tests/all/fixtures/vimscript/` pair `.vim` inputs with
exact `.out` recordings from a real Vim. Refresh them with
`scripts/vimscript-oracle.sh [fixture.vim ...]` (`VIEM_VIM_ORACLE` selects the
Vim binary) and review the diff; trailing spaces in `.out` files can be
intentional. Installed Vim is a development oracle only, never a build or
runtime dependency.
