use super::*;
use crate::document::{TextEdit, TextRange};
use crate::layout::{
    ClusterCaretStop, LayoutSnapshot, MeasurementError, MockTextMeasurementProvider,
    RegionalLayoutCacheStatistics, RenderRunHandle, RenderRunPolicy, ShapeRequest,
    ShapedBounds, ShapedCluster, ShapedFragment, TextMetrics,
};
use std::sync::atomic::AtomicBool;

#[derive(Clone, Debug)]
struct InstrumentedProvider {
    inner: MockTextMeasurementProvider,
    threading: ProviderThreading,
    cancel_during_shape: Option<LayoutCancellationToken>,
    coordinator_lock_held: Arc<AtomicBool>,
    shape_calls: usize,
    shape_requests: usize,
    shaped_text_bytes: usize,
    maximum_request_bytes: usize,
    request_ranges: Vec<Range<usize>>,
    request_contexts: Vec<(String, String)>,
    request_default_sizes: Vec<f32>,
}

impl InstrumentedProvider {
    fn new(threading: ProviderThreading) -> Self {
        Self {
            inner: MockTextMeasurementProvider::new(),
            threading,
            cancel_during_shape: None,
            coordinator_lock_held: Arc::new(AtomicBool::new(false)),
            shape_calls: 0,
            shape_requests: 0,
            shaped_text_bytes: 0,
            maximum_request_bytes: 0,
            request_ranges: Vec::new(),
            request_contexts: Vec::new(),
            request_default_sizes: Vec::new(),
        }
    }
}

impl TextMeasurementProvider for InstrumentedProvider {
    fn measurement_environment_id(&self) -> MeasurementEnvironmentId {
        self.inner.measurement_environment_id()
    }

    fn metrics_generation(&self) -> MetricsGeneration {
        self.inner.metrics_generation()
    }

    fn render_run_policy(&self) -> Option<RenderRunPolicy> {
        self.inner.render_run_policy()
    }

    fn threading(&self) -> ProviderThreading {
        self.threading
    }

    fn shape_batch(
        &mut self,
        requests: &[ShapeRequest<'_>],
    ) -> Result<Vec<ShapedFragment>, MeasurementError> {
        assert!(
            !self.coordinator_lock_held.load(Ordering::Acquire),
            "provider was invoked while the fake coordinator lock was held"
        );
        self.shape_calls += 1;
        self.shape_requests += requests.len();
        self.shaped_text_bytes += requests
            .iter()
            .map(|request| request.text.len())
            .sum::<usize>();
        self.maximum_request_bytes = self.maximum_request_bytes.max(
            requests
                .iter()
                .map(|request| request.text.len())
                .max()
                .unwrap_or(0),
        );
        self.request_ranges
            .extend(requests.iter().map(|request| request.text_range.clone()));
        self.request_contexts.extend(requests.iter().map(|request| {
            (
                request.context_before.to_owned(),
                request.context_after.to_owned(),
            )
        }));
        self.request_default_sizes
            .extend(requests.iter().map(|request| request.default_style.size));
        if let Some(token) = &self.cancel_during_shape {
            token.cancel();
        }
        self.inner.shape_batch(requests)
    }
}

#[derive(Clone, Debug, Default)]
struct FragmentAggregateProvider {
    requests: usize,
    shaped_bytes: usize,
    maximum_request_bytes: usize,
}

impl TextMeasurementProvider for FragmentAggregateProvider {
    fn measurement_environment_id(&self) -> MeasurementEnvironmentId {
        MeasurementEnvironmentId::default()
    }

    fn metrics_generation(&self) -> MetricsGeneration {
        MetricsGeneration(1)
    }

    fn render_run_policy(&self) -> Option<RenderRunPolicy> {
        MockTextMeasurementProvider::new().render_run_policy()
    }

