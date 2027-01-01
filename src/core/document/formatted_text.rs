//! Persistent formatted UTF-8 storage.
//!
//! [`FormattedTextTree`] is the canonical text container used by a formatted
//! projection.  It is an immutable AVL rope: cloning is constant time and a
//! splice rebuilds only the paths to its boundary leaves.  Leaves are bounded
//! byte slices into immutable, shared UTF-8 buffers, so untouched leaves retain
//! both their identity and their backing allocation across revisions.

use crate::persistent::{at as seek_at, Item, LeafSplit, Summary, Tree, View, Work};
use std::fmt;
use std::ops::Range;
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
use std::sync::{Arc, Weak};
use unicode_segmentation::{GraphemeCursor, GraphemeIncomplete};

/// Target maximum size of a formatted-text leaf.
///
/// A leaf may be smaller after a splice. UTF-8 scalar boundaries are never
/// split, and a single scalar is at most four bytes, so initial construction
/// can always honor this bound.
pub const FORMATTED_TEXT_LEAF_BYTES: usize = 4 * 1024;
/// Separate backing chunks cap storage pinned by a surviving sliced leaf.
pub(crate) const FORMATTED_TEXT_BUFFER_BYTES: usize = 64 * 1024;

fn is_regional_indicator(ch: char) -> bool {
    matches!(ch, '\u{1f1e6}'..='\u{1f1ff}')
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct FormattedTextDiffStats {
    pub nodes_visited: usize,
    pub bytes_compared: usize,
}

static NEXT_LEAF_ID: AtomicU64 = AtomicU64::new(1);
static NEXT_BUFFER_ID: AtomicU64 = AtomicU64::new(1);

/// Stable identity of one immutable UTF-8 allocation retained by rope leaves.
///
/// A splice may split one leaf into several slices with different leaf
/// identities. The allocation identity plus an allocation-local boundary lets
/// a persistent anchor continue to identify the original adjacent content
/// across that split without retaining a document-wide ordinal.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct FormattedBufferId(pub u64);

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct FormattedLeafId(pub u64);

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct FormattedLeafRevision(pub u64);

/// Which adjacent leaf should represent a boundary shared by two leaves.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LeafBoundarySide {
    Preceding,
    Following,
}

/// Stable leaf information for a byte boundary in one immutable tree.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FormattedLeafLocation {
    pub id: FormattedLeafId,
    pub revision: FormattedLeafRevision,
    pub buffer_id: FormattedBufferId,
    pub leaf_range: Range<usize>,
    pub local_byte: usize,
    /// Boundary in the immutable backing allocation's coordinate space.
    pub buffer_byte: usize,
}

/// A compact inventory entry useful for cache keys and incremental consumers.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FormattedLeafInfo {
    pub id: FormattedLeafId,
    pub revision: FormattedLeafRevision,
    pub byte_range: Range<usize>,
    pub hard_line_breaks: usize,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FormattedTextError {
    InvalidByteOffset {
        offset: usize,
        length: usize,
    },
    InvalidRange {
        start: usize,
        end: usize,
        length: usize,
    },
    OverlappingSplices {
        first: Range<usize>,
        second: Range<usize>,
    },
    NotCharBoundary(usize),
    InvalidUtf16Offset {
        offset: usize,
        length: usize,
    },
    NotUtf16Boundary(usize),
    NotGraphemeBoundary(usize),
    HardLineOutOfBounds {
        line: usize,
        line_count: usize,
    },
    ArithmeticOverflow,
    LeafIdentityExhausted,
    UnicodeBoundaryResolutionFailed,
    ResultTextMismatch,
}

impl fmt::Display for FormattedTextError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidByteOffset { offset, length } => {
                write!(
                    formatter,
                    "byte offset {offset} exceeds text length {length}"
                )
            }
            Self::InvalidRange { start, end, length } => write!(
                formatter,
                "invalid formatted byte range {start}..{end} for length {length}"
            ),
            Self::OverlappingSplices { first, second } => write!(
                formatter,
                "formatted splice {}..{} overlaps {}..{}",
                first.start, first.end, second.start, second.end
            ),
            Self::NotCharBoundary(offset) => {
                write!(formatter, "byte offset {offset} splits a UTF-8 scalar")
            }
            Self::InvalidUtf16Offset { offset, length } => write!(
                formatter,
                "UTF-16 offset {offset} exceeds text length {length}"
            ),
            Self::NotUtf16Boundary(offset) => {
                write!(formatter, "UTF-16 offset {offset} splits a surrogate pair")
            }
            Self::NotGraphemeBoundary(offset) => write!(
                formatter,
                "byte offset {offset} splits an extended grapheme cluster"
            ),
            Self::HardLineOutOfBounds { line, line_count } => write!(
                formatter,
                "hard line {line} is outside the document's {line_count} hard lines"
            ),
            Self::ArithmeticOverflow => {
                formatter.write_str("formatted-text aggregate arithmetic overflowed")
            }
            Self::LeafIdentityExhausted => {
                formatter.write_str("formatted-text leaf identities were exhausted")
            }
            Self::UnicodeBoundaryResolutionFailed => formatter
                .write_str("extended-grapheme boundary resolution could not obtain valid context"),
            Self::ResultTextMismatch => {
                formatter.write_str("persistent text splices did not reproduce the projection")
            }
        }
    }
}

impl std::error::Error for FormattedTextError {}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Aggregate {
    bytes: usize,
    utf16_units: usize,
    hard_line_breaks: usize,
    leaves: usize,
}

// Every count is bounded by bytes held in memory, so the sums cannot overflow.
impl Summary for Aggregate {
    fn add(&mut self, right: &Self) {
        self.bytes += right.bytes;
        self.utf16_units += right.utf16_units;
        self.hard_line_breaks += right.hard_line_breaks;
        self.leaves += right.leaves;
    }
}

#[derive(Clone, Debug)]
struct Leaf {
    id: FormattedLeafId,
    revision: FormattedLeafRevision,
    buffer_id: FormattedBufferId,
    buffer: Arc<str>,
    range: Range<usize>,
    utf16_units: usize,
    hard_line_breaks: usize,
}

impl Leaf {
    fn text(&self) -> &str {
        &self.buffer[self.range.clone()]
    }

    fn byte_len(&self) -> usize {
        self.range.len()
    }
}

impl Item for Leaf {
    type Summary = Aggregate;
    type Tag = ();

    fn summary(&self) -> Aggregate {
        Aggregate {
            bytes: self.byte_len(),
            utf16_units: self.utf16_units,
            hard_line_breaks: self.hard_line_breaks,
            leaves: 1,
        }
    }
}

type Node = crate::persistent::Node<Leaf>;

type NodeSplit = Result<(Option<Arc<Node>>, Option<Arc<Node>>), FormattedTextError>;

trait NodeAggregate {
    fn aggregate(&self) -> Aggregate;
}

impl NodeAggregate for Node {
    fn aggregate(&self) -> Aggregate {
        *self.summary()
    }
}

/// An immutable balanced rope of valid UTF-8 formatted text.
#[derive(Clone, Debug, Default)]
pub struct FormattedTextTree {
    root: Option<Arc<Node>>,
}

/// One step in formatted UTF-8, in document order even for a reverse scan.
pub(crate) struct Grapheme<'a> {
    pub range: Range<usize>,
    pub first: char,
    tree: &'a FormattedTextTree,
}

impl Grapheme<'_> {
    /// Most needles are single scalars. Compare longer ones directly across
    /// leaves without copying even a very large combining sequence.
    pub(crate) fn matches(&self, needle: &str) -> bool {
        needle.len() == self.range.len()
            && needle.starts_with(self.first)
            && (needle.len() == self.first.len_utf8()
                || matches_bytes(
                    self.tree.root.as_ref().unwrap(),
                    self.range.start,
                    needle.as_bytes(),
                ))
    }
}

/// Walk between two scalar boundaries in either order. The ends clip the
/// traversal, but Unicode context always comes from the original tree.
pub(super) struct GraphemeScan<'a> {
    tree: &'a FormattedTextTree,
    at: usize,
    limit: usize,
    leaf: &'a str,
    start: usize,
    indicator_break: Option<bool>,
}

impl<'a> GraphemeScan<'a> {
    pub(super) fn new(tree: &'a FormattedTextTree, at: usize, limit: usize) -> Self {
        Self {
            tree,
            at,
            limit,
            leaf: "",
            start: 0,
            indicator_break: None,
        }
    }

    /// Return the scalar about to be crossed. Seek only on entering a leaf.
    fn peek(&mut self, forward: bool) -> char {
        let edge = if forward {
            self.start + self.leaf.len()
        } else {
            self.start
        };
        if self.leaf.is_empty() || self.at == edge {
            let root = self.tree.root.as_ref().expect("nonempty traversal");
            let (leaf, start) = if forward {
                leaf_at_or_after(root, self.at, 0)
            } else {
                leaf_before_or_at(root, self.at, 0)
            };
            self.leaf = leaf.text();
            self.start = start;
        }
        let local = self.at - self.start;
        if forward {
            self.leaf[local..].chars().next().unwrap()
        } else {
            self.leaf[..local].chars().next_back().unwrap()
        }
    }

    fn boundary(&mut self, left: char, right: char) -> Result<bool, FormattedTextError> {
        // GB12/GB13 alternate at consecutive RI pairs in *either* direction.
        // Resolve the first pair against the tree, even when starting midway
        // through a run. A non-pair restores ordinary rules (Prepend, Extend).
        let pair = is_regional_indicator(left) && is_regional_indicator(right);
        let previous = self.indicator_break.take();
        let boundary = if let (true, Some(previous)) = (pair, previous) {
            !previous
        } else if left.is_ascii() && right.is_ascii() {
            (left, right) != ('\r', '\n')
        } else if self.at == self.start + self.leaf.len() {
            // Reverse traversal just entered the preceding leaf.
            self.tree.is_grapheme_boundary(self.at)?
        } else {
            self.tree.boundary_in_leaf(self.at, self.leaf, self.start)?
        };
        self.indicator_break = pair.then_some(boundary);
        Ok(boundary)
    }

    fn step(
        &mut self,
        force: impl Fn(usize, char, char) -> bool,
    ) -> Result<Option<Grapheme<'a>>, FormattedTextError> {
        let origin = self.at;
        if origin == self.limit {
            return Ok(None);
        }
        let forward = origin < self.limit;
        let mut current = self.peek(forward);
        let mut first = current;
        loop {
            if forward {
                self.at += current.len_utf8();
            } else {
                first = current;
                self.at -= current.len_utf8();
            }
            if self.at == self.limit {
                break;
            }
            let adjacent = self.peek(forward);
            let (left, right) = if forward {
                (current, adjacent)
            } else {
                (adjacent, current)
            };
            if self.boundary(left, right)? || force(self.at, left, right) {
                break;
            }
            current = adjacent;
        }
        let range = origin.min(self.at)..origin.max(self.at);
        super::work_statistics::record(|stats| stats.command_grapheme_scan_bytes += range.len());
        Ok(Some(Grapheme {
            range,
            first,
            tree: self.tree,
        }))
    }

    pub(super) fn items(
        mut self,
        force: impl Fn(usize, char, char) -> bool + 'a,
    ) -> impl Iterator<Item = Grapheme<'a>> + 'a {
        std::iter::from_fn(move || self.step(&force).expect("scalar-aligned formatted text"))
    }
}

/// Disposable cache identity that keeps no text or child nodes alive. The weak
/// control block prevents address reuse until the identity itself is dropped.
#[derive(Clone, Debug)]
pub(crate) struct FormattedTextSnapshotIdentity(Option<Weak<Node>>);

impl PartialEq for FormattedTextSnapshotIdentity {
    fn eq(&self, other: &Self) -> bool {
        match (&self.0, &other.0) {
            (Some(left), Some(right)) => Weak::ptr_eq(left, right),
            (None, None) => true,
            _ => false,
        }
    }
}

impl Eq for FormattedTextSnapshotIdentity {}

impl FormattedTextSnapshotIdentity {
    pub(crate) fn retained_identity_bytes(&self) -> usize {
        self.0.as_ref().map_or(0, |_| {
            std::mem::size_of::<Node>() + 2 * std::mem::size_of::<usize>()
        })
    }
}

impl FormattedTextTree {
    pub(crate) fn snapshot_identity(&self) -> FormattedTextSnapshotIdentity {
        FormattedTextSnapshotIdentity(self.root.as_ref().map(Arc::downgrade))
    }
    pub(super) fn visit_retained_memory(
        &self,
        visitor: &mut super::history_memory::MemoryVisitor<'_>,
    ) {
        fn visit(node: &Arc<Node>, visitor: &mut super::history_memory::MemoryVisitor<'_>) {
            visitor.arc(node, |visitor| match node.view() {
                View::Leaf(leaf) => visitor.arc(&leaf.buffer, |_| {}),
                View::Branch(lhs, rhs) => {
                    visit(lhs, visitor);
                    visit(rhs, visitor);
                }
            });
        }
        if let Some(root) = &self.root {
            visit(root, visitor);
        }
    }
}

