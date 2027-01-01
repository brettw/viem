use super::*;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProvenanceSpan {
    pub formatted: Range<usize>,
    pub source: Range<usize>,
}

impl ProvenanceSpan {
    /// Generated content retains its recoverable source boundary but has no
    /// source-byte interior. Reverse edits must use its structural intention.
    pub fn is_synthetic(&self) -> bool {
        !self.formatted.is_empty() && self.source.is_empty()
    }
}

/// One monotonic source-backed run of visible formatted content. Hidden
/// format syntax between adjacent runs is intentionally absent.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct VisibleSourceRun {
    pub(crate) formatted: Range<usize>,
    pub(crate) source: Range<usize>,
}

impl RangedItem for ProvenanceSpan {
    fn range(&self) -> &Range<usize> {
        &self.formatted
    }

    fn with_range(&self, range: Range<usize>) -> Self {
        Self {
            formatted: range,
            source: self.source.clone(),
        }
    }

    fn with_transform(
        &self,
        range: Range<usize>,
        auxiliary_shift: i128,
        _revision: Option<u64>,
    ) -> Option<Self> {
        Some(Self {
            formatted: range,
            source: shift_range_i128(&self.source, auxiliary_shift)?,
        })
    }
}

/// Reverse presentation lookup, independently ordered by physical source
/// boundary so recovered/reordered HTML does not require a monotonic view.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct SourceTextBoundary {
    pub(super) source: Range<usize>,
    pub(super) formatted: usize,
    pub(super) side: Side,
}
impl RangedItem for SourceTextBoundary {
    fn range(&self) -> &Range<usize> {
        &self.source
    }
    fn with_range(&self, source: Range<usize>) -> Self {
        Self {
            source,
            ..self.clone()
        }
    }
    fn with_transform(
        &self,
        source: Range<usize>,
        auxiliary_shift: i128,
        _revision: Option<u64>,
    ) -> Option<Self> {
        Some(Self {
            source,
            formatted: shift_range_i128(&(self.formatted..self.formatted), auxiliary_shift)?.start,
            side: self.side,
        })
    }
}
/// The per-contributor boundary list that `ProvenanceIndex` reproduces.
#[cfg(test)]
pub(super) fn source_text_boundaries(
    spans: impl IntoIterator<Item = ProvenanceSpan>,
) -> Vec<SourceTextBoundary> {
    let mut boundaries = spans
        .into_iter()
        .flat_map(|span| {
            [
                SourceTextBoundary {
                    source: span.source.start..span.source.start,
                    formatted: span.formatted.start,
                    side: Side::Downstream,
                },
                SourceTextBoundary {
                    source: span.source.end..span.source.end,
                    formatted: span.formatted.end,
                    side: Side::Upstream,
                },
            ]
        })
        .collect::<Vec<_>>();
    normalize_source_boundaries(&mut boundaries);
    boundaries
}
pub(super) fn normalize_source_boundaries(boundaries: &mut Vec<SourceTextBoundary>) {
    boundaries.sort_by_key(|boundary| {
        (
            boundary.source.start,
            boundary.formatted,
            matches!(boundary.side, Side::Downstream),
        )
    });
    boundaries.dedup();
}

impl RangedItem for DecodingDiagnostic {
    fn range(&self) -> &Range<usize> {
        &self.formatted_range
    }

    fn with_range(&self, range: Range<usize>) -> Self {
        let mut shifted = self.clone();
        shifted.formatted_range = range;
        shifted
    }

    fn with_transform(
        &self,
        range: Range<usize>,
        auxiliary_shift: i128,
        revision: Option<u64>,
    ) -> Option<Self> {
        let mut shifted = self.clone();
        shifted.formatted_range = range;
        shifted.source_range = shift_range_i128(&shifted.source_range, auxiliary_shift)?;
        if let Some(revision) = revision {
            shifted.revision = Revision(revision);
        }
        Some(shifted)
    }
}

pub(super) fn shift_range_i128(range: &Range<usize>, delta: i128) -> Option<Range<usize>> {
    fn shift(value: usize, delta: i128) -> Option<usize> {
        let shifted = i128::try_from(value).ok()?.checked_add(delta)?;
        usize::try_from(shifted).ok()
    }
    Some(shift(range.start, delta)?..shift(range.end, delta)?)
}

/// How an exact source boundary relates to its formatted projection.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SourceBoundaryRelation {
    Exact,
    DocumentStart,
    DocumentEnd,
    EmptyDocument,
}

/// A revision-bound mapping from one source byte boundary into formatted text.
///
/// The ordinal fields remain explicitly named by domain. They are temporary
/// values in the identified immutable revision, not persistent anchors.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ProjectedSourceBoundary {
    pub revision: Revision,
    pub source_offset: usize,
    pub formatted_offset: usize,
    pub affinity: BoundaryAffinity,
    pub relation: SourceBoundaryRelation,
}

/// Why an exact source byte boundary cannot be represented by one legal
/// formatted text point.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SourceToTextError {
    WrongDocument {
        expected: DocumentId,
        actual: DocumentId,
    },
    WrongSourcePart {
        expected: SourcePartId,
        actual: SourcePartId,
    },
    WrongSnapshot {
        expected: Revision,
        actual: Revision,
    },
    SourceOffsetOutOfBounds {
        offset: usize,
        length: usize,
    },
    InteriorBom {
        source_range: Range<usize>,
    },
    InteriorOpaqueUnit {
        source_range: Range<usize>,
        formatted_range: Range<usize>,
    },
    InteriorMappedUnit {
        source_range: Range<usize>,
        formatted_range: Range<usize>,
    },
    InteriorHiddenSyntax {
        source_range: Range<usize>,
        upstream_formatted: Option<usize>,
        downstream_formatted: Option<usize>,
    },
    AmbiguousBoundary {
        source_offset: usize,
        candidates: Vec<usize>,
    },
    UnmappedBoundary {
        source_offset: usize,
    },
    NotFormattedGraphemeBoundary {
        source_offset: usize,
        formatted_offset: usize,
    },
    FormattedText(FormattedTextError),
}

