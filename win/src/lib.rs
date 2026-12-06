// SPDX-License-Identifier: Apache-2.0

//! Windows calls that `albumen-ingest` cannot make itself.
//!
//! `albumen-ingest` forbids unsafe code. Stream enumeration and
//! `MoveFileExW` live here. The default `::$DATA` stream is the file itself
//! and is not returned. A volume without stream support returns an empty list.
//!
//! `move_file_ex` is `MoveFileExW`. Callers pass
//! `MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH` for a durable rename,
//! or `MOVEFILE_WRITE_THROUGH` alone to flush a directory without replacing it.

use std::path::Path;

#[cfg(windows)]
mod sys {
    use std::ffi::OsString;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::path::Path;

    use windows_sys::Win32::Foundation::{
        GetLastError, ERROR_HANDLE_EOF, ERROR_INVALID_FUNCTION, INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        FindClose, FindFirstStreamW, FindNextStreamW, FindStreamInfoStandard, MoveFileExW,
        WIN32_FIND_STREAM_DATA,
    };

    pub fn raw_stream_names(path: &Path) -> std::io::Result<Vec<(String, u64)>> {
        let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
        wide.push(0);
        let mut data = WIN32_FIND_STREAM_DATA {
            StreamSize: 0,
            cStreamName: [0; 296],
        };
        let handle = unsafe {
            FindFirstStreamW(
                wide.as_ptr(),
                FindStreamInfoStandard,
                &mut data as *mut WIN32_FIND_STREAM_DATA as *mut _,
                0,
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            let err = std::io::Error::last_os_error();
            if err.raw_os_error() == Some(ERROR_INVALID_FUNCTION as i32) {
                return Ok(Vec::new());
            }
            return Err(err);
        }
        let mut out = Vec::new();
        loop {
            if let Some(parsed) = decode(&data) {
                out.push(parsed);
            }
            let more = unsafe {
                FindNextStreamW(handle, &mut data as *mut WIN32_FIND_STREAM_DATA as *mut _)
            };
            if more == 0 {
                let code = unsafe { GetLastError() };
                unsafe { FindClose(handle) };
                if code != 0 && code != ERROR_HANDLE_EOF {
                    return Err(std::io::Error::from_raw_os_error(code as i32));
                }
                return Ok(out);
            }
        }
    }

    fn decode(data: &WIN32_FIND_STREAM_DATA) -> Option<(String, u64)> {
        let end = data
            .cStreamName
            .iter()
            .position(|unit| *unit == 0)
            .unwrap_or(data.cStreamName.len());
        let raw = OsString::from_wide(&data.cStreamName[..end]);
        let raw = raw.to_string_lossy().into_owned();
        let byte_len = u64::try_from(data.StreamSize.max(0)).unwrap_or(0);
        Some((raw, byte_len))
    }

    pub fn move_file_ex(from: &Path, to: &Path, flags: u32) -> std::io::Result<()> {
        let mut from_wide: Vec<u16> = from.as_os_str().encode_wide().collect();
        from_wide.push(0);
        let mut to_wide: Vec<u16> = to.as_os_str().encode_wide().collect();
        to_wide.push(0);
        // SAFETY: both buffers are valid, null-terminated UTF-16, and live for the call.
        let moved = unsafe { MoveFileExW(from_wide.as_ptr(), to_wide.as_ptr(), flags) };
        if moved == 0 {
            Err(std::io::Error::last_os_error())
        } else {
            Ok(())
        }
    }
}

/// `MOVEFILE_REPLACE_EXISTING`.
#[cfg(windows)]
pub const MOVEFILE_REPLACE_EXISTING: u32 = 0x0000_0001;
/// `MOVEFILE_WRITE_THROUGH`.
#[cfg(windows)]
pub const MOVEFILE_WRITE_THROUGH: u32 = 0x0000_0008;

/// `MoveFileExW`. `flags` is a combination of [`MOVEFILE_REPLACE_EXISTING`] and
/// [`MOVEFILE_WRITE_THROUGH`].
#[cfg(windows)]
pub fn move_file_ex(from: &Path, to: &Path, flags: u32) -> std::io::Result<()> {
    sys::move_file_ex(from, to, flags)
}

#[cfg(windows)]
pub fn raw_stream_names(path: &Path) -> std::io::Result<Vec<(String, u64)>> {
    sys::raw_stream_names(path)
}

/// User plus kernel CPU time this process has used, from `GetProcessTimes`.
#[cfg(windows)]
pub fn process_cpu_time() -> std::io::Result<std::time::Duration> {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
    let zero = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let (mut created, mut exited, mut kernel, mut user) = (zero, zero, zero, zero);
    let ok = unsafe {
        GetProcessTimes(
            GetCurrentProcess(),
            &mut created,
            &mut exited,
            &mut kernel,
            &mut user,
        )
    };
    if ok == 0 {
        return Err(std::io::Error::last_os_error());
    }
    let ticks =
        |time: FILETIME| (u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime);
    // FILETIME counts 100-nanosecond intervals.
    Ok(std::time::Duration::from_nanos(
        (ticks(kernel) + ticks(user)).saturating_mul(100),
    ))
}

/// The 8.3 short form of an existing path, from `GetShortPathNameW`. A
/// volume with 8.3 names turned off returns the long path unchanged.
#[cfg(windows)]
pub fn short_path(path: &Path) -> std::io::Result<std::path::PathBuf> {
    use std::ffi::OsString;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use windows_sys::Win32::Storage::FileSystem::GetShortPathNameW;
    let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    wide.push(0);
    let mut out = vec![0u16; 1024];
    loop {
        let len = unsafe { GetShortPathNameW(wide.as_ptr(), out.as_mut_ptr(), out.len() as u32) };
        if len == 0 {
            return Err(std::io::Error::last_os_error());
        }
        let len = len as usize;
        if len < out.len() {
            out.truncate(len);
            return Ok(OsString::from_wide(&out).into());
        }
        out.resize(len + 1, 0);
    }
}

/// User plus kernel CPU time the calling thread has used, from `GetThreadTimes`.
#[cfg(windows)]
pub fn thread_cpu_time() -> std::io::Result<std::time::Duration> {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::{GetCurrentThread, GetThreadTimes};
    let zero = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let (mut created, mut exited, mut kernel, mut user) = (zero, zero, zero, zero);
    let ok = unsafe {
        GetThreadTimes(
            GetCurrentThread(),
            &mut created,
            &mut exited,
            &mut kernel,
            &mut user,
        )
    };
    if ok == 0 {
        return Err(std::io::Error::last_os_error());
    }
    let ticks =
        |time: FILETIME| (u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime);
    // FILETIME counts 100-nanosecond intervals.
    Ok(std::time::Duration::from_nanos(
        (ticks(kernel) + ticks(user)).saturating_mul(100),
    ))
}

/// User plus system CPU time the calling thread has used,
/// from `CLOCK_THREAD_CPUTIME_ID`.
#[cfg(unix)]
pub fn thread_cpu_time() -> std::io::Result<std::time::Duration> {
    let time = rustix::time::clock_gettime(rustix::time::ClockId::ThreadCPUTime);
    Ok(std::time::Duration::new(
        u64::try_from(time.tv_sec).unwrap_or(0),
        u32::try_from(time.tv_nsec).unwrap_or(0),
    ))
}

#[cfg(not(windows))]
pub fn raw_stream_names(path: &Path) -> std::io::Result<Vec<(String, u64)>> {
    let _ = path;
    Ok(Vec::new())
}

/// Ask macOS not to keep this file's written pages in the buffer cache
/// (`F_NOCACHE`). Writes then go to the device without the extra copy into
/// cached pages. It is only a cache hint: the bytes, the fsync, and a later
/// read are unchanged. Elsewhere it does nothing.
pub fn uncached_writes(file: &std::fs::File) -> std::io::Result<()> {
    #[cfg(target_vendor = "apple")]
    {
        rustix::fs::fcntl_nocache(file, true)?;
    }
    let _ = file;
    Ok(())
}

/// Reserve disk blocks for `len` bytes at the end of a new, empty file
/// (macOS `F_PREALLOCATE`, contiguous first, then any blocks). It allocates
/// only and never changes the file's logical size. Elsewhere it does
/// nothing. An error means nothing was reserved; the caller writes as usual.
static RESERVE_CONTIG: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static RESERVE_ANY: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static RESERVE_FAILED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static RESERVE_LAST_ERRNO: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);

