// SPDX-License-Identifier: Apache-2.0

//! Drives `albumen-mcp` as an MCP client over stdio.

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use albumen_ingest::{parse_manifest, verify_tree, S3Config, S3Store};
use serde_json::{json, Value};

struct Client {
    child: Child,
    stdin: std::process::ChildStdin,
    stdout: BufReader<std::process::ChildStdout>,
    _home: tempfile::TempDir,
}

impl Client {
    fn start(library: &Path, extra: &[&str]) -> Self {
        let home = tempfile::tempdir().unwrap();
        let mut command = Command::new(env!("CARGO_BIN_EXE_albumen-mcp"));
        command
            .arg("--library")
            .arg(library)
            .args(extra)
            .env("ALBUMEN_HOME", home.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        let mut child = command.spawn().expect("spawn albumen-mcp");
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        Self {
            child,
            stdin,
            stdout,
            _home: home,
        }
    }

    fn request(&mut self, id: i64, method: &str, params: Value) -> Value {
        write_message(
            &mut self.stdin,
            &json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}),
        );
        let message = read_message(&mut self.stdout);
        assert_eq!(message["id"], id, "{message}");
        assert!(message.get("error").is_none(), "rpc error: {message}");
        message["result"].clone()
    }

    fn notify(&mut self, method: &str) {
        write_message(
            &mut self.stdin,
            &json!({"jsonrpc": "2.0", "method": method}),
        );
    }

    fn close(mut self) {
        drop(self.stdin);
        let status = self.child.wait().expect("wait for albumen-mcp");
        assert!(status.success(), "server exited {status}");
    }
}

fn write_message(out: &mut impl Write, message: &Value) {
    let body = serde_json::to_vec(message).unwrap();
    write!(out, "Content-Length: {}\r\n\r\n", body.len()).unwrap();
    out.write_all(&body).unwrap();
    out.flush().unwrap();
}

