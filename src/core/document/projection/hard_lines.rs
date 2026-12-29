use super::*;

/// One authoritative formatted hard line. The range excludes its explicit
/// hard-break item; ordinary U+000A content can therefore remain inside it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct HardLine {
    pub(super) id: u64,
    pub(super) range: Range<usize>,
    pub(super) separator_length: usize,
}

impl RangedItem for HardLine {
    fn range(&self) -> &Range<usize> {
        &self.range
    }

    fn with_range(&self, range: Range<usize>) -> Self {
        Self {
            id: self.id,
            range,
            separator_length: self.separator_length,
        }
    }
}

impl HardLine {
    pub(super) fn separator_range(&self) -> Option<Range<usize>> {
        (self.separator_length != 0).then(|| {
            self.range.end
                ..self
                    .range
                    .end
                    .checked_add(self.separator_length)
                    .expect("formatted hard-line separator is representable")
        })
    }
}

/// One immutable hard-line record in an explicitly identified document
/// projection. All ranges are formatted UTF-8 byte ranges in `revision`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HardLineInfo {
    document: DocumentId,
    revision: Revision,
    index: usize,
    id: u64,
    content_range: Range<usize>,
    separator_range: Option<Range<usize>>,
}

impl HardLineInfo {
    pub fn document(&self) -> DocumentId {
        self.document
    }

    pub fn revision(&self) -> Revision {
        self.revision
    }

    pub fn index(&self) -> usize {
        self.index
    }

    pub fn id(&self) -> u64 {
        self.id
    }

    /// Formatted content excluding the explicit hard-break item.
    pub fn content_range(&self) -> Range<usize> {
        self.content_range.clone()
    }

    /// The normalized hard-break item following this line, when present.
    pub fn separator_range(&self) -> Option<Range<usize>> {
        self.separator_range.clone()
    }

    /// Content plus its following hard-break item, when one exists.
    pub fn linewise_range(&self) -> Range<usize> {
        self.content_range.start
            ..self
                .separator_range
                .as_ref()
                .map_or(self.content_range.end, |separator| separator.end)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum HardLineQueryError {
    InvalidLineRange {
        start: usize,
        end: usize,
        line_count: usize,
    },
    FormattedOffsetOutOfBounds {
        offset: usize,
        text_length: usize,
    },
    NotCharacterBoundary {
        offset: usize,
    },
}

impl fmt::Display for HardLineQueryError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidLineRange {
                start,
                end,
                line_count,
            } => write!(
                formatter,
                "hard-line range {start}..{end} is invalid for {line_count} lines"
            ),
            Self::FormattedOffsetOutOfBounds {
                offset,
                text_length,
            } => write!(
                formatter,
                "formatted offset {offset} exceeds text length {text_length}"
            ),
            Self::NotCharacterBoundary { offset } => {
                write!(
                    formatter,
                    "formatted offset {offset} is not a UTF-8 boundary"
                )
            }
        }
    }
}

impl std::error::Error for HardLineQueryError {}

/// Validation failure while creating or capturing a structured formatted-text
/// payload. A marked break offset always names the single U+000A byte that
/// represents one semantic hard-break item in the payload text.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FormattedPayloadError {
    InvalidRange {
        start: usize,
        end: usize,
        text_length: usize,
    },
    NotCharacterBoundary {
        offset: usize,
    },
    NotGraphemeBoundary {
        offset: usize,
    },
    BoundaryResolutionFailed {
        offset: usize,
    },
    BreakOffsetOutOfBounds {
        offset: usize,
        text_length: usize,
    },
    BreakOffsetIsNotLineFeed {
        offset: usize,
    },
    BreakOffsetsNotStrictlyIncreasing {
        previous: usize,
        offset: usize,
    },
}

