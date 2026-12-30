// SPDX-License-Identifier: Apache-2.0

//! Start menu entry for the Windows MSIX package.
//!
//! The Start menu starts this program with no arguments. It starts
//! `albumen browse` from the same folder, which opens the library in the
//! browser on this computer, and waits for it. No console window opens.
//! Albumen writes its catalog, thumbnails, and remembered folder in its own
//! data folder. The photo folder is only read.
//!
//! Browse keeps serving after the browser tab closes. When the library
//! server from an earlier Start menu launch is still running, a new launch
//! opens that server in the browser instead of starting a second one.

#![cfg_attr(windows, windows_subsystem = "windows")]

use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

/// The ports a Start menu launch asks browse to use, the first free one, so a
/// later launch can find a server that is still waiting for a folder.
const LAUNCH_PORTS: std::ops::RangeInclusive<u16> = 47831..=47839;

/// How long a launch waits for the server it started to answer.
const START_WAIT: Duration = Duration::from_secs(20);

/// When every launch port was busy and browse picked its own port, how long a
/// launch keeps other launches waiting for a folder chooser, which writes no
/// status file, to start listening.
const FALLBACK_WAIT: Duration = Duration::from_secs(3);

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
    let home = data_home();
    let own_exe = std::fs::canonicalize(&albumen).unwrap_or_else(|_| albumen.clone());

    // One launch at a time checks for a running server and starts one, so two
    // launches at the same moment do not start two servers.
    let guard = LaunchGuard::acquire();
    if let Some(port) = running_server(home.as_deref(), &own_exe) {
        drop(guard);
        open_browser(&format!("http://127.0.0.1:{port}/"));
        return;
    }

    let mut command = Command::new(&albumen);
    command.arg("browse");
    let fixed_port = LAUNCH_PORTS.into_iter().find(|&port| port_is_free(port));
    if let Some(port) = fixed_port {
        command.args(["--port", &port.to_string()]);
    }
    hide_console(&mut command);
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(_) => std::process::exit(1),
    };

    // Hold the guard until the new server answers, so a launch that arrives
    // meanwhile finds it instead of starting another one.
    let started = Instant::now();
    let deadline = started + START_WAIT;
    while Instant::now() < deadline {
        if matches!(child.try_wait(), Ok(Some(_))) {
            break;
        }
        if let Some(port) = fixed_port {
            if serves_albumen(port) {
                break;
            }
        }
        if fixed_port.is_none()
            && (status_server(home.as_deref(), &albumen_listener_ports(&own_exe)).is_some()
                || started.elapsed() > FALLBACK_WAIT)
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    drop(guard);

    match child.wait() {
        Ok(status) => std::process::exit(status.code().unwrap_or(1)),
        Err(_) => std::process::exit(1),
    }
}

#[cfg(windows)]
fn hide_console(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    // CREATE_NO_WINDOW: the console binary runs without a console window.
    command.creation_flags(0x0800_0000);
}

#[cfg(not(windows))]
fn hide_console(_command: &mut Command) {}

/// Port of the library server started by an earlier Start menu launch, if it
/// is still running.
fn running_server(home: Option<&Path>, own_exe: &Path) -> Option<u16> {
    // Only listeners owned by this install's own albumen.exe count, on the
    // launch ports and on any other port, so another copy of Albumen on the
    // same computer keeps its own library.
    let own_ports = albumen_listener_ports(own_exe);
    if let Some(port) = LAUNCH_PORTS
        .into_iter()
        .find(|&port| listener_is_own(port, &own_ports) && serves_albumen(port))
    {
        return Some(port);
    }
    // List this install's listeners again: probing the launch ports can take
    // a few seconds, and a server of this install may start listening meanwhile.
    // Keep the ports from the first listing too, in case a listing fails.
    let mut own_ports = own_ports;
    for port in albumen_listener_ports(own_exe) {
        if !own_ports.contains(&port) {
            own_ports.push(port);
        }
    }
    if let Some(port) = status_server(home, &own_ports) {
        return Some(port);
    }
    own_ports.into_iter().find(|&port| serves_albumen(port))
}

/// The port in the server status file, when that file names a process that is
/// still running and that port serves the Albumen page. The file is removed
/// when the server stops, and a file left by a crash names a process that is
/// gone, unless another program has since been given the same process id.
fn status_server(home: Option<&Path>, own_ports: &[u16]) -> Option<u16> {
    let home = home?;
    let text = std::fs::read_to_string(home.join("lan-server.json")).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    let pid = u32::try_from(value.get("pid")?.as_u64()?).ok()?;
    let port = u16::try_from(value.get("port")?.as_u64()?).ok()?;
    if pid_alive(pid) && listener_is_own(port, own_ports) && serves_albumen(port) {
        Some(port)
    } else {
        None
    }
}

/// The data folder: ALBUMEN_HOME when it is set, otherwise the platform
/// data folder, which is the package LocalState folder when packaged.
/// Creates nothing.
fn data_home() -> Option<PathBuf> {
    if let Some(home) = std::env::var_os("ALBUMEN_HOME") {
        if !home.is_empty() {
            return Some(PathBuf::from(home));
        }
    }
    albumen_ingest::platform_dirs().ok().map(|(_, data)| data)
}