/// What [`reserve_blocks`] did so far in this process: calls that got
/// contiguous blocks, calls that got any blocks, failed calls, and the last
/// failure's errno (0 for none).
pub fn reserve_stats() -> (u64, u64, u64, i32) {
    use std::sync::atomic::Ordering::Relaxed;
    (
        RESERVE_CONTIG.load(Relaxed),
        RESERVE_ANY.load(Relaxed),
        RESERVE_FAILED.load(Relaxed),
        RESERVE_LAST_ERRNO.load(Relaxed),
    )
}

pub fn reserve_blocks(file: &std::fs::File, len: u64) -> std::io::Result<()> {
    #[cfg(target_vendor = "apple")]
    {
        use std::os::fd::AsRawFd;
        #[repr(C)]
        struct Fstore {
            flags: u32,
            posmode: std::ffi::c_int,
            offset: i64,
            length: i64,
            bytesalloc: i64,
        }
        extern "C" {
            fn fcntl(fd: std::ffi::c_int, cmd: std::ffi::c_int, ...) -> std::ffi::c_int;
        }
        const F_PREALLOCATE: std::ffi::c_int = 42;
        const F_ALLOCATECONTIG: u32 = 0x2;
        const F_ALLOCATEALL: u32 = 0x4;
        const F_PEOFPOSMODE: std::ffi::c_int = 3;
        let length = i64::try_from(len).map_err(|_| std::io::Error::other("length too large"))?;
        let fd = file.as_raw_fd();
        for flags in [F_ALLOCATECONTIG | F_ALLOCATEALL, F_ALLOCATEALL] {
            let mut store = Fstore {
                flags,
                posmode: F_PEOFPOSMODE,
                offset: 0,
                length,
                bytesalloc: 0,
            };
            // SAFETY: `fd` is an open descriptor owned by `file`, and
            // `store` is a valid fstore_t for the duration of the call.
            let rc = unsafe { fcntl(fd, F_PREALLOCATE, &mut store as *mut Fstore) };
            if rc != -1 {
                let counter = if flags & F_ALLOCATECONTIG != 0 {
                    &RESERVE_CONTIG
                } else {
                    &RESERVE_ANY
                };
                counter.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                return Ok(());
            }
        }
        let err = std::io::Error::last_os_error();
        RESERVE_FAILED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        RESERVE_LAST_ERRNO.store(
            err.raw_os_error().unwrap_or(-1),
            std::sync::atomic::Ordering::Relaxed,
        );
        Err(err)
    }
    #[cfg(not(target_vendor = "apple"))]
    {
        let _ = (file, len);
        Ok(())
    }
}

