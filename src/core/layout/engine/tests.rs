#[test]
fn ascii_grapheme_fast_path_matches_unicode_segmentation() {
    let control = LayoutRunControl::synchronous(&NeverCancelled);
    for text in [
        "",
        "a",
        "ab\r\ncd\n",
        "\r\n\r\n",
        "\r\r\n\n",
        "plain prose.\nnext line",
        "e\u{301} x\ny",
        "a\u{200D}b",
        "\n\u{301}",
        "abc\r",
        "\r",
        "x\r\n\u{301}y",
        "👩🏽‍💻 ok\nfine\r\nend",
    ] {
        let expected: Vec<usize> = text
            .grapheme_indices(true)
            .map(|(offset, _)| offset + 7)
            .chain(std::iter::once(text.len() + 7))
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect();
        assert_eq!(
            logical_grapheme_boundaries(text, 7, &control).unwrap(),
            expected,
            "{text:?}"
        );
    }
}

use super::*;
use crate::document::{
    Block, BlockKind, BlockProperties, BlockRole, BlockStyle, CharacterProperties, Document,
    DocumentStyleAssignment, Encoding, FileFormat, Format, StyleDefinitionMetadata, StyleId,
    StyleSheet, TextRange,
};
use crate::layout::DocumentStyleInput;
use std::cell::Cell;

fn lay_out(
    text: &str,
    width: f32,
) -> (
    Document,
    LayoutEngine<crate::layout::MockTextMeasurementProvider>,
    ViewLayout,
) {
    let document = Document::new(text);
    let mut engine = LayoutEngine::new(crate::layout::MockTextMeasurementProvider::new());
    let mut view = ViewLayout::new(width, 400.0);
    engine.relayout(&document, &mut view).unwrap();
    (document, engine, view)
}

fn lay_out_regional_line(
    engine: &mut LayoutEngine<crate::layout::MockTextMeasurementProvider>,
    document: &Document,
    view: &ViewLayout,
    hard_line: usize,
) -> RegionalLayoutSnapshot {
    let line_range =
        document.line_start(hard_line).unwrap()..document.line_end(hard_line).unwrap();
    let following_line_range = (hard_line + 1 < document.line_count()).then(|| {
        document.line_start(hard_line + 1).unwrap()..document.line_end(hard_line + 1).unwrap()
    });
    let styles = DocumentLayoutStyles::resolve(document.projection()).unwrap();
    let captured_view = view.capture_for_regional_layout_job(line_range.clone());

    engine
        .layout_hard_line_region_cancellable(
            document.id(),
            document.revision(),
            &document.owned_text()[line_range.clone()],
            line_range.start,
            std::slice::from_ref(&line_range),
            hard_line,
            document.line_count(),
            document.text_len(),
            following_line_range,
            &styles,
            &captured_view,
            &NeverCancelled,
        )
        .unwrap()
}

fn insert_paragraph_style(
    sheet: &mut StyleSheet,
    name: &str,
    block: BlockProperties,
    character: CharacterProperties,
) -> StyleId {
    let id: StyleId = name.into();
    sheet
        .insert_block_style(
            BlockStyle {
                id: id.clone(),
                based_on: Some(sheet.base_paragraph.clone()),
                next_paragraph_style: None,
                role: BlockRole::Paragraph,
                character,
                block,
            },
            StyleDefinitionMetadata::generated(name),
        )
        .unwrap();
    id
}

fn resolve_fixture_styles(
    text: &str,
    blocks: &[Block],
    sheet: &StyleSheet,
) -> DocumentLayoutStyles {
    let document_style = DocumentStyleAssignment::new(sheet.base_paragraph.clone());
    DocumentLayoutStyles::resolve_input(DocumentStyleInput {
        text,
        blocks,
        style_spans: &[],
        style_sheet: sheet,
        document_style: &document_style,
    })
    .unwrap()
}

fn assert_height_close(actual: f64, expected: f64) {
    assert!(
        (actual - expected).abs() <= expected.abs().max(1.0) * 1.0e-6,
        "expected height {expected}, got {actual}"
    );
}

#[test]
fn partial_snapshot_globalizes_cluster_bounds_with_their_visual_row() {
    let document = Document::new("zero\none\ntwo");
    let mut engine = LayoutEngine::new(crate::layout::MockTextMeasurementProvider::new());
    let view = ViewLayout::new(200.0, 100.0);
    let region = lay_out_regional_line(&mut engine, &document, &view, 2);
    let relative_row = region.lines()[0].rows()[0].clone();
    assert!(!relative_row.clusters.is_empty());

    let mut height_index = ViewHeightIndex::new_estimated(document.line_count(), 40.0).unwrap();
    height_index
        .set_exact_height(2, region.lines()[0].height())
        .unwrap();
    let line_top = height_index.prefix_height(2).unwrap().height() as f32;
    let snapshot = partial_snapshot_from_region(&region, &height_index, 1.).unwrap();
    let positioned_row = &snapshot.rows[0];

    assert!((positioned_row.y - (relative_row.y + line_top)).abs() < 1.0e-5);
    assert!((positioned_row.baseline - (relative_row.baseline + line_top)).abs() < 1.0e-5);
    for (positioned, relative) in positioned_row.clusters.iter().zip(&relative_row.clusters) {
        assert!(
            (positioned.typographic_bounds.y - (relative.typographic_bounds.y + line_top))
                .abs()
                < 1.0e-5
        );
        assert!((positioned.ink_bounds.y - (relative.ink_bounds.y + line_top)).abs() < 1.0e-5);
    }
}

#[test]
fn partial_snapshot_height_refresh_moves_cluster_bounds_with_their_visual_row() {
    let document = Document::new("zero\none\ntwo");
    let mut engine = LayoutEngine::new(crate::layout::MockTextMeasurementProvider::new());
    let view = ViewLayout::new(200.0, 100.0);
    let visible_region = lay_out_regional_line(&mut engine, &document, &view, 2);

    let mut old_height_index =
        ViewHeightIndex::new_estimated(document.line_count(), 40.0).unwrap();
    old_height_index
        .set_exact_height(2, visible_region.lines()[0].height())
        .unwrap();
    let old_snapshot =
        partial_snapshot_from_region(&visible_region, &old_height_index, 1.).unwrap();

    let changed_region = lay_out_regional_line(&mut engine, &document, &view, 0);
    let mut new_height_index = old_height_index.clone();
    new_height_index
        .set_exact_height(0, changed_region.lines()[0].height())
        .unwrap();
    let old_start = old_snapshot.coverage.vertical_range().unwrap().start;
    let new_start = new_height_index.prefix_height(2).unwrap().height() as f32;
    let delta = new_start - old_start;
    assert!(delta.abs() > 1.0);

    let refreshed = refresh_partial_snapshot_after_height_change(
        Some(&old_snapshot),
        &changed_region,
        &new_height_index,
        0..1,
        LayoutRevision(99),
    )
    .unwrap()
    .unwrap();

    for (new_row, old_row) in refreshed.rows.iter().zip(old_snapshot.rows.iter()) {
        assert!((new_row.y - (old_row.y + delta)).abs() < 1.0e-5);
        assert!((new_row.baseline - (old_row.baseline + delta)).abs() < 1.0e-5);
        for (new_cluster, old_cluster) in new_row.clusters.iter().zip(&old_row.clusters) {
            assert!(
                (new_cluster.typographic_bounds.y - (old_cluster.typographic_bounds.y + delta))
                    .abs()
                    < 1.0e-5
            );
            assert!(
                (new_cluster.ink_bounds.y - (old_cluster.ink_bounds.y + delta)).abs() < 1.0e-5
            );
        }
    }
}

#[test]
fn wide_proportional_text_scrolls_without_mutating_document_geometry() {
    let document = Document::new("Wi".repeat(16));
    let mut engine = LayoutEngine::new(crate::layout::MockTextMeasurementProvider::new());
    let mut view = ViewLayout::new(80.0, 100.0);
    view.set_wrap(false);
    engine.relayout(&document, &mut view).unwrap();

    let snapshot = view.snapshot().unwrap();
    assert!(snapshot.rows[0].clusters[0].advance > snapshot.rows[0].clusters[1].advance);
    assert!(snapshot.content_width_is_exact);
    assert!(snapshot.content_width > snapshot.viewport_width);
    let maximum = view.maximum_viewport_left().unwrap();
    assert!(maximum > 0.0);
    let revision = snapshot.revision;
    let configuration = view.configuration_generation();
    let rows = snapshot.rows.clone();
    let provider_requests = engine.provider().request_calls();

    view.set_viewport_left(maximum / 2.0).unwrap();

    assert_eq!(view.viewport_left(), maximum / 2.0);
    assert_eq!(view.configuration_generation(), configuration);
    assert_eq!(view.snapshot().unwrap().revision, revision);
    assert_eq!(view.snapshot().unwrap().rows, rows);
    assert_eq!(engine.provider().request_calls(), provider_requests);

    view.set_viewport_left(f32::MAX).unwrap();
    assert_eq!(view.viewport_left(), maximum);
    view.set_viewport_left(-50.0).unwrap();
    assert_eq!(view.viewport_left(), 0.0);
}

#[test]
fn unwrapped_resize_preserves_then_clamps_scroll_after_exact_relayout() {
    let document = Document::new("W".repeat(40));
    let mut engine = LayoutEngine::new(crate::layout::MockTextMeasurementProvider::new());
    let mut view = ViewLayout::new(120.0, 100.0);
    view.set_wrap(false);
    engine.relayout(&document, &mut view).unwrap();
    let provider_requests = engine.provider().request_calls();
    let old_maximum = view.maximum_viewport_left().unwrap();
    assert!(old_maximum > 300.0);
    view.set_viewport_left(300.0).unwrap();

    view.resize(400.0, 100.0);
    assert_eq!(view.viewport_left(), 300.0);
    assert_eq!(view.maximum_viewport_left(), None);

    engine.relayout(&document, &mut view).unwrap();
    let resized_maximum = view.maximum_viewport_left().unwrap();
    assert!(resized_maximum < 300.0);
    assert_eq!(view.viewport_left(), resized_maximum);
    assert_eq!(engine.provider().request_calls(), provider_requests);

    let preserved = resized_maximum / 2.0;
    view.set_viewport_left(preserved).unwrap();
    engine.relayout(&document, &mut view).unwrap();
    assert_eq!(view.viewport_left(), preserved);
    assert_eq!(engine.provider().request_calls(), provider_requests);
}

#[test]
fn wrapped_overflow_remains_horizontally_scrollable_and_invalid_values_are_atomic() {
    let document = Document::new("W".repeat(24));
    let mut engine = LayoutEngine::new(crate::layout::MockTextMeasurementProvider::new());
    let mut view = ViewLayout::new(80.0, 100.0);
    view.set_wrap(false);
    engine.relayout(&document, &mut view).unwrap();
    view.set_viewport_left(20.0).unwrap();

    for invalid in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        assert_eq!(
            view.set_viewport_left(invalid),
            Err(LayoutError::InvalidGeometry)
        );
        assert_eq!(view.viewport_left(), 20.0);
    }

    view.set_wrap(true);
    assert_eq!(view.viewport_left(), 0.0);
    assert_eq!(view.maximum_viewport_left(), None);
    engine.relayout(&document, &mut view).unwrap();
    assert!(view.maximum_viewport_left().unwrap() > 30.0);
    view.set_viewport_left(30.0).unwrap();
    assert_eq!(view.viewport_left(), 30.0);

    view.set_wrap(false);
    assert_eq!(view.viewport_left(), 30.0);
}

