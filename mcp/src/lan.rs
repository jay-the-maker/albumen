// SPDX-License-Identifier: Apache-2.0

//! Read-only local-network library server for a paired iPhone.
//!
//! The process listens on `0.0.0.0` and serves the saved catalog, JPEG
//! thumbnails, and original bytes. Pairing
//! records, the one-time code, and thumbnails are written under the data
//! folder (`ALBUMEN_HOME`, otherwise the platform data directory).
//!
//! Bounds that protect this process from unauthenticated input:
//!
//! - `ALBUMEN_RESCAN_SECS` — seconds between safety-net library sweeps.
//!   Default 21600 while every folder is watched, 900 otherwise. `0` turns
//!   sweeps off.
//! - `ALBUMEN_WATCH` — `0` turns file-system watching off.
//! - `ALBUMEN_SETTLE_SECS` — quiet time before a changed folder is checked,
//!   default 5.
//! - `ALBUMEN_PAIR_TTL_SECS` — one-time pairing code lifetime, default 600,
//!   capped at 3600. `0` expires the code immediately.
//! - `ALBUMEN_LAN_MAX_DEVICES` — paired device records, default 32.
//! - `ALBUMEN_LAN_MAX_PAIRING_CODES` — outstanding one-time codes, default 8.
//! - `ALBUMEN_LAN_MAX_CONNECTIONS` — simultaneous connections, default 64.
//! - Request headers are limited to 16 KiB. Request bodies are limited to
//!   64 KiB, except `POST /v1/events`, `POST /v1/albums`, and
//!   `POST /v1/smart-albums`, which accept 1 MiB so a batch of photo ids fits.
//! - A thumbnail served here is at most 480 pixels on the long edge.
//!
//! `ALBUMEN_LAN_PORT` pins the port. Otherwise the port in `lan-port.txt` is
//! tried, then the preferred port 47821. A busy port falls back to another
//! one, and the port that actually bound is written back to `lan-port.txt`
//! and published over Bonjour as `_albumen._tcp` with this Mac's device id.
//! `ALBUMEN_LAN_ADVERTISE` is a comma-separated list of IPv4 addresses to
//! publish instead of the machine's own interfaces.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use albumen_ingest::dest;
use base64::Engine;

use crate::library_file::open_library_file;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

const HEADER_LIMIT: usize = 16 * 1024;
const BODY_LIMIT: usize = 64 * 1024;
const TOKEN_LIMIT: usize = 512;
const THUMB_EDGE: u64 = 480;
const DEFAULT_TTL: u64 = 600;
const MAX_TTL: u64 = 3600;
const DEFAULT_DEVICES: usize = 32;
const DEFAULT_CODES: usize = 8;
const DEFAULT_CONNECTIONS: usize = 64;

const STATUS_FILE: &str = "lan-server.json";
const PORT_FILE: &str = "lan-port.txt";
pub(crate) const SERVED_LIBRARY_FILE: &str = "lan-library.txt";
/// The port a fresh data folder tries first. A saved port and `ALBUMEN_LAN_PORT` win.
pub const PREFERRED_LAN_PORT: u16 = 47821;
const DEVICES_FILE: &str = "paired-devices.json";
const CODES_FILE: &str = "pairing-codes.json";

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Where the pairing QR says the iPhone can connect.
#[derive(Clone, Debug)]
pub enum Advertise {
    /// Non-loopback IPv4 addresses on this machine.
    Interfaces,
    /// This list, still filtered to usable LAN addresses.
    Only(Vec<Ipv4Addr>),
}

/// Knobs for one server. The CLI fills these from the environment.
#[derive(Clone, Debug)]
pub struct LanOptions {
    pub advertise: Advertise,
    pub pair_ttl_secs: u64,
    pub port: Option<u16>,
    pub max_devices: usize,
    pub max_pairing_codes: usize,
    pub max_connections: usize,
    /// A finished older catalog is walked again so videos, RAW, and 3D join it.
    pub media_pass: bool,
    /// Build the read-only fingerprint index of the library in the background.
    pub fingerprint: bool,
    /// Build small grid previews in the background, in the data folder.
    pub previews: bool,
    /// `true` listens on 127.0.0.1. The desktop browser uses this.
    pub loopback: bool,
    /// Bearer accepted for this process only. Empty means the field is unused.
    pub session_token: String,
    /// Serve the embedded library browser on this listener.
    pub browser: bool,
    /// `false` when `ALBUMEN_LAN_ADVERTISE=none`: do not publish this server.
    pub publish_bonjour: bool,
}

impl LanOptions {
    pub fn from_env(home: &Path) -> Self {
        let advertise_text = std::env::var("ALBUMEN_LAN_ADVERTISE").unwrap_or_default();
        let publish_bonjour = !advertise_text.trim().eq_ignore_ascii_case("none");
        let advertise = match std::env::var("ALBUMEN_LAN_ADVERTISE") {
            Ok(text) if !text.trim().is_empty() && publish_bonjour => {
                let ips = text
                    .split(',')
                    .filter_map(|part| part.trim().parse().ok())
                    .collect();
                Advertise::Only(ips)
            }
            _ if !publish_bonjour => Advertise::Only(Vec::new()),
            _ => Advertise::Interfaces,
        };
        let explicit = std::env::var("ALBUMEN_LAN_PORT")
            .ok()
            .and_then(|text| text.trim().parse().ok());
        let port = choose_listen_port(explicit, saved_port(home));
        Self {
            advertise,
            pair_ttl_secs: env_u64("ALBUMEN_PAIR_TTL_SECS", DEFAULT_TTL).min(MAX_TTL),
            port,
            max_devices: env_usize("ALBUMEN_LAN_MAX_DEVICES", DEFAULT_DEVICES).max(1),
            max_pairing_codes: env_usize("ALBUMEN_LAN_MAX_PAIRING_CODES", DEFAULT_CODES).max(1),
            max_connections: env_usize("ALBUMEN_LAN_MAX_CONNECTIONS", DEFAULT_CONNECTIONS).max(1),
            media_pass: std::env::var("ALBUMEN_MEDIA_PASS")
                .ok()
                .map(|text| text.trim() != "0")
                .unwrap_or(true),
            fingerprint: std::env::var("ALBUMEN_FINGERPRINT")
                .ok()
                .map(|text| text.trim() != "0")
                .unwrap_or(true),
            previews: crate::grid_previews::enabled(),
            loopback: false,
            session_token: String::new(),
            browser: false,
            publish_bonjour,
        }
    }

    /// A server for tests. Addresses are published only from `ips`.
    pub fn testing(ips: Vec<Ipv4Addr>) -> Self {
        Self {
            advertise: Advertise::Only(ips),
            pair_ttl_secs: DEFAULT_TTL,
            port: None,
            max_devices: DEFAULT_DEVICES,
            max_pairing_codes: DEFAULT_CODES,
            max_connections: DEFAULT_CONNECTIONS,
            media_pass: false,
            fingerprint: false,
            previews: false,
            loopback: false,
            session_token: String::new(),
            browser: false,
            publish_bonjour: true,
        }
    }
}

/// Listen on 127.0.0.1 and serve the embedded library browser.
///
/// `session_token` is the bearer for this process. It is not written into
/// the paired-device list. The photo folder is only read. The catalog, the
/// remembered folder, and thumbnails stay in `home`.
pub fn start_browser(
    library: &Path,
    home: &Path,
    port: Option<u16>,
    session_token: &str,
) -> Result<RunningLan, String> {
    let options = LanOptions {
        advertise: Advertise::Only(Vec::new()),
        pair_ttl_secs: DEFAULT_TTL,
        port,
        max_devices: DEFAULT_DEVICES,
        max_pairing_codes: DEFAULT_CODES,
        max_connections: DEFAULT_CONNECTIONS,
        media_pass: false,
        fingerprint: false,
        previews: false,
        loopback: true,
        session_token: session_token.to_string(),
        browser: true,
        publish_bonjour: true,
    };
    start(library, home, options)
}

/// A running server. Dropping it stops the listener and removes `lan-server.json`.
pub struct RunningLan {
    pub port: u16,
    pub urls: Vec<String>,
    pub admin_token: String,
    home: PathBuf,
    shutdown: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    fingerprint_thread: Option<JoinHandle<()>>,
    bonjour: Option<std::process::Child>,
}

impl RunningLan {
    pub fn shutdown(&mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
        if let Some(mut bonjour) = self.bonjour.take() {
            // Closing stdin tells the watcher shell to stop dns-sd.
            drop(bonjour.stdin.take());
            let started = std::time::Instant::now();
            loop {
                match bonjour.try_wait() {
                    Ok(Some(_)) => break,
                    Ok(None) if started.elapsed() < std::time::Duration::from_secs(2) => {
                        std::thread::sleep(std::time::Duration::from_millis(20));
                    }
                    _ => {
                        let _ = bonjour.kill();
                        let _ = bonjour.wait();
                        break;
                    }
                }
            }
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        if let Some(thread) = self.fingerprint_thread.take() {
            let _ = thread.join();
        }
        dest::remove_file_best_effort(&self.home.join(STATUS_FILE));
    }
}

impl Drop for RunningLan {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Listen until stdin closes, then stop. Used by `albumen-mcp --serve-lan`.
pub fn serve(library: &Path) -> Result<(), String> {
    serve_with_stay_open(library, false)
}

/// Serve the library on the local network. When `stay_open` is true (or
/// `ALBUMEN_LAN_STAY_OPEN=1`), keep running even when stdin is closed, so
/// headless Linux/NAS and systemd services stay up until terminated.
pub fn serve_with_stay_open(library: &Path, stay_open: bool) -> Result<(), String> {
    let home = crate::paths::default_data_dir().0;
    let options = LanOptions::from_env(&home);
    let keep_open = stay_open
        || std::env::var("ALBUMEN_LAN_STAY_OPEN")
            .ok()
            .is_some_and(|v| v.trim() == "1" || v.trim().eq_ignore_ascii_case("true"));
    if keep_open {
        install_stop_handlers();
    }
    let mut running = start(library, &home, options)?;
    if keep_open {
        wait_until_terminated();
    } else {
        crate::library_scan::watch_parent_process();
        wait_stdin();
    }
    running.shutdown();
    Ok(())
}

#[cfg(unix)]
static STOP_REQUESTED: AtomicBool = AtomicBool::new(false);

#[cfg(unix)]
extern "C" fn handle_stop_signal(_sig: libc::c_int) {
    STOP_REQUESTED.store(true, Ordering::SeqCst);
}

fn install_stop_handlers() {
    #[cfg(unix)]
    {
        STOP_REQUESTED.store(false, Ordering::SeqCst);
        // SAFETY: handle_stop_signal only stores to an AtomicBool (async-signal-safe).
        unsafe {
            libc::signal(
                libc::SIGTERM,
                handle_stop_signal as *const () as libc::sighandler_t,
            );
            libc::signal(
                libc::SIGINT,
                handle_stop_signal as *const () as libc::sighandler_t,
            );
        }
    }
}

fn wait_until_terminated() {
    #[cfg(unix)]
    {
        while !STOP_REQUESTED.load(Ordering::SeqCst) {
            thread::sleep(Duration::from_millis(100));
        }
    }
    #[cfg(not(unix))]
    {
        loop {
            thread::park();
        }
    }
}

/// Mint a one-time pairing link from a running local server whose status file
/// lives in `home`. Calls loopback `POST /v1/admin/pairing` with the saved
/// admin token and returns the parsed JSON response.
pub fn mint_pairing_link(home: &Path) -> Result<Value, String> {
    let status_path = home.join(STATUS_FILE);
    let raw = fs::read_to_string(&status_path).map_err(|_| {
        format!(
            "no running library server found (missing {})",
            status_path.display()
        )
    })?;
    let status: Value =
        serde_json::from_str(&raw).map_err(|_| "lan-server.json is not valid JSON".to_string())?;
    let port = status["port"]
        .as_u64()
        .and_then(|p| u16::try_from(p).ok())
        .filter(|&p| p > 0)
        .ok_or_else(|| "lan-server.json is missing a valid port".to_string())?;
    let admin_token = status["admin_token"]
        .as_str()
        .filter(|t| !t.is_empty())
        .ok_or_else(|| "lan-server.json is missing admin_token".to_string())?;
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(5))
        .map_err(|err| format!("could not reach library server on 127.0.0.1:{port}: {err}"))?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let req = format!(
        "POST /v1/admin/pairing HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {admin_token}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    );
    stream
        .write_all(req.as_bytes())
        .map_err(|err| format!("could not send pairing request: {err}"))?;
    let mut response = Vec::new();
    stream
        .read_to_end(&mut response)
        .map_err(|err| format!("could not read pairing response: {err}"))?;
    let text = String::from_utf8(response)
        .map_err(|_| "library server returned non-UTF-8 response".to_string())?;
    let Some((head, body)) = text.split_once("\r\n\r\n") else {
        return Err("library server returned an incomplete HTTP response".to_string());
    };
    let status_line = head.lines().next().unwrap_or("");
    let code = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(0);
    if code != 200 {
        return Err(format!(
            "library server refused pairing mint (HTTP {code}): {}",
            body.trim()
        ));
    }
    serde_json::from_str(body)
        .map_err(|_| "library server returned invalid pairing JSON".to_string())
}

/// Mint a one-time pairing link from the default data folder and return its `albumen://pair?...` URL.
pub fn mint_pairing_link_from_home() -> Result<String, String> {
    let home = crate::paths::default_data_dir().0;
    let payload = mint_pairing_link(&home)?;
    payload["link"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .ok_or_else(|| "pairing response did not include a link".to_string())
}

/// Bind the listener and serve until [`RunningLan::shutdown`].
pub fn start(library: &Path, home: &Path, options: LanOptions) -> Result<RunningLan, String> {
    if !library.is_dir() {
        return Err(format!(
            "library is not a directory: {}",
            crate::browser::simplified_path(&library.display().to_string())
        ));
    }
    ensure_outside(library, home)?;
    dest::create_dir_all(home).map_err(|err| err.to_string())?;
    let state = build_state(library, home, &options)?;
    let listener = bind_listener(options.port, options.loopback)?;
    let port = listener.local_addr().map_err(|err| err.to_string())?.port();
    state.port.store(port, Ordering::Relaxed);
    listener
        .set_nonblocking(true)
        .map_err(|err| err.to_string())?;
    let urls = advertised_urls(&state);
    let admin_token = state.admin_token.clone();
    let bind = if options.loopback {
        "127.0.0.1"
    } else {
        "0.0.0.0"
    };
    let library_name = state.library_name.clone();
    let device_id = crate::roles::local_device_id(home);
    // Remember the served library, also after the server stops, so the local
    // archive command never chooses a folder inside it.
    let served = library
        .canonicalize()
        .unwrap_or_else(|_| library.to_path_buf());
    let served = crate::browser::simplified_path(&served.to_string_lossy());
    let served_file = home.join(SERVED_LIBRARY_FILE);
    if fs::read_to_string(&served_file).ok().as_deref() != Some(served.as_str()) {
        write_private(&served_file, served.as_bytes())?;
    }
    write_status(
        home,
        port,
        &urls,
        &admin_token,
        &library_name,
        bind,
        &device_id,
    )?;
    let _ = write_private(&home.join(PORT_FILE), format!("{port}\n").as_bytes());
    let bonjour = if options.loopback || !options.publish_bonjour {
        None
    } else {
        start_bonjour(
            &bonjour_instance(&library_name),
            port,
            &device_id,
            &crate::roles::legacy_device_ids(home),
        )
    };
    if options.browser {
        eprintln!("albumen browse: listening on 127.0.0.1:{port}");
    } else {
        eprintln!("albumen-mcp: library server on port {port}");
    }
    let shutdown = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&shutdown);
    if options.browser {
        let library = library.to_path_buf();
        let catalog_flag = Arc::clone(&shutdown);
        thread::spawn(move || browser_catalog_loop(library, catalog_flag));
    }
    if geo_backfill_enabled() {
        let library = library.to_path_buf();
        let home = home.to_path_buf();
        let backfill_flag = Arc::clone(&shutdown);
        thread::spawn(move || geo_backfill_loop(library, home, backfill_flag));
    }
    if options.media_pass {
        let library = library.to_path_buf();
        let home = home.to_path_buf();
        let media_flag = Arc::clone(&shutdown);
        thread::spawn(move || media_pass_loop(library, home, media_flag));
    }
    if options.previews {
        let library = library.to_path_buf();
        let home = home.to_path_buf();
        let preview_flag = Arc::clone(&shutdown);
        thread::spawn(move || {
            let catalog = catalog_path(&home, &library);
            crate::grid_previews::run_loop(&library, &home, &catalog, &preview_flag);
        });
    }
    // Linux/NAS: transcribe videos with a local speech engine the user already
    // has. Quietly does nothing when none is available, and never on macOS,
    // where the app transcribes with the system's built-in engine.
    {
        let library = library.to_path_buf();
        let home = home.to_path_buf();
        crate::transcription_engine::start_background(library, home, Arc::clone(&shutdown));
    }
    let fingerprint_thread = if options.fingerprint {
        let library = library.to_path_buf();
        let home = home.to_path_buf();
        let progress = Arc::clone(&state.fingerprint);
        let index_flag = Arc::clone(&shutdown);
        Some(thread::spawn(move || {
            let catalog = catalog_path(&home, &library);
            crate::fingerprint::run_loop(&library, &home, &catalog, &progress, &index_flag);
        }))
    } else {
        None
    };
    let thread = thread::spawn(move || accept_loop(listener, state, flag));
    Ok(RunningLan {
        port,
        urls,
        admin_token,
        home: home.to_path_buf(),
        shutdown,
        thread: Some(thread),
        fingerprint_thread,
        bonjour,
    })
}

/// `ALBUMEN_LAN_PORT`, then the saved port, then [`PREFERRED_LAN_PORT`].
/// `0` is not a pin.
pub fn choose_listen_port(explicit: Option<u16>, saved: Option<u16>) -> Option<u16> {
    if let Some(port) = explicit.filter(|port| *port != 0) {
        return Some(port);
    }
    if let Some(port) = saved.filter(|port| *port != 0) {
        return Some(port);
    }
    Some(PREFERRED_LAN_PORT)
}

/// `dns-sd -R` arguments that publish `_albumen._tcp` with this computer's device id.
pub fn bonjour_register_command(instance: &str, port: u16, device_id: &str) -> Vec<String> {
    vec![
        "dns-sd".to_string(),
        "-R".to_string(),
        instance.to_string(),
        "_albumen._tcp".to_string(),
        "local".to_string(),
        port.to_string(),
        format!("id={device_id}"),
        "txtvers=1".to_string(),
    ]
}

/// `avahi-publish-service` arguments that publish `_albumen._tcp` on Linux/NAS.
pub fn avahi_register_command(instance: &str, port: u16, device_id: &str) -> Vec<String> {
    vec![
        "avahi-publish-service".to_string(),
        instance.to_string(),
        "_albumen._tcp".to_string(),
        port.to_string(),
        format!("id={device_id}"),
        "txtvers=1".to_string(),
    ]
}

pub fn bonjour_instance(name: &str) -> String {
    let mut out = String::new();
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() || ch == ' ' || ch == '-' {
            out.push(ch);
        }
        if out.len() >= 63 {
            break;
        }
    }
    let trimmed = out.trim();
    if trimmed.is_empty() {
        "Albumen".to_string()
    } else {
        trimmed.to_string()
    }
}

fn start_bonjour(
    instance: &str,
    port: u16,
    device_id: &str,
    legacy_ids: &[String],
) -> Option<std::process::Child> {
    #[cfg(target_os = "macos")]
    {
        let mut args = bonjour_register_command(instance, port, device_id);
        if !legacy_ids.is_empty() {
            args.push(format!("legacy={}", legacy_ids.join(",")));
        }
        let program = args.remove(0);
        // The shell holds dns-sd and watches this server's stdin pipe.
        // When the server exits for any reason, including process::exit and SIGKILL,
        // the pipe closes, the shell kills dns-sd, and no advertisement is left behind.
        let mut command = std::process::Command::new("/bin/sh");
        command
            .arg("-c")
            .arg("trap 'kill \"$pid\" 2>/dev/null; wait \"$pid\" 2>/dev/null' EXIT; \"$0\" \"$@\" >/dev/null 2>&1 & pid=$!; cat >/dev/null")
            .arg(program)
            .args(&args)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        command.spawn().ok()
    }
    #[cfg(target_os = "linux")]
    {
        let has_avahi = std::env::var_os("PATH").is_some_and(|paths| {
            std::env::split_paths(&paths).any(|dir| dir.join("avahi-publish-service").is_file())
        });
        if !has_avahi {
            return None;
        }
        let mut args = avahi_register_command(instance, port, device_id);
        if !legacy_ids.is_empty() {
            args.push(format!("legacy={}", legacy_ids.join(",")));
        }
        let program = args.remove(0);
        let mut command = std::process::Command::new("/bin/sh");
        command
            .arg("-c")
            .arg("trap 'kill \"$pid\" 2>/dev/null; wait \"$pid\" 2>/dev/null' EXIT; \"$0\" \"$@\" >/dev/null 2>&1 & pid=$!; cat >/dev/null")
            .arg(program)
            .args(&args)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        command.spawn().ok()
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = (instance, port, device_id, legacy_ids);
        None
    }
}

/// A one-time pairing code short enough to keep the QR code sparse.
///
/// Eight characters from an alphabet of 32 give 40 bits. The code works once
/// and expires after the pairing time (10 minutes by default), so guessing it
/// over the local network is not practical. Letters that look alike (I, L, O,
/// U) are left out, and the code is upper case.
fn short_pairing_code() -> Result<String, String> {
    const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
    let bytes = random_bytes(8)?;
    Ok(bytes
        .iter()
        .map(|b| ALPHABET[(b & 31) as usize] as char)
        .collect())
}

/// `albumen://pair?v=1&n=...&t=...&u=...` with one `u` per base URL.
pub fn pairing_link(name: &str, token: &str, urls: &[String]) -> String {
    let mut link = format!(
        "albumen://pair?v=1&n={}&t={}",
        percent_encode(name),
        percent_encode(token)
    );
    for url in urls {
        link.push_str("&u=");
        link.push_str(&percent_encode(url));
    }
    link
}

fn build_state(library: &Path, home: &Path, options: &LanOptions) -> Result<Arc<State>, String> {
    let admin_token = base64url(&random_bytes(32)?);
    let records = Records {
        codes: load_codes(&home.join(CODES_FILE))?,
        devices: load_devices(&home.join(DEVICES_FILE))?,
    };
    Ok(Arc::new(State {
        library: library.to_path_buf(),
        home: home.to_path_buf(),
        library_name: library_name(library),
        admin_token,
        pair_ttl_secs: options.pair_ttl_secs.min(MAX_TTL),
        max_devices: options.max_devices.max(1),
        max_pairing_codes: options.max_pairing_codes.max(1),
        max_connections: options.max_connections.max(1),
        records: Mutex::new(records),
        connections: AtomicUsize::new(0),
        annotations: Mutex::new(()),
        places: Mutex::new(()),
        places_cache: Mutex::new(None),
        place_points: Mutex::new(None),
        previews: Mutex::new(None),
        people_summary: Mutex::new(None),
        organize: Mutex::new(()),
        events_cache: Mutex::new(None),
        albums_cache: Mutex::new(None),
        smart_cache: Mutex::new(None),
        smart_match_cache: Mutex::new(None),
        session_token: options.session_token.clone(),
        browser: options.browser,
        fingerprint_db: crate::fingerprint::db_path(home, library),
        fingerprint: Arc::new(crate::fingerprint::Progress::from_index(
            &crate::fingerprint::db_path(home, library),
        )),
        browse_cache: Mutex::new(BrowseCache::empty()),
        semantic_cache: Mutex::new(None),
        port: AtomicU16::new(options.port.unwrap_or(0)),
        advertise: options.advertise.clone(),
        loopback: options.loopback,
    }))
}

struct BrowseCache {
    events_key: String,
    events_body: Vec<u8>,
    member_key: String,
    member_id: String,
    member_paths: Arc<Vec<String>>,
}

impl BrowseCache {
    fn empty() -> Self {
        Self {
            events_key: String::new(),
            events_body: Vec::new(),
            member_key: String::new(),
            member_id: String::new(),
            member_paths: Arc::new(Vec::new()),
        }
    }
}

struct State {
    library: PathBuf,
    home: PathBuf,
    library_name: String,
    admin_token: String,
    pair_ttl_secs: u64,
    max_devices: usize,
    max_pairing_codes: usize,
    max_connections: usize,
    records: Mutex<Records>,
    connections: AtomicUsize,
    annotations: Mutex<()>,
    places: Mutex<()>,
    places_cache: Mutex<Option<(crate::geo::PlacesStamp, Arc<Vec<u8>>)>>,
    place_points: Mutex<Option<(crate::geo::PlacesStamp, Arc<Vec<crate::places_view::Point>>)>>,
    previews: Mutex<Option<Arc<crate::grid_previews::Store>>>,
    people_summary: Mutex<Option<(crate::vision_album::FileStamp, Arc<Vec<u8>>)>>,
    organize: Mutex<()>,
    events_cache: Mutex<Option<(crate::organize::OrganizeStamp, Arc<Vec<u8>>)>>,
    albums_cache: Mutex<Option<(crate::organize::OrganizeStamp, Arc<Vec<u8>>)>>,
    smart_cache: Mutex<Option<(crate::organize::OrganizeStamp, Arc<Vec<u8>>)>>,
    smart_match_cache: Mutex<Option<(SmartMatchKey, Arc<Vec<u8>>)>>,
    session_token: String,
    browser: bool,
    fingerprint_db: PathBuf,
    fingerprint: Arc<crate::fingerprint::Progress>,
    browse_cache: Mutex<BrowseCache>,
    semantic_cache: Mutex<Option<(SemanticQueryKey, Arc<Vec<u8>>)>>,
    port: AtomicU16,
    advertise: Advertise,
    loopback: bool,
}

#[derive(Clone, PartialEq, Eq)]
struct SmartMatchKey {
    id: String,
    catalog: crate::organize::OrganizeStamp,
    annotations: crate::organize::OrganizeStamp,
    people: crate::organize::OrganizeStamp,
    smart: crate::organize::OrganizeStamp,
    semantic: crate::semantic::SemanticStamp,
}

#[derive(Clone, PartialEq, Eq)]
struct SemanticQueryKey {
    stamp: crate::semantic::SemanticStamp,
    query: String,
    limit: u64,
    threshold: String,
}

struct Records {
    codes: Vec<PairCode>,
    devices: Vec<Device>,
}

struct PairCode {
    hash: String,
    expires: u64,
    used: bool,
}

#[derive(Clone)]
struct Device {
    id: String,
    name: String,
    created: String,
    token_hash: String,
    roles: crate::roles::DeviceRoles,
    device_type: String,
    archive_directory: Option<String>,
    source_directory: Option<String>,
    client_id: Option<String>,
    last_seen: String,
}

fn accept_loop(listener: TcpListener, state: Arc<State>, shutdown: Arc<AtomicBool>) {
    while !shutdown.load(Ordering::Relaxed) {
        match listener.accept() {
            Ok((stream, peer)) => {
                let state = Arc::clone(&state);
                thread::spawn(move || handle_connection(stream, peer, state));
            }
            Err(err)
                if err.kind() == io::ErrorKind::WouldBlock
                    || err.kind() == io::ErrorKind::TimedOut =>
            {
                thread::sleep(Duration::from_millis(25));
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => {
                if shutdown.load(Ordering::Relaxed) {
                    break;
                }
                thread::sleep(Duration::from_millis(25));
            }
        }
    }
}

struct ConnectionGuard<'a>(&'a AtomicUsize);

impl Drop for ConnectionGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

fn handle_connection(mut stream: TcpStream, peer: SocketAddr, state: Arc<State>) {
    let current = state.connections.fetch_add(1, Ordering::Relaxed);
    let _guard = ConnectionGuard(&state.connections);
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));
    if current >= state.max_connections {
        let _ = write_out(
            &mut stream,
            &fail(503, "this library server is busy with other requests"),
        );
        return;
    }
    let preface = match read_preface(&mut stream) {
        Ok(preface) => preface,
        Err(status) => {
            let _ = write_out(&mut stream, &fail(status, "the request could not be read"));
            return;
        }
    };
    let (path, _) = split_target(&preface.target);
    let route = path.trim_end_matches('/');
    let route = if route.is_empty() { "/" } else { route };
    if preface.method == "POST" && route == "/v1/originals" {
        let _ = stream.set_read_timeout(Some(Duration::from_secs(120)));
        let out = receive_original(&mut stream, peer, &preface, &state);
        let _ = write_out(&mut stream, &out);
        return;
    }
    let limit = body_limit(&preface.method, &preface.target);
    let request = match buffer_body(&mut stream, preface, limit) {
        Ok(request) => request,
        Err(status) => {
            let _ = write_out(&mut stream, &fail(status, "the request could not be read"));
            return;
        }
    };
    let out = dispatch(
        peer,
        &request.method,
        &request.target,
        &request.headers,
        &request.body,
        &state,
    );
    let _ = write_out(&mut stream, &out);
}

