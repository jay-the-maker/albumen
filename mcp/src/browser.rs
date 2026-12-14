// SPDX-License-Identifier: Apache-2.0

//! The desktop library browser's embedded page and saved folder.
//!
//! The page, stylesheet, and script are compiled into the binary. They do not
//! fetch anything from the network. The remembered folder and the refusal to
//! keep Albumen's data folder inside a photo folder live here. Writes go
//! through `albumen_ingest::dest`.

use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use albumen_ingest::dest;

use crate::library_scan;

pub const STYLES: &str = include_str!("../assets/browse/browse.css");
pub const SCRIPT: &str = include_str!("../assets/browse/browse.js");
const PAGE: &str = include_str!("../assets/browse/index.html");

/// Shown when the chosen folder contains Albumen's data folder.
pub const INSIDE_LIBRARY: &str =
    "That folder contains Albumen's data folder. Choose the folder that holds the photos.";

const LIBRARY_FILE: &str = "library-path.txt";

/// The data folder: `ALBUMEN_HOME` when it is set, otherwise the platform
/// data directory.
pub fn data_home() -> PathBuf {
    crate::paths::default_data_dir().0
}

/// HTML with the per-session token in the page. The token is hex, so it
/// stays inside the meta attribute.
pub fn page(token: &str) -> Vec<u8> {
    PAGE.replace("__ALBUMEN_TOKEN__", token).into_bytes()
}

pub fn cookie_safe(token: &str) -> bool {
    !token.is_empty() && token.len() <= 128 && token.bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub fn cookie_header(token: &str) -> (String, String) {
    (
        "Set-Cookie".to_string(),
        format!("albumen_session={token}; Path=/; HttpOnly; SameSite=Strict"),
    )
}

/// `Host` is this machine. A name that is not loopback is refused so a
/// page loaded under another name cannot read the library.
pub fn host_is_local(host: Option<&str>) -> bool {
    let Some(host) = host else {
        return false;
    };
    let host = host.trim();
    if host.starts_with('[') {
        return false;
    }
    let name = host.split(':').next().unwrap_or(host);
    name.eq_ignore_ascii_case("127.0.0.1") || name.eq_ignore_ascii_case("localhost")
}

pub fn same_token(expected: &str, presented: &str) -> bool {
    let a = expected.as_bytes();
    let b = presented.as_bytes();
    if a.len() > 512 || b.len() > 512 {
        return false;
    }
    let mut diff = a.len() ^ b.len();
    let n = a.len().max(b.len());
    for index in 0..n {
        let left = a.get(index).copied().unwrap_or(0);
        let right = b.get(index).copied().unwrap_or(0);
        diff |= usize::from(left ^ right);
    }
    diff == 0
}

/// The folder recorded in the data folder, when it is still a directory.
/// The Mac writes `library-path.txt`. An older record under `browser/` is
/// read when the newer file is absent.
pub fn remembered(home: &Path) -> Option<PathBuf> {
    for relative in [LIBRARY_FILE, "browser/library-path.txt"] {
        let Ok(text) = std::fs::read_to_string(home.join(relative)) else {
            continue;
        };
        let path = text.trim();
        if path.is_empty() {
            continue;
        }
        let path = PathBuf::from(path);
        if path.is_dir() {
            return Some(path);
        }
    }
    None
}

/// A path to show, send, or remember.
///
/// `\\?\C:\photos` becomes `C:\photos`. `\\?\UNC\server\share` becomes
/// `\\server\share`. A volume path and every other string stay as they are.
pub fn simplified_path(path: &str) -> String {
    let Some(rest) = path.strip_prefix(r"\\?\") else {
        return path.to_string();
    };
    if rest.len() >= 4 && rest[..4].eq_ignore_ascii_case(r"UNC\") {
        return format!(r"\\{}", &rest[4..]);
    }
    let bytes = rest.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return rest.to_string();
    }
    path.to_string()
}

/// Remember `library` in the data folder. Refuses when the data folder is
/// the photo folder or a directory inside it.
pub fn prepare(home: &Path, library: &Path) -> Result<PathBuf, String> {
    if library.as_os_str().is_empty() || !library.is_dir() {
        return Err(format!("library is not a directory: {}", library.display()));
    }
    if data_inside_photo_folder(library, home) {
        return Err(INSIDE_LIBRARY.to_string());
    }
    let kept = canonical_library(library);
    if data_inside_photo_folder(&kept, home) {
        return Err(INSIDE_LIBRARY.to_string());
    }
    remember(home, &kept)?;
    Ok(kept)
}