#[test]
fn horizontal_scroll_state_is_independent_between_views() {
    let document = Document::new("Wi".repeat(20));
    let mut first_engine = LayoutEngine::new(crate::layout::MockTextMeasurementProvider::new());
    let mut second_engine =
        LayoutEngine::new(crate::layout::MockTextMeasurementProvider::new());
    let mut first = ViewLayout::new(100.0, 100.0);
    let mut second = ViewLayout::new(100.0, 100.0);
    first.set_wrap(false);
    second.set_wrap(false);
    first_engine.relayout(&document, &mut first).unwrap();
    second_engine.relayout(&document, &mut second).unwrap();
    assert_eq!(
        first.snapshot().unwrap().rows,
        second.snapshot().unwrap().rows
    );

    first.set_viewport_left(40.0).unwrap();

    assert_eq!(first.viewport_left(), 40.0);
    assert_eq!(second.viewport_left(), 0.0);
    assert_eq!(
        first.snapshot().unwrap().rows,
        second.snapshot().unwrap().rows
    );
}

#[test]
fn mixed_widths_and_sizes_control_row_metrics() {
    let document = Document::new("iiWW");
    let mut engine = LayoutEngine::new(crate::layout::MockTextMeasurementProvider::new());
    let mut view = ViewLayout::new(500.0, 200.0);
    let large = ResolvedTextStyle {
        size: 28.0,
        ..ResolvedTextStyle::default()
    };
    view.set_style_runs(vec![ShapeStyleRun {
        text_range: 2..4,
        style: large,
    }])
    .unwrap();

    engine.relayout(&document, &mut view).unwrap();
    let snapshot = view.snapshot().unwrap();
    let row = &snapshot.rows[0];
    assert_eq!(row.clusters.len(), 4);
    assert!(row.clusters[2].advance > row.clusters[0].advance * 3.5);
    assert!((row.ascent - 28.0 * 0.78).abs() < 0.001);
    assert!((row.descent - 28.0 * 0.22).abs() < 0.001);
    assert_eq!(row.baseline, row.y + row.ascent);
    assert!(
        row.clusters[2].typographic_bounds.height > row.clusters[0].typographic_bounds.height
    );
    assert!(row.clusters.iter().all(|cluster| {
        cluster
            .render_run
            .as_ref()
            .is_some_and(|run| run.metrics_generation == MetricsGeneration(1))
    }));
    let ink = row.ink_bounds().unwrap();
    assert!(ink.width >= row.width);
    assert!(ink.y <= row.baseline);
}

#[test]
fn default_row_advance_is_stable_and_tracks_its_measurement_dependencies() {
    let document = Document::new("styled text");
    let mut styles = DocumentLayoutStyles::resolve(document.projection()).unwrap();
    styles.whitespace_shaping_style.size = 17.0;
    styles.default_line_spacing = LineSpacing::Multiplier(1.5);
    styles.paragraphs[0].default_shaping_style.size = 34.0;
    let mut engine = LayoutEngine::new(crate::layout::MockTextMeasurementProvider::new());
    let mut view = ViewLayout::new(300.0, 100.0);
    engine
        .relayout_styled_text(
            document.id(),
            document.revision(),
            &document.owned_text(),
            styles.clone(),
            &mut view,
        )
        .unwrap();
    let base_advance = 17.0 * 1.12 * 1.5;
    assert!((view.snapshot().unwrap().default_row_advance - base_advance).abs() < 0.001);
    assert!((view.snapshot().unwrap().rows[0].height() - 34.0 * 1.12).abs() < 0.001);
    let requests = engine.provider().request_calls();

    // Wrapping, viewport size and the visible paragraph's font do not
    // change the ordinary paragraph basis or repeat its measurement.
    view.resize(60.0, 40.0);
    engine
        .relayout_styled_text(
            document.id(),
            document.revision(),
            &document.owned_text(),
            styles.clone(),
            &mut view,
        )
        .unwrap();
    assert_eq!(engine.provider().request_calls(), requests);
    assert!((view.snapshot().unwrap().default_row_advance - base_advance).abs() < 0.001);
    styles.paragraphs[0].default_shaping_style.size = 60.0;
    engine
        .relayout_styled_text(
            document.id(),
            document.revision(),
            &document.owned_text(),
            styles.clone(),
            &mut view,
        )
        .unwrap();
    assert!((view.snapshot().unwrap().default_row_advance - base_advance).abs() < 0.001);
    assert_eq!(engine.provider().request_calls(), requests + 1);

    view.set_scale(2.0).unwrap();
    engine
        .relayout_styled_text(
            document.id(),
            document.revision(),
            &document.owned_text(),
            styles.clone(),
            &mut view,
        )
        .unwrap();
    assert!((view.snapshot().unwrap().default_row_advance - base_advance * 2.0).abs() < 0.001);
    view.set_default_style(ResolvedTextStyle {
        size: 11.0,
        ..Default::default()
    })
    .unwrap();
    engine
        .relayout_styled_text(
            document.id(),
            document.revision(),
            &document.owned_text(),
            styles.clone(),
            &mut view,
        )
        .unwrap();
    assert!(
        (view.snapshot().unwrap().default_row_advance - 11.0 * 2.0 * 1.12 * 1.5).abs() < 0.001
    );
    let requests = engine.provider().request_calls();
    styles.default_line_spacing = LineSpacing::Multiplier(2.0);
    engine
        .relayout_styled_text(
            document.id(),
            document.revision(),
            &document.owned_text(),
            styles.clone(),
            &mut view,
        )
        .unwrap();
    assert!(
        (view.snapshot().unwrap().default_row_advance - 11.0 * 2.0 * 1.12 * 2.0).abs() < 0.001
    );
    assert_eq!(
        engine.provider().request_calls(),
        requests,
        "spacing reuses font metrics"
    );

    engine
        .provider_mut()
        .set_metrics_generation(MetricsGeneration(2));
    engine
        .relayout_styled_text(
            document.id(),
            document.revision(),
            &document.owned_text(),
            styles.clone(),
            &mut view,
        )
        .unwrap();
    assert_eq!(
        view.snapshot().unwrap().metrics_generation,
        MetricsGeneration(2)
    );
    assert_eq!(engine.provider().request_calls(), requests + 1);
    engine
        .provider_mut()
        .set_measurement_environment_id(MeasurementEnvironmentId(2));
    engine
        .relayout_styled_text(
            document.id(),
            document.revision(),
            &document.owned_text(),
            styles,
            &mut view,
        )
        .unwrap();
    assert_eq!(
        view.snapshot().unwrap().measurement_environment_id,
        MeasurementEnvironmentId(2)
    );
    assert_eq!(engine.provider().request_calls(), requests + 2);
}

#[test]
fn zero_exact_spacing_preserves_rows_and_a_cached_navigation_unit() {
    for text in ["", "first\nsecond"] {
        let document = Document::new(text);
        let mut styles = DocumentLayoutStyles::resolve(document.projection()).unwrap();
        styles.whitespace_shaping_style.size = 17.0;
        for paragraph in &mut styles.paragraphs {
            paragraph.line_spacing = LineSpacing::Exact(0.0);
        }
        let mut engine = LayoutEngine::new(crate::layout::MockTextMeasurementProvider::new());
        let mut view = ViewLayout::new(300.0, 100.0);
        let mut requests = None;
        for (spacing, expected) in [
            (LineSpacing::Exact(0.0), 17.0 * 1.12),
            (LineSpacing::Exact(9.0), 9.0),
            (LineSpacing::AtLeast(0.0), 17.0 * 1.12),
            (LineSpacing::Exact(0.0), 17.0 * 1.12),
        ] {
            styles.default_line_spacing = spacing;
            engine
                .relayout_styled_text(
                    document.id(),
                    document.revision(),
                    &document.owned_text(),
                    styles.clone(),
                    &mut view,
                )
                .unwrap();
            let snapshot = view.snapshot().unwrap();
            assert!((snapshot.default_row_advance - expected).abs() < 0.001);
            assert!(!snapshot.rows.is_empty());
            assert!(snapshot
                .rows
                .iter()
                .all(|row| row.line_advance == row.natural_height()));
            assert!(
                styles
                    .paragraphs
                    .iter()
                    .all(|paragraph| paragraph.line_spacing == LineSpacing::Exact(0.0)),
                "the display fallback must not rewrite authored zero spacing"
            );
            assert!(snapshot.total_height.is_finite() && snapshot.total_height > 0.0);
            let calls = engine.provider().request_calls();
            assert_eq!(
                *requests.get_or_insert(calls),
                calls,
                "spacing changes must reuse the measured default font"
            );
        }
    }
}

#[test]
fn default_row_advance_is_carried_through_regional_snapshots() {
    let document = Document::new("styled text");
    let mut styles = DocumentLayoutStyles::resolve(document.projection()).unwrap();
    styles.whitespace_shaping_style.size = 17.0;
    styles.default_line_spacing = LineSpacing::Multiplier(1.5);
    styles.paragraphs[0].default_shaping_style.size = 34.0;
    let mut engine = LayoutEngine::new(crate::layout::MockTextMeasurementProvider::new());
    let view = ViewLayout::new(300.0, 100.0);
    let line = 0..document.text_len();
    let configuration = view.capture_for_regional_layout_job(line.clone());
    let region = engine
        .layout_hard_line_region_cancellable(
            document.id(),
            document.revision(),
            &document.owned_text(),
            0,
            std::slice::from_ref(&line),
            0,
            1,
            document.text_len(),
            None,
            &styles,
            &configuration,
            &NeverCancelled,
        )
        .unwrap();
    let base_advance = 17.0 * 1.12 * 1.5;
    assert!((region.default_row_advance - base_advance).abs() < 0.001);
    let mut height_index = ViewHeightIndex::new_estimated(1, 20.0).unwrap();
    height_index
        .set_exact_height(0, region.lines[0].height())
        .unwrap();
    let snapshot = partial_snapshot_from_region(&region, &height_index, 1.).unwrap();
    assert!((snapshot.default_row_advance - base_advance).abs() < 0.001);
    let requests = engine.provider().request_calls();
    engine
        .layout_hard_line_region_cancellable(
            document.id(),
            document.revision(),
            &document.owned_text(),
            0,
            std::slice::from_ref(&line),
            0,
            1,
            document.text_len(),
            None,
            &styles,
            &configuration,
            &NeverCancelled,
        )
        .unwrap();
    assert_eq!(engine.provider().request_calls(), requests);
}

#[test]
fn markdown_block_styles_feed_shaping_without_view_configuration() {
    let document = Document::from_bytes(
        b"# Heading\nparagraph".to_vec(),
        Encoding::Utf8,
        Format::Markdown,
    )
    .unwrap();
    let mut engine = LayoutEngine::new(crate::layout::MockTextMeasurementProvider::new());
    let mut view = ViewLayout::new(500.0, 200.0);
    engine.relayout(&document, &mut view).unwrap();

    let snapshot = view.snapshot().unwrap();
    assert_eq!(
        snapshot.document_style_revision,
        Some(StyleSheetRevision(1))
    );
    assert!((snapshot.rows[0].ascent - 24.0 * 0.78).abs() < 0.001);
    assert!((snapshot.rows[1].ascent - 14.0 * 0.78).abs() < 0.001);
    assert_eq!(
        snapshot.rows[0].clusters[0].fallback_font.as_ref(),
        crate::document::DEFAULT_FONT_FAMILY
    );
}

