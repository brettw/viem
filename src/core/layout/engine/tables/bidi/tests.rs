use super::*;

/// Independent pairwise L2 oracle: every cluster contributes to x exactly
/// when it precedes the target after the intervening reversals.
fn reference(levels: &[u8], widths: &[f32], target: usize) -> f32 {
    (0..levels.len())
        .filter(|&other| {
            other != target && {
                let low = other.min(target);
                let high = other.max(target);
                let reversed = levels[low..=high].iter().min().unwrap() % 2 == 1;
                (other < target) != reversed
            }
        })
        .map(|index| widths[index])
        .sum()
}

#[test]
fn sparse_bands_match_full_l2_order_including_nested_runs() {
    let mut seed = 7u32;
    let cases = [
        vec![0; 160],
        vec![1; 160],
        (0..160)
            .map(|_| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                ((seed >> 16) % 8) as u8
            })
            .collect(),
        (0..160)
            .map(|at| {
                if !(12..=120).contains(&at) {
                    0
                } else if at < 90 {
                    1
                } else {
                    2
                }
            })
            .collect(),
        vec![126; 160],
    ];
    let widths = (0..160)
        .map(|at| 1. + (at % 5) as f32 / 4.)
        .collect::<Vec<_>>();
    for levels in cases {
        for band in [0..20, 20..50, 50..110, 140..160, 0..160] {
            let mut context = BidiBandWidths::default();
            for at in 0..band.start {
                context.push_prefix(levels[at], widths[at]);
            }
            for at in band.end..levels.len() {
                context.push_suffix(levels[at], widths[at]);
            }
            let positions = context.positions(&levels[band.clone()], &widths[band.clone()]);
            for (index, actual) in positions.into_iter().enumerate() {
                assert_eq!(
                    actual,
                    reference(&levels, &widths, band.start + index),
                    "band {band:?}, cluster {index}, levels {levels:?}"
                );
            }
        }
    }
}
