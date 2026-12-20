// SPDX-License-Identifier: Apache-2.0

//! One Albumen instance per library data folder.
//!
//! [`LibraryLock::acquire`] takes an OS advisory lock on
//! `<data_dir>/albumen.lock`. The operating system drops that lock when the
//! process exits, even after a crash or a force quit, so a stale lock file
//! never blocks the next launch. The lock file lives only in Albumen's data
//! folder and is never removed; nothing is written into photo folders.

use std::collections::HashSet;
use std::fs::{File, TryLockError};
use std::io::{Read, Seek};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::dest;
use crate::error::IngestError;

/// Name of the lock file inside the library data folder.
pub const LOCK_FILE: &str = "albumen.lock";

/// Data folders this process holds right now. Advisory locks belong to a
/// process on some systems, so a second open in the same process could
/// succeed there; this keeps the answer the same on every platform.
fn held_here() -> &'static Mutex<HashSet<PathBuf>> {
    static HELD: OnceLock<Mutex<HashSet<PathBuf>>> = OnceLock::new();
    HELD.get_or_init(|| Mutex::new(HashSet::new()))
}

/// A held single-instance lock. Dropping it releases the lock.
#[derive(Debug)]
pub struct LibraryLock {
    file: File,
    key: PathBuf,
    path: PathBuf,
}

/// Why a library data folder could not be locked.
#[derive(Debug)]
pub enum LibraryLockError {
    /// Another Albumen instance holds this library data folder.
    InUse {
        data_dir: PathBuf,
        holder_pid: Option<u32>,
    },
    Io(Box<IngestError>),
}

impl std::fmt::Display for LibraryLockError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InUse {
                data_dir,
                holder_pid: Some(pid),
            } => write!(
                f,
                "another Albumen instance (process {pid}) is already using the library data folder {}; close it and try again",
                data_dir.display()
            ),
            Self::InUse {
                data_dir,
                holder_pid: None,
            } => write!(
                f,
                "another Albumen instance is already using the library data folder {}; close it and try again",
                data_dir.display()
            ),
            Self::Io(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for LibraryLockError {}

impl From<IngestError> for LibraryLockError {
    fn from(err: IngestError) -> Self {
        Self::Io(Box::new(err))
    }
}

impl LibraryLock {
    /// Lock `data_dir` for this process, creating the folder if needed.
    pub fn acquire(data_dir: &Path) -> Result<Self, LibraryLockError> {
        dest::create_dir_all(data_dir)?;
        let key = std::fs::canonicalize(data_dir).unwrap_or_else(|_| data_dir.to_path_buf());
        let path = data_dir.join(LOCK_FILE);
        {
            let mut held = held_here().lock().unwrap_or_else(|e| e.into_inner());
            if held.contains(&key) {
                return Err(in_use(data_dir, &path));
            }
            held.insert(key.clone());
        }
        let mut guard = Reservation {
            key: Some(key.clone()),
        };
        let mut file = dest::open_lock_file(&path)?;
        match file.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => return Err(in_use(data_dir, &path)),
            Err(TryLockError::Error(err)) => {
                return Err(LibraryLockError::Io(Box::new(IngestError::io(&path, err))))
            }
        }
        let started = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let note = format!("pid={}\nstarted_unix={started}\n", std::process::id());
        dest::write_lock_note(&mut file, &path, &note)?;
        guard.key = None;
        Ok(Self { file, key, path })
    }

    /// The lock file this lock holds.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for LibraryLock {
    fn drop(&mut self) {
        let _ = self.file.unlock();
        held_here()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.key);
    }
}

/// Removes the in-process reservation if acquiring fails part way.
struct Reservation {
    key: Option<PathBuf>,
}

impl Drop for Reservation {
    fn drop(&mut self) {
        if let Some(key) = self.key.take() {
            held_here()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&key);
        }
    }
}

fn in_use(data_dir: &Path, path: &Path) -> LibraryLockError {
    LibraryLockError::InUse {
        data_dir: data_dir.to_path_buf(),
        holder_pid: read_holder_pid(path),
    }
}

