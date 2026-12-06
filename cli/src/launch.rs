// SPDX-License-Identifier: Apache-2.0

//! Open the library in the browser, and keep a single local instance.
//!
//! The photo folder is only read. The listening address and the chosen folder
//! live in Albumen's data folder. A second launch opens the browser to the
//! instance that is already running.

use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use albumen_ingest::{dest, IngestError};
use albumen_mcp::{default_data_dir, saved_data_dir, saved_library};

use crate::browser::Browser;
use crate::gui;

const INSTANCE_FILE: &str = "gui-instance.json";
const LOCK_FILE: &str = "gui-instance.lock";

/// A running library page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstanceRecord {
    pub url: String,
    pub pid: u32,
    pub token: String,
}

/// Start a page, or open the one that is already running.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LaunchChoice {
    Attach { url: String },
    Serve,
}

/// Decides whether `existing` is the running instance.
pub trait Probe {
    fn is_ours(&self, record: &InstanceRecord) -> bool;
}

pub fn choose_launch(existing: Option<&InstanceRecord>, probe: &dyn Probe) -> LaunchChoice {
    if let Some(record) = existing {
        if probe.is_ours(record) {
            return LaunchChoice::Attach {
                url: record.url.clone(),
            };
        }
    }
    LaunchChoice::Serve
}

struct LiveProbe;

impl Probe for LiveProbe {
    fn is_ours(&self, record: &InstanceRecord) -> bool {
        instance_is_running(record)
    }
}

pub fn open_desktop(browser: &mut dyn Browser) -> Result<(), IngestError> {
    let data_dir = default_data_dir().0;
    // Refuse before any create. A data folder inside the photo tree gets no file.
    if let Some(library) = saved_library() {
        if overlaps(&data_dir, &library) {
            return Err(IngestError::Store {
                operation: "gui",
                filename: data_dir.display().to_string(),
                message:
                    "the data folder is inside the photo folder, so Albumen did not write there"
                        .to_string(),
            });
        }
    }
    dest::create_dir_all(&data_dir)?;
    let lock_path = data_dir.join(LOCK_FILE);
    let lock = albumen_win::acquire_lock(&lock_path).map_err(|err| IngestError::Io {
        path: lock_path,
        source: err,
    })?;
    let existing = read_instance(&data_dir);
    if let LaunchChoice::Attach { url } = choose_launch(existing.as_ref(), &LiveProbe) {
        drop(lock);
        browser.open(&url);
        say(format!("albumen gui: {url}"));
        return Ok(());
    }
    let bound = gui::bind_loopback(0)?;
    let token = new_token();
    let record = InstanceRecord {
        url: bound.url.clone(),
        pid: std::process::id(),
        token: token.clone(),
    };
    write_instance(&data_dir, &record)?;
    let library_path = saved_library();
    let slot = if library_path.is_some() {
        gui::LibrarySlot::loading()
    } else {
        gui::LibrarySlot::ready(None)
    };
    let slot_for_server = Arc::clone(&slot);
    let port = bound.port;
    let url = bound.url.clone();
    let token_for_server = token.clone();
    let accept = std::thread::spawn(move || {
        gui::serve_shared(bound.listener, port, token_for_server, slot_for_server);
    });
    // The accept loop answers before the lock is released and before the
    // library is opened. A second launch can attach while a large library
    // is still opening.
    if !wait_until_instance(port, &token) {
        return Err(IngestError::Store {
            operation: "gui",
            filename: url,
            message: "the page did not start answering".to_string(),
        });
    }
    drop(lock);
    browser.open(&url);
    say(format!("albumen gui: {url}"));
    match &library_path {
        Some(library) => say(format!("  library: {}", library.display())),
        None => say("  library: choose"),
    }
    say("  apply: false");
    if let Some(path) = library_path {
        let slot_for_open = Arc::clone(&slot);
        std::thread::spawn(move || {
            library_open_delay();
            match gui::open_library(path, false) {
                Ok(library) => slot_for_open.set_library(library),
                Err(err) => slot_for_open.set_failed(err.to_string()),
            }
        });
    }
    if shortcut_enabled() {
        let target = shortcut_target();
        std::thread::spawn(move || {
            if let Some(target) = target {
                let _ = albumen_win::ensure_start_menu_shortcut(&target);
            }
        });
    }
    match accept.join() {
        Ok(()) => Ok(()),
        Err(_) => Err(IngestError::Store {
            operation: "gui",
            filename: url,
            message: "the page stopped".to_string(),
        }),
    }
}

