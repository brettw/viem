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

Narrow the window to wrap cell text. A word wider than the window extends
the horizontal scroll range for the whole view. Explicit breaks stay in the
same cell at every width.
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

Open the rendered repository file on GitHub. Some examples deliberately
use malformed syntax. Compare the rendered page with the raw file.

1. Try a wide page and a narrow page (about 800 and 320 px of **content**
   width if possible). Record the browser, revision and actual content width.
2. Note which cells wrap, where the first break falls and which element
   scrolls. Resize slowly to find where wrapping gives way to overflow.
3. For HTML examples inspect the rendered elements. Record missing or
   rewritten tags and attributes separately from retained ones with no
   visible effect. Compare computed styles and cell dimensions with the
   control. A screenshot alone cannot distinguish those cases.

Jump to [wrapping](#width-and-wrapping), [alignment](#alignment),
[parsing](#structure-and-parsing), [escaping](#escaping-and-inline-content),
[containers](#tables-in-containers), [spans](#html-tables),
[HTML attributes](#html-attributes), [nested content](#mixed-and-nested-tables)
or [HTML repairs](#html-parsing-and-recovery).

### Width and wrapping

A short table keeps its content width instead of filling the page:

| A | B |
| --- | --- |
| 1 | 2 |

Compare these two tables at the same width. Does the short column stay
at its natural width? Do the first and last words on each line match
between Markdown and HTML?

| Term | Description |
| --- | --- |
| Route | The first train leaves the station before sunrise. The second train takes the same route an hour later. Both stop at the village by the river before reaching the coast. |
| Time | Morning |

<table>
<thead><tr><th>Term</th><th>Description</th></tr></thead>
<tbody>
<tr><td>Route</td><td>The first train leaves the station before sunrise. The second train takes the same route an hour later. Both stop at the village by the river before reaching the coast.</td></tr>
<tr><td>Time</td><td>Morning</td></tr>
</tbody>
</table>

How much width does each column get? Both have the same longest word.
The second contains twice as much text. Compare with the next table,
where the first column has a wider minimum.

| A | B |
| --- | --- |
| The first train leaves the station before sunrise. The second train takes the same route an hour later. Both stop at the village by the river before reaching the coast. | The first train leaves the station before sunrise. The second train takes the same route an hour later. Both stop at the village by the river before reaching the coast. The first train leaves the station before sunrise. The second train takes the same route an hour later. Both stop at the village by the river before reaching the coast. |

| A | B |
| --- | --- |
| The first train leaves the station before sunrise. The second train takes the same route an hour later. Both stop at the village by the river before reaching the coast. | The first train leaves the station before sunrise. The second train takes the same route an hour later. Both stop at the village by the river before reaching the coast. The first train leaves the station before sunrise. The second train takes the same route an hour later. Both stop at the village by the river before reaching the coast. |
| ABCDEFGHIJKLMNOPQRST | x |

Dash counts in the delimiter row never set column widths:

| Narrow source | Very wide delimiter |
|-|--------------------------------------------------------------------------|
| x | y |

Does a long header wrap while short body cells stay on a single line?

| A very long column header that describes the values below in far more words than it needs to | Count |
| --- | ---: |
| a | 1 |
| b | 2 |

#### Break opportunities

Each sample gets its own table so a wide value cannot mask wrapping in
another row. At narrow widths, look for breaks at punctuation, inside a
word, between code words or only at the marked opportunities.

**Bare URL**

| A | B |
| --- | --- |
| 1 | https://example.com/a/very/long/path/with/many/short/parts/and/a/file/near/the/end/index.html?query=value&other=another-long-value |

**Angle autolink**

| A | B |
| --- | --- |
| 1 | <https://example.com/a/very/long/path/with/many/short/parts/and/a/file/near/the/end/index.html?query=value&other=another-long-value> |

**One word**

| A | B |
| --- | --- |
| 1 | PneumonoultramicroscopicsilicovolcanoconiosisPneumonoultramicroscopicsilicovolcanoconiosisPneumonoultramicroscopicsilicovolcanoconiosis |

**With hyphens**

| A | B |
| --- | --- |
| 1 | Pneumonoultramicroscopicsilicovolcanoconiosis-Pneumonoultramicroscopicsilicovolcanoconiosis-Pneumonoultramicroscopicsilicovolcanoconiosis |

**Unspaced code**

| A | B |
| --- | --- |
| 1 | `a_really_long_identifier_without_any_break_opportunity_at_all_which_should_force_horizontal_scrolling` |

**Spaced code**

| A | B |
| --- | --- |
| 1 | `a really long identifier without any break opportunity at all which should force horizontal scrolling` |

**Ordinary spaces**

| A | B |
| --- | --- |
| 1 | spring summer autumn winter spring summer autumn winter |

**Nonbreaking spaces**

| A | B |
| --- | --- |
| 1 | spring&nbsp;summer&nbsp;autumn&nbsp;winter&nbsp;spring&nbsp;summer&nbsp;autumn&nbsp;winter |

**Zero-width spaces**

| A | B |
| --- | --- |
| 1 | spring&#8203;summer&#8203;autumn&#8203;winter&#8203;spring&#8203;summer&#8203;autumn&#8203;winter |

**HTML break opportunities**

| A | B |
| --- | --- |
| 1 | spring<wbr>summer<wbr>autumn<wbr>winter<wbr>spring<wbr>summer<wbr>autumn<wbr>winter |

#### Many columns and different scripts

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

Do these runs of digits end at the same horizontal position? Compare
`font-variant-numeric` on the table and the surrounding paragraph.

1111111111 and 9999999999

| Digits |
| :--- |
| 1111111111 |
| 9999999999 |

#### Hard breaks and images

Explicit line breaks, including repeated, leading and trailing ones:

| Case | Cell |
| --- | --- |
| No break | First Second |
| One break | First<br>Second |
| Self-closing | First<br/>Second<br />Third |
| Two breaks | Paragraph-like<br><br>gap |
| Leading | <br>After a leading break |
| Trailing | Before a trailing break<br> |
| Two trailing | Before two trailing breaks<br><br> |
| Only break | <br> |
| Backslash | A trailing backslash\ |
| Two spaces | Two trailing spaces   |

Keep `Word style.png` beside this file. Compare the image width with
the width of its cell and the table's scrollable width. Does the natural
image shrink before the table starts scrolling? Do two images wrap apart?

| Image | Notes |
| --- | --- |
| ![Word style](Word%20style.png) | Natural size |

| Image | Notes |
| --- | --- |
| <img src="Word%20style.png" width="120" alt="Word style"> | Width 120 |

| Image | Notes |
| --- | --- |
| <img src="Word%20style.png" width="120" alt="Word style"> <img src="Word%20style.png" width="120" alt="Word style"> | Two images |

| Image | Notes |
| --- | --- |
| text before ![Word style](Word%20style.png) text after | Inline with text |

### Alignment

Compare the two Xs in each header and body. The first column has no
alignment. The second explicitly aligns left. Compare the equivalent HTML
cells and the vertical position of each X beside three lines.
In Viem both headers should align with the start of their column text.
GitHub centers the first header.

| X | X |
| --- | :--- |
| Wide sample text | Wide sample text |
| X | X |

<table>
<thead><tr><th>X</th><th align="left">X</th></tr></thead>
<tbody>
<tr><td>Wide sample text</td><td align="left">Wide sample text</td></tr>
<tr><td>X</td><td align="left">X</td></tr>
</tbody>
</table>

In Viem the first two headers follow the data alignment. The third has
an explicit alignment of its own. The fourth has mixed data alignment.

<table>
<thead><tr><th>Right</th><th>Center</th><th align="left">Left</th><th>Mixed</th></tr></thead>
<tbody>
<tr><td align="right">12,345.67</td><td align="center">In progress</td><td align="right">12,345.67</td><td align="right">12,345.67</td></tr>
<tr><td align="right">3</td><td align="center">Done</td><td align="right">3</td><td align="left">Pending</td></tr>
</tbody>
</table>

<table>
<tr><th>X</th><td>X</td><td>one<br>two<br>three</td></tr>
<tr><td>Wide sample text</td><td>Wide sample text</td><td>X</td></tr>
</table>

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

Compare a one-column table with a Setext heading and a delimiter with
only a trailing pipe. Which lines become headings?

| Only |
| --- |
| one column |

Setext control
---

| Only |
--- |
| trailing delimiter pipe |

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

Compare tabs at cell edges with nonbreaking spaces and a tab between words.

|	Tab	|	Separated	|
|	---	|	---	|
|	a	|	b	|
| a	b | a b |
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
| Two in code | `a \\| b` |
| Three in code | `a \\\| b` |
| Entity | a &#124; b and a &vert; b |
| In emphasis | **a \| b** |
| In link text | [a \| b](https://example.com) |
| In destination | [link](https://example.com/?a=1\|2) |
| In HTML attribute | <span title="a \| b">hover me</span> |
| In math | $a \| b$ |
| Other escapes | \*not emphasis\*, \<not html\>, \`not code\` |

Check the last column for the word END. Does a backslash protect the
adjacent separator? Compare a space and a numeric entity before the pipe.

| Case | Value | Last |
| --- | --- | --- |
| Adjacent | end\| END |
| Space | end\ | END |
| Entity | end&#92;| END |

Does a link definition immediately following a row end the table and
resolve the reference, or become another row? Compare the blank line.

| Ref | Value |
| --- | --- |
| A | [first][table-tight] |
[table-tight]: https://example.com/first

| Ref | Value |
| --- | --- |
| B | [second][table-loose] |

[table-loose]: https://example.com/second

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

Here only the body omits the quote marker. Where does the quote end?

> | Lazy | Body |
> | --- | --- |
| outside | or inside |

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

Compare the source and the rendered tree for each group. Inspect the
caption position, header alignment, row order and alternating backgrounds.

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

Does the caption make this small table wider? Compare its position and
line breaks with the short caption above.

<table>
<caption>A much longer caption describing the results for the first three quarters of the year</caption>
<tr><td>Q1</td><td>Q2</td><td>Q3</td></tr>
</table>

#### Headerless tables and cell edits

Compare these examples with the same two columns and two body rows.
The pipe table has a header. Compare it with the headerless version below.

| Train | Platform |
| --- | --- |
| Local | 3 |
| Express | 5 |

Uncheck **Header** in Insert Table and choose 2 columns and 2 body rows.
The inserted HTML table has the same structure as this example once filled. Local and 3 are ordinary data cells in the first row.
There should be no blank row above them.

<table>
<tbody>
<tr><td>Local</td><td>3</td></tr>
<tr><td>Express</td><td>5</td></tr>
</tbody>
</table>

Merge the four body cells of the pipe table. The blank lines let Markdown
format both headers and the four paragraphs inside the merged cell.
Check that the second body row stays covered.

<table>
<thead>
<tr>
<th>

Train

</th>
<th>

Platform

</th>
</tr>
</thead>
<tbody>
<tr>
<td colspan="2" rowspan="2">

Local

3

Express

5

</td>
</tr>
<tr></tr>
</tbody>
</table>

Split horizontal on Local in the headerless table. Only Local gets a
divider underneath it. The 3 should span both halves.

<table>
<tbody>
<tr><td>Local</td><td rowspan="2">3</td></tr>
<tr><td></td></tr>
<tr><td>Express</td><td>5</td></tr>
</tbody>
</table>

Split vertical on Local in the original headerless table. The empty cell
should sit between Local and 3. Express should span the first two cells.

<table>
<tbody>
<tr><td>Local</td><td></td><td>3</td></tr>
<tr><td colspan="2">Express</td><td>5</td></tr>
</tbody>
</table>

#### Column and row spans

<table>
<tr><th rowspan="2">Region</th><th colspan="2">2025</th><th colspan="2">2026</th></tr>
<tr><th>H1</th><th>H2</th><th>H1</th><th>H2</th></tr>
<tr><td rowspan="2">North</td><td>1</td><td>2</td><td>3</td><td>4</td></tr>
<tr><td colspan="2">Merged 5 and 6</td><td>7</td><td>8</td></tr>
<tr><td>South</td><td colspan="4" align="center">One cell across all four periods</td></tr>
</table>

Does the wide cell force both columns to grow? Compare how the extra
height of the left cell is divided between the two rows on the right.

<table>
<tr><td>A</td><td>B</td></tr>
<tr><td colspan="2">The first train leaves the station before sunrise. The second train takes the same route an hour later. Both stop at the village by the river before reaching the coast.</td></tr>
<tr><td rowspan="2">one<br>two<br>three<br>four<br>five<br>six</td><td>top</td></tr>
<tr><td>bottom</td></tr>
</table>

All cells span multiple columns. Check that the middle boundary between
the two halves stays visible and the outside edges line up.

<table>
<tr><td colspan="4">One long heading across all four columns</td></tr>
<tr><td colspan="2">Left</td><td colspan="2">Right</td></tr>
</table>

#### Row groups and invalid spans

The first body has three rows. Does the zero span stop before B1?
Does shading restart at B1? The footer comes first in the source.

<table>
<tfoot><tr><td>Foot</td><td>F1</td></tr></tfoot>
<tbody>
<tr><th rowspan="0">A</th><td>A1</td></tr>
<tr><td>A2</td></tr>
<tr><td>A3</td></tr>
</tbody>
<tbody>
<tr><th>B</th><td>B1</td></tr>
<tr><th>B</th><td>B2</td></tr>
</tbody>
</table>

Here the first span exceeds its group. Does B appear in the first column?
Compare zero, negative and nonnumeric column spans against two ordinary cells.

<table>
<tbody><tr><td rowspan="5">A</td><td>A1</td></tr></tbody>
<tbody>
<tr><td>B</td><td>B1</td></tr>
<tr><td colspan="0">zero</td><td>B2</td></tr>
<tr><td colspan="-2">negative</td><td>B3</td></tr>
<tr><td colspan="bad">invalid</td><td>B4</td></tr>
</tbody>
</table>

With repeated heads and feet, which groups move, disappear or stay in
source order? The labels give their original positions.

<table>
<thead><tr><th>1. Head A</th></tr></thead>
<tfoot><tr><td>2. Foot A</td></tr></tfoot>
<tbody><tr><td>3. Body A</td></tr></tbody>
<thead><tr><th>4. Head B</th></tr></thead>
<tbody><tr><td>5. Body B</td></tr></tbody>
<tfoot><tr><td>6. Foot B</td></tr></tfoot>
</table>

Combined spans and a separate overlap. In the second table, check whether
both 2 and 4 remain visible and which borders cross.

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

Compare the hole after “a” with an explicit empty cell in the next row.
Does the longer row add a fourth column?

<table>
<tr><th>One</th><th>Two</th><th>Three</th></tr>
<tr><td>a</td></tr>
<tr><td>a</td><td></td><td></td><td></td></tr>
<tr><td>a</td><td>b</td><td>c</td><td>d extra column</td></tr>
</table>

Do the `headers` references still match the rendered IDs? Compare Run
with the deliberately missing reference on Read. Inspect `scope`,
`abbr`, `lang`, `title` and `summary` as well.

<table summary="Weekly plan">
<thead><tr><td></td><th id="day-mon" scope="col" abbr="M">Monday</th><th scope="col">Tuesday</th></tr></thead>
<tbody>
<tr><th id="time-am" scope="row">Morning</th><td headers="day-mon time-am" lang="en" title="Outside">Run</td><td>Rest</td></tr>
<tr><th scope="row">Evening</th><td headers="missing-day">Read</td><td>Write</td></tr>
</tbody>
</table>

### HTML attributes

#### Horizontal and vertical alignment

The body sets right and top alignment. The second row overrides both.
Compare the first two cells in each row to see which level wins.

<table>
<tbody align="right" valign="top">
<tr><td>Group</td><td align="left" valign="bottom">Cell</td><td>one<br>two<br>three</td></tr>
<tr align="center" valign="middle"><td>Row</td><td align="left" valign="bottom">Cell</td><td>one<br>two<br>three</td></tr>
<tr><td>Wide sample text</td><td>Wide sample text</td><td>X</td></tr>
</tbody>
</table>

Compare each position with the default. Do the first baselines of the
two differently sized samples line up? Check whether justification
changes spacing on wrapped lines.

<table>
<tr><td>Default</td><td valign="top">Top</td><td valign="middle">Middle</td><td valign="bottom">Bottom</td><td>one<br>two<br>three<br>four</td></tr>
<tr><td valign="baseline">Base</td><td valign="baseline"><h3>Large</h3></td><td>Default</td><td>X</td><td>one<br>two<br>three<br>four</td></tr>
</table>

<table>
<tr><td align="left">The first train leaves the station before sunrise. The second train takes the same route an hour later. Both stop at the village by the river before reaching the coast.</td><td align="justify">The first train leaves the station before sunrise. The second train takes the same route an hour later. Both stop at the village by the river before reaching the coast.</td></tr>
</table>

#### Direction

Compare the position of First and the placement of the digits with and
without `dir="rtl"` on the table. The third table overrides direction
inside individual cells.

<table>
<tr><th>First</th><th>Second</th></tr>
<tr><td>أولاً 123</td><td>English 123</td></tr>
</table>

<table dir="rtl">
<tr><th>First</th><th>Second</th></tr>
<tr><td>أولاً 123</td><td>English 123</td></tr>
</table>

<table dir="rtl">
<tr><th>First</th><th>Second</th></tr>
<tr><td dir="ltr">أولاً 123</td><td dir="auto">English 123</td></tr>
</table>

#### Cell width and height

Compare the same four cells with one change at a time. Measure the
column widths and row heights at both page sizes.

**Control**

<table>
<tr><td>A</td><td>B</td></tr>
<tr><td>1</td><td>2</td></tr>
</table>

**First cell 240 px wide**

<table>
<tr><td width="240">A</td><td>B</td></tr>
<tr><td>1</td><td>2</td></tr>
</table>

**First cell 75% wide**

<table>
<tr><td width="75%">A</td><td>B</td></tr>
<tr><td>1</td><td>2</td></tr>
</table>

**Conflicting widths of 120 and 240 px in the same column**

<table>
<tr><td width="120">A</td><td>B</td></tr>
<tr><td width="240">1</td><td>2</td></tr>
</table>

**Two 75% columns**

<table>
<tr><td width="75%">A</td><td width="75%">B</td></tr>
<tr><td>1</td><td>2</td></tr>
</table>

**Zero and invalid widths**

<table>
<tr><td width="0">A</td><td width="bad">B</td></tr>
<tr><td>1</td><td>2</td></tr>
</table>

Do width hints change wrapping? Compare two equal columns against a
fixed first column and then a percentage first column. Look at the line
breaks as well as the total table width.

<table>
<tr><td>spring summer autumn winter spring summer autumn winter</td><td>spring summer autumn winter spring summer autumn winter</td></tr>
</table>

<table>
<tr><td width="120">spring summer autumn winter spring summer autumn winter</td><td>spring summer autumn winter spring summer autumn winter</td></tr>
</table>

<table>
<tr><td width="25%">spring summer autumn winter spring summer autumn winter</td><td>spring summer autumn winter spring summer autumn winter</td></tr>
</table>

**First cell 80 px tall**

<table>
<tr><td height="80">A</td><td>B</td></tr>
<tr><td>1</td><td>2</td></tr>
</table>

**First row 80 px tall**

<table>
<tr height="80"><td>A</td><td>B</td></tr>
<tr><td>1</td><td>2</td></tr>
</table>

#### No wrapping

Compare ordinary wrapping, bare `nowrap` and `nowrap="false"` in that
order. Does the explicit break before “Next line” survive in all three?

<table>
<tr><td>The first train leaves the station before sunrise. The second train takes the same route an hour later. Both stop at the village by the river before reaching the coast.<br>Next line</td><td>X</td></tr>
</table>

<table>
<tr><td nowrap>The first train leaves the station before sunrise. The second train takes the same route an hour later. Both stop at the village by the river before reaching the coast.<br>Next line</td><td>X</td></tr>
</table>

<table>
<tr><td nowrap="false">The first train leaves the station before sunrise. The second train takes the same route an hour later. Both stop at the village by the river before reaching the coast.<br>Next line</td><td>X</td></tr>
</table>

#### Table width and placement

Compare the two-row control with a fixed width, a percentage width and
each alignment. Check whether adjacent text flows beside the table.

**Control**

<table>
<tr><td>A</td><td>B</td><td>C</td></tr>
<tr><td>1</td><td>2</td><td>3</td></tr>
</table>

**Width 480**

<table width="480">
<tr><td>A</td><td>B</td><td>C</td></tr>
<tr><td>1</td><td>2</td><td>3</td></tr>
</table>

**Width 100%**

<table width="100%">
<tr><td>A</td><td>B</td><td>C</td></tr>
<tr><td>1</td><td>2</td><td>3</td></tr>
</table>

**Center**

<table align="center">
<tr><td>A</td><td>B</td><td>C</td></tr>
<tr><td>1</td><td>2</td><td>3</td></tr>
</table>

**Left**

<table align="left">
<tr><td>A</td><td>B</td><td>C</td></tr>
<tr><td>1</td><td>2</td><td>3</td></tr>
</table>

Text following the left-aligned table.

**Right**

<table align="right">
<tr><td>A</td><td>B</td><td>C</td></tr>
<tr><td>1</td><td>2</td><td>3</td></tr>
</table>

Text following the right-aligned table.

#### Borders, spacing and colors

Each table changes one attribute from the control. Inspect the outer
edge separately from the grid lines between cells.

**Control**

<table>
<tr><td>A</td><td>B</td><td>C</td></tr>
<tr><td>1</td><td>2</td><td>3</td></tr>
</table>

**Border**

<table border="8">
<tr><td>A</td><td>B</td><td>C</td></tr>
<tr><td>1</td><td>2</td><td>3</td></tr>
</table>

**Frame**

<table frame="void">
<tr><td>A</td><td>B</td><td>C</td></tr>
<tr><td>1</td><td>2</td><td>3</td></tr>
</table>

**Rules**

<table rules="none">
<tr><td>A</td><td>B</td><td>C</td></tr>
<tr><td>1</td><td>2</td><td>3</td></tr>
</table>

**Cell padding**

<table cellpadding="30">
<tr><td>A</td><td>B</td><td>C</td></tr>
<tr><td>1</td><td>2</td><td>3</td></tr>
</table>

**Cell spacing**

<table cellspacing="20">
<tr><td>A</td><td>B</td><td>C</td></tr>
<tr><td>1</td><td>2</td><td>3</td></tr>
</table>

**Background**

<table bgcolor="yellow">
<tr><td>A</td><td>B</td><td>C</td></tr>
<tr><td>1</td><td>2</td><td>3</td></tr>
</table>

**Inline style**

<table style="width: 100%; border: 6px solid red">
<tr><td>A</td><td>B</td><td>C</td></tr>
<tr><td>1</td><td>2</td><td>3</td></tr>
</table>

**Class**

<table class="wide">
<tr><td>A</td><td>B</td><td>C</td></tr>
<tr><td>1</td><td>2</td><td>3</td></tr>
</table>

**Cell background, style and class**

<table>
<tr><td bgcolor="yellow">A</td><td style="color: red">B</td><td class="wide">C</td></tr>
<tr><td>1</td><td>2</td><td>3</td></tr>
</table>

**Columns**

Compare the control with a bare `col` and a `colgroup`. Check which
elements and widths survive and whether B and C share the span.

<table>
<tr><td>A</td><td>B</td><td>C</td></tr>
<tr><td>1</td><td>2</td><td>3</td></tr>
</table>

<table>
<col width="300">
<tr><td>A</td><td>B</td><td>C</td></tr>
<tr><td>1</td><td>2</td><td>3</td></tr>
</table>

<table>
<colgroup><col width="300"><col span="2" width="80"></colgroup>
<tr><td>A</td><td>B</td><td>C</td></tr>
<tr><td>1</td><td>2</td><td>3</td></tr>
</table>

### Mixed and nested tables

Compare the same text on the opening line, on the next line and after
a blank line. Where does emphasis first appear?

<table>
<tr><td>**same text**</td></tr>
<tr><td>
**same text**
</td></tr>
<tr><td>

**same text**

</td></tr>
</table>

In the second cell below, check whether the paragraph, list, quote, code
block and pipe table stay inside the same outer cell. Does the final row
remain part of the outer table?

<table>
<tr>
<td>**literal asterisks** and `literal backticks` on an HTML line</td>
<td>

**Bold** and `code` after a blank line

- A list
- inside a cell

> A Markdown quote with *emphasis*.

```rust
fn in_a_cell() {}
```

| Nested | Pipe table |
| --- | --- |
| a | b |

</td>
</tr>
<tr><td>Last row</td><td>Still outside the inner table</td></tr>
</table>

Can a single line of raw HTML create a nested table inside a pipe cell?
Check that END and the next row stay in the outer grid.

| A | B | C |
| --- | --- | --- |
| Before | <table><tr><td>Inner A</td><td>Inner B</td></tr></table> | END |
| After | Plain | END |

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

#### Nested widths and preformatted text

Compare plain prose with the same prose in an inner table. Repeat with
one long word. At narrow widths, does the inner table scroll, does the
outer table scroll, or do both scroll?

<table>
<tr><td>Outer</td><td>The first train leaves the station before sunrise. The second train takes the same route an hour later. Both stop at the village by the river before reaching the coast.</td></tr>
</table>

<table>
<tr><td>Outer</td><td><table><tr><td>The first train leaves the station before sunrise. The second train takes the same route an hour later. Both stop at the village by the river before reaching the coast.</td></tr></table></td></tr>
</table>

<table>
<tr><td>Outer</td><td>ABCDEFGHIJKLMNOPQRSTUVWXYZABCDEFGHIJKLMNOPQRSTUVWXYZABCDEFGHIJKLMNOPQRSTUVWXYZABCDEFGHIJKLMNOPQRSTUVWXYZ</td></tr>
</table>

<table>
<tr><td>Outer</td><td><table><tr><td>ABCDEFGHIJKLMNOPQRSTUVWXYZABCDEFGHIJKLMNOPQRSTUVWXYZABCDEFGHIJKLMNOPQRSTUVWXYZABCDEFGHIJKLMNOPQRSTUVWXYZ</td></tr></table></td></tr>
</table>

Compare inline code with preformatted code containing the same spaces.
Check for wrapping and a scrollbar inside the code block itself.

<table>
<tr><td>Outer</td><td><code>The first train leaves the station before sunrise. The second train takes the same route an hour later. Both stop at the village by the river before reaching the coast.</code></td></tr>
</table>

<table>
<tr><td>Outer</td><td><pre><code>The first train leaves the station before sunrise. The second train takes the same route an hour later. Both stop at the village by the river before reaching the coast.</code></pre></td></tr>
</table>

### HTML parsing and recovery

Inspect the implied body, omitted closing tags, uppercase names and
unquoted alignment. Where does the stray text in the second table go?

<TABLE>
<TR><TH>Omitted<TH>end tags
<TR><TD ALIGN=right>1<TD>unquoted attribute
<TR><TD>2<TD>last row
</TABLE>

<table>
stray text inside the table element
<tr><td>a</td><td>b</td></tr>
</table>

Do the rows on either side of a blank line still share the same grid?

<table>
<tr><td>Before the blank line</td></tr>

<tr><td>After the blank line</td></tr>
</table>

Compare two and four spaces after a blank line. Check whether the row
appears as code, where the code lands and whether the final row survives.

<table>
  <tr><td>Indented two spaces</td></tr>

  <tr><td>Indented two spaces after a blank line</td></tr>
<tr><td>Final row</td></tr>
</table>

<table>
  <tr><td>Indented two spaces</td></tr>

    <tr><td>Indented four spaces after a blank line</td></tr>
<tr><td>Final row</td></tr>
</table>

Does Markdown resume immediately after a closing table tag, or only
after a blank line? Compare the two lines below the adjacent tables.

<table><tr><td>First table</td></tr></table>
<table><tr><td>Second table</td></tr></table>
**Immediately after the closing tag**

**After the blank line**

Check the implied row in the first table and the missing closing table
tag before the second one. Does the following paragraph stay outside?

<table><td>First</td><td>Implicit row</td></tr>
<table><tr><td>Second</td><td>Explicit row</td></tr></table>

This paragraph follows both tables.

The closing tags in the attribute, comment, entity and code sample
should leave the actual table intact. Check for the final row.

<table>
<tr><td title="</table>">Attribute</td><td><!-- </table> -->Comment</td></tr>
<tr><td>&lt;/table&gt;</td><td>

`</table>`

</td></tr>
<tr><td>Final</td><td>Row</td></tr>
</table>

An HTML table in a list item and in a quote:

- List item

  <table><tr><td>HTML table</td><td>in a list</td></tr></table>

> <table><tr><td>HTML table</td><td>in a quote</td></tr></table>

Empty and degenerate tables:

<table></table>

<table><caption>Caption only</caption></table>

<table><tr></tr><tr><td></td></tr></table>

Compare this table with and without a separate head. Does the first
shaded row change when the header belongs to the body?

<table>
<thead><tr><th>Header</th><th>Row 1</th></tr></thead>
<tbody>
<tr><td>Row 2</td><td>striped?</td></tr>
<tr><td>Row 3</td><td></td></tr>
<tr><td>Row 4</td><td>striped?</td></tr>
</tbody>
</table>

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