struct Request {
    method: String,
    target: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

struct Preface {
    method: String,
    target: String,
    headers: Vec<(String, String)>,
    prefix: Vec<u8>,
    content_length: usize,
}

fn read_preface(stream: &mut TcpStream) -> Result<Preface, u16> {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 1024];
    let header_end = loop {
        if buf.len() > HEADER_LIMIT {
            return Err(413);
        }
        let n = stream.read(&mut tmp).map_err(|_| 400u16)?;
        if n == 0 {
            return Err(400);
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(end) = find_header_end(&buf) {
            break end;
        }
    };
    let head = std::str::from_utf8(&buf[..header_end]).map_err(|_| 400u16)?;
    let mut lines = head.split('\n');
    let request_line = lines.next().unwrap_or("").trim_end_matches('\r');
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let target = parts.next().unwrap_or("").to_string();
    if method.is_empty() || target.is_empty() {
        return Err(400);
    }
    let mut headers = Vec::new();
    for line in lines {
        let line = line.trim_end_matches('\r');
        if line.is_empty() {
            continue;
        }
        if let Some((name, value)) = line.split_once(':') {
            headers.push((name.trim().to_ascii_lowercase(), value.trim().to_string()));
        }
    }
    let mut prefix = buf[header_end + 4..].to_vec();
    let content_length = match header_value(&headers, "content-length") {
        Some(text) => text.parse::<usize>().map_err(|_| 400u16)?,
        None => 0,
    };
    if prefix.len() > content_length {
        prefix.truncate(content_length);
    }
    Ok(Preface {
        method,
        target,
        headers,
        prefix,
        content_length,
    })
}

fn body_limit(method: &str, target: &str) -> usize {
    if method != "POST" {
        return BODY_LIMIT;
    }
    let (path, _) = split_target(target);
    let route = path.trim_end_matches('/');
    if matches!(route, "/v1/events" | "/v1/albums" | "/v1/smart-albums") {
        1024 * 1024
    } else {
        BODY_LIMIT
    }
}

fn buffer_body(stream: &mut TcpStream, mut preface: Preface, limit: usize) -> Result<Request, u16> {
    if preface.content_length > limit {
        return Err(413);
    }
    let mut body = std::mem::take(&mut preface.prefix);
    let mut tmp = [0u8; 1024];
    while body.len() < preface.content_length {
        let n = stream.read(&mut tmp).map_err(|_| 400u16)?;
        if n == 0 {
            return Err(400);
        }
        let need = preface.content_length - body.len();
        body.extend_from_slice(&tmp[..n.min(need)]);
    }
    Ok(Request {
        method: preface.method,
        target: preface.target,
        headers: preface.headers,
        body,
    })
}

fn dispatch(
    peer: SocketAddr,
    method: &str,
    target: &str,
    headers: &[(String, String)],
    body: &[u8],
    state: &State,
) -> Out {
    let (path, query) = split_target(target);
    if path.contains("..") {
        return fail(400, "that path is not in the library");
    }
    let route = path.trim_end_matches('/');
    let route = if route.is_empty() { "/" } else { route };
    if state.browser {
        if !is_loopback(peer) || !crate::browser::host_is_local(header_value(headers, "host")) {
            return fail(403, "this browser listens on this computer");
        }
        if let Some(out) = browser_asset(method, route, headers, state) {
            return out;
        }
    }
    match route {
        "/v1/admin/pairing" | "/v1/admin/devices" | "/v1/admin/revoke" => {
            if !is_loopback(peer) {
                return fail(404, "not found");
            }
            if require_admin(headers, state).is_err() {
                return unauthorized();
            }
            dispatch_admin(route, method, body, state)
        }
        "/v1/pair" | "/v1/pair/claim" => {
            if method != "POST" {
                return fail(405, "pairing uses POST");
            }
            pair(body, state)
        }
        "/v1/devices" | "/v1/devices/roles" | "/v1/devices/remove" => {
            dispatch_devices(peer, route, method, headers, body, state)
        }
        "/v1/originals/check" => {
            let device = match require_device(headers, state) {
                Ok(device) => device,
                Err(()) => return unauthorized(),
            };
            if method != "POST" {
                return fail(405, "an original check uses POST");
            }
            originals_check(body, state, &device)
        }
        "/v1/library"
        | "/v1/catalog"
        | "/v1/thumb"
        | "/v1/previews/pack"
        | "/v1/previews/blob"
        | "/v1/previews/screen"
        | "/v1/previews/geo"
        | "/v1/media"
        | "/v1/sidecars"
        | "/v1/annotations"
        | "/v1/transcripts"
        | "/v1/places"
        | "/v1/places/clusters"
        | "/v1/places/photos"
        | "/v1/people"
        | "/v1/people/thumb"
        | "/v1/originals"
        | "/v1/media-types"
        | "/v1/photos"
        | "/v1/events"
        | "/v1/albums"
        | "/v1/smart-albums"
        | "/v1/smart-albums/matches"
        | "/v1/semantic/search"
        | "/v1/semantic/index" => {
            let authed = if state.browser {
                Some(inject_access_token(headers, query))
            } else {
                None
            };
            let headers = authed.as_deref().unwrap_or(headers);
            let device = match require_device(headers, state) {
                Ok(device) => device,
                Err(()) => return unauthorized(),
            };
            if wants_viewer(route, method) {
                if let Some(reason) = crate::roles::viewer_reason(device.roles) {
                    return fail(403, reason);
                }
            }
            if route == "/v1/originals" {
                return originals(method, state, &device);
            }
            dispatch_library(route, method, query, headers, body, state)
        }
        _ => fail(404, "not found"),
    }
}

fn dispatch_admin(route: &str, method: &str, body: &[u8], state: &State) -> Out {
    match (route, method) {
        ("/v1/admin/pairing", "POST") => mint_code(state),
        ("/v1/admin/devices", "GET") => list_devices(state),
        ("/v1/admin/revoke", "POST") => revoke(body, state),
        _ => fail(405, "that pairing action is not available"),
    }
}

fn dispatch_library(
    route: &str,
    method: &str,
    query: &str,
    headers: &[(String, String)],
    body: &[u8],
    state: &State,
) -> Out {
    match (route, method) {
        ("/v1/library", "GET") => library_info(state),
        ("/v1/catalog", "GET") => catalog(state),
        ("/v1/thumb", "GET") => thumb(query, state),
        ("/v1/previews/pack", "GET") => previews_pack(query, state),
        ("/v1/previews/blob", "GET") => previews_blob(query, state),
        ("/v1/previews/screen", "GET") => previews_screen(query, state),
        ("/v1/previews/geo", "GET") => previews_geo(headers, state),
        ("/v1/media", "GET" | "HEAD") => media(query, headers, method == "HEAD", state),
        ("/v1/sidecars", "GET") => sidecars(query, state),
        ("/v1/annotations", "GET") => annotations_get(state),
        ("/v1/annotations", "POST") => annotations_post(body, state),
        ("/v1/transcripts", "GET") => transcripts_get(query, state),
        ("/v1/events", "GET") => events_get(query, state),
        ("/v1/events", "POST") => events_post(body, state),
        ("/v1/albums", "GET") => albums_get(state),
        ("/v1/albums", "POST") => albums_post(body, state),
        ("/v1/smart-albums", "GET") => smart_get(state),
        ("/v1/smart-albums", "POST") => smart_post(body, state),
        ("/v1/smart-albums/matches", "GET") => smart_matches(query, state),
        ("/v1/semantic/search", "GET") => semantic_search(query, state),
        ("/v1/semantic/index", "POST") => semantic_index(body, state),
        ("/v1/places", "GET") => places_get(state),
        ("/v1/places/clusters", "GET") => places_clusters(query, state),
        ("/v1/places/photos", "GET") => places_photos(query, state),
        ("/v1/places", "POST") => places_backfill(body, state),
        ("/v1/people", "GET") => people_get(query, state),
        ("/v1/people/thumb", "GET") => people_thumb(query, state),
        ("/v1/people", "POST") => people_post(body, state),
        ("/v1/media-types", "GET") => media_types_get(state),
        ("/v1/photos", "GET") => photos_get(query, state),
        ("/v1/media", _) => fail(405, "media uses GET or HEAD"),
        ("/v1/media-types", _) => fail(405, "media types use GET"),
        ("/v1/photos", _) => fail(405, "photos use GET"),
        ("/v1/annotations", _) => fail(405, "annotations use GET or POST"),
        ("/v1/events", _) => fail(405, "events use GET or POST"),
        ("/v1/albums", _) => fail(405, "albums use GET or POST"),
        ("/v1/smart-albums", _) => fail(405, "smart albums use GET or POST"),
        ("/v1/smart-albums/matches", _) => fail(405, "smart album matches use GET"),
        ("/v1/semantic/search", _) => fail(405, "visual search uses GET"),
        ("/v1/semantic/index", _) => fail(405, "a visual index uses POST"),
        ("/v1/places", _) => fail(405, "places use GET or POST"),
        ("/v1/places/clusters" | "/v1/places/photos", _) => fail(405, "place pins use GET"),
        ("/v1/people", _) => fail(405, "people use GET or POST"),
        ("/v1/people/thumb", _) => fail(405, "a face thumbnail uses GET"),
        _ => fail(405, "this library route uses GET"),
    }
}

fn mint_code(state: &State) -> Out {
    let token = match short_pairing_code() {
        Ok(code) => code,
        Err(err) => return fail(500, &err),
    };
    let now = now_secs();
    let expires = now.saturating_add(state.pair_ttl_secs);
    let code = PairCode {
        hash: sha256_hex(&token),
        expires,
        used: false,
    };
    let mut records = lock(&state.records);
    prune_codes(
        &mut records.codes,
        now,
        state.max_pairing_codes.saturating_sub(1),
    );
    records.codes.push(code);
    if let Err(err) = save_codes(&state.home.join(CODES_FILE), &records.codes) {
        records.codes.pop();
        return fail(500, &err);
    }
    // Use the addresses this computer has now. The network may have changed
    // since the library server started.
    let urls = current_pairing_urls(state);
    let link = pairing_link(&state.library_name, &token, &urls);
    json_out(
        200,
        json!({
            "token": token,
            "expires_in": state.pair_ttl_secs,
            "library_name": state.library_name,
            "urls": urls,
            "link": link,
        }),
    )
}

fn list_devices(state: &State) -> Out {
    let records = lock(&state.records);
    let devices: Vec<Value> = records
        .devices
        .iter()
        .map(|device| {
            json!({
                "device_id": device.id,
                "name": device.name,
                "created": device.created,
            })
        })
        .collect();
    json_out(200, json!({"devices": devices}))
}

fn revoke(body: &[u8], state: &State) -> Out {
    let value: Value = match serde_json::from_slice(body) {
        Ok(value) => value,
        Err(_) => return fail(400, "the revoke request needs JSON"),
    };
    let id = value.get("device_id").and_then(Value::as_str).unwrap_or("");
    if id.is_empty() {
        return fail(400, "a device id is required");
    }
    let mut records = lock(&state.records);
    let Some(index) = records.devices.iter().position(|device| device.id == id) else {
        return fail(404, "that device is not paired");
    };
    let removed = records.devices.remove(index);
    if let Err(err) = save_devices(&state.home.join(DEVICES_FILE), &records.devices) {
        records.devices.insert(index, removed);
        return fail(500, &err);
    }
    json_out(200, json!({"revoked": true}))
}

fn pair(body: &[u8], state: &State) -> Out {
    let value: Value = match serde_json::from_slice(body) {
        Ok(value) => value,
        Err(_) => return fail(400, "pairing needs JSON"),
    };
    let token = value.get("token").and_then(Value::as_str).unwrap_or("");
    if token.is_empty() || token.len() > TOKEN_LIMIT {
        return fail(401, "pairing code not valid");
    }
    let name = device_name(&value);
    let now = now_secs();
    let mut records = lock(&state.records);
    let Some(index) = records
        .codes
        .iter()
        .position(|code| const_eq(&code.hash, &sha256_hex(token)))
    else {
        return fail(401, "pairing code not valid");
    };
    if records.codes[index].used {
        return fail(401, "pairing code already used");
    }
    if now >= records.codes[index].expires {
        return fail(401, "pairing code expired");
    }
    let client_id = client_id_of(&value);
    let existing = client_id.as_ref().and_then(|id| {
        records
            .devices
            .iter()
            .position(|device| device.client_id.as_deref() == Some(id.as_str()))
    });
    if existing.is_none() && records.devices.len() >= state.max_devices {
        return fail(403, "remove a paired device on your library computer first");
    }
    let device_token = match random_bytes(32) {
        Ok(bytes) => base64url(&bytes),
        Err(err) => return fail(500, &err),
    };
    let mut paired = crate::roles::DeviceProfile {
        roles: crate::roles::from_value(value.get("roles"), crate::roles::DeviceRoles::phone()),
        device_name: name.clone(),
        device_type: value
            .get("device_type")
            .and_then(Value::as_str)
            .and_then(crate::roles::canonical_type)
            .unwrap_or("iphone")
            .to_string(),
        archive_directory: None,
        source_directory: None,
    };
    paired = crate::roles::apply_profile(&paired, &value);
    if paired.source_directory.is_none()
        && (paired.device_type == "iphone" || paired.device_type == "ipad")
    {
        paired.source_directory = Some("Photos library".to_string());
    }
    let device_roles = paired.roles;
    let seen = rfc3339(now);
    let device_id = if let Some(slot) = existing {
        let previous = records.devices[slot].clone();
        records.devices[slot].name = paired.device_name.clone();
        records.devices[slot].token_hash = sha256_hex(&device_token);
        records.devices[slot].roles = paired.roles;
        records.devices[slot].device_type = paired.device_type.clone();
        records.devices[slot].source_directory = paired.source_directory.clone();
        records.devices[slot].client_id = client_id.clone();
        records.devices[slot].last_seen = seen;
        records.codes[index].used = true;
        let device_id = records.devices[slot].id.clone();
        if let Err(err) = save_codes(&state.home.join(CODES_FILE), &records.codes)
            .and_then(|_| save_devices(&state.home.join(DEVICES_FILE), &records.devices))
        {
            records.devices[slot] = previous;
            records.codes[index].used = false;
            return fail(500, &err);
        }
        device_id
    } else {
        let device = Device {
            id: hex(&random_bytes(16).unwrap_or_else(|_| uuid_fallback())),
            name: paired.device_name.clone(),
            created: seen.clone(),
            token_hash: sha256_hex(&device_token),
            roles: paired.roles,
            device_type: paired.device_type,
            archive_directory: paired.archive_directory,
            source_directory: paired.source_directory,
            client_id: client_id.clone(),
            last_seen: seen,
        };
        // A failed random id still has to be unique. `uuid_fallback` is process-local
        // and only used when the system random source is unavailable.
        let device_id = device.id.clone();
        records.codes[index].used = true;
        records.devices.push(device);
        if let Err(err) = save_codes(&state.home.join(CODES_FILE), &records.codes)
            .and_then(|_| save_devices(&state.home.join(DEVICES_FILE), &records.devices))
        {
            records.devices.pop();
            records.codes[index].used = false;
            return fail(500, &err);
        }
        device_id
    };
    let host = crate::roles::load_profile(&state.home);
    let mut payload = json!({
        "device_id": device_id,
        "token": device_token,
        "library_name": state.library_name,
        "roles": device_roles.to_json(),
        "host_roles": host.roles.to_json(),
        "device_name": name,
        "device_type": device_type_of(&records.devices, &device_id),
        "host_name": host.device_name,
        "host_type": host.device_type,
        "host_id": crate::roles::local_device_id(&state.home),
    });
    let endpoints = advertised_urls(state);
    if !endpoints.is_empty() {
        if let Some(map) = payload.as_object_mut() {
            map.insert("endpoints".to_string(), json!(endpoints));
        }
    }
    json_out(200, payload)
}

fn device_type_of(devices: &[Device], id: &str) -> String {
    devices
        .iter()
        .find(|device| device.id == id)
        .map(|device| device.device_type.clone())
        .unwrap_or_else(|| "iphone".to_string())
}

fn library_info(state: &State) -> Out {
    let path = catalog_path(&state.home, &state.library);
    let view = summarize_catalog(&path);
    let scanning = scan_in_progress(&state.home);
    let status = if scanning {
        "scanning"
    } else if path.is_file() {
        "ready"
    } else {
        "absent"
    };
    json_out(
        200,
        json!({
            "name": state.library_name,
            "photo_count": view.count,
            "catalog_status": status,
            "catalog_updated": view.updated,
            "scanning": scanning,
            "seen": view.seen,
            "complete": view.complete,
            "fingerprints": state.fingerprint.snapshot(&state.fingerprint_db, &path),
            "host_id": crate::roles::local_device_id(&state.home),
            "legacy_host_ids": crate::roles::legacy_device_ids(&state.home),
            "endpoints": advertised_urls(state),
            "watch": crate::library_watch::status_json(),
            "previews": previews_store(state)
                .map(|store| store.status().to_json())
                .unwrap_or(Value::Null),
        }),
    )
}

/// The scan lock is held only while a walk is running. A crashed walk drops it.
fn scan_in_progress(home: &Path) -> bool {
    match crate::library_scan::ScanLock::try_acquire(home) {
        Err(crate::library_scan::LockError::Busy) => true,
        Ok(lock) => {
            drop(lock);
            false
        }
        Err(_) => false,
    }
}

fn catalog(state: &State) -> Out {
    let path = catalog_path(&state.home, &state.library);
    if path.is_file() {
        return Out {
            status: 200,
            content_type: "application/x-ndjson",
            extra: Vec::new(),
            omit_body: false,
            body: OutBody::File(path),
        };
    }
    let header = json!({
        "v": 1,
        "library": crate::browser::simplified_path(&crate::library_scan::library_identity(
            &state.library
        )),
        "count": 0,
    });
    let mut text = serde_json::to_string(&header).unwrap_or_else(|_| "{}".to_string());
    text.push('\n');
    plain(200, "application/x-ndjson", text.into_bytes())
}

fn previews_store(state: &State) -> Option<Arc<crate::grid_previews::Store>> {
    let mut slot = state.previews.lock().unwrap_or_else(|err| err.into_inner());
    if slot.is_none() {
        *slot = crate::grid_previews::Store::open(&state.home)
            .ok()
            .map(Arc::new);
    }
    slot.clone()
}

/// Previews after a cursor, with their bytes, for a phone that keeps its own copy.
fn previews_pack(query: &str, state: &State) -> Out {
    let Ok(pairs) = parse_query(query) else {
        return fail(400, "that request is not valid");
    };
    let after = query_param(&pairs, "after")
        .and_then(|value| value.parse::<i64>().ok())
        .unwrap_or(0)
        .max(0);
    let limit = query_usize(&pairs, "limit").unwrap_or(500);
    let Some(store) = previews_store(state) else {
        return fail(503, "previews are not available");
    };
    let (body, cursor, done) = store.pack(after, limit);
    let status = store.status();
    let mut out = plain(200, "application/octet-stream", body);
    out.extra
        .push(("X-Albumen-Cursor".to_string(), cursor.to_string()));
    out.extra.push((
        "X-Albumen-Done".to_string(),
        if done { "1" } else { "0" }.to_string(),
    ));
    out.extra
        .push(("X-Albumen-Last".to_string(), status.last_seq.to_string()));
    out.extra
        .push(("X-Albumen-Built".to_string(), status.built.to_string()));
    out.extra
        .push(("X-Albumen-Skipped".to_string(), status.skipped.to_string()));
    out.extra
        .push(("X-Albumen-Target".to_string(), status.target.to_string()));
    out.extra
        .push(("X-Albumen-Bytes".to_string(), status.bytes.to_string()));
    out
}

/// One saved preview by photo path. A phone asks when it dropped that preview to stay under its size limit.
/// A screen-resolution preview, built once on the server and kept in the data folder.
fn previews_screen(query: &str, state: &State) -> Out {
    let relative = match query_path(query) {
        Ok(relative) => relative,
        Err(status) => return fail(status, "that path is not in the library"),
    };
    match crate::grid_previews::screen_preview(&state.library, &state.home, &relative) {
        Ok(bytes) => plain(200, "image/jpeg", bytes),
        Err(_) => fail(404, "no screen preview for that photo yet"),
    }
}

fn previews_blob(query: &str, state: &State) -> Out {
    let relative = match query_path(query) {
        Ok(relative) => relative,
        Err(status) => return fail(status, "that path is not in the library"),
    };
    let Some(store) = previews_store(state) else {
        return fail(503, "previews are not available");
    };
    let Some(entry) = store.entry_for(&relative) else {
        return fail(404, "no saved preview for that photo yet");
    };
    let Some(bytes) = store.read_blob(&entry.hash) else {
        return fail(404, "no saved preview for that photo yet");
    };
    let mut out = plain(200, "image/jpeg", bytes);
    out.extra
        .push(("ETag".to_string(), format!("\"{}\"", entry.hash)));
    out
}

/// Every located photo as "latitude, longitude, path" lines, so a phone can draw Places without asking again.
fn previews_geo(headers: &[(String, String)], state: &State) -> Out {
    let points = place_points(state);
    let mut body = String::with_capacity(points.len() * 64);
    for point in points.iter() {
        if point.path.contains(['\t', '\n']) {
            continue;
        }
        body.push_str(&format!(
            "{:.6}\t{:.6}\t{}\n",
            point.latitude, point.longitude, point.path
        ));
    }
    let etag = format!(
        "\"{}\"",
        crate::grid_previews::content_hash(body.as_bytes())
    );
    if header_value(headers, "if-none-match") == Some(etag.as_str()) {
        let mut out = plain(304, "text/tab-separated-values", Vec::new());
        out.extra.push(("ETag".to_string(), etag));
        return out;
    }
    let mut out = plain(200, "text/tab-separated-values", body.into_bytes());
    out.extra.push(("ETag".to_string(), etag));
    out
}

fn thumb(query: &str, state: &State) -> Out {
    let relative = match query_path(query) {
        Ok(relative) => relative,
        Err(status) => return fail(status, "that path is not in the library"),
    };
    if let Err(status) = open_library_file(&state.library, &relative) {
        return fail(status, "that path is not in the library");
    }
    let cache = state.home.join("thumbs");
    let rendered = match crate::thumbnail::thumbnail(
        &state.library,
        Some(&cache),
        &relative,
        Some(THUMB_EDGE),
    ) {
        Ok(value) => value,
        Err(err) => {
            return fail(
                thumb_status(&err),
                "a thumbnail is not available for that photo",
            )
        }
    };
    let Some(encoded) = rendered.get("data_base64").and_then(Value::as_str) else {
        return fail(500, "a thumbnail is not available for that photo");
    };
    match base64::engine::general_purpose::STANDARD.decode(encoded) {
        Ok(bytes) => plain(200, "image/jpeg", bytes),
        Err(_) => fail(500, "a thumbnail is not available for that photo"),
    }
}

fn media(query: &str, headers: &[(String, String)], head: bool, state: &State) -> Out {
    let relative = match query_path(query) {
        Ok(relative) => relative,
        Err(status) => return fail(status, "that path is not in the library"),
    };
    let path = match open_library_file(&state.library, &relative) {
        Ok(path) => path,
        Err(status) => return fail(status, "that path is not in the library"),
    };
    let len = match fs::metadata(&path).map(|meta| meta.len()) {
        Ok(len) => len,
        Err(_) => return fail(404, "that path is not in the library"),
    };
    let content_type = media_type(&relative);
    let mut extra = vec![("Accept-Ranges".to_string(), "bytes".to_string())];
    let range = header_value(headers, "range");
    if let Some(range) = range {
        match byte_range(range, len) {
            Ok((start, end)) => {
                let length = end - start + 1;
                extra.push((
                    "Content-Range".to_string(),
                    format!("bytes {start}-{end}/{len}"),
                ));
                return Out {
                    status: 206,
                    content_type,
                    extra,
                    omit_body: head,
                    body: OutBody::Slice {
                        path,
                        start,
                        length,
                    },
                };
            }
            Err(()) => {
                extra.push(("Content-Range".to_string(), format!("bytes */{len}")));
                let mut denied = fail(416, "range not satisfiable");
                denied.extra = extra;
                denied.omit_body = head;
                return denied;
            }
        }
    }
    Out {
        status: 200,
        content_type,
        extra,
        omit_body: head,
        body: OutBody::Slice {
            path,
            start: 0,
            length: len,
        },
    }
}

/// One satisfiable byte range as an inclusive end, or `Err` when it is not.
fn byte_range(header: &str, total: u64) -> Result<(u64, u64), ()> {
    let spec = header.trim().strip_prefix("bytes=").ok_or(())?;
    if spec.is_empty() || spec.contains(',') {
        return Err(());
    }
    if let Some(suffix) = spec.strip_prefix('-') {
        if suffix.is_empty() || !suffix.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(());
        }
        let n: u64 = suffix.parse().map_err(|_| ())?;
        if n == 0 || total == 0 {
            return Err(());
        }
        let n = n.min(total);
        return Ok((total - n, total - 1));
    }
    let (start_text, end_text) = spec.split_once('-').ok_or(())?;
    if start_text.is_empty() || !start_text.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(());
    }
    let start: u64 = start_text.parse().map_err(|_| ())?;
    if total == 0 || start >= total {
        return Err(());
    }
    let end = if end_text.is_empty() {
        total - 1
    } else {
        if !end_text.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(());
        }
        let end: u64 = end_text.parse().map_err(|_| ())?;
        if end < start {
            return Err(());
        }
        end.min(total - 1)
    };
    Ok((start, end))
}