impl fmt::Display for FormattedPayloadError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidRange {
                start,
                end,
                text_length,
            } => write!(
                formatter,
                "formatted payload range {start}..{end} is invalid for text length {text_length}"
            ),
            Self::NotCharacterBoundary { offset } => {
                write!(
                    formatter,
                    "payload boundary {offset} is not a UTF-8 boundary"
                )
            }
            Self::NotGraphemeBoundary { offset } => {
                write!(formatter, "payload boundary {offset} splits a grapheme")
            }
            Self::BoundaryResolutionFailed { offset } => write!(
                formatter,
                "payload boundary {offset} could not be resolved in formatted text storage"
            ),
            Self::BreakOffsetOutOfBounds {
                offset,
                text_length,
            } => write!(
                formatter,
                "payload break offset {offset} is outside text length {text_length}"
            ),
            Self::BreakOffsetIsNotLineFeed { offset } => write!(
                formatter,
                "payload break offset {offset} does not name U+000A"
            ),
            Self::BreakOffsetsNotStrictlyIncreasing { previous, offset } => write!(
                formatter,
                "payload break offsets are not strictly increasing at {previous}, {offset}"
            ),
        }
    }
}

impl std::error::Error for FormattedPayloadError {}

/// Revision-bound formatted UTF-8 plus explicit semantic hard-break markers.
///
/// Unmarked U+000A values are ordinary text. Markers are sorted unique byte
/// offsets into `text`, and each points at one U+000A scalar. Source spelling
/// is deliberately absent: insertion delegates marked breaks to the target
/// document's line-ending component.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FormattedTextPayload {
    document: DocumentId,
    revision: Revision,
    text: Arc<str>,
    break_offsets: Arc<[usize]>,
}

impl FormattedTextPayload {
    /// Creates payload content bound to an exact hard-line snapshot.
    pub fn new(
        snapshot: &HardLineSnapshot,
        text: impl Into<String>,
        break_offsets: Vec<usize>,
    ) -> Result<Self, FormattedPayloadError> {
        let text: Arc<str> = text.into().into();
        validate_payload_break_offsets(text.as_ref(), &break_offsets)?;
        Ok(Self {
            document: snapshot.document,
            revision: snapshot.revision,
            text,
            break_offsets: break_offsets.into(),
        })
    }

    pub fn document(&self) -> DocumentId {
        self.document
    }

    pub fn revision(&self) -> Revision {
        self.revision
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn break_offsets(&self) -> &[usize] {
        &self.break_offsets
    }
}

fn validate_payload_break_offsets(
    text: &str,
    break_offsets: &[usize],
) -> Result<(), FormattedPayloadError> {
    let mut previous = None;
    for &offset in break_offsets {
        if offset >= text.len() {
            return Err(FormattedPayloadError::BreakOffsetOutOfBounds {
                offset,
                text_length: text.len(),
            });
        }
        if let Some(previous) = previous {
            if previous >= offset {
                return Err(FormattedPayloadError::BreakOffsetsNotStrictlyIncreasing {
                    previous,
                    offset,
                });
            }
        }
        if text.as_bytes()[offset] != b'\n' {
            return Err(FormattedPayloadError::BreakOffsetIsNotLineFeed { offset });
        }
        previous = Some(offset);
    }
    Ok(())
}

fn validate_payload_capture_range(
    snapshot: &HardLineSnapshot,
    range: &Range<usize>,
) -> Result<(), FormattedPayloadError> {
    if range.start > range.end || range.end > snapshot.text_length() {
        return Err(FormattedPayloadError::InvalidRange {
            start: range.start,
            end: range.end,
            text_length: snapshot.text_length(),
        });
    }
    for offset in [range.start, range.end] {
        let is_char_boundary = snapshot
            .text_tree
            .is_char_boundary(offset)
            .map_err(|_| FormattedPayloadError::BoundaryResolutionFailed { offset })?;
        if !is_char_boundary {
            return Err(FormattedPayloadError::NotCharacterBoundary { offset });
        }
        if !snapshot.is_grapheme_boundary(offset) {
            return Err(FormattedPayloadError::NotGraphemeBoundary { offset });
        }
    }
    Ok(())
}

/// Cheap owned read snapshot of the authoritative formatted hard-line index.
///
/// Cloning this value shares the persistent range tree and text allocation. A
/// snapshot remains queryable after the live document advances; callers can
/// compare its document/revision identity or ask the document to validate it
/// before applying a result.
#[derive(Clone)]
pub struct HardLineSnapshot {
    pub(super) document: DocumentId,
    pub(super) revision: Revision,
    pub(super) text_tree: FormattedTextTree,
    pub(super) hard_lines: OrderedRangeStore<HardLine>,
    pub(super) inline_images: IntervalRangeStore<InlineImage>,
    pub(in crate::document) comment_context_cache:
        super::super::comment_context::SharedCommentContextCache,
}

impl fmt::Debug for HardLineSnapshot {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("HardLineSnapshot")
            .field("document", &self.document)
            .field("revision", &self.revision)
            .field("text_length", &self.text_tree.byte_len())
            .field("line_count", &self.hard_lines.len())
            .finish()
    }
}

