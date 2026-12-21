// SPDX-License-Identifier: Apache-2.0

//! `GET /health` reports that the receiver is listening and writes nothing.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

const PASSWORD: &str = "receive-health-password";

struct Running {
    child: Child,
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn health_is_ok_without_a_password_and_writes_nothing() {
    let home = tempfile::tempdir().unwrap();
    let library = tempfile::tempdir().unwrap();
    let before = listing(library.path());
    let port = free_port();
    let mut running = start(library.path(), home.path(), port);
    let body = wait_for_health(port);
    assert!(body.contains("\"status\":\"ok\""), "{body}");
    assert_eq!(listing(library.path()), before);
    stop_term(&mut running.child);
    let status = running.child.wait().expect("wait for albumen-receive");
    assert!(status.success(), "receiver exit: {status}");
    assert_eq!(listing(library.path()), before);
}

fn start(library: &std::path::Path, home: &std::path::Path, port: u16) -> Running {
    let child = Command::new(env!("CARGO_BIN_EXE_albumen-receive"))
        .env("ALBUMEN_HOME", home)
        .env("ALBUMEN_RECEIVE_PASSWORD", PASSWORD)
        .args([
            "--to",
            library.to_str().unwrap(),
            "--user",
            "camera",
            "--webdav",
            &format!("127.0.0.1:{port}"),
            "--apply",
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("start albumen-receive");
    Running { child }
}

fn wait_for_health(port: u16) -> String {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match health_body(port) {
            Ok(body) => return body,
            Err(_) if Instant::now() < deadline => thread::sleep(Duration::from_millis(50)),
            Err(err) => panic!("health check did not succeed: {err}"),
        }
    }
}

fn health_body(port: u16) -> Result<String, String> {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).map_err(|err| err.to_string())?;
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .map_err(|err| err.to_string())?;
    stream
        .write_all(b"GET /health HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
        .map_err(|err| err.to_string())?;
    let mut raw = String::new();
    stream
        .read_to_string(&mut raw)
        .map_err(|err| err.to_string())?;
    if !raw.starts_with("HTTP/1.1 200") {
        return Err(raw);
    }
    Ok(raw)
}

fn listing(path: &std::path::Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(path)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

fn stop_term(child: &mut Child) {
    #[cfg(unix)]
    {
        let pid = child.id().to_string();
        let _ = Command::new("kill").args(["-TERM", &pid]).status();
    }
    #[cfg(not(unix))]
    {
        let _ = child.kill();
    }
}
