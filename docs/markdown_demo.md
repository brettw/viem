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

## Table compatibility tests

These cases probe how GitHub renders tables, as groundwork for complete table
support. They are not all supported by Viem yet. Each case says what GFM and
GitHub's stylesheet predict; anything GitHub does differently is a finding.
Compare at several browser widths: GitHub sizes a table to its content up to
the page width and then is expected to wrap cell text, scrolling the table
horizontally only when its content cannot get narrow enough.

### Width and wrapping

A short table keeps its content width instead of filling the page:

| A | B |
| --- | --- |
| 1 | 2 |

Long prose in one column should wrap once the table reaches the page width,
while the short column keeps its natural width:

| Term | Description |
| --- | --- |
| Wrapping | This description is deliberately long so that the table must decide how to share the available width. When a table's natural width exceeds its container, the browser's automatic table layout gives each column at least its narrowest unbreakable width and divides the remaining space in proportion to each column's natural width. Short columns should therefore stay on one line while this paragraph wraps onto several lines. |
| Short | Fits on one line. |

Two long prose columns share the width roughly in proportion to their natural
lengths:

| Shorter prose | Longer prose |
| --- | --- |
| This column has a moderately long sentence that would need some wrapping on a narrow window but not much more. | This column has much more text. It keeps going well past the length of the first column so that, if widths are distributed in proportion to natural content width, it will receive noticeably more of the table than its neighbour. It continues with a few more clauses, just to make the difference obvious, and then it ends. |

Dash counts in the delimiter row never set column widths:

| Narrow source | Very wide delimiter |
|-|--------------------------------------------------------------------------|
| x | y |

A long header over short body cells should wrap the header rather than the
data:

| A very long column header that describes the values below in far more words than it needs to | Count |
| --- | ---: |
| a | 1 |
| b | 2 |

Unbreakable content cannot wrap. GitHub's `word-wrap: break-word` does not
reduce a cell's minimum width, so these rows should make the table scroll
horizontally instead of breaking the text:

| Kind | Value |
| --- | --- |
| Long URL | https://example.com/a/very/long/path/that/keeps/going/without/any/spaces/so/it/cannot/wrap/anywhere/in/the/cell/index.html?query=value&other=another-long-value |
| Long word | Pneumonoultramicroscopicsilicovolcanoconiosis-Pneumonoultramicroscopicsilicovolcanoconiosis-Pneumonoultramicroscopicsilicovolcanoconiosis |
| Unspaced code | `a_really_long_identifier_without_any_break_opportunity_at_all_which_should_force_horizontal_scrolling` |
| Spaced code | `code spans use white-space: break-spaces, so a long code span containing ordinary spaces like this one can still wrap between its words` |
| Angle autolink | <https://example.com/an/explicit/autolink/that/is/also/very/long/and/has/no/spaces/whatsoever/in/it> |

Many short columns: do headers wrap before the table scrolls?

| Column one | Column two | Column three | Column four | Column five | Column six | Column seven | Column eight | Column nine | Column ten | Column eleven | Column twelve | Column thirteen | Column fourteen |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| alpha | beta | gamma | delta | epsilon | zeta | eta | theta | iota | kappa | lambda | mu | nu | xi |
| 1 | 2 | 3 | 4 | 5 | 6 | 7 | 8 | 9 | 10 | 11 | 12 | 13 | 14 |

Scripts and wide characters: CJK breaks between characters, Thai has no spaces,
right-to-left text keeps the table's left-to-right column order, and emoji and
combining marks stay whole:

