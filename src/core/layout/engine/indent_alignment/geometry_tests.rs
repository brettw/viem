use super::*;
use crate::document::{Document, Encoding, Format};
use crate::layout::MockTextMeasurementProvider;

fn fixture(text: &str) -> (Document, ViewLayout) {
    let document =
        Document::from_bytes(text.as_bytes().to_vec(), Encoding::Utf8, Format::Code).unwrap();
    let mut view = ViewLayout::new(600.0, 160.0);
    view.set_wrap(false);
    let options = WhitespacePresentationOptions {
        align_indents_to_previous_line: true,
        ..Default::default()
    };
    view.set_whitespace_presentation(options, Format::Code, 4)
        .unwrap();
    (document, view)
}

#[test]
fn mixed_bidi_alignment_matches_native_downstream_carets() {
    let anchor = "  aאבz";
    for (columns, offset) in [(3, 3), (4, 5), (5, 7), (6, 8)] {
        let text = format!("{anchor}\n{}c", " ".repeat(columns));
        let (document, mut view) = fixture(&text);
        let mut engine = LayoutEngine::new(MockTextMeasurementProvider::new());
        engine.relayout(&document, &mut view).unwrap();
        let snapshot = view.snapshot().unwrap();
        let expected = row_caret_x(&snapshot.rows[0], offset).unwrap();
        let actual = row_caret_x(&snapshot.rows[1], anchor.len() + 1 + columns).unwrap();
        assert!(
            (actual - expected).abs() < 0.001,
            "column {columns}: {actual} != {expected}"
        );
    }
}

#[test]
fn partial_rtl_tab_and_wide_cell_use_the_cells_own_edge_affinities() {
    for (anchor, end, columns) in [("  aא\tz", 6, 6), ("  aא😀z", 9, 5)] {
        let text = format!("{anchor}\n{}c", " ".repeat(columns));
        let (document, mut view) = fixture(&text);
        view.set_style_runs(vec![ShapeStyleRun {
            text_range: 5..end,
            style: ResolvedTextStyle {
                direction: TextDirection::RightToLeft,
                ..Default::default()
            },
        }])
        .unwrap();
        let mut engine = LayoutEngine::new(MockTextMeasurementProvider::new());
        engine.relayout(&document, &mut view).unwrap();
        let snapshot = view.snapshot().unwrap();
        let cell = snapshot.rows[0]
            .clusters
            .iter()
            .find(|cluster| cluster.text_range.start == 5)
            .unwrap();
        let expected = f64::from(cell.x + cell.advance * 0.5);
        let actual = row_caret_x(&snapshot.rows[1], anchor.len() + 1 + columns).unwrap();
        assert!(
            (actual - expected).abs() < 0.001,
            "{anchor}: {actual} != {expected}"
        );
    }
}

#[test]
fn ligature_alignment_uses_the_same_indivisible_cluster_geometry_as_navigation() {
    let anchor = "  office";
    for columns in [3, 4, 5, 6] {
        let text = format!("{anchor}\n{}c", " ".repeat(columns));
        let (document, mut view) = fixture(&text);
        let mut engine = LayoutEngine::new(MockTextMeasurementProvider::new());
        engine.relayout(&document, &mut view).unwrap();
        let snapshot = view.snapshot().unwrap();
        let expected = snapshot
            .logical_endpoint_geometry(columns, BoundaryAffinity::Downstream)
            .unwrap()
            .rect
            .x;
        let actual = row_caret_x(&snapshot.rows[1], anchor.len() + 1 + columns).unwrap();
        assert!(
            (actual - f64::from(expected)).abs() < 0.001,
            "column {columns}"
        );
    }
}

#[test]
fn blank_and_whitespace_only_lines_are_skipped_for_the_previous_nonblank_anchor() {
    for blank in ["", "  ", "        ", "\t \t"] {
        let text = format!("  if (a\n{blank}\n\n      c");
        let (document, mut view) = fixture(&text);
        let mut engine = LayoutEngine::new(MockTextMeasurementProvider::new());
        engine.relayout(&document, &mut view).unwrap();
        let snapshot = view.snapshot().unwrap();
        let expected = row_caret_x(&snapshot.rows[0], 6).unwrap();
        let actual = row_caret_x(&snapshot.rows[3], text.len() - 1).unwrap();
        assert!(
            (actual - expected).abs() < 0.001,
            "{blank:?}: {actual} != {expected}"
        );
    }
}

