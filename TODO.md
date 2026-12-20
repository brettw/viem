# Complete Markdown table cell selection

- **Turn text selections that cross cells into cell selections.** A pointer
  drag already switches to a cell selection once it leaves its first cell
  ([macOS](src/mac/Editor/Sources/EVTableInteraction.swift),
  [Windows](src/win/Editor/TableInteraction.cs)). Shift-click and
  Shift-extended keyboard selections still make a text selection across
  cells, and typing, Backspace or Delete over it fails with "Editing across
  table cell boundaries requires a cell selection or a row action." Convert
  such a selection to the matching cell rectangle instead.
- **Extend and edit cell selections from the keyboard.** In
  [table input](src/core/command/tables.rs), Shift+Arrow with a cell
  selection reports "This command is unavailable for a cell selection"
  instead of extending the rectangle, and no key starts a cell selection, so
  keyboard and VoiceOver users can't select cells. With Vim selection
  behavior only `d`, `x`, `y`, `p`, `P`, `:`, `"` and counts work; support
  `c`, `s`, `r`, `~`, `gu`/`gU` and `<`/`>` where Markdown can represent the
  result.

<span></span>