impl HardLineSnapshot {
    pub(super) fn new(document: DocumentId, projection: &FormattedDocument) -> Self {
        Self {
            document,
            revision: projection.revision,
            text_tree: projection.text.clone(),
            hard_lines: projection.hard_lines.clone(),
            inline_images: projection.inline_images.clone(),
            comment_context_cache: projection.comment_context_cache.clone(),
        }
    }

    pub fn document(&self) -> DocumentId {
        self.document
    }

    pub fn revision(&self) -> Revision {
        self.revision
    }

    pub fn text_length(&self) -> usize {
        self.text_tree.byte_len()
    }

    /// Borrow the remainder of one bounded tree leaf without flattening.
    pub(crate) fn byte_chunk_at(&self, offset: usize) -> &[u8] {
        self.text_tree.byte_chunk_at(offset)
    }

    /// Borrow the prefix of one leaf for reverse snapshot traversal.
    pub(crate) fn byte_chunk_before(&self, offset: usize) -> &[u8] {
        self.text_tree.byte_chunk_before(offset)
    }

    /// Number of UTF-16 code units in this exact formatted snapshot.
    ///
    /// This is read from the persistent text tree's root aggregate and does
    /// not copy any text.
    pub fn utf16_length(&self) -> usize {
        self.text_tree.utf16_len()
    }

    /// Copy one scalar-aligned UTF-8 range from this exact snapshot.
    ///
    /// Only tree leaves intersecting `range` are visited. The returned string
    /// is independent of the snapshot.
    pub fn slice_utf8(&self, range: Range<usize>) -> Result<String, FormattedTextError> {
        self.text_tree.slice(range)
    }

    /// Convert an exact UTF-8 scalar boundary to a UTF-16 code-unit boundary.
    /// Prefix work is logarithmic apart from decoding the one bounded leaf
    /// containing the requested boundary.
    pub fn utf16_offset_for_utf8(&self, offset: usize) -> Result<usize, FormattedTextError> {
        self.text_tree.utf16_offset_for_byte(offset)
    }

    /// Convert an exact UTF-16 code-unit boundary to a UTF-8 scalar boundary.
    /// A boundary splitting a surrogate pair is rejected rather than rounded.
    pub fn utf8_offset_for_utf16(&self, offset: usize) -> Result<usize, FormattedTextError> {
        self.text_tree.byte_offset_for_utf16(offset)
    }

    /// Copy the complete formatted text without caching it in the snapshot.
    pub fn owned_text(&self) -> String {
        self.text_tree.flatten()
    }

    pub fn line_count(&self) -> usize {
        self.hard_lines.len()
    }

    pub fn is_empty(&self) -> bool {
        self.hard_lines.is_empty()
    }

