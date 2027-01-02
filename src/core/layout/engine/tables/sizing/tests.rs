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
