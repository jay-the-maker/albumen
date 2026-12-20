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

/// Plain `fsync(2)` on a file, for a destination that has no `F_FULLFSYNC`.
///
/// On macOS `File::sync_all` is `fcntl(F_FULLFSYNC)`, which an SMB share
/// answers with "operation not supported". `albumen-ingest` forbids unsafe
/// code, and rustix makes this call without any.
#[cfg(unix)]
pub fn fsync(file: &std::fs::File) -> std::io::Result<()> {
    rustix::fs::fsync(file).map_err(std::io::Error::from)
}

/// Off Unix there is no second flush to fall back to, so this is `sync_all`.
#[cfg(not(unix))]
pub fn fsync(file: &std::fs::File) -> std::io::Result<()> {
    file.sync_all()
}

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

/// Free space and a read-only mount flag for the volume that holds `path`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VolumeSpace {
    pub free_bytes: u64,
    pub total_bytes: u64,
    pub read_only: bool,
}

/// Bytes still available to this process on the volume that holds `path`.
#[cfg(unix)]
pub fn volume_space(path: &Path) -> std::io::Result<VolumeSpace> {
    let stat = rustix::fs::statvfs(path)?;
    let unit = if stat.f_frsize == 0 {
        stat.f_bsize
    } else {
        stat.f_frsize
    };
    let read_only = stat.f_flag.contains(rustix::fs::StatVfsMountFlags::RDONLY);
    Ok(VolumeSpace {
        free_bytes: stat.f_bavail.saturating_mul(unit),
        total_bytes: stat.f_blocks.saturating_mul(unit),
        read_only,
    })
}

/// Bytes still available to this process on the volume that holds `path`.
#[cfg(windows)]
pub fn volume_space(path: &Path) -> std::io::Result<VolumeSpace> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    wide.push(0);
    let mut free = 0u64;
    let mut total = 0u64;
    let ok =
        unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut free, &mut total, std::ptr::null_mut()) };
    if ok == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(VolumeSpace {
        free_bytes: free,
        total_bytes: total,
        read_only: false,
    })
}

/// Seconds east of UTC for this computer's local zone. `None` when the zone
/// cannot be read.
#[cfg(unix)]
pub fn local_offset_seconds() -> Option<i32> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_secs() as libc::time_t;
    let mut tm = std::mem::MaybeUninit::<libc::tm>::uninit();
    // SAFETY: `now` is a valid time_t and `tm` is writable for the call.
    let ptr = unsafe { libc::localtime_r(&now, tm.as_mut_ptr()) };
    if ptr.is_null() {
        return None;
    }
    // SAFETY: localtime_r wrote a complete `tm` when it returned non-null.
    let tm = unsafe { tm.assume_init() };
    Some(tm.tm_gmtoff as i32)
}

/// Seconds east of UTC for this computer's local zone.
#[cfg(windows)]
pub fn local_offset_seconds() -> Option<i32> {
    use windows_sys::Win32::System::Time::{GetTimeZoneInformation, TIME_ZONE_INFORMATION};
    let mut info = TIME_ZONE_INFORMATION {
        Bias: 0,
        StandardName: [0; 32],
        StandardDate: windows_sys::Win32::Foundation::SYSTEMTIME {
            wYear: 0,
            wMonth: 0,
            wDayOfWeek: 0,
            wDay: 0,
            wHour: 0,
            wMinute: 0,
            wSecond: 0,
            wMilliseconds: 0,
        },
        StandardBias: 0,
        DaylightName: [0; 32],
        DaylightDate: windows_sys::Win32::Foundation::SYSTEMTIME {
            wYear: 0,
            wMonth: 0,
            wDayOfWeek: 0,
            wDay: 0,
            wHour: 0,
            wMinute: 0,
            wSecond: 0,
            wMilliseconds: 0,
        },
        DaylightBias: 0,
    };
    // SAFETY: `info` is a writable TIME_ZONE_INFORMATION.
    let rc = unsafe { GetTimeZoneInformation(&mut info) };
    if rc == u32::MAX {
        return None;
    }
    // Bias is minutes west of UTC. An offset east of UTC is the opposite sign.
    Some(-i32::from(info.Bias) * 60)
}

#[cfg(not(any(unix, windows)))]
pub fn local_offset_seconds() -> Option<i32> {
    None
}

#[cfg(not(any(unix, windows)))]
pub fn volume_space(path: &Path) -> std::io::Result<VolumeSpace> {
    let _ = path;
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "volume space is not available on this platform",
    ))
}