#[test]
fn document_layout_uses_semantic_mac_hard_lines_while_raw_text_defaults_to_u000a() {
    let document = Document::from_bytes_with_file_format(
        b"alpha\nliteral\romega\ninside".to_vec(),
        Encoding::Utf8,
        Format::PlainText,
        FileFormat::Mac,
    )
    .unwrap();
    assert_eq!(document.owned_text(), "alpha\nliteral\nomega\ninside");
    assert_eq!(document.line_count(), 2);

    let mut engine = LayoutEngine::new(crate::layout::MockTextMeasurementProvider::new());
    let mut view = ViewLayout::new(1_000.0, 200.0);
    engine.relayout(&document, &mut view).unwrap();

    let snapshot = view.snapshot().unwrap();
    let first = document.line_start(0).unwrap()..document.line_end(0).unwrap();
    let second = document.line_start(1).unwrap()..document.line_end(1).unwrap();
    assert_eq!(snapshot.coverage.hard_lines(), 0..2);
    assert_eq!(snapshot.rows.len(), 2);
    assert_eq!(snapshot.rows[0].hard_line_range, first.clone());
    assert_eq!(snapshot.rows[1].hard_line_range, second.clone());
    assert!(snapshot.rows[0]
        .clusters
        .iter()
        .any(|cluster| cluster.text_range == (5..6)));
    let second_literal_lf = second.start + "omega".len();
    assert!(snapshot.rows[1]
        .clusters
        .iter()
        .any(|cluster| { cluster.text_range == (second_literal_lf..second_literal_lf + 1) }));

    let mut raw_view = ViewLayout::new(1_000.0, 200.0);
    let styles = DocumentLayoutStyles::resolve(document.projection()).unwrap();
    engine
        .relayout_styled_text(
            document.id(),
            document.revision(),
            &document.owned_text(),
            styles,
            &mut raw_view,
        )
        .unwrap();
    assert_eq!(raw_view.snapshot().unwrap().rows.len(), 4);
}

#[test]
fn explicit_view_shaping_overrides_can_be_cleared() {
    let document = Document::new("text");
    let mut engine = LayoutEngine::new(crate::layout::MockTextMeasurementProvider::new());
    let mut view = ViewLayout::new(500.0, 200.0);
    view.set_default_style(ResolvedTextStyle {
        font_families: vec!["View Override".to_owned()],
        size: 10.0,
        ..ResolvedTextStyle::default()
    })
    .unwrap();
    engine.relayout(&document, &mut view).unwrap();
    assert!((view.snapshot().unwrap().rows[0].ascent - 10.0 * 0.78).abs() < 0.001);
    assert_eq!(
        view.snapshot().unwrap().rows[0].clusters[0]
            .fallback_font
            .as_ref(),
        "View Override"
    );

    view.clear_default_style_override();
    engine.relayout(&document, &mut view).unwrap();
    assert!((view.snapshot().unwrap().rows[0].ascent - 14.0 * 0.78).abs() < 0.001);
    assert_eq!(
        view.snapshot().unwrap().rows[0].clusters[0]
            .fallback_font
            .as_ref(),
        crate::document::DEFAULT_FONT_FAMILY
    );
}

#[test]
fn paragraph_indents_wrap_alignment_and_resize_reuse_shaping() {
    let document = Document::new("ab cd ef gh ij");
    let mut sheet = StyleSheet::default();
    let paragraph_style = insert_paragraph_style(
        &mut sheet,
        "NarrowFirstLine",
        BlockProperties {
            first_line_indent: Some(60.0),
            leading_indent: Some(10.0),
            trailing_indent: Some(10.0),
            alignment: Some(ParagraphAlignment::Center),
            ..BlockProperties::default()
        },
        CharacterProperties::default(),
    );
    let blocks = [Block::new(
        41,
        0..document.text_len(),
        BlockKind::Paragraph,
        paragraph_style,
        None,
    )];
    let styles = resolve_fixture_styles(&document.owned_text(), &blocks, &sheet);
    let mut engine = LayoutEngine::new(crate::layout::MockTextMeasurementProvider::new());
    let mut view = ViewLayout::new(120.0, 300.0);
    engine
        .relayout_styled_text(
            document.id(),
            document.revision(),
            &document.owned_text(),
            styles.clone(),
            &mut view,
        )
        .unwrap();

    let rows = &view.snapshot().unwrap().rows;
    assert!(rows.len() >= 2);
    assert_eq!(rows[0].paragraph_id, Some(41));
    assert_eq!(rows[0].paragraph_content_x, 70.0);
    assert_eq!(rows[0].paragraph_content_width, 40.0);
    assert_eq!(rows[1].paragraph_content_x, 10.0);
    assert_eq!(rows[1].paragraph_content_width, 100.0);
    assert!(rows[0].clusters[0].x > rows[0].paragraph_content_x);
    let snapshot = view.snapshot().unwrap();
    for row in snapshot.rows.iter() {
        let y = row.y + row.height() / 2.;
        assert!(snapshot
            .row_selection_hit_test(LayoutPoint {
                x: row.paragraph_content_x - 2.01,
                y
            })
            .unwrap());
        assert!(!snapshot
            .row_selection_hit_test(LayoutPoint {
                x: row.paragraph_content_x - 2.,
                y
            })
            .unwrap());
        assert!(
            !snapshot
                .row_selection_hit_test(LayoutPoint {
                    x: row.clusters[0].x - 1.,
                    y
                })
                .unwrap(),
            "alignment space belongs to ordinary text placement"
        );
    }
    let centered_x = rows[0].clusters[0].x;
    let shape_calls = engine.provider().request_calls();

    let mut end_aligned = styles.clone();
    end_aligned.paragraphs[0].alignment = ParagraphAlignment::End;
    engine
        .relayout_styled_text(
            document.id(),
            document.revision(),
            &document.owned_text(),
            end_aligned.clone(),
            &mut view,
        )
        .unwrap();
    assert_eq!(engine.provider().request_calls(), shape_calls);
    assert!(view.snapshot().unwrap().rows[0].clusters[0].x > centered_x);

    view.resize(150.0, 300.0);
    engine
        .relayout_styled_text(
            document.id(),
            document.revision(),
            &document.owned_text(),
            end_aligned,
            &mut view,
        )
        .unwrap();
    assert_eq!(engine.provider().request_calls(), shape_calls);
    assert_eq!(view.snapshot().unwrap().usable_width, 150.0);
    let snapshot = view.snapshot().unwrap();
    for row in snapshot.rows.iter() {
        let y = row.y + row.height() / 2.;
        assert!(snapshot
            .row_selection_hit_test(LayoutPoint {
                x: row.paragraph_content_x - 3.,
                y
            })
            .unwrap());
        assert!(!snapshot
            .row_selection_hit_test(LayoutPoint {
                x: row.paragraph_content_x - 1.,
                y
            })
            .unwrap());
    }
    assert_eq!(engine.provider().request_calls(), shape_calls);
}

#[test]
fn mixed_paragraph_spacing_line_rules_and_empty_style_are_exact() {
    let text = "a\nb\n";
    let document = Document::new(text);
    let mut sheet = StyleSheet::default();
    let doubled = insert_paragraph_style(
        &mut sheet,
        "Doubled",
        BlockProperties {
            margin_top: Some(3.0),
            margin_bottom: Some(4.0),
            line_spacing: Some(LineSpacing::Multiplier(2.0)),
            ..BlockProperties::default()
        },
        CharacterProperties::default(),
    );
    let minimum = insert_paragraph_style(
        &mut sheet,
        "Minimum",
        BlockProperties {
            margin_top: Some(5.0),
            margin_bottom: Some(6.0),
            line_spacing: Some(LineSpacing::AtLeast(40.0)),
            ..BlockProperties::default()
        },
        CharacterProperties::default(),
    );
    let empty = insert_paragraph_style(
        &mut sheet,
        "EmptyExact",
        BlockProperties {
            margin_top: Some(7.0),
            margin_bottom: Some(8.0),
            line_spacing: Some(LineSpacing::Exact(9.0)),
            first_line_indent: Some(11.0),
            ..BlockProperties::default()
        },
        CharacterProperties {
            size: Some(20.0.into()),
            ..CharacterProperties::default()
        },
    );
    let blocks = [
        Block::new(1, 0..1, BlockKind::Paragraph, doubled, None),
        Block::new(2, 2..3, BlockKind::Paragraph, minimum, None),
        Block::new(3, 4..4, BlockKind::Paragraph, empty, None),
    ];
    let styles = resolve_fixture_styles(text, &blocks, &sheet);
    let mut engine = LayoutEngine::new(crate::layout::MockTextMeasurementProvider::new());
    let mut view = ViewLayout::new(200.0, 300.0);
    engine
        .relayout_styled_text(document.id(), document.revision(), text, styles, &mut view)
        .unwrap();

    let snapshot = view.snapshot().unwrap();
    let rows = &snapshot.rows;
    assert_eq!(rows.len(), 3);
    let natural_14 = 14.0 * 1.12;
    assert!((rows[0].y - 3.0).abs() < 0.001);
    assert!((rows[0].line_advance - natural_14 * 2.0).abs() < 0.001);
    assert!((rows[1].y - (3.0 + natural_14 * 2.0 + 5.0)).abs() < 0.001);
    assert_eq!(rows[1].line_advance, 40.0);
    assert!((rows[2].y - (rows[1].y + 40.0 + 7.0)).abs() < 0.001);
    assert_eq!(rows[2].line_advance, 9.0);
    assert!((rows[2].ascent - 20.0 * 0.78).abs() < 0.001);
    assert_eq!(rows[2].paragraph_content_x, 11.0);
    assert_eq!(rows[2].carets[0].x, 11.0);
    assert!(
        (snapshot.total_height - (rows[2].y + rows[2].natural_height() + 8.0)).abs() < 0.001
    );
    let second_line_y = f64::from(rows[1].y);
    let third_line_y = f64::from(rows[2].y);
    let total_height = f64::from(snapshot.total_height);
    let indexed_total = view.content_height();
    assert!(indexed_total.is_exact());
    assert_height_close(indexed_total.height(), total_height);
    let first_prefix = view.hard_line_prefix_height(1).unwrap();
    assert!(first_prefix.is_exact());
    assert_height_close(first_prefix.height(), second_line_y);
    let tail = view.hard_line_range_height(1..3).unwrap();
    assert!(tail.is_exact());
    assert_height_close(tail.height(), total_height - second_line_y);
    assert_eq!(
        view.hard_line_at_y(third_line_y)
            .unwrap()
            .unwrap()
            .hard_line(),
        2
    );
}