    /// Whether `offset` is a legal logical formatted-content boundary.
    ///
    /// Unicode segmentation is applied within text items, while both sides of
    /// every marked semantic hard break are forced boundaries. Thus a literal
    /// CR immediately followed by a marked U+000A remains a distinct content
    /// grapheme followed by a distinct hard-break item. An unmarked literal
    /// CRLF inside line content retains normal UAX #29 behavior.
    pub fn is_grapheme_boundary(&self, offset: usize) -> bool {
        logical_is_grapheme_boundary(
            &self.text_tree,
            &self.hard_lines,
            &self.inline_images,
            offset,
        )
        .unwrap_or(false)
    }

    /// Return the next logical grapheme/item boundary after `offset`.
    pub fn next_grapheme_boundary(&self, offset: usize) -> Option<usize> {
        logical_next_grapheme_boundary(
            &self.text_tree,
            &self.hard_lines,
            &self.inline_images,
            offset,
        )
        .ok()
        .flatten()
    }

    /// Return the preceding logical grapheme/item boundary before `offset`.
    pub fn previous_grapheme_boundary(&self, offset: usize) -> Option<usize> {
        logical_previous_grapheme_boundary(
            &self.text_tree,
            &self.hard_lines,
            &self.inline_images,
            offset,
        )
        .ok()
        .flatten()
    }

    /// Move over complete regional-indicator pairs inside a run. At a
    /// known boundary immediately before an indicator, GB12/GB13 pair
    /// indicators in either direction. Leave the far edge to normal
    /// segmentation: it can join a preceding Prepend or a following mark.
    pub(crate) fn skip_indicator_pairs(
        &self,
        from: usize,
        at: usize,
        remaining: &mut usize,
    ) -> usize {
        use crate::document::formatted_text::is_regional_indicator;

        const WIDTH: usize = '\u{1f1e6}'.len_utf8();
        // Wait for a pair-sized step before looking for a run.
        if *remaining == 0 || at.abs_diff(from) != 2 * WIDTH {
            return at;
        }
        let forward = at > from;
        if !self
            .byte_chunk_at(at)
            .get(..WIDTH)
            .and_then(|bytes| std::str::from_utf8(bytes).ok())
            .is_some_and(|text| text.starts_with(is_regional_indicator))
        {
            return at;
        }
        let limit = remaining.saturating_mul(2).saturating_add(1);
        let mut count = 0;
        while count < limit {
            let bytes = if forward {
                self.byte_chunk_at(at + count * WIDTH)
            } else {
                self.byte_chunk_before(at - count * WIDTH)
            };
            let chunk = std::str::from_utf8(bytes).expect("scalar-aligned indicator run");
            crate::document::work_statistics::record(|stats| {
                stats.command_grapheme_scan_bytes += bytes.len();
            });
            let is_indicator = |c: &char| is_regional_indicator(*c);
            let found = if forward {
                chunk
                    .chars()
                    .take(limit - count)
                    .take_while(is_indicator)
                    .count()
            } else {
                chunk
                    .chars()
                    .rev()
                    .take(limit - count)
                    .take_while(is_indicator)
                    .count()
            };
            count += found;
            if found == 0 || found * WIDTH < bytes.len() {
                break;
            }
        }
        let pairs = count.saturating_sub(1) / 2;
        *remaining -= pairs;
        let distance = pairs * 2 * WIDTH;
        if forward {
            at + distance
        } else {
            at - distance
        }
    }

    /// Floor a byte ordinal to the nearest preceding extended-grapheme start
    /// of the plain formatted text, exactly as UAX #29 segments the flat
    /// string: hard breaks are not forced boundaries here. Offsets past the
    /// end floor to the end. Work is local to the grapheme around `offset`.
    pub fn floor_text_grapheme_boundary(&self, offset: usize) -> usize {
        let tree = &self.text_tree;
        let mut offset = offset.min(tree.byte_len());
        while !tree.is_char_boundary(offset).unwrap_or(true) {
            offset -= 1;
        }
        if tree.is_grapheme_boundary(offset).unwrap_or(true) {
            return offset;
        }
        tree.previous_grapheme_boundary(offset)
            .ok()
            .flatten()
            .unwrap_or(0)
    }