/// Snapshot-local logical grapheme navigation used by position maps.
///
/// A bare [`FormattedTextTree`] implements Unicode extended-grapheme
/// segmentation over its flat UTF-8. A formatted projection may additionally
/// force boundaries around non-text atomic items, such as a normalized U+000A
/// semantic hard break. Keeping that policy outside the rope lets an unmarked
/// literal CRLF continue to behave as one UAX #29 grapheme.
pub(crate) trait LogicalGraphemeSnapshot {
    fn text_len(&self) -> usize;

    fn is_logical_grapheme_boundary(&self, offset: usize) -> Result<bool, FormattedTextError>;

    fn next_logical_grapheme_boundary(
        &self,
        offset: usize,
    ) -> Result<Option<usize>, FormattedTextError>;

    fn previous_logical_grapheme_boundary(
        &self,
        offset: usize,
    ) -> Result<Option<usize>, FormattedTextError>;
}

/// Exact structural work performed by persistent formatted-text splices.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct FormattedTextSpliceStats {
    pub(crate) nodes_visited: usize,
    pub(crate) nodes_copied: usize,
    pub(crate) leaves_copied: usize,
    pub(crate) inserted_bytes: usize,
    /// Original UTF-8 bytes scanned to recalculate split-leaf aggregates.
    pub(crate) original_bytes_recounted: usize,
}

/// Test-only witness for bounded regional reads. Production queries use the
/// same traversal without retaining counters.
#[cfg(test)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct FormattedTextReadStats {
    pub(crate) nodes_visited: usize,
    pub(crate) leaves_visited: usize,
    pub(crate) bytes_copied: usize,
}

impl FormattedTextTree {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn try_from_text(text: impl Into<Arc<str>>) -> Result<Self, FormattedTextError> {
        let text = text.into();
        if text.is_empty() {
            return Ok(Self::new());
        }

        let mut leaves = Vec::with_capacity(text.len().div_ceil(FORMATTED_TEXT_LEAF_BYTES));
        let mut buffer_start = 0;
        while buffer_start < text.len() {
            let mut buffer_end = buffer_start
                .saturating_add(FORMATTED_TEXT_BUFFER_BYTES)
                .min(text.len());
            while !text.is_char_boundary(buffer_end) {
                buffer_end -= 1;
            }
            // A small caller-owned buffer can be shared directly; large inputs
            // are detached into bounded allocations before publication.
            let buffer: Arc<str> = if buffer_start == 0 && buffer_end == text.len() {
                text.clone()
            } else {
                Arc::from(&text[buffer_start..buffer_end])
            };
            let buffer_id = next_buffer_id()?;
            let mut start = 0;
            while start < buffer.len() {
                let mut end = start
                    .saturating_add(FORMATTED_TEXT_LEAF_BYTES)
                    .min(buffer.len());
                while !buffer.is_char_boundary(end) {
                    end -= 1;
                }
                leaves.push(new_leaf(buffer_id, buffer.clone(), start..end)?);
                start = end;
            }
            buffer_start = buffer_end;
        }

        Ok(Self {
            root: build_balanced(&leaves),
        })
    }

    pub fn byte_len(&self) -> usize {
        aggregate(self.root.as_ref()).bytes
    }

    /// Number of UTF-16 code units in this immutable formatted snapshot.
    /// This is a root aggregate and does not visit text leaves.
    pub fn utf16_len(&self) -> usize {
        aggregate(self.root.as_ref()).utf16_units
    }

    pub fn is_empty(&self) -> bool {
        self.root.is_none()
    }

    pub fn leaf_count(&self) -> usize {
        aggregate(self.root.as_ref()).leaves
    }

    pub fn height(&self) -> u32 {
        self.root
            .as_ref()
            .map_or(0, |root| u32::from(root.height()))
    }

    /// Whether two immutable snapshots share the exact persistent root.
    pub fn shares_root_with(&self, other: &Self) -> bool {
        match (&self.root, &other.root) {
            (None, None) => true,
            (Some(left), Some(right)) => Arc::ptr_eq(left, right),
            (None, Some(_)) | (Some(_), None) => false,
        }
    }

    /// The number of hard lines, including the final empty line after a
    /// trailing U+000A. An empty document has one hard line.
    pub fn hard_line_count(&self) -> usize {
        // A materialized string cannot contain usize::MAX newlines, so this is
        // guaranteed by construction and checked whenever branch aggregates
        // are formed.
        aggregate(self.root.as_ref()).hard_line_breaks + 1
    }

    /// Materialize this immutable snapshot as one flat UTF-8 string.
    pub fn flatten(&self) -> String {
        super::work_statistics::record(|stats| {
            stats.formatted_compatibility_materialized_bytes += self.byte_len();
        });
        let mut output = String::new();
        self.append_tree(&mut output);
        output
    }

    /// Append a complete fragment directly to its parent's output.
    pub(super) fn append_all_to(&self, output: &mut String) {
        self.record_full_range_copy();
        self.append_tree(output);
    }

    fn record_full_range_copy(&self) {
        super::work_statistics::record(|stats| {
            stats.formatted_full_range_copied_bytes += self.byte_len();
        });
    }

    fn append_tree(&self, output: &mut String) {
        output.reserve(self.byte_len());
        if let Some(root) = &self.root {
            append_text(root, output);
        }
    }

    /// Capture a scalar-aligned subrope in logarithmic work, sharing its text.
    /// A code block stays one complete parse even when only a viewport is requested.
    pub(crate) fn subrope(&self, range: Range<usize>) -> Result<Self, FormattedTextError> {
        self.validate_range(&range, false)?;
        let mut stats = FormattedTextSpliceStats::default();
        let (_, tail) = split_optional(self.root.clone(), range.start, Retain::Right, &mut stats)?;
        let (root, _) = split_optional(tail, range.len(), Retain::Left, &mut stats)?;
        Ok(Self { root })
    }

    /// Replace a verified range with existing immutable text storage. Moving
    /// a source contributor must preserve its allocation coordinates, so old
    /// anchors can recover through slices after its leaf has been split.
    pub(crate) fn splice_subrope(
        &self,
        range: Range<usize>,
        replacement: &Self,
    ) -> Result<Self, FormattedTextError> {
        self.validate_range(&range, false)?;
        let mut stats = FormattedTextSpliceStats::default();
        let (before, tail) =
            split_optional(self.root.clone(), range.start, Retain::Left, &mut stats)?;
        let (_, after) = split_optional(tail, range.len(), Retain::Right, &mut stats)?;
        let root = join_optional(before, replacement.root.clone(), &mut stats)?;
        let root = join_optional(root, after, &mut stats)?;
        Ok(Self { root })
    }

    /// Return a copied UTF-8 slice. Reading only visits intersecting leaves.
    pub fn slice(&self, range: Range<usize>) -> Result<String, FormattedTextError> {
        self.validate_range(&range, false)?;
        let mut output = String::with_capacity(range.len());
        self.append_validated_range(&range, &mut output);
        Ok(output)
    }

    /// Append to a composite result without first allocating a string per range.
    pub(crate) fn append_to(
        &self,
        range: Range<usize>,
        output: &mut String,
    ) -> Result<(), FormattedTextError> {
        self.validate_range(&range, false)?;
        self.append_validated_range(&range, output);
        Ok(())
    }

    fn append_validated_range(&self, range: &Range<usize>, output: &mut String) {
        if range.start == 0 && range.end == self.byte_len() {
            self.record_full_range_copy();
        }
        if let Some(root) = &self.root {
            visit_range(root, 0, range, &mut |chunk| {
                output.push_str(chunk);
                true
            });
        }
    }

    /// Equivalent to trimming the slice and testing for emptiness, stopping
    /// at the first non-whitespace character even in a very long paragraph.
    pub(super) fn is_blank(&self, range: &Range<usize>) -> Result<bool, FormattedTextError> {
        self.all_chunks(range, |chunk| chunk.trim_start().is_empty())
    }

    /// Visit the UTF-8 fragments of a range in order, stopping on the first false result.
    pub(crate) fn all_chunks(
        &self,
        range: &Range<usize>,
        mut test: impl FnMut(&str) -> bool,
    ) -> Result<bool, FormattedTextError> {
        self.validate_range(range, false)?;
        Ok(self
            .root
            .as_ref()
            .is_none_or(|root| visit_range(root, 0, range, &mut test)))
    }

    #[cfg(test)]
    pub(crate) fn slice_with_stats(
        &self,
        range: Range<usize>,
    ) -> Result<(String, FormattedTextReadStats), FormattedTextError> {
        self.validate_range(&range, false)?;
        let mut output = String::with_capacity(range.len());
        let mut stats = FormattedTextReadStats::default();
        if let Some(root) = &self.root {
            append_range_with_stats(root, 0, &range, &mut output, &mut stats);
        }
        Ok((output, stats))
    }

    /// Map a UTF-8 scalar boundary to its UTF-16 code-unit boundary. Tree
    /// aggregates make prefix traversal logarithmic; only the containing
    /// bounded leaf is decoded.
    pub fn utf16_offset_for_byte(&self, offset: usize) -> Result<usize, FormattedTextError> {
        self.validate_offset(offset)?;
        if !self.is_char_boundary(offset)? {
            return Err(FormattedTextError::NotCharBoundary(offset));
        }
        let Some(root) = &self.root else {
            return Ok(0);
        };
        utf16_offset_for_byte(root, offset)
    }

    /// Map a UTF-16 code-unit boundary to its UTF-8 scalar boundary. An offset
    /// between the two code units of a surrogate pair is rejected rather than
    /// rounded. Prefix traversal is logarithmic with bounded leaf-local work.
    pub fn byte_offset_for_utf16(&self, offset: usize) -> Result<usize, FormattedTextError> {
        let length = self.utf16_len();
        if offset > length {
            return Err(FormattedTextError::InvalidUtf16Offset { offset, length });
        }
        let Some(root) = &self.root else {
            return Ok(0);
        };
        byte_offset_for_utf16(root, offset, offset)
    }

    /// Persistently replace a grapheme-aligned range.
    ///
    /// Untouched subtrees and leaf buffers are shared with `self`. Newly
    /// inserted text is chunked into bounded immutable leaves.
    pub fn splice(
        &self,
        range: Range<usize>,
        replacement: &str,
    ) -> Result<Self, FormattedTextError> {
        self.validate_range(&range, true)?;
        self.splice_char_aligned(range, replacement, &mut FormattedTextSpliceStats::default())
    }

    /// Apply a batch whose ranges are expressed in `self` and have already
    /// been semantically validated as grapheme boundaries. The batch traverses
    /// the original snapshot once, retaining unaffected subtrees. Boundaries
    /// need not remain grapheme boundaries in the result: a replacement may
    /// legitimately join a grapheme across another edit's old boundary.
    #[cfg(test)]
    pub(crate) fn splice_batch_with_stats(
        &self,
        edits: &[(Range<usize>, &str)],
    ) -> Result<(Self, FormattedTextSpliceStats), FormattedTextError> {
        self.splice_batch_with_stats_and_boundary_policy(edits, true)
    }

    /// Apply a batch whose ranges were already checked against the formatted
    /// projection's logical-item boundary space.
    ///
    /// The rope itself sees only flat UTF-8, so it cannot distinguish a marked
    /// semantic LF from an unmarked literal LF. In particular, UAX #29 merges a
    /// literal CR followed by a marked LF into CRLF. Projection-validated edits
    /// must therefore require scalar alignment here rather than incorrectly
    /// rejecting the forced logical boundary between those two items.
    pub(crate) fn splice_prevalidated_batch(
        &self,
        edits: &[(Range<usize>, &str)],
    ) -> Result<Self, FormattedTextError> {
        self.splice_prevalidated_batch_with_stats(edits)
            .map(|(tree, _)| tree)
    }

    pub(crate) fn splice_prevalidated_batch_with_stats(
        &self,
        edits: &[(Range<usize>, &str)],
    ) -> Result<(Self, FormattedTextSpliceStats), FormattedTextError> {
        self.splice_batch_with_stats_and_boundary_policy(edits, false)
    }

    fn splice_batch_with_stats_and_boundary_policy(
        &self,
        edits: &[(Range<usize>, &str)],
        require_flat_grapheme: bool,
    ) -> Result<(Self, FormattedTextSpliceStats), FormattedTextError> {
        for (range, _) in edits {
            self.validate_range(range, require_flat_grapheme)?;
        }
        for pair in edits.windows(2) {
            let previous = &pair[0].0;
            let next = &pair[1].0;
            if previous.end > next.start
                || (previous.is_empty() && next.is_empty() && previous.start == next.start)
            {
                return Err(FormattedTextError::OverlappingSplices {
                    first: previous.clone(),
                    second: next.clone(),
                });
            }
        }
        let mut batch = BatchSplice {
            edits,
            next: 0,
            deleted_until: 0,
            stats: FormattedTextSpliceStats::default(),
        };
        batch.skip_noops();
        if batch.next == edits.len() {
            return Ok((self.clone(), batch.stats));
        }
        let mut root = match &self.root {
            Some(root) => batch.visit(root, 0)?,
            None => None,
        };
        // An insertion at EOF belongs after the final subtree, including the
        // sole boundary of an empty tree.
        while batch.next < edits.len() {
            debug_assert_eq!(edits[batch.next].0, self.byte_len()..self.byte_len());
            let inserted = batch.take_replacement()?;
            root = join_optional(root, inserted, &mut batch.stats)?;
        }
        Ok((Self { root }, batch.stats))
    }

