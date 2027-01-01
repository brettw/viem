//! Bounded, revision-checked wrap checkpoints. Unchanged text and resolved
//! style prefixes can survive a later edit in the same long hard line.
use super::engine::LongLineLayoutCheckpoint;
use super::{DocumentLayoutStyles, LayoutProviderRequirements, ViewLayout};
use crate::document::{Document, MappingOutcome, PositionMap, TextRange, WritingDirection};
use std::collections::BTreeMap;
use std::ops::Range;

pub(super) const MAX_CHECKPOINTS: usize = 256;

#[derive(Default)]
pub(crate) struct LongLineCheckpointCache {
    entries: BTreeMap<usize, Entry>,
}
struct Entry {
    checkpoint: LongLineLayoutCheckpoint,
    dependency: Option<Dependency>,
}
struct Dependency {
    prefix: TextRange,
    styles: DocumentLayoutStyles,
    direction_determined: bool,
}
impl LongLineCheckpointCache {
    #[cfg(test)]
    pub(crate) fn values(&self) -> impl Iterator<Item = &LongLineLayoutCheckpoint> {
        self.entries.values().map(|entry| &entry.checkpoint)
    }
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    pub(crate) fn discard_stale(
        &mut self,
        document: &Document,
        view: &ViewLayout,
        requirements: LayoutProviderRequirements,
    ) {
        self.retain_current_configuration(view);
        self.entries.retain(|_, entry| {
            let checkpoint = &entry.checkpoint;
            checkpoint.document_id() == document.id()
                && checkpoint.document_revision() == document.revision()
                && checkpoint.measurement_environment_id()
                    == requirements.measurement_environment_id
                && checkpoint.metrics_generation() == requirements.metrics_generation
        });
    }
    /// Keep only checkpoints laid out for the view's current configuration,
    /// rebinding those whose line geometry a later configuration change
    /// (a paint-only change such as new syntax colors) left unchanged.
    pub(crate) fn retain_current_configuration(&mut self, view: &ViewLayout) {
        self.entries
            .retain(|_, entry| entry.checkpoint.refresh_configuration(view));
    }
    /// Retire the checkpoints of the given hard lines.
    pub(crate) fn retire_lines(&mut self, lines: Range<usize>) {
        self.entries
            .retain(|_, entry| !lines.contains(&entry.checkpoint.hard_line_index));
    }
    /// Only lightweight continuations cross the worker boundary. Keep
    /// dependencies used to verify later edits on the owning view.
    pub(super) fn within(
        &self,
        range: Range<usize>,
    ) -> impl Iterator<Item = &LongLineLayoutCheckpoint> {
        self.entries
            .range(range)
            .map(|(_, entry)| &entry.checkpoint)
    }

    pub(crate) fn before(
        &self,
        range: Range<usize>,
        at: usize,
    ) -> Option<LongLineLayoutCheckpoint> {
        if at < range.start {
            return None;
        }
        self.entries
            .range(range.start..=at)
            .next_back()
            .map(|(_, entry)| entry.checkpoint.clone())
    }
    pub(crate) fn before_height(
        &self,
        range: Range<usize>,
        height: f32,
    ) -> Option<LongLineLayoutCheckpoint> {
        self.entries
            .range(range)
            .rev()
            .find(|(_, entry)| entry.checkpoint.completed_height() <= height)
            .map(|(_, entry)| entry.checkpoint.clone())
    }
    pub(crate) fn insert(
        &mut self,
        document: &Document,
        view: &ViewLayout,
        mut checkpoint: LongLineLayoutCheckpoint,
    ) {
        if !checkpoint.refresh_configuration(view) {
            return;
        }
        let dependency = capture_dependency(document, &checkpoint);
        self.entries.insert(
            checkpoint.next_text_offset(),
            Entry {
                checkpoint,
                dependency,
            },
        );
        while self.entries.len() > MAX_CHECKPOINTS {
            let oldest = *self.entries.keys().next().expect("cache is nonempty");
            self.entries.remove(&oldest);
        }
    }
    /// Carry checkpoints across an edit after `view` has absorbed it. Call
    /// [`Self::retain_current_configuration`] before the view absorbs the
    /// edit. A checkpoint survives only when the text and layout styles
    /// before it are unchanged; its line's geometry is then current again.
    pub(crate) fn rebase(&mut self, document: &Document, map: &PositionMap, view: &ViewLayout) {
        self.entries.retain(|_, entry| {
            let Some(dependency) = &mut entry.dependency else {
                return false;
            };
            if !dependency.direction_determined
                || entry.checkpoint.document_revision() != map.source_revision()
            {
                return false;
            }
            let Ok(MappingOutcome::Exact(mapped)) = map.map_text_range(dependency.prefix) else {
                return false;
            };
            let Some(prefix) = mapped
                .segments()
                .first()
                .copied()
                .filter(|_| mapped.segments().len() == 1)
            else {
                return false;
            };
            let range = prefix.start().offset()..prefix.end().offset();
            let Some(styles) = clipped_styles(document, range) else {
                return false;
            };
            if styles != dependency.styles {
                return false;
            }
            let checkpoint = &mut entry.checkpoint;
            let Some(line) = document
                .projection()
                .presentation_line_range(checkpoint.hard_line_index)
            else {
                return false;
            };
            if line.start != checkpoint.hard_line_range.start {
                return false;
            }
            let end = line.end;
            if end < prefix.end().offset() {
                return false;
            }
            checkpoint.document_revision = map.target_revision();
            checkpoint.hard_line_range.end = end;
            dependency.prefix = prefix;
            checkpoint.geometry_generation = view.geometry_generation();
            true
        });
    }
}
fn capture_dependency(
    document: &Document,
    checkpoint: &LongLineLayoutCheckpoint,
) -> Option<Dependency> {
    let start = checkpoint.hard_line_range.start;
    // A continuation inside Code indentation can depend on the rest of
    // the indentation beyond the shaped slice.
    if checkpoint.whitespace_leading && checkpoint.code_wrap_indent > 0.0 {
        return None;
    }
    let end = checkpoint.dependency_end();
    let prefix = TextRange::new(
        document.text_point(start).ok()?,
        document.text_point(end).ok()?,
    )
    .ok()?;
    let styles = clipped_styles(document, start..end)?;
    // A paragraph with an automatic base direction and only weak/neutral
    // prefix text can change direction when a later strong character is
    // inserted. Retain across edits only when direction is already fixed.
    let mut probe_end = (start + 128).min(end);
    while probe_end > start && document.text_point(probe_end).is_err() {
        probe_end -= 1;
    }
    let prefix_text = document
        .projection()
        .text_tree()
        .slice(start..probe_end)
        .ok()?;
    let direction_determined = styles
        .paragraphs
        .first()
        .is_some_and(|paragraph| paragraph.base_direction != WritingDirection::Natural)
        || prefix_text
            .chars()
            .find(|character| !character.is_ascii_whitespace())
            .is_some_and(|character| character.is_ascii_alphabetic());
    Some(Dependency {
        prefix,
        styles,
        direction_determined,
    })
}
const MAX_PREFIX_STYLES: usize = 128;