/// Read the PID the holder wrote. Opens read-only and takes no lock.
fn read_holder_pid(path: &Path) -> Option<u32> {
    let mut file = File::open(path).ok()?;
    let _ = file.seek(std::io::SeekFrom::Start(0));
    let mut text = String::new();
    file.take(256).read_to_string(&mut text).ok()?;
    text.lines()
        .find_map(|line| line.strip_prefix("pid="))
        .and_then(|pid| pid.trim().parse().ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::Tmp;

    #[test]
    fn acquire_succeeds_and_records_the_pid() {
        let tmp = Tmp::new();
        let data = tmp.path().join("library-data");
        let lock = LibraryLock::acquire(&data).unwrap();
        assert_eq!(lock.path(), data.join(LOCK_FILE));
        let note = std::fs::read_to_string(data.join(LOCK_FILE)).unwrap();
        assert!(
            note.contains(&format!("pid={}", std::process::id())),
            "{note}"
        );
        assert!(note.contains("started_unix="), "{note}");
    }

    #[test]
    fn second_acquire_on_the_same_folder_fails_with_a_clear_error() {
        let tmp = Tmp::new();
        let data = tmp.path().join("library-data");
        let first = LibraryLock::acquire(&data).unwrap();
        let err = LibraryLock::acquire(&data).unwrap_err();
        assert!(matches!(err, LibraryLockError::InUse { .. }), "{err}");
        let message = err.to_string();
        assert!(message.contains("another Albumen instance"), "{message}");
        assert!(
            message.contains(&format!("process {}", std::process::id())),
            "{message}"
        );
        drop(first);
    }

    #[test]
    fn dropping_the_lock_lets_the_next_acquire_succeed() {
        let tmp = Tmp::new();
        let data = tmp.path().join("library-data");
        let first = LibraryLock::acquire(&data).unwrap();
        drop(first);
        let second = LibraryLock::acquire(&data).expect("released lock can be taken again");
        drop(second);
        // A leftover lock file from an earlier run is not a held lock.
        assert!(data.join(LOCK_FILE).exists());
        LibraryLock::acquire(&data).expect("a stale lock file does not block");
    }

    #[test]
    fn two_data_folders_lock_independently() {
        let tmp = Tmp::new();
        let a = LibraryLock::acquire(&tmp.path().join("a")).unwrap();
        let b = LibraryLock::acquire(&tmp.path().join("b")).unwrap();
        assert!(LibraryLock::acquire(&tmp.path().join("a")).is_err());
        assert!(LibraryLock::acquire(&tmp.path().join("b")).is_err());
        drop(a);
        drop(b);
    }

    /// A separate process holding the lock is refused, and the lock is freed
    /// when that process is killed, the crash-safety property.
    #[cfg(unix)]
    #[test]
    fn another_process_is_refused_and_a_killed_holder_releases_the_lock() {
        use std::io::BufRead;
        let tmp = Tmp::new();
        let data = tmp.path().join("library-data");
        std::fs::create_dir_all(&data).unwrap();
        let exe = std::env::current_exe().unwrap();
        let mut child = std::process::Command::new(exe)
            .args([
                "--exact",
                "library_lock::tests::hold_lock_for_parent",
                "--nocapture",
            ])
            .env("ALBUMEN_TEST_HOLD_LOCK", &data)
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut lines = std::io::BufReader::new(child.stdout.take().unwrap()).lines();
        let mut held = false;
        for line in lines.by_ref() {
            if line.unwrap().contains("HOLDING") {
                held = true;
                break;
            }
        }
        assert!(held, "child never took the lock");
        let err = LibraryLock::acquire(&data).unwrap_err();
        assert!(
            matches!(err, LibraryLockError::InUse { holder_pid: Some(pid), .. } if pid == child.id()),
            "{err}"
        );
        child.kill().unwrap();
        child.wait().unwrap();
        let lock = LibraryLock::acquire(&data).expect("a killed holder releases the lock");
        drop(lock);
    }

    /// Helper for the cross-process test. Does nothing unless asked.
    #[cfg(unix)]
    #[test]
    fn hold_lock_for_parent() {
        let Some(data) = std::env::var_os("ALBUMEN_TEST_HOLD_LOCK") else {
            return;
        };
        let _lock = LibraryLock::acquire(Path::new(&data)).unwrap();
        println!("HOLDING");
        use std::io::Write;
        std::io::stdout().flush().unwrap();
        std::thread::sleep(std::time::Duration::from_secs(60));
    }
}