fn sidecars(query: &str, state: &State) -> Out {
    let relative = match query_path(query) {
        Ok(relative) => relative,
        Err(status) => return fail(status, "that path is not in the library"),
    };
    match crate::sidecars::describe(&state.library, &relative) {
        Ok(value) => json_out(200, value),
        Err(status) => fail(status, "that path is not in the library"),
    }
}

fn transcripts_get(query: &str, state: &State) -> Out {
    let Ok(pairs) = parse_query(query) else {
        return fail(400, "that request is not valid");
    };
    let q = query_param(&pairs, "q");
    match crate::transcripts::list(&state.home, &state.library, q.as_deref()) {
        Ok(mut value) => {
            // Settings on paired devices show this line, for example
            // "Transcription: needs a speech engine".
            if let Some(object) = value.as_object_mut() {
                object.insert(
                    "transcription".to_string(),
                    crate::transcription_engine::status(&state.home).to_json(),
                );
            }
            json_out(200, value)
        }
        Err(crate::transcripts::TranscriptError::InsideLibrary) => {
            fail(500, "transcripts folder cannot live inside the library")
        }
        Err(_) => fail(500, "transcripts could not be read"),
    }
}

fn annotations_get(state: &State) -> Out {
    let _guard = lock_annotations(&state.annotations);
    match crate::annotations::list(&state.home, &state.library) {
        Ok(value) => json_out(200, value),
        Err(crate::annotations::AnnoError::Status(status, message)) => fail(status, message),
        Err(crate::annotations::AnnoError::Store) => fail(500, "annotations could not be read"),
    }
}