fn read_message(input: &mut impl BufRead) -> Value {
    let mut length = None;
    loop {
        let mut line = String::new();
        let read = input.read_line(&mut line).unwrap();
        assert!(read > 0, "server closed stdout");
        if line == "\n" || line == "\r\n" {
            break;
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if let Some((name, value)) = trimmed.split_once(':') {
            if name.eq_ignore_ascii_case("content-length") {
                length = Some(value.trim().parse::<usize>().unwrap());
            }
        }
    }
    let length = length.expect("Content-Length");
    let mut body = vec![0u8; length];
    input.read_exact(&mut body).unwrap();
    serde_json::from_slice(&body).unwrap()
}

fn handshake(client: &mut Client) {
    let early = {
        write_message(
            &mut client.stdin,
            &json!({"jsonrpc": "2.0", "id": 0, "method": "tools/list"}),
        );
        read_message(&mut client.stdout)
    };
    assert_eq!(early["error"]["code"], -32600, "{early}");

    let init = client.request(
        1,
        "initialize",
        json!({
            "protocolVersion": "2024-11-05",
            "capabilities": {},
            "clientInfo": {"name": "albumen-test", "version": "0.0.1"}
        }),
    );
    assert_eq!(init["protocolVersion"], "2024-11-05");
    assert_eq!(init["serverInfo"]["name"], "albumen-mcp");
    client.notify("notifications/initialized");
}

fn skip_without_exiftool() -> bool {
    !matches!(
        albumen_ingest::exiftool_gate(),
        albumen_ingest::ExiftoolGate::Run
    )
}

fn assert_no_removed_tool(names: &[String]) {
    for name in names {
        let lower = name.to_lowercase();
        assert!(!lower.contains("delete"), "{name}");
        assert!(
            name != "remove" && name != "unlink" && name != "move" && name != "quarantine",
            "{name}"
        );
    }
}

fn tool_names(result: &Value) -> Vec<String> {
    result["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap().to_string())
        .collect()
}

fn tool_body(result: &Value) -> (bool, Value) {
    let is_error = result["isError"].as_bool().unwrap();
    let text = result["content"][0]["text"].as_str().unwrap();
    let parsed = if is_error {
        Value::String(text.to_string())
    } else {
        serde_json::from_str(text).unwrap_or(Value::String(text.to_string()))
    };
    (is_error, parsed)
}

fn snapshot(path: &Path) -> (Vec<u8>, SystemTime) {
    let meta = fs::metadata(path).unwrap();
    (fs::read(path).unwrap(), meta.modified().unwrap())
}

#[test]
fn version_flag_prints_without_a_library() {
    let output = Command::new(env!("CARGO_BIN_EXE_albumen-mcp"))
        .arg("--version")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("albumen-mcp"), "{text}");
    assert!(text.contains("0.1.1"), "{text}");
}

#[test]
fn read_only_server_has_no_write_or_delete_tool() {
    let fixtures = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../fixtures");
    let jpeg = snapshot(&fixtures.join("aae/IMG_0008.jpg"));
    let sidecar = snapshot(&fixtures.join("aae/IMG_0008.aae"));
    let mut client = Client::start(&fixtures, &[]);
    handshake(&mut client);
    let names = tool_names(&client.request(2, "tools/list", json!({})));
    assert!(names.iter().any(|name| name == "browse"));
    assert!(names.iter().any(|name| name == "diagnostics"));
    assert!(!names
        .iter()
        .any(|name| name == "export" || name == "upload"));
    assert_no_removed_tool(&names);
    for tool in client.request(3, "tools/list", json!({}))["tools"]
        .as_array()
        .unwrap()
    {
        let blob = tool.to_string();
        assert!(!blob.to_lowercase().contains("delete"));
    }

    let (is_error, body) = tool_body(&client.request(
        4,
        "tools/call",
        json!({"name": "search", "arguments": {"query": "IMG_0008"}}),
    ));
    assert!(!is_error, "{body}");
    let paths = body["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|file| file["path"].as_str().unwrap().to_string())
        .collect::<Vec<_>>();
    assert!(paths.contains(&"aae/IMG_0008.jpg".to_string()), "{paths:?}");
    assert!(paths.contains(&"aae/IMG_0008.aae".to_string()), "{paths:?}");

    let (is_error, body) = tool_body(&client.request(
        5,
        "tools/call",
        json!({"name": "browse", "arguments": {"prefix": "aae", "limit": 10}}),
    ));
    assert!(!is_error, "{body}");
    assert!(body["files"].as_array().unwrap().len() >= 2);

    let dest = tempfile::tempdir().unwrap();
    let export_to = dest.path().join("out");
    let (is_error, body) = tool_body(&client.request(
        6,
        "tools/call",
        json!({"name": "export", "arguments": {"to": export_to.display().to_string()}}),
    ));
    assert!(is_error, "{body}");
    assert!(body.as_str().unwrap().contains("export is disabled"));
    assert!(!export_to.exists());

    let (is_error, body) = tool_body(&client.request(
        7,
        "tools/call",
        json!({"name": "delete", "arguments": {"path": "aae/IMG_0008.jpg"}}),
    ));
    assert!(is_error, "{body}");
    assert!(body.as_str().unwrap().contains("no delete tool"));
    assert_eq!(snapshot(&fixtures.join("aae/IMG_0008.jpg")), jpeg);
    assert_eq!(snapshot(&fixtures.join("aae/IMG_0008.aae")), sidecar);
    client.close();
}

#[test]
fn enabled_upload_and_export_copy_verify_without_touching_sources() {
    let root = tempfile::tempdir().unwrap();
    let library = root.path().join("library");
    fs::create_dir(&library).unwrap();
    fs::create_dir(library.join("trip")).unwrap();
    fs::write(library.join("trip/IMG_0001.jpg"), b"jpeg-bytes").unwrap();
    fs::write(library.join("trip/IMG_0001.xmp"), b"<xmp/>").unwrap();
    let kept = snapshot(&library.join("trip/IMG_0001.jpg"));

    let outside = root.path().join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("photo.jpg"), b"still").unwrap();
    fs::write(outside.join("photo.xmp"), b"sidecar").unwrap();
    let source_jpeg = snapshot(&outside.join("photo.jpg"));
    let source_xmp = snapshot(&outside.join("photo.xmp"));

    let dest = root.path().join("export");
    fs::create_dir(&dest).unwrap();
    let mut client = Client::start(
        &library,
        &[
            "--enable-export",
            "--enable-upload",
            "--apply",
            "--destination",
            dest.to_str().unwrap(),
        ],
    );
    handshake(&mut client);
    let names = tool_names(&client.request(2, "tools/list", json!({})));
    assert!(names.iter().any(|name| name == "export"));
    assert!(names.iter().any(|name| name == "upload"));
    assert_no_removed_tool(&names);

    fs::write(dest.join("photo.xmp"), b"occupied").unwrap();
    let (is_error, body) = tool_body(&client.request(
        3,
        "tools/call",
        json!({"name": "upload", "arguments": {"path": outside.join("photo.jpg").display().to_string()}}),
    ));
    assert!(is_error, "{body}");
    assert!(!library.join("photo.jpg").exists());
    assert!(!dest.join("photo.jpg").exists());
    assert_eq!(fs::read(dest.join("photo.xmp")).unwrap(), b"occupied");
    assert_eq!(snapshot(&outside.join("photo.jpg")), source_jpeg);
    assert_eq!(snapshot(&outside.join("photo.xmp")), source_xmp);
    fs::remove_file(dest.join("photo.xmp")).unwrap();

    let (is_error, body) = tool_body(&client.request(
        4,
        "tools/call",
        json!({"name": "upload", "arguments": {"path": outside.join("photo.jpg").display().to_string()}}),
    ));
    assert!(!is_error, "{body}");
    let uploaded: Vec<_> = body["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|file| file["filename"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(
        uploaded,
        vec!["photo.jpg".to_string(), "photo.xmp".to_string()]
    );
    assert_eq!(fs::read(dest.join("photo.jpg")).unwrap(), b"still");
    assert_eq!(fs::read(dest.join("photo.xmp")).unwrap(), b"sidecar");
    assert!(!library.join("photo.jpg").exists());
    assert_eq!(snapshot(&outside.join("photo.jpg")), source_jpeg);
    assert_eq!(snapshot(&outside.join("photo.xmp")), source_xmp);
    assert_eq!(snapshot(&library.join("trip/IMG_0001.jpg")), kept);

    let (is_error, body) = tool_body(&client.request(
        5,
        "tools/call",
        json!({"name": "upload", "arguments": {"path": outside.join("photo.jpg").display().to_string()}}),
    ));
    assert!(is_error, "{body}");
    assert!(body.as_str().unwrap().contains("refusing to overwrite"));
    assert_eq!(fs::read(dest.join("photo.jpg")).unwrap(), b"still");
    assert!(!library.join("photo.jpg").exists());
    assert_eq!(snapshot(&outside.join("photo.jpg")), source_jpeg);

    let (is_error, body) = tool_body(&client.request(
        6,
        "tools/call",
        json!({"name": "export", "arguments": {"to": dest.display().to_string()}}),
    ));
    assert!(!is_error, "{body}");
    assert_eq!(
        fs::read(dest.join("trip/IMG_0001.jpg")).unwrap(),
        b"jpeg-bytes"
    );
    assert_eq!(fs::read(dest.join("photo.xmp")).unwrap(), b"sidecar");
    assert!(dest.join("ALBUMEN-MANIFEST.txt").is_file());
    assert_eq!(snapshot(&library.join("trip/IMG_0001.jpg")), kept);
    assert_eq!(snapshot(&outside.join("photo.jpg")), source_jpeg);

    let exported_mtime = fs::metadata(dest.join("trip/IMG_0001.jpg"))
        .unwrap()
        .modified()
        .unwrap();
    let (is_error, body) = tool_body(&client.request(
        7,
        "tools/call",
        json!({"name": "export", "arguments": {"to": dest.display().to_string()}}),
    ));
    assert!(!is_error, "{body}");
    assert_eq!(
        fs::metadata(dest.join("trip/IMG_0001.jpg"))
            .unwrap()
            .modified()
            .unwrap(),
        exported_mtime
    );

    let mut tampered = fs::read(dest.join("trip/IMG_0001.jpg")).unwrap();
    tampered[0] ^= 0xff;
    fs::write(dest.join("trip/IMG_0001.jpg"), &tampered).unwrap();
    let (is_error, body) = tool_body(&client.request(
        8,
        "tools/call",
        json!({"name": "export", "arguments": {"to": dest.display().to_string()}}),
    ));
    assert!(is_error, "{body}");
    assert!(body.as_str().unwrap().contains("refusing to overwrite"));
    assert_eq!(fs::read(dest.join("trip/IMG_0001.jpg")).unwrap(), tampered);
    assert_eq!(snapshot(&library.join("trip/IMG_0001.jpg")), kept);
    client.close();
}

#[test]
fn enabled_export_to_s3_verifies_and_leaves_the_library() {
    if std::env::var("ALBUMEN_S3_UNAVAILABLE").ok().as_deref() == Some("1")
        || std::env::var("ALBUMEN_S3_ENDPOINT")
            .ok()
            .filter(|value| !value.trim().is_empty())
            .is_none()
    {
        eprintln!("skipping S3: ALBUMEN_S3_ENDPOINT is not set");
        return;
    }
    if std::env::var("ALBUMEN_S3_ENDPOINT").is_err() {
        eprintln!(
            "skipping S3 export: ALBUMEN_S3_ENDPOINT is unset. Run scripts/with-minio.sh cargo test --locked"
        );
        return;
    }
    let bucket = std::env::var("ALBUMEN_S3_BUCKET").expect("ALBUMEN_S3_BUCKET");
    let root = tempfile::tempdir().unwrap();
    let library = root.path().join("library");
    fs::create_dir(&library).unwrap();
    fs::write(library.join("frame.jpg"), b"frame").unwrap();
    let kept = snapshot(&library.join("frame.jpg"));
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let prefix = format!("mcp-{nanos}-{}", std::process::id());
    let to = format!("s3://{bucket}/{prefix}");
    let manifest = root.path().join("manifest.txt");

    let destination = root.path().join("destination");
    fs::create_dir(&destination).unwrap();
    let mut client = Client::start(
        &library,
        &[
            "--enable-export",
            "--execute",
            "--destination",
            destination.to_str().unwrap(),
        ],
    );
    handshake(&mut client);
    let names = tool_names(&client.request(2, "tools/list", json!({})));
    // --enable-export adds the export tools to the read set. It does not
    // replace that set, and it does not turn on upload.
    assert!(names.iter().any(|name| name == "browse"), "{names:?}");
    assert!(names.iter().any(|name| name == "ledger"), "{names:?}");
    assert!(names.iter().any(|name| name == "search"), "{names:?}");
    assert!(names.iter().any(|name| name == "thumbnail"), "{names:?}");
    assert!(names.iter().any(|name| name == "export"), "{names:?}");
    assert!(names.iter().any(|name| name == "export_pdf"), "{names:?}");
    assert!(
        names.iter().any(|name| name == "export_selection"),
        "{names:?}"
    );
    assert!(!names.iter().any(|name| name == "upload"), "{names:?}");
    assert_no_removed_tool(&names);
    let (is_error, body) = tool_body(&client.request(
        3,
        "tools/call",
        json!({
            "name": "export",
            "arguments": {"to": to, "manifest": manifest.display().to_string()}
        }),
    ));
    assert!(!is_error, "{body}");
    assert_eq!(body["files"], 1);
    let entries = parse_manifest(&fs::read_to_string(&manifest).unwrap()).unwrap();
    let mut config = S3Config::from_env().unwrap();
    config.bucket = bucket;
    config.prefix = prefix;
    let store = S3Store::connect(config).unwrap();
    verify_tree(&entries, &store, &[]).unwrap();
    assert_eq!(snapshot(&library.join("frame.jpg")), kept);

    let (is_error, body) = tool_body(&client.request(
        4,
        "tools/call",
        json!({"name": "upload", "arguments": {"path": library.join("frame.jpg").display().to_string()}}),
    ));
    assert!(is_error, "{body}");
    assert!(body.as_str().unwrap().contains("upload is disabled"));
    assert_eq!(snapshot(&library.join("frame.jpg")), kept);
    client.close();
}

#[test]
fn metadata_search_reads_files_and_sidecars_without_writing() {
    if skip_without_exiftool() {
        return;
    }
    let fixtures = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../fixtures");
    let sums = fs::read_to_string(fixtures.join("SHA256SUMS")).unwrap();
    let before = snapshot(&fixtures.join("jpeg-gps/IMG_0001.jpg"));
    let mut client = Client::start(&fixtures, &[]);
    handshake(&mut client);

    let (is_error, body) =
        tool_body(&client.request(2, "tools/call", json!({"name": "search", "arguments": {}})));
    assert!(is_error, "{body}");

    let paths = search_paths(
        &mut client,
        3,
        json!({"captured_after": "2016-03-21", "captured_before": "2016-03-21"}),
    );
    assert!(paths.contains(&"xmp/IMG_0004.jpg".to_string()), "{paths:?}");
    assert!(paths.contains(&"xmp/IMG_0004.xmp".to_string()), "{paths:?}");
    assert!(
        !paths.iter().any(|path| path.contains("IMG_0001")),
        "{paths:?}"
    );

    let paths = search_paths(&mut client, 4, json!({"camera": "Synthetic DNG"}));
    assert_eq!(paths, vec!["raw-jpeg/IMG_0003.dng".to_string()]);

    let (is_error, body) = tool_body(&client.request(
        5,
        "tools/call",
        json!({"name": "search", "arguments": {"gps": {"south": 37.0, "north": 38.0, "west": -123.0, "east": -122.0}}}),
    ));
    assert!(!is_error, "{body}");
    let sf = body["files"].as_array().unwrap();
    let sf_paths: Vec<_> = sf
        .iter()
        .map(|file| file["path"].as_str().unwrap())
        .collect();
    assert_eq!(sf_paths, vec!["iptc/IMG_0010.jpg", "jpeg-gps/IMG_0001.jpg"]);
    for file in sf {
        assert_eq!(file["longitude"], -122.4783);
        assert!(file["keywords"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item == "cc0"));
    }

    let paths = search_paths(
        &mut client,
        6,
        json!({"gps": {"south": 36.0, "north": 37.0, "west": -116.0, "east": -115.0}}),
    );
    assert_eq!(paths, vec!["raw-jpeg/IMG_0003.jpg".to_string()]);

    let paths = search_paths(
        &mut client,
        7,
        json!({"gps": {"south": 48.0, "north": 49.0, "west": 2.0, "east": 3.0}}),
    );
    assert!(
        paths.contains(&"heic/IMG_0002.heic".to_string()),
        "{paths:?}"
    );
    assert!(
        paths.contains(&"iptc/IMG_0011.heic".to_string()),
        "{paths:?}"
    );
    assert!(paths.contains(&"xmp/IMG_0004.jpg".to_string()), "{paths:?}");
    assert!(paths.contains(&"xmp/IMG_0004.xmp".to_string()), "{paths:?}");
    assert!(
        !paths.contains(&"jpeg-gps/IMG_0001.jpg".to_string()),
        "{paths:?}"
    );
    assert!(
        !paths.contains(&"iptc/IMG_0010.jpg".to_string()),
        "{paths:?}"
    );

    let paths = search_paths(&mut client, 8, json!({"keyword": "cc0"}));
    assert_eq!(
        paths,
        vec![
            "iptc/IMG_0010.jpg".to_string(),
            "iptc/IMG_0011.heic".to_string(),
            "jpeg-gps/IMG_0001.jpg".to_string(),
        ]
    );

    let paths = search_paths(&mut client, 9, json!({"caption": "sidecar fixture"}));
    assert!(paths.contains(&"xmp/IMG_0004.jpg".to_string()), "{paths:?}");
    assert!(paths.contains(&"xmp/IMG_0004.xmp".to_string()), "{paths:?}");

    let paths = search_paths(&mut client, 10, json!({"lens": "35mm"}));
    assert!(paths.is_empty(), "{paths:?}");

    let (is_error, body) = tool_body(&client.request(
        11,
        "tools/call",
        json!({"name": "search", "arguments": {"camera": "Albumen", "limit": 1}}),
    ));
    assert!(!is_error, "{body}");
    assert_eq!(body["files"].as_array().unwrap().len(), 1);
    assert!(body["truncated"].as_bool().unwrap());

    client.close();
    assert_eq!(snapshot(&fixtures.join("jpeg-gps/IMG_0001.jpg")), before);
    assert_eq!(
        fs::read_to_string(fixtures.join("SHA256SUMS")).unwrap(),
        sums
    );
}

#[test]
fn lens_and_keyword_search_reads_a_sidecar() {
    if skip_without_exiftool() {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let library = root.path();
    fs::write(library.join("IMG_0001.jpg"), b"jpeg-bytes").unwrap();
    fs::write(
        library.join("IMG_0001.xmp"),
        r#"<?xpacket begin="" id="W5M0MpCehiHzreSzNTczkc9d"?>
<x:xmpmeta xmlns:x="adobe:ns:meta/">
 <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <rdf:Description rdf:about=""
    xmlns:dc="http://purl.org/dc/elements/1.1/"
    xmlns:aux="http://ns.adobe.com/exif/1.0/aux/">
   <dc:subject><rdf:Bag><rdf:li>harbor</rdf:li></rdf:Bag></dc:subject>
   <aux:Lens>Fixture Lens 35mm</aux:Lens>
  </rdf:Description>
 </rdf:RDF>
</x:xmpmeta>
<?xpacket end="w"?>
"#,
    )
    .unwrap();
    let names_before = fs::read_dir(library)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect::<Vec<_>>();
    let mut client = Client::start(library, &[]);
    handshake(&mut client);
    let paths = search_paths(&mut client, 2, json!({"lens": "35mm"}));
    assert!(paths.contains(&"IMG_0001.jpg".to_string()), "{paths:?}");
    assert!(paths.contains(&"IMG_0001.xmp".to_string()), "{paths:?}");
    let paths = search_paths(&mut client, 3, json!({"keyword": "harbor"}));
    assert!(paths.contains(&"IMG_0001.jpg".to_string()), "{paths:?}");
    client.close();
    let names_after = fs::read_dir(library)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect::<Vec<_>>();
    assert_eq!(names_before.len(), names_after.len());
}

#[test]
fn write_flags_refuse_the_library_mount() {
    let root = tempfile::tempdir().unwrap();
    let library = root.path().join("library");
    let inside = library.join("nested");
    let separate = root.path().join("destination");
    fs::create_dir_all(&inside).unwrap();
    fs::create_dir(&separate).unwrap();
    let bin = env!("CARGO_BIN_EXE_albumen-mcp");
    for destination in [library.to_str().unwrap(), inside.to_str().unwrap()] {
        let output = Command::new(bin)
            .arg("--library")
            .arg(&library)
            .arg("--enable-upload")
            .arg("--destination")
            .arg(destination)
            .output()
            .unwrap();
        assert!(!output.status.success(), "{destination}");
        let err = String::from_utf8_lossy(&output.stderr);
        assert!(err.contains("refusing to start"), "{err}");
    }
    let missing = Command::new(bin)
        .arg("--library")
        .arg(&library)
        .arg("--enable-export")
        .output()
        .unwrap();
    assert!(!missing.status.success());
    assert!(String::from_utf8_lossy(&missing.stderr).contains("--destination"));
    let mut client = Client::start(
        &library,
        &[
            "--enable-export",
            "--destination",
            separate.to_str().unwrap(),
        ],
    );
    handshake(&mut client);
    client.close();
}

fn search_paths(client: &mut Client, id: i64, arguments: Value) -> Vec<String> {
    let (is_error, body) = tool_body(&client.request(
        id,
        "tools/call",
        json!({"name": "search", "arguments": arguments}),
    ));
    assert!(!is_error, "{body}");
    body["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|file| file["path"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn quarantine_is_unreachable_from_the_mcp_server() {
    let root = tempfile::tempdir().unwrap();
    let library = root.path().join("library");
    fs::create_dir(&library).unwrap();
    let source = library.join("IMG_0001.jpg");
    fs::write(&source, b"jpeg-bytes").unwrap();
    let kept = snapshot(&source);
    let trash = root.path().join("trash");

    let destination = root.path().join("destination");
    fs::create_dir(&destination).unwrap();
    let destination = destination.to_str().unwrap();
    let read_only: &[&str] = &[];
    let writing: &[&str] = &[
        "--enable-export",
        "--enable-upload",
        "--destination",
        destination,
    ];
    for extra in [read_only, writing] {
        let mut client = Client::start(&library, extra);
        handshake(&mut client);
        let names = tool_names(&client.request(2, "tools/list", json!({})));
        assert!(
            !names.iter().any(|name| name.contains("quarantine")),
            "{extra:?} offers {names:?}"
        );
        for (id, tool) in [(3, "quarantine"), (4, "copy_verify_quarantine")] {
            let (is_error, body) = tool_body(&client.request(
                id,
                "tools/call",
                json!({
                    "name": tool,
                    "arguments": {
                        "path": source.display().to_string(),
                        "trash": trash.display().to_string()
                    }
                }),
            ));
            assert!(is_error, "{extra:?} {tool}: {body}");
            assert!(
                body.as_str()
                    .unwrap()
                    .contains("copy_verify_quarantine is not a default path"),
                "{extra:?} {tool}: {body}"
            );
        }
        client.close();
        assert_eq!(snapshot(&source), kept);
        assert!(!trash.exists());
        assert!(source.is_file());
    }
}

#[test]
fn ledger_tool_lists_every_stored_file() {
    let root = tempfile::tempdir().unwrap();
    let library = root.path().join("library");
    fs::create_dir_all(library.join("members/ab")).unwrap();
    fs::write(library.join("note.txt"), b"note").unwrap();
    fs::write(library.join("members/ab/photo.jpg"), b"jpeg").unwrap();
    let before = snapshot(&library.join("note.txt"));

    let mut client = Client::start(&library, &[]);
    handshake(&mut client);
    let names = tool_names(&client.request(2, "tools/list", json!({})));
    assert!(names.iter().any(|name| name == "ledger"), "{names:?}");
    assert!(!names.iter().any(|name| name == "delete"));
    let (is_error, body) =
        tool_body(&client.request(3, "tools/call", json!({"name": "ledger", "arguments": {}})));
    assert!(!is_error, "{body}");
    let objects = body["objects"].as_array().unwrap();
    assert_eq!(body["object_count"], 2, "{body}");
    assert_eq!(objects.len(), 2, "{body}");
    let note = objects
        .iter()
        .find(|object| object["path"] == "note.txt")
        .unwrap();
    assert_eq!(note["bytes"], 4);
    assert_eq!(note["member"], Value::Null);
    assert_eq!(
        note["sha256"],
        "edb465624291e4053c6c5ea4b7eb320dec773e10a57d26b95dcf0564f8e310f8"
    );
    let photo = objects
        .iter()
        .find(|object| object["path"] == "members/ab/photo.jpg")
        .unwrap();
    assert_eq!(photo["member"], "ab");
    assert_eq!(photo["bytes"], 4);
    client.close();
    assert_eq!(snapshot(&library.join("note.txt")), before);
    assert!(!library.join("connections.jsonl").exists());
}
