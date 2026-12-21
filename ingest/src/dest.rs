// SPDX-License-Identifier: Apache-2.0

//! The only module that creates, writes, renames, or removes files.
//!
//! A source archive is never passed here as something to modify. Callers
//! refuse a destination that resolves inside a [`crate::source::SourceRoot`]
//! before they ask this module to create a directory or a file.

use std::cell::Cell;
use std::fs::{self, File, OpenOptions};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::error::IngestError;

/// Which durability call last ran on this thread. Tests read it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)]
pub(crate) enum DirSyncKind {
    Unix = 1,
    /// `FlushFileBuffers` on a directory opened with `FILE_FLAG_BACKUP_SEMANTICS`.
    Flush = 2,
    /// `MoveFileExW` with `MOVEFILE_WRITE_THROUGH`.
    WriteThrough = 3,
}

thread_local! {
    static LAST_DIR_SYNC: Cell<u8> = const { Cell::new(0) };
}

fn note_dir_sync(kind: DirSyncKind) {
    LAST_DIR_SYNC.set(kind as u8);
}

static DIR_FLUSH_OK: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static DIR_WRITE_THROUGH_OK: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static DIR_SYNC_FAILED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn count(counter: &std::sync::atomic::AtomicU64) {
    counter.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

/// Directory durability counts for this process:
/// `(flushed, write_through, failed)`.
///
/// `flushed` is a directory flush that succeeded (`fsync` on Unix,
/// `FlushFileBuffers` on a write handle on Windows). `write_through` is a
/// rename that `MoveFileExW` committed with `MOVEFILE_WRITE_THROUGH`.
/// `failed` is a directory sync that returned an error. The bench prints these
/// and fails when `failed` is not zero.
pub fn dir_sync_counts() -> (u64, u64, u64) {
    use std::sync::atomic::Ordering::Relaxed;
    (
        DIR_FLUSH_OK.load(Relaxed),
        DIR_WRITE_THROUGH_OK.load(Relaxed),
        DIR_SYNC_FAILED.load(Relaxed),
    )
}

#[cfg(test)]
pub(crate) fn last_dir_sync() -> DirSyncKind {
    match LAST_DIR_SYNC.get() {
        1 => DirSyncKind::Unix,
        2 => DirSyncKind::Flush,
        3 => DirSyncKind::WriteThrough,
        other => panic!("directory sync was not recorded ({other})"),
    }
}

fn opened(path: &Path) -> PathBuf {
    crate::platform::io_path(path)
}

pub fn create_dir_all(path: &Path) -> Result<(), IngestError> {
    let opened = opened(path);
    match fs::create_dir_all(&opened) {
        Ok(()) => Ok(()),
        // Windows can deny CreateDirectory on a directory that already exists,
        // including the process temp root. The directory is there.
        Err(_) if opened.is_dir() || path.is_dir() => Ok(()),
        Err(err) => Err(IngestError::io(path, err)),
    }
}

pub fn create_file(path: &Path) -> Result<File, IngestError> {
    let opened = opened(path);
    File::create(&opened).map_err(|err| IngestError::io(path, err))
}

/// Write `bytes` to an open destination file. Callers stream a large upload
/// through this in fixed-size chunks so memory stays constant.
pub fn write_all(file: &mut File, path: &Path, bytes: &[u8]) -> Result<(), IngestError> {
    use std::io::Write;
    file.write_all(bytes)
        .map_err(|err| IngestError::io(path, err))
}

/// Link `from` onto `to` only when `to` does not exist.
///
/// An existing destination is left untouched. A link that cannot be made
/// because the two paths are on different volumes returns the I/O error so
/// the caller can copy into a new file instead.
pub fn hard_link_new(from: &Path, to: &Path) -> Result<(), IngestError> {
    if let Some(parent) = to.parent() {
        if !parent.as_os_str().is_empty() {
            create_dir_all(parent)?;
        }
    }
    fs::hard_link(opened(from), opened(to)).map_err(|err| IngestError::io(to, err))
}

pub fn open_new(path: &Path) -> Result<File, IngestError> {
    let opened = opened(path);
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&opened)
        .map_err(|err| IngestError::io(path, err))
}