fn annotations_post(body: &[u8], state: &State) -> Out {
    let value: Value = match serde_json::from_slice(body) {
        Ok(value) => value,
        Err(_) => return fail(400, "annotations need JSON"),
    };
    let relative = value.get("path").and_then(Value::as_str).unwrap_or("");
    if relative.is_empty() {
        return fail(400, "a path inside the library is required");
    }
    let favorite = match crate::annotations::favorite_value(value.get("favorite")) {
        Ok(favorite) => favorite,
        Err(crate::annotations::AnnoError::Status(status, message)) => {
            return fail(status, message)
        }
        Err(crate::annotations::AnnoError::Store) => {
            return fail(500, "annotations could not be saved")
        }
    };
    let flagged = match crate::annotations::flagged_value(value.get("flagged")) {
        Ok(flagged) => flagged,
        Err(crate::annotations::AnnoError::Status(status, message)) => {
            return fail(status, message)
        }
        Err(crate::annotations::AnnoError::Store) => {
            return fail(500, "annotations could not be saved")
        }
    };
    let rating = match crate::annotations::rating_value(value.get("rating")) {
        Ok(rating) => rating,
        Err(crate::annotations::AnnoError::Status(status, message)) => {
            return fail(status, message)
        }
        Err(crate::annotations::AnnoError::Store) => {
            return fail(500, "annotations could not be saved")
        }
    };
    let _guard = lock_annotations(&state.annotations);
    match crate::annotations::update(
        &state.home,
        &state.library,
        relative,
        crate::annotations::Change {
            favorite,
            rating,
            flagged,
        },
        &rfc3339(now_secs()),
    ) {
        Ok(value) => json_out(200, value),
        Err(crate::annotations::AnnoError::Status(status, message)) => fail(status, message),
        Err(crate::annotations::AnnoError::Store) => fail(500, "annotations could not be saved"),
    }
}

fn lock_annotations(annotations: &Mutex<()>) -> std::sync::MutexGuard<'_, ()> {
    annotations.lock().unwrap_or_else(|err| err.into_inner())
}

fn geo_backfill_enabled() -> bool {
    std::env::var("ALBUMEN_GEO_BACKFILL")
        .ok()
        .is_some_and(|text| text.trim() == "1")
}

const DEFAULT_RESCAN_SECS: u64 = 900;

/// Seconds between automatic library scans. Zero turns them off.
fn parse_rescan_secs(value: Option<&str>) -> u64 {
    value
        .and_then(|text| text.trim().parse::<u64>().ok())
        .unwrap_or(DEFAULT_RESCAN_SECS)
}

fn rescan_secs() -> u64 {
    parse_rescan_secs(std::env::var("ALBUMEN_RESCAN_SECS").ok().as_deref())
}

fn periodic_rescan(
    library: &Path,
    catalog: &Path,
    shutdown: &AtomicBool,
    _secs: u64,
    enrich_pending: bool,
    scan_now: bool,
) {
    let retry_enrich = std::rc::Rc::new(std::cell::Cell::new(enrich_pending));
    let sweep_enrich = std::rc::Rc::clone(&retry_enrich);
    crate::library_watch::run(
        library,
        shutdown,
        scan_now,
        |defer| {
            if shutdown.load(Ordering::Relaxed) {
                return true;
            }
            match crate::library_scan::rescan_deferring(
                library,
                catalog,
                shutdown,
                defer,
                watch_batch_dirs(),
                sweep_enrich.get(),
            ) {
                Ok(true) => {
                    sweep_enrich.set(false);
                    true
                }
                Ok(false) => false,
                Err(err) => {
                    sweep_enrich.set(true);
                    crate::library_watch::log_scan_error("rescan", &err);
                    false
                }
            }
        },
        |_batch, defer| match crate::library_scan::rescan_deferring(
            library,
            catalog,
            shutdown,
            defer,
            watch_batch_dirs(),
            retry_enrich.get(),
        ) {
            Ok(done) => {
                if done {
                    retry_enrich.set(false);
                }
                done
            }
            Err(err) => {
                // Keep these folders queued; the watch loop tries again.
                retry_enrich.set(true);
                crate::library_watch::log_scan_error("watch", &err);
                false
            }
        },
    );
}

fn watch_batch_dirs() -> usize {
    std::env::var("ALBUMEN_WATCH_BATCH_DIRS")
        .ok()
        .and_then(|text| text.trim().parse::<usize>().ok())
        .filter(|count| *count >= 1)
        .unwrap_or(crate::library_watch::DEFAULT_BATCH_DIRS)
}

fn media_pass_loop(library: PathBuf, home: PathBuf, shutdown: Arc<AtomicBool>) {
    let secs = rescan_secs();
    let catalog = catalog_path(&home, &library);
    if !crate::media_kind::catalog_needs_pass(&catalog) {
        let enriched = crate::media_kind::enrich(&library, &catalog, &shutdown);
        let missing = !catalog.is_file();
        periodic_rescan(
            &library,
            &catalog,
            &shutdown,
            secs,
            enriched.is_err(),
            missing,
        );
        return;
    }
    thread::sleep(Duration::from_millis(400));
    if shutdown.load(Ordering::Relaxed) {
        return;
    }
    let scanned = crate::library_scan::scan(&library, None);
    if shutdown.load(Ordering::Relaxed) {
        return;
    }
    let enriched = crate::media_kind::enrich(&library, &catalog, &shutdown);
    periodic_rescan(
        &library,
        &catalog,
        &shutdown,
        secs,
        scanned.is_err() || enriched.is_err(),
        false,
    );
}

fn media_types_get(state: &State) -> Out {
    match crate::media_kind::counts(&catalog_path(&state.home, &state.library)) {
        Ok(value) => json_out(200, value),
        Err(err) => fail(500, &err),
    }
}

fn photos_get(query: &str, state: &State) -> Out {
    let pairs = match parse_query(query) {
        Ok(pairs) => pairs,
        Err(()) => return fail(400, "photos need a media_type"),
    };
    let slug = query_param(&pairs, "media_type").unwrap_or_default();
    let cursor = query_usize(&pairs, "cursor").unwrap_or(0);
    let limit = query_usize(&pairs, "limit").unwrap_or(200);
    if !slug.is_empty() {
        return match crate::media_kind::collection(
            &catalog_path(&state.home, &state.library),
            &slug,
            cursor,
            limit,
        ) {
            Ok(value) => json_out(200, value),
            Err(err) => fail(400, &err),
        };
    }
    if let Some(event) = query_param(&pairs, "event").filter(|id| !id.is_empty()) {
        return event_page(state, &event, cursor, limit);
    }
    let scope = query_param(&pairs, "scope").unwrap_or_default();
    let day = query_param(&pairs, "day").unwrap_or_default();
    if scope == "all" || !day.is_empty() {
        let catalog = catalog_path(&state.home, &state.library);
        return match crate::media_kind::catalog_page(&catalog, cursor, limit, |row| {
            day.is_empty() || row.get("day").and_then(Value::as_str).unwrap_or("") == day
        }) {
            Ok(value) => json_out(200, value),
            Err(err) => fail(400, &err),
        };
    }
    fail(400, "photos need a media_type")
}

fn query_param(pairs: &[(String, String)], key: &str) -> Option<String> {
    pairs
        .iter()
        .find(|(name, _)| name == key)
        .map(|(_, value)| value.clone())
}

fn query_usize(pairs: &[(String, String)], key: &str) -> Option<usize> {
    query_param(pairs, key).and_then(|value| value.parse().ok())
}

fn browser_asset(
    method: &str,
    route: &str,
    headers: &[(String, String)],
    state: &State,
) -> Option<Out> {
    if method != "GET" && method != "HEAD" {
        return None;
    }
    if route == "/browse/status" {
        if require_device(headers, state).is_err() {
            return Some(unauthorized());
        }
        return Some(json_out(
            200,
            json!({
                "ready": true,
                "name": state.library_name,
            }),
        ));
    }
    if route == "/favicon.ico" {
        return Some(Out {
            status: 204,
            content_type: "image/x-icon",
            extra: Vec::new(),
            omit_body: true,
            body: OutBody::Bytes(Vec::new()),
        });
    }
    let (content_type, body, cookie) = match route {
        "/" | "/index.html" => (
            "text/html; charset=utf-8",
            crate::browser::page(&state.session_token),
            true,
        ),
        "/browse.css" => (
            "text/css; charset=utf-8",
            crate::browser::STYLES.as_bytes().to_vec(),
            false,
        ),
        "/browse.js" => (
            "text/javascript; charset=utf-8",
            crate::browser::SCRIPT.as_bytes().to_vec(),
            false,
        ),
        _ => return None,
    };
    let mut extra = Vec::new();
    if cookie && crate::browser::cookie_safe(&state.session_token) {
        extra.push(crate::browser::cookie_header(&state.session_token));
    }
    Some(Out {
        status: 200,
        content_type,
        extra,
        omit_body: method == "HEAD",
        body: OutBody::Bytes(body),
    })
}

fn inject_access_token(headers: &[(String, String)], query: &str) -> Vec<(String, String)> {
    if bearer_token(headers).is_some() || cookie_token(headers).is_some() {
        return headers.to_vec();
    }
    let Ok(pairs) = parse_query(query) else {
        return headers.to_vec();
    };
    let Some(token) = query_param(&pairs, "access_token") else {
        return headers.to_vec();
    };
    if token.is_empty() || token.len() > TOKEN_LIMIT {
        return headers.to_vec();
    }
    let mut headers = headers.to_vec();
    headers.push(("authorization".to_string(), format!("Bearer {token}")));
    headers
}

fn browser_catalog_loop(library: PathBuf, shutdown: Arc<AtomicBool>) {
    if shutdown.load(Ordering::Relaxed) {
        return;
    }
    let secs = rescan_secs();
    let scanned = crate::library_scan::scan(&library, None);
    if shutdown.load(Ordering::Relaxed) {
        return;
    }
    let catalog = crate::library_scan::catalog_file(&library);
    let enriched = crate::media_kind::enrich(&library, &catalog, &shutdown);
    periodic_rescan(
        &library,
        &catalog,
        &shutdown,
        secs,
        scanned.is_err() || enriched.is_err(),
        false,
    );
}

fn events_layout(state: &State) -> Out {
    let key = browse_cache_key(state);
    {
        let cache = state
            .browse_cache
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        if cache.events_key == key && !cache.events_body.is_empty() {
            return plain(200, "application/json", cache.events_body.clone());
        }
    }
    let body = build_events_body(state);
    {
        let mut cache = state
            .browse_cache
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        cache.events_key = key;
        cache.events_body = body.clone();
    }
    plain(200, "application/json", body)
}

fn event_page(state: &State, id: &str, cursor: usize, limit: usize) -> Out {
    let paths = match event_member_paths(state, id) {
        Ok(Some(paths)) => paths,
        Ok(None) => return fail(404, "unknown event"),
        Err(err) => return fail(400, &err),
    };
    let limit = limit.clamp(1, 2000);
    let start = cursor.min(paths.len());
    let end = start.saturating_add(limit).min(paths.len());
    let photos: Vec<Value> = paths[start..end]
        .iter()
        .map(|path| {
            let name = path.rsplit(['/', '\\']).next().unwrap_or(path.as_str());
            json!({
                "path": path,
                "name": name,
                "day": "",
                "mtime": 0,
                "kind": crate::media_kind::kind_for(name),
                "media_types": [],
            })
        })
        .collect();
    json_out(
        200,
        json!({
            "count": paths.len(),
            "cursor": cursor,
            "photos": photos,
        }),
    )
}

fn event_member_paths(state: &State, id: &str) -> Result<Option<Arc<Vec<String>>>, String> {
    let key = browse_cache_key(state);
    {
        let cache = state
            .browse_cache
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        if cache.member_key == key && cache.member_id == id {
            return Ok(Some(Arc::clone(&cache.member_paths)));
        }
    }
    let Some(paths) = laid_member_paths(state, id)? else {
        return Ok(None);
    };
    let paths = Arc::new(paths);
    {
        let mut cache = state
            .browse_cache
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        cache.member_key = key;
        cache.member_id = id.to_string();
        cache.member_paths = Arc::clone(&paths);
    }
    Ok(Some(paths))
}

fn laid_member_paths(state: &State, id: &str) -> Result<Option<Vec<String>>, String> {
    let (rows, laid) = lay_events(state)?;
    let Some(event) = laid.into_iter().find(|event| event.id == id) else {
        return Ok(None);
    };
    Ok(Some(
        event
            .photos
            .iter()
            .filter_map(|index| rows.get(*index as usize).map(|row| row.path.clone()))
            .collect(),
    ))
}

fn build_events_body(state: &State) -> Vec<u8> {
    let Ok((rows, laid)) = lay_events(state) else {
        return b"{\"events\":[]}".to_vec();
    };
    let events: Vec<Value> = laid
        .iter()
        .map(|event| {
            let cover = event
                .photos
                .first()
                .and_then(|index| rows.get(*index as usize))
                .map(|row| row.path.clone())
                .unwrap_or_default();
            json!({
                "id": event.id,
                "day": event.day,
                "title": event.title,
                "count": event.photos.len(),
                "cover": cover,
            })
        })
        .collect();
    serde_json::to_vec(&json!({"events": events})).unwrap_or_else(|_| b"{\"events\":[]}".to_vec())
}

struct CatalogRow {
    path: String,
    day: String,
    mtime: i64,
}

fn lay_events(state: &State) -> Result<(Vec<CatalogRow>, Vec<crate::organize::LaidEvent>), String> {
    let doc = crate::organize::load_events(&state.home, &state.library)?;
    let catalog = catalog_path(&state.home, &state.library);
    let mut rows = Vec::new();
    crate::media_kind::visit_catalog(&catalog, |value| {
        let Some(path) = value.get("path").and_then(Value::as_str) else {
            return;
        };
        if path.is_empty() {
            return;
        }
        rows.push(CatalogRow {
            path: path.to_string(),
            day: value
                .get("day")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            mtime: value.get("mtime").and_then(Value::as_i64).unwrap_or(0),
        });
    })?;
    let seeds: Vec<crate::organize::PhotoSeed<'_>> = rows
        .iter()
        .map(|row| crate::organize::PhotoSeed {
            id: &row.path,
            day: &row.day,
            sort_key: row.mtime,
        })
        .collect();
    let laid = crate::organize::layout_events(&seeds, &doc);
    Ok((rows, laid))
}

fn browse_cache_key(state: &State) -> String {
    let catalog = catalog_path(&state.home, &state.library);
    let events = crate::organize::events_path(&state.home, &state.library)
        .unwrap_or_else(|_| PathBuf::new());
    format!("{}|{}", stamp_token(&catalog), stamp_token(&events))
}

fn stamp_token(path: &Path) -> String {
    let stamp = crate::organize::file_stamp(path);
    let modified = stamp
        .modified
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    format!("{}:{modified}:{}", stamp.len, stamp.file_id)
}

fn geo_backfill_loop(library: PathBuf, home: PathBuf, shutdown: Arc<AtomicBool>) {
    while !shutdown.load(Ordering::Relaxed) {
        let batch = crate::geo::background_batch();
        match crate::geo::backfill(&home, &library, batch) {
            Ok(report) if report.checked == 0 => break,
            Ok(_) => thread::sleep(crate::geo::background_pause()),
            Err(_) => break,
        }
    }
}

fn people_get(query: &str, state: &State) -> Out {
    let Ok(pairs) = parse_query(query) else {
        return fail(400, "that people request is not valid");
    };
    if let Some(id) = query_param(&pairs, "id") {
        return match crate::vision_album::one(&state.home, &state.library, &id) {
            Some(value) => json_out(200, value),
            None => fail(404, "that person is not in the library"),
        };
    }
    if query_param(&pairs, "summary").is_some_and(|value| value == "1") {
        let stamp = crate::vision_album::file_stamp(&state.home, &state.library);
        let cached = {
            let cache = state
                .people_summary
                .lock()
                .unwrap_or_else(|err| err.into_inner());
            match cache.as_ref() {
                Some((cached_stamp, bytes)) if *cached_stamp == stamp => Some(Arc::clone(bytes)),
                _ => None,
            }
        };
        if let Some(bytes) = cached {
            return plain(200, "application/json", bytes.as_ref().clone());
        }
        let value = crate::vision_album::summary(&state.home, &state.library);
        let bytes = serde_json::to_vec(&value).unwrap_or_else(|_| b"{}".to_vec());
        *state
            .people_summary
            .lock()
            .unwrap_or_else(|err| err.into_inner()) = Some((stamp, Arc::new(bytes.clone())));
        return plain(200, "application/json", bytes);
    }
    json_out(200, crate::vision_album::view(&state.home, &state.library))
}

/// The face picture the Mac already saved for one person or pet. It is read
/// from the data folder and nothing is made or written here.
fn people_thumb(query: &str, state: &State) -> Out {
    let Ok(pairs) = parse_query(query) else {
        return fail(400, "that people request is not valid");
    };
    let Some(id) = query_param(&pairs, "id") else {
        return fail(400, "a face thumbnail needs an id");
    };
    match crate::vision_album::face_thumb(&state.home, &state.library, &id) {
        Some(bytes) => plain(200, "image/jpeg", bytes),
        None => fail(404, "no face picture is saved for that person yet"),
    }
}

fn people_post(body: &[u8], state: &State) -> Out {
    let value: Value = match serde_json::from_slice(body) {
        Ok(value) => value,
        Err(_) => return fail(400, "people need JSON"),
    };
    match crate::vision_album::apply(&state.home, &state.library, &value) {
        Ok(view) => json_out(200, view),
        Err(err) => {
            let status =
                if err.contains("required") || err.contains("choose") || err.contains("stays") {
                    400
                } else if err.contains("not in the library") {
                    404
                } else {
                    500
                };
            fail(status, &err)
        }
    }
}

const EMPTY_EVENTS: &[u8] = b"{\"version\":1,\"next\":1,\"ops\":[]}\n";
const EMPTY_ALBUMS: &[u8] = b"{\"version\":1,\"next\":1,\"albums\":[]}\n";
const EMPTY_SMART: &[u8] = b"{\"version\":1,\"next\":1,\"albums\":[]}\n";

fn events_get(query: &str, state: &State) -> Out {
    let layout = parse_query(query)
        .ok()
        .and_then(|pairs| query_param(&pairs, "layout"))
        .is_some_and(|value| value == "1");
    if layout {
        return events_layout(state);
    }
    let Ok(path) = crate::organize::events_path(&state.home, &state.library) else {
        return fail(
            400,
            "Albumen keeps events in its data folder, outside the photo folder",
        );
    };
    let bytes = cached_overlay(&state.events_cache, &path, EMPTY_EVENTS);
    plain(200, "application/json", bytes)
}

fn events_post(body: &[u8], state: &State) -> Out {
    let value: Value = match serde_json::from_slice(body) {
        Ok(value) => value,
        Err(_) => return fail(400, "events need JSON"),
    };
    let _guard = lock_organize(&state.organize);
    let mut doc = match crate::organize::load_events(&state.home, &state.library) {
        Ok(doc) => doc,
        Err(err) if err.contains("data folder") => return fail(400, &err),
        Err(_) => return fail(500, "events could not be read"),
    };
    if let Err(err) = crate::organize::apply_event_action(&mut doc, &value) {
        return fail(400, &err);
    }
    if let Err(err) = crate::organize::save_events(&state.home, &state.library, &doc) {
        if err.contains("data folder") {
            return fail(400, &err);
        }
        return fail(500, "events could not be saved");
    }
    json_out(200, crate::organize::events_value(&doc))
}