/// Exclusive lock on `path`. The lock is released when the value is dropped.
///
/// A second caller waits. The file lives in Albumen's data folder.
pub struct FileLock {
    file: std::fs::File,
}

pub fn acquire_lock(path: &Path) -> std::io::Result<FileLock> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)?;
    lock_exclusive(&file)?;
    Ok(FileLock { file })
}

impl Drop for FileLock {
    fn drop(&mut self) {
        let _ = unlock_exclusive(&self.file);
    }
}

/// `true` when `pid` is a running process.
pub fn process_is_running(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    #[cfg(windows)]
    {
        process_is_running_windows(pid)
    }
    #[cfg(unix)]
    {
        process_is_running_unix(pid)
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = pid;
        false
    }
}

/// Open a loopback `http://127.0.0.1` or `http://localhost` URL in the default browser.
pub fn open_loopback_url(url: &str) -> std::io::Result<()> {
    if !is_loopback_http(url) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "refusing a url that is not loopback http",
        ));
    }
    #[cfg(windows)]
    {
        shell_open(url)
    }
    #[cfg(target_os = "macos")]
    {
        spawn_opener("open", url)
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        spawn_opener("xdg-open", url)
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = url;
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "no browser opener on this platform",
        ))
    }
}

/// Native folder dialog. `Ok(None)` when this platform has no dialog or the person cancels.
pub fn pick_folder() -> std::io::Result<Option<std::path::PathBuf>> {
    #[cfg(windows)]
    {
        pick_folder_windows()
    }
    #[cfg(not(windows))]
    {
        Ok(None)
    }
}

/// The path printed by a folder dialog, when it is an existing directory.
pub fn folder_from_output(text: &str) -> Option<std::path::PathBuf> {
    let line = text.lines().map(str::trim).rfind(|line| !line.is_empty())?;
    if line.eq_ignore_ascii_case("cancel") {
        return None;
    }
    let path = std::path::PathBuf::from(line);
    path.is_dir().then_some(path)
}