impl fmt::Display for SourceToTextError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::WrongDocument { expected, actual } => write!(
                formatter,
                "source point belongs to document {}, expected {}",
                actual.0, expected.0
            ),
            Self::WrongSourcePart { expected, actual } => write!(
                formatter,
                "source point belongs to part {}, expected {}",
                actual.0, expected.0
            ),
            Self::WrongSnapshot { expected, actual } => write!(
                formatter,
                "source point belongs to revision {}; projection revision is {}",
                actual.0, expected.0
            ),
            Self::SourceOffsetOutOfBounds { offset, length } => write!(
                formatter,
                "source byte boundary {offset} exceeds source length {length}"
            ),
            Self::InteriorBom { source_range } => write!(
                formatter,
                "source byte boundary is inside BOM bytes {}..{}",
                source_range.start, source_range.end
            ),
            Self::InteriorOpaqueUnit {
                source_range,
                formatted_range,
            } => write!(
                formatter,
                "source byte boundary is inside opaque bytes {}..{} projected at {}..{}",
                source_range.start,
                source_range.end,
                formatted_range.start,
                formatted_range.end
            ),
            Self::InteriorMappedUnit {
                source_range,
                formatted_range,
            } => write!(
                formatter,
                "source byte boundary is inside indivisible mapped unit {}..{} projected at {}..{}",
                source_range.start,
                source_range.end,
                formatted_range.start,
                formatted_range.end
            ),
            Self::InteriorHiddenSyntax {
                source_range,
                ..
            } => write!(
                formatter,
                "source byte boundary is inside hidden syntax {}..{}",
                source_range.start, source_range.end
            ),
            Self::AmbiguousBoundary {
                source_offset,
                candidates,
            } => write!(
                formatter,
                "source byte boundary {source_offset} maps to multiple formatted boundaries {candidates:?}"
            ),
            Self::UnmappedBoundary { source_offset } => write!(
                formatter,
                "source byte boundary {source_offset} has no formatted provenance"
            ),
            Self::NotFormattedGraphemeBoundary {
                source_offset,
                formatted_offset,
            } => write!(
                formatter,
                "source byte boundary {source_offset} maps inside a formatted grapheme at {formatted_offset}"
            ),
            Self::FormattedText(error) => error.fmt(formatter),
        }
    }
}

impl std::error::Error for SourceToTextError {}

impl From<FormattedTextError> for SourceToTextError {
    fn from(value: FormattedTextError) -> Self {
        Self::FormattedText(value)
    }
}

impl FormattedDocument {
    /// Capture a persistent anchor backed by stable projected identities and,
    /// where the adapter exposes one, exact source provenance.
    pub fn capture_text_anchor(
        &self,
        document: DocumentId,
        point: TextPoint,
        association: Association,
        affinity: BoundaryAffinity,
        deletion_recovery: DeletionRecovery,
    ) -> Result<TextAnchor, PositionError> {
        if point.document() != document {
            return Err(PositionError::WrongDocument {
                expected: document,
                actual: point.document(),
            });
        }
        if point.revision() != self.revision {
            return Err(PositionError::WrongSnapshot {
                expected: self.revision,
                actual: point.revision(),
            });
        }
        let offset = point.offset();
        if offset > self.text.byte_len() {
            return Err(PositionError::InvalidBoundary {
                domain: PositionDomain::FormattedText,
                offset,
                length: self.text.byte_len(),
            });
        }
        if !self.is_logical_grapheme_boundary(offset).unwrap_or(false) {
            return Err(PositionError::InvalidUnicodeBoundary { offset });
        }
        let leaf = |side| {
            self.text.locate_byte(offset, side).map(|location| {
                location.map(|location| {
                    ProjectedLeafBoundary::new(
                        location.id,
                        location.revision,
                        location.buffer_id,
                        location.buffer_byte,
                        side,
                    )
                })
            })
        };
        let preceding_leaf = leaf(LeafBoundarySide::Preceding)
            .map_err(|_| PositionError::InvalidUnicodeBoundary { offset })?;
        let following_leaf = leaf(LeafBoundarySide::Following)
            .map_err(|_| PositionError::InvalidUnicodeBoundary { offset })?;
        let block = self.block_anchor_at(offset, affinity);
        let (preceding_text, following_text) = self.anchor_context_fingerprints(offset);
        let provenance = self
            .source_boundary(
                offset,
                match affinity {
                    BoundaryAffinity::Upstream => Side::Upstream,
                    BoundaryAffinity::Downstream => Side::Downstream,
                },
            )
            .map(|source_offset| {
                SourceAnchorProvenance::new(
                    SourcePartId::PRIMARY,
                    self.revision,
                    source_offset,
                    preceding_text,
                    following_text,
                )
            });
        Ok(
            TextAnchor::new(point, association, affinity, deletion_recovery).with_backing(
                ProjectedAnchorBacking {
                    preceding_leaf,
                    following_leaf,
                    block,
                    provenance,
                },
            ),
        )
    }

    /// Resolve a persistent anchor against this exact projection without ever
    /// interpreting its stale compatibility ordinal as current.
    pub fn resolve_text_anchor(
        &self,
        document: DocumentId,
        anchor: TextAnchor,
    ) -> Result<MappingOutcome<TextPoint>, PositionError> {
        if anchor.document() != document {
            return Err(PositionError::WrongDocument {
                expected: document,
                actual: anchor.document(),
            });
        }
        if anchor.revision() == self.revision
            && anchor.offset() <= self.text.byte_len()
            && self
                .is_logical_grapheme_boundary(anchor.offset())
                .unwrap_or(false)
        {
            return Ok(MappingOutcome::Exact(TextPoint {
                document,
                revision: self.revision,
                offset: anchor.offset(),
            }));
        }
        // Empty paragraphs have no owned content leaf. Their neighboring
        // separator allocations can follow other rows in a permutation, while
        // the retained paragraph identity names the empty owner itself.
        if let Some(identity) = anchor
            .projected_block_boundary()
            .filter(|block| block.block_len() == 0)
        {
            if let Some(offset) = self.resolve_block_boundary(identity) {
                return Ok(MappingOutcome::Moved(TextPoint {
                    document,
                    revision: self.revision,
                    offset,
                }));
            }
        }
        if let Some((preceding, following)) = anchor.projected_leaf_boundaries() {
            let preceding = preceding.and_then(|identity| self.resolve_leaf_boundary(identity));
            let following = following.and_then(|identity| self.resolve_leaf_boundary(identity));
            let resolved = match (preceding, following, anchor.association()) {
                (Some(left), Some(right), _) if left == right => Some(left),
                (Some(left), Some(_), Association::BeforeInsertion) => Some(left),
                (Some(_), Some(right), Association::AfterInsertion) => Some(right),
                (Some(only), None, _) | (None, Some(only), _) => Some(only),
                (None, None, _) => None,
            };
            if let Some(offset) = resolved
                .filter(|offset| self.is_logical_grapheme_boundary(*offset).unwrap_or(false))
            {
                let point = TextPoint {
                    document,
                    revision: self.revision,
                    offset,
                };
                return Ok(
                    if anchor.revision() == self.revision && anchor.offset() == offset {
                        MappingOutcome::Exact(point)
                    } else {
                        MappingOutcome::Moved(point)
                    },
                );
            }
        }

        if let Some(identity) = anchor.projected_block_boundary() {
            if let Some(offset) = self.resolve_block_boundary(identity) {
                let point = TextPoint {
                    document,
                    revision: self.revision,
                    offset,
                };
                return Ok(
                    if anchor.revision() == self.revision && anchor.offset() == offset {
                        MappingOutcome::Exact(point)
                    } else {
                        MappingOutcome::Moved(point)
                    },
                );
            }
        }

        if let Some(provenance) = anchor
            .source_provenance()
            .filter(|provenance| provenance.part() == SourcePartId::PRIMARY)
        {
            match self.map_source_boundary(self.revision, provenance.offset(), anchor.affinity()) {
                Ok(mapped) => {
                    if self.anchor_context_fingerprints(mapped.formatted_offset)
                        == (
                            provenance.preceding_text_fingerprint(),
                            provenance.following_text_fingerprint(),
                        )
                    {
                        return Ok(MappingOutcome::RecoveredFromProvenance(TextPoint {
                            document,
                            revision: self.revision,
                            offset: mapped.formatted_offset,
                        }));
                    }
                }
                Err(SourceToTextError::AmbiguousBoundary { candidates, .. }) => {
                    return Ok(MappingOutcome::Ambiguous(
                        candidates
                            .into_iter()
                            .map(|offset| TextPoint {
                                document,
                                revision: self.revision,
                                offset,
                            })
                            .collect(),
                    ));
                }
                Err(_) => {}
            }
        }

        Ok(MappingOutcome::Unresolvable(
            UnresolvableAnchor::MissingProvenance,
        ))
    }