fn albums_get(state: &State) -> Out {
    let Ok(path) = crate::organize::albums_path(&state.home, &state.library) else {
        return fail(
            400,
            "Albumen keeps albums in its data folder, outside the photo folder",
        );
    };
    let bytes = cached_overlay(&state.albums_cache, &path, EMPTY_ALBUMS);
    plain(200, "application/json", bytes)
}

fn albums_post(body: &[u8], state: &State) -> Out {
    let value: Value = match serde_json::from_slice(body) {
        Ok(value) => value,
        Err(_) => return fail(400, "albums need JSON"),
    };
    let _guard = lock_organize(&state.organize);
    let mut book = match crate::organize::load_albums(&state.home, &state.library) {
        Ok(book) => book,
        Err(err) if err.contains("data folder") => return fail(400, &err),
        Err(_) => return fail(500, "albums could not be read"),
    };
    let outcome = match crate::organize::apply_album_action(&mut book, &value, &state.library) {
        Ok(outcome) => outcome,
        Err(err) => return fail(400, &err),
    };
    if let Err(err) = crate::organize::save_albums(&state.home, &state.library, &book) {
        if err.contains("data folder") {
            return fail(400, &err);
        }
        return fail(500, "albums could not be saved");
    }
    let mut saved = crate::organize::albums_value(&book);
    if let Some(map) = saved.as_object_mut() {
        map.insert("skipped".to_string(), json!(outcome.skipped));
        map.insert("reason".to_string(), json!(outcome.reason));
        map.insert("imported".to_string(), json!(outcome.albums.len()));
    }
    json_out(200, saved)
}

fn smart_get(state: &State) -> Out {
    let Ok(path) = crate::organize::smart_path(&state.home, &state.library) else {
        return fail(
            400,
            "Albumen keeps smart albums in its data folder, outside the photo folder",
        );
    };
    let bytes = cached_overlay(&state.smart_cache, &path, EMPTY_SMART);
    plain(200, "application/json", bytes)
}

fn smart_post(body: &[u8], state: &State) -> Out {
    let value: Value = match serde_json::from_slice(body) {
        Ok(value) => value,
        Err(_) => return fail(400, "smart albums need JSON"),
    };
    let _guard = lock_organize(&state.organize);
    let mut book = match crate::organize::load_smart(&state.home, &state.library) {
        Ok(book) => book,
        Err(err) if err.contains("data folder") => return fail(400, &err),
        Err(_) => return fail(500, "smart albums could not be read"),
    };
    if let Err(err) = crate::organize::apply_smart_action(&mut book, &value) {
        return fail(400, &err);
    }
    if let Err(err) = crate::organize::save_smart(&state.home, &state.library, &book) {
        if err.contains("data folder") {
            return fail(400, &err);
        }
        return fail(500, "smart albums could not be saved");
    }
    json_out(200, crate::organize::smart_value(&book))
}

fn smart_matches(query: &str, state: &State) -> Out {
    let pairs = match parse_query(query) {
        Ok(pairs) => pairs,
        Err(()) => return fail(400, "smart album matches need an id"),
    };
    let id = pairs
        .iter()
        .find(|(key, _)| key == "id")
        .map(|(_, value)| value.clone())
        .unwrap_or_default();
    if id.is_empty() {
        return fail(400, "smart album matches need an id");
    }
    let Ok(smart_file) = crate::organize::smart_path(&state.home, &state.library) else {
        return fail(
            400,
            "Albumen keeps smart albums in its data folder, outside the photo folder",
        );
    };
    let catalog = catalog_store(&state.home, &state.library);
    let annotations = state.home.join("annotations").join(format!(
        "{}.json",
        crate::library_scan::library_key(&state.library)
    ));
    let people = crate::vision_album::file(&state.home, &state.library);
    let key = SmartMatchKey {
        id: id.clone(),
        catalog: crate::organize::file_stamp(&catalog),
        annotations: crate::organize::file_stamp(&annotations),
        people: crate::organize::file_stamp(&people),
        smart: crate::organize::file_stamp(&smart_file),
        semantic: crate::semantic::stamp(&state.home, &state.library),
    };
    {
        let cache = state
            .smart_match_cache
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        if let Some((cached, bytes)) = cache.as_ref() {
            if *cached == key {
                return plain(200, "application/json", bytes.as_ref().clone());
            }
        }
    }
    let book = match crate::organize::load_smart(&state.home, &state.library) {
        Ok(book) => book,
        Err(_) => return fail(500, "smart albums could not be read"),
    };
    let Some(album) = book.albums.into_iter().find(|album| album.id == id) else {
        return fail(404, "unknown smart album");
    };
    let matches = evaluate_smart_album(state, &album);
    let value = json!({
        "id": album.id,
        "matches": matches,
    });
    let bytes = serde_json::to_vec(&value).unwrap_or_else(|_| b"{}".to_vec());
    let shared = Arc::new(bytes.clone());
    {
        let mut cache = state
            .smart_match_cache
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        *cache = Some((key, shared));
    }
    plain(200, "application/json", bytes)
}

type OverlayCache = Mutex<Option<(crate::organize::OrganizeStamp, Arc<Vec<u8>>)>>;

fn cached_overlay(slot: &OverlayCache, path: &Path, empty: &[u8]) -> Vec<u8> {
    let stamp = crate::organize::file_stamp(path);
    {
        let cache = slot.lock().unwrap_or_else(|err| err.into_inner());
        if let Some((cached, bytes)) = cache.as_ref() {
            if *cached == stamp {
                return bytes.as_ref().clone();
            }
        }
    }
    let bytes = if stamp.len == 0 {
        empty.to_vec()
    } else {
        fs::read(path).unwrap_or_else(|_| empty.to_vec())
    };
    let shared = Arc::new(bytes.clone());
    {
        let mut cache = slot.lock().unwrap_or_else(|err| err.into_inner());
        *cache = Some((stamp, shared));
    }
    bytes
}

fn lock_organize(organize: &Mutex<()>) -> std::sync::MutexGuard<'_, ()> {
    organize.lock().unwrap_or_else(|err| err.into_inner())
}

fn catalog_store(home: &Path, library: &Path) -> PathBuf {
    home.join("catalog")
        .join(crate::library_scan::library_key(library))
        .join("photos.jsonl")
}

fn evaluate_smart_album(state: &State, album: &crate::organize::SmartAlbum) -> Vec<String> {
    let specs: Vec<(String, String)> = album
        .rules
        .iter()
        .filter(|rule| rule.field == "semantic")
        .map(|rule| (rule.value.clone(), rule.from.clone()))
        .collect();
    let mut semantic = HashMap::new();
    for group in crate::semantic::groups_at(&state.library, &state.home, &specs) {
        semantic.insert(
            crate::organize::semantic_key(&group.query, &group.threshold),
            group.paths.into_iter().collect::<HashSet<_>>(),
        );
    }
    let marks = annotation_marks(&state.home, &state.library);
    let people = people_names(&state.home, &state.library);
    let path = catalog_store(&state.home, &state.library);
    let Ok(file) = File::open(path) else {
        return Vec::new();
    };
    let mut matches = Vec::new();
    for line in BufReader::new(file).lines() {
        let Ok(line) = line else { continue };
        let Ok(value) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let Some(photo) = value.get("path").and_then(Value::as_str) else {
            continue;
        };
        if crate::library_file::relative_rejected(photo) {
            continue;
        }
        let name = value.get("name").and_then(Value::as_str).unwrap_or(photo);
        let day = value.get("day").and_then(Value::as_str).unwrap_or("");
        let kind = value.get("kind").and_then(Value::as_str).unwrap_or("");
        let media = media_list(value.get("media_types"));
        let place = value
            .get("place")
            .and_then(Value::as_str)
            .or_else(|| value.get("place_name").and_then(Value::as_str))
            .unwrap_or("");
        let keywords = keyword_text(value.get("keywords"));
        let text = format!("{name} {keywords}");
        let (favorite, rating, flagged) = marks.get(photo).copied().unwrap_or((false, 0, false));
        let people_line = people.get(photo).map(String::as_str).unwrap_or("");
        let item = crate::organize::SmartItem {
            path: photo,
            kind,
            media: &media,
            day,
            place,
            people: people_line,
            text: &text,
            rating,
            favorite,
            flagged,
        };
        if !crate::organize::eval_smart_with(std::slice::from_ref(&item), album, &semantic)
            .is_empty()
        {
            matches.push(photo.to_string());
        }
    }
    matches
}

fn media_list(value: Option<&Value>) -> String {
    let Some(rows) = value.and_then(Value::as_array) else {
        return String::new();
    };
    let mut text = String::new();
    for row in rows {
        let Some(token) = row.as_str() else { continue };
        if !text.is_empty() {
            text.push(' ');
        }
        text.push_str(token);
    }
    text
}

fn keyword_text(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(rows)) => rows
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(" "),
        _ => String::new(),
    }
}

fn annotation_marks(home: &Path, library: &Path) -> HashMap<String, (bool, u8, bool)> {
    let mut marks = HashMap::new();
    let Ok(value) = crate::annotations::list(home, library) else {
        return marks;
    };
    let Some(items) = value.get("items").and_then(Value::as_object) else {
        return marks;
    };
    for (path, record) in items {
        let favorite = record
            .get("favorite")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let rating = record
            .get("rating")
            .and_then(Value::as_u64)
            .and_then(|number| u8::try_from(number).ok())
            .unwrap_or(0);
        let flagged = record
            .get("flagged")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        marks.insert(path.clone(), (favorite, rating, flagged));
    }
    marks
}

fn people_names(home: &Path, library: &Path) -> HashMap<String, String> {
    let mut names = HashMap::new();
    let doc = crate::vision_album::load(home, library);
    let Some(clusters) = doc.get("clusters").and_then(Value::as_array) else {
        return names;
    };
    for cluster in clusters {
        let name = cluster.get("name").and_then(Value::as_str).unwrap_or("");
        if name.is_empty() {
            continue;
        }
        let Some(members) = cluster.get("members").and_then(Value::as_array) else {
            continue;
        };
        for member in members {
            let Some(path) = member.as_str() else {
                continue;
            };
            let entry = names.entry(path.to_string()).or_default();
            if !entry.is_empty() {
                entry.push('\n');
            }
            entry.push_str(name);
        }
    }
    names
}

fn semantic_search(query: &str, state: &State) -> Out {
    let pairs = match parse_query(query) {
        Ok(pairs) => pairs,
        Err(()) => return fail(400, "a visual search needs a query"),
    };
    let text = pairs
        .iter()
        .find(|(key, _)| key == "q")
        .map(|(_, value)| value.clone())
        .unwrap_or_default();
    if text.is_empty() {
        return fail(400, "a visual search needs a query");
    }
    let limit = pairs
        .iter()
        .find(|(key, _)| key == "limit")
        .and_then(|(_, value)| value.parse::<u64>().ok())
        .unwrap_or(20);
    let threshold = pairs
        .iter()
        .find(|(key, _)| key == "threshold")
        .map(|(_, value)| value.clone())
        .unwrap_or_default();
    let threshold_value = if threshold.is_empty() {
        None
    } else {
        match crate::semantic::parse_threshold(&threshold) {
            Ok(value) => Some(value),
            Err(err) => return fail(400, &err),
        }
    };
    let key = SemanticQueryKey {
        stamp: crate::semantic::stamp(&state.home, &state.library),
        query: text.clone(),
        limit,
        threshold: threshold.clone(),
    };
    {
        let cache = state
            .semantic_cache
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        if let Some((cached, bytes)) = cache.as_ref() {
            if *cached == key {
                return plain(200, "application/json", bytes.as_ref().clone());
            }
        }
    }
    let value = match crate::semantic::search_at(
        &state.library,
        &state.home,
        &text,
        usize::try_from(limit).unwrap_or(usize::MAX),
        threshold_value,
    ) {
        Ok(value) => value,
        Err(err) => return fail(400, &err),
    };
    let bytes = serde_json::to_vec(&value).unwrap_or_else(|_| b"{}".to_vec());
    let shared = Arc::new(bytes.clone());
    {
        let mut cache = state
            .semantic_cache
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        *cache = Some((key, shared));
    }
    plain(200, "application/json", bytes)
}

fn semantic_index(body: &[u8], state: &State) -> Out {
    let value: Value = if body.is_empty() {
        Value::Null
    } else {
        match serde_json::from_slice(body) {
            Ok(value) => value,
            Err(_) => return fail(400, "a visual index needs JSON"),
        }
    };
    let download = value
        .get("download")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let limit = value
        .get("limit")
        .and_then(Value::as_u64)
        .and_then(|number| usize::try_from(number).ok());
    match crate::semantic::index_at(&state.library, &state.home, download, limit, true) {
        Ok(report) => json_out(200, report),
        Err(err) => fail(400, &err),
    }
}

fn places_get(state: &State) -> Out {
    let stamp = crate::geo::places_stamp(&state.home, &state.library);
    let cached = {
        let cache = state
            .places_cache
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        match cache.as_ref() {
            Some((cached_stamp, bytes)) if *cached_stamp == stamp => Some(Arc::clone(bytes)),
            _ => None,
        }
    };
    if let Some(bytes) = cached {
        return plain(200, "application/json", bytes.as_ref().clone());
    }
    let hits = crate::geo::places(&state.home, &state.library);
    let places: Vec<Value> = hits
        .iter()
        .map(|hit| {
            json!({
                "path": hit.path,
                "name": hit.name,
                "latitude": hit.latitude,
                "longitude": hit.longitude,
            })
        })
        .collect();
    let value = json!({
        "count": places.len(),
        "places": places,
    });
    let bytes = serde_json::to_vec(&value).unwrap_or_else(|_| b"{}".to_vec());
    let shared = Arc::new(bytes.clone());
    {
        let mut cache = state
            .places_cache
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        *cache = Some((stamp, shared));
    }
    plain(200, "application/json", bytes)
}

fn place_points(state: &State) -> Arc<Vec<crate::places_view::Point>> {
    let stamp = crate::geo::places_stamp(&state.home, &state.library);
    {
        let cache = state
            .place_points
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        if let Some((cached_stamp, points)) = cache.as_ref() {
            if *cached_stamp == stamp {
                return Arc::clone(points);
            }
        }
    }
    let points: Vec<crate::places_view::Point> = crate::geo::places(&state.home, &state.library)
        .into_iter()
        .filter(|hit| hit.latitude != 0.0 || hit.longitude != 0.0)
        .map(|hit| crate::places_view::Point {
            path: hit.path,
            latitude: hit.latitude,
            longitude: hit.longitude,
        })
        .collect();
    let shared = Arc::new(points);
    *state
        .place_points
        .lock()
        .unwrap_or_else(|err| err.into_inner()) = Some((stamp, Arc::clone(&shared)));
    shared
}

fn place_bounds(pairs: &[(String, String)]) -> crate::places_view::Bounds {
    let read = |key: &str, fallback: f64| {
        query_param(pairs, key)
            .and_then(|value| value.parse::<f64>().ok())
            .unwrap_or(fallback)
    };
    let world = crate::places_view::WORLD;
    crate::places_view::Bounds {
        min_lat: read("min_lat", world.min_lat),
        max_lat: read("max_lat", world.max_lat),
        min_lon: read("min_lon", world.min_lon),
        max_lon: read("max_lon", world.max_lon),
    }
}

fn places_clusters(query: &str, state: &State) -> Out {
    let Ok(pairs) = parse_query(query) else {
        return fail(400, "that places request is not valid");
    };
    let columns = query_usize(&pairs, "columns").unwrap_or(crate::places_view::DEFAULT_COLUMNS);
    let points = place_points(state);
    json_out(
        200,
        crate::places_view::clusters(&points, place_bounds(&pairs), columns),
    )
}

fn places_photos(query: &str, state: &State) -> Out {
    let Ok(pairs) = parse_query(query) else {
        return fail(400, "that places request is not valid");
    };
    let limit = query_usize(&pairs, "limit")
        .unwrap_or(20_000)
        .clamp(1, 100_000);
    let points = place_points(state);
    json_out(
        200,
        crate::places_view::photo_ids(&points, place_bounds(&pairs), limit),
    )
}

fn places_backfill(body: &[u8], state: &State) -> Out {
    let _guard = state.places.lock().unwrap_or_else(|err| err.into_inner());
    let value: Value = if body.is_empty() {
        Value::Null
    } else {
        match serde_json::from_slice(body) {
            Ok(value) => value,
            Err(_) => return fail(400, "a backfill request needs JSON"),
        }
    };
    let limit = value
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(32)
        .min(512) as usize;
    match crate::geo::backfill(&state.home, &state.library, limit.max(1)) {
        Ok(report) => json_out(
            200,
            json!({
                "checked": report.checked,
                "located": report.located,
                "remaining": report.remaining,
            }),
        ),
        Err(_) => fail(500, "places could not be saved"),
    }
}

fn query_path(query: &str) -> Result<String, u16> {
    let pairs = parse_query(query).map_err(|_| 400u16)?;
    let value = pairs
        .iter()
        .find(|(key, _)| key == "path")
        .map(|(_, value)| value.clone())
        .unwrap_or_default();
    if value.is_empty() {
        return Err(400);
    }
    Ok(value)
}

fn require_admin(headers: &[(String, String)], state: &State) -> Result<(), ()> {
    let Some(token) = bearer_token(headers) else {
        return Err(());
    };
    if const_eq(&state.admin_token, &token) {
        Ok(())
    } else {
        Err(())
    }
}

fn require_device(headers: &[(String, String)], state: &State) -> Result<Device, ()> {
    let Some(token) = bearer_token(headers).or_else(|| cookie_token(headers)) else {
        return Err(());
    };
    if state.browser && !state.session_token.is_empty() && const_eq(&state.session_token, &token) {
        return Ok(session_viewer());
    }
    let hash = sha256_hex(&token);
    let records = lock(&state.records);
    for device in &records.devices {
        if const_eq(&device.token_hash, &hash) {
            return Ok(device.clone());
        }
    }
    Err(())
}

fn wants_viewer(route: &str, method: &str) -> bool {
    matches!(
        (route, method),
        ("/v1/catalog", "GET")
            | ("/v1/thumb", "GET")
            | ("/v1/previews/pack", "GET")
            | ("/v1/previews/blob", "GET")
            | ("/v1/previews/screen", "GET")
            | ("/v1/previews/geo", "GET")
            | ("/v1/media", "GET" | "HEAD")
            | ("/v1/sidecars", "GET")
            | ("/v1/places", "GET")
            | ("/v1/places/clusters", "GET")
            | ("/v1/places/photos", "GET")
            | ("/v1/semantic/search", "GET")
            | ("/v1/people", "GET")
            | ("/v1/people/thumb", "GET")
            | ("/v1/media-types", "GET")
            | ("/v1/photos", "GET")
    )
}

fn originals(method: &str, state: &State, caller: &Device) -> Out {
    if method != "POST" {
        return fail(405, "originals use POST");
    }
    let _ = (state, caller);
    fail(400, "an original is sent with its filename and fingerprint")
}

