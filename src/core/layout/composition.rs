//! Bounded transient text capture for marked-text layout.
use super::{LayoutError, LayoutJobError, LongLineLayoutCheckpoint, ViewLayout, MAX_LONG_LINE_LAYOUT_SLICE_BYTES};
use crate::document::{CompositionText, FormattedTextTree};
use std::ops::Range;

impl super::DocumentLayoutStyles {
    /// A joined grapheme takes the style of its first scalar. Move both
    /// sides of a split style boundary together, keeping the IME ranges
    /// exact. Pairing of regional indicators can change beyond the splice.
    pub(crate) fn align_composition_runs(&mut self, text: &CompositionText) {
        // Both lists are ordered and disjoint within each layer. Advance
        // their endpoints together without building a per-character map.
        let mut joins = text.joined_ranges().peekable();
        if joins.peek().is_none() {
            return;
        }
        {
            let mut shapes = self
                .shaping_runs
                .iter_mut()
                .flat_map(|run| [&mut run.text_range.start, &mut run.text_range.end])
                .peekable();
            let mut paints = self
                .paint_runs
                .iter_mut()
                .flat_map(|run| [&mut run.text_range.start, &mut run.text_range.end])
                .peekable();
            for joined in joins {
                align_endpoints(&mut shapes, &joined);
                align_endpoints(&mut paints, &joined);
                if shapes.peek().is_none() && paints.peek().is_none() {
                    break;
                }
            }
        }
        self.shaping_runs.retain(|run| !run.text_range.is_empty());
        self.paint_runs.retain(|run| !run.text_range.is_empty());
    }
}

fn align_endpoints<'a>(
    endpoints: &mut std::iter::Peekable<impl Iterator<Item = &'a mut usize>>,
    joined: &Range<usize>,
) {
    while let Some(at) = endpoints.next_if(|at| **at <= joined.end) {
        if *at >= joined.start {
            *at = joined.end;
        }
    }
}

pub(crate) fn capture_range(
    tree: &FormattedTextTree,
    start: usize,
    full: Range<usize>,
    view: &ViewLayout,
    checkpoint: Option<&LongLineLayoutCheckpoint>,
    cancellation: &dyn super::engine::LayoutCancellationProbe,
) -> Result<(usize, Range<usize>), LayoutJobError> {
    let invalid = |_| LayoutError::InvalidTextOffset(start);
    let mut end = start
        .saturating_add(MAX_LONG_LINE_LAYOUT_SLICE_BYTES)
        .min(full.end);
    while end > start && !tree.is_char_boundary(end).map_err(invalid)? {
        end -= 1;
    }
    if end < full.end && !tree.is_grapheme_boundary(end).map_err(invalid)? {
        end = tree
            .previous_grapheme_boundary(end)
            .map_err(invalid)?
            .unwrap_or(start);
    }
    if end == start && end < full.end {
        end = tree
            .next_grapheme_boundary(start)
            .map_err(invalid)?
            .ok_or(LayoutError::InvalidTextOffset(start))?;
    }
    if end < full.end {
        // A byte-limited prefix of one indivisible word contains no row the
        // layout engine can publish. Match ordinary long-line capture: extend
        // through its first real break and stream an overflow row if needed.
        end = end.max(super::line_breaks::first_line_break(tree, start..full.end, &mut checkpoint.map_or_else(|| view.initial_wrap_break_state(), |c| c.wrap_break_state), cancellation)?);
    }
    let mut context_start = start;
    let mut context_end = end;
    while start - context_start < 128 && context_start > full.start {
        context_start = tree
            .previous_grapheme_boundary(context_start)
            .map_err(invalid)?
            .unwrap_or(full.start)
            .max(full.start);
    }
    while context_end - end < 128 && context_end < full.end {
        context_end = tree
            .next_grapheme_boundary(context_end)
            .map_err(invalid)?
            .unwrap_or(full.end)
            .min(full.end);
    }
    Ok((end, context_start..context_end))
}

#[cfg(test)]
mod tests {
    use super::super::LayoutCancellationToken;
    use super::*;
    use crate::document::Document;
    use crate::layout::{DocumentLayoutStyles, PaintStyleRun, ShapeStyleRun};

