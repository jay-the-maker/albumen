// SPDX-License-Identifier: Apache-2.0

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use albumen_mcp::browser::simplified_path;
use albumen_mcp::roles::local_device_id;
use serde_json::{json, Value};
use tempfile::TempDir;

const BIN: &str = env!("CARGO_BIN_EXE_albumen-mcp");

fn cmd(home: &Path) -> Command {
    let mut c = Command::new(BIN);
    c.env("ALBUMEN_HOME", home).env_remove("ALBUMEN_LIBRARY");
    c
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn canonical_saved(path: &Path) -> String {
    let canonical = fs::canonicalize(path).unwrap();
    simplified_path(canonical.to_str().unwrap())
}

fn read_json(path: &Path) -> Value {
    let text = fs::read_to_string(path).unwrap();
    serde_json::from_str(&text).unwrap()
}

#[test]
fn show_set_off_and_preserve_other_roles() {
    let td = TempDir::new().unwrap();
    let home = td.path().join("data");
    let lib = td.path().join("library");
    let archive = td.path().join("archive");
    let source_dir = td.path().join("source-box");
    fs::create_dir_all(&lib).unwrap();
    fs::create_dir_all(&archive).unwrap();

    // Initial show on nonexistent data folder creates nothing.
    let out = cmd(&home).args(["archive", "show"]).output().unwrap();
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert_eq!(
        stdout(&out).trim(),
        "Archive location is not set. This server is not receiving backups."
    );
    assert!(!home.exists(), "show must not create data folder");

    // Pre-populate non-archive fields and roles.
    fs::create_dir_all(&home).unwrap();
    let initial = json!({
        "archive": false,
        "source": true,
        "viewer": false,
        "device_name": "Studio NAS",
        "device_type": "nas",
        "archive_directory": null,
        "source_directory": source_dir.to_string_lossy(),
    });
    fs::write(
        home.join("device-roles.json"),
        serde_json::to_vec_pretty(&initial).unwrap(),
    )
    .unwrap();

    // Set archive location via --library.
    let out = cmd(&home)
        .args(["archive", "set"])
        .arg(&archive)
        .arg("--library")
        .arg(&lib)
        .output()
        .unwrap();
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let expected_dir = canonical_saved(&archive);
    let out_text = stdout(&out);
    assert!(
        out_text.contains(&format!("Archive location is on: {expected_dir}")),
        "stdout: {out_text}"
    );
    assert!(
        out_text.contains("New backups are saved there, each checked by fingerprint."),
        "stdout: {out_text}"
    );

    // Nothing written inside archive or library.
    assert!(fs::read_dir(&archive).unwrap().next().is_none());
    assert!(fs::read_dir(&lib).unwrap().next().is_none());

    // Other roles and metadata are preserved.
    let saved = read_json(&home.join("device-roles.json"));
    assert_eq!(saved["archive"], json!(true));
    assert_eq!(saved["source"], json!(true));
    assert_eq!(saved["viewer"], json!(false));
    assert_eq!(saved["device_name"], json!("Studio NAS"));
    assert_eq!(saved["device_type"], json!("nas"));
    assert_eq!(saved["archive_directory"], json!(expected_dir));
    assert_eq!(
        saved["source_directory"],
        json!(source_dir.to_string_lossy())
    );

    let host_id = local_device_id(&home);
    let versions = read_json(&home.join("device-role-versions.json"));
    assert_eq!(versions[&host_id], json!(1));

    // Show reports active location.
    let out = cmd(&home).args(["archive", "show"]).output().unwrap();
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert!(stdout(&out).contains(&format!("Archive location is on: {expected_dir}")));

    // Turn off archive: keeps saved folder and other fields.
    let out = cmd(&home).args(["archive", "off"]).output().unwrap();
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert!(stdout(&out).contains("Archive location is off. This server is not receiving backups."));

    let saved = read_json(&home.join("device-roles.json"));
    assert_eq!(saved["archive"], json!(false));
    assert_eq!(saved["source"], json!(true));
    assert_eq!(saved["viewer"], json!(false));
    assert_eq!(saved["device_name"], json!("Studio NAS"));
    assert_eq!(saved["device_type"], json!("nas"));
    assert_eq!(saved["archive_directory"], json!(expected_dir));
    assert_eq!(
        saved["source_directory"],
        json!(source_dir.to_string_lossy())
    );

    let versions = read_json(&home.join("device-role-versions.json"));
    assert_eq!(versions[&host_id], json!(2));

    // Show reports off.
    let out = cmd(&home).args(["archive", "show"]).output().unwrap();
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert!(stdout(&out).contains("Archive location is off. This server is not receiving backups."));
}

#[test]
fn rejects_missing_folder_and_regular_file() {
    let td = TempDir::new().unwrap();
    let home = td.path().join("data");
    let lib = td.path().join("library");
    let missing = td.path().join("does-not-exist");
    let file = td.path().join("fixture.txt");
    fs::create_dir_all(&lib).unwrap();
    fs::write(&file, "synthetic fixture text\n").unwrap();

    let out = cmd(&home)
        .env("ALBUMEN_LIBRARY", &lib)
        .args(["archive", "set"])
        .arg(&missing)
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("does not exist"),
        "stderr: {}",
        stderr(&out)
    );
    assert!(!home.exists());

    let out = cmd(&home)
        .env("ALBUMEN_LIBRARY", &lib)
        .args(["archive", "set"])
        .arg(&file)
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("not a directory"),
        "stderr: {}",
        stderr(&out)
    );
    assert!(!home.exists());
}

