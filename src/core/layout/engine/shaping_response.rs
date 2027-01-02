use super::*;

pub(super) fn validate_response(
    response: &ShapedFragment,
    request: &ShapeRequest<'_>,
    request_text: &str,
) -> Result<(), LayoutError> {
    if request.text_range.start > request.text_range.end
        || request.text_range.end - request.text_range.start != request_text.len()
        || request.text != request_text
    {
        return Err(LayoutError::MalformedMeasurement(
            "invalid shaping ownership request",
        ));
    }
    let context_start = request
        .text_range
        .start
        .checked_sub(request.context_before.len())
        .ok_or(LayoutError::MalformedMeasurement(
            "shaping context coordinates underflow",
        ))?;
    let context_end = request
        .text_range
        .end
        .checked_add(request.context_after.len())
        .ok_or(LayoutError::MalformedMeasurement(
            "shaping context coordinates overflow",
        ))?;
    if response.document_id != request.document_id
        || response.document_revision != request.document_revision
        || response.measurement_environment_id != request.measurement_environment_id
        || response.text_range != request.text_range
    {
        return Err(LayoutError::StaleMeasurementResponse);
    }
    if response.metrics_generation != request.metrics_generation {
        return Err(LayoutError::StaleMeasurementResponse);
    }
    if !response.default_metrics.is_valid() {
        return Err(LayoutError::MalformedMeasurement("invalid default metrics"));
    }
    if response.visual_order.len() != response.clusters.len() {
        return Err(LayoutError::MalformedMeasurement(
            "invalid visual order length",
        ));
    }
    let mut visual_seen = vec![false; response.clusters.len()];
    for &index in &response.visual_order {
        let Some(seen) = visual_seen.get_mut(index) else {
            return Err(LayoutError::MalformedMeasurement(
                "visual order index out of bounds",
            ));
        };
        if *seen {
            return Err(LayoutError::MalformedMeasurement(
                "duplicate visual order index",
            ));
        }
        *seen = true;
    }
    if response.visual_order != fragment_visual_order(&response.clusters) {
        return Err(LayoutError::MalformedMeasurement(
            "visual order conflicts with bidi levels",
        ));
    }

    let shaping_capacity = request
        .context_before
        .len()
        .checked_add(request_text.len())
        .and_then(|length| length.checked_add(request.context_after.len()))
        .ok_or(LayoutError::MalformedMeasurement(
            "shaping context length overflow",
        ))?;
    let mut shaping_text = String::with_capacity(shaping_capacity);
    shaping_text.push_str(request.context_before);
    shaping_text.push_str(request_text);
    shaping_text.push_str(request.context_after);
    let mut grapheme_boundaries: BTreeSet<usize> = std::iter::once(context_start)
        .chain(
            shaping_text
                .grapheme_indices(true)
                .map(|(offset, _)| context_start + offset),
        )
        .chain(std::iter::once(context_end))
        .collect();
    for image in request.inline_images {
        if image.text_range.start < context_start
            || image.text_range.end > context_end
            || image.text_range.len() != 3
            || shaping_text
                .get(image.text_range.start - context_start..image.text_range.end - context_start)
                != Some("\u{fffc}")
        {
            return Err(LayoutError::MalformedMeasurement(
                "invalid inline image range",
            ));
        }
        grapheme_boundaries.extend([image.text_range.start, image.text_range.end]);
        if request.text_range.contains(&image.text_range.start) {
            let index = response
                .clusters
                .partition_point(|cluster| cluster.text_range.start < image.text_range.start);
            let Some(cluster) = response
                .clusters
                .get(index)
                .filter(|cluster| cluster.text_range == image.text_range)
            else {
                return Err(LayoutError::MalformedMeasurement(
                    "image must be one atomic cluster",
                ));
            };
            if cluster.advance <= 0.
                || cluster.typographic_bounds.width <= 0.
                || cluster.typographic_bounds.height <= 0.
                || cluster.caret_stops.iter().any(|caret| {
                    caret.text_offset != image.text_range.start
                        && caret.text_offset != image.text_range.end
                })
            {
                return Err(LayoutError::MalformedMeasurement(
                    "invalid inline image geometry",
                ));
            }
        }
    }
    let mut previous_owned_end = None;
    for cluster in &response.clusters {
        if cluster.text_range.start < request.text_range.start
            || cluster.text_range.start >= request.text_range.end
            || cluster.text_range.end <= cluster.text_range.start
            || cluster.text_range.end > context_end
            || previous_owned_end.is_some_and(|end| cluster.text_range.start != end)
            || !cluster.advance.is_finite()
            || cluster.advance < 0.0
            || !cluster.metrics.is_valid()
            || !cluster.typographic_bounds.is_valid()
            || !cluster.ink_bounds.is_valid()
            || cluster.bidi_level > 125
            || cluster.fallback_font.is_empty()
        {
            return Err(LayoutError::MalformedMeasurement("invalid shaping cluster"));
        }
        match (
            request.purpose,
            request.render_run_policy,
            cluster.render_run.as_ref(),
        ) {
            (ShapePurpose::MetricsOnly, _, Some(_)) => {
                return Err(LayoutError::MalformedMeasurement(
                    "metrics-only response retained render data",
                ));
            }
            (ShapePurpose::MetricsAndRenderData, _, None) => {
                return Err(LayoutError::MalformedMeasurement(
                    "render response omitted render data",
                ));
            }
            (_, _, Some(handle)) if handle.metrics_generation != request.metrics_generation => {
                return Err(LayoutError::StaleMeasurementResponse);
            }
            (ShapePurpose::MetricsAndRenderData, Some(policy), Some(handle))
                if handle.owner != policy.owner || handle.threading != policy.threading =>
            {
                return Err(LayoutError::MalformedMeasurement(
                    "render handle violates requested owner policy",
                ));
            }
            (ShapePurpose::MetricsAndRenderData, None, Some(_)) => {
                return Err(LayoutError::MalformedMeasurement(
                    "render request omitted render-run policy",
                ));
            }
            _ => {}
        }
        if !grapheme_boundaries.contains(&cluster.text_range.start)
            || !grapheme_boundaries.contains(&cluster.text_range.end)
        {
            return Err(LayoutError::MalformedMeasurement("cluster splits grapheme"));
        }
        let mut has_start = false;
        let mut has_end = false;
        for (caret_index, caret) in cluster.caret_stops.iter().enumerate() {
            if caret.text_offset < cluster.text_range.start
                || caret.text_offset > cluster.text_range.end
                || !caret.inline_offset.is_finite()
                || caret.inline_offset < 0.0
                || caret.inline_offset > cluster.advance
                || cluster.caret_stops[..caret_index].iter().any(|previous| {
                    previous.text_offset == caret.text_offset && previous.affinity == caret.affinity
                })
            {
                return Err(LayoutError::MalformedMeasurement("invalid caret stop"));
            }
            if !grapheme_boundaries.contains(&caret.text_offset) {
                return Err(LayoutError::MalformedMeasurement("caret splits grapheme"));
            }
            has_start |= caret.text_offset == cluster.text_range.start;
            has_end |= caret.text_offset == cluster.text_range.end;
        }
        if !has_start || !has_end {
            return Err(LayoutError::MalformedMeasurement(
                "cluster lacks edge caret",
            ));
        }
        previous_owned_end = Some(cluster.text_range.end);
    }
    if request.context_before.is_empty()
        && response
            .clusters
            .first()
            .is_some_and(|cluster| cluster.text_range.start != request.text_range.start)
    {
        return Err(LayoutError::MalformedMeasurement(
            "owned clusters do not cover the interior prefix",
        ));
    }
    if previous_owned_end.is_some_and(|end| end < request.text_range.end)
        || (previous_owned_end.is_none()
            && !request_text.is_empty()
            && request.context_before.is_empty())
    {
        return Err(LayoutError::MalformedMeasurement(
            "owned clusters do not cover the interior suffix",
        ));
    }
    if request.text.is_empty() && !response.clusters.is_empty() {
        return Err(LayoutError::MalformedMeasurement(
            "empty request has clusters",
        ));
    }
    for diagnostic in &response.diagnostics {
        if diagnostic.text_range.start > diagnostic.text_range.end
            || diagnostic.text_range.start < request.text_range.start
            || diagnostic.text_range.end > request.text_range.end
        {
            return Err(LayoutError::MalformedMeasurement(
                "diagnostic range lies outside request",
            ));
        }
    }
    Ok(())
}

/// UAX #9 rule L2 reordering for one shaped fragment.
///
/// [`validate_response`] holds every measurement provider to this ordering, so
/// a provider computing its own `visual_order` must compute it with this
/// function rather than a parallel implementation of the same rule.
pub(crate) fn fragment_visual_order(clusters: &[ShapedCluster]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..clusters.len()).collect();
    let max_level = clusters
        .iter()
        .map(|cluster| cluster.bidi_level)
        .max()
        .unwrap_or(0);
    let Some(min_odd_level) = clusters
        .iter()
        .map(|cluster| cluster.bidi_level)
        .filter(|level| level % 2 == 1)
        .min()
    else {
        return order;
    };
    for level in (min_odd_level..=max_level).rev() {
        let mut start = 0;
        while start < order.len() {
            while start < order.len() && clusters[order[start]].bidi_level < level {
                start += 1;
            }
            let mut end = start;
            while end < order.len() && clusters[order[end]].bidi_level >= level {
                end += 1;
            }
            order[start..end].reverse();
            start = end;
        }
    }
    order
}