fn library_open_delay() {
    let Ok(raw) = std::env::var("ALBUMEN_LIBRARY_OPEN_DELAY_MS") else {
        return;
    };
    let Ok(millis) = raw.parse::<u64>() else {
        return;
    };
    if millis > 0 {
        std::thread::sleep(Duration::from_millis(millis));
    }
}

fn wait_until_instance(port: u16, token: &str) -> bool {
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(2) {
        if fetch_token(addr).is_some_and(|found| tokens_equal(&found, token)) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    false
}

fn say(line: impl std::fmt::Display) {
    // A windows-subsystem process has no console. println panics when that
    // write fails, which would close the page. Ignore a closed stdout.
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{line}");
    let _ = out.flush();
}

fn shortcut_enabled() -> bool {
    std::env::var("ALBUMEN_BROWSER_LOG")
        .ok()
        .filter(|value| !value.is_empty())
        .is_none()
}

fn shortcut_target() -> Option<PathBuf> {
    let current = std::env::current_exe().ok()?;
    let desktop_name = if cfg!(windows) {
        "albumen-desktop.exe"
    } else {
        "albumen-desktop"
    };
    let desktop = current.with_file_name(desktop_name);
    if desktop.is_file() {
        Some(desktop)
    } else {
        Some(current)
    }
}

fn instance_is_running(record: &InstanceRecord) -> bool {
    let Some(addr) = loopback_addr(&record.url) else {
        return false;
    };
    if !albumen_win::process_is_running(record.pid) {
        return false;
    }
    match fetch_token(addr) {
        Some(token) => tokens_equal(&token, &record.token),
        None => false,
    }
}

fn loopback_addr(url: &str) -> Option<SocketAddr> {
    if !albumen_win::is_loopback_http(url) {
        return None;
    }
    let rest = url.strip_prefix("http://")?;
    let rest = rest.strip_suffix('/').unwrap_or(rest);
    let (_host, port) = rest.rsplit_once(':')?;
    let port: u16 = port.parse().ok()?;
    Some(SocketAddr::from((Ipv4Addr::LOCALHOST, port)))
}

fn fetch_token(addr: SocketAddr) -> Option<String> {
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_millis(400)).ok()?;
    stream
        .set_read_timeout(Some(Duration::from_millis(400)))
        .ok()?;
    stream
        .set_write_timeout(Some(Duration::from_millis(400)))
        .ok()?;
    let host = format!("127.0.0.1:{}", addr.port());
    write!(
        stream,
        "GET /albumen-instance HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n"
    )
    .ok()?;
    let mut buf = Vec::new();
    let mut chunk = [0u8; 1024];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => break,
            Err(err) if err.kind() == std::io::ErrorKind::TimedOut => break,
            Err(_) => break,
        }
        if buf.len() > 4096 {
            break;
        }
    }
    let text = String::from_utf8_lossy(&buf);
    let body = text.split_once("\r\n\r\n")?.1.trim();
    if body.is_empty() || body.len() > 128 {
        return None;
    }
    Some(body.to_string())
}

fn tokens_equal(left: &str, right: &str) -> bool {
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

pub(crate) fn new_token() -> String {
    let mut bytes = [0u8; 32];
    getrandom::getrandom(&mut bytes).expect("albumen gui needs a per-launch token");
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn read_instance(data_dir: &Path) -> Option<InstanceRecord> {
    let text = std::fs::read_to_string(data_dir.join(INSTANCE_FILE)).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    let url = value.get("url")?.as_str()?.to_string();
    let pid = u32::try_from(value.get("pid")?.as_u64()?).ok()?;
    let token = value.get("token")?.as_str()?.to_string();
    if url.is_empty() || token.is_empty() {
        return None;
    }
    Some(InstanceRecord { url, pid, token })
}

fn write_instance(data_dir: &Path, record: &InstanceRecord) -> Result<(), IngestError> {
    let bytes = serde_json::to_vec(&serde_json::json!({
        "url": record.url,
        "pid": record.pid,
        "token": record.token,
    }))
    .map_err(|err| IngestError::Store {
        operation: "gui",
        filename: INSTANCE_FILE.to_string(),
        message: err.to_string(),
    })?;
    write_atomic(&data_dir.join(INSTANCE_FILE), &bytes)
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), IngestError> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    dest::create_dir_all(parent)?;
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "record".to_string());
    let partial = parent.join(format!(".{name}.partial-{}", std::process::id()));
    let wrote = (|| -> Result<(), IngestError> {
        let mut file = dest::create_file(&partial)?;
        file.write_all(bytes).map_err(|err| IngestError::Io {
            path: partial.clone(),
            source: err,
        })?;
        file.sync_all().map_err(|err| IngestError::Io {
            path: partial.clone(),
            source: err,
        })?;
        dest::rename(&partial, path)?;
        Ok(())
    })();
    if wrote.is_err() {
        dest::remove_file_best_effort(&partial);
    } else {
        let _ = dest::sync_dir(parent);
    }
    wrote
}