    /// Whether `offset` is an extended-grapheme boundary of the plain
    /// formatted text, as UAX #29 segments the flat string. Work is local to
    /// the context the boundary rules need.
    pub(crate) fn is_text_grapheme_boundary(&self, offset: usize) -> bool {
        self.text_tree.is_grapheme_boundary(offset).unwrap_or(false)
    }

    /// The extended-grapheme boundary after the grapheme starting at
    /// `offset`, as UAX #29 segments the flat text (see
    /// [`Self::floor_text_grapheme_boundary`]). EOF stays at EOF.
    pub fn next_text_grapheme_boundary(&self, offset: usize) -> usize {
        let offset = offset.min(self.text_tree.byte_len());
        self.text_tree
            .next_grapheme_boundary(offset)
            .ok()
            .flatten()
            .unwrap_or(offset)
    }

    /// The nearest extended-grapheme start before byte `offset`, as UAX #29
    /// segments the flat text, or `None` at the start. `offset` itself need
    /// not be a grapheme or even a scalar boundary: a line's content end finds
    /// its last grapheme when a literal CR joins its LF, and an end computed
    /// from inserted byte lengths may fall inside a scalar that the insertion
    /// joined with its neighbour.
    pub fn previous_text_grapheme_boundary(&self, offset: usize) -> Option<usize> {
        let offset = offset.min(self.text_tree.byte_len());
        if !self.text_tree.is_char_boundary(offset).unwrap_or(true) {
            return Some(self.floor_text_grapheme_boundary(offset));
        }
        self.text_tree
            .previous_grapheme_boundary(offset)
            .ok()
            .flatten()
    }

    /// Return the logical item beginning at a legal non-EOF boundary.
    pub fn grapheme_range_at(&self, offset: usize) -> Option<Range<usize>> {
        if offset >= self.text_length() || !self.is_grapheme_boundary(offset) {
            return None;
        }
        self.next_grapheme_boundary(offset).map(|end| offset..end)
    }

    /// Materialize the logical grapheme/item ranges in one aligned range.
    pub fn grapheme_ranges(&self, range: Range<usize>) -> Option<Vec<Range<usize>>> {
        if range.start > range.end
            || range.end > self.text_length()
            || !self.is_grapheme_boundary(range.start)
            || !self.is_grapheme_boundary(range.end)
        {
            return None;
        }
        let mut ranges = Vec::new();
        let mut start = range.start;
        while start < range.end {
            let end = self.next_grapheme_boundary(start)?;
            if end > range.end {
                return None;
            }
            ranges.push(start..end);
            start = end;
        }
        Some(ranges)
    }

    /// Count logical grapheme/item ranges without flattening the snapshot.
    pub fn grapheme_count(&self, range: Range<usize>) -> Option<usize> {
        if range.start > range.end
            || range.end > self.text_length()
            || !self.is_grapheme_boundary(range.start)
            || !self.is_grapheme_boundary(range.end)
        {
            return None;
        }
        let mut count = 0usize;
        let mut offset = range.start;
        while offset < range.end {
            offset = self.next_grapheme_boundary(offset)?;
            if offset > range.end {
                return None;
            }
            count = count.checked_add(1)?;
        }
        Some(count)
    }

    /// Capture a display location for explicit recovery in a replacement
    /// document. Unlike a snapshot point, these zero-based line/grapheme
    /// coordinates are only a presentation hint, never an editing target.
    pub fn recovery_location(&self, offset: usize) -> Option<(usize, usize)> {
        let line = self.line_at_offset(offset).ok()?;
        let column = self.grapheme_count(line.content_range.start..offset)?;
        Some((line.index, column))
    }