/// Per-user Start menu shortcut named Albumen. Other platforms return `Ok(None)`.
pub fn ensure_start_menu_shortcut(target: &Path) -> std::io::Result<Option<std::path::PathBuf>> {
    #[cfg(windows)]
    {
        ensure_shortcut_windows(target).map(Some)
    }
    #[cfg(not(windows))]
    {
        let _ = target;
        Ok(None)
    }
}

/// The Start menu shortcut path on Windows.
pub fn start_menu_shortcut() -> Option<std::path::PathBuf> {
    #[cfg(windows)]
    {
        start_menu_lnk()
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// Show `message` when there is no console. Other platforms leave it to stderr.
pub fn report_error(message: &str) {
    #[cfg(windows)]
    {
        message_box(message);
    }
    #[cfg(not(windows))]
    {
        let _ = message;
    }
}

pub fn is_loopback_http(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("http://") else {
        return false;
    };
    let rest = rest.strip_suffix('/').unwrap_or(rest);
    if rest.contains('/') {
        return false;
    }
    let Some((host, port)) = rest.rsplit_once(':') else {
        return false;
    };
    if host != "127.0.0.1" && host != "localhost" {
        return false;
    }
    !port.is_empty()
        && port.bytes().all(|byte| byte.is_ascii_digit())
        && port.parse::<u16>().is_ok()
}

#[cfg(unix)]
fn lock_exclusive(file: &std::fs::File) -> std::io::Result<()> {
    use std::os::fd::AsFd;
    rustix::fs::flock(file.as_fd(), rustix::fs::FlockOperation::LockExclusive)
        .map_err(std::io::Error::from)
}

#[cfg(unix)]
fn unlock_exclusive(file: &std::fs::File) -> std::io::Result<()> {
    use std::os::fd::AsFd;
    rustix::fs::flock(file.as_fd(), rustix::fs::FlockOperation::Unlock)
        .map_err(std::io::Error::from)
}

#[cfg(unix)]
fn process_is_running_unix(pid: u32) -> bool {
    let Ok(raw) = i32::try_from(pid) else {
        return false;
    };
    let Some(pid) = rustix::process::Pid::from_raw(raw) else {
        return false;
    };
    match rustix::process::test_kill_process(pid) {
        Ok(()) => true,
        Err(errno) if errno == rustix::io::Errno::PERM => true,
        Err(_) => false,
    }
}

#[cfg(any(target_os = "macos", all(unix, not(target_os = "macos"))))]
fn spawn_opener(program: &str, url: &str) -> std::io::Result<()> {
    std::process::Command::new(program).arg(url).spawn()?;
    Ok(())
}

#[cfg(windows)]
fn lock_exclusive(file: &std::fs::File) -> std::io::Result<()> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{LockFileEx, LOCKFILE_EXCLUSIVE_LOCK};
    use windows_sys::Win32::System::IO::OVERLAPPED;
    let mut overlapped: OVERLAPPED = unsafe { std::mem::zeroed() };
    let locked = unsafe {
        LockFileEx(
            file.as_raw_handle() as _,
            LOCKFILE_EXCLUSIVE_LOCK,
            0,
            1,
            0,
            &mut overlapped,
        )
    };
    if locked == 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(windows)]
fn unlock_exclusive(file: &std::fs::File) -> std::io::Result<()> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::UnlockFileEx;
    use windows_sys::Win32::System::IO::OVERLAPPED;
    let mut overlapped: OVERLAPPED = unsafe { std::mem::zeroed() };
    let unlocked = unsafe { UnlockFileEx(file.as_raw_handle() as _, 0, 1, 0, &mut overlapped) };
    if unlocked == 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(windows)]
fn process_is_running_windows(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    const STILL_ACTIVE: u32 = 259;
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        return false;
    }
    let mut code = 0u32;
    let ok = unsafe { GetExitCodeProcess(handle, &mut code) };
    unsafe { CloseHandle(handle) };
    ok != 0 && code == STILL_ACTIVE
}

#[cfg(windows)]
fn shell_open(url: &str) -> std::io::Result<()> {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let operation = wide("open");
    let file = wide(url);
    let rc = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            operation.as_ptr(),
            file.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    if (rc as usize) <= 32 {
        Err(std::io::Error::other("the browser did not open"))
    } else {
        Ok(())
    }
}

