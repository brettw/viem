use super::*;
use crate::layout::{
    compute_layout_job, inspect_layout_provider, prepare_layout_job, HardLineLayoutRegion,
    LayoutCancellationToken, LayoutExecutionContext, LayoutJobPriority, LayoutJobRegion,
    MockTextMeasurementProvider,
};

fn cache(count: usize) -> RegionalLayoutCache {
    let document = Document::new("a\n".repeat(count));
    let mut engine = LayoutEngine::new(MockTextMeasurementProvider::new());
    let request = prepare_layout_job(
        &document,
        &mut ViewLayout::new(100., 80.),
        inspect_layout_provider(&engine),
        LayoutJobId(1),
        LayoutJobPriority::Background,
        LayoutJobRegion::HardLines(HardLineLayoutRegion::new(0..count).unwrap()),
        LayoutCancellationToken::new(),
    )
    .unwrap();
    let job =
        compute_layout_job(&mut engine, &request, LayoutExecutionContext::WorkerPool).unwrap();
    let mut cache = RegionalLayoutCache::default();
    cache.insert(job.regional_snapshot().lines());
    cache
}

#[test]
fn bulk_eviction_only_rebuilds_the_two_boundary_paths() {
    let count = 16 * BLOCK_LINES;
    let original = cache(count);
    let limits = RegionalLayoutCacheLimits {
        max_hard_lines: 8,
        ..Default::default()
    };
    for (focus, expected) in [
        (None, count - 8..count),
        (Some(0), 0..8),
        (Some(count / 2), count / 2 - 3..count / 2 + 5),
    ] {
        let mut trimmed = original.clone();
        trimmed.focus = focus;
        let work = trimmed.evict(limits, 1., None);
        assert!(work.created <= usize::from(original.lines.height()) * 6);
        assert_eq!(trimmed.statistics().hard_line_count(), 8);
        assert_eq!(trimmed.eviction_count, (count - 8) as u64);
        assert!(expected.into_iter().all(|i| trimmed.get(i).is_some()));
        assert!(trimmed.consistent());
    }
    assert_eq!(original.statistics().hard_line_count(), count);
}

#[test]
fn eviction_skips_gaps_and_preserves_the_protected_window_even_over_budget() {
    let mut cache = cache(3 * BLOCK_LINES);
    cache.remove_range(28..34);
    let mut limits = RegionalLayoutCacheLimits {
        max_visual_rows: 20,
        ..Default::default()
    };
    cache.evict_outside(&(26..36), limits, 0.5);
    assert_eq!(cache.statistics().hard_line_count(), 10);
    assert_eq!(cache.lines.summary().first, 23);
    assert_eq!(cache.lines.summary().last, 38);
    limits.max_visual_rows = 1;
    cache.evict_outside(&(26..36), limits, 1.);
    assert_eq!(cache.statistics().hard_line_count(), 4);
    assert_eq!(cache.lines.summary().first, 26);
    assert_eq!(cache.lines.summary().last, 35);
    assert!(cache.consistent());
}

#[test]
fn byte_budget_includes_the_packed_index_and_releases_it_with_the_lines() {
    let count = 2 * BLOCK_LINES;
    let mut cache = cache(count);
    let mut geometry = 0;
    cache.visit(0..count, |_, hit| {
        geometry += estimated_regional_line_bytes(hit.line)
    });
    let estimated = cache.statistics().estimated_bytes();
    assert_eq!(cache.lines.iter().count(), 2);
    assert_eq!(
        estimated - geometry,
        3 * NODE_BYTES + 2 * ARC_HEADER + count * size_of::<CachedLine>()
    );
    cache.enforce_limits(RegionalLayoutCacheLimits {
        max_estimated_bytes: estimated - 1,
        ..Default::default()
    });
    assert_eq!(cache.statistics().hard_line_count(), count - 1);
    assert!(cache.consistent());
    cache.enforce_limits(RegionalLayoutCacheLimits {
        max_estimated_bytes: 0,
        ..Default::default()
    });
    assert_eq!(cache.statistics().estimated_bytes(), 0);
}
