// SPDX-License-Identifier: Apache-2.0

//! A local page that calls `apply_check`.
//!
//! The page listens on 127.0.0.1. It reads the library and writes nothing
//! there. `--apply` or `--execute` is the same flag `albumen-mcp` uses.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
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
    let bound = bind_loopback(port)?;
    say_line(format!("albumen gui: {}", bound.url));
    say_line(format!("  library: {}", library.display()));
    say_line(format!("  apply: {apply}"));
    if open {
        crate::browser::open_browser(&bound.url);
    }
    let server = GuiServer {
        slot: LibrarySlot::ready(Some(open_library(library, apply)?)),
        apply,
        session: launch_secret(),
        csrf: launch_secret(),
        port: bound.port,
        instance_token: launch_secret(),
    };
    serve(bound.listener, server);
    Ok(())
}

pub(crate) struct BoundGui {
    pub listener: TcpListener,
    pub port: u16,
    pub url: String,
}

pub(crate) fn bind_loopback(port: u16) -> Result<BoundGui, IngestError> {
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
    Ok(BoundGui {
        listener,
        port,
        url: format!("http://127.0.0.1:{port}/"),
    })
}

/// Answer on `listener` immediately. The library may still be opening.
pub(crate) fn serve_shared(
    listener: TcpListener,
    port: u16,
    instance_token: String,
    slot: Arc<LibrarySlot>,
) {
    let server = GuiServer {
        slot,
        apply: false,
        session: launch_secret(),
        csrf: launch_secret(),
        port,
        instance_token,
    };
    serve(listener, server);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Loading,
    Ready,
    Failed,
}

struct SlotInner {
    phase: Phase,
    library: Option<Arc<Library>>,
    error: String,
}

/// The library the page is serving. The accept loop and the open thread share it.
pub(crate) struct LibrarySlot {
    inner: Mutex<SlotInner>,
}

impl LibrarySlot {
    pub(crate) fn loading() -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(SlotInner {
                phase: Phase::Loading,
                library: None,
                error: String::new(),
            }),
        })
    }

    pub(crate) fn ready(library: Option<Library>) -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(SlotInner {
                phase: Phase::Ready,
                library: library.map(Arc::new),
                error: String::new(),
            }),
        })
    }

    pub(crate) fn set_library(&self, library: Library) {
        let mut guard = self.inner.lock().unwrap_or_else(|err| err.into_inner());
        guard.library = Some(Arc::new(library));
        guard.phase = Phase::Ready;
        guard.error.clear();
    }

    pub(crate) fn set_failed(&self, message: String) {
        let mut guard = self.inner.lock().unwrap_or_else(|err| err.into_inner());
        guard.phase = Phase::Failed;
        guard.error = message;
    }

    fn view(&self) -> (Phase, Option<Arc<Library>>, String) {
        let guard = self.inner.lock().unwrap_or_else(|err| err.into_inner());
        (guard.phase, guard.library.clone(), guard.error.clone())
    }
}

fn say_line(line: impl std::fmt::Display) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{line}");
    let _ = out.flush();
}

pub(crate) fn open_library(path: PathBuf, apply: bool) -> Result<Library, IngestError> {
    Library::new(path, false, false, apply, None).map_err(|err| IngestError::Store {
        operation: "gui",
        filename: "library".to_string(),
        message: err,
    })
}

struct GuiServer {
    slot: Arc<LibrarySlot>,
    apply: bool,
    session: String,
    csrf: String,
    port: u16,
    instance_token: String,
}

fn launch_secret() -> String {
    let mut bytes = [0u8; 32];
    getrandom::getrandom(&mut bytes).expect("albumen gui needs a per-launch token");
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn serve(listener: TcpListener, mut server: GuiServer) {
    for conn in listener.incoming() {
        let Ok(mut stream) = conn else { continue };
        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
        let _ = handle(&mut stream, &mut server);
    }
}

fn handle(stream: &mut TcpStream, server: &mut GuiServer) -> std::io::Result<()> {
    // One read can return before the request line's Host header, or before
    // the body, has arrived. Decide local-only and the window checks from
    // the finished request.
    let buf = read_request(stream)?;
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
    if method == "GET" && path == "/albumen-instance" {
        return write_response(stream, 200, "text/plain", server.instance_token.as_bytes());
    }
    if method == "POST" && (path == "/api/library" || path == "/api/pick-folder") {
        return library_choice(stream, server, path, &buf, &headers);
    }
    let (phase, library, error) = server.slot.view();
    if phase == Phase::Loading {
        if method == "GET" && (path == "/" || path.starts_with("/?")) {
            return write_html(stream, server, &loading_page());
        }
        return write_response(stream, 503, "text/plain", b"loading library");
    }
    if phase == Phase::Failed {
        if method == "GET" && (path == "/" || path.starts_with("/?")) {
            return write_html(stream, server, &library_open_failed_page(&error));
        }
        return write_response(stream, 500, "text/plain", error.as_bytes());
    }
    let Some(library) = library else {
        if method == "GET" && (path == "/" || path.starts_with("/?")) {
            return write_html(stream, server, &choose_page());
        }
        return write_response(stream, 404, "text/plain", b"choose a photo folder");
    };
    let library = library.as_ref();
    if method == "GET" && path.starts_with("/preview?") {
        return preview(stream, library, path);
    }
    if method == "GET" && path.starts_with("/crop?") {
        return crop(stream, library, path);
    }
    if method == "GET" && path.starts_with("/diagnostics-report") {
        return diagnostics_report(stream, library, path);
    }
    if method == "GET" && (path == "/" || path.starts_with("/?")) {
        if query_value(path, "view").as_deref() == Some("paths") {
            let page = paths_page(library, path);
            return write_html(stream, server, &page);
        }
        if query_value(path, "view").as_deref() == Some("import")
            || query_value(path, "view").as_deref() == Some("provenance")
        {
            let page = import_page(library, path);
            return write_html(stream, server, &page);
        }
        if query_value(path, "view").as_deref() == Some("duplicates") {
            let page = duplicates_page(library, path);
            return write_html(stream, server, &page);
        }
        if query_value(path, "view").as_deref() == Some("ratings") {
            let page = ratings_page(library);
            return write_html(stream, server, &page);
        }
        if query_value(path, "view").as_deref() == Some("events") {
            let page = events_page(library);
            return write_html(stream, server, &page);
        }
        if query_value(path, "view").as_deref() == Some("albums") {
            let page = albums_page(library, path);
            return write_html(stream, server, &page);
        }
        if query_value(path, "view").as_deref() == Some("smart") {
            let page = smart_page(library, path);
            return write_html(stream, server, &page);
        }
        if query_value(path, "view").as_deref() == Some("places") {
            let page = places_page(library, path);
            return write_html(stream, server, &page);
        }
        if query_value(path, "view").as_deref() == Some("faces") {
            let page = faces_page(library);
            return write_html(stream, server, &page);
        }
        if query_value(path, "view").as_deref() == Some("contact") {
            let page = contact_page(library, path);
            return write_html(stream, server, &page);
        }
        if query_value(path, "view").as_deref() == Some("people") {
            let page = people_page(library);
            return write_html(stream, server, &page);
        }
        if query_value(path, "view").as_deref() == Some("export") {
            let page = export_page(library, path);
            return write_html(stream, server, &page);
        }
        if query_value(path, "view").as_deref() == Some("agents") {
            let page = agents_page(library);
            return write_html(stream, server, &page);
        }
        if query_value(path, "view").as_deref() == Some("diagnostics") {
            let page = diagnostics_page(library);
            return write_html(stream, server, &page);
        }
        let confirm = query_flag(path, "confirm");
        let note = check(library, "note", false);
        let name = check(library, "confirm_name", confirm);
        let page = page(&note, &name, library.apply, confirm);
        return write_html(stream, server, &page);
    }
    if method == "POST"
        && (path == "/api/apply-check"
            || path == "/api/paths"
            || path == "/api/paths-set"
            || path == "/api/note"
            || path == "/api/event"
            || path == "/api/album"
            || path == "/api/smart"
            || path == "/api/faces")
    {
        let body = body_after_headers(&buf);
        let value: Value = serde_json::from_slice(body).unwrap_or(json!({}));
        if let Err(err) = window_post_guard(server, &headers, &value) {
            let bytes =
                serde_json::to_vec(&json!({"error": err})).unwrap_or_else(|_| b"{}".to_vec());
            return write_response(stream, 403, "application/json", &bytes);
        }
        let result = if path == "/api/apply-check" {
            let action = value.get("action").and_then(Value::as_str).unwrap_or("");
            let confirm = value
                .get("confirm")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            check(library, action, confirm)
        } else if path == "/api/paths" || path == "/api/paths-set" {
            let tool = if path == "/api/paths" {
                "paths"
            } else {
                "paths_set"
            };
            match library.call(tool, &value) {
                Ok(value) => value,
                Err(err) => json!({"error": err}),
            }
        } else if path == "/api/note" {
            match library.note_set_from_window(&value) {
                Ok(value) => value,
                Err(err) => json!({"error": err}),
            }
        } else if path == "/api/album" {
            match library.album_from_window(&value) {
                Ok(value) => value,
                Err(err) => json!({"error": err}),
            }
        } else {
            match library.event_from_window(&value) {
                Ok(value) => value,
                Err(err) => json!({"error": err}),
            }
        };
        let bytes = serde_json::to_vec(&result).unwrap_or_else(|_| b"{}".to_vec());
        return write_response(stream, 200, "application/json", &bytes);
    }
    write_response(stream, 404, "text/plain", b"not found")
}

fn window_post_guard(
    server: &GuiServer,
    headers: &std::collections::HashMap<String, String>,
    body: &Value,
) -> Result<(), String> {
    if names_confirm_tier(body) {
        return Err(
            "person_confirm, person_set_birthdate, and person_propagate are not window shortcuts"
                .to_string(),
        );
    }
    let origin = headers.get("origin").map(String::as_str);
    let local_origin = format!("http://127.0.0.1:{}", server.port);
    let named_origin = format!("http://localhost:{}", server.port);
    if origin != Some(local_origin.as_str()) && origin != Some(named_origin.as_str()) {
        return Err("origin refused".to_string());
    }
    let cookie = headers
        .get("cookie")
        .and_then(|cookie| cookie_value(cookie, "albumen_session"))
        .unwrap_or("");
    let csrf = headers
        .get("x-albumen-csrf")
        .map(String::as_str)
        .unwrap_or("");
    if !tokens_match(cookie, &server.session) || !tokens_match(csrf, &server.csrf) {
        return Err("window token refused".to_string());
    }
    if headers.get("x-albumen").map(String::as_str) != Some("1") {
        return Err("missing x-albumen".to_string());
    }
    Ok(())
}

fn names_confirm_tier(body: &Value) -> bool {
    const NAMES: &[&str] = &["person_confirm", "person_set_birthdate", "person_propagate"];
    for key in ["tool", "action", "name"] {
        if let Some(name) = body.get(key).and_then(Value::as_str) {
            if NAMES.contains(&name) {
                return true;
            }
        }
    }
    false
}

fn cookie_value<'a>(cookie: &'a str, name: &str) -> Option<&'a str> {
    cookie.split(';').find_map(|part| {
        let (key, value) = part.trim().split_once('=')?;
        (key == name).then_some(value)
    })
}

