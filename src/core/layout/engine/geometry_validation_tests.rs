use super::*;
use crate::layout::{
    compute_layout_job, inspect_layout_provider, install_layout_job, install_layout_job_cache,
    prepare_cache_layout_job, prepare_layout_job, HardLineLayoutRegion, LayoutCancellationToken,
    LayoutExecutionContext, LayoutInstallTarget, LayoutJobCandidate, LayoutJobError,
    LayoutJobInstallRejection, LayoutJobPriority, LayoutJobRegion, MockTextMeasurementProvider,
    ViewportLayoutRegion, MAX_LONG_LINE_LAYOUT_SLICE_BYTES,
};

fn viewport() -> ViewportLayoutRegion {
    ViewportLayoutRegion::new(0..1, 0.0, 80.0).unwrap()
}

fn candidate(
    document: &Document,
    view: &mut ViewLayout,
    id: u64,
    region: ViewportLayoutRegion,
) -> Result<LayoutJobCandidate, LayoutJobError> {
    let mut engine = LayoutEngine::new(MockTextMeasurementProvider::new());
    let request = prepare_layout_job(
        document,
        view,
        inspect_layout_provider(&engine),
        LayoutJobId(id),
        LayoutJobPriority::ChangedVisibleRows,
        LayoutJobRegion::Viewport(region),
        LayoutCancellationToken::new(),
    )?;
    compute_layout_job(&mut engine, &request, LayoutExecutionContext::WorkerPool)
}

fn target(document: &Document) -> LayoutInstallTarget {
    let provider = MockTextMeasurementProvider::new();
    LayoutInstallTarget {
        document_id: document.id(),
        document_revision: document.revision(),
        measurement_environment_id: provider.measurement_environment_id(),
        metrics_generation: provider.metrics_generation(),
    }
}

#[test]
fn caret_points_belong_to_one_snapshot_even_with_independent_engines() {
    let document = Document::new("one two three four five six seven");
    let mut narrow = ViewLayout::new(42.0, 80.0);
    let mut wide = ViewLayout::new(480.0, 80.0);
    for view in [&mut narrow, &mut wide] {
        LayoutEngine::new(MockTextMeasurementProvider::new())
            .relayout(&document, view)
            .unwrap();
    }
    let narrow = narrow.snapshot().unwrap();
    let wide = wide.snapshot().unwrap();
    let point = narrow
        .caret_point(19, BoundaryAffinity::Downstream)
        .unwrap();
    assert!(narrow.caret_geometry(point).unwrap().row_index > 0);
    assert_eq!(
        wide.logical_endpoint_geometry(19, point.affinity)
            .unwrap()
            .row_index,
        0
    );
    assert!(matches!(
        wide.caret_geometry(point),
        Err(LayoutError::StaleLayout { .. })
    ));
}

#[test]
fn foreign_jobs_cannot_publish_or_fill_the_cache_even_with_matching_job_ids() {
    let document = Document::new("one two three four five six seven");
    let mut wide = ViewLayout::new(480.0, 80.0);
    let installed = candidate(&document, &mut wide, 1, viewport()).unwrap();
    install_layout_job(&mut wide, target(&document), installed).unwrap();
    let current = candidate(&document, &mut wide, 2, viewport()).unwrap();
    for width in [42.0, 480.0] {
        let mut other = ViewLayout::new(width, 80.0);
        let foreign = candidate(&document, &mut other, 2, viewport()).unwrap();
        let before = wide.clone();
        assert!(matches!(
            install_layout_job(&mut wide, target(&document), foreign),
            Err(LayoutJobInstallRejection::StaleConfiguration { .. })
        ));
        assert_eq!(wide, before);

        let mut engine = LayoutEngine::new(MockTextMeasurementProvider::new());
        let request = prepare_cache_layout_job(
            &document,
            &mut other,
            inspect_layout_provider(&engine),
            LayoutJobId(3),
            HardLineLayoutRegion::new(0..1).unwrap(),
            LayoutCancellationToken::new(),
        )
        .unwrap();
        let fill =
            compute_layout_job(&mut engine, &request, LayoutExecutionContext::WorkerPool).unwrap();
        assert!(matches!(
            install_layout_job_cache(&mut wide, target(&document), fill),
            Err(LayoutJobInstallRejection::StaleConfiguration { .. })
        ));
        assert_eq!(wide, before);
    }
    install_layout_job(&mut wide, target(&document), current).unwrap();
}