    fn resolve_leaf_boundary(&self, identity: ProjectedLeafBoundary) -> Option<usize> {
        self.text.resolve_stable_boundary(
            identity.leaf(),
            identity.leaf_revision(),
            identity.buffer(),
            identity.buffer_byte(),
            identity.side(),
        )
    }

    pub(super) fn block_anchor_at(
        &self,
        offset: usize,
        affinity: BoundaryAffinity,
    ) -> Option<ProjectedBlockBoundary> {
        let touching = self.blocks.query_touching(&(offset..offset));
        let selected = match affinity {
            BoundaryAffinity::Upstream => touching
                .iter()
                .rev()
                .find(|block| block.range.start < offset || block.range.end == offset)
                .or_else(|| touching.first()),
            BoundaryAffinity::Downstream => touching
                .iter()
                .find(|block| block.range.start == offset || offset < block.range.end)
                .or_else(|| touching.last()),
        }?;
        Some(ProjectedBlockBoundary::new(
            selected.id,
            offset.checked_sub(selected.range.start)?,
            selected.range.len(),
            self.block_fingerprint(selected.id, selected.range.clone())?,
        ))
    }

    pub(super) fn resolve_block_boundary(&self, identity: ProjectedBlockBoundary) -> Option<usize> {
        let block = self
            .blocks
            .items()
            .find(|block| block.id != 0 && block.id == identity.block())?;
        if block.range.len() != identity.block_len() || identity.local_byte() > block.range.len() {
            return None;
        }
        if self.block_fingerprint(block.id, block.range.clone())? != identity.content_fingerprint()
        {
            return None;
        }
        let offset = block.range.start.checked_add(identity.local_byte())?;
        self.is_logical_grapheme_boundary(offset)
            .ok()
            .filter(|boundary| *boundary)
            .map(|_| offset)
    }

    /// A block's content fingerprint. Capturing an anchor fingerprints its
    /// block, so a large block (an enormous line) is hashed once per text
    /// snapshot rather than for every cursor, mark and viewport anchor.
    fn block_fingerprint(&self, id: u64, range: Range<usize>) -> Option<u64> {
        const CACHED_BLOCK_BYTES: usize = 4096;
        if range.end > self.text.byte_len() || range.start > range.end {
            return None;
        }
        if range.len() < CACHED_BLOCK_BYTES {
            return Some(stable_tree_fingerprint(&self.text, range));
        }
        let identity = self.text.snapshot_identity();
        if let Some(fingerprint) = self.block_fingerprints.get(&identity, id, &range) {
            return Some(fingerprint);
        }
        let fingerprint = stable_tree_fingerprint(&self.text, range.clone());
        self.block_fingerprints
            .insert(identity, id, range, fingerprint);
        Some(fingerprint)
    }

    fn anchor_context_fingerprints(&self, offset: usize) -> (Option<u64>, Option<u64>) {
        let preceding = self
            .previous_logical_grapheme_boundary(offset)
            .ok()
            .flatten()
            .and_then(|start| self.text.slice(start..offset).ok())
            .map(|text| stable_text_fingerprint(&text));
        let following = self
            .next_logical_grapheme_boundary(offset)
            .ok()
            .flatten()
            .and_then(|end| self.text.slice(offset..end).ok())
            .map(|text| stable_text_fingerprint(&text));
        (preceding, following)
    }

    /// Physical byte length of the single-part source snapshot represented by
    /// this projection. This includes a BOM and hidden format syntax.
    pub fn source_byte_len(&self) -> usize {
        self.source_content_end
    }

    /// Map one exact physical source-byte boundary into this formatted
    /// projection.
    ///
    /// Interior bytes of an encoding unit, CRLF token, opaque malformed unit,
    /// BOM, or hidden format delimiter are rejected rather than rounded. At a
    /// boundary with distinct preceding and following projections, `affinity`
    /// explicitly selects the corresponding side.
    pub fn map_source_boundary(
        &self,
        source_revision: Revision,
        source_offset: usize,
        affinity: BoundaryAffinity,
    ) -> Result<ProjectedSourceBoundary, SourceToTextError> {
        if source_revision != self.revision {
            return Err(SourceToTextError::WrongSnapshot {
                expected: self.revision,
                actual: source_revision,
            });
        }
        if source_offset > self.source_content_end {
            return Err(SourceToTextError::SourceOffsetOutOfBounds {
                offset: source_offset,
                length: self.source_content_end,
            });
        }

        let relation = if self.source_content_end == 0 {
            SourceBoundaryRelation::EmptyDocument
        } else if source_offset == 0 {
            SourceBoundaryRelation::DocumentStart
        } else if source_offset == self.source_content_end {
            SourceBoundaryRelation::DocumentEnd
        } else {
            SourceBoundaryRelation::Exact
        };
        if source_offset == 0 {
            return self.checked_source_mapping(source_offset, 0, affinity, relation);
        }
        if source_offset == self.source_content_end {
            return self.checked_source_mapping(
                source_offset,
                self.text.byte_len(),
                affinity,
                relation,
            );
        }
        if source_offset < self.source_content_start {
            return Err(SourceToTextError::InteriorBom {
                source_range: 0..self.source_content_start,
            });
        }

        if self.literal_encoding.is_some() {
            let span = self
                .literal_span_for_source(source_offset)
                .ok_or(SourceToTextError::UnmappedBoundary { source_offset })?;
            if let Some(formatted) = self.literal_text_in_span(&span, source_offset) {
                return self.checked_source_mapping(source_offset, formatted, affinity, relation);
            }
            let span = self.literal_source_unit(&span, source_offset);
            let opaque = self.has_decoding_diagnostic_overlapping(&span.formatted);
            return Err(if opaque {
                SourceToTextError::InteriorOpaqueUnit {
                    source_range: span.source,
                    formatted_range: span.formatted,
                }
            } else {
                SourceToTextError::InteriorMappedUnit {
                    source_range: span.source,
                    formatted_range: span.formatted,
                }
            });
        }

        // The source-ordered boundary index holds every contributor edge, so
        // an exact boundary is found without scanning the document's provenance.
        let mut upstream = Vec::new();
        let mut downstream = Vec::new();
        for boundary in self
            .provenance
            .boundaries_touching(&(source_offset..source_offset), &self.text)
        {
            if boundary.source.start != source_offset {
                continue;
            }
            match boundary.side {
                Side::Upstream => upstream.push(boundary.formatted),
                Side::Downstream => downstream.push(boundary.formatted),
            }
        }
        upstream.sort_unstable();
        upstream.dedup();
        downstream.sort_unstable();
        downstream.dedup();
        let (preferred, fallback) = match affinity {
            BoundaryAffinity::Upstream => (&upstream, &downstream),
            BoundaryAffinity::Downstream => (&downstream, &upstream),
        };
        // The opposite side is a fallback only when this affinity has no
        // contributor. Its ambiguity cannot invalidate a unique requested
        // side, and an ambiguous requested side must still be rejected.
        let selected = match unique_candidate(source_offset, preferred)? {
            Some(offset) => Some(offset),
            None => unique_candidate(source_offset, fallback)?,
        };
        if let Some(formatted_offset) = selected {
            return self.checked_source_mapping(
                source_offset,
                formatted_offset,
                affinity,
                relation,
            );
        }

        // Exact child boundaries remain editable inside a larger source owner
        // when a format parser has reordered its visible children. Only a
        // point with no exact contributor boundary is an interior source unit.
        if let Some(span) = self.provenance.containing_source(source_offset, &self.text) {
            let opaque = self
                .decoding_diagnostics
                .query_touching(&span.formatted)
                .iter()
                .any(|diagnostic| {
                    diagnostic.source_range.start <= source_offset
                        && source_offset < diagnostic.source_range.end
                });
            return Err(if opaque {
                SourceToTextError::InteriorOpaqueUnit {
                    source_range: span.source.clone(),
                    formatted_range: span.formatted.clone(),
                }
            } else {
                SourceToTextError::InteriorMappedUnit {
                    source_range: span.source.clone(),
                    formatted_range: span.formatted.clone(),
                }
            });
        }

        if let Some((source_range, upstream_formatted, downstream_formatted)) =
            self.hidden_gap(source_offset)
        {
            if source_offset == source_range.start || source_offset == source_range.end {
                let formatted_offset = match affinity {
                    BoundaryAffinity::Upstream => upstream_formatted.or(downstream_formatted),
                    BoundaryAffinity::Downstream => downstream_formatted.or(upstream_formatted),
                };
                if let Some(formatted_offset) = formatted_offset {
                    return self.checked_source_mapping(
                        source_offset,
                        formatted_offset,
                        affinity,
                        relation,
                    );
                }
            }
            return Err(SourceToTextError::InteriorHiddenSyntax {
                source_range,
                upstream_formatted,
                downstream_formatted,
            });
        }

        Err(SourceToTextError::UnmappedBoundary { source_offset })
    }