#[test]
fn rejects_library_data_and_their_children_but_allows_shared_prefix_siblings() {
    let td = TempDir::new().unwrap();
    let home = td.path().join("data");
    let home_child = home.join("nested");
    let lib = td.path().join("library");
    let lib_child = lib.join("nested");
    let lib_sibling = td.path().join("library-archive");
    let data_sibling = td.path().join("data-archive");
    fs::create_dir_all(&home_child).unwrap();
    fs::create_dir_all(&lib_child).unwrap();
    fs::create_dir_all(&lib_sibling).unwrap();
    fs::create_dir_all(&data_sibling).unwrap();

    // The library itself can be the archive; folders inside it cannot.
    for forbidden in [&lib_child, &home, &home_child] {
        let out = cmd(&home)
            .env("ALBUMEN_LIBRARY", &lib)
            .args(["archive", "set"])
            .arg(forbidden)
            .output()
            .unwrap();
        assert!(
            !out.status.success(),
            "expected refusal for {}",
            forbidden.display()
        );
    }
    assert!(!home.join("device-roles.json").exists());

    for allowed in [&lib_sibling, &data_sibling] {
        let out = cmd(&home)
            .env("ALBUMEN_LIBRARY", &lib)
            .args(["archive", "set"])
            .arg(allowed)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "expected {} to be allowed, stderr: {}",
            allowed.display(),
            stderr(&out)
        );
        let saved = read_json(&home.join("device-roles.json"));
        assert_eq!(saved["archive_directory"], json!(canonical_saved(allowed)));
    }
}

#[test]
fn supports_relative_paths_and_paths_with_spaces() {
    let td = TempDir::new().unwrap();
    let home = td.path().join("data folder");
    let lib = td.path().join("my library folder");
    let rel_archive = td.path().join("relative archive");
    let spaced_archive = td.path().join("my archive folder").join("nested target");
    fs::create_dir_all(&lib).unwrap();
    fs::create_dir_all(&rel_archive).unwrap();
    fs::create_dir_all(&spaced_archive).unwrap();

    let out = cmd(&home)
        .current_dir(td.path())
        .env("ALBUMEN_LIBRARY", &lib)
        .args(["archive", "set", "./relative archive"])
        .output()
        .unwrap();
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let saved = read_json(&home.join("device-roles.json"));
    assert_eq!(
        saved["archive_directory"],
        json!(canonical_saved(&rel_archive))
    );

    let out = cmd(&home)
        .env("ALBUMEN_LIBRARY", &lib)
        .args(["archive", "set"])
        .arg(&spaced_archive)
        .output()
        .unwrap();
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let saved = read_json(&home.join("device-roles.json"));
    assert_eq!(
        saved["archive_directory"],
        json!(canonical_saved(&spaced_archive))
    );

    // Leading/trailing whitespace is refused.
    let padded = format!(" {} ", spaced_archive.display());
    let out = cmd(&home)
        .env("ALBUMEN_LIBRARY", &lib)
        .args(["archive", "set", &padded])
        .output()
        .unwrap();
    assert!(!out.status.success());
}

