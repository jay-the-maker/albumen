// SPDX-License-Identifier: Apache-2.0

//! A local page that calls `apply_check`.
//!
//! The page listens on 127.0.0.1. It reads the library and writes nothing
//! there. `--apply` or `--execute` is the same flag `albumen-mcp` uses.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::time::Duration;

use albumen_ingest::IngestError;
use albumen_mcp::Library;
use serde_json::{json, Value};

pub fn run(library: PathBuf, port: u16, apply: bool, open: bool) -> Result<(), IngestError> {
    if !library.is_dir() {
        return Err(IngestError::Store {
            operation: "gui",
            filename: library.display().to_string(),
            message: "library is not a directory".to_string(),
        });
    }
    let listener = TcpListener::bind(("127.0.0.1", port)).map_err(|err| IngestError::Store {
        operation: "gui",
        filename: "127.0.0.1".to_string(),
        message: err.to_string(),
    })?;
    let port = listener
        .local_addr()
        .map_err(|err| IngestError::Store {
            operation: "gui",
            filename: "127.0.0.1".to_string(),
            message: err.to_string(),
        })?
        .port();
    let url = format!("http://127.0.0.1:{port}/");
    println!("albumen gui: {url}");
    println!("  library: {}", library.display());
    println!("  apply: {apply}");
    let _ = std::io::stdout().flush();
    if open {
        let _ = std::process::Command::new(if cfg!(target_os = "macos") {
            "open"
        } else if cfg!(windows) {
            "explorer"
        } else {
            "xdg-open"
        })
        .arg(&url)
        .spawn();
    }
    let library =
        Library::new(library, false, false, apply, None).map_err(|err| IngestError::Store {
            operation: "gui",
            filename: "library".to_string(),
            message: err,
        })?;
    serve(listener, library);
    Ok(())
}

fn serve(listener: TcpListener, library: Library) {
    for conn in listener.incoming() {
        let Ok(mut stream) = conn else { continue };
        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
        let _ = handle(&mut stream, &library);
    }
}

fn handle(stream: &mut TcpStream, library: &Library) -> std::io::Result<()> {
    let mut buf = vec![0u8; 16 * 1024];
    let n = stream.read(&mut buf)?;
    buf.truncate(n);
    let text = String::from_utf8_lossy(&buf);
    let mut lines = text.lines();
    let Some(request) = lines.next() else {
        return Ok(());
    };
    let mut parts = request.split_whitespace();
    let method = parts.next().unwrap_or("");
    let path = parts.next().unwrap_or("/");
    let headers = header_map(&text);
    if !local_host(headers.get("host").map(String::as_str)) {
        return write_response(
            stream,
            403,
            "application/json",
            br#"{"error":"local only"}"#,
        );
    }
    if method == "GET" && (path == "/" || path.starts_with("/?")) {
        if query_value(path, "view").as_deref() == Some("paths") {
            let page = paths_page(library, path);
            return write_response(stream, 200, "text/html; charset=utf-8", page.as_bytes());
        }
        if query_value(path, "view").as_deref() == Some("import")
            || query_value(path, "view").as_deref() == Some("provenance")
        {
            let page = import_page(library, path);
            return write_response(stream, 200, "text/html; charset=utf-8", page.as_bytes());
        }
        let confirm = query_flag(path, "confirm");
        let note = check(library, "note", false);
        let name = check(library, "confirm_name", confirm);
        let page = page(&note, &name, library.apply, confirm);
        return write_response(stream, 200, "text/html; charset=utf-8", page.as_bytes());
    }
    if method == "POST" && path == "/api/apply-check" {
        if headers.get("x-albumen").map(String::as_str) != Some("1") {
            return write_response(
                stream,
                400,
                "application/json",
                br#"{"error":"missing x-albumen"}"#,
            );
        }
        let body = body_after_headers(&buf);
        let value: Value = serde_json::from_slice(body).unwrap_or(json!({}));
        let action = value.get("action").and_then(Value::as_str).unwrap_or("");
        let confirm = value
            .get("confirm")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let result = check(library, action, confirm);
        let bytes = serde_json::to_vec(&result).unwrap_or_else(|_| b"{}".to_vec());
        return write_response(stream, 200, "application/json", &bytes);
    }
    if method == "POST" && (path == "/api/paths" || path == "/api/paths-set") {
        if headers.get("x-albumen").map(String::as_str) != Some("1") {
            return write_response(
                stream,
                400,
                "application/json",
                br#"{"error":"missing x-albumen"}"#,
            );
        }
        let body = body_after_headers(&buf);
        let value: Value = serde_json::from_slice(body).unwrap_or(json!({}));
        let tool = if path == "/api/paths" {
            "paths"
        } else {
            "paths_set"
        };
        let result = match library.call(tool, &value) {
            Ok(value) => value,
            Err(err) => json!({"error": err}),
        };
        let bytes = serde_json::to_vec(&result).unwrap_or_else(|_| b"{}".to_vec());
        return write_response(stream, 200, "application/json", &bytes);
    }
    write_response(stream, 404, "text/plain", b"not found")
}