    fn checked_source_mapping(
        &self,
        source_offset: usize,
        formatted_offset: usize,
        affinity: BoundaryAffinity,
        relation: SourceBoundaryRelation,
    ) -> Result<ProjectedSourceBoundary, SourceToTextError> {
        if !self.is_logical_grapheme_boundary(formatted_offset)? {
            return Err(SourceToTextError::NotFormattedGraphemeBoundary {
                source_offset,
                formatted_offset,
            });
        }
        Ok(ProjectedSourceBoundary {
            revision: self.revision,
            source_offset,
            formatted_offset,
            affinity,
            relation,
        })
    }

    /// Recover an inline token's visible boundary only when the entire
    /// spelling lies in the gap between contributors at one text point.
    pub(in crate::document) fn hidden_inline_position(
        &self,
        token: &Range<usize>,
    ) -> Option<usize> {
        if token.is_empty()
            || self
                .provenance
                .containing_source(token.start, &self.text)
                .is_some()
        {
            return None;
        }
        // Query inside the spelling so a zero-width caret seed at its
        // opening boundary does not count as the following contributor.
        let (before, after) = self.provenance.uncovered_neighbors(token.start + 1);
        let (left, upstream) = before.unwrap_or((self.source_content_start, 0));
        let (right, downstream) = after.unwrap_or((self.source_content_end, self.text.byte_len()));
        (left <= token.start && token.end <= right && upstream == downstream).then_some(upstream)
    }

    /// The uncovered source range containing an offset that no contributor
    /// contains, with the formatted edges of its neighbors.
    pub(super) fn hidden_gap(
        &self,
        source_offset: usize,
    ) -> Option<(Range<usize>, Option<usize>, Option<usize>)> {
        if self.source_ordered {
            let (preceding, following) = self.provenance.uncovered_neighbors(source_offset);
            let start = preceding.map_or(self.source_content_start, |(source, _)| source);
            let end = following.map_or(self.source_content_end, |(source, _)| source);
            return (start < end && start <= source_offset && source_offset <= end).then(|| {
                (
                    start..end,
                    preceding.map(|(_, formatted)| formatted),
                    following.map(|(_, formatted)| formatted),
                )
            });
        }
        // Reordered contributors: follow the formatted-order source frontier.
        let mut source_start = self.source_content_start;
        let mut upstream = None;
        // A divisible run is gap-free, so its hull has the same edges.
        for span in self.provenance.stored() {
            if source_start < span.source.start
                && source_start <= source_offset
                && source_offset <= span.source.start
            {
                return Some((
                    source_start..span.source.start,
                    upstream,
                    Some(span.formatted.start),
                ));
            }
            if span.source.end > source_start {
                source_start = span.source.end;
                upstream = Some(span.formatted.end);
            }
        }
        (source_start < self.source_content_end
            && source_start <= source_offset
            && source_offset <= self.source_content_end)
            .then_some((source_start..self.source_content_end, upstream, None))
    }