#[test]
fn logical_start_and_end_alignment_follow_paragraph_direction() {
    let text = "ab\nab";
    let document = Document::new(text);
    let mut sheet = StyleSheet::default();
    let rtl_start = insert_paragraph_style(
        &mut sheet,
        "RtlStart",
        BlockProperties {
            alignment: Some(ParagraphAlignment::Start),
            base_direction: Some(WritingDirection::RightToLeft),
            ..BlockProperties::default()
        },
        CharacterProperties::default(),
    );
    let rtl_end = insert_paragraph_style(
        &mut sheet,
        "RtlEnd",
        BlockProperties {
            alignment: Some(ParagraphAlignment::End),
            base_direction: Some(WritingDirection::RightToLeft),
            ..BlockProperties::default()
        },
        CharacterProperties::default(),
    );
    let blocks = [
        Block::new(10, 0..2, BlockKind::Paragraph, rtl_start, None),
        Block::new(11, 3..5, BlockKind::Paragraph, rtl_end, None),
    ];
    let styles = resolve_fixture_styles(text, &blocks, &sheet);
    let mut engine = LayoutEngine::new(crate::layout::MockTextMeasurementProvider::new());
    let mut view = ViewLayout::new(100.0, 100.0);
    engine
        .relayout_styled_text(document.id(), document.revision(), text, styles, &mut view)
        .unwrap();
    let rows = &view.snapshot().unwrap().rows;
    assert!(rows.iter().flat_map(|row| &row.clusters).all(|cluster| {
        cluster.bidi_level == 2
    }), "natural Latin runs retain left-to-right order at embedding level 2 inside an RTL paragraph");
    assert!(rows[0].clusters[0].x > rows[1].clusters[0].x);
    assert_eq!(rows[1].clusters[0].x, 0.0);
}

#[test]
fn paragraph_base_direction_participates_in_the_shaping_cache_key() {
    let text = "ab";
    let document = Document::new(text);
    let mut sheet = StyleSheet::default();
    let left_to_right = insert_paragraph_style(
        &mut sheet,
        "LeftToRight",
        BlockProperties {
            base_direction: Some(WritingDirection::LeftToRight),
            ..BlockProperties::default()
        },
        CharacterProperties::default(),
    );
    let right_to_left = insert_paragraph_style(
        &mut sheet,
        "RightToLeft",
        BlockProperties {
            base_direction: Some(WritingDirection::RightToLeft),
            ..BlockProperties::default()
        },
        CharacterProperties::default(),
    );
    let block = |style| Block::new(1, 0..2, BlockKind::Paragraph, style, None);
    let left_styles = resolve_fixture_styles(text, &[block(left_to_right)], &sheet);
    let right_styles = resolve_fixture_styles(text, &[block(right_to_left)], &sheet);
    let mut engine = LayoutEngine::new(crate::layout::MockTextMeasurementProvider::new());
    let mut view = ViewLayout::new(100.0, 100.0);

    engine
        .relayout_styled_text(
            document.id(),
            document.revision(),
            text,
            left_styles,
            &mut view,
        )
        .unwrap();
    assert_eq!(engine.provider().request_calls(), 1);
    assert!(view.snapshot().unwrap().rows[0]
        .clusters
        .iter()
        .all(|cluster| cluster.bidi_level == 0));

    engine
        .relayout_styled_text(
            document.id(),
            document.revision(),
            text,
            right_styles,
            &mut view,
        )
        .unwrap();
    assert_eq!(engine.provider().request_calls(), 2);
    assert!(view.snapshot().unwrap().rows[0]
        .clusters
        .iter()
        .all(|cluster| cluster.bidi_level == 2));
}

#[test]
fn wrapping_uses_word_boundaries_and_overflows_an_indivisible_word() {
    let (_document, _engine, view) = lay_out("one two", 55.0);
    let rows = &view.snapshot().unwrap().rows;
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].text_range, 0..4);

    let (document, _engine, view) = lay_out("indivisibleword next", 35.0);
    let rows = &view.snapshot().unwrap().rows;
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].text_range, 0.."indivisibleword ".len());
    assert_eq!(rows[1].text_range.end, document.text_len());
    assert!(rows[0].width > view.snapshot().unwrap().usable_width);
}

#[test]
fn unicode_line_break_opportunities_follow_uax14() {
    let control = LayoutRunControl::synchronous(&NeverCancelled);

    let nbsp = unicode_line_break_opportunities("a\u{00a0}b c", 10, &control).unwrap();
    assert_eq!(nbsp, BTreeSet::from([15, 16]));

    let word_joiner = unicode_line_break_opportunities("a\u{2060}b c", 20, &control).unwrap();
    assert_eq!(word_joiner, BTreeSet::from([26, 27]));

    let zero_width_space =
        unicode_line_break_opportunities("ab\u{200b}cd", 30, &control).unwrap();
    assert_eq!(zero_width_space, BTreeSet::from([35, 37]));

    let cjk =
        unicode_line_break_opportunities("\u{4e2d}\u{6587}\u{6d4b}\u{8bd5}", 40, &control)
            .unwrap();
    assert_eq!(cjk, BTreeSet::from([43, 46, 49, 52]));

    let closing_punctuation =
        unicode_line_break_opportunities("\u{4e2d}\u{ff0c}\u{6587}", 50, &control).unwrap();
    assert_eq!(closing_punctuation, BTreeSet::from([56, 59]));

    let opening_punctuation =
        unicode_line_break_opportunities("\u{4e2d}\u{ff08}\u{6587}", 60, &control).unwrap();
    assert_eq!(opening_punctuation, BTreeSet::from([63, 69]));

    let ascii_punctuation =
        unicode_line_break_opportunities("word,word word-word", 70, &control).unwrap();
    assert!(!ascii_punctuation.contains(&75));
    assert!(ascii_punctuation.contains(&80));
    assert!(ascii_punctuation.contains(&85));
}

fn unicode_line_break_opportunities(
    line: &str,
    origin: usize,
    control: &LayoutRunControl<'_>,
) -> Result<BTreeSet<usize>, LayoutComputationError> {
    line_break_opportunities(line, origin, WrapBreakState::new(false), control)
}

#[test]
fn long_unicode_line_break_scan_observes_cancellation_batches() {
    struct CancelAfterTwoChecks(std::cell::Cell<usize>);

    impl LayoutCancellationProbe for CancelAfterTwoChecks {
        fn is_cancelled(&self) -> bool {
            let checks = self.0.get();
            self.0.set(checks + 1);
            checks >= 2
        }
    }

    let cancellation = CancelAfterTwoChecks(std::cell::Cell::new(0));
    let control = LayoutRunControl::cancellable(&cancellation);
    let line = "\u{4e2d}".repeat(CANCELLATION_CLUSTER_BATCH * 4);

    assert_eq!(
        unicode_line_break_opportunities(&line, 0, &control),
        Err(LayoutComputationError::Cancelled)
    );
    assert_eq!(cancellation.0.get(), 3);
}

#[test]
fn unicode_word_wrap_honors_glue_joiners_and_punctuation() {
    let (_document, _engine, nbsp_view) = lay_out("a\u{00a0}b c", 29.0);
    assert_eq!(nbsp_view.snapshot().unwrap().rows[0].text_range, 0..5);

    let (_document, _engine, word_joiner_view) = lay_out("a\u{2060}b c", 22.0);
    assert_eq!(
        word_joiner_view.snapshot().unwrap().rows[0].text_range,
        0..6
    );

    let (_document, _engine, zero_width_space_view) = lay_out("ab\u{200b}cd", 32.0);
    assert_eq!(
        zero_width_space_view.snapshot().unwrap().rows[0].text_range,
        0..5
    );

    let (_document, _engine, cjk_view) = lay_out("\u{4e2d}\u{6587}\u{6d4b}\u{8bd5}", 51.0);
    assert_eq!(cjk_view.snapshot().unwrap().rows[0].text_range, 0..6);

    let (_document, _engine, closing_view) = lay_out("\u{4e2d}\u{ff0c}\u{6587}", 40.0);
    assert_eq!(closing_view.snapshot().unwrap().rows[0].text_range, 0..6);

    let (_document, _engine, opening_view) = lay_out("\u{4e2d}\u{ff08}\u{6587}", 40.0);
    assert_eq!(opening_view.snapshot().unwrap().rows[0].text_range, 0..3);

    let (_document, _engine, comma_view) = lay_out("word,word", 75.0);
    assert_eq!(comma_view.snapshot().unwrap().rows[0].text_range, 0..9);
}

#[test]
fn overflowing_word_never_splits_a_shaper_ligature() {
    let (_document, _engine, view) = lay_out("fix", 1.0);
    let first_row = &view.snapshot().unwrap().rows[0];

    assert_eq!(first_row.text_range, 0..3);
    assert_eq!(first_row.clusters.len(), 2);
}

#[test]
fn unicode_rewrap_reuses_shaping_and_matches_fresh_layout() {
    let text = "prefix \u{4e2d}\u{ff08}\u{6587} ab\u{200b}cd a\u{00a0}b suffix";
    let (document, mut engine, mut view) = lay_out(text, 500.0);
    let shape_calls = engine.provider().request_calls();

    view.resize(75.0, 400.0);
    engine.relayout(&document, &mut view).unwrap();
    assert_eq!(engine.provider().request_calls(), shape_calls);
    let resized_ranges: Vec<_> = view
        .snapshot()
        .unwrap()
        .rows
        .iter()
        .map(|row| row.text_range.clone())
        .collect();

    let (_fresh_document, _fresh_engine, fresh_view) = lay_out(text, 75.0);
    let fresh_ranges: Vec<_> = fresh_view
        .snapshot()
        .unwrap()
        .rows
        .iter()
        .map(|row| row.text_range.clone())
        .collect();
    assert_eq!(resized_ranges, fresh_ranges);
}

#[test]
fn resize_rewraps_without_reshaping() {
    let (document, mut engine, mut view) = lay_out("alpha beta gamma delta", 300.0);
    let calls = engine.provider().request_calls();
    let original_rows = view.snapshot().unwrap().rows.len();
    assert_eq!(original_rows, 1);
    assert!(view.content_height().is_exact());
    let hard_line_count = view.height_index_statistics().hard_line_count();

    view.resize(55.0, 200.0);
    assert_eq!(
        view.height_index_statistics().hard_line_count(),
        hard_line_count
    );
    assert!(!view.content_height().is_exact());
    engine.relayout(&document, &mut view).unwrap();
    assert!(view.snapshot().unwrap().rows.len() > original_rows);
    assert_eq!(engine.provider().request_calls(), calls);
    assert!(view.content_height().is_exact());
    let exact_height = view.content_height();

    view.resize(55.0, 800.0);
    assert_eq!(view.content_height(), exact_height);
    engine.relayout(&document, &mut view).unwrap();
    assert_eq!(engine.provider().request_calls(), calls);
}

#[test]
fn height_only_resize_keeps_full_snapshot_measurements_during_regional_install() {
    let (document, mut engine, mut view) = lay_out("one\ntwo\nthree", 200.0);
    let measured_height = view.content_height();
    assert!(measured_height.is_exact());

    view.resize(200.0, 20.0);
    let region = lay_out_regional_line(&mut engine, &document, &view, 0);
    let prepared = view.prepare_layout_job_region(region).unwrap();
    assert_eq!(prepared.height_index.total_extent(), measured_height);
    assert!(prepared.height_index.prefix_height(3).unwrap().is_exact());
}

#[test]
fn style_and_metrics_changes_invalidate_certainty_without_losing_line_count() {
    let (document, mut engine, mut view) = lay_out("one\ntwo\nthree", 200.0);
    assert!(view.content_height().is_exact());
    assert_eq!(view.height_index_statistics().hard_line_count(), 3);

    view.set_default_style(ResolvedTextStyle {
        size: 20.0,
        ..ResolvedTextStyle::default()
    })
    .unwrap();
    assert_eq!(view.height_index_statistics().hard_line_count(), 3);
    assert!(!view.content_height().is_exact());
    engine.relayout(&document, &mut view).unwrap();
    assert!(view.content_height().is_exact());

    view.invalidate_text_metrics();
    assert_eq!(view.height_index_statistics().hard_line_count(), 3);
    assert!(!view.content_height().is_exact());
    engine
        .provider_mut()
        .set_metrics_generation(MetricsGeneration(2));
    engine.relayout(&document, &mut view).unwrap();
    assert!(view.content_height().is_exact());
}