pub fn open_append(path: &Path) -> Result<File, IngestError> {
    let opened = opened(path);
    OpenOptions::new()
        .create(true)
        .append(true)
        .open(&opened)
        .map_err(|err| IngestError::io(path, err))
}

/// Flush a file's bytes and metadata to stable storage.
///
/// This is `File::sync_all`, with one exception. On macOS that call is
/// `fcntl(F_FULLFSYNC)`, which a network filesystem such as an SMB share
/// answers with "operation not supported", so every copy to a share stopped at
/// its first log line. For that one answer the plain `fsync` is used instead:
/// it asks the server to commit the file, and the SHA-256 read-back still
/// proves the bytes. A warning is printed once. Any other error is returned.
pub fn sync_file(file: &File) -> std::io::Result<()> {
    sync_file_with(file, File::sync_all, cfg!(target_os = "macos"))
}

/// `sync_file` with the full-flush call and the platform choice passed in, so
/// the macOS network-share fallback can be tested on every platform.
fn sync_file_with(
    file: &File,
    full_sync: impl FnOnce(&File) -> std::io::Result<()>,
    macos: bool,
) -> std::io::Result<()> {
    match full_sync(file) {
        Err(err) if macos && full_flush_unsupported(&err) => {
            static WARNED: std::sync::Once = std::sync::Once::new();
            WARNED.call_once(|| {
                eprintln!("albumen: this destination has no full flush ({err}); using fsync");
            });
            albumen_win::fsync(file)
        }
        other => other,
    }
}

/// Open (creating if needed) a lock file in Albumen's data folder for reading
/// and writing. The file's contents are only a note for people and messages;
/// the lock itself is the OS advisory lock on the open handle.
pub fn open_lock_file(path: &Path) -> Result<File, IngestError> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            create_dir_all(parent)?;
        }
    }
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(opened(path))
        .map_err(|err| IngestError::io(path, err))
}

/// Replace the note inside a held lock file.
pub fn write_lock_note(file: &mut File, path: &Path, note: &str) -> Result<(), IngestError> {
    use std::io::{Seek, Write};
    let mut write = || -> std::io::Result<()> {
        file.set_len(0)?;
        file.seek(std::io::SeekFrom::Start(0))?;
        file.write_all(note.as_bytes())?;
        file.flush()
    };
    write().map_err(|err| IngestError::io(path, err))
}

/// Drop an incomplete last line left by a crash, so the next append starts
/// on a whole-line boundary. A missing file, an empty file, or a file that
/// already ends with a newline is left as it is.
///
/// Used for Albumen's own append-only JSONL shards in the data folder.
pub fn truncate_incomplete_line(path: &Path) -> Result<(), IngestError> {
    let opened_path = opened(path);
    let bytes = match fs::read(&opened_path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(IngestError::io(path, err)),
    };
    if bytes.is_empty() || bytes.last() == Some(&b'\n') {
        return Ok(());
    }
    let keep = bytes
        .iter()
        .rposition(|&b| b == b'\n')
        .map(|i| i + 1)
        .unwrap_or(0);
    let file = open_read_write(path)?;
    set_len(&file, path, keep as u64)?;
    sync_file(&file).map_err(|err| IngestError::io(path, err))?;
    Ok(())
}

/// Append one whole line after dropping a torn tail, then fsync.
///
/// A crash can leave at most one incomplete last line. Readers skip that
/// line; the next write cuts it off before appending, so a later record
/// never sits after a torn fragment.
pub fn append_complete_line(path: &Path, line: &str) -> Result<(), IngestError> {
    truncate_incomplete_line(path)?;
    append_line(path, line)
}

/// Append one line to a log beside a library. The line is fsynced.
///
/// An existing log is extended. It is not replaced and it is not removed.
pub fn append_line(path: &Path, line: &str) -> Result<(), IngestError> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            create_dir_all(parent)?;
        }
    }
    let mut file = open_append(path)?;
    let mut bytes = line.as_bytes().to_vec();
    if !line.ends_with('\n') {
        bytes.push(b'\n');
    }
    std::io::Write::write_all(&mut file, &bytes).map_err(|err| IngestError::io(path, err))?;
    sync_file(&file).map_err(|err| IngestError::io(path, err))?;
    drop(file);
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            sync_dir(parent)?;
        }
    }
    Ok(())
}