/// Ports on this computer that a process named albumen.exe listens on, from
/// `GetExtendedTcpTable`. Finds a folder chooser that picked its own port
/// because every launch port was busy.
#[cfg(windows)]
fn albumen_listener_ports(own_exe: &Path) -> Vec<u16> {
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_INSUFFICIENT_BUFFER};
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GetExtendedTcpTable, MIB_TCPROW_OWNER_PID, TCP_TABLE_OWNER_PID_LISTENER,
    };
    use windows_sys::Win32::Networking::WinSock::AF_INET;
    use windows_sys::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    let mut size: u32 = 0;
    let first = unsafe {
        GetExtendedTcpTable(
            std::ptr::null_mut(),
            &mut size,
            0,
            u32::from(AF_INET),
            TCP_TABLE_OWNER_PID_LISTENER,
            0,
        )
    };
    if first != ERROR_INSUFFICIENT_BUFFER || size < 4 {
        return Vec::new();
    }
    let mut buf = vec![0u32; (size as usize).div_ceil(4)];
    let second = unsafe {
        GetExtendedTcpTable(
            buf.as_mut_ptr().cast(),
            &mut size,
            0,
            u32::from(AF_INET),
            TCP_TABLE_OWNER_PID_LISTENER,
            0,
        )
    };
    if second != 0 {
        return Vec::new();
    }
    let count = buf[0] as usize;
    let rows = unsafe {
        std::slice::from_raw_parts(buf.as_ptr().add(1).cast::<MIB_TCPROW_OWNER_PID>(), count)
    };
    let mut ports = Vec::new();
    for row in rows {
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, row.dwOwningPid) };
        if handle.is_null() {
            continue;
        }
        let mut name = [0u16; 1024];
        let mut len = name.len() as u32;
        let ok = unsafe { QueryFullProcessImageNameW(handle, 0, name.as_mut_ptr(), &mut len) };
        unsafe { CloseHandle(handle) };
        if ok == 0 {
            continue;
        }
        let path = String::from_utf16_lossy(&name[..len as usize]);
        let same_install = std::fs::canonicalize(&path)
            .map(|p| p == own_exe)
            .unwrap_or(false);
        if same_install {
            // The port is stored in network byte order in the low two bytes.
            let port = u16::from_be((row.dwLocalPort & 0xffff) as u16);
            if !ports.contains(&port) {
                ports.push(port);
            }
        }
    }
    ports
}

#[cfg(not(windows))]
fn albumen_listener_ports(_own_exe: &Path) -> Vec<u16> {
    Vec::new()
}

/// True when this install's own albumen.exe listens on the port. Other
/// platforms do not ship this launcher and cannot list listener owners.
#[cfg(windows)]
fn listener_is_own(port: u16, own_ports: &[u16]) -> bool {
    own_ports.contains(&port)
}

#[cfg(not(windows))]
fn listener_is_own(_port: u16, _own_ports: &[u16]) -> bool {
    true
}

fn port_is_free(port: u16) -> bool {
    TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, port))).is_ok()
}

#[cfg(windows)]
fn pid_alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        return false;
    }
    let mut code: u32 = 0;
    let ok = unsafe { GetExitCodeProcess(handle, &mut code) };
    unsafe { CloseHandle(handle) };
    ok != 0 && code == STILL_ACTIVE as u32
}

#[cfg(unix)]
fn pid_alive(pid: u32) -> bool {
    Path::new(&format!("/proc/{pid}")).exists()
}

#[cfg(not(any(windows, unix)))]
fn pid_alive(_pid: u32) -> bool {
    true
}

/// True when 127.0.0.1:port answers GET / with the Albumen browse page.
/// `albumen gui` is also titled Albumen, but its page has no browse body class.
fn serves_albumen(port: u16) -> bool {
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(500)) else {
        return false;
    };
    // Short timeouts: another program holding a launch port may accept the
    // connection and never answer.
    let _ = stream.set_read_timeout(Some(Duration::from_millis(700)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(700)));
    if stream
        .write_all(b"GET / HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
        .is_err()
    {
        return false;
    }
    let mut body = Vec::new();
    let _ = stream.take(256 * 1024).read_to_end(&mut body);
    let text = String::from_utf8_lossy(&body);
    text.starts_with("HTTP/1.1 200")
        && text.contains("<title>Albumen</title>")
        && text.contains("class=\"albumen-browse\"")
}

fn open_browser(url: &str) {
    let mut command = if cfg!(windows) {
        Command::new("explorer")
    } else if cfg!(target_os = "macos") {
        Command::new("open")
    } else {
        Command::new("xdg-open")
    };
    let _ = command.arg(url).spawn();
}

/// A named mutex held while a launch looks for a running server and starts
/// one. Other platforms do not ship this launcher and take no lock.
struct LaunchGuard {
    #[cfg(windows)]
    handle: windows_sys::Win32::Foundation::HANDLE,
}

impl LaunchGuard {
    #[cfg(windows)]
    fn acquire() -> Self {
        use windows_sys::Win32::Foundation::{WAIT_ABANDONED, WAIT_OBJECT_0};
        use windows_sys::Win32::System::Threading::{CreateMutexW, WaitForSingleObject};
        let name: Vec<u16> = "Local\\AlbumenStartMenuLaunch\0".encode_utf16().collect();
        let handle = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
        if !handle.is_null() {
            let waited = unsafe { WaitForSingleObject(handle, 30_000) };
            if waited != WAIT_OBJECT_0 && waited != WAIT_ABANDONED {
                // Another launch held it too long. Carry on rather than fail.
            }
        }
        Self { handle }
    }

    #[cfg(not(windows))]
    fn acquire() -> Self {
        Self {}
    }
}

impl Drop for LaunchGuard {
    fn drop(&mut self) {
        #[cfg(windows)]
        if !self.handle.is_null() {
            use windows_sys::Win32::Foundation::CloseHandle;
            use windows_sys::Win32::System::Threading::ReleaseMutex;
            unsafe {
                ReleaseMutex(self.handle);
                CloseHandle(self.handle);
            }
        }
    }
}
