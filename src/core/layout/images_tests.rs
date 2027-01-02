//! Image dimensions are platform data; layout owns containment and caret geometry.
use super::*;
use crate::document::{Document, Encoding, Format, ImageEditIntent};

struct Images {
    inner: MockTextMeasurementProvider,
    destinations: Vec<String>,
    observed_bytes: usize,
    resource_width: f32,
}
impl Images {
    fn new() -> Self {
        Self {
            inner: MockTextMeasurementProvider::new(),
            destinations: Vec::new(),
            observed_bytes: 0,
            resource_width: 600.,
        }
    }
}
impl TextMeasurementProvider for Images {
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
        let mut responses = self.inner.shape_batch(requests)?;
        for (request, response) in requests.iter().zip(&mut responses) {
            self.observed_bytes += request.text.len();
            for image in request.inline_images {
                self.destinations.push(image.destination.clone());
                let Some(cluster) = response
                    .clusters
                    .iter_mut()
                    .find(|c| c.text_range == image.text_range)
                else {
                    continue;
                };
                let (width, height) = if image.destination == "small.png" {
                    (40., 20.)
                } else if image.destination == "tall.png" {
                    (100., 500.)
                } else {
                    (self.resource_width, self.resource_width / 2.)
                };
                cluster.advance = width * request.scale;
                cluster.metrics = TextMetrics {
                    cap_height: 0.0,
                    ascent: height * request.scale,
                    descent: 0.,
                    leading: 0.,
                };
                cluster.typographic_bounds = ShapedBounds {
                    x: 0.,
                    y: -cluster.metrics.ascent,
                    width: cluster.advance,
                    height: cluster.metrics.ascent,
                };
                cluster.ink_bounds = cluster.typographic_bounds;
                for stop in &mut cluster.caret_stops {
                    stop.inline_offset = if (stop.text_offset == image.text_range.start)
                        == (cluster.bidi_level % 2 == 0)
                    {
                        0.
                    } else {
                        cluster.advance
                    };
                }
            }
        }
        Ok(responses)
    }
}
fn document(source: &str) -> Document {
    Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, Format::Markdown).unwrap()
}
fn image(snapshot: &LayoutSnapshot, at: usize) -> &PositionedCluster {
    snapshot
        .rows
        .iter()
        .flat_map(|row| &row.clusters)
        .find(|c| c.text_range == (at..at + 3))
        .unwrap()
}
fn region(
    document: &Document,
    view: &mut ViewLayout,
    engine: &mut LayoutEngine<Images>,
    id: u64,
    lines: std::ops::Range<usize>,
) -> LayoutJobCandidate {
    let request = prepare_layout_job(
        document,
        view,
        inspect_layout_provider(engine),
        LayoutJobId(id),
        LayoutJobPriority::ChangedVisibleRows,
        LayoutJobRegion::HardLines(HardLineLayoutRegion::new(lines).unwrap()),
        LayoutCancellationToken::new(),
    )
    .unwrap();
    compute_layout_job(engine, &request, LayoutExecutionContext::WorkerPool).unwrap()
}
#[test]
fn images_keep_intrinsic_aspect_shrink_to_content_and_have_atomic_hit_geometry() {
    let document = document("![wide](wide.png) text ![small](small.png)");
    let mut engine = LayoutEngine::new(Images::new());
    let mut view = ViewLayout::new(220., 300.);
    view.set_insets(EdgeInsets {
        left: 10.,
        right: 10.,
        ..Default::default()
    });
    engine.relayout(&document, &mut view).unwrap();
    let snapshot = view.snapshot().unwrap();
    let wide = image(snapshot, 0);
    assert_eq!((wide.advance, wide.typographic_bounds.height), (200., 100.));
    assert_eq!(wide.typographic_bounds, wide.ink_bounds);
    let small = image(snapshot, document.owned_text().rfind('\u{fffc}').unwrap());
    assert_eq!((small.advance, small.typographic_bounds.height), (40., 20.));
    for fraction in [0.1, 0.5, 0.9] {
        let point = snapshot
            .hit_test_character(LayoutPoint {
                x: wide.x + wide.advance * fraction,
                y: wide.typographic_bounds.y + 30.,
            })
            .unwrap();
        assert_eq!(point.text_offset, 0);
    }
    let wide_row = &snapshot.rows[0];
    assert!(wide_row.height() >= 100.);
    assert!(wide_row
        .carets
        .iter()
        .all(|caret| caret.point.text_offset == 0 || caret.point.text_offset >= 3));
    assert_eq!(
        document.source_bytes(),
        b"![wide](wide.png) text ![small](small.png)"
    );
}
#[test]
fn image_paragraphs_use_their_font_for_spacing_at_every_image_height() {
    use serde_json::json;
    for spacing in [
        json!({"Multiplier": 1.5}),
        json!({"AtLeast": 48}),
        json!({"Exact": 8}),
    ] {
        let mut document = document(
            "# Reference\n\n![small](small.png)\n\n![tall](tall.png)\n\nText ![inline](tall.png)",
        );
        let defaults = json!({"version": 1, "block_styles": [
            {"id": "Paragraph", "name": "Base Paragraph", "role": "Paragraph",
             "block": {"line_spacing": {"Multiplier": 1.5}}},
            {"id": "Heading1", "name": "Heading 1", "role": "Paragraph", "based_on": "Paragraph",
             "character": {"size": 31}, "block": {"line_spacing": spacing}},
            {"id": "Image", "name": "Image", "role": "Paragraph", "based_on": "Heading1"}
        ]});
        assert!(document
            .initialize_style_defaults(&serde_json::to_vec(&defaults).unwrap())
            .unwrap()
            .is_empty());
        let mut engine = LayoutEngine::new(Images::new());
        for wrap in [true, false] {
            let mut view = ViewLayout::new(900., 1600.);
            view.set_wrap(wrap);
            engine.relayout(&document, &mut view).unwrap();
            let rows = &view.snapshot().unwrap().rows;
            let font_spacing = (rows[0].height() - rows[0].natural_height()).max(0.);
            for (index, image_height) in [(1, 20.), (2, 500.)] {
                assert_eq!(rows[index].natural_height(), image_height);
                assert!(
                    (rows[index].height() - image_height - font_spacing).abs() < 0.001,
                    "{spacing}"
                );
            }
            assert!((rows[3].height() - rows[3].natural_height() * 1.5).abs() < 0.001);
        }
    }
}