pub fn open_read_write(path: &Path) -> Result<File, IngestError> {
    let opened = opened(path);
    OpenOptions::new()
        .read(true)
        .write(true)
        .open(&opened)
        .map_err(|err| IngestError::io(path, err))
}

pub fn remove_file(path: &Path) -> Result<(), IngestError> {
    let opened = opened(path);
    fs::remove_file(&opened).map_err(|err| IngestError::io(path, err))
}

/// Remove an empty directory this process created. A directory that still
/// has entries is left in place and the error is returned.
pub fn remove_dir(path: &Path) -> Result<(), IngestError> {
    let opened = opened(path);
    fs::remove_dir(&opened).map_err(|err| IngestError::io(path, err))
}

pub fn remove_file_best_effort(path: &Path) {
    let _ = fs::remove_file(opened(path));
}

#[cfg(windows)]
pub fn rename(from: &Path, to: &Path) -> Result<(), IngestError> {
    rename_durable(from, to)
}

#[cfg(not(windows))]
pub fn rename(from: &Path, to: &Path) -> Result<(), IngestError> {
    let from_opened = opened(from);
    let to_opened = opened(to);
    fs::rename(&from_opened, &to_opened).map_err(|err| IngestError::io(to, err))
}

/// `file:stream` for one named NTFS stream. The file portion uses `\\?` when needed.
pub fn stream_path(file: &Path, stream: &str) -> PathBuf {
    let mut name = opened(file).into_os_string();
    name.push(":");
    name.push(stream);
    PathBuf::from(name)
}

pub fn open_stream(file: &Path, stream: &str) -> Result<File, IngestError> {
    let path = stream_path(file, stream);
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .map_err(|err| IngestError::io(path, err))
}

pub fn remove_stream(file: &Path, stream: &str) {
    let _ = fs::remove_file(stream_path(file, stream));
}

pub fn set_len(file: &File, path: &Path, len: u64) -> Result<(), IngestError> {
    file.set_len(len).map_err(|err| IngestError::io(path, err))
}

/// Make a directory entry durable after a create or a rename into `path`.
///
/// Unix opens the directory and `fsync`s it. A failure is returned.
///
/// Windows will not open a directory with ordinary `File::open` (access
/// denied). Two calls are tried, in order:
///
/// 1. Open the directory with `FILE_FLAG_BACKUP_SEMANTICS` and call
///    `FlushFileBuffers` (`File::sync_all`).
/// 2. `MoveFileExW(path, path, MOVEFILE_WRITE_THROUGH)`, which asks the
///    filesystem to flush that metadata. This does not replace the directory.
///
/// If both fail, a warning is logged and the function returns success. The
/// file rename or create has already landed; durability is the part that
/// could not be confirmed. Callers that rename use
/// [`rename`], which tries `MoveFileExW` with `MOVEFILE_REPLACE_EXISTING |
/// MOVEFILE_WRITE_THROUGH` first and only then this flush.
#[cfg(windows)]
pub fn sync_dir(path: &Path) -> Result<(), IngestError> {
    sync_dir_windows(path)
}

#[cfg(not(windows))]
pub fn sync_dir(path: &Path) -> Result<(), IngestError> {
    let synced = File::open(opened(path)).and_then(|dir| sync_file(&dir));
    if let Err(err) = synced {
        count(&DIR_SYNC_FAILED);
        return Err(IngestError::io(path, err));
    }
    count(&DIR_FLUSH_OK);
    note_dir_sync(DirSyncKind::Unix);
    Ok(())
}

#[cfg(windows)]
fn sync_dir_windows(path: &Path) -> Result<(), IngestError> {
    // `FlushFileBuffers` needs a handle with GENERIC_WRITE, and a directory
    // opens only with FILE_FLAG_BACKUP_SEMANTICS. A failure is an error: the
    // directory entry is not known to be durable.
    match flush_dir(&opened(path)) {
        Ok(()) => {
            count(&DIR_FLUSH_OK);
            note_dir_sync(DirSyncKind::Flush);
            Ok(())
        }
        // An SMB share answers a directory flush with ERROR_INVALID_FUNCTION (1) or
        // ERROR_NOT_SUPPORTED (50): the filesystem has no directory flush. File
        // data is still synced with sync_all and renames use write-through.
        Err(err) if matches!(err.raw_os_error(), Some(1) | Some(50)) => {
            static WARNED: std::sync::Once = std::sync::Once::new();
            WARNED.call_once(|| {
                eprintln!("albumen: this destination has no directory flush ({err}); file data is still synced");
            });
            Ok(())
        }
        Err(err) => {
            count(&DIR_SYNC_FAILED);
            Err(IngestError::io(path, err))
        }
    }
}