    /// Recover the nearest valid boundary on the requested line, or the final
    /// line if it disappeared. Work touches only the local line and never
    /// materializes a flat copy of the document.
    pub fn recover_location(&self, line: usize, column: usize) -> Option<usize> {
        let line = self.line(line.min(self.line_count().checked_sub(1)?))?;
        let mut offset = line.content_range.start;
        for _ in 0..column {
            if offset == line.content_range.end {
                break;
            }
            offset = self.next_grapheme_boundary(offset)?;
        }
        Some(offset)
    }

    /// Advance exactly `count` logical items, returning `None` when that would
    /// pass EOF or when `offset` is not itself a legal boundary.
    pub fn advance_graphemes(&self, offset: usize, count: usize) -> Option<usize> {
        if !self.is_grapheme_boundary(offset) {
            return None;
        }
        let mut result = offset;
        for _ in 0..count {
            result = self.next_grapheme_boundary(result)?;
        }
        Some(result)
    }

    /// Captures any valid grapheme-aligned formatted range, retaining exactly
    /// which included U+000A items are semantic hard breaks. Literal U+000A
    /// content remains unmarked.
    pub fn capture(
        &self,
        range: Range<usize>,
    ) -> Result<FormattedTextPayload, FormattedPayloadError> {
        validate_payload_capture_range(self, &range)?;
        let break_offsets = self
            .hard_lines
            .query_touching(&range)
            .into_iter()
            .filter_map(|line| line.separator_range())
            .filter(|separator| range.start <= separator.start && separator.end <= range.end)
            .map(|separator| {
                separator
                    .start
                    .checked_sub(range.start)
                    .expect("a captured separator follows the payload start")
            })
            .collect::<Vec<_>>();
        let text = self.text_tree.slice(range).map_err(|_| {
            FormattedPayloadError::BoundaryResolutionFailed {
                offset: self.text_tree.byte_len(),
            }
        })?;
        FormattedTextPayload::new(self, text, break_offsets)
    }

    /// Looks up one zero-based line in `O(log n)`.
    pub fn line(&self, index: usize) -> Option<HardLineInfo> {
        self.hard_lines
            .get(index)
            .map(|line| self.info(index, line))
    }

    /// Looks up a half-open ordinal line range in `O(log n + k)`.
    pub fn lines(&self, indices: Range<usize>) -> Result<Vec<HardLineInfo>, HardLineQueryError> {
        let lines =
            self.hard_lines
                .get_range(&indices)
                .ok_or(HardLineQueryError::InvalidLineRange {
                    start: indices.start,
                    end: indices.end,
                    line_count: self.line_count(),
                })?;
        Ok(lines
            .into_iter()
            .enumerate()
            .map(|(relative, line)| {
                self.info(
                    indices
                        .start
                        .checked_add(relative)
                        .expect("validated hard-line indices are representable"),
                    line,
                )
            })
            .collect())
    }

    /// Resolves a valid formatted UTF-8 boundary in `O(log n)` and returns
    /// both its line index and all ranges needed by command/layout consumers.
    /// A separator's leading boundary belongs to the preceding line, its
    /// trailing boundary belongs to the following line, and EOF belongs to the
    /// final line (including a trailing empty line).
    pub fn line_at_offset(&self, offset: usize) -> Result<HardLineInfo, HardLineQueryError> {
        if offset > self.text_tree.byte_len() {
            return Err(HardLineQueryError::FormattedOffsetOutOfBounds {
                offset,
                text_length: self.text_tree.byte_len(),
            });
        }
        if !self
            .text_tree
            .is_char_boundary(offset)
            .map_err(|_| HardLineQueryError::NotCharacterBoundary { offset })?
        {
            return Err(HardLineQueryError::NotCharacterBoundary { offset });
        }
        let index = self
            .hard_lines
            .index_touching_point(offset)
            .expect("every formatted projection contains a hard line");
        let line = self
            .hard_lines
            .get(index)
            .expect("a hard-line index resolves to an existing record");
        Ok(self.info(index, line))
    }