#[test]
fn resizing_reuses_intrinsic_shapes_and_never_upscales() {
    let document = document("![wide](wide.png)");
    let mut engine = LayoutEngine::new(Images::new());
    let mut view = ViewLayout::new(200., 300.);
    engine.relayout(&document, &mut view).unwrap();
    assert_eq!(image(view.snapshot().unwrap(), 0).advance, 200.);
    let requests = engine.provider().inner.request_calls();
    view.resize(900., 300.);
    engine.relayout(&document, &mut view).unwrap();
    assert_eq!(image(view.snapshot().unwrap(), 0).advance, 600.);
    assert_eq!(engine.provider().inner.request_calls(), requests);
    view.resize(100., 300.);
    view.set_wrap(false);
    engine.relayout(&document, &mut view).unwrap();
    assert_eq!(
        image(view.snapshot().unwrap(), 0).typographic_bounds.height,
        50.
    );
    assert_eq!(engine.provider().inner.request_calls(), requests);
}
#[test]
fn url_only_edits_and_resource_generations_retire_cached_geometry() {
    let mut document = document("![wide](wide.png)");
    let mut engine = LayoutEngine::new(Images::new());
    let mut view = ViewLayout::new(700., 300.);
    let first = region(&document, &mut view, &mut engine, 1, 0..1);
    install_layout_job(
        &mut view,
        LayoutInstallTarget {
            document_id: document.id(),
            document_revision: document.revision(),
            measurement_environment_id: engine.provider().measurement_environment_id(),
            metrics_generation: engine.provider().metrics_generation(),
        },
        first,
    )
    .unwrap();
    let (edit, _) = document
        .prepare_image_edit(
            document.id(),
            document.revision(),
            ImageEditIntent::Edit {
                range: 0..3,
                text: "wide".into(),
                destination: "small.png".into(),
                width: None,
                height: None,
            },
        )
        .unwrap();
    document.commit_model_transaction(edit).unwrap();
    assert_eq!(document.owned_text(), "\u{fffc}");
    let second = region(&document, &mut view, &mut engine, 2, 0..1);
    let cluster = &second.regional_snapshot().lines()[0].rows()[0].clusters[0];
    assert_eq!(
        (cluster.advance, cluster.typographic_bounds.height),
        (40., 20.)
    );
    assert!(engine
        .provider()
        .destinations
        .iter()
        .any(|s| s == "small.png"));
    assert!(document.undo());
    engine.provider_mut().resource_width = 320.;
    engine
        .provider_mut()
        .inner
        .set_metrics_generation(MetricsGeneration(2));
    let third = region(&document, &mut view, &mut engine, 3, 0..1);
    let cluster = &third.regional_snapshot().lines()[0].rows()[0].clusters[0];
    assert_eq!(
        (cluster.advance, cluster.typographic_bounds.height),
        (320., 160.)
    );
    assert_eq!(
        cluster.render_run.as_ref().unwrap().metrics_generation,
        MetricsGeneration(2)
    );
}
#[test]
fn large_image_document_queries_and_shapes_only_requested_region() {
    let source = (0..10_000)
        .map(|i| format!("![image {i}](local-{i}.png)\n\n"))
        .collect::<String>();
    let document = document(&source);
    let mut engine = LayoutEngine::new(Images::new());
    let mut view = ViewLayout::new(200., 300.);
    let candidate = region(&document, &mut view, &mut engine, 1, 7000..7003);
    assert_eq!(candidate.regional_snapshot().lines().len(), 3);
    assert_eq!(engine.provider().destinations.len(), 3);
    assert!(engine.provider().observed_bytes <= 9);
    for line in candidate.regional_snapshot().lines() {
        let cluster = &line.rows()[0].clusters[0];
        assert_eq!(
            (cluster.advance, cluster.typographic_bounds.height),
            (200., 100.)
        );
    }
}

