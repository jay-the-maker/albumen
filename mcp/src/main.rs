// SPDX-License-Identifier: Apache-2.0

//! Stdio MCP server.
//!
//! Search, browse, and the library views are always offered. Export, upload,
//! and organizing writes are offered only when the matching flag is set.
//! They return a plan and write nothing unless `--apply` or `--execute` is
//! set. Organizing writes touch the data folder. There is no delete tool.

use std::io::BufReader;
use std::path::PathBuf;
use std::process::ExitCode;

use albumen_mcp::io;
use albumen_mcp::Library;
use clap::Parser;
use serde_json::{json, Value};

#[derive(Debug, Parser)]
#[command(
    name = "albumen-mcp",
    version,
    about = "MCP server for an Albumen library. Read-only unless write flags are set. Writes also require --apply or --execute. Organizing writes use --enable-organize and stay in the data folder. No delete tool."
)]
struct Cli {
    /// Library directory. Files here are not modified. Required for every mode except `--pair-link` and `archive`.
    #[arg(long, global = true)]
    library: Option<PathBuf>,
    #[command(subcommand)]
    command: Option<Commands>,
    /// Offer the export tool. Off unless this flag is present.
    #[arg(long)]
    enable_export: bool,
    /// Offer the upload tool. Off unless this flag is present.
    #[arg(long)]
    enable_upload: bool,
    /// Offer organizing write tools. Off unless this flag is present. Those tools write the data folder.
    #[arg(long)]
    enable_organize: bool,
    /// Let export, upload, and organizing tools write. Without this or `--execute`, those tools return a plan.
    #[arg(long)]
    apply: bool,
    /// Same as `--apply`.
    #[arg(long)]
    execute: bool,
    /// Writable directory for export and upload. Required with `--enable-export` or `--enable-upload`. Must not be the library mount.
    #[arg(long)]
    destination: Option<PathBuf>,
    /// Directory for the saved search index. Defaults to `ALBUMEN_INDEX_DIR`, else `index` in the platform data directory. Must be outside the library; nothing is written inside the library.
    #[arg(long)]
    index_dir: Option<PathBuf>,
    /// Directory for cached thumbnails. Defaults to `ALBUMEN_THUMBNAIL_DIR`, else `thumbnails` in the platform data directory. Must be outside the library.
    #[arg(long)]
    thumbnail_dir: Option<PathBuf>,
    /// Build or bring the search index current, print one JSON line with the time it took, and exit.
    #[arg(long)]
    build_index: bool,
    /// Walk the library, print one JSON event per photo, and exit. The walk
    /// can continue from the checkpoint in the data folder. A finished walk
    /// saves the photo catalog in the data folder.
    #[arg(long)]
    scan_stream: bool,
    /// Print the saved photo catalog for this library and exit. Reads the
    /// data folder only. The library folder is not opened. When no finished
    /// catalog exists yet, prints one absent event.
    #[arg(long)]
    catalog: bool,
    /// Serve the saved catalog on the local network for a paired iPhone.
    /// Reads the library. Pairing records and thumbnails stay in the data folder.
    /// Looks for new files every 15 minutes by default.
    /// `ALBUMEN_RESCAN_SECS` sets the interval in seconds; `0` turns automatic scans off.
    #[arg(long)]
    serve_lan: bool,
    /// Keep `--serve-lan` running when stdin is closed (for systemd and headless Linux/NAS services).
    #[arg(long)]
    stay_open: bool,
    /// Mint a one-time pairing link from a running local library server and print it.
    #[arg(long)]
    pair_link: bool,
    /// Score these visual queries against the index in the data folder and exit.
    /// The value is a JSON list of `{query, threshold}` objects. Prints one JSON
    /// object and writes nothing in the photo folder.
    #[arg(long)]
    semantic_hits: Option<String>,
}

#[derive(Debug, clap::Subcommand)]
enum Commands {
    /// Set, show, or turn off the folder where this server saves backups.
    /// Works on the local data folder (ALBUMEN_HOME), also while the server runs.
    Archive {
        #[command(subcommand)]
        action: ArchiveCommand,
    },
}

