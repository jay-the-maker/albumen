// SPDX-License-Identifier: Apache-2.0

//! Start menu entry for the Windows MSIX package.
//!
//! The Start menu starts this program with no arguments. It starts
//! `albumen browse` from the same folder, which opens the library in the
//! browser on this computer, and waits for it. No console window opens.
//! Albumen writes its catalog, thumbnails, and remembered folder in its own
//! data folder. The photo folder is only read.
//!
//! `browse` keeps serving after the browser tab closes. When a library
//! server from an earlier launch is still running, a new launch opens that
//! server in the browser instead of starting a second one.

#![cfg_attr(windows, windows_subsystem = "windows")]

use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

/// The port a Start menu launch asks `browse` to use, so a later launch can
/// find a server that is still waiting for a folder to be chosen.
const LAUNCH_PORT: u16 = 47831;

fn main() {
    let Ok(exe) = std::env::current_exe() else {
        std::process::exit(1);
    };
    let Some(dir) = exe.parent() else {
        std::process::exit(1);
    };
    let albumen = dir.join(if cfg!(windows) {
        "albumen.exe"
    } else {
        "albumen"
    });

    if let Some(port) = running_server(&albumen) {
        open_browser(&format!("http://127.0.0.1:{port}/"));
        return;
    }

    let mut command = Command::new(&albumen);
    command.args(["browse", "--port", &LAUNCH_PORT.to_string()]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW: the console binary runs without a console window.
        command.creation_flags(0x0800_0000);
    }
    match command.status() {
        Ok(status) => std::process::exit(status.code().unwrap_or(1)),
        Err(_) => std::process::exit(1),
    }
}

/// Port of an Albumen library server that is still running, if there is one.
///
/// Looks at the port in `lan-server.json` in the data folder, then the saved
/// port in `lan-port.txt`, then the port this launcher asks for.
fn running_server(albumen: &Path) -> Option<u16> {
    let mut ports = Vec::new();
    if let Some(home) = data_home(albumen) {
        if let Some(port) = status_port(&home.join("lan-server.json")) {
            ports.push(port);
        }
        if let Some(port) = read_port(&home.join("lan-port.txt")) {
            ports.push(port);
        }
    }
    ports.push(LAUNCH_PORT);
    ports.into_iter().find(|&port| serves_albumen(port))
}

/// The data folder, as `albumen platform-dirs` reports it. Creates nothing.
fn data_home(albumen: &Path) -> Option<PathBuf> {
    let mut command = Command::new(albumen);
    command.arg("platform-dirs");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    let output = command.output().ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    text.lines()
        .find_map(|line| line.trim().strip_prefix("data: "))
        .map(|path| PathBuf::from(path.trim()))
}

fn read_port(path: &Path) -> Option<u16> {
    std::fs::read_to_string(path).ok()?.trim().parse().ok()
}

fn status_port(path: &Path) -> Option<u16> {
    let text = std::fs::read_to_string(path).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    u16::try_from(value.get("port")?.as_u64()?).ok()
}

/// True when 127.0.0.1:port answers `GET /` with the Albumen page.
fn serves_albumen(port: u16) -> bool {
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(500)) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(3)));
    if stream
        .write_all(b"GET / HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
        .is_err()
    {
        return false;
    }
    let mut body = Vec::new();
    let _ = stream.take(256 * 1024).read_to_end(&mut body);
    let text = String::from_utf8_lossy(&body);
    text.starts_with("HTTP/1.1 200") && text.contains("<title>Albumen</title>")
}

fn open_browser(url: &str) {
    if cfg!(windows) {
        let _ = Command::new("explorer").arg(url).spawn();
    } else if cfg!(target_os = "macos") {
        let _ = Command::new("open").arg(url).spawn();
    } else {
        let _ = Command::new("xdg-open").arg(url).spawn();
    }
}