    /// Attach parser-owned scopes before publishing stable paragraph identities.
    /// Source positions select membership only during projection; retained paths
    /// contain identities and declarations, never mutable document offsets.
    pub(in crate::document) fn install_source_containers(
        &mut self,
        mut scopes: Vec<super::super::containers::SourceContainer>,
    ) {
        if scopes.is_empty() {
            return;
        }
        scopes.sort_by(|a, b| {
            a.range
                .start
                .cmp(&b.range.start)
                .then_with(|| b.range.end.cmp(&a.range.end))
        });
        let owners: Vec<_> = scopes
            .iter()
            .map(|scope| {
                let defined = |style: &StyleId| {
                    self.style_sheet.block_style(style).is_some()
                        && !self.style_sheet.configuration_deleted(style, true)
                };
                // A missing alert style still presents as an ordinary quote.
                let style = [
                    Some(scope.style.clone()),
                    scope.alert.map(|_| scope.kind.default_style()),
                ]
                .into_iter()
                .flatten()
                .find(defined)
                .unwrap_or_else(|| self.style_sheet.base_paragraph.clone());
                Arc::new(super::super::ContainerAttributes {
                    id: super::super::containers::provisional_identity(),
                    kind: scope.kind,
                    style,
                    direct_formatting: scope.direct_formatting.clone(),
                    alert: scope.alert,
                })
            })
            .collect();
        let mut blocks = self.blocks.to_vec();
        let mut active: Vec<usize> = Vec::new();
        let mut next = 0;
        for block in &mut blocks {
            let at = self
                .provenance_touching(&(block.range.start..block.range.start))
                .into_iter()
                .find(|span| {
                    span.formatted.start <= block.range.start
                        && (block.range.start < span.formatted.end || span.formatted.is_empty())
                })
                .map(|span| span.source.start)
                .or_else(|| self.source_insertion_point(block.range.start, true));
            let Some(at) = at else {
                continue;
            };
            // Source-visible paragraphs include their outer marker bytes. A
            // nested owner's opener may occur after that first source point;
            // its scope still owns this same paragraph's visible body.
            let source_end = self
                .source_insertion_point(block.range.end, false)
                .unwrap_or(at)
                .max(at);
            let owns = |index: usize| {
                let scope = &scopes[index];
                at < scope.range.end
                    || block.range.is_empty()
                        && at == scope.range.end
                        && (scope.owns_empty_end
                            || match scope.kind {
                                super::super::ContainerKind::Quote => block.quote_depth > 0,
                                super::super::ContainerKind::CodeBlock => {
                                    block.style.is_code_block()
                                }
                                super::super::ContainerKind::List { .. }
                                | super::super::ContainerKind::ListItem => {
                                    matches!(block.kind, BlockKind::ListItem { .. })
                                }
                            })
            };
            active.retain(|index| owns(*index));
            while next < scopes.len() && scopes[next].range.start <= source_end {
                if owns(next) {
                    active.push(next);
                }
                next += 1;
            }
            if active.is_empty() {
                continue;
            }
            let path = active
                .iter()
                .map(|index| super::super::ContainerMembership {
                    container: owners[*index].clone(),
                    starts_here: false,
                    ends_here: false,
                })
                .chain(block.containers.iter().cloned())
                .collect::<Vec<_>>();
            block.containers = path.into();
            block.quote_depth = block
                .containers
                .iter()
                .filter(|member| member.container.kind == super::super::ContainerKind::Quote)
                .count();
        }
        super::super::containers::mark_edges(&mut blocks);
        self.blocks = OrderedRangeStore::new(blocks);
    }

    /// Every contributor in formatted order. This materializes the whole
    /// list; prefer region queries.
    pub fn provenance(&self) -> Vec<ProvenanceSpan> {
        self.provenance.spans(&self.text).collect()
    }

    pub(crate) fn provenance_for_region(&self, range: &Range<usize>) -> Vec<ProvenanceSpan> {
        self.provenance
            .query_overlapping(range, &self.text)
            .into_iter()
            .map(|span| self.clip_literal_span(span, range))
            .collect()
    }

    pub(crate) fn provenance_touching(&self, range: &Range<usize>) -> Vec<ProvenanceSpan> {
        self.provenance
            .query_touching(range, &self.text)
            .into_iter()
            .map(|span| self.clip_literal_span(span, range))
            .collect()
    }

    pub(super) fn clip_literal_span(
        &self,
        span: ProvenanceSpan,
        range: &Range<usize>,
    ) -> ProvenanceSpan {
        if self.literal_encoding.is_none() {
            return span;
        }
        let start = span.formatted.start.max(range.start);
        let end = span.formatted.end.min(range.end);
        if let Some((source_start, source_end)) = self
            .literal_source_in_span(&span, start)
            .zip(self.literal_source_in_span(&span, end))
        {
            ProvenanceSpan {
                formatted: start..end,
                source: source_start..source_end,
            }
        } else {
            span
        }
    }

    /// A literal span's first UTF-16 offset and source bytes per UTF-16 code
    /// unit, when its encoded length agrees with its source range. Latin-1
    /// scalars are one byte and UTF-16 code units two, so boundaries map
    /// through the text tree's UTF-16 aggregates in logarithmic time instead
    /// of re-encoding the span for every query. UTF-8 maps bytes directly.
    fn literal_units(&self, span: &ProvenanceSpan) -> Option<(usize, usize)> {
        let width = match self.literal_encoding? {
            super::super::Encoding::Utf8 => return None,
            super::super::Encoding::Latin1 => 1,
            super::super::Encoding::Utf16Le | super::super::Encoding::Utf16Be => 2,
        };
        let first = self.text.utf16_offset_for_byte(span.formatted.start).ok()?;
        let last = self.text.utf16_offset_for_byte(span.formatted.end).ok()?;
        ((last - first).checked_mul(width)? == span.source.len()).then_some((first, width))
    }

    fn literal_source_in_span(&self, span: &ProvenanceSpan, at: usize) -> Option<usize> {
        if at == span.formatted.start {
            return Some(span.source.start);
        }
        if at == span.formatted.end {
            return Some(span.source.end);
        }
        if self.literal_encoding? == super::super::Encoding::Utf8 {
            // A UTF-8 span whose lengths differ holds undecodable bytes.
            return (span.formatted.len() == span.source.len()
                && span.formatted.contains(&at)
                && self.text.is_char_boundary(at).ok()?)
            .then_some(span.source.start + at - span.formatted.start);
        }
        if !span.formatted.contains(&at) {
            return None;
        }
        let (first, width) = self.literal_units(span)?;
        let units = self.text.utf16_offset_for_byte(at).ok()?;
        Some(span.source.start + (units - first) * width)
    }

    fn literal_text_in_span(&self, span: &ProvenanceSpan, source: usize) -> Option<usize> {
        if source == span.source.start {
            return Some(span.formatted.start);
        }
        if source == span.source.end {
            return Some(span.formatted.end);
        }
        if self.literal_encoding? == super::super::Encoding::Utf8 {
            if span.formatted.len() != span.source.len() {
                return None;
            }
            let at = span
                .formatted
                .start
                .checked_add(source.checked_sub(span.source.start)?)?;
            return (source < span.source.end && self.text.is_char_boundary(at).ok()?)
                .then_some(at);
        }
        if !span.source.contains(&source) {
            return None;
        }
        let (first, width) = self.literal_units(span)?;
        let offset = source - span.source.start;
        // An offset inside a code unit, or between a surrogate pair's units,
        // is not a scalar boundary.
        if !offset.is_multiple_of(width) {
            return None;
        }
        self.text.byte_offset_for_utf16(first + offset / width).ok()
    }

    fn literal_span_for_source(&self, source: usize) -> Option<ProvenanceSpan> {
        self.literal_encoding?;
        // Literal contributors are stored whole, so boundary items are points.
        let index = self.provenance.boundary_partition_start(source);
        let boundary = self
            .provenance
            .boundary_get(index)
            .filter(|at| at.source.start == source)
            .or_else(|| {
                index
                    .checked_sub(1)
                    .and_then(|at| self.provenance.boundary_get(at))
            })?;
        let at = boundary.formatted.start;
        self.provenance
            .query_touching(&(at..at), &self.text)
            .into_iter()
            .find(|span| span.source.start <= source && source <= span.source.end)
    }

