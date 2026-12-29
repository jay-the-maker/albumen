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

#[cfg(not(any(unix, windows)))]
pub fn volume_space(path: &Path) -> std::io::Result<VolumeSpace> {
    let _ = path;
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "volume space is not available on this platform",
    ))
}

/// Whether this process may create a file in the directory `path`.
///
/// The folder's security descriptor is read and checked against this
/// process's token for the right to add a file. Nothing is opened for writing
/// and nothing is created. If that check cannot be made, the folder is opened
/// with the right to add a file and closed again instead.
#[cfg(windows)]
pub fn directory_accepts_new_files(path: &Path) -> std::io::Result<bool> {
    if let Some(allowed) = access_check_add_file(path) {
        return Ok(allowed);
    }
    open_for_add_file(path)
}

#[cfg(windows)]
fn open_for_add_file(path: &Path) -> std::io::Result<bool> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_ADD_FILE: u32 = 0x0002;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    match std::fs::OpenOptions::new()
        .access_mode(FILE_ADD_FILE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)
    {
        Ok(_dir) => Ok(true),
        Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => Ok(false),
        Err(err) => Err(err),
    }
}

/// `Some(false)` when the ACL denies adding a file, `Some(true)` when it allows
/// it, and `None` when the check could not be made.
#[cfg(windows)]
fn access_check_add_file(path: &Path) -> Option<bool> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{CloseHandle, LocalFree, HANDLE};
    use windows_sys::Win32::Security::Authorization::{GetNamedSecurityInfoW, SE_FILE_OBJECT};
    use windows_sys::Win32::Security::{
        AccessCheck, DuplicateToken, SecurityImpersonation, DACL_SECURITY_INFORMATION,
        GENERIC_MAPPING, GROUP_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION, PRIVILEGE_SET,
        TOKEN_DUPLICATE, TOKEN_QUERY,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    const FILE_ADD_FILE: u32 = 0x0002;
    let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    wide.push(0);

    let mut descriptor = std::ptr::null_mut();
    let read = unsafe {
        GetNamedSecurityInfoW(
            wide.as_ptr(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | GROUP_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut descriptor,
        )
    };
    if read != 0 || descriptor.is_null() {
        return None;
    }

    let mut result = None;
    let mut process_token: HANDLE = std::ptr::null_mut();
    let opened = unsafe {
        OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_DUPLICATE | TOKEN_QUERY,
            &mut process_token,
        )
    };
    if opened != 0 {
        let mut impersonation: HANDLE = std::ptr::null_mut();
        let duplicated =
            unsafe { DuplicateToken(process_token, SecurityImpersonation, &mut impersonation) };
        if duplicated != 0 {
            let mapping = GENERIC_MAPPING {
                GenericRead: 0x0012_0089,
                GenericWrite: 0x0012_0116,
                GenericExecute: 0x0012_00A0,
                GenericAll: 0x001F_01FF,
            };
            let mut privileges = [0u8; 1024];
            let mut privileges_len = privileges.len() as u32;
            let mut granted = 0u32;
            let mut status = 0;
            let checked = unsafe {
                AccessCheck(
                    descriptor,
                    impersonation,
                    FILE_ADD_FILE,
                    &mapping,
                    privileges.as_mut_ptr() as *mut PRIVILEGE_SET,
                    &mut privileges_len,
                    &mut granted,
                    &mut status,
                )
            };
            if checked != 0 {
                result = Some(status != 0);
            }
            unsafe {
                CloseHandle(impersonation);
            }
        }
        unsafe {
            CloseHandle(process_token);
        }
    }
    unsafe {
        LocalFree(descriptor);
    }
    result
}

/// Whether the volume that holds `path` is mounted read-only.
#[cfg(windows)]
pub fn volume_is_read_only(path: &Path) -> std::io::Result<bool> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{GetVolumeInformationW, GetVolumePathNameW};
    const FILE_READ_ONLY_VOLUME: u32 = 0x0008_0000;
    let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    wide.push(0);
    let mut volume = vec![0u16; 32768];
    let named =
        unsafe { GetVolumePathNameW(wide.as_ptr(), volume.as_mut_ptr(), volume.len() as u32) };
    if named == 0 {
        return Err(std::io::Error::last_os_error());
    }
    let mut flags = 0u32;
    let ok = unsafe {
        GetVolumeInformationW(
            volume.as_ptr(),
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut flags,
            std::ptr::null_mut(),
            0,
        )
    };
    if ok == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(flags & FILE_READ_ONLY_VOLUME != 0)
}

/// Volume serial number of the volume that holds `path`.
#[cfg(windows)]
pub fn volume_serial_number(path: &Path) -> std::io::Result<u64> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{GetVolumeInformationW, GetVolumePathNameW};

    let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    wide.push(0);
    let mut volume = vec![0u16; 32768];
    let named =
        unsafe { GetVolumePathNameW(wide.as_ptr(), volume.as_mut_ptr(), volume.len() as u32) };
    if named == 0 {
        return Err(std::io::Error::last_os_error());
    }
    let mut serial = 0u32;
    let ok = unsafe {
        GetVolumeInformationW(
            volume.as_ptr(),
            std::ptr::null_mut(),
            0,
            &mut serial,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            0,
        )
    };
    if ok == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(u64::from(serial))
}

/// Volume serial number of the volume that holds `path`.
#[cfg(not(windows))]
pub fn volume_serial_number(path: &Path) -> std::io::Result<u64> {
    let _ = path;
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "volume serial number is not available on this platform",
    ))
}

/// Package family name of the calling process, from `GetCurrentPackageFamilyName`.
///
/// `None` when the process has no package identity, which is every process
/// started from the plain binaries or the release archive. A process started
/// from an installed MSIX package, including a child it starts from inside the
/// package, returns `Some(family)`.
#[cfg(windows)]
pub fn package_family_name() -> Option<String> {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::Foundation::{APPMODEL_ERROR_NO_PACKAGE, ERROR_INSUFFICIENT_BUFFER};
    use windows_sys::Win32::Storage::Packaging::Appx::GetCurrentPackageFamilyName;

    let mut len: u32 = 0;
    let first = unsafe { GetCurrentPackageFamilyName(&mut len, std::ptr::null_mut()) };
    if first == APPMODEL_ERROR_NO_PACKAGE || first != ERROR_INSUFFICIENT_BUFFER || len == 0 {
        return None;
    }
    let mut buf = vec![0u16; len as usize];
    let second = unsafe { GetCurrentPackageFamilyName(&mut len, buf.as_mut_ptr()) };
    if second != 0 {
        return None;
    }
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Some(
        OsString::from_wide(&buf[..end])
            .to_string_lossy()
            .into_owned(),
    )
}

/// Package family name of the calling process. Only Windows has packages.
#[cfg(not(windows))]
pub fn package_family_name() -> Option<String> {
    None
}
