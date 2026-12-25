// SPDX-License-Identifier: Apache-2.0

//! `albumen browse` opens the library in the browser on this computer.
//!
//! The listener is 127.0.0.1. A per-session token is required for the library
//! API. The page is embedded in the binary. Albumen writes its catalog,
//! thumbnails, and the remembered folder in the data folder. The photo folder
//! is only read.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use albumen_ingest::IngestError;
use albumen_mcp::browser::{self, FolderChoice};
use albumen_mcp::lan::{self, RunningLan};
use serde_json::{json, Value};

pub fn run(library: Option<PathBuf>, port: u16, open: bool) -> Result<(), IngestError> {
    let home = browser::data_home();
    let token = launch_secret();
    if let Some(path) = library {
        let path = browser::prepare(&home, &path).map_err(|message| store(&path, message))?;
        return serve_ready(path, &home, Some(port), &token, open, true);
    }
    if let Some(path) = browser::remembered(&home) {
        if let Ok(path) = browser::prepare(&home, &path) {
            return serve_ready(path, &home, Some(port), &token, open, true);
        }
    }
    let listener = TcpListener::bind(("127.0.0.1", port)).map_err(store_io)?;
    let bound = listener.local_addr().map_err(store_io)?.port();
    announce(bound, None, open);
    let path = serve_picker(listener, &home, &token)?;
    serve_ready(path, &home, Some(bound), &token, false, false)
}

fn serve_ready(
    library: PathBuf,
    home: &Path,
    port: Option<u16>,
    token: &str,
    open: bool,
    announce_url: bool,
) -> Result<(), IngestError> {
    let running = lan::start_browser(&library, home, port, token)
        .map_err(|message| store(&library, message))?;
    if announce_url {
        announce(running.port, Some(&library), open);
    }
    park(running);
    Ok(())
}

fn announce(port: u16, library: Option<&Path>, open: bool) {
    let url = format!("http://127.0.0.1:{port}/");
    // A reader that stops after the URL line (a launcher or a test) closes its
    // end of the pipe. A closed stdout must not stop the server, so a failed
    // write is ignored instead of ending the process.
    let mut stdout = std::io::stdout().lock();
    let _ = writeln!(stdout, "albumen browse: {url}");
    if let Some(library) = library {
        let _ = writeln!(
            stdout,
            "  library: {}",
            albumen_mcp::browser::simplified_path(&library.display().to_string())
        );
    } else {
        let _ = writeln!(stdout, "  library: waiting for a folder");
    }
    let _ = stdout.flush();
    drop(stdout);
    if open {
        open_browser(&url);
    }
}

fn park(running: RunningLan) {
    // Hold the server until this process leaves. A spurious wakeup parks again.
    let _keep = running;
    loop {
        std::thread::park();
    }
}

fn open_browser(url: &str) {
    if cfg!(target_os = "macos") {
        let _ = Command::new("open").arg(url).spawn();
        return;
    }
    if cfg!(windows) {
        let _ = Command::new("cmd").args(["/C", "start", "", url]).spawn();
        return;
    }
    let _ = Command::new("xdg-open").arg(url).spawn();
}

fn serve_picker(listener: TcpListener, home: &Path, token: &str) -> Result<PathBuf, IngestError> {
    for conn in listener.incoming() {
        let Ok(mut stream) = conn else {
            continue;
        };
        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
        if let Some(path) = handle_picker(&mut stream, home, token) {
            return Ok(path);
        }
    }
    Err(store_msg(
        "127.0.0.1",
        "the folder chooser stopped before a folder was chosen".to_string(),
    ))
}

fn handle_picker(stream: &mut TcpStream, home: &Path, token: &str) -> Option<PathBuf> {
    let request = read_request(stream)?;
    if !browser::host_is_local(header(&request.headers, "host")) {
        write_json(
            stream,
            403,
            &json!({"error": "this browser listens on this computer"}),
            "",
        );
        return None;
    }
    let route = request.path.trim_end_matches('/');
    let route = if route.is_empty() { "/" } else { route };
    if request.method == "GET" || request.method == "HEAD" {
        if route == "/browse/status" {
            if !authorized(&request.headers, token) {
                write_json(stream, 401, &json!({"error": "unauthorized"}), "");
                return None;
            }
            write_json(stream, 200, &json!({"ready": false}), "");
            return None;
        }
        if let Some((content_type, body, cookie)) = asset(route, token) {
            let extra = if cookie {
                cookie_line(token)
            } else {
                String::new()
            };
            write_bytes(
                stream,
                200,
                content_type,
                if request.method == "HEAD" { &[] } else { &body },
                &extra,
            );
            return None;
        }
        if route == "/favicon.ico" {
            write_bytes(stream, 204, "image/x-icon", &[], "");
            return None;
        }
        if route.starts_with("/v1/") {
            write_json(
                stream,
                409,
                &json!({"error": "Choose the folder that holds the photos."}),
                "",
            );
            return None;
        }
        write_json(stream, 404, &json!({"error": "not found"}), "");
        return None;
    }
    if request.method == "POST" && (route == "/browse/library" || route == "/browse/pick") {
        if !authorized(&request.headers, token) {
            write_json(stream, 401, &json!({"error": "unauthorized"}), "");
            return None;
        }
        if route == "/browse/pick" {
            let choice = browser::choose_folder();
            write_choice(stream, &choice);
            return None;
        }
        let value: Value = serde_json::from_slice(&request.body).unwrap_or(json!({}));
        let path = value.get("path").and_then(Value::as_str).unwrap_or("");
        if path.is_empty() {
            write_json(stream, 400, &json!({"error": "Type the folder path."}), "");
            return None;
        }
        match browser::prepare(home, Path::new(path)) {
            Ok(kept) => {
                write_json(stream, 200, &json!({"ok": true}), "");
                let _ = stream.flush();
                Some(kept)
            }
            Err(message) => {
                write_json(stream, 400, &json!({"error": message}), "");
                None
            }
        }
    } else {
        write_json(stream, 404, &json!({"error": "not found"}), "");
        None
    }
}