fn tokens_match(left: &str, right: &str) -> bool {
    let left = left.as_bytes();
    let right = right.as_bytes();
    if left.len() != right.len() {
        return false;
    }
    let mut diff = 0u8;
    for (one, other) in left.iter().zip(right.iter()) {
        diff |= one ^ other;
    }
    diff == 0
}

fn library_choice(
    stream: &mut TcpStream,
    server: &mut GuiServer,
    path: &str,
    buf: &[u8],
    headers: &std::collections::HashMap<String, String>,
) -> std::io::Result<()> {
    let body = body_after_headers(buf);
    let value: Value = serde_json::from_slice(body).unwrap_or(json!({}));
    if let Err(err) = window_post_guard(server, headers, &value) {
        let bytes = serde_json::to_vec(&json!({"error": err})).unwrap_or_else(|_| b"{}".to_vec());
        return write_response(stream, 403, "application/json", &bytes);
    }
    let result = if path == "/api/pick-folder" {
        match albumen_win::pick_folder() {
            Ok(Some(folder)) => json!({"path": folder.display().to_string()}),
            Ok(None) => json!({"path": null, "hint": "Type the folder path."}),
            Err(err) => json!({"path": null, "hint": format!("Type the folder path. {err}")}),
        }
    } else {
        let chosen = value.get("library").and_then(Value::as_str).unwrap_or("");
        match albumen_mcp::remember_library(std::path::Path::new(chosen)) {
            Ok(canonical) => match open_library(canonical.clone(), server.apply) {
                Ok(library) => {
                    server.slot.set_library(library);
                    json!({"saved": true, "library": canonical.display().to_string()})
                }
                Err(err) => json!({"error": err.to_string()}),
            },
            Err(err) => json!({"error": err}),
        }
    };
    let bytes = serde_json::to_vec(&result).unwrap_or_else(|_| b"{}".to_vec());
    write_response(stream, 200, "application/json", &bytes)
}

