// SPDX-License-Identifier: Apache-2.0

//! The app and an agent share one library and one data folder.
//! An agent read sees the import the app recorded.

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;

use albumen_ingest::sha256_hex;
use albumen_mcp::Library;
use serde_json::{json, Value};

static ENV_LOCK: Mutex<()> = Mutex::new(());

#[test]
fn an_agent_reads_the_import_the_app_recorded() {
    let _lock = ENV_LOCK.lock().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let library = dir.path().join("library");
    let source = dir.path().join("source");
    fs::create_dir(&home).unwrap();
    fs::create_dir(&library).unwrap();
    fs::create_dir(&source).unwrap();
    fs::write(source.join("note.txt"), b"synthetic-agent-library\n").unwrap();
    let sha = sha256_hex(&source.join("note.txt")).unwrap();
    std::env::set_var("ALBUMEN_HOME", &home);

    let app = Library::new(library.clone(), false, false, true, None).unwrap();
    let imported = app
        .call(
            "import",
            &json!({
                "from": source,
                "kind": "folder",
                "contributor": "app",
                "to": library,
            }),
        )
        .unwrap();
    assert_eq!(imported["applied"], true, "{imported}");

    let mut agent = Client::start(&library, &home);
    agent.handshake();
    let read = agent.tool(2, "provenance", json!({"sha256": sha}));
    let rows = read["rows"].as_array().unwrap_or_else(|| panic!("{read}"));
    assert!(rows.iter().any(|row| row["sha256"] == sha), "{read}");
    let listed = agent.tool(3, "browse", json!({}));
    let paths = listed["files"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| item["path"].as_str())
        .collect::<Vec<_>>();
    assert!(
        paths.iter().any(|path| path.ends_with("note.txt")),
        "{listed}"
    );
    agent.close();
    std::env::remove_var("ALBUMEN_HOME");
}

struct Client {
    child: Child,
    stdin: std::process::ChildStdin,
    stdout: BufReader<std::process::ChildStdout>,
}

impl Client {
    fn start(library: &Path, home: &Path) -> Self {
        let mut command = Command::new(env!("CARGO_BIN_EXE_albumen-mcp"));
        command
            .arg("--library")
            .arg(library)
            .env("ALBUMEN_HOME", home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = command.spawn().unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        Self {
            child,
            stdin,
            stdout,
        }
    }

    fn handshake(&mut self) {
        self.request(
            1,
            "initialize",
            json!({
                "protocolVersion": "2024-11-05",
                "capabilities": {},
                "clientInfo": {"name": "albumen-agent", "version": "0"}
            }),
        );
        self.notify("notifications/initialized");
    }

    fn tool(&mut self, id: i64, name: &str, arguments: Value) -> Value {
        let result = self.request(
            id,
            "tools/call",
            json!({"name": name, "arguments": arguments}),
        );
        let text = result["content"][0]["text"].as_str().unwrap_or("{}");
        serde_json::from_str(text).unwrap_or(result)
    }

    fn request(&mut self, id: i64, method: &str, params: Value) -> Value {
        write_message(
            &mut self.stdin,
            &json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}),
        );
        let message = read_message(&mut self.stdout);
        assert_eq!(message["id"], id, "{message}");
        assert!(message.get("error").is_none(), "{message}");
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
        let status = self.child.wait().unwrap();
        assert!(status.success(), "{status}");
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
        assert!(input.read_line(&mut line).unwrap() > 0);
        if line == "\n" || line == "\r\n" {
            break;
        }
        if let Some((name, value)) = line.trim().split_once(':') {
            if name.eq_ignore_ascii_case("content-length") {
                length = Some(value.trim().parse::<usize>().unwrap());
            }
        }
    }
    let mut body = vec![0u8; length.unwrap()];
    input.read_exact(&mut body).unwrap();
    serde_json::from_slice(&body).unwrap()
}