#[test]
fn hard_line_count_changes_reconcile_by_splice_before_exact_publication() {
    let (mut document, mut engine, mut view) = lay_out("one\ntwo\nthree", 200.0);
    assert_eq!(view.height_index_statistics().hard_line_count(), 3);

    document.insert(4, "inserted\nlines\n").unwrap();
    engine.relayout(&document, &mut view).unwrap();
    assert_eq!(view.height_index_statistics().hard_line_count(), 5);
    assert!(view.content_height().is_exact());
    assert_height_close(
        view.content_height().height(),
        f64::from(view.snapshot().unwrap().total_height),
    );

    document.delete(3..19).unwrap();
    engine.relayout(&document, &mut view).unwrap();
    let expected_count = document
        .owned_text()
        .bytes()
        .filter(|byte| *byte == b'\n')
        .count()
        + 1;
    assert_eq!(
        view.height_index_statistics().hard_line_count(),
        expected_count
    );
    assert!(view.content_height().is_exact());
}

#[test]
fn unchanged_hard_line_reuses_shape_after_document_edit() {
    let (mut document, mut engine, mut view) = lay_out("alpha\nbeta", 400.0);
    assert_eq!(engine.provider().request_calls(), 2);
    document.insert(document.text_len(), "!").unwrap();
    engine.relayout(&document, &mut view).unwrap();
    assert_eq!(engine.provider().request_calls(), 3);
    assert_eq!(view.snapshot().unwrap().rows.len(), 2);
}

#[test]
fn grapheme_clusters_never_split_during_narrow_wrap() {
    let family = "👩‍👩‍👧‍👦";
    let text = format!("a{family}b");
    let (_document, _engine, view) = lay_out(&text, 1.0);
    let snapshot = view.snapshot().unwrap();
    assert_eq!(snapshot.rows.len(), 3);
    assert_eq!(snapshot.rows[1].text_range, 1..1 + family.len());
    assert_eq!(snapshot.rows[1].clusters.len(), 1);
}

#[test]
fn character_hit_testing_contains_both_halves_of_proportional_unicode_and_rtl_cells() {
    let (_document, engine, view) = lay_out("Wi e\u{301} 👩‍💻 אב\n\nlast", 500.0);
    let snapshot = view.snapshot().unwrap();
    let shapes = engine.provider().request_calls();
    for row in snapshot.rows.iter() {
        for cluster in &row.clusters {
            for fraction in [0.1, 0.9] {
                let point = LayoutPoint {
                    x: cluster.x + cluster.advance * fraction,
                    y: row.y + 1.0,
                };
                let hit = snapshot.hit_test_character(point).unwrap();
                assert_eq!(
                    hit.text_offset, cluster.text_range.start,
                    "{cluster:?}, fraction {fraction}"
                );
                assert_eq!(hit.affinity, BoundaryAffinity::Downstream);
            }
        }
    }
    let empty = &snapshot.rows[1];
    let point = LayoutPoint {
        x: 200.0,
        y: empty.y + 1.0,
    };
    assert_eq!(snapshot.hit_test_character(point), snapshot.hit_test(point));
    assert_eq!(
        engine.provider().request_calls(),
        shapes,
        "hit testing reuses the exact snapshot"
    );
    assert_eq!(
        snapshot.hit_test_character(LayoutPoint {
            x: f32::NAN,
            y: 1.0
        }),
        Err(LayoutError::InvalidGeometry)
    );
}

#[test]
fn character_hit_testing_keeps_ligature_targets_on_their_containing_cluster() {
    let (_document, _engine, view) = lay_out("office", 500.0);
    let snapshot = view.snapshot().unwrap();
    let cluster = snapshot.rows[0]
        .clusters
        .iter()
        .find(|cluster| cluster.text_range == (1..4))
        .unwrap();
    let point = LayoutPoint {
        x: cluster.x + cluster.advance * 0.9,
        y: snapshot.rows[0].y + 1.0,
    };
    assert_eq!(snapshot.hit_test_character(point).unwrap().text_offset, 1);
    assert_eq!(
        snapshot.hit_test(point).unwrap().text_offset,
        4,
        "insertion still uses the closest boundary"
    );

    // A provider that exposes internal ligature stops makes those logical
    // graphemes individually targetable, without evenly splitting glyphs.
    let mut split = snapshot.clone();
    let row = &mut Arc::make_mut(&mut split.rows)[0];
    for (offset, fraction) in [(2, 0.25), (3, 0.6)] {
        row.carets.push(PositionedCaret {
            point: CaretStop {
                text_offset: offset,
                affinity: BoundaryAffinity::Downstream,
            },
            x: cluster.x + cluster.advance * fraction,
            row_index: 0,
        });
    }
    for (fraction, expected) in [(0.1, 1), (0.5, 2), (0.9, 3)] {
        assert_eq!(
            split
                .hit_test_character(LayoutPoint {
                    x: cluster.x + cluster.advance * fraction,
                    ..point
                })
                .unwrap()
                .text_offset,
            expected
        );
    }
}

#[test]
fn caret_hit_testing_round_trips_and_ligature_has_fallback_geometry() {
    let (_document, _engine, view) = lay_out("office אב", 500.0);
    let snapshot = view.snapshot().unwrap();
    let start = snapshot
        .caret_point(0, BoundaryAffinity::Downstream)
        .unwrap();
    let geometry = snapshot.caret_geometry(start).unwrap();
    let hit = snapshot
        .hit_test(LayoutPoint {
            x: geometry.rect.x,
            y: geometry.rect.y + 1.0,
        })
        .unwrap();
    assert_eq!(hit.text_offset, 0);
    assert_eq!(
        snapshot.caret_geometry(hit).unwrap().rect.x,
        geometry.rect.x
    );

    let rtl_run_start = "office ".len();
    let rtl = snapshot
        .caret_point(rtl_run_start, BoundaryAffinity::Downstream)
        .unwrap();
    let rtl_geometry = snapshot.caret_geometry(rtl).unwrap();
    let rtl_hit = snapshot
        .hit_test(LayoutPoint {
            x: rtl_geometry.rect.x,
            y: rtl_geometry.rect.y + 1.0,
        })
        .unwrap();
    assert_eq!(rtl_hit, rtl);

    // Mock shaping presents "ffi" as one visual cluster. Offset two is a
    // valid logical grapheme boundary but not a visual caret stop.
    assert_eq!(
        snapshot.caret_point(2, BoundaryAffinity::Downstream),
        Err(LayoutError::NotACaretStop { text_offset: 2 })
    );
    let fallback = snapshot
        .logical_endpoint_geometry(2, BoundaryAffinity::Downstream)
        .unwrap();
    assert!(fallback.is_cluster_fallback);
    assert!(fallback.rect.width > 0.0);
}

#[test]
fn provider_bidi_levels_produce_visual_order() {
    let (_document, _engine, view) = lay_out("aאבb", 500.0);
    let clusters = &view.snapshot().unwrap().rows[0].clusters;
    assert_eq!(clusters.len(), 4);
    assert_eq!(clusters[0].text_range, 0..1);
    assert_eq!(clusters[1].text_range, 3..5);
    assert_eq!(clusters[2].text_range, 1..3);
    assert_eq!(clusters[3].text_range, 5..6);
}

#[test]
fn selection_geometry_preserves_bidi_gaps_in_visual_order() {
    let (document, _engine, view) = lay_out("aאבb", 500.0);
    let range = TextRange::new(
        document.text_point(0).unwrap(),
        document.text_point(3).unwrap(),
    )
    .unwrap();
    let rectangles = view
        .snapshot()
        .unwrap()
        .selection_rectangles(range, BoundaryAffinity::Downstream)
        .unwrap();

    assert_eq!(rectangles.len(), 2);
    assert_eq!(rectangles[0].row_index, 0);
    assert_eq!(rectangles[1].row_index, 0);
    assert!(rectangles[0].rect.x + rectangles[0].rect.width < rectangles[1].rect.x);
}

#[test]
fn selection_geometry_spans_wrapped_rows_and_respects_mixed_metrics() {
    let (document, _engine, view) = lay_out("ab cd ef gh", 20.0);
    assert!(view.snapshot().unwrap().rows.len() > 1);
    let range = TextRange::new(
        document.text_point(1).unwrap(),
        document.text_point(7).unwrap(),
    )
    .unwrap();
    let rectangles = view
        .snapshot()
        .unwrap()
        .selection_rectangles(range, BoundaryAffinity::Downstream)
        .unwrap();
    assert!(rectangles.len() > 1);
    assert!(rectangles.windows(2).all(|pair| {
        pair[0].row_index < pair[1].row_index
            || (pair[0].row_index == pair[1].row_index && pair[0].rect.x <= pair[1].rect.x)
    }));
    assert!(rectangles
        .iter()
        .all(|rectangle| rectangle.rect.width > 0.0));

    let document = Document::new("iiWW");
    let mut engine = LayoutEngine::new(crate::layout::MockTextMeasurementProvider::new());
    let mut view = ViewLayout::new(500.0, 200.0);
    view.set_style_runs(vec![ShapeStyleRun {
        text_range: 2..4,
        style: ResolvedTextStyle {
            size: 28.0,
            ..ResolvedTextStyle::default()
        },
    }])
    .unwrap();
    engine.relayout(&document, &mut view).unwrap();
    let range = TextRange::new(
        document.text_point(0).unwrap(),
        document.text_point(document.text_len()).unwrap(),
    )
    .unwrap();
    let rectangles = view
        .snapshot()
        .unwrap()
        .selection_rectangles(range, BoundaryAffinity::Downstream)
        .unwrap();
    assert_eq!(rectangles.len(), 2);
    assert!(rectangles[0].rect.height < rectangles[1].rect.height);
    assert!(rectangles[0].rect.y > rectangles[1].rect.y);
}

#[test]
fn empty_selection_uses_caret_or_indivisible_cluster_geometry() {
    let (document, _engine, view) = lay_out("office", 500.0);
    let snapshot = view.snapshot().unwrap();

    let ordinary = document.text_point(0).unwrap();
    let ordinary = TextRange::new(ordinary, ordinary).unwrap();
    let caret = snapshot
        .selection_rectangles(ordinary, BoundaryAffinity::Downstream)
        .unwrap();
    assert_eq!(caret.len(), 1);
    assert_eq!(caret[0].rect.width, 0.0);

    let inside_ligature = document.text_point(2).unwrap();
    let inside_ligature = TextRange::new(inside_ligature, inside_ligature).unwrap();
    let fallback = snapshot
        .selection_rectangles(inside_ligature, BoundaryAffinity::Downstream)
        .unwrap();
    assert_eq!(fallback.len(), 1);
    assert!(fallback[0].rect.width > 0.0);
}