#[test]
fn image_edges_remain_atomic_next_to_combining_marks() {
    let document = document("![wide](wide.png)\u{301}x");
    let mut engine = LayoutEngine::new(Images::new());
    let mut view = ViewLayout::new(700., 300.);
    engine.relayout(&document, &mut view).unwrap();
    assert_eq!(image(view.snapshot().unwrap(), 0).text_range, 0..3);
    assert!(view.snapshot().unwrap().rows[0]
        .carets
        .iter()
        .any(|caret| caret.point.text_offset == 3));
}
#[test]
fn resource_change_rejects_an_in_flight_image_layout() {
    let document = document("![wide](wide.png)");
    let mut engine = LayoutEngine::new(Images::new());
    let mut view = ViewLayout::new(700., 300.);
    let candidate = region(&document, &mut view, &mut engine, 1, 0..1);
    engine
        .provider_mut()
        .inner
        .set_metrics_generation(MetricsGeneration(2));
    assert!(matches!(
        install_layout_job(
            &mut view,
            LayoutInstallTarget {
                document_id: document.id(),
                document_revision: document.revision(),
                measurement_environment_id: engine.provider().measurement_environment_id(),
                metrics_generation: engine.provider().metrics_generation(),
            },
            candidate
        ),
        Err(LayoutJobInstallRejection::StaleMetrics { .. })
    ));
    assert!(view.snapshot().is_none());
}
#[test]
fn table_images_resize_without_reusing_stale_intrinsic_widths() {
    let document = document("| Image |\n| --- |\n| ![wide](wide.png) |\n");
    let image_at = document.owned_text().find('\u{fffc}').unwrap();
    let mut engine = LayoutEngine::new(Images::new());
    let mut view = ViewLayout::new(700., 500.);
    engine.relayout(&document, &mut view).unwrap();
    let snapshot = view.snapshot().unwrap();
    assert_eq!(image(snapshot, image_at).advance, 600.);
    let natural_width = snapshot.tables()[0].rect.width;
    let insets = natural_width - 600.;
    assert!(insets > 0.);
    view.resize(180., 500.);
    engine.relayout(&document, &mut view).unwrap();
    let snapshot = view.snapshot().unwrap();
    let fitted = image(snapshot, image_at);
    let row = snapshot
        .rows
        .iter()
        .find(|row| row.text_range.contains(&image_at))
        .unwrap();
    assert_eq!(snapshot.tables()[0].rect.width, 180.);
    assert_eq!(row.paragraph_content_width, 180. - insets);
    assert_eq!(
        (fitted.advance, fitted.typographic_bounds.height),
        (180. - insets, (180. - insets) / 2.)
    );
    let mut fresh = ViewLayout::new(180., 500.);
    LayoutEngine::new(Images::new())
        .relayout(&document, &mut fresh)
        .unwrap();
    assert_eq!(snapshot.table_cells(), fresh.snapshot().unwrap().table_cells());
    view.resize(700., 500.);
    engine.relayout(&document, &mut view).unwrap();
    let snapshot = view.snapshot().unwrap();
    let restored = image(snapshot, image_at);
    assert_eq!(
        (restored.advance, restored.typographic_bounds.height),
        (600., 300.)
    );
    assert_eq!(snapshot.tables()[0].rect.width, natural_width);
}
#[test]
fn destination_only_change_retires_offscreen_table_width_contribution() {
    let mut document =
        document("| Image |\n| --- |\n| ![wide](wide.png) |\n| ![small](small.png) |\n");
    let image_at = document.owned_text().find('\u{fffc}').unwrap();
    let mut engine = LayoutEngine::new(Images::new());
    let mut view = ViewLayout::new(700., 500.);
    engine.relayout(&document, &mut view).unwrap();
    assert!(view.snapshot().unwrap().tables()[0].rect.width >= 600.);
    let old_revision = document.revision();
    let old_lines = document.line_count();
    let (edit, _) = document
        .prepare_image_edit(
            document.id(),
            document.revision(),
            ImageEditIntent::Edit {
                range: image_at..image_at + 3,
                text: "wide".into(),
                destination: "small.png".into(),
                width: None,
                height: None,
            },
        )
        .unwrap();
    document.commit_model_transaction(edit).unwrap();
    engine.rebase_document_change(&super::engine::DocumentLayoutChange::Local {
        old_revision,
        new_revision: document.revision(),
        old_hull: image_at..image_at + 3,
        new_hull: image_at..image_at + 3,
        old_line_count: old_lines,
        new_line_count: document.line_count(),
        invalidated_lines: 1..2,
    });
    // Request another row; the previous widest image is outside this viewport.
    let candidate = region(&document, &mut view, &mut engine, 1, 2..3);
    assert!(
        candidate.regional_snapshot().lines()[0].rows()[0]
            .table_cell
            .as_ref()
            .unwrap()
            .table_width
            < 150.
    );
}

