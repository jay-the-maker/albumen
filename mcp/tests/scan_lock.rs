// SPDX-License-Identifier: Apache-2.0

//! One scan holds `scan/scan.lock`. The next scan waits until that holder is gone.

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use albumen_mcp::library_scan::{LockError, ScanLock, BUSY_LOG, STDIN_CLOSED};

#[test]
fn a_second_scanner_leaves_the_lock_and_writes_nothing() {
    let (dir, home, library) = fixture(1);
    let held = ScanLock::try_acquire(&home).unwrap();
    match ScanLock::try_acquire(&home) {
        Err(LockError::Busy) => {}
        Err(err) => panic!("lock failed: {err:?}"),
        Ok(_) => panic!("same process took the lock twice"),
    }
    let before = fs::read(library.join("p0.jpg")).unwrap();
    let output = scan_holding_stdin(&home, &library);
    let err = output.stderr;
    assert!(output.status.success(), "{err}");
    assert!(err.contains(BUSY_LOG), "{err}");
    assert_quiet(&home);
    assert_eq!(fs::read(library.join("p0.jpg")).unwrap(), before);
    drop(held);
    let _ = dir;
}

#[test]
fn a_killed_holders_lock_can_be_taken_again() {
    if std::env::var("ALBUMEN_LOCK_HOLD").ok().as_deref() == Some("1") {
        let home = PathBuf::from(std::env::var("ALBUMEN_LOCK_HOME").unwrap());
        let lock = ScanLock::try_acquire(&home).unwrap();
        fs::write(home.join("held"), b"1").unwrap();
        let _ = std::io::stdout().flush();
        std::thread::park_timeout(Duration::from_secs(60));
        drop(lock);
        return;
    }

    let (dir, home, library) = fixture(1);
    let child = Command::new(std::env::current_exe().unwrap())
        .arg("a_killed_holders_lock_can_be_taken_again")
        .arg("--exact")
        .env("ALBUMEN_LOCK_HOLD", "1")
        .env("ALBUMEN_LOCK_HOME", &home)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut reap = Reap(Some(child));
    let child = reap.0.as_mut().unwrap();
    let start = Instant::now();
    while !home.join("held").is_file() {
        if start.elapsed() > Duration::from_secs(5) {
            panic!("holder did not take the lock");
        }
        if let Some(status) = child.try_wait().unwrap() {
            panic!("holder exited before the kill: {status}");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    child.kill().unwrap();
    let status = child.wait().unwrap();
    reap.0 = None;
    assert!(!status.success(), "a killed holder should not exit 0");
    let again = ScanLock::try_acquire(&home);
    assert!(again.is_ok(), "stale lock file blocked the next scan");
    drop(again);

    let output = scan_holding_stdin(&home, &library);
    let err = output.stderr;
    assert!(output.status.success(), "{err}");
    assert!(!err.contains(BUSY_LOG), "{err}");
    assert!(
        checkpoint_path(&home, &library).is_file(),
        "scan did not checkpoint: {err}"
    );
    let _ = dir;
}

/// A discarded stdin is not a parent quitting. `/dev/null` stays open for
/// the whole scan, on macOS and on Linux.
#[test]
fn a_discarded_stdin_still_scans() {
    let (dir, home, library) = fixture(1);
    let output = Command::new(env!("CARGO_BIN_EXE_albumen-mcp"))
        .arg("--library")
        .arg(&library)
        .arg("--scan-stream")
        .env("ALBUMEN_HOME", &home)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .unwrap();
    let err = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{err}");
    assert!(
        !err.contains(STDIN_CLOSED),
        "null stdin was treated as parent death: {err}"
    );
    assert!(checkpoint_path(&home, &library).is_file(), "{err}");
    let _ = dir;
}

#[test]
fn scan_stream_exits_when_stdin_is_already_closed() {
    // Another test thread launching a process can copy this test's pipe
    // writer before it is closed. That copy keeps stdin open after this test
    // drops its writer, until the other process starts its program. Run in a
    // separate test process so no other test launches processes alongside it.
    const ISOLATED: &str = "ALBUMEN_SCAN_LOCK_ISOLATED_TEST";
    if std::env::var_os(ISOLATED).is_none() {
        let output = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "scan_stream_exits_when_stdin_is_already_closed",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(ISOLATED, "1")
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "isolated test failed:\n{stdout}\n{stderr}"
        );
        assert!(
            stdout.contains("1 passed"),
            "isolated test did not run:\n{stdout}\n{stderr}"
        );
        return;
    }
    let (dir, home, library) = fixture(1);
    let (reader, writer) = std::io::pipe().unwrap();
    drop(writer);
    let output = Command::new(env!("CARGO_BIN_EXE_albumen-mcp"))
        .arg("--library")
        .arg(&library)
        .arg("--scan-stream")
        .env("ALBUMEN_HOME", &home)
        .stdin(Stdio::from(reader))
        .output()
        .unwrap();
    let err = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{err}");
    assert!(err.contains(STDIN_CLOSED), "{err}");
    let mut contents = Vec::new();
    for entry in fs::read_dir(&home).unwrap() {
        contents.push(entry.unwrap().file_name());
    }
    assert!(
        contents.is_empty(),
        "scan wrote to its data folder after stdin closed: {contents:?}\nscanner stderr: {err}\nscanner stdout: {}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert_quiet(&home);
    let _ = dir;
}

#[test]
fn scan_stream_exits_when_stdin_closes_during_the_walk() {
    let (dir, home, library) = fixture(1500);
    let child = Command::new(env!("CARGO_BIN_EXE_albumen-mcp"))
        .arg("--library")
        .arg(&library)
        .arg("--scan-stream")
        .env("ALBUMEN_HOME", &home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut reap = Reap(Some(child));
    let child = reap.0.as_mut().unwrap();
    let stdin = child.stdin.take().unwrap();
    let mut stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    let (started_tx, started_rx) = mpsc::channel();
    let (resume_tx, resume_rx) = mpsc::channel::<()>();
    let reader = std::thread::spawn(move || {
        let mut buf = [0u8; 512];
        let mut got = Vec::new();
        let mut paused = false;
        loop {
            match stdout.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    got.extend_from_slice(&buf[..n]);
                    if !paused && got.contains(&b'\n') {
                        paused = true;
                        let _ = started_tx.send(());
                        let _ = resume_rx.recv();
                    }
                }
            }
        }
        got
    });
    started_rx
        .recv_timeout(Duration::from_secs(10))
        .expect("scan produced no output");
    drop(stdin);
    resume_tx.send(()).unwrap();
    let status = wait_exit(child, Duration::from_secs(5));
    reap.0 = None;
    let output = reader.join().unwrap();
    let mut err_bytes = Vec::new();
    stderr.read_to_end(&mut err_bytes).unwrap();
    let err = String::from_utf8_lossy(&err_bytes);
    assert!(status.success(), "{err}");
    assert!(err.contains(STDIN_CLOSED), "{err}");
    let text = String::from_utf8_lossy(&output);
    assert!(
        !text.contains("\"event\":\"done\""),
        "scan finished after stdin closed: {text}"
    );
    assert!(!any_checkpoint(&home));
    let _ = dir;
}

#[test]
fn server_exits_when_stdin_closes() {
    let (dir, home, library) = fixture(1);
    let child = Command::new(env!("CARGO_BIN_EXE_albumen-mcp"))
        .arg("--library")
        .arg(&library)
        .env("ALBUMEN_HOME", &home)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut reap = Reap(Some(child));
    let child = reap.0.as_mut().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    drop(child.stdin.take());
    let status = wait_exit(child, Duration::from_secs(5));
    reap.0 = None;
    let mut err = String::new();
    stderr.read_to_string(&mut err).unwrap();
    assert!(status.success(), "{err}");
    assert!(err.contains(STDIN_CLOSED), "{err}");
    let _ = dir;
}

struct Captured {
    status: std::process::ExitStatus,
    stderr: String,
}

/// Run one scan with the stdin pipe held open until the process exits.
fn scan_holding_stdin(home: &Path, library: &Path) -> Captured {
    let mut child = Command::new(env!("CARGO_BIN_EXE_albumen-mcp"))
        .arg("--library")
        .arg(library)
        .arg("--scan-stream")
        .env("ALBUMEN_HOME", home)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let stdin = child.stdin.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    let status = child.wait().unwrap();
    drop(stdin);
    let mut err = String::new();
    stderr.read_to_string(&mut err).unwrap();
    Captured {
        status,
        stderr: err,
    }
}

fn fixture(photos: usize) -> (tempfile::TempDir, PathBuf, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let library = dir.path().join("library");
    fs::create_dir(&home).unwrap();
    fs::create_dir(&library).unwrap();
    for index in 0..photos {
        fs::write(library.join(format!("p{index}.jpg")), b"x").unwrap();
    }
    (dir, home, library)
}

fn checkpoint_path(home: &Path, library: &Path) -> PathBuf {
    home.join("scan")
        .join(albumen_mcp::library_scan::library_key(library))
        .join("dirs.jsonl")
}

fn any_checkpoint(home: &Path) -> bool {
    let scan = home.join("scan");
    if scan.join("dirs.jsonl").is_file() {
        return true;
    }
    let Ok(entries) = fs::read_dir(&scan) else {
        return false;
    };
    entries
        .flatten()
        .any(|entry| entry.path().join("dirs.jsonl").is_file())
}

fn assert_quiet(home: &Path) {
    assert!(!any_checkpoint(home));
    assert!(!home.join("catalog").exists());
    assert!(!home.join("diagnostics/activity.jsonl").exists());
    assert!(!home.join("diagnostics/status.json").exists());
    assert!(!home.join("library-path.txt").exists());
}

fn wait_exit(child: &mut Child, limit: Duration) -> std::process::ExitStatus {
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            return status;
        }
        if start.elapsed() > limit {
            let _ = child.kill();
            let status = child.wait().unwrap();
            panic!("child still running after {limit:?}: {status}");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

struct Reap(Option<Child>);

impl Drop for Reap {
    fn drop(&mut self) {
        if let Some(child) = self.0.as_mut() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}