#[test]
fn selected_hard_line_boundary_has_explicit_geometry() {
    let (document, _engine, view) = lay_out("a\nb", 500.0);
    let hard_break = TextRange::new(
        document.text_point(1).unwrap(),
        document.text_point(2).unwrap(),
    )
    .unwrap();
    let rectangles = view
        .snapshot()
        .unwrap()
        .selection_rectangles(hard_break, BoundaryAffinity::Downstream)
        .unwrap();

    assert_eq!(rectangles.len(), 1);
    assert_eq!(rectangles[0].row_index, 0);
    assert_eq!(rectangles[0].rect.width, 0.0);
    assert!(rectangles[0].rect.height > 0.0);
}

#[test]
fn selection_geometry_strictly_checks_document_revision_and_graphemes() {
    let (mut document, _engine, view) = lay_out("a\u{301}b", 500.0);
    let snapshot = view.snapshot().unwrap().clone();
    let other = Document::new("a\u{301}b");
    let other_range = TextRange::new(
        other.text_point(0).unwrap(),
        other.text_point(other.text_len()).unwrap(),
    )
    .unwrap();
    assert_eq!(
        snapshot.selection_rectangles(other_range, BoundaryAffinity::Downstream),
        Err(LayoutError::WrongDocument)
    );

    let boundary = document.text_point("a\u{301}".len()).unwrap();
    let range = TextRange::new(boundary, boundary).unwrap();
    document.insert(document.text_len(), "c").unwrap();
    let stale_range = TextRange::new(
        document.text_point(0).unwrap(),
        document.text_point(document.text_len()).unwrap(),
    )
    .unwrap();
    assert_eq!(
        snapshot.selection_rectangles(stale_range, BoundaryAffinity::Downstream),
        Err(LayoutError::WrongDocumentRevision)
    );

    let mut missing_boundary = snapshot.clone();
    missing_boundary
        .grapheme_boundaries
        .retain(|offset| *offset != boundary.offset());
    assert_eq!(
        missing_boundary.selection_rectangles(range, BoundaryAffinity::Downstream),
        Err(LayoutError::InvalidGraphemeBoundary {
            text_offset: boundary.offset(),
        })
    );
    assert!(document.text_point(1).is_err());
}

#[test]
fn empty_and_trailing_hard_lines_have_real_geometry() {
    let (_document, _engine, view) = lay_out("\n\n", 100.0);
    let snapshot = view.snapshot().unwrap();
    assert_eq!(snapshot.rows.len(), 3);
    assert_eq!(snapshot.rows[0].text_range, 0..0);
    assert_eq!(snapshot.rows[1].text_range, 1..1);
    assert_eq!(snapshot.rows[2].text_range, 2..2);
    assert!(snapshot.rows.iter().all(|row| row.height() > 0.0));
    assert!(snapshot.rows.iter().all(|row| row.carets.len() == 2));
    assert!(snapshot.total_height > 0.0);
    for row in snapshot.rows.iter() {
        let caret = snapshot.stamp(row.carets[0].point);
        let geometry = snapshot.caret_geometry(caret).unwrap();
        let hit = snapshot
            .hit_test(LayoutPoint {
                x: geometry.rect.x,
                y: geometry.rect.y + geometry.rect.height * 0.5,
            })
            .unwrap();
        assert_eq!(hit.text_offset, caret.text_offset);
        assert_eq!(
            snapshot.caret_geometry(hit).unwrap().rect.x,
            geometry.rect.x
        );
    }
}

#[test]
fn extremely_long_line_is_shaped_in_bounded_fragments() {
    let document = Document::new("x".repeat(10_000));
    let mut engine = LayoutEngine::new(crate::layout::MockTextMeasurementProvider::new());
    let mut view = ViewLayout::new(100.0, 200.0);
    view.set_wrap(false);
    engine.relayout(&document, &mut view).unwrap();
    assert_eq!(engine.provider().batch_calls(), 1);
    assert_eq!(engine.provider().request_calls(), 3);
    assert_eq!(view.snapshot().unwrap().rows.len(), 1);
    assert_eq!(view.snapshot().unwrap().rows[0].clusters.len(), 10_000);

    view.resize(50.0, 200.0);
    engine.relayout(&document, &mut view).unwrap();
    assert_eq!(engine.provider().request_calls(), 3);
}

#[test]
fn ligature_crossing_a_nominal_fragment_boundary_matches_regional_and_cache_hits() {
    struct Cancelled;

    impl LayoutCancellationProbe for Cancelled {
        fn is_cancelled(&self) -> bool {
            true
        }
    }

    let mut text = "x".repeat(MAX_SHAPE_FRAGMENT_BYTES - 1);
    text.push_str("fitail");
    let document = Document::new(text);
    let mut engine = LayoutEngine::new(crate::layout::MockTextMeasurementProvider::new());
    let mut view = ViewLayout::new(100_000.0, 200.0);
    view.set_wrap(false);
    engine.relayout(&document, &mut view).unwrap();

    assert_eq!(engine.provider().request_calls(), 2);
    let full_row = view.snapshot().unwrap().rows[0].clone();
    let ligature_range = MAX_SHAPE_FRAGMENT_BYTES - 1..MAX_SHAPE_FRAGMENT_BYTES + 1;
    assert_eq!(
        full_row
            .clusters
            .iter()
            .filter(|cluster| cluster.text_range == ligature_range)
            .count(),
        1,
        "one whole ligature, owned by the preceding fragment, crosses the nominal boundary"
    );

    engine.relayout(&document, &mut view).unwrap();
    assert_eq!(engine.provider().request_calls(), 2);
    assert_eq!(view.snapshot().unwrap().rows[0].clusters, full_row.clusters);

    let styles = DocumentLayoutStyles::resolve(document.projection()).unwrap();
    let hard_line_range = 0..document.text_len();
    let mut regional_engine =
        LayoutEngine::new(crate::layout::MockTextMeasurementProvider::new());
    let regional = regional_engine
        .layout_hard_line_region_cancellable(
            document.id(),
            document.revision(),
            &document.owned_text(),
            0,
            std::slice::from_ref(&hard_line_range),
            0,
            1,
            document.text_len(),
            None,
            &styles,
            &view.capture_for_layout_job(),
            &NeverCancelled,
        )
        .unwrap();
    assert_eq!(regional_engine.provider().request_calls(), 2);
    let regional_row = &regional.lines()[0].rows()[0];
    assert_eq!(regional_row.text_range, full_row.text_range);
    assert_eq!(regional_row.width, full_row.width);
    assert_eq!(regional_row.clusters, full_row.clusters);

    let cached_regional = regional_engine
        .layout_hard_line_region_cancellable(
            document.id(),
            document.revision(),
            &document.owned_text(),
            0,
            std::slice::from_ref(&hard_line_range),
            0,
            1,
            document.text_len(),
            None,
            &styles,
            &view.capture_for_layout_job(),
            &NeverCancelled,
        )
        .unwrap();
    assert_eq!(regional_engine.provider().request_calls(), 2);
    let cached_regional_row = &cached_regional.lines()[0].rows()[0];
    assert_eq!(cached_regional_row.text_range, regional_row.text_range);
    assert_eq!(cached_regional_row.width, regional_row.width);
    assert_eq!(cached_regional_row.clusters, regional_row.clusters);

    assert_eq!(
        regional_engine.layout_hard_line_region_cancellable(
            document.id(),
            document.revision(),
            &document.owned_text(),
            0,
            std::slice::from_ref(&hard_line_range),
            0,
            1,
            document.text_len(),
            None,
            &styles,
            &view.capture_for_layout_job(),
            &Cancelled,
        ),
        Err(LayoutComputationError::Cancelled)
    );
    assert_eq!(regional_engine.provider().request_calls(), 2);
}

#[test]
fn shaping_context_bounds_never_cut_an_extended_grapheme() {
    let long_grapheme = format!("a{}", "\u{301}".repeat(SHAPING_CONTEXT_BYTES));
    assert!(long_grapheme.len() > SHAPING_CONTEXT_BYTES);
    let text = format!("{long_grapheme}x{long_grapheme}");
    let middle = long_grapheme.len();
    let line = 0..text.len();

    let before = context_before_range(&text, middle, &line);
    let after = context_after_range(&text, middle + 1, &line);
    assert_eq!(&text[before.clone()], long_grapheme);
    assert_eq!(&text[after.clone()], long_grapheme);

    let boundaries: BTreeSet<_> = text
        .grapheme_indices(true)
        .map(|(offset, _)| offset)
        .chain(std::iter::once(text.len()))
        .collect();
    assert!(boundaries.contains(&before.start));
    assert!(boundaries.contains(&before.end));
    assert!(boundaries.contains(&after.start));
    assert!(boundaries.contains(&after.end));

    let ascii = "x".repeat(SHAPING_CONTEXT_BYTES * 3);
    let ascii_line = 0..ascii.len();
    assert_eq!(
        context_before_range(&ascii, SHAPING_CONTEXT_BYTES * 2, &ascii_line).len(),
        SHAPING_CONTEXT_BYTES
    );
    assert_eq!(
        context_after_range(&ascii, SHAPING_CONTEXT_BYTES, &ascii_line).len(),
        SHAPING_CONTEXT_BYTES
    );

    let mut boundary_text = "x".repeat(MAX_SHAPE_FRAGMENT_BYTES - 1);
    boundary_text.push_str("a\u{301}tail");
    let never_cancelled = NeverCancelled;
    let control = LayoutRunControl::cancellable(&never_cancelled);
    let fragments =
        fragment_range_at_graphemes(&boundary_text, 0..boundary_text.len(), &control).unwrap();
    assert_eq!(fragments[0], 0..MAX_SHAPE_FRAGMENT_BYTES - 1);
    assert_eq!(fragments[1].start, MAX_SHAPE_FRAGMENT_BYTES - 1);
    assert_eq!(
        &boundary_text[fragments[1].start..fragments[1].start + 3],
        "a\u{301}"
    );

    let document = Document::new(boundary_text);
    let mut engine = LayoutEngine::new(crate::layout::MockTextMeasurementProvider::new());
    let mut view = ViewLayout::new(100_000.0, 100.0);
    view.set_wrap(false);
    engine.relayout(&document, &mut view).unwrap();
    assert!(view.snapshot().unwrap().rows[0]
        .clusters
        .iter()
        .any(|cluster| {
            cluster.text_range == (MAX_SHAPE_FRAGMENT_BYTES - 1..MAX_SHAPE_FRAGMENT_BYTES + 2)
        }));
}

#[test]
fn grapheme_fragmentation_observes_cancellation_at_a_fixed_byte_cadence() {
    struct CancelAfterCheckpoints {
        checks: Cell<usize>,
        cancel_at: usize,
    }

    impl LayoutCancellationProbe for CancelAfterCheckpoints {
        fn is_cancelled(&self) -> bool {
            let next = self.checks.get() + 1;
            self.checks.set(next);
            next >= self.cancel_at
        }
    }

    let text = "x".repeat(MAX_SHAPE_FRAGMENT_BYTES * 100);
    let cancellation = CancelAfterCheckpoints {
        checks: Cell::new(0),
        cancel_at: 4,
    };
    let control = LayoutRunControl::cancellable(&cancellation);

    assert_eq!(
        fragment_range_at_graphemes(&text, 0..text.len(), &control),
        Err(LayoutComputationError::Cancelled)
    );
    assert_eq!(cancellation.checks.get(), 4);
}