    fn literal_source_unit(&self, span: &ProvenanceSpan, source: usize) -> ProvenanceSpan {
        let Some(encoding) = self.literal_encoding else {
            return span.clone();
        };
        let Ok(text) = self.text.slice(span.formatted.clone()) else {
            return span.clone();
        };
        if encoding.encoded_text_len(&text) != span.source.len() {
            return span.clone();
        }
        let mut at = span.source.start;
        for (offset, ch) in text.char_indices() {
            let end = at + encoding.scalar_source_width(ch);
            if at < source && source < end {
                return ProvenanceSpan {
                    formatted: span.formatted.start + offset
                        ..span.formatted.start + offset + ch.len_utf8(),
                    source: at..end,
                };
            }
            at = end;
        }
        span.clone()
    }

    /// Expand a literal edit to existing bounded mapping-run boundaries. This
    /// projection window is independent of user grapheme selection boundaries.
    pub(crate) fn literal_projection_extent(
        &self,
        range: &Range<usize>,
    ) -> Option<(Range<usize>, Range<usize>)> {
        self.literal_encoding?;
        if range.start > range.end || range.end > self.text.byte_len() {
            return None;
        }
        if self.text.byte_len() == 0 {
            return Some((0..0, self.source_content_start..self.source_content_start));
        }
        let first = self
            .provenance
            .query_touching(&(range.start..range.start), &self.text)
            .into_iter()
            .next()?;
        let last = self
            .provenance
            .query_touching(&(range.end..range.end), &self.text)
            .into_iter()
            .last()?;
        Some((
            first.formatted.start..last.formatted.end,
            first.source.start..last.source.end,
        ))
    }

    /// Regional batches are applied from right to left. Assign their fresh
    /// paragraph identities in final document order, just as one projection
    /// does, while visiting only blocks touched by the inserted regions.
    pub(crate) fn order_new_literal_block_ids(
        &mut self,
        previous_length: usize,
        edits: &[TextEdit],
        first_id: u64,
    ) -> Result<(), BlockIdentityError> {
        if self.literal_encoding.is_none() || self.blocks.len() != self.hard_lines.len() {
            return Err(BlockIdentityError::InvalidProjection);
        }
        let mappings = build_edit_mappings(previous_length, self.text.byte_len(), edits)?;
        let mut fresh = std::collections::BTreeMap::new();
        for mapping in mappings {
            for block in self.blocks.query_touching(&mapping.new) {
                if block.id >= first_id {
                    let index = self
                        .blocks
                        .index_touching_point(block.range.start)
                        .ok_or(BlockIdentityError::InvalidProjection)?;
                    fresh.insert(index, block);
                }
            }
        }
        let mut stats = RangeSpliceStats::default();
        for (ordinal, (index, mut block)) in fresh.into_iter().enumerate() {
            let id = first_id
                .checked_add(ordinal as u64)
                .ok_or(BlockIdentityError::Exhausted)?;
            if block.id == id {
                continue;
            }
            let mut line = self
                .hard_lines
                .get(index)
                .ok_or(BlockIdentityError::InvalidProjection)?;
            if line.id != block.id || line.range != block.range {
                return Err(BlockIdentityError::InvalidProjection);
            }
            block.id = id;
            line.id = id;
            self.blocks = self
                .blocks
                .splice(index..index + 1, vec![block], 0, 0, &mut stats)
                .ok_or(BlockIdentityError::InvalidProjection)?;
            self.hard_lines = self
                .hard_lines
                .splice(index..index + 1, vec![line], 0, 0, &mut stats)
                .ok_or(BlockIdentityError::InvalidProjection)?;
        }
        Ok(())
    }

    /// Source-contained contributors, including content reordered by a format
    /// parser. The source boundary index keeps this query local to the owner.
    pub(crate) fn provenance_contained_in_source(
        &self,
        range: &Range<usize>,
    ) -> Vec<ProvenanceSpan> {
        let mut result = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        for boundary in self.provenance.boundaries_touching(range, &self.text) {
            for span in self.provenance_touching(&(boundary.formatted..boundary.formatted)) {
                if !span.formatted.is_empty()
                    && !span.source.is_empty()
                    && range.start <= span.source.start
                    && span.source.end <= range.end
                    && seen.insert((
                        span.formatted.start,
                        span.formatted.end,
                        span.source.start,
                        span.source.end,
                    ))
                {
                    result.push(span);
                }
            }
        }
        result
    }

    /// Presentation recovery at the nearest real source boundary, in
    /// O(log n + k) for the boundaries sharing that exact source position.
    pub(crate) fn nearest_text_boundary_for_source(
        &self,
        source: usize,
        downstream: bool,
    ) -> Option<usize> {
        if self.literal_encoding.is_some() {
            if let Some(span) = self.literal_span_for_source(source) {
                if let Some(point) = self.literal_text_in_span(&span, source) {
                    return Some(point);
                }
                // Presentation-only recovery from an interior encoding unit.
                let text = self.text.slice(span.formatted.clone()).ok()?;
                let encoding = self.literal_encoding?;
                if encoding.encoded_text_len(&text) == span.source.len() {
                    let mut at = span.source.start;
                    for (offset, ch) in text.char_indices() {
                        let end = at + encoding.scalar_source_width(ch);
                        if source < end {
                            return Some(
                                span.formatted.start
                                    + offset
                                    + if downstream { ch.len_utf8() } else { 0 },
                            );
                        }
                        at = end;
                    }
                }
                return Some(if downstream {
                    span.formatted.end
                } else {
                    span.formatted.start
                });
            }
        }
        let following = self.provenance.following_boundary(source, &self.text);
        if following == Some(source) {
            let exact = self
                .provenance
                .boundaries_touching(&(source..source), &self.text);
            let side = if downstream {
                Side::Downstream
            } else {
                Side::Upstream
            };
            return exact
                .iter()
                .filter(|boundary| boundary.side == side)
                .min_by_key(|boundary| boundary.formatted)
                .or_else(|| exact.iter().min_by_key(|boundary| boundary.formatted))
                .map(|boundary| boundary.formatted);
        }
        let preceding = self.provenance.preceding_boundary(source, &self.text);
        let at = if downstream {
            following.or(preceding)
        } else {
            preceding.or(following)
        }?;
        let adjacent = self.provenance.boundaries_touching(&(at..at), &self.text);
        if at < source {
            adjacent.iter().map(|boundary| boundary.formatted).max()
        } else {
            adjacent.iter().map(|boundary| boundary.formatted).min()
        }
    }

    #[cfg(test)]
    pub(crate) fn source_boundary_query_work(&self, source: usize) -> (usize, usize) {
        self.provenance
            .boundary_query_work(&(source.saturating_sub(1)..source.saturating_add(1)))
    }

    pub(crate) fn has_monotonic_grapheme_provenance(&self) -> bool {
        // Scalars inside a divisible run are monotonic and gap-free, so the
        // stored contributors decide this exactly.
        let mut previous: Option<ProvenanceRun> = None;
        self.provenance.stored().all(|span| {
            let ordered = (!span.source.is_empty() || span.formatted.is_empty())
                && previous.as_ref().is_none_or(|before| {
                    before.source.end <= span.source.start
                        && before.formatted.end <= span.formatted.start
                });
            previous = Some(span);
            ordered
        })
    }

