# Viem Markdown demo

Open this file in Markdown Preview; if your saved choice is Preview off, turn it on with the title-bar button. With Preview off, the same source is edited literally as Code with Markdown syntax highlighting. The original source is preserved when switching views and when saving without edits.

<img src="Word%20style.png" alt="" width="700" height="736">

The [front-matter example](markdown_front_matter_demo.md) begins with YAML that
appears as a code block labeled **front matter**, with YAML highlighting and a
disabled language picker. Preview hides its `---` delimiters while keeping the
body literal and editable. Edit in Code mode to add front matter to a document;
it is not an option in the code language picker.

In Settings > Editing, **Automatically format typed Markdown** is on by default.
In Markdown Preview, type `*italic*`, `**bold**`, `***bold italic***`, `~~strike~~`,
backtick-delimited code, or `[label](https://example.com)` to complete a formatted
span. At a paragraph's start, a space after `#` through `######`, `>`, `-`, `*`,
`+`, or a decimal list marker activates that structure. Three backticks or tildes
immediately make a literal paragraph a Code Block and put the caret at its start.
`---`, or `___ ` and `*** ` with a trailing space, create thematic rules.
Control-Q before a character keeps it literal, including after
saving and reopening. Disabling the option restores literal Preview input;
Text and Code input are unaffected.

Paste interprets copied text as Markdown: pasted headings, lists and paragraphs
keep their own structure even when the caret is inside a list or quote, and
code keeps pasted text literal. Paste and Match Style inserts the text exactly
as written.

## Paragraphs and line breaks

This sentence is written across
several source lines. In Preview they form one flowing paragraph.

This is a separate paragraph, with **bold**, *italic*, ***bold italic***, and ~~strikethrough~~ text. Nested formatting includes **This text is _extremely_ important** and *italic with **bold inside***.

The toolbar also authors <ins>underlined text</ins>, superscripts such as x<sup>2</sup>, and subscripts such as H<sub>2</sub>O. The two script buttons form a group between strikeout and Code.

Hover over a toolbar button to see its keyboard shortcut. Formatting shortcuts
work in Preview, including when the toolbar is hidden:

| Action | macOS | Windows |
| --- | --- | --- |
| Strikethrough | Shift-Command-X | Ctrl-Shift-X |
| Inline code | Option-Command-C | Ctrl-Shift-E |
| Superscript | Control-Command-Plus | Ctrl-Period |
| Subscript | Control-Command-Minus | Ctrl-Comma |
| Insert or edit link | Command-K | Ctrl-Shift-K |
| Bulleted list | Shift-Command-8 | Ctrl-Shift-8 |
| Numbered list | Shift-Command-7 | Ctrl-Shift-7 |

On a US Mac keyboard, Control-Command-Plus uses Control-Shift-Command-=.
Pending Vim commands, literal input, command prompts, and active IME composition
retain their input before these formatting shortcuts.

Underscores inside identifiers stay literal: `snake_case_name` and snake_case_name. Escaped punctuation also stays literal: \*stars\*, \_underscores\_, \[brackets\], and \# a hash.

This line ends with two spaces.  
This line ends with a backslash.\
This line uses an inline HTML break.<br>
All four lines belong to one paragraph.

Character references: &amp; &lt; &gt; &quot; &copy; &eacute; &#9733; &#x1F642;.

### Heading level three ###

#### Heading level four

##### Heading level five

###### Heading level six

Setext heading level one
========================

Setext heading level two
------------------------

## Lists and containers

- A tight bullet list
- A second item with **bold** text
  - A nested bullet
    1. A nested numbered item
    2. Another nested numbered item
- A final top-level bullet

1. A numbered list
2. The second item
3. The third item

Task List is available beside Bulleted List and Numbered List. New tasks are
unchecked; imported numbered tasks retain their numbering.

Bulleted tasks can be nested and mixed with ordinary bullets:

- [ ] Prepare the release notes
  - [x] Collect the highlights
  - [ ] Add screenshots
    - [X] Capture the light theme
    - [ ] Capture the dark theme
- [x] Review the spelling
- An ordinary bullet without a checkbox

Numbered tasks can also be nested and mixed with ordinary numbered items:

1. [X] Plan the release
2. [ ] Prepare the release
   1. [x] Run the tests
   2. [ ] Update the documentation
      1. [ ] Review the examples
      2. [x] Check the links
3. An ordinary numbered item without a checkbox
4. [ ] Publish the release

A separate numbered list can begin at a different number:

7. A list may start at a number other than one.
8. Its displayed numbers continue from that start.

An ordered child starting above one needs a blank separator. Without it, the
number stays visible as continuation text:

- Parent prose
  4. This is literal continuation text.
- Another parent

  4. This is a numbered child after a blank separator.
  5. Its sibling continues the run.