#[test]
fn images_fit_a_1024_dip_square_after_zoom_and_keep_small_intrinsic_sizes() {
    let document = document("![wide](wide.png) ![tall](tall.png) ![small](small.png)");
    let mut engine = LayoutEngine::new(Images::new());
    let mut view = ViewLayout::new(5_000., 300.);
    view.set_scale(3.).unwrap();
    engine.relayout(&document, &mut view).unwrap();
    let offsets = document
        .owned_text()
        .match_indices('\u{fffc}')
        .map(|(offset, _)| offset)
        .collect::<Vec<_>>();
    let wide = image(view.snapshot().unwrap(), offsets[0]);
    assert_eq!(
        (wide.advance, wide.typographic_bounds.height),
        (1024., 512.)
    );
    let tall = image(view.snapshot().unwrap(), offsets[1]);
    assert!((tall.advance - 204.8).abs() < 0.001);
    assert_eq!(tall.typographic_bounds.height, 1024.);
    let small = image(view.snapshot().unwrap(), offsets[2]);
    assert_eq!(
        (small.advance, small.typographic_bounds.height),
        (120., 60.)
    );
    view.resize(80., 300.);
    engine.relayout(&document, &mut view).unwrap();
    let tall = image(view.snapshot().unwrap(), offsets[1]);
    assert!((tall.advance - 80.).abs() < 0.001);
    assert!((tall.typographic_bounds.height - 400.).abs() < 0.001);
}

