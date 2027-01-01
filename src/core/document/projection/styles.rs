use super::*;

/// Markdown code blocks resolve syntax names through the Code definitions
/// merged into the layout sheet under their display names.
/// Whether an edit hull maps the old text length to the new one, sharing
/// its start and the unchanged suffix; without a hull the lengths match.
fn splice_hull_fits(
    hull: Option<&(Range<usize>, Range<usize>)>,
    old_len: usize,
    new_len: usize,
) -> bool {
    match hull {
        Some((old_hull, new_hull)) => {
            old_hull.start == new_hull.start
                && old_hull.end <= old_len
                && new_hull.end <= new_len
                && old_len as i128 - old_hull.end as i128 == new_len as i128 - new_hull.end as i128
        }
        None => old_len == new_len,
    }
}

/// Drop the spans that end inside an edit hull and shift the rest.
fn splice_out_hull(
    spans: &IntervalRangeStore<StyleSpan>,
    (old_hull, new_hull): &(Range<usize>, Range<usize>),
    stats: &mut RangeSpliceStats,
) -> Option<IntervalRangeStore<StyleSpan>> {
    let indices = spans.overlapping_index_span(old_hull);
    let kept = spans
        .get_range(&indices)?
        .into_iter()
        .filter(|span| span.range.end <= old_hull.start)
        .collect();
    spans.splice(indices, kept, old_hull.end, new_hull.end, stats)
}

/// Trim the spans overlapping `region` to its outside and add `added`.
fn replace_region_spans(
    spans: &IntervalRangeStore<StyleSpan>,
    region: &Range<usize>,
    added: Vec<StyleSpan>,
    stats: &mut RangeSpliceStats,
) -> Option<IntervalRangeStore<StyleSpan>> {
    let indices = spans.overlapping_index_span(region);
    let items = spans.get_range(&indices)?;
    let mut replacement = Vec::with_capacity(items.len() + added.len());
    for span in items {
        if span.range.start >= region.end || span.range.end <= region.start {
            replacement.push(span);
            continue;
        }
        if span.range.start < region.start {
            replacement.push(span.with_range(span.range.start..region.start));
        }
        if span.range.end > region.end {
            replacement.push(span.with_range(region.end..span.range.end));
        }
    }
    replacement.extend(added);
    spans.splice(indices, replacement, 0, 0, stats)
}

fn markdown_code_style_names(sheet: &StyleSheet) -> std::collections::BTreeMap<&str, &StyleId> {
    sheet
        .character_styles()
        .filter(|style| style.id.0.starts_with("__code/"))
        .filter_map(|style| {
            sheet
                .character_style_metadata(&style.id)
                .map(|metadata| (metadata.display_name.as_str(), &style.id))
        })
        .collect()
}

/// Character-style display names of a Code sheet, for run-name resolution.
fn code_style_names(sheet: &StyleSheet) -> std::collections::BTreeMap<&str, &StyleId> {
    sheet
        .character_styles()
        .filter_map(|style| {
            sheet
                .character_style_metadata(&style.id)
                .map(|metadata| (metadata.display_name.as_str(), &style.id))
        })
        .collect()
}

impl FormattedDocument {
    pub fn style_sheet(&self) -> &StyleSheet {
        &self.style_sheet
    }

    pub(crate) fn style_sheet_arc(&self) -> &Arc<StyleSheet> {
        &self.style_sheet
    }

    pub(crate) fn layout_style_sheet(&self) -> &StyleSheet {
        self.layout_style_sheet_arc()
    }

    /// The shared layout sheet, whose identity can be retained and compared.
    pub(crate) fn layout_style_sheet_arc(&self) -> &Arc<StyleSheet> {
        self.markdown_code_presentation
            .as_ref()
            .map_or(&self.style_sheet, |presentation| &presentation.sheet)
    }

    /// Bound the number of layout spans before materializing their records.
    /// Nested spans can make the index interval a conservative overestimate.
    pub(crate) fn layout_style_span_upper_bound(&self, range: &Range<usize>) -> usize {
        self.styles.overlapping_index_span(range).len()
            + self.markdown_code_presentation.as_ref().map_or(0, |presentation| {
                presentation.spans.overlapping_index_span(range).len()
            })
    }