/// What uninstall will remove. The photo folder is never on the list.
#[derive(Debug, Clone)]
pub struct UninstallPlan {
    pub program_dir: Option<PathBuf>,
    pub program_dir_remove: bool,
    pub files: Vec<PathBuf>,
    pub trees: Vec<PathBuf>,
    pub library: Option<PathBuf>,
    pub data_dir: PathBuf,
    pub data_remove: bool,
    pub notes: Vec<String>,
}

pub fn uninstall(
    apply: bool,
    remove_data: bool,
    program_dir: Option<PathBuf>,
) -> Result<(), IngestError> {
    let plan = build_uninstall_plan(program_dir, remove_data);
    print_plan(&plan, apply);
    if !apply {
        return Ok(());
    }
    apply_plan(&plan)
}

fn build_uninstall_plan(program_dir: Option<PathBuf>, remove_data: bool) -> UninstallPlan {
    let library = saved_library();
    let data_dir = default_data_dir().0;
    let mut notes = Vec::new();
    let (program_dir, program_dir_remove) = match program_dir {
        Some(dir) => {
            let allowed = library
                .as_ref()
                .map(|library| !overlaps(&dir, library))
                .unwrap_or(true);
            if !allowed {
                notes.push(
                    "the program folder is the photo folder, so those files stay".to_string(),
                );
            }
            (Some(dir), allowed)
        }
        None => match std::env::current_exe()
            .ok()
            .and_then(|path| path.parent().map(Path::to_path_buf))
        {
            Some(dir) if install_layout(&dir) => {
                let allowed = library
                    .as_ref()
                    .map(|library| !overlaps(&dir, library))
                    .unwrap_or(true);
                if !allowed {
                    notes.push(
                        "the program folder is the photo folder, so those files stay".to_string(),
                    );
                }
                (Some(dir), allowed)
            }
            Some(dir) => {
                notes.push(format!(
                    "this folder is not an Albumen install, so the programs stay: {}",
                    dir.display()
                ));
                (Some(dir), false)
            }
            None => (None, false),
        },
    };
    let mut files = Vec::new();
    if program_dir_remove {
        if let Some(dir) = &program_dir {
            for name in PROGRAM_FILES {
                let path = dir.join(name);
                if path.is_file()
                    && library
                        .as_ref()
                        .map(|library| !overlaps(&path, library))
                        .unwrap_or(true)
                {
                    files.push(path);
                }
            }
        }
    }
    if let Some(shortcut) = albumen_win::start_menu_shortcut() {
        if shortcut.is_file()
            && library
                .as_ref()
                .map(|library| !overlaps(&shortcut, library))
                .unwrap_or(true)
        {
            files.push(shortcut);
        }
    }
    let mut trees = Vec::new();
    let data_remove = remove_data && data_tree_allowed(&data_dir, library.as_deref(), &mut notes);
    if data_remove {
        trees.push(data_dir.clone());
    }
    if remove_data {
        if let Some(extra) = saved_data_dir() {
            if extra != data_dir && data_tree_allowed(&extra, library.as_deref(), &mut notes) {
                trees.push(extra);
            }
        }
    }
    notes.push("photos stay in their folder".to_string());
    UninstallPlan {
        program_dir,
        program_dir_remove,
        files,
        trees,
        library,
        data_dir,
        data_remove,
        notes,
    }
}

fn data_tree_allowed(data_dir: &Path, library: Option<&Path>, notes: &mut Vec<String>) -> bool {
    if let Some(library) = library {
        if overlaps(data_dir, library) {
            notes.push(format!(
                "the data folder stays, because it overlaps the photo folder {}",
                library.display()
            ));
            return false;
        }
    }
    true
}

