// SPDX-License-Identifier: Apache-2.0

//! Library views and organizing writes. Every tool leaves the photo folder
//! byte-for-byte as it was: path, size, mtime, and SHA-256.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::time::UNIX_EPOCH;

use albumen_ingest::sha256_hex;
use albumen_mcp::library_scan::{self, catalog_file};
use albumen_mcp::organize::{self, Album, AlbumBook, EventDoc, EventOp};
use albumen_mcp::Library;
use serde_json::json;

#[derive(Debug, PartialEq, Eq)]
enum Node {
    File {
        size: u64,
        mtime: u128,
        sha256: String,
    },
    Dir {
        mtime: u128,
    },
}

#[test]
fn library_tools_leave_the_photo_folder_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let library = dir.path().join("library");
    fs::create_dir(&home).unwrap();
    fs::create_dir(&library).unwrap();
    std::env::set_var("ALBUMEN_HOME", &home);
    fs::write(library.join("a.jpg"), b"synthetic-a").unwrap();
    fs::create_dir(library.join("nest")).unwrap();
    fs::write(library.join("nest").join("b.jpg"), b"synthetic-b").unwrap();

    write_catalog(&library);
    write_people(&home, &library);
    organize::save_events(
        &home,
        &library,
        &EventDoc {
            next: 1,
            ops: vec![EventOp::Rename {
                id: "2020-01-02".into(),
                title: "Harbor morning".into(),
            }],
        },
    )
    .unwrap();
    organize::save_albums(
        &home,
        &library,
        &AlbumBook {
            next: 3,
            albums: vec![
                Album {
                    id: "album-1".into(),
                    name: "Mine".into(),
                    source: "user".into(),
                    origin: String::new(),
                    cover: String::new(),
                    members: vec!["a.jpg".into()],
                    read_only: false,
                },
                Album {
                    id: "album-2".into(),
                    name: "Brought in".into(),
                    source: "takeout".into(),
                    origin: "/synthetic/takeout".into(),
                    cover: "b.jpg".into(),
                    members: vec!["nest/b.jpg".into()],
                    read_only: true,
                },
            ],
        },
    )
    .unwrap();

    let before = snapshot(&library);
    let check = |label: &str| {
        assert_eq!(snapshot(&library), before, "{label}");
    };

    let closed = Library::new(library.clone(), false, false, false, None).unwrap();
    assert!(closed
        .tool_defs()
        .iter()
        .any(|tool| tool["name"] == "library_events"));
    assert!(closed
        .tool_defs()
        .iter()
        .all(|tool| tool["name"] != "organize_create_album"));
    for name in ["delete", "remove", "unlink", "move", "quarantine"] {
        let err = closed.call(name, &json!({})).unwrap_err();
        assert!(
            err.contains("albumen has no delete tool") || err.contains("not a default"),
            "{name}: {err}"
        );
        check(name);
    }

    let events = closed.call("library_events", &json!({"limit": 1})).unwrap();
    check("library_events");
    assert_eq!(events["events"].as_array().unwrap().len(), 1);
    assert!(events.get("next_cursor").is_some(), "{events}");
    let rest = closed
        .call(
            "library_events",
            &json!({"cursor": events["next_cursor"], "limit": 10}),
        )
        .unwrap();
    check("library_events page");
    let titles = titles_of(&events, &rest);
    assert!(titles.contains(&"Harbor morning".to_string()), "{titles:?}");
    assert!(
        titles.iter().any(|title| title == "2020-06-07"),
        "{titles:?}"
    );

    let albums = closed.call("library_albums", &json!({})).unwrap();
    check("library_albums");
    let kinds: Vec<_> = albums["albums"]
        .as_array()
        .unwrap()
        .iter()
        .map(|album| {
            (
                album["name"].as_str().unwrap().to_string(),
                album["kind"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    assert!(kinds.contains(&("Mine".into(), "user".into())), "{kinds:?}");
    assert!(
        kinds.contains(&("Brought in".into(), "imported".into())),
        "{kinds:?}"
    );

    let flags = closed.call("library_flags", &json!({})).unwrap();
    check("library_flags");
    assert!(flags["flags"].as_array().unwrap().is_empty(), "{flags}");

    let smart = closed.call("library_smart_albums", &json!({})).unwrap();
    check("library_smart_albums");
    assert!(smart["albums"].as_array().unwrap().is_empty(), "{smart}");

    let places = closed.call("library_places", &json!({})).unwrap();
    check("library_places");
    let place = places["places"]
        .as_array()
        .unwrap()
        .iter()
        .find(|hit| hit["path"] == "a.jpg")
        .unwrap();
    assert_eq!(place["latitude"], 1.0);
    assert_eq!(place["longitude"], 2.0);

    let people = closed.call("library_people", &json!({})).unwrap();
    check("library_people");
    let groups: Vec<_> = people["people_and_pets"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| {
            (
                row["group"].as_str().unwrap().to_string(),
                row["name"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    assert!(
        groups.contains(&("person".into(), "Synthetic".into())),
        "{groups:?}"
    );
    assert!(
        groups.contains(&("pet".into(), "Mascot".into())),
        "{groups:?}"
    );

    let media = closed.call("library_media_types", &json!({})).unwrap();
    check("library_media_types");
    assert_eq!(media["counts"]["raw"], 1, "{media}");
    assert_eq!(media["counts"]["videos"], 1, "{media}");
    let raw = closed
        .call("library_media_types", &json!({"media_type": "raw"}))
        .unwrap();
    check("library_media_types raw");
    assert!(raw["photos"]
        .as_array()
        .unwrap()
        .iter()
        .any(|photo| photo["path"] == "a.jpg"));

    let disabled = closed
        .call("organize_create_album", &json!({"name": "Trip"}))
        .unwrap_err();
    assert!(disabled.contains("--enable-organize"), "{disabled}");
    check("disabled write");

    let planning = Library::new(library.clone(), false, false, false, None)
        .unwrap()
        .with_organize(true);
    for tool in planning.tool_defs() {
        let name = tool["name"].as_str().unwrap();
        if name.starts_with("organize_") {
            let description = tool["description"].as_str().unwrap();
            assert!(
                description.starts_with("Write tool."),
                "{name}: {description}"
            );
            assert!(description.contains("--enable-organize"), "{name}");
            assert!(description.contains("--apply"), "{name}");
            assert_eq!(tool["annotations"]["title"], "Write tool");
            assert_eq!(tool["annotations"]["readOnlyHint"], false);
            assert_eq!(tool["annotations"]["destructiveHint"], false);
        }
        if name.starts_with("library_") {
            assert_eq!(tool["annotations"]["readOnlyHint"], true, "{name}");
        }
    }

    let albums_path = organize::albums_path(&home, &library).unwrap();
    assert!(albums_path.starts_with(&home));
    assert!(!albums_path.starts_with(&library));
    let albums_before = fs::read(&albums_path).unwrap();
    let plan = planning
        .call("organize_create_album", &json!({"name": "Trip"}))
        .unwrap();
    assert_eq!(plan["dry_run"], true);
    assert_eq!(plan["applied"], false);
    assert_eq!(plan["writes"], "data folder");
    assert_eq!(fs::read(&albums_path).unwrap(), albums_before);
    check("plan create album");

    let events_path = organize::events_path(&home, &library).unwrap();
    let events_before = fs::read(&events_path).unwrap();
    let rename_plan = planning
        .call(
            "organize_rename_event",
            &json!({"id": "2020-06-07", "title": "Evening"}),
        )
        .unwrap();
    assert_eq!(rename_plan["applied"], false);
    assert_eq!(fs::read(&events_path).unwrap(), events_before);
    check("plan rename");

    let mark_plan = planning
        .call(
            "organize_set_mark",
            &json!({"path": "a.jpg", "flagged": true, "rating": 4, "favorite": true}),
        )
        .unwrap();
    assert_eq!(mark_plan["applied"], false);
    assert_eq!(mark_plan["result"]["flagged"], true);
    let marks_path = home
        .join("annotations")
        .join(format!("{}.json", library_scan::library_key(&library)));
    assert!(!marks_path.exists());
    check("plan mark");

    let writing = Library::new(library.clone(), false, false, true, None)
        .unwrap()
        .with_organize(true);
    let created = writing
        .call("organize_create_album", &json!({"name": "Trip"}))
        .unwrap();
    assert_eq!(created["applied"], true);
    check("create album");
    let trip = created["result"]["albums"]
        .as_array()
        .unwrap()
        .iter()
        .find(|album| album["name"] == "Trip")
        .unwrap();
    let trip_id = trip["id"].as_str().unwrap();
    assert!(albums_path.starts_with(&home));

    writing
        .call(
            "organize_add_photos",
            &json!({"id": trip_id, "paths": ["a.jpg", "nest/b.jpg"]}),
        )
        .unwrap();
    check("add photos");
    writing
        .call(
            "organize_drop_photos",
            &json!({"id": trip_id, "paths": ["nest/b.jpg"]}),
        )
        .unwrap();
    check("drop photos");
    let listed = writing.call("library_albums", &json!({})).unwrap();
    check("albums after drop");
    let trip = listed["albums"]
        .as_array()
        .unwrap()
        .iter()
        .find(|album| album["id"] == trip_id)
        .unwrap();
    assert_eq!(trip["members"], json!(["a.jpg"]));
    let imported_err = writing
        .call(
            "organize_add_photos",
            &json!({"id": "album-2", "paths": ["a.jpg"]}),
        )
        .unwrap_err();
    assert!(imported_err.contains("imported"), "{imported_err}");
    check("imported stays");

    writing
        .call(
            "organize_set_mark",
            &json!({"path": "a.jpg", "flagged": true, "rating": 4, "favorite": true}),
        )
        .unwrap();
    check("set mark");
    writing
        .call(
            "organize_set_mark",
            &json!({"path": "a.jpg", "favorite": false}),
        )
        .unwrap();
    check("set favorite");
    let flags = writing.call("library_flags", &json!({})).unwrap();
    check("flags after mark");
    let mark = flags["flags"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["path"] == "a.jpg")
        .unwrap();
    assert_eq!(mark["flagged"], true);
    assert_eq!(mark["rating"], 4);
    assert_eq!(mark["favorite"], false);
    assert!(marks_path.starts_with(&home));
    assert!(!marks_path.starts_with(&library));

    let smart_saved = writing
        .call(
            "organize_create_smart_album",
            &json!({
                "name": "Flagged stills",
                "match": "all",
                "rules": [{"field": "flagged", "cmp": "eq", "value": "true"}]
            }),
        )
        .unwrap();
    check("smart album");
    assert_eq!(smart_saved["applied"], true);
    let smart_id = smart_saved["result"]["albums"][0]["id"].as_str().unwrap();
    let matches = writing
        .call("library_smart_matches", &json!({"id": smart_id}))
        .unwrap();
    check("smart matches");
    let paths: Vec<_> = matches["matches"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item.as_str().unwrap().to_string())
        .collect();
    assert_eq!(paths, ["a.jpg"]);

    writing
        .call(
            "organize_rename_event",
            &json!({"id": "2020-06-07", "title": "Evening"}),
        )
        .unwrap();
    check("rename event");
    let events = writing.call("library_events", &json!({})).unwrap();
    check("events after rename");
    let titles: Vec<_> = events["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|event| event["title"].as_str().unwrap().to_string())
        .collect();
    assert!(titles.contains(&"Harbor morning".to_string()), "{titles:?}");
    assert!(titles.contains(&"Evening".to_string()), "{titles:?}");
    assert!(events_path.starts_with(&home));
    assert!(!events_path.starts_with(&library));
}

fn titles_of(first: &serde_json::Value, second: &serde_json::Value) -> Vec<String> {
    let mut titles = Vec::new();
    for page in [first, second] {
        for event in page["events"].as_array().unwrap() {
            titles.push(event["title"].as_str().unwrap().to_string());
        }
    }
    titles
}

fn write_catalog(library: &Path) {
    let path = catalog_file(library);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let id = library_scan::library_identity(library);
    let header = json!({"v": 1, "library": id, "complete": true});
    let morning = json!({
        "path": "a.jpg",
        "name": "a.jpg",
        "day": "2020-01-02",
        "mtime": 10,
        "kind": "photo",
        "media_types": ["raw"],
        "latitude": 1.0,
        "longitude": 2.0,
        "keywords": ["synthetic"]
    });
    let evening = json!({
        "path": "nest/b.jpg",
        "name": "b.jpg",
        "day": "2020-06-07",
        "mtime": 20,
        "kind": "video",
        "media_types": ["videos"]
    });
    fs::write(path, format!("{header}\n{morning}\n{evening}\n")).unwrap();
}

fn write_people(home: &Path, library: &Path) {
    let path = home
        .join("vision")
        .join(library_scan::library_key(library))
        .join("people-pets.json");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(
        path,
        json!({
            "version": 1,
            "clusters": [
                {"id": "person-1", "name": "Synthetic", "kind": "person", "members": ["a.jpg"]},
                {"id": "pet-1", "name": "Mascot", "kind": "pet", "members": ["nest/b.jpg"]}
            ]
        })
        .to_string(),
    )
    .unwrap();
}

fn snapshot(root: &Path) -> BTreeMap<String, Node> {
    let mut out = BTreeMap::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            let relative = path
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            let meta = fs::symlink_metadata(&path).unwrap();
            let mtime = meta
                .modified()
                .unwrap()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            if meta.is_dir() {
                out.insert(relative, Node::Dir { mtime });
                stack.push(path);
            } else {
                out.insert(
                    relative,
                    Node::File {
                        size: meta.len(),
                        mtime,
                        sha256: sha256_hex(&path).unwrap(),
                    },
                );
            }
        }
    }
    out
}
