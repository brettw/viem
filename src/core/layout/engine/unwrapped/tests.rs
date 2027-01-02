use super::*;
use crate::layout::{
    compute_layout_job, inspect_layout_provider, install_layout_job, prepare_layout_job,
    LayoutCancellationToken, LayoutExecutionContext, LayoutInstallTarget, LayoutJobId,
    LayoutJobPriority, LayoutJobRegion, MockTextMeasurementProvider, ViewportLayoutRegion,
};

fn materialize(
    document: &Document,
    engine: &mut LayoutEngine<MockTextMeasurementProvider>,
    view: &mut ViewLayout,
    job: u64,
    focus: usize,
) -> LayoutWorkStatistics {
    let requirements = inspect_layout_provider(engine);
    let region = ViewportLayoutRegion::new(0..document.line_count(), 0.0, view.height())
        .unwrap()
        .with_horizontal_focus(focus, None);
    let request = prepare_layout_job(
        document,
        view,
        requirements,
        LayoutJobId(job),
        LayoutJobPriority::NewlyExposedRows,
        LayoutJobRegion::Viewport(region),
        LayoutCancellationToken::new(),
    )
    .unwrap();
    assert_eq!(request.captured_text_len(), 0);
    let candidate =
        compute_layout_job(engine, &request, LayoutExecutionContext::WorkerPool).unwrap();
    let work = candidate.regional_snapshot().work_statistics();
    install_layout_job(
        view,
        LayoutInstallTarget {
            document_id: document.id(),
            document_revision: document.revision(),
            measurement_environment_id: requirements.measurement_environment_id,
            metrics_generation: requirements.metrics_generation,
        },
        candidate,
    )
    .unwrap();
    work
}

#[test]
fn streamed_viewport_resumes_before_the_visible_band_and_matches_full_layout() {
    use crate::layout::{LongLineCheckpointCache, MAX_LONG_LINE_LAYOUT_SLICE_BYTES as SLICE};
    // Include a prefix that must stream as a single overflowing row and
    // another whose wraps depend on bidi, tabs and ligatures throughout.
    let phrase = "office\tשלום fi AV ";
    let prose = phrase.repeat(SLICE / phrase.len() + 256);
    for prefix in [prose.clone(), "x".repeat(SLICE + 1) + " "] {
        let document = Document::new(format!("{prefix}{prose}\ntail"));
        let mut reference = ViewLayout::new(360., 80.);
        LayoutEngine::new(MockTextMeasurementProvider::new())
            .relayout(&document, &mut reference)
            .unwrap();
        let reference = reference.snapshot().unwrap();
        let top = reference.rows.last().unwrap().y - 160.;
        let mut view = ViewLayout::new(360., 80.);
        let mut cache = LongLineCheckpointCache::default();
        let run = |id,
                   view: &mut ViewLayout,
                   cache: &LongLineCheckpointCache,
                   focus: Option<usize>| {
            // Each worker starts cold. Only captured checkpoints can
            // account for any reduction in work.
            let mut engine = LayoutEngine::new(MockTextMeasurementProvider::new());
            let mut region = ViewportLayoutRegion::new(0..2, top, 80.).unwrap();
            if let Some(offset) = focus {
                region = region.with_horizontal_focus(offset, None);
            }
            let mut request = prepare_layout_job(
                &document,
                view,
                inspect_layout_provider(&engine),
                LayoutJobId(id),
                LayoutJobPriority::NewlyExposedRows,
                LayoutJobRegion::Viewport(region),
                LayoutCancellationToken::new(),
            )
            .unwrap();
            request.capture_wrap_checkpoints(&document, view, cache);
            let result =
                compute_layout_job(&mut engine, &request, LayoutExecutionContext::WorkerPool)
                    .unwrap();
            result.regional_snapshot().clone()
        };
        let cold = run(1, &mut view, &cache, None);
        assert!(!cold.streamed.is_empty());
        for checkpoint in cold.streamed.iter().cloned() {
            cache.insert(&document, &view, checkpoint);
        }
        let warm = run(2, &mut view, &cache, None);
        assert!(
            warm.work_statistics.segmented_text_bytes
                < cold.work_statistics.segmented_text_bytes
        );
        assert_eq!(warm.lines[0].rows, cold.lines[0].rows);
        assert!(warm.lines[0].rows.len() > 1);
        for row in &warm.lines[0].rows {
            let expected = &reference.rows[row.fragment_index];
            assert_eq!(row.text_range, expected.text_range);
            assert_eq!(row.y, expected.y);
            // Installation assigns indices within each snapshot.
            let stop = |caret: &PositionedCaret| (caret.point, caret.x);
            assert!(row
                .carets
                .iter()
                .map(stop)
                .eq(expected.carets.iter().map(stop)));
            assert_eq!(row.width, expected.width);
        }
        // A demand for an earlier caret cannot skip its containing slice.
        let focused = run(3, &mut view, &cache, Some(0));
        assert_eq!(focused.streamed, cold.streamed);
        view.resize(361., 80.);
        let resized = run(4, &mut view, &cache, None);
        assert!(!resized.streamed.is_empty());
    }
}