#[test]
fn discovers_remembered_libraries_and_refuses_when_unknown() {
    let td = TempDir::new().unwrap();
    let home = td.path().join("data");
    let archive = td.path().join("archive");
    fs::create_dir_all(&archive).unwrap();

    // No library known -> refused with helpful message.
    let out = cmd(&home)
        .args(["archive", "set"])
        .arg(&archive)
        .output()
        .unwrap();
    assert!(!out.status.success());
    let err = stderr(&out);
    assert!(err.contains("ALBUMEN_LIBRARY"), "stderr: {err}");
    assert!(err.contains("--library"), "stderr: {err}");
    assert!(!home.exists());

    // Remembered in home/library-path.txt (even if library directory does not exist yet).
    fs::create_dir_all(&home).unwrap();
    let missing_lib = td.path().join("unmounted-library");
    fs::write(
        home.join("library-path.txt"),
        format!("{}\n", missing_lib.display()),
    )
    .unwrap();
    let out = cmd(&home)
        .args(["archive", "set"])
        .arg(&archive)
        .output()
        .unwrap();
    assert!(out.status.success(), "stderr: {}", stderr(&out));

    // Additional remembered libraries in browser/library-path.txt, paths.json, lan-server.json,
    // and lan-library.txt are ALL checked.
    let browser_lib = td.path().join("lib-browser");
    let paths_lib = td.path().join("lib-paths");
    let server_lib = td.path().join("lib-server");
    let lan_lib = td.path().join("lib-lan");
    for dir in [&browser_lib, &paths_lib, &server_lib, &lan_lib] {
        fs::create_dir_all(dir.join("child")).unwrap();
    }
    fs::create_dir_all(home.join("browser")).unwrap();
    fs::write(
        home.join("browser").join("library-path.txt"),
        format!("{}\n", browser_lib.display()),
    )
    .unwrap();
    fs::write(
        home.join("paths.json"),
        serde_json::to_vec(&json!({ "library": paths_lib.to_string_lossy() })).unwrap(),
    )
    .unwrap();
    fs::write(
        home.join("lan-server.json"),
        serde_json::to_vec(&json!({ "library": server_lib.to_string_lossy() })).unwrap(),
    )
    .unwrap();
    fs::write(
        home.join("lan-library.txt"),
        format!("{}\n", lan_lib.display()),
    )
    .unwrap();

    for forbidden in [
        browser_lib.join("child"),
        paths_lib.join("child"),
        server_lib.join("child"),
        lan_lib.join("child"),
    ] {
        let out = cmd(&home)
            .args(["archive", "set"])
            .arg(&forbidden)
            .output()
            .unwrap();
        assert!(
            !out.status.success(),
            "expected refusal for remembered library child {}",
            forbidden.display()
        );
    }
}

#[test]
fn refuses_corrupt_record_without_overwriting() {
    let td = TempDir::new().unwrap();
    let home = td.path().join("data");
    let lib = td.path().join("library");
    let archive = td.path().join("archive");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&lib).unwrap();
    fs::create_dir_all(&archive).unwrap();

    let roles_file = home.join("device-roles.json");
    for bad in ["{not valid json", "[1, 2, 3]"] {
        fs::write(&roles_file, bad).unwrap();

        let show_out = cmd(&home).args(["archive", "show"]).output().unwrap();
        assert!(!show_out.status.success());

        let set_out = cmd(&home)
            .env("ALBUMEN_LIBRARY", &lib)
            .args(["archive", "set"])
            .arg(&archive)
            .output()
            .unwrap();
        assert!(!set_out.status.success());
        assert_eq!(fs::read_to_string(&roles_file).unwrap(), bad);

        let off_out = cmd(&home).args(["archive", "off"]).output().unwrap();
        assert!(!off_out.status.success());
        assert_eq!(fs::read_to_string(&roles_file).unwrap(), bad);
    }
}