pub fn data_inside_photo_folder(library: &Path, home: &Path) -> bool {
    let library = normalize(library);
    let home = normalize(home);
    let lib = library_scan::library_identity(&library);
    let data = library_scan::library_identity(&home);
    is_inside(&lib, &data)
}

fn canonical_library(library: &Path) -> PathBuf {
    let identity = library_scan::library_identity(&normalize(library));
    PathBuf::from(simplified_path(&identity))
}

fn normalize(path: &Path) -> PathBuf {
    if let Ok(canonical) = path.canonicalize() {
        return canonical;
    }
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}

fn is_inside(parent: &str, child: &str) -> bool {
    if path_eq(child, parent) {
        return true;
    }
    for sep in ['/', '\\'] {
        let prefix = if parent.ends_with(sep) {
            parent.to_string()
        } else {
            format!("{parent}{sep}")
        };
        if path_starts(child, &prefix) {
            return true;
        }
    }
    false
}

fn path_eq(left: &str, right: &str) -> bool {
    #[cfg(windows)]
    {
        left.eq_ignore_ascii_case(right)
    }
    #[cfg(not(windows))]
    {
        left == right
    }
}

fn path_starts(child: &str, prefix: &str) -> bool {
    #[cfg(windows)]
    {
        child
            .to_ascii_lowercase()
            .starts_with(&prefix.to_ascii_lowercase())
    }
    #[cfg(not(windows))]
    {
        child.starts_with(prefix)
    }
}