    pub(crate) fn layout_style_spans_for_region(&self, range: &Range<usize>) -> Vec<StyleSpan> {
        let mut spans = self.style_spans_for_region(range);
        if let Some(presentation) = &self.markdown_code_presentation {
            spans.extend(presentation.spans.query_overlapping(range));
            spans.sort_by_key(|span| span.range.start);
        }
        spans
    }

    /// Install an already validated generated-configuration sheet on an
    /// otherwise unchanged projection candidate. The caller binds the
    /// candidate to the new document revision before atomic publication.
    pub(crate) fn reassign_deleted_style(&mut self, id: &StyleId, block: bool) {
        if block {
            let reassign = |block: &mut Block| {
                if &block.style == id {
                    block.style = self.style_sheet.base_paragraph.clone();
                }
                if block
                    .containers
                    .iter()
                    .any(|member| &member.container.style == id)
                {
                    block.containers = block
                        .containers
                        .iter()
                        .map(|member| {
                            let mut member = member.clone();
                            if &member.container.style == id {
                                let container = Arc::make_mut(&mut member.container);
                                let default = container.kind.default_style();
                                container.style = if &default != id
                                    && self.style_sheet.block_style(&default).is_some()
                                {
                                    default
                                } else {
                                    self.style_sheet.base_paragraph.clone()
                                };
                            }
                            member
                        })
                        .collect::<Vec<_>>()
                        .into();
                }
            };
            let mut blocks = self.blocks.to_vec();
            for block in &mut blocks {
                reassign(block);
            }
            self.blocks = OrderedRangeStore::new(blocks);

            if &self.document_style.style == id {
                self.document_style.style = self.style_sheet.base_paragraph.clone();
            }
        } else {
            let mut spans = self.styles.to_vec();
            spans.retain(
                |span| !matches!(&span.application, StyleApplication::Named(style) if style == id),
            );
            self.styles = IntervalRangeStore::new(spans);
        }
    }

    pub(crate) fn install_configuration_styles(
        &mut self,
        revision: Revision,
        style_sheet: impl Into<Arc<StyleSheet>>,
        document_style: DocumentStyleAssignment,
    ) {
        self.comment_context_cache =
            super::super::comment_context::prefix_cache(&self.comment_context_cache, usize::MAX);
        self.revision = revision;
        self.style_sheet = style_sheet.into();
        self.document_style = document_style;
    }

    /// The literal structure with the Code sheet and no syntax spans: what a
    /// Code view shows before highlighting is published. Persistent, so O(1).
    pub(crate) fn with_code_sheet(&self, sheet: Arc<StyleSheet>) -> Self {
        let mut projection = self.clone();
        projection.document_style = DocumentStyleAssignment::new(sheet.base_paragraph.clone());
        projection.styles = IntervalRangeStore::new(Vec::new());
        projection.style_sheet = sheet;
        projection
    }

    pub(crate) fn install_code_styles(
        &mut self,
        sheet: Arc<StyleSheet>,
        runs: &[super::super::syntax::SyntaxRun],
    ) {
        self.document_style = DocumentStyleAssignment::new(sheet.base_paragraph.clone());
        let names = code_style_names(&sheet);
        self.styles = IntervalRangeStore::new(
            runs.iter()
                .filter_map(|run| self.automatic_span(&names, run))
                .collect(),
        );
        self.style_sheet = sheet;
    }

    pub(crate) fn install_markdown_code_styles(
        &mut self,
        sheet: Arc<StyleSheet>,
        runs: &[super::super::syntax::SyntaxRun],
    ) {
        let spans = self.markdown_code_store(&sheet, runs);
        self.markdown_code_presentation = Some(Arc::new(MarkdownCodePresentation { sheet, spans }));
    }

    fn markdown_code_store(
        &self,
        sheet: &StyleSheet,
        runs: &[super::super::syntax::SyntaxRun],
    ) -> IntervalRangeStore<StyleSpan> {
        let names = markdown_code_style_names(sheet);
        IntervalRangeStore::new(
            runs.iter()
                .filter_map(|run| self.automatic_span(&names, run))
                .collect(),
        )
    }

    /// Whether the installed Markdown code spans equal a complete
    /// installation from `runs`. Shadow verification for incremental
    /// publication.
    #[cfg(debug_assertions)]
    pub(crate) fn markdown_code_styles_match(
        &self,
        sheet: &StyleSheet,
        runs: &[super::super::syntax::SyntaxRun],
    ) -> bool {
        self.markdown_code_presentation
            .as_ref()
            .is_some_and(|presentation| presentation.spans == self.markdown_code_store(sheet, runs))
    }

