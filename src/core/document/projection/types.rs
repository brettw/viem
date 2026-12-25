use super::*;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Format {
    PlainText,
    /// Markdown presented as formatted text (Markdown Preview). Its source is
    /// edited literally as Code with the Markdown language.
    Markdown,
    /// Literal source text with disposable, asynchronously computed syntax styles.
    Code,
}

impl Format {
    pub const fn is_code(self) -> bool {
        matches!(self, Self::Code)
    }

    /// The projection this format is shown through. Text and Code share the
    /// Literal projection and differ only in their style layer.
    pub const fn projection_kind(self) -> ProjectionKind {
        match self {
            Self::Markdown => ProjectionKind::Preview,
            Self::PlainText | Self::Code => ProjectionKind::Literal,
        }
    }

    /// Formats with identity semantics after decoding and physical line endings.
    pub const fn is_literal(self) -> bool {
        matches!(self, Self::PlainText | Self::Code)
    }

    /// Markdown presented as formatted text.
    pub const fn is_markdown(self) -> bool {
        matches!(self, Self::Markdown)
    }
}

/// The structure a document state holds: decoded text with one block per
/// hard line, or the Markdown formatted projection. Styling is a separate
/// layer, so Text and Code are both Literal.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ProjectionKind {
    Literal,
    Preview,
}

impl ProjectionKind {
    /// The format whose adapter builds this structure.
    pub const fn structure_format(self) -> Format {
        match self {
            Self::Literal => Format::PlainText,
            Self::Preview => Format::Markdown,
        }
    }
}

/// Whether a literal view is styled as Text or as Code. It is buffer state,
/// never part of history, and changing it reprojects nothing.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum LiteralStyle {
    #[default]
    Text,
    Code,
}

/// What one view asks of the buffer. A diff's live view is always Code.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub struct ViewPresentation {
    /// The view compares its text with a base and so shows literal Code.
    pub diff: bool,
    /// The view shows a Markdown buffer in Preview. Ignored by a buffer that
    /// is not Markdown and by a diff view.
    pub preview: bool,
}

impl ViewPresentation {
    pub const fn diff() -> Self {
        Self {
            diff: true,
            preview: false,
        }
    }
    pub const fn preview() -> Self {
        Self {
            diff: false,
            preview: true,
        }
    }
    pub const fn literal() -> Self {
        Self {
            diff: false,
            preview: false,
        }
    }