#[test]
fn text_prepasses_observe_cancellation_at_bounded_scan_and_cluster_cadences() {
    struct CancelAfterCheckpoints {
        checks: Cell<usize>,
        cancel_at: usize,
    }

    impl LayoutCancellationProbe for CancelAfterCheckpoints {
        fn is_cancelled(&self) -> bool {
            let next = self.checks.get() + 1;
            self.checks.set(next);
            next >= self.cancel_at
        }
    }

    let text = "x".repeat(CANCELLATION_TEXT_SCAN_BYTES * 4);
    let line_cancellation = CancelAfterCheckpoints {
        checks: Cell::new(0),
        cancel_at: 2,
    };
    let line_control = LayoutRunControl::cancellable(&line_cancellation);
    assert_eq!(
        hard_line_ranges_cancellable(&text, 0, &line_control),
        Err(LayoutComputationError::Cancelled)
    );
    assert_eq!(line_cancellation.checks.get(), 2);

    let boundary_cancellation = CancelAfterCheckpoints {
        checks: Cell::new(0),
        cancel_at: 2,
    };
    let boundary_control = LayoutRunControl::cancellable(&boundary_cancellation);
    assert_eq!(
        logical_grapheme_boundaries(&text, 0, &boundary_control),
        Err(LayoutComputationError::Cancelled)
    );
    assert_eq!(boundary_cancellation.checks.get(), 2);
}

#[test]
fn implicit_kerning_keeps_large_document_metrics_and_cache_identity() {
    let document = Document::new("AV tail\n".repeat(2_000));
    let mut engine = LayoutEngine::new(crate::layout::MockTextMeasurementProvider::new());
    let mut view = ViewLayout::new(400.0, 100.0);
    view.set_default_style(ResolvedTextStyle::default())
        .unwrap();
    view.set_style_runs(vec![ShapeStyleRun {
        text_range: 1..2,
        style: ResolvedTextStyle::default(),
    }])
    .unwrap();
    let initial = lay_out_regional_line(&mut engine, &document, &view, 0);
    let advance = initial.lines[0].rows[0].clusters[0].advance;
    assert_eq!(engine.provider().request_calls(), 1);
    for value in [0, 1, 9] {
        let style = ResolvedTextStyle {
            features: vec![OpenTypeFeature {
                tag: *b"kern",
                value,
            }],
            ..ResolvedTextStyle::default()
        };
        view.set_default_style(style.clone()).unwrap();
        view.set_style_runs(vec![ShapeStyleRun {
            text_range: 1..2,
            style,
        }])
        .unwrap();
        let snapshot = lay_out_regional_line(&mut engine, &document, &view, 0);
        assert_eq!(
            snapshot.lines[0].rows[0].clusters,
            initial.lines[0].rows[0].clusters
        );
        assert_eq!(engine.provider().request_calls(), 1);
    }
    view.set_style_runs(Vec::new()).unwrap();
    view.set_default_style(ResolvedTextStyle {
        letter_spacing: 2.0,
        ..ResolvedTextStyle::default()
    })
    .unwrap();
    let tracked = lay_out_regional_line(&mut engine, &document, &view, 0);
    assert_eq!(tracked.lines[0].rows[0].clusters[0].advance, advance + 2.0);
    assert_eq!(engine.provider().request_calls(), 2);
    engine
        .provider_mut()
        .set_metrics_generation(MetricsGeneration(2));
    lay_out_regional_line(&mut engine, &document, &view, 0);
    assert_eq!(engine.provider().request_calls(), 3);
}

#[test]
fn variable_axis_changes_reshape_only_the_affected_large_document_line() {
    let document = Document::new("unchanged text\n".repeat(2000));
    let mut engine = LayoutEngine::new(crate::layout::MockTextMeasurementProvider::new());
    let mut view = ViewLayout::new(600.0, 180.0);
    view.set_wrap(false);
    engine.relayout(&document, &mut view).unwrap();
    let prior = engine.provider().request_calls();
    view.set_style_runs(vec![ShapeStyleRun {
        text_range: 0..14,
        style: ResolvedTextStyle {
            font_axes: std::collections::BTreeMap::from([("wdth".into(), 75.0)]),
            ..Default::default()
        },
    }])
    .unwrap();
    engine.relayout(&document, &mut view).unwrap();
    assert_eq!(engine.provider().request_calls(), prior + 1);
    engine.relayout(&document, &mut view).unwrap();
    assert_eq!(engine.provider().request_calls(), prior + 1);
}

#[test]
fn context_style_changes_invalidate_both_sides_of_a_fragment_boundary() {
    let mut text = "x".repeat(MAX_SHAPE_FRAGMENT_BYTES - 1);
    text.push_str("AVtail");
    let document = Document::new(text);
    let mut engine = LayoutEngine::new(crate::layout::MockTextMeasurementProvider::new());
    let mut view = ViewLayout::new(100_000.0, 200.0);
    view.set_wrap(false);
    engine.relayout(&document, &mut view).unwrap();
    assert_eq!(engine.provider().request_calls(), 2);
    let a_range = MAX_SHAPE_FRAGMENT_BYTES - 1..MAX_SHAPE_FRAGMENT_BYTES;
    let kerned = view.snapshot().unwrap().rows[0]
        .clusters
        .iter()
        .find(|cluster| cluster.text_range == a_range)
        .unwrap()
        .advance;

    let different_weight = ResolvedTextStyle {
        weight: 500.0,
        ..ResolvedTextStyle::default()
    };
    view.set_style_runs(vec![ShapeStyleRun {
        text_range: MAX_SHAPE_FRAGMENT_BYTES..MAX_SHAPE_FRAGMENT_BYTES + 1,
        style: different_weight.clone(),
    }])
    .unwrap();
    engine.relayout(&document, &mut view).unwrap();

    // The second fragment's interior style changed, and the first
    // fragment's context dependency changed. Reusing either entry would
    // retain stale kerning at the boundary.
    assert_eq!(engine.provider().request_calls(), 4);
    let unkerned = view.snapshot().unwrap().rows[0]
        .clusters
        .iter()
        .find(|cluster| cluster.text_range == a_range)
        .unwrap()
        .advance;
    assert!(unkerned > kerned);

    view.set_style_runs(vec![
        ShapeStyleRun {
            text_range: a_range,
            style: ResolvedTextStyle {
                weight: 600.0,
                ..ResolvedTextStyle::default()
            },
        },
        ShapeStyleRun {
            text_range: MAX_SHAPE_FRAGMENT_BYTES..MAX_SHAPE_FRAGMENT_BYTES + 1,
            style: different_weight,
        },
    ])
    .unwrap();
    engine.relayout(&document, &mut view).unwrap();

    // Changing only the preceding context of the second fragment must
    // invalidate that fragment as well as the first fragment's interior.
    assert_eq!(engine.provider().request_calls(), 6);
}

#[test]
fn stale_metrics_result_is_rejected_without_replacing_snapshot() {
    let (document, mut engine, mut view) = lay_out("text", 100.0);
    let installed = view.snapshot().unwrap().revision;
    let installed_height = view.content_height();
    engine
        .provider_mut()
        .set_metrics_generation(MetricsGeneration(2));
    engine
        .provider_mut()
        .set_response_generation_override(Some(MetricsGeneration(1)));
    engine.layout(&document, &mut view);
    assert_eq!(
        view.last_error(),
        Some(&LayoutError::StaleMeasurementResponse)
    );
    assert_eq!(view.snapshot().unwrap().revision, installed);
    assert_eq!(view.content_height(), installed_height);
}

#[test]
fn caret_points_reject_other_documents_and_stale_layouts() {
    let (document, mut engine, mut view) = lay_out("first", 100.0);
    let first_snapshot = view.snapshot().unwrap().clone();
    let old_point = first_snapshot
        .caret_point(0, BoundaryAffinity::Downstream)
        .unwrap();

    view.resize(90.0, 200.0);
    engine.relayout(&document, &mut view).unwrap();
    assert!(matches!(
        view.snapshot().unwrap().caret_geometry(old_point),
        Err(LayoutError::StaleLayout { .. })
    ));

    let other = Document::new("other");
    let mut other_engine = LayoutEngine::new(crate::layout::MockTextMeasurementProvider::new());
    let mut other_view = ViewLayout::new(100.0, 100.0);
    other_engine.relayout(&other, &mut other_view).unwrap();
    assert_eq!(
        other_view.snapshot().unwrap().caret_geometry(old_point),
        Err(LayoutError::WrongDocument)
    );
}

#[test]
fn shaped_payload_budgets_bound_repeated_large_document_regions() {
    let mut engine = LayoutEngine::new(crate::layout::MockTextMeasurementProvider::new());
    let mut view = ViewLayout::new(600.0, 100.0);
    let budget = 2 * 1024 * 1024;
    engine.set_shape_cache_byte_budgets(budget, 1024);
    // Visit one MiB of distinct text through 256 small windows. This
    // exercises the real shaper's per-grapheme arrays, unlike a provider
    // that summarizes an entire fragment as one cluster.
    for region in 0..256 {
        let mut text = format!("region {region:04} ");
        text.push_str(&"AV fi word ".repeat(410));
        engine.relayout(&Document::new(text), &mut view).unwrap();
        let statistics = engine.shaping_cache_statistics();
        assert!(statistics.estimated_bytes <= budget);
        assert!(statistics.fragment_count > 0);
        assert!(view.last_error().is_none());
    }
    assert!(engine.shaping_cache_statistics().eviction_count > 0);
    let rows = view.snapshot().unwrap().rows.clone();
    engine.set_shape_cache_byte_budgets(0, 0);
    assert_eq!(engine.shaping_cache_statistics().estimated_bytes, 0);
    assert_eq!(engine.shaping_cache_statistics().fragment_count, 0);
    assert_eq!(
        view.snapshot().unwrap().rows,
        rows,
        "eviction changed the installed geometry"
    );
}

#[test]
fn command_snapshot_clones_and_revision_changes_share_large_geometry() {
    let (_, _, view) = lay_out(&"office and proportional text ".repeat(10_000), 600.0);
    let original = view.snapshot().unwrap();
    let mut copy = original.clone();
    assert!(Arc::ptr_eq(&copy.rows, &original.rows));
    let old_revision = original.revision;
    let revision = LayoutRevision::allocate().unwrap();
    copy.rebind_revision(revision);
    // Caret stops carry no identity; each snapshot stamps its own.
    assert!(Arc::ptr_eq(&copy.rows, &original.rows));
    let stop = original.rows[0].carets[0].point;
    assert_eq!(original.stamp(stop).layout_revision, old_revision);
    assert_eq!(copy.stamp(stop).layout_revision, revision);
    assert!(copy.caret_geometry(copy.stamp(stop)).is_ok());
    assert!(copy.caret_geometry(original.stamp(stop)).is_err());
}

#[test]
fn metrics_generation_invalidates_width_independent_shape_cache() {
    let (document, mut engine, mut view) = lay_out("abc", 100.0);
    assert_eq!(engine.provider().request_calls(), 1);
    engine
        .provider_mut()
        .set_metrics_generation(MetricsGeneration(2));
    engine.relayout(&document, &mut view).unwrap();
    assert_eq!(engine.provider().request_calls(), 2);
    assert_eq!(
        view.snapshot().unwrap().metrics_generation,
        MetricsGeneration(2)
    );
    assert!(view.snapshot().unwrap().rows[0]
        .clusters
        .iter()
        .all(|cluster| {
            cluster
                .render_run
                .as_ref()
                .is_some_and(|run| run.metrics_generation == MetricsGeneration(2))
        }));
}