fn require_archive(state: &State, caller: &Device) -> Result<std::path::PathBuf, Out> {
    let host = crate::roles::load_profile(&state.home);
    if let Some(reason) = crate::roles::original_reason(host.roles, caller.roles) {
        return Err(fail(403, reason));
    }
    let Some(folder) = host.archive_directory.as_deref() else {
        return Err(fail(
            409,
            &format!("Choose an archive directory on {} first", host.device_name),
        ));
    };
    let path = std::path::PathBuf::from(folder);
    if !path.is_absolute() {
        return Err(fail(
            409,
            &format!("Choose an archive directory on {} first", host.device_name),
        ));
    }
    if let Err(reason) = crate::archive_cli::check_archive_separate(&state.library, &path) {
        return Err(fail(409, &reason));
    }
    if albumen_ingest::dest::create_dir_all(&path).is_err() {
        return Err(fail(
            409,
            &format!(
                "The archive directory on {} could not be opened",
                host.device_name
            ),
        ));
    }
    Ok(path)
}

fn originals_check(body: &[u8], state: &State, caller: &Device) -> Out {
    if let Err(out) = require_archive(state, caller) {
        return out;
    }
    let value: Value = match serde_json::from_slice(body) {
        Ok(value) => value,
        Err(_) => return fail(400, "an original check needs JSON"),
    };
    let wanted = value
        .get("sha256")
        .and_then(Value::as_array)
        .map(|rows| {
            rows.iter()
                .filter_map(Value::as_str)
                .map(|text| text.trim().to_ascii_lowercase())
                .filter(|text| !text.is_empty())
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let known = receipt_hashes(&state.home);
    let indexed = crate::fingerprint::lookup(&state.fingerprint_db, &wanted);
    let mut present: Vec<String> = Vec::new();
    let mut sources = serde_json::Map::new();
    for sha in &wanted {
        let mut from: Vec<&str> = Vec::new();
        if known.contains(sha) {
            from.push("ledger");
        }
        if indexed.contains(sha) {
            from.push("index");
        }
        if !from.is_empty() && !sources.contains_key(sha) {
            present.push(sha.clone());
            sources.insert(sha.clone(), json!(from));
        }
    }
    let catalog = catalog_path(&state.home, &state.library);
    json_out(
        200,
        json!({
            "present": present,
            "sources": sources,
            "index": state.fingerprint.snapshot(&state.fingerprint_db, &catalog),
        }),
    )
}

fn receive_original(
    stream: &mut TcpStream,
    _peer: SocketAddr,
    preface: &Preface,
    state: &State,
) -> Out {
    let caller = match require_device(&preface.headers, state) {
        Ok(device) => device,
        Err(()) => return unauthorized(),
    };
    let archive = match require_archive(state, &caller) {
        Ok(path) => path,
        Err(out) => return out,
    };
    let filename = match header_value(&preface.headers, "x-albumen-filename") {
        Some(name) if safe_original_name(name) => name.to_string(),
        _ => return fail(400, "an original needs its filename"),
    };
    let expected = match header_value(&preface.headers, "x-albumen-sha256") {
        Some(text) if !text.trim().is_empty() => text.trim().to_ascii_lowercase(),
        _ => return fail(400, "an original needs its fingerprint"),
    };
    if preface.content_length == 0 {
        return fail(400, "an original needs its bytes");
    }
    let mut reader = BodyReader {
        prefix: &preface.prefix,
        at: 0,
        rest: stream,
        left: (preface.content_length - preface.prefix.len()) as u64,
    };
    let staging = state.home.join("receipts").join("incoming");
    let staged = match albumen_ingest::stage_upload(&mut reader, &staging, &expected) {
        Ok(staged) => staged,
        Err(albumen_ingest::StageError::Mismatch { .. }) => {
            return fail(422, "The upload did not match its fingerprint.")
        }
        Err(albumen_ingest::StageError::Io(_)) => {
            return fail(500, "the original could not be saved")
        }
    };
    // Capture day: a date the person set, then EXIF/QuickTime in the file,
    // then the capture time the device sent, then a folder hint.
    let device_supplied = header_value(&preface.headers, "x-albumen-capture-time");
    let embedded = albumen_ingest::embedded_capture_time(&staged.path, device_supplied);
    let hints = albumen_ingest::CaptureHints {
        user_override: None,
        embedded: embedded.as_deref(),
        device_supplied,
        folder_hint: None,
    };
    let refused_folder = std::cell::RefCell::new(None::<String>);
    let check_folder = |folder: &Path| {
        let result = crate::archive_cli::check_placement_folder(&state.library, &archive, folder);
        if let Err(reason) = &result {
            *refused_folder.borrow_mut() = Some(reason.clone());
        }
        result
    };
    match albumen_ingest::place_staged_by_capture_checked(
        &staged,
        &archive,
        &filename,
        &hints,
        &check_folder,
    ) {
        Ok(placed) => {
            remember_receipt(&state.home, &placed);
            let status = if placed.status == albumen_ingest::PlaceStatus::AlreadyPresent {
                200
            } else {
                201
            };
            let label = if placed.status == albumen_ingest::PlaceStatus::AlreadyPresent {
                "already_present"
            } else {
                "stored"
            };
            let mut out = json_out(
                status,
                json!({
                    "status": label,
                    "sha256": placed.sha256,
                    "stored_path": placed.relative,
                    "bytes": placed.bytes,
                }),
            );
            // The fingerprint the archive verified, also as a header, so a
            // client that receives the status without the body can still
            // confirm the stored copy.
            out.extra
                .push(("X-Albumen-Sha256".to_string(), placed.sha256.clone()));
            out
        }
        Err(albumen_ingest::PlaceError::DifferentBytes) => {
            fail(409, "A different original already uses that name.")
        }
        Err(albumen_ingest::PlaceError::BadName) => fail(400, "an original needs its filename"),
        Err(albumen_ingest::PlaceError::Io(_)) => match refused_folder.borrow().as_deref() {
            Some(reason) => fail(409, reason),
            None => fail(500, "the original could not be saved"),
        },
    }
}

fn safe_original_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 240
        && !name.contains('/')
        && !name.contains('\\')
        && !name.contains('\0')
        && name != "."
        && name != ".."
        && !name.chars().any(|ch| ch.is_control())
}

fn remember_receipt(home: &Path, placed: &albumen_ingest::PlacedOriginal) {
    if receipt_hashes(home).contains(&placed.sha256) {
        return;
    }
    let line = serde_json::json!({
        "sha256": placed.sha256,
        "stored_path": placed.relative,
        "bytes": placed.bytes,
        "status": if placed.status == albumen_ingest::PlaceStatus::AlreadyPresent {
            "already_present"
        } else {
            "stored"
        },
    });
    let Ok(text) = serde_json::to_string(&line) else {
        return;
    };
    let path = home.join("receipts").join("originals.jsonl");
    let _ = albumen_ingest::dest::append_line(&path, &text);
}

fn receipt_hashes(home: &Path) -> std::collections::HashSet<String> {
    let path = home.join("receipts").join("originals.jsonl");
    let Ok(file) = std::fs::File::open(path) else {
        return std::collections::HashSet::new();
    };
    let mut found = std::collections::HashSet::new();
    for line in std::io::BufReader::new(file).lines() {
        let Ok(line) = line else { continue };
        let Ok(value) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if let Some(sha) = value.get("sha256").and_then(Value::as_str) {
            found.insert(sha.trim().to_ascii_lowercase());
        }
    }
    found
}

struct BodyReader<'a> {
    prefix: &'a [u8],
    at: usize,
    rest: &'a mut TcpStream,
    left: u64,
}

impl Read for BodyReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.at < self.prefix.len() {
            let n = (self.prefix.len() - self.at).min(buf.len());
            buf[..n].copy_from_slice(&self.prefix[self.at..self.at + n]);
            self.at += n;
            return Ok(n);
        }
        if self.left == 0 {
            return Ok(0);
        }
        let max = buf
            .len()
            .min(usize::try_from(self.left).unwrap_or(buf.len()));
        let n = self.rest.read(&mut buf[..max])?;
        self.left = self.left.saturating_sub(n as u64);
        Ok(n)
    }
}

fn dispatch_devices(
    peer: SocketAddr,
    route: &str,
    method: &str,
    headers: &[(String, String)],
    body: &[u8],
    state: &State,
) -> Out {
    let admin = is_loopback(peer) && require_admin(headers, state).is_ok();
    let device = require_device(headers, state).ok();
    if !admin && device.is_none() {
        return unauthorized();
    }
    // Only this computer's own admin calls may use the "this" alias for the
    // Mac. A paired device is always itself.
    let caller = if admin { None } else { device };
    match (route, method) {
        ("/v1/devices", "GET") => devices_get(state),
        ("/v1/devices/roles", "POST") => devices_roles_post(body, state, caller.as_ref()),
        ("/v1/devices/remove", "POST") => devices_remove(body, state),
        ("/v1/devices", _) => fail(405, "devices use GET"),
        ("/v1/devices/remove", _) => fail(405, "removing a device uses POST"),
        _ => fail(405, "device roles use POST"),
    }
}

fn device_json(device: &Device, library: &str) -> Value {
    json!({
        "device_id": device.id,
        "name": device.name,
        "device_name": device.name,
        "device_type": device.device_type,
        "created": device.created,
        "roles": device.roles.to_json(),
        "archive_directory": device.archive_directory,
        "source_directory": device.source_directory,
        "viewer_library": library,
        "client_id": device.client_id,
        "last_seen": device.last_seen,
    })
}

const ROLE_VERSIONS_FILE: &str = "device-role-versions.json";

fn load_role_versions(home: &Path) -> serde_json::Map<String, Value> {
    let Ok(text) = fs::read_to_string(home.join(ROLE_VERSIONS_FILE)) else {
        return serde_json::Map::new();
    };
    serde_json::from_str::<Value>(&text)
        .ok()
        .and_then(|value| value.as_object().cloned())
        .unwrap_or_default()
}

fn role_version(home: &Path, id: &str) -> u64 {
    load_role_versions(home)
        .get(id)
        .and_then(Value::as_u64)
        .unwrap_or(0)
}

fn bump_role_version(home: &Path, id: &str) -> Result<u64, String> {
    let mut versions = load_role_versions(home);
    let next = versions.get(id).and_then(Value::as_u64).unwrap_or(0) + 1;
    versions.insert(id.to_string(), json!(next));
    let bytes =
        serde_json::to_vec_pretty(&Value::Object(versions)).map_err(|err| err.to_string())?;
    write_private(&home.join(ROLE_VERSIONS_FILE), &bytes)?;
    Ok(next)
}

fn devices_get(state: &State) -> Out {
    let host = crate::roles::load_profile(&state.home);
    let host_id = crate::roles::local_device_id(&state.home);
    let host_known = crate::roles::local_file(&state.home).is_file();
    let library = crate::browser::simplified_path(&state.library.display().to_string());
    let records = lock(&state.records);
    let devices: Vec<Value> = records
        .devices
        .iter()
        .map(|device| {
            let mut row = device_json(device, &library);
            row["roles_version"] = json!(role_version(&state.home, &device.id));
            row
        })
        .collect();
    json_out(
        200,
        json!({
            "device": {
                "device_id": host_id,
                "name": host.device_name,
                "device_name": host.device_name,
                "device_type": host.device_type,
                "roles": host.roles.to_json(),
                "roles_known": host_known,
                "roles_version": role_version(&state.home, &host_id),
                "archive_directory": host.archive_directory,
                "source_directory": host.source_directory,
                "viewer_library": library,
            },
            "devices": devices,
        }),
    )
}

/// Roles change only by an explicit edit addressed to one device's real id.
/// "this", an empty id, or a missing id is refused rather than guessed, and a
/// paired device may edit any device by its real id, including the host.
fn devices_roles_post(body: &[u8], state: &State, _caller: Option<&Device>) -> Out {
    let value: Value = match serde_json::from_slice(body) {
        Ok(value) => value,
        Err(_) => return fail(400, "device roles need JSON"),
    };
    if value.get("roles").is_none()
        && value.get("device_name").is_none()
        && value.get("archive_directory").is_none()
        && value.get("source_directory").is_none()
    {
        return fail(400, "roles are required");
    }
    let id = value
        .get("device_id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if id.is_empty() || id == "this" {
        return fail(400, "a device's real id is required");
    }
    if id == crate::roles::local_device_id(&state.home) {
        let probe = crate::roles::apply_profile(&crate::roles::load_profile(&state.home), &value);
        if value.get("archive_directory").is_some() {
            if let Some(folder) = probe.archive_directory.as_deref() {
                let path = Path::new(folder);
                if path.is_absolute() {
                    if let Err(reason) =
                        crate::archive_cli::check_archive_separate(&state.library, path)
                    {
                        return fail(400, &reason);
                    }
                }
            }
        }
    }
    let base = value.get("base_version").and_then(Value::as_u64);
    // Every roles writer takes this lock first, including the local archive
    // command, so a change made from the command line and one made in an app
    // cannot overwrite each other.
    let held = match crate::roles::lock_updates(&state.home) {
        Ok(held) => held,
        Err(err) => return fail(500, &err),
    };
    let local_id = crate::roles::local_device_id(&state.home);
    if id == local_id {
        let current_version = role_version(&state.home, &id);
        if let Some(base) = base {
            if base != current_version {
                drop(held);
                return conflict_out(devices_get(state));
            }
        }
        if let Err(err) = save_host_change(&state.home, &id, &value, false) {
            return fail(500, &err);
        }
        drop(held);
        return devices_get(state);
    }
    let mut records = lock(&state.records);
    let Some(index) = records.devices.iter().position(|device| device.id == id) else {
        return fail(404, "that device is not known");
    };
    let current_version = role_version(&state.home, &id);
    if let Some(base) = base {
        if base != current_version {
            drop(records);
            return conflict_out(devices_get(state));
        }
    }
    let previous = records.devices[index].clone();
    let current = crate::roles::DeviceProfile {
        roles: previous.roles,
        device_name: previous.name.clone(),
        device_type: previous.device_type.clone(),
        archive_directory: previous.archive_directory.clone(),
        source_directory: previous.source_directory.clone(),
    };
    let profile = crate::roles::apply_profile(&current, &value);
    records.devices[index].roles = profile.roles;
    records.devices[index].name = profile.device_name;
    records.devices[index].device_type = profile.device_type;
    records.devices[index].archive_directory = profile.archive_directory;
    records.devices[index].source_directory = profile.source_directory;
    if let Err(err) = save_devices(&state.home.join(DEVICES_FILE), &records.devices) {
        records.devices[index] = previous;
        return fail(500, &err);
    }
    if let Err(err) = bump_role_version(&state.home, &id) {
        return fail(500, &err);
    }
    drop(records);
    drop(held);
    devices_get(state)
}

/// Save one change to this server's roles and advance its version. The caller
/// holds `crate::roles::lock_updates`.
fn save_host_change(home: &Path, id: &str, value: &Value, strict: bool) -> Result<(), String> {
    let host = if strict {
        crate::roles::read_profile_strict(home)?
    } else {
        crate::roles::load_profile(home)
    };
    let profile = crate::roles::apply_profile(&host, value);
    crate::roles::save_profile(home, &profile)?;
    bump_role_version(home, id)?;
    Ok(())
}

/// Apply a roles change to this server's own data folder, as the local
/// `archive` command does. A running server reads the same record on its next
/// request.
pub(crate) fn update_local_host(
    home: &Path,
    value: &Value,
) -> Result<crate::roles::DeviceProfile, String> {
    let _held = crate::roles::lock_updates(home)?;
    let id = crate::roles::local_device_id(home);
    save_host_change(home, &id, value, true)?;
    crate::roles::read_profile_strict(home)
}

fn conflict_out(mut out: Out) -> Out {
    out.status = 409;
    out
}

fn devices_remove(body: &[u8], state: &State) -> Out {
    let value: Value = match serde_json::from_slice(body) {
        Ok(value) => value,
        Err(_) => return fail(400, "removing a device needs JSON"),
    };
    let id = value.get("device_id").and_then(Value::as_str).unwrap_or("");
    let local_id = crate::roles::local_device_id(&state.home);
    if id.is_empty() || id == "this" || id == local_id {
        return fail(400, "a paired device id is required");
    }
    let mut records = lock(&state.records);
    let Some(index) = records.devices.iter().position(|device| device.id == id) else {
        return fail(404, "that device is not paired");
    };
    let removed = records.devices.remove(index);
    if let Err(err) = save_devices(&state.home.join(DEVICES_FILE), &records.devices) {
        records.devices.insert(index, removed);
        return fail(500, &err);
    }
    drop(records);
    devices_get(state)
}

fn client_id_of(value: &Value) -> Option<String> {
    let raw = value.get("client_id").and_then(Value::as_str)?;
    let cleaned = crate::roles::clean_label(raw);
    if cleaned.is_empty() || cleaned == "this" {
        None
    } else {
        Some(cleaned)
    }
}

fn thumb_status(err: &str) -> u16 {
    let lower = err.to_ascii_lowercase();
    if lower.contains("symlink") {
        403
    } else if lower.contains("not a file") || lower.contains("no such") {
        404
    } else if lower.contains("only jpeg") || lower.contains("not a jpeg") {
        415
    } else {
        400
    }
}

fn media_type(relative: &str) -> &'static str {
    let ext = relative
        .rsplit('.')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "gif" => "image/gif",
        "tif" | "tiff" => "image/tiff",
        "heic" => "image/heic",
        "heif" => "image/heif",
        "webp" => "image/webp",
        "mov" => "video/quicktime",
        "mp4" | "m4v" => "video/mp4",
        // `.dng` and the other raw extensions use this fallback.
        _ => "application/octet-stream",
    }
}

struct CatalogView {
    count: u64,
    updated: Option<String>,
    seen: u64,
    complete: bool,
}

fn summarize_catalog(path: &Path) -> CatalogView {
    if !path.is_file() {
        return CatalogView {
            count: 0,
            updated: None,
            seen: 0,
            complete: false,
        };
    }
    let updated = file_mtime(path).map(rfc3339);
    let Ok(file) = File::open(path) else {
        return CatalogView {
            count: 0,
            updated,
            seen: 0,
            complete: false,
        };
    };
    let mut count = 0u64;
    let mut seen = None;
    let mut complete = true;
    for (index, line) in BufReader::new(file).lines().enumerate() {
        let Ok(line) = line else {
            break;
        };
        if line.is_empty() {
            continue;
        }
        if index == 0 && line.contains("\"v\"") && !line.contains("\"path\"") {
            if let Ok(header) = serde_json::from_str::<Value>(&line) {
                if header.get("complete") == Some(&Value::Bool(false)) {
                    complete = false;
                }
                if let Some(value) = header.get("seen").and_then(Value::as_u64) {
                    seen = Some(value);
                } else if let Some(value) = header.get("count").and_then(Value::as_u64) {
                    seen = Some(value);
                }
            }
            continue;
        }
        if line.contains("\"path\"") {
            count += 1;
        }
    }
    CatalogView {
        count,
        updated,
        seen: seen.unwrap_or(count),
        complete,
    }
}