#[test]
fn continuations_require_the_original_view_but_survive_paint_changes() {
    let document = Document::new("word ".repeat(MAX_LONG_LINE_LAYOUT_SLICE_BYTES / 5 + 2));
    let mut narrow = ViewLayout::new(96.0, 80.0);
    let initial = candidate(&document, &mut narrow, 1, viewport()).unwrap();
    let checkpoint = initial.next_long_line_checkpoint().unwrap();
    let resume = || ViewportLayoutRegion::resume_long_line(checkpoint.clone(), 0.0, 80.0).unwrap();
    for width in [480.0, 96.0] {
        let mut other = ViewLayout::new(width, 80.0);
        let before = other.clone();
        assert!(matches!(
            candidate(&document, &mut other, 2, resume()),
            Err(LayoutJobError::InvalidLongLineCheckpoint(_))
        ));
        assert_eq!(other, before);
    }
    narrow.invalidate_syntax_presentation(false);
    let resumed = candidate(&document, &mut narrow, 2, resume()).unwrap();
    let line = &resumed.regional_snapshot().lines()[0];
    assert_eq!(line.text_coverage().start, checkpoint.next_text_offset());
    assert_eq!(line.rows()[0].y, checkpoint.completed_height());
}

#[test]
fn endpoints_distinguish_invalid_graphemes_ligatures_and_missing_geometry() {
    let prefix = "éa\u{301}office";
    for sparse in [false, true] {
        let text = if sparse {
            format!("{prefix}{}", "x".repeat(MAX_LONG_LINE_LAYOUT_SLICE_BYTES))
        } else {
            prefix.to_owned()
        };
        let document = Document::new(text);
        let mut view = ViewLayout::new(480.0, 80.0);
        view.set_wrap(false);
        if sparse {
            let job = candidate(&document, &mut view, 1, viewport()).unwrap();
            install_layout_job(&mut view, target(&document), job).unwrap();
        } else {
            LayoutEngine::new(MockTextMeasurementProvider::new())
                .relayout(&document, &mut view)
                .unwrap();
        }
        let snapshot = view.snapshot().unwrap();
        assert_eq!(snapshot.has_horizontal_materialization(), sparse);
        let geometry = |at| snapshot.logical_endpoint_geometry(at, BoundaryAffinity::Downstream);
        for offset in [1, "éa".len()] {
            assert_eq!(
                geometry(offset),
                Err(LayoutError::InvalidGraphemeBoundary {
                    text_offset: offset
                })
            );
        }
        assert!(geometry("éa\u{301}of".len()).unwrap().is_cluster_fallback);
        if sparse {
            assert_eq!(
                geometry(MAX_LONG_LINE_LAYOUT_SLICE_BYTES / 2),
                Err(LayoutError::OutsideMaterializedCoverage)
            );
        }
    }
}

#[test]
fn identity_exhaustion_never_reuses_an_earlier_stamp() {
    let counter = AtomicU64::new(u64::MAX - 1);
    assert_eq!(allocate_identity(&counter), Some(u64::MAX));
    assert_eq!(allocate_identity(&counter), None);
    assert_eq!(allocate_identity(&counter), None);
}

#[test]
fn geometry_compatibility_requires_a_retained_predecessor_and_disjoint_changes() {
    let mut view = ViewLayout::new(96.0, 80.0);
    LayoutEngine::new(MockTextMeasurementProvider::new())
        .relayout(&Document::new("one\ntwo"), &mut view)
        .unwrap();
    let initial = view.geometry_generation();
    let foreign = ViewLayout::new(96.0, 80.0);
    view.invalidate_geometry_lines(0..1);
    assert!(!view.geometry_unchanged_since(initial, &(0..1)));
    assert!(view.geometry_unchanged_since(initial, &(1..2)));
    assert!(!view.geometry_unchanged_since(foreign.geometry_generation(), &(1..2)));
    for _ in 0..MAX_GEOMETRY_CHANGES {
        view.invalidate_geometry_lines(0..1);
    }
    assert!(!view.geometry_unchanged_since(initial, &(1..2)));
}
