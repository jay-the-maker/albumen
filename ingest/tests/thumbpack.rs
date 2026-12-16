// SPDX-License-Identifier: Apache-2.0
//! Pack crash-safety, idempotency, dedup, browse and scrub repair.

use std::collections::HashSet;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::Path;

use albumen_ingest::cache_policy::{self, CacheSettings, DeviceSpace, ShardUse};
use albumen_ingest::thumbpack::*;
use sha2::{Digest, Sha256};

fn key(n: u64) -> Key {
    Sha256::digest(n.to_le_bytes()).into()
}

fn pyr(n: u64, day: i32, sec: i64) -> Pyramid {
    let k = key(n);
    Pyramid {
        key: k,
        time: day as i64 * 86_400 + sec,
        levels: [
            vec![(n % 251) as u8; SWATCH_BYTES],
            format!("grid-{n}-")
                .repeat(1 + (n % 7) as usize)
                .into_bytes(),
        ],
    }
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

fn all_readable(store: &ThumbStore, day: i32, want: &[Pyramid]) {
    let (entries, _) = store.read_index(day).unwrap();
    assert_eq!(entries.len(), want.len(), "entry count");
    for l in 0..LEVELS {
        let got = read_level(&store.day_files(day), &entries, l);
        for (e, g) in entries.iter().zip(got) {
            let p = want.iter().find(|p| p.key == e.key).expect("known key");
            assert_eq!(g.as_deref(), Some(&p.levels[l][..]), "level {l}");
        }
    }
}

fn pack_len(store: &ThumbStore, day: i32, l: usize) -> u64 {
    std::fs::metadata(store.day_files(day).pack(l))
        .map(|m| m.len())
        .unwrap_or(0)
}

#[test]
fn rerun_adds_nothing_and_packs_do_not_grow() {
    let tmp = tempfile::tempdir().unwrap();
    let store = ThumbStore::open(tmp.path()).unwrap();
    let day = days_from_civil(2019, 12, 4);
    let items: Vec<Pyramid> = (0..50).map(|n| pyr(n, day, n as i64 * 60)).collect();
    assert_eq!(store.commit_day(day, &items).unwrap(), 50);
    let sizes: Vec<u64> = (0..LEVELS).map(|l| pack_len(&store, day, l)).collect();
    assert_eq!(store.commit_day(day, &items).unwrap(), 0);
    assert_eq!(store.commit_day(day, &items[10..20]).unwrap(), 0);
    let after: Vec<u64> = (0..LEVELS).map(|l| pack_len(&store, day, l)).collect();
    assert_eq!(sizes, after);
    all_readable(&store, day, &items);
}

#[test]
fn same_file_from_two_people_is_stored_once() {
    let tmp = tempfile::tempdir().unwrap();
    let store = ThumbStore::open(tmp.path()).unwrap();
    let day = days_from_civil(2024, 7, 4);
    let shared = pyr(7, day, 100);
    let alice = vec![shared.clone(), pyr(1, day, 5)];
    let bob = vec![shared.clone(), pyr(2, day, 9)];
    assert_eq!(store.commit_day(day, &alice).unwrap(), 2);
    assert_eq!(store.commit_day(day, &bob).unwrap(), 1);
    let (entries, _) = store.read_index(day).unwrap();
    assert_eq!(entries.iter().filter(|e| e.key == shared.key).count(), 1);
}

/// Property: whatever garbage or torn record a crash leaves past the
/// committed end of any pack, the committed items stay readable, a rerun of
/// the interrupted batch adds each item exactly once, and nothing past the
/// new index is reachable.
#[test]
fn torn_tails_never_corrupt_or_duplicate() {
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    for case in 0..200u64 {
        let tmp = tempfile::tempdir().unwrap();
        let store = ThumbStore::open(tmp.path()).unwrap();
        let day = days_from_civil(
            2000 + (case % 30) as i64,
            1 + (case % 12) as u32,
            1 + (case % 28) as u32,
        );
        let n1 = 1 + rng.next() % 20;
        let first: Vec<Pyramid> = (0..n1)
            .map(|i| pyr(case * 1000 + i, day, i as i64))
            .collect();
        store.commit_day(day, &first).unwrap();
        // A crash mid-append: a random prefix of real records for the next
        // batch, or random bytes, lands on a random subset of the packs.
        let n2 = 1 + rng.next() % 20;
        let second: Vec<Pyramid> = (0..n2)
            .map(|i| pyr(case * 1000 + 500 + i, day, 1000 + i as i64))
            .collect();
        for l in 0..LEVELS {
            if rng.next() % 2 == 0 {
                continue;
            }
            let mut f = OpenOptions::new()
                .append(true)
                .open(store.day_files(day).pack(l))
                .unwrap();
            let len = (rng.next() % 3000) as usize;
            let junk: Vec<u8> = if rng.next() % 2 == 0 {
                (0..len).map(|_| rng.next() as u8).collect()
            } else {
                let mut b = b"ALR1".to_vec();
                b.extend((0..len).map(|i| i as u8));
                b
            };
            f.write_all(&junk).unwrap();
        }
        // Sometimes the crash also tore the index temp file.
        if rng.next() % 3 == 0 {
            std::fs::write(
                store.day_files(day).index.with_extension("idx.tmp"),
                b"partial",
            )
            .unwrap();
        }
        all_readable(&store, day, &first);
        assert_eq!(
            store.commit_day(day, &second).unwrap(),
            n2 as usize,
            "case {case}"
        );
        assert_eq!(store.commit_day(day, &second).unwrap(), 0, "case {case}");
        let both: Vec<Pyramid> = first.iter().chain(second.iter()).cloned().collect();
        all_readable(&store, day, &both);
    }
}

#[test]
fn lost_index_is_rebuilt_from_packs() {
    let tmp = tempfile::tempdir().unwrap();
    let store = ThumbStore::open(tmp.path()).unwrap();
    let day = days_from_civil(2010, 5, 5);
    let items: Vec<Pyramid> = (0..30).map(|n| pyr(n, day, n as i64)).collect();
    store.commit_day(day, &items).unwrap();
    std::fs::write(&store.day_files(day).index, b"ALBIDX01 garbage").unwrap();
    let (_, rebuilt) = store.read_index(day).unwrap();
    assert!(rebuilt);
    all_readable(&store, day, &items);
    std::fs::remove_file(&store.day_files(day).index).unwrap();
    all_readable(&store, day, &items);
}

fn flip(path: &Path, at: u64) {
    let mut b = std::fs::read(path).unwrap();
    b[at as usize] ^= 0xff;
    std::fs::write(path, b).unwrap();
}

#[test]
fn scrub_repairs_corrupt_records_a_bounded_amount_per_run() {
    let tmp = tempfile::tempdir().unwrap();
    let store = ThumbStore::open(tmp.path()).unwrap();
    let days: Vec<i32> = (0..5).map(|i| days_from_civil(2021, 3, 1 + i)).collect();
    let mut all = Vec::new();
    for (d, day) in days.iter().enumerate() {
        let items: Vec<Pyramid> = (0..20)
            .map(|n| pyr(d as u64 * 100 + n, *day, n as i64))
            .collect();
        store.commit_day(*day, &items).unwrap();
        all.extend(items);
    }
    // Damage one record per level on day 1 and one on day 4.
    let (e1, _) = store.read_index(days[1]).unwrap();
    for l in 0..LEVELS {
        flip(
            store.day_files(days[1]).pack(l),
            e1[l * 3].off[l] as u64 + RECORD_HEADER as u64,
        );
    }
    let (e4, _) = store.read_index(days[4]).unwrap();
    flip(store.day_files(days[4]).pack(1), e4[19].off[1] as u64 + 5);
    let mut originals_read = 0;
    let mut rebuild = |k: &Key| {
        originals_read += 1;
        all.iter().find(|p| p.key == *k).cloned()
    };
    let mut total = cache_policy_free_report();
    for _ in 0..4 {
        let r = store.scrub(30, &mut rebuild).unwrap();
        assert!(r.checked <= 30, "bounded");
        total.0 += r.checked;
        total.1 += r.bad;
        total.2 += r.repaired;
    }
    assert_eq!(
        total.0, 120,
        "four runs of 30: all 100 entries, then 20 again after wrapping"
    );
    assert_eq!((total.1, total.2), (LEVELS as u64 + 1, LEVELS as u64 + 1));
    assert_eq!(
        originals_read,
        LEVELS + 1,
        "only damaged items reread their original"
    );
    for (d, day) in days.iter().enumerate() {
        let want: Vec<Pyramid> = all
            .iter()
            .filter(|p| p.time.div_euclid(86_400) as i32 == *day)
            .cloned()
            .collect();
        assert_eq!(want.len(), 20, "day {d}");
        all_readable(&store, *day, &want);
    }
    let clean = store.scrub(1000, &mut |_: &Key| None).unwrap();
    assert_eq!((clean.checked, clean.bad), (100, 0));
}

fn cache_policy_free_report() -> (u64, u64, u64) {
    (0, 0, 0)
}

#[test]
fn browse_by_date_and_position_reads_only_what_is_asked() {
    let tmp = tempfile::tempdir().unwrap();
    let store = ThumbStore::open(tmp.path()).unwrap();
    let mut touched = HashSet::new();
    let mut expect = Vec::new();
    for i in 0..10 {
        let day = days_from_civil(2018, 6, 1 + i * 2);
        let items: Vec<Pyramid> = (0..(5 + i as u64))
            .map(|n| pyr(i as u64 * 100 + n, day, n as i64 * 10))
            .collect();
        store.commit_day(day, &items).unwrap();
        touched.insert(day);
        expect.extend(items);
    }
    expect.sort_by(|a, b| (a.time, a.key).cmp(&(b.time, b.key)));
    store.finish(&touched).unwrap();
    let b = Browser::open(tmp.path()).unwrap();
    assert_eq!(b.total(), expect.len() as u64);
    for pos in 0..expect.len() as u64 {
        let s = b.screen_at(pos, 12).unwrap();
        let grid = b.load(&s, 1);
        let want: Vec<&Pyramid> = expect.iter().skip(pos as usize).take(12).collect();
        assert_eq!(grid.len(), want.len());
        for (g, p) in grid.iter().zip(want) {
            assert_eq!(g.as_deref(), Some(&p.levels[1][..]));
        }
    }
    // A date with no photos starts at the next day that has some.
    let s = b.screen_at_day(days_from_civil(2018, 6, 4), 3).unwrap();
    assert_eq!(s.parts[0].0, days_from_civil(2018, 6, 5));
    let ov = b.overview(2018, 2018);
    assert_eq!(ov.len(), 10);
    assert!(ov.iter().all(|(_, n, sw)| *n as usize >= sw.len()
        && sw.len() <= OVERVIEW_PER_DAY
        && !sw.is_empty()));
}

#[test]
fn civil_dates_round_trip() {
    for z in -800_000..800_000 {
        let (y, m, d) = civil_from_days(z);
        assert_eq!(days_from_civil(y, m, d), z);
    }
}

#[test]
fn cache_policy_matches_shared_vectors() {
    let text = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../fixtures/cache-policy/vectors.json"
    ))
    .unwrap();
    let v: serde_json::Value = serde_json::from_str(&text).unwrap();
    for c in v["plan"].as_array().unwrap() {
        let s = CacheSettings {
            user_bytes: c["user_bytes"].as_u64(),
            ..CacheSettings::default()
        };
        let space = DeviceSpace {
            capacity: c["capacity"].as_u64().unwrap(),
            free: c["free"].as_u64().unwrap(),
            cache_used: c["cache_used"].as_u64().unwrap(),
        };
        let levels: Vec<u64> = c["level_bytes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| x.as_u64().unwrap())
            .collect();
        let p = cache_policy::plan(space, &levels, &s);
        assert_eq!(p.budget, c["budget"].as_u64().unwrap(), "{}", c["name"]);
        assert_eq!(
            p.whole_levels as u64,
            c["whole_levels"].as_u64().unwrap(),
            "{}",
            c["name"]
        );
        assert_eq!(
            p.by_use_budget,
            c["by_use_budget"].as_u64().unwrap(),
            "{}",
            c["name"]
        );
    }
    for c in v["evict"].as_array().unwrap() {
        let shards: Vec<ShardUse> = c["shards"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| ShardUse {
                id: s["id"].as_u64().unwrap(),
                bytes: s["bytes"].as_u64().unwrap(),
                score: s["score"].as_f64().unwrap(),
                last_used: s["last_used"].as_i64().unwrap(),
                pinned: s["pinned"].as_bool().unwrap(),
            })
            .collect();
        let got = cache_policy::evict(
            &shards,
            c["budget"].as_u64().unwrap(),
            c["now"].as_i64().unwrap(),
            c["half_life"].as_i64().unwrap(),
        );
        let want: Vec<u64> = c["evicted"]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| x.as_u64().unwrap())
            .collect();
        assert_eq!(got, want, "{}", c["name"]);
    }
}