fn loading_page() -> String {
    r#"<!doctype html>
<html lang="en"><head><meta charset="utf-8"><title>Albumen</title>
<style>
:root { color-scheme: dark; }
body { margin: 0; background: #14161b; color: #e8eaed; font: 16px/1.45 -apple-system, sans-serif; }
main { max-width: 760px; margin: 0 auto; padding: 32px 20px 48px; }
h1 { font-size: 22px; font-weight: 600; margin: 0 0 8px; }
p.lead { color: #aeb4be; margin: 0 0 24px; }
</style></head><body>
<main>
<h1>Albumen</h1>
<p class="lead" id="lead">Loading library</p>
<p id="library-note">The photo folder is not modified.</p>
</main>
<script>setTimeout(() => location.reload(), 400);</script>
</body></html>"#
        .to_string()
}

fn library_open_failed_page(error: &str) -> String {
    format!(
        r#"<!doctype html>
<html lang="en"><head><meta charset="utf-8"><title>Albumen</title></head><body>
<main>
<h1>Albumen</h1>
<p id="error">{error}</p>
</main>
</body></html>"#,
        error = html_escape(error),
    )
}

fn choose_page() -> String {
    format!(
        r#"<!doctype html>
<html lang="en"><head><meta charset="utf-8"><title>Choose your photo folder</title>
<style>
:root {{ color-scheme: dark; }}
body {{ margin: 0; background: #14161b; color: #e8eaed; font: 16px/1.45 -apple-system, sans-serif; }}
main {{ max-width: 760px; margin: 0 auto; padding: 32px 20px 48px; }}
h1 {{ font-size: 22px; font-weight: 600; margin: 0 0 8px; }}
p.lead {{ color: #aeb4be; margin: 0 0 24px; }}
label {{ display: block; margin: 0 0 8px; }}
input {{ width: 100%; box-sizing: border-box; margin: 0 0 16px; padding: 8px 10px; border-radius: 8px; border: 1px solid #2c313a; background: #1c1f26; color: inherit; }}
button {{ margin: 0 8px 0 0; padding: 8px 14px; border-radius: 8px; border: 0; background: #d7dde8; color: #14161b; }}
</style></head><body>
<main>
<h1>Choose your photo folder</h1>
<p class="lead" id="lead">Albumen opens this folder in your browser. The choice is kept in Albumen's data folder and stays after an update. You can change it later in Settings. The photo folder is not modified.</p>
<label for="library-path">Folder</label>
<input id="library-path" type="text" value="" autocomplete="off">
<button type="button" id="save-library">Save</button>
<button type="button" id="browse-folder">Browse</button>
<p id="library-save"></p>
</main>
{script}
</body></html>"#,
        script = LIBRARY_SCRIPT,
    )
}

const LIBRARY_SCRIPT: &str = r#"<script>
async function albumenPost(path, body) {
  const token = document.querySelector('meta[name="albumen-csrf"]');
  const response = await fetch(path, {
    method: "POST",
    headers: {
      "content-type": "application/json",
      "x-albumen": "1",
      "x-albumen-csrf": token ? token.content : ""
    },
    body: JSON.stringify(body)
  });
  return response.json();
}
document.getElementById("browse-folder").addEventListener("click", async () => {
  const value = await albumenPost("/api/pick-folder", {});
  if (value.path) document.getElementById("library-path").value = value.path;
  const note = document.getElementById("library-save");
  if (!value.path && note) note.textContent = value.hint || "Type the folder path.";
});
document.getElementById("save-library").addEventListener("click", async () => {
  const chosen = document.getElementById("library-path").value;
  const value = await albumenPost("/api/library", { library: chosen });
  const note = document.getElementById("library-save");
  if (value.error) {
    if (note) note.textContent = value.error;
    return;
  }
  location.href = "/";
});
</script>"#;

fn library_form(current: &str) -> String {
    format!(
        r#"<article id="library-settings"><h2>Photo folder</h2>
<p>Choose the folder Albumen opens. The choice is kept in the data folder, including after an update. The photo folder is not modified.</p>
<label for="library-path">Folder</label>
<input id="library-path" type="text" value="{value}" autocomplete="off">
<button type="button" id="save-library">Save</button>
<button type="button" id="browse-folder">Browse</button>
<p id="library-save"></p>
</article>
{script}"#,
        value = attr_escape(current),
        script = LIBRARY_SCRIPT,
    )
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
{form}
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
        form = library_form(&role_path(shown, "library")),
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
    let staging = query_value(path, "to");
    let rows_html = result
        .get("rows")
        .and_then(Value::as_array)
        .map(|rows| provenance_rows(rows, staging.as_deref()))
        .unwrap_or_default();
    page_shell(&Page {
        title: "Albumen import",
        lead: "Sources are only read. Copies are checked with SHA-256.",
        state,
        summary: &summary,
        error,
        rows: &rows_html,
        raw: &result,
        note: "The source folder is unchanged.",
    })
}

fn duplicates_page(library: &Library, path: &str) -> String {
    let refresh = if query_flag(path, "refresh") {
        match library.call("dedup_refresh", &json!({})) {
            Ok(value) => value,
            Err(err) => json!({"error": err}),
        }
    } else {
        json!({})
    };
    let listed = match library.call("duplicates", &json!({})) {
        Ok(value) => value,
        Err(err) => json!({"error": err}),
    };
    let error = refresh
        .get("error")
        .or_else(|| listed.get("error"))
        .and_then(Value::as_str)
        .map(str::to_string);
    let state = if error.is_some() {
        "Refused"
    } else if refresh.get("dry_run").and_then(Value::as_bool) == Some(true) {
        "Plan"
    } else if refresh.get("applied").and_then(Value::as_bool) == Some(true) {
        "Indexed"
    } else {
        "Duplicates"
    };
    let summary = if refresh.get("dry_run").and_then(Value::as_bool) == Some(true) {
        format!(
            "Plan: {}. No file is removed.",
            group_count(refresh["groups"].as_u64().unwrap_or(0))
        )
    } else if refresh.get("applied").and_then(Value::as_bool) == Some(true) {
        format!(
            "Recorded {}. No file is removed.",
            group_count(refresh["groups"].as_u64().unwrap_or(0))
        )
    } else if let Some(groups) = listed.get("groups").and_then(Value::as_array) {
        group_count(groups.len() as u64)
    } else {
        "Duplicates".to_string()
    };
    let staging = query_value(path, "to");
    let rows_html = listed
        .get("groups")
        .and_then(Value::as_array)
        .map(|groups| duplicate_rows(groups, staging.as_deref()))
        .unwrap_or_default();
    let mut raw = json!({"duplicates": listed});
    if refresh.as_object().is_some_and(|map| !map.is_empty()) {
        raw["dedup_refresh"] = refresh;
    }
    page_shell(&Page {
        title: "Albumen duplicates",
        lead: "Same bytes stay one item. Every copy stays where it is.",
        state,
        summary: &summary,
        error: error.as_deref(),
        rows: &rows_html,
        raw: &raw,
        note: "No file is removed.",
    })
}

struct Page<'a> {
    title: &'a str,
    lead: &'a str,
    state: &'a str,
    summary: &'a str,
    error: Option<&'a str>,
    rows: &'a str,
    raw: &'a Value,
    note: &'a str,
}

fn page_shell(page: &Page<'_>) -> String {
    let error_block = page
        .error
        .map(|text| format!("<p class=\"error\" id=\"error\">{}</p>", html_escape(text)))
        .unwrap_or_default();
    format!(
        r#"<!doctype html>
<html lang="en"><head><meta charset="utf-8"><title>{title}</title>
<style>
:root {{ color-scheme: dark; }}
body {{ margin: 0; background: #14161b; color: #e8eaed; font: 16px/1.45 -apple-system, sans-serif; }}
main {{ max-width: 760px; margin: 0 auto; padding: 32px 20px 48px; }}
h1 {{ font-size: 22px; font-weight: 600; margin: 0 0 8px; }}
p.lead, .meta time, .meta .path {{ color: #aeb4be; }}
.row {{ display: flex; gap: 16px; align-items: center; background: #1c1f26; border: 1px solid #2c313a; border-radius: 12px; padding: 12px; margin: 12px 0; }}
.thumb {{ width: 72px; height: 72px; border-radius: 8px; object-fit: cover; background: #2a2e37; flex: none; display: grid; place-items: center; color: #aeb4be; font-size: 12px; letter-spacing: 0.04em; }}
.meta p {{ margin: 0; }}
.review {{ color: #f0d7a0; }}
details {{ margin-top: 16px; }}
pre {{ white-space: pre-wrap; word-break: break-all; background: #1c1f26; border: 1px solid #2c313a; border-radius: 10px; padding: 16px; }}
.error {{ color: #f0c4c0; }}
</style></head><body>
<main>
<h1>Albumen</h1>
<p class="lead">{lead}</p>
<p class="state" id="state">{state}</p>
<p id="summary">{summary}</p>
{error_block}
{rows}
<details id="raw"><summary>Record</summary><pre>{raw}</pre></details>
<p id="source-note">{note}</p>
</main></body></html>"#,
        title = html_escape(page.title),
        lead = html_escape(page.lead),
        state = html_escape(page.state),
        summary = html_escape(page.summary),
        error_block = error_block,
        rows = page.rows,
        raw = html_escape(&page.raw.to_string()),
        note = html_escape(page.note),
    )
}

fn group_count(count: u64) -> String {
    if count == 1 {
        "1 duplicate group".to_string()
    } else {
        format!("{count} duplicate groups")
    }
}

fn provenance_rows(rows: &[Value], staging: Option<&str>) -> String {
    let mut html = String::from("<div class=\"rows\">");
    for row in rows {
        let kind = row["kind"].as_str().unwrap_or("");
        let album = row["album"]
            .as_str()
            .filter(|text| !text.is_empty())
            .unwrap_or("—");
        let contributor = row["contributor"].as_str().unwrap_or("");
        let imported = row["imported_at"].as_str().unwrap_or("");
        let stored = row["stored_path"].as_str().unwrap_or("");
        let review = if row["capture"]["conflict"].as_bool() == Some(true) {
            "<p class=\"review\">Capture times differ and need review</p>"
        } else {
            ""
        };
        html.push_str(&format!(
            r#"<article class="row">{thumb}<div class="meta"><p class="source">{kind}</p><p class="album">{album}</p><p class="contributor">{contributor}</p><time datetime="{imported}">{imported}</time>{review}</div></article>"#,
            thumb = thumb_markup(stored, staging),
            kind = html_escape(kind),
            album = html_escape(album),
            contributor = html_escape(contributor),
            imported = html_escape(imported),
            review = review,
        ));
    }
    html.push_str("</div>");
    html
}

fn duplicate_rows(groups: &[Value], staging: Option<&str>) -> String {
    let mut html = String::from("<div class=\"rows\">");
    for group in groups {
        let stored = group["paths"]
            .as_array()
            .and_then(|paths| paths.first())
            .and_then(Value::as_str)
            .unwrap_or("");
        let hash = group["sha256"].as_str().unwrap_or("");
        let mut sources = String::new();
        if let Some(list) = group["sources"].as_array() {
            for source in list {
                let kind = source["kind"].as_str().unwrap_or("");
                let album = source["album"].as_str().unwrap_or("");
                let contributor = source["contributor"].as_str().unwrap_or("");
                let original = source["original_path"].as_str().unwrap_or("");
                sources.push_str(&format!(
                    "<p class=\"source\">{} · {} · {}</p><p class=\"path\">{}</p>",
                    html_escape(kind),
                    html_escape(album),
                    html_escape(contributor),
                    html_escape(original)
                ));
            }
        }
        html.push_str(&format!(
            r#"<article class="row">{thumb}<div class="meta"><p class="album">{count} copies</p>{sources}<p class="path">{hash}</p></div></article>"#,
            thumb = thumb_markup(stored, staging),
            count = group["sources"].as_array().map(Vec::len).unwrap_or(0),
            sources = sources,
            hash = html_escape(hash),
        ));
    }
    html.push_str("</div>");
    html
}

fn thumb_markup(stored: &str, staging: Option<&str>) -> String {
    let ext = stored.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    if matches!(ext.as_str(), "jpg" | "jpeg" | "png" | "gif" | "webp") {
        let mut url = format!("/preview?stored={}", percent_encode(stored));
        if let Some(staging) = staging {
            if !staging.is_empty() {
                url.push_str("&to=");
                url.push_str(&percent_encode(staging));
            }
        }
        format!(
            "<img class=\"thumb\" alt=\"\" src=\"{}\">",
            html_escape(&url)
        )
    } else {
        let label = if ext.is_empty() {
            "FILE".to_string()
        } else {
            ext.to_ascii_uppercase()
        };
        format!("<div class=\"thumb\">{}</div>", html_escape(&label))
    }
}

fn preview(stream: &mut TcpStream, library: &Library, path: &str) -> std::io::Result<()> {
    let Some(stored) = query_value(path, "stored") else {
        return write_response(stream, 404, "text/plain", b"missing");
    };
    if stored.is_empty()
        || stored
            .split('/')
            .any(|part| part.is_empty() || part == "." || part == "..")
    {
        return write_response(stream, 403, "text/plain", b"refused");
    }
    let root = if query_flag(path, "library") {
        library.root().to_path_buf()
    } else {
        match query_value(path, "to") {
            Some(path) if !path.is_empty() => PathBuf::from(path),
            _ => match library.call("paths", &json!({})) {
                Ok(value) => match value["staging"]["path"].as_str() {
                    Some(path) => PathBuf::from(path),
                    None => return write_response(stream, 404, "text/plain", b"staging unset"),
                },
                Err(err) => {
                    return write_response(stream, 404, "text/plain", err.as_bytes());
                }
            },
        }
    };
    let Ok(root) = root.canonicalize() else {
        return write_response(stream, 404, "text/plain", b"missing");
    };
    let full = root.join(&stored);
    let Ok(canon) = full.canonicalize() else {
        return write_response(stream, 404, "text/plain", b"missing");
    };
    if !canon.starts_with(&root) {
        return write_response(stream, 403, "text/plain", b"refused");
    }
    let kind = match canon
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "gif" => "image/gif",
        "webp" => "image/webp",
        _ => return write_response(stream, 404, "text/plain", b"not a picture"),
    };
    match std::fs::read(&canon) {
        Ok(bytes) => write_response(stream, 200, kind, &bytes),
        Err(_) => write_response(stream, 404, "text/plain", b"missing"),
    }
}

fn percent_encode(text: &str) -> String {
    let mut out = String::new();
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => {
                out.push(byte as char);
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

fn ratings_page(library: &Library) -> String {
    let root = library.root();
    let pictures = library_pictures(root);
    let mut cells = String::new();
    let mut error = String::new();
    for (index, relative) in pictures.iter().enumerate() {
        let absolute = root.join(relative);
        let note = match library.call("note_get", &json!({"path": absolute})) {
            Ok(value) => value,
            Err(err) => {
                error = err;
                continue;
            }
        };
        let rating = note["rating"].as_u64();
        let mut stars = String::new();
        for star in 1u64..=5 {
            let class = if rating.is_some_and(|value| star <= value) {
                "star on"
            } else {
                "star"
            };
            stars.push_str(&format!(
                "<button type=\"button\" class=\"{class}\" data-rating=\"{star}\">★</button>"
            ));
        }
        let flag = note["flag"].as_str().unwrap_or("none");
        let favorite = note["favorite"].as_bool() == Some(true);
        let imported = note["imported"].as_bool() == Some(true) && !favorite;
        let flag_html = match flag {
            "pick" => "<p class=\"mark\">Pick</p>",
            "reject" => "<p class=\"mark\">Reject</p>",
            _ => "",
        };
        let heart = if favorite {
            "<p class=\"heart\">Favorite</p>"
        } else if imported {
            "<p class=\"imported\">Imported favorite</p>"
        } else {
            ""
        };
        let selected = if index == 0 { " selected" } else { "" };
        cells.push_str(&format!(
            r#"<article class="cell{selected}" data-path="{path}" data-favorite="{favorite}" tabindex="0"><img class="thumb" alt="" src="/preview?library=1&amp;stored={stored}"><div class="stars">{stars}</div>{flag_html}{heart}</article>"#,
            selected = selected,
            path = attr_escape(&absolute.display().to_string()),
            favorite = if favorite { "true" } else { "false" },
            stored = attr_escape(relative),
            stars = stars,
            flag_html = flag_html,
            heart = heart,
        ));
    }
    let grid = if cells.is_empty() {
        "<p class=\"empty\">This library has no pictures yet.</p>".to_string()
    } else {
        format!("<div class=\"grid\">{cells}</div>")
    };
    let error_html = if error.is_empty() {
        String::new()
    } else {
        format!("<p class=\"error\">{}</p>", html_escape(&error))
    };
    format!(
        r#"<!doctype html>
<html lang="en"><head><meta charset="utf-8"><title>Albumen ratings</title>
<style>
:root {{ color-scheme: dark; }}
body {{ margin: 0; background: #14161b; color: #e8eaed; font: 16px/1.45 -apple-system, sans-serif; }}
main {{ max-width: 980px; margin: 0 auto; padding: 32px 20px 64px; }}
h1 {{ font-size: 22px; font-weight: 600; margin: 0 0 8px; }}
p.lead {{ color: #aeb4be; max-width: 62ch; }}
.grid {{ display: grid; grid-template-columns: repeat(auto-fill, 168px); gap: 18px; }}
.cell {{ background: #1c1f26; border: 1px solid #2c313a; border-radius: 12px; padding: 10px; }}
.cell.selected {{ border-color: #8ab4f8; }}
.thumb {{ width: 148px; height: 148px; object-fit: cover; border-radius: 8px; background: #2a2e37; display: block; }}
.stars {{ margin-top: 8px; }}
.star {{ background: none; border: 0; color: #5c6370; font-size: 18px; padding: 0 1px; cursor: pointer; }}
.star.on {{ color: #f0d7a0; }}
.cell:hover .star {{ color: #c5cad3; }}
.cell:hover .star.on {{ color: #f0d7a0; }}
.mark, .heart {{ margin: 4px 0 0; font-size: 13px; }}
.imported {{ margin: 4px 0 0; color: #aeb4be; font-size: 13px; }}
.error {{ color: #f0c4c0; }}
</style></head><body>
<main>
<h1>Albumen</h1>
<p class="lead" id="keys">Keys 0–5 rate the selected picture. P picks, X rejects, U clears the flag, F toggles favorite. A key here is you, so it stores the note. An agent note_set stays a plan until --apply.</p>
<p class="state" id="state">Ratings</p>
{error_html}
{grid}
</main>
{script}
</body></html>"#,
        error_html = error_html,
        grid = grid,
        script = RATINGS_SCRIPT,
    )
}

const RATINGS_SCRIPT: &str = r#"<script>
function albumenHeaders() {
  const token = document.querySelector('meta[name="albumen-csrf"]');
  return {
    "content-type": "application/json",
    "x-albumen": "1",
    "x-albumen-csrf": token ? token.content : ""
  };
}
const cells = [...document.querySelectorAll(".cell")];
let selected = document.querySelector(".cell.selected") || cells[0];
function select(cell) {
  cells.forEach((item) => item.classList.remove("selected"));
  selected = cell;
  if (cell) cell.classList.add("selected");
}
function post(body) {
  fetch("/api/note", {
    method: "POST",
    headers: albumenHeaders(),
    body: JSON.stringify(body)
  }).then(() => location.reload());
}
document.addEventListener("click", (event) => {
  const star = event.target.closest(".star");
  const cell = event.target.closest(".cell");
  if (cell) select(cell);
  if (!star || !cell) return;
  post({ path: cell.dataset.path, rating: Number(star.dataset.rating) });
});
document.addEventListener("keydown", (event) => {
  if (!selected || event.metaKey || event.ctrlKey || event.altKey) return;
  const key = event.key.toLowerCase();
  const body = { path: selected.dataset.path };
  if (key >= "0" && key <= "5") body.rating = Number(key);
  else if (key === "p") body.flag = "pick";
  else if (key === "x") body.flag = "reject";
  else if (key === "u") body.flag = "none";
  else if (key === "f") body.favorite = selected.dataset.favorite !== "true";
  else return;
  event.preventDefault();
  post(body);
});
</script>"#;

fn albums_page(library: &Library, path: &str) -> String {
    let id = query_value(path, "id");
    let mut args = json!({});
    if let Some(id) = &id {
        args["id"] = json!(id);
    }
    let listed = match library.call("albums", &args) {
        Ok(value) => value,
        Err(err) => json!({"error": err}),
    };
    let all = match library.call("albums", &json!({})) {
        Ok(value) => value,
        Err(_) => json!({}),
    };
    let error = listed.get("error").and_then(Value::as_str).unwrap_or("");
    let mut detail = String::new();
    if let Some(albums) = listed.get("albums").and_then(Value::as_array) {
        for album in albums {
            let name = album["name"].as_str().unwrap_or("");
            let origin = album["origin"].as_str().unwrap_or("");
            let count = album["count"].as_u64().unwrap_or(0);
            detail.push_str(&format!(
                "<article class=\"album\"><h2>{}</h2><p class=\"meta\">{} · {}</p>",
                html_escape(name),
                html_escape(origin),
                if count == 1 {
                    "1 photo".to_string()
                } else {
                    format!("{count} photos")
                }
            ));
            if let Some(gaps) = album.get("gaps").and_then(Value::as_array) {
                if !gaps.is_empty() {
                    detail.push_str("<ul class=\"gaps\">");
                    for gap in gaps {
                        let path = gap["original_path"].as_str().unwrap_or("");
                        let reason = gap["reason"].as_str().unwrap_or("");
                        detail.push_str(&format!(
                            "<li>{} — {}</li>",
                            html_escape(path),
                            html_escape(reason)
                        ));
                    }
                    detail.push_str("</ul>");
                }
            }
            detail.push_str("</article>");
        }
    }
    if detail.is_empty() {
        detail = "<p class=\"empty\">No albums yet.</p>".to_string();
    }
    let error_html = if error.is_empty() {
        String::new()
    } else {
        format!("<p class=\"error\">{}</p>", html_escape(error))
    };
    let current = id
        .as_deref()
        .map(|id| format!("album:{id}"))
        .unwrap_or_else(|| "albums".to_string());
    layout(
        library,
        "Albumen albums",
        &current,
        &all,
        &format!("{error_html}{detail}"),
    )
}

fn smart_page(library: &Library, path: &str) -> String {
    let id = query_value(path, "id").unwrap_or_else(|| "needs-review".to_string());
    let listed = match library.call("smart_album_query", &json!({"id": id})) {
        Ok(value) => value,
        Err(err) => json!({"error": err}),
    };
    let error = listed.get("error").and_then(Value::as_str).unwrap_or("");
    let name = listed["name"].as_str().unwrap_or("Smart album");
    let mut rows = String::new();
    if let Some(matches) = listed.get("matches").and_then(Value::as_array) {
        for item in matches {
            let path = item["path"].as_str().unwrap_or("");
            let sha = item["sha256"].as_str().unwrap_or("");
            let reason = if item["album_gap"].as_bool() == Some(true) {
                "album gap"
            } else if item["capture_conflict"].as_bool() == Some(true) {
                "capture times differ"
            } else {
                ""
            };
            rows.push_str(&format!(
                "<article class=\"match\"><p>{}</p><p class=\"meta\">{}</p><p class=\"meta\">{}</p></article>",
                html_escape(path),
                html_escape(sha),
                html_escape(reason)
            ));
        }
    }
    if rows.is_empty() {
        rows = "<p class=\"empty\">No matches.</p>".to_string();
    }
    let error_html = if error.is_empty() {
        String::new()
    } else {
        format!("<p class=\"error\">{}</p>", html_escape(error))
    };
    layout(
        library,
        "Albumen smart albums",
        &format!("smart:{id}"),
        &json!({}),
        &format!("<h2>{}</h2>{error_html}{rows}", html_escape(name)),
    )
}

fn layout(library: &Library, title: &str, current: &str, albums: &Value, main: &str) -> String {
    let smart = match library.call("smart_album_query", &json!({})) {
        Ok(value) => value,
        Err(_) => json!({}),
    };
    format!(
        r#"<!doctype html>
<html lang="en"><head><meta charset="utf-8"><title>{title}</title>
<style>
:root {{ color-scheme: dark; }}
body {{ margin: 0; background: #14161b; color: #e8eaed; font: 16px/1.45 -apple-system, sans-serif; }}
.app {{ display: grid; grid-template-columns: 220px 1fr; min-height: 100vh; }}
nav {{ background: #101218; padding: 22px 14px; border-right: 1px solid #2c313a; }}
nav h1 {{ font-size: 18px; margin: 0 0 18px; }}
nav h2 {{ font-size: 12px; letter-spacing: 0.06em; text-transform: uppercase; color: #8b919c; margin: 16px 8px 6px; }}
nav a, nav .later {{ display: block; color: #e8eaed; text-decoration: none; padding: 6px 8px; border-radius: 8px; }}
nav a.current {{ background: #1c1f26; }}
nav .sub {{ padding-left: 18px; }}
nav .later {{ color: #6d7380; }}
main {{ padding: 28px 22px 48px; }}
.album {{ background: #1c1f26; border: 1px solid #2c313a; border-radius: 12px; padding: 14px 16px; margin: 0 0 12px; }}
.album h2 {{ margin: 0 0 6px; font-size: 18px; }}
.meta {{ color: #aeb4be; margin: 0; }}
.gaps {{ margin: 10px 0 0; padding-left: 18px; }}
.gaps li {{ margin: 4px 0; }}
.match {{ background: #1c1f26; border: 1px solid #2c313a; border-radius: 12px; padding: 12px 14px; margin: 0 0 10px; }}
.match p {{ margin: 0; }}
.map {{ width: 100%; max-width: 640px; border-radius: 12px; background: #1c1f26; }}
.dot {{ fill: #f0d7a0; }}
.error {{ color: #f0c4c0; }}
</style></head><body>
<div class="app">
{nav}
<main>
{main}
</main>
</div>
</body></html>"#,
        title = html_escape(title),
        nav = sidebar(current, albums, &smart),
        main = main,
    )
}

fn sidebar(current: &str, albums: &Value, smart: &Value) -> String {
    let mut links = String::new();
    if let Some(list) = albums.get("albums").and_then(Value::as_array) {
        for album in list {
            let id = album["id"].as_str().unwrap_or("");
            let name = album["name"].as_str().unwrap_or("");
            let class = if current == format!("album:{id}") {
                "sub current"
            } else {
                "sub"
            };
            links.push_str(&format!(
                "<a class=\"{class}\" href=\"/?view=albums&amp;id={}\">{}</a>",
                attr_escape(id),
                html_escape(name)
            ));
        }
    }
    let albums_class = if current == "albums" { "current" } else { "" };
    let mut smart_links = String::new();
    if let Some(list) = smart.get("smart_albums").and_then(Value::as_array) {
        for album in list {
            let id = album["id"].as_str().unwrap_or("");
            let name = album["name"].as_str().unwrap_or("");
            let class = if current == format!("smart:{id}") {
                "sub current"
            } else {
                "sub"
            };
            smart_links.push_str(&format!(
                "<a class=\"{class}\" href=\"/?view=smart&amp;id={}\">{}</a>",
                attr_escape(id),
                html_escape(name)
            ));
        }
    }
    if smart_links.is_empty() {
        smart_links = "<a class=\"sub\" href=\"/?view=smart&amp;id=needs-review\">Needs review</a>"
            .to_string();
    }
    format!(
        r#"<nav>
<h1>Albumen</h1>
<h2>Library</h2>
<a class="sub" href="/?view=events">Events</a>
<a class="sub" href="/?view=ratings">Photos</a>
<a class="{people_class}" href="/?view=people">People</a>
<a class="{export_class}" href="/?view=export">Captions</a>
<a class="{agents_class}" href="/?view=agents">Agents</a>
<a class="{diagnostics_class}" href="/?view=diagnostics">Diagnostics</a>
<h2>Albums</h2>
<a class="{albums_class}" href="/?view=albums">All albums</a>
{links}
<h2>Smart Albums</h2>
{smart_links}
<h2>Places</h2>
<a class="{places_class}" href="/?view=places">Map</a>
</nav>"#,
        albums_class = albums_class,
        links = links,
        smart_links = smart_links,
        places_class = if current == "places" { "current" } else { "" },
        people_class = if current == "people" {
            "sub current"
        } else {
            "sub"
        },
        export_class = if current == "export" {
            "sub current"
        } else {
            "sub"
        },
        agents_class = if current == "agents" {
            "sub current"
        } else {
            "sub"
        },
        diagnostics_class = if current == "diagnostics" {
            "sub current"
        } else {
            "sub"
        },
    )
}

fn agents_page(library: &Library) -> String {
    let paths = library
        .call("paths", &json!({}))
        .unwrap_or_else(|err| json!({"error": err}));
    let library_path = paths["library"]["path"].as_str().unwrap_or("");
    let data_path = paths["data_dir"]["path"].as_str().unwrap_or("");
    let snippet = format!(
        r#"{{
  "mcpServers": {{
    "albumen": {{
      "command": "albumen-mcp",
      "args": ["--library", "{library_path}"],
      "env": {{
        "ALBUMEN_HOME": "{data_path}"
      }}
    }}
  }}
}}"#
    );
    let body = format!(
        r#"<p>An agent uses the same library and the same data folder over stdio. There is no network listener.</p>
<p>This window does not call person_confirm, person_set_birthdate, or person_propagate.</p>
<pre class="match">{snippet}</pre>
<p class="meta">Add <code>--apply</code> only for a session that should write. The apply gate is unchanged.</p>"#,
        snippet = html_escape(&snippet)
    );
    layout(
        library,
        "Albumen agents",
        "agents",
        &json!({}),
        &format!("<h2>Agents</h2>{body}"),
    )
}

fn diagnostics_page(library: &Library) -> String {
    let report = library
        .call("diagnostics", &json!({}))
        .unwrap_or_else(|err| json!({"error": err}));
    let job = report["job"].as_str().unwrap_or("idle");
    let state = report["state"].as_str().unwrap_or("idle");
    let scanned = report["files_scanned"].as_u64().unwrap_or(0);
    let rate = report["files_per_second"].as_f64().unwrap_or(0.0);
    let cache = report["preview_cache_bytes"].as_u64().unwrap_or(0);
    let disk = report["data_folder_bytes"].as_u64().unwrap_or(0);
    let mut recent = String::new();
    if let Some(lines) = report.get("recent").and_then(Value::as_array) {
        for line in lines {
            let level = line["level"].as_str().unwrap_or("");
            let message = line["message"].as_str().unwrap_or("");
            let at = line["at"].as_str().unwrap_or("");
            recent.push_str(&format!(
                "<li>{} {} {}</li>",
                html_escape(at),
                html_escape(level),
                html_escape(message)
            ));
        }
    }
    if recent.is_empty() {
        recent = "<li>No log lines yet.</li>".to_string();
    }
    let body = format!(
        r#"<p>This page is drawn on this computer. Activity stays in the data folder.</p>
<article class="match"><p>Job: {job} ({state})</p><p>Files scanned: {scanned}</p><p>Files read per second: {rate:.1}</p><p>Preview cache: {cache} bytes</p><p>Data folder: {disk} bytes</p></article>
<h2>Recent</h2>
<ul class="gaps">{recent}</ul>
<p><a href="/diagnostics-report">Save report</a> · <a href="/diagnostics-report?redact=1">Save report with paths redacted</a></p>"#
    );
    layout(
        library,
        "Albumen diagnostics",
        "diagnostics",
        &json!({}),
        &format!("<h2>Diagnostics</h2>{body}"),
    )
}

fn diagnostics_report(
    stream: &mut TcpStream,
    library: &Library,
    path: &str,
) -> std::io::Result<()> {
    let redact = query_flag(path, "redact");
    let report = library
        .call("diagnostics", &json!({"redact": redact}))
        .unwrap_or_else(|err| json!({"error": err}));
    let mut bytes = serde_json::to_vec_pretty(&report).unwrap_or_else(|_| b"{}".to_vec());
    bytes.push(b'\n');
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Disposition: attachment; filename=\"albumen-diagnostics.json\"\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        bytes.len()
    )?;
    stream.write_all(&bytes)?;
    let _ = stream.flush();
    Ok(())
}

fn export_page(library: &Library, path: &str) -> String {
    let mut args = json!({});
    if let Some(person) = query_value(path, "person") {
        args["person"] = json!(person);
    }
    if let Some(year) = query_value(path, "year") {
        args["year"] = json!(year);
    }
    let listed = albumen_mcp::selection::describe(library.root(), &args)
        .unwrap_or_else(|err| json!({"error": err}));
    let mut body = String::from(
        "<p>Captions use confirmed names. export_pdf writes this list. This page does not copy a file.</p>",
    );
    if let Some(error) = listed.get("error").and_then(Value::as_str) {
        body.push_str(&format!("<p class=\"error\">{}</p>", html_escape(error)));
    }
    if let Some(captions) = listed.get("captions").and_then(Value::as_array) {
        for caption in captions {
            let file = caption["file"].as_str().unwrap_or("");
            let lines = caption
                .get("lines")
                .and_then(Value::as_array)
                .map(|lines| {
                    lines
                        .iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join(" ")
                })
                .unwrap_or_default();
            body.push_str(&format!(
                "<article class=\"match\"><p>{}</p><p>{}</p></article>",
                html_escape(file),
                html_escape(&lines)
            ));
        }
    }
    let unnamed = listed["unnamed"].as_array().map(Vec::len).unwrap_or(0);
    let missing = listed["missing_birthdate"]
        .as_array()
        .map(|list| {
            list.iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default();
    let missing = if missing.is_empty() {
        "none".to_string()
    } else {
        html_escape(&missing)
    };
    body.push_str(&format!(
        "<p>{unnamed} files have no confirmed name. Missing a birthdate: {missing}</p>"
    ));
    layout(
        library,
        "Albumen captions",
        "export",
        &json!({}),
        &format!("<h2>Captions</h2><div class=\"grid\">{body}</div>"),
    )
}

fn places_page(library: &Library, path: &str) -> String {
    let tiles = query_flag(path, "tiles");
    let listed = match library.call("places", &json!({})) {
        Ok(value) => value,
        Err(err) => json!({"error": err}),
    };
    let error = listed.get("error").and_then(Value::as_str).unwrap_or("");
    let without = listed["without_gps"].as_u64().unwrap_or(0);
    let mut dots = String::new();
    if let Some(places) = listed.get("places").and_then(Value::as_array) {
        let mut cells: std::collections::BTreeMap<(i32, i32), u64> =
            std::collections::BTreeMap::new();
        for place in places {
            let lat = place["latitude"].as_f64().unwrap_or(0.0);
            let lon = place["longitude"].as_f64().unwrap_or(0.0);
            let key = (lat.round() as i32, lon.round() as i32);
            *cells.entry(key).or_insert(0) += 1;
        }
        for ((lat, lon), count) in cells {
            let x = ((lon as f64 + 180.0) / 360.0 * 640.0).clamp(8.0, 632.0);
            let y = ((90.0 - lat as f64) / 180.0 * 320.0).clamp(8.0, 312.0);
            dots.push_str(&format!(
                "<circle class=\"dot\" cx=\"{x:.1}\" cy=\"{y:.1}\" r=\"6\"><title>{count}</title></circle>"
            ));
        }
    }
    let notice = if tiles {
        "<p id=\"tiles-notice\">Online tiles send these locations off this computer. None are loaded.</p>"
    } else {
        ""
    };
    let missing = if without == 1 {
        "1 photo has no location.".to_string()
    } else {
        format!("{without} photos have no location.")
    };
    let error_html = if error.is_empty() {
        String::new()
    } else {
        format!("<p class=\"error\">{}</p>", html_escape(error))
    };
    layout(
        library,
        "Albumen places",
        "places",
        &json!({}),
        &format!(
            r##"<h2>Places</h2>
<p class="meta">{missing}</p>
{notice}
{error_html}
<svg class="map" viewBox="0 0 640 320" role="img" aria-label="Locations on a latitude and longitude grid">
<rect width="640" height="320" fill="#1c1f26"></rect>
<line x1="0" y1="160" x2="640" y2="160" stroke="#2c313a"></line>
<line x1="320" y1="0" x2="320" y2="320" stroke="#2c313a"></line>
{dots}
</svg>
<p class="meta">This map is drawn here. It does not fetch tiles.</p>"##,
            missing = html_escape(&missing),
            notice = notice,
            error_html = error_html,
            dots = dots,
        ),
    )
}

fn contact_page(library: &Library, path: &str) -> String {
    let cluster = query_value(path, "cluster").unwrap_or_else(|| "c0".to_string());
    let sheet = match library.call("contact_sheet", &json!({"cluster": cluster})) {
        Ok(value) => value,
        Err(err) => json!({"error": err}),
    };
    let mut cards = String::new();
    if let Some(faces) = sheet.get("faces").and_then(Value::as_array) {
        for face in faces {
            let id = face["face_id"].as_str().unwrap_or("");
            cards.push_str(&format!(
                "<article class=\"match\"><img class=\"thumb\" alt=\"\" src=\"/crop?id={}\"><p>{}</p></article>",
                attr_escape(id),
                html_escape(id)
            ));
        }
    }
    if cards.is_empty() {
        cards = "<p class=\"empty\">No faces on this sheet.</p>".to_string();
    }
    layout(
        library,
        "Albumen contact sheet",
        "faces",
        &json!({}),
        &format!("<h2>Contact sheet</h2><div class=\"grid\">{cards}</div>"),
    )
}

fn crop(stream: &mut TcpStream, library: &Library, path: &str) -> std::io::Result<()> {
    let Some(id) = query_value(path, "id") else {
        return write_response(stream, 404, "text/plain", b"missing");
    };
    match albumen_mcp::faces::crop_file(library.root(), &id) {
        Ok(file) => match std::fs::read(file) {
            Ok(bytes) => write_response(stream, 200, "image/jpeg", &bytes),
            Err(_) => write_response(stream, 404, "text/plain", b"missing"),
        },
        Err(_) => write_response(stream, 403, "text/plain", b"refused"),
    }
}

fn people_page(library: &Library) -> String {
    let status = library
        .call("faces_status", &json!({}))
        .unwrap_or_else(|err| json!({"error": err}));
    let mut body = String::from(
        "<p>This page lists ranked candidates. It does not write a name. person_confirm with confirm true writes the data folder only.</p>",
    );
    if !status["cutoff"].is_number() {
        body.push_str("<p class=\"empty\">This library has no cutoff for this model. faces_calibrate writes one.</p>");
    } else {
        body.push_str(&format!(
            "<p>Cutoff {} for {}.</p>",
            status["cutoff"],
            html_escape(status["model_id"].as_str().unwrap_or(""))
        ));
        let sheet = library
            .call("contact_sheet", &json!({"limit": 500}))
            .unwrap_or_else(|err| json!({"error": err}));
        let mut names = std::collections::BTreeSet::new();
        if let Some(faces) = sheet.get("faces").and_then(Value::as_array) {
            for face in faces {
                if face["state"].as_str() == Some("confirmed") {
                    if let Some(name) = face["label"].as_str() {
                        names.insert(name.to_string());
                    }
                }
            }
        }
        for name in names {
            body.push_str(&format!("<h2>{}</h2>", html_escape(&name)));
            if let Some(sha) = sheet
                .get("faces")
                .and_then(Value::as_array)
                .and_then(|faces| {
                    faces.iter().find(|face| {
                        face["state"].as_str() == Some("confirmed")
                            && face["label"].as_str() == Some(name.as_str())
                    })
                })
                .and_then(|face| face["sha256"].as_str())
            {
                let age = library
                    .call("person_age", &json!({"name": name, "sha256": sha}))
                    .unwrap_or_else(|err| json!({"error": err}));
                let years = if age["age_years"].is_number() {
                    age["age_years"].to_string()
                } else {
                    "blank".to_string()
                };
                body.push_str(&format!("<p>age {years}</p>"));
            }
            let listed = library
                .call("person_propagate", &json!({"name": name}))
                .unwrap_or_else(|err| json!({"error": err}));
            let candidates = listed
                .get("candidates")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            if candidates.is_empty() {
                body.push_str("<p class=\"empty\">No candidates at or above the cutoff.</p>");
            }
            for candidate in candidates {
                let review = if candidate["uncertain"].as_bool() == Some(true) {
                    "review"
                } else {
                    "ready"
                };
                let id = candidate["face_id"].as_str().unwrap_or("");
                body.push_str(&format!(
                    "<article class=\"match\"><img class=\"thumb\" alt=\"\" src=\"/crop?id={}\"><p>{} {}</p></article>",
                    attr_escape(id),
                    candidate["score"],
                    review
                ));
            }
        }
    }
    layout(
        library,
        "Albumen people",
        "people",
        &json!({}),
        &format!("<h2>People</h2><div class=\"grid\">{body}</div>"),
    )
}

fn faces_page(library: &Library) -> String {
    let status = match library.call("faces_status", &json!({})) {
        Ok(value) => value,
        Err(err) => json!({"error": err}),
    };
    let error = status.get("error").and_then(Value::as_str).unwrap_or("");
    let faces = status["faces"].as_u64().unwrap_or(0);
    let clusters = status["clusters"].as_u64().unwrap_or(0);
    let model = status["model_id"].as_str().unwrap_or("");
    let error_html = if error.is_empty() {
        String::new()
    } else {
        format!("<p class=\"error\">{}</p>", html_escape(error))
    };
    layout(
        library,
        "Albumen faces",
        "faces",
        &json!({}),
        &format!(
            "<h2>Faces</h2>{error_html}<p id=\"faces\">{faces} faces in {clusters} clusters</p><p class=\"meta\">Model {model}. The synthetic backend does not download weights. YuNet and SFace download only after consent.</p>"
        ),
    )
}

fn events_page(library: &Library) -> String {
    let listed = match library.call("events", &json!({})) {
        Ok(value) => value,
        Err(err) => json!({"error": err}),
    };
    let error = listed.get("error").and_then(Value::as_str).unwrap_or("");
    let mut cards = String::new();
    if let Some(events) = listed.get("events").and_then(Value::as_array) {
        for event in events {
            let id = event["id"].as_str().unwrap_or("");
            let name = event["name"].as_str().unwrap_or("");
            let start = event["start"].as_str().unwrap_or("");
            let end = event["end"].as_str().unwrap_or("");
            let span = if start.is_empty() {
                "Undated".to_string()
            } else if start == end {
                start.to_string()
            } else {
                format!("{start} – {end}")
            };
            let count = event["count"].as_u64().unwrap_or(0);
            let count_label = if count == 1 {
                "1 photo".to_string()
            } else {
                format!("{count} photos")
            };
            let path = event["path"].as_str().unwrap_or("");
            let thumb = if path.is_empty() {
                "<div class=\"thumb\"></div>".to_string()
            } else {
                format!(
                    "<img class=\"thumb\" alt=\"\" src=\"/preview?library=1&amp;stored={}\">",
                    attr_escape(path)
                )
            };
            let members = event["members"].as_array();
            let mut split = String::new();
            if let Some(members) = members {
                if members.len() > 1 {
                    let hashes: Vec<&str> = members.iter().filter_map(Value::as_str).collect();
                    split.push_str("<div class=\"members\">");
                    for (index, hash) in hashes.iter().enumerate() {
                        if index > 0 {
                            let after = hashes[index..].join(",");
                            split.push_str(&format!(
                                "<button type=\"button\" class=\"split\" data-id=\"{}\" data-after=\"{}\">Split</button>",
                                attr_escape(id),
                                attr_escape(&after)
                            ));
                        }
                        let _ = hash;
                    }
                    split.push_str("</div>");
                }
            }
            cards.push_str(&format!(
                r#"<article class="event" draggable="true" data-id="{id}" data-name="{name}"><div class="gap" data-before="{id}"></div>{thumb}<h2>{name}</h2><p class="span">{span}</p><p class="count">{count_label}</p>{split}</article>"#,
                id = attr_escape(id),
                name = attr_escape(name),
                thumb = thumb,
                span = html_escape(&span),
                count_label = count_label,
                split = split,
            ));
        }
    }
    let grid = if cards.is_empty() {
        "<p class=\"empty\">This library has no pictures yet.</p>".to_string()
    } else {
        format!("<div class=\"grid\" id=\"events\">{cards}</div>")
    };
    let error_html = if error.is_empty() {
        String::new()
    } else {
        format!("<p class=\"error\">{}</p>", html_escape(error))
    };
    format!(
        r#"<!doctype html>
<html lang="en"><head><meta charset="utf-8"><title>Albumen events</title>
<style>
:root {{ color-scheme: dark; }}
body {{ margin: 0; background: #14161b; color: #e8eaed; font: 16px/1.45 -apple-system, sans-serif; }}
main {{ max-width: 980px; margin: 0 auto; padding: 32px 20px 64px; }}
h1 {{ font-size: 22px; font-weight: 600; margin: 0 0 8px; }}
p.lead, .span, .count {{ color: #aeb4be; }}
.grid {{ display: grid; grid-template-columns: repeat(auto-fill, 220px); gap: 18px; }}
.event {{ background: #1c1f26; border: 1px solid #2c313a; border-radius: 12px; padding: 12px; }}
.event h2 {{ font-size: 16px; margin: 10px 0 0; }}
.thumb {{ width: 196px; height: 146px; object-fit: cover; border-radius: 8px; background: #2a2e37; display: block; }}
.gap {{ height: 8px; }}
.split {{ margin-top: 8px; background: #2a2e37; color: #e8eaed; border: 0; border-radius: 8px; padding: 4px 8px; }}
.error {{ color: #f0c4c0; }}
</style></head><body>
<main>
<h1>Albumen</h1>
<p class="lead">Drag one event onto another to merge. Drop it on the line above an event to reorder. Split puts the later photos in a new event. The folders stay where they are.</p>
<p class="state" id="state">Events</p>
{error_html}
{grid}
</main>
{script}
</body></html>"#,
        error_html = error_html,
        grid = grid,
        script = EVENTS_SCRIPT,
    )
}

const EVENTS_SCRIPT: &str = r#"<script>
function albumenHeaders() {
  const token = document.querySelector('meta[name="albumen-csrf"]');
  return {
    "content-type": "application/json",
    "x-albumen": "1",
    "x-albumen-csrf": token ? token.content : ""
  };
}
function post(body) {
  fetch("/api/event", {
    method: "POST",
    headers: albumenHeaders(),
    body: JSON.stringify(body)
  }).then(() => location.reload());
}
let dragId = "";
document.querySelectorAll(".event").forEach((card) => {
  card.addEventListener("dragstart", () => { dragId = card.dataset.id || ""; });
  card.addEventListener("dragover", (event) => event.preventDefault());
  card.addEventListener("drop", (event) => {
    event.preventDefault();
    const target = card.dataset.id;
    if (!dragId || dragId === target) return;
    post({ tool: "event_merge", ids: [target, dragId], name: card.dataset.name || "Merged" });
  });
  const gap = card.querySelector(".gap");
  if (!gap) return;
  gap.addEventListener("dragover", (event) => event.preventDefault());
  gap.addEventListener("drop", (event) => {
    event.preventDefault();
    event.stopPropagation();
    const ids = [...document.querySelectorAll(".event")].map((item) => item.dataset.id);
    const from = ids.indexOf(dragId);
    if (from < 0) return;
    ids.splice(from, 1);
    const before = ids.indexOf(card.dataset.id);
    ids.splice(before < 0 ? ids.length : before, 0, dragId);
    post({ tool: "event_order", ids });
  });
});
document.querySelectorAll(".split").forEach((button) => {
  button.addEventListener("click", () => {
    const sha256s = (button.dataset.after || "").split(",").filter(Boolean);
    post({ tool: "event_split", id: button.dataset.id, sha256s, name: "Split" });
  });
});
</script>"#;

fn library_pictures(root: &std::path::Path) -> Vec<String> {
    let mut pictures = Vec::new();
    walk_pictures(root, root, &mut pictures);
    pictures.sort();
    pictures
}

fn walk_pictures(root: &std::path::Path, dir: &std::path::Path, pictures: &mut Vec<String>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            walk_pictures(root, &path, pictures);
            continue;
        }
        if !meta.is_file() {
            continue;
        }
        let extension = path
            .extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if !matches!(
            extension.as_str(),
            "jpg" | "jpeg" | "png" | "gif" | "webp" | "heic" | "tif" | "tiff"
        ) {
            continue;
        }
        let Ok(relative) = path.strip_prefix(root) else {
            continue;
        };
        let text = relative
            .components()
            .map(|component| component.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/");
        if text
            .split('/')
            .any(|part| part.is_empty() || part == "." || part == "..")
        {
            continue;
        }
        pictures.push(text);
    }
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
<p><a id="settings" href="/?view=paths">Settings</a></p>
<pre id="raw">{raw}</pre>
</main>
<script>
const confirm = {confirm_js};
async function call(action, confirm) {{
  const token = document.querySelector('meta[name="albumen-csrf"]');
  const r = await fetch('/api/apply-check', {{
    method: 'POST',
    headers: {{
      'content-type': 'application/json',
      'x-albumen': '1',
      'x-albumen-csrf': token ? token.content : ''
    }},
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

fn attr_escape(text: &str) -> String {
    html_escape(text).replace('"', "&quot;")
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

const MAX_REQUEST: usize = 64 * 1024;

fn read_request(stream: &mut TcpStream) -> std::io::Result<Vec<u8>> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8 * 1024];
    loop {
        if request_complete(&buf) {
            if let Some(end) = header_end(&buf) {
                if let Some(total) = end.checked_add(content_length(&buf[..end])) {
                    if buf.len() > total {
                        buf.truncate(total);
                    }
                }
            }
            break;
        }
        if buf.len() >= MAX_REQUEST {
            break;
        }
        let room = (MAX_REQUEST - buf.len()).min(chunk.len());
        let n = stream.read(&mut chunk[..room])?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    Ok(buf)
}

fn header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4)
        .position(|window| window == b"\r\n\r\n")
        .map(|index| index + 4)
}

fn content_length(headers: &[u8]) -> usize {
    let text = String::from_utf8_lossy(headers);
    for line in text.lines() {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        if name.trim().eq_ignore_ascii_case("content-length") {
            let Ok(parsed) = value.trim().parse::<u64>() else {
                return 0;
            };
            return usize::try_from(parsed).unwrap_or(usize::MAX);
        }
    }
    0
}

fn request_complete(buf: &[u8]) -> bool {
    let Some(end) = header_end(buf) else {
        return false;
    };
    let Some(total) = end.checked_add(content_length(&buf[..end])) else {
        return true;
    };
    buf.len() >= total
}

fn body_after_headers(buf: &[u8]) -> &[u8] {
    let marker = b"\r\n\r\n";
    buf.windows(4)
        .position(|window| window == marker)
        .map(|index| &buf[index + 4..])
        .unwrap_or(b"")
}

fn write_html(stream: &mut TcpStream, server: &GuiServer, body: &str) -> std::io::Result<()> {
    let meta = format!("<meta name=\"albumen-csrf\" content=\"{}\">", server.csrf);
    let mut html = body.to_string();
    if let Some(index) = html.find("<head>") {
        html.insert_str(index + "<head>".len(), &meta);
    }
    let cookie = format!(
        "albumen_session={}; HttpOnly; SameSite=Strict; Path=/",
        server.session
    );
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nSet-Cookie: {cookie}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        html.len()
    )?;
    stream.write_all(html.as_bytes())?;
    let _ = stream.flush();
    Ok(())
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
        500 => "Error",
        503 => "Loading",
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

#[cfg(test)]
mod tests {
    #[test]
    fn the_first_page_asks_for_the_photo_folder() {
        let page = super::choose_page();
        assert!(page.contains("Choose your photo folder"));
        assert!(page.contains("id=\"library-path\""));
        assert!(page.contains("Settings"));
        assert!(page.contains("data folder"));
    }
}