In Preview, use Option-Enter on macOS or Alt-Enter on Windows to add a paragraph
within a list item. Enter starts the next item; Shift-Enter adds a line break
within the paragraph.
Enter or Backspace on an empty final item exits the list and immediately
returns the caret to the paragraph's unindented start. Nested items leave one
list level at a time. Tab at the start of a paragraph just after a list moves
it into the last item, as Option-Enter would have; Shift-Tab at the start of
such a paragraph moves it back out of the list. Unindent (`<<` or the toolbar
button) on a top-level item removes its bullet, number or checkbox, and on a
quoted paragraph removes one level of quotation. Inside a code block, indent
and unindent shift the code lines by `shiftwidth`, as in a code file, and
Enter, Tab, Backspace and Ctrl-T/Ctrl-D keep or adjust indentation the same way.

- This is a loose list.

- Its items have paragraph spacing.

  This is a second paragraph within the same item.

- ### A heading inside a list

  > A quotation inside this item.

  ```
  Literal code inside this item.
  ```

> A block quotation with **bold** and *italic*.
>
> A second paragraph inside the quotation.
>
> > A nested quotation has its own inset and border.
>
> ### A heading inside a quotation
>
> - A quoted list item
> - Another quoted list item
>
> ```
> Quoted code keeps the Code Block style.
> *These asterisks remain literal.*
> ```

## Links, images and visible references