    /// Markdown analog of [`Self::install_code_styles_incrementally`]: splice
    /// `previous`'s code-block spans across the text edit hull, shifting the
    /// rest lazily, then replace the spans of each `replaced` block region
    /// with the spans of its current runs. Each pair gives the previous and
    /// current owner ranges; ownership can shrink outside the text edit hull.
    /// Returns false when the previous spans cannot be reused, in which case
    /// nothing changes.
    pub(crate) fn install_markdown_code_styles_incrementally(
        &mut self,
        sheet: Arc<StyleSheet>,
        previous: &FormattedDocument,
        hull: Option<&(Range<usize>, Range<usize>)>,
        replaced: &[(Range<usize>, Range<usize>)],
        runs_in: &dyn Fn(&Range<usize>) -> Vec<super::super::syntax::SyntaxRun>,
    ) -> bool {
        let Some(old) = previous
            .markdown_code_presentation
            .as_ref()
            .filter(|presentation| Arc::ptr_eq(&presentation.sheet, &sheet))
        else {
            return false;
        };
        let old_len = previous.text.byte_len();
        let new_len = self.text.byte_len();
        if !splice_hull_fits(hull, old_len, new_len) {
            return false;
        }
        let mut spans = old.spans.clone();
        let mut stats = RangeSpliceStats::default();
        // Remove the old owners before mapping offsets. Replacing only their
        // current ranges would retain the old tail when a code boundary moves
        // before an unchanged newline that the text diff excludes.
        for (region, _) in replaced {
            if region.end > old_len {
                return false;
            }
            let Some(next) = replace_region_spans(&spans, region, Vec::new(), &mut stats) else {
                return false;
            };
            spans = next;
        }
        if let Some(hull) = hull {
            let Some(next) = splice_out_hull(&spans, hull, &mut stats) else {
                return false;
            };
            spans = next;
        }
        let names = markdown_code_style_names(&sheet);
        for (_, region) in replaced {
            if region.end > new_len {
                return false;
            }
            let added = runs_in(region)
                .iter()
                .filter_map(|run| self.automatic_span(&names, run))
                .filter(|span| span.range.start < region.end && region.start < span.range.end)
                .collect::<Vec<_>>();
            let Some(next) = replace_region_spans(&spans, region, added, &mut stats) else {
                return false;
            };
            spans = next;
        }
        self.markdown_code_presentation = Some(Arc::new(MarkdownCodePresentation { sheet, spans }));
        true
    }

    /// Install a publication as a splice of the previous presentation's
    /// automatic spans: drop the spans inside the edit hull and shift the rest
    /// lazily, then replace the spans of each region whose runs changed.
    /// `runs_in` supplies the current runs overlapping a replaced region.
    /// Returns false when the previous spans cannot be reused, in which case
    /// nothing changes and the caller installs from every run.
    pub(crate) fn install_code_styles_incrementally(
        &mut self,
        sheet: Arc<StyleSheet>,
        previous: &FormattedDocument,
        hull: Option<&(Range<usize>, Range<usize>)>,
        replaced: &[Range<usize>],
        runs_in: &dyn Fn(&Range<usize>) -> Vec<super::super::syntax::SyntaxRun>,
    ) -> bool {
        // Code has no source-backed spans; anything else is not a Code base.
        if !self.styles.is_empty() || previous.style_sheet.revision != sheet.revision {
            return false;
        }
        let old_len = previous.text.byte_len();
        let new_len = self.text.byte_len();
        if !splice_hull_fits(hull, old_len, new_len) {
            return false;
        }
        let mut styles = previous.styles.clone();
        let mut stats = RangeSpliceStats::default();
        if let Some(hull) = hull {
            let Some(next) = splice_out_hull(&styles, hull, &mut stats) else {
                return false;
            };
            styles = next;
        }
        let names = code_style_names(&sheet);
        for region in replaced {
            if region.end > new_len {
                return false;
            }
            let added = runs_in(region)
                .iter()
                .filter_map(|run| self.automatic_span(&names, run))
                .filter(|span| span.range.start < region.end && region.start < span.range.end)
                .collect::<Vec<_>>();
            let Some(next) = replace_region_spans(&styles, region, added, &mut stats) else {
                return false;
            };
            styles = next;
        }
        self.document_style = DocumentStyleAssignment::new(sheet.base_paragraph.clone());
        self.styles = styles;
        self.style_sheet = sheet;
        true
    }