    fn splice_char_aligned(
        &self,
        range: Range<usize>,
        replacement: &str,
        stats: &mut FormattedTextSpliceStats,
    ) -> Result<Self, FormattedTextError> {
        self.validate_range(&range, false)?;
        if range.is_empty() && replacement.is_empty() {
            return Ok(self.clone());
        }

        let (before, remainder) =
            split_optional(self.root.clone(), range.start, Retain::Left, stats)?;
        let (_, after) = split_optional(
            remainder,
            range
                .end
                .checked_sub(range.start)
                .ok_or(FormattedTextError::ArithmeticOverflow)?,
            Retain::Right,
            stats,
        )?;
        let inserted = Self::try_from_text(Arc::<str>::from(replacement))?.root;
        let inserted_leaves = aggregate(inserted.as_ref()).leaves;
        stats.inserted_bytes = stats.inserted_bytes.saturating_add(replacement.len());
        stats.leaves_copied = stats.leaves_copied.saturating_add(inserted_leaves);
        stats.nodes_copied = stats
            .nodes_copied
            .saturating_add(inserted_leaves.saturating_mul(2).saturating_sub(1));
        let joined = join_optional(before, inserted, stats)?;
        let root = join_optional(joined, after, stats)?;
        Ok(Self { root })
    }

    #[cfg(test)]
    pub(crate) fn shared_backing_leaf_count(&self, other: &Self) -> usize {
        let mut own = Vec::new();
        let mut theirs = Vec::new();
        if let Some(root) = &self.root {
            collect_leaf_refs(root, &mut own);
        }
        if let Some(root) = &other.root {
            collect_leaf_refs(root, &mut theirs);
        }
        own.iter()
            .filter(|leaf| {
                theirs.iter().any(|candidate| {
                    leaf.id == candidate.id
                        && leaf.revision == candidate.revision
                        && Arc::ptr_eq(&leaf.buffer, &candidate.buffer)
                })
            })
            .count()
    }

    /// Locate a UTF-8 byte boundary in a leaf. At a shared boundary, `side`
    /// selects the adjacent leaf; the opposite side is used at document edges.
    pub fn locate_byte(
        &self,
        offset: usize,
        side: LeafBoundarySide,
    ) -> Result<Option<FormattedLeafLocation>, FormattedTextError> {
        self.validate_offset(offset)?;
        if !self.is_char_boundary(offset)? {
            return Err(FormattedTextError::NotCharBoundary(offset));
        }
        let Some(root) = &self.root else {
            return Ok(None);
        };
        let (leaf, start) = match side {
            LeafBoundarySide::Following if offset < self.byte_len() => {
                leaf_at_or_after(root, offset, 0)
            }
            LeafBoundarySide::Preceding if offset > 0 => leaf_before_or_at(root, offset, 0),
            LeafBoundarySide::Following => leaf_before_or_at(root, offset, 0),
            LeafBoundarySide::Preceding => leaf_at_or_after(root, offset, 0),
        };
        Ok(Some(FormattedLeafLocation {
            id: leaf.id,
            revision: leaf.revision,
            buffer_id: leaf.buffer_id,
            leaf_range: start..start + leaf.byte_len(),
            local_byte: offset - start,
            buffer_byte: leaf.range.start + (offset - start),
        }))
    }

    /// Resolve an allocation-local boundary captured from an earlier
    /// persistent snapshot.
    ///
    /// The leaf identity is tried first. If a splice split that leaf and the
    /// requested side moved to the freshly identified sibling, the immutable
    /// allocation identity recovers it. Work is currently proportional to the
    /// number of leaves only on this stale-anchor recovery path; ordinary
    /// snapshot-local lookup remains logarithmic.
    pub(crate) fn resolve_stable_boundary(
        &self,
        id: FormattedLeafId,
        revision: FormattedLeafRevision,
        buffer_id: FormattedBufferId,
        buffer_byte: usize,
        side: LeafBoundarySide,
    ) -> Option<usize> {
        let root = self.root.as_ref()?;
        find_stable_boundary(root, 0, id, revision, buffer_id, buffer_byte, side, true).or_else(
            || find_stable_boundary(root, 0, id, revision, buffer_id, buffer_byte, side, false),
        )
    }

    /// Inventory all current leaves in document order.
    pub fn leaves(&self) -> Vec<FormattedLeafInfo> {
        let mut output = Vec::with_capacity(self.leaf_count());
        if let Some(root) = &self.root {
            collect_leaf_info(root, 0, &mut output);
        }
        output
    }

    pub fn is_char_boundary(&self, offset: usize) -> Result<bool, FormattedTextError> {
        self.validate_offset(offset)?;
        if offset == 0 || offset == self.byte_len() {
            return Ok(true);
        }
        let root = self.root.as_ref().expect("non-edge offset has a root");
        let (leaf, start) = leaf_at_or_after(root, offset, 0);
        Ok(leaf.text().is_char_boundary(offset - start))
    }

    /// Borrow the remainder of one immutable leaf, without allocating or
    /// flattening a line. Parser byte callbacks may start inside a UTF-8 scalar.
    pub fn byte_chunk_at(&self, offset: usize) -> &[u8] {
        if offset >= self.byte_len() {
            return &[];
        }
        let (leaf, start) = leaf_at_or_after(self.root.as_ref().unwrap(), offset, 0);
        &leaf.text().as_bytes()[offset - start..]
    }

    /// Compare a projected region to an independently parsed fragment. Invalid
    /// endpoints must still fail even when the lengths already disagree.
    pub(super) fn range_eq(
        &self,
        range: &Range<usize>,
        fragment: &Self,
    ) -> Result<bool, FormattedTextError> {
        self.validate_range(range, false)?;
        if range.len() != fragment.byte_len() {
            return Ok(false);
        }
        if range.is_empty() || self.shares_root_with(fragment) {
            return Ok(true);
        }
        if let Some(text) = fragment.contiguous_str() {
            return Ok(matches_bytes(
                self.root.as_ref().unwrap(),
                range.start,
                text.as_bytes(),
            ));
        }
        if range.len() == self.byte_len() {
            return Ok(self.content_eq(fragment));
        }
        Ok(matching_edge_bytes(
            self,
            fragment,
            EdgeMatch::EqualText { start: range.start },
            &mut FormattedTextDiffStats::default(),
        ) == range.len())
    }

    pub(super) fn content_eq_str(&self, expected: &str) -> bool {
        self.byte_len() == expected.len()
            && self
                .root
                .as_ref()
                .is_none_or(|root| matches_bytes(root, 0, expected.as_bytes()))
    }

    /// A freshly parsed region can span several leaves of one allocation.
    /// Check every intervening leaf because a splice can preserve both ends.
    pub(super) fn contiguous_str(&self) -> Option<&str> {
        fn run(node: &Node) -> Option<(&Arc<str>, Range<usize>)> {
            match node.view() {
                View::Leaf(leaf) => Some((&leaf.buffer, leaf.range.clone())),
                View::Branch(left, right) => {
                    let (a, first) = run(left)?;
                    let (b, last) = run(right)?;
                    (Arc::ptr_eq(a, b) && first.end == last.start)
                        .then_some((a, first.start..last.end))
                }
            }
        }
        if self.byte_len() > FORMATTED_TEXT_BUFFER_BYTES {
            return None;
        }
        let Some(root) = &self.root else {
            return Some("");
        };
        let (buffer, range) = run(root)?;
        Some(&buffer[range])
    }

    /// Byte equality without flattening either text. Unlike
    /// [`Self::changed_extent`], separately allocated equal text is equal.
    pub(crate) fn content_eq(&self, other: &Self) -> bool {
        self.content_eq_with_stats(other, &mut FormattedTextDiffStats::default())
    }

    fn content_eq_with_stats(&self, other: &Self, stats: &mut FormattedTextDiffStats) -> bool {
        if self.byte_len() != other.byte_len() {
            return false;
        }
        if self.shares_root_with(other) {
            return true;
        }
        // Small, independently parsed fragments need no traversal stacks.
        if let (Some(left), Some(right)) = (&self.root, &other.root) {
            if let (View::Leaf(l), View::Leaf(r)) = (left.view(), right.view()) {
                stats.nodes_visited += 1;
                stats.bytes_compared += l.byte_len();
                return l.text() == r.text();
            }
        }
        matching_edge_bytes(self, other, EdgeMatch::EqualText { start: 0 }, stats)
            == self.byte_len()
    }

    /// Borrow the prefix of the leaf immediately before an offset. Reverse
    /// snapshot cursors retain this bounded slice while traversing that leaf.
    pub(crate) fn byte_chunk_before(&self, offset: usize) -> &[u8] {
        if offset == 0 || offset > self.byte_len() {
            return &[];
        }
        let (leaf, start) = leaf_before_or_at(self.root.as_ref().unwrap(), offset, 0);
        &leaf.text().as_bytes()[..offset - start]
    }

    /// Conservative scalar-aligned splice between persistent snapshots. Shared
    /// subtrees are skipped by identity; an ordinary local splice examines
    /// only its paths and boundary leaves, not an unchanged document suffix.
    pub fn changed_extent(&self, next: &Self) -> Option<(Range<usize>, Range<usize>)> {
        self.changed_extent_with_stats(next).0
    }

    pub fn changed_extent_with_stats(
        &self,
        next: &Self,
    ) -> (Option<(Range<usize>, Range<usize>)>, FormattedTextDiffStats) {
        let mut stats = FormattedTextDiffStats::default();
        if self.shares_root_with(next) {
            return (None, stats);
        }
        let prefix = matching_edge_bytes(self, next, EdgeMatch::SharedPrefix, &mut stats);
        if prefix == self.byte_len() && prefix == next.byte_len() {
            return (None, stats);
        }
        let suffix = matching_edge_bytes(self, next, EdgeMatch::SharedSuffix, &mut stats)
            .min(self.byte_len().min(next.byte_len()) - prefix);
        let mut start = prefix;
        while start > 0
            && (!self.is_char_boundary(start).unwrap_or(false)
                || !next.is_char_boundary(start).unwrap_or(false))
        {
            start -= 1;
        }
        let (mut end, mut next_end) = (self.byte_len() - suffix, next.byte_len() - suffix);
        while end < self.byte_len() && !self.is_char_boundary(end).unwrap_or(false) {
            end += 1;
            next_end += 1;
        }
        (Some((start..end, start..next_end)), stats)
    }

    /// Resolve an extended-grapheme boundary without flattening the rope.
    pub fn is_grapheme_boundary(&self, offset: usize) -> Result<bool, FormattedTextError> {
        self.validate_offset(offset)?;
        if offset == 0 || offset == self.byte_len() {
            return Ok(true);
        }
        if !self.is_char_boundary(offset)? {
            return Ok(false);
        }

        let root = self.root.as_ref().expect("interior offset has a root");
        let (leaf, chunk_start) = leaf_at_or_after(root, offset, 0);
        self.boundary_in_leaf(offset, leaf.text(), chunk_start)
    }

    fn boundary_in_leaf(
        &self,
        offset: usize,
        chunk: &str,
        chunk_start: usize,
    ) -> Result<bool, FormattedTextError> {
        let mut cursor = GraphemeCursor::new(offset, self.byte_len(), true);
        loop {
            match cursor.is_boundary(chunk, chunk_start) {
                Ok(boundary) => return Ok(boundary),
                Err(GraphemeIncomplete::PreContext(end)) => {
                    // Regional indicators need only the preceding run's parity.
                    // GraphemeCursor accumulates it across borrowed chunks, so
                    // even an isolated lookup never copies the run.
                    if !chunk[offset - chunk_start..].starts_with(is_regional_indicator) {
                        break;
                    }
                    let (previous, start) = leaf_before_or_at(self.root.as_ref().unwrap(), end, 0);
                    super::work_statistics::record(|stats| {
                        stats.command_grapheme_scan_bytes += end - start;
                    });
                    cursor.provide_context(&previous.text()[..end - start], start);
                }
                Err(_) => return Err(FormattedTextError::UnicodeBoundaryResolutionFailed),
            }
        }
        // The decision depends on text before this leaf. `GraphemeCursor`
        // misjudges some rules when that context arrives as a separate chunk
        // (an emoji ZWJ sequence split after its joiner, for example), so
        // segment one contiguous window instead, widening it until the
        // cursor no longer asks for earlier text.
        let after = offset
            + chunk[offset - chunk_start..]
                .chars()
                .next()
                .unwrap()
                .len_utf8();
        let mut reach = 64usize;
        loop {
            let mut start = offset.saturating_sub(reach);
            while !self.is_char_boundary(start)? {
                start -= 1;
            }
            let window = self.slice(start..after)?;
            super::work_statistics::record(|stats| {
                stats.grapheme_context_bytes += window.len();
            });
            let mut cursor = GraphemeCursor::new(offset, self.byte_len(), true);
            match cursor.is_boundary(&window, start) {
                Ok(boundary) => return Ok(boundary),
                Err(GraphemeIncomplete::PreContext(_)) if start > 0 => {
                    reach = reach
                        .checked_mul(2)
                        .ok_or(FormattedTextError::ArithmeticOverflow)?;
                }
                Err(_) => return Err(FormattedTextError::UnicodeBoundaryResolutionFailed),
            }
        }
    }

