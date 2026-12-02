// SPDX-License-Identifier: Apache-2.0

//! One scanner at a time, in the data folder.
//!
//! `scan/scan.lock` is an advisory lock held on an open file description.
//! The kernel drops it when that process exits, including after a crash, so a
//! leftover file does not block the next launch. The file stores no pid.
//!
//! Parent death is two signals, and nothing else:
//!
//! - stdin is a pipe and its write end has closed. The Mac app closes that
//!   pipe when it quits, then waits for the child.
//! - on macOS, the parent process id is 1. Launchd adopts a child whose
//!   parent exited without closing a pipe.
//!
//! `/dev/null`, a terminal, and a redirected file are not parent death. A
//! read of those can return end-of-file while the parent is still running.
//! On macOS, `poll` does not describe `/dev/null`, so the check looks at the
//! file type and only polls a pipe. A scan whose stdin was discarded keeps
//! walking.

use std::fs::File;
use std::path::Path;

use albumen_ingest::dest;

#[derive(Debug)]
pub enum LockError {
    Busy,
    Io(String),
}

pub struct ScanLock {
    file: File,
}

impl Drop for ScanLock {
    fn drop(&mut self) {
        unlock(&self.file);
    }
}

impl ScanLock {
    /// Take `data/scan/scan.lock`. `Busy` means another live process holds it.
    pub fn try_acquire(data: &Path) -> Result<Self, LockError> {
        let dir = data.join("scan");
        dest::create_dir_all(&dir).map_err(|err| LockError::Io(err.to_string()))?;
        let path = dir.join("scan.lock");
        let file = open_lock_file(&path)?;
        lock_exclusive(&file)?;
        Ok(Self { file })
    }
}

fn open_lock_file(path: &Path) -> Result<File, LockError> {
    if let Ok(file) = dest::open_read_write(path) {
        return Ok(file);
    }
    match dest::open_new(path) {
        Ok(file) => Ok(file),
        Err(_) => dest::open_read_write(path).map_err(|err| LockError::Io(err.to_string())),
    }
}

#[cfg(unix)]
fn lock_exclusive(file: &File) -> Result<(), LockError> {
    match rustix::fs::flock(file, rustix::fs::FlockOperation::NonBlockingLockExclusive) {
        Ok(()) => Ok(()),
        Err(err) if lock_busy(err) => Err(LockError::Busy),
        Err(err) => Err(LockError::Io(err.to_string())),
    }
}

#[cfg(unix)]
fn lock_busy(err: rustix::io::Errno) -> bool {
    err == rustix::io::Errno::AGAIN || err == rustix::io::Errno::WOULDBLOCK
}

#[cfg(unix)]
fn unlock(file: &File) {
    let _ = rustix::fs::flock(file, rustix::fs::FlockOperation::Unlock);
}

#[cfg(windows)]
fn lock_exclusive(file: &File) -> Result<(), LockError> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::{GetLastError, ERROR_LOCK_VIOLATION};
    use windows_sys::Win32::Storage::FileSystem::{
        LockFileEx, LOCKFILE_EXCLUSIVE_LOCK, LOCKFILE_FAIL_IMMEDIATELY,
    };
    use windows_sys::Win32::System::IO::OVERLAPPED;

    // SAFETY: `overlapped` is zeroed and lives for this call. The lock is
    // non-blocking and covers the whole file. The handle stays open in `ScanLock`.
    let mut overlapped = unsafe { std::mem::zeroed::<OVERLAPPED>() };
    let ok = unsafe {
        LockFileEx(
            file.as_raw_handle(),
            LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY,
            0,
            u32::MAX,
            u32::MAX,
            &mut overlapped,
        )
    };
    if ok != 0 {
        return Ok(());
    }
    // SAFETY: `GetLastError` reads the last error on this thread.
    let err = unsafe { GetLastError() };
    if err == ERROR_LOCK_VIOLATION {
        Err(LockError::Busy)
    } else {
        Err(LockError::Io(format!("scan lock: {err}")))
    }
}

#[cfg(windows)]
fn unlock(file: &File) {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::UnlockFileEx;
    use windows_sys::Win32::System::IO::OVERLAPPED;

    // SAFETY: `overlapped` is zeroed and lives for this call. The same range
    // was locked when the file was acquired.
    let mut overlapped = unsafe { std::mem::zeroed::<OVERLAPPED>() };
    unsafe {
        UnlockFileEx(file.as_raw_handle(), 0, u32::MAX, u32::MAX, &mut overlapped);
    }
}

/// The parent closed its stdin pipe, or, on macOS, this process was reparented to pid 1.
///
/// A character device such as `/dev/null` is not a closed pipe. See the
/// module docs for the full rule.
pub(crate) fn parent_left() -> bool {
    #[cfg(target_os = "macos")]
    {
        if rustix::process::getppid() == Some(rustix::process::Pid::INIT) {
            return true;
        }
    }
    stdin_pipe_closed()
}

#[cfg(unix)]
fn stdin_pipe_closed() -> bool {
    use rustix::event::{PollFd, PollFlags, Timespec};
    use rustix::fs::{fstat, FileType};

    let stdin = std::io::stdin();
    let Ok(stat) = fstat(&stdin) else {
        return false;
    };
    if !FileType::from_raw_mode(mode_bits(stat.st_mode)).is_fifo() {
        return false;
    }
    let mut fds = [PollFd::new(&stdin, PollFlags::IN)];
    let timeout = Timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    match rustix::event::poll(&mut fds, Some(&timeout)) {
        Ok(ready) if ready > 0 => fds[0].revents().contains(PollFlags::HUP),
        _ => false,
    }
}

/// File-type bits from `st_mode`. The width of `st_mode` differs by OS.
#[cfg(unix)]
fn mode_bits(mode: impl Into<u64>) -> rustix::fs::RawMode {
    (mode.into() & 0xffff) as rustix::fs::RawMode
}

#[cfg(windows)]
fn stdin_pipe_closed() -> bool {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::{GetLastError, ERROR_BROKEN_PIPE};
    use windows_sys::Win32::System::Pipes::PeekNamedPipe;

    let stdin = std::io::stdin();
    let mut available = 0u32;
    // SAFETY: the stdin handle is borrowed for this call. A null buffer asks
    // only whether the pipe is still open. A console or a null device is not
    // a pipe, and that failure is not `ERROR_BROKEN_PIPE`.
    let ok = unsafe {
        PeekNamedPipe(
            stdin.as_raw_handle(),
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            &mut available,
            std::ptr::null_mut(),
        )
    };
    if ok != 0 {
        return false;
    }
    // SAFETY: `GetLastError` reads the last error on this thread.
    let err = unsafe { GetLastError() };
    err == ERROR_BROKEN_PIPE
}

/// On macOS, leave if launchd becomes the parent while a read is blocked.
pub(crate) fn watch_parent_process() {
    #[cfg(target_os = "macos")]
    {
        use std::sync::Once;
        static ONCE: Once = Once::new();
        ONCE.call_once(|| {
            std::thread::spawn(|| loop {
                if rustix::process::getppid() == Some(rustix::process::Pid::INIT) {
                    eprintln!("albumen-mcp: parent exited");
                    std::process::exit(0);
                }
                std::thread::sleep(std::time::Duration::from_millis(200));
            });
        });
    }
}
