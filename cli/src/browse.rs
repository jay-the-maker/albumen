// SPDX-License-Identifier: Apache-2.0

//! `albumen browse` opens the library in the browser.
//!
//! The default listener is 127.0.0.1 on port 47820. `--bind` can name another
//! address, including 0.0.0.0 for a headless machine on the local network.
//! `--library` is optional: the process reads `ALBUMEN_LIBRARY`, then the
//! folder saved in the data folder, and otherwise serves a first-run setup
//! page. A per-session token is required for the library API. The page is
//! embedded in the binary. Albumen writes its catalog, thumbnails, and the
//! remembered folder in the data folder. The photo folder is only read.

use std::io::Write;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::process::Command;

use albumen_ingest::IngestError;
use albumen_mcp::browser;
use albumen_mcp::lan::{self, RunningLan};

const DEFAULT_PORT: u16 = 47820;

pub fn run(
    library: Option<PathBuf>,
    port: Option<u16>,
    bind: Option<IpAddr>,
    open: bool,
) -> Result<(), IngestError> {
    let home = browser::data_home();
    let token = launch_secret();
    let bind = resolve_bind(bind)?;
    let port = resolve_port(port)?;
    let explicit = library.is_some() || env_path("ALBUMEN_LIBRARY").is_some();
    let mut library = resolve_library(library, &home)?;
    if let Some(path) = library.as_ref() {
        match browser::prepare(&home, path) {
            Ok(kept) => library = Some(kept),
            Err(message) if explicit => return Err(store(path, message)),
            Err(_) => library = None,
        }
    }
    let _lock = crate::hold_library_lock(&home)?;
    let running = lan::start_browser(library.as_deref(), &home, Some(port), &token, bind)
        .map_err(|message| store_msg(&bind.to_string(), message))?;
    announce(bind, running.port, library.as_deref(), open);
    park(running);
    Ok(())
}

fn resolve_library(cli: Option<PathBuf>, home: &Path) -> Result<Option<PathBuf>, IngestError> {
    if let Some(path) = cli {
        return Ok(Some(path));
    }
    if let Some(path) = env_path("ALBUMEN_LIBRARY") {
        return Ok(Some(path));
    }
    Ok(browser::remembered(home))
}

fn resolve_bind(cli: Option<IpAddr>) -> Result<IpAddr, IngestError> {
    if let Some(bind) = cli {
        return Ok(bind);
    }
    if let Ok(text) = std::env::var("ALBUMEN_BIND") {
        let text = text.trim();
        if !text.is_empty() {
            return text
                .parse()
                .map_err(|_| store_msg(text, "ALBUMEN_BIND is not an IP address".to_string()));
        }
    }
    Ok(IpAddr::from([127, 0, 0, 1]))
}

fn resolve_port(cli: Option<u16>) -> Result<u16, IngestError> {
    if let Some(port) = cli {
        return Ok(port);
    }
    if let Ok(text) = std::env::var("ALBUMEN_PORT") {
        let text = text.trim();
        if !text.is_empty() {
            return text
                .parse()
                .map_err(|_| store_msg(text, "ALBUMEN_PORT is not a port number".to_string()));
        }
    }
    Ok(DEFAULT_PORT)
}

fn env_path(name: &str) -> Option<PathBuf> {
    let text = std::env::var(name).ok()?;
    let text = text.trim();
    if text.is_empty() {
        None
    } else {
        Some(PathBuf::from(text))
    }
}

fn announce(bind: IpAddr, port: u16, library: Option<&Path>, open: bool) {
    let url = browse_url(bind, port);
    println!("listening on {bind}:{port}");
    println!("albumen browse: {url}");
    if let Some(library) = library {
        println!(
            "  library: {}",
            albumen_mcp::browser::simplified_path(&library.display().to_string())
        );
    } else {
        println!("  library: waiting for a folder");
    }
    let _ = std::io::stdout().flush();
    if open {
        open_browser(&url);
    }
}

fn browse_url(bind: IpAddr, port: u16) -> String {
    let host = match bind {
        IpAddr::V4(ip) if ip.is_unspecified() => "127.0.0.1".to_string(),
        IpAddr::V6(ip) if ip.is_unspecified() => "127.0.0.1".to_string(),
        IpAddr::V4(ip) => ip.to_string(),
        IpAddr::V6(ip) => format!("[{ip}]"),
    };
    format!("http://{host}:{port}/")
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

fn launch_secret() -> String {
    let mut bytes = [0u8; 32];
    getrandom::getrandom(&mut bytes).expect("albumen browse needs a per-launch token");
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn store(path: &Path, message: String) -> IngestError {
    store_msg(&path.display().to_string(), message)
}

fn store_msg(filename: &str, message: String) -> IngestError {
    IngestError::Store {
        operation: "browse",
        filename: filename.to_string(),
        message,
    }
}
