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

Viem supports Themes which are sets of colors and styling information. Via the interactive Style editor, you can define any 

### Markdown Preview

Markdown Preview switches between the formatted document and literal Code with Markdown syntax highlighting. With Preview off, the title-bar Markdown Preview button turns it on; in Preview, the formatting toolbar’s toggle turns it off. New Markdown documents remember your last choice across launches. With no previous choice, Preview is on.

HTML files open as literal Code, with syntax highlighting and ordinary code editing.

### HTML export

File > Export… writes a standalone HTML copy with the document’s styles translated to CSS. Markdown exports its formatted content from either view. Code exports its literal text with syntax highlighting and preserved whitespace. Export does not change the open document’s format, filename, source bytes, or saved state.

Style > Theme selects an application-wide theme for all windows. Each file in `~/.viem/themes` contains the appearance settings and format style sheets; Settings > Theme and the Styles editor edit that active theme. New profiles include Paper and Midnight and select Midnight. Default uses the built-in Midnight values and is editable for the current session. Choose New theme… to save a copy of your current settings, including changes made to Default.
