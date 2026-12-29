//! Explicit structural owners around paragraph leaves. Paths live with the
//! persistent paragraph records, so a local splice retains all untouched owners.
use super::{Block, BlockDirectFormatting, FormattedDocument, Revision, StyleId};
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Range,
    sync::Arc,
};

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct ContainerIdentity {
    pub anchor: u64,
    pub slot: u32,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ContainerKind {
    Quote,
    CodeBlock,
    List { ordered: bool },
    ListItem,
}

/// A GitHub alert: a top-level quote whose first line is `[!TYPE]`. The marker
/// line is hidden container syntax; the kind is semantic and survives a
/// missing or deleted style.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum AlertKind {
    Note,
    Tip,
    Important,
    Warning,
    Caution,
}

impl AlertKind {
    pub const ALL: [Self; 5] = [
        Self::Note,
        Self::Tip,
        Self::Important,
        Self::Warning,
        Self::Caution,
    ];

    /// The marker's type name; new markers use this uppercase spelling.
    pub fn marker_name(self) -> &'static str {
        match self {
            Self::Note => "NOTE",
            Self::Tip => "TIP",
            Self::Important => "IMPORTANT",
            Self::Warning => "WARNING",
            Self::Caution => "CAUTION",
        }
    }
    /// The displayed title, as GitHub renders it.
    pub fn title(self) -> &'static str {
        match self {
            Self::Note => "Note",
            Self::Tip => "Tip",
            Self::Important => "Important",
            Self::Warning => "Warning",
            Self::Caution => "Caution",
        }
    }
    /// The container style, derived from `Block quote`.
    pub fn style_id(self) -> StyleId {
        self.title().into()
    }
    pub fn from_style(style: &StyleId) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.title() == style.0)
    }
    /// Stable ABI and serialization ordinal, starting at one.
    pub fn ordinal(self) -> u32 {
        Self::ALL.iter().position(|kind| *kind == self).unwrap() as u32 + 1
    }
    pub fn from_ordinal(ordinal: u32) -> Option<Self> {
        Self::ALL.get(ordinal.checked_sub(1)? as usize).copied()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ContainerAttributes {
    pub id: ContainerIdentity,
    pub kind: ContainerKind,
    pub style: StyleId,
    pub direct_formatting: Option<Arc<BlockDirectFormatting>>,
    /// Set only on a top-level quote that GitHub renders as an alert.
    pub alert: Option<AlertKind>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ContainerMembership {
    pub container: Arc<ContainerAttributes>,
    pub starts_here: bool,
    pub ends_here: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ContainerNode {
    pub attributes: Arc<ContainerAttributes>,
    pub parent: Option<ContainerIdentity>,
    pub paragraph_ids: Vec<u64>,
    pub children: Vec<ContainerIdentity>,
    pub range: Range<usize>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ContainerStructure {
    pub revision: Revision,
    pub containers: Vec<ContainerNode>,
}

impl ContainerKind {
    pub(super) fn default_style(self) -> StyleId {
        match self {
            Self::Quote => StyleId::BLOCK_QUOTE,
            Self::CodeBlock => StyleId::CODE_BLOCK,
            Self::List { ordered: false } => "Bulleted List",
            Self::List { ordered: true } => "Numbered List",
            Self::ListItem => "List item",
        }
        .into()
    }
}

/// A parser-local source scope. Its byte coordinates never survive publication.
#[derive(Clone, Debug)]
pub(super) struct SourceContainer {
    pub range: Range<usize>,
    pub owns_empty_end: bool,
    pub kind: ContainerKind,
    pub style: StyleId,
    pub direct_formatting: Option<Arc<BlockDirectFormatting>>,
    pub alert: Option<AlertKind>,
}
impl SourceContainer {
    pub fn new(range: Range<usize>, kind: ContainerKind) -> Self {
        Self {
            range,
            owns_empty_end: false,
            kind,
            style: kind.default_style(),
            direct_formatting: None,
            alert: None,
        }
    }
}

/// Reconcile each owner through any surviving paragraph, including when its
/// former first paragraph was deleted. A split may retain the old identity only
/// once. New identities use an independent monotonic owner identity: a
/// paragraph can change container kind while an earlier owner survives in its
/// siblings, so paragraph identity plus depth would incorrectly alias them.
pub(super) fn reconcile(blocks: &mut [Block], previous: &[Block], regional: bool) {
    let old: BTreeMap<_, _> = previous.iter().map(|block| (block.id, block)).collect();
    let mut identities = BTreeMap::new();
    let mut used = BTreeSet::new();
    for block in blocks.iter() {
        let Some(old) = old.get(&block.id) else {
            continue;
        };
        for (depth, membership) in block.containers.iter().enumerate() {
            let key = membership.container.id;
            if identities.contains_key(&key) {
                continue;
            }
            if let Some(prior) = old
                .containers
                .get(depth)
                .filter(|prior| prior.container.kind == membership.container.kind)
            {
                if used.insert(prior.container.id) {
                    identities.insert(key, prior.container.id);
                }
            }
        }
    }
    let mut old_edges = BTreeMap::new();
    for block in previous {
        for member in block.containers.iter() {
            let edge = old_edges
                .entry(member.container.id)
                .or_insert((false, false));
            edge.0 |= member.starts_here;
            edge.1 |= member.ends_here;
        }
    }
    let mut new_edges = BTreeMap::new();
    for (index, block) in blocks.iter().enumerate() {
        for member in block.containers.iter() {
            new_edges
                .entry(member.container.id)
                .and_modify(|edge: &mut (usize, usize)| edge.1 = index)
                .or_insert((index, index));
        }
    }
    let count = blocks.len();
    let mut attributes = BTreeMap::new();
    for block in blocks
        .iter_mut()
        .filter(|block| !block.containers.is_empty())
    {
        let path = block
            .containers
            .iter()
            .enumerate()
            .map(|(depth, member)| {
                let key = member.container.id;
                let id = *identities.entry(key).or_insert_with(|| {
                    static NEXT_OWNER: std::sync::atomic::AtomicU64 =
                        std::sync::atomic::AtomicU64::new(1);
                    ContainerIdentity {
                        anchor: NEXT_OWNER.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
                        slot: depth as u32,
                    }
                });
                let container = attributes
                    .entry(key)
                    .or_insert_with(|| {
                        let mut value = (*member.container).clone();
                        value.id = id;
                        Arc::new(value)
                    })
                    .clone();
                let mut result = ContainerMembership {
                    container,
                    starts_here: member.starts_here,
                    ends_here: member.ends_here,
                };
                if regional {
                    if let Some((old_start, old_end)) = old_edges.get(&id) {
                        // Fragment edges can clip an enclosing owner. Interior
                        // scope boundaries are real even when this edit moved a
                        // former edge onto a different surviving paragraph.
                        let (first, last) = new_edges[&key];
                        result.starts_here &= *old_start || first > 0;
                        result.ends_here &= *old_end || last + 1 < count;
                    }
                }
                result
            })
            .collect::<Vec<_>>();
        block.containers = path.into();
    }
}

pub(super) fn provisional_identity() -> ContainerIdentity {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    ContainerIdentity {
        anchor: u64::MAX,
        slot: NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed) as u32,
    }
}

pub(super) fn mark_edges(blocks: &mut [Block]) {
    let mut edges = BTreeMap::new();
    for (index, block) in blocks.iter().enumerate() {
        for member in block.containers.iter() {
            edges
                .entry(member.container.id)
                .and_modify(|edge: &mut (usize, usize)| edge.1 = index)
                .or_insert((index, index));
        }
    }
    for (index, block) in blocks
        .iter_mut()
        .enumerate()
        .filter(|(_, block)| !block.containers.is_empty())
    {
        let path = block
            .containers
            .iter()
            .map(|member| {
                let (first, last) = edges[&member.container.id];
                ContainerMembership {
                    container: member.container.clone(),
                    starts_here: first == index,
                    ends_here: last == index,
                }
            })
            .collect::<Vec<_>>();
        block.containers = path.into();
    }
}

impl FormattedDocument {
    /// Materialize a structural tree for inspection. Layout uses each
    /// paragraph's bounded container path and does not call this full query.
    pub fn container_structure(&self) -> ContainerStructure {
        let mut nodes: Vec<ContainerNode> = Vec::new();
        let mut indices: BTreeMap<ContainerIdentity, usize> = BTreeMap::new();
        for block in self.blocks() {
            let mut parent = None;
            for member in block.containers.iter() {
                let id = member.container.id;
                let index = if let Some(index) = indices.get(&id).copied() {
                    index
                } else {
                    let index = nodes.len();
                    if let Some(parent) = parent {
                        if let Some(parent_index) = indices.get(&parent).copied() {
                            nodes[parent_index].children.push(id);
                        }
                    }
                    nodes.push(ContainerNode {
                        attributes: member.container.clone(),
                        parent,
                        paragraph_ids: Vec::new(),
                        children: Vec::new(),
                        range: block.range.clone(),
                    });
                    indices.insert(id, index);
                    index
                };
                nodes[index].paragraph_ids.push(block.id);
                nodes[index].range.end = block.range.end;
                parent = Some(id);
            }
        }
        ContainerStructure {
            revision: self.revision(),
            containers: nodes,
        }
    }
}

/// A local, pre-edit witness for the surviving prefix of a protected owner.
/// This is a command caret preference, not a change to general anchor recovery.
pub(crate) struct LineDeletionContainment {
    owners: Vec<ContainerIdentity>,
}

fn paragraph_at(document: &super::Document, at: usize) -> Option<Block> {
    super::edit_boundary::paragraph_at(document, at)
        .ok()
        .flatten()
}

impl LineDeletionContainment {
    pub(crate) fn capture(document: &super::Document, selected: &Range<usize>) -> Option<Self> {
        if !document.format().is_markdown() {
            return None;
        }
        let lines = document.hard_line_snapshot();
        let previous = lines.previous_grapheme_boundary(selected.start)?;
        let line = lines.line_at_offset(previous).ok()?.content_range();
        let previous = if previous == line.end && !line.is_empty() {
            lines.previous_grapheme_boundary(previous)?
        } else {
            previous
        };
        let prefix = paragraph_at(document, previous)?;
        let first = paragraph_at(document, selected.start)?;
        // The terminal separator belongs to the selected row, not the next
        // paragraph. Conversely, dj selecting an outside empty paragraph must
        // include that paragraph's owner. Do not compare a convenient source hull.
        let last_at = if selected.is_empty() {
            selected.start
        } else {
            lines.previous_grapheme_boundary(selected.end)?
        };
        let last = paragraph_at(document, last_at)?;
        let owners: Vec<_> = first
            .containers
            .iter()
            .rev()
            .filter(|member| {
                matches!(
                    member.container.kind,
                    ContainerKind::Quote | ContainerKind::CodeBlock
                )
            })
            .map(|member| member.container.id)
            .filter(|id| {
                last.containers
                    .iter()
                    .any(|member| member.container.id == *id)
                    && prefix
                        .containers
                        .iter()
                        .any(|member| member.container.id == *id)
            })
            .collect();
        if owners.is_empty() {
            return None;
        }
        Some(Self { owners })
    }

    pub(crate) fn fallback(&self, document: &super::Document, following: usize) -> Option<usize> {
        // Resolve the neighboring position in the NEW snapshot, then prove its
        // owner survived. An old character anchor is insufficient: an empty
        // retained code row can lose its sole separator leaf during deletion.
        // No old ordinal or source position is carried across the edit.
        let following = paragraph_at(document, following)?;
        let lines = document.hard_line_snapshot();
        // A retained-column option may place the ordinary caret inside the
        // following paragraph. Its start still identifies the structural edge.
        let previous = lines.previous_grapheme_boundary(following.range.start)?;
        let line = lines.line_at_offset(previous).ok()?.content_range();
        let previous = if previous == line.end && !line.is_empty() {
            lines.previous_grapheme_boundary(previous)?
        } else {
            previous
        };
        let prefix = paragraph_at(document, previous)?;
        // Identities, not styles, distinguish adjacent equally formatted blocks.
        // Prefer the innermost surviving owner; deleting a whole inner code block
        // may still leave its enclosing quote. Never manufacture an empty owner.
        let owner = self.owners.iter().find(|id| {
            prefix
                .containers
                .iter()
                .any(|member| member.container.id == **id)
        })?;
        (!following
            .containers
            .iter()
            .any(|member| member.container.id == *owner))
        .then_some(previous)
    }
}

#[cfg(test)]
mod tests {
    use crate::document::*;

    #[test]
    fn deleting_a_configured_container_style_reassigns_flow_paths_and_picker_context() {
        let mut doc =
            Document::from_bytes(b"> body".to_vec(), Encoding::Utf8, Format::Markdown).unwrap();
        let id = StyleId::from("Block quote");
        assert!(doc.projection().has_block_style_assignment(&id));
        doc.apply_style_request(StyleModelRequest::new(
            doc.id(),
            doc.revision(),
            StyleModelIntent::Configuration(ConfigurationStyleIntent::edit_definition(
                StyleDefinitionEdit::DeleteBlock(id.clone()),
            )),
        ))
        .unwrap();
        let projection = doc.projection();
        assert!(!projection.has_block_style_assignment(&id));
        let flow = projection.blocks_for_region(&(0..doc.text_len()));
        assert!(flow
            .iter()
            .flat_map(|block| block.containers.iter())
            .all(|member| member.container.style != id));
        let at = doc.owned_text().find("bo").unwrap();
        assert_eq!(
            projection
                .selected_named_styles(at..at, BoundaryAffinity::Downstream)
                .paragraph,
            Some("Paragraph".into())
        );
        assert_eq!(doc.source_bytes(), b"> body");
    }
}