fn paths_page(library: &Library, path: &str) -> String {
    let library_arg = query_value(path, "library");
    let data_dir = query_value(path, "data_dir");
    let staging = query_value(path, "staging");
    let setting = library_arg.is_some() || data_dir.is_some() || staging.is_some();
    let result = if setting {
        let mut args = json!({});
        if let Some(value) = &library_arg {
            args["library"] = json!(value);
        }
        if let Some(value) = &data_dir {
            args["data_dir"] = json!(value);
        }
        if let Some(value) = &staging {
            args["staging"] = json!(value);
        }
        match library.call("paths_set", &args) {
            Ok(value) => value,
            Err(err) => json!({"error": err}),
        }
    } else {
        match library.call("paths", &json!({})) {
            Ok(value) => value,
            Err(err) => json!({"error": err}),
        }
    };
    let current = match library.call("paths", &json!({})) {
        Ok(value) => value,
        Err(err) => json!({"error": err}),
    };
    let error = result.get("error").and_then(Value::as_str);
    let shown = if error.is_some() { &current } else { &result };
    let state = if error.is_some() {
        "Refused"
    } else if result.get("dry_run").and_then(Value::as_bool) == Some(true) {
        "Plan"
    } else if setting {
        "Saved"
    } else {
        "Paths"
    };
    let lead = if error.is_some() {
        "That folder resolves inside a source. Albumen did not use it."
    } else if result.get("dry_run").and_then(Value::as_bool) == Some(true) {
        "This is a plan. Pass --apply or --execute to remember it."
    } else {
        "The library, data folder, and staging directory Albumen is using."
    };
    format!(
        r#"<!doctype html>
<html lang="en"><head><meta charset="utf-8"><title>Albumen paths</title>
<style>
:root {{ color-scheme: dark; }}
body {{ margin: 0; background: #14161b; color: #e8eaed; font: 16px/1.45 -apple-system, sans-serif; }}
main {{ max-width: 760px; margin: 0 auto; padding: 32px 20px 48px; }}
h1 {{ font-size: 22px; font-weight: 600; margin: 0 0 8px; }}
p.lead {{ color: #aeb4be; margin: 0 0 24px; }}
article {{ background: #1c1f26; border: 1px solid #2c313a; border-radius: 10px; padding: 16px 18px; margin: 0 0 16px; }}
h2 {{ font-size: 16px; margin: 0 0 8px; }}
.path {{ word-break: break-all; }}
.from {{ color: #aeb4be; }}
.error {{ color: #f0c4c0; }}
</style></head><body>
<main>
<h1>Albumen</h1>
<p class="lead" id="lead">{lead}</p>
<p class="state" id="state">{state}</p>
{error_block}
<article id="library"><h2>Library</h2><p class="path">{library_path}</p><p class="from">{library_from}</p></article>
<article id="data"><h2>Data folder</h2><p class="path">{data_path}</p><p class="from">{data_from}</p></article>
<article id="staging"><h2>Staging</h2><p class="path">{staging_path}</p><p class="from">{staging_from}</p></article>
<p id="library-note">The photo folder is unchanged.</p>
</main></body></html>"#,
        lead = html_escape(lead),
        state = state,
        error_block = error
            .map(|text| format!("<p class=\"error\" id=\"error\">{}</p>", html_escape(text)))
            .unwrap_or_default(),
        library_path = html_escape(&role_path(shown, "library")),
        library_from = html_escape(&role_from(shown, "library")),
        data_path = html_escape(&role_path(shown, "data_dir")),
        data_from = html_escape(&role_from(shown, "data_dir")),
        staging_path = html_escape(&role_path(shown, "staging")),
        staging_from = html_escape(&role_from(shown, "staging")),
    )
}

fn role_path(value: &Value, key: &str) -> String {
    match value.get(key).and_then(|role| role.get("path")) {
        Some(Value::String(path)) => path.clone(),
        _ => "Unset".to_string(),
    }
}

fn role_from(value: &Value, key: &str) -> String {
    let from = value
        .get(key)
        .and_then(|role| role.get("from"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let path = role_path(value, key);
    match from {
        "ALBUMEN_HOME" | "platform" => format!("default: {path}"),
        "saved" => "saved".to_string(),
        "process" => "opened with this process".to_string(),
        "unset" => "unset".to_string(),
        other => other.to_string(),
    }
}

fn import_page(library: &Library, path: &str) -> String {
    let view = query_value(path, "view").unwrap_or_else(|| "import".to_string());
    let result = if view == "provenance" {
        let mut args = json!({});
        if let Some(value) = query_value(path, "sha256") {
            args["sha256"] = json!(value);
        }
        if let Some(value) = query_value(path, "path") {
            args["path"] = json!(value);
        }
        match library.call("provenance", &args) {
            Ok(value) => value,
            Err(err) => json!({"error": err}),
        }
    } else if query_value(path, "from").is_some() {
        let mut args = json!({});
        for key in ["from", "kind", "contributor", "album", "to"] {
            if let Some(value) = query_value(path, key) {
                args[key] = json!(value);
            }
        }
        match library.call("import", &args) {
            Ok(value) => value,
            Err(err) => json!({"error": err}),
        }
    } else {
        json!({"detail": "Choose a source. Albumen only reads it."})
    };
    let error = result.get("error").and_then(Value::as_str);
    let state = if error.is_some() {
        "Refused"
    } else if result.get("dry_run").and_then(Value::as_bool) == Some(true) {
        "Plan"
    } else if result.get("applied").and_then(Value::as_bool) == Some(true) {
        "Imported"
    } else if view == "provenance" {
        "Provenance"
    } else {
        "Import"
    };
    let summary = if let Some(rows) = result.get("rows").and_then(Value::as_array) {
        format!("{} provenance rows", rows.len())
    } else if result.get("dry_run").and_then(Value::as_bool) == Some(true) {
        format!(
            "Plan: {} to copy, {} already stored",
            result["would_copy"].as_u64().unwrap_or(0),
            result["verified_skip"].as_u64().unwrap_or(0)
        )
    } else if result.get("applied").and_then(Value::as_bool) == Some(true) {
        format!(
            "Copied {}, verified skip {}",
            result["copied"].as_u64().unwrap_or(0),
            result["verified_skip"].as_u64().unwrap_or(0)
        )
    } else {
        result
            .get("detail")
            .and_then(Value::as_str)
            .unwrap_or("Import")
            .to_string()
    };
    format!(
        r#"<!doctype html>
<html lang="en"><head><meta charset="utf-8"><title>Albumen import</title>
<style>
:root {{ color-scheme: dark; }}
body {{ margin: 0; background: #14161b; color: #e8eaed; font: 16px/1.45 -apple-system, sans-serif; }}
main {{ max-width: 760px; margin: 0 auto; padding: 32px 20px 48px; }}
h1 {{ font-size: 22px; font-weight: 600; margin: 0 0 8px; }}
p.lead {{ color: #aeb4be; }}
pre {{ white-space: pre-wrap; word-break: break-all; background: #1c1f26; border: 1px solid #2c313a; border-radius: 10px; padding: 16px; }}
.error {{ color: #f0c4c0; }}
</style></head><body>
<main>
<h1>Albumen</h1>
<p class="lead">Sources are only read. Copies are checked with SHA-256.</p>
<p class="state" id="state">{state}</p>
<p id="summary">{summary}</p>
{error_block}
<pre id="raw">{raw}</pre>
<p id="source-note">The source folder is unchanged.</p>
</main></body></html>"#,
        state = state,
        summary = html_escape(&summary),
        error_block = error
            .map(|text| format!("<p class=\"error\" id=\"error\">{}</p>", html_escape(text)))
            .unwrap_or_default(),
        raw = html_escape(&result.to_string()),
    )
}

fn check(library: &Library, action: &str, confirm: bool) -> Value {
    let args = json!({"action": action, "confirm": confirm});
    match library.call("apply_check", &args) {
        Ok(value) => value,
        Err(err) => json!({"error": err}),
    }
}

fn page(note: &Value, name: &Value, apply: bool, confirm: bool) -> String {
    format!(
        r#"<!doctype html>
<html lang="en"><head><meta charset="utf-8"><title>Albumen</title>
<style>
:root {{ color-scheme: dark; }}
body {{ margin: 0; background: #14161b; color: #e8eaed; font: 16px/1.45 -apple-system, sans-serif; }}
main {{ max-width: 720px; margin: 0 auto; padding: 32px 20px 48px; }}
h1 {{ font-size: 22px; font-weight: 600; margin: 0 0 8px; }}
p.lead {{ color: #aeb4be; margin: 0 0 24px; }}
article {{ background: #1c1f26; border: 1px solid #2c313a; border-radius: 10px; padding: 16px 18px; margin: 0 0 16px; }}
h2 {{ font-size: 16px; margin: 0 0 8px; }}
.state {{ font-weight: 600; }}
pre {{ white-space: pre-wrap; color: #c5cad3; font: 13px/1.4 ui-monospace, monospace; }}
</style></head><body>
<main>
<h1>Albumen</h1>
<p class="lead" id="lead">{lead}</p>
<article id="note"><h2>Save a note</h2><p class="state">{note_state}</p><p id="note-detail">{note_detail}</p></article>
<article id="name"><h2>Confirm a name</h2><p class="state">{name_state}</p><p id="name-detail">{name_detail}</p></article>
<p id="library">The library is unchanged.</p>
<pre id="raw">{raw}</pre>
</main>
<script>
const confirm = {confirm_js};
async function call(action, confirm) {{
  const r = await fetch('/api/apply-check', {{
    method: 'POST',
    headers: {{ 'content-type': 'application/json', 'x-albumen': '1' }},
    body: JSON.stringify({{ action, confirm }})
  }});
  return r.json();
}}
call('note', false).then(v => {{ document.getElementById('note-detail').textContent = v.detail || v.error; }});
call('confirm_name', confirm).then(v => {{ document.getElementById('name-detail').textContent = v.detail || v.error; document.documentElement.dataset.ready = '1'; }});
</script>
</body></html>"#,
        lead = if apply {
            "This process was started with --apply. A name still waits until you confirm it."
        } else {
            "This process was started without --apply. Writes stay a plan."
        },
        note_state = state_label(note),
        note_detail = json_str(note, "detail"),
        name_state = state_label(name),
        name_detail = json_str(name, "detail"),
        raw = html_escape(&format!("{note}\n{name}")),
        confirm_js = if confirm { "true" } else { "false" },
    )
}

fn state_label(value: &Value) -> &'static str {
    if value.get("needs_confirm").and_then(Value::as_bool) == Some(true) {
        "Waiting for you"
    } else if value.get("dry_run").and_then(Value::as_bool) == Some(true) {
        "Plan"
    } else if value.get("applied").and_then(Value::as_bool) == Some(true) {
        "Gate open"
    } else {
        "Plan"
    }
}

fn json_str(value: &Value, key: &str) -> String {
    html_escape(value.get(key).and_then(Value::as_str).unwrap_or(""))
}

fn html_escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn query_value(path: &str, key: &str) -> Option<String> {
    let query = path.split_once('?')?.1;
    for pair in query.split('&') {
        let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
        if name == key {
            return Some(percent_decode(value));
        }
    }
    None
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[index + 1..index + 3]).unwrap_or("");
            if let Ok(byte) = u8::from_str_radix(hex, 16) {
                out.push(byte);
                index += 3;
                continue;
            }
        }
        if bytes[index] == b'+' {
            out.push(b' ');
        } else {
            out.push(bytes[index]);
        }
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn query_flag(path: &str, key: &str) -> bool {
    let Some(query) = path.split_once('?').map(|(_, query)| query) else {
        return false;
    };
    query
        .split('&')
        .any(|pair| pair == format!("{key}=1") || pair == format!("{key}=true"))
}

fn header_map(text: &str) -> std::collections::HashMap<String, String> {
    let mut map = std::collections::HashMap::new();
    for line in text.lines().skip(1) {
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            map.insert(name.trim().to_ascii_lowercase(), value.trim().to_string());
        }
    }
    map
}

fn local_host(host: Option<&str>) -> bool {
    let Some(host) = host else {
        return false;
    };
    let host = host.split(':').next().unwrap_or(host);
    host == "127.0.0.1" || host == "localhost"
}

fn body_after_headers(buf: &[u8]) -> &[u8] {
    let marker = b"\r\n\r\n";
    buf.windows(4)
        .position(|window| window == marker)
        .map(|index| &buf[index + 4..])
        .unwrap_or(b"")
}

fn write_response(
    stream: &mut TcpStream,
    status: u16,
    kind: &str,
    body: &[u8],
) -> std::io::Result<()> {
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        403 => "Forbidden",
        _ => "Not Found",
    };
    write!(
        stream,
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )?;
    stream.write_all(body)?;
    let _ = stream.flush();
    Ok(())
}