    pub(crate) fn next_grapheme_boundary(
        &self,
        offset: usize,
    ) -> Result<Option<usize>, FormattedTextError> {
        self.grapheme_boundary_toward(offset, self.byte_len(), |_, _, _| false)
    }

    pub(crate) fn previous_grapheme_boundary(
        &self,
        offset: usize,
    ) -> Result<Option<usize>, FormattedTextError> {
        self.grapheme_boundary_toward(offset, 0, |_, _, _| false)
    }

    pub(super) fn grapheme_boundary_toward(
        &self,
        offset: usize,
        limit: usize,
        force: impl Fn(usize, char, char) -> bool,
    ) -> Result<Option<usize>, FormattedTextError> {
        if !self.is_char_boundary(offset)? {
            return Err(FormattedTextError::NotCharBoundary(offset));
        }
        let mut scan = GraphemeScan::new(self, offset, limit);
        Ok(scan.step(force)?.map(|_| scan.at))
    }

    /// Return the byte boundary at the start of a zero-based hard line.
    pub fn hard_line_start(&self, line: usize) -> Result<usize, FormattedTextError> {
        let line_count = self.hard_line_count();
        if line >= line_count {
            return Err(FormattedTextError::HardLineOutOfBounds { line, line_count });
        }
        if line == 0 {
            return Ok(0);
        }
        let root = self
            .root
            .as_ref()
            .ok_or(FormattedTextError::HardLineOutOfBounds { line, line_count })?;
        nth_line_break(root, line - 1, 0)?
            .checked_add(1)
            .ok_or(FormattedTextError::ArithmeticOverflow)
    }

    /// Return the byte boundary before a line's terminating U+000A, or the
    /// document end for the final unterminated line.
    pub fn hard_line_end(&self, line: usize) -> Result<usize, FormattedTextError> {
        let line_count = self.hard_line_count();
        if line >= line_count {
            return Err(FormattedTextError::HardLineOutOfBounds { line, line_count });
        }
        if line + 1 == line_count {
            return Ok(self.byte_len());
        }
        let root = self
            .root
            .as_ref()
            .ok_or(FormattedTextError::HardLineOutOfBounds { line, line_count })?;
        nth_line_break(root, line, 0)
    }

    /// Resolve the hard line containing a byte boundary. A boundary immediately
    /// before U+000A belongs to the preceding line; the boundary immediately
    /// after it belongs to the following line.
    pub fn hard_line_at_byte(&self, offset: usize) -> Result<usize, FormattedTextError> {
        self.validate_offset(offset)?;
        if !self.is_char_boundary(offset)? {
            return Err(FormattedTextError::NotCharBoundary(offset));
        }
        Ok(self
            .root
            .as_ref()
            .map_or(0, |root| count_line_breaks_before(root, offset)))
    }

    fn validate_offset(&self, offset: usize) -> Result<(), FormattedTextError> {
        if offset > self.byte_len() {
            Err(FormattedTextError::InvalidByteOffset {
                offset,
                length: self.byte_len(),
            })
        } else {
            Ok(())
        }
    }

    fn validate_range(
        &self,
        range: &Range<usize>,
        require_grapheme: bool,
    ) -> Result<(), FormattedTextError> {
        if range.start > range.end || range.end > self.byte_len() {
            return Err(FormattedTextError::InvalidRange {
                start: range.start,
                end: range.end,
                length: self.byte_len(),
            });
        }
        for offset in [range.start, range.end] {
            if !self.is_char_boundary(offset)? {
                return Err(FormattedTextError::NotCharBoundary(offset));
            }
            if require_grapheme && !self.is_grapheme_boundary(offset)? {
                return Err(FormattedTextError::NotGraphemeBoundary(offset));
            }
        }
        Ok(())
    }
}

impl LogicalGraphemeSnapshot for FormattedTextTree {
    fn text_len(&self) -> usize {
        self.byte_len()
    }

    fn is_logical_grapheme_boundary(&self, offset: usize) -> Result<bool, FormattedTextError> {
        self.is_grapheme_boundary(offset)
    }

    fn next_logical_grapheme_boundary(
        &self,
        offset: usize,
    ) -> Result<Option<usize>, FormattedTextError> {
        self.next_grapheme_boundary(offset)
    }

    fn previous_logical_grapheme_boundary(
        &self,
        offset: usize,
    ) -> Result<Option<usize>, FormattedTextError> {
        self.previous_grapheme_boundary(offset)
    }
}

impl PartialEq for FormattedTextTree {
    fn eq(&self, other: &Self) -> bool {
        self.byte_len() == other.byte_len() && self.flatten() == other.flatten()
    }
}

impl Eq for FormattedTextTree {}

#[derive(Clone, Copy)]
enum Retain {
    Left,
    Right,
}

fn next_leaf_id() -> Result<FormattedLeafId, FormattedTextError> {
    NEXT_LEAF_ID
        .fetch_update(
            AtomicOrdering::Relaxed,
            AtomicOrdering::Relaxed,
            |current| current.checked_add(1),
        )
        .map(FormattedLeafId)
        .map_err(|_| FormattedTextError::LeafIdentityExhausted)
}

fn next_buffer_id() -> Result<FormattedBufferId, FormattedTextError> {
    NEXT_BUFFER_ID
        .fetch_update(
            AtomicOrdering::Relaxed,
            AtomicOrdering::Relaxed,
            |current| current.checked_add(1),
        )
        .map(FormattedBufferId)
        .map_err(|_| FormattedTextError::LeafIdentityExhausted)
}

/// Consume sorted old-snapshot edits while descending only affected paths.
/// Each original leaf is split into all of its surviving slices together, so
/// dense delimiter edits never repeatedly recount the same remaining suffix.
struct BatchSplice<'a> {
    edits: &'a [(Range<usize>, &'a str)],
    next: usize,
    deleted_until: usize,
    stats: FormattedTextSpliceStats,
}

impl BatchSplice<'_> {
    fn skip_noops(&mut self) {
        while self.next < self.edits.len()
            && self.edits[self.next].0.is_empty()
            && self.edits[self.next].1.is_empty()
        {
            self.next += 1;
        }
    }

    fn take_replacement(&mut self) -> Result<Option<Arc<Node>>, FormattedTextError> {
        let (range, replacement) = &self.edits[self.next];
        let inserted = FormattedTextTree::try_from_text(*replacement)?.root;
        let leaves = aggregate(inserted.as_ref()).leaves;
        self.stats.inserted_bytes = self.stats.inserted_bytes.saturating_add(replacement.len());
        self.stats.leaves_copied = self.stats.leaves_copied.saturating_add(leaves);
        self.stats.nodes_copied = self
            .stats
            .nodes_copied
            .saturating_add(leaves.saturating_mul(2).saturating_sub(1));
        self.deleted_until = range.end;
        self.next += 1;
        self.skip_noops();
        Ok(inserted)
    }

    fn visit(
        &mut self,
        node: &Arc<Node>,
        start: usize,
    ) -> Result<Option<Arc<Node>>, FormattedTextError> {
        self.stats.nodes_visited = self.stats.nodes_visited.saturating_add(1);
        let end = start + node.aggregate().bytes;
        if self.deleted_until >= end {
            return Ok(None);
        }
        if self.deleted_until <= start
            && self
                .edits
                .get(self.next)
                .is_none_or(|(range, _)| range.start >= end)
        {
            return Ok(Some(node.clone()));
        }
        match node.view() {
            View::Branch(lhs, rhs) => {
                let left = self.visit(lhs, start)?;
                let right = self.visit(rhs, start + lhs.aggregate().bytes)?;
                join_optional(left, right, &mut self.stats)
            }
            View::Leaf(leaf) => {
                let mut parts = Vec::new();
                let mut at = start.max(self.deleted_until);
                let mut retained_identity = false;
                while let Some((range, _)) = self.edits.get(self.next) {
                    if range.start >= end {
                        break;
                    }
                    if at < range.start {
                        parts.push(self.original_slice(
                            node,
                            leaf,
                            at - start..range.start - start,
                            &mut retained_identity,
                        )?);
                    }
                    if let Some(inserted) = self.take_replacement()? {
                        parts.push(inserted);
                    }
                    at = self.deleted_until;
                }
                if at < end {
                    parts.push(self.original_slice(
                        node,
                        leaf,
                        at - start..leaf.byte_len(),
                        &mut retained_identity,
                    )?);
                }
                join_batch_parts(&parts, &mut self.stats)
            }
        }
    }

    fn original_slice(
        &mut self,
        node: &Arc<Node>,
        leaf: &Leaf,
        local: Range<usize>,
        retained_identity: &mut bool,
    ) -> Result<Arc<Node>, FormattedTextError> {
        if local == (0..leaf.byte_len()) {
            return Ok(node.clone());
        }
        let (id, revision) = if *retained_identity {
            (next_leaf_id()?, FormattedLeafRevision(0))
        } else {
            *retained_identity = true;
            (
                leaf.id,
                FormattedLeafRevision(
                    leaf.revision
                        .0
                        .checked_add(1)
                        .ok_or(FormattedTextError::ArithmeticOverflow)?,
                ),
            )
        };
        self.stats.original_bytes_recounted = self
            .stats
            .original_bytes_recounted
            .saturating_add(local.len());
        self.stats.leaves_copied = self.stats.leaves_copied.saturating_add(1);
        self.stats.nodes_copied = self.stats.nodes_copied.saturating_add(1);
        leaf_with_identity(
            id,
            revision,
            leaf.buffer_id,
            leaf.buffer.clone(),
            leaf.range.start + local.start..leaf.range.start + local.end,
        )
        .map(Node::new_leaf)
    }
}

/// Parts may include arbitrarily tall replacement subtrees. AVL joins retain
/// those subtrees while balancing them with short surviving original slices.
fn join_batch_parts(
    nodes: &[Arc<Node>],
    stats: &mut FormattedTextSpliceStats,
) -> Result<Option<Arc<Node>>, FormattedTextError> {
    match nodes.len() {
        0 => Ok(None),
        1 => Ok(Some(nodes[0].clone())),
        length => {
            let middle = length / 2;
            let left = join_batch_parts(&nodes[..middle], stats)?;
            let right = join_batch_parts(&nodes[middle..], stats)?;
            join_optional(left, right, stats)
        }
    }
}

fn new_leaf(
    buffer_id: FormattedBufferId,
    buffer: Arc<str>,
    range: Range<usize>,
) -> Result<Arc<Node>, FormattedTextError> {
    leaf_with_identity(
        next_leaf_id()?,
        FormattedLeafRevision(0),
        buffer_id,
        buffer,
        range,
    )
    .map(Node::new_leaf)
}

fn leaf_with_identity(
    id: FormattedLeafId,
    revision: FormattedLeafRevision,
    buffer_id: FormattedBufferId,
    buffer: Arc<str>,
    range: Range<usize>,
) -> Result<Leaf, FormattedTextError> {
    if range.start > range.end
        || range.end > buffer.len()
        || !buffer.is_char_boundary(range.start)
        || !buffer.is_char_boundary(range.end)
    {
        return Err(FormattedTextError::UnicodeBoundaryResolutionFailed);
    }
    if range.is_empty() {
        return Err(FormattedTextError::UnicodeBoundaryResolutionFailed);
    }
    let hard_line_breaks = buffer[range.clone()]
        .bytes()
        .filter(|byte| *byte == b'\n')
        .count();
    let utf16_units = buffer[range.clone()].encode_utf16().count();
    Ok(Leaf {
        id,
        revision,
        buffer_id,
        buffer,
        range,
        utf16_units,
        hard_line_breaks,
    })
}

fn aggregate(node: Option<&Arc<Node>>) -> Aggregate {
    node.map_or_else(Aggregate::default, |node| node.aggregate())
}

fn build_balanced(nodes: &[Arc<Node>]) -> Option<Arc<Node>> {
    Tree::balanced(nodes, &mut Work::default()).into_root()
}

fn count_tree_work(stats: &mut FormattedTextSpliceStats, work: Work) {
    stats.nodes_visited = stats.nodes_visited.saturating_add(work.visited);
    stats.nodes_copied = stats.nodes_copied.saturating_add(work.created);
}

fn join_optional(
    left: Option<Arc<Node>>,
    right: Option<Arc<Node>>,
    stats: &mut FormattedTextSpliceStats,
) -> Result<Option<Arc<Node>>, FormattedTextError> {
    let mut work = Work::default();
    let joined = Tree::from_root(left).concat(&Tree::from_root(right), &mut work);
    count_tree_work(stats, work);
    Ok(joined.into_root())
}