An ordinary [inline link](https://example.com "Example title") hides its destination in Preview and uses the Link style. A [**formatted link label**](https://example.com/path) can contain emphasis.

Use the toolbar's Insert Link button to link selected text, or enter Text and
Destination at the caret. Leaving Text blank uses the destination as its label.
Placing the caret in an inline link shows its
destination with Open, Copy, Edit and Remove actions.

Try [jumping to Literal code](#literal-code), opening the
[Markdown compatibility notes](../MARKDOWN_GAPS.md) in Viem, or opening the
[GFM specification](https://github.github.com/gfm/) in your browser. Local links
focus an existing view of that document when it is already open; otherwise they
open a new window.

Angle autolinks: <https://example.com> and <writer@example.com>.

Automatic links: https://example.com/path, www.example.com, and writer@example.com.

Insert Image sits beside Code Block in the toolbar. In Preview, local images
preview at their intrinsic size or shrink proportionally to fit the content
width. Click an image or move the caret onto it to see its selection
outline and location popup; Edit expands that popup to change its location and
alternative text. With Preview off, Code shows the complete image notation.
The folder button beside Location chooses a local file and fills the draft with
a relative path where possible. Insert adds the new image; Apply updates an
existing image. Eligible local previews load immediately after either action.
Expand **Specify size** for pixel Width and Height fields. The lock keeps the
natural aspect ratio, and **Use image size** restores the image's pixel dimensions.
Explicit sizes reopen expanded; clearing both fields restores intrinsic sizing
when applied. Folding the controls preserves their values. Sizes are saved as
passive HTML image attributes.

Standalone images use the **Image** paragraph style. Edit that style to change
margins, borders and padding. Its font sets the extra line spacing below the
image and also applies to image location labels.
Inline images keep the surrounding paragraph layout. With the Insert caret
beside a standalone image, including a sized one, Insert Image and typing add
to its paragraph.
In Preview, Reload (beside Delete) rereads a local image after it changes on disk.

This screenshot uses a same-directory path containing a space:

![Word-style inspector reference](<Word style.png> "Local image in docs")

The diagram below uses `../examples/markdown-image-flow.png`, resolved relative
to this document in `docs/`:

![Local image previews and remote URL placeholders](../examples/markdown-image-flow.png "Relative path to examples")

Remote images display their URL inside a placeholder box. Viem never downloads
these resources. Opening the location explicitly uses your default browser.
Try the image's location popup or [open Google's favicon](http://google.com/favicon.ico).

![Google favicon (remote URL placeholder)](http://google.com/favicon.ico)

This deliberately missing local file shows a broken-image icon followed by its
destination. Create the file later and click Reload in the image popup to retry:

![Missing local image](../examples/missing-image.png "Broken local image test")

Reference links and definitions retain their visible brackets in the
light-purple Markdown reference style. Resolved reference images still preview:

[Full reference][example]

[example](<https://example.com> "A reference definition")

[example]

![Reference image][example-image]

[example]: https://example.com "A reference definition"
[example-image]: <Word style.png>

## Literal code

Inline `code` is monospaced and dark green. Double backticks allow a literal backtick: ``code with a ` backtick``. Code does not interpret *emphasis*, &amp;, or links.

```rust
// Preview highlights this Rust block with the shared Code syntax styles.
fn main() {
    println!("Hello, Viem!");
}
```

The language selector sits inside the block's upper-right corner, beneath its
text, without changing code layout. It is 25% opaque until hovered or its menu
is open. Language changes preserve the document's scroll position. Choose None
to use its Code Block style. New blocks use the preceding block's language,
or the following block's when there is no preceding block; the first defaults
to None.

To leave a code block in Preview, press Enter three times after its last
nonblank line. The third Enter replaces the two empty code lines with an empty
paragraph after the block. A single blank line can stay in the code; Shift-Enter
always adds another code line. Inside a list or quote, the new paragraph stays
in that surrounding container. Front matter needs only two Enters after its
last nonblank line. Backspace in an empty code or front-matter block removes
its delimiters. HTML preformatted blocks keep their literal Enter behavior.

~~~
Tilde fences work too.
**literal bold markers** and <b>literal HTML</b>
~~~

  ```
  This fence is indented by two spaces.
    These two additional spaces stay in the code.
  ```

    Four spaces start an indented code block.
    Blank lines within the block remain literal.

        Extra indentation is retained.

## Thematic breaks

Three supported spellings of a horizontal rule follow, with a paragraph between each so they can be inspected separately.

---

The first rule uses hyphens.

* * *

The second uses spaced asterisks.

___

The third uses underscores.

## Passive HTML and comments

Inline HTML supports <b>bold</b>, <em>emphasis</em>, <del>deleted text</del>, <code>code</code>, <kbd>keyboard text</kbd>, <u>underlined text</u>, <sup>superscript</sup>, and <sub>subscript</sub>.

HTML images use the same local previews and remote location placeholders as
Markdown images. A width or height alone preserves the image's proportions;
both dimensions specify its shape. All images still fit the content width and
the 1024-pixel display cap. Dimensions remain in the source when editing the
image location.

<img src="Word style.png" width="240" alt="Local image with proportional height">

<img src="Word style.png" width="240" height="160" title="Preserved source attribute">

A visible <!-- inline comment --> uses the Comment character style.

<!-- A standalone comment remains visible and editable in Viem. -->

<div>
<p>An HTML paragraph with <strong>strong text</strong>.</p>
<p>Markdown *inside this raw HTML block* remains literal.</p>
</div>

<pre>Preformatted HTML preserves
    indentation and line breaks.</pre>

HTML preformatted blocks can specify a language with `lang`, using the same
highlighting and language selector as fenced code. Changing the language edits
only that attribute; None removes it and keeps the HTML body intact.

<pre lang="rust">fn main() {
    let answer = 42;
    println!("answer: {answer}");
}</pre>

## Intentional empty paragraphs

The larger separator below keeps an editable empty paragraph in Viem.



This paragraph follows that empty paragraph. GitHub collapses surplus blank separator lines.

## Tables

Columns grow to fit their contents. Explicit breaks add lines inside a cell.
To continue after a table, press `o` on its last row or Enter in an empty last
row; in Insert, Down from the last row of a table that ends the document works
too.

| Feature | Example | Count |
| :--- | :---: | ---: |
| Inline formatting | **Bold**, *italic*, and `code` | 12 |
| Explicit breaks | First line<br>Second line | 2 |
| Protected pipes | a\|b and `c\|d` | 4 |
| Empty cells | | 0 |

Header-only tables are valid too:

Left | Center | Right
:-- | :-: | --:

Tables also retain the inset of their enclosing list or quotation:

- A list item with a table

  | Item | Value |
  | --- | ---: |
  | Inside the list | 4 |

> | Quoted item | Value |
> | --- | ---: |
> | Inside the quotation | 7 |

## Unsupported GitHub features

The following examples intentionally demonstrate features that Viem does not implement. Remote-image placeholders and visible reference definitions above are deliberate presentation choices; local Markdown images preview without network access.

### Footnotes and alerts

A footnote reference[^demo-note] does not create a note or backlink.

[^demo-note]: This remains source text.

GitHub alerts are supported:

> [!NOTE]
> Alerts show GitHub's icon and title in the quote's text color.

### Math and diagrams

Inline math stays literal: $x^2 + y^2 = z^2$.

$$
\int_0^1 x^2\,dx = \frac{1}{3}
$$

```mermaid
graph LR
    Writing --> Editing
    Editing --> Saving
```

### Other GitHub features

Emoji shortcodes such as :smile: stay literal. Repository mentions such as @example, issue references such as #123, and a generated table of contents are not implemented. Heading links such as [Literal code](#literal-code) navigate within this document and can be chosen from the link destination combobox.


## Reference controls

Place the caret in [this guide][reference-guide], [reference-guide](<#reference-controls> "Reference controls demonstration"), or
[reference-guide] to edit one use, edit the shared definition, or jump to it.
Open target navigates to this section. The popup also recognizes
[an unresolved reference][missing-guide].

[reference-guide]: #reference-controls "Reference controls demonstration"