const PROGRAM_FILES: &[&str] = &[
    "albumen",
    "albumen.exe",
    "albumen-desktop",
    "albumen-desktop.exe",
    "albumen-mcp",
    "albumen-mcp.exe",
    "albumen-receive",
    "albumen-receive.exe",
];

pub fn install_layout(dir: &Path) -> bool {
    let name = dir.file_name().and_then(|name| name.to_str()).unwrap_or("");
    let parent = dir
        .parent()
        .and_then(|parent| parent.file_name())
        .and_then(|name| name.to_str());
    if name == "bin" && parent == Some("albumen") {
        return true;
    }
    let desktop = if cfg!(windows) {
        "albumen-desktop.exe"
    } else {
        "albumen-desktop"
    };
    dir.join(desktop).is_file() && dir.join("README.txt").is_file()
}

fn overlaps(path: &Path, library: &Path) -> bool {
    let path = normalize(path);
    let library = normalize(library);
    path == library || path.starts_with(&library) || library.starts_with(&path)
}

fn normalize(path: &Path) -> PathBuf {
    if let Ok(canonical) = path.canonicalize() {
        return canonical;
    }
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    }
}

fn print_plan(plan: &UninstallPlan, apply: bool) {
    println!("uninstall");
    if apply {
        println!("  removes: applied");
    } else {
        println!("  removes: nothing");
    }
    println!("  photos: kept");
    match &plan.library {
        Some(library) => println!("  library: {}", library.display()),
        None => println!("  library: unset"),
    }
    match &plan.program_dir {
        Some(dir) => println!("  program-dir: {}", dir.display()),
        None => println!("  program-dir: unset"),
    }
    println!(
        "  program-dir-remove: {}",
        if plan.program_dir_remove { "yes" } else { "no" }
    );
    println!("  data: {}", plan.data_dir.display());
    println!(
        "  data-remove: {}",
        if plan.data_remove { "yes" } else { "no" }
    );
    for path in &plan.files {
        println!("  delete: {}", path.display());
    }
    for path in &plan.trees {
        println!("  delete-tree: {}", path.display());
    }
    for note in &plan.notes {
        println!("  note: {note}");
    }
}