#[derive(Debug, clap::Subcommand)]
enum ArchiveCommand {
    /// Turn on Archive location and save backups in an existing writable folder.
    Set {
        /// Existing folder outside the library and outside Albumen's data folder.
        #[arg(value_name = "dir")]
        dir: PathBuf,
    },
    /// Show whether this server receives backups and where it saves them.
    Show,
    /// Turn off Archive location. Files already saved stay where they are.
    Off,
}

fn semantic_hits(library: &std::path::Path, specs: &str) -> Result<(), String> {
    let value: Value =
        serde_json::from_str(specs).map_err(|_| "visual queries need JSON".to_string())?;
    let rows = value
        .as_array()
        .ok_or_else(|| "visual queries are a list".to_string())?;
    let mut parsed = Vec::with_capacity(rows.len());
    for row in rows {
        let query = row
            .get("query")
            .and_then(Value::as_str)
            .ok_or_else(|| "a visual query needs text".to_string())?;
        let threshold = row
            .get("threshold")
            .and_then(Value::as_str)
            .ok_or_else(|| "a visual query needs a threshold".to_string())?;
        parsed.push((query.to_string(), threshold.to_string()));
    }
    let body = albumen_mcp::semantic::groups_for_library(library, &parsed)?;
    println!("{body}");
    Ok(())
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    if let Some(Commands::Archive { action }) = cli.command {
        if cli.pair_link
            || cli.serve_lan
            || cli.build_index
            || cli.scan_stream
            || cli.catalog
            || cli.semantic_hits.is_some()
        {
            eprintln!("albumen-mcp: archive cannot be combined with another mode");
            return ExitCode::from(2);
        }
        let action = match action {
            ArchiveCommand::Set { dir } => albumen_mcp::archive_cli::Action::Set(dir),
            ArchiveCommand::Show => albumen_mcp::archive_cli::Action::Show,
            ArchiveCommand::Off => albumen_mcp::archive_cli::Action::Off,
        };
        return match albumen_mcp::archive_cli::run_from_env(action, cli.library.as_deref()) {
            Ok(message) => {
                println!("{message}");
                ExitCode::SUCCESS
            }
            Err(err) => {
                eprintln!("albumen-mcp: {err}");
                ExitCode::from(1)
            }
        };
    }
    if cli.pair_link {
        return match albumen_mcp::lan::mint_pairing_link_from_home() {
            Ok(link) => {
                println!("{link}");
                ExitCode::SUCCESS
            }
            Err(err) => {
                eprintln!("albumen-mcp: {err}");
                ExitCode::from(1)
            }
        };
    }
    let Some(library_path) = cli.library else {
        eprintln!("albumen-mcp: --library is required");
        return ExitCode::from(2);
    };
    if cli.serve_lan {
        return match albumen_mcp::lan::serve_with_stay_open(&library_path, cli.stay_open) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("albumen-mcp: {err}");
                ExitCode::from(1)
            }
        };
    }
    if let Some(specs) = cli.semantic_hits.as_deref() {
        return match semantic_hits(&library_path, specs) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("albumen-mcp: {err}");
                ExitCode::from(1)
            }
        };
    }
    if cli.catalog {
        return match albumen_mcp::library_scan::stream_catalog(&library_path) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("albumen-mcp: {err}");
                ExitCode::from(1)
            }
        };
    }
    let library = match Library::new(
        library_path,
        cli.enable_export,
        cli.enable_upload,
        cli.apply || cli.execute,
        cli.destination,
    ) {
        Ok(library) => library,
        Err(err) => {
            eprintln!("albumen-mcp: {err}");
            return ExitCode::from(2);
        }
    };
    let library = match cli.index_dir {
        Some(dir) => library.with_index_dir(Some(dir)),
        None => library,
    };
    let library = match cli.thumbnail_dir {
        Some(dir) => library.with_thumbnail_dir(Some(dir)),
        None => library,
    };
    let library = library.with_organize(cli.enable_organize);
    if cli.scan_stream {
        return match albumen_mcp::library_scan::stream_stdout(library.root()) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("albumen-mcp: {err}");
                ExitCode::from(1)
            }
        };
    }
    if std::env::var("ALBUMEN_HOME")
        .ok()
        .is_some_and(|value| !value.is_empty())
    {
        if let Err(err) = albumen_mcp::library_scan::remember_library(library.root()) {
            eprintln!("albumen-mcp: {err}");
        }
    }
    if cli.build_index {
        return match library.warm_index() {
            Ok((ms, loaded)) => {
                println!(
                    "{}",
                    json!({"index_ms": (ms * 10.0).round() / 10.0, "loaded": loaded})
                );
                ExitCode::SUCCESS
            }
            Err(err) => {
                eprintln!("albumen-mcp: {err}");
                ExitCode::from(1)
            }
        };
    }
    albumen_mcp::library_scan::watch_parent_process();
    let stdin = std::io::stdin();
    let mut input = BufReader::new(stdin.lock());
    let stdout = std::io::stdout();
    let mut output = std::io::BufWriter::new(stdout.lock());
    let mut initialized = false;
    loop {
        let message = match io::read_message(&mut input) {
            Ok(Some(message)) => message,
            Ok(None) => {
                eprintln!("{}", albumen_mcp::library_scan::STDIN_CLOSED);
                return ExitCode::SUCCESS;
            }
            Err(err) => {
                eprintln!("albumen-mcp: {err}");
                let _ =
                    io::write_message(&mut output, &error(Value::Null, -32700, err.to_string()));
                return ExitCode::from(1);
            }
        };
        if message.get("method").is_none() {
            continue;
        }
        let method = message["method"].as_str().unwrap_or("");
        let Some(id) = message.get("id") else {
            continue;
        };
        if method != "initialize" && !initialized {
            let _ = io::write_message(
                &mut output,
                &error(id.clone(), -32600, "server not initialized"),
            );
            continue;
        }
        let response = match method {
            "initialize" => {
                initialized = true;
                ok(id.clone(), initialize_result(&message["params"]))
            }
            "ping" => ok(id.clone(), json!({})),
            "tools/list" => ok(id.clone(), json!({"tools": library.tool_defs()})),
            "tools/call" => ok(id.clone(), call_tool(&library, &message["params"])),
            _ => error(id.clone(), -32601, format!("method not found: {method}")),
        };
        if io::write_message(&mut output, &response).is_err() {
            return ExitCode::from(1);
        }
    }
}