#[test]
fn rejects_home_that_is_a_regular_file() {
    let td = TempDir::new().unwrap();
    let home = td.path().join("not-a-dir.txt");
    let lib = td.path().join("library");
    let archive = td.path().join("archive");
    fs::write(&home, "synthetic text\n").unwrap();
    fs::create_dir_all(&lib).unwrap();
    fs::create_dir_all(&archive).unwrap();

    let out = cmd(&home).args(["archive", "show"]).output().unwrap();
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("not a directory"),
        "stderr: {}",
        stderr(&out)
    );

    let out = cmd(&home)
        .env("ALBUMEN_LIBRARY", &lib)
        .args(["archive", "set"])
        .arg(&archive)
        .output()
        .unwrap();
    assert!(!out.status.success());
}

#[test]
fn concurrent_cli_processes_serialize_updates_and_versions() {
    let td = TempDir::new().unwrap();
    let home = td.path().join("data");
    let lib = td.path().join("library");
    let archive_a = td.path().join("archive-a");
    let archive_b = td.path().join("archive-b");
    fs::create_dir_all(&lib).unwrap();
    fs::create_dir_all(&archive_a).unwrap();
    fs::create_dir_all(&archive_b).unwrap();

    fs::create_dir_all(&home).unwrap();
    let total_updates: u64 = 8;
    let mut children = Vec::new();
    for i in 0..total_updates {
        let mut c = cmd(&home);
        c.env("ALBUMEN_LIBRARY", &lib);
        match i % 3 {
            0 => {
                c.args(["archive", "set"]).arg(&archive_a);
            }
            1 => {
                c.args(["archive", "set"]).arg(&archive_b);
            }
            _ => {
                c.args(["archive", "off"]);
            }
        }
        c.stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        children.push(c.spawn().unwrap());
    }

    for child in children {
        let out = child.wait_with_output().unwrap();
        assert!(
            out.status.success(),
            "concurrent CLI failed: {}",
            stderr(&out)
        );
    }

    let saved = read_json(&home.join("device-roles.json"));
    assert!(saved.is_object());
    let dir = saved["archive_directory"].as_str().unwrap();
    assert!(
        dir == canonical_saved(&archive_a) || dir == canonical_saved(&archive_b),
        "unexpected archive_directory: {dir}"
    );

    let host_id = local_device_id(&home);
    let versions = read_json(&home.join("device-role-versions.json"));
    assert_eq!(versions[&host_id], json!(total_updates));
}

#[cfg(unix)]
#[test]
fn rejects_symlinks_pointing_into_library_or_data() {
    use std::os::unix::fs::symlink;

    let td = TempDir::new().unwrap();
    let home = td.path().join("data");
    let lib = td.path().join("library");
    let lib_sub = lib.join("sub");
    let external = td.path().join("external-target");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&lib_sub).unwrap();
    fs::create_dir_all(&external).unwrap();

    let link_to_lib = td.path().join("link-lib");
    let link_to_lib_sub = td.path().join("link-lib-sub");
    let link_to_home = td.path().join("link-home");
    let link_to_external = td.path().join("link-external");
    symlink(&lib, &link_to_lib).unwrap();
    symlink(&lib_sub, &link_to_lib_sub).unwrap();
    symlink(&home, &link_to_home).unwrap();
    symlink(&external, &link_to_external).unwrap();

    // A symlink to the library itself names the library, which can be the archive.
    for forbidden in [&link_to_lib_sub, &link_to_home] {
        let out = cmd(&home)
            .env("ALBUMEN_LIBRARY", &lib)
            .args(["archive", "set"])
            .arg(forbidden)
            .output()
            .unwrap();
        assert!(
            !out.status.success(),
            "expected symlink refusal for {}",
            forbidden.display()
        );
    }

    // Symlink to a valid external folder is allowed and saved as the canonical target.
    let out = cmd(&home)
        .env("ALBUMEN_LIBRARY", &lib)
        .args(["archive", "set"])
        .arg(&link_to_external)
        .output()
        .unwrap();
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let saved = read_json(&home.join("device-roles.json"));
    assert_eq!(
        saved["archive_directory"],
        json!(canonical_saved(&external))
    );
}

