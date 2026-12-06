# Highlighter compatibility gaps

Every bundled language entry point should load and implement the highlighting
semantics its syntax uses. The language catalogue is derived from the runtime
manifest, not from verified provider availability, and a successful load only
covers the setup branches that input took.

| Area | Bundled evidence | Required work |
| --- | --- | --- |
| Region and match offsets | Java/Groovy, Tcl, Procmail, RST, Yacc and dependents | Match Vim's offset scheduling, including negative start/end offsets, and verify containment, skips and incremental checkpoints against Vim. |
| View-dependent patterns | `bst.vim`, `gitconfig.vim` use `\%#` | Carry the actual view cursor identity and invalidate dependent results. |
| Composing-character matching | `m17ndb.vim` uses `\Z`; Vim also defines `\%C` | Implement composing-character semantics in both matching paths. |
| Setup branch coverage | Alternative runtime branches, option combinations, Vim9 helpers (XPM) | Add named nonempty fixtures and differential branch coverage against Vim. |
| `chicken.vim` | Supplemental Scheme syntax, empty when loaded alone | Audit it through Scheme and model that ownership in the catalogue. |
| Tree-sitter injections | `comment`, `re2c`, `printf`, `jsdoc`, `groq`, `glimmer`, `styled`, `regex`, `angular` have no bundled provider | Add providers; dynamic captured language names need the same accounting. Missing children keep host colors, so the loss is easy to miss. |

Audit with the [Vim profile's audit command](../src/core/document/syntax/vim/PROFILE.md#runtime-compatibility-audit),
comparing effective groups with a reference Vim on identical source. Never
modify the pinned upstream syntax to obtain passes. Keep intentional
non-highlighting effects (concealment, folding, editor plugins) separate from
missing highlighting support.