    /// The projection a Markdown or other buffer shows to this view.
    pub const fn wanted_kind(self, markdown: bool) -> ProjectionKind {
        if markdown && self.preview && !self.diff {
            ProjectionKind::Preview
        } else {
            ProjectionKind::Literal
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum BlockKind {
    Paragraph,
    Heading(u8),
    ListItem {
        ordered: bool,
        ordinal: u64,
        level: u8,
        container_start: bool,
        item_start: bool,
        /// WYSIWYG labels are layout decorations with no logical text range.
        /// Source-visible modes retain their literal marker syntax in text.
        marker_is_decoration: bool,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ListStyle {
    Bullet,
    Numbered,
    Task,
}

#[derive(Clone, Debug)]
pub struct Block {
    /// Stable within the owning document across projection revisions. The
    /// projector initially emits zero as a private provisional value; a
    /// [`super::Document`] assigns or reconciles a globally fresh identity
    /// before publishing the projection.
    pub id: u64,
    pub range: Range<usize>,
    /// Non-positional declarations share one immutable allocation, including
    /// one static allocation for the default paragraph in literal documents.
    pub attributes: Arc<BlockAttributes>,
}

/// Semantic code owner; presentation and authoring policy come from this kind.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum CodeBlockKind {
    #[default]
    Ordinary,
    FrontMatter,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CodeClipboardRepresentation {
    Source,
    FencedYaml,
}

impl CodeBlockKind {
    pub fn language_editable(self) -> bool {
        self == Self::Ordinary
    }
    pub fn treatment_removable(self, empty: bool) -> bool {
        self == Self::Ordinary || empty
    }
    /// Number of final blank rows consumed when Enter leaves this owner.
    pub fn exit_blank_lines(self) -> usize {
        match self {
            Self::Ordinary => 2,
            Self::FrontMatter => 1,
        }
    }
    pub fn supplies_language_default(self) -> bool {
        self == Self::Ordinary
    }
    pub fn clipboard_representation(self) -> CodeClipboardRepresentation {
        match self {
            Self::Ordinary => CodeClipboardRepresentation::Source,
            Self::FrontMatter => CodeClipboardRepresentation::FencedYaml,
        }
    }
    pub fn fixed_label(self) -> Option<&'static str> {
        match self {
            Self::Ordinary => None,
            Self::FrontMatter => Some("front matter"),
        }
    }
}

#[derive(Clone, Debug)]
pub struct BlockAttributes {
    /// Relative offsets survive rebasing an unchanged block in a regional projection.
    pub(in crate::document) syntax: Option<Arc<ParagraphSyntax>>,
    /// GFM task marker on the first paragraph of an item; hidden source syntax.
    pub task_checkbox: Option<bool>,
    /// Parser-owned prose eligibility, independent of assigned style names.
    pub(crate) checkbox_insertable: bool,
    /// Adapter support retained by the parser, including semantic item starts.
    pub(in crate::document) list_editing: ListEditing,
    pub kind: BlockKind,
    /// Independent Markdown containers; a heading/code style does not erase them.
    pub quote_depth: usize,
    /// Structural ancestry, ordered outermost first. Paragraphs remain leaves.
    pub containers: Arc<[super::super::ContainerMembership]>,
    pub list_loose: bool,
    pub thematic_break: bool,
    pub markdown_html: bool,
    /// Semantic owner policy, independent of its Code Block appearance.
    pub code_kind: CodeBlockKind,
    /// Authored fenced-code language; empty means unspecified.
    pub code_language: Option<String>,
    pub(crate) code_language_label: bool,
    pub style: StyleId,
    /// Absent for the overwhelmingly common inherited paragraph. Nonempty
    /// declarations are immutable and shared by projection/history clones.
    pub direct_formatting: Option<Arc<BlockDirectFormatting>>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(in crate::document) struct ListEditing {
    pub item_start: bool,
    pub indent: bool,
    pub unindent: bool,
}

/// Only paragraphs with concealed syntax need a record. Formatted positions
/// are relative to the paragraph, source positions to its parsed content.
#[derive(Clone, Debug, Default, PartialEq)]
pub(in crate::document) struct ParagraphSyntax {
    pub leading: usize,
    pub empty_start: Option<usize>,
    pub heading_prefix: usize,
    pub pairs: Vec<InlinePair>,
}

#[derive(Clone, Debug, PartialEq)]
pub(in crate::document) struct InlinePair {
    pub text: Range<usize>,
    pub opening: Range<usize>,
    pub closing: Range<usize>,
    pub max_end: usize,
}

impl Block {
    pub(crate) fn heading_level(&self) -> Option<u8> {
        if let BlockKind::Heading(level) = self.kind {
            return Some(level);
        }
        self.style
            .0
            .strip_prefix("Heading")?
            .parse()
            .ok()
            .filter(|n| (1..=6).contains(n))
    }

    /// Enter splits a nonempty Markdown heading before its first character.
    /// Passive HTML and an already empty heading keep their own key rules.
    pub(crate) fn heading_split_level(&self, at: usize) -> Option<u8> {
        if self.markdown_html || self.range.start != at || self.range.is_empty() {
            return None;
        }
        self.heading_level()
    }

    pub fn is_front_matter(&self) -> bool {
        self.code_kind == CodeBlockKind::FrontMatter
    }

    pub(crate) fn language_label(&self) -> String {
        self.code_kind
            .fixed_label()
            .map(str::to_owned)
            .unwrap_or_else(|| {
                self.code_language
                    .as_deref()
                    .map(super::super::syntax::languages::display_name)
                    .unwrap_or_else(|| "None".into())
            })
    }

    pub fn new(
        id: u64,
        range: Range<usize>,
        kind: BlockKind,
        style: StyleId,
        direct_formatting: Option<Arc<BlockDirectFormatting>>,
    ) -> Self {
        if kind == BlockKind::Paragraph && style.0 == "Paragraph" && direct_formatting.is_none() {
            return Self::paragraph(id, range);
        }
        let list_editing = match kind {
            BlockKind::ListItem { item_start, .. } => ListEditing {
                item_start,
                indent: true,
                unindent: true,
            },
            _ => ListEditing::default(),
        };
        Self {
            id,
            range,
            attributes: Arc::new(BlockAttributes {
                syntax: None,
                task_checkbox: None,
                checkbox_insertable: false,
                kind,
                style,
                direct_formatting,
                list_editing,
                quote_depth: 0,
                containers: Arc::from([]),
                list_loose: false,
                thematic_break: false,
                markdown_html: false,
                code_kind: CodeBlockKind::Ordinary,
                code_language: None,
                code_language_label: false,
            }),
        }
    }

    pub fn paragraph(id: u64, range: Range<usize>) -> Self {
        static DEFAULT: OnceLock<Arc<BlockAttributes>> = OnceLock::new();
        Self {
            id,
            range,
            attributes: DEFAULT
                .get_or_init(|| {
                    Arc::new(BlockAttributes {
                        syntax: None,
                        task_checkbox: None,
                        checkbox_insertable: false,
                        kind: BlockKind::Paragraph,
                        style: "Paragraph".into(),
                        direct_formatting: None,
                        quote_depth: 0,
                        containers: Arc::from([]),
                        list_loose: false,
                        thematic_break: false,
                        markdown_html: false,
                        code_kind: CodeBlockKind::Ordinary,
                        code_language: None,
                        code_language_label: false,
                        list_editing: ListEditing::default(),
                    })
                })
                .clone(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct BlockDirectFormatting {
    pub direct_paragraph: BlockProperties,
    pub direct_default_character: CharacterProperties,
}

impl BlockDirectFormatting {
    pub fn shared(
        direct_paragraph: BlockProperties,
        direct_default_character: CharacterProperties,
    ) -> Option<Arc<Self>> {
        if direct_paragraph == BlockProperties::default()
            && direct_default_character == CharacterProperties::default()
        {
            None
        } else {
            Some(Arc::new(Self {
                direct_paragraph,
                direct_default_character,
            }))
        }
    }
}

impl std::ops::Deref for Block {
    type Target = BlockAttributes;

    fn deref(&self) -> &Self::Target {
        &self.attributes
    }
}

impl std::ops::DerefMut for Block {
    fn deref_mut(&mut self) -> &mut Self::Target {
        Arc::make_mut(&mut self.attributes)
    }
}

impl std::ops::Deref for BlockAttributes {
    type Target = BlockDirectFormatting;

    fn deref(&self) -> &Self::Target {
        static EMPTY: OnceLock<BlockDirectFormatting> = OnceLock::new();
        self.direct_formatting
            .as_deref()
            .unwrap_or_else(|| EMPTY.get_or_init(Default::default))
    }
}

impl std::ops::DerefMut for BlockAttributes {
    fn deref_mut(&mut self) -> &mut Self::Target {
        Arc::make_mut(
            self.direct_formatting
                .get_or_insert_with(|| Arc::new(BlockDirectFormatting::default())),
        )
    }
}

impl PartialEq for Block {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id && self.range == other.range && self.attributes == other.attributes
    }
}

impl PartialEq for BlockAttributes {
    fn eq(&self, other: &Self) -> bool {
        self.syntax == other.syntax && self.same_presentation(other)
    }
}

impl BlockAttributes {
    /// Spelling changes can move hidden delimiters without changing any
    /// paragraph property. Storage reuse must still compare both.
    pub(in crate::document) fn same_presentation(&self, other: &Self) -> bool {
        self.kind == other.kind
            && self.containers.len() == other.containers.len()
            && self
                .containers
                .iter()
                .zip(other.containers.iter())
                .all(|(a, b)| {
                    a.starts_here == b.starts_here
                        && a.ends_here == b.ends_here
                        && a.container.kind == b.container.kind
                        && a.container.style == b.container.style
                        && a.container.direct_formatting == b.container.direct_formatting
                        && a.container.alert == b.container.alert
                })
            && self.task_checkbox == other.task_checkbox
            && self.checkbox_insertable == other.checkbox_insertable
            && self.list_loose == other.list_loose
            && self.quote_depth == other.quote_depth
            && self.thematic_break == other.thematic_break
            && self.markdown_html == other.markdown_html
            && self.code_kind == other.code_kind
            && self.code_language == other.code_language
            && self.code_language_label == other.code_language_label
            && self.style == other.style
            && self.list_editing == other.list_editing
            && **self == **other
    }
}

impl RangedItem for Block {
    fn navigation_summary(&self) -> super::super::range_index::NavigationSummary {
        // Zero is a non-list boundary; list levels use one through 256.
        let key = self
            .list_navigation_level()
            .map_or(0, |level| u16::from(level) + 1);
        let owned_paragraph = key != 0 && !matches!(self.kind, BlockKind::ListItem { .. });
        super::super::range_index::NavigationSummary {
            minimum: key,
            maximum: key,
            minimum_start: if self.list_editing.item_start {
                key
            } else {
                u16::MAX
            },
            flags: u16::from(!self.list_editing.indent && !owned_paragraph)
                | (u16::from(!self.list_editing.unindent && !owned_paragraph) << 1)
                | if self.style.is_code_block() && self.code_kind.supplies_language_default() { 4 } else { 0 }
                // Unindent can lift a quote or list treatment from this prose.
                // Unassigned list separators belong to no item and lift nothing.
                | if !self.style.is_code_block() && !(self.list_level().is_none() && key != 0)
                    && (self.quote_depth > 0 || self.list_level().is_some()
                        && (self.list_editing.unindent || !matches!(self.kind, BlockKind::ListItem { .. }))) { 32 } else { 0 }
                | if self.heading_level().is_some() { 8 } else { 0 }
                // A list grammar restart may cross ordinary empty paragraphs,
                // but must stop at every other unrelated owner.
                | if key == 0 && !(self.range.is_empty() && self.kind == BlockKind::Paragraph
                    && self.containers.is_empty() && !self.thematic_break
                    && !self.markdown_html && !self.style.is_code_block()) { 16 } else { 0 },
        }
    }

    fn visit_shared_memory(&self, visitor: &mut super::super::history_memory::MemoryVisitor<'_>) {
        // Immutable payloads alone own their strings; one entry charges both.
        let owned =
            self.style.0.capacity() + self.code_language.as_ref().map_or(0, String::capacity) + 16;
        visitor.arc_owning_once(&self.attributes, owned, |visitor| {
            if let Some(syntax) = &self.syntax {
                visitor.arc_owning(
                    syntax,
                    syntax.pairs.capacity() * std::mem::size_of::<InlinePair>(),
                    |_| {},
                );
            }
            if !self.containers.is_empty() {
                visitor.arc(&self.containers, |visitor| {
                    for member in self.containers.iter() {
                        visitor.arc_owning(
                            &member.container,
                            member.container.style.0.capacity() + 16,
                            |visitor| {
                                if let Some(properties) = &member.container.direct_formatting {
                                    visitor.arc_owning(
                                        properties,
                                        properties.direct_default_character.owned_heap_bytes(),
                                        |_| {},
                                    );
                                }
                            },
                        );
                    }
                });
            }
            if let Some(properties) = &self.direct_formatting {
                visitor.arc_owning(
                    properties,
                    properties.direct_default_character.owned_heap_bytes(),
                    |_| {},
                );
            }
        });
    }

    fn range(&self) -> &Range<usize> {
        &self.range
    }

    fn with_range(&self, range: Range<usize>) -> Self {
        let mut shifted = self.clone();
        shifted.range = range;
        shifted
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum BlockIdentityError {
    Exhausted,
    InvalidProjection,
}

/// Why a regional projection was not spliced into the retained one: its
/// region does not line up with the retained projection, so a broader
/// strategy must try, or an identity invariant failed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum SpliceError {
    Declined(&'static str),
    Identity(BlockIdentityError),
}

impl From<BlockIdentityError> for SpliceError {
    fn from(error: BlockIdentityError) -> Self {
        Self::Identity(error)
    }
}

/// Origin of one line in a source-backed hard-line transfer candidate.
/// Existing lines retain identity; copied lines receive a fresh identity but
/// inherit sparse direct declarations from the source line.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum TransferredLineOrigin {
    Existing(usize),
    Copied(usize),
}

#[derive(Clone, Debug, PartialEq)]
pub struct StyleSpan {
    pub range: Range<usize>,
    pub application: StyleApplication,
}

/// Passive image metadata. The source remains the only persistence authority;
/// these immutable records never load or retain native image resources.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InlineImage {
    pub range: Range<usize>,
    pub text: String,
    pub destination: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub(in crate::document) title: String,
    pub(in crate::document) source: Range<usize>,
    pub(in crate::document) inline: bool,
    pub(in crate::document) html: bool,
}
impl RangedItem for InlineImage {
    fn range(&self) -> &Range<usize> {
        &self.range
    }
    fn owned_heap_bytes(&self) -> usize {
        self.text.capacity() + self.destination.capacity() + self.title.capacity()
    }
    fn with_range(&self, range: Range<usize>) -> Self {
        Self {
            range,
            ..self.clone()
        }
    }
    fn with_transform(
        &self,
        range: Range<usize>,
        auxiliary_shift: i128,
        _: Option<u64>,
    ) -> Option<Self> {
        Some(Self {
            range,
            source: shift_range_i128(&self.source, auxiliary_shift)?,
            ..self.clone()
        })
    }
}

/// Source ownership of a rendered reference label. Syntax stays in the source;
/// this indexed metadata never creates a logical caret stop for its brackets.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InlineReference {
    pub range: Range<usize>,
    pub(in crate::document) source: Range<usize>,
    pub(in crate::document) label_source: Range<usize>,
    pub name: String,
    pub destination: String,
    pub title: String,
}
impl RangedItem for InlineReference {
    fn range(&self) -> &Range<usize> {
        &self.range
    }
    fn owned_heap_bytes(&self) -> usize {
        self.name.capacity() + self.destination.capacity() + self.title.capacity()
    }
    fn with_range(&self, range: Range<usize>) -> Self {
        Self {
            range,
            ..self.clone()
        }
    }
    fn with_transform(
        &self,
        range: Range<usize>,
        auxiliary_shift: i128,
        _: Option<u64>,
    ) -> Option<Self> {
        Some(Self {
            range,
            source: shift_range_i128(&self.source, auxiliary_shift)?,
            label_source: shift_range_i128(&self.label_source, auxiliary_shift)?,
            ..self.clone()
        })
    }
}

impl RangedItem for StyleSpan {
    fn owned_heap_bytes(&self) -> usize {
        self.application.owned_heap_bytes()
    }

    fn range(&self) -> &Range<usize> {
        &self.range
    }

    fn with_range(&self, range: Range<usize>) -> Self {
        Self {
            range,
            application: self.application.clone(),
        }
    }
}