fn initialize_result(params: &Value) -> Value {
    let requested = params["protocolVersion"].as_str().unwrap_or("");
    let supported = ["2024-11-05", "2025-03-26", "2025-06-18"];
    let version = if supported.contains(&requested) {
        requested
    } else {
        "2024-11-05"
    };
    json!({
        "protocolVersion": version,
        "capabilities": {"tools": {"listChanged": false}},
        "serverInfo": {"name": "albumen-mcp", "version": "0.1.1"},
    })
}

fn call_tool(library: &Library, params: &Value) -> Value {
    let Some(name) = params["name"].as_str() else {
        return tool_error("missing tool name");
    };
    let arguments = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));
    match library.call(name, &arguments) {
        Ok(value) => tool_ok(value),
        Err(err) => tool_error(err),
    }
}

fn tool_ok(value: Value) -> Value {
    json!({
        "content": [{"type": "text", "text": serde_json::to_string(&value).unwrap_or_else(|_| "{}".to_string())}],
        "isError": false,
    })
}

fn tool_error(message: impl Into<String>) -> Value {
    json!({
        "content": [{"type": "text", "text": message.into()}],
        "isError": true,
    })
}

fn ok(id: Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

fn error(id: Value, code: i32, message: impl Into<String>) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {"code": code, "message": message.into()},
    })
}
