// SPDX-License-Identifier: Apache-2.0

//! `paths` and `paths_set`. A data folder or staging directory inside a source
//! is refused, including a relative path and a symlink.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use albumen_ingest::sha256_hex;
use albumen_mcp::Library;
use serde_json::json;

static ENV_LOCK: Mutex<()> = Mutex::new(());

struct EnvGuard {
    home: Option<std::ffi::OsString>,
    cwd: PathBuf,
}

impl EnvGuard {
    fn set(home: &Path, cwd: &Path) -> Self {
        let previous = EnvGuard {
            home: std::env::var_os("ALBUMEN_HOME"),
            cwd: std::env::current_dir().unwrap(),
        };
        std::env::set_var("ALBUMEN_HOME", home);
        std::env::set_current_dir(cwd).unwrap();
        previous
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        match &self.home {
            Some(value) => std::env::set_var("ALBUMEN_HOME", value),
            None => std::env::remove_var("ALBUMEN_HOME"),
        }
        let _ = std::env::set_current_dir(&self.cwd);
    }
}

#[test]
fn paths_follow_the_saved_choice_or_the_platform_default() {
    let _lock = ENV_LOCK.lock().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let library = dir.path().join("reunion");
    let elsewhere = dir.path().join("elsewhere");
    fs::create_dir(&home).unwrap();
    fs::create_dir(&library).unwrap();
    fs::create_dir(&elsewhere).unwrap();
    fs::write(library.join("contributor-a.txt"), b"synthetic-reunion-a\n").unwrap();
    let before = fingerprint(&library);
    let _env = EnvGuard::set(&home, dir.path());

    let open = Library::new(library.clone(), false, false, false, None).unwrap();
    let read = open.call("paths", &json!({})).unwrap();
    assert_eq!(read["library"]["from"], "process");
    assert_eq!(read["data_dir"]["from"], "ALBUMEN_HOME");
    assert_eq!(read["data_dir"]["path"], home.display().to_string());
    assert_eq!(read["staging"]["from"], "unset");
    assert!(read["staging"]["path"].is_null());
    assert!(!home.join("paths.json").exists());

    let plan = open
        .call("paths_set", &json!({"staging": elsewhere}))
        .unwrap();
    assert_eq!(plan["dry_run"], true);
    assert_eq!(plan["applied"], false);
    assert_eq!(plan["staging"]["from"], "saved");
    assert!(!home.join("paths.json").exists());

    let writing = Library::new(library.clone(), false, false, true, None).unwrap();
    let saved = writing
        .call(
            "paths_set",
            &json!({"staging": elsewhere, "library": library}),
        )
        .unwrap();
    assert_eq!(saved["applied"], true);
    assert_eq!(saved["dry_run"], false);
    assert_eq!(saved["library"]["from"], "saved");
    assert_eq!(saved["staging"]["from"], "saved");
    assert!(home.join("paths.json").is_file());
    assert!(elsewhere.is_dir());

    let again = writing.call("paths", &json!({})).unwrap();
    assert_eq!(again["library"]["from"], "saved");
    assert_eq!(again["staging"]["path"], saved["staging"]["path"]);
    assert_eq!(fingerprint(&library), before);
    assert!(!library.join("paths.json").exists());
}

#[test]
fn a_data_folder_inside_a_source_is_refused_for_relative_paths_and_symlinks() {
    let _lock = ENV_LOCK.lock().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let library = dir.path().join("reunion");
    let outside = dir.path().join("outside");
    fs::create_dir(&home).unwrap();
    fs::create_dir_all(library.join("nested")).unwrap();
    fs::create_dir(&outside).unwrap();
    fs::write(library.join("contributor-a.txt"), b"synthetic-reunion-a\n").unwrap();
    let before = fingerprint(&library);
    let _env = EnvGuard::set(&home, &library);

    let writing = Library::new(library.clone(), false, false, true, None).unwrap();
    let inside = writing
        .call("paths_set", &json!({"data_dir": "nested"}))
        .unwrap_err();
    assert!(inside.contains("inside source"), "{inside}");

    let dotted = library.join("nested").join("..").join("hidden");
    let dotted = writing
        .call("paths_set", &json!({"staging": dotted}))
        .unwrap_err();
    assert!(dotted.contains("inside source"), "{dotted}");

    let relative_out = writing
        .call("paths_set", &json!({"staging": "../outside"}))
        .unwrap();
    assert_eq!(relative_out["applied"], true);
    assert_eq!(
        relative_out["staging"]["path"],
        outside.canonicalize().unwrap().display().to_string()
    );

    #[cfg(unix)]
    {
        let link_in = dir.path().join("link-inside");
        let link_out = dir.path().join("link-outside");
        std::os::unix::fs::symlink(library.join("nested"), &link_in).unwrap();
        std::os::unix::fs::symlink(&outside, &link_out).unwrap();
        let via_link = writing
            .call("paths_set", &json!({"data_dir": link_in}))
            .unwrap_err();
        assert!(via_link.contains("inside source"), "{via_link}");
        let outside_link = writing
            .call("paths_set", &json!({"data_dir": link_out}))
            .unwrap();
        assert_eq!(outside_link["data_dir"]["from"], "saved");
        assert_eq!(
            outside_link["data_dir"]["path"],
            outside.canonicalize().unwrap().display().to_string()
        );
    }

    assert_eq!(fingerprint(&library), before);
    assert!(!library.join("paths.json").exists());
}