#[test]
fn horizontal_windows_match_complete_bidi_ligature_and_grapheme_geometry() {
    let text = format!(
        "{}fi AV e\u{301} שלום مرحبا 👩‍🚀 {}",
        "a".repeat(4095),
        "fi AV e\u{301} שלום مرحبا 👩‍🚀 ".repeat(2500)
    );
    assert!(text.len() > super::super::super::jobs::MAX_LONG_LINE_LAYOUT_SLICE_BYTES);
    let document = Document::new(text);
    let mut reference_engine = LayoutEngine::new(MockTextMeasurementProvider::new());
    let mut reference_view = ViewLayout::new(320.0, 80.0);
    reference_view.set_wrap(false);
    reference_engine
        .relayout(&document, &mut reference_view)
        .unwrap();
    let reference = reference_view.snapshot().unwrap();
    let reference_row = &reference.rows[0];
    let expected: BTreeMap<_, _> = reference_row
        .clusters
        .iter()
        .map(|cluster| (cluster.text_range.start, cluster))
        .collect();
    let mut engine = LayoutEngine::new(MockTextMeasurementProvider::new());
    let mut view = ViewLayout::new(320.0, 80.0);
    view.set_wrap(false);
    for (job, left) in [
        0.0,
        reference_row.width / 2.0,
        (reference_row.width - 320.0).max(0.0),
    ]
    .into_iter()
    .enumerate()
    {
        view.set_viewport_left(left).unwrap();
        materialize(&document, &mut engine, &mut view, job as u64 + 1, 4096);
        let snapshot = view.snapshot().unwrap();
        let row = &snapshot.rows[0];
        assert_eq!(row.width, reference_row.width);
        assert_eq!(row.baseline, reference_row.baseline);
        assert_eq!(row.line_advance, reference_row.line_advance);
        assert!(row.clusters.len() < reference_row.clusters.len() / 4);
        for cluster in &row.clusters {
            let expected = expected[&cluster.text_range.start];
            assert_eq!(cluster.text_range, expected.text_range);
            assert!(
                (cluster.x - expected.x).abs() <= 0.02,
                "cluster {:?}: streamed {} reference {}",
                cluster.text_range,
                cluster.x,
                expected.x
            );
            assert_eq!(cluster.advance, expected.advance);
            assert_eq!(cluster.bidi_level, expected.bidi_level);
        }
        for x in [left, left + 160.0, left + 319.0] {
            let point = LayoutPoint { x, y: row.y + 1.0 };
            let actual = snapshot.hit_test(point).unwrap();
            let expected = reference.hit_test(point).unwrap();
            assert_eq!(
                (actual.text_offset, actual.affinity),
                (expected.text_offset, expected.affinity)
            );
        }
        let full = TextRange::new(
            document.text_point(0).unwrap(),
            document.text_point(document.text_len()).unwrap(),
        )
        .unwrap();
        assert!(!snapshot
            .selection_rectangles(full, BoundaryAffinity::Downstream)
            .unwrap()
            .is_empty());
        // A logical endpoint within the cross-fragment fi ligature keeps
        // its original selection extent and uses containing-cluster ink.
        let geometry = snapshot
            .logical_endpoint_geometry(4096, BoundaryAffinity::Downstream)
            .unwrap();
        assert!(geometry.is_cluster_fallback);
    }
    let before = engine.provider().request_calls();
    engine
        .provider_mut()
        .set_metrics_generation(MetricsGeneration(2));
    view.resize(240.0, 100.0);
    materialize(&document, &mut engine, &mut view, 4, 4096);
    assert_eq!(
        view.snapshot().unwrap().metrics_generation,
        MetricsGeneration(2)
    );
    assert!(engine.provider().request_calls() > before);
}