#[test]
fn html_image_dimensions_size_each_axis_and_preserve_atomic_geometry() {
    for (attributes, expected) in [
        ("", (40., 20.)),
        ("width=200", (200., 100.)),
        ("height=200", (400., 200.)),
        ("width=200 height=80", (200., 80.)),
        ("width=5000 height=2500", (1024., 512.)),
        ("width=200 height=5000", (40.96, 1024.)),
    ] {
        let source = format!("<img src=small.png {attributes}>");
        let document = document(&source);
        let mut engine = LayoutEngine::new(Images::new());
        let mut view = ViewLayout::new(5_000., 2_000.);
        engine.relayout(&document, &mut view).unwrap();
        let snapshot = view.snapshot().unwrap();
        let cluster = image(snapshot, 0);
        assert!((cluster.advance - expected.0).abs() < 0.001, "{attributes}");
        assert!(
            (cluster.typographic_bounds.height - expected.1).abs() < 0.001,
            "{attributes}"
        );
        assert_eq!(cluster.typographic_bounds, cluster.ink_bounds);
        assert!(snapshot.rows[0].height() >= expected.1);
        assert!(snapshot.rows[0]
            .carets
            .iter()
            .all(|caret| [0, 3].contains(&caret.point.text_offset)));
        for fraction in [0.1, 0.5, 0.9] {
            let hit = snapshot
                .hit_test_character(LayoutPoint {
                    x: cluster.x + cluster.advance * fraction,
                    y: cluster.typographic_bounds.y + cluster.typographic_bounds.height / 2.,
                })
                .unwrap();
            assert_eq!(hit.text_offset, 0, "{attributes}");
        }
        assert_eq!(document.source_bytes(), source.as_bytes());
    }
}

#[test]
fn html_image_dimensions_obey_zoom_and_content_caps_in_wrapped_and_unwrapped_regions() {
    for wrap in [true, false] {
        let document = document("<img src=small.png width=800 height=400>");
        let mut engine = LayoutEngine::new(Images::new());
        let mut view = ViewLayout::new(5_000., 2_000.);
        view.set_wrap(wrap);
        view.set_scale(2.).unwrap();
        let candidate = region(&document, &mut view, &mut engine, 1, 0..1);
        let cluster = &candidate.regional_snapshot().lines()[0].rows()[0].clusters[0];
        assert_eq!(
            (cluster.advance, cluster.typographic_bounds.height),
            (1024., 512.)
        );
        let requests = engine.provider().inner.request_calls();
        view.resize(200., 1_000.);
        let candidate = region(&document, &mut view, &mut engine, 2, 0..1);
        let cluster = &candidate.regional_snapshot().lines()[0].rows()[0].clusters[0];
        assert_eq!(
            (cluster.advance, cluster.typographic_bounds.height),
            (200., 100.)
        );
        assert_eq!(engine.provider().inner.request_calls(), requests);
    }
}

#[test]
fn html_image_dimension_only_edits_invalidate_cached_shapes_and_rows() {
    for wrap in [true, false] {
        let source = "before\n\n<img src=small.png width=200 height=80>\n\nafter";
        let mut document = document(source);
        let mut engine = LayoutEngine::new(Images::new());
        let mut view = ViewLayout::new(700., 500.);
        view.set_wrap(wrap);
        let first = region(&document, &mut view, &mut engine, 1, 1..2);
        assert_eq!(
            first.regional_snapshot().lines()[0].rows()[0].clusters[0].advance,
            200.
        );
        let text = document.owned_text();
        let at = source.find("200").unwrap();
        document.replace_physical_source(at..at + 3, "100").unwrap();
        assert_eq!(document.owned_text(), text);
        assert!(matches!(
            install_layout_job(
                &mut view,
                LayoutInstallTarget {
                    document_id: document.id(),
                    document_revision: document.revision(),
                    measurement_environment_id: engine.provider().measurement_environment_id(),
                    metrics_generation: engine.provider().metrics_generation(),
                },
                first
            ),
            Err(LayoutJobInstallRejection::StaleDocumentRevision { .. })
        ));
        let second = region(&document, &mut view, &mut engine, 2, 1..2);
        let cluster = &second.regional_snapshot().lines()[0].rows()[0].clusters[0];
        assert_eq!(
            (cluster.advance, cluster.typographic_bounds.height),
            (100., 80.)
        );
        assert!(document.undo());
        let undone = region(&document, &mut view, &mut engine, 3, 1..2);
        let cluster = &undone.regional_snapshot().lines()[0].rows()[0].clusters[0];
        assert_eq!(
            (cluster.advance, cluster.typographic_bounds.height),
            (200., 80.)
        );
        assert_eq!(document.source_bytes(), source.as_bytes());
    }
}