#[cfg(windows)]
fn pick_folder_windows() -> std::io::Result<Option<std::path::PathBuf>> {
    let script = r#"
Add-Type -AssemblyName System.Windows.Forms
$dialog = New-Object System.Windows.Forms.FolderBrowserDialog
$dialog.Description = 'Choose your photo folder'
$dialog.ShowNewFolderButton = $true
if ($dialog.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK) {
  Write-Output $dialog.SelectedPath
}
"#;
    let output = powershell(script)?;
    if !output.status.success() {
        return Ok(None);
    }
    let text = String::from_utf8_lossy(&output.stdout);
    Ok(folder_from_output(&text))
}

#[cfg(windows)]
fn ensure_shortcut_windows(target: &Path) -> std::io::Result<std::path::PathBuf> {
    let lnk = start_menu_lnk().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "APPDATA is unset, so the Start menu shortcut was not created",
        )
    })?;
    if let Some(parent) = lnk.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let work = target.parent().unwrap_or_else(|| Path::new("."));
    let script = format!(
        "$shell = New-Object -ComObject WScript.Shell; $shortcut = $shell.CreateShortcut({}); $shortcut.TargetPath = {}; $shortcut.WorkingDirectory = {}; $shortcut.Description = 'Albumen'; $shortcut.Save()",
        ps_literal(&lnk.display().to_string()),
        ps_literal(&target.display().to_string()),
        ps_literal(&work.display().to_string()),
    );
    let output = powershell(&script)?;
    if !output.status.success() {
        return Err(std::io::Error::other(
            String::from_utf8_lossy(&output.stderr).trim().to_string(),
        ));
    }
    Ok(lnk)
}

#[cfg(windows)]
fn start_menu_lnk() -> Option<std::path::PathBuf> {
    let appdata = std::env::var_os("APPDATA")?;
    Some(
        Path::new(&appdata)
            .join("Microsoft")
            .join("Windows")
            .join("Start Menu")
            .join("Programs")
            .join("Albumen.lnk"),
    )
}

#[cfg(windows)]
fn message_box(message: &str) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};
    let text = wide(message);
    let title = wide("Albumen");
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            text.as_ptr(),
            title.as_ptr(),
            MB_OK | MB_ICONERROR,
        );
    }
}

#[cfg(windows)]
fn powershell(script: &str) -> std::io::Result<std::process::Output> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-STA", "-Command", script])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
}

#[cfg(windows)]
fn ps_literal(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

#[cfg(windows)]
fn wide(text: &str) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    std::ffi::OsStr::new(text)
        .encode_wide()
        .chain(Some(0))
        .collect()
}

#[cfg(test)]
mod desktop_tests {
    use super::*;

    #[test]
    fn this_process_is_running_and_a_huge_pid_is_not() {
        assert!(process_is_running(std::process::id()));
        assert!(!process_is_running(u32::MAX));
    }

    #[test]
    fn a_second_lock_waits_until_the_first_drops() {
        let dir = std::env::temp_dir().join(format!("albumen-lock-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("gui-instance.lock");
        let held = acquire_lock(&path).unwrap();
        let path_again = path.clone();
        let started = std::time::Instant::now();
        let handle = std::thread::spawn(move || {
            let _second = acquire_lock(&path_again).unwrap();
        });
        std::thread::sleep(std::time::Duration::from_millis(150));
        assert!(!handle.is_finished());
        drop(held);
        handle.join().unwrap();
        assert!(started.elapsed() >= std::time::Duration::from_millis(150));
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_dir(&dir);
    }

    #[test]
    fn folder_output_uses_an_existing_directory() {
        let dir = std::env::temp_dir().join(format!("albumen-folder-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let parsed = folder_from_output(&format!("\n{}\n", dir.display()));
        assert_eq!(parsed, Some(dir.clone()));
        assert!(folder_from_output("").is_none());
        assert!(folder_from_output("cancel\n").is_none());
        assert!(folder_from_output("Z:\\not-a-real-albumen-folder").is_none());
        let _ = std::fs::remove_dir(&dir);
    }

    #[test]
    fn loopback_urls_are_the_only_ones_opened() {
        assert!(is_loopback_http("http://127.0.0.1:9/"));
        assert!(is_loopback_http("http://localhost:80"));
        assert!(!is_loopback_http("http://203.0.113.5/"));
        assert!(!is_loopback_http("https://127.0.0.1:9/"));
        assert!(!is_loopback_http("http://127.0.0.1:9/extra"));
    }
}