    /// The automatic span one syntax run contributes to this projection's
    /// text, or none when it is empty or begins past the text.
    fn automatic_span(
        &self,
        names: &std::collections::BTreeMap<&str, &StyleId>,
        run: &super::super::syntax::SyntaxRun,
    ) -> Option<StyleSpan> {
        if run.range.start >= run.range.end || run.range.end > self.text.byte_len() {
            return None;
        }
        let ceil = |at| {
            // Two adjacent ASCII bytes other than CR LF always form a
            // grapheme boundary, so most run edges need no cluster search.
            let ascii_pair = at > 0 && at < self.text.byte_len() && {
                let before = self.text.byte_chunk_at(at - 1);
                let after = self.text.byte_chunk_at(at);
                before.first().is_some_and(|b| b.is_ascii() && *b != b'\r')
                    && after.first().is_some_and(|b| b.is_ascii())
            };
            if ascii_pair || self.is_logical_grapheme_boundary(at).ok()? {
                Some(at)
            } else {
                self.next_logical_grapheme_boundary(at).ok()?
            }
        };
        // A cluster's first character owns its appearance. A later
        // capture beginning inside it starts at the following cluster.
        let range = ceil(run.range.start)?..ceil(run.range.end)?;
        if range.is_empty() {
            return None;
        }
        // A name without a definition uses its nearest defined dotted
        // ancestor, the appearance its implicit definition will have.
        let mut name = run.name.as_str();
        let id = loop {
            if let Some(id) = names.get(name) {
                break id;
            }
            name = name.rsplit_once('.')?.0;
        };
        Some(StyleSpan {
            range,
            application: StyleApplication::Automatic((*id).clone()),
        })
    }

    pub(crate) fn has_block_style_assignment(&self, style: &StyleId) -> bool {
        (style.is_image() && !self.inline_images.is_empty())
            || self.document_style.style == *style
            || self.blocks.items().any(|block| {
                block.style == *style
                    || block
                        .containers
                        .iter()
                        .any(|member| member.container.style == *style)
            })
    }

    pub(crate) fn has_character_style_assignment(&self, style: &StyleId) -> bool {
        self.styles
            .items()
            .any(|span| matches!(&span.application, StyleApplication::Named(id) if id == style))
    }

    /// Current formatted ranges whose resolved result depends on one of the
    /// supplied block or character style definitions. Ranges are normalized
    /// and adjacent ranges are coalesced because this summary describes cache
    /// invalidation, not selection row identity.
    pub(crate) fn style_dependency_ranges(
        &self,
        block_styles: &std::collections::BTreeSet<StyleId>,
        character_styles: &std::collections::BTreeSet<StyleId>,
    ) -> Vec<Range<usize>> {
        let mut ranges = Vec::new();
        if block_styles.contains(&self.document_style.style) {
            ranges.push(0..self.text.byte_len());
        }
        if block_styles.contains(&StyleId::from("Image")) {
            ranges.extend(self.inline_images.items().map(|image| image.range));
        }
        ranges.extend(
            self.blocks
                .items()
                .filter(|block| {
                    block_styles.contains(&block.style)
                        || block
                            .containers
                            .iter()
                            .any(|member| block_styles.contains(&member.container.style))
                })
                .map(|block| block.range.clone()),
        );
        ranges.extend(
            self.styles
                .items()
                .filter_map(|span| match &span.application {
                    StyleApplication::Named(id) | StyleApplication::Automatic(id) => {
                        character_styles.contains(id).then(|| span.range.clone())
                    }

                    _ => None,
                }),
        );
        ranges.sort_by_key(|range| (range.start, range.end));
        let mut normalized: Vec<Range<usize>> = Vec::with_capacity(ranges.len());
        for range in ranges {
            if let Some(previous) = normalized.last_mut() {
                if range.start <= previous.end {
                    previous.end = previous.end.max(range.end);
                    continue;
                }
            }
            normalized.push(range);
        }
        normalized
    }

    /// The normalized document-root style assignment for this projection.
    pub fn document_style(&self) -> &DocumentStyleAssignment {
        &self.document_style
    }
}