#[test]
fn html_image_dimension_only_change_retires_offscreen_table_width_contribution() {
    let source = "| Image |\n| --- |\n| <img src=small.png width=600 height=80> |\n| <img src=small.png> |\n";
    let mut document = document(source);
    let image_at = document.owned_text().find('\u{fffc}').unwrap();
    let mut engine = LayoutEngine::new(Images::new());
    let mut view = ViewLayout::new(700., 500.);
    engine.relayout(&document, &mut view).unwrap();
    assert!(view.snapshot().unwrap().tables()[0].rect.width >= 600.);
    let old_revision = document.revision();
    let old_lines = document.line_count();
    let at = source.find("600").unwrap();
    document.replace_physical_source(at..at + 3, "40").unwrap();
    engine.rebase_document_change(&super::engine::DocumentLayoutChange::Local {
        old_revision,
        new_revision: document.revision(),
        old_hull: image_at..image_at + 3,
        new_hull: image_at..image_at + 3,
        old_line_count: old_lines,
        new_line_count: document.line_count(),
        invalidated_lines: 1..2,
    });
    let candidate = region(&document, &mut view, &mut engine, 1, 2..3);
    assert!(
        candidate.regional_snapshot().lines()[0].rows()[0]
            .table_cell
            .as_ref()
            .unwrap()
            .table_width
            < 150.
    );
}

#[test]
fn large_html_image_document_shapes_only_requested_region_with_authored_dimensions() {
    let source = (0..10_000)
        .map(|i| format!("<img src=local-{i}.png width=100 height=40>\n\n"))
        .collect::<String>();
    let document = document(&source);
    let mut engine = LayoutEngine::new(Images::new());
    let mut view = ViewLayout::new(200., 300.);
    let candidate = region(&document, &mut view, &mut engine, 1, 7000..7003);
    assert_eq!(candidate.regional_snapshot().lines().len(), 3);
    assert_eq!(engine.provider().destinations.len(), 3);
    assert!(engine.provider().observed_bytes <= 9);
    for line in candidate.regional_snapshot().lines() {
        let cluster = &line.rows()[0].clusters[0];
        assert!((cluster.advance - 100.).abs() < 0.001);
        assert!((cluster.typographic_bounds.height - 40.).abs() < 0.001);
    }
}

#[test]
fn authored_image_size_edits_invalidate_cached_geometry_and_undo_restores_it() {
    let mut document = document("![wide](wide.png)");
    let mut engine = LayoutEngine::new(Images::new());
    let mut view = ViewLayout::new(900., 500.);
    engine.relayout(&document, &mut view).unwrap();
    assert_eq!(image(view.snapshot().unwrap(), 0).advance, 600.);
    let (edit, _) = document
        .prepare_image_edit(
            document.id(),
            document.revision(),
            ImageEditIntent::Edit {
                range: 0..3,
                text: "wide".into(),
                destination: "wide.png".into(),
                width: Some(320),
                height: Some(180),
            },
        )
        .unwrap();
    document.commit_model_transaction(edit).unwrap();
    engine.relayout(&document, &mut view).unwrap();
    let sized = image(view.snapshot().unwrap(), 0);
    assert!((sized.advance - 320.).abs() < 0.001);
    assert!((sized.typographic_bounds.height - 180.).abs() < 0.001);
    assert!(document.undo());
    engine.relayout(&document, &mut view).unwrap();
    let natural = image(view.snapshot().unwrap(), 0);
    assert!((natural.advance - 600.).abs() < 0.001);
    assert!((natural.typographic_bounds.height - 300.).abs() < 0.001);
}
