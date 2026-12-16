// SPDX-License-Identifier: Apache-2.0
//! Defaults follow the device, and the report says what they mean.

use albumen_ingest::cache_policy::DeviceSpace;
use albumen_ingest::scale_settings::*;

const GB: u64 = 1_000_000_000;

fn years() -> Vec<YearBytes> {
    // 2000..=2026, 0.5 GB of thumbnails a year before 2015, 6 GB after.
    (2000..=2026)
        .map(|y| (y, 20_000_000, if y < 2015 { GB / 2 } else { 6 * GB }))
        .collect()
}

#[test]
fn defaults_follow_the_device() {
    let phone = DeviceProfile {
        space: DeviceSpace {
            capacity: 1000 * GB,
            free: 600 * GB,
            cache_used: 0,
        },
        cores: 6,
        mobile: true,
    };
    let mac = DeviceProfile {
        space: DeviceSpace {
            capacity: 1000 * GB,
            free: 80 * GB,
            cache_used: 0,
        },
        cores: 8,
        mobile: false,
    };
    let p = defaults_for(&phone, 6_000_000);
    let m = defaults_for(&mac, 200_000_000);
    assert_eq!((p.build_threads, m.build_threads), (3, 7));
    assert_eq!(p.io_priority, IoPriority::Background);
    assert_eq!((p.thumb_edge, p.thumb_quality), (256, 75));
    assert_eq!(p.scrub_per_day, 66_667);
    assert_eq!(m.scrub_per_day, 2_222_223);
    assert_eq!(defaults_for(&phone, 10).scrub_per_day, 1_000);
    assert_eq!(
        defaults_for(&DeviceProfile { cores: 1, ..phone }, 0).build_threads,
        1
    );
}

#[test]
fn whole_library_offline_when_it_fits() {
    let s = defaults_for(
        &DeviceProfile {
            space: DeviceSpace {
                capacity: 1000 * GB,
                free: 600 * GB,
                cache_used: 0,
            },
            cores: 6,
            mobile: true,
        },
        0,
    );
    let i = implies(
        &s,
        DeviceSpace {
            capacity: 1000 * GB,
            free: 600 * GB,
            cache_used: 0,
        },
        &years(),
        0,
    );
    assert!(i.whole_library_offline);
    assert_eq!(i.summary, "Keeps the whole library offline (80.0 GB).");
}

#[test]
fn a_tight_device_says_which_years_it_keeps() {
    let space = DeviceSpace {
        capacity: 1000 * GB,
        free: 80 * GB,
        cache_used: 0,
    };
    let mut s = defaults_for(
        &DeviceProfile {
            space,
            cores: 8,
            mobile: false,
        },
        0,
    );
    let i = implies(&s, space, &years(), 0);
    // Budget 20 GB: 0.54 GB of colors, then 2026, 2025, 2024 at 6 GB each.
    assert!(!i.whole_library_offline && i.colors_offline);
    assert_eq!(i.recent_years, Some((2024, 2026)));
    assert!(
        i.summary.starts_with("Keeps 2024–2026 offline (18.5 GB)."),
        "{}",
        i.summary
    );
    s.pins.push(Pin::Year(2004));
    s.pins.push(Pin::Year(2019));
    let i = implies(&s, space, &years(), 0);
    assert_eq!(i.pinned_years, vec![2004, 2019]);
    assert_eq!(i.recent_years, Some((2025, 2026)));
    assert!(
        i.summary
            .starts_with("Keeps 2025–2026 offline plus pinned 2004, 2019 (19.0 GB)."),
        "{}",
        i.summary
    );
    s.cache.user_bytes = Some(GB / 4);
    let i = implies(&s, space, &years(), 0);
    assert!(!i.colors_offline);
    assert!(
        i.summary
            .contains("too little free space for the timeline colors"),
        "{}",
        i.summary
    );
}

#[test]
fn date_pins_map_to_days_and_report_their_size() {
    use albumen_ingest::thumbpack::*;
    let pins = vec![
        Pin::Year(2019),
        Pin::Range("2021-12-31".into(), "2021-12-01".into()),
        Pin::Album("Trip".into()),
    ];
    assert_eq!(
        pin_days(&pins[0]),
        Some((days_from_civil(2019, 1, 1), days_from_civil(2019, 12, 31)))
    );
    assert_eq!(
        pin_days(&pins[1]),
        Some((days_from_civil(2021, 12, 1), days_from_civil(2021, 12, 31)))
    );
    assert_eq!(
        pin_days(&Pin::Range("2021-13-01".into(), "2021-12-01".into())),
        None
    );
    assert!(day_pinned(&pins, days_from_civil(2019, 7, 4)));
    assert!(day_pinned(&pins, days_from_civil(2021, 12, 15)));
    assert!(!day_pinned(&pins, days_from_civil(2020, 7, 4)));
    assert_eq!(
        describe_selection("2019–2026", 41_210, 900_000_000),
        "2019–2026: 41,210 photos, 0.9 GB"
    );

    let tmp = tempfile::tempdir().unwrap();
    let store = ThumbStore::open(tmp.path()).unwrap();
    let mut touched = std::collections::HashSet::new();
    for (y, m, n) in [(2019, 3, 3u64), (2019, 9, 2), (2020, 1, 5), (2021, 12, 4)] {
        let day = days_from_civil(y, m, 10);
        let items: Vec<Pyramid> = (0..n)
            .map(|i| Pyramid {
                key: [
                    (y as u8) ^ (m as u8),
                    i as u8,
                    7,
                    7,
                    7,
                    7,
                    7,
                    7,
                    7,
                    7,
                    7,
                    7,
                    7,
                    7,
                    7,
                    7,
                    7,
                    7,
                    7,
                    7,
                    7,
                    7,
                    7,
                    7,
                    7,
                    7,
                    7,
                    7,
                    7,
                    7,
                    7,
                    7,
                ],
                time: day as i64 * 86_400 + i as i64,
                levels: [vec![1, 2, 3], vec![9; 1000]],
            })
            .collect();
        store.commit_day(day, &items).unwrap();
        touched.insert(day);
    }
    store.finish(&touched).unwrap();
    let b = Browser::open(tmp.path()).unwrap();
    let r = pin_report(&b, &pins);
    assert_eq!(r.len(), 2);
    assert!(r[0].starts_with("2019: 5 photos, 0.0 GB"), "{}", r[0]);
    assert!(
        r[1].starts_with("2021-12-31 to 2021-12-01: 4 photos"),
        "{}",
        r[1]
    );
    assert_eq!(
        b.selection(days_from_civil(2019, 1, 1), days_from_civil(2019, 12, 31))
            .1,
        5 * (3 + 60) + 5 * (1000 + 60)
    );
}
