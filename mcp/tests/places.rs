// SPDX-License-Identifier: Apache-2.0

//! Places read EXIF GPS, then a sidecar. Pictures without a location are
//! counted. Nothing is fetched and nothing in the library is written.

use std::fs;
use std::path::Path;

use albumen_ingest::sha256_hex;
use albumen_mcp::Library;
use serde_json::json;

#[test]
fn places_plot_the_fixture_and_count_the_rest() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let library = dir.path().join("library");
    fs::create_dir(&home).unwrap();
    fs::create_dir(&library).unwrap();
    std::env::set_var("ALBUMEN_HOME", &home);
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures/jpeg-gps/IMG_0001.jpg");
    fs::copy(&fixture, library.join("located.jpg")).unwrap();
    fs::write(library.join("plain.jpg"), b"not-a-photo-but-jpeg-name").unwrap();
    fs::write(library.join("sidecar.jpg"), [0xFF, 0xD8, 0xFF, 0xD9]).unwrap();
    fs::write(
        library.join("sidecar.jpg.albumen.json"),
        br#"{"latitude":37.5,"longitude":-122.2}"#,
    )
    .unwrap();
    let before = sha256_hex(&library.join("located.jpg")).unwrap();

    let open = Library::new(library.clone(), false, false, false, None).unwrap();
    let listed = open.call("places", &json!({})).unwrap();
    assert_eq!(listed["without_gps"], 1, "{listed}");
    let places = listed["places"].as_array().unwrap();
    assert_eq!(places.len(), 2, "{listed}");
    let exif = places
        .iter()
        .find(|item| item["path"] == "located.jpg")
        .unwrap();
    assert_eq!(exif["source"], "exif");
    let latitude = exif["latitude"].as_f64().unwrap();
    let longitude = exif["longitude"].as_f64().unwrap();
    assert!((-90.0..=90.0).contains(&latitude), "{latitude}");
    assert!((-180.0..=180.0).contains(&longitude), "{longitude}");
    let sidecar = places
        .iter()
        .find(|item| item["path"] == "sidecar.jpg")
        .unwrap();
    assert_eq!(sidecar["source"], "sidecar");
    assert_eq!(sidecar["latitude"], 37.5);
    assert_eq!(sidecar["longitude"], -122.2);

    let boxed = open
        .call(
            "places",
            &json!({"gps": {"south": 37.4, "north": 37.6, "west": -122.3, "east": -122.1}}),
        )
        .unwrap();
    assert_eq!(boxed["places"].as_array().unwrap().len(), 1, "{boxed}");
    assert_eq!(boxed["places"][0]["path"], "sidecar.jpg");
    assert_eq!(sha256_hex(&library.join("located.jpg")).unwrap(), before);
    std::env::remove_var("ALBUMEN_HOME");
}