fn split_optional(
    node: Option<Arc<Node>>,
    at: usize,
    retain: Retain,
    stats: &mut FormattedTextSpliceStats,
) -> NodeSplit {
    let Some(node) = node else {
        if at == 0 {
            return Ok((None, None));
        }
        return Err(FormattedTextError::InvalidByteOffset {
            offset: at,
            length: 0,
        });
    };
    let length = node.aggregate().bytes;
    if at > length {
        return Err(FormattedTextError::InvalidByteOffset { offset: at, length });
    }
    if at == 0 {
        return Ok((None, Some(node)));
    }
    if at == length {
        return Ok((Some(node), None));
    }
    let mut work = Work::default();
    let mut failure = None;
    let (before, after) = Tree::from_root(Some(node)).split(
        &mut seek_at(at, |aggregate: &Aggregate| aggregate.bytes),
        |leaf, seek| match seek.remaining {
            0 => LeafSplit::Before,
            offset if offset == leaf.byte_len() => LeafSplit::After,
            offset => match split_leaf(leaf, offset, retain, stats) {
                Ok((left, right)) => LeafSplit::Parts(left, right),
                Err(error) => {
                    failure = Some(error);
                    LeafSplit::Before
                }
            },
        },
        &mut work,
    );
    if let Some(error) = failure {
        return Err(error);
    }
    count_tree_work(stats, work);
    Ok((before.into_root(), after.into_root()))
}

fn split_leaf(
    leaf: &Leaf,
    at: usize,
    retain: Retain,
    stats: &mut FormattedTextSpliceStats,
) -> Result<(Leaf, Leaf), FormattedTextError> {
    stats.original_bytes_recounted = stats
        .original_bytes_recounted
        .saturating_add(leaf.byte_len());
    if !leaf.text().is_char_boundary(at) {
        return Err(FormattedTextError::NotCharBoundary(at));
    }
    let split_at = leaf
        .range
        .start
        .checked_add(at)
        .ok_or(FormattedTextError::ArithmeticOverflow)?;
    let retained_revision = FormattedLeafRevision(
        leaf.revision
            .0
            .checked_add(1)
            .ok_or(FormattedTextError::ArithmeticOverflow)?,
    );
    let (left_id, left_revision, right_id, right_revision) = match retain {
        Retain::Left => (
            leaf.id,
            retained_revision,
            next_leaf_id()?,
            FormattedLeafRevision(0),
        ),
        Retain::Right => (
            next_leaf_id()?,
            FormattedLeafRevision(0),
            leaf.id,
            retained_revision,
        ),
    };
    let result = (
        leaf_with_identity(
            left_id,
            left_revision,
            leaf.buffer_id,
            leaf.buffer.clone(),
            leaf.range.start..split_at,
        )?,
        leaf_with_identity(
            right_id,
            right_revision,
            leaf.buffer_id,
            leaf.buffer.clone(),
            split_at..leaf.range.end,
        )?,
    );
    stats.leaves_copied = stats.leaves_copied.saturating_add(2);
    Ok(result)
}

fn append_text(node: &Node, output: &mut String) {
    match node.view() {
        View::Leaf(leaf) => output.push_str(leaf.text()),
        View::Branch(lhs, rhs) => {
            append_text(lhs, output);
            append_text(rhs, output);
        }
    }
}

/// Compare a validated range, splitting the expected bytes at each branch.
/// Typing can leave thousands of one-byte leaves in the edited line.
fn matches_bytes(node: &Node, start: usize, expected: &[u8]) -> bool {
    match node.view() {
        View::Leaf(leaf) => {
            let at = leaf.range.start + start;
            let bytes = leaf.buffer.as_bytes();
            match expected {
                [byte] => bytes[at] == *byte,
                _ => &bytes[at..at + expected.len()] == expected,
            }
        }
        View::Branch(left, right) => {
            let split = left.summary().bytes;
            if start >= split {
                return matches_bytes(right, start - split, expected);
            }
            let available = split - start;
            if expected.len() <= available {
                return matches_bytes(left, start, expected);
            }
            let (a, b) = expected.split_at(available);
            matches_bytes(left, start, a) && matches_bytes(right, 0, b)
        }
    }
}

fn visit_range(
    node: &Node,
    start: usize,
    range: &Range<usize>,
    visit: &mut impl FnMut(&str) -> bool,
) -> bool {
    let end = start + node.aggregate().bytes;
    if range.end <= start || end <= range.start {
        return true;
    }
    match node.view() {
        View::Leaf(leaf) => {
            let local_start = range.start.saturating_sub(start).min(leaf.byte_len());
            let local_end = range.end.saturating_sub(start).min(leaf.byte_len());
            visit(&leaf.text()[local_start..local_end])
        }
        View::Branch(lhs, rhs) => {
            visit_range(lhs, start, range, visit)
                && visit_range(rhs, start + lhs.aggregate().bytes, range, visit)
        }
    }
}

#[cfg(test)]
fn append_range_with_stats(
    node: &Node,
    start: usize,
    range: &Range<usize>,
    output: &mut String,
    stats: &mut FormattedTextReadStats,
) {
    stats.nodes_visited = stats.nodes_visited.saturating_add(1);
    let end = start + node.aggregate().bytes;
    if range.end <= start || end <= range.start {
        return;
    }
    match node.view() {
        View::Leaf(leaf) => {
            stats.leaves_visited = stats.leaves_visited.saturating_add(1);
            let local_start = range.start.saturating_sub(start).min(leaf.byte_len());
            let local_end = range.end.saturating_sub(start).min(leaf.byte_len());
            let text = &leaf.text()[local_start..local_end];
            stats.bytes_copied = stats.bytes_copied.saturating_add(text.len());
            output.push_str(text);
        }
        View::Branch(lhs, rhs) => {
            append_range_with_stats(lhs, start, range, output, stats);
            append_range_with_stats(rhs, start + lhs.aggregate().bytes, range, output, stats);
        }
    }
}

fn utf16_offset_for_byte(node: &Node, offset: usize) -> Result<usize, FormattedTextError> {
    match node.view() {
        View::Leaf(leaf) => Ok(leaf.text()[..offset].encode_utf16().count()),
        View::Branch(lhs, rhs) => {
            let left = lhs.aggregate();
            if offset <= left.bytes {
                utf16_offset_for_byte(lhs, offset)
            } else {
                left.utf16_units
                    .checked_add(utf16_offset_for_byte(rhs, offset - left.bytes)?)
                    .ok_or(FormattedTextError::ArithmeticOverflow)
            }
        }
    }
}

fn byte_offset_for_utf16(
    node: &Node,
    offset: usize,
    requested: usize,
) -> Result<usize, FormattedTextError> {
    match node.view() {
        View::Leaf(leaf) => {
            let mut utf16 = 0usize;
            for (byte, scalar) in leaf.text().char_indices() {
                if utf16 == offset {
                    return Ok(byte);
                }
                let next = utf16
                    .checked_add(scalar.len_utf16())
                    .ok_or(FormattedTextError::ArithmeticOverflow)?;
                if offset < next {
                    return Err(FormattedTextError::NotUtf16Boundary(requested));
                }
                utf16 = next;
            }
            if utf16 == offset {
                Ok(leaf.byte_len())
            } else {
                Err(FormattedTextError::InvalidUtf16Offset {
                    offset: requested,
                    length: node.aggregate().utf16_units,
                })
            }
        }
        View::Branch(lhs, rhs) => {
            let left = lhs.aggregate();
            if offset <= left.utf16_units {
                byte_offset_for_utf16(lhs, offset, requested)
            } else {
                left.bytes
                    .checked_add(byte_offset_for_utf16(
                        rhs,
                        offset - left.utf16_units,
                        requested,
                    )?)
                    .ok_or(FormattedTextError::ArithmeticOverflow)
            }
        }
    }
}

#[derive(Clone, Copy)]
enum EdgeMatch {
    SharedPrefix,
    SharedSuffix,
    EqualText { start: usize },
}

/// Count complete matching runs. Each stack holds the remaining subtrees in
/// traversal order, with a byte offset for a partially consumed leaf. Expand
/// the larger side first so shared subtrees can meet even after rebalancing.
fn matching_edge_bytes(
    a: &FormattedTextTree,
    b: &FormattedTextTree,
    mode: EdgeMatch,
    stats: &mut FormattedTextDiffStats,
) -> usize {
    fn expand(stack: &mut Vec<(&Node, usize)>, reverse: bool) -> bool {
        let Some((node, _)) = stack.last() else {
            return false;
        };
        let View::Branch(lhs, rhs) = node.view() else {
            return false;
        };
        stack.pop();
        if reverse {
            stack.push((lhs, 0));
            stack.push((rhs, 0));
        } else {
            stack.push((rhs, 0));
            stack.push((lhs, 0));
        }
        true
    }
    fn pending(tree: &FormattedTextTree) -> Vec<(&Node, usize)> {
        let mut stack = Vec::with_capacity(tree.height() as usize);
        if let Some(root) = tree.root.as_deref() {
            stack.push((root, 0));
        }
        stack
    }
    let reverse = matches!(mode, EdgeMatch::SharedSuffix);
    let mut left = pending(a);
    let mut right = pending(b);
    // Only equality may start inside the left tree. Skip complete subtrees
    // before the range. The right tree's length bounds the comparison.
    if let EdgeMatch::EqualText { mut start } = mode {
        while start != 0 {
            stats.nodes_visited += 1;
            let Some(&(node, _)) = left.last() else {
                return 0;
            };
            if start >= node.aggregate().bytes {
                start -= node.aggregate().bytes;
                left.pop();
            } else if !expand(&mut left, false) {
                left.last_mut().unwrap().1 = start;
                break;
            }
        }
    }
    let mut count = 0;
    while let (Some(&(l, lo)), Some(&(r, ro))) = (left.last(), right.last()) {
        stats.nodes_visited += 1;
        if lo == 0 && ro == 0 && std::ptr::eq(l, r) {
            count += l.aggregate().bytes;
            left.pop();
            right.pop();
            continue;
        }
        match (l.view(), r.view()) {
            (View::Branch(..), View::Branch(..)) => {
                if l.aggregate().bytes >= r.aggregate().bytes {
                    expand(&mut left, reverse);
                } else {
                    expand(&mut right, reverse);
                }
                continue;
            }
            (View::Branch(..), _) => {
                expand(&mut left, reverse);
                continue;
            }
            (_, View::Branch(..)) => {
                expand(&mut right, reverse);
                continue;
            }
            (View::Leaf(l), View::Leaf(r)) => {
                let n = (l.byte_len() - lo).min(r.byte_len() - ro);
                let (li, ri) = if reverse {
                    (l.range.end - lo, r.range.end - ro)
                } else {
                    (l.range.start + lo, r.range.start + ro)
                };
                if !Arc::ptr_eq(&l.buffer, &r.buffer) || li != ri {
                    // Diffs stop at loss of storage identity, even for a long
                    // repeated suffix. Only equality compares independent bytes.
                    if !matches!(mode, EdgeMatch::EqualText { .. }) {
                        return count;
                    }
                    stats.bytes_compared += n;
                    if l.buffer.as_bytes()[li..li + n] != r.buffer.as_bytes()[ri..ri + n] {
                        return count;
                    }
                }
                count += n;
                if lo + n == l.byte_len() {
                    left.pop();
                } else {
                    left.last_mut().unwrap().1 += n;
                }
                if ro + n == r.byte_len() {
                    right.pop();
                } else {
                    right.last_mut().unwrap().1 += n;
                }
            }
        }
    }
    count
}

fn leaf_at_or_after(node: &Node, offset: usize, start: usize) -> (&Leaf, usize) {
    match node.view() {
        View::Leaf(leaf) => (leaf, start),
        View::Branch(lhs, rhs) => {
            let right_start = start + lhs.aggregate().bytes;
            if offset < right_start {
                leaf_at_or_after(lhs, offset, start)
            } else {
                leaf_at_or_after(rhs, offset, right_start)
            }
        }
    }
}

fn leaf_before_or_at(node: &Node, offset: usize, start: usize) -> (&Leaf, usize) {
    match node.view() {
        View::Leaf(leaf) => (leaf, start),
        View::Branch(lhs, rhs) => {
            let right_start = start + lhs.aggregate().bytes;
            if offset <= right_start {
                leaf_before_or_at(lhs, offset, start)
            } else {
                leaf_before_or_at(rhs, offset, right_start)
            }
        }
    }
}