fn remember(home: &Path, library: &Path) -> Result<(), String> {
    dest::create_dir_all(home).map_err(|err| err.to_string())?;
    let path = home.join(LIBRARY_FILE);
    let text = format!("{}\n", simplified_path(&library.display().to_string()));
    let tmp = path.with_file_name(format!(
        ".library-path.txt.{}.{}.tmp",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    dest::write_private(&tmp, text.as_bytes()).map_err(|err| err.to_string())?;
    if let Err(err) = dest::rename(&tmp, &path) {
        dest::remove_file_best_effort(&tmp);
        return Err(err.to_string());
    }
    let _ = dest::sync_dir(home);
    Ok(())
}

/// What the native folder chooser returned.
pub struct FolderChoice {
    pub path: String,
    pub message: String,
}

/// Ask the operating system for a folder. A missing chooser asks the person
/// to type the path. Cancelling returns an empty path.
pub fn choose_folder() -> FolderChoice {
    if cfg!(windows) {
        let mut cmd = Command::new("powershell.exe");
        cmd.args([
            "-NoProfile",
            "-STA",
            "-Command",
            "Add-Type -AssemblyName System.Windows.Forms; $dialog = New-Object System.Windows.Forms.FolderBrowserDialog; $dialog.Description = 'Choose the folder that holds the photos'; if ($dialog.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK) { [Console]::Out.Write($dialog.SelectedPath) }",
        ]);
        return run_choice(&mut cmd);
    }
    if cfg!(target_os = "macos") {
        let mut cmd = Command::new("osascript");
        cmd.args([
            "-e",
            "POSIX path of (choose folder with prompt \"Choose the folder that holds the photos\")",
        ]);
        return run_choice(&mut cmd);
    }
    let mut zenity = Command::new("zenity");
    zenity.args([
        "--file-selection",
        "--directory",
        "--title=Choose the folder that holds the photos",
    ]);
    match output_with_timeout(&mut zenity, Duration::from_secs(180)) {
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        other => {
            return finish_choice(other.map(|output| (output.status.success(), output.stdout)));
        }
    }
    let mut kdialog = Command::new("kdialog");
    kdialog.args([
        "--getexistingdirectory",
        ".",
        "--title",
        "Choose the folder that holds the photos",
    ]);
    match output_with_timeout(&mut kdialog, Duration::from_secs(180)) {
        Err(err) if err.kind() == io::ErrorKind::NotFound => FolderChoice {
            path: String::new(),
            message: "Type the folder path.".to_string(),
        },
        other => finish_choice(other.map(|output| (output.status.success(), output.stdout))),
    }
}

fn run_choice(cmd: &mut Command) -> FolderChoice {
    finish_choice(
        output_with_timeout(cmd, Duration::from_secs(180))
            .map(|output| (output.status.success(), output.stdout)),
    )
}

fn finish_choice(result: io::Result<(bool, Vec<u8>)>) -> FolderChoice {
    match result {
        Ok((true, stdout)) => {
            let path = String::from_utf8_lossy(&stdout).trim().to_string();
            FolderChoice {
                path,
                message: String::new(),
            }
        }
        Ok((false, _)) => FolderChoice {
            path: String::new(),
            message: String::new(),
        },
        Err(err) if err.kind() == io::ErrorKind::NotFound => FolderChoice {
            path: String::new(),
            message: "Type the folder path.".to_string(),
        },
        Err(_) => FolderChoice {
            path: String::new(),
            message: "Type the folder path.".to_string(),
        },
    }
}

fn output_with_timeout(cmd: &mut Command, limit: Duration) -> io::Result<std::process::Output> {
    let mut child = cmd.stdout(Stdio::piped()).stderr(Stdio::null()).spawn()?;
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            let mut stdout = Vec::new();
            if let Some(mut pipe) = child.stdout.take() {
                let _ = pipe.read_to_end(&mut stdout);
            }
            return Ok(std::process::Output {
                status,
                stdout,
                stderr: Vec::new(),
            });
        }
        if start.elapsed() > limit {
            let _ = child.kill();
            let _ = child.wait();
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "folder chooser timed out",
            ));
        }
        std::thread::sleep(Duration::from_millis(40));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_verbatim_windows_path_is_shown_as_a_normal_path() {
        assert_eq!(simplified_path(r"\\?\C:\path\lib"), r"C:\path\lib");
        assert_eq!(simplified_path(r"\\?\c:\Photos"), r"c:\Photos");
        assert_eq!(
            simplified_path(r"\\?\UNC\server\share\lib"),
            r"\\server\share\lib"
        );
        assert_eq!(simplified_path(r"\\?\unc\SERVER\share"), r"\\SERVER\share");
        assert_eq!(simplified_path(r"C:\path\lib"), r"C:\path\lib");
        assert_eq!(simplified_path(r"\\server\share"), r"\\server\share");
        assert_eq!(simplified_path("/home/photos"), "/home/photos");
        assert_eq!(
            simplified_path(r"\\?\Volume{abc}\lib"),
            r"\\?\Volume{abc}\lib"
        );
    }

    #[test]
    fn the_page_is_embedded_and_stays_on_this_machine() {
        assert!(PAGE.contains("LIBRARY"));
        assert!(PAGE.contains("ALBUMS"));
        assert!(PAGE.contains("People &amp; Pets"));
        assert!(PAGE.contains("__ALBUMEN_TOKEN__"));
        assert!(PAGE.contains("albumen-browse"));
        assert!(STYLES.contains("albumen-browse"));
        assert!(SCRIPT.contains("function visibleRange"));
        assert!(!PAGE.contains("://"));
        assert!(!STYLES.contains("://"));
        assert!(!SCRIPT.contains("://"));
        let html = String::from_utf8(page("ab")).unwrap();
        assert!(html.contains("content=\"ab\""));
        assert!(!html.contains("__ALBUMEN_TOKEN__"));
    }

    #[test]
    fn a_data_folder_inside_the_photo_folder_is_refused() {
        let root = tempfile::tempdir().unwrap();
        let library = root.path().join("photos");
        let home = library.join("albumen-data");
        std::fs::create_dir_all(&home).unwrap();
        assert!(data_inside_photo_folder(&library, &home));
        let err = prepare(&home, &library).unwrap_err();
        assert_eq!(err, INSIDE_LIBRARY);
        assert!(!home.join(LIBRARY_FILE).is_file());
        assert!(!library.join(LIBRARY_FILE).is_file());
    }

    #[test]
    fn the_chosen_folder_is_remembered_in_the_data_folder() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let library = root.path().join("photos");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&library).unwrap();
        let kept = prepare(&home, &library).unwrap();
        assert!(kept.is_absolute());
        let saved = remembered(&home).unwrap();
        assert_eq!(saved, kept);
        let text = std::fs::read_to_string(home.join(LIBRARY_FILE)).unwrap();
        assert!(text.ends_with('\n'));
        assert!(!library.join(LIBRARY_FILE).exists());
    }
}