#[test]
fn multi_megabyte_ascii_line_retains_bounded_real_cluster_and_caret_arrays() {
    let document = Document::new("AV fi word ".repeat(200_000));
    let mut engine = LayoutEngine::new(MockTextMeasurementProvider::new());
    let mut view = ViewLayout::new(400.0, 100.0);
    view.set_wrap(false);
    materialize(&document, &mut engine, &mut view, 1, 1_000_000);
    let snapshot = view.snapshot().unwrap();
    assert!(snapshot.rows[0].clusters.len() < 10_000);
    assert!(snapshot.rows[0].carets.len() < 20_000);
    assert!(snapshot.grapheme_boundaries.is_empty());
    assert!(snapshot
        .logical_endpoint_geometry(1_000_000, BoundaryAffinity::Downstream)
        .is_ok());
    assert_eq!(
        snapshot.logical_endpoint_geometry(500_000, BoundaryAffinity::Downstream),
        Err(LayoutError::OutsideMaterializedCoverage)
    );
    assert!(engine.shaping_cache_statistics().estimated_bytes <= DEFAULT_SHAPE_CACHE_BYTES);
    assert!(view.regional_cached_ranges().is_empty());
}

#[test]
fn wrapped_multi_megabyte_word_streams_overflow_and_reuses_only_compact_summaries() {
    let mut document = Document::new("a".repeat(2 * 1024 * 1024));
    let mut engine = LayoutEngine::new(MockTextMeasurementProvider::new());
    let mut view = ViewLayout::new(400.0, 100.0);
    assert!(view.wrap());
    materialize(&document, &mut engine, &mut view, 1, 0);
    let snapshot = view.snapshot().unwrap();
    assert_eq!(snapshot.rows.len(), 1);
    assert!(snapshot.rows[0].clusters.len() < 5000);
    assert!(snapshot.grapheme_boundaries.is_empty());
    let width = snapshot.rows[0].width;
    assert!(engine.unwrapped_summary_cache.bytes < 128 * 1024);
    view.set_viewport_left(width / 2.0).unwrap();
    let scrolled_work = materialize(&document, &mut engine, &mut view, 2, 0);
    assert_eq!(view.snapshot().unwrap().rows[0].width, width);
    assert!(
        scrolled_work.segmented_text_bytes < 64 * 1024,
        "horizontal scrolling must not rescan every glyph of the giant word"
    );
    document.insert(100_000, "W").unwrap();
    let edited_work = materialize(&document, &mut engine, &mut view, 3, 100_000);
    assert!(view.snapshot().unwrap().rows[0].width > width);
    assert!(edited_work.reused_shaping_fragment_count() > 0);
    assert!(
        edited_work.segmented_text_bytes < 64 * 1024,
        "an edit reshapes only the fragments around it, not the whole word"
    );
    engine.clear_caches();
    assert!(engine.unwrapped_summary_cache.entries.is_empty());
    assert!(view
        .snapshot()
        .unwrap()
        .logical_endpoint_geometry(100_000, BoundaryAffinity::Downstream)
        .is_ok());
}

