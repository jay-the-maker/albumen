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
    let server = GuiServer {
        library,
        session: launch_secret(),
        csrf: launch_secret(),
        port,
    };
    serve(listener, server);
    Ok(())
}

struct GuiServer {
    library: Library,
    session: String,
    csrf: String,
    port: u16,
}

fn launch_secret() -> String {
    let mut bytes = [0u8; 32];
    getrandom::getrandom(&mut bytes).expect("albumen gui needs a per-launch token");
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn serve(listener: TcpListener, server: GuiServer) {
    for conn in listener.incoming() {
        let Ok(mut stream) = conn else { continue };
        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
        let _ = handle(&mut stream, &server);
    }
}

fn handle(stream: &mut TcpStream, server: &GuiServer) -> std::io::Result<()> {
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
    let library = &server.library;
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
        } else if path == "/api/event" || path == "/api/smart" || path == "/api/faces" {
            match library.event_from_window(&value) {
                Ok(value) => value,
                Err(err) => json!({"error": err}),
            }
        } else {
            json!({"error": "not found"})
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
        "Not saved"
    } else if setting {
        "Saved"
    } else {
        "Paths"
    };
    let lead = if error.is_some() {
        "That folder is inside the photo library. Albumen left it unused."
    } else if result.get("dry_run").and_then(Value::as_bool) == Some(true) {
        "Nothing is saved yet."
    } else {
        "The photo library, the notes folder, and the folder where copies land."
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
<article id="staging"><h2>Copies</h2><p class="path">{staging_path}</p><p class="from">{staging_from}</p></article>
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
        "Not saved"
    } else if result.get("applied").and_then(Value::as_bool) == Some(true) {
        "Imported"
    } else if view == "provenance" {
        "History"
    } else {
        "Import"
    };
    let summary = if let Some(rows) = result.get("rows").and_then(Value::as_array) {
        format!("{} sources", rows.len())
    } else if result.get("dry_run").and_then(Value::as_bool) == Some(true) {
        format!(
            "{} to copy. {} already stored.",
            result["would_copy"].as_u64().unwrap_or(0),
            result["verified_skip"].as_u64().unwrap_or(0)
        )
    } else if result.get("applied").and_then(Value::as_bool) == Some(true) {
        format!(
            "Copied {}. {} already stored.",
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
        lead: "Albumen only reads the original folder. Each copy is checked.",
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
        "Not saved"
    } else if refresh.get("applied").and_then(Value::as_bool) == Some(true) {
        "Saved"
    } else {
        "Duplicates"
    };
    let summary = if refresh.get("dry_run").and_then(Value::as_bool) == Some(true) {
        format!(
            "{}. No file is removed.",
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
        lead: "Identical photos stay one picture. Every copy stays where it is.",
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
<details id="raw"><summary>Details</summary><pre>{raw}</pre></details>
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

fn counted(n: u64, one: &str, many: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{n} {many}")
    }
}

fn kind_label(kind: &str) -> &str {
    match kind {
        "folder" => "Folder",
        "synced-folder" => "Synced folder",
        "account-export" => "Takeout",
        "shared-zip" => "Shared archive",
        "photos-library" => "Photos library",
        _ => kind,
    }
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
        let kind = kind_label(row["kind"].as_str().unwrap_or(""));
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
                let kind = kind_label(source["kind"].as_str().unwrap_or(""));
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
        format!("<div class=\"grid photos\" data-grid=\"dark\">{cells}</div>")
    };
    let error_html = if error.is_empty() {
        String::new()
    } else {
        format!("<p class=\"error\">{}</p>", html_escape(&error))
    };
    let body = format!(
        r#"<p class="lead" id="keys">Select a picture. Keys 0–5 set the stars. P marks a pick, X marks a reject, U clears that mark, and F marks a favorite.</p>
<p class="state" id="state">Ratings</p>
{error_html}
{grid}
{script}"#,
        error_html = error_html,
        grid = grid,
        script = RATINGS_SCRIPT,
    );
    let albums = library
        .call("albums", &json!({}))
        .unwrap_or_else(|_| json!({}));
    layout(library, "Albumen ratings", "photos", &albums, &body)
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
            let origin = album_source(album);
            let count = album["count"].as_u64().unwrap_or(0);
            detail.push_str(&format!(
                "<article class=\"album\"><h2>{}</h2><p class=\"meta\">{} · {}</p>",
                html_escape(name),
                html_escape(&origin),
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
                        let reason = gap_reason(gap["reason"].as_str().unwrap_or(""));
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
        &format!(
            "{error_html}{detail}{form}{script}",
            form = ALBUM_IMPORT,
            script = ALBUM_SCRIPT
        ),
    )
}

fn gap_reason(reason: &str) -> &str {
    match reason {
        "no provenance row" => "Not copied into the library yet",
        "missing file" => "Missing from the library",
        other => other,
    }
}

fn album_source(album: &Value) -> String {
    let origin = album["origin"].as_str().unwrap_or("");
    let from = album["from"].as_str().unwrap_or("");
    if origin == "user" {
        "Your album".to_string()
    } else if from.to_ascii_lowercase().contains(".photoslibrary") {
        "Photos library".to_string()
    } else if origin == "imported" {
        "Imported".to_string()
    } else {
        origin.to_string()
    }
}

const ALBUM_IMPORT: &str = r#"<form id="album-import">
<p class="meta">Choose a Takeout folder or a Photos library. Albumen only reads it. A Photos library is copied aside and checked before its albums are read.</p>
<label>Folder <input id="album-from" name="from" type="text" spellcheck="false" autocomplete="off"></label>
<label>Type <select id="album-kind" name="kind">
<option value="account-export">Takeout folder</option>
<option value="photos-library">Photos library</option>
</select></label>
<button type="submit">Read albums</button>
<p class="state" id="album-import-state"></p>
</form>"#;

const ALBUM_SCRIPT: &str = r#"<script>
function albumenHeaders() {
  const token = document.querySelector('meta[name="albumen-csrf"]');
  return {
    "content-type": "application/json",
    "x-albumen": "1",
    "x-albumen-csrf": token ? token.content : ""
  };
}
const albumForm = document.getElementById("album-import");
if (albumForm) {
  albumForm.addEventListener("submit", (event) => {
    event.preventDefault();
    const from = document.getElementById("album-from").value;
    const kind = document.getElementById("album-kind").value;
    fetch("/api/album", {
      method: "POST",
      headers: albumenHeaders(),
      body: JSON.stringify({ tool: "album_import", from: from, kind: kind })
    }).then((response) => response.json()).then((body) => {
      if (body.applied) location.reload();
      const state = document.getElementById("album-import-state");
      if (state) state.textContent = body.error || "Read.";
    });
  });
}
</script>"#;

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
            let reason = if item["album_gap"].as_bool() == Some(true) {
                "Missing from the library"
            } else if item["capture_conflict"].as_bool() == Some(true) {
                "Capture times differ"
            } else {
                ""
            };
            let note = if reason.is_empty() {
                String::new()
            } else {
                format!("<p class=\"meta\">{}</p>", html_escape(reason))
            };
            rows.push_str(&format!(
                "<article class=\"match\"><p>{}</p>{note}</article>",
                html_escape(path),
                note = note,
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
        &format!(
            "<h2>{}</h2>{error_html}{form}{rows}{script}",
            html_escape(name),
            error_html = error_html,
            form = SMART_FORM,
            rows = rows,
            script = SMART_SCRIPT,
        ),
    )
}

const SMART_FORM: &str = r#"<form id="smart-save">
<p class="meta">Save which pictures belong here. Needs review is always listed.</p>
<label>Name <input id="smart-name" name="name" type="text" autocomplete="off"></label>
<label>Pictures where <select id="smart-field">
<option value="rating">the stars</option>
<option value="flag">the mark</option>
<option value="favorite">favorite</option>
<option value="captured">the date</option>
<option value="album">the album</option>
<option value="event">the event</option>
</select></label>
<label>Match <select id="smart-cmp">
<option value="eq">is</option>
<option value="gte">is at least</option>
<option value="lte">is at most</option>
</select></label>
<label>Looking for <input id="smart-value" type="text" autocomplete="off"></label>
<button type="submit">Save smart album</button>
<p class="state" id="smart-save-state"></p>
</form>"#;

const SMART_SCRIPT: &str = r#"<script>
function albumenHeaders() {
  const token = document.querySelector('meta[name="albumen-csrf"]');
  return {
    "content-type": "application/json",
    "x-albumen": "1",
    "x-albumen-csrf": token ? token.content : ""
  };
}
const smartForm = document.getElementById("smart-save");
if (smartForm) {
  smartForm.addEventListener("submit", (event) => {
    event.preventDefault();
    const name = document.getElementById("smart-name").value;
    const field = document.getElementById("smart-field").value;
    const cmp = document.getElementById("smart-cmp").value;
    let value = document.getElementById("smart-value").value;
    if (field === "rating") value = Number(value);
    else if (field === "favorite") value = value === "true";
    fetch("/api/smart", {
      method: "POST",
      headers: albumenHeaders(),
      body: JSON.stringify({ tool: "smart_album_put", name: name, rules: { field: field, cmp: cmp, value: value } })
    }).then((response) => response.json()).then((body) => {
      if (body.applied && body.id) {
        location.assign("/?view=smart&id=" + encodeURIComponent(body.id));
        return;
      }
      const state = document.getElementById("smart-save-state");
      if (state) state.textContent = body.error || "That album was not saved.";
    });
  });
}
</script>"#;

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
body {{ margin: 0; background: #000; color: #fff; font: 15px/1.45 ui-sans-serif, sans-serif; }}
.app {{ display: grid; grid-template-columns: 200px 1fr; min-height: 100vh; }}
nav {{ background: #000; padding: 20px 0; border-right: 1px solid #222; }}
nav h1 {{ font-size: 15px; font-weight: 500; margin: 0 16px 16px; letter-spacing: 0.08em; }}
nav h2 {{ font-size: 11px; letter-spacing: 0.12em; text-transform: uppercase; color: #888; margin: 18px 16px 6px; font-weight: 500; }}
nav a, nav .later {{ display: block; color: #ccc; text-decoration: none; padding: 5px 16px; }}
nav a.current {{ color: #fff; background: #161616; }}
nav .sub {{ padding-left: 28px; }}
nav .later {{ color: #666; }}
main {{ padding: 24px 20px 48px; background: #000; }}
h2 {{ font-size: 15px; font-weight: 500; margin: 0 0 12px; }}
.lead, .meta, .span, .count, .imported {{ color: #888; }}
.grid {{ display: grid; grid-template-columns: repeat(auto-fill, 168px); gap: 12px; }}
.grid.events {{ grid-template-columns: repeat(auto-fill, 220px); }}
.cell, .event, .album, .match {{ background: #0c0c0c; border: 1px solid #2a2a2a; padding: 8px; margin: 0 0 12px; }}
.grid > .cell, .grid > .event {{ margin: 0; }}
.cell.selected {{ border-color: #fff; }}
.album h2, .event h2 {{ margin: 8px 0 0; font-size: 15px; }}
.cell .thumb, .event .thumb {{ width: 100%; height: 148px; object-fit: cover; background: #111; display: block; }}
.event .thumb {{ height: 120px; }}
.match .thumb {{ width: 72px; height: 72px; object-fit: cover; background: #111; display: block; }}
.stars {{ margin-top: 8px; }}
.star {{ background: none; border: 0; color: #555; font-size: 16px; padding: 0 1px; cursor: pointer; }}
.star.on {{ color: #fff; }}
.cell:hover .star {{ color: #aaa; }}
.cell:hover .star.on {{ color: #fff; }}
.mark, .heart {{ margin: 4px 0 0; font-size: 13px; color: #fff; }}
.gaps {{ margin: 10px 0 0; padding-left: 18px; color: #ccc; }}
.gaps li {{ margin: 4px 0; }}
.match p {{ margin: 0; }}
.map {{ width: 100%; max-width: 640px; background: #000; display: block; }}
.dot {{ fill: #fff; }}
.gap {{ height: 6px; }}
.split, button, input, select {{ background: #000; color: #fff; border: 1px solid #444; padding: 4px 8px; font: inherit; }}
form {{ margin: 0 0 20px; }}
form label {{ display: block; margin: 8px 0; color: #ccc; }}
form input, form select {{ display: block; width: 100%; max-width: 420px; margin-top: 4px; padding: 6px 8px; }}
.error {{ color: #ccc; }}
.empty {{ color: #888; }}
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
<a class="{events_class}" href="/?view=events">Events</a>
<a class="{photos_class}" href="/?view=ratings">Photos</a>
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
        events_class = if current == "events" {
            "sub current"
        } else {
            "sub"
        },
        photos_class = if current == "photos" {
            "sub current"
        } else {
            "sub"
        },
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
        r#"<p>An agent on this computer uses this same library and these same notes. Nothing here is sent over the network.</p>
<p>This window does not confirm a name, set a birthdate, or suggest other faces.</p>
<p>Paste this into the agent's settings.</p>
<pre class="match">{snippet}</pre>
<p class="meta">The sample only reads. Give the session permission to save when it should keep changes.</p>"#,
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
        r#"<p>This page is drawn on this computer. Activity stays with Albumen's notes.</p>
<article class="match"><p>Activity: {job} ({state})</p><p>Files scanned: {scanned}</p><p>Files read per second: {rate:.1}</p><p>Preview cache: {cache} bytes</p><p>Notes folder: {disk} bytes</p></article>
<h2>Recent</h2>
<ul class="gaps">{recent}</ul>
<p><a href="/diagnostics-report">Save report</a> · <a href="/diagnostics-report?redact=1">Save report without file paths</a></p>"#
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
        "<p>Captions use names you have confirmed. This list does not copy a photo.</p>",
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
    let unnamed_label = if unnamed == 1 {
        "1 file has no confirmed name.".to_string()
    } else {
        format!("{unnamed} files have no confirmed name.")
    };
    body.push_str(&format!(
        "<p>{unnamed_label} Missing a birthdate: {missing}</p>"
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
        "<p id=\"tiles-notice\">A map from the internet would send these locations off this computer. None is loaded.</p>"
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
<rect width="640" height="320" fill="#000"></rect>
<line x1="0" y1="160" x2="640" y2="160" stroke="#333"></line>
<line x1="320" y1="0" x2="320" y2="320" stroke="#333"></line>
{dots}
</svg>
<p class="meta">This map is drawn on this computer. It does not load a map from the internet.</p>"##,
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
        "<p>These are suggestions for names you have already confirmed. This page does not save a name.</p>",
    );
    if !status["cutoff"].is_number() {
        body.push_str("<p class=\"empty\">This library has no match threshold yet.</p>");
    } else {
        body.push_str(&format!(
            "<p>Suggestions at or above {}.</p>",
            status["cutoff"]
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
                    format!("Age {}", age["age_years"])
                } else {
                    "Age unknown".to_string()
                };
                body.push_str(&format!("<p>{years}</p>"));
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
                body.push_str("<p class=\"empty\">No further suggestions.</p>");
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
    let faces_label = counted(status["faces"].as_u64().unwrap_or(0), "face", "faces");
    let clusters_label = counted(
        status["clusters"].as_u64().unwrap_or(0),
        "cluster",
        "clusters",
    );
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
            "<h2>Faces</h2>{error_html}<p id=\"faces\">{faces_label} in {clusters_label}</p><p class=\"meta\">Grouping stays on this computer.</p><p class=\"meta\">{model}</p>"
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
            let dates = if start.is_empty() {
                String::new()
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
            let subtitle = if dates.is_empty() || dates == name {
                count_label.clone()
            } else {
                format!("{dates} · {count_label}")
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
            let order = event["order"].as_u64().unwrap_or(0);
            cards.push_str(&format!(
                r#"<article class="event" draggable="true" data-id="{id}" data-name="{name}" data-order="{order}"><div class="gap" data-before="{id}"></div>{thumb}<h2>{name}</h2><p class="span">{subtitle}</p>{split}</article>"#,
                id = attr_escape(id),
                name = attr_escape(name),
                order = order,
                thumb = thumb,
                subtitle = html_escape(&subtitle),
                split = split,
            ));
        }
    }
    let grid = if cards.is_empty() {
        "<p class=\"empty\">This library has no pictures yet.</p>".to_string()
    } else {
        format!("<div class=\"grid events\" id=\"events\" data-grid=\"dark\">{cards}</div>")
    };
    let error_html = if error.is_empty() {
        String::new()
    } else {
        format!("<p class=\"error\">{}</p>", html_escape(error))
    };
    let body = format!(
        r#"<p class="lead">Drag one event onto another to combine them. Drop it on the line above an event to change the order. Split keeps the later photos as their own event. The photo folders stay where they are.</p>
<p class="state" id="state">Events</p>
{error_html}
{grid}
{script}"#,
        error_html = error_html,
        grid = grid,
        script = EVENTS_SCRIPT,
    );
    let albums = library
        .call("albums", &json!({}))
        .unwrap_or_else(|_| json!({}));
    layout(library, "Albumen events", "events", &albums, &body)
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
</main>
<script>
const confirm = {confirm_js};
function plain(value) {{
  if (!value) return "";
  if (value.needs_confirm) return "A name is saved only after you confirm it.";
  if (value.dry_run) return "";
  if (value.applied) return "Ready. This check does not change the photo library.";
  return value.error || "";
}}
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
call('note', false).then(v => {{ document.getElementById('note-detail').textContent = plain(v); }});
call('confirm_name', confirm).then(v => {{ document.getElementById('name-detail').textContent = plain(v); document.documentElement.dataset.ready = '1'; }});
</script>
</body></html>"#,
        lead = if !apply {
            "Nothing is saved yet. The library is unchanged."
        } else if name.get("needs_confirm").and_then(Value::as_bool) == Some(true) {
            "A name waits until you confirm it. The library is unchanged."
        } else {
            "Ready. The library is unchanged."
        },
        note_state = state_label(note),
        note_detail = gate_detail(note),
        name_state = state_label(name),
        name_detail = gate_detail(name),
        confirm_js = if confirm { "true" } else { "false" },
    )
}

fn gate_detail(value: &Value) -> String {
    if value.get("needs_confirm").and_then(Value::as_bool) == Some(true) {
        "A name is saved only after you confirm it.".to_string()
    } else if value.get("dry_run").and_then(Value::as_bool) == Some(true) {
        String::new()
    } else if value.get("applied").and_then(Value::as_bool) == Some(true) {
        "Ready. This check does not change the photo library.".to_string()
    } else {
        String::new()
    }
}

fn state_label(value: &Value) -> &'static str {
    if value.get("needs_confirm").and_then(Value::as_bool) == Some(true) {
        "Waiting for you"
    } else if value.get("dry_run").and_then(Value::as_bool) == Some(true) {
        "Not saved"
    } else if value.get("applied").and_then(Value::as_bool) == Some(true) {
        "Ready"
    } else {
        "Not saved"
    }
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