#[test]
fn adjusted_anchor_indentation_retargets_body_tabs_before_descendant_alignment() {
    let text = "mm\n  x\tY\n    z";
    let (document, mut view) = fixture(text);
    let mut engine = LayoutEngine::new(MockTextMeasurementProvider::new());
    engine.relayout(&document, &mut view).unwrap();
    let snapshot = view.snapshot().unwrap();
    let y = text.find('Y').unwrap();
    let z = text.find('z').unwrap();
    let actual = row_caret_x(&snapshot.rows[2], z).unwrap();
    let expected = row_caret_x(&snapshot.rows[1], y).unwrap();
    assert!((actual - expected).abs() < 0.001, "{actual} != {expected}");
    let relative = expected - f64::from(snapshot.rows[1].paragraph_content_x);
    assert!((relative % f64::from(snapshot.whitespace_unit * 4.0)).abs() < 0.001);
}

#[derive(Default)]
struct CountingProvider {
    inner: MockTextMeasurementProvider,
    bytes: usize,
    maximum: usize,
}
impl TextMeasurementProvider for CountingProvider {
    fn measurement_environment_id(&self) -> MeasurementEnvironmentId {
        self.inner.measurement_environment_id()
    }
    fn metrics_generation(&self) -> MetricsGeneration {
        self.inner.metrics_generation()
    }
    fn render_run_policy(&self) -> Option<RenderRunPolicy> {
        self.inner.render_run_policy()
    }
    fn shape_batch(
        &mut self,
        requests: &[ShapeRequest<'_>],
    ) -> Result<Vec<ShapedFragment>, MeasurementError> {
        for request in requests {
            self.bytes += request.text.len();
            self.maximum = self.maximum.max(request.text.len());
        }
        self.inner.shape_batch(requests)
    }
}

#[test]
fn short_anchor_target_never_shapes_its_unrelated_megabyte_suffix() {
    let mut measurements = Vec::new();
    for suffix in [0, 1_000_000] {
        let (document, view) = fixture(&format!("  if (a{}\n      c", "x".repeat(suffix)));
        let mut engine = LayoutEngine::new(CountingProvider::default());
        engine.prepare_indent_alignment(Some(Arc::new(document.projection().clone())), None, 4);
        let captured = view.capture_for_layout_job();
        let start = document
            .projection()
            .presentation_line_range(1)
            .unwrap()
            .start;
        let width = engine
            .aligned_indent_width_for_line(
                start,
                &captured,
                &ResolvedTextStyle::default(),
                document.id(),
                document.revision(),
                &LayoutRunControl::synchronous(&NeverCancelled),
            )
            .unwrap()
            .unwrap();
        assert!(
            engine.provider().maximum <= 5,
            "only the target prefix plus a following grapheme is owned"
        );
        measurements.push((width, engine.provider().bytes));
    }
    assert_eq!(measurements[0], measurements[1]);
}

#[test]
fn offscreen_anchor_preserves_full_override_style_context() {
    let text = "  mmX\n    z";
    let (document, mut view) = fixture(text);
    view.set_style_runs(vec![ShapeStyleRun {
        text_range: 2..4,
        style: ResolvedTextStyle {
            size: 28.0,
            ..Default::default()
        },
    }])
    .unwrap();
    let mut expected_engine = LayoutEngine::new(MockTextMeasurementProvider::new());
    expected_engine.relayout(&document, &mut view).unwrap();
    let snapshot = view.snapshot().unwrap();
    let expected = row_caret_x(&snapshot.rows[0], 4).unwrap()
        - f64::from(snapshot.rows[0].paragraph_content_x);
    let range = document.projection().presentation_line_range(1).unwrap();
    let captured = view.capture_for_regional_layout_job(range.clone());
    assert!(captured.style_runs.is_empty());
    let mut engine = LayoutEngine::new(MockTextMeasurementProvider::new());
    engine.prepare_indent_alignment(Some(Arc::new(document.projection().clone())), None, 4);
    let actual = engine
        .aligned_indent_width_for_line(
            range.start,
            &captured,
            &ResolvedTextStyle::default(),
            document.id(),
            document.revision(),
            &LayoutRunControl::synchronous(&NeverCancelled),
        )
        .unwrap()
        .unwrap();
    assert!((actual - expected).abs() < 0.001);
}

#[test]
fn giant_wrapped_indent_uses_the_whitespace_fonts_alignment_mode() {
    // Deliberately different authoritative font traits: 28-point requests
    // resolve to a fixed-pitch face; 14-point requests are proportional.
    struct FontTraits(MockTextMeasurementProvider);
    impl TextMeasurementProvider for FontTraits {
        fn measurement_environment_id(&self) -> MeasurementEnvironmentId {
            self.0.measurement_environment_id()
        }
        fn metrics_generation(&self) -> MetricsGeneration {
            self.0.metrics_generation()
        }
        fn render_run_policy(&self) -> Option<RenderRunPolicy> {
            self.0.render_run_policy()
        }
        fn shape_batch(
            &mut self,
            requests: &[ShapeRequest<'_>],
        ) -> Result<Vec<ShapedFragment>, MeasurementError> {
            let mut fragments = self.0.shape_batch(requests)?;
            for (request, fragment) in requests.iter().zip(&mut fragments) {
                fragment.default_font_is_monospaced = request.default_style.size == 28.0;
            }
            Ok(fragments)
        }
    }
    let (document, mut view) = fixture(&format!(
        "mm\n{}x",
        " ".repeat(MAX_SHAPE_FRAGMENT_BYTES * 2)
    ));
    view.set_wrap(true);
    let range = document.projection().presentation_line_range(1).unwrap();
    let control = LayoutRunControl::synchronous(&NeverCancelled);
    for (whitespace_size, body_size) in [(14.0, 28.0), (28.0, 14.0)] {
        let whitespace_style = ResolvedTextStyle {
            size: whitespace_size,
            ..Default::default()
        };
        let body_style = ResolvedTextStyle {
            size: body_size,
            ..Default::default()
        };
        view.set_default_style(body_style.clone()).unwrap();
        let captured = view.capture_for_layout_job();
        let mut reference = LayoutEngine::new(FontTraits(MockTextMeasurementProvider::new()));
        reference.prepare_indent_alignment(
            Some(Arc::new(document.projection().clone())),
            None,
            4,
        );
        let aligned = reference
            .aligned_indent_width_for_line(
                range.start,
                &captured,
                &whitespace_style,
                document.id(),
                document.revision(),
                &control,
            )
            .unwrap();
        assert_eq!(aligned.is_some(), whitespace_size == 14.0);
        let expected = aligned
            .unwrap_or((range.end - range.start - 1) as f64 * f64::from(whitespace_size * 0.5));
        let mut engine = LayoutEngine::new(FontTraits(MockTextMeasurementProvider::new()));
        engine.prepare_indent_alignment(Some(Arc::new(document.projection().clone())), None, 4);
        let (actual, _) = engine
            .code_leading_indent_from_tree(
                document.projection().text_tree(),
                &range,
                &captured,
                whitespace_size * 0.5,
                &whitespace_style,
                &body_style,
                &[],
                document.id(),
                document.revision(),
                &control,
            )
            .unwrap();
        assert!(
            (actual - expected).abs() < 0.001,
            "whitespace {whitespace_size}, body {body_size}: {actual} != {expected}"
        );
    }
}

#[test]
fn giant_indentation_scan_observes_cancellation_between_bounded_chunks() {
    struct CancelAfter(std::cell::Cell<usize>);
    impl LayoutCancellationProbe for CancelAfter {
        fn is_cancelled(&self) -> bool {
            let count = self.0.get();
            self.0.set(count + 1);
            count >= 2
        }
    }
    let (document, _) = fixture(&format!("{}x", " ".repeat(100_000)));
    let projection = IndentProjection::new(Arc::new(document.projection().clone()));
    let cancel = CancelAfter(std::cell::Cell::new(0));
    assert!(matches!(
        indentation_cancellable(&projection, 0, 4, &LayoutRunControl::cancellable(&cancel)),
        Err(LayoutComputationError::Cancelled)
    ));
    assert_eq!(cancel.0.get(), 3);
}