    #[test]
    fn composition_alignment_stops_before_unrelated_styled_flags() {
        let prefix = "🇦🇧x";
        let flags = "🇦🇧".repeat(crate::document::FORMATTED_TEXT_LEAF_BYTES / 8 + 2);
        let document = Document::new(format!("🇧x{flags}"));
        let mut styles = DocumentLayoutStyles::resolve(document.projection()).unwrap();
        for start in (0..flags.len()).step_by(16) {
            let at = prefix.len() + start;
            styles.shaping_runs.push(ShapeStyleRun {
                text_range: at..at + 8,
                style: styles.default_shaping_style.clone(),
            });
        }
        let original = styles.shaping_runs.clone();
        let (_, work) = crate::document::measure_document_work(|| {
            let text = CompositionText::new(document.projection(), 0..0, "🇦").unwrap();
            styles.align_composition_runs(&text);
        });
        assert_eq!(styles.shaping_runs, original);
        assert!(work.command_grapheme_scan_bytes <= prefix.len(), "{work:?}");
    }

    #[test]
    fn composition_alignment_repairs_shifted_flag_pairs_in_one_pass() {
        let flags = "🇦🇧".repeat(crate::document::FORMATTED_TEXT_LEAF_BYTES / 8 + 2);
        let document = Document::new(&flags);
        let mut styles = DocumentLayoutStyles::resolve(document.projection()).unwrap();
        let starts = (0..flags.len()).step_by(16);
        for start in starts.clone() {
            styles.paint_runs.push(PaintStyleRun {
                text_range: start + 4..start + 12,
                paint: styles.default_paint.clone(),
            });
        }
        let (_, work) = crate::document::measure_document_work(|| {
            let text = CompositionText::new(document.projection(), 0..0, "🇦").unwrap();
            styles.align_composition_runs(&text);
        });
        assert!(styles
            .paint_runs
            .iter()
            .map(|run| run.text_range.clone())
            .eq(starts.map(|start| start + 8..start + 16)));
        assert!(
            work.command_grapheme_scan_bytes <= 3 * flags.len(),
            "{work:?}"
        );
    }

    #[test]
    fn composition_runs_follow_the_first_scalar_of_each_joined_grapheme() {
        // The accent joins the preceding letter. Inserting a regional
        // indicator changes which of the following indicators form pairs.
        for (text, at, marked, ranges, expected) in [
            ("ax", 1, "\u{301}", vec![0..1, 1..3, 3..4], vec![0..3, 3..4]),
            ("🇧🇨🇩", 0, "🇦", vec![0..4, 4..12, 12..16], vec![0..8, 8..16]),
        ] {
            let document = Document::new(text);
            let mut styles = DocumentLayoutStyles::resolve(document.projection()).unwrap();
            for range in ranges {
                styles.shaping_runs.push(ShapeStyleRun {
                    text_range: range.clone(),
                    style: styles.default_shaping_style.clone(),
                });
                styles.paint_runs.push(PaintStyleRun {
                    text_range: range,
                    paint: styles.default_paint.clone(),
                });
            }
            let text = CompositionText::new(document.projection(), at..at, marked).unwrap();
            styles.align_composition_runs(&text);
            assert!(styles
                .shaping_runs
                .iter()
                .map(|run| &run.text_range)
                .eq(&expected));
            assert!(styles
                .paint_runs
                .iter()
                .map(|run| &run.text_range)
                .eq(&expected));
        }
    }

    #[test]
    fn capture_reaches_real_break_and_preserves_unicode_boundaries() {
        let prefix = "a".repeat(MAX_LONG_LINE_LAYOUT_SLICE_BYTES + 64);
        let tree = FormattedTextTree::try_from_text(format!("{prefix} \u{301}next\nend")).unwrap();
        let view = ViewLayout::new(100.0, 100.0);
        let (end, capture) = capture_range(
            &tree,
            0,
            0..tree.byte_len(),
            &view,
            None,
            &LayoutCancellationToken::new(),
        )
        .unwrap();
        // The opportunity after the first space lies inside its combining
        // grapheme and is suppressed; the next real boundary follows next.
        assert_eq!(end, prefix.len() + " \u{301}next\n".len());
        assert!(tree.is_grapheme_boundary(end).unwrap());
        assert!(tree.is_grapheme_boundary(capture.end).unwrap());
        let cancelled = LayoutCancellationToken::new();
        cancelled.cancel();
        assert!(matches!(
            capture_range(&tree, 0, 0..tree.byte_len(), &ViewLayout::new(100.0, 100.0), None, &cancelled),
            Err(LayoutJobError::Cancelled)
        ));
    }
}