#[cfg(windows)]
fn rename_durable(from: &Path, to: &Path) -> Result<(), IngestError> {
    // `MOVEFILE_WRITE_THROUGH` does not return until the move is flushed to
    // disk. If that call fails, the rename uses `fs::rename`, and the parent
    // directory is then flushed through a write handle. A failed flush is an
    // error.
    let from_opened = opened(from);
    let to_opened = opened(to);
    let flags = albumen_win::MOVEFILE_REPLACE_EXISTING | albumen_win::MOVEFILE_WRITE_THROUGH;
    if albumen_win::move_file_ex(&from_opened, &to_opened, flags).is_ok() {
        count(&DIR_WRITE_THROUGH_OK);
        note_dir_sync(DirSyncKind::WriteThrough);
        return Ok(());
    }
    fs::rename(&from_opened, &to_opened).map_err(|err| IngestError::io(to, err))?;
    let parent = to
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    sync_dir_windows(parent)
}

#[cfg(windows)]
const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;

#[cfg(windows)]
fn flush_dir(path: &Path) -> Result<(), std::io::Error> {
    use std::os::windows::fs::OpenOptionsExt;
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)?;
    // `sync_all` is `FlushFileBuffers` on Windows.
    file.sync_all()
}

static ATOMIC_TMP_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Write `bytes` to `path` atomically via a temp file in the same directory,
/// fsync, rename, and parent directory sync.
///
/// Used for Albumen's own config files in the data folder. Never called on a
/// user photo folder.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), IngestError> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    create_dir_all(parent)?;
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("config");
    let seq = ATOMIC_TMP_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = parent.join(format!(".{name}.tmp.{}.{seq}", std::process::id()));
    let write_res = (|| -> Result<(), IngestError> {
        let mut file = open_new(&tmp)?;
        std::io::Write::write_all(&mut file, bytes).map_err(|err| IngestError::io(&tmp, err))?;
        sync_file(&file).map_err(|err| IngestError::io(&tmp, err))?;
        drop(file);
        rename(&tmp, path)?;
        #[cfg(not(windows))]
        sync_dir(parent)?;
        Ok(())
    })();
    if write_res.is_err() {
        remove_file_best_effort(&tmp);
    }
    write_res
}

/// Write a new file and, on Unix, restrict it to the owner.
///
/// Used for a family signing key that lives outside the library. An existing
/// path is left untouched.
pub fn write_private(path: &Path, bytes: &[u8]) -> Result<(), IngestError> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            create_dir_all(parent)?;
        }
    }
    let mut file = open_new(path)?;
    std::io::Write::write_all(&mut file, bytes).map_err(|err| IngestError::io(path, err))?;
    sync_file(&file).map_err(|err| IngestError::io(path, err))?;
    drop(file);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = fs::metadata(path)
            .map_err(|err| IngestError::io(path, err))?
            .permissions();
        permissions.set_mode(0o600);
        fs::set_permissions(path, permissions).map_err(|err| IngestError::io(path, err))?;
    }
    Ok(())
}

/// Set the modification time on a file this process already has open.
///
/// This does not fsync. The caller fsyncs that same handle so the bytes and
/// the time become durable together, before the file is reported stored.
pub fn set_mtime_on(file: &File, path: &Path, mtime: SystemTime) -> Result<(), IngestError> {
    file.set_times(std::fs::FileTimes::new().set_modified(mtime))
        .map_err(|err| IngestError::io(path, err))
}