#[cfg(unix)]
#[test]
fn rejects_read_only_archive_directory_without_touching_it() {
    use std::os::unix::fs::PermissionsExt;

    if unsafe { libc::geteuid() } == 0 {
        return;
    }

    let td = TempDir::new().unwrap();
    let home = td.path().join("data");
    let lib = td.path().join("library");
    let archive = td.path().join("readonly-archive");
    fs::create_dir_all(&lib).unwrap();
    fs::create_dir_all(&archive).unwrap();

    let original_mode = fs::metadata(&archive).unwrap().permissions().mode();
    fs::set_permissions(&archive, fs::Permissions::from_mode(0o555)).unwrap();

    let out = cmd(&home)
        .env("ALBUMEN_LIBRARY", &lib)
        .args(["archive", "set"])
        .arg(&archive)
        .output()
        .unwrap();

    // Restore permissions before assertions so TempDir cleanup always succeeds.
    fs::set_permissions(&archive, fs::Permissions::from_mode(original_mode)).unwrap();

    assert!(!out.status.success(), "expected read-only archive to fail");
    assert!(
        stderr(&out).contains("not writable"),
        "stderr: {}",
        stderr(&out)
    );
    assert!(fs::read_dir(&archive).unwrap().next().is_none());
    assert!(!home.exists());
}