    /// Bounded lookup bands for explicitly relocated source intervals. These
    /// bands only locate contributors; their exact source mapping decides
    /// whether their identity can be retained. Whole graphemes at an edge may
    /// therefore be inspected without expanding the declared source edit.
    pub(crate) fn source_grapheme_lookup_ranges(
        &self,
        source_ranges: impl IntoIterator<Item = Range<usize>>,
    ) -> Result<Vec<Range<usize>>, FormattedTextError> {
        let mut ranges = Vec::new();
        for source in source_ranges {
            if source.is_empty() {
                continue;
            }
            // A parser may reorder visible children. Query every local source
            // contributor rather than assuming endpoint order describes all
            // of them; compact/partial runs still need the nearest-edge band.
            let contained = self.provenance_contained_in_source(&source);
            if contained.is_empty() {
                let Some(start) = self.nearest_text_boundary_for_source(source.start, true) else {
                    continue;
                };
                let Some(end) = self.nearest_text_boundary_for_source(source.end, false) else {
                    continue;
                };
                ranges.push(start.min(end)..start.max(end));
            } else {
                ranges.extend(contained.into_iter().map(|span| span.formatted));
            }
        }
        self.grapheme_lookup_ranges(ranges)
    }

    /// Merge local contributor inspection bands and include a whole logical
    /// grapheme at either edge. This does not widen a source edit or selection.
    pub(crate) fn grapheme_lookup_ranges(
        &self,
        ranges: impl IntoIterator<Item = Range<usize>>,
    ) -> Result<Vec<Range<usize>>, FormattedTextError> {
        let mut ranges: Vec<_> = ranges.into_iter().collect();
        for range in &mut ranges {
            if range.start > range.end || range.end > self.text.byte_len() {
                return Err(FormattedTextError::InvalidRange {
                    start: range.start,
                    end: range.end,
                    length: self.text.byte_len(),
                });
            }
            if !self.is_logical_grapheme_boundary(range.start)? {
                range.start = self
                    .previous_logical_grapheme_boundary(range.start)?
                    .unwrap_or(0);
            }
            if !self.is_logical_grapheme_boundary(range.end)? {
                range.end = self
                    .next_logical_grapheme_boundary(range.end)?
                    .unwrap_or(self.text.byte_len());
            }
        }
        ranges.retain(|range| !range.is_empty());
        ranges.sort_by_key(|range| (range.start, range.end));
        let mut merged: Vec<Range<usize>> = Vec::with_capacity(ranges.len());
        for range in ranges {
            if let Some(previous) = merged
                .last_mut()
                .filter(|previous| range.start <= previous.end)
            {
                previous.end = previous.end.max(range.end);
            } else {
                merged.push(range);
            }
        }
        Ok(merged)
    }

    /// Relocation counterpart of `source_range`, restricted to a whole logical
    /// grapheme band. It reads canonical rope slices and indexed provenance,
    /// without flattening the text or materializing unrelated provenance.
    pub(crate) fn source_grapheme_ranges_in(
        &self,
        range: &Range<usize>,
    ) -> Result<Vec<(usize, String, Option<Range<usize>>)>, FormattedTextError> {
        if range.start > range.end || range.end > self.text.byte_len() {
            return Err(FormattedTextError::InvalidRange {
                start: range.start,
                end: range.end,
                length: self.text.byte_len(),
            });
        }
        for at in [range.start, range.end] {
            if !self.is_logical_grapheme_boundary(at)? {
                return Err(FormattedTextError::NotGraphemeBoundary(at));
            }
        }
        let mut result = Vec::new();
        let mut at = range.start;
        while at < range.end {
            let end = self
                .next_logical_grapheme_boundary(at)?
                .ok_or(FormattedTextError::UnicodeBoundaryResolutionFailed)?;
            if end > range.end {
                return Err(FormattedTextError::NotGraphemeBoundary(range.end));
            }
            let item = self.text.slice(at..end)?;
            result.push((at, item, self.source_range(at..end)));
            at = end;
        }
        super::super::work_statistics::record(|stats| {
            stats.source_relocation_graphemes_visited += result.len()
        });
        Ok(result)
    }
}

impl ProjectionScan<'_> {
    /// Batch counterpart of `source_range` for a complete reprojection diff.
    /// Adjacent graphemes share an ordered provenance frontier, avoiding four
    /// independent interval-tree queries and temporary vectors per item.
    pub(in crate::document) fn source_grapheme_ranges(
        &self,
    ) -> impl Iterator<Item = (usize, &str, Option<Range<usize>>)> + '_ {
        let projection = self.projection;
        let text = self.text.as_ref();
        // Stream the contributors twice, for their starts and their ends,
        // rather than materializing one record per scalar.
        let mut previous_end = None;
        let ordered_ends = projection.provenance.spans(&projection.text).all(|span| {
            let ordered = previous_end.is_none_or(|end| end <= span.formatted.end);
            previous_end = Some(span.formatted.end);
            ordered
        });
        let has_spans = !projection.provenance.is_empty();
        let mut starts = projection.provenance.spans(&projection.text).peekable();
        let mut ends = projection.provenance.spans(&projection.text).peekable();
        let mut ended: Option<ProvenanceSpan> = None;
        let mut boundary = move |at: usize| {
            while starts.next_if(|span| span.formatted.start < at).is_some() {}
            while let Some(span) = ends.next_if(|span| span.formatted.end <= at) {
                ended = Some(span);
            }
            let following = starts
                .peek()
                .filter(|span| span.formatted.start == at)
                .map(|span| span.source.start);
            let preceding = ended
                .as_ref()
                .filter(|span| span.formatted.end == at)
                .map(|span| span.source.end);
            (following, preceding)
        };
        // Literal projections map each boundary through the first touching
        // contributor, independently of side. Keep the touching contributors
        // as an ordered window and reuse a grapheme's end for the next start,
        // rather than querying the interval tree twice per grapheme.
        let literal_streaming = projection.literal_encoding.is_some() && ordered_ends && has_spans;
        let mut upcoming = projection.provenance.spans(&projection.text).peekable();
        let mut window = std::collections::VecDeque::<ProvenanceSpan>::new();
        let mut last_boundary: Option<(usize, Option<usize>)> = None;
        let mut literal_boundary = move |at: usize| -> Option<usize> {
            if let Some((cached, value)) = last_boundary {
                if cached == at {
                    return value;
                }
            }
            while let Some(span) = upcoming.next_if(|span| span.formatted.start <= at) {
                window.push_back(span);
            }
            while window.front().is_some_and(|span| span.formatted.end < at) {
                window.pop_front();
            }
            let value = window
                .iter()
                .filter(|span| span.formatted.start <= at && at <= span.formatted.end)
                .find_map(|span| projection.literal_source_in_span(span, at));
            last_boundary = Some((at, value));
            value
        };
        let mut at = 0;
        // ASCII pairs cannot join across a grapheme boundary except CRLF.
        // Ask the Unicode segmenter at every non-ASCII adjacency, preserving
        // combining sequences, emoji ZWJ chains, and regional-indicator pairs.
        let graphemes = std::iter::from_fn(move || {
            if at == text.len() {
                return None;
            }
            let offset = at;
            let bytes = text.as_bytes();
            let length = if bytes[at].is_ascii() && bytes.get(at + 1).is_none_or(u8::is_ascii) {
                if bytes[at] == b'\r' && bytes.get(at + 1) == Some(&b'\n') {
                    2
                } else {
                    1
                }
            } else {
                text[at..].graphemes(true).next().unwrap().len()
            };
            at += length;
            Some((offset, &text[offset..at]))
        });
        graphemes.map(move |(offset, item)| {
            let source = if projection.literal_encoding.is_none() && ordered_ends && has_spans {
                let (following, preceding) = boundary(offset);
                let start = following
                    .or(preceding)
                    .or_else(|| (offset == 0).then_some(projection.source_content_start));
                let (following, preceding) = boundary(offset + item.len());
                let end = preceding.or(following).or_else(|| {
                    (offset + item.len() == text.len()).then_some(projection.source_content_end)
                });
                start
                    .zip(end)
                    .and_then(|(start, end)| (start <= end).then_some(start..end))
            } else if literal_streaming {
                let range = literal_boundary(offset)
                    .zip(literal_boundary(offset + item.len()))
                    .and_then(|(start, end)| (start <= end).then_some(start..end));
                debug_assert_eq!(range, projection.source_range(offset..offset + item.len()));
                range
            } else {
                projection.source_range(offset..offset + item.len())
            };
            (offset, item, source)
        })
    }
}