#[test]
fn edited_unwrapped_line_reuses_unchanged_fragments_and_matches_fresh_layout() {
    // Mixed scripts, combining marks and emoji cross fragment edges. A
    // tab moves with every edit before it, so only the prefix has tabs.
    let unit = "fi AV e\u{301} שלום مرحبا 👩\u{200d}🚀 word ";
    let mut document = Document::new("\tword ".repeat(1000) + &unit.repeat(5000));
    assert!(document.text_len() > super::super::super::jobs::MAX_LONG_LINE_LAYOUT_SLICE_BYTES);
    let mut engine = LayoutEngine::new(MockTextMeasurementProvider::new());
    let mut view = ViewLayout::new(320.0, 80.0);
    view.set_wrap(false);
    let len = document.text_len();
    let space_after = |document: &Document, at: usize| {
        at + document.owned_text().as_bytes()[at..]
            .iter()
            .position(|byte| *byte == b' ')
            .unwrap()
    };
    let middle = space_after(&document, len / 2);
    materialize(&document, &mut engine, &mut view, 1, middle);
    let mut job = 1;
    type Edit = fn(&Document, usize) -> (Range<usize>, &'static str);
    let edits: [Edit; 6] = [
        |_, middle| (middle..middle, "x"),
        |_, middle| (middle..middle, "שלום e\u{301}"),
        |document, middle| {
            let end = middle
                + 40
                + document.owned_text().as_bytes()[middle + 40..]
                    .iter()
                    .position(|byte| *byte == b' ')
                    .unwrap();
            (middle..end, "")
        },
        |_, _| (0..0, "\t"),
        |document, _| (document.text_len()..document.text_len(), " tail"),
        |_, _| (10..10, "🚀"),
    ];
    for edit in edits {
        let (range, text) = edit(&document, middle);
        let start = range.start;
        document.replace(range, text).unwrap();
        let focus = start + text.len();
        job += 1;
        let work = materialize(&document, &mut engine, &mut view, job, focus);
        assert!(
            work.reused_shaping_fragment_count() > 0,
            "edit at {start} reshaped every fragment"
        );
        let mut fresh_engine = LayoutEngine::new(MockTextMeasurementProvider::new());
        let mut fresh_view = ViewLayout::new(320.0, 80.0);
        fresh_view.set_wrap(false);
        materialize(&document, &mut fresh_engine, &mut fresh_view, 1, focus);
        let (actual, expected) = (view.snapshot().unwrap(), fresh_view.snapshot().unwrap());
        let (actual, expected) = (&actual.rows[0], &expected.rows[0]);
        assert_eq!(actual.width, expected.width, "edit at {start}");
        assert_eq!(
            (actual.baseline, actual.line_advance),
            (expected.baseline, expected.line_advance)
        );
        assert_eq!(actual.clusters.len(), expected.clusters.len());
        for (actual, expected) in actual.clusters.iter().zip(&expected.clusters) {
            assert_eq!(actual.text_range, expected.text_range);
            assert!(
                (actual.x - expected.x).abs() <= 0.02,
                "edit at {start}: cluster {:?}",
                actual.text_range
            );
            assert_eq!(
                (actual.advance, actual.bidi_level),
                (expected.advance, expected.bidi_level)
            );
        }
    }
}

#[test]
fn wrapped_code_sparse_overflow_retains_the_original_line_margin() {
    use crate::document::{Encoding, Format};
    let text = format!(
        " \tfirst {} {} end\nfollowing",
        "a".repeat(80_000),
        "b".repeat(80_000)
    );
    let document =
        Document::from_bytes(text.into_bytes(), Encoding::Utf8, Format::Code).unwrap();
    let mut engine = LayoutEngine::new(MockTextMeasurementProvider::new());
    let mut view = ViewLayout::new(240.0, 240.0);
    for (job, indent) in [(1, 4), (2, 8)] {
        let options = WhitespacePresentationOptions {
            code_wrapped_line_indent: indent,
            ..Default::default()
        };
        view.set_whitespace_presentation(options, Format::Code, 2)
            .unwrap();
        let mut complete = view.clone();
        let mut reference_engine = LayoutEngine::new(MockTextMeasurementProvider::new());
        reference_engine.relayout(&document, &mut complete).unwrap();
        materialize(&document, &mut engine, &mut view, job, 0);
        let actual = view.snapshot().unwrap();
        let expected = complete.snapshot().unwrap();
        assert_eq!(actual.rows.len(), expected.rows.len());
        assert!(actual.rows.len() >= 3);
        assert!(actual.rows[1].paragraph_content_x > actual.rows[0].paragraph_content_x);
        for (actual, expected) in actual.rows.iter().zip(expected.rows.iter()) {
            assert_eq!(actual.text_range, expected.text_range);
            assert_eq!(actual.paragraph_content_x, expected.paragraph_content_x);
            assert_eq!(
                actual.paragraph_content_width,
                expected.paragraph_content_width
            );
            for cluster in &actual.clusters {
                let index = expected
                    .clusters
                    .binary_search_by_key(&cluster.text_range.start, |candidate| {
                        candidate.text_range.start
                    })
                    .unwrap();
                assert_eq!(cluster.x, expected.clusters[index].x);
            }
        }
        assert!(
            actual
                .rows
                .iter()
                .map(|row| row.clusters.len())
                .sum::<usize>()
                < 10_000
        );
    }
}

#[test]
fn sparse_worker_rejects_scroll_outside_its_horizontal_coverage_atomically() {
    let document = Document::new("word ".repeat(20_000));
    let mut engine = LayoutEngine::new(MockTextMeasurementProvider::new());
    let mut view = ViewLayout::new(320.0, 100.0);
    view.set_wrap(false);
    materialize(&document, &mut engine, &mut view, 1, 0);
    let requirements = inspect_layout_provider(&engine);
    let request = prepare_layout_job(
        &document,
        &mut view,
        requirements,
        LayoutJobId(2),
        LayoutJobPriority::Background,
        LayoutJobRegion::Viewport(ViewportLayoutRegion::new(0..1, 0.0, 100.0).unwrap()),
        LayoutCancellationToken::new(),
    )
    .unwrap();
    let candidate =
        compute_layout_job(&mut engine, &request, LayoutExecutionContext::WorkerPool).unwrap();
    view.set_viewport_left(100_000.0).unwrap();
    let before = view.snapshot().unwrap().revision;
    assert_eq!(
        install_layout_job(
            &mut view,
            LayoutInstallTarget {
                document_id: document.id(),
                document_revision: document.revision(),
                measurement_environment_id: requirements.measurement_environment_id,
                metrics_generation: requirements.metrics_generation
            },
            candidate
        ),
        Err(crate::layout::LayoutJobInstallRejection::OutsideHorizontalCoverage)
    );
    assert_eq!(view.snapshot().unwrap().revision, before);
    assert_eq!(view.viewport_left(), 100_000.0);
}
