use super::*;

fn rows(heights: [f32; 3]) -> [Band; 3] {
    heights.map(|height| Band {
        height,
        ..Band::default()
    })
}

#[test]
fn overlapping_spans_share_only_the_growing_row() {
    let mut bands = rows([20., 20., 20.]);
    resolve_heights(&mut bands, &mut [(0..2, 90.), (1..3, 90.)]);
    assert_eq!(bands.map(|band| band.height), [20., 70., 20.]);
}

#[test]
fn isolated_spans_grow_auto_rows_first_in_proportion_to_their_heights() {
    let mut bands = rows([10., 20., 30.]);
    bands[0].constrained = true;
    resolve_heights(&mut bands, &mut [(0..3, 110.)]);
    assert_eq!(bands.map(|band| band.height), [10., 40., 60.]);
    let mut bands = rows([0.; 3]);
    resolve_heights(&mut bands, &mut [(0..2, 157.)]);
    assert_eq!(bands.map(|band| band.height), [78.5, 78.5, 0.]);
}