fn catalog_path(home: &Path, library: &Path) -> PathBuf {
    home.join("catalog")
        .join(crate::library_scan::library_key(library))
        .join("photos.jsonl")
}

fn current_pairing_urls(state: &State) -> Vec<String> {
    let urls = advertised_urls(state);
    let path = state.home.join(STATUS_FILE);
    if let Some(mut value) = fs::read_to_string(&path)
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
    {
        let ours = value["pid"].as_u64() == Some(u64::from(std::process::id()));
        if ours && value.get("urls") != Some(&json!(urls)) {
            value["urls"] = json!(urls);
            if let Ok(bytes) = serde_json::to_vec_pretty(&value) {
                let _ = write_private(&path, &bytes);
            }
        }
    }
    urls
}

fn prune_codes(codes: &mut Vec<PairCode>, now: u64, max_kept: usize) {
    codes.retain(|code| code.expires > now);
    while codes.len() > max_kept {
        if let Some(index) = codes.iter().position(|code| code.used) {
            codes.remove(index);
        } else {
            codes.remove(0);
        }
    }
}

fn device_name(value: &Value) -> String {
    let raw = value
        .get("device_name")
        .and_then(Value::as_str)
        .unwrap_or("iPhone");
    let cleaned: String = raw.chars().filter(|ch| !ch.is_control()).take(80).collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        "iPhone".to_string()
    } else {
        trimmed.to_string()
    }
}

fn library_name(library: &Path) -> String {
    let name: String = library
        .file_name()
        .map(|text| {
            text.to_string_lossy()
                .chars()
                .filter(|ch| !ch.is_control())
                .take(120)
                .collect()
        })
        .unwrap_or_default();
    if name.is_empty() {
        "Library".to_string()
    } else {
        name
    }
}

fn load_codes(path: &Path) -> Result<Vec<PairCode>, String> {
    if !path.is_file() {
        return Ok(Vec::new());
    }
    let text = fs::read_to_string(path).map_err(|err| err.to_string())?;
    let value: Value = serde_json::from_str(&text).map_err(|err| err.to_string())?;
    let Some(rows) = value.get("codes").and_then(Value::as_array) else {
        return Ok(Vec::new());
    };
    let mut codes = Vec::new();
    for row in rows {
        let Some(hash) = row.get("hash").and_then(Value::as_str) else {
            continue;
        };
        codes.push(PairCode {
            hash: hash.to_string(),
            expires: row.get("expires").and_then(Value::as_u64).unwrap_or(0),
            used: row.get("used").and_then(Value::as_bool).unwrap_or(false),
        });
    }
    Ok(codes)
}

fn load_devices(path: &Path) -> Result<Vec<Device>, String> {
    if !path.is_file() {
        return Ok(Vec::new());
    }
    let text = fs::read_to_string(path).map_err(|err| err.to_string())?;
    let value: Value = serde_json::from_str(&text).map_err(|err| err.to_string())?;
    let Some(rows) = value.get("devices").and_then(Value::as_array) else {
        return Ok(Vec::new());
    };
    let mut devices = Vec::new();
    for row in rows {
        let Some(id) = row.get("device_id").and_then(Value::as_str) else {
            continue;
        };
        let Some(token_hash) = row.get("token_hash").and_then(Value::as_str) else {
            continue;
        };
        let profile = crate::roles::paired_profile(row);
        devices.push(Device {
            id: id.to_string(),
            name: profile.device_name,
            created: row
                .get("created")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            token_hash: token_hash.to_string(),
            roles: profile.roles,
            device_type: profile.device_type,
            archive_directory: profile.archive_directory,
            source_directory: profile.source_directory,
            client_id: row
                .get("client_id")
                .and_then(Value::as_str)
                .map(crate::roles::clean_label)
                .filter(|text| !text.is_empty()),
            last_seen: row
                .get("last_seen")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
        });
    }
    let listed: Vec<crate::roles::ListedDevice> = devices
        .iter()
        .map(|device| crate::roles::ListedDevice {
            device_id: device.id.clone(),
            client_id: device.client_id.clone(),
            device_type: device.device_type.clone(),
            device_name: device.name.clone(),
            last_seen: device.last_seen.clone(),
            created: device.created.clone(),
        })
        .collect();
    let (collapsed, changed) = crate::roles::collapse_legacy(listed);
    if !changed {
        return Ok(devices);
    }
    let mut by_id: std::collections::HashMap<String, Device> = devices
        .into_iter()
        .map(|device| (device.id.clone(), device))
        .collect();
    let mut kept = Vec::new();
    for item in collapsed {
        if let Some(device) = by_id.remove(&item.device_id) {
            kept.push(device);
        }
    }
    let _ = save_devices(path, &kept);
    Ok(kept)
}

fn save_codes(path: &Path, codes: &[PairCode]) -> Result<(), String> {
    let rows: Vec<Value> = codes
        .iter()
        .map(|code| {
            json!({
                "hash": code.hash,
                "expires": code.expires,
                "used": code.used,
            })
        })
        .collect();
    let bytes =
        serde_json::to_vec_pretty(&json!({"codes": rows})).map_err(|err| err.to_string())?;
    write_private(path, &bytes)
}

fn save_devices(path: &Path, devices: &[Device]) -> Result<(), String> {
    let rows: Vec<Value> = devices
        .iter()
        .map(|device| {
            json!({
                "device_id": device.id,
                "name": device.name,
                "device_name": device.name,
                "device_type": device.device_type,
                "created": device.created,
                "token_hash": device.token_hash,
                "roles": device.roles.to_json(),
                "archive_directory": device.archive_directory,
                "source_directory": device.source_directory,
                "client_id": device.client_id,
                "last_seen": device.last_seen,
            })
        })
        .collect();
    let bytes =
        serde_json::to_vec_pretty(&json!({"devices": rows})).map_err(|err| err.to_string())?;
    write_private(path, &bytes)
}

fn write_status(
    home: &Path,
    port: u16,
    urls: &[String],
    admin_token: &str,
    library_name: &str,
    bind: &str,
    device_id: &str,
) -> Result<(), String> {
    let body = json!({
        "status": "running",
        "pid": std::process::id(),
        "port": port,
        "bind": bind,
        "urls": urls,
        "library_name": library_name,
        "device_id": device_id,
        "admin_token": admin_token,
        "started_at": rfc3339(now_secs()),
    });
    let bytes = serde_json::to_vec_pretty(&body).map_err(|err| err.to_string())?;
    write_private(&home.join(STATUS_FILE), &bytes)
}

fn write_private(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let name = path
        .file_name()
        .map(|text| text.to_string_lossy().into_owned())
        .unwrap_or_else(|| "albumen.tmp".to_string());
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = path.with_file_name(format!(".{name}.{}.{seq}.tmp", std::process::id()));
    dest::write_private(&tmp, bytes).map_err(|err| err.to_string())?;
    if let Err(err) = dest::rename(&tmp, path) {
        dest::remove_file_best_effort(&tmp);
        return Err(err.to_string());
    }
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            dest::sync_dir(parent).map_err(|err| err.to_string())?;
        }
    }
    Ok(())
}

fn advertised_urls(state: &State) -> Vec<String> {
    let port = state.port.load(Ordering::Relaxed);
    if port == 0 {
        return Vec::new();
    }
    if state.loopback {
        vec![format!("http://127.0.0.1:{port}")]
    } else {
        lan_urls(port, &state.advertise)
    }
}

fn bind_listener(port: Option<u16>, loopback: bool) -> Result<TcpListener, String> {
    if !loopback {
        if let Some(listener) = bind_dual_stack_with_retry(port) {
            return Ok(listener);
        }
    }
    let ip = if loopback {
        Ipv4Addr::LOCALHOST
    } else {
        Ipv4Addr::UNSPECIFIED
    };
    if let Some(port) = port {
        let addr = SocketAddr::from((ip, port));
        // The previous listener can still own the port for a moment after it
        // closes. Wait briefly before choosing a new port, so a paired iPhone
        // keeps the address it already stored.
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        loop {
            match TcpListener::bind(addr) {
                Ok(listener) => return Ok(listener),
                Err(err) if addr_in_use(&err) && std::time::Instant::now() < deadline => {
                    thread::sleep(Duration::from_millis(50));
                }
                Err(_) => break,
            }
        }
    }
    TcpListener::bind(SocketAddr::from((ip, 0))).map_err(|err| err.to_string())
}

#[cfg(unix)]
fn bind_dual_stack_with_retry(port: Option<u16>) -> Option<TcpListener> {
    if let Some(port) = port {
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        loop {
            match bind_dual_stack(port) {
                Ok(listener) => return Some(listener),
                Err(err) if addr_in_use(&err) && std::time::Instant::now() < deadline => {
                    thread::sleep(Duration::from_millis(50));
                }
                Err(_) => break,
            }
        }
    }
    bind_dual_stack(0).ok()
}

#[cfg(unix)]
fn bind_dual_stack(port: u16) -> io::Result<TcpListener> {
    use std::os::unix::io::FromRawFd;
    // On macOS, binding [::]:port with SO_REUSEADDR can succeed alongside an
    // active IPv4 0.0.0.0:port listener. Probe IPv4 availability first so a
    // busy saved port reliably falls back to a fresh port.
    if port != 0 {
        let probe = TcpListener::bind(SocketAddr::from((Ipv4Addr::UNSPECIFIED, port)))?;
        drop(probe);
    }
    // SAFETY: socket/setsockopt/bind/listen are called with valid structs and
    // lengths, and fd is closed on any error before returning.
    unsafe {
        let fd = libc::socket(libc::AF_INET6, libc::SOCK_STREAM, 0);
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let reuse: libc::c_int = 1;
        let _ = libc::setsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_REUSEADDR,
            (&reuse as *const libc::c_int).cast(),
            std::mem::size_of::<libc::c_int>() as libc::socklen_t,
        );
        let v6only: libc::c_int = 0;
        if libc::setsockopt(
            fd,
            libc::IPPROTO_IPV6,
            libc::IPV6_V6ONLY,
            (&v6only as *const libc::c_int).cast(),
            std::mem::size_of::<libc::c_int>() as libc::socklen_t,
        ) != 0
        {
            let err = io::Error::last_os_error();
            libc::close(fd);
            return Err(err);
        }
        let mut addr: libc::sockaddr_in6 = std::mem::zeroed();
        addr.sin6_family = libc::AF_INET6 as libc::sa_family_t;
        addr.sin6_port = port.to_be();
        if libc::bind(
            fd,
            (&addr as *const libc::sockaddr_in6).cast(),
            std::mem::size_of::<libc::sockaddr_in6>() as libc::socklen_t,
        ) != 0
        {
            let err = io::Error::last_os_error();
            libc::close(fd);
            return Err(err);
        }
        if libc::listen(fd, 128) != 0 {
            let err = io::Error::last_os_error();
            libc::close(fd);
            return Err(err);
        }
        Ok(TcpListener::from_raw_fd(fd))
    }
}

#[cfg(not(unix))]
fn bind_dual_stack_with_retry(_port: Option<u16>) -> Option<TcpListener> {
    None
}

fn addr_in_use(err: &std::io::Error) -> bool {
    err.kind() == std::io::ErrorKind::AddrInUse
        || matches!(err.raw_os_error(), Some(48 | 98 | 10048))
}

fn saved_port(home: &Path) -> Option<u16> {
    let text = fs::read_to_string(home.join(PORT_FILE)).ok()?;
    let port = text.trim().parse().ok()?;
    if port == 0 {
        None
    } else {
        Some(port)
    }
}

fn lan_urls(port: u16, advertise: &Advertise) -> Vec<String> {
    match advertise {
        Advertise::Only(ips) => {
            let mut urls: Vec<String> = ips
                .iter()
                .filter(|ip| usable_lan(ip))
                .map(|ip| format!("http://{ip}:{port}"))
                .collect();
            urls.sort();
            urls.dedup();
            urls
        }
        Advertise::Interfaces => {
            let (v4, v6) = interface_ips();
            let hosts = discoverable_hostnames();
            format_reachable_urls(port, &v4, &v6, &hosts)
        }
    }
}

fn format_reachable_urls(
    port: u16,
    v4: &[Ipv4Addr],
    v6: &[Ipv6Addr],
    hostnames: &[String],
) -> Vec<String> {
    let mut lan_v4: Vec<Ipv4Addr> = Vec::new();
    let mut cgnat_v4: Vec<Ipv4Addr> = Vec::new();
    let mut other_v4: Vec<Ipv4Addr> = Vec::new();
    for ip in v4.iter().copied().filter(usable_lan) {
        if ip.is_private() {
            lan_v4.push(ip);
        } else if is_cgnat_v4(&ip) {
            cgnat_v4.push(ip);
        } else {
            other_v4.push(ip);
        }
    }
    lan_v4.sort();
    lan_v4.dedup();
    cgnat_v4.sort();
    cgnat_v4.dedup();
    other_v4.sort();
    other_v4.dedup();

    let mut usable_v6: Vec<Ipv6Addr> = v6.iter().copied().filter(usable_ipv6).collect();
    usable_v6.sort();
    usable_v6.dedup();

    let mut usable_hosts: Vec<String> = hostnames
        .iter()
        .map(|h| h.trim().trim_end_matches('.').to_ascii_lowercase())
        .filter(|h| is_usable_hostname(h))
        .collect();
    usable_hosts.sort();
    usable_hosts.dedup();

    let mut urls = Vec::new();
    for ip in lan_v4.into_iter().chain(cgnat_v4).chain(other_v4) {
        urls.push(format!("http://{ip}:{port}"));
    }
    for ip in usable_v6 {
        urls.push(format!("http://[{ip}]:{port}"));
    }
    for host in usable_hosts {
        urls.push(format!("http://{host}:{port}"));
    }
    urls
}

fn usable_lan(ip: &Ipv4Addr) -> bool {
    !ip.is_loopback()
        && !ip.is_unspecified()
        && !ip.is_link_local()
        && !ip.is_multicast()
        && !ip.is_broadcast()
}

/// RFC 6598 shared address space (100.64.0.0/10), commonly used by mesh VPNs such as Tailscale.
fn is_cgnat_v4(ip: &Ipv4Addr) -> bool {
    let octets = ip.octets();
    octets[0] == 100 && (octets[1] & 0b1100_0000) == 64
}

fn usable_ipv6(ip: &Ipv6Addr) -> bool {
    let seg = ip.segments();
    let is_link_local = (seg[0] & 0xffc0) == 0xfe80;
    let is_ipv4_mapped = ip.to_ipv4_mapped().is_some();
    !ip.is_loopback()
        && !ip.is_unspecified()
        && !ip.is_multicast()
        && !is_link_local
        && !is_ipv4_mapped
}

fn is_usable_hostname(host: &str) -> bool {
    if host.is_empty() || host.len() > 253 || !host.contains('.') {
        return false;
    }
    if host.ends_with(".local") || host.ends_with(".localdomain") {
        return false;
    }
    host.split('.').all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    })
}