#[cfg(test)]
thread_local! {
    static PREFIX_RESOLUTIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn clipped_styles(document: &Document, range: Range<usize>) -> Option<DocumentLayoutStyles> {
    // A dense prefix is still useful within this revision. Decline its
    // cross-edit proof before resolving it once per streamed checkpoint.
    if document.projection().layout_style_span_upper_bound(&range) > MAX_PREFIX_STYLES {
        return None;
    }
    #[cfg(test)]
    PREFIX_RESOLUTIONS.set(PREFIX_RESOLUTIONS.get() + 1);
    let mut styles =
        DocumentLayoutStyles::resolve_region(document.projection(), range.clone()).ok()?;
    // Wrapping depends on geometry, never on paint-only styles such as syntax
    // colors, which would otherwise exceed the bound below in highlighted code.
    styles.paint_runs = Vec::new();
    // Dense style documents can still reuse same-revision checkpoints without
    // retaining an unbounded copy of all preceding style runs per checkpoint.
    if styles.shaping_runs.len() + styles.paragraphs.len() > MAX_PREFIX_STYLES {
        return None;
    }
    for paragraph in &mut styles.paragraphs {
        paragraph.text_range =
            paragraph.text_range.start.max(range.start)..paragraph.text_range.end.min(range.end);
    }
    for run in &mut styles.shaping_runs {
        run.text_range = run.text_range.start.max(range.start)..run.text_range.end.min(range.end);
    }
    Some(styles)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::{
        compute_layout_job, LayoutCancellationToken, LayoutEngine, LayoutExecutionContext,
        LayoutJobPriority, LayoutJobRegion, MockTextMeasurementProvider, ViewportLayoutRegion,
        MAX_LONG_LINE_LAYOUT_SLICE_BYTES,
    };
    use crate::{Core, Encoding, Format};

    #[test]
    fn dense_streamed_checkpoints_resume_without_resolving_prefix_styles_at_install() {
        let source = "**a** b ".repeat(MAX_PREFIX_STYLES + 1)
            + &"word ".repeat(2 * MAX_LONG_LINE_LAYOUT_SLICE_BYTES / 5)
            + "\n\ntail";
        let document =
            Document::from_bytes(source.into_bytes(), Encoding::Utf8, Format::Markdown).unwrap();
        let end = document.text_len() - 1;
        let mut core = Core::new(document);
        let view = core.add_view(MockTextMeasurementProvider::new(), 400., 100.);
        let mut run = || {
            let viewport = ViewportLayoutRegion::new(0..2, f32::MAX, 100.)
                .unwrap()
                .with_horizontal_focus(end, None);
            let request = core
                .prepare_view_layout_job(
                    view,
                    LayoutJobPriority::NewlyExposedRows,
                    LayoutJobRegion::Viewport(viewport),
                    LayoutCancellationToken::new(),
                )
                .unwrap();
            let mut worker = LayoutEngine::new(MockTextMeasurementProvider::new());
            let candidate =
                compute_layout_job(&mut worker, &request, LayoutExecutionContext::WorkerPool)
                    .unwrap();
            let work = candidate
                .regional_snapshot()
                .work_statistics()
                .segmented_text_bytes();
            PREFIX_RESOLUTIONS.set(0);
            core.install_view_layout_job(view, candidate).unwrap();
            assert_eq!(PREFIX_RESOLUTIONS.get(), 0);
            work
        };
        let cold = run();
        assert!(run() < cold);
    }
}