    /// Returns the formatted extent for a half-open ordinal line span. Every
    /// selected line contributes its following stored separator when present.
    /// An empty span resolves to an empty boundary at that line's start, or at
    /// EOF for `line_count..line_count`.
    pub fn linewise_extent(
        &self,
        indices: Range<usize>,
    ) -> Result<Range<usize>, HardLineQueryError> {
        if indices.start > indices.end || indices.end > self.line_count() {
            return Err(HardLineQueryError::InvalidLineRange {
                start: indices.start,
                end: indices.end,
                line_count: self.line_count(),
            });
        }
        if indices.is_empty() {
            let boundary = if indices.start == self.line_count() {
                self.text_tree.byte_len()
            } else {
                self.line(indices.start)
                    .expect("a validated line index exists")
                    .content_range
                    .start
            };
            return Ok(boundary..boundary);
        }
        let first = self
            .line(indices.start)
            .expect("a validated first line exists");
        let last = self
            .line(indices.end - 1)
            .expect("a validated final line exists");
        Ok(first.content_range.start..last.linewise_range().end)
    }

    fn info(&self, index: usize, line: HardLine) -> HardLineInfo {
        HardLineInfo {
            document: self.document,
            revision: self.revision,
            index,
            id: line.id,
            content_range: line.range.clone(),
            separator_range: line.separator_range(),
        }
    }

    #[cfg(test)]
    pub(super) fn lines_with_stats(
        &self,
        indices: Range<usize>,
    ) -> Result<(Vec<HardLineInfo>, super::super::range_index::QueryStats), HardLineQueryError>
    {
        let (lines, stats) = self.hard_lines.get_range_with_stats(&indices).ok_or(
            HardLineQueryError::InvalidLineRange {
                start: indices.start,
                end: indices.end,
                line_count: self.line_count(),
            },
        )?;
        Ok((
            lines
                .into_iter()
                .enumerate()
                .map(|(relative, line)| {
                    self.info(
                        indices
                            .start
                            .checked_add(relative)
                            .expect("validated hard-line indices are representable"),
                        line,
                    )
                })
                .collect(),
            stats,
        ))
    }
}

impl LogicalGraphemeSnapshot for HardLineSnapshot {
    fn text_len(&self) -> usize {
        self.text_length()
    }

    fn is_logical_grapheme_boundary(&self, offset: usize) -> Result<bool, FormattedTextError> {
        logical_is_grapheme_boundary(
            &self.text_tree,
            &self.hard_lines,
            &self.inline_images,
            offset,
        )
    }

    fn next_logical_grapheme_boundary(
        &self,
        offset: usize,
    ) -> Result<Option<usize>, FormattedTextError> {
        logical_next_grapheme_boundary(
            &self.text_tree,
            &self.hard_lines,
            &self.inline_images,
            offset,
        )
    }

    fn previous_logical_grapheme_boundary(
        &self,
        offset: usize,
    ) -> Result<Option<usize>, FormattedTextError> {
        logical_previous_grapheme_boundary(
            &self.text_tree,
            &self.hard_lines,
            &self.inline_images,
            offset,
        )
    }
}

fn nearby_hard_line_indices(
    hard_lines: &OrderedRangeStore<HardLine>,
    offset: usize,
) -> Option<Range<usize>> {
    let center = hard_lines.index_touching_point(offset)?;
    let start = center.saturating_sub(1);
    let end = center.saturating_add(2).min(hard_lines.len());
    Some(start..end)
}

fn is_semantic_item_boundary(hard_lines: &OrderedRangeStore<HardLine>, offset: usize) -> bool {
    let Some(indices) = nearby_hard_line_indices(hard_lines, offset) else {
        return false;
    };
    indices
        .filter_map(|index| hard_lines.get(index))
        .any(|line| {
            line.separator_range()
                .is_some_and(|separator| offset == separator.start || offset == separator.end)
        })
}

