# Viem

Viem is a modern reimplementation of vi for Mac and Windows. You can think of it like gvim or neovim with these additions:

  * A modern native graphical frontend for Mac and Windows with support for proportional fonts, OpenType features, and multiple-master fonts.
  * An interactive “WYSIWYG” Markdown preview mode to view and edit formatted Markdown files.
  * An interactive “diff” mode to interactively view and edit side-by-side diffs.

  The name is derived from “vi” + “em” (like an em dash or em space, indicating the proportional font support).

#### Why?

I wanted more control over fonts and wanted to experiment with viewing and editing code in proportional fonts. With agentic coding, I find that I don’t spend much time coding, but I do spend a lot of time viewing and writing Markdown files that are either output or input from the agent, and reviewing and tweaking the resulting diffs.

# Modern graphical frontends

Viem is written with a cross-platform core written in Rust, and graphical frontends written in Swift/AppKit for Mac (avoiding SwiftUI for performance) and C#/WinUI 3 for Windows.

#### Rich font support

Viem supports Themes which are sets of colors and styling information for Markdown and code. The interactive style editor supports any font attribute including multiple master axes and OpenType features.

<img src="docs/images/mac_style_editor.png" alt="Mac style editor" width="780" height="752">

Viem has two indentation modes to support variable-width fonts for computer code. With “Align indents to previous line” enabled, subsequent lines will be indented to the corresponding character on the previous line. This keeps the natural structure of the code but has the disadvantage that indents can have slightly different widths depending on the context. With this option disabled, beginning-of-line spaces are treated as 1en spaces (normally wider than a proportional font’s space).

<img src="docs/images/indentation.png" alt="" width="534" height="369">

# Markdown Preview

Viem is a full graphical “WYSIWYG” editor for Github-style markdown documents. It supports images, tables, bullets.

Most manually typed Markdown formatting will be automatically converted to the corresponding style (so “# foo” will automatically create a heading) as in some populat document editors like Notion. You can also use the toolbar to define any style or insert things like bullets, clode blocks, and tables:

<img src="docs/images/table_insert.png" alt="" width="851" height="730">

# Diff views

Viem supports side-by-side diffs. You can diff your current editing against the saved version on disk, or pick a git reference (staged, unstaged, any commit or any named branch).

<img src="docs/images/diff.png" alt="Diff mode" width="1125" height="566">

Starting Viem in diff mode with no source file:

```
viem --diff
```

will show the result of `git diff` with the < and \> arrows navigating between files. You can expand and collapse context, 
