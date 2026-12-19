//! Intrinsic widths are independent of viewport allocation. Both pipe and
//! HTML grids use the same CSS automatic-layout sizing guesses.
use super::*;

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Track {
    pub minimum: f32,
    pub preferred: f32,
    pub pixels: f32,
    pub share: f32,
    pub origin: bool,
}

impl Track {
    pub fn include(&mut self, other: Self) {
        self.minimum = self.minimum.max(other.minimum);
        self.preferred = self.preferred.max(other.preferred);
        self.pixels = self.pixels.max(other.pixels);
        self.share = self.share.max(other.share);
        self.origin |= other.origin;
    }
    fn weight(self) -> (u8, f32) {
        if self.share > 0. {
            (2, self.share)
        } else if self.pixels > 0. {
            (1, self.preferred)
        } else if self.origin {
            (0, self.preferred)
        } else {
            (3, 1.)
        }
    }
}

fn weights(tracks: &[Track]) -> impl Iterator<Item = f32> + '_ {
    let best = tracks
        .iter()
        .map(|track| track.weight().0)
        .min()
        .unwrap_or(0);
    let mut count = 0;
    let mut sum = 0.;
    for track in tracks {
        let (priority, value) = track.weight();
        if priority == best {
            count += 1;
            sum += value;
        }
    }
    tracks.iter().map(move |track| {
        let (priority, value) = track.weight();
        if priority != best {
            0.
        } else if sum > 0. {
            value / sum
        } else {
            1. / count as f32
        }
    })
}

/// Compute equal-length span deficits against the same preceding measures.
/// Only touch covered tracks, even in a very wide table.
pub(super) fn include_spans(tracks: &mut [Track], spans: &mut [(Range<usize>, Track)]) {
    let original: Vec<_> = tracks.iter().map(|track| track.preferred).collect();
    spans.sort_by_key(|(range, _)| range.len());
    for group in spans.chunk_by(|a, b| a.0.len() == b.0.len()) {
        let mut updated = BTreeMap::<usize, Track>::new();
        for (range, cell) in group {
            let covered = &tracks[range.clone()];
            let baseline = allocate(&mut covered.to_vec(), cell.minimum, true);
            let minimum = (cell.minimum - baseline.iter().sum::<f32>()).max(0.);
            let preferred =
                (cell.preferred - covered.iter().map(|v| v.preferred).sum::<f32>()).max(0.);
            let share = (cell.share - covered.iter().map(|v| v.share).sum::<f32>()).max(0.);
            let free = range.clone().filter(|&i| tracks[i].share == 0.);
            let sum: f32 = free.clone().map(|i| original[i]).sum();
            let count = free.count();
            for (i, weight) in range.clone().zip(weights(covered)) {
                let mut new = tracks[i];
                new.minimum = baseline[i - range.start] + weight * minimum;
                new.preferred = (new.preferred + weight * preferred).max(new.minimum);
                if new.share == 0. {
                    new.share = share
                        * if sum > 0. {
                            original[i] / sum
                        } else {
                            1. / count as f32
                        };
                }
                updated.entry(i).or_default().include(new);
            }
        }
        for (i, track) in updated {
            tracks[i] = track;
        }
    }
}

pub(super) fn allocate(tracks: &mut [Track], available: f32, wrap: bool) -> Vec<f32> {
    let mut remaining: f32 = 1.;
    for track in &mut *tracks {
        track.share = track.share.min(remaining);
        remaining -= track.share;
        track.preferred = track.minimum.max(track.preferred);
    }
    let lower: f32 = tracks.iter().map(|track| track.minimum).sum();
    let upper: f32 = tracks.iter().map(|track| track.preferred).sum();
    let target = if wrap {
        available.clamp(lower, upper)
    } else {
        upper
    };
    let mut widths: Vec<_> = tracks.iter().map(|track| track.minimum).collect();
    if target <= lower {
        return widths;
    }
    // With no percentage redistribution the last guess is exactly the
    // preferred widths. Interpolating back to them through rounded totals
    // can leave an auto-sized column a fraction short of its own content.
    if target == upper && tracks.iter().all(|track| track.share == 0.) {
        return tracks.iter().map(|track| track.preferred).collect();
    }
    // Advance one class at a time from minimum to percentage, then
    // specified, then automatic. Interpolate inside the bracketing pair.
    let mut total = lower;
    for class in [2, 1, 0] {
        let growth = |v: &Track| {
            let required = if v.share > 0. {
                if class != 2 {
                    return 0.;
                }
                v.share * target
            } else {
                if class != u8::from(v.pixels > 0.) {
                    return 0.;
                }
                v.preferred
            };
            (required - v.minimum).max(0.)
        };
        let delta: f32 = tracks.iter().map(growth).sum();
        if delta == 0. {
            continue;
        }
        let ratio = ((target - total) / delta).min(1.);
        for (width, track) in widths.iter_mut().zip(&*tracks) {
            *width += ratio * growth(track);
        }
        total += delta;
        if total >= target {
            return widths;
        }
    }
    for (width, weight) in widths.iter_mut().zip(weights(tracks)) {
        *width += weight * (target - total);
    }
    widths
}

