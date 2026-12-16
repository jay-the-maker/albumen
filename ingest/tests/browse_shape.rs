// SPDX-License-Identifier: Apache-2.0
//! Burst grouping and the time scrollbar.

use albumen_ingest::browse_shape::*;

fn shot(t: i64, device: u64, phash: u64) -> Shot {
    Shot {
        time_ms: t,
        device,
        phash,
    }
}

#[test]
fn a_burst_is_one_group_and_other_shots_stay_alone() {
    let base = 0xF0F0_F0F0_0F0F_0F0Fu64;
    let shots = vec![
        shot(0, 1, base),
        shot(400, 1, base ^ 0b1),
        shot(900, 1, base ^ 0b11),
        shot(1_300, 1, base ^ 0b111),
        shot(1_500, 2, base),   // other phone, same moment
        shot(1_700, 1, !base),  // same phone, different scene
        shot(60_000, 1, !base), // long gap
    ];
    let g = bursts(&shots, &BurstRules::default());
    assert_eq!(g, vec![0..4, 4..5, 5..6, 6..7]);
    let r = representative(&shots, g[0].clone());
    assert!((0..4).contains(&r));
}

#[test]
fn groups_partition_the_input_in_order_for_any_input() {
    let mut x = 0x1234_5678_9abc_def1u64;
    let mut next = || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x
    };
    for _ in 0..300 {
        let n = (next() % 200) as usize;
        let mut t = 0i64;
        let shots: Vec<Shot> = (0..n)
            .map(|_| {
                t += (next() % 5_000) as i64;
                shot(
                    t,
                    next() % 3,
                    if next() % 4 == 0 {
                        next()
                    } else {
                        0xAAAA_0000_FFFF_5555 ^ (next() % 16)
                    },
                )
            })
            .collect();
        let rules = BurstRules::default();
        let g = bursts(&shots, &rules);
        let mut expect = 0;
        for r in &g {
            assert_eq!(r.start, expect);
            assert!(r.end > r.start);
            expect = r.end;
            assert!(shots[r.end - 1].time_ms - shots[r.start].time_ms <= rules.max_span_ms);
            assert!(r.clone().contains(&representative(&shots, r.clone())));
        }
        assert_eq!(expect, n);
    }
}

#[test]
fn dhash_ignores_brightness_and_sees_structure() {
    let mut a = [0u8; 72];
    for (i, v) in a.iter_mut().enumerate() {
        *v = ((i * 37) % 200) as u8;
    }
    let brighter: [u8; 72] = a.map(|v| v + 40);
    assert_eq!(dhash(&a), dhash(&brighter));
    let mut flipped = a;
    flipped.reverse();
    assert!(distance(dhash(&a), dhash(&flipped)) > 12);
}

#[test]
fn time_scale_is_monotonic_and_round_trips() {
    let now = 1_797_000_000i64;
    let oldest = now - 60 * 365 * 86_400;
    let s = TimeScale::with_default_knee(now, oldest);
    assert_eq!(s.position(now), 0.0);
    assert!((s.position(oldest) - 1.0).abs() < 1e-12);
    let mut last = -1.0;
    let mut t = now;
    while t >= oldest {
        let p = s.position(t);
        assert!(
            p > last || (t == now && p == 0.0),
            "strictly increases with age"
        );
        last = p;
        let back = s.time_at(p);
        // A second at the oldest end is about 1e-9 of the bar; round trip
        // within one second of age per 1e7 seconds is the f64 limit here.
        assert!(
            (back - t).abs() <= 1 + (now - t) / 10_000_000,
            "round trip {t} -> {p} -> {back}"
        );
        t -= 3_600 * 7 + 13;
    }
    let mut q = 0.0;
    while q <= 1.0 {
        let a = s.time_at(q);
        assert!((s.position(a) - q).abs() < 1e-6);
        q += 0.001;
    }
}

#[test]
fn recent_time_gets_more_of_the_bar() {
    let now = 1_797_000_000i64;
    let s = TimeScale::with_default_knee(now, now - 40 * 365 * 86_400);
    let last_month = s.position(now - 30 * 86_400);
    let oldest_month = 1.0 - s.position(now - (40 * 365 - 30) * 86_400);
    let linear = 30.0 / (40.0 * 365.0);
    assert!(last_month > 20.0 * linear, "last month: {last_month}");
    assert!(
        oldest_month < linear,
        "a month 40 years ago gets less than a linear share"
    );
}