/// Publish `from` as `to` without replacing an existing file.
///
/// `hard_link` fails when `to` is already there, so the existing bytes stay.
/// After the link lands, `from` is removed. Both names are on one volume;
/// import staging uses this for a partial in the destination folder.
pub fn publish_noreplace(from: &Path, to: &Path) -> Result<(), IngestError> {
    let from_opened = opened(from);
    let to_opened = opened(to);
    match fs::hard_link(&from_opened, &to_opened) {
        Ok(()) => {}
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
            let filename = to
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("")
                .to_string();
            return Err(IngestError::AlreadyExists {
                filename,
                destination: to.display().to_string(),
            });
        }
        Err(err) if link_unsupported(&err) => publish_by_rename(from, to)?,
        Err(err) => return Err(IngestError::io(to, err)),
    }
    if from.exists() {
        remove_file(from)?;
    }
    if let Some(parent) = to.parent().filter(|parent| !parent.as_os_str().is_empty()) {
        sync_dir(parent)?;
    }
    Ok(())
}

/// macOS answers `F_FULLFSYNC` with `ENOTTY` (25) or `ENOTSUP` (45) on a
/// filesystem that has no full flush, such as an SMB share.
fn full_flush_unsupported(err: &std::io::Error) -> bool {
    matches!(err.raw_os_error(), Some(25) | Some(45))
}

/// A filesystem that has no hard links answers `hard_link` with "operation not
/// supported" (an SMB share mounted on macOS, for one).
fn link_unsupported(err: &std::io::Error) -> bool {
    err.kind() == std::io::ErrorKind::Unsupported
        || (cfg!(target_os = "macos") && err.raw_os_error() == Some(45))
        || (cfg!(target_os = "linux") && err.raw_os_error() == Some(95))
}

/// The no-replace publish for a filesystem without hard links: refuse when `to`
/// is already there, then rename `from` onto it. Unlike a link this is two
/// steps, so it is for the single writer that an archive destination has.
fn publish_by_rename(from: &Path, to: &Path) -> Result<(), IngestError> {
    if fs::symlink_metadata(opened(to)).is_ok() {
        let filename = to
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("")
            .to_string();
        return Err(IngestError::AlreadyExists {
            filename,
            destination: to.display().to_string(),
        });
    }
    fs::rename(opened(from), opened(to)).map_err(|err| IngestError::io(to, err))
}