/// Compare like boxes before subtracting padding or neighboring column
/// offsets. Allow the same subpixel rounding margin for a span's summed
/// tracks as for progressively measured long lines.
pub(super) fn needs_wrap(assigned: f32, natural: f32) -> bool {
    assigned + 0.01 < natural
}

/// State carried across fragment boundaries, including when a word or a
/// run of nonbreaking spaces is longer than a measurement fragment.
#[derive(Clone, Debug)]
pub(super) struct BreakWidths {
    state: WrapBreakState,
    current: f32,
    pub maximum: f32,
}

impl BreakWidths {
    pub fn new() -> Self {
        Self {
            state: WrapBreakState::new(false),
            current: 0.,
            maximum: 0.,
        }
    }

    pub fn hard_break(&mut self) {
        self.current = 0.;
        self.state = WrapBreakState::new(false);
    }

    /// Scan in logical order, since bidi positioning may reverse the painted
    /// cluster order. A soft break is usable only at a shaping cluster boundary.
    pub fn measure(
        &mut self,
        context: &TableLayoutContext,
        logical: &[&PositionedCluster],
    ) -> Result<(), LayoutError> {
        let (Some(first), Some(last)) = (logical.first(), logical.last()) else {
            return Ok(());
        };
        let range = first.text_range.start..last.text_range.end;
        let text = context
            .projection
            .text_tree()
            .slice(range.clone())
            .map_err(|_| LayoutError::InvalidTextOffset(range.start))?;
        let has_images = context.projection.has_inline_images_in_region(&range);
        for cluster in logical {
            let start = cluster.text_range.start - range.start;
            let end = cluster.text_range.end - range.start;
            for (index, ch) in text[start..end].char_indices() {
                if self.state.push(ch) && index == 0 {
                    self.current = 0.;
                }
            }
            if !has_images
                || !context
                    .projection
                    .has_inline_images_in_region(&cluster.text_range)
            {
                self.current += cluster.advance;
                self.maximum = self.maximum.max(self.current);
            }
        }
        Ok(())
    }
}

pub(super) fn minimum(
    context: &TableLayoutContext,
    rows: &[VisualRow],
    control: &LayoutRunControl<'_>,
) -> Result<f32, LayoutComputationError> {
    let mut widths = BreakWidths::new();
    for row in rows {
        control.checkpoint()?;
        if let Some(cell) = &row.table_cell {
            widths.maximum = widths.maximum.max(cell.table_width);
            continue;
        }
        let mut logical: Vec<_> = row.clusters.iter().collect();
        logical.sort_by_key(|cluster| cluster.text_range.start);
        widths.measure(context, &logical)?;
        widths.hard_break();
    }
    Ok(widths.maximum)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn auto(minimum: f32, preferred: f32) -> Track {
        Track {
            minimum,
            preferred,
            origin: true,
            ..Track::default()
        }
    }
    #[test]
    fn widths_at_intrinsic_thresholds_and_in_between() {
        let mut tracks = [auto(40., 60.), auto(60., 140.)];
        for (available, expected) in [
            (99., [40., 60.]),
            (100., [40., 60.]),
            (150., [50., 100.]),
            (200., [60., 140.]),
            (201., [60., 140.]),
            (100., [40., 60.]),
        ] {
            assert_eq!(allocate(&mut tracks, available, true), expected);
        }
        assert_eq!(allocate(&mut tracks, 99., false), [60., 140.]);
    }
    #[test]
    fn percentage_priorities_and_overcommitted_shares() {
        let fixed = |width| Track {
            pixels: width,
            ..auto(20., width)
        };
        let pct = |share| Track {
            share,
            ..auto(20., 80.)
        };
        assert_eq!(
            allocate(&mut [fixed(120.), auto(20., 80.)], 100., true),
            [80., 20.]
        );
        assert_eq!(
            allocate(&mut [pct(0.5), fixed(80.)], 120., true),
            [60., 60.]
        );
        assert_eq!(
            allocate(&mut [pct(0.25), auto(20., 80.)], 60., true),
            [20., 40.]
        );
        assert_eq!(
            allocate(&mut [pct(0.75), pct(0.75)], 120., true),
            [90., 30.]
        );
    }
    #[test]
    fn span_deficit_respects_existing_preferences() {
        for mut tracks in [
            [auto(20., 20.), auto(40., 40.)],
            [
                Track {
                    pixels: 40.,
                    ..auto(20., 40.)
                },
                auto(20., 20.),
            ],
        ] {
            include_spans(&mut tracks, &mut [(0..2, auto(120., 120.))]);
            assert_eq!(allocate(&mut tracks, 100., true), [40., 80.]);
        }
    }
}