#[test]
fn measurement_environment_invalidates_width_independent_shape_cache() {
    let (document, mut engine, mut view) = lay_out("abc", 100.0);
    assert_eq!(engine.provider().request_calls(), 1);
    engine
        .provider_mut()
        .set_measurement_environment_id(MeasurementEnvironmentId(2));

    engine.relayout(&document, &mut view).unwrap();

    assert_eq!(engine.provider().request_calls(), 2);
    assert_eq!(
        view.snapshot().unwrap().measurement_environment_id,
        MeasurementEnvironmentId(2)
    );
    assert_eq!(
        view.snapshot().unwrap().metrics_generation,
        MetricsGeneration(1)
    );
}

#[test]
fn render_owner_policy_invalidates_shape_cache_without_a_metrics_change() {
    let (document, mut engine, mut view) = lay_out("abc", 100.0);
    assert_eq!(engine.provider().request_calls(), 1);
    let policy = RenderRunPolicy {
        owner: RenderRunOwner(77),
        threading: RenderRunThreading::DedicatedSerialExecutor,
    };
    engine.provider_mut().set_render_run_policy(policy);

    engine.relayout(&document, &mut view).unwrap();

    assert_eq!(engine.provider().request_calls(), 2);
    assert!(view.snapshot().unwrap().rows[0]
        .clusters
        .iter()
        .all(|cluster| cluster.render_run.as_ref().is_some_and(|handle| {
            handle.owner == policy.owner && handle.threading == policy.threading
        })));
}

#[test]
fn malformed_bounds_caret_and_render_lifetimes_are_rejected() {
    let text = "ab";
    let style = ResolvedTextStyle::default();
    let request = ShapeRequest {
        document_id: DocumentId(9),
        document_revision: Revision(4),
        measurement_environment_id: MeasurementEnvironmentId::default(),
        text_range: 10..12,
        text,
        context_before: "",
        context_after: "",
        style_runs: &[],
        inline_images: &[],
        default_style: &style,
        paragraph_base_direction: TextDirection::Auto,
        scale: 1.0,
        metrics_generation: MetricsGeneration(3),
        purpose: ShapePurpose::MetricsAndRenderData,
        render_run_policy: Some(RenderRunPolicy {
            owner: RenderRunOwner(0x4d4f_434b),
            threading: RenderRunThreading::AnyThread,
        }),
    };
    let mut provider = crate::layout::MockTextMeasurementProvider::new();
    provider.set_metrics_generation(MetricsGeneration(3));
    let valid = provider
        .shape_batch(std::slice::from_ref(&request))
        .unwrap()
        .remove(0);
    validate_response(&valid, &request, text).unwrap();

    let mut wrong_environment = valid.clone();
    wrong_environment.measurement_environment_id = MeasurementEnvironmentId(44);
    assert_eq!(
        validate_response(&wrong_environment, &request, text),
        Err(LayoutError::StaleMeasurementResponse)
    );

    let mut escaped_response = valid.clone();
    escaped_response.text_range = 9..12;
    assert_eq!(
        validate_response(&escaped_response, &request, text),
        Err(LayoutError::StaleMeasurementResponse)
    );

    let mut escaped_cluster = valid.clone();
    escaped_cluster.clusters[0].text_range.start = 9;
    assert!(matches!(
        validate_response(&escaped_cluster, &request, text),
        Err(LayoutError::MalformedMeasurement("invalid shaping cluster"))
    ));

    let mut inconsistent_visual_order = valid.clone();
    inconsistent_visual_order.visual_order.swap(0, 1);
    assert!(matches!(
        validate_response(&inconsistent_visual_order, &request, text),
        Err(LayoutError::MalformedMeasurement(
            "visual order conflicts with bidi levels"
        ))
    ));

    let mut invalid_bidi_level = valid.clone();
    invalid_bidi_level.clusters[0].bidi_level = 126;
    assert!(matches!(
        validate_response(&invalid_bidi_level, &request, text),
        Err(LayoutError::MalformedMeasurement("invalid shaping cluster"))
    ));

    let mut invalid_bounds = valid.clone();
    invalid_bounds.clusters[0].ink_bounds.width = f32::NAN;
    assert!(matches!(
        validate_response(&invalid_bounds, &request, text),
        Err(LayoutError::MalformedMeasurement("invalid shaping cluster"))
    ));

    let mut duplicate_caret = valid.clone();
    let duplicate = duplicate_caret.clusters[0].caret_stops[0].clone();
    duplicate_caret.clusters[0].caret_stops.push(duplicate);
    assert!(matches!(
        validate_response(&duplicate_caret, &request, text),
        Err(LayoutError::MalformedMeasurement("invalid caret stop"))
    ));

    let mut missing_render_data = valid.clone();
    missing_render_data.clusters[0].render_run = None;
    assert!(matches!(
        validate_response(&missing_render_data, &request, text),
        Err(LayoutError::MalformedMeasurement(
            "render response omitted render data"
        ))
    ));

    let mut wrong_owner = valid.clone();
    wrong_owner.clusters[0].render_run.as_mut().unwrap().owner = RenderRunOwner(99);
    assert!(matches!(
        validate_response(&wrong_owner, &request, text),
        Err(LayoutError::MalformedMeasurement(
            "render handle violates requested owner policy"
        ))
    ));

    let mut missing_policy_request = request.clone();
    missing_policy_request.render_run_policy = None;
    assert!(matches!(
        validate_response(&valid, &missing_policy_request, text),
        Err(LayoutError::MalformedMeasurement(
            "render request omitted render-run policy"
        ))
    ));

    let mut stale_render_data = valid;
    stale_render_data.clusters[0]
        .render_run
        .as_mut()
        .unwrap()
        .metrics_generation = MetricsGeneration(2);
    assert_eq!(
        validate_response(&stale_render_data, &request, text),
        Err(LayoutError::StaleMeasurementResponse)
    );
}

#[test]
fn crossing_cluster_validation_enforces_ownership_context_and_partition_bounds() {
    let style = ResolvedTextStyle::default();
    let request = ShapeRequest {
        document_id: DocumentId(9),
        document_revision: Revision(4),
        measurement_environment_id: MeasurementEnvironmentId::default(),
        text_range: 10..11,
        text: "f",
        context_before: "",
        context_after: "i",
        style_runs: &[],
        inline_images: &[],
        default_style: &style,
        paragraph_base_direction: TextDirection::Auto,
        scale: 1.0,
        metrics_generation: MetricsGeneration(1),
        purpose: ShapePurpose::MetricsAndRenderData,
        render_run_policy: Some(RenderRunPolicy {
            owner: RenderRunOwner(0x4d4f_434b),
            threading: RenderRunThreading::AnyThread,
        }),
    };
    let mut provider = crate::layout::MockTextMeasurementProvider::new();
    provider.set_default_font_is_monospaced(true);
    let valid = provider
        .shape_batch(std::slice::from_ref(&request))
        .unwrap()
        .remove(0);
    assert_eq!(valid.clusters.len(), 1);
    assert_eq!(valid.clusters[0].text_range, 10..12);
    validate_response(&valid, &request, request.text).unwrap();

    let cached = RelativeFragment::from_absolute(&valid, request.text_range.start);
    let rebased = cached.to_absolute(
        DocumentId(10),
        Revision(5),
        MeasurementEnvironmentId(6),
        MetricsGeneration(1),
        30,
    );
    assert!(rebased.default_font_is_monospaced);
    assert_eq!(rebased.text_range, 30..31);
    assert_eq!(rebased.clusters[0].text_range, 30..32);

    // ABI-v1 providers shaped only the nominal text. Their exact-interior
    // fragments remain accepted and form a contiguous (if less capable)
    // partition when used through the compatibility path.
    let legacy_head_request = ShapeRequest {
        context_after: "",
        ..request.clone()
    };
    let legacy_head = provider
        .shape_batch(&[legacy_head_request])
        .unwrap()
        .remove(0);
    validate_response(&legacy_head, &request, request.text).unwrap();

    let legacy_tail_shape_request = ShapeRequest {
        text_range: 11..12,
        text: "i",
        context_after: "",
        ..request.clone()
    };
    let legacy_tail = provider
        .shape_batch(std::slice::from_ref(&legacy_tail_shape_request))
        .unwrap()
        .remove(0);
    let legacy_tail_contract_request = ShapeRequest {
        context_before: "f",
        ..legacy_tail_shape_request
    };
    validate_response(
        &legacy_tail,
        &legacy_tail_contract_request,
        legacy_tail_contract_request.text,
    )
    .unwrap();
    flatten_line_fragments_for_slice(
        &(10..12),
        &[legacy_head, legacy_tail],
        false,
        &LayoutRunControl::synchronous(&NeverCancelled),
    )
    .unwrap();

    let mut starts_in_prior_context = valid.clone();
    starts_in_prior_context.clusters[0].text_range.start = 9;
    assert!(matches!(
        validate_response(&starts_in_prior_context, &request, request.text),
        Err(LayoutError::MalformedMeasurement("invalid shaping cluster"))
    ));

    let mut exceeds_context = valid.clone();
    exceeds_context.clusters[0].text_range.end = 13;
    assert!(matches!(
        validate_response(&exceeds_context, &request, request.text),
        Err(LayoutError::MalformedMeasurement("invalid shaping cluster"))
    ));

    let underflowing_context = ShapeRequest {
        text_range: 0..1,
        text: "f",
        context_before: "x",
        ..request.clone()
    };
    assert!(matches!(
        validate_response(&valid, &underflowing_context, underflowing_context.text),
        Err(LayoutError::MalformedMeasurement(
            "shaping context coordinates underflow"
        ))
    ));

    let overflowing_context = ShapeRequest {
        text_range: usize::MAX - 1..usize::MAX,
        text: "f",
        context_before: "",
        context_after: "i",
        ..request.clone()
    };
    assert!(matches!(
        validate_response(&valid, &overflowing_context, overflowing_context.text),
        Err(LayoutError::MalformedMeasurement(
            "shaping context coordinates overflow"
        ))
    ));

    let next_request = ShapeRequest {
        text_range: 11..12,
        text: "i",
        context_after: "",
        ..request.clone()
    };
    let duplicate_next = provider.shape_batch(&[next_request]).unwrap().remove(0);
    assert!(matches!(
        flatten_line_fragments_for_slice(
            &(10..12),
            &[valid.clone(), duplicate_next],
            false,
            &LayoutRunControl::synchronous(&NeverCancelled),
        ),
        Err(LayoutComputationError::Layout(
            LayoutError::MalformedMeasurement("line fragments do not cover line")
        ))
    ));

    let request = ShapeRequest {
        text_range: 10..13,
        text: "abc",
        context_after: "",
        ..request
    };
    let valid = provider
        .shape_batch(std::slice::from_ref(&request))
        .unwrap()
        .remove(0);
    let mut gap = valid.clone();
    gap.clusters.remove(1);
    gap.visual_order = vec![0, 1];
    assert!(matches!(
        validate_response(&gap, &request, request.text),
        Err(LayoutError::MalformedMeasurement("invalid shaping cluster"))
    ));

    let mut prefix_gap = valid;
    prefix_gap.clusters.remove(0);
    prefix_gap.visual_order = vec![0, 1];
    assert!(matches!(
        validate_response(&prefix_gap, &request, request.text),
        Err(LayoutError::MalformedMeasurement(
            "owned clusters do not cover the interior prefix"
        ))
    ));
}