fn http(port: u16, method: &str, path: &str, token: &str, body: Option<&Value>) -> (u16, Value) {
    use std::io::{Read, Write};
    let mut stream = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream
        .set_read_timeout(Some(std::time::Duration::from_secs(5)))
        .unwrap();
    let body = body.map(Value::to_string).unwrap_or_default();
    write!(
        stream,
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    let (head, body) = response.split_once("\r\n\r\n").unwrap();
    let status = head.split_whitespace().nth(1).unwrap().parse().unwrap();
    (status, serde_json::from_str(body).unwrap_or(Value::Null))
}

#[test]
fn running_server_shows_cli_changes_and_serializes_app_changes() {
    let td = TempDir::new().unwrap();
    let home = td.path().join("data");
    let lib = td.path().join("library");
    let archive = td.path().join("archive");
    fs::create_dir_all(lib.join("inside")).unwrap();
    fs::create_dir_all(&archive).unwrap();

    let mut options = albumen_mcp::lan::LanOptions::testing(vec![]);
    options.loopback = true;
    let mut server = albumen_mcp::lan::start(&lib, &home, options).unwrap();
    let port = server.port;
    let token = server.admin_token.clone();
    let id = local_device_id(&home);

    // The server recorded its library; the command needs only ALBUMEN_HOME.
    let refused = cmd(&home)
        .args(["archive", "set"])
        .arg(lib.join("inside"))
        .output()
        .unwrap();
    assert!(!refused.status.success());
    assert!(stderr(&refused).contains("library"), "{}", stderr(&refused));

    let (status, initial) = http(port, "GET", "/v1/devices", &token, None);
    assert_eq!(status, 200);
    let old_version = initial["device"]["roles_version"].as_u64().unwrap();

    let set = cmd(&home)
        .args(["archive", "set"])
        .arg(&archive)
        .output()
        .unwrap();
    assert!(set.status.success(), "{}", stderr(&set));
    let (_, shown) = http(port, "GET", "/v1/devices", &token, None);
    assert_eq!(shown["device"]["roles"]["archive"], json!(true));
    assert_eq!(
        shown["device"]["archive_directory"],
        json!(canonical_saved(&archive))
    );

    // An app that loaded the settings before the command gets a conflict.
    let (status, _) = http(
        port,
        "POST",
        "/v1/devices/roles",
        &token,
        Some(&json!({
            "device_id": id,
            "base_version": old_version,
            "roles": {"archive": false}
        })),
    );
    assert_eq!(status, 409);

    let off = cmd(&home).args(["archive", "off"]).output().unwrap();
    assert!(off.status.success(), "{}", stderr(&off));
    let (_, shown) = http(port, "GET", "/v1/devices", &token, None);
    assert_eq!(shown["device"]["roles"]["archive"], json!(false));

    // An app edit and command-line edits at the same time all persist their
    // independent fields.
    let (_, before) = http(port, "GET", "/v1/devices", &token, None);
    let before_version = before["device"]["roles_version"].as_u64().unwrap();
    let rounds = 5;
    std::thread::scope(|scope| {
        scope.spawn(|| {
            for _ in 0..rounds {
                let (status, body) = http(
                    port,
                    "POST",
                    "/v1/devices/roles",
                    &token,
                    Some(&json!({"device_id": id, "device_name": "Shared NAS"})),
                );
                assert_eq!(status, 200, "{body}");
            }
        });
        scope.spawn(|| {
            for _ in 0..rounds {
                let out = cmd(&home)
                    .args(["archive", "set"])
                    .arg(&archive)
                    .output()
                    .unwrap();
                assert!(out.status.success(), "{}", stderr(&out));
            }
        });
    });
    let (_, after) = http(port, "GET", "/v1/devices", &token, None);
    assert_eq!(after["device"]["device_name"], json!("Shared NAS"));
    assert_eq!(after["device"]["roles"]["archive"], json!(true));
    assert_eq!(
        after["device"]["archive_directory"],
        json!(canonical_saved(&archive))
    );
    assert_eq!(
        after["device"]["roles_version"].as_u64().unwrap(),
        before_version + 2 * rounds as u64
    );

    // App changes are visible to the command as well.
    let (status, _) = http(
        port,
        "POST",
        "/v1/devices/roles",
        &token,
        Some(&json!({"device_id": id, "roles": {"archive": false}})),
    );
    assert_eq!(status, 200);
    let show = cmd(&home).args(["archive", "show"]).output().unwrap();
    assert!(stdout(&show).contains("Archive location is off."));

    // The served library is still remembered after the server stops.
    server.shutdown();
    let refused = cmd(&home)
        .args(["archive", "set"])
        .arg(&lib)
        .output()
        .unwrap();
    // The served library itself is allowed as the archive.
    assert!(
        refused.status.success(),
        "{}",
        String::from_utf8_lossy(&refused.stderr)
    );
    assert!(fs::read_dir(&archive).unwrap().next().is_none());
    assert_eq!(fs::read_dir(&lib).unwrap().count(), 1);
}

#[test]
fn rejects_parent_folders_and_off_does_not_create_or_depend_on_library_hints() {
    let td = TempDir::new().unwrap();
    let parent = td.path().join("parent");
    let lib = parent.join("2026");
    let archive = td.path().join("archive");
    let home = td.path().join("data");
    fs::create_dir_all(&lib).unwrap();
    fs::create_dir_all(&archive).unwrap();

    let off = cmd(&home).args(["archive", "off"]).output().unwrap();
    assert!(off.status.success(), "{}", stderr(&off));
    assert!(!home.exists(), "off must not create a data folder");

    let out = cmd(&home)
        .env("ALBUMEN_LIBRARY", &lib)
        .args(["archive", "set"])
        .arg(&parent)
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("contains the library"),
        "{}",
        stderr(&out)
    );

    let out = cmd(&home)
        .env("ALBUMEN_LIBRARY", &lib)
        .args(["archive", "set"])
        .arg(&archive)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));

    let out = cmd(&home)
        .env("ALBUMEN_LIBRARY", &lib)
        .args(["archive", "set"])
        .arg(td.path())
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(stderr(&out).contains("data folder"), "{}", stderr(&out));

    fs::write(home.join("paths.json"), "{damaged").unwrap();
    let refused = cmd(&home)
        .env("ALBUMEN_LIBRARY", &lib)
        .args(["archive", "set"])
        .arg(&archive)
        .output()
        .unwrap();
    assert!(!refused.status.success());

    let off = cmd(&home).args(["archive", "off"]).output().unwrap();
    assert!(off.status.success(), "{}", stderr(&off));
    assert_eq!(
        read_json(&home.join("device-roles.json"))["archive"],
        json!(false)
    );
}