fn apply_plan(plan: &UninstallPlan) -> Result<(), IngestError> {
    let running = std::env::current_exe()
        .ok()
        .and_then(|path| path.canonicalize().ok());
    for path in &plan.files {
        if plan
            .library
            .as_ref()
            .is_some_and(|library| overlaps(path, library))
        {
            println!("  kept: {}", path.display());
            continue;
        }
        if running
            .as_ref()
            .is_some_and(|running| path.canonicalize().ok().as_ref() == Some(running))
        {
            println!(
                "  note: Albumen is running from {}. The uninstaller removes it after this command exits.",
                path.display()
            );
            continue;
        }
        if path.is_file() {
            dest::remove_file(path)?;
            println!("  removed: {}", path.display());
        }
    }
    for path in &plan.trees {
        if plan
            .library
            .as_ref()
            .is_some_and(|library| overlaps(path, library))
        {
            println!("  kept: {}", path.display());
            continue;
        }
        dest::remove_tree(path)?;
        println!("  removed: {}", path.display());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Scripted {
        alive: bool,
    }

    impl Probe for Scripted {
        fn is_ours(&self, record: &InstanceRecord) -> bool {
            self.alive && record.token == "token"
        }
    }

    #[test]
    fn a_second_launch_reuses_the_running_instance() {
        let record = InstanceRecord {
            url: "http://127.0.0.1:9/".to_string(),
            pid: 4,
            token: "token".to_string(),
        };
        let choice = choose_launch(Some(&record), &Scripted { alive: true });
        assert_eq!(
            choice,
            LaunchChoice::Attach {
                url: "http://127.0.0.1:9/".to_string()
            }
        );
    }

    #[test]
    fn a_stopped_instance_starts_again() {
        let record = InstanceRecord {
            url: "http://127.0.0.1:9/".to_string(),
            pid: 4,
            token: "token".to_string(),
        };
        assert_eq!(
            choose_launch(Some(&record), &Scripted { alive: false }),
            LaunchChoice::Serve
        );
        assert_eq!(
            choose_launch(None, &Scripted { alive: true }),
            LaunchChoice::Serve
        );
    }

    #[test]
    fn a_remote_url_is_not_contacted() {
        let record = InstanceRecord {
            url: "http://203.0.113.5/".to_string(),
            pid: std::process::id(),
            token: "ab".to_string(),
        };
        assert!(loopback_addr(&record.url).is_none());
        assert!(!instance_is_running(&record));
    }

    #[test]
    fn the_instance_record_round_trips_in_the_data_folder() {
        let dir = tempfile::tempdir().unwrap();
        let record = InstanceRecord {
            url: "http://127.0.0.1:9/".to_string(),
            pid: 7,
            token: "abc".to_string(),
        };
        write_instance(dir.path(), &record).unwrap();
        assert_eq!(read_instance(dir.path()), Some(record));
    }

    #[test]
    fn uninstall_keeps_the_photo_folder_and_asks_for_the_data_folder() {
        let dir = tempfile::tempdir().unwrap();
        let photos = dir.path().join("photos");
        let program = dir.path().join("Albumen");
        let data = dir.path().join("data");
        std::fs::create_dir(&photos).unwrap();
        std::fs::create_dir(&program).unwrap();
        std::fs::create_dir(&data).unwrap();
        std::fs::write(photos.join("photo.jpg"), b"synthetic").unwrap();
        std::fs::write(program.join("albumen.exe"), b"program").unwrap();
        std::fs::write(program.join("README.txt"), b"readme").unwrap();
        std::fs::write(program.join("albumen-desktop.exe"), b"desktop").unwrap();
        std::fs::write(data.join("paths.json"), b"{}").unwrap();

        let kept = build_plan_for(&program, &photos, &data, false);
        assert!(!kept.data_remove);
        assert!(kept.program_dir_remove);
        assert!(kept.files.iter().any(|path| path.ends_with("albumen.exe")));
        assert!(kept.trees.is_empty());
        apply_plan(&kept).unwrap();
        assert!(!program.join("albumen.exe").exists());
        assert_eq!(
            std::fs::read(photos.join("photo.jpg")).unwrap(),
            b"synthetic"
        );
        assert!(data.join("paths.json").is_file());

        std::fs::write(program.join("albumen.exe"), b"program").unwrap();
        let removed = build_plan_for(&program, &photos, &data, true);
        assert!(removed.data_remove);
        apply_plan(&removed).unwrap();
        assert!(!data.exists());
        assert_eq!(
            std::fs::read(photos.join("photo.jpg")).unwrap(),
            b"synthetic"
        );
    }

    #[test]
    fn uninstall_refuses_a_program_folder_that_is_the_photo_folder() {
        let dir = tempfile::tempdir().unwrap();
        let photos = dir.path().join("photos");
        std::fs::create_dir(&photos).unwrap();
        std::fs::write(photos.join("photo.jpg"), b"synthetic").unwrap();
        std::fs::write(photos.join("albumen.exe"), b"program").unwrap();
        let plan = build_plan_for(&photos, &photos, &dir.path().join("data"), true);
        assert!(!plan.program_dir_remove);
        assert!(plan.data_remove);
        assert!(plan.files.is_empty());
        assert_eq!(plan.trees.len(), 1);
        apply_plan(&plan).unwrap();
        assert_eq!(
            std::fs::read(photos.join("photo.jpg")).unwrap(),
            b"synthetic"
        );
        assert_eq!(
            std::fs::read(photos.join("albumen.exe")).unwrap(),
            b"program"
        );
    }

    fn build_plan_for(
        program: &Path,
        library: &Path,
        data: &Path,
        remove_data: bool,
    ) -> UninstallPlan {
        let mut plan = build_uninstall_plan(Some(program.to_path_buf()), remove_data);
        plan.library = Some(library.to_path_buf());
        plan.data_dir = data.to_path_buf();
        plan.trees.clear();
        plan.data_remove = remove_data && !overlaps(data, library);
        plan.program_dir_remove = !overlaps(program, library);
        if plan.program_dir_remove {
            plan.files = PROGRAM_FILES
                .iter()
                .map(|name| program.join(name))
                .filter(|path| path.is_file())
                .collect();
        } else {
            plan.files.clear();
        }
        if plan.data_remove {
            plan.trees.push(data.to_path_buf());
        }
        plan
    }
}