impl FormattedDocument {
    pub(crate) fn source_range(&self, range: Range<usize>) -> Option<Range<usize>> {
        if range.start > range.end || range.end > self.text.byte_len() {
            return None;
        }
        if range.is_empty() {
            if self.literal_encoding.is_some() {
                return self
                    .source_boundary(range.start, Side::Downstream)
                    .map(|at| at..at);
            }
            return super::super::source_edit::insertion_point(self, range.start, None)
                .map(|at| at..at);
        }
        let start = self.source_boundary(range.start, Side::Downstream)?;
        let end = self.source_boundary(range.end, Side::Upstream)?;
        (start <= end).then_some(start..end)
    }

    /// A paragraph body owns an insertion point even when it has no visible
    /// contributors. Use the same boundary as typing, rather than borrowing
    /// the next paragraph's text or hidden prefix.
    pub(crate) fn paragraph_source_extent(&self, block: &Block) -> Option<Range<usize>> {
        self.source_range(block.range.clone())
    }

    pub(crate) fn empty_paragraph_source_points(
        &self,
    ) -> impl Iterator<Item = Result<(usize, usize), super::super::DocumentError>> + '_ {
        self.blocks
            .items()
            .filter(|block| block.range.is_empty())
            .map(|block| {
                let source = self
                    .paragraph_source_extent(&block)
                    .ok_or(super::super::DocumentError::AmbiguousProjection)?;
                Ok((block.range.start, source.start))
            })
    }

    /// Return the ordered source ranges which contribute visible content to a
    /// non-empty formatted range contained by one hard line. Hidden syntax
    /// between those ranges is deliberately excluded.
    ///
    /// Markdown text replacement uses this relational view instead of the
    /// contiguous source hull returned by [`Self::source_range`]. Replacing
    /// that hull would consume inline delimiters at adjacent style boundaries
    /// (for example the `**_` between `**ab**_cd_`). Keeping the ranges
    /// discontiguous lets a transaction replace the first visible run, delete
    /// the remaining selected runs, and leave every delimiter byte untouched.
    ///
    /// The initial adapters produce monotonic, non-overlapping scalar
    /// provenance. A future transform with a genuinely relational or
    /// non-monotonic mapping gets `None` here and must provide its own typed
    /// reverse rule rather than being flattened into an unsafe patch.
    pub(crate) fn line_local_visible_source_runs(
        &self,
        range: Range<usize>,
    ) -> Option<Vec<VisibleSourceRun>> {
        if range.is_empty() || range.end > self.text.byte_len() {
            return None;
        }
        if self.hard_line_at_offset(range.start)? != self.hard_line_at_offset(range.end)? {
            return None;
        }

        super::super::source_edit::visible_runs(self, &range).ok()
    }

    /// Whether replacement text inserted at the downstream side of this
    /// range begins inside a Markdown code span. This is intentionally based
    /// on the first selected item (or following item for an insertion), not on
    /// whether one code span contains the entire replacement range.
    pub(crate) fn markdown_replacement_begins_in_code(&self, range: &Range<usize>) -> bool {
        let at = range.start;
        if self.blocks_for_region(range).iter().any(|block| {
            block.style.is_code_block() && block.range.start <= at && range.end <= block.range.end
        }) {
            return true;
        }
        self.styles.query_touching(&(at..at)).iter().any(|span| {
            span.range.start <= at
                && at < span.range.end
                && span.application == StyleApplication::Semantic(SemanticInlineStyle::Code)
        })
    }

    pub(crate) fn source_insertion_point(&self, at: usize, downstream: bool) -> Option<usize> {
        self.source_boundary(
            at,
            if downstream {
                Side::Downstream
            } else {
                Side::Upstream
            },
        )
    }

    /// The primary source boundary of formatted offset `at`, preferring the
    /// following content.
    pub(crate) fn source_boundary_downstream(&self, at: usize) -> Option<usize> {
        self.source_boundary(at, Side::Downstream)
    }

    fn source_boundary(&self, at: usize, side: Side) -> Option<usize> {
        if at > self.text.byte_len() || !self.text.is_char_boundary(at).ok()? {
            return None;
        }
        if self.provenance.is_empty() {
            return Some(self.source_content_start);
        }

        // At the outer document boundaries, downstream means outside trailing
        // syntax and upstream means outside leading syntax. At interior split
        // boundaries the adjacent provenance segments decide the side.
        if at == 0 && matches!(side, Side::Upstream) {
            return Some(self.source_content_start);
        }
        if at == self.text.byte_len() && matches!(side, Side::Downstream) {
            return Some(self.source_insertion_end);
        }

        let adjacent = self.provenance.query_touching(&(at..at), &self.text);
        if self.literal_encoding.is_some() {
            return adjacent
                .iter()
                .find_map(|span| self.literal_source_in_span(span, at));
        }
        let preceding = adjacent
            .iter()
            .rev()
            .find(|span| span.formatted.end == at)
            .map(|span| span.source.end);
        let following = adjacent
            .iter()
            .find(|span| span.formatted.start == at)
            .map(|span| span.source.start);
        match side {
            Side::Upstream => preceding.or(following).or_else(|| {
                (at == 0)
                    .then_some(self.source_content_start)
                    .or((at == self.text.byte_len()).then_some(self.source_content_end))
            }),
            Side::Downstream => following.or(preceding).or_else(|| {
                (at == 0)
                    .then_some(self.source_content_start)
                    .or((at == self.text.byte_len()).then_some(self.source_content_end))
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Side {
    Upstream,
    Downstream,
}