#[cfg(any(unix, test))]
fn combine_host_with_resolv_conf(short_host: &str, resolv_conf: &str) -> Vec<String> {
    let short = short_host
        .trim()
        .trim_end_matches('.')
        .split('.')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    if short.is_empty()
        || !short
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        return Vec::new();
    }
    let mut out = Vec::new();
    for line in resolv_conf.lines() {
        let trimmed = line.split('#').next().unwrap_or("").trim();
        let mut parts = trimmed.split_whitespace();
        let Some(keyword) = parts.next() else {
            continue;
        };
        if keyword != "search" && keyword != "domain" {
            continue;
        }
        for domain in parts {
            let clean = domain.trim().trim_end_matches('.').to_ascii_lowercase();
            let candidate = format!("{short}.{clean}");
            if is_usable_hostname(&candidate) {
                out.push(candidate);
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

#[cfg(unix)]
fn discoverable_hostnames() -> Vec<String> {
    let mut buf = [0u8; 256];
    // SAFETY: gethostname writes into buf up to buf.len() bytes.
    let rc = unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) };
    if rc != 0 {
        return Vec::new();
    }
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    let host = String::from_utf8_lossy(&buf[..end]).into_owned();
    let resolv = fs::read_to_string("/etc/resolv.conf").unwrap_or_default();
    combine_host_with_resolv_conf(&host, &resolv)
}

#[cfg(not(unix))]
fn discoverable_hostnames() -> Vec<String> {
    Vec::new()
}

#[cfg(unix)]
fn interface_ips() -> (Vec<Ipv4Addr>, Vec<Ipv6Addr>) {
    // SAFETY: getifaddrs returns a list this function frees on every path.
    // Each node is read only while the list is alive, and ifa_addr is checked
    // before it is dereferenced.
    unsafe {
        let mut head: *mut libc::ifaddrs = std::ptr::null_mut();
        if libc::getifaddrs(&mut head) != 0 {
            return (Vec::new(), Vec::new());
        }
        let _free = IfaddrList(head);
        let mut v4 = Vec::new();
        let mut v6 = Vec::new();
        let mut cursor = head;
        while !cursor.is_null() {
            let node = &*cursor;
            let is_up = (node.ifa_flags & (libc::IFF_UP as u32)) != 0;
            if is_up && !node.ifa_addr.is_null() {
                let family = i32::from((*node.ifa_addr).sa_family);
                if family == libc::AF_INET {
                    let addr = &*(node.ifa_addr.cast::<libc::sockaddr_in>());
                    let raw = addr.sin_addr.s_addr.to_ne_bytes();
                    v4.push(Ipv4Addr::new(raw[0], raw[1], raw[2], raw[3]));
                } else if family == libc::AF_INET6 {
                    let addr = &*(node.ifa_addr.cast::<libc::sockaddr_in6>());
                    v6.push(Ipv6Addr::from(addr.sin6_addr.s6_addr));
                }
            }
            cursor = node.ifa_next;
        }
        (v4, v6)
    }
}

#[cfg(unix)]
struct IfaddrList(*mut libc::ifaddrs);

#[cfg(unix)]
impl Drop for IfaddrList {
    fn drop(&mut self) {
        // SAFETY: the pointer came from getifaddrs in the same call.
        unsafe { libc::freeifaddrs(self.0) }
    }
}

#[cfg(not(unix))]
fn interface_ips() -> (Vec<Ipv4Addr>, Vec<Ipv6Addr>) {
    (Vec::new(), Vec::new())
}

fn is_loopback(peer: SocketAddr) -> bool {
    match peer.ip() {
        IpAddr::V4(ip) => ip.is_loopback(),
        IpAddr::V6(ip) => {
            ip.is_loopback()
                || ip
                    .to_ipv4_mapped()
                    .is_some_and(|mapped| mapped.is_loopback())
        }
    }
}

fn ensure_outside(library: &Path, home: &Path) -> Result<(), String> {
    let lib = crate::library_scan::library_identity(library);
    let data = crate::library_scan::library_identity(home);
    if path_is_inside(&lib, &data) {
        return Err(
            "Albumen keeps pairing and thumbnails in its data folder, outside the photo folder"
                .to_string(),
        );
    }
    Ok(())
}

fn path_is_inside(parent: &str, child: &str) -> bool {
    if child == parent {
        return true;
    }
    for sep in ['/', '\\'] {
        let prefix = if parent.ends_with(sep) {
            parent.to_string()
        } else {
            format!("{parent}{sep}")
        };
        if child.starts_with(&prefix) {
            return true;
        }
    }
    false
}

fn wait_stdin() {
    let stdin = io::stdin();
    let mut lock = stdin.lock();
    let mut buf = [0u8; 256];
    loop {
        match lock.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
    }
}

struct Out {
    status: u16,
    content_type: &'static str,
    extra: Vec<(String, String)>,
    omit_body: bool,
    body: OutBody,
}

enum OutBody {
    Bytes(Vec<u8>),
    File(PathBuf),
    Slice {
        path: PathBuf,
        start: u64,
        length: u64,
    },
}

fn plain(status: u16, content_type: &'static str, bytes: Vec<u8>) -> Out {
    Out {
        status,
        content_type,
        extra: Vec::new(),
        omit_body: false,
        body: OutBody::Bytes(bytes),
    }
}

fn json_out(status: u16, value: Value) -> Out {
    let bytes = serde_json::to_vec(&value).unwrap_or_else(|_| b"{}".to_vec());
    plain(status, "application/json", bytes)
}

fn fail(status: u16, error: &str) -> Out {
    json_out(status, json!({"error": error}))
}

fn unauthorized() -> Out {
    fail(401, "unauthorized")
}

fn write_out(stream: &mut TcpStream, out: &Out) -> io::Result<()> {
    match &out.body {
        OutBody::Bytes(bytes) => write_bytes(stream, out, bytes),
        OutBody::File(path) => {
            let mut file = match File::open(path) {
                Ok(file) => file,
                Err(_) => return write_json_error(stream, 404, "not found"),
            };
            let len = file.metadata()?.len();
            write_head(stream, out.status, out.content_type, len, &out.extra)?;
            if !out.omit_body {
                io::copy(&mut file, stream)?;
            }
            Ok(())
        }
        OutBody::Slice {
            path,
            start,
            length,
        } => {
            let mut file = match File::open(path) {
                Ok(file) => file,
                Err(_) => return write_json_error(stream, 404, "not found"),
            };
            let available = file.metadata()?.len();
            if start.saturating_add(*length) > available {
                return write_json_error(stream, 416, "range not satisfiable");
            }
            write_head(stream, out.status, out.content_type, *length, &out.extra)?;
            if !out.omit_body && *length > 0 {
                file.seek(SeekFrom::Start(*start))?;
                let mut limited = file.take(*length);
                io::copy(&mut limited, stream)?;
            }
            Ok(())
        }
    }
}

fn write_json_error(stream: &mut TcpStream, status: u16, message: &str) -> io::Result<()> {
    let out = fail(status, message);
    let bytes = match &out.body {
        OutBody::Bytes(bytes) => bytes.clone(),
        _ => Vec::new(),
    };
    write_bytes(stream, &out, &bytes)
}

fn write_bytes(stream: &mut TcpStream, out: &Out, bytes: &[u8]) -> io::Result<()> {
    write_head(
        stream,
        out.status,
        out.content_type,
        bytes.len() as u64,
        &out.extra,
    )?;
    if out.omit_body {
        Ok(())
    } else {
        stream.write_all(bytes)
    }
}

fn write_head(
    stream: &mut TcpStream,
    status: u16,
    content_type: &str,
    len: u64,
    extra: &[(String, String)],
) -> io::Result<()> {
    let mut head = format!(
        "HTTP/1.1 {status} {}\r\nContent-Type: {content_type}\r\nContent-Length: {len}\r\n",
        reason(status)
    );
    for (name, value) in extra {
        if value.bytes().any(|byte| byte == b'\r' || byte == b'\n') {
            continue;
        }
        head.push_str(name);
        head.push_str(": ");
        head.push_str(value);
        head.push_str("\r\n");
    }
    head.push_str("Connection: close\r\nCache-Control: private\r\n\r\n");
    stream.write_all(head.as_bytes())
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        204 => "No Content",
        206 => "Partial Content",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        413 => "Payload Too Large",
        415 => "Unsupported Media Type",
        416 => "Range Not Satisfiable",
        500 => "Internal Server Error",
        503 => "Service Unavailable",
        _ => "Error",
    }
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|window| window == b"\r\n\r\n")
}

fn header_value<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.as_str())
}

fn const_eq(left: &str, right: &str) -> bool {
    let a = left.as_bytes();
    let b = right.as_bytes();
    if a.len() > TOKEN_LIMIT || b.len() > TOKEN_LIMIT {
        return false;
    }
    let mut diff = a.len() ^ b.len();
    let n = a.len().max(b.len());
    for index in 0..n {
        let left_byte = a.get(index).copied().unwrap_or(0);
        let right_byte = b.get(index).copied().unwrap_or(0);
        diff |= usize::from(left_byte ^ right_byte);
    }
    diff == 0
}

fn cookie_token(headers: &[(String, String)]) -> Option<String> {
    let raw = header_value(headers, "cookie")?;
    for part in raw.split(';') {
        let part = part.trim();
        let Some(value) = part.strip_prefix("albumen_session=") else {
            continue;
        };
        if value.is_empty() || value.len() > TOKEN_LIMIT {
            return None;
        }
        return Some(value.to_string());
    }
    None
}

fn session_viewer() -> Device {
    Device {
        id: "local-browser".to_string(),
        name: "This computer".to_string(),
        created: String::new(),
        token_hash: String::new(),
        roles: crate::roles::DeviceRoles {
            archive: false,
            source: false,
            viewer: true,
        },
        device_type: "desktop".to_string(),
        archive_directory: None,
        source_directory: None,
        client_id: None,
        last_seen: String::new(),
    }
}

fn bearer_token(headers: &[(String, String)]) -> Option<String> {
    let value = header_value(headers, "authorization")?;
    let mut parts = value.split_whitespace();
    let scheme = parts.next()?;
    let token = parts.next()?;
    if parts.next().is_some() || !scheme.eq_ignore_ascii_case("bearer") {
        return None;
    }
    if token.is_empty() || token.len() > TOKEN_LIMIT {
        return None;
    }
    Some(token.to_string())
}

fn split_target(target: &str) -> (&str, &str) {
    let path = if let Some(rest) = target.strip_prefix("http://") {
        rest.find('/').map(|index| &rest[index..]).unwrap_or("/")
    } else if let Some(rest) = target.strip_prefix("https://") {
        rest.find('/').map(|index| &rest[index..]).unwrap_or("/")
    } else {
        target
    };
    match path.split_once('?') {
        Some((path, query)) => (path, query),
        None => (path, ""),
    }
}

fn parse_query(query: &str) -> Result<Vec<(String, String)>, ()> {
    if query.is_empty() {
        return Ok(Vec::new());
    }
    let mut pairs = Vec::new();
    for part in query.split('&') {
        if part.is_empty() {
            continue;
        }
        let (key, value) = part.split_once('=').unwrap_or((part, ""));
        pairs.push((percent_decode(key)?, percent_decode(value)?));
    }
    Ok(pairs)
}

fn percent_decode(input: &str) -> Result<String, ()> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            if index + 2 >= bytes.len() {
                return Err(());
            }
            let high = hex_val(bytes[index + 1]).ok_or(())?;
            let low = hex_val(bytes[index + 2]).ok_or(())?;
            let byte = (high << 4) | low;
            if byte == 0 {
                return Err(());
            }
            out.push(byte);
            index += 3;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(out).map_err(|_| ())
}

fn percent_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for &byte in text.as_bytes() {
        if is_unreserved(byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn is_unreserved(byte: u8) -> bool {
    matches!(byte, b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~')
}

fn hex_val(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn sha256_hex(text: &str) -> String {
    hex(&Sha256::digest(text.as_bytes()))
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

fn base64url(bytes: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

fn random_bytes(n: usize) -> Result<Vec<u8>, String> {
    let mut buf = vec![0u8; n];
    getrandom::getrandom(&mut buf).map_err(|err| err.to_string())?;
    Ok(buf)
}

fn uuid_fallback() -> Vec<u8> {
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let mut bytes = vec![0u8; 16];
    bytes[..8].copy_from_slice(&seq.to_le_bytes());
    bytes
}

pub(crate) fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

fn file_mtime(path: &Path) -> Option<u64> {
    let modified = fs::metadata(path).ok()?.modified().ok()?;
    modified
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|d| d.as_secs())
}

pub(crate) fn rfc3339(secs: u64) -> String {
    let days = secs / 86_400;
    let tod = secs % 86_400;
    let hour = tod / 3_600;
    let minute = (tod % 3_600) / 60;
    let second = tod % 60;
    let (year, month, day) = civil_from_days(days as i64);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

/// Howard Hinnant's civil_from_days, days since 1970-01-01.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let year_of_era = yoe as i64;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

fn lock(records: &Mutex<Records>) -> std::sync::MutexGuard<'_, Records> {
    records.lock().unwrap_or_else(|err| err.into_inner())
}

fn env_u64(name: &str, default: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|text| text.trim().parse().ok())
        .unwrap_or(default)
}

fn env_usize(name: &str, default: usize) -> usize {
    std::env::var(name)
        .ok()
        .and_then(|text| text.trim().parse().ok())
        .unwrap_or(default)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_pairing_codes_are_eight_unambiguous_characters() {
        let mut seen = std::collections::HashSet::new();
        for _ in 0..200 {
            let code = short_pairing_code().unwrap();
            assert_eq!(code.len(), 8, "{code}");
            assert!(
                code.bytes()
                    .all(|b| b"0123456789ABCDEFGHJKMNPQRSTVWXYZ".contains(&b)),
                "{code}"
            );
            seen.insert(code);
        }
        assert!(seen.len() > 190);
    }

    #[test]
    fn pairing_link_is_the_compact_form() {
        let link = pairing_link(
            "Family Photos",
            "abc_DEF-123",
            &[
                "http://192.168.1.5:9".to_string(),
                "http://10.0.0.4:9".to_string(),
            ],
        );
        assert_eq!(
            link,
            "albumen://pair?v=1&n=Family%20Photos&t=abc_DEF-123&u=http%3A%2F%2F192.168.1.5%3A9&u=http%3A%2F%2F10.0.0.4%3A9"
        );
    }

    #[test]
    fn lan_urls_skip_loopback_and_link_local() {
        let ips = vec![
            Ipv4Addr::new(127, 0, 0, 1),
            Ipv4Addr::new(0, 0, 0, 0),
            Ipv4Addr::new(169, 254, 1, 1),
            Ipv4Addr::new(198, 51, 100, 8),
            Ipv4Addr::new(255, 255, 255, 255),
        ];
        let urls = lan_urls(9, &Advertise::Only(ips));
        assert_eq!(urls, vec!["http://198.51.100.8:9".to_string()]);
    }

    #[test]
    fn byte_ranges_and_media_types() {
        assert_eq!(byte_range("bytes=0-9", 100).unwrap(), (0, 9));
        assert_eq!(byte_range("bytes=10-", 100).unwrap(), (10, 99));
        assert_eq!(byte_range("bytes=-5", 100).unwrap(), (95, 99));
        assert!(byte_range("bytes=100-120", 100).is_err());
        assert!(byte_range("bytes=50-10", 100).is_err());
        assert!(byte_range("bytes=abc", 100).is_err());
        assert_eq!(media_type("clip.mov"), "video/quicktime");
        assert_eq!(media_type("clip.MP4"), "video/mp4");
        assert_eq!(media_type("clip.m4v"), "video/mp4");
        assert_eq!(media_type("photo.heic"), "image/heic");
        assert_eq!(media_type("photo.jpg"), "image/jpeg");
        assert_eq!(media_type("photo.jpeg"), "image/jpeg");
        assert_eq!(media_type("photo.png"), "image/png");
        assert_eq!(media_type("photo.dng"), "application/octet-stream");
        assert_eq!(media_type("photo.CR2"), "application/octet-stream");
    }

    #[test]
    fn epoch_formats_as_utc() {
        assert_eq!(rfc3339(0), "1970-01-01T00:00:00Z");
        assert_eq!(rfc3339(1_700_000_000), "2023-11-14T22:13:20Z");
    }

    #[test]
    fn parent_and_absolute_paths_are_rejected_before_the_disk() {
        assert!(crate::library_file::relative_rejected("../secret"));
        assert!(crate::library_file::relative_rejected("/etc/passwd"));
        assert!(crate::library_file::relative_rejected("foo/../../secret"));
        assert!(crate::library_file::relative_rejected(""));
        assert!(!crate::library_file::relative_rejected("2020/01/a.jpg"));
    }

    #[test]
    fn admin_routes_are_loopback_only() {
        let home = tempfile::tempdir().unwrap();
        let library = tempfile::tempdir().unwrap();
        let state = build_state(library.path(), home.path(), &LanOptions::testing(vec![])).unwrap();
        let remote = SocketAddr::from((Ipv4Addr::new(198, 51, 100, 8), 9));
        let out = dispatch(
            remote,
            "GET",
            "/v1/admin/devices",
            &[(
                "authorization".to_string(),
                format!("Bearer {}", state.admin_token),
            )],
            b"",
            &state,
        );
        assert_eq!(out.status, 404);
        let local = SocketAddr::from((Ipv4Addr::LOCALHOST, 9));
        let missing = dispatch(local, "GET", "/v1/admin/devices", &[], b"", &state);
        assert_eq!(missing.status, 401);
        let listed = dispatch(
            local,
            "GET",
            "/v1/admin/devices",
            &[(
                "authorization".to_string(),
                format!("Bearer {}", state.admin_token),
            )],
            b"",
            &state,
        );
        assert_eq!(listed.status, 200);
    }

    #[test]
    fn reachable_urls_include_cgnat_ipv6_and_search_hostnames_in_order() {
        let v4 = vec![
            Ipv4Addr::new(127, 0, 0, 1),
            Ipv4Addr::new(100, 64, 12, 34),
            Ipv4Addr::new(192, 168, 1, 20),
            Ipv4Addr::new(169, 254, 4, 5),
        ];
        let v6 = vec![
            Ipv6Addr::LOCALHOST,
            "fe80::1".parse().unwrap(),
            "fd7a:115c:a1e0::42".parse().unwrap(),
        ];
        let hosts = combine_host_with_resolv_conf(
            "studio-box.local",
            "# vpn dns
search example-mesh.ts.net local
",
        );
        assert_eq!(hosts, vec!["studio-box.example-mesh.ts.net".to_string()]);
        let urls = format_reachable_urls(47821, &v4, &v6, &hosts);
        assert_eq!(
            urls,
            vec![
                "http://192.168.1.20:47821".to_string(),
                "http://100.64.12.34:47821".to_string(),
                "http://[fd7a:115c:a1e0::42]:47821".to_string(),
                "http://studio-box.example-mesh.ts.net:47821".to_string(),
            ]
        );
    }

    #[test]
    fn authenticated_non_lan_peer_accepted_and_unauthenticated_rejected() {
        let home = tempfile::tempdir().unwrap();
        let library = tempfile::tempdir().unwrap();
        let mut opts = LanOptions::testing(vec![
            Ipv4Addr::new(192, 168, 1, 20),
            Ipv4Addr::new(100, 64, 12, 34),
        ]);
        opts.port = Some(47821);
        let state = build_state(library.path(), home.path(), &opts).unwrap();

        // Mint a pairing code from loopback admin.
        let local = SocketAddr::from((Ipv4Addr::LOCALHOST, 9));
        let minted = dispatch(
            local,
            "POST",
            "/v1/admin/pairing",
            &[(
                "authorization".to_string(),
                format!("Bearer {}", state.admin_token),
            )],
            b"{}",
            &state,
        );
        assert_eq!(minted.status, 200);
        let OutBody::Bytes(mint_bytes) = minted.body else {
            panic!("expected bytes");
        };
        let mint_json: Value = serde_json::from_slice(&mint_bytes).unwrap();
        let code = mint_json["token"].as_str().unwrap().to_string();

        // Pair from a non-LAN VPN/CGNAT peer.
        let vpn_peer = SocketAddr::from((Ipv4Addr::new(100, 64, 99, 10), 54321));
        let pair_body = serde_json::to_vec(&json!({
            "token": code,
            "device_name": "Test Phone",
            "device_type": "iphone",
        }))
        .unwrap();
        let paired = dispatch(vpn_peer, "POST", "/v1/pair", &[], &pair_body, &state);
        assert_eq!(paired.status, 200);
        let OutBody::Bytes(pair_bytes) = paired.body else {
            panic!("expected bytes");
        };
        let pair_json: Value = serde_json::from_slice(&pair_bytes).unwrap();
        let device_token = pair_json["token"].as_str().unwrap().to_string();
        let pair_endpoints: Vec<String> = pair_json["endpoints"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v.as_str().map(String::from))
            .collect();
        assert!(pair_endpoints.contains(&"http://100.64.12.34:47821".to_string()));
        assert!(pair_endpoints.contains(&"http://192.168.1.20:47821".to_string()));

        // Unauthenticated non-LAN peer is rejected with 401.
        let unauth = dispatch(vpn_peer, "GET", "/v1/library", &[], b"", &state);
        assert_eq!(unauth.status, 401);

        // Authenticated non-LAN IPv4 and IPv6 peers are accepted with 200 and get endpoints.
        let auth_hdr = vec![(
            "authorization".to_string(),
            format!("Bearer {device_token}"),
        )];
        let ok_v4 = dispatch(vpn_peer, "GET", "/v1/library", &auth_hdr, b"", &state);
        assert_eq!(ok_v4.status, 200);
        let OutBody::Bytes(info_bytes) = ok_v4.body else {
            panic!("expected bytes");
        };
        let info_json: Value = serde_json::from_slice(&info_bytes).unwrap();
        assert!(info_json["endpoints"].as_array().unwrap().len() == 2);

        let vpn_v6 = SocketAddr::from(("fd7a:115c:a1e0::99".parse::<Ipv6Addr>().unwrap(), 54322));
        let ok_v6 = dispatch(vpn_v6, "GET", "/v1/library", &auth_hdr, b"", &state);
        assert_eq!(ok_v6.status, 200);

        // Admin routes remain loopback-only even from VPN peers.
        let admin_denied = dispatch(vpn_peer, "GET", "/v1/admin/devices", &auth_hdr, b"", &state);
        assert_eq!(admin_denied.status, 404);
    }
}

#[cfg(test)]
mod periodic_rescan_tests {
    use super::*;

    #[test]
    fn rescan_interval_defaults_and_can_be_disabled() {
        assert_eq!(parse_rescan_secs(None), 900);
        assert_eq!(parse_rescan_secs(Some("invalid")), 900);
        assert_eq!(parse_rescan_secs(Some("-1")), 900);
        assert_eq!(parse_rescan_secs(Some(" 30 ")), 30);
        assert_eq!(parse_rescan_secs(Some("0")), 0);
    }
}