| Script | Sample |
| --- | --- |
| Chinese | 这是一个很长的中文句子，没有空格，但是浏览器可以在任意两个汉字之间换行，所以这个单元格应该能够正常折行而不会导致表格横向滚动。这是一个很长的中文句子，没有空格。 |
| Japanese | これは日本語の長い文章です。単語の間に空白はありませんが、ブラウザは文字の間で改行できるため、このセルは折り返されるはずです。 |
| Thai | ภาษาไทยไม่มีการเว้นวรรคระหว่างคำดังนั้นเบราว์เซอร์ต้องใช้พจนานุกรมเพื่อหาตำแหน่งที่สามารถตัดบรรทัดได้ในประโยคยาวๆแบบนี้ |
| Arabic | هذه جملة عربية طويلة لاختبار اتجاه النص من اليمين إلى اليسار داخل خلية جدول مع English words mixed in. |
| Hebrew | זהו משפט בעברית עם 123 מספרים ו־English באמצע. |
| Emoji | 👩‍👩‍👧‍👦 family, 🇺🇸 flag, 👍🏽 skin tone, ❤️ heart |
| Combining | e&#x301; versus é, Z̤͔ͧ̑̓ä͖̭̈̇lͮ̒ͫǧ̗͚̚o̙̔ͮ̇͐̇ |
| Tabular figures | 1,111.11 |
| Tabular figures | 9,999.99 |

Explicit line breaks, including repeated, leading and trailing ones:

| Case | Cell |
| --- | --- |
| One break | First<br>Second |
| Self-closing | First<br/>Second<br />Third |
| Two breaks | Paragraph-like<br><br>gap |
| Leading | <br>After a leading break |
| Trailing | Before a trailing break<br> |
| Backslash | A trailing backslash\ |
| Two spaces | Two trailing spaces   |

Images in cells: GitHub caps images at the cell width with `max-width: 100%`.

| Image | Notes |
| --- | --- |
| ![Word style](Word%20style.png) | Natural size, capped by the cell |
| <img src="Word%20style.png" width="120" alt="Word style"> | HTML width 120 |
| <img src="Word%20style.png" width="120" alt="Word style"> <img src="Word%20style.png" width="120" alt="Word style"> | Two images side by side |
| text before ![Word style](Word%20style.png) text after | Inline with text |

### Alignment

Every alignment, with wrapped text to show how continuation lines align:

| Default | Left | Center | Right |
| --- | :--- | :---: | ---: |
| The default column has no colon in its delimiter, so GitHub writes no align attribute. | The left column has a leading colon and an explicit left align attribute. | The center column has colons on both sides and should center every wrapped line. | The right column has a trailing colon and should right-align every wrapped line. |
| short | short | short | short |
| 1 | 22 | 333 | 4444 |

Minimal and padded delimiters: `|:-|:-:|-:|`, spaces around colons, and a
delimiter row without outer pipes.

|L|C|R|
|:-|:-:|-:|
|a|b|c|

|  L  |  C  |  R  |
|  :---   |  :---:   |   ---:  |
| a | b | c |

L | C | R
:- | :-: | -:
a | b | c

Alignment still applies to cells padded in short rows and to header cells:

| Left | Center | Right |
| :--- | :---: | ---: |
| only one cell |
| a | b |

### Structure and parsing

Without leading or trailing pipes, or with only one of them:

Left | Right
--- | ---
a | b

| Leading only | pipes
| --- | ---
| a | b

Trailing only | pipes |
--- | --- |
a | b |

A single column needs a pipe to be a table:

| Only |
| --- |
| one column |

Rows with too few cells are padded; extra cells are dropped:

| One | Two | Three |
| --- | --- | --- |
| 1 |
| 1 | 2 | 3 | 4 | 5 |
| | | |

A following line without pipes is still a row (GFM example 202):

| Name | Value |
| --- | --- |
| a | 1 |
this line is a row
and so is this one.

This paragraph follows a blank line and ends the table.

A delimiter row with the wrong number of cells is not a table:

| One | Two |
| --- |
| a | b |

A table directly after a paragraph line, without a blank line:
| Interrupts | Paragraph |
| --- | --- |
| a | b |

A table directly followed by other blocks with no blank line ends at each of
them:

| Followed by | Quote |
| --- | --- |
| a | b |
> This quote follows the table.

| Followed by | Heading |
| --- | --- |
| a | b |
#### Heading after table

| Followed by | List |
| --- | --- |
| a | b |
- List item after table

| Followed by | Rule |
| --- | --- |
| a | b |
***