fn next_semantic_item_boundary(
    hard_lines: &OrderedRangeStore<HardLine>,
    offset: usize,
) -> Option<usize> {
    let indices = nearby_hard_line_indices(hard_lines, offset)?;
    indices
        .filter_map(|index| hard_lines.get(index))
        .filter_map(|line| line.separator_range())
        .flat_map(|separator| [separator.start, separator.end])
        .filter(|boundary| *boundary > offset)
        .min()
}

fn previous_semantic_item_boundary(
    hard_lines: &OrderedRangeStore<HardLine>,
    offset: usize,
) -> Option<usize> {
    let indices = nearby_hard_line_indices(hard_lines, offset)?;
    indices
        .filter_map(|index| hard_lines.get(index))
        .filter_map(|line| line.separator_range())
        .flat_map(|separator| [separator.start, separator.end])
        .filter(|boundary| *boundary < offset)
        .max()
}

pub(super) fn logical_is_grapheme_boundary(
    text: &FormattedTextTree,
    hard_lines: &OrderedRangeStore<HardLine>,
    inline_images: &IntervalRangeStore<InlineImage>,
    offset: usize,
) -> Result<bool, FormattedTextError> {
    if !text.is_char_boundary(offset)? {
        return Ok(false);
    }
    // Only semantic image objects split adjacent combining/prepend text;
    // an authored U+FFFC in a literal document retains Unicode segmentation.
    if inline_images
        .query_touching(&(offset..offset))
        .iter()
        .any(|image| image.range.start == offset || image.range.end == offset)
    {
        return Ok(true);
    }
    if is_semantic_item_boundary(hard_lines, offset) {
        return Ok(true);
    }
    text.is_grapheme_boundary(offset)
}

pub(super) fn logical_next_grapheme_boundary(
    text: &FormattedTextTree,
    hard_lines: &OrderedRangeStore<HardLine>,
    inline_images: &IntervalRangeStore<InlineImage>,
    offset: usize,
) -> Result<Option<usize>, FormattedTextError> {
    if !text.is_char_boundary(offset)? {
        return Err(FormattedTextError::NotCharBoundary(offset));
    }
    let mut unicode = text.next_grapheme_boundary(offset)?;
    if let Some(end) = unicode {
        for image in inline_images.query_touching(&(offset..end)).iter() {
            for boundary in [image.range.start, image.range.end] {
                if offset < boundary && boundary <= end {
                    unicode = Some(unicode.unwrap().min(boundary));
                }
            }
        }
    }
    let semantic = next_semantic_item_boundary(hard_lines, offset);
    Ok(match (unicode, semantic) {
        (Some(unicode), Some(semantic)) => Some(unicode.min(semantic)),
        (Some(unicode), None) => Some(unicode),
        (None, Some(semantic)) => Some(semantic),
        (None, None) => None,
    })
}

pub(super) fn logical_previous_grapheme_boundary(
    text: &FormattedTextTree,
    hard_lines: &OrderedRangeStore<HardLine>,
    inline_images: &IntervalRangeStore<InlineImage>,
    offset: usize,
) -> Result<Option<usize>, FormattedTextError> {
    if !text.is_char_boundary(offset)? {
        return Err(FormattedTextError::NotCharBoundary(offset));
    }
    let mut unicode = text.previous_grapheme_boundary(offset)?;
    if let Some(start) = unicode {
        for image in inline_images.query_touching(&(start..offset)).iter() {
            for boundary in [image.range.start, image.range.end] {
                if start <= boundary && boundary < offset {
                    unicode = Some(unicode.unwrap().max(boundary));
                }
            }
        }
    }
    let semantic = previous_semantic_item_boundary(hard_lines, offset);
    Ok(match (unicode, semantic) {
        (Some(unicode), Some(semantic)) => Some(unicode.max(semantic)),
        (Some(unicode), None) => Some(unicode),
        (None, Some(semantic)) => Some(semantic),
        (None, None) => None,
    })
}