/// Set the modification time and fsync that file once.
///
/// The `sync_all` commits the time and any bytes still dirty for this inode.
pub fn set_mtime(path: &Path, mtime: SystemTime) -> Result<(), IngestError> {
    let opened = opened(path);
    let file = OpenOptions::new()
        .write(true)
        .open(&opened)
        .map_err(|err| IngestError::io(path, err))?;
    set_mtime_on(&file, path, mtime)?;
    sync_file(&file).map_err(|err| IngestError::io(path, err))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{last_dir_sync, publish_by_rename, sync_dir, sync_file, DirSyncKind};
    use crate::test_support::Tmp;
    use std::fs;
    use std::io::Write;

    #[test]
    fn sync_file_flushes_a_file_on_a_local_disk() {
        let tmp = Tmp::new();
        let mut file = fs::File::create(tmp.path().join("a.bin")).unwrap();
        file.write_all(b"synthetic").unwrap();
        sync_file(&file).unwrap();
    }

    #[test]
    fn directory_sync_runs_on_this_platform() {
        let tmp = Tmp::new();
        let dir = tmp.path().join("library");
        fs::create_dir(&dir).unwrap();
        sync_dir(&dir).unwrap();
        #[cfg(windows)]
        {
            let kind = last_dir_sync();
            assert_eq!(
                kind,
                DirSyncKind::Flush,
                "windows directory sync did not flush through a write handle"
            );
        }
        #[cfg(not(windows))]
        assert_eq!(last_dir_sync(), DirSyncKind::Unix);
    }

    #[test]
    fn a_directory_flush_never_fails_and_is_counted() {
        let tmp = Tmp::new();
        let dir = tmp.path().join("library");
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("photo.jpg"), b"bytes").unwrap();
        let (flushed_before, _, _) = super::dir_sync_counts();
        for _ in 0..3 {
            sync_dir(&dir).expect("directory flush returned an error");
        }
        let (flushed, _, _) = super::dir_sync_counts();
        assert!(flushed >= flushed_before + 3, "flushes were not counted");
    }

    #[test]
    fn publish_by_rename_refuses_an_existing_name_and_moves_a_new_one() {
        let tmp = Tmp::new();
        let from = tmp.path().join("from.part");
        let taken = tmp.path().join("taken.jpg");
        let fresh = tmp.path().join("fresh.jpg");
        fs::write(&from, b"new-bytes").unwrap();
        fs::write(&taken, b"already-there").unwrap();
        let err = publish_by_rename(&from, &taken).unwrap_err();
        assert!(
            matches!(err, crate::IngestError::AlreadyExists { .. }),
            "{err}"
        );
        assert_eq!(fs::read(&taken).unwrap(), b"already-there");
        assert_eq!(fs::read(&from).unwrap(), b"new-bytes");
        publish_by_rename(&from, &fresh).unwrap();
        assert_eq!(fs::read(&fresh).unwrap(), b"new-bytes");
        assert!(!from.exists());
    }

    #[test]
    fn publish_noreplace_leaves_an_existing_file() {
        let tmp = Tmp::new();
        let from = tmp.path().join("from.jpg");
        let to = tmp.path().join("to.jpg");
        fs::write(&to, b"already-there").unwrap();
        fs::write(&from, b"new-bytes").unwrap();
        let err = super::publish_noreplace(&from, &to).unwrap_err();
        assert!(
            matches!(err, crate::IngestError::AlreadyExists { .. }),
            "{err}"
        );
        let message = err.to_string();
        assert!(message.contains("to.jpg"), "{message}");
        assert!(message.contains("refusing to overwrite"), "{message}");
        assert_eq!(fs::read(&to).unwrap(), b"already-there");
        assert_eq!(fs::read(&from).unwrap(), b"new-bytes");
    }

    #[test]
    fn publish_noreplace_links_a_new_name() {
        let tmp = Tmp::new();
        let from = tmp.path().join(".photo.jpg.albumen-partial-0123abcd");
        let to = tmp.path().join("photo.jpg");
        fs::write(&from, b"verified-bytes").unwrap();
        super::publish_noreplace(&from, &to).unwrap();
        assert_eq!(fs::read(&to).unwrap(), b"verified-bytes");
        assert!(!from.exists());
    }

    #[test]
    fn a_missing_directory_is_an_error_and_counted_as_failed() {
        let tmp = Tmp::new();
        let (_, _, failed_before) = super::dir_sync_counts();
        assert!(sync_dir(&tmp.path().join("missing")).is_err());
        let (_, _, failed) = super::dir_sync_counts();
        assert!(failed > failed_before);
    }

    fn names_in(dir: &std::path::Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn truncate_incomplete_line_drops_a_torn_tail_and_leaves_whole_lines() {
        let tmp = Tmp::new();
        let path = tmp.path().join("shard.jsonl");
        fs::write(&path, b"{\"ok\":1}\n{\"torn").unwrap();
        super::truncate_incomplete_line(&path).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"{\"ok\":1}\n");
        super::append_complete_line(&path, "{\"ok\":2}").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"{\"ok\":1}\n{\"ok\":2}\n");
        super::truncate_incomplete_line(&path).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"{\"ok\":1}\n{\"ok\":2}\n");
        super::truncate_incomplete_line(&tmp.path().join("missing.jsonl")).unwrap();
    }

    #[test]
    fn write_atomic_creates_parents_writes_exact_bytes_and_replaces_cleanly() {
        let tmp = Tmp::new();
        let path = tmp
            .path()
            .join("data")
            .join("archives")
            .join("location.json");
        super::write_atomic(&path, b"{\"first\":true}").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"{\"first\":true}");
        assert_eq!(names_in(path.parent().unwrap()), vec!["location.json"]);

        super::write_atomic(&path, b"{}").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"{}");
        super::write_atomic(&path, b"a longer replacement body").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"a longer replacement body");
        assert_eq!(
            names_in(path.parent().unwrap()),
            vec!["location.json"],
            "a temp file was left behind"
        );
    }

    #[test]
    fn write_atomic_leaves_no_temp_file_when_the_target_is_a_directory() {
        let tmp = Tmp::new();
        let path = tmp.path().join("occupied");
        fs::create_dir(&path).unwrap();
        assert!(super::write_atomic(&path, b"bytes").is_err());
        assert!(path.is_dir(), "the existing directory must stay");
        assert_eq!(
            names_in(tmp.path()),
            vec!["occupied"],
            "a temp file was left behind"
        );
    }

    #[test]
    fn publish_by_rename_refuses_a_dangling_or_existing_target() {
        let tmp = Tmp::new();
        let from = tmp.path().join("staged.part");
        fs::write(&from, b"new-bytes").unwrap();
        let taken = tmp.path().join("taken.jpg");
        fs::write(&taken, b"already-there").unwrap();
        let err = publish_by_rename(&from, &taken).unwrap_err();
        assert!(
            matches!(err, crate::IngestError::AlreadyExists { .. }),
            "{err}"
        );
        assert_eq!(fs::read(&taken).unwrap(), b"already-there");
        assert_eq!(fs::read(&from).unwrap(), b"new-bytes");
    }

    #[test]
    fn publish_noreplace_fallback_refuses_an_existing_file_and_moves_a_new_one() {
        // What publish_noreplace does when hard links are unsupported (an SMB
        // share mounted on macOS): the rename fallback.
        assert!(super::link_unsupported(&std::io::Error::from(
            std::io::ErrorKind::Unsupported
        )));
        #[cfg(target_os = "linux")]
        assert!(super::link_unsupported(&std::io::Error::from_raw_os_error(
            95
        )));
        #[cfg(target_os = "macos")]
        assert!(super::link_unsupported(&std::io::Error::from_raw_os_error(
            45
        )));
        assert!(!super::link_unsupported(&std::io::Error::from(
            std::io::ErrorKind::PermissionDenied
        )));

        let tmp = Tmp::new();
        let from = tmp.path().join(".photo.jpg.albumen-partial-0123abcd");
        let taken = tmp.path().join("taken.jpg");
        let fresh = tmp.path().join("fresh.jpg");
        fs::write(&from, b"verified-bytes").unwrap();
        fs::write(&taken, b"already-there").unwrap();
        let err = publish_by_rename(&from, &taken).unwrap_err();
        assert!(
            matches!(err, crate::IngestError::AlreadyExists { .. }),
            "{err}"
        );
        assert_eq!(fs::read(&taken).unwrap(), b"already-there");
        publish_by_rename(&from, &fresh).unwrap();
        assert_eq!(fs::read(&fresh).unwrap(), b"verified-bytes");
        assert!(!from.exists());
    }

    #[test]
    fn sync_file_falls_back_to_fsync_only_for_macos_unsupported_full_flush() {
        let tmp = Tmp::new();
        let mut file = fs::File::create(tmp.path().join("share.bin")).unwrap();
        file.write_all(b"synthetic").unwrap();

        // macOS on a share: ENOTSUP and ENOTTY fall back to plain fsync.
        for code in [45, 25] {
            super::sync_file_with(
                &file,
                |_| Err(std::io::Error::from_raw_os_error(code)),
                true,
            )
            .unwrap_or_else(|err| panic!("fallback fsync failed for {code}: {err}"));
        }
        // The same codes off macOS are returned, not hidden.
        let err =
            super::sync_file_with(&file, |_| Err(std::io::Error::from_raw_os_error(45)), false)
                .unwrap_err();
        assert_eq!(err.raw_os_error(), Some(45));
        // Any other macOS error is returned.
        let err = super::sync_file_with(
            &file,
            |_| Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied)),
            true,
        )
        .unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);
        // A successful full flush is used as is.
        super::sync_file_with(&file, fs::File::sync_all, true).unwrap();
        sync_file(&file).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn windows_rename_uses_write_through_or_flush() {
        use super::rename;
        let tmp = Tmp::new();
        let from = tmp.path().join("from.txt");
        let to = tmp.path().join("to.txt");
        fs::write(&from, b"durable").unwrap();
        rename(&from, &to).unwrap();
        assert_eq!(fs::read(&to).unwrap(), b"durable");
        let kind = last_dir_sync();
        assert!(
            kind == DirSyncKind::WriteThrough || kind == DirSyncKind::Flush,
            "windows rename did not use MoveFileExW write-through or FlushFileBuffers: {kind:?}"
        );
    }
}