#[test]
fn a_remembered_library_is_still_there_for_the_next_open() {
    let _lock = ENV_LOCK.lock().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let library = dir.path().join("reunion");
    let other = dir.path().join("other");
    let staging = dir.path().join("staging");
    fs::create_dir(&home).unwrap();
    fs::create_dir(&library).unwrap();
    fs::create_dir(&other).unwrap();
    fs::create_dir(&staging).unwrap();
    fs::write(library.join("contributor-a.txt"), b"synthetic-reunion-a\n").unwrap();
    let before = fingerprint(&library);
    let _env = EnvGuard::set(&home, dir.path());

    let saved = albumen_mcp::remember_library(&library).unwrap();
    assert_eq!(saved, library.canonicalize().unwrap());
    let text = fs::read_to_string(home.join("paths.json")).unwrap();
    let value: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert!(value.get("version").is_none(), "{value}");
    assert!(value["data_dir"].is_null(), "{value}");
    assert!(value["staging"].is_null(), "{value}");
    assert_eq!(albumen_mcp::saved_library().unwrap(), saved);

    let open = Library::new(other.clone(), false, false, false, None).unwrap();
    let read = open.call("paths", &json!({})).unwrap();
    assert_eq!(read["library"]["from"], "saved");
    assert_eq!(read["library"]["path"], saved.display().to_string());

    let writing = Library::new(other, false, false, true, None).unwrap();
    writing
        .call("paths_set", &json!({"staging": &staging}))
        .unwrap();
    let again = albumen_mcp::remember_library(&library).unwrap();
    assert_eq!(again, saved);
    let kept: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(home.join("paths.json")).unwrap()).unwrap();
    assert!(kept.get("version").is_none(), "{kept}");
    assert_eq!(
        kept["staging"],
        staging.canonicalize().unwrap().display().to_string()
    );
    assert_eq!(kept["library"], saved.display().to_string());

    let parent = albumen_mcp::remember_library(dir.path()).unwrap_err();
    assert!(parent.contains("inside source"), "{parent}");
    assert_eq!(albumen_mcp::saved_library().unwrap(), saved);
    assert_eq!(fingerprint(&library), before);
    assert!(!library.join("paths.json").exists());
    assert!(!dir.path().join("paths.json").exists());
}

#[test]
fn a_record_without_a_version_opens_the_same_folder() {
    let _lock = ENV_LOCK.lock().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let library = dir.path().join("reunion");
    let other = dir.path().join("other");
    fs::create_dir(&home).unwrap();
    fs::create_dir(&library).unwrap();
    fs::create_dir(&other).unwrap();
    fs::write(library.join("contributor-a.txt"), b"synthetic-reunion-a\n").unwrap();
    let before = fingerprint(&library);
    let canonical = library.canonicalize().unwrap();
    let body = format!(
        "{{\n  \"library\": \"{}\",\n  \"data_dir\": null,\n  \"staging\": null\n}}\n",
        canonical
            .display()
            .to_string()
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
    );
    fs::write(home.join("paths.json"), body).unwrap();
    let _env = EnvGuard::set(&home, dir.path());

    assert_eq!(albumen_mcp::saved_library().unwrap(), canonical);
    let open = Library::new(other, false, false, false, None).unwrap();
    let read = open.call("paths", &json!({})).unwrap();
    assert_eq!(read["library"]["from"], "saved");
    assert_eq!(read["library"]["path"], canonical.display().to_string());
    assert!(!fs::read_to_string(home.join("paths.json"))
        .unwrap()
        .contains("version"));
    assert_eq!(fingerprint(&library), before);
    assert!(!library.join("paths.json").exists());
}

fn fingerprint(root: &Path) -> Vec<String> {
    let mut names: Vec<_> = fs::read_dir(root)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.is_file())
        .collect();
    names.sort();
    names
        .iter()
        .map(|path| {
            format!(
                "{}  {}",
                sha256_hex(path).unwrap(),
                path.file_name().unwrap().to_string_lossy()
            )
        })
        .collect()
}