fn asset(route: &str, token: &str) -> Option<(&'static str, Vec<u8>, bool)> {
    match route {
        "/" | "/index.html" => Some(("text/html; charset=utf-8", browser::page(token), true)),
        "/browse.css" => Some((
            "text/css; charset=utf-8",
            browser::STYLES.as_bytes().to_vec(),
            false,
        )),
        "/browse.js" => Some((
            "text/javascript; charset=utf-8",
            browser::SCRIPT.as_bytes().to_vec(),
            false,
        )),
        _ => None,
    }
}

fn write_choice(stream: &mut TcpStream, choice: &FolderChoice) {
    let path = browser::simplified_path(&choice.path);
    write_json(
        stream,
        200,
        &json!({"path": path, "message": choice.message}),
        "",
    );
}

fn authorized(headers: &[(String, String)], token: &str) -> bool {
    presented(headers).is_some_and(|value| browser::same_token(token, &value))
}

fn presented(headers: &[(String, String)]) -> Option<String> {
    if let Some(value) = header(headers, "authorization") {
        let mut parts = value.split_whitespace();
        let scheme = parts.next().unwrap_or("");
        let token = parts.next().unwrap_or("");
        if scheme.eq_ignore_ascii_case("bearer") && parts.next().is_none() && !token.is_empty() {
            return Some(token.to_string());
        }
    }
    let raw = header(headers, "cookie")?;
    for part in raw.split(';') {
        if let Some(value) = part.trim().strip_prefix("albumen_session=") {
            if !value.is_empty() {
                return Some(value.to_string());
            }
        }
    }
    None
}

struct Request {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

fn read_request(stream: &mut TcpStream) -> Option<Request> {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 1024];
    let header_end = loop {
        if buf.len() > 16 * 1024 {
            return None;
        }
        let n = stream.read(&mut tmp).ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(end) = buf.windows(4).position(|window| window == b"\r\n\r\n") {
            break end;
        }
    };
    let head = std::str::from_utf8(&buf[..header_end]).ok()?;
    let mut lines = head.split('\n');
    let request_line = lines.next().unwrap_or("").trim_end_matches('\r');
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let target = parts.next().unwrap_or("/").to_string();
    if method.is_empty() {
        return None;
    }
    let path = target.split('?').next().unwrap_or("/").to_string();
    let mut headers = Vec::new();
    for line in lines {
        let line = line.trim_end_matches('\r');
        if let Some((name, value)) = line.split_once(':') {
            headers.push((name.trim().to_ascii_lowercase(), value.trim().to_string()));
        }
    }
    let content_length = header(&headers, "content-length")
        .and_then(|text| text.parse::<usize>().ok())
        .unwrap_or(0);
    if content_length > 64 * 1024 {
        return None;
    }
    let mut body = buf[header_end + 4..].to_vec();
    if body.len() > content_length {
        body.truncate(content_length);
    }
    while body.len() < content_length {
        let n = stream.read(&mut tmp).ok()?;
        if n == 0 {
            return None;
        }
        let need = content_length - body.len();
        body.extend_from_slice(&tmp[..n.min(need)]);
    }
    Some(Request {
        method,
        path,
        headers,
        body,
    })
}

fn header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.as_str())
}

fn cookie_line(token: &str) -> String {
    if browser::cookie_safe(token) {
        format!("Set-Cookie: albumen_session={token}; Path=/; HttpOnly; SameSite=Strict\r\n")
    } else {
        String::new()
    }
}

fn write_json(stream: &mut TcpStream, status: u16, value: &Value, extra: &str) {
    let body = serde_json::to_vec(value).unwrap_or_else(|_| b"{}".to_vec());
    write_bytes(stream, status, "application/json", &body, extra);
}

fn write_bytes(stream: &mut TcpStream, status: u16, content_type: &str, body: &[u8], extra: &str) {
    let reason = match status {
        200 => "OK",
        204 => "No Content",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        409 => "Conflict",
        _ => "Error",
    };
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\n{extra}Connection: close\r\nCache-Control: private\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    if !body.is_empty() {
        let _ = stream.write_all(body);
    }
    let _ = stream.flush();
}

fn launch_secret() -> String {
    let mut bytes = [0u8; 32];
    getrandom::getrandom(&mut bytes).expect("albumen browse needs a per-launch token");
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn store(path: &Path, message: String) -> IngestError {
    store_msg(&path.display().to_string(), message)
}

fn store_io(err: std::io::Error) -> IngestError {
    store_msg("127.0.0.1", err.to_string())
}

fn store_msg(filename: &str, message: String) -> IngestError {
    IngestError::Store {
        operation: "browse",
        filename: filename.to_string(),
        message,
    }
}
