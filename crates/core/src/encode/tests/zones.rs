use super::*;

#[test]
fn format_quarter_shortest_forms() {
    assert_eq!(format_quarter(32.0), "32");
    assert_eq!(format_quarter(32.25), "32.25");
    assert_eq!(format_quarter(32.5), "32.5");
    assert_eq!(format_quarter(32.75), "32.75");
    assert_eq!(format_quarter(1.5), "1.5");
    assert_eq!(format_quarter(0.25), "0.25");
}

#[test]
fn fit_zones_arg_keeps_short_lists() {
    let z = vec![
        Zone {
            start: 0,
            end: 9,
            quality: 30.0,
        },
        Zone {
            start: 10,
            end: 19,
            quality: 35.0,
        },
    ];
    assert_eq!(fit_zones_arg(&z, ZONES_ARG_MAX_CHARS), z);
    assert_eq!(fit_zones_arg(&[], ZONES_ARG_MAX_CHARS), []);
}

#[test]
fn fit_zones_arg_merges_the_nearest_pair_first() {
    let z = vec![
        Zone {
            start: 0,
            end: 9,
            quality: 30.0,
        },
        Zone {
            start: 10,
            end: 19,
            quality: 30.0,
        },
        Zone {
            start: 20,
            end: 29,
            quality: 45.0,
        },
    ];
    // "0,9,30;10,19,30;20,29,45" = 29 chars: a limit of 20 forces
    // exactly one merge, and it must be the identical-quality pair.
    let f = fit_zones_arg(&z, 20);
    assert_eq!(f.len(), 2);
    assert_eq!(
        f[0],
        Zone {
            start: 0,
            end: 19,
            quality: 30.0
        }
    );
    assert_eq!(f[1], z[2]);
}

#[test]
fn fit_zones_arg_fits_a_movie_sized_list() {
    // The scale of the crashing feature film: 1378 zones over
    // 151248 frames, ~110 frames each, 0.25-step CRFs.
    let mut z = Vec::new();
    let mut start = 0u64;
    for i in 0..1378u64 {
        let end = (start + 109).min(151247);
        z.push(Zone {
            start,
            end,
            quality: 30.0 + (i % 32) as f64 * 0.25,
        });
        start = end + 1;
    }
    assert!(zones_to_arg(&z).unwrap().len() > ZONES_ARG_MAX_CHARS);
    let f = fit_zones_arg(&z, ZONES_ARG_MAX_CHARS);
    let arg = zones_to_arg(&f).unwrap();
    assert!(arg.len() <= ZONES_ARG_MAX_CHARS, "arg len {}", arg.len());
    assert!(f.len() < z.len());
    // Coverage preserved: same ends, no gaps, no overlaps.
    assert_eq!(f.first().unwrap().start, z.first().unwrap().start);
    assert_eq!(f.last().unwrap().end, z.last().unwrap().end);
    for w in f.windows(2) {
        assert_eq!(w[0].end + 1, w[1].start);
    }
    // Quality stays inside the input range and on quarter steps.
    let (lo, hi) = z.iter().fold((f64::MAX, f64::MIN), |(lo, hi), q| {
        (lo.min(q.quality), hi.max(q.quality))
    });
    assert!(f
        .iter()
        .all(|q| q.quality >= lo - 1e-9 && q.quality <= hi + 1e-9));
    assert!(f
        .iter()
        .all(|q| (q.quality * 4.0 - (q.quality * 4.0).round()).abs() < 1e-9));
}