#[test]
fn cache_budget_scales_with_the_device_and_keeps_all_when_it_fits() {
    let s = CacheSettings::default();
    let lib = [1u64 << 30, 10 << 30, 150 << 30];
    let small = cache_policy::plan(
        DeviceSpace {
            capacity: 256 << 30,
            free: 100 << 30,
            cache_used: 0,
        },
        &lib,
        &s,
    );
    let big = cache_policy::plan(
        DeviceSpace {
            capacity: 1 << 40,
            free: 800 << 30,
            cache_used: 0,
        },
        &lib,
        &s,
    );
    assert!(big.budget > small.budget);
    assert_eq!(big.whole_levels, 3, "1 TB device keeps the whole library");
    assert!(small.whole_levels < 3);
    let mut u = ShardUse {
        id: 1,
        bytes: 1,
        score: 0.0,
        last_used: 0,
        pinned: false,
    };
    for t in 0..5 {
        cache_policy::touch(&mut u, t, 100);
    }
    assert!(u.score > 4.5 && u.score < 5.0);
}

#[test]
fn shards_use_the_canonical_day_layout_and_undated() {
    let tmp = tempfile::tempdir().unwrap();
    let store = ThumbStore::open(tmp.path()).unwrap();
    let day = days_from_civil(2019, 3, 14);
    store.commit_day(day, &[pyr(1, day, 5)]).unwrap();
    let undated = Pyramid {
        time: UNDATED_TIME,
        ..pyr(2, 0, 0)
    };
    store.commit_day(UNDATED_DAY, &[undated.clone()]).unwrap();
    for rel in [
        "index/2019/2019-03-14.idx",
        "thumbs/2019/2019-03-14.pack",
        "colors/2019/2019-03-14.pack",
        "index/_undated.idx",
        "thumbs/_undated.pack",
    ] {
        assert!(tmp.path().join(rel).is_file(), "{rel}");
    }
    assert_eq!(
        albumen_ingest::day_layout::day_relative(Some((2019, 3, 14))),
        std::path::PathBuf::from("2019").join("2019-03-14")
    );
    assert_eq!(store.days(), vec![UNDATED_DAY, day]);
    store
        .finish(&[day, UNDATED_DAY].into_iter().collect())
        .unwrap();
    let b = Browser::open(tmp.path()).unwrap();
    assert_eq!(b.total(), 2);
    all_readable(&store, UNDATED_DAY, &[undated]);
}

#[test]
fn selection_size_comes_from_the_calendar() {
    let tmp = tempfile::tempdir().unwrap();
    let store = ThumbStore::open(tmp.path()).unwrap();
    let mut touched = HashSet::new();
    for y in 2018..=2021 {
        let day = days_from_civil(y, 6, 1);
        let items: Vec<Pyramid> = (0..(y as u64 - 2015))
            .map(|n| pyr(y as u64 * 1000 + n, day, n as i64))
            .collect();
        store.commit_day(day, &items).unwrap();
        touched.insert(day);
    }
    store.finish(&touched).unwrap();
    let b = Browser::open(tmp.path()).unwrap();
    let (n, bytes) = b.selection(days_from_civil(2019, 1, 1), days_from_civil(2020, 12, 31));
    assert_eq!(n, 4 + 5);
    let want: u64 = [2019, 2020]
        .iter()
        .map(|y| {
            store
                .day_files(days_from_civil(*y, 6, 1))
                .packs
                .iter()
                .map(|p| std::fs::metadata(p).unwrap().len())
                .sum::<u64>()
        })
        .sum();
    assert_eq!(bytes, want);
}