    fn shape_batch(
        &mut self,
        requests: &[ShapeRequest<'_>],
    ) -> Result<Vec<ShapedFragment>, MeasurementError> {
        self.requests += requests.len();
        self.shaped_bytes += requests
            .iter()
            .map(|request| request.text.len())
            .sum::<usize>();
        self.maximum_request_bytes = self.maximum_request_bytes.max(
            requests
                .iter()
                .map(|request| request.text.len())
                .max()
                .unwrap_or(0),
        );
        Ok(requests
            .iter()
            .enumerate()
            .map(|(index, request)| {
                let metrics = TextMetrics {
                    cap_height: 0.0,
                    ascent: 10.0,
                    descent: 3.0,
                    leading: 1.0,
                };
                let advance = request.text.chars().count() as f32;
                let bounds = ShapedBounds {
                    x: 0.0,
                    y: -metrics.ascent,
                    width: advance,
                    height: metrics.ascent + metrics.descent,
                };
                let clusters = (!request.text.is_empty())
                    .then(|| ShapedCluster {
                        text_range: request.text_range.clone(),
                        advance,
                        metrics: metrics.clone(),
                        typographic_bounds: bounds,
                        ink_bounds: bounds,
                        bidi_level: 0,
                        fallback_font: "Aggregate LTR".into(),
                        caret_stops: vec![
                            ClusterCaretStop {
                                text_offset: request.text_range.start,
                                inline_offset: 0.0,
                                affinity: super::super::BoundaryAffinity::Downstream,
                            },
                            ClusterCaretStop {
                                text_offset: request.text_range.end,
                                inline_offset: advance,
                                affinity: super::super::BoundaryAffinity::Upstream,
                            },
                        ],
                        render_run: request.render_run_policy.map(|policy| {
                            RenderRunHandle::new(
                                policy.owner,
                                index as u64 + 1,
                                request.metrics_generation,
                                policy.threading,
                            )
                        }),
                    })
                    .into_iter()
                    .collect::<Vec<_>>();
                ShapedFragment {
                    document_id: request.document_id,
                    document_revision: request.document_revision,
                    measurement_environment_id: request.measurement_environment_id,
                    metrics_generation: request.metrics_generation,
                    text_range: request.text_range.clone(),
                    visual_order: (0..clusters.len()).collect(),
                    clusters,
                    default_metrics: metrics,
                    default_font_is_monospaced: false,
                    diagnostics: Vec::new(),
                }
            })
            .collect())
    }
}

fn hard_lines(range: Range<usize>) -> LayoutJobRegion {
    LayoutJobRegion::HardLines(HardLineLayoutRegion::new(range).unwrap())
}

fn viewport(range: Range<usize>, top: f32, height: f32) -> LayoutJobRegion {
    LayoutJobRegion::Viewport(ViewportLayoutRegion::new(range, top, height).unwrap())
}

fn assert_send_and_sync<T: Send + Sync>() {}

fn target(document: &Document, metrics_generation: MetricsGeneration) -> LayoutInstallTarget {
    LayoutInstallTarget {
        document_id: document.id(),
        document_revision: document.revision(),
        measurement_environment_id: MeasurementEnvironmentId::default(),
        metrics_generation,
    }
}

#[test]
fn region_validation_precedes_view_job_registration() {
    assert_send_and_sync::<LayoutJobRequest>();
    assert_send_and_sync::<LayoutJobCandidate>();
    assert_send_and_sync::<LayoutCancellationToken>();

    assert_eq!(
        HardLineLayoutRegion::new(2..2),
        Err(LayoutJobError::InvalidRegion(
            "hard-line range must be non-empty and ordered"
        ))
    );
    assert!(ViewportLayoutRegion::new(0..1, f32::NAN, 100.0).is_err());

    let document = Document::new("one\ntwo");
    let engine = LayoutEngine::new(MockTextMeasurementProvider::new());
    let requirements = inspect_layout_provider(&engine);
    let mut view = ViewLayout::new(100.0, 100.0);
    let outside = prepare_layout_job(
        &document,
        &mut view,
        requirements,
        LayoutJobId(1),
        LayoutJobPriority::Background,
        hard_lines(1..3),
        LayoutCancellationToken::new(),
    );
    assert_eq!(
        outside.unwrap_err(),
        LayoutJobError::RegionOutsideDocument { hard_line_count: 2 }
    );

    // The failed preparation did not consume the job identity.
    assert!(prepare_layout_job(
        &document,
        &mut view,
        requirements,
        LayoutJobId(1),
        LayoutJobPriority::ChangedVisibleRows,
        viewport(0..1, 0.0, 100.0),
        LayoutCancellationToken::new(),
    )
    .is_ok());
}

#[test]
fn cancellation_during_capture_cannot_replace_the_current_job() {
    let document = Document::new("zero\none\ntwo");
    let engine = LayoutEngine::new(MockTextMeasurementProvider::new());
    let requirements = inspect_layout_provider(&engine);
    let mut view = ViewLayout::new(100.0, 100.0);
    let current_token = LayoutCancellationToken::new();
    prepare_layout_job(
        &document,
        &mut view,
        requirements,
        LayoutJobId(1),
        LayoutJobPriority::Background,
        viewport(0..1, 0.0, 100.0),
        current_token.clone(),
    )
    .unwrap();

    let replacement_token = LayoutCancellationToken::new();
    let token_to_cancel = replacement_token.clone();
    let replacement = prepare_layout_job_with_registration_hooks(
        &document,
        &mut view,
        requirements,
        LayoutJobId(2),
        LayoutJobPriority::ChangedVisibleRows,
        viewport(1..2, 16.0, 100.0),
        replacement_token,
        true,
        false,
        move || token_to_cancel.cancel(),
        || {},
    );

    assert_eq!(replacement.unwrap_err(), LayoutJobError::Cancelled);
    assert_eq!(view.active_layout_job(), Some(LayoutJobId(1)));
    assert!(!current_token.is_cancelled());

    // The opposite atomic ordering is also explicit: once registration
    // wins, cancellation belongs to the newly accepted request rather than
    // rolling view identity backward.
    let accepted_token = LayoutCancellationToken::new();
    let token_to_cancel = accepted_token.clone();
    let accepted = prepare_layout_job_with_registration_hooks(
        &document,
        &mut view,
        requirements,
        LayoutJobId(3),
        LayoutJobPriority::ChangedVisibleRows,
        viewport(1..2, 16.0, 100.0),
        accepted_token,
        true,
        false,
        || {},
        move || token_to_cancel.cancel(),
    )
    .unwrap();
    assert_eq!(accepted.job_id(), LayoutJobId(3));
    assert!(accepted.cancellation_token().is_cancelled());
    assert_eq!(view.active_layout_job(), Some(LayoutJobId(3)));

    assert_eq!(
        prepare_layout_job(
            &document,
            &mut view,
            requirements,
            LayoutJobId(4),
            LayoutJobPriority::Background,
            viewport(0..1, 0.0, 100.0),
            current_token,
        )
        .unwrap_err(),
        LayoutJobError::CancellationTokenAlreadyRegistered
    );
    assert_eq!(view.active_layout_job(), Some(LayoutJobId(3)));
}

#[test]
fn hard_line_job_is_regional_and_preserves_an_installed_full_snapshot() {
    let mut document = Document::from_bytes(
        b"plain\n# Heading words\ntail".to_vec(),
        crate::document::Encoding::Utf8,
        crate::document::Format::Markdown,
    )
    .unwrap();
    let mut defaults: serde_json::Value =
        serde_json::from_slice(&document.export_style_defaults().unwrap()).unwrap();
    for style in defaults["block_styles"].as_array_mut().unwrap() {
        if style["id"] == "Paragraph" {
            style["character"]["size"] = 17.into();
        }
        if style["id"] == "Heading1" {
            style["character"]["size"] = 31.into();
        }
    }
    document
        .initialize_style_defaults(&serde_json::to_vec(&defaults).unwrap())
        .unwrap();
    let mut full_engine = LayoutEngine::new(MockTextMeasurementProvider::new());
    let mut view = ViewLayout::new(90.0, 100.0);
    full_engine.relayout(&document, &mut view).unwrap();
    let full_snapshot = view.snapshot().unwrap().clone();
    let full_height = view.hard_line_range_height(1..2).unwrap().height();
    let cached = view.regional_cached_ranges();

    // With nothing retained, the job captures and shapes only its line.
    let provider = InstrumentedProvider::new(ProviderThreading::AnyWorker);
    let mut engine = LayoutEngine::new(provider);
    let requirements = inspect_layout_provider(&engine);
    let mut fresh = ViewLayout::new(90.0, 100.0);
    let request = prepare_layout_job(
        &document,
        &mut fresh,
        requirements,
        LayoutJobId(1),
        LayoutJobPriority::Background,
        hard_lines(1..2),
        LayoutCancellationToken::new(),
    )
    .unwrap();
    let expected = document.line_start(1).unwrap()..document.line_end(1).unwrap();
    assert_eq!(request.captured_text_len(), expected.len());
    assert!(request.captured_text_len() < request.projection_text_len());

    let candidate =
        compute_layout_job(&mut engine, &request, LayoutExecutionContext::WorkerPool).unwrap();
    assert_eq!(
        candidate.computation_scope(),
        LayoutComputationScope::RegionalHardLines
    );
    assert!(matches!(
        candidate.product(),
        LayoutJobProduct::RegionalHardLines(_)
    ));
    let regional = candidate.regional_snapshot();
    assert_eq!(regional.hard_lines(), 1..2);
    assert_eq!(regional.lines()[0].hard_line_range(), expected.clone());
    assert!(regional.lines()[0]
        .rows()
        .iter()
        .flat_map(|row| &row.clusters)
        .all(|cluster| expected.start <= cluster.text_range.start
            && cluster.text_range.end <= expected.end));
    assert!((regional.lines()[0].height() - full_height).abs() < 1.0e-5);
    // A view without retained metrics also probes the default font once.
    let provider = engine.provider();
    let shaped = provider
        .request_ranges
        .iter()
        .zip(&provider.request_default_sizes)
        .filter(|(range, _)| !range.is_empty())
        .collect::<Vec<_>>();
    assert_eq!(shaped, vec![(&expected, &31.0)]);

    // On the laid-out view the same job reuses the retained font metrics
    // and leaves the installed snapshot and measurements alone.
    let request = prepare_layout_job(
        &document,
        &mut view,
        requirements,
        LayoutJobId(1),
        LayoutJobPriority::Background,
        hard_lines(1..2),
        LayoutCancellationToken::new(),
    )
    .unwrap();
    assert!(request.captured_view.default_font_metrics.is_some());
    let candidate =
        compute_layout_job(&mut engine, &request, LayoutExecutionContext::WorkerPool).unwrap();
    install_layout_job_cache(
        &mut view,
        target(&document, requirements.metrics_generation),
        candidate,
    )
    .unwrap();
    assert!(view.snapshot() == Some(&full_snapshot));
    assert_eq!(view.regional_cached_ranges(), cached);
    assert!(view.content_height().is_exact());
}

#[test]
fn default_font_metric_reuse_revalidates_font_and_snapshot_dependencies() {
    for changed in ["metrics", "environment", "scale", "stylesheet", "font"] {
        let mut document = Document::from_bytes(
            b"plain\n# Heading words\ntail".to_vec(),
            crate::document::Encoding::Utf8,
            crate::document::Format::Markdown,
        )
        .unwrap();
        let mut defaults: serde_json::Value =
            serde_json::from_slice(&document.export_style_defaults().unwrap()).unwrap();
        for style in defaults["block_styles"].as_array_mut().unwrap() {
            if style["id"] == "Paragraph" {
                style["character"]["size"] = 17.into();
            }
            if style["id"] == "Heading1" {
                style["character"]["size"] = 31.into();
            }
        }
        document
            .initialize_style_defaults(&serde_json::to_vec(&defaults).unwrap())
            .unwrap();
        let mut full_engine = LayoutEngine::new(MockTextMeasurementProvider::new());
        let mut view = ViewLayout::new(90., 100.);
        full_engine.relayout(&document, &mut view).unwrap();
        let mut provider = InstrumentedProvider::new(ProviderThreading::AnyWorker);
        let mut expected = 17. * 1.12;
        match changed {
            "metrics" => provider.inner.set_metrics_generation(MetricsGeneration(2)),
            "environment" => provider
                .inner
                .set_measurement_environment_id(MeasurementEnvironmentId(2)),
            "scale" => {
                view.set_scale(2.).unwrap();
                expected *= 2.;
            }
            "stylesheet" => {
                let paragraph = defaults["block_styles"]
                    .as_array_mut()
                    .unwrap()
                    .iter_mut()
                    .find(|style| style["id"] == "Paragraph")
                    .unwrap();
                paragraph["character"]["size"] = 19.into();
                document
                    .initialize_style_defaults(&serde_json::to_vec(&defaults).unwrap())
                    .unwrap();
                expected = 19. * 1.12;
            }
            "font" => {
                // Public styled-layout callers can supply different font
                // values with the same stylesheet revision. The captured
                // entry's font key must still match the worker's cascade.
                let mut styles = DocumentLayoutStyles::resolve(document.projection()).unwrap();
                styles.whitespace_shaping_style.size = 23.;
                full_engine
                    .relayout_styled_text(
                        document.id(),
                        document.revision(),
                        &document.owned_text(),
                        styles,
                        &mut view,
                    )
                    .unwrap();
            }
            _ => unreachable!(),
        }
        let mut engine = LayoutEngine::new(provider);
        let requirements = inspect_layout_provider(&engine);
        let request = prepare_layout_job(
            &document,
            &mut view,
            requirements,
            LayoutJobId(1),
            LayoutJobPriority::NewlyExposedRows,
            viewport(1..2, 0., 100.),
            LayoutCancellationToken::new(),
        )
        .unwrap();
        assert_eq!(
            request.captured_view.default_font_metrics.is_some(),
            changed == "font",
            "{changed}"
        );
        let candidate =
            compute_layout_job(&mut engine, &request, LayoutExecutionContext::WorkerPool)
                .unwrap();
        assert!(
            engine.provider().request_ranges.contains(&(0..0)),
            "{changed}: stale default metrics must be measured again"
        );
        let install_target = LayoutInstallTarget {
            measurement_environment_id: requirements.measurement_environment_id,
            ..target(&document, requirements.metrics_generation)
        };
        install_layout_job(&mut view, install_target, candidate).unwrap();
        assert!(
            (view.snapshot().unwrap().default_row_advance - expected).abs() < 0.001,
            "{changed}"
        );
    }
}

#[test]
fn regional_unicode_line_breaks_match_full_layout() {
    let document = Document::new(
        "prefix\na\u{00a0}b ab\u{200b}cd \u{4e2d}\u{ff08}\u{6587} word,word\ntail",
    );
    let mut full_engine = LayoutEngine::new(MockTextMeasurementProvider::new());
    let mut full_view = ViewLayout::new(75.0, 200.0);
    full_engine.relayout(&document, &mut full_view).unwrap();
    let full_ranges: Vec<_> = full_view
        .snapshot()
        .unwrap()
        .rows
        .iter()
        .filter(|row| row.hard_line_index == 1)
        .map(|row| row.text_range.clone())
        .collect();

    let mut regional_engine = LayoutEngine::new(MockTextMeasurementProvider::new());
    let requirements = inspect_layout_provider(&regional_engine);
    let mut regional_view = ViewLayout::new(75.0, 200.0);
    let request = prepare_layout_job(
        &document,
        &mut regional_view,
        requirements,
        LayoutJobId(1),
        LayoutJobPriority::ChangedVisibleRows,
        hard_lines(1..2),
        LayoutCancellationToken::new(),
    )
    .unwrap();
    let candidate = compute_layout_job(
        &mut regional_engine,
        &request,
        LayoutExecutionContext::WorkerPool,
    )
    .unwrap();
    install_layout_job(
        &mut regional_view,
        target(&document, requirements.metrics_generation),
        candidate,
    )
    .unwrap();
    let regional_ranges: Vec<_> = regional_view
        .regional_hard_line_layout(1)
        .unwrap()
        .rows()
        .iter()
        .map(|row| row.text_range.clone())
        .collect();

    assert_eq!(regional_ranges, full_ranges);
}

#[test]
fn mac_regional_job_keeps_literal_lf_inside_line_and_shaping_context() {
    let mut first_line = "a".repeat(MAX_SHAPE_FRAGMENT_BYTES - 8);
    first_line.push('\n');
    first_line.push_str(&"b".repeat(15));
    first_line.push('\n');
    first_line.push_str(&"c".repeat(64));
    let source = format!("{first_line}\rtail");
    let document = Document::from_bytes_with_file_format(
        source.into_bytes(),
        crate::document::Encoding::Utf8,
        crate::document::Format::PlainText,
        crate::document::FileFormat::Mac,
    )
    .unwrap();
    assert_eq!(document.line_count(), 2);
    assert_eq!(document.line_start(0), Some(0));
    assert_eq!(document.line_end(0), Some(first_line.len()));

    let provider = InstrumentedProvider::new(ProviderThreading::AnyWorker);
    let mut engine = LayoutEngine::new(provider);
    let requirements = inspect_layout_provider(&engine);
    let mut view = ViewLayout::new(20_000.0, 100.0);
    let request = prepare_layout_job(
        &document,
        &mut view,
        requirements,
        LayoutJobId(1),
        LayoutJobPriority::Background,
        hard_lines(0..1),
        LayoutCancellationToken::new(),
    )
    .unwrap();
    assert_eq!(request.captured_text_len(), first_line.len());

    let candidate =
        compute_layout_job(&mut engine, &request, LayoutExecutionContext::WorkerPool).unwrap();
    let regional = candidate.regional_snapshot();
    assert_eq!(regional.hard_lines(), 0..1);
    assert_eq!(regional.lines()[0].hard_line_range(), 0..first_line.len());
    assert_eq!(engine.provider().request_ranges.len(), 2);
    assert_eq!(
        engine.provider().request_ranges,
        vec![
            0..MAX_SHAPE_FRAGMENT_BYTES,
            MAX_SHAPE_FRAGMENT_BYTES..first_line.len()
        ]
    );

    let first_context_after = &engine.provider().request_contexts[0].1;
    let second_context_before = &engine.provider().request_contexts[1].0;
    assert_eq!(first_context_after.len(), 32);
    assert_eq!(second_context_before.len(), 32);
    assert!(first_context_after.contains('\n'));
    assert!(second_context_before.contains('\n'));
    assert!(regional.lines()[0]
        .rows()
        .iter()
        .flat_map(|row| &row.clusters)
        .any(|cluster| {
            cluster.text_range == (MAX_SHAPE_FRAGMENT_BYTES - 8..MAX_SHAPE_FRAGMENT_BYTES - 7)
        }));
}

#[test]
fn regional_work_is_independent_of_a_million_line_document() {
    const DOCUMENT_LINES: usize = 1_000_000;
    const FIRST_LINE: usize = 750_000;
    let document = Document::new("fixture");
    let mut styles = DocumentLayoutStyles::resolve(document.projection()).unwrap();
    styles.shaping_runs.clear();
    styles.paint_runs.clear();
    styles.paragraphs.clear();
    let origin = 1_500_000usize;
    let mut view = ViewLayout::new(100.0, 100.0);
    assert!(view.begin_layout_job(LayoutJobId(1)));
    let provider = InstrumentedProvider::new(ProviderThreading::AnyWorker);
    let mut engine = LayoutEngine::new(provider);
    let requirements = inspect_layout_provider(&engine);
    let request = LayoutJobRequest {
        table_measurements: None,
        indent_projection: None,
        indent_index: None,
        job_id: LayoutJobId(1),
        priority: LayoutJobPriority::Background,
        document_id: document.id(),
        document_revision: document.revision(),
        configuration_generation: view.configuration_generation(),
        geometry_generation: view.geometry_generation(),
        provider_requirements: requirements,
        region: hard_lines(FIRST_LINE..FIRST_LINE + 3),
        cancellation: LayoutCancellationToken::new(),
        projection_text_len: DOCUMENT_LINES * 2 - 1,
        input: CapturedLayoutInput::Regional {
            text: Arc::from("x\nx\nx"),
            text_origin: origin,
            line_ranges: vec![
                origin..origin + 1,
                origin + 2..origin + 3,
                origin + 4..origin + 5,
            ],
            following_line_range: Some(origin + 6..origin + 7),
            document_hard_line_count: DOCUMENT_LINES,
            styles: Arc::new(styles),
        },
        captured_view: view.capture_for_layout_job(),
    };

    let candidate =
        compute_layout_job(&mut engine, &request, LayoutExecutionContext::WorkerPool).unwrap();
    assert_eq!(request.captured_text_len(), 5);
    assert_eq!(engine.provider().shape_requests, 3);
    assert_eq!(engine.provider().shaped_text_bytes, 3);
    assert_eq!(candidate.regional_snapshot().lines().len(), 3);
    install_layout_job(
        &mut view,
        target(&document, requirements.metrics_generation),
        candidate,
    )
    .unwrap();
    assert_eq!(
        view.height_index_statistics().hard_line_count(),
        DOCUMENT_LINES
    );
    assert!(view.height_index_statistics().run_count() <= 3);
    assert_eq!(
        view.regional_cached_ranges(),
        vec![FIRST_LINE..FIRST_LINE + 3]
    );
    assert!(!view.content_height().is_exact());
}

#[test]
fn million_line_viewport_retains_and_shapes_only_materialized_lines() {
    const DOCUMENT_LINES: usize = 1_000_000;
    const FIRST_LINE: usize = 750_000;
    let document = Document::new("fixture");
    let mut styles = DocumentLayoutStyles::resolve(document.projection()).unwrap();
    styles.shaping_runs.clear();
    styles.paint_runs.clear();
    styles.paragraphs.clear();
    let origin = 1_500_000usize;
    let mut view = ViewLayout::new(100.0, 48.0);
    assert!(view.begin_layout_job(LayoutJobId(1)));
    let provider = InstrumentedProvider::new(ProviderThreading::AnyWorker);
    let mut engine = LayoutEngine::new(provider);
    let requirements = inspect_layout_provider(&engine);
    let request = LayoutJobRequest {
        table_measurements: None,
        indent_projection: None,
        indent_index: None,
        job_id: LayoutJobId(1),
        priority: LayoutJobPriority::ViewportOverscan,
        document_id: document.id(),
        document_revision: document.revision(),
        configuration_generation: view.configuration_generation(),
        geometry_generation: view.geometry_generation(),
        provider_requirements: requirements,
        region: viewport(FIRST_LINE..FIRST_LINE + 3, FIRST_LINE as f32 * 16.0, 48.0),
        cancellation: LayoutCancellationToken::new(),
        projection_text_len: DOCUMENT_LINES * 2 - 1,
        input: CapturedLayoutInput::Regional {
            text: Arc::from("x\nx\nx"),
            text_origin: origin,
            line_ranges: vec![
                origin..origin + 1,
                origin + 2..origin + 3,
                origin + 4..origin + 5,
            ],
            following_line_range: Some(origin + 6..origin + 7),
            document_hard_line_count: DOCUMENT_LINES,
            styles: Arc::new(styles),
        },
        captured_view: view.capture_for_regional_layout_job(origin..origin + 5),
    };

    let candidate =
        compute_layout_job(&mut engine, &request, LayoutExecutionContext::WorkerPool).unwrap();
    assert_eq!(
        candidate.computation_scope(),
        LayoutComputationScope::PartialViewport
    );
    assert_eq!(request.captured_text_len(), 5);
    assert_eq!(engine.provider().shape_requests, 3);
    assert_eq!(engine.provider().shaped_text_bytes, 3);
    install_layout_job(
        &mut view,
        target(&document, requirements.metrics_generation),
        candidate,
    )
    .unwrap();

    let snapshot = view.snapshot().unwrap();
    assert_eq!(snapshot.rows.len(), 3);
    assert_eq!(snapshot.coverage.hard_lines(), FIRST_LINE..FIRST_LINE + 3);
    assert_eq!(snapshot.coverage.document_hard_line_count(), DOCUMENT_LINES);
    assert_eq!(snapshot.rows[0].hard_line_index, FIRST_LINE);
    assert_eq!(snapshot.rows[0].text_range, origin..origin + 1);
    assert_eq!(snapshot.rows[0].y, FIRST_LINE as f32 * 16.0);
    assert_eq!(
        view.height_index_statistics().hard_line_count(),
        DOCUMENT_LINES
    );
    assert!(view.height_index_statistics().run_count() <= 3);
    assert!(!view.content_height().is_exact());
}

#[test]
fn partial_viewport_uses_global_offsets_and_rejects_uncovered_geometry() {
    let document = Document::new("zero\none two\nthree");
    let provider = InstrumentedProvider::new(ProviderThreading::AnyWorker);
    let mut engine = LayoutEngine::new(provider);
    let requirements = inspect_layout_provider(&engine);
    let mut view = ViewLayout::new(200.0, 20.0);
    let expected = document.line_start(1).unwrap()..document.line_end(1).unwrap();
    let request = prepare_layout_job(
        &document,
        &mut view,
        requirements,
        LayoutJobId(1),
        LayoutJobPriority::ChangedVisibleRows,
        viewport(1..2, 16.0, 20.0),
        LayoutCancellationToken::new(),
    )
    .unwrap();
    let candidate =
        compute_layout_job(&mut engine, &request, LayoutExecutionContext::WorkerPool).unwrap();
    install_layout_job(
        &mut view,
        target(&document, requirements.metrics_generation),
        candidate,
    )
    .unwrap();

    let snapshot = view.snapshot().unwrap();
    assert_eq!(engine.provider().request_ranges, vec![expected.clone()]);
    assert_eq!(snapshot.coverage.hard_lines(), 1..2);
    assert!(!snapshot.coverage.prefix_is_exact());
    assert_eq!(snapshot.rows[0].hard_line_index, 1);
    assert_eq!(snapshot.rows[0].hard_line_range, expected);
    assert_eq!(
        snapshot.rows[0].clusters[0].text_range.start,
        expected.start
    );
    let point = snapshot
        .caret_point(expected.start, super::super::BoundaryAffinity::Downstream)
        .unwrap();
    let hit = snapshot
        .hit_test(super::super::LayoutPoint {
            x: snapshot.rows[0].carets[0].x,
            y: snapshot.rows[0].y + 1.0,
        })
        .unwrap();
    assert_eq!(hit.text_offset, point.text_offset);
    assert_eq!(
        snapshot.caret_point(0, super::super::BoundaryAffinity::Downstream),
        Err(LayoutError::OutsideMaterializedCoverage)
    );
    let covered = TextRange::new(
        document.text_point(expected.start).unwrap(),
        document.text_point(expected.end).unwrap(),
    )
    .unwrap();
    assert!(!snapshot
        .selection_rectangles(covered, super::super::BoundaryAffinity::Downstream)
        .unwrap()
        .is_empty());
    let uncovered = TextRange::new(
        document.text_point(0).unwrap(),
        document.text_point(1).unwrap(),
    )
    .unwrap();
    assert_eq!(
        snapshot.selection_rectangles(uncovered, super::super::BoundaryAffinity::Downstream),
        Err(LayoutError::OutsideMaterializedCoverage)
    );
    let crossing = TextRange::new(
        document.text_point(0).unwrap(),
        document.text_point(expected.start + 1).unwrap(),
    )
    .unwrap();
    assert_eq!(
        snapshot.selection_rectangles(crossing, super::super::BoundaryAffinity::Downstream),
        Err(LayoutError::OutsideMaterializedCoverage)
    );
    let visible_crossing =
        TextRange::new(document.text_point(expected.start).unwrap(), crossing.end()).unwrap();
    assert_eq!(
        snapshot
            .materialized_selection_rectangles(
                crossing,
                super::super::BoundaryAffinity::Downstream,
            )
            .unwrap(),
        snapshot
            .selection_rectangles(visible_crossing, super::super::BoundaryAffinity::Downstream,)
            .unwrap(),
    );
    assert!(snapshot
        .materialized_selection_rectangles(
            uncovered,
            super::super::BoundaryAffinity::Downstream,
        )
        .unwrap()
        .is_empty());
    let offscreen_caret = TextRange::new(uncovered.start(), uncovered.start()).unwrap();
    assert!(snapshot
        .materialized_selection_rectangles(
            offscreen_caret,
            super::super::BoundaryAffinity::Downstream,
        )
        .unwrap()
        .is_empty());
    let coverage = snapshot.coverage.vertical_range().unwrap();
    assert_eq!(
        snapshot.hit_test(super::super::LayoutPoint {
            x: 0.0,
            y: coverage.start - 1.0,
        }),
        Err(LayoutError::OutsideMaterializedCoverage)
    );
}

#[test]
fn large_document_selection_geometry_follows_viewport_and_layout_invalidation() {
    let mut document = Document::new("a\u{301} row\n\n".repeat(10_000));
    let provider = InstrumentedProvider::new(ProviderThreading::AnyWorker);
    let mut engine = LayoutEngine::new(provider);
    let mut view = ViewLayout::new(200.0, 32.0);
    let affinity = super::super::BoundaryAffinity::Downstream;
    let original = TextRange::new(
        document.text_point(0).unwrap(),
        document.text_point(document.text_len()).unwrap(),
    )
    .unwrap();
    let mut previous_snapshot: Option<LayoutSnapshot> = None;

    // Move beyond the regional cache, reverse direction, then rebuild
    // after content, width, and font-metrics changes. Selection must use
    // the current geometry without shaping its offscreen extent.
    for (index, first_line) in [0, 10_000, 19_998, 0, 10_000].into_iter().enumerate() {
        if index == 4 {
            document
                .insert(document.line_start(first_line).unwrap(), "W")
                .unwrap();
            view.resize(160.0, 32.0);
            engine
                .provider_mut()
                .inner
                .set_metrics_generation(MetricsGeneration(2));
        }
        let selection = TextRange::new(
            document.text_point(0).unwrap(),
            document.text_point(document.text_len()).unwrap(),
        )
        .unwrap();
        let requirements = inspect_layout_provider(&engine);
        let request = prepare_layout_job(
            &document,
            &mut view,
            requirements,
            LayoutJobId(index as u64 + 1),
            LayoutJobPriority::ChangedVisibleRows,
            viewport(first_line..first_line + 2, first_line as f32 * 16.0, 32.0),
            LayoutCancellationToken::new(),
        )
        .unwrap();
        assert!(request.captured_text_len() < 32);
        let candidate =
            compute_layout_job(&mut engine, &request, LayoutExecutionContext::WorkerPool)
                .unwrap();
        install_layout_job(
            &mut view,
            target(&document, requirements.metrics_generation),
            candidate,
        )
        .unwrap();
        let snapshot = view.snapshot().unwrap();
        assert_eq!(snapshot.coverage.hard_lines(), first_line..first_line + 2);
        assert_eq!(snapshot.rows.len(), 2);
        let rectangles = snapshot
            .materialized_selection_rectangles(selection, affinity)
            .unwrap();
        assert!(rectangles
            .iter()
            .any(|rectangle| rectangle.row_index == 0 && rectangle.rect.width > 0.0));
        assert!(
            rectangles
                .iter()
                .any(|rectangle| rectangle.row_index == 1 && rectangle.rect.width == 0.0),
            "the selected hard break on the last materialized empty row has geometry"
        );
        assert!(rectangles
            .iter()
            .all(|rectangle| rectangle.row_index < snapshot.rows.len()));
        assert_eq!(
            snapshot.selection_rectangles(selection, affinity),
            Err(LayoutError::OutsideMaterializedCoverage)
        );
        if index == 4 {
            assert_eq!(snapshot.metrics_generation, MetricsGeneration(2));
            assert_eq!(snapshot.viewport_width, 160.0);
            assert_eq!(
                snapshot.materialized_selection_rectangles(original, affinity),
                Err(LayoutError::WrongDocumentRevision)
            );
            assert_eq!(
                previous_snapshot
                    .as_ref()
                    .unwrap()
                    .materialized_selection_rectangles(selection, affinity),
                Err(LayoutError::WrongDocumentRevision)
            );
        }
        previous_snapshot = Some(snapshot.clone());
    }
    assert!(engine.provider().shaped_text_bytes < 100);
    let other = Document::new("other");
    let other_selection =
        TextRange::new(other.text_point(0).unwrap(), other.text_point(1).unwrap()).unwrap();
    assert_eq!(
        view.snapshot()
            .unwrap()
            .materialized_selection_rectangles(other_selection, affinity),
        Err(LayoutError::WrongDocument)
    );
}

#[test]
fn partial_viewport_materializes_an_empty_final_hard_line() {
    let document = Document::new("alpha\n");
    let mut engine = LayoutEngine::new(MockTextMeasurementProvider::new());
    let requirements = inspect_layout_provider(&engine);
    let mut view = ViewLayout::new(100.0, 20.0);
    let end = document.text_len();
    let request = prepare_layout_job(
        &document,
        &mut view,
        requirements,
        LayoutJobId(1),
        LayoutJobPriority::ChangedVisibleRows,
        viewport(1..2, 16.0, 20.0),
        LayoutCancellationToken::new(),
    )
    .unwrap();
    assert_eq!(request.captured_text_len(), 0);
    let candidate =
        compute_layout_job(&mut engine, &request, LayoutExecutionContext::WorkerPool).unwrap();
    install_layout_job(
        &mut view,
        target(&document, requirements.metrics_generation),
        candidate,
    )
    .unwrap();

    let snapshot = view.snapshot().unwrap();
    assert_eq!(snapshot.coverage.hard_lines(), 1..2);
    assert_eq!(snapshot.rows.len(), 1);
    assert_eq!(snapshot.rows[0].hard_line_index, 1);
    assert_eq!(snapshot.rows[0].hard_line_range, end..end);
    assert_eq!(snapshot.rows[0].text_range, end..end);
    assert!(snapshot.rows[0].clusters.is_empty());
    assert_eq!(snapshot.rows[0].carets.len(), 2);
    assert!(snapshot.rows[0]
        .carets
        .iter()
        .all(|caret| caret.point.text_offset == end));
    assert_eq!(snapshot.rows[0].y, 16.0);
    assert!(snapshot
        .caret_point(end, super::super::BoundaryAffinity::Downstream)
        .is_ok());
}

#[test]
fn viewport_can_begin_midway_through_a_long_wrapped_hard_line() {
    let long_line = "word ".repeat(500);
    let text = format!("prefix\n{long_line}\ntail");
    let document = Document::new(text);
    let provider = InstrumentedProvider::new(ProviderThreading::AnyWorker);
    let mut engine = LayoutEngine::new(provider);
    let requirements = inspect_layout_provider(&engine);
    let mut view = ViewLayout::new(80.0, 40.0);
    let expected = document.line_start(1).unwrap()..document.line_end(1).unwrap();
    let request = prepare_layout_job(
        &document,
        &mut view,
        requirements,
        LayoutJobId(1),
        LayoutJobPriority::ChangedVisibleRows,
        viewport(1..2, 116.0, 40.0),
        LayoutCancellationToken::new(),
    )
    .unwrap();
    assert_eq!(request.captured_text_len(), long_line.len());
    let candidate =
        compute_layout_job(&mut engine, &request, LayoutExecutionContext::WorkerPool).unwrap();
    assert!(engine.provider().maximum_request_bytes <= MAX_SHAPE_FRAGMENT_BYTES);
    install_layout_job(
        &mut view,
        target(&document, requirements.metrics_generation),
        candidate,
    )
    .unwrap();

    let snapshot = view.snapshot().unwrap();
    assert!(snapshot.rows.len() > 10);
    assert!(snapshot
        .rows
        .iter()
        .all(|row| row.hard_line_index == 1 && row.hard_line_range == expected));
    assert!(snapshot
        .rows
        .iter()
        .flat_map(|row| &row.clusters)
        .all(|cluster| expected.start <= cluster.text_range.start
            && cluster.text_range.end <= expected.end));
    assert_eq!(snapshot.rows[0].y, 16.0);
    assert_eq!(view.viewport_top(), 116.0);
    let hit = snapshot
        .hit_test(super::super::LayoutPoint {
            x: 10.0,
            y: view.viewport_top() + 1.0,
        })
        .unwrap();
    assert!(expected.start <= hit.text_offset && hit.text_offset <= expected.end);
}

#[test]
fn horizontal_scroll_during_a_job_is_not_a_layout_dependency() {
    let document = Document::new(format!("{}\nshort\nshort\nshort", "W".repeat(40)));
    let mut engine = LayoutEngine::new(MockTextMeasurementProvider::new());
    let requirements = inspect_layout_provider(&engine);
    let mut view = ViewLayout::new(100.0, 40.0);
    view.set_wrap(false);
    view.set_viewport_left(40.0).unwrap();
    assert_eq!(view.maximum_viewport_left(), None);

    let request = prepare_layout_job(
        &document,
        &mut view,
        requirements,
        LayoutJobId(1),
        LayoutJobPriority::NewlyExposedRows,
        viewport(1..4, 16.0, 40.0),
        LayoutCancellationToken::new(),
    )
    .unwrap();
    let configuration = request.configuration_generation();

    view.set_viewport_left(60.0).unwrap();
    assert_eq!(view.viewport_left(), 60.0);
    assert_eq!(view.configuration_generation(), configuration);
    assert!(view.snapshot().is_none());

    let candidate =
        compute_layout_job(&mut engine, &request, LayoutExecutionContext::WorkerPool).unwrap();
    install_layout_job(
        &mut view,
        target(&document, requirements.metrics_generation),
        candidate,
    )
    .unwrap();

    assert_eq!(view.viewport_left(), 0.0);
    assert_eq!(view.maximum_viewport_left(), Some(0.0));
    assert!(!view.snapshot().unwrap().content_width_is_exact);
}

#[test]
fn partial_viewport_ignores_a_matching_exact_offscreen_document_width() {
    let document = Document::new(format!("{}\nshort\nshort\nshort", "W".repeat(40)));
    let mut engine = LayoutEngine::new(MockTextMeasurementProvider::new());
    let requirements = inspect_layout_provider(&engine);
    let mut view = ViewLayout::new(100.0, 40.0);
    view.set_wrap(false);
    engine.relayout(&document, &mut view).unwrap();
    let exact_width = view.snapshot().unwrap().content_width;
    assert!(view.maximum_viewport_left().unwrap() > 60.0);
    view.set_viewport_left(60.0).unwrap();

    let request = prepare_layout_job(
        &document,
        &mut view,
        requirements,
        LayoutJobId(1),
        LayoutJobPriority::NewlyExposedRows,
        viewport(1..4, 16.0, 40.0),
        LayoutCancellationToken::new(),
    )
    .unwrap();
    let candidate =
        compute_layout_job(&mut engine, &request, LayoutExecutionContext::WorkerPool).unwrap();
    install_layout_job(
        &mut view,
        target(&document, requirements.metrics_generation),
        candidate,
    )
    .unwrap();

    assert!(view.snapshot().unwrap().content_width_is_exact);
    assert_eq!(view.snapshot().unwrap().content_width, exact_width);
    assert_eq!(view.maximum_viewport_left(), Some(0.0));
    assert_eq!(view.viewport_left(), 0.0);
}

#[test]
fn partial_viewport_preserves_document_insets_and_paragraph_spacing() {
    let document = Document::new("a\nb");
    let mut styles = DocumentLayoutStyles::resolve(document.projection()).unwrap();
    assert_eq!(styles.paragraphs.len(), 2);
    styles.document_insets = super::super::EdgeInsets {
        top: 7.0,
        left: 2.0,
        bottom: 11.0,
        right: 3.0,
    };
    styles.paragraphs[0].margin_top = 3.0;
    styles.paragraphs[0].margin_bottom = 5.0;
    styles.paragraphs[1].margin_top = 2.0;
    styles.paragraphs[1].margin_bottom = 4.0;

    let mut view = ViewLayout::new(200.0, 100.0);
    view.set_insets(super::super::EdgeInsets {
        top: 13.0,
        left: 17.0,
        bottom: 19.0,
        right: 23.0,
    });
    assert!(view.begin_layout_job(LayoutJobId(1)));
    let provider = InstrumentedProvider::new(ProviderThreading::AnyWorker);
    let mut engine = LayoutEngine::new(provider);
    let requirements = inspect_layout_provider(&engine);
    let request = LayoutJobRequest {
        table_measurements: None,
        indent_projection: None,
        indent_index: None,
        job_id: LayoutJobId(1),
        priority: LayoutJobPriority::ChangedVisibleRows,
        document_id: document.id(),
        document_revision: document.revision(),
        configuration_generation: view.configuration_generation(),
        geometry_generation: view.geometry_generation(),
        provider_requirements: requirements,
        region: viewport(0..2, 0.0, 100.0),
        cancellation: LayoutCancellationToken::new(),
        projection_text_len: 3,
        input: CapturedLayoutInput::Regional {
            text: Arc::from("a\nb"),
            text_origin: 0,
            line_ranges: vec![0..1, 2..3],
            following_line_range: None,
            document_hard_line_count: 2,
            styles: Arc::new(styles),
        },
        captured_view: view.capture_for_regional_layout_job(0..3),
    };
    let candidate =
        compute_layout_job(&mut engine, &request, LayoutExecutionContext::WorkerPool).unwrap();
    install_layout_job(
        &mut view,
        target(&document, requirements.metrics_generation),
        candidate,
    )
    .unwrap();

    let snapshot = view.snapshot().unwrap();
    assert_eq!(
        snapshot.content_insets,
        super::super::EdgeInsets {
            top: 20.0,
            left: 19.0,
            bottom: 30.0,
            right: 26.0,
        }
    );
    assert!((snapshot.rows[0].y - 23.0).abs() < 1.0e-5);
    let first_band = view.hard_line_range_height(0..1).unwrap().height() as f32;
    assert!((first_band - (snapshot.rows[0].line_advance + 28.0)).abs() < 1.0e-5);
    assert!((snapshot.rows[1].y - first_band).abs() < 1.0e-5);
    assert!(
        (snapshot.total_height - (snapshot.rows[1].y + snapshot.rows[1].line_advance + 34.0))
            .abs()
            < 1.0e-5
    );
    assert!(snapshot.total_height_is_exact);
    assert_eq!(
        snapshot.coverage.vertical_range().unwrap(),
        0.0..snapshot.total_height
    );
}

#[test]
fn exact_line_spacing_preserves_final_row_extent_in_every_layout_path() {
    let mut document = Document::from_bytes(
        b"first<br>second<br>last".to_vec(),
        crate::document::Encoding::Utf8,
        crate::document::Format::Markdown,
    )
    .unwrap();
    let mut defaults: serde_json::Value =
        serde_json::from_slice(&document.export_style_defaults().unwrap()).unwrap();
    let paragraph = defaults["block_styles"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|style| style["id"] == "Paragraph")
        .unwrap();
    paragraph["character"]["size"] = serde_json::json!(20.0);
    paragraph["block"]["line_spacing"] = serde_json::json!({"Exact": 8.0});
    paragraph["block"]["margin_top"] = serde_json::json!(0.0);
    paragraph["block"]["margin_bottom"] = serde_json::json!(0.0);
    assert!(document
        .initialize_style_defaults(&serde_json::to_vec(&defaults).unwrap())
        .unwrap()
        .is_empty());
    assert_eq!(document.line_count(), 3);
    for regional in [false, true] {
        for wrap in [false, true] {
            let mut engine = LayoutEngine::new(MockTextMeasurementProvider::new());
            let mut view = ViewLayout::new(400., 40.);
            view.set_wrap(wrap);
            for (job, margin) in [(1, 12.), (2, 32.)] {
                let old_configuration = view.configuration_generation();
                view.set_insets(super::super::EdgeInsets {
                    bottom: margin,
                    ..Default::default()
                });
                assert_ne!(view.configuration_generation(), old_configuration);
                if regional {
                    let requirements = inspect_layout_provider(&engine);
                    let request = prepare_layout_job(
                        &document,
                        &mut view,
                        requirements,
                        LayoutJobId(job),
                        LayoutJobPriority::ChangedVisibleRows,
                        viewport(0..3, 0., 40.),
                        LayoutCancellationToken::new(),
                    )
                    .unwrap();
                    let candidate = compute_layout_job(
                        &mut engine,
                        &request,
                        LayoutExecutionContext::WorkerPool,
                    )
                    .unwrap();
                    install_layout_job(
                        &mut view,
                        target(&document, requirements.metrics_generation),
                        candidate,
                    )
                    .unwrap();
                } else {
                    engine.relayout(&document, &mut view).unwrap();
                }
                let snapshot = view.snapshot().unwrap();
                let rows = &snapshot.rows;
                let last = rows.last().unwrap();
                assert_eq!(rows.len(), 3);
                assert_eq!(last.line_advance, 8.);
                assert!(last.natural_height() > last.line_advance);
                assert_eq!(
                    rows[1].y - rows[0].y,
                    8.,
                    "interline spacing remains unchanged"
                );
                assert_eq!(last.y - rows[1].y, 8.);
                assert!((snapshot.total_height - row_bottom(last) - margin).abs() < 0.001,
                    "regional={regional}, wrap={wrap}: final-row bottom {} plus margin {margin} differs from extent {}",
                    row_bottom(last), snapshot.total_height);
                assert!(snapshot.total_height_is_exact);
                assert!(
                    (view.content_height().height() as f32 - snapshot.total_height).abs()
                        < 0.001
                );
                let max_top = snapshot.total_height - view.height();
                view.set_viewport_top(f32::MAX).unwrap();
                assert!((view.viewport_top() - max_top).abs() < 0.001);
            }
        }
    }

    fn row_bottom(row: &super::super::VisualRow) -> f32 {
        let natural = row.y + row.natural_height();
        row.ink_bounds()
            .map_or(natural, |ink| natural.max(ink.y + ink.height))
    }
}

#[test]
fn viewport_long_line_uses_bounded_shape_fragments() {
    let document = Document::new("x".repeat(10_000));
    let provider = InstrumentedProvider::new(ProviderThreading::AnyWorker);
    let mut engine = LayoutEngine::new(provider);
    let requirements = inspect_layout_provider(&engine);
    let mut view = ViewLayout::new(100.0, 100.0);
    view.set_wrap(false);
    let request = prepare_layout_job(
        &document,
        &mut view,
        requirements,
        LayoutJobId(1),
        LayoutJobPriority::Background,
        viewport(0..1, 0.0, 100.0),
        LayoutCancellationToken::new(),
    )
    .unwrap();
    let candidate =
        compute_layout_job(&mut engine, &request, LayoutExecutionContext::WorkerPool).unwrap();
    assert_eq!(
        candidate.computation_scope(),
        LayoutComputationScope::PartialViewport
    );
    assert_eq!(engine.provider().shaped_text_bytes, 10_000);
    assert!(engine.provider().maximum_request_bytes <= MAX_SHAPE_FRAGMENT_BYTES);
    assert_eq!(engine.provider().shape_requests, 3);
    assert_eq!(candidate.regional_snapshot().lines()[0].rows().len(), 1);
}

#[test]
fn multi_megabyte_wrapped_viewport_captures_and_computes_one_bounded_slice() {
    const LONG_LINE_BYTES: usize = 2 * 1024 * 1024;
    let text = "word ".repeat(LONG_LINE_BYTES / 5 + 1);
    let document = Document::new(text[..LONG_LINE_BYTES].to_owned());
    let provider = InstrumentedProvider::new(ProviderThreading::AnyWorker);
    let mut engine = LayoutEngine::new(provider);
    let requirements = inspect_layout_provider(&engine);
    let mut view = ViewLayout::new(96.0, 80.0);
    let request = prepare_layout_job(
        &document,
        &mut view,
        requirements,
        LayoutJobId(1),
        LayoutJobPriority::ChangedVisibleRows,
        viewport(0..1, 0.0, 80.0),
        LayoutCancellationToken::new(),
    )
    .unwrap();

    assert!(
        request.captured_text_len()
            <= MAX_LONG_LINE_LAYOUT_SLICE_BYTES + LONG_LINE_CAPTURE_CONTEXT_BYTES * 2,
        "bounded viewport capture unexpectedly retained {} bytes",
        request.captured_text_len()
    );
    assert!(request.captured_text_len() < LONG_LINE_BYTES / 16);

    let candidate =
        compute_layout_job(&mut engine, &request, LayoutExecutionContext::WorkerPool).unwrap();
    let regional = candidate.regional_snapshot();
    let line = &regional.lines()[0];
    let checkpoint = line.next_checkpoint().unwrap();
    let work = regional.work_statistics();
    assert!(work.segmented_text_bytes() <= MAX_LONG_LINE_LAYOUT_SLICE_BYTES);
    assert!(work.shaping_fragment_count() > 1);
    assert!(work.maximum_shaping_fragment_bytes() <= MAX_SHAPE_FRAGMENT_BYTES);
    assert_eq!(
        work.wrapped_cluster_count(),
        engine.provider().shaped_text_bytes
    );
    assert!(work.maximum_wrap_checkpoint_clusters() <= CANCELLATION_CLUSTER_BATCH);
    assert!(work.maximum_position_checkpoint_clusters() <= CANCELLATION_CLUSTER_BATCH);
    assert!(line.text_coverage().end < LONG_LINE_BYTES);
    assert_eq!(checkpoint.next_text_offset(), line.text_coverage().end);
    assert_eq!(checkpoint.completed_visual_rows(), line.rows().len());
    assert!(checkpoint.cumulative_advance() > 0.0);
    assert_eq!(
        checkpoint.last_candidate_break(),
        Some(checkpoint.next_text_offset())
    );
    assert!(checkpoint.continuation_width() > 0.0);
    assert!(line.rows().last().unwrap().wraps_to_next);
    assert!(!line.height_is_exact());
    let coverage_end = line.text_coverage().end;
    let next_offset = checkpoint.next_text_offset();

    install_layout_job(
        &mut view,
        target(&document, requirements.metrics_generation),
        candidate,
    )
    .unwrap();
    let snapshot = view.snapshot().unwrap();
    assert!(!snapshot.total_height_is_exact);
    assert_eq!(view.maximum_viewport_left(), Some(0.0));
    assert!(view.regional_cached_ranges().is_empty());
    assert!(snapshot
        .caret_point(coverage_end, super::super::BoundaryAffinity::Upstream,)
        .is_ok());
    assert_eq!(
        snapshot.caret_point(next_offset + 1, super::super::BoundaryAffinity::Downstream,),
        Err(LayoutError::OutsideMaterializedCoverage)
    );
}

#[test]
fn multi_megabyte_unwrapped_line_streams_and_retains_only_horizontal_geometry() {
    const LONG_LINE_BYTES: usize = 2 * 1024 * 1024;
    let document = Document::new("x".repeat(LONG_LINE_BYTES));
    let mut engine = LayoutEngine::new(FragmentAggregateProvider::default());
    let requirements = inspect_layout_provider(&engine);
    let mut view = ViewLayout::new(96.0, 80.0);
    view.set_wrap(false);
    let request = prepare_layout_job(
        &document,
        &mut view,
        requirements,
        LayoutJobId(1),
        LayoutJobPriority::ChangedVisibleRows,
        viewport(0..1, 0.0, 80.0),
        LayoutCancellationToken::new(),
    )
    .unwrap();
    assert_eq!(
        request.captured_text_len(),
        0,
        "capture must share the immutable tree"
    );

    let candidate =
        compute_layout_job(&mut engine, &request, LayoutExecutionContext::WorkerPool).unwrap();
    let regional = candidate.regional_snapshot();
    let work = regional.work_statistics();
    assert!(work.segmented_text_bytes() >= LONG_LINE_BYTES);
    assert!(work.segmented_text_bytes() <= LONG_LINE_BYTES + MAX_SHAPE_FRAGMENT_BYTES * 4);
    assert!(work.shaping_fragment_count() >= LONG_LINE_BYTES / MAX_SHAPE_FRAGMENT_BYTES);
    assert_eq!(
        work.maximum_shaping_fragment_bytes(),
        MAX_SHAPE_FRAGMENT_BYTES
    );
    assert_eq!(
        engine.provider().maximum_request_bytes,
        MAX_SHAPE_FRAGMENT_BYTES
    );
    assert!(engine.provider().shaped_bytes <= LONG_LINE_BYTES + MAX_SHAPE_FRAGMENT_BYTES * 4);
    assert!(regional.lines()[0].rows()[0].clusters.len() <= 4);
    assert!(work.maximum_wrap_checkpoint_clusters() <= CANCELLATION_CLUSTER_BATCH);
    assert!(work.maximum_position_checkpoint_clusters() <= CANCELLATION_CLUSTER_BATCH);
    assert_eq!(regional.lines()[0].rows().len(), 1);
    assert_eq!(regional.lines()[0].text_coverage(), 0..LONG_LINE_BYTES);
    assert!(regional.lines()[0].height_is_exact());
    assert!(regional.lines()[0].next_checkpoint().is_none());
    install_layout_job(
        &mut view,
        target(&document, requirements.metrics_generation),
        candidate,
    )
    .unwrap();
    assert!(view.maximum_viewport_left().unwrap() > LONG_LINE_BYTES as f32 / 2.0);
    assert!(view.snapshot().unwrap().has_horizontal_materialization());
    assert!(view.regional_cached_ranges().is_empty());
    assert_eq!(
        view.snapshot().unwrap().caret_point(
            LONG_LINE_BYTES / 2,
            super::super::BoundaryAffinity::Downstream
        ),
        Err(LayoutError::OutsideMaterializedCoverage)
    );
}

#[test]
fn mixed_short_and_giant_viewport_lines_share_text_but_explicit_complete_geometry_does_not() {
    for giant in ["a".repeat(80_000), "word ".repeat(20_000)] {
        let document = Document::new(format!("short\n{giant}\ntail"));
        let work = crate::document::WorkMeasurement::start();
        let engine = LayoutEngine::new(MockTextMeasurementProvider::new());
        let requirements = inspect_layout_provider(&engine);
        let mut view = ViewLayout::new(120.0, 80.0);
        let request = prepare_layout_job(
            &document,
            &mut view,
            requirements,
            LayoutJobId(1),
            LayoutJobPriority::ChangedVisibleRows,
            viewport(0..3, 0.0, 80.0),
            LayoutCancellationToken::new(),
        )
        .unwrap();
        assert_eq!(request.captured_text_len(), 0);
        assert!(matches!(
            request.input,
            CapturedLayoutInput::UnwrappedViewport { .. }
        ));
        work.assert_no_text_flattening();

        let work = crate::document::WorkMeasurement::start();
        let complete = LayoutJobRegion::Viewport(
            ViewportLayoutRegion::new(0..3, 0.0, 80.0)
                .unwrap()
                .with_complete_horizontal_geometry(),
        );
        let request = prepare_layout_job(
            &document,
            &mut view,
            requirements,
            LayoutJobId(2),
            LayoutJobPriority::ChangedVisibleRows,
            complete,
            LayoutCancellationToken::new(),
        )
        .unwrap();
        assert_eq!(
            request.captured_text_len(),
            document.projection().text_tree().byte_len()
        );
        let work = work.finish();
        assert_eq!(work.formatted_compatibility_materialized_bytes, 0);
        assert_eq!(work.formatted_full_range_copied_bytes, request.captured_text_len());
    }
}

#[test]
fn giant_word_inside_paragraph_captures_tree_for_overflow_continuation() {
    let word_bytes = 2 * 1024 * 1024;
    let document = Document::new(format!("prefix {} tail\nfollowing", "a".repeat(word_bytes)));
    let work = crate::document::WorkMeasurement::start();
    let mut engine = LayoutEngine::new(MockTextMeasurementProvider::new());
    let requirements = inspect_layout_provider(&engine);
    let mut view = ViewLayout::new(120.0, 80.0);
    let first = prepare_layout_job(
        &document,
        &mut view,
        requirements,
        LayoutJobId(1),
        LayoutJobPriority::ChangedVisibleRows,
        viewport(0..1, 0.0, 80.0),
        LayoutCancellationToken::new(),
    )
    .unwrap();
    assert!(
        first.captured_text_len()
            <= MAX_LONG_LINE_LAYOUT_SLICE_BYTES + LONG_LINE_CAPTURE_CONTEXT_BYTES * 2
    );
    let first =
        compute_layout_job(&mut engine, &first, LayoutExecutionContext::WorkerPool).unwrap();
    let checkpoint = first.next_long_line_checkpoint().unwrap().clone();
    assert_eq!(checkpoint.next_text_offset(), 7);
    let resumed = prepare_layout_job(
        &document,
        &mut view,
        requirements,
        LayoutJobId(2),
        LayoutJobPriority::ChangedVisibleRows,
        LayoutJobRegion::Viewport(
            ViewportLayoutRegion::resume_long_line(checkpoint.clone(), 0.0, 80.0).unwrap(),
        ),
        LayoutCancellationToken::new(),
    )
    .unwrap();
    assert_eq!(resumed.captured_text_len(), 0);
    assert_eq!(resumed.capture_statistics().regional_text_bytes(), 0);
    match &resumed.input {
        CapturedLayoutInput::StreamingOverflowSlice {
            line_slice,
            following_line_range,
            ..
        } => {
            assert_eq!(line_slice.work_range, 7..word_bytes + 8);
            assert_eq!(line_slice.full_range, 0..word_bytes + 12);
            assert!(
                following_line_range.is_some(),
                "width-fit fallback retains the following paragraph"
            );
        }
        _ => panic!("giant word continuation must share the text tree"),
    }
    work.assert_no_text_flattening();
    view.resize(90.0, 80.0);
    assert!(matches!(
        prepare_layout_job(
            &document,
            &mut view,
            requirements,
            LayoutJobId(3),
            LayoutJobPriority::ChangedVisibleRows,
            LayoutJobRegion::Viewport(
                ViewportLayoutRegion::resume_long_line(checkpoint, 0.0, 80.0).unwrap()
            ),
            LayoutCancellationToken::new()
        ),
        Err(LayoutJobError::InvalidLongLineCheckpoint(_))
    ));
}

#[test]
fn streamed_overflow_between_prefix_and_tail_matches_complete_row_geometry() {
    let text = format!("prefix {} tail", "AVfi".repeat(24_000));
    let document = Document::new(text);
    let mut engine = LayoutEngine::new(MockTextMeasurementProvider::new());
    let requirements = inspect_layout_provider(&engine);
    let mut view = ViewLayout::new(120.0, 80.0);
    let mut checkpoint = None;
    let mut rows = Vec::new();
    for job in 1..=5 {
        let region = checkpoint.take().map_or_else(
            || viewport(0..1, 0.0, 80.0),
            |checkpoint| {
                LayoutJobRegion::Viewport(
                    ViewportLayoutRegion::resume_long_line(checkpoint, 0.0, 80.0).unwrap(),
                )
            },
        );
        let request = prepare_layout_job(
            &document,
            &mut view,
            requirements,
            LayoutJobId(job),
            LayoutJobPriority::ChangedVisibleRows,
            region,
            LayoutCancellationToken::new(),
        )
        .unwrap();
        let candidate =
            compute_layout_job(&mut engine, &request, LayoutExecutionContext::WorkerPool)
                .unwrap();
        let line = &candidate.regional_snapshot().lines()[0];
        rows.extend(line.rows().iter().cloned());
        checkpoint = line.next_checkpoint().cloned();
        if checkpoint.is_none() {
            assert!(line.height_is_exact());
            break;
        }
    }
    assert!(checkpoint.is_none());
    assert_eq!(rows.len(), 3);
    assert!(rows[1].clusters.len() < 5000);
    let mut full_engine = LayoutEngine::new(MockTextMeasurementProvider::new());
    let mut full_view = ViewLayout::new(120.0, 80.0);
    full_engine.relayout(&document, &mut full_view).unwrap();
    let complete = &full_view.snapshot().unwrap().rows;
    assert_eq!(rows.len(), complete.len());
    for (row, expected) in rows.iter().zip(complete.iter()) {
        assert_eq!(row.text_range, expected.text_range);
        assert_eq!(row.hard_line_range, expected.hard_line_range);
        assert_eq!(row.fragment_index, expected.fragment_index);
        assert_eq!(row.wrapped_from_previous, expected.wrapped_from_previous);
        assert_eq!(row.wraps_to_next, expected.wraps_to_next);
        assert_eq!(row.y, expected.y);
        assert_eq!(row.baseline, expected.baseline);
        assert_eq!(row.width, expected.width);
        for cluster in &row.clusters {
            let actual = expected
                .clusters
                .iter()
                .find(|candidate| candidate.text_range == cluster.text_range)
                .unwrap();
            assert_eq!(cluster.x, actual.x);
            assert_eq!(cluster.advance, actual.advance);
        }
    }
}

#[test]
fn resumed_wrapped_slices_are_geometry_equivalent_to_complete_layout() {
    let text = "word ".repeat(32_000);
    assert!(text.len() > MAX_LONG_LINE_LAYOUT_SLICE_BYTES * 2);
    let document = Document::new(text.clone());
    let mut regional_engine =
        LayoutEngine::new(InstrumentedProvider::new(ProviderThreading::AnyWorker));
    let requirements = inspect_layout_provider(&regional_engine);
    let mut regional_view = ViewLayout::new(93.0, 64.0);
    let mut checkpoint = None;
    let mut rows = Vec::new();
    let mut job = 1_u64;

    loop {
        let region = checkpoint.take().map_or_else(
            || viewport(0..1, 0.0, 64.0),
            |checkpoint| {
                LayoutJobRegion::Viewport(
                    ViewportLayoutRegion::resume_long_line(checkpoint, 0.0, 64.0).unwrap(),
                )
            },
        );
        let request = prepare_layout_job(
            &document,
            &mut regional_view,
            requirements,
            LayoutJobId(job),
            LayoutJobPriority::ChangedVisibleRows,
            region,
            LayoutCancellationToken::new(),
        )
        .unwrap();
        let candidate = compute_layout_job(
            &mut regional_engine,
            &request,
            LayoutExecutionContext::WorkerPool,
        )
        .unwrap();
        let line = &candidate.regional_snapshot().lines()[0];
        rows.extend(line.rows().iter().cloned());
        checkpoint = line.next_checkpoint().cloned();
        job += 1;
        if checkpoint.is_none() {
            assert!(line.height_is_exact());
            break;
        }
    }

    let mut full_engine = LayoutEngine::new(MockTextMeasurementProvider::new());
    let mut full_view = ViewLayout::new(93.0, 64.0);
    full_engine.relayout(&document, &mut full_view).unwrap();
    let full_rows = &full_view.snapshot().unwrap().rows;
    assert_eq!(rows.len(), full_rows.len());
    for (resumed, full) in rows.iter().zip(full_rows.iter()) {
        assert_eq!(resumed.text_range, full.text_range);
        assert_eq!(resumed.wrapped_from_previous, full.wrapped_from_previous);
        assert_eq!(resumed.wraps_to_next, full.wraps_to_next);
        assert_eq!(resumed.width, full.width);
        assert_eq!(resumed.y, full.y);
        assert_eq!(resumed.baseline, full.baseline);
        assert_eq!(resumed.clusters, full.clusters);
    }
}

#[test]
fn resize_invalidates_a_long_line_continuation_before_capture() {
    let document = Document::new("word ".repeat(MAX_LONG_LINE_LAYOUT_SLICE_BYTES / 2));
    let mut engine = LayoutEngine::new(MockTextMeasurementProvider::new());
    let requirements = inspect_layout_provider(&engine);
    let mut view = ViewLayout::new(96.0, 64.0);
    let request = prepare_layout_job(
        &document,
        &mut view,
        requirements,
        LayoutJobId(1),
        LayoutJobPriority::ChangedVisibleRows,
        viewport(0..1, 0.0, 64.0),
        LayoutCancellationToken::new(),
    )
    .unwrap();
    let candidate =
        compute_layout_job(&mut engine, &request, LayoutExecutionContext::WorkerPool).unwrap();
    let checkpoint = candidate.next_long_line_checkpoint().unwrap().clone();

    view.resize(80.0, 64.0);
    let region = LayoutJobRegion::Viewport(
        ViewportLayoutRegion::resume_long_line(checkpoint, 0.0, 64.0).unwrap(),
    );
    assert_eq!(
        prepare_layout_job(
            &document,
            &mut view,
            requirements,
            LayoutJobId(2),
            LayoutJobPriority::ChangedVisibleRows,
            region,
            LayoutCancellationToken::new(),
        )
        .unwrap_err(),
        LayoutJobError::InvalidLongLineCheckpoint(
            "checkpoint identities or hard-line extent are stale"
        )
    );
    assert_eq!(view.active_layout_job(), Some(LayoutJobId(1)));
}

#[test]
fn new_document_revision_replaces_viewport_cache_and_reconciles_line_count() {
    let mut document = Document::new("zero\none\ntwo\nthree");
    let mut engine = LayoutEngine::new(InstrumentedProvider::new(ProviderThreading::AnyWorker));
    let requirements = inspect_layout_provider(&engine);
    let mut view = ViewLayout::new(100.0, 100.0);
    let first = prepare_layout_job(
        &document,
        &mut view,
        requirements,
        LayoutJobId(1),
        LayoutJobPriority::Background,
        viewport(1..3, 16.0, 100.0),
        LayoutCancellationToken::new(),
    )
    .unwrap();
    let first =
        compute_layout_job(&mut engine, &first, LayoutExecutionContext::WorkerPool).unwrap();
    install_layout_job(
        &mut view,
        target(&document, requirements.metrics_generation),
        first,
    )
    .unwrap();
    assert_eq!(view.regional_cached_ranges(), vec![1..3]);
    assert_eq!(view.height_index_statistics().hard_line_count(), 4);

    document.insert(0, "new\n").unwrap();
    let second = prepare_layout_job(
        &document,
        &mut view,
        requirements,
        LayoutJobId(2),
        LayoutJobPriority::ChangedVisibleRows,
        viewport(0..1, 0.0, 100.0),
        LayoutCancellationToken::new(),
    )
    .unwrap();
    let second =
        compute_layout_job(&mut engine, &second, LayoutExecutionContext::WorkerPool).unwrap();
    install_layout_job(
        &mut view,
        target(&document, requirements.metrics_generation),
        second,
    )
    .unwrap();
    assert_eq!(view.regional_cached_ranges(), vec![0..1]);
    assert_eq!(view.height_index_statistics().hard_line_count(), 5);
    assert!(!view.content_height().is_exact());
    assert_eq!(view.snapshot().unwrap().coverage.hard_lines(), 0..1);

    view.resize(60.0, 100.0);
    assert_eq!(
        view.regional_cache_statistics(),
        RegionalLayoutCacheStatistics::default()
    );
}

#[test]
fn regional_completion_permutation_installs_only_the_current_job() {
    let document = Document::new("zero\none\ntwo");
    let mut engine = LayoutEngine::new(MockTextMeasurementProvider::new());
    let requirements = inspect_layout_provider(&engine);
    let mut view = ViewLayout::new(100.0, 100.0);
    let first = prepare_layout_job(
        &document,
        &mut view,
        requirements,
        LayoutJobId(1),
        LayoutJobPriority::Background,
        hard_lines(0..1),
        LayoutCancellationToken::new(),
    )
    .unwrap();
    let second = prepare_layout_job(
        &document,
        &mut view,
        requirements,
        LayoutJobId(2),
        LayoutJobPriority::ChangedVisibleRows,
        hard_lines(2..3),
        LayoutCancellationToken::new(),
    )
    .unwrap();
    let first =
        compute_layout_job(&mut engine, &first, LayoutExecutionContext::WorkerPool).unwrap();
    let second =
        compute_layout_job(&mut engine, &second, LayoutExecutionContext::WorkerPool).unwrap();
    install_layout_job(
        &mut view,
        target(&document, requirements.metrics_generation),
        second,
    )
    .unwrap();
    assert_eq!(view.regional_cached_ranges(), vec![2..3]);
    assert_eq!(
        install_layout_job(
            &mut view,
            target(&document, requirements.metrics_generation),
            first,
        ),
        Err(LayoutJobInstallRejection::Superseded {
            installed: LayoutJobId(2),
            candidate: LayoutJobId(1),
        })
    );
    assert_eq!(view.regional_cached_ranges(), vec![2..3]);
}

#[test]
fn hard_line_then_viewport_merges_cache_heights_and_reuses_shapes() {
    let document = Document::new("same\nmiddle\nsame");
    let provider = InstrumentedProvider::new(ProviderThreading::AnyWorker);
    let mut engine = LayoutEngine::new(provider);
    let requirements = inspect_layout_provider(&engine);
    let mut view = ViewLayout::new(120.0, 40.0);

    for (job, range) in [(LayoutJobId(1), 0..1), (LayoutJobId(2), 2..3)] {
        let request = prepare_layout_job(
            &document,
            &mut view,
            requirements,
            job,
            LayoutJobPriority::Background,
            hard_lines(range),
            LayoutCancellationToken::new(),
        )
        .unwrap();
        let candidate =
            compute_layout_job(&mut engine, &request, LayoutExecutionContext::WorkerPool)
                .unwrap();
        install_layout_job(
            &mut view,
            target(&document, requirements.metrics_generation),
            candidate,
        )
        .unwrap();
    }
    assert_eq!(engine.provider().shape_requests, 1);
    assert_eq!(view.regional_cached_ranges(), vec![0..1, 2..3]);
    assert!(view.snapshot().is_none());

    let viewport_top = view.hard_line_prefix_height(2).unwrap().height() as f32;
    let request = prepare_layout_job(
        &document,
        &mut view,
        requirements,
        LayoutJobId(3),
        LayoutJobPriority::ChangedVisibleRows,
        viewport(2..3, viewport_top, 40.0),
        LayoutCancellationToken::new(),
    )
    .unwrap();
    let candidate =
        compute_layout_job(&mut engine, &request, LayoutExecutionContext::WorkerPool).unwrap();
    assert_eq!(engine.provider().shape_requests, 1);
    install_layout_job(
        &mut view,
        target(&document, requirements.metrics_generation),
        candidate,
    )
    .unwrap();

    assert_eq!(view.regional_cached_ranges(), vec![0..1, 2..3]);
    assert!(view.hard_line_range_height(0..1).unwrap().is_exact());
    assert!(!view.hard_line_range_height(1..2).unwrap().is_exact());
    assert!(view.hard_line_range_height(2..3).unwrap().is_exact());
    assert_eq!(view.snapshot().unwrap().coverage.hard_lines(), 2..3);
    assert_eq!(view.snapshot().unwrap().rows[0].hard_line_index, 2);
    assert!(!view.content_height().is_exact());
}

#[test]
fn hard_line_refinement_before_partial_viewport_repositions_it_atomically() {
    let document = Document::new("zero\none\ntwo\nthree");
    let mut engine = LayoutEngine::new(MockTextMeasurementProvider::new());
    let requirements = inspect_layout_provider(&engine);
    let mut view = ViewLayout::new(120.0, 20.0);
    let viewport_request = prepare_layout_job(
        &document,
        &mut view,
        requirements,
        LayoutJobId(1),
        LayoutJobPriority::ChangedVisibleRows,
        viewport(2..3, 32.0, 20.0),
        LayoutCancellationToken::new(),
    )
    .unwrap();
    let viewport_candidate = compute_layout_job(
        &mut engine,
        &viewport_request,
        LayoutExecutionContext::WorkerPool,
    )
    .unwrap();
    install_layout_job(
        &mut view,
        target(&document, requirements.metrics_generation),
        viewport_candidate,
    )
    .unwrap();
    assert_eq!(view.snapshot().unwrap().rows[0].y, 32.0);

    let refinement = prepare_layout_job(
        &document,
        &mut view,
        requirements,
        LayoutJobId(2),
        LayoutJobPriority::Background,
        hard_lines(0..1),
        LayoutCancellationToken::new(),
    )
    .unwrap();
    let refinement =
        compute_layout_job(&mut engine, &refinement, LayoutExecutionContext::WorkerPool)
            .unwrap();
    let installed = install_layout_job(
        &mut view,
        target(&document, requirements.metrics_generation),
        refinement,
    )
    .unwrap();

    let prefix = view.hard_line_prefix_height(2).unwrap();
    assert!(!prefix.is_exact());
    let snapshot = view.snapshot().unwrap();
    assert_eq!(snapshot.revision, installed.layout_revision);
    assert_eq!(snapshot.rows[0].y, prefix.height() as f32);
    assert_eq!(
        snapshot.coverage.vertical_range().unwrap().start,
        prefix.height() as f32
    );
    assert_eq!(view.viewport_top(), prefix.height() as f32);
    assert_eq!(snapshot.total_height, view.content_height().height() as f32);
    assert_eq!(view.regional_cached_ranges(), vec![0..1, 2..3]);
}

#[test]
fn deterministic_completion_permutation_installs_only_newest_job() {
    let document = Document::new("alpha\nbeta");
    let mut engine = LayoutEngine::new(MockTextMeasurementProvider::new());
    let requirements = inspect_layout_provider(&engine);
    let mut view = ViewLayout::new(120.0, 100.0);

    let first = prepare_layout_job(
        &document,
        &mut view,
        requirements,
        LayoutJobId(1),
        LayoutJobPriority::ViewportOverscan,
        hard_lines(0..1),
        LayoutCancellationToken::new(),
    )
    .unwrap();
    let viewport_height = view.height();
    let second = prepare_layout_job(
        &document,
        &mut view,
        requirements,
        LayoutJobId(2),
        LayoutJobPriority::ChangedVisibleRows,
        LayoutJobRegion::Viewport(
            ViewportLayoutRegion::new(0..2, 0.0, viewport_height).unwrap(),
        ),
        LayoutCancellationToken::new(),
    )
    .unwrap();

    // Deliberately complete the second request first.
    let second_candidate =
        compute_layout_job(&mut engine, &second, LayoutExecutionContext::WorkerPool).unwrap();
    let first_candidate =
        compute_layout_job(&mut engine, &first, LayoutExecutionContext::WorkerPool).unwrap();
    assert_eq!(
        second_candidate.computation_scope(),
        LayoutComputationScope::PartialViewport
    );

    let installed = install_layout_job(
        &mut view,
        target(&document, requirements.metrics_generation),
        second_candidate,
    )
    .unwrap();
    assert_eq!(installed.job_id, LayoutJobId(2));
    assert!(view.content_height().is_exact());
    assert_eq!(view.height_index_statistics().hard_line_count(), 2);
    let snapshot = view.snapshot().unwrap().clone();
    let installed_height = view.content_height();

    assert_eq!(
        install_layout_job(
            &mut view,
            target(&document, requirements.metrics_generation),
            first_candidate,
        ),
        Err(LayoutJobInstallRejection::Superseded {
            installed: LayoutJobId(2),
            candidate: LayoutJobId(1),
        })
    );
    assert_eq!(view.snapshot(), Some(&snapshot));
    assert_eq!(view.content_height(), installed_height);
}

#[test]
fn resize_rejects_partial_viewport_candidate_without_replacing_snapshot() {
    let document = Document::new("some words that wrap");
    let mut engine = LayoutEngine::new(MockTextMeasurementProvider::new());
    let mut view = ViewLayout::new(200.0, 100.0);
    engine.relayout(&document, &mut view).unwrap();
    let original = view.snapshot().unwrap().clone();
    let requirements = inspect_layout_provider(&engine);
    let request = prepare_layout_job(
        &document,
        &mut view,
        requirements,
        LayoutJobId(10),
        LayoutJobPriority::ChangedVisibleRows,
        viewport(0..1, 0.0, 100.0),
        LayoutCancellationToken::new(),
    )
    .unwrap();
    let candidate =
        compute_layout_job(&mut engine, &request, LayoutExecutionContext::WorkerPool).unwrap();

    view.resize(60.0, 100.0);
    let invalidated_height = view.content_height();
    assert!(!invalidated_height.is_exact());
    assert!(matches!(
        install_layout_job(
            &mut view,
            target(&document, requirements.metrics_generation),
            candidate,
        ),
        Err(LayoutJobInstallRejection::StaleConfiguration { .. })
    ));
    assert_eq!(view.snapshot(), Some(&original));
    assert_eq!(view.content_height(), invalidated_height);
}

#[test]
fn document_edit_rejects_stale_viewport_candidate_atomically() {
    let mut document = Document::new("before");
    let mut engine = LayoutEngine::new(MockTextMeasurementProvider::new());
    let requirements = inspect_layout_provider(&engine);
    let mut view = ViewLayout::new(100.0, 100.0);
    let initial_height = view.content_height();
    let request = prepare_layout_job(
        &document,
        &mut view,
        requirements,
        LayoutJobId(1),
        LayoutJobPriority::NewlyExposedRows,
        viewport(0..1, 0.0, 100.0),
        LayoutCancellationToken::new(),
    )
    .unwrap();
    let candidate =
        compute_layout_job(&mut engine, &request, LayoutExecutionContext::WorkerPool).unwrap();
    document
        .apply_edits(vec![TextEdit::new(6..6, " after")])
        .unwrap();

    assert!(matches!(
        install_layout_job(
            &mut view,
            target(&document, requirements.metrics_generation),
            candidate,
        ),
        Err(LayoutJobInstallRejection::StaleDocumentRevision { .. })
    ));
    assert!(view.snapshot().is_none());
    assert_eq!(view.content_height(), initial_height);
}

#[test]
fn stale_top_level_result_is_rejected_but_exact_content_cache_hit_is_revalidated() {
    let mut document = Document::new("same\nother");
    let provider = InstrumentedProvider::new(ProviderThreading::AnyWorker);
    let mut engine = LayoutEngine::new(provider);
    let requirements = inspect_layout_provider(&engine);
    let mut view = ViewLayout::new(100.0, 100.0);

    let stale_request = prepare_layout_job(
        &document,
        &mut view,
        requirements,
        LayoutJobId(1),
        LayoutJobPriority::Background,
        hard_lines(0..1),
        LayoutCancellationToken::new(),
    )
    .unwrap();
    let stale_candidate = compute_layout_job(
        &mut engine,
        &stale_request,
        LayoutExecutionContext::WorkerPool,
    )
    .unwrap();
    assert_eq!(engine.provider().shape_requests, 1);

    // Change an unrelated hard line. The old top-level result is stale,
    // while its content-keyed shaping fragment remains safe only after the
    // new request has revalidated text, bounded context, style, direction,
    // environment, and metrics through the complete cache key.
    let old_revision = document.revision();
    document.insert(document.text_len(), "!").unwrap();
    let current_request = prepare_layout_job(
        &document,
        &mut view,
        requirements,
        LayoutJobId(2),
        LayoutJobPriority::ChangedVisibleRows,
        hard_lines(0..1),
        LayoutCancellationToken::new(),
    )
    .unwrap();
    let current_candidate = compute_layout_job(
        &mut engine,
        &current_request,
        LayoutExecutionContext::WorkerPool,
    )
    .unwrap();
    assert_eq!(engine.provider().shape_requests, 1);
    assert_eq!(current_candidate.document_revision(), document.revision());
    install_layout_job(
        &mut view,
        target(&document, requirements.metrics_generation),
        current_candidate,
    )
    .unwrap();

    assert_eq!(
        install_layout_job(
            &mut view,
            target(&document, requirements.metrics_generation),
            stale_candidate,
        ),
        Err(LayoutJobInstallRejection::StaleDocumentRevision {
            expected: document.revision(),
            actual: old_revision,
        })
    );
    assert_eq!(view.regional_cached_ranges(), vec![0..1]);
}

#[test]
fn cancellation_before_during_and_after_compute_never_publishes() {
    let document = Document::new("cancel me");
    let provider = InstrumentedProvider::new(ProviderThreading::AnyWorker);
    let mut engine = LayoutEngine::new(provider);
    let requirements = inspect_layout_provider(&engine);
    let mut view = ViewLayout::new(100.0, 100.0);
    let initial_height = view.content_height();

    let before_token = LayoutCancellationToken::new();
    let before = prepare_layout_job(
        &document,
        &mut view,
        requirements,
        LayoutJobId(1),
        LayoutJobPriority::Background,
        viewport(0..1, 0.0, 100.0),
        before_token.clone(),
    )
    .unwrap();
    before_token.cancel();
    assert_eq!(
        compute_layout_job(&mut engine, &before, LayoutExecutionContext::WorkerPool)
            .unwrap_err(),
        LayoutJobError::Cancelled
    );
    assert_eq!(engine.provider().shape_calls, 0);

    let during_token = LayoutCancellationToken::new();
    let during = prepare_layout_job(
        &document,
        &mut view,
        requirements,
        LayoutJobId(2),
        LayoutJobPriority::ViewportOverscan,
        viewport(0..1, 0.0, 100.0),
        during_token.clone(),
    )
    .unwrap();
    engine.provider_mut().cancel_during_shape = Some(during_token);
    assert_eq!(
        compute_layout_job(&mut engine, &during, LayoutExecutionContext::WorkerPool)
            .unwrap_err(),
        LayoutJobError::Cancelled
    );
    assert_eq!(engine.provider().shape_calls, 1);
    assert!(view.snapshot().is_none());

    engine.provider_mut().cancel_during_shape = None;
    let after_token = LayoutCancellationToken::new();
    let after = prepare_layout_job(
        &document,
        &mut view,
        requirements,
        LayoutJobId(3),
        LayoutJobPriority::ChangedVisibleRows,
        viewport(0..1, 0.0, 100.0),
        after_token.clone(),
    )
    .unwrap();
    let candidate =
        compute_layout_job(&mut engine, &after, LayoutExecutionContext::WorkerPool).unwrap();
    after_token.cancel();
    assert_eq!(
        install_layout_job(
            &mut view,
            target(&document, requirements.metrics_generation),
            candidate,
        ),
        Err(LayoutJobInstallRejection::Cancelled)
    );
    assert!(view.snapshot().is_none());
    assert_eq!(view.content_height(), initial_height);
}

#[test]
fn cancellation_during_large_shape_stops_at_a_bounded_batch() {
    let line_count = 5_000;
    let document = Document::new(vec!["x"; line_count].join("\n"));
    let provider = InstrumentedProvider::new(ProviderThreading::AnyWorker);
    let mut engine = LayoutEngine::new(provider);
    let requirements = inspect_layout_provider(&engine);
    let mut view = ViewLayout::new(100.0, 100.0);
    let token = LayoutCancellationToken::new();
    let request = prepare_layout_job(
        &document,
        &mut view,
        requirements,
        LayoutJobId(1),
        LayoutJobPriority::Background,
        hard_lines(0..1),
        token.clone(),
    )
    .unwrap();
    engine.provider_mut().cancel_during_shape = Some(token);

    assert_eq!(
        compute_layout_job(&mut engine, &request, LayoutExecutionContext::WorkerPool)
            .unwrap_err(),
        LayoutJobError::Cancelled
    );
    assert_eq!(engine.provider().shape_calls, 1);
    assert!(engine.provider().shape_requests <= MAX_CANCELLABLE_SHAPE_BATCH_FRAGMENTS);
    assert!(engine.provider().shape_requests < line_count);
    assert!(
        view.snapshot().is_none(),
        "worker output must remain private"
    );
}

#[test]
fn provider_threading_declaration_selects_execution_context() {
    let document = Document::new("main-thread provider");
    let provider = InstrumentedProvider::new(ProviderThreading::FrontendMainThread);
    let mut engine = LayoutEngine::new(provider);
    let requirements = inspect_layout_provider(&engine);
    let mut view = ViewLayout::new(200.0, 100.0);
    let request = prepare_layout_job(
        &document,
        &mut view,
        requirements,
        LayoutJobId(1),
        LayoutJobPriority::ChangedVisibleRows,
        hard_lines(0..1),
        LayoutCancellationToken::new(),
    )
    .unwrap();

    assert_eq!(
        compute_layout_job(&mut engine, &request, LayoutExecutionContext::WorkerPool)
            .unwrap_err(),
        LayoutJobError::WrongExecutionContext {
            required: ProviderThreading::FrontendMainThread,
            actual: LayoutExecutionContext::WorkerPool,
        }
    );
    assert_eq!(engine.provider().shape_calls, 0);
    assert!(compute_layout_job(
        &mut engine,
        &request,
        LayoutExecutionContext::FrontendMainThread,
    )
    .is_ok());
    assert_eq!(engine.provider().shape_calls, 1);
}

#[test]
fn metrics_change_rejects_request_before_shaping() {
    let document = Document::new("metrics");
    let mut engine = LayoutEngine::new(MockTextMeasurementProvider::new());
    let requirements = inspect_layout_provider(&engine);
    let mut view = ViewLayout::new(100.0, 100.0);
    let request = prepare_layout_job(
        &document,
        &mut view,
        requirements,
        LayoutJobId(1),
        LayoutJobPriority::ChangedVisibleRows,
        hard_lines(0..1),
        LayoutCancellationToken::new(),
    )
    .unwrap();
    engine
        .provider_mut()
        .set_metrics_generation(MetricsGeneration(2));

    assert_eq!(
        compute_layout_job(&mut engine, &request, LayoutExecutionContext::WorkerPool)
            .unwrap_err(),
        LayoutJobError::StaleMetrics {
            expected: MetricsGeneration(1),
            actual: MetricsGeneration(2),
        }
    );
    assert_eq!(engine.provider().request_calls(), 0);
}

#[test]
fn different_measurement_environment_rejects_request_before_shaping() {
    let document = Document::new("environment");
    let mut preparation_provider = MockTextMeasurementProvider::new();
    preparation_provider.set_measurement_environment_id(MeasurementEnvironmentId(11));
    let preparation_engine = LayoutEngine::new(preparation_provider);
    let requirements = inspect_layout_provider(&preparation_engine);
    assert_eq!(requirements.metrics_generation, MetricsGeneration(1));

    let mut view = ViewLayout::new(100.0, 100.0);
    let request = prepare_layout_job(
        &document,
        &mut view,
        requirements,
        LayoutJobId(1),
        LayoutJobPriority::ChangedVisibleRows,
        hard_lines(0..1),
        LayoutCancellationToken::new(),
    )
    .unwrap();

    let mut worker_provider = MockTextMeasurementProvider::new();
    worker_provider.set_measurement_environment_id(MeasurementEnvironmentId(22));
    let mut worker_engine = LayoutEngine::new(worker_provider);
    assert_eq!(
        worker_engine.provider().metrics_generation(),
        MetricsGeneration(1)
    );

    assert_eq!(
        compute_layout_job(
            &mut worker_engine,
            &request,
            LayoutExecutionContext::WorkerPool,
        )
        .unwrap_err(),
        LayoutJobError::WrongMeasurementEnvironment {
            expected: MeasurementEnvironmentId(11),
            actual: MeasurementEnvironmentId(22),
        }
    );
    assert_eq!(worker_engine.provider().request_calls(), 0);
}

#[test]
fn metrics_change_after_compute_is_rejected_at_install() {
    let document = Document::new("metrics");
    let mut engine = LayoutEngine::new(MockTextMeasurementProvider::new());
    let requirements = inspect_layout_provider(&engine);
    let mut view = ViewLayout::new(100.0, 100.0);
    let request = prepare_layout_job(
        &document,
        &mut view,
        requirements,
        LayoutJobId(1),
        LayoutJobPriority::ChangedVisibleRows,
        hard_lines(0..1),
        LayoutCancellationToken::new(),
    )
    .unwrap();
    let candidate =
        compute_layout_job(&mut engine, &request, LayoutExecutionContext::WorkerPool).unwrap();

    assert_eq!(
        install_layout_job(
            &mut view,
            target(&document, MetricsGeneration(2)),
            candidate,
        ),
        Err(LayoutJobInstallRejection::StaleMetrics {
            expected: MetricsGeneration(2),
            actual: MetricsGeneration(1),
        })
    );
    assert!(view.snapshot().is_none());
}

#[test]
fn candidate_from_different_generation_one_environment_is_rejected_at_install() {
    let document = Document::new("environment");
    let mut provider = MockTextMeasurementProvider::new();
    provider.set_measurement_environment_id(MeasurementEnvironmentId(11));
    let mut engine = LayoutEngine::new(provider);
    let requirements = inspect_layout_provider(&engine);
    assert_eq!(requirements.metrics_generation, MetricsGeneration(1));

    let mut view = ViewLayout::new(100.0, 100.0);
    let request = prepare_layout_job(
        &document,
        &mut view,
        requirements,
        LayoutJobId(1),
        LayoutJobPriority::ChangedVisibleRows,
        hard_lines(0..1),
        LayoutCancellationToken::new(),
    )
    .unwrap();
    let candidate =
        compute_layout_job(&mut engine, &request, LayoutExecutionContext::WorkerPool).unwrap();
    assert_eq!(candidate.metrics_generation(), MetricsGeneration(1));

    assert_eq!(
        install_layout_job(
            &mut view,
            LayoutInstallTarget {
                document_id: document.id(),
                document_revision: document.revision(),
                measurement_environment_id: MeasurementEnvironmentId(22),
                metrics_generation: MetricsGeneration(1),
            },
            candidate,
        ),
        Err(LayoutJobInstallRejection::WrongMeasurementEnvironment {
            expected: MeasurementEnvironmentId(22),
            actual: MeasurementEnvironmentId(11),
        })
    );
    assert!(view.snapshot().is_none());
}

#[test]
fn provider_callback_observes_no_coordinator_lock() {
    let document = Document::new("unlocked");
    let provider = InstrumentedProvider::new(ProviderThreading::AnyWorker);
    let lock_flag = provider.coordinator_lock_held.clone();
    let mut engine = LayoutEngine::new(provider);
    let requirements = inspect_layout_provider(&engine);
    let mut view = ViewLayout::new(100.0, 100.0);
    let request = prepare_layout_job(
        &document,
        &mut view,
        requirements,
        LayoutJobId(1),
        LayoutJobPriority::ChangedVisibleRows,
        hard_lines(0..1),
        LayoutCancellationToken::new(),
    )
    .unwrap();

    lock_flag.store(false, Ordering::Release);
    compute_layout_job(&mut engine, &request, LayoutExecutionContext::WorkerPool).unwrap();
    assert_eq!(engine.provider().shape_calls, 1);
}

#[test]
fn large_viewport_request_is_bounded_and_installs_partial_coverage() {
    let document = Document::new(vec!["x"; 5_000].join("\n"));
    let provider = InstrumentedProvider::new(ProviderThreading::AnyWorker);
    let mut engine = LayoutEngine::new(provider);
    let requirements = inspect_layout_provider(&engine);
    let mut view = ViewLayout::new(100.0, 100.0);
    let request = prepare_layout_job(
        &document,
        &mut view,
        requirements,
        LayoutJobId(1),
        LayoutJobPriority::ViewportOverscan,
        viewport(2_500..2_505, 40_000.0, 100.0),
        LayoutCancellationToken::new(),
    )
    .unwrap();
    assert_eq!(
        request.region(),
        &viewport(2_500..2_505, 40_000.0, 100.0),
        "the scheduler request itself must never silently widen"
    );
    assert_eq!(request.captured_text_len(), 9);

    let candidate =
        compute_layout_job(&mut engine, &request, LayoutExecutionContext::WorkerPool).unwrap();
    assert_eq!(
        candidate.computation_scope(),
        LayoutComputationScope::PartialViewport
    );
    assert_eq!(candidate.requested_region(), request.region());
    assert!(matches!(
        candidate.product(),
        LayoutJobProduct::PartialViewport(_)
    ));
    assert_eq!(engine.provider().shape_requests, 5);
    assert_eq!(engine.provider().shaped_text_bytes, 5);

    install_layout_job(
        &mut view,
        target(&document, requirements.metrics_generation),
        candidate,
    )
    .unwrap();
    let snapshot = view.snapshot().unwrap();
    assert_eq!(snapshot.coverage.hard_lines(), 2_500..2_505);
    assert_eq!(snapshot.coverage.document_hard_line_count(), 5_000);
    assert!(!snapshot.coverage.is_full_document());
    assert_eq!(snapshot.rows.len(), 5);
    assert_eq!(view.height_index_statistics().hard_line_count(), 5_000);
    assert!(view.height_index_statistics().run_count() <= 3);
    assert!(!view.content_height().is_exact());
}
