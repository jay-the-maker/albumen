//! M7 (A8, "deleted photos came back"): hide and delete state lives only in
//! files (receiver `{name}.albumen-tombstone` sidecars and the family log).
//! Every listing must honour it after a scan, a rescan from the saved index
//! and an index rebuild:
//! - a receiver-hidden photo stays out of the GUI grid;
//! - a family hide hides the photo for that viewer only, and a family
//!   tombstone hides the object for every member;
//! - an unhide (tombstone rewritten to `"hidden":false`) shows it again;
//! - at scale (`ALBUMEN_M7_FILES`, for the garage PC and ubuntu CI) the
//!   same holds and, with `ALBUMEN_M7_BARS=1`, the M6 bars are met: first
//!   tile <= 2 s and gui child peak RSS <= 332 MiB.
//!
//! Synthetic files only; originals are checked bit-exact (bytes + mtime).

#![allow(dead_code, unused_imports)]

include!("m7/common.rs");

#[test]
fn a_hidden_photo_stays_hidden_after_rescan_and_index_rebuild() {
    let tmp = tempfile::tempdir().unwrap();
    let lib = tmp.path().join("library");
    let work = tmp.path().join("work");
    let home = tmp.path().join("home");
    let index_a = tmp.path().join("index-a");
    let index_b = tmp.path().join("index-b");
    for dir in [&lib, &work, &home, &index_a, &index_b] {
        fs::create_dir(dir).unwrap();
    }
    fs::write(lib.join("IMG_0001.JPG"), b"synthetic-m7-visible").unwrap();
    fs::write(lib.join("IMG_0002.JPG"), b"synthetic-m7-hidden").unwrap();

    let (ok, out) = albumen(&[
        "receive",
        "hide",
        "--library",
        lib.to_str().unwrap(),
        "--name",
        "IMG_0002.JPG",
        "--apply",
    ]);
    assert!(ok, "receive hide failed: {out}");
    let tombstone = fs::read_to_string(lib.join("IMG_0002.JPG.albumen-tombstone")).unwrap();
    assert!(tombstone.contains("\"hidden\":true"), "{tombstone}");
    let before = originals(&lib);

    let scan = grid(&lib, &work, &index_a, &home);
    let rescan = grid(&lib, &work, &index_a, &home);
    let rebuild = grid(&lib, &work, &index_b, &home);
    println!("M7 A8 scan={scan:?} rescan={rescan:?} rebuild={rebuild:?}");

    assert_eq!(originals(&lib), before, "an original changed");
    assert!(
        fs::read_to_string(lib.join("IMG_0002.JPG.albumen-tombstone"))
            .unwrap()
            .contains("\"hidden\":true"),
        "the tombstone changed"
    );
    let want = vec!["IMG_0001.JPG".to_string()];
    assert_eq!(scan, want, "first scan shows the hidden photo");
    assert_eq!(rescan, want, "rescan brought the hidden photo back");
    assert_eq!(rebuild, want, "index rebuild brought the hidden photo back");
}
#[test]
fn an_unhidden_photo_shows_again_after_rescan_and_index_rebuild() {
    let tmp = tempfile::tempdir().unwrap();
    let lib = tmp.path().join("library");
    let work = tmp.path().join("work");
    let home = tmp.path().join("home");
    let index_a = tmp.path().join("index-a");
    let index_b = tmp.path().join("index-b");
    for dir in [&lib, &work, &home, &index_a, &index_b] {
        fs::create_dir(dir).unwrap();
    }
    fs::write(lib.join("IMG_0001.JPG"), b"synthetic-m7-visible").unwrap();
    fs::write(lib.join("IMG_0002.JPG"), b"synthetic-m7-hidden").unwrap();
    let lib_arg = lib.to_str().unwrap();
    for verb in ["hide", "unhide"] {
        let (ok, out) = albumen(&[
            "receive",
            verb,
            "--library",
            lib_arg,
            "--name",
            "IMG_0002.JPG",
            "--apply",
        ]);
        assert!(ok, "receive {verb} failed: {out}");
    }
    let tombstone = fs::read_to_string(lib.join("IMG_0002.JPG.albumen-tombstone")).unwrap();
    assert!(tombstone.contains("\"hidden\":false"), "{tombstone}");
    let before = originals(&lib);

    let scan = grid(&lib, &work, &index_a, &home);
    let rescan = grid(&lib, &work, &index_a, &home);
    let rebuild = grid(&lib, &work, &index_b, &home);
    println!("M7 unhide scan={scan:?} rescan={rescan:?} rebuild={rebuild:?}");

    assert_eq!(originals(&lib), before, "an original changed");
    let want = vec!["IMG_0001.JPG".to_string(), "IMG_0002.JPG".to_string()];
    assert_eq!(scan, want, "first scan hides an unhidden photo");
    assert_eq!(rescan, want, "rescan hides an unhidden photo");
    assert_eq!(rebuild, want, "index rebuild hides an unhidden photo");
}
#[test]
fn a_family_hide_is_per_viewer_and_a_tombstone_is_for_everyone() {
    let tmp = tempfile::tempdir().unwrap();
    let f = family(tmp.path());
    let library = f.library.clone();
    let member_a = f.member_a.clone();
    let member_b = f.member_b.clone();
    let mut stored = Vec::new();
    let mut rel = Vec::new();
    for name in ["hidden-for-bea.jpg", "tombstoned.jpg", "plain.jpg"] {
        let src = tmp.path().join(name);
        fs::write(&src, format!("synthetic-m7-family-{name}")).unwrap();
        let (r, sha) = family_add(&f, &src);
        stored.push(library.join(&r));
        rel.push((r, sha));
    }
    family_mark(&f, "hide", &rel[0].1);
    family_mark(&f, "tombstone", &rel[1].1);
    let before = kept(&stored);

    let index_a = tempfile::tempdir().unwrap();
    let index_b = tempfile::tempdir().unwrap();
    let mut seen = Vec::new();
    for (pass, index) in [
        ("scan", index_a.path()),
        ("rescan", index_a.path()),
        ("rebuild", index_b.path()),
    ] {
        for (who, viewer) in [("bea", member_b.as_str()), ("ada", member_a.as_str())] {
            let v = visible(&library, index, Some(viewer));
            let shows = |i: usize| v.contains(&rel[i].0);
            println!(
                "M7 family {pass} viewer={who} hidden_for_bea={} tombstoned={} plain={}",
                shows(0),
                shows(1),
                shows(2)
            );
            seen.push((pass, who, shows(0), shows(1), shows(2)));
        }
    }
    assert_eq!(kept(&stored), before, "a stored original changed");
    for (pass, who, hidden_for_bea, tombstoned, plain) in seen {
        assert!(plain, "{pass}: {who} does not see a plain photo");
        assert!(!tombstoned, "{pass}: {who} sees a tombstoned photo");
        assert_eq!(
            hidden_for_bea,
            who == "ada",
            "{pass}: {who} sees the photo bea hid = {hidden_for_bea}"
        );
    }
}
/// Scale run. Off unless `ALBUMEN_M7_FILES` is set (garage PC, ubuntu CI
/// via .github/m6-one.sh). The bars are asserted only with
/// `ALBUMEN_M7_BARS=1`: box timing is not evidence.
#[test]
fn hidden_photos_stay_hidden_at_scale() {
    let Some(files) = std::env::var("ALBUMEN_M7_FILES")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
    else {
        skip_or_fail_in_ci("M7 scale", "ALBUMEN_M7_FILES");
        return;
    };
    let bars = std::env::var("ALBUMEN_M7_BARS").as_deref() == Ok("1");
    // The photos sit inside a family library (genesis.json, family hides
    // and tombstones), so every listing pays the family-log replay too.
    let tmp = tempfile::tempdir().unwrap();
    let fam = family(tmp.path());
    let marks = (files / 2000).max(2);
    for k in 0..marks {
        let src = tmp.path().join(format!("fam-{k}.jpg"));
        fs::write(&src, format!("synthetic-m7-scale-family-{k}")).unwrap();
        let (_, sha) = family_add(&fam, &src);
        family_mark(&fam, if k % 2 == 0 { "hide" } else { "tombstone" }, &sha);
    }
    let library = fam.library.as_path();
    let work = tempfile::tempdir().unwrap();
    let index = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let mut hidden = Vec::new();
    for i in 0..files {
        let dir = format!("d{:02}", i % 50);
        fs::create_dir_all(library.join(&dir)).unwrap();
        let rel = format!("{dir}/IMG_{i:07}.jpg");
        fs::write(library.join(&rel), b"").unwrap();
        if i % 1000 == 7 {
            fs::write(
                library.join(format!("{rel}.albumen-tombstone")),
                format!("{{\"hidden\":true,\"reason\":\"hide\",\"stored_name\":\"{rel}\"}}\n"),
            )
            .unwrap();
            hidden.push(rel);
        }
    }
    let hidden_set: std::collections::HashSet<&str> = hidden.iter().map(String::as_str).collect();

    // COLD: no saved index. The first tile is the first one the page can
    // draw, streamed from /api/found during the first walk or from the
    // finished listing, whichever comes first.
    let began = Instant::now();
    let (_gui, addr, pid) = start_pid(library, work.path(), index.path(), home.path());
    let mut first_tile_ms = None;
    let mut found_polls = 0usize;
    let ready_ms = loop {
        assert!(began.elapsed() < Duration::from_secs(1800), "never ready");
        let f = found_page(&addr);
        found_polls += 1;
        let streamed = f["paths"].as_array().unwrap();
        for p in streamed {
            let p = p.as_str().unwrap();
            assert!(!hidden_set.contains(p), "first build streamed hidden {p}");
        }
        assert!(
            f["found"].as_u64().unwrap() as usize <= files - hidden.len(),
            "found counts hidden photos: {f}"
        );
        if first_tile_ms.is_none() && !streamed.is_empty() {
            first_tile_ms = Some(began.elapsed().as_secs_f64() * 1000.0);
        }
        let (code, body) = get(&addr, "/api/library?offset=0&limit=1");
        assert_eq!(code, 200);
        let page: serde_json::Value = serde_json::from_str(&body).unwrap();
        if page["status"] == "ready" && !page["images"].as_array().unwrap().is_empty() {
            let ms = began.elapsed().as_secs_f64() * 1000.0;
            first_tile_ms.get_or_insert(ms);
            break ms;
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    let first_tile_ms = first_tile_ms.unwrap();
    // One /api/found after the listing: the hide-line refresh the page runs
    // every 10 s (tombstones + family replay). Provisional bar <= 150 ms
    // (XO 00:08Z): asserted with ALBUMEN_M7_BARS=1; binding after 3+ more
    // CI samples under it.
    let poll_began = Instant::now();
    let f = found_page(&addr);
    let hide_poll_ms = poll_began.elapsed().as_secs_f64() * 1000.0;
    println!("M7 HIDE_POLL_DIAG files={files} family_marks={marks} hide_poll_ms={hide_poll_ms:.1}");
    println!(
        "M7 HIDE_POLL_BAR PROVISIONAL non-blocking hide_poll_ms={hide_poll_ms:.1} \
         bar_ms={HIDE_POLL_BAR_MS} under={} (print only until 3+ CI samples)",
        hide_poll_ms <= HIDE_POLL_BAR_MS
    );
    let (_, body) = get(&addr, "/api/library");
    let lib: serde_json::Value = serde_json::from_str(&body).unwrap();
    let shown: std::collections::HashSet<&str> = lib["images"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["path"].as_str().unwrap())
        .collect();
    let hidden_shown = hidden.iter().filter(|h| shown.contains(h.as_str())).count();
    let rss = peak_rss_kb(pid);
    println!(
        "M6 M7 RESULT files={files} hidden={} shown={} hidden_shown={hidden_shown} \
         family_marks={marks} cold=1 found_polls={found_polls} \
         first_tile_ms={first_tile_ms:.1} ready_ms={ready_ms:.1} hide_poll_ms={hide_poll_ms:.1} \
         gui_child_peak_rss_kb={} bars={bars}",
        hidden.len(),
        shown.len(),
        rss.map(|r| r.to_string())
            .unwrap_or_else(|| "unmeasured".into()),
    );
    assert_eq!(hidden_shown, 0, "hidden photos shown at scale");
    assert_eq!(shown.len(), files - hidden.len());
    assert_eq!(f["found"].as_u64(), Some((files - hidden.len()) as u64));
    assert!(f["hide_note"].is_null(), "hide problem: {}", f["hide_note"]);
    if bars {
        assert!(
            first_tile_ms <= 2000.0,
            "first tile {first_tile_ms:.1} ms over 2 s"
        );
        let rss = rss.expect("peak RSS unmeasured on this OS");
        assert!(rss <= 339_968, "gui child peak RSS {rss} kB over 332 MiB");
    }
}
#[test]
fn a_hide_file_that_cant_be_read_hides_the_photo_and_says_so() {
    let library = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let index = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    for name in ["IMG_0001.JPG", "IMG_0002.JPG"] {
        fs::write(library.path().join(name), b"").unwrap();
    }
    fs::write(library.path().join("IMG_0002.JPG.albumen-tombstone"), b"{").unwrap();
    for pass in ["first build", "rescan"] {
        let (_gui, addr) = start(library.path(), work.path(), index.path(), home.path());
        let began = Instant::now();
        let lib = loop {
            let (_, body) = get(&addr, "/api/library");
            let v: serde_json::Value = serde_json::from_str(&body).unwrap();
            if v["status"] == "ready" {
                break v;
            }
            assert!(
                began.elapsed() < Duration::from_secs(60),
                "{pass}: never ready"
            );
            std::thread::sleep(Duration::from_millis(20));
        };
        let paths: Vec<&str> = lib["images"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["path"].as_str().unwrap())
            .collect();
        assert_eq!(paths, ["IMG_0001.JPG"], "{pass}");
        let f = found_page(&addr);
        let note = f["hide_note"].as_str().unwrap_or_default();
        println!("M7 hide-note {pass}: {note}");
        assert!(
            note.contains("IMG_0002.JPG.albumen-tombstone"),
            "{pass}: {f}"
        );
        assert_eq!(f["found"], 1, "{pass}: {f}");
    }
}
#[test]
fn a_first_build_never_streams_a_hidden_tile() {
    let library = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let index = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let files = 4000usize;
    let mut hidden = std::collections::HashSet::new();
    for i in 0..files {
        let dir = format!("d{:02}", i % 20);
        fs::create_dir_all(library.path().join(&dir)).unwrap();
        let rel = format!("{dir}/IMG_{i:05}.jpg");
        fs::write(library.path().join(&rel), b"").unwrap();
        if i % 3 == 0 {
            fs::write(
                library.path().join(format!("{rel}.albumen-tombstone")),
                br#"{"hidden":true,"reason":"hide"}"#,
            )
            .unwrap();
            hidden.insert(rel);
        }
    }
    let visible_n = files - hidden.len();
    let (_gui, addr) = start(library.path(), work.path(), index.path(), home.path());
    let began = Instant::now();
    let mut polls = 0usize;
    let mut streamed_seen = 0usize;
    loop {
        let f = found_page(&addr);
        polls += 1;
        let paths = f["paths"].as_array().unwrap();
        streamed_seen = streamed_seen.max(paths.len());
        for p in paths {
            let p = p.as_str().unwrap();
            assert!(!hidden.contains(p), "poll {polls}: streamed hidden {p}");
        }
        let found = f["found"].as_u64().unwrap() as usize;
        assert!(
            found <= visible_n,
            "poll {polls}: found {found} > {visible_n}"
        );
        let (_, body) = get(&addr, "/api/library?offset=0&limit=600");
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        for i in v["images"].as_array().unwrap() {
            let p = i["path"].as_str().unwrap();
            assert!(!hidden.contains(p), "poll {polls}: listed hidden {p}");
        }
        if v["status"] == "ready" {
            assert_eq!(v["total_images"].as_u64(), Some(visible_n as u64));
            assert_eq!(found_page(&addr)["found"].as_u64(), Some(visible_n as u64));
            break;
        }
        assert!(began.elapsed() < Duration::from_secs(120), "never ready");
    }
    println!("M7 first-build polls={polls} streamed_max={streamed_seen} visible={visible_n}");
}
#[test]
fn a_family_log_read_error_hides_every_family_object_and_says_so() {
    let tmp = tempfile::tempdir().unwrap();
    let f = family(tmp.path());
    let mut objects = Vec::new();
    for name in ["one.jpg", "two.jpg"] {
        let src = tmp.path().join(name);
        fs::write(&src, format!("synthetic-m7-famlog-{name}")).unwrap();
        objects.push(family_add(&f, &src).0);
    }
    let index = tempfile::tempdir().unwrap();
    for viewer in [&f.member_a, &f.member_b] {
        let v = visible(&f.library, index.path(), Some(viewer));
        assert!(objects.iter().all(|o| v.contains(o)), "before: {v:?}");
    }
    // Make the family log unreadable (synthetic fixture in a temp dir): a
    // device's log directory becomes a plain file, so listing it fails.
    let mut files = Vec::new();
    files_under(&f.library.join("members"), &mut files);
    let log_dir = files
        .iter()
        .filter_map(|p| p.ancestors().find(|a| a.ends_with("log")))
        .next()
        .expect("no family log dir")
        .to_path_buf();
    fs::remove_dir_all(&log_dir).unwrap();
    fs::write(&log_dir, b"not a log directory").unwrap();
    for viewer in [Some(f.member_a.as_str()), Some(f.member_b.as_str()), None] {
        let h = hidden_paths(&f.library, &objects, viewer);
        for o in &objects {
            assert!(
                h.paths.contains(o),
                "{viewer:?} still sees {o} with a broken log"
            );
        }
        assert_eq!(h.errors.len(), 1, "{:?}", h.errors);
        assert!(
            h.errors[0].starts_with("Family photos hidden: can't read the family log "),
            "{:?}",
            h.errors
        );
    }
    let work = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let gui_index = tempfile::tempdir().unwrap();
    let (_gui, addr) = start(&f.library, work.path(), gui_index.path(), home.path());
    let found = ready_found(&addr);
    let want = format!(
        "Family photos hidden: can't read the family log {}",
        f.library.join("members").display()
    );
    println!("M7 family-log note: {}", found["hide_note"]);
    assert_eq!(found["hide_note"].as_str(), Some(want.as_str()));
}
#[test]
fn the_hide_note_follows_a_hide_file_on_the_next_poll() {
    let library = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let index = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    for name in ["IMG_0001.JPG", "IMG_0002.JPG"] {
        fs::write(library.path().join(name), b"").unwrap();
    }
    let tomb = library.path().join("IMG_0002.JPG.albumen-tombstone");
    fs::write(&tomb, br#"{"hidden":true}"#).unwrap();
    let (_gui, addr) = start(library.path(), work.path(), index.path(), home.path());
    assert!(ready_found(&addr)["hide_note"].is_null());
    fs::write(&tomb, b"{").unwrap();
    let broken = found_page(&addr);
    let note = broken["hide_note"].as_str().unwrap_or_default().to_string();
    println!("M7 hide-note after break: {note}");
    assert!(note.contains("IMG_0002.JPG.albumen-tombstone"), "{broken}");
    fs::write(&tomb, br#"{"hidden":true}"#).unwrap();
    let fixed = found_page(&addr);
    println!("M7 hide-note after fix: {}", fixed["hide_note"]);
    assert!(fixed["hide_note"].is_null(), "{fixed}");
}
#[test]
fn a_bad_family_log_entry_before_a_later_hide_hides_every_family_object() {
    break_entry_before_a_later_hide(Break::Corrupt);
}
#[test]
fn a_missing_family_log_entry_before_a_later_hide_hides_every_family_object() {
    break_entry_before_a_later_hide(Break::Delete);
}
#[test]
fn a_family_log_entry_with_a_bad_signature_hides_every_family_object() {
    break_entry_before_a_later_hide(Break::BadSignature);
}
#[test]
fn a_family_log_entry_out_of_sequence_hides_every_family_object() {
    break_entry_before_a_later_hide(Break::Mismatch);
}
#[test]
fn a_filled_hole_clears_the_note_and_only_real_hides_stay_hidden() {
    let tmp = tempfile::tempdir().unwrap();
    let f = family(tmp.path());
    let mut objects = Vec::new();
    let mut shas = Vec::new();
    for name in ["one.jpg", "two.jpg", "three.jpg", "four.jpg"] {
        let src = tmp.path().join(name);
        fs::write(&src, format!("synthetic-m7-recover-{name}")).unwrap();
        let (r, sha) = family_add(&f, &src);
        objects.push(r);
        shas.push(sha);
    }
    // bea: hide one, hide two (the later hide), tombstone four (everyone).
    family_mark(&f, "hide", &shas[0]);
    family_mark(&f, "hide", &shas[1]);
    family_mark(&f, "tombstone", &shas[3]);
    let real = |viewer: Option<&str>| -> BTreeSet<String> {
        let mut want = BTreeSet::from([objects[3].clone()]);
        if viewer == Some(f.member_b.as_str()) {
            want.insert(objects[0].clone());
            want.insert(objects[1].clone());
        }
        want
    };
    let viewers = [Some(f.member_a.as_str()), Some(f.member_b.as_str()), None];
    for viewer in viewers {
        let h = hidden_paths(&f.library, &objects, viewer);
        assert!(h.errors.is_empty(), "{viewer:?}: {:?}", h.errors);
        assert_eq!(
            h.paths.iter().cloned().collect::<BTreeSet<String>>(),
            real(viewer),
            "{viewer:?} before the hole"
        );
    }
    // Hole: bea's "hide one" entry goes missing while later entries exist.
    let mut files = Vec::new();
    files_under(&f.library.join("members").join(&f.member_b), &mut files);
    let mut logs: Vec<PathBuf> = files
        .into_iter()
        .filter(|p| p.parent().is_some_and(|d| d.ends_with("log")))
        .collect();
    logs.sort_by_key(|p| {
        p.file_stem()
            .and_then(|s| s.to_str())
            .and_then(|s| s.parse::<u64>().ok())
    });
    let hole = logs[logs.len() - 2].clone();
    let saved = fs::read(&hole).unwrap();
    fs::remove_file(&hole).unwrap();
    let want_note = format!(
        "Family photos hidden: a family log entry is missing: {}",
        hole.display()
    );
    for viewer in viewers {
        let h = hidden_paths(&f.library, &objects, viewer);
        let all: BTreeSet<String> = objects.iter().cloned().collect();
        assert_eq!(
            h.paths.iter().cloned().collect::<BTreeSet<String>>(),
            all,
            "{viewer:?} with the hole"
        );
        assert_eq!(h.errors, std::slice::from_ref(&want_note), "{viewer:?}");
    }
    let work = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let gui_index = tempfile::tempdir().unwrap();
    let (gui, addr) = start(&f.library, work.path(), gui_index.path(), home.path());
    let found = ready_found(&addr);
    assert_eq!(
        found["hide_note"].as_str(),
        Some(want_note.as_str()),
        "{found}"
    );
    // Fill the hole (same bytes back; synthetic temp fixture).
    fs::write(&hole, &saved).unwrap();
    for viewer in viewers {
        let h = hidden_paths(&f.library, &objects, viewer);
        assert!(
            h.errors.is_empty(),
            "{viewer:?} after refill: {:?}",
            h.errors
        );
        assert_eq!(
            h.paths,
            real(viewer),
            "{viewer:?} after refill: a fail-closed hide stuck"
        );
    }
    // Next poll on the same GUI: the line clears.
    let after = found_page(&addr);
    println!(
        "M7 recover note with hole: {want_note}; after refill: {}",
        after["hide_note"]
    );
    assert!(
        after["hide_note"].is_null() || after["hide_note"] == "",
        "note stuck after refill: {after}"
    );
    drop(gui);
    // Next listing: a fresh GUI on the same files has no line, and the index
    // listing (scan, then rescan from the saved index) shows every family
    // photo the files don't hide for that viewer. The GUI grid itself lists
    // no family objects (extensionless sha256 names), so the listing check
    // uses the index path hides are applied on.
    let (_gui2, addr2) = start(&f.library, work.path(), gui_index.path(), home.path());
    let relisted = ready_found(&addr2);
    assert!(
        relisted["hide_note"].is_null() || relisted["hide_note"] == "",
        "note stuck at the next listing: {relisted}"
    );
    let index = tempfile::tempdir().unwrap();
    for pass in ["scan", "rescan"] {
        for viewer in viewers {
            let v = visible(&f.library, index.path(), viewer);
            for o in &objects {
                assert_eq!(
                    v.contains(o),
                    !real(viewer).contains(o),
                    "{pass} {viewer:?}: {o} after the hole was filled"
                );
            }
        }
    }
    println!("M7 recover listing ok for ada, bea, none");
}
/// M7 follow-up: a hide made after the first listing applies on the very
/// next GUI request, not only at the next listing. A new receiver tombstone
/// (beside a photo in a subfolder and at the root) is written after the
/// grid is ready; the next `/api/library` must not list the photo and
/// `/img` must not serve it. Synthetic files only; originals bit-exact.
#[test]
fn a_new_hide_applies_on_the_next_gui_request() {
    let library = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let index = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    fs::create_dir(library.path().join("sub")).unwrap();
    let names = ["IMG_0001.JPG", "IMG_0002.JPG", "sub/IMG_0003.JPG"];
    for name in names {
        fs::write(
            library.path().join(name),
            format!("synthetic-m7-next-{name}"),
        )
        .unwrap();
    }
    let originals: Vec<PathBuf> = names.iter().map(|n| library.path().join(n)).collect();
    let before = kept(&originals);
    let (_gui, addr) = start(library.path(), work.path(), index.path(), home.path());
    let images = |addr: &str| -> Vec<String> {
        let (code, body) = get(addr, "/api/library");
        assert_eq!(code, 200);
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["status"], "ready", "{v}");
        let mut p: Vec<String> = v["images"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["path"].as_str().unwrap().to_string())
            .collect();
        p.sort();
        assert_eq!(v["total_images"].as_u64(), Some(p.len() as u64), "{v}");
        p
    };
    ready_found(&addr);
    assert_eq!(images(&addr), names);
    assert_eq!(get(&addr, "/img?p=IMG_0002.JPG").0, 200);

    for (k, hide) in ["IMG_0002.JPG", "sub/IMG_0003.JPG"].iter().enumerate() {
        fs::write(
            library.path().join(format!("{hide}.albumen-tombstone")),
            br#"{"hidden":true,"reason":"hide"}"#,
        )
        .unwrap();
        // The very next request, no listing in between.
        let shown = images(&addr);
        println!("M7 next-request after hide {k}: {shown:?}");
        assert!(
            !shown.contains(&hide.to_string()),
            "next request still lists {hide}: {shown:?}"
        );
        let (code, _) = get(&addr, &format!("/img?p={hide}"));
        println!("M7 next-request /img {hide}: {code}");
        assert_eq!(code, 404, "next request still serves {hide}");
    }
    assert_eq!(images(&addr), ["IMG_0001.JPG"]);
    assert_eq!(get(&addr, "/img?p=IMG_0001.JPG").0, 200);
    assert_eq!(kept(&originals), before, "an original changed");
}
/// M7 mtime race (XO 00:18Z): a tombstone written in the same mtime tick as
/// the GUI's last hide check (made deterministic by putting the folder's
/// mtime back to what that check saw) must still reach the next request.
#[test]
fn a_hide_in_the_same_mtime_tick_still_applies_on_the_next_request() {
    let library = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let index = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let sub = library.path().join("sub");
    fs::create_dir(&sub).unwrap();
    for name in ["IMG_0001.JPG", "sub/IMG_0003.JPG"] {
        fs::write(
            library.path().join(name),
            format!("synthetic-m7-tick-{name}"),
        )
        .unwrap();
    }
    let (_gui, addr) = start(library.path(), work.path(), index.path(), home.path());
    ready_found(&addr);
    assert_eq!(listed(&addr), ["IMG_0001.JPG", "sub/IMG_0003.JPG"]);
    let tick = fs::metadata(&sub).unwrap().modified().unwrap();
    fs::write(
        sub.join("IMG_0003.JPG.albumen-tombstone"),
        br#"{"hidden":true,"reason":"hide"}"#,
    )
    .unwrap();
    set_mtime(&sub, tick);
    let shown = listed(&addr);
    println!("M7 same-tick next request: {shown:?}");
    assert_eq!(shown, ["IMG_0001.JPG"], "same-tick hide missed");
    assert_eq!(get(&addr, "/img?p=sub/IMG_0003.JPG").0, 404);
}
/// A hidden video is never served, and a hide file beside it that can't be
/// read hides it (fail closed) and says so in the quiet line. Same for /img.
#[test]
fn hidden_and_unreadable_hides_404_video_and_img_with_a_note() {
    let library = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let index = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let vids = library.path().join("vids");
    fs::create_dir(&vids).unwrap();
    fs::write(library.path().join("IMG_0001.JPG"), b"synthetic-m7-vid-a").unwrap();
    fs::write(library.path().join("IMG_0002.JPG"), b"synthetic-m7-vid-b").unwrap();
    fs::write(vids.join("clip.MOV"), b"synthetic-m7-video").unwrap();
    let (_gui, addr) = start(library.path(), work.path(), index.path(), home.path());
    assert!(ready_found(&addr)["hide_note"].is_null());
    assert_eq!(get(&addr, "/video?p=vids/clip.MOV").0, 200);
    let tomb = vids.join("clip.MOV.albumen-tombstone");
    fs::write(&tomb, br#"{"hidden":true}"#).unwrap();
    let (code, _) = get(&addr, "/video?p=vids/clip.MOV");
    println!("M7 hidden video: {code}");
    assert_eq!(code, 404, "hidden video served");
    fs::write(&tomb, b"{").unwrap();
    let (code, _) = get(&addr, "/video?p=vids/clip.MOV");
    let note = found_page(&addr)["hide_note"].clone();
    println!("M7 unreadable video hide: {code} note={note}");
    assert_eq!(code, 404, "video with an unreadable hide file served");
    assert!(
        note.as_str()
            .unwrap_or_default()
            .contains("clip.MOV.albumen-tombstone"),
        "{note}"
    );
    fs::write(library.path().join("IMG_0002.JPG.albumen-tombstone"), b"{").unwrap();
    let (code, _) = get(&addr, "/img?p=IMG_0002.JPG");
    let note = found_page(&addr)["hide_note"].clone();
    println!("M7 unreadable img hide: {code} note={note}");
    assert_eq!(code, 404);
    assert!(
        note.as_str()
            .unwrap_or_default()
            .contains("IMG_0002.JPG.albumen-tombstone"),
        "{note}"
    );
}
/// A8 (XO 00:25Z): `rsync -t`/`-a` brings a hide in and puts the folder's
/// old mtime back. With folders last changed long ago (so the 2 s re-check
/// does not apply), a synced-in tombstone plus the folder mtime set back to
/// exactly what the GUI stamped must still hide the photo on the next request.
#[test]
fn an_rsync_style_hide_with_the_old_folder_mtime_restored_still_applies() {
    let library = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let index = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let sub = library.path().join("sub");
    fs::create_dir(&sub).unwrap();
    for name in ["sub/IMG_0001.JPG", "sub/IMG_0003.JPG"] {
        fs::write(library.path().join(name), format!("synthetic-m7-a8-{name}")).unwrap();
    }
    let old = SystemTime::now() - Duration::from_secs(3600);
    set_mtime(&sub, old);
    set_mtime(library.path(), old);
    let (_gui, addr) = start(library.path(), work.path(), index.path(), home.path());
    ready_found(&addr);
    assert_eq!(listed(&addr), ["sub/IMG_0001.JPG", "sub/IMG_0003.JPG"]);
    let stamped = fs::metadata(&sub).unwrap().modified().unwrap();
    assert_eq!(stamped, old);
    fs::write(
        sub.join("IMG_0003.JPG.albumen-tombstone"),
        br#"{"hidden":true,"reason":"hide"}"#,
    )
    .unwrap();
    set_mtime(&sub, stamped);
    assert_eq!(fs::metadata(&sub).unwrap().modified().unwrap(), stamped);
    let shown = listed(&addr);
    println!("M7 A8 rsync-style next request: {shown:?}");
    assert_eq!(shown, ["sub/IMG_0001.JPG"], "rsync-style hide missed");
    assert_eq!(get(&addr, "/img?p=sub/IMG_0003.JPG").0, 404);
}
/// A tombstone rewritten in place at the same size (hidden false -> true),
/// with its own and its folder's old mtimes set back, as `rsync -a` can,
/// must still hide the photo on the next request, on every OS.
#[test]
fn a_same_size_tombstone_swap_with_old_mtimes_restored_still_applies() {
    let library = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let index = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let sub = library.path().join("sub");
    fs::create_dir(&sub).unwrap();
    for name in ["sub/IMG_0001.JPG", "sub/IMG_0003.JPG"] {
        fs::write(
            library.path().join(name),
            format!("synthetic-m7-swap-{name}"),
        )
        .unwrap();
    }
    let tomb = sub.join("IMG_0003.JPG.albumen-tombstone");
    let shown_body: &[u8] = br#"{"hidden":false,"reason":"hide"}"#;
    let hidden_body: &[u8] = br#"{"hidden":true ,"reason":"hide"}"#;
    assert_eq!(shown_body.len(), hidden_body.len());
    fs::write(&tomb, shown_body).unwrap();
    let old = SystemTime::now() - Duration::from_secs(3600);
    for p in [tomb.as_path(), sub.as_path(), library.path()] {
        set_mtime(p, old);
    }
    let (_gui, addr) = start(library.path(), work.path(), index.path(), home.path());
    ready_found(&addr);
    assert_eq!(listed(&addr), ["sub/IMG_0001.JPG", "sub/IMG_0003.JPG"]);
    fs::write(&tomb, hidden_body).unwrap();
    set_mtime(&tomb, old);
    set_mtime(&sub, old);
    assert_eq!(fs::metadata(&tomb).unwrap().len(), shown_body.len() as u64);
    let shown = listed(&addr);
    println!("M7 same-size swap next request: {shown:?}");
    assert_eq!(
        shown,
        ["sub/IMG_0001.JPG"],
        "same-size tombstone swap missed"
    );
    assert_eq!(get(&addr, "/img?p=sub/IMG_0003.JPG").0, 404);
}
#[test]
fn an_unchanged_request_reads_no_tombstone() {
    let library = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let index = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let sub = library.path().join("sub");
    fs::create_dir(&sub).unwrap();
    for name in [
        "sub/IMG_0001.JPG",
        "sub/IMG_0002.JPG",
        "sub/IMG_0003.JPG",
        "IMG_0004.JPG",
    ] {
        fs::write(
            library.path().join(name),
            format!("synthetic-m7-reads-{name}"),
        )
        .unwrap();
    }
    let hiding = sub.join("IMG_0002.JPG.albumen-tombstone");
    let showing = sub.join("IMG_0003.JPG.albumen-tombstone");
    fs::write(&hiding, br#"{"hidden":true,"reason":"hide"}"#).unwrap();
    fs::write(&showing, br#"{"hidden":false,"reason":"hide"}"#).unwrap();
    let old = SystemTime::now() - Duration::from_secs(3600);
    for p in [
        hiding.as_path(),
        showing.as_path(),
        sub.as_path(),
        library.path(),
    ] {
        set_mtime(p, old);
    }
    // Setting the mtimes back changed every ctime to now, and the window
    // is measured from the later of the two (XO 02:53Z): let it pass.
    std::thread::sleep(Duration::from_millis(2100));
    let (_gui, addr) = start(library.path(), work.path(), index.path(), home.path());
    ready_found(&addr);
    assert_eq!(
        listed(&addr),
        ["IMG_0004.JPG", "sub/IMG_0001.JPG", "sub/IMG_0003.JPG"]
    );
    let reads = |addr: &str| found_page(addr)["hide_tombstone_reads"].as_u64().unwrap();
    let before = reads(&addr);
    assert!(before >= 2, "counter never moved: {before}");
    for _ in 0..3 {
        assert_eq!(
            listed(&addr),
            ["IMG_0004.JPG", "sub/IMG_0001.JPG", "sub/IMG_0003.JPG"]
        );
        get(&addr, "/img?p=sub/IMG_0001.JPG");
        assert_eq!(get(&addr, "/img?p=sub/IMG_0002.JPG").0, 404);
    }
    let after = reads(&addr);
    println!(
        "M7 tombstone reads over 3 unchanged listings + 6 /img: {}",
        after - before
    );
    // With the portable key the change key of a non-hiding tombstone is a
    // content hash, which the counter counts (one per request); with ctime
    // (Unix) or ChangeTime (Windows) it is a stat.
    if found_page(&addr)["hide_key"] != "portable" {
        assert_eq!(after, before, "an unchanged request read tombstones");
    }
    // The counter is live: a new hide is read and applies on the next request.
    fs::write(
        sub.join("IMG_0001.JPG.albumen-tombstone"),
        br#"{"hidden":true,"reason":"hide"}"#,
    )
    .unwrap();
    assert_eq!(listed(&addr), ["IMG_0004.JPG", "sub/IMG_0003.JPG"]);
    assert!(reads(&addr) > after);
}
/// XO 03:22Z (1): across a sync only the changed folder is listed again,
/// a new hide is hidden on the first request, a recreated folder is listed
/// again, and unchanged folders are listed 0 times. XO 03:36Z (7): each
/// count is read only once no folder is pending, and (with the test hooks)
/// every re-list is held 300 ms so the changed folder is really pending
/// while the first request is answered.
#[test]
fn only_changed_folders_are_listed_across_a_sync() {
    let library = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let index = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let old = SystemTime::now() - Duration::from_secs(3600);
    let write_dir = |d: &str| {
        let dir = library.path().join(d);
        fs::create_dir_all(&dir).unwrap();
        for n in 1..=2 {
            let p = dir.join(format!("IMG_000{n}.JPG"));
            fs::write(&p, format!("synthetic-m7-folders-{d}-{n}")).unwrap();
            set_mtime(&p, old);
        }
        set_mtime(&dir, old);
    };
    for d in ["a", "b", "c"] {
        write_dir(d);
    }
    set_mtime(library.path(), old);
    // Let every ctime (changed by the writes above) leave the window.
    std::thread::sleep(Duration::from_millis(2100));
    let (_gui, addr, _) = start_env(
        library.path(),
        work.path(),
        index.path(),
        home.path(),
        &[("ALBUMEN_TEST_RELIST_DELAY_MS", "300")],
    );
    ready_found(&addr);
    let all = [
        "a/IMG_0001.JPG",
        "a/IMG_0002.JPG",
        "b/IMG_0001.JPG",
        "b/IMG_0002.JPG",
        "c/IMG_0001.JPG",
        "c/IMG_0002.JPG",
    ];
    assert_eq!(listed(&addr), all);
    let dirs = |addr: &str| found_page(addr)["hide_dirs_listed"].as_u64().unwrap();
    // Settle: a folder first listed inside its window is listed once more.
    std::thread::sleep(Duration::from_millis(2100));
    listed(&addr);
    settled(&addr);
    let before = dirs(&addr);
    for _ in 0..3 {
        assert_eq!(listed(&addr), all);
    }
    settled(&addr);
    assert_eq!(dirs(&addr) - before, 0, "an unchanged folder was listed");
    // Sync: a hide lands in b only.
    fs::write(
        library.path().join("b/IMG_0002.JPG.albumen-tombstone"),
        br#"{"hidden":true,"reason":"hide"}"#,
    )
    .unwrap();
    let before = dirs(&addr);
    let hid_b = [
        "a/IMG_0001.JPG",
        "a/IMG_0002.JPG",
        "b/IMG_0001.JPG",
        "c/IMG_0001.JPG",
        "c/IMG_0002.JPG",
    ];
    assert_eq!(
        listed(&addr),
        hid_b,
        "the new hide was not hidden on the first request"
    );
    let pending = found_page(&addr)["hide_pending_dirs"].as_u64().unwrap();
    if HOOKS {
        assert_eq!(pending, 1, "b was not pending on the first request");
    }
    settled(&addr);
    let first = dirs(&addr) - before;
    // Wait out b's window: b may be listed once more, a and c never.
    std::thread::sleep(Duration::from_millis(2100));
    let before = dirs(&addr);
    assert_eq!(listed(&addr), hid_b);
    settled(&addr);
    let settle = dirs(&addr) - before;
    let before = dirs(&addr);
    for _ in 0..3 {
        assert_eq!(listed(&addr), hid_b);
    }
    settled(&addr);
    let steady = dirs(&addr) - before;
    println!(
        "M7 FOLDERS_LISTED sync_first={first} after_window={settle} unchanged={steady} pending_at_first={pending}"
    );
    assert_eq!(
        first, 1,
        "only the changed folder is listed on the first request"
    );
    assert!(settle <= 1, "unchanged folders were listed: {settle}");
    assert_eq!(steady, 0, "unchanged folders were listed");
    // Recreate c (same names; old mtimes put back where the change key is
    // the ctime, so only the key can tell) with a hide in it.
    let key = found_page(&addr)["hide_key"]
        .as_str()
        .unwrap_or("")
        .to_string();
    fs::remove_dir_all(library.path().join("c")).unwrap();
    write_dir("c");
    let tomb = library.path().join("c/IMG_0001.JPG.albumen-tombstone");
    fs::write(&tomb, br#"{"hidden":true,"reason":"hide"}"#).unwrap();
    if key != "portable" {
        set_mtime(&tomb, old);
        set_mtime(&library.path().join("c"), old);
    }
    let before = dirs(&addr);
    assert_eq!(
        listed(&addr),
        [
            "a/IMG_0001.JPG",
            "a/IMG_0002.JPG",
            "b/IMG_0001.JPG",
            "c/IMG_0002.JPG"
        ],
        "the recreated folder was not listed again"
    );
    settled(&addr);
    let recreated = dirs(&addr) - before;
    println!("M7 FOLDERS_LISTED recreated={recreated} key={key}");
    assert_eq!(recreated, 1, "only the recreated folder is listed");
}
/// XO 03:36Z (4): a folder held pending (each re-list delayed 1.5 s by
/// the test hook) hides no photo that was on screen and whose own
/// tombstone is absent or unchanged; only the photo whose tombstone is
/// new or changed is withheld, and it is back, following the page's own
/// poll, within 1 s of its folder being confirmed.
#[test]
#[cfg_attr(
    not(any(debug_assertions, feature = "test-hooks")),
    ignore = "needs a debug build or --features test-hooks"
)]
fn a_pending_folder_hides_no_visible_photo() {
    let library = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let index = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let old = SystemTime::now() - Duration::from_secs(3600);
    for d in ["a", "b"] {
        let dir = library.path().join(d);
        fs::create_dir_all(&dir).unwrap();
        for n in 1..=4 {
            let p = dir.join(format!("IMG_000{n}.JPG"));
            fs::write(&p, format!("synthetic-m7-pending-{d}-{n}")).unwrap();
            set_mtime(&p, old);
        }
    }
    // a/2 and a/4: a tombstone that says show (a/2 stays unchanged).
    for n in [2, 4] {
        fs::write(
            library
                .path()
                .join(format!("a/IMG_000{n}.JPG.albumen-tombstone")),
            br#"{"hidden":false,"reason":"unhide"}"#,
        )
        .unwrap();
    }
    std::thread::sleep(Duration::from_millis(2100));
    let (_gui, addr, _) = start_env(
        library.path(),
        work.path(),
        index.path(),
        home.path(),
        &[("ALBUMEN_TEST_RELIST_DELAY_MS", "1500")],
    );
    ready_found(&addr);
    let all: Vec<String> = ["a", "b"]
        .iter()
        .flat_map(|d| (1..=4).map(move |n| format!("{d}/IMG_000{n}.JPG")))
        .collect();
    assert_eq!(listed(&addr), all);
    settled(&addr);
    std::thread::sleep(Duration::from_millis(2100));
    assert_eq!(listed(&addr), all);
    settled(&addr);
    // Sync into a: a new hide on a/3, a/4's show tombstone rewritten, a
    // file that is not a photo added.
    fs::write(
        library.path().join("a/IMG_0003.JPG.albumen-tombstone"),
        br#"{"hidden":true,"reason":"hide"}"#,
    )
    .unwrap();
    fs::write(
        library.path().join("a/IMG_0004.JPG.albumen-tombstone"),
        br#"{"hidden":false,"reason":"unhide again"}"#,
    )
    .unwrap();
    fs::write(library.path().join("a/notes.txt"), b"synthetic").unwrap();
    // Out of the same-tick window (2 s where it is coarse), so a is listed
    // once: what is measured is the pending time, not a second re-list.
    std::thread::sleep(Duration::from_millis(2100));
    let t = Instant::now();
    let first = listed(&addr);
    let f = found_page(&addr);
    assert_eq!(f["hide_pending_dirs"], 1, "a was not pending: {f}");
    let must = [
        "a/IMG_0001.JPG",
        "a/IMG_0002.JPG",
        "b/IMG_0001.JPG",
        "b/IMG_0004.JPG",
    ];
    for p in must {
        assert!(first.contains(&p.to_string()), "{p} blinked out: {first:?}");
    }
    assert!(
        !first.contains(&"a/IMG_0003.JPG".to_string()),
        "the new hide showed"
    );
    assert!(
        !first.contains(&"a/IMG_0004.JPG".to_string()),
        "a changed tombstone was trusted"
    );
    // While a is pending: every view still has them.
    let mut views = 1;
    let mut ver = f["hide_version"].as_u64().unwrap();
    let mut back = None;
    while back.is_none() {
        assert!(t.elapsed() < Duration::from_secs(10), "a/4 never came back");
        std::thread::sleep(Duration::from_millis(200));
        let f = found_page(&addr);
        let v = f["hide_version"].as_u64().unwrap();
        if v == ver && f["hide_pending_dirs"].as_u64() != Some(0) {
            let now = listed(&addr);
            views += 1;
            for p in must {
                assert!(
                    now.contains(&p.to_string()),
                    "{p} blinked out while a was pending"
                );
            }
            continue;
        }
        ver = v;
        let now = listed(&addr);
        views += 1;
        for p in must {
            assert!(now.contains(&p.to_string()), "{p} blinked out");
        }
        if now.contains(&"a/IMG_0004.JPG".to_string()) {
            back = Some(t.elapsed());
        }
    }
    let back = back.unwrap().as_secs_f64() * 1000.0;
    let f = settled(&addr);
    let confirmed = f["hide_withheld_last_ms"].as_f64().unwrap();
    println!(
        "M7 PENDING_KEEP views={views} back_after_ms={back:.0} withheld_ms={confirmed:.0} keep_stats={}",
        f["hide_keep_stats"]
    );
    assert!(
        back - confirmed <= 1000.0 && back <= 2500.0,
        "a/4 came back {back:.0} ms after the sync, {confirmed:.0} ms of it pending"
    );
    let mut want = all.clone();
    want.retain(|p| p != "a/IMG_0003.JPG");
    assert_eq!(listed(&addr), want);
}
/// XO 08:24Z (b): a hide that arrives while its folder is being listed in
/// the background (the walk thread's pre-filter after a sync started that
/// listing; held at ALBUMEN_TEST_RELIST_GATE, certain rather than timed)
/// applies on the very next request (A8, fail closed), and stays applied
/// once the stale listing lands.
#[test]
#[cfg_attr(
    not(any(debug_assertions, feature = "test-hooks")),
    ignore = "needs a debug build or --features test-hooks"
)]
fn a_hide_during_a_pending_listing_applies_on_the_next_request() {
    let library = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let index = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let old = SystemTime::now() - Duration::from_secs(3600);
    let dir = library.path().join("a");
    fs::create_dir_all(&dir).unwrap();
    for n in 1..=3 {
        let p = dir.join(format!("IMG_000{n}.JPG"));
        fs::write(&p, format!("synthetic-m7-prefilter-{n}")).unwrap();
        set_mtime(&p, old);
    }
    // a/2: a show tombstone, unchanged throughout (must not blink).
    fs::write(
        dir.join("IMG_0002.JPG.albumen-tombstone"),
        br#"{"hidden":false,"reason":"unhide"}"#,
    )
    .unwrap();
    std::thread::sleep(Duration::from_millis(2100));
    let (_gui, addr, _) = start_env(
        library.path(),
        work.path(),
        index.path(),
        home.path(),
        &[("ALBUMEN_TEST_RELIST_GATE", "a")],
    );
    ready_found(&addr);
    let all = ["a/IMG_0001.JPG", "a/IMG_0002.JPG", "a/IMG_0003.JPG"];
    assert_eq!(listed(&addr), all);
    settled(&addr);
    std::thread::sleep(Duration::from_millis(2100));
    assert_eq!(listed(&addr), all);
    settled(&addr);
    // A sync adds a photo: the next request hands a to a worker, held at
    // the gate (its listing has not seen the hide below).
    let gate = library.path().join(".albumen-test-gate");
    fs::write(&gate, b"").unwrap();
    fs::write(dir.join("IMG_0004.JPG"), b"synthetic-m7-prefilter-4").unwrap();
    std::thread::sleep(Duration::from_millis(2100));
    let _ = listed(&addr);
    assert_eq!(
        found_page(&addr)["hide_pending_dirs"],
        1,
        "a was not pending"
    );
    // The hide arrives while a's listing is held.
    fs::write(
        dir.join("IMG_0001.JPG.albumen-tombstone"),
        br#"{"hidden":true,"reason":"hide"}"#,
    )
    .unwrap();
    let next = listed(&addr);
    println!("M7 A8 hide during pending listing: {next:?}");
    assert!(
        !next.contains(&"a/IMG_0001.JPG".to_string()),
        "the hide showed while a was pending: {next:?}"
    );
    for p in ["a/IMG_0002.JPG", "a/IMG_0003.JPG"] {
        assert!(next.contains(&p.to_string()), "{p} blinked out: {next:?}");
    }
    // The stale listing lands; the hide still applies after it.
    fs::remove_file(&gate).unwrap();
    let t = Instant::now();
    loop {
        let now = listed(&addr);
        assert!(
            !now.contains(&"a/IMG_0001.JPG".to_string()),
            "the hide showed after the stale listing: {now:?}"
        );
        if found_page(&addr)["hide_pending_dirs"] == 0
            && now.contains(&"a/IMG_0004.JPG".to_string())
        {
            break;
        }
        assert!(t.elapsed() < Duration::from_secs(15), "a never settled");
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(!listed(&addr).contains(&"a/IMG_0001.JPG".to_string()));
}
/// XO FRAGO 08:40Z D2 (A8): like the test above, but the hide is an
/// existing show tombstone rewritten in place while its folder is pending.
#[test]
#[cfg_attr(
    not(any(debug_assertions, feature = "test-hooks")),
    ignore = "needs a debug build or --features test-hooks"
)]
fn a_show_rewritten_in_place_to_hidden_during_a_pending_listing_applies_on_the_next_request() {
    let library = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let index = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let old = SystemTime::now() - Duration::from_secs(3600);
    let dir = library.path().join("a");
    fs::create_dir_all(&dir).unwrap();
    for n in 1..=3 {
        let p = dir.join(format!("IMG_000{n}.JPG"));
        fs::write(&p, format!("synthetic-m7-prefilter-{n}")).unwrap();
        set_mtime(&p, old);
    }
    // a/2: a show tombstone, later rewritten in place to hidden.
    fs::write(
        dir.join("IMG_0002.JPG.albumen-tombstone"),
        br#"{"hidden":false,"reason":"unhide"}"#,
    )
    .unwrap();
    std::thread::sleep(Duration::from_millis(2100));
    let (_gui, addr, _) = start_env(
        library.path(),
        work.path(),
        index.path(),
        home.path(),
        &[("ALBUMEN_TEST_RELIST_GATE", "a")],
    );
    ready_found(&addr);
    let all = ["a/IMG_0001.JPG", "a/IMG_0002.JPG", "a/IMG_0003.JPG"];
    assert_eq!(listed(&addr), all);
    settled(&addr);
    std::thread::sleep(Duration::from_millis(2100));
    assert_eq!(listed(&addr), all);
    settled(&addr);
    // A sync adds a photo: the next request hands a to a worker, held at
    // the gate (its listing has not seen the hide below).
    let gate = library.path().join(".albumen-test-gate");
    fs::write(&gate, b"").unwrap();
    fs::write(dir.join("IMG_0004.JPG"), b"synthetic-m7-prefilter-4").unwrap();
    std::thread::sleep(Duration::from_millis(2100));
    let _ = listed(&addr);
    assert_eq!(
        found_page(&addr)["hide_pending_dirs"],
        1,
        "a was not pending"
    );
    // The hide arrives while a's listing is held.
    // XO FRAGO 08:40Z D2: the show tombstone of a/2 is rewritten in
    // place (same inode, no rename), so the folder's stamp does not move.
    let before = fs::metadata(&dir).unwrap().modified().unwrap();
    {
        use std::io::Write;
        let mut t = fs::OpenOptions::new()
            .write(true)
            .truncate(true)
            .open(dir.join("IMG_0002.JPG.albumen-tombstone"))
            .unwrap();
        t.write_all(br#"{"hidden":true,"reason":"hide"}"#).unwrap();
    }
    println!(
        "M7 A8 in-place: folder stamp moved = {}",
        fs::metadata(&dir).unwrap().modified().unwrap() != before
    );
    let next = listed(&addr);
    println!("M7 A8 in-place hide during pending listing: {next:?}");
    assert!(
        !next.contains(&"a/IMG_0002.JPG".to_string()),
        "the hide showed while a was pending: {next:?}"
    );
    for p in ["a/IMG_0001.JPG", "a/IMG_0003.JPG"] {
        assert!(next.contains(&p.to_string()), "{p} blinked out: {next:?}");
    }
    // The stale listing lands; the hide still applies after it.
    fs::remove_file(&gate).unwrap();
    let t = Instant::now();
    loop {
        let now = listed(&addr);
        assert!(
            !now.contains(&"a/IMG_0002.JPG".to_string()),
            "the hide showed after the stale listing: {now:?}"
        );
        if found_page(&addr)["hide_pending_dirs"] == 0
            && now.contains(&"a/IMG_0004.JPG".to_string())
        {
            break;
        }
        assert!(t.elapsed() < Duration::from_secs(15), "a never settled");
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(!listed(&addr).contains(&"a/IMG_0002.JPG".to_string()));
}
/// XO FRAGO 11:51Z (2): keep_shown's listing of a moved pending folder is
/// taken before FRESH (request prestamp). A show tombstone rewritten in
/// place to hidden while a request sits between that listing and the lock
/// (ALBUMEN_TEST_PREKEEP_DELAY_MS) is never carried as a show past it: the
/// next request withholds it (its stamp moved: listed again, fail closed),
/// the other photos never blink, and the pre-taken listing was used.
#[test]
#[cfg_attr(
    not(any(debug_assertions, feature = "test-hooks")),
    ignore = "needs a debug build or --features test-hooks"
)]
fn a_show_rewritten_during_the_prekeep_gap_is_withheld_next_request() {
    let library = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let index = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let old = SystemTime::now() - Duration::from_secs(3600);
    let dir = library.path().join("a");
    fs::create_dir_all(&dir).unwrap();
    for n in 1..=3 {
        let p = dir.join(format!("IMG_000{n}.JPG"));
        fs::write(&p, format!("synthetic-m7-prekeep-{n}")).unwrap();
        set_mtime(&p, old);
    }
    fs::write(
        dir.join("IMG_0002.JPG.albumen-tombstone"),
        br#"{"hidden":false,"reason":"unhide"}"#,
    )
    .unwrap();
    std::thread::sleep(Duration::from_millis(2100));
    let (_gui, addr, _) = start_env(
        library.path(),
        work.path(),
        index.path(),
        home.path(),
        &[
            ("ALBUMEN_TEST_RELIST_GATE", "a"),
            ("ALBUMEN_TEST_PREKEEP_DELAY_MS", "600"),
        ],
    );
    ready_found(&addr);
    let all = ["a/IMG_0001.JPG", "a/IMG_0002.JPG", "a/IMG_0003.JPG"];
    assert_eq!(listed(&addr), all);
    settled(&addr);
    std::thread::sleep(Duration::from_millis(2100));
    assert_eq!(listed(&addr), all);
    settled(&addr);
    let gate = library.path().join(".albumen-test-gate");
    fs::write(&gate, b"").unwrap();
    fs::write(dir.join("IMG_0004.JPG"), b"synthetic-m7-prekeep-4").unwrap();
    std::thread::sleep(Duration::from_millis(2100));
    let _ = listed(&addr);
    assert_eq!(
        found_page(&addr)["hide_pending_dirs"],
        1,
        "a was not pending"
    );
    // A request is between its pre-lock listing and the lock when a/2's
    // show tombstone is rewritten in place to hidden.
    let a2 = addr.clone();
    let inflight = std::thread::spawn(move || listed(&a2));
    std::thread::sleep(Duration::from_millis(250));
    {
        use std::io::Write;
        let mut t = fs::OpenOptions::new()
            .write(true)
            .truncate(true)
            .open(dir.join("IMG_0002.JPG.albumen-tombstone"))
            .unwrap();
        t.write_all(br#"{"hidden":true,"reason":"hide"}"#).unwrap();
    }
    let during = inflight.join().unwrap();
    for p in ["a/IMG_0001.JPG", "a/IMG_0003.JPG"] {
        assert!(
            during.contains(&p.to_string()),
            "{p} blinked out: {during:?}"
        );
    }
    let next = listed(&addr);
    let f = found_page(&addr);
    println!(
        "M7 PREKEEP race: during={during:?} next={next:?} used={} missed={} req_stale={}",
        f["hide_prekeep_used"], f["hide_prekeep_missed"], f["hide_prestamp_req_stale"]
    );
    assert!(
        !next.contains(&"a/IMG_0002.JPG".to_string()),
        "the rewritten show was carried past the gap: {next:?}"
    );
    for p in ["a/IMG_0001.JPG", "a/IMG_0003.JPG"] {
        assert!(next.contains(&p.to_string()), "{p} blinked out: {next:?}");
    }
    assert!(
        f["hide_prekeep_used"].as_u64().unwrap_or(0) >= 1,
        "the pre-lock listing was never used: {f}"
    );
    fs::remove_file(&gate).unwrap();
    let t = Instant::now();
    loop {
        let now = listed(&addr);
        assert!(!now.contains(&"a/IMG_0002.JPG".to_string()), "{now:?}");
        if found_page(&addr)["hide_pending_dirs"] == 0
            && now.contains(&"a/IMG_0004.JPG".to_string())
        {
            break;
        }
        assert!(t.elapsed() < Duration::from_secs(15), "a never settled");
        std::thread::sleep(Duration::from_millis(100));
    }
}
/// XO 12:47Z: a re-walk that replaces the hide state while a request waits
/// for blinking folders with the lock released: the request re-checks the
/// generation when it takes the lock again and fails closed (withholds
/// every photo of its view) instead of judging against the new state.
#[test]
fn a_generation_change_during_the_unlocked_blink_wait_fails_closed() {
    let library = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let index = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let old = SystemTime::now() - Duration::from_secs(3600);
    let dir = library.path().join("a");
    fs::create_dir_all(&dir).unwrap();
    for n in 1..=3 {
        let p = dir.join(format!("IMG_000{n}.JPG"));
        fs::write(&p, format!("synthetic-m7-retake-{n}")).unwrap();
        set_mtime(&p, old);
    }
    fs::write(
        dir.join("IMG_0002.JPG.albumen-tombstone"),
        br#"{"hidden":false,"reason":"unhide"}"#,
    )
    .unwrap();
    std::thread::sleep(Duration::from_millis(2100));
    let (_gui, addr, _) = start_env(
        library.path(),
        work.path(),
        index.path(),
        home.path(),
        &[("ALBUMEN_TEST_RELIST_GATE", "a")],
    );
    ready_found(&addr);
    let all = ["a/IMG_0001.JPG", "a/IMG_0002.JPG", "a/IMG_0003.JPG"];
    assert_eq!(listed(&addr), all);
    settled(&addr);
    std::thread::sleep(Duration::from_millis(2100));
    assert_eq!(listed(&addr), all);
    settled(&addr);
    let before = found_page(&addr)["hide_req_retake_stale"]
        .as_u64()
        .unwrap_or(0);
    // Folder a changes; its re-list is held at the gate, so the request
    // waits the blink budget for it with FRESH released, and the hook
    // replaces the generation inside that window.
    let gate = library.path().join(".albumen-test-gate");
    fs::write(&gate, b"").unwrap();
    fs::write(dir.join("IMG_0004.JPG"), b"synthetic-m7-retake-4").unwrap();
    // a/2's show is rewritten (still a show): its stamp moved, so it can't
    // be kept from the old verdict and would blink: the request waits.
    fs::write(
        dir.join("IMG_0002.JPG.albumen-tombstone"),
        br#"{"hidden":false,"reason":"unhide again"}"#,
    )
    .unwrap();
    let bump = library.path().join(".albumen-test-bump-gen");
    fs::write(&bump, b"").unwrap();
    let during = listed(&addr);
    let f = found_page(&addr);
    println!(
        "M7 RETAKE race: during={during:?} retake_stale={} bump_left={}",
        f["hide_req_retake_stale"],
        bump.exists()
    );
    assert!(!bump.exists(), "the request never waited unlocked");
    assert!(
        f["hide_req_retake_stale"].as_u64().unwrap_or(0) > before,
        "the generation change was not counted: {f}"
    );
    // Fail closed without a blank grid: the answer is the last good grid
    // (a/2's rewritten show is not judged against the new state).
    assert_eq!(
        during, all,
        "a request judged against another generation's state (or blanked)"
    );
    let again = listed(&addr);
    assert!(!again.is_empty(), "the grid went blank after the retake");
    fs::remove_file(&gate).unwrap();
    let t = Instant::now();
    loop {
        let now = listed(&addr);
        if now.contains(&"a/IMG_0004.JPG".to_string())
            && found_page(&addr)["hide_pending_dirs"] == 0
        {
            // Windows 8fed753 failed here (a/2 missing, 3 of 4) with no
            // state printed: the found page goes with the view.
            assert_eq!(now.len(), 4, "{now:?} {}", found_page(&addr));
            break;
        }
        assert!(
            t.elapsed() < Duration::from_secs(1),
            "no fresh view within 1 s: {now:?} {}",
            found_page(&addr)
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}
/// XO 03:36Z (5): a re-list worker that panics is caught and logged; its
/// folder's photos are hidden meanwhile (fail closed) and the folder is
/// listed again, so it never stays pending.
#[test]
#[cfg_attr(
    not(any(debug_assertions, feature = "test-hooks")),
    ignore = "needs a debug build or --features test-hooks"
)]
fn a_relist_worker_that_panics_is_retried() {
    let library = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let index = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    for d in ["a", "b"] {
        fs::create_dir_all(library.path().join(d)).unwrap();
        fs::write(library.path().join(format!("{d}/IMG_0001.JPG")), d).unwrap();
    }
    let (_gui, addr, _) = start_env(
        library.path(),
        work.path(),
        index.path(),
        home.path(),
        &[("ALBUMEN_TEST_RELIST_PANIC", "a")],
    );
    ready_found(&addr);
    let began = Instant::now();
    loop {
        let now = listed(&addr);
        assert!(now.contains(&"b/IMG_0001.JPG".to_string()));
        if now.contains(&"a/IMG_0001.JPG".to_string()) {
            break;
        }
        assert!(began.elapsed() < Duration::from_secs(10), "a stayed hidden");
        std::thread::sleep(Duration::from_millis(50));
    }
    let f = settled(&addr);
    println!(
        "M7 WORKER_PANIC panics={} back_after_ms={}",
        f["hide_worker_panics"],
        began.elapsed().as_millis()
    );
    assert_eq!(f["hide_worker_panics"], 1, "{f}");
}
/// XO 02:30Z (b): the change key is the platform's own (ctime on Unix,
/// ChangeTime via GetFileInformationByHandleEx on Windows), it was taken,
/// and no key failed (no silent fallback). The portable key only when a
/// test forces it.
#[test]
fn the_change_key_is_the_platform_key_with_no_fallback() {
    let library = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let index = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    fs::create_dir(library.path().join("sub")).unwrap();
    for name in ["sub/IMG_0001.JPG", "sub/IMG_0002.JPG"] {
        fs::write(
            library.path().join(name),
            format!("synthetic-m7-key-{name}"),
        )
        .unwrap();
    }
    fs::write(
        library.path().join("sub/IMG_0002.JPG.albumen-tombstone"),
        br#"{"hidden":false,"reason":"hide"}"#,
    )
    .unwrap();
    let (_gui, addr) = start(library.path(), work.path(), index.path(), home.path());
    ready_found(&addr);
    listed(&addr);
    let f = found_page(&addr);
    println!(
        "M7 change key: key={} changetime_keys={} key_failures={} same_tick_ms={} fs={}",
        f["hide_key"].as_str().unwrap_or("?"),
        f["hide_changetime_keys"],
        f["hide_key_failures"],
        f["hide_same_tick_ms"],
        f["hide_fs"].as_str().unwrap_or("?")
    );
    let forced = std::env::var("ALBUMEN_TEST_HIDE_KEY").is_ok_and(|v| v == "portable");
    let want = if forced {
        "portable"
    } else if cfg!(windows) {
        "changetime"
    } else if cfg!(unix) {
        "ctime"
    } else {
        "portable"
    };
    assert_eq!(f["hide_key"], want, "{f}");
    assert_eq!(f["hide_key_failures"], 0, "a change key failed: {f}");
    if cfg!(windows) && !forced {
        assert!(
            f["hide_changetime_keys"].as_u64().unwrap() > 0,
            "the ChangeTime path was never used: {f}"
        );
    } else {
        assert_eq!(f["hide_changetime_keys"], 0, "{f}");
    }
}
/// XO 02:30Z (a): the 50 ms same-tick window only on a filesystem known to
/// keep a fine ctime; a forced unknown or network type (statfs f_type hook)
/// falls back to 2 s, and a tombstone written 0.5 s ago is then read again
/// on every poll until it is 2 s old.
///
/// Needs the ALBUMEN_TEST_FS_MAGIC hook: a debug build, or a release build
/// with `--features test-hooks` (as CI runs it); plain release ignores it.
#[test]
#[cfg_attr(
    not(any(debug_assertions, feature = "test-hooks")),
    ignore = "needs a debug build or --features test-hooks"
)]
fn an_unknown_or_network_filesystem_falls_back_to_the_2s_window() {
    let library = tempfile::tempdir().unwrap();
    fs::write(library.path().join("IMG_0001.JPG"), b"synthetic-m7-fs-1").unwrap();
    fs::write(library.path().join("IMG_0002.JPG"), b"synthetic-m7-fs-2").unwrap();
    let tomb = library.path().join("IMG_0002.JPG.albumen-tombstone");
    fs::write(&tomb, br#"{"hidden":false,"reason":"hide"}"#).unwrap();
    // Default: the real filesystem's window.
    {
        let (work, index, home) = (
            tempfile::tempdir().unwrap(),
            tempfile::tempdir().unwrap(),
            tempfile::tempdir().unwrap(),
        );
        let (_gui, addr) = start(library.path(), work.path(), index.path(), home.path());
        ready_found(&addr);
        listed(&addr);
        let f = found_page(&addr);
        println!(
            "M7 fs window default: fs={} same_tick_ms={}",
            f["hide_fs"], f["hide_same_tick_ms"]
        );
        let fine = ["xfs", "btrfs", "tmpfs", "f2fs", "zfs", "apfs"];
        let want = if fine.contains(&f["hide_fs"].as_str().unwrap_or_default()) {
            50
        } else {
            2000
        };
        assert_eq!(f["hide_same_tick_ms"], want, "{f}");
    }
    for (magic, name) in [
        ("0x6969", "nfs"),
        // ext2/3/4 share 0xEF53 and may store whole seconds: coarse.
        ("0xef53", "ext2/3/4"),
        ("0x65735546", "fuse"),
        ("0x4d44", "msdos"),
        ("0x2011bab0", "exfat"),
        ("0x482b", "hfsplus"),
        ("0x1234", "unknown 0x1234"),
    ] {
        let (work, index, home) = (
            tempfile::tempdir().unwrap(),
            tempfile::tempdir().unwrap(),
            tempfile::tempdir().unwrap(),
        );
        let (_gui, addr, _) = start_env(
            library.path(),
            work.path(),
            index.path(),
            home.path(),
            &[("ALBUMEN_TEST_FS_MAGIC", magic)],
        );
        ready_found(&addr);
        set_mtime(&tomb, SystemTime::now() - Duration::from_millis(500));
        listed(&addr);
        let f = found_page(&addr);
        assert_eq!(f["hide_same_tick_ms"], 2000, "{magic}: {f}");
        assert_eq!(f["hide_fs"], name, "{f}");
        if magic != "0x6969" {
            continue;
        }
        // Behaviour, not only the number: within 2 s of its mtime the
        // tombstone is untrusted and read again on each request.
        let reads = |addr: &str| found_page(addr)["hide_tombstone_reads"].as_u64().unwrap();
        let a = reads(&addr);
        listed(&addr);
        let b = reads(&addr);
        println!("M7 fs window nfs: reads within 2 s {a} -> {b}");
        assert!(
            b > a,
            "a 0.5 s old tombstone was trusted under the 2 s fallback"
        );
    }
}
/// XO 03:09Z (1): on ext a whole-second ctime keeps the 2 s window. The
/// ALBUMEN_TEST_COARSE_CTIME hook drops the ctime's ns (as ext2/3 or a
/// 128-byte-inode ext4 would) and ALBUMEN_TEST_FS_MAGIC forces ext, so this
/// runs on any Unix filesystem. A non-hiding tombstone changed just now is
/// read again on every request until 2 s have passed, then no more; with
/// its ns ctime kept (the control) it is trusted after the 50 ms window.
#[cfg(unix)]
#[test]
#[cfg_attr(
    not(any(debug_assertions, feature = "test-hooks")),
    ignore = "needs a debug build or --features test-hooks"
)]
fn a_whole_second_ctime_on_ext_keeps_the_2s_window() {
    if std::env::var("ALBUMEN_TEST_HIDE_KEY").is_ok_and(|v| v == "portable") {
        println!("M7 coarse ctime: skipped, the portable key has no ctime");
        return;
    }
    for coarse in [true, false] {
        let library = tempfile::tempdir().unwrap();
        let (work, index, home) = (
            tempfile::tempdir().unwrap(),
            tempfile::tempdir().unwrap(),
            tempfile::tempdir().unwrap(),
        );
        fs::write(library.path().join("IMG_0001.JPG"), b"synthetic-m7-cc-1").unwrap();
        fs::write(library.path().join("IMG_0002.JPG"), b"synthetic-m7-cc-2").unwrap();
        let tomb = library.path().join("IMG_0002.JPG.albumen-tombstone");
        fs::write(&tomb, br#"{"hidden":false,"reason":"hide"}"#).unwrap();
        let mut env = vec![("ALBUMEN_TEST_FS_MAGIC", "0xef53")];
        if coarse {
            env.push(("ALBUMEN_TEST_COARSE_CTIME", "1"));
        }
        let (_gui, addr, _) =
            start_env(library.path(), work.path(), index.path(), home.path(), &env);
        ready_found(&addr);
        assert_eq!(found_page(&addr)["hide_fs"], "ext2/3/4");
        // ctime = now (a whole second under the hook), mtime 0.5 s ago.
        set_mtime(&tomb, SystemTime::now() - Duration::from_millis(500));
        let t0 = std::time::Instant::now();
        listed(&addr);
        std::thread::sleep(Duration::from_millis(100));
        // Re-stamped now, past the 50 ms window from its ctime.
        listed(&addr);
        let reads = |addr: &str| found_page(addr)["hide_recheck_reads"].as_u64().unwrap();
        let a = reads(&addr);
        listed(&addr);
        listed(&addr);
        let b = reads(&addr);
        assert!(
            t0.elapsed() < Duration::from_millis(900),
            "too slow to test"
        );
        println!("M7 coarse ctime={coarse}: reads after +0.1 s over 2 requests {a} -> {b}");
        if !coarse {
            assert_eq!(b, a, "an ns ctime 0.1 s old was not trusted (50 ms window)");
            continue;
        }
        assert!(
            b >= a + 2,
            "a whole-second ctime was trusted within 2 s: {a} -> {b}"
        );
        std::thread::sleep(Duration::from_millis(2100).saturating_sub(t0.elapsed()));
        listed(&addr);
        let c = reads(&addr);
        listed(&addr);
        listed(&addr);
        let d = reads(&addr);
        println!("M7 coarse ctime: reads after 2.1 s over 2 requests {c} -> {d}");
        assert_eq!(d, c, "still untrusted after the 2 s window");
    }
}
/// XO 02:30Z (c): `/api/found` re-reads only changed tombstones, but stamps
/// every watched one each poll, so a tombstone corrupted in place (same
/// size, mtime set back) is in the note on the very next poll.
#[test]
fn a_corrupted_tombstone_is_in_the_note_within_one_poll() {
    corrupted_tombstone_note_case(0, false);
}
/// FRAGO 08:55Z (B): the same with 70 more show tombstones in the folder,
/// (once past the removed LIST_MIN listing threshold; since XO 09:46Z each
/// tombstone gets its own handle stamp, and the test proves no listing
/// stamp is used). The in-place corruption must still be in the note on the next poll.
#[test]
fn a_corrupted_tombstone_among_70_shows_is_in_the_note_within_one_poll() {
    corrupted_tombstone_note_case(70, false);
}
/// An unreadable tombstone (the worker_error hook) is read once, then kept
/// by its own stamp: no request re-opens it while it is unchanged (the
/// Windows worker_error keep cost), its photo stays hidden (fail closed),
/// and a rewrite moves the stamp, so the next request reads it again.
#[test]
fn an_unreadable_tombstone_is_not_reread_while_its_stamp_is_unchanged() {
    let library = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let index = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    for name in ["IMG_0001.JPG", "IMG_0002.JPG"] {
        fs::write(
            library.path().join(name),
            format!("synthetic-m7-err-{name}"),
        )
        .unwrap();
    }
    let tomb = library.path().join("IMG_0002.JPG.albumen-tombstone");
    fs::write(&tomb, br#"{"hidden":false,"reason":"hide"}"#).unwrap();
    let old = SystemTime::now() - Duration::from_secs(3600);
    set_mtime(&tomb, old);
    set_mtime(library.path(), old);
    let (_gui, addr, _) = start_env(
        library.path(),
        work.path(),
        index.path(),
        home.path(),
        &[("ALBUMEN_TEST_TOMB_ERROR", "IMG_0002.JPG.albumen-tombstone")],
    );
    ready_found(&addr);
    std::thread::sleep(Duration::from_millis(2100));
    let reads = || found_page(&addr)["hide_recheck_reads"].as_u64().unwrap();
    assert_eq!(
        listed(&addr),
        ["IMG_0001.JPG"],
        "an unreadable tombstone's photo showed"
    );
    let r0 = reads();
    for _ in 0..10 {
        assert_eq!(
            listed(&addr),
            ["IMG_0001.JPG"],
            "an unreadable tombstone's photo showed"
        );
    }
    let r1 = reads();
    println!("M7 UNREADABLE_REREADS requests=10 reads={}", r1 - r0);
    assert_eq!(
        r1,
        r0,
        "an unchanged unreadable tombstone was read again {} times in 10 requests",
        r1 - r0
    );
    // A rewrite (new stamp) is read on the next request, still hidden.
    fs::write(&tomb, br#"{"hidden":false,"reason":"hide2"}"#).unwrap();
    assert_eq!(listed(&addr), ["IMG_0001.JPG"]);
    assert!(
        reads() > r1,
        "a rewritten unreadable tombstone was not read again"
    );
}
/// Product Lead 0926Z gate (A8: walk-thread pre-filter test) / XO 09:42Z
/// (1). After a re-walk the walk thread filters the new view itself
/// (publish_library, D2 08:09Z) and caches it, keyed by the hide version,
/// for the first request. The walk's listing comes from the index, which
/// already leaves out photos hidden before it, so the case that matters is
/// a hide landing after the listing: the walk is parked there
/// (ALBUMEN_TEST_WALK_GATE), the hide is written, the walk is released,
/// and only /api/hide-status (which never filters) is polled until the new
/// generation is published, so the walk thread filters first and the next
/// request is served its cached view at the same version. The hidden photo
/// must be absent from that request on. Mutation-checked: caching the
/// unfiltered view on the walk thread fails this test.
#[cfg(any(debug_assertions, feature = "test-hooks"))]
#[test]
fn a_hide_landing_during_a_rewalk_is_absent_from_the_walk_thread_view() {
    let gates = tempfile::tempdir().unwrap();
    let gate = gates.path().join("walk.gate");
    let parked = gate.with_extension("parked");
    let gate_s = gate.to_str().unwrap().to_string();
    let (l, all) = open_small(2, &[], &[("ALBUMEN_TEST_WALK_GATE", gate_s.as_str())]);
    let mut want: BTreeSet<String> = all.iter().cloned().collect();
    let set = || listed(&l.addr).into_iter().collect::<BTreeSet<String>>();
    assert_eq!(set(), want);
    let gen = || {
        let (_, st) = get(&l.addr, "/api/hide-status");
        serde_json::from_str::<serde_json::Value>(&st).unwrap()["generation"]
            .as_u64()
            .unwrap_or(0)
    };
    let g0 = gen();
    fs::write(&gate, b"").unwrap();
    let new = "d01/SYNC_0000.JPG";
    fs::write(l.path().join(new), "synthetic-m7-pre-SYNC_0000").unwrap();
    want.insert(new.to_string());
    std::thread::sleep(Duration::from_millis(2100));
    // One /api/library request notices the folder and starts the re-walk.
    let _ = listed(&l.addr);
    let began = Instant::now();
    while !parked.exists() {
        assert!(
            began.elapsed() < Duration::from_secs(20),
            "the re-walk never reached the gate: {}",
            found_page(&l.addr)
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    // The hide lands after the walk's listing, before its pre-filter.
    let hidden = "d00/IMG_0003.JPG";
    fs::write(
        l.path().join(format!("{hidden}.albumen-tombstone")),
        br#"{"hidden":true,"reason":"hide"}"#,
    )
    .unwrap();
    want.remove(hidden);
    fs::remove_file(&gate).unwrap();
    while gen() <= g0 {
        assert!(
            began.elapsed() < Duration::from_secs(20),
            "no re-walk published"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    // Product Lead 0951Z D1: gated, not timed. Wait until the walk
    // thread's pre-filter for this generation has finished, then prove each
    // request was served that cached view (hide_view_same rises), so a late
    // pre-filter can't let a request build its own view (a false pass).
    let g1 = gen();
    let num = |k: &str| found_page(&l.addr)[k].as_u64().unwrap();
    while num("hide_walk_prefiltered") < g1 {
        assert!(
            began.elapsed() < Duration::from_secs(20),
            "the walk thread never finished its pre-filter"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    let v0 = found_page(&l.addr)["hide_version"].clone();
    let same0 = num("hide_view_same");
    for i in 0..3 {
        let before = num("hide_view_same");
        assert_eq!(
            set(),
            want,
            "a hide that landed during the re-walk showed in the walk thread's view"
        );
        assert!(
            num("hide_view_same") > before,
            "request {i} was not served the walk thread's cached view"
        );
    }
    println!(
        "M7 WALK_PREFILTER generation={} prefiltered={} hide_version_before={v0} \
         hide_version_after={} served_cached={}",
        gen(),
        num("hide_walk_prefiltered"),
        found_page(&l.addr)["hide_version"],
        num("hide_view_same") - same0
    );
}
/// Product Lead 0912Z D2 (A8 for an open writer): in a listed folder (70
/// more tombstones, so 72: the masked listing on Windows), a valid SHOW
/// tombstone is rewritten in place to a valid HIDDEN one through a handle
/// that stays open across the next request. The photo must be gone from
/// /api/library on that request and stay gone, with the handle still open
/// and after it closes. Caught by the tombstone's own stamp, not a note.
#[test]
fn a_show_tombstone_rewritten_to_hidden_held_open_hides_on_the_next_request() {
    use std::io::{Seek, Write};
    let library = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let index = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    for name in ["IMG_0001.JPG", "IMG_0002.JPG"] {
        fs::write(library.path().join(name), format!("synthetic-m7-d2-{name}")).unwrap();
    }
    let show = br#"{"hidden":false,"reason":"hide"}"#;
    // Same length, valid JSON: an in-place rewrite, no truncate.
    let hide = br#"{"hidden":true, "reason":"hide"}"#;
    assert_eq!(show.len(), hide.len());
    let tomb = library.path().join("IMG_0002.JPG.albumen-tombstone");
    fs::write(&tomb, show).unwrap();
    let old = SystemTime::now() - Duration::from_secs(3600);
    for i in 0..70 {
        let photo = library.path().join(format!("IMG_X{i:04}.JPG"));
        fs::write(&photo, format!("synthetic-m7-d2-x{i}")).unwrap();
        let t = library
            .path()
            .join(format!("IMG_X{i:04}.JPG.albumen-tombstone"));
        fs::write(&t, show).unwrap();
        set_mtime(&t, old);
    }
    set_mtime(&tomb, old);
    set_mtime(library.path(), old);
    let (_gui, addr) = start(library.path(), work.path(), index.path(), home.path());
    ready_found(&addr);
    // Past the coarsest same-tick window; the show is trusted and shown.
    std::thread::sleep(Duration::from_millis(2100));
    for _ in 0..2 {
        assert!(
            listed(&addr).iter().any(|p| p == "IMG_0002.JPG"),
            "not shown before"
        );
    }
    let mut h = fs::OpenOptions::new().write(true).open(&tomb).unwrap();
    h.seek(std::io::SeekFrom::Start(0)).unwrap();
    h.write_all(hide).unwrap();
    h.flush().unwrap();
    // The next request, the handle still open.
    let next = listed(&addr);
    assert!(
        !next.iter().any(|p| p == "IMG_0002.JPG"),
        "A8: a show rewritten to hidden (writer open) was served on the next request"
    );
    assert_eq!(
        get(&addr, "/img?p=IMG_0002.JPG").0,
        404,
        "A8: /img served it"
    );
    for k in 0..5 {
        std::thread::sleep(Duration::from_millis(200));
        assert!(
            !listed(&addr).iter().any(|p| p == "IMG_0002.JPG"),
            "A8: shown again {k} polls later (writer open)"
        );
    }
    drop(h);
    for k in 0..3 {
        std::thread::sleep(Duration::from_millis(200));
        assert!(
            !listed(&addr).iter().any(|p| p == "IMG_0002.JPG"),
            "A8: shown again {k} polls after the writer closed"
        );
    }
    assert!(listed(&addr).iter().any(|p| p == "IMG_0001.JPG"));
    byname_covered(&addr, "A8_OPEN");
}
/// PL post-sync ruling (1): the notice thread pre-reads a tombstone the OS
/// named; a request uses that verdict only if its own live stamp matches.
/// Pre-read a show, pause the thread, rewrite to hidden: the next request
/// must re-read (mismatch) and hide. ALBUMEN_TEST_MUTATE=gui-trust-preread
/// (stamp not compared) serves the stale show and must fail.
#[test]
fn a_preread_verdict_with_a_moved_stamp_is_reread() {
    let library = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let index = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    for name in ["IMG_0001.JPG", "IMG_0002.JPG"] {
        fs::write(
            library.path().join(name),
            format!("synthetic-m7-pre-{name}"),
        )
        .unwrap();
    }
    let old = SystemTime::now() - Duration::from_secs(3600);
    set_mtime(library.path(), old);
    let (_gui, addr) = start(library.path(), work.path(), index.path(), home.path());
    ready_found(&addr);
    // Requests make the watcher follow the root.
    for _ in 0..2 {
        assert!(listed(&addr).iter().any(|p| p == "IMG_0002.JPG"));
    }
    let tomb = library.path().join("IMG_0002.JPG.albumen-tombstone");
    fs::write(&tomb, br#"{"hidden":false,"reason":"hide"}"#).unwrap();
    let t0 = std::time::Instant::now();
    loop {
        let f = found_page(&addr);
        if f["hide_preread"]["held"].as_u64().unwrap_or(0) >= 1 {
            break;
        }
        assert!(
            t0.elapsed() < Duration::from_secs(10),
            "the notice thread never pre-read the tombstone: {} {}",
            f["hide_preread"],
            f["hide_found_notify"]
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    fs::write(library.path().join(".albumen-test-notice-pause"), b"").unwrap();
    // A different stamp (size and time) on the rewrite.
    std::thread::sleep(Duration::from_millis(30));
    fs::write(&tomb, br#"{"hidden":true,"reason":"hide","n":1}"#).unwrap();
    let next = listed(&addr);
    let f = found_page(&addr);
    println!("M7 PREREAD {}", f["hide_preread"]);
    assert!(
        !next.iter().any(|p| p == "IMG_0002.JPG"),
        "a pre-read show was used after its tombstone was rewritten to hidden"
    );
    assert!(
        f["hide_preread"]["mismatch"].as_u64().unwrap_or(0) >= 1,
        "the request never compared the pre-read stamp: {}",
        f["hide_preread"]
    );
    assert!(next.iter().any(|p| p == "IMG_0001.JPG"));
}

/// Change (1) (XO 09:21): tombstones are stat'ed and read outside the
/// hide lock; under it a read is used only if the state still has the
/// stamp it was picked against. A request holds a stale off-lock read
/// (hidden) while another pass applies the newer verdict (shown); the held
/// request must read again and show it (no blink from an old read). ALBUMEN_TEST_MUTATE=gui-apply-stale-
/// offlock (no compare) must fail exactly this test.
#[test]
fn a_stale_offlock_read_is_not_applied_over_a_newer_verdict() {
    let library = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let index = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let dir = library.path().join("a");
    fs::create_dir(&dir).unwrap();
    for name in ["IMG_0001.JPG", "IMG_0002.JPG"] {
        fs::write(dir.join(name), format!("synthetic-m7-offlock-{name}")).unwrap();
    }
    // Same size in all three writes: an in-place rewrite moves neither the
    // folder's stamp nor its listing (the unchanged-folder path).
    let hidden = br#"{"hidden":true ,"reason":"hide"}"#;
    let shown = br#"{"hidden":false,"reason":"hide"}"#;
    assert_eq!(hidden.len(), shown.len());
    let tomb = dir.join("IMG_0002.JPG.albumen-tombstone");
    fs::write(&tomb, shown).unwrap();
    let old = SystemTime::now() - Duration::from_secs(3600);
    set_mtime(&dir, old);
    set_mtime(library.path(), old);
    let (_gui, addr) = start(library.path(), work.path(), index.path(), home.path());
    ready_found(&addr);
    std::thread::sleep(Duration::from_millis(2100));
    let has = |l: &[String], p: &str| l.iter().any(|x| x == p);
    for _ in 0..2 {
        let l = listed(&addr);
        assert!(has(&l, "a/IMG_0002.JPG"), "shown photo missing: {l:?}");
        assert!(has(&l, "a/IMG_0001.JPG"), "{l:?}");
    }
    // The notice thread's pre-reads stay out of it.
    fs::write(library.path().join(".albumen-test-notice-pause"), b"").unwrap();
    fs::write(library.path().join(".albumen-test-offlock-hold"), b"").unwrap();
    // Hide in place: request A reads the hide off the lock and is held.
    fs::write(&tomb, hidden).unwrap();
    std::thread::sleep(Duration::from_millis(100));
    let a_addr = addr.clone();
    let a = std::thread::spawn(move || listed(&a_addr));
    let t0 = std::time::Instant::now();
    while found_page(&addr)["hide_offlock"]["held"]
        .as_u64()
        .unwrap_or(0)
        < 1
    {
        assert!(
            t0.elapsed() < Duration::from_secs(10),
            "no request was held with an off-lock read: {}",
            found_page(&addr)["hide_offlock"]
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    // Unhide again in place while A holds its hide; B applies the show.
    fs::write(&tomb, shown).unwrap();
    std::thread::sleep(Duration::from_millis(100));
    let b = listed(&addr);
    assert!(
        has(&b, "a/IMG_0002.JPG"),
        "the re-shown photo was missing on the next request: {b:?}"
    );
    fs::remove_file(library.path().join(".albumen-test-offlock-hold")).unwrap();
    let a = a.join().unwrap();
    let f = found_page(&addr);
    println!(
        "M7 OFFLOCK {} hide_lock_hold={}",
        f["hide_offlock"], f["hide_lock_hold"]
    );
    assert!(
        has(&a, "a/IMG_0002.JPG"),
        "a stale off-lock read was applied over a newer verdict: {a:?}"
    );
    assert!(
        f["hide_offlock"]["redo"].as_u64().unwrap_or(0) >= 1,
        "the held request never compared its off-lock read: {}",
        f["hide_offlock"]
    );
    assert!(has(&a, "a/IMG_0001.JPG"), "{a:?}");
    let after = listed(&addr);
    assert!(has(&after, "a/IMG_0002.JPG"), "{after:?}");
}

/// XO 11:02Z (B option 1): on Windows with GetFileInformationByName the
/// stamps above were taken by name (used > 0), so this A8 test covers that
/// path; elsewhere (or on an older Windows) it prints available=false and
/// covers the handle / stat path only.
fn byname_covered(addr: &str, what: &str) {
    let b = found_page(addr)["hide_stat_byname"].clone();
    println!("M7 {what} stat_byname={b}");
    if b["available"] == true {
        assert!(
            b["used"].as_u64() > Some(0),
            "{what}: by-name stat available but never used: {b}"
        );
    }
}
/// Product Lead 0905Z D2: the same in a listed folder, the in-place
/// corruption written through a handle that stays OPEN across the poll
/// (NTFS may update a listing's times lazily while a writer holds the
/// file). The hide note must still name it on the next poll (A8 first).
#[test]
fn a_corrupted_tombstone_held_open_among_70_shows_is_in_the_note_within_one_poll() {
    corrupted_tombstone_note_case(70, true);
}
/// XO 09:46Z: held open in a folder of a few tombstones (each one gets its
/// own handle stamp), beside the 70-extra case above.
#[test]
fn a_corrupted_tombstone_held_open_is_in_the_note_within_one_poll() {
    corrupted_tombstone_note_case(0, true);
}
/// CI diagnostic, print-only (XO 00:37Z): the per-request hide re-check
/// time and the /img p95 at `ALBUMEN_M7_RECHECK_FILES` files with 0, 1k and
/// 10k tombstones (`ALBUMEN_M7_RECHECK_TOMBSTONES`, cumulative, default
/// "0,1000,10000"). Off unless the files variable is set. Nothing is
/// asserted on timing; box timing is not evidence.
///
/// `recheck_*`: one `/api/library?offset=0&limit=1` right after a folder
/// in the library changed, so the request re-reads the hide state.
/// `img_*`: `/img` of visible photos once the state is cached (2.5 s after
/// the last change, past the 2 s same-tick window).
#[test]
fn m7_recheck_and_img_diagnostics() {
    let Some(files) = std::env::var("ALBUMEN_M7_RECHECK_FILES")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
    else {
        skip_or_fail_in_ci("M7 RECHECK_DIAG", "ALBUMEN_M7_RECHECK_FILES");
        return;
    };
    let levels: Vec<usize> = std::env::var("ALBUMEN_M7_RECHECK_TOMBSTONES")
        .unwrap_or_else(|_| "0,1000,10000".into())
        .split(',')
        .map(|n| n.trim().parse().unwrap())
        .collect();
    let library = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let index = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let rel = |i: usize| format!("d{:02}/IMG_{i:07}.jpg", i % 50);
    for d in 0..50 {
        fs::create_dir_all(library.path().join(format!("d{d:02}"))).unwrap();
    }
    for i in 0..files {
        fs::write(
            library.path().join(rel(i)),
            format!("synthetic-m7-recheck-{i}"),
        )
        .unwrap();
    }
    let began = Instant::now();
    let (_gui, addr) = start(library.path(), work.path(), index.path(), home.path());
    loop {
        let (_, body) = get(&addr, "/api/library?offset=0&limit=1");
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        if v["status"] == "ready" {
            break;
        }
        assert!(began.elapsed() < Duration::from_secs(1800), "never ready");
        std::thread::sleep(Duration::from_millis(20));
    }
    let ready_ms = began.elapsed().as_secs_f64() * 1000.0;
    println!("M7 RECHECK_DIAG_READY files={files} ready_ms={ready_ms:.1}");
    // Tombstones go on every k-th photo from the end, so the visible
    // photos /img samples (from the start) stay visible.
    // Only the second half is ever tombstoned (capped at files / 2).
    let half = files / 2;
    let step = (half / levels.iter().copied().max().unwrap_or(1).max(1)).max(1);
    let mut written = 0usize;
    let touch = library.path().join("d00").join(".m7-recheck-touch");
    for &n in &levels {
        let n = n.min(half);
        while written < n {
            let i = files - 1 - written * step;
            fs::write(
                library.path().join(format!("{}.albumen-tombstone", rel(i))),
                br#"{"hidden":true,"reason":"hide"}"#,
            )
            .unwrap();
            written += 1;
        }
        // 100 re-check samples per level (criterion 2 needs 100+); /img
        // has its own loop below with 200 samples.
        let synced = Instant::now();
        let mut recheck = Vec::new();
        let mut sync_window = Vec::new();
        // (ms, sample index, ms after the tombstone writes it started,
        // tombstones read, folders listed by that request)
        let mut slow: Vec<(f64, usize, f64, u64, u64)> = Vec::new();
        // Per sample: the request's own lock wait, drain, tombstone file
        // touches (opens on Windows) and keep folders (XO 09:12Z).
        let mut sync_req: Vec<(f64, f64, u64, u64, f64)> = Vec::new();
        // FRAGO 10:22Z (4): the server's per-step timer of the slowest one.
        let mut slowest_steps = (0.0f64, String::new());
        let last_req = std::cell::Cell::new((0.0, 0.0, 0u64, 0u64));
        let last_steps = std::cell::RefCell::new(String::new());
        let counters = |addr: &str| {
            let f = found_page(addr);
            let r = &f["hide_req"];
            *last_steps.borrow_mut() = f["lib_req_last"].as_str().unwrap_or("").to_string();
            last_req.set((
                r["last_lock_wait_ms"].as_f64().unwrap_or(-1.0),
                r["last_drain_ms"].as_f64().unwrap_or(-1.0),
                r["last_tomb_io"].as_u64().unwrap_or(0),
                r["last_keep_dirs"].as_u64().unwrap_or(0),
            ));
            (
                f["hide_recheck_reads"].as_u64().unwrap(),
                f["hide_dirs_listed"].as_u64().unwrap(),
                f["hide_pending_dirs"].as_u64().unwrap(),
            )
        };
        let mut before = counters(&addr);
        // XO 03:22Z: from the sync until no folder is pending any more
        // (every changed folder confirmed and its photos back).
        let mut withheld: Option<(f64, usize)> = None;
        for k in 0..100 {
            if k % 2 == 0 {
                fs::write(&touch, b"x").unwrap();
            } else {
                fs::remove_file(&touch).unwrap();
            }
            let t = Instant::now();
            let (code, _) = get(&addr, "/api/library?offset=0&limit=1");
            let ms = t.elapsed().as_secs_f64() * 1000.0;
            recheck.push(ms);
            let at = synced.elapsed().as_secs_f64() * 1000.0 - ms;
            if synced.elapsed() < Duration::from_secs(2) {
                sync_window.push(ms);
            }
            let after = counters(&addr);
            if at < 2000.0 {
                let (l, d, io, kd) = last_req.get();
                sync_req.push((l, d, io, kd, ms));
                if ms > slowest_steps.0 {
                    let steps = last_steps.borrow().clone();
                    let srv = steps
                        .rsplit_once("total=")
                        .and_then(|(_, t)| t.parse::<f64>().ok())
                        .unwrap_or(0.0);
                    slowest_steps = (ms, format!("k={k} {steps} outside_handler={:.2}", ms - srv));
                }
            }
            if withheld.is_none() && after.2 == 0 {
                withheld = Some((synced.elapsed().as_secs_f64() * 1000.0, k));
            }
            slow.push((ms, k, at, after.0 - before.0, after.1 - before.1));
            before = after;
            assert_eq!(code, 200);
        }
        // Steady state (XO 02:30Z (a)): 100 more, all 2 s+ after the last
        // tombstone write (the "sync"), the touch folder still changing.
        let wait = Duration::from_millis(2100).saturating_sub(synced.elapsed());
        std::thread::sleep(wait);
        let mut steady = Vec::new();
        for k in 0..100 {
            if k % 2 == 0 {
                fs::write(&touch, b"x").unwrap();
            } else {
                let _ = fs::remove_file(&touch);
            }
            let t = Instant::now();
            let (code, _) = get(&addr, "/api/library?offset=0&limit=1");
            steady.push(t.elapsed().as_secs_f64() * 1000.0);
            assert_eq!(code, 200);
        }
        let _ = fs::remove_file(&touch);
        // XO 03:36Z (3): how long a withheld photo stays off screen, as the
        // page sees it: a visible photo's show tombstone is rewritten (so it
        // is withheld until its folder is confirmed), one request is made,
        // then the page's own poll is followed (/api/found every 200 ms while
        // a folder is pending, the grid fetched when hide_version moves)
        // until /img serves the photo again. 20 samples, 20 folders.
        let mut ui = Vec::new();
        let mut withheld_k0 = 0;
        for s in 0..20usize {
            let p = rel(s + 50 * (s + 1));
            let tomb = library.path().join(format!("{p}.albumen-tombstone"));
            fs::write(&tomb, br#"{"hidden":false,"reason":"m7-ui"}"#).unwrap();
            let t = Instant::now();
            get(&addr, "/api/library?offset=0&limit=1");
            let mut ver = found_page(&addr)["hide_version"].as_u64().unwrap();
            if get(&addr, &format!("/img?p={p}")).0 != 200 {
                withheld_k0 += 1;
                loop {
                    std::thread::sleep(Duration::from_millis(200));
                    let f = found_page(&addr);
                    let v = f["hide_version"].as_u64().unwrap();
                    if v != ver {
                        ver = v;
                        get(&addr, "/api/library?offset=0&limit=1");
                        if get(&addr, &format!("/img?p={p}")).0 == 200 {
                            break;
                        }
                    }
                    assert!(t.elapsed() < Duration::from_secs(30), "{p} never came back");
                }
            }
            ui.push(t.elapsed().as_secs_f64() * 1000.0);
        }
        let ui_p95 = pct(&mut ui.clone(), 0.95);
        let ui_max = pct(&mut ui.clone(), 1.0);
        let f = found_page(&addr);
        println!(
            "M7 WITHHELD files={files} tombstones={written} key={} withheld_ms={} confirmed_at_k={} \
             withheld_max_ms={} withheld_p95_ms={} withheld_dirs={} ui_samples={} ui_withheld_at_k0={withheld_k0} \
             ui_p95_ms={ui_p95:.1} ui_max_ms={ui_max:.1} keep_stats={} keep_max_ms={} build_max_ms={} worker_panics={} redispatched={}",
            f["hide_key"].as_str().unwrap_or("?"),
            withheld.map_or("n/a".into(), |w| format!("{:.1}", w.0)),
            withheld.map_or("n/a".into(), |w| w.1.to_string()),
            f["hide_withheld_max_ms"],
            f["hide_withheld_p95_ms"],
            f["hide_withheld_dirs"],
            ui.len(),
            f["hide_keep_stats"],
            f["hide_keep_max_ms"],
            f["hide_build_max_ms"],
            f["hide_worker_panics"],
            f["hide_redispatched"],
        );
        // XO 04:41Z (2): what the page's poll costs (status, and the old
        // /api/found, which the page calls on its open path), bytes and ms
        // per call, 100 calls each (Product Lead 07:03Z: >= 100 samples).
        for path in ["/api/hide-status", "/api/found"] {
            let mut ms = Vec::new();
            let mut bytes = 0;
            // PL ruling (b) on item 4: the watcher bar binds on the timed
            // polls only, read as a before/after delta of its counters.
            let w0 = found_page(&addr)["hide_found_notify"].clone();
            for _ in 0..100 {
                let t = Instant::now();
                let (code, body) = get(&addr, path);
                ms.push(t.elapsed().as_secs_f64() * 1000.0);
                assert_eq!(code, 200);
                bytes = body.len();
            }
            // XO FRAGO 10:42Z: the /api/found line carries its server-side
            // split (handle stamps vs the rest) and hide_lock_hold, on every
            // platform.
            let extra = if path == "/api/found" {
                let f = found_page(&addr);
                let w1 = &f["hide_found_notify"];
                let d = |k: &str| {
                    w1[k].as_u64().unwrap_or(0) as i64 - w0[k].as_u64().unwrap_or(0) as i64
                };
                format!(
                    " found_note={} hide_lock_hold={} dirst={} watch_delta={{\"incr\":{},\"lost\":{},\"full\":{}}} watch={}",
                    f["hide_found_note"],
                    f["hide_lock_hold"],
                    f["hide_dirst"],
                    d("incr"),
                    d("lost"),
                    d("full"),
                    // XO 14:22Z (b): watcher counters (CI: incr > 0, lost == 0 at 10k).
                    f["hide_found_notify"]
                )
            } else {
                String::new()
            };
            println!(
                "M7 POLL files={files} tombstones={written} samples={} path={path} bytes={bytes} p50_ms={:.2} p95_ms={:.2} max_ms={:.2}{extra}",
                ms.len(),
                pct(&mut ms.clone(), 0.5),
                pct(&mut ms.clone(), 0.95),
                pct(&mut ms.clone(), 1.0)
            );
            if path == "/api/hide-status" {
                assert!(bytes <= 256, "the status poll is not small: {bytes} bytes");
            }
        }
        // XO 04:41Z (5): the inline work a request may do has a stated cap.
        let keep = f["hide_keep_max_ms"].as_f64().unwrap();
        let build = f["hide_build_max_ms"].as_f64().unwrap();
        let cap = if files <= 50_000 {
            INLINE_CAP_MS
        } else {
            INLINE_CAP_LARGE_MS
        };
        println!(
            "M7 INLINE files={files} keep_max_ms={keep} build_max_ms={build} cap_ms={cap} keep=[{}] build=[{}]",
            f["hide_inline"]["keep"].as_str().unwrap_or("?"),
            f["hide_inline"]["build"].as_str().unwrap_or("?")
        );
        assert!(
            keep <= cap && build <= cap,
            "inline work over {cap} ms: keep_shown {keep} ms, hidden-set build {build} ms"
        );
        assert!(
            ui_p95 <= 1000.0 && ui_max <= 1000.0,
            "a withheld photo stayed off screen too long: p95 {ui_p95:.1} ms, max {ui_max:.1} ms"
        );
        let wmax = f["hide_withheld_max_ms"].as_f64().unwrap();
        let wp95 = f["hide_withheld_p95_ms"].as_f64().unwrap();
        assert!(
            wp95 <= 1000.0 && wmax <= 1000.0,
            "a folder stayed pending too long: p95 {wp95} ms, max {wmax} ms"
        );
        let p95 = |v: &[f64]| {
            if v.is_empty() {
                "n/a".to_string()
            } else {
                format!("{:.1}", pct(&mut v.to_vec(), 0.95))
            }
        };
        let slowest = sync_req
            .iter()
            .copied()
            .fold(None::<(f64, f64, u64, u64, f64)>, |m, x| match m {
                Some(m) if m.4 >= x.4 => Some(m),
                _ => Some(x),
            });
        // XO 14:22Z (d): watcher idle cost. No thread: over 2 s with no
        // request it runs nothing (takes unchanged); per poll it costs the
        // drain (take_us / takes).
        // PL post-sync (1): idle starts once the notice thread's queued
        // pre-reads (from the writes above) are done: none pending and no
        // wake over 300 ms (at most 5 s; the settle time is printed).
        let settle = Instant::now();
        loop {
            let a = found_page(&addr);
            std::thread::sleep(Duration::from_millis(300));
            let b = found_page(&addr);
            if b["hide_preread"]["pending"] == 0
                && a["hide_found_notify"]["notice_wakes"] == b["hide_found_notify"]["notice_wakes"]
                || settle.elapsed() > Duration::from_secs(5)
            {
                break;
            }
        }
        println!("M7 WATCH_IDLE_SETTLE ms={}", settle.elapsed().as_millis());
        let w0 = found_page(&addr)["hide_found_notify"].clone();
        std::thread::sleep(Duration::from_secs(2));
        let w1 = found_page(&addr)["hide_found_notify"].clone();
        let g = |w: &serde_json::Value, k: &str| w[k].as_u64().unwrap_or(0);
        println!(
            "M7 WATCH_IDLE files={files} tombstones={written} idle_ms=2000 takes_idle={} \
             take_us_per_poll={:.1} watches={} stops={} notice_wakes_idle={} preread_pending={}",
            // w1's own page poll is one take.
            g(&w1, "takes").saturating_sub(g(&w0, "takes") + 1),
            g(&w1, "take_us") as f64 / g(&w1, "takes").max(1) as f64,
            g(&w1, "watches"),
            g(&w1, "stops"),
            g(&w1, "notice_wakes").saturating_sub(g(&w0, "notice_wakes")),
            found_page(&addr)["hide_preread"]["pending"]
        );
        // XO 14:00Z: show whether the request prestamp reused cached stamps.
        println!(
            "M7 RECHECK_PRESTAMP files={files} tombstones={written} stats={} reused={} folder_stats={} \
             calls={} prestamp_us_per_call={:.1} req_incr={} req_full={}",
            f["hide_prestamp_stats"], f["hide_prestamp_reused"], f["hide_prestamp_folder_stats"],
            f["hide_prestamp_calls"],
            f["hide_prestamp_us"].as_f64().unwrap_or(0.0) / f["hide_prestamp_calls"].as_f64().unwrap_or(1.0).max(1.0), f["hide_found_notify"]["req_incr"], f["hide_found_notify"]["req_full"]
        );
        println!(
            "M7 RECHECK_SYNC_REQ files={files} tombstones={written} samples={} lock_wait_max_ms={:.2} \
             drain_max_ms={:.2} tomb_io_max={} keep_dirs_max={} slowest_ms={} slowest_lock_wait_ms={} \
             slowest_drain_ms={} slowest_tomb_io={} slowest_keep_dirs={} lock_hold={} slowest_steps=[{}]",
            sync_req.len(),
            sync_req.iter().map(|x| x.0).fold(0.0, f64::max),
            sync_req.iter().map(|x| x.1).fold(0.0, f64::max),
            sync_req.iter().map(|x| x.2).max().unwrap_or(0),
            sync_req.iter().map(|x| x.3).max().unwrap_or(0),
            slowest.map_or("n/a".into(), |x| format!("{:.1}", x.4)),
            slowest.map_or("n/a".into(), |x| format!("{:.2}", x.0)),
            slowest.map_or("n/a".into(), |x| format!("{:.2}", x.1)),
            slowest.map_or("n/a".into(), |x| x.2.to_string()),
            slowest.map_or("n/a".into(), |x| x.3.to_string()),
            found_page(&addr)["hide_lock_hold"],
            slowest_steps.1,
        );
        println!(
            "M7 RECHECK_SPLIT files={files} tombstones={written} \
             sync2s_p95_ms={} sync2s_max_ms={} sync2s_samples={} steady_p95_ms={} steady_p50_ms={:.1} \
             steady_max_ms={:.1} steady_samples={}",
            p95(&sync_window),
            if sync_window.is_empty() {
                "n/a".to_string()
            } else {
                format!("{:.1}", pct(&mut sync_window.clone(), 1.0))
            },
            sync_window.len(),
            p95(&steady),
            pct(&mut steady.clone(), 0.5),
            pct(&mut steady.clone(), 1.0),
            steady.len()
        );
        // Where the slowest re-checks fall (k=0 is the first request after
        // this level's tombstone writes).
        let fmt = |(ms, k, at, r, l): &(f64, usize, f64, u64, u64)| {
            format!("{ms:.1}ms@k={k},+{at:.0}ms,reads={r},listed={l}")
        };
        let first = fmt(&slow[0]);
        slow.sort_by(|a, b| b.0.total_cmp(&a.0));
        let top: Vec<String> = std::iter::once(format!("first={first}"))
            .chain(slow.iter().take(3).map(fmt))
            .collect();
        println!(
            "M7 RECHECK_SLOWEST files={files} tombstones={written} {}",
            top.join(" ")
        );
        std::thread::sleep(Duration::from_millis(2500));
        get(&addr, "/api/library?offset=0&limit=1");
        let mut img = Vec::new();
        for k in 0..200 {
            let t = Instant::now();
            let (code, _) = get(&addr, &format!("/img?p={}", rel(k * 7 % half.max(1))));
            img.push(t.elapsed().as_secs_f64() * 1000.0);
            assert_eq!(code, 200);
        }
        let (_, body) = get(&addr, "/api/library");
        let shown = serde_json::from_str::<serde_json::Value>(&body).unwrap()["images"]
            .as_array()
            .unwrap()
            .len();
        println!(
            "M7 RECHECK_DIAG files={files} tombstones={written} shown={shown} \
             recheck_p50_ms={:.1} recheck_p95_ms={:.1} recheck_max_ms={:.1} \
             img_p50_ms={:.1} img_p95_ms={:.1} img_max_ms={:.1} samples_recheck={} samples_img={}",
            pct(&mut recheck.clone(), 0.5),
            pct(&mut recheck.clone(), 0.95),
            pct(&mut recheck.clone(), 1.0),
            pct(&mut img.clone(), 0.5),
            pct(&mut img.clone(), 0.95),
            pct(&mut img.clone(), 1.0),
            recheck.len(),
            img.len(),
        );
        // Criterion 2 (planned, not asserted): binds only after 100+ CI
        // samples per level at 380k on Linux and Windows.
        println!(
            "M7 RECHECK_DIAG_PLANNED_BAR tombstones={written} recheck_p95_ms<=10 img_p95_ms<=20 \
             (pending 100 samples; print-only)"
        );
    }
}
/// XO 04:41Z (1): photos synced into a folder show with no unhide, no scan
/// and no other user action, once that folder is confirmed.
#[cfg(any(debug_assertions, feature = "test-hooks"))]
#[test]
fn m7_synced_in_photos_show_without_unhide_or_scan() {
    let (l, all) = open_small(4, &[], &[]);
    let _ = &l.gui;
    assert_eq!(l.set().len(), all.len());
    let new: Vec<String> = (0..5).map(|n| format!("d02/SYNC_{n:04}.JPG")).collect();
    for p in &new {
        fs::write(l.path().join(p), format!("synthetic-m7-r2-{p}")).unwrap();
    }
    let ms = l.until(5, "synced-in photos never showed", |s| {
        new.iter().all(|p| s.contains(p))
    });
    let f = settled(&l.addr);
    let mut want: std::collections::HashSet<String> = all.iter().cloned().collect();
    want.extend(new.iter().cloned());
    assert_eq!(l.set(), want, "final set");
    assert!(f["hide_grew"].as_u64() >= Some(1), "{f}");
    println!("M7 SYNCED_IN shown_ms={ms:.1} grew={}", f["hide_grew"]);
}
/// XO 04:41Z (7): a photo hidden, then unhidden while its folder is
/// pending, shows once the folder is confirmed (it was lost before 09fda5d).
#[cfg(any(debug_assertions, feature = "test-hooks"))]
#[test]
fn m7_unhide_while_pending_shows_the_photo() {
    unhide_while_pending(&[]);
}
/// FRAGO 06:29Z (4): the same with no growth path (a re-listed folder never
/// counts as grown), so only the unhide (the carried hard-then-withheld
/// set) can bring the photo back: without it, 'the unhidden photo never
/// showed'.
#[cfg(any(debug_assertions, feature = "test-hooks"))]
#[test]
fn m7_unhide_while_pending_shows_the_photo_with_no_growth() {
    unhide_while_pending(&[("ALBUMEN_TEST_NO_GROW", "1")]);
}
/// FRAGO 06:29Z (3): a walk sent for a new photo that panics is retried,
/// so the photo still shows (the first walk after startup panics once).
#[cfg(any(debug_assertions, feature = "test-hooks"))]
#[test]
fn m7_a_new_photos_walk_that_panics_is_retried() {
    let (l, all) = open_small(4, &[], &[("ALBUMEN_TEST_PANIC_WALKS", "1")]);
    let _ = &l.gui;
    assert_eq!(l.set().len(), all.len());
    let p = "d03/SYNC_0001.JPG";
    fs::write(l.path().join(p), b"synthetic-m7-r6-walk-retry").unwrap();
    let ms = l.until(
        10,
        "the new photo never showed after its walk panicked",
        |s| s.contains(p),
    );
    // The timed retry (1 s after the panic) also runs; the photo may show
    // first by the re-list that sees it again.
    std::thread::sleep(Duration::from_millis(1500));
    let f = settled(&l.addr);
    let mut want: std::collections::HashSet<String> = all.iter().cloned().collect();
    want.insert(p.to_string());
    assert_eq!(l.set(), want, "final set");
    println!(
        "M7 WALK_RETRY shown_ms={ms:.1} failures={} retries={}",
        f["walk_failures"], f["walk_retries"]
    );
    assert_eq!(f["walk_failures"].as_u64(), Some(1), "{f}");
    assert!(f["walk_retries"].as_u64() >= Some(1), "{f}");
}
/// XO 04:41Z (3): a folder held past PENDING_LIMIT (10 s, a hung worker) is
/// logged and sent again; meanwhile nothing on screen goes, nothing new or
/// newly hidden shows; after the release both workers land without a
/// double apply (exact final set, stable).
#[cfg(any(debug_assertions, feature = "test-hooks"))]
#[test]
fn m7_pending_limit_sends_a_hung_folder_again() {
    let (l, all) = open_small(4, &[], &[("ALBUMEN_TEST_RELIST_GATE", "d00")]);
    let _ = &l.gui;
    let v0 = l.set();
    let gate = l.path().join(".albumen-test-gate");
    fs::write(&gate, b"").unwrap();
    let h = "d00/IMG_0005.JPG";
    fs::write(
        l.path().join(format!("{h}.albumen-tombstone")),
        br#"{"hidden":true,"reason":"hide"}"#,
    )
    .unwrap();
    let new = "d00/HUNG_0000.JPG";
    fs::write(l.path().join(new), b"synthetic-m7-r2-hung").unwrap();
    std::thread::sleep(Duration::from_millis(2100));
    let t = Instant::now();
    let mut lost = 0;
    while t.elapsed() < Duration::from_secs(12) {
        let s = l.set();
        lost += v0.iter().filter(|p| *p != h && !s.contains(*p)).count();
        assert!(!s.contains(h), "the new hide showed");
        assert!(!s.contains(new), "a new photo showed while pending");
        assert!(
            found_page(&l.addr)["hide_pending_dirs"].as_u64() >= Some(1),
            "gate not honoured"
        );
        std::thread::sleep(Duration::from_millis(200));
    }
    assert_eq!(lost, 0, "a visible photo disappeared");
    let f = found_page(&l.addr);
    assert!(f["hide_redispatched"].as_u64() >= Some(1), "{f}");
    assert!(
        l.log
            .lock()
            .unwrap()
            .contains("hide: d00 still pending after"),
        "no PENDING_LIMIT log line"
    );
    fs::remove_file(&gate).unwrap();
    let ms = l.until(5, "the new photo never showed after the release", |s| {
        s.contains(new)
    });
    settled(&l.addr);
    let mut want: std::collections::HashSet<String> = all.iter().cloned().collect();
    want.remove(h);
    want.insert(new.to_string());
    let fin = listed_raw(&l.addr);
    assert_eq!(
        fin.iter()
            .cloned()
            .collect::<std::collections::HashSet<_>>(),
        want,
        "final set"
    );
    assert_eq!(fin.len(), want.len(), "a photo listed twice");
    for _ in 0..5 {
        assert_eq!(listed_raw(&l.addr), fin, "the grid oscillated");
    }
    println!(
        "M7 PENDING_LIMIT redispatched={} release_to_new_ms={ms:.1}",
        f["hide_redispatched"]
    );
}
/// XO 04:41Z (3)/(4): a listing that panics on every try (3) fails closed
/// for anything new or newly hidden, keeps the photos on screen (per-photo
/// keep rule, no flicker), and is sent again after a backoff.
#[cfg(any(debug_assertions, feature = "test-hooks"))]
#[test]
fn m7_exhausted_panics_keep_shown_photos_and_back_off() {
    let (l, all) = open_small(
        4,
        &[],
        &[
            ("ALBUMEN_TEST_RELIST_GATE", "d00"),
            ("ALBUMEN_TEST_RELIST_PANIC", "d00"),
            ("ALBUMEN_TEST_RELIST_PANIC_AFTER_GATE", "1"),
            ("ALBUMEN_TEST_RELIST_PANIC_TIMES", "3"),
        ],
    );
    let _ = &l.gui;
    let v0 = l.set();
    let gate = l.path().join(".albumen-test-gate");
    fs::write(&gate, b"").unwrap();
    let h = "d00/IMG_0007.JPG";
    fs::write(
        l.path().join(format!("{h}.albumen-tombstone")),
        br#"{"hidden":true,"reason":"hide"}"#,
    )
    .unwrap();
    let new = "d00/PANIC_0000.JPG";
    fs::write(l.path().join(new), b"synthetic-m7-r2-panic").unwrap();
    std::thread::sleep(Duration::from_millis(2100));
    let s = l.set();
    assert!(!s.contains(h) && !s.contains(new));
    fs::remove_file(&gate).unwrap();
    // Until the three panics are in: nothing on screen goes.
    let t = Instant::now();
    let mut lost = 0;
    loop {
        let s = l.set();
        lost += v0.iter().filter(|p| *p != h && !s.contains(*p)).count();
        assert!(!s.contains(h), "the new hide showed");
        if found_page(&l.addr)["hide_exhausted"].as_u64() >= Some(1) {
            assert!(!s.contains(new), "a new photo showed from a failed listing");
            break;
        }
        assert!(t.elapsed() < Duration::from_secs(5), "never exhausted");
        std::thread::sleep(Duration::from_millis(20));
    }
    // During the backoff: still kept, still fail closed.
    let mut shown_new_at = None;
    let t = Instant::now();
    while shown_new_at.is_none() {
        let s = l.set();
        lost += v0.iter().filter(|p| *p != h && !s.contains(*p)).count();
        assert!(!s.contains(h), "the new hide showed");
        if s.contains(new) {
            shown_new_at = Some(t.elapsed().as_secs_f64() * 1000.0);
        }
        assert!(t.elapsed() < Duration::from_secs(10), "never listed again");
        std::thread::sleep(Duration::from_millis(100));
    }
    assert_eq!(lost, 0, "a visible photo disappeared");
    let back = shown_new_at.unwrap();
    assert!(
        back >= 900.0,
        "sent again before the 1 s backoff ({back:.1} ms)"
    );
    settled(&l.addr);
    let log = l.log.lock().unwrap().clone();
    assert!(log.contains("listing d00 kept panicking"), "{log}");
    assert!(
        log.contains("listing d00 again after 1 failed tries"),
        "{log}"
    );
    assert_eq!(
        log.matches("hide: worker panicked; retrying d00").count(),
        3,
        "{log}"
    );
    let mut want: std::collections::HashSet<String> = all.iter().cloned().collect();
    want.remove(h);
    want.insert(new.to_string());
    assert_eq!(l.set(), want, "final set");
    let f = found_page(&l.addr);
    println!(
        "M7 EXHAUSTED panics={} exhausted={} relisted_after_ms={back:.1}",
        f["hide_worker_panics"], f["hide_exhausted"]
    );
}
/// XO FRAGO 09:45Z (3): a panic while stamping a tombstone (par_map
/// thread) fails closed. The request answers, the tombstone gets no stamp
/// (untrusted: read again on every poll), the photo stays hidden, and a
/// corruption of it is in the note on the next poll.
#[cfg(any(debug_assertions, feature = "test-hooks"))]
#[test]
fn a_panic_while_stamping_a_tombstone_fails_closed() {
    let tomb = "d00/IMG_0003.JPG.albumen-tombstone";
    let (lib, all) = open_small(
        2,
        &["d00/IMG_0003.JPG"],
        &[("ALBUMEN_TEST_STAMP_PANIC", tomb)],
    );
    let want: std::collections::HashSet<String> = all
        .iter()
        .filter(|p| p.as_str() != "d00/IMG_0003.JPG")
        .cloned()
        .collect();
    let n = |f: &serde_json::Value, k: &str| f[k].as_u64().unwrap();
    let mut last = found_page(&lib.addr);
    for _ in 0..3 {
        let f = found_page(&lib.addr);
        assert!(
            n(&f, "hide_stamp_panics") > n(&last, "hide_stamp_panics"),
            "the injected stamp panic did not run: {f}"
        );
        assert!(
            n(&f, "hide_tombstone_reads") > n(&last, "hide_tombstone_reads"),
            "a tombstone whose stamp panicked was trusted (not read again): {f}"
        );
        assert_eq!(lib.set(), want, "a photo whose stamp panicked showed");
        last = f;
    }
    fs::write(lib.path().join(tomb), b"#corrupt").unwrap();
    let f = found_page(&lib.addr);
    let note = f["hide_note"].as_str().unwrap_or_default();
    assert!(note.contains("IMG_0003.JPG.albumen-tombstone"), "{f}");
    assert_eq!(lib.set(), want, "a corrupted tombstone showed its photo");
    println!(
        "M7 STAMP_PANIC panics={} reads={} note=yes",
        n(&f, "hide_stamp_panics"),
        n(&f, "hide_tombstone_reads")
    );
}
/// XO FRAGO 10:42Z (1): the applier stamps outside the lock; a re-walk
/// (new generation) landing between its stamps and the lock makes it apply
/// nothing and run again. Hides and synced-in photos race a 300 ms gap: a
/// hidden photo, once gone, never comes back, and the final set is exact.
#[cfg(any(debug_assertions, feature = "test-hooks"))]
#[test]
fn m7_applier_stamps_outside_the_lock_race() {
    let (l, all) = open_small(4, &[], &[("ALBUMEN_TEST_PRESTAMP_DELAY_MS", "300")]);
    let _ = &l.gui;
    let mut want: std::collections::HashSet<String> = all.iter().cloned().collect();
    let mut gone: Vec<String> = Vec::new();
    for n in 0..6 {
        let h = format!("d0{}/IMG_000{}.JPG", n % 4, n % 3 + 1);
        if !want.contains(&h) {
            continue;
        }
        fs::write(
            l.path().join(format!("{h}.albumen-tombstone")),
            br#"{"hidden":true,"reason":"hide"}"#,
        )
        .unwrap();
        let s = format!("d0{}/SYNC_{n:04}.JPG", (n + 1) % 4);
        fs::write(l.path().join(&s), format!("synthetic-m7-race-{s}")).unwrap();
        want.remove(&h);
        want.insert(s);
        l.until(10, "a hidden photo stayed shown", |set| !set.contains(&h));
        gone.push(h);
        for _ in 0..8 {
            let set = l.set();
            for g in &gone {
                assert!(!set.contains(g), "{g} came back after it was hidden");
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    l.until(10, "final set", |set| *set == want);
    let f = settled(&l.addr);
    assert_eq!(l.set(), want, "final set");
    println!(
        "M7 APPLY_RACE hidden={} apply_stale={}",
        gone.len(),
        f["hide_apply_stale"]
    );
    assert!(
        f["hide_apply_stale"].as_u64() >= Some(1),
        "the race never hit the stale-generation path: {f}"
    );
}

/// XO FRAGO 11:05Z (1): a tombstone rewritten in place (same generation)
/// while the applier's stamps are being taken. The applier may use the old
/// stamp for that pass, but the photo must hide within the bound and never
/// come back once gone.
#[cfg(any(debug_assertions, feature = "test-hooks"))]
#[test]
fn m7_applier_same_generation_rewrite() {
    let (l, all) = open_small(4, &[], &[("ALBUMEN_TEST_PRESTAMP_DELAY_MS", "300")]);
    let h = "d02/IMG_0002.JPG";
    let tomb = l.path().join(format!("{h}.albumen-tombstone"));
    fs::write(&tomb, br#"{"hidden":false,"reason":"unhide"}"#).unwrap();
    std::thread::sleep(Duration::from_millis(2100));
    let mut want: std::collections::HashSet<String> = all.iter().cloned().collect();
    l.until(10, "unhidden photo shown", |set| *set == want);
    let g0 = settled(&l.addr);
    // A landing starts the applier; the rewrite lands inside its 300 ms
    // stamp gap, with no walk in between.
    fs::write(l.path().join("d01/SYNC_SG01.JPG"), b"synthetic-m7-samegen").unwrap();
    std::thread::sleep(Duration::from_millis(120));
    fs::write(&tomb, br#"{"hidden":true,"reason":"hide"}"#).unwrap();
    want.remove(h);
    want.insert("d01/SYNC_SG01.JPG".into());
    let ms = l.until(10, "rewritten tombstone stayed shown", |set| {
        !set.contains(h)
    });
    for _ in 0..20 {
        assert!(
            !l.set().contains(h),
            "{h} came back after the same-generation rewrite"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    l.until(10, "final set", |set| *set == want);
    let f = settled(&l.addr);
    println!(
        "M7 APPLY_SAMEGEN hidden_ms={ms:.0} apply_stale={}->{} gave_up={}",
        g0["hide_apply_stale"], f["hide_apply_stale"], f["hide_apply_gave_up"]
    );
}

/// XO FRAGO 11:05Z (1): with every applier pass stale (test hook), the
/// applier stops after a bounded run (counted), applies nothing stale, and
/// the next request still shows the synced-in photo.
#[cfg(any(debug_assertions, feature = "test-hooks"))]
#[test]
fn m7_applier_retries_are_bounded() {
    let (l, all) = open_small(4, &[], &[("ALBUMEN_TEST_APPLY_ALWAYS_STALE", "1")]);
    let s = "d03/SYNC_CAP1.JPG";
    fs::write(l.path().join(s), b"synthetic-m7-cap").unwrap();
    std::thread::sleep(Duration::from_millis(3000));
    let f = found_page(&l.addr);
    let (stale, gave) = (
        f["hide_apply_stale"].as_u64().unwrap_or(0),
        f["hide_apply_gave_up"].as_u64().unwrap_or(0),
    );
    println!("M7 APPLY_CAP apply_stale={stale} gave_up={gave}");
    assert!(gave >= 1, "the applier never gave up: {stale} stale passes");
    assert!(
        stale <= 4 * gave,
        "more than 4 stale passes per run: {stale} / {gave}"
    );
    let mut want: std::collections::HashSet<String> = all.iter().cloned().collect();
    want.insert(s.into());
    l.until(10, "the next request applies the landing", |set| {
        *set == want
    });
}
/// XO 12:52Z (d), A9 option (c): `/api/found` stamps only what a change
/// notification named. With notifications dropped (the test hook drops
/// every queued event and reports the loss, as an overflow does) a
/// corrupted tombstone is still in the note on the next poll (full stamp,
/// fail closed); with notifications on, a later corruption is caught by the
/// notification alone (no full stamp on that poll).
#[test]
fn dropped_notifications_still_put_a_corrupted_tombstone_in_the_note_within_one_poll() {
    let library = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let index = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    for name in ["IMG_0001.JPG", "IMG_0002.JPG"] {
        fs::write(
            library.path().join(name),
            format!("synthetic-m7-drop-{name}"),
        )
        .unwrap();
    }
    let good = br#"{"hidden":true,"reason":"hide"}"#;
    let mut bad = good.to_vec();
    bad[0] = b'#';
    let tomb = library.path().join("IMG_0002.JPG.albumen-tombstone");
    fs::write(&tomb, good).unwrap();
    let old = SystemTime::now() - Duration::from_secs(3600);
    set_mtime(&tomb, old);
    set_mtime(library.path(), old);
    let (_gui, addr) = start(library.path(), work.path(), index.path(), home.path());
    assert!(ready_found(&addr)["hide_note"].is_null());
    std::thread::sleep(Duration::from_millis(2100));
    found_page(&addr);
    let warm = found_page(&addr);
    let watched = cfg!(any(target_os = "linux", windows));
    let n = |f: &serde_json::Value, k: &str| f["hide_found_notify"][k].as_u64().unwrap();
    println!("M7 NOTIFY warm {}", warm["hide_found_notify"]);
    if watched {
        assert!(n(&warm, "incr") > 0, "no poll used notifications: {warm}");
    }
    // Dropped: the loss is reported, so the poll stamps everything.
    let flag = library.path().join(".albumen-test-notify-drop");
    fs::write(&flag, b"").unwrap();
    fs::write(&tomb, &bad).unwrap();
    set_mtime(&tomb, old);
    let polled = found_page(&addr);
    println!(
        "M7 NOTIFY dropped {} note={}",
        polled["hide_found_notify"], polled["hide_note"]
    );
    let note = polled["hide_note"].as_str().unwrap_or_default();
    assert!(note.contains("IMG_0002.JPG.albumen-tombstone"), "{polled}");
    if watched {
        assert!(n(&polled, "lost") > n(&warm, "lost"), "{polled}");
    }
    // Fixed, notifications back, and past the same-tick window again.
    fs::remove_file(&flag).unwrap();
    fs::write(&tomb, good).unwrap();
    set_mtime(&tomb, old);
    let mut fixed = found_page(&addr);
    for _ in 0..20 {
        if fixed["hide_note"].is_null() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
        fixed = found_page(&addr);
    }
    assert!(fixed["hide_note"].is_null(), "{fixed}");
    std::thread::sleep(Duration::from_millis(2100));
    found_page(&addr);
    let quiet = found_page(&addr);
    fs::write(&tomb, &bad).unwrap();
    set_mtime(&tomb, old);
    let polled = found_page(&addr);
    println!(
        "M7 NOTIFY notified {} note={}",
        polled["hide_found_notify"], polled["hide_note"]
    );
    let note = polled["hide_note"].as_str().unwrap_or_default();
    assert!(note.contains("IMG_0002.JPG.albumen-tombstone"), "{polled}");
    if watched {
        assert_eq!(
            n(&polled, "full"),
            n(&quiet, "full"),
            "a full stamp ran: {polled}"
        );
    }
}
/// PL 14:31Z NO-GO (2) / 14:36Z (3): the watcher is blinded (every event
/// discarded silently: no drop hook, no loss reported, as a NAS/SMB or
/// synced folder that never sends it), then a hide lands. It must still
/// hide the photo within 1 s and the photo must never show again
/// (h_shown=0): every request stats the followed folders and files live
/// whatever the watcher said; the cache is an accelerator only. Each case
/// has the CI mutant `gui-trust-cache` (no live stats, no bounded-age
/// re-verify), which must fail it.
#[cfg(any(debug_assertions, feature = "test-hooks"))]
fn silent_miss(case: &str) {
    const HIDE: &[u8] = br#"{"hidden":true,"reason":"hide"}"#;
    const SHOW: &[u8] = br#"{"hidden":false,"reason":"unhide"}"#;
    let target = "d01/IMG_0003.JPG";
    let tomb = format!("{target}.albumen-tombstone");
    let pre_hidden: &[&str] = if case == "remote_unhide" {
        &[target]
    } else {
        &[]
    };
    let env: &[(&str, &str)] = if case == "coarse_same_tick" {
        &[
            ("ALBUMEN_TEST_FS_MAGIC", "0xef53"),
            ("ALBUMEN_TEST_COARSE_CTIME", "1"),
        ]
    } else {
        &[]
    };
    let (l, all) = open_small(4, pre_hidden, env);
    let _ = &l.gui;
    if case == "show_rewritten_to_hide" {
        fs::write(l.path().join(&tomb), SHOW).unwrap();
    }
    // Past the trust window, so every stamp is cached and trusted.
    std::thread::sleep(Duration::from_millis(2100));
    for _ in 0..3 {
        listed(&l.addr);
        std::thread::sleep(Duration::from_millis(50));
    }
    let want_before = !pre_hidden.contains(&target);
    assert_eq!(l.set().contains(target), want_before, "{case}: before");
    let w0 = found_page(&l.addr)["hide_found_notify"].clone();
    fs::write(l.path().join(".albumen-test-notify-blind"), b"").unwrap();
    // Let the flag's own event be drained (and discarded) first.
    listed(&l.addr);
    match case {
        "new_tombstone" => fs::write(l.path().join(&tomb), HIDE).unwrap(),
        // In place: the same file truncated and written (no rename), so
        // the folder's stamp need not move.
        "show_rewritten_to_hide" => {
            let mut f = fs::OpenOptions::new()
                .write(true)
                .truncate(true)
                .open(l.path().join(&tomb))
                .unwrap();
            std::io::Write::write_all(&mut f, HIDE).unwrap();
        }
        // In the folder's own (2 s) tick: listed just now, written now.
        "coarse_same_tick" => {
            listed(&l.addr);
            fs::write(l.path().join(&tomb), HIDE).unwrap();
        }
        "remote_unhide" => {
            let mut f = fs::OpenOptions::new()
                .write(true)
                .truncate(true)
                .open(l.path().join(&tomb))
                .unwrap();
            std::io::Write::write_all(&mut f, SHOW).unwrap();
        }
        _ => unreachable!(),
    }
    let shown_after = case == "remote_unhide";
    let ms = l.until(
        5,
        &format!("{case}: never changed after the silent miss"),
        |s| s.contains(target) == shown_after,
    );
    let mut h_shown = 0;
    for _ in 0..20 {
        if l.set().contains(target) != shown_after {
            h_shown += 1;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let f = found_page(&l.addr);
    let w1 = f["hide_found_notify"].clone();
    let g = |w: &serde_json::Value, k: &str| w[k].as_u64().unwrap_or(0);
    // Leading newline: under --nocapture the harness has already printed
    // "test <name> ... " on this line, and CI counts lines starting "M7".
    println!(
        "\nM7 SILENT_MISS case={case} ms={ms:.1} h_shown={h_shown} blinded={} lost={}->{} reverified={} \
         prestamp_stats={} folder_stats={}",
        g(&w1, "blinded"),
        g(&w0, "lost"),
        g(&w1, "lost"),
        f["hide_reverified"],
        f["hide_prestamp_stats"],
        f["hide_prestamp_folder_stats"]
    );
    assert!(ms <= 1000.0, "{case}: took {ms:.1} ms (bar 1 s)");
    assert_eq!(h_shown, 0, "{case}: the photo flipped back");
    if cfg!(any(target_os = "linux", windows)) {
        assert!(
            g(&w1, "blinded") > g(&w0, "blinded"),
            "nothing was blinded: {w1}"
        );
        assert_eq!(g(&w1, "lost"), g(&w0, "lost"), "a loss was reported: {w1}");
    }
    let mut want: std::collections::HashSet<String> = all.iter().cloned().collect();
    if !shown_after {
        want.remove(target);
    }
    assert_eq!(l.set(), want, "{case}: final set");
}
#[cfg(any(debug_assertions, feature = "test-hooks"))]
#[test]
fn m7_silent_miss_new_tombstone() {
    silent_miss("new_tombstone");
}
#[cfg(any(debug_assertions, feature = "test-hooks"))]
#[test]
fn m7_silent_miss_show_rewritten_in_place_to_hide() {
    silent_miss("show_rewritten_to_hide");
}
#[cfg(all(unix, any(debug_assertions, feature = "test-hooks")))]
#[test]
fn m7_silent_miss_same_tick_on_a_coarse_stamp() {
    silent_miss("coarse_same_tick");
}
/// PL 14:36Z (1) (A3): a remote unhide (rewritten in place, watcher
/// blinded) shows within 1 s: confirmed-hidden tombstones are re-verified
/// at a bounded age.
#[cfg(any(debug_assertions, feature = "test-hooks"))]
#[test]
fn m7_silent_miss_remote_unhide_shows_within_1s() {
    silent_miss("remote_unhide");
}