| Followed by | Fence |
| --- | --- |
| a | b |
```
fenced code after table
```

| Followed by | HTML |
| --- | --- |
| a | b |
<div>An HTML block after the table.</div>

Two tables with no blank line between them:

| First | Table |
| --- | --- |
| a | b |
| Second | Table |
| --- | --- |
| c | d |

Indentation: up to three spaces is still a table; four spaces is code.

   | Three | spaces |
   | --- | --- |
   | a | b |

    | Four | spaces |
    | --- | --- |
    | a | b |

Empty header cells and an entirely empty header row:

| | Empty first header |
| --- | --- |
| a | b |

| | |
| --- | --- |
| no | headers |

Whitespace: cells are trimmed; nonbreaking spaces and tabs are content.

|	Tab	|	Separated	|
|	---	|	---	|
|	a	|	b	|
| &nbsp;&nbsp;&nbsp;indented with nbsp | trailing nbsp&nbsp;&nbsp;&nbsp; |

### Escaping and inline content

Pipes split cells before inline parsing, so they need escaping even inside
code, links and HTML:

| Case | Source result |
| --- | --- |
| Escaped text | a \| b |
| Escaped in code | `a \| b` |
| Unescaped in code | `a | b` |
| Double backslash | a \\| b |
| Triple backslash | a \\\| b |
| Entity | a &#124; b and a &vert; b |
| In emphasis | **a \| b** |
| In link text | [a \| b](https://example.com) |
| In destination | [link](https://example.com/?a=1\|2) |
| In HTML attribute | <span title="a \| b">hover me</span> |
| In math | $a \| b$ |
| Other escapes | \*not emphasis\*, \<not html\>, \`not code\` |

Inline formatting and GitHub extensions inside cells:

| Feature | Example |
| --- | --- |
| Emphasis | *italic*, **bold**, ***both***, ~~strike~~, ~single tilde~ |
| Code | `code`, ``code with ` backtick`` |
| Links | [inline](https://example.com), [reference][reference-guide], https://example.com, www.example.com, <https://example.com> |
| Section link | [Tables](#tables) |
| Inline HTML | <kbd>Ctrl</kbd>+<kbd>C</kbd>, H<sub>2</sub>O, x<sup>2</sup>, <ins>inserted</ins>, <mark>marked</mark>, <abbr title="Graphical">GUI</abbr> |
| Details | <details><summary>Expand</summary>Hidden cell content</details> |
| Emoji shortcode | :tada: :+1: |
| Math | $e^{i\pi} + 1 = 0$ |
| Footnote | A note reference[^table-note] |
| Mention and issue | @example and #1 |
| Task marker | [ ] not a checkbox, [x] neither |
| Comment | before <!-- hidden comment --> after |

[^table-note]: A footnote referenced from a table cell.

Block syntax is literal inside a cell:

| Looks like | Cell |
| --- | --- |
| Heading | # Not a heading |
| List | - not a list item |
| Ordered | 1. not a list |
| Quote | > not a quote |
| Rule | --- |
| Fence | ```not a fence``` |

### Tables in containers

1. A table in an ordered list item:

   | Inside | Ordered list |
   | --- | --- |
   | a | b |

   - A table in a nested list item:

     | Nested | List |
     | :-: | --: |
     | c | d |

> A table in a quote after a paragraph:
>
> | Quoted | Table |
> | --- | --- |
> | a | b |
>
> > | Doubly | Quoted |
> > | --- | --- |
> > | c | d |

Lazy continuation: these table lines after the first omit the quote marker.

> | Lazy | Quote |
| --- | --- |
| a | b |

> [!TIP]
> A table in an alert:
>
> | Alert | Table |
> | --- | --- |
> | a | b |

<details>
<summary>A table in a details element</summary>

| Hidden | Table |
| --- | --- |
| a | b |

</details>

### HTML tables

GitHub keeps `table`, `caption`, `thead`, `tbody`, `tfoot`, `tr`, `th` and `td`,
and the attributes `align`, `valign`, `width`, `height`, `nowrap`, `colspan`,
`rowspan`, `scope`, `headers`, `border`, `frame`, `rules`, `span`, `dir`,
`lang` and `title`. It removes `style`, `class`, `bgcolor`, `cellpadding`,
`cellspacing`, `col` and `colgroup`.

A complete table with caption, head, body and foot. Do header cells center?

<table>
<caption>Quarterly results</caption>
<thead>
<tr><th>Quarter</th><th>Revenue</th><th>Notes</th></tr>
</thead>
<tbody>
<tr><td>Q1</td><td align="right">1,000</td><td>Steady start</td></tr>
<tr><td>Q2</td><td align="right">12,500</td><td>Launch</td></tr>
<tr><td>Q3</td><td align="right">9,750</td><td>Seasonal dip</td></tr>
</tbody>
<tfoot>
<tr><th>Total</th><td align="right">23,250</td><td></td></tr>
</tfoot>
</table>

Column and row spans:

<table>
<tr><th rowspan="2">Region</th><th colspan="2">2025</th><th colspan="2">2026</th></tr>
<tr><th>H1</th><th>H2</th><th>H1</th><th>H2</th></tr>
<tr><td rowspan="2">North</td><td>1</td><td>2</td><td>3</td><td>4</td></tr>
<tr><td colspan="2">Merged 5 and 6</td><td>7</td><td>8</td></tr>
<tr><td>South</td><td colspan="4" align="center">One cell across all four periods</td></tr>
</table>

Awkward spans: overlap, spans past the edge, `rowspan="0"` (to the end of its
section) and `colspan="0"` (treated as 1):

<table>
<tr><td rowspan="3">A rowspan 3</td><td>B</td><td>C</td></tr>
<tr><td colspan="3">D colspan 3 runs past the grid</td></tr>
<tr><td>E</td><td rowspan="5">F rowspan 5 past the end</td></tr>
<tr><td rowspan="0">G rowspan 0</td><td colspan="0">H colspan 0</td><td>I</td></tr>
<tr><td>J</td><td>K</td></tr>
</table>

<table>
<tr><td>1</td><td rowspan="2">2 spans down</td><td>3</td></tr>
<tr><td colspan="3">4 spans right into 2's cell</td></tr>
</table>

Rows with different numbers of cells:

<table>
<tr><th>One</th><th>Two</th><th>Three</th></tr>
<tr><td>a</td></tr>
<tr><td>a</td><td>b</td><td>c</td><td>d extra column</td></tr>
</table>

Row headers in the body, `scope`, and `headers`:

<table>
<thead><tr><td></td><th scope="col">Mon</th><th scope="col">Tue</th></tr></thead>
<tbody>
<tr><th scope="row">Morning</th><td headers="m">Run</td><td>Rest</td></tr>
<tr><th scope="row">Evening</th><td>Read</td><td>Write</td></tr>
</tbody>
</table>

Presentational attributes: `align` and `valign` on rows and cells, `width` in
pixels and percent, `height` and `nowrap`:

<table>
<tr valign="top"><td width="80">width 80, valign top from the row</td><td width="50%" height="80">width 50%, height 80</td><td valign="bottom">valign bottom</td><td valign="middle">valign middle</td></tr>
<tr align="right"><td>row align right</td><td align="left">cell align left overrides</td><td align="center">center</td><td align="justify">justify alignment on a cell with enough text to wrap onto more than one line in a narrow column</td></tr>
<tr><td nowrap>nowrap keeps this long cell on a single line even when the table is wider than the page</td><td colspan="3">Ordinary cell text that may wrap normally.</td></tr>
</table>

Table-level attributes that GitHub's stylesheet may override: `width="100%"`,
`align`, `border`, `frame`, `rules`, `dir`, and removed `style`, `bgcolor`,
`cellpadding` and `class`:

<table width="100%">
<tr><td>width="100%": does the table fill the page?</td><td>b</td></tr>
</table>

<table align="center">
<tr><td>align="center" on the table</td><td>b</td></tr>
</table>

<table align="right">
<tr><td>align="right" on the table</td><td>b</td></tr>
</table>

<table border="0" frame="void" rules="none" cellpadding="20" cellspacing="10">
<tr><td>border 0, frame void, rules none, cellpadding 20</td><td>b</td></tr>
</table>

<table dir="rtl">
<tr><th>أولاً</th><th>ثانياً</th></tr>
<tr><td>dir="rtl" reverses the column order</td><td>b</td></tr>
</table>

<table style="width: 100%; border: 3px solid red" class="wide" bgcolor="yellow">
<tr><td style="color: red" bgcolor="yellow">style, class and bgcolor are removed</td><td>b</td></tr>
</table>

Column groups are removed, so their widths and spans have no effect:

<table>
<colgroup><col width="300"><col span="2" width="40"></colgroup>
<tr><td>col width 300</td><td>col 40</td><td>col 40</td></tr>
</table>

Markdown on the same line as HTML stays literal; Markdown separated by blank
lines inside a cell is parsed, including block content and a nested pipe table:

<table>
<tr>
<td>**literal asterisks** and `literal backticks` on an HTML line</td>
<td>

**Bold** and `code` after a blank line

- A list
- inside a cell

```rust
fn in_a_cell() {}
```

| Nested | Pipe table |
| --- | --- |
| a | b |

</td>
</tr>
</table>

A nested HTML table, and block HTML inside cells:

<table>
<tr><td>Outer cell</td><td>
<table><tr><td>Inner</td><td>table</td></tr><tr><td colspan="2">inner span</td></tr></table>
</td></tr>
<tr><td><p>A paragraph</p><p>Another paragraph</p></td><td><ul><li>HTML list</li><li>in a cell</li></ul></td></tr>
<tr><td><pre>pre text keeps    spaces
and line breaks</pre></td><td><blockquote>An HTML quote in a cell</blockquote></td></tr>
<tr><td><details><summary>Details</summary>Hidden content</details></td><td><h3>Heading in a cell</h3></td></tr>
</table>

Wrapping in HTML tables should match pipe tables:

<table>
<tr><th>Term</th><th>Description</th></tr>
<tr><td>Wrapping</td><td>This HTML cell is deliberately long so that the table must decide how to share the available width with the narrow column. When the table's natural width exceeds its container, the browser's automatic table layout should wrap this text over several lines while the short column stays on one line, exactly as it does in the equivalent pipe table above.</td></tr>
<tr><td>Unbreakable</td><td><code>an_html_code_element_without_any_break_opportunity_at_all_which_should_force_horizontal_scrolling</code></td></tr>
</table>

HTML parsing repairs: implied `tbody`, omitted end tags, uppercase tags and
unquoted attributes, and stray text moved before the table:

<TABLE>
<TR><TH>Omitted<TH>end tags
<TR><TD ALIGN=right>1<TD>unquoted attribute
<TR><TD>2<TD>last row
</TABLE>

<table>
stray text inside the table element
<tr><td>a</td><td>b</td></tr>
</table>

A blank line inside an HTML table splits the HTML block; the rows that follow
still form part of the same table:

<table>
<tr><td>Before the blank line</td></tr>

<tr><td>After the blank line</td></tr>
</table>

After a blank line, an indented row becomes a code block, which breaks the
table:

<table>
  <tr><td>Indented two spaces</td></tr>

    <tr><td>Indented four spaces after a blank line</td></tr>
</table>

An HTML table in a list item and in a quote:

- List item

  <table><tr><td>HTML table</td><td>in a list</td></tr></table>

> <table><tr><td>HTML table</td><td>in a quote</td></tr></table>

Empty and degenerate tables:

<table></table>

<table><caption>Caption only</caption></table>

<table><tr></tr><tr><td></td></tr></table>

Body striping counts rows in each section. In a table without `thead`, the
header row is row one and the stripes shift:

<table>
<tr><th>Header</th><th>Row 1</th></tr>
<tr><td>Row 2</td><td>striped?</td></tr>
<tr><td>Row 3</td><td></td></tr>
<tr><td>Row 4</td><td>striped?</td></tr>
</table>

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