fn collect_leaf_info(node: &Node, start: usize, output: &mut Vec<FormattedLeafInfo>) {
    match node.view() {
        View::Leaf(leaf) => output.push(FormattedLeafInfo {
            id: leaf.id,
            revision: leaf.revision,
            byte_range: start..start + leaf.byte_len(),
            hard_line_breaks: leaf.hard_line_breaks,
        }),
        View::Branch(lhs, rhs) => {
            collect_leaf_info(lhs, start, output);
            collect_leaf_info(rhs, start + lhs.aggregate().bytes, output);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn find_stable_boundary(
    node: &Node,
    document_start: usize,
    id: FormattedLeafId,
    captured_revision: FormattedLeafRevision,
    buffer_id: FormattedBufferId,
    buffer_byte: usize,
    side: LeafBoundarySide,
    require_leaf_id: bool,
) -> Option<usize> {
    match node.view() {
        View::Leaf(leaf) => {
            if leaf.buffer_id != buffer_id || (require_leaf_id && leaf.id != id) {
                return None;
            }
            let exact_leaf_revision = leaf.id == id && leaf.revision == captured_revision;
            let contains = if exact_leaf_revision {
                leaf.range.start <= buffer_byte && buffer_byte <= leaf.range.end
            } else {
                match side {
                    LeafBoundarySide::Preceding => {
                        leaf.range.start < buffer_byte && buffer_byte <= leaf.range.end
                    }
                    LeafBoundarySide::Following => {
                        leaf.range.start <= buffer_byte && buffer_byte < leaf.range.end
                    }
                }
            };
            contains.then(|| document_start + buffer_byte - leaf.range.start)
        }
        View::Branch(lhs, rhs) => find_stable_boundary(
            lhs,
            document_start,
            id,
            captured_revision,
            buffer_id,
            buffer_byte,
            side,
            require_leaf_id,
        )
        .or_else(|| {
            find_stable_boundary(
                rhs,
                document_start + lhs.aggregate().bytes,
                id,
                captured_revision,
                buffer_id,
                buffer_byte,
                side,
                require_leaf_id,
            )
        }),
    }
}

#[cfg(test)]
fn collect_leaf_refs<'a>(node: &'a Node, output: &mut Vec<&'a Leaf>) {
    match node.view() {
        View::Leaf(leaf) => output.push(leaf),
        View::Branch(lhs, rhs) => {
            collect_leaf_refs(lhs, output);
            collect_leaf_refs(rhs, output);
        }
    }
}

fn nth_line_break(node: &Node, index: usize, start: usize) -> Result<usize, FormattedTextError> {
    match node.view() {
        View::Leaf(leaf) => leaf
            .text()
            .bytes()
            .enumerate()
            .filter_map(|(offset, byte)| (byte == b'\n').then_some(offset))
            .nth(index)
            .and_then(|offset| start.checked_add(offset))
            .ok_or(FormattedTextError::ArithmeticOverflow),
        View::Branch(lhs, rhs) => {
            let left_breaks = lhs.aggregate().hard_line_breaks;
            if index < left_breaks {
                nth_line_break(lhs, index, start)
            } else {
                nth_line_break(
                    rhs,
                    index - left_breaks,
                    start
                        .checked_add(lhs.aggregate().bytes)
                        .ok_or(FormattedTextError::ArithmeticOverflow)?,
                )
            }
        }
    }
}

fn count_line_breaks_before(node: &Node, offset: usize) -> usize {
    match node.view() {
        View::Leaf(leaf) => leaf.text().as_bytes()[..offset]
            .iter()
            .filter(|byte| **byte == b'\n')
            .count(),
        View::Branch(lhs, rhs) => {
            let left_length = lhs.aggregate().bytes;
            if offset <= left_length {
                count_line_breaks_before(lhs, offset)
            } else {
                lhs.aggregate().hard_line_breaks
                    + count_line_breaks_before(rhs, offset - left_length)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn disposable_snapshot_identity_does_not_retain_text_or_child_nodes() {
        let original = super::FormattedTextTree::try_from_text("x".repeat(1_048_576)).unwrap();
        let identity = original.snapshot_identity();
        assert_eq!(identity, original.clone().snapshot_identity());
        assert_eq!(
            std::sync::Arc::strong_count(original.root.as_ref().unwrap()),
            1
        );
        let replacement = original.splice(500_000..500_001, "y").unwrap();
        assert_ne!(identity, replacement.snapshot_identity());
        drop(original);
        assert!(identity.0.as_ref().unwrap().upgrade().is_none());
        assert_eq!(replacement.slice(500_000..500_001).unwrap(), "y");
    }
    #[test]
    fn deleting_large_text_releases_unreferenced_backing_chunks() {
        let text = "x".repeat(super::FORMATTED_TEXT_BUFFER_BYTES * 16);
        let original = super::FormattedTextTree::try_from_text(text).unwrap();
        let surviving = original.splice(1..original.byte_len() - 1, "").unwrap();
        drop(original);
        let mut buffers = std::collections::HashMap::new();
        fn visit(node: &super::Node, buffers: &mut std::collections::HashMap<usize, usize>) {
            match node.view() {
                super::View::Leaf(leaf) => {
                    buffers.insert(
                        std::sync::Arc::as_ptr(&leaf.buffer).cast::<u8>() as usize,
                        leaf.buffer.len(),
                    );
                }
                super::View::Branch(lhs, rhs) => {
                    visit(lhs, buffers);
                    visit(rhs, buffers);
                }
            }
        }
        visit(surviving.root.as_ref().unwrap(), &mut buffers);
        assert_eq!(surviving.slice(0..2).unwrap(), "xx");
        assert_eq!(
            buffers.values().sum::<usize>(),
            super::FORMATTED_TEXT_BUFFER_BYTES * 2
        );
    }

    use super::*;
    use unicode_segmentation::UnicodeSegmentation;

    #[test]
    fn blank_ranges_match_unicode_trimming_across_leaves() {
        let edge = FORMATTED_TEXT_LEAF_BYTES;
        let text = format!("{}\t\u{2003} \u{a0}é", "a".repeat(edge - 1));
        let tree = FormattedTextTree::try_from_text(text.clone()).unwrap();
        let end = text.len() - "é".len();
        for range in [
            edge..edge,
            edge - 1..end,
            edge - 2..end,
            edge - 1..text.len(),
        ] {
            assert_eq!(
                tree.is_blank(&range).unwrap(),
                text[range].trim().is_empty()
            );
        }
        assert!(tree.is_blank(&(edge + 1..end)).is_err());
    }

    fn fragmented_text(count: usize) -> FormattedTextTree {
        let mut tree = FormattedTextTree::new();
        for _ in 0..count {
            let at = tree.byte_len();
            tree = tree.splice(at..at, "aé🙂").unwrap();
        }
        tree
    }

    #[test]
    fn regional_equality_matches_utf8_slices_across_different_leaf_partitions() {
        let unit = "aé🙂";
        let count = FORMATTED_TEXT_LEAF_BYTES / unit.len() + 1;
        let text = unit.repeat(count + 2);
        let compact = FormattedTextTree::try_from_text(text.as_str()).unwrap();
        let fragmented = fragmented_text(count + 2);
        for tree in [&compact, &fragmented] {
            for start in [0, 1, 3, unit.len(), unit.len() + 1] {
                for len in [0, unit.len(), count * unit.len()] {
                    let range = start..start + len;
                    let expected = &text[range.clone()];
                    let fragment = FormattedTextTree::try_from_text(expected).unwrap();
                    assert!(tree.range_eq(&range, &fragment).unwrap());
                    assert!(fragment.content_eq_str(expected));
                    let shared = tree.subrope(range.clone()).unwrap();
                    assert!(tree.range_eq(&range, &shared).unwrap());
                    if len != 0 {
                        let changed = expected.replace('a', "x");
                        let different = FormattedTextTree::try_from_text(changed.as_str()).unwrap();
                        assert!(!tree.range_eq(&range, &different).unwrap());
                        assert!(!fragment.content_eq_str(&changed));
                    }
                }
            }
            let empty = FormattedTextTree::new();
            assert!(!tree.range_eq(&(0..1), &empty).unwrap());
            for invalid in [2..3, 1..2, 2..2, text.len()..text.len() + 1] {
                assert_eq!(
                    tree.range_eq(&invalid, &empty).unwrap_err(),
                    tree.slice(invalid).unwrap_err()
                );
            }
        }
    }

    #[test]
    fn regional_equality_checks_contiguity_through_the_middle_of_a_buffer() {
        let text = "a".repeat(FORMATTED_TEXT_LEAF_BYTES + 1);
        let original = FormattedTextTree::try_from_text(text.as_str()).unwrap();
        assert_eq!(original.contiguous_str(), Some(text.as_str()));
        let replaced = original.splice(1..2, "b").unwrap();
        assert_eq!(replaced.contiguous_str(), None);
        assert!(!original.range_eq(&(0..text.len()), &replaced).unwrap());
        let gap = original.splice(1..2, "").unwrap();
        assert_eq!(gap.contiguous_str(), None);
        assert!(original.range_eq(&(1..text.len()), &gap).unwrap());
    }

    #[test]
    fn regional_equality_skips_unrelated_prefix_and_suffix_subtrees() {
        let tree = fragmented_text(1024);
        let start = "aé🙂".len() * 511 + 1;
        let fragment = fragmented_text(2).subrope(1..("aé🙂aé".len())).unwrap();
        let mut stats = FormattedTextDiffStats::default();
        assert_eq!(
            matching_edge_bytes(&tree, &fragment, EdgeMatch::EqualText { start }, &mut stats),
            fragment.byte_len()
        );
        assert_eq!(stats.bytes_compared, fragment.byte_len());
        assert!(
            stats.nodes_visited < 4 * tree.height() as usize,
            "{stats:?}"
        );
    }

    #[test]
    fn content_equality_traverses_uneven_leaf_boundaries_in_linear_work() {
        for count in [64, 1024] {
            let fragmented = fragmented_text(count);
            let compact = FormattedTextTree::try_from_text("aé🙂".repeat(count)).unwrap();
            assert_eq!(fragmented.leaf_count(), count);
            for (a, b) in [(&fragmented, &compact), (&compact, &fragmented)] {
                let mut stats = FormattedTextDiffStats::default();
                assert!(a.content_eq_with_stats(b, &mut stats));
                assert_eq!(stats.bytes_compared, a.byte_len());
                // Each step expands one branch or consumes at least one leaf.
                assert!(stats.nodes_visited <= 2 * (a.leaf_count() + b.leaf_count()));
                assert!(a.changed_extent(b).is_some());
            }
            let end = fragmented.byte_len();
            let changed = fragmented.splice(end - 4..end, "🙃").unwrap();
            assert!(!compact.content_eq(&changed));
            assert!(!changed.content_eq(&compact));
        }
    }

    #[test]
    fn content_equality_distinguishes_offsets_in_the_same_buffer() {
        let len = FORMATTED_TEXT_LEAF_BYTES + 1;
        let tree = FormattedTextTree::try_from_text(format!("y{}", "x".repeat(len + 1))).unwrap();
        let first = tree.subrope(0..len).unwrap();
        let second = tree.subrope(1..len + 1).unwrap();
        let third = tree.subrope(2..len + 2).unwrap();
        assert!(!first.content_eq(&second));
        assert!(second.content_eq(&third));
    }

    #[test]
    fn content_equality_skips_shared_subtrees_around_an_independent_replacement() {
        for count in [128, 2048] {
            let original = fragmented_text(count);
            let at = original.byte_len() / 2;
            let equal = original.splice(at..at + 1, "a").unwrap();
            let mut stats = FormattedTextDiffStats::default();
            assert!(original.content_eq_with_stats(&equal, &mut stats));
            assert_eq!(stats.bytes_compared, 1);
            assert!(
                stats.nodes_visited <= 8 * original.height() as usize,
                "{stats:?}"
            );
            let different = original.splice(at..at + 1, "b").unwrap();
            assert!(!original.content_eq(&different));
        }
    }

    fn assert_diff_reconstructs(old: &FormattedTextTree, new: &FormattedTextTree) {
        let old_text = old.flatten();
        let new_text = new.flatten();
        match old.changed_extent(new) {
            None => assert_eq!(old_text, new_text),
            Some((removed, inserted)) => {
                assert_eq!(removed.start, inserted.start);
                assert!(old_text.is_char_boundary(removed.start));
                assert!(old_text.is_char_boundary(removed.end));
                assert!(new_text.is_char_boundary(inserted.start));
                assert!(new_text.is_char_boundary(inserted.end));
                assert_eq!(old_text[..removed.start], new_text[..inserted.start]);
                assert_eq!(old_text[removed.end..], new_text[inserted.end..]);
                let mut repaired = old_text;
                repaired.replace_range(removed, &new_text[inserted]);
                assert_eq!(repaired, new_text);
            }
        }
    }

    #[test]
    fn repeated_text_diff_preserves_locality_in_million_line_and_giant_line_trees() {
        for (unit, count) in [("é🙂x\n", 1_000_000), ("x", 8 * 1024 * 1024)] {
            let original = FormattedTextTree::try_from_text(unit.repeat(count)).unwrap();
            for at in [
                0,
                unit.len() * (count / 2),
                original.byte_len() - unit.len(),
            ] {
                for (remove, insert) in [(0, unit), (unit.len(), ""), (unit.len(), "λ")] {
                    let next = original.splice(at..at + remove, insert).unwrap();
                    for (old, new) in [(&original, &next), (&next, &original)] {
                        let (extent, stats) = old.changed_extent_with_stats(new);
                        let (removed, inserted) = extent.expect("length or content changed");
                        assert!(removed.len() <= unit.len() * 2 + 4, "{removed:?}");
                        assert!(inserted.len() <= unit.len() * 2 + 4, "{inserted:?}");
                        assert!(old.is_char_boundary(removed.start).unwrap());
                        assert!(old.is_char_boundary(removed.end).unwrap());
                        assert!(new.is_char_boundary(inserted.start).unwrap());
                        assert!(new.is_char_boundary(inserted.end).unwrap());
                        assert!(stats.nodes_visited < 200, "{count}: {stats:?}");
                        assert!(
                            stats.bytes_compared <= FORMATTED_TEXT_LEAF_BYTES * 4,
                            "{count}: {stats:?}"
                        );
                    }
                    let retained = next
                        .leaves()
                        .into_iter()
                        .map(|leaf| (leaf.id, leaf.revision))
                        .collect::<std::collections::BTreeSet<_>>();
                    let shared = original
                        .leaves()
                        .into_iter()
                        .filter(|leaf| retained.contains(&(leaf.id, leaf.revision)))
                        .count();
                    assert!(shared >= original.leaf_count().saturating_sub(2));
                }
            }
        }
    }

    #[test]
    fn repeated_independent_leaf_buffers_do_not_turn_local_diff_into_a_suffix_scan() {
        for count in [1024, 16_384] {
            let mut original = FormattedTextTree::default();
            for _ in 0..count {
                original = original
                    .splice(original.byte_len()..original.byte_len(), "same\n")
                    .unwrap();
            }
            for at in [0, original.byte_len() / 2, original.byte_len() - 10] {
                let next = original.splice(at..at + 10, "same\n").unwrap();
                for (old, new) in [(&original, &next), (&next, &original)] {
                    let (extent, stats) = old.changed_extent_with_stats(new);
                    let (removed, inserted) = extent.unwrap();
                    assert!(removed.len() <= 10 && inserted.len() <= 10);
                    assert!(stats.nodes_visited < 256, "{count}: {stats:?}");
                    assert!(stats.bytes_compared < 80, "{count}: {stats:?}");
                    assert_diff_reconstructs(old, new);
                }
            }
        }
    }

    #[test]
    fn utf8_diff_reconstructs_history_branches_and_scalar_prefix_suffix_overlaps() {
        for (old, new) in [
            ("é", "ê"),
            ("🙂", "🙃"),
            ("é🙂é", "ê🙃ê"),
            ("e\u{301}", "e\u{302}"),
            ("", "🙂"),
            ("🙂", ""),
        ] {
            let original = FormattedTextTree::try_from_text(old).unwrap();
            let next = original.splice(0..old.len(), new).unwrap();
            assert_diff_reconstructs(&original, &next);
            assert_diff_reconstructs(&next, &original);
        }
        let mut text = "a🙂λe\u{301}\n".repeat(1000);
        let mut tree = FormattedTextTree::try_from_text(text.as_str()).unwrap();
        let mut history = vec![(tree.clone(), text.clone())];
        let inserts = ["λ", "🙂", "e\u{301}", "\n", "", "\u{301}", "a\nλ"];
        let mut random = 0x837b_d06f_u64;
        for step in 0..600 {
            random = random.wrapping_mul(6364136223846793005).wrapping_add(1);
            let boundaries = text
                .grapheme_indices(true)
                .map(|(at, _)| at)
                .chain(std::iter::once(text.len()))
                .collect::<Vec<_>>();
            let index = random as usize % boundaries.len();
            let start = boundaries[index];
            let end = boundaries[(index + step % 5).min(boundaries.len() - 1)];
            let next = tree
                .splice(start..end, inserts[step % inserts.len()])
                .unwrap();
            let mut next_text = text.clone();
            next_text.replace_range(start..end, inserts[step % inserts.len()]);
            assert_eq!(next.flatten(), next_text);
            assert_diff_reconstructs(&tree, &next);
            assert_diff_reconstructs(&next, &tree);
            let ancestor = history[random as usize % history.len()].clone();
            assert_diff_reconstructs(&ancestor.0, &next);
            assert_diff_reconstructs(&next, &ancestor.0);
            if step % 31 == 0 {
                history.push((next.clone(), next_text.clone()));
            }
            (tree, text) = if step % 47 == 0 {
                ancestor
            } else {
                (next, next_text)
            };
        }
    }

    #[test]
    fn syntax_diff_is_scalar_aligned_and_skips_unchanged_subtrees() {
        for lines in [10_000, 100_000, 1_000_000] {
            let old = FormattedTextTree::try_from_text("fn x(){}\n".repeat(lines)).unwrap();
            for at in [0, old.byte_len() / 2, old.byte_len()] {
                let new = old.splice(at..at, "λ\n").unwrap();
                let (change, stats) = old.changed_extent_with_stats(&new);
                assert_eq!(change, Some((at..at, at..at + 3)));
                assert!(stats.nodes_visited < 160, "{lines}: {stats:?}");
                assert!(
                    stats.bytes_compared <= FORMATTED_TEXT_LEAF_BYTES * 4,
                    "{lines}: {stats:?}"
                );
            }
        }
        let mut flat = "a🙂λe\u{301}\n".repeat(1000);
        let mut tree = FormattedTextTree::try_from_text(flat.as_str()).unwrap();
        let replacements = ["λ", "🙂", "e\u{301}", "\n", "", "\u{301}", "a\nλ"];
        let mut seed = 123u64;
        for iteration in 0..500 {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            let boundaries = flat
                .grapheme_indices(true)
                .map(|(at, _)| at)
                .chain(std::iter::once(flat.len()))
                .collect::<Vec<_>>();
            let index = seed as usize % boundaries.len();
            let start = boundaries[index];
            let end = boundaries[(index + iteration % 4).min(boundaries.len() - 1)];
            let replacement = replacements[iteration % replacements.len()];
            let next = tree.splice(start..end, replacement).unwrap();
            let mut expected = flat.clone();
            expected.replace_range(start..end, replacement);
            match tree.changed_extent(&next) {
                None => assert_eq!(flat, expected),
                Some((old, new)) => {
                    assert!(flat.is_char_boundary(old.start) && flat.is_char_boundary(old.end));
                    assert!(
                        expected.is_char_boundary(new.start) && expected.is_char_boundary(new.end)
                    );
                    assert_eq!(old.start, new.start);
                    assert_eq!(&flat[..old.start], &expected[..new.start]);
                    assert_eq!(&flat[old.end..], &expected[new.end..]);
                    let mut repaired = flat.clone();
                    repaired.replace_range(old, &expected[new]);
                    assert_eq!(repaired, expected);
                }
            }
            tree = next;
            flat = expected;
        }
    }

    fn assert_invariants(tree: &FormattedTextTree) {
        fn visit(node: &Node) -> Aggregate {
            match node.view() {
                View::Leaf(leaf) => {
                    assert!(!leaf.text().is_empty());
                    assert!(leaf.buffer.is_char_boundary(leaf.range.start));
                    assert!(leaf.buffer.is_char_boundary(leaf.range.end));
                    assert_eq!(
                        leaf.hard_line_breaks,
                        leaf.text().bytes().filter(|byte| *byte == b'\n').count()
                    );
                    assert_eq!(leaf.utf16_units, leaf.text().encode_utf16().count());
                    node.aggregate()
                }
                View::Branch(lhs, rhs) => {
                    visit(lhs);
                    visit(rhs);
                    node.aggregate()
                }
            }
        }
        assert!(Tree::from_root(tree.root.clone()).invariant_holds());
        if let Some(root) = &tree.root {
            let aggregate = visit(root);
            assert_eq!(aggregate.bytes, tree.byte_len());
            assert_eq!(aggregate.leaves, tree.leaf_count());
        } else {
            assert_eq!(tree.byte_len(), 0);
            assert_eq!(tree.leaf_count(), 0);
        }
    }

    fn flat_line_start(text: &str, line: usize) -> Option<usize> {
        if line == 0 {
            return Some(0);
        }
        text.match_indices('\n')
            .nth(line - 1)
            .map(|(offset, _)| offset + 1)
    }

    fn flat_line_end(text: &str, line: usize) -> Option<usize> {
        let start = flat_line_start(text, line)?;
        Some(
            text[start..]
                .find('\n')
                .map_or(text.len(), |relative| start + relative),
        )
    }

    #[test]
    fn construction_chunks_utf8_and_supports_logarithmic_lookups() {
        let text = format!("{}\nlast", "é".repeat(FORMATTED_TEXT_LEAF_BYTES));
        let tree = FormattedTextTree::try_from_text(text.as_str()).unwrap();
        assert_eq!(tree.flatten(), text);
        assert!(tree.leaf_count() > 1);
        assert_eq!(tree.hard_line_count(), 2);
        assert_eq!(
            tree.hard_line_start(1).unwrap(),
            text.find('\n').unwrap() + 1
        );
        assert_eq!(tree.hard_line_end(0).unwrap(), text.find('\n').unwrap());
        assert_eq!(tree.hard_line_end(1).unwrap(), text.len());
        assert_invariants(&tree);
    }

    #[test]
    fn splice_is_persistent_and_shares_untouched_leaf_identities() {
        let text = "0123456789".repeat(FORMATTED_TEXT_LEAF_BYTES);
        let original = FormattedTextTree::try_from_text(text.as_str()).unwrap();
        let original_leaves = original.leaves();
        let middle = text.len() / 2;
        let changed = original.splice(middle..middle + 10, "changed").unwrap();

        assert_eq!(original.flatten(), text);
        let mut expected = text.clone();
        expected.replace_range(middle..middle + 10, "changed");
        assert_eq!(changed.flatten(), expected);
        let changed_leaves = changed.leaves();
        assert_eq!(
            original_leaves.first().unwrap(),
            changed_leaves.first().unwrap()
        );
        assert_eq!(
            original_leaves.last().unwrap().id,
            changed_leaves.last().unwrap().id
        );
        assert_eq!(
            original_leaves.last().unwrap().revision,
            changed_leaves.last().unwrap().revision
        );
        assert_invariants(&original);
        assert_invariants(&changed);
    }

    #[test]
    fn editing_rejects_scalar_and_grapheme_splits() {
        let tree = FormattedTextTree::try_from_text("a\u{301}é").unwrap();
        assert_eq!(
            tree.splice(2..2, "x"),
            Err(FormattedTextError::NotCharBoundary(2))
        );
        assert_eq!(
            tree.splice(1..1, "x"),
            Err(FormattedTextError::NotGraphemeBoundary(1))
        );
        assert!(tree.splice(3..5, "e").is_ok());
    }

    #[test]
    fn unmarked_literal_crlf_remains_one_unicode_grapheme() {
        let tree = FormattedTextTree::try_from_text("\r\nrest").unwrap();
        assert!(!tree.is_grapheme_boundary(1).unwrap());
        assert_eq!(tree.next_grapheme_boundary(0).unwrap(), Some(2));
        assert_eq!(tree.previous_grapheme_boundary(2).unwrap(), Some(0));
        assert_eq!(
            tree.splice(1..1, "x"),
            Err(FormattedTextError::NotGraphemeBoundary(1))
        );
    }

    #[test]
    fn grapheme_cursor_crosses_leaf_boundaries_and_long_ri_context() {
        let mut text = "a".repeat(FORMATTED_TEXT_LEAF_BYTES - 1);
        text.push('x');
        text.push('\u{301}');
        text.push_str(&"🇺🇸".repeat(FORMATTED_TEXT_LEAF_BYTES));
        let tree = FormattedTextTree::try_from_text(text.as_str()).unwrap();
        let combining_boundary = FORMATTED_TEXT_LEAF_BYTES;
        assert!(!tree.is_grapheme_boundary(combining_boundary).unwrap());
        for (offset, _) in text.grapheme_indices(true).take(64) {
            assert!(tree.is_grapheme_boundary(offset).unwrap());
        }
    }

    #[test]
    fn grapheme_boundaries_match_flat_text_when_a_cluster_straddles_a_leaf() {
        // Shift each cluster across the first leaf edge so that every split
        // point, including just after an emoji's joiner, lands there.
        for cluster in [
            "👩\u{200d}👧",
            "👩\u{200d}👩\u{200d}👦",
            "🇯🇵🇺🇸",
            "क\u{94d}क",
            "\u{600}🇦🇧🇨\u{301}",
            "e\u{301}\u{302}",
            "\r\n",
        ] {
            for shift in 1..=cluster.len() + 4 {
                let Some(fill) = FORMATTED_TEXT_LEAF_BYTES.checked_sub(shift) else {
                    continue;
                };
                let text = format!("{}{cluster}{cluster}{}", "a".repeat(fill), "x".repeat(16));
                let tree = FormattedTextTree::try_from_text(text.as_str()).unwrap();
                assert!(tree.leaf_count() > 1);
                let expected: Vec<_> = text.grapheme_indices(true).map(|(at, _)| at).collect();
                let from = fill - 1;
                let ranges: Vec<_> = text
                    .grapheme_indices(true)
                    .filter(|(at, _)| *at >= from)
                    .map(|(at, g)| at..at + g.len())
                    .collect();
                for (start, end) in [(from, text.len()), (text.len(), from)] {
                    let mut actual: Vec<_> = GraphemeScan::new(&tree, start, end)
                        .items(|_, _, _| false)
                        .map(|item| item.range)
                        .collect();
                    if start > end {
                        actual.reverse();
                    }
                    assert_eq!(actual, ranges, "{cluster:?} shifted {shift}, from {start}");
                }
                for offset in fill - 1..=text.len() {
                    if !text.is_char_boundary(offset) {
                        continue;
                    }
                    let flat = offset == text.len() || expected.contains(&offset);
                    assert_eq!(
                        tree.is_grapheme_boundary(offset).unwrap(),
                        flat,
                        "{cluster:?} shifted {shift}, byte {offset}"
                    );
                }
            }
        }
    }

    #[test]
    fn leaf_boundary_affinity_is_explicit() {
        let text = "a".repeat(FORMATTED_TEXT_LEAF_BYTES * 2);
        let tree = FormattedTextTree::try_from_text(text).unwrap();
        let boundary = tree.leaves()[0].byte_range.end;
        let preceding = tree
            .locate_byte(boundary, LeafBoundarySide::Preceding)
            .unwrap()
            .unwrap();
        let following = tree
            .locate_byte(boundary, LeafBoundarySide::Following)
            .unwrap()
            .unwrap();
        assert_eq!(preceding.local_byte, preceding.leaf_range.len());
        assert_eq!(following.local_byte, 0);
        assert_ne!(preceding.id, following.id);
    }

    #[test]
    fn randomized_splices_match_a_flat_string_oracle() {
        let replacements = ["", "x", "é", "\n", "👩‍💻", "ab\ncd", "a\u{301}"];
        let mut oracle = String::from("alpha\nβeta\n👩‍💻 end");
        let mut tree = FormattedTextTree::try_from_text(oracle.as_str()).unwrap();
        let mut random = 0x9e37_79b9_7f4a_7c15_u64;

        for _ in 0..1_000 {
            random ^= random << 13;
            random ^= random >> 7;
            random ^= random << 17;
            let boundaries: Vec<_> = oracle
                .grapheme_indices(true)
                .map(|(offset, _)| offset)
                .chain(std::iter::once(oracle.len()))
                .collect();
            let first = random as usize % boundaries.len();
            random = random.rotate_left(19).wrapping_mul(0x2545_f491_4f6c_dd1d);
            let second = random as usize % boundaries.len();
            let (start_index, end_index) = if first <= second {
                (first, second)
            } else {
                (second, first)
            };
            let range = boundaries[start_index]..boundaries[end_index];
            let replacement = replacements[(random >> 32) as usize % replacements.len()];
            tree = tree.splice(range.clone(), replacement).unwrap();
            oracle.replace_range(range, replacement);

            assert_eq!(tree.flatten(), oracle);
            assert_eq!(
                tree.hard_line_count(),
                oracle.bytes().filter(|byte| *byte == b'\n').count() + 1
            );
            for line in 0..tree.hard_line_count() {
                assert_eq!(
                    tree.hard_line_start(line).ok(),
                    flat_line_start(&oracle, line)
                );
                assert_eq!(tree.hard_line_end(line).ok(), flat_line_end(&oracle, line));
            }
            assert_invariants(&tree);
        }
    }

    #[test]
    fn million_short_lines_remain_balanced_and_indexable() {
        let text = "x\n".repeat(1_000_000);
        let tree = FormattedTextTree::try_from_text(text.as_str()).unwrap();
        assert_eq!(tree.byte_len(), 2_000_000);
        assert_eq!(tree.utf16_len(), 2_000_000);
        assert_eq!(tree.hard_line_count(), 1_000_001);
        assert_eq!(tree.hard_line_start(999_999).unwrap(), 1_999_998);
        assert_eq!(tree.hard_line_start(1_000_000).unwrap(), 2_000_000);
        assert_eq!(tree.hard_line_at_byte(1_234_567).unwrap(), 617_283);
        assert!(tree.height() < 20);
        assert_invariants(&tree);

        let edit_start = 1_000_000;
        let expected_line_count = tree.hard_line_count();
        let (changed, stats) = tree
            .splice_batch_with_stats(&[(edit_start..edit_start + 1, "yz")])
            .unwrap();
        assert_eq!(
            changed.slice(edit_start - 1..edit_start + 3).unwrap(),
            "\nyz\n"
        );
        assert_eq!(changed.hard_line_count(), expected_line_count);
        assert!(stats.nodes_visited <= 64, "{stats:?}");
        assert!(stats.nodes_copied <= 64, "{stats:?}");
        assert!(stats.leaves_copied <= 8, "{stats:?}");
        assert_eq!(tree.slice(edit_start - 1..edit_start + 2).unwrap(), "\nx\n");
        assert_invariants(&changed);
    }

    #[test]
    fn utf8_and_utf16_boundaries_map_through_tree_aggregates() {
        let text = format!("{}Aé👩‍💻e\u{301}Z", "x".repeat(FORMATTED_TEXT_LEAF_BYTES - 2));
        let tree = FormattedTextTree::try_from_text(text.as_str()).unwrap();
        assert!(tree.leaf_count() > 1);
        assert_eq!(tree.utf16_len(), text.encode_utf16().count());

        // Count the oracle once while retaining checks at every scalar boundary.
        // Re-encoding each prefix makes this otherwise linear sweep quadratic.
        let mut expected = 0;
        for (byte, scalar) in text.char_indices() {
            assert_eq!(tree.utf16_offset_for_byte(byte).unwrap(), expected);
            assert_eq!(tree.byte_offset_for_utf16(expected).unwrap(), byte);
            expected += scalar.len_utf16();
        }
        assert_eq!(tree.utf16_offset_for_byte(text.len()).unwrap(), expected);
        assert_eq!(tree.byte_offset_for_utf16(expected).unwrap(), text.len());

        let emoji = text.find('👩').unwrap();
        assert_eq!(
            tree.utf16_offset_for_byte(emoji + 1),
            Err(FormattedTextError::NotCharBoundary(emoji + 1))
        );
        let emoji_utf16 = text[..emoji].encode_utf16().count();
        assert_eq!(
            tree.byte_offset_for_utf16(emoji_utf16 + 1),
            Err(FormattedTextError::NotUtf16Boundary(emoji_utf16 + 1))
        );
        assert_eq!(
            tree.byte_offset_for_utf16(tree.utf16_len() + 1),
            Err(FormattedTextError::InvalidUtf16Offset {
                offset: tree.utf16_len() + 1,
                length: tree.utf16_len(),
            })
        );

        let changed = tree.splice(0..1, "🎉").unwrap();
        let mut expected = text;
        expected.replace_range(0..1, "🎉");
        assert_eq!(changed.utf16_len(), expected.encode_utf16().count());
        assert_eq!(
            changed.byte_offset_for_utf16(changed.utf16_len()).unwrap(),
            changed.byte_len()
        );
        assert_invariants(&changed);
    }

    #[test]
    fn million_line_regional_read_visits_only_its_tree_frontier() {
        let text = "x\n".repeat(1_000_000);
        let tree = FormattedTextTree::try_from_text(text).unwrap();
        let range = 1_765_431..1_765_447;
        let (slice, stats) = tree.slice_with_stats(range.clone()).unwrap();

        assert_eq!(slice, "\nx\nx\nx\nx\nx\nx\nx\nx");
        assert_eq!(stats.bytes_copied, range.len());
        assert!(stats.leaves_visited <= 2, "{stats:?}");
        assert!(
            stats.nodes_visited <= (tree.height() as usize * 4 + 4),
            "{stats:?}"
        );
    }

    #[test]
    fn one_extremely_long_line_is_balanced_and_editable() {
        let text = "é".repeat(1_000_000);
        let tree = FormattedTextTree::try_from_text(text.as_str()).unwrap();
        assert_eq!(tree.hard_line_count(), 1);
        assert!(tree.leaf_count() > 400);
        assert!(tree.height() < 20);
        let (changed, stats) = tree
            .splice_batch_with_stats(&[(1_000_000..1_000_002, "Z")])
            .unwrap();
        assert_eq!(changed.byte_len(), text.len() - 1);
        assert_eq!(changed.hard_line_count(), 1);
        assert!(stats.nodes_visited <= 64, "{stats:?}");
        assert!(stats.nodes_copied <= 64, "{stats:?}");
        assert!(stats.leaves_copied <= 8, "{stats:?}");
        assert_eq!(tree.slice(999_998..1_000_004).unwrap(), "ééé");
        assert_eq!(changed.slice(999_998..1_000_003).unwrap(), "éZé");
        assert_invariants(&changed);
    }

    #[test]
    fn dense_batch_recounts_each_original_slice_only_once() {
        let text = "**é👩‍💻** and _words_\n".repeat(8_000);
        let tree = FormattedTextTree::try_from_text(text.as_str()).unwrap();
        let edits = text
            .match_indices(['*', '_'])
            .map(|(at, _)| (at..at + 1, ""))
            .collect::<Vec<_>>();
        let (changed, stats) = tree.splice_prevalidated_batch_with_stats(&edits).unwrap();
        let expected = text.replace(['*', '_'], "");
        assert_eq!(changed.flatten(), expected);
        assert_eq!(tree.flatten(), text);
        assert_eq!(changed.utf16_len(), expected.encode_utf16().count());
        assert_eq!(changed.hard_line_count(), 8_001);
        assert!(stats.original_bytes_recounted <= text.len(), "{stats:?}");
        assert!(stats.nodes_visited < edits.len() * 3, "{stats:?}");
        assert_invariants(&changed);
    }

    #[test]
    fn batch_matches_old_snapshot_splices_across_leaf_and_edit_boundaries() {
        let text = "aé👩‍💻\n".repeat(2_000);
        let boundaries = text
            .char_indices()
            .map(|(at, _)| at)
            .chain(std::iter::once(text.len()))
            .collect::<Vec<_>>();
        let original = FormattedTextTree::try_from_text(text.as_str()).unwrap();
        let large = "large é\n".repeat(2_000);
        let replacements = ["", "X", "é\n", "\u{301}", large.as_str()];
        let mut seed = 17_u64;
        for case in 0..48 {
            let mut edits = Vec::new();
            let mut at = 0;
            while at + 1 < boundaries.len() {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                at = (at + (seed as usize % 401)).min(boundaries.len() - 1);
                let end = (at + ((seed >> 32) as usize % 601)).min(boundaries.len() - 1);
                edits.push((
                    boundaries[at]..boundaries[end],
                    replacements[(case + edits.len()) % replacements.len()],
                ));
                at = end + 1;
            }
            if edits
                .last()
                .is_some_and(|(range, _)| range.start == text.len())
            {
                edits.pop();
            }
            edits.push((text.len()..text.len(), "END"));
            let (changed, stats) = original
                .splice_prevalidated_batch_with_stats(&edits)
                .unwrap();
            let mut expected = text.clone();
            for (range, replacement) in edits.iter().rev() {
                expected.replace_range(range.clone(), replacement);
            }
            assert_eq!(changed.flatten(), expected, "case {case}");
            assert_eq!(changed.utf16_len(), expected.encode_utf16().count());
            assert!(
                stats.original_bytes_recounted <= text.len(),
                "case {case}: {stats:?}"
            );
            assert_invariants(&changed);
        }
        // Adjacent insertion/replacement endpoints preserve their declared order.
        let tree = FormattedTextTree::try_from_text("abcd").unwrap();
        let edits = [
            (0..0, "<"),
            (0..2, "A"),
            (2..2, "|"),
            (2..4, "B"),
            (4..4, ">"),
        ];
        assert_eq!(
            tree.splice_prevalidated_batch(&edits).unwrap().flatten(),
            "<A|B>"
        );
        assert_eq!(
            FormattedTextTree::default()
                .splice_prevalidated_batch(&[(0..0, "é")])
                .unwrap()
                .flatten(),
            "é"
        );
        let (unchanged, stats) = tree
            .splice_prevalidated_batch_with_stats(&[(2..2, "")])
            .unwrap();
        assert!(Arc::ptr_eq(
            tree.root.as_ref().unwrap(),
            unchanged.root.as_ref().unwrap()
        ));
        assert_eq!(stats, FormattedTextSpliceStats::default());
    }

    #[test]
    fn batch_validates_original_boundaries_before_forming_new_graphemes() {
        let tree = FormattedTextTree::try_from_text("a b").unwrap();
        let (joined, _) = tree
            .splice_batch_with_stats(&[(1..2, ""), (2..3, "\u{301}")])
            .unwrap();
        assert_eq!(joined.flatten(), "a\u{301}");
        assert!(!joined.is_grapheme_boundary(1).unwrap());
        assert_eq!(tree.flatten(), "a b");
        assert!(matches!(
            tree.splice_prevalidated_batch(&[(0..2, ""), (1..3, "")]),
            Err(FormattedTextError::OverlappingSplices { .. }),
        ));
        assert!(matches!(
            tree.splice_prevalidated_batch(&[(1..1, "a"), (1..1, "b")]),
            Err(FormattedTextError::OverlappingSplices { .. }),
        ));
        let crlf = FormattedTextTree::try_from_text("\r\né").unwrap();
        assert_eq!(
            crlf.splice_batch_with_stats(&[(1..2, "")]),
            Err(FormattedTextError::NotGraphemeBoundary(1)),
        );
        assert_eq!(
            crlf.splice_prevalidated_batch(&[(1..2, "")])
                .unwrap()
                .flatten(),
            "\ré",
        );
        assert_eq!(
            crlf.splice_prevalidated_batch(&[(0..1, ""), (3..4, "x")]),
            Err(FormattedTextError::NotCharBoundary(3)),
        );
        assert_eq!(crlf.flatten(), "\r\né");
    }

    #[test]
    fn structured_lookup_errors_do_not_clamp() {
        let tree = FormattedTextTree::try_from_text("one\ntwo").unwrap();
        assert!(matches!(
            tree.hard_line_start(2),
            Err(FormattedTextError::HardLineOutOfBounds {
                line: 2,
                line_count: 2
            })
        ));
        assert!(matches!(
            tree.slice(9..9),
            Err(FormattedTextError::InvalidRange { .. })
        ));
        assert!(matches!(
            tree.locate_byte(9, LeafBoundarySide::Following),
            Err(FormattedTextError::InvalidByteOffset { .. })
        ));
    }
}
