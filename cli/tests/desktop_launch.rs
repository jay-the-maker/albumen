// SPDX-License-Identifier: Apache-2.0

//! No-argument launch, the saved photo folder, and a single local instance.
//!
//! The browser is `ALBUMEN_BROWSER_LOG`. The photo folder is only read.

use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use albumen_ingest::sha256_hex;

struct Gui {
    child: std::process::Child,
    url: String,
    stderr: std::sync::Arc<std::sync::Mutex<String>>,
}

impl Drop for Gui {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn library_choice_survives_restart_and_upgrade() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let library = dir.path().join("photos");
    fs::create_dir(&home).unwrap();
    fs::create_dir(&library).unwrap();
    let photo = library.join("photo.jpg");
    fs::write(&photo, [0xFF, 0xD8, 0xFF, 0xD9]).unwrap();
    let before = sha256_hex(&photo).unwrap();
    let log = home.join("browser.log");

    let mut open = start(&home, &log);
    let page = match get(&open.url, "/") {
        Ok(page) => page,
        Err(err) => panic!(
            "{err}\nurl={}\nstatus={:?}\ninstance={}\nstderr={}",
            open.url,
            open.child.try_wait(),
            fs::read_to_string(home.join("gui-instance.json")).unwrap_or_default(),
            open.stderr.lock().unwrap()
        ),
    };
    assert!(page.contains("Choose your photo folder"), "{page}");
    let saved = post_library(&open.url, &library);
    assert!(saved.contains("\"saved\":true"), "{saved}");
    let again = get(&open.url, "/").expect("saved page");
    assert!(!again.contains("Choose your photo folder"), "{again}");
    assert!(again.contains("Settings"), "{again}");

    let record_path = home.join("paths.json");
    let record = fs::read(&record_path).unwrap();
    let value: serde_json::Value = serde_json::from_slice(&record).unwrap();
    assert!(value.get("version").is_none(), "{value}");
    assert_eq!(
        value["library"].as_str().unwrap(),
        library.canonicalize().unwrap().display().to_string()
    );
    assert!(!library.join("paths.json").exists());
    assert!(!library.join("gui-instance.json").exists());
    assert_eq!(sha256_hex(&photo).unwrap(), before);
    drop(open);

    let mut reopened = start(&home, &log);
    let page = match get(&reopened.url, "/") {
        Ok(page) => page,
        Err(err) => panic!(
            "{err}\nurl={}\nstatus={:?}\ninstance={}\nstderr={}",
            reopened.url,
            reopened.child.try_wait(),
            fs::read_to_string(home.join("gui-instance.json")).unwrap_or_default(),
            reopened.stderr.lock().unwrap()
        ),
    };
    assert!(!page.contains("Choose your photo folder"), "{page}");
    assert_eq!(fs::read(&record_path).unwrap(), record);
    assert_eq!(sha256_hex(&photo).unwrap(), before);
    let names = fs::read_dir(&library)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect::<Vec<_>>();
    assert_eq!(names, ["photo.jpg"]);
}

#[test]
fn a_slow_library_open_keeps_the_first_instance() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let library = dir.path().join("photos");
    fs::create_dir(&home).unwrap();
    fs::create_dir(&library).unwrap();
    fs::write(library.join("photo.jpg"), [0xFF, 0xD8, 0xFF, 0xD9]).unwrap();
    let canonical = library.canonicalize().unwrap();
    fs::write(
        home.join("paths.json"),
        serde_json::to_vec(&serde_json::json!({
            "library": canonical.display().to_string(),
            "data_dir": null,
            "staging": null,
        }))
        .unwrap(),
    )
    .unwrap();
    let log = home.join("browser.log");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_albumen"));
    cmd.env("ALBUMEN_HOME", &home)
        .env("ALBUMEN_BROWSER_LOG", &log)
        .env("ALBUMEN_LIBRARY_OPEN_DELAY_MS", "1500")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().unwrap();
    let mut stdout = child.stdout.take().unwrap();
    let url = read_url(&mut stdout);
    let open = Gui {
        child,
        url: url.clone(),
        stderr: std::sync::Arc::new(std::sync::Mutex::new(String::new())),
    };
    let token = get(&open.url, "/albumen-instance").expect("instance");
    let loading = get(&open.url, "/").expect("loading page");
    assert!(loading.contains("Loading library"), "{loading}");
    let instance = fs::read(home.join("gui-instance.json")).unwrap();

    let started = Instant::now();
    let mut second = Command::new(env!("CARGO_BIN_EXE_albumen-desktop"));
    second
        .env("ALBUMEN_HOME", &home)
        .env("ALBUMEN_BROWSER_LOG", &log)
        .env("ALBUMEN_LIBRARY_OPEN_DELAY_MS", "1500")
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut second_child = second.spawn().unwrap();
    let status = wait_exit(&mut second_child, Duration::from_secs(3));
    let Some(status) = status else {
        let _ = second_child.kill();
        let _ = second_child.wait();
        panic!("the second launch did not attach during the slow open");
    };
    assert!(status.success(), "{status}");
    assert!(
        started.elapsed() < Duration::from_millis(1500),
        "second launch waited for the library open"
    );
    assert_eq!(fs::read(home.join("gui-instance.json")).unwrap(), instance);
    let logged = fs::read_to_string(&log).unwrap();
    assert!(
        logged
            .lines()
            .filter(|line| !line.is_empty())
            .all(|line| { line == url || line.trim_end_matches('/') == url.trim_end_matches('/') }),
        "{logged}"
    );

    let ready = wait_until_loaded(&open.url, Duration::from_secs(4));
    assert!(
        ready.contains("Settings") || ready.contains("The library is unchanged."),
        "{ready}"
    );
    assert!(!ready.contains("Loading library"), "{ready}");
    assert_eq!(get(&open.url, "/albumen-instance").unwrap(), token);
    assert_eq!(
        fs::read(library.join("photo.jpg")).unwrap(),
        [0xFF, 0xD8, 0xFF, 0xD9]
    );
}

#[test]
fn a_data_folder_inside_the_photo_tree_is_not_written() {
    let dir = tempfile::tempdir().unwrap();
    let photos = dir.path().join("photos");
    let home = photos.join("albumen-home");
    fs::create_dir_all(&home).unwrap();
    fs::write(photos.join("photo.jpg"), b"synthetic-photo").unwrap();
    let canonical = photos.canonicalize().unwrap();
    fs::write(
        home.join("paths.json"),
        serde_json::to_vec(&serde_json::json!({
            "library": canonical.display().to_string(),
            "data_dir": null,
            "staging": null,
        }))
        .unwrap(),
    )
    .unwrap();
    let before = files_under(&photos);
    let output = Command::new(env!("CARGO_BIN_EXE_albumen"))
        .env("ALBUMEN_HOME", &home)
        .env("ALBUMEN_BROWSER_LOG", home.join("browser.log"))
        .output()
        .unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!output.status.success(), "{text}");
    assert!(text.contains("photo folder"), "{text}");
    assert!(!home.join("gui-instance.lock").exists(), "{text}");
    assert!(!home.join("gui-instance.json").exists(), "{text}");
    assert!(!home.join("browser.log").exists(), "{text}");
    assert_eq!(files_under(&photos), before);
    assert_eq!(
        fs::read(photos.join("photo.jpg")).unwrap(),
        b"synthetic-photo"
    );
}

#[test]
fn a_second_launch_opens_the_running_instance() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let library = dir.path().join("photos");
    fs::create_dir(&home).unwrap();
    fs::create_dir(&library).unwrap();
    fs::write(library.join("photo.jpg"), [0xFF, 0xD8, 0xFF, 0xD9]).unwrap();
    let canonical = library.canonicalize().unwrap();
    fs::write(
        home.join("paths.json"),
        serde_json::to_vec(&serde_json::json!({
            "library": canonical.display().to_string(),
            "data_dir": null,
            "staging": null,
        }))
        .unwrap(),
    )
    .unwrap();
    let log = home.join("browser.log");

    let open = start(&home, &log);
    let page = match get(&open.url, "/") {
        Ok(page) => page,
        Err(err) => panic!("{err}; stderr={}", open.stderr.lock().unwrap()),
    };
    assert!(!page.contains("Choose your photo folder"), "{page}");
    let token = get(&open.url, "/albumen-instance").expect("instance token");
    assert_eq!(token.len(), 64, "{token}");
    let logged = fs::read_to_string(&log).unwrap();
    assert!(logged.contains(open.url.trim()), "{logged}");

    let mut second = Command::new(env!("CARGO_BIN_EXE_albumen-desktop"));
    second
        .env("ALBUMEN_HOME", &home)
        .env("ALBUMEN_BROWSER_LOG", &log)
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let mut child = second.spawn().unwrap();
    let status = wait_exit(&mut child, Duration::from_secs(10));
    let Some(status) = status else {
        let _ = child.kill();
        let _ = child.wait();
        panic!("the second launch did not exit");
    };
    assert!(status.success(), "{status}");
    let lines: Vec<_> = fs::read_to_string(&log)
        .unwrap()
        .lines()
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect();
    assert!(lines.len() >= 2, "{lines:?}");
    assert!(
        lines.iter().all(|line| line == &open.url
            || line.trim_end_matches('/') == open.url.trim_end_matches('/')),
        "{lines:?} vs {}",
        open.url
    );
    let still = get(&open.url, "/albumen-instance").expect("instance still up");
    assert_eq!(still, token);
    assert_eq!(
        fs::read(library.join("photo.jpg")).unwrap(),
        [0xFF, 0xD8, 0xFF, 0xD9]
    );
}

#[test]
fn uninstall_leaves_the_photo_folder_and_the_development_binary() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let photos = dir.path().join("photos");
    let program = dir.path().join("app");
    fs::create_dir(&home).unwrap();
    fs::create_dir(&photos).unwrap();
    fs::create_dir(&program).unwrap();
    fs::write(photos.join("photo.jpg"), b"synthetic-photo").unwrap();
    fs::write(program.join("albumen.exe"), b"program").unwrap();
    fs::write(program.join("albumen-desktop.exe"), b"desktop").unwrap();
    let canonical = photos.canonicalize().unwrap();
    fs::write(
        home.join("paths.json"),
        format!(
            "{{\"library\":\"{}\",\"data_dir\":null,\"staging\":null}}",
            canonical.display().to_string().replace('\\', "\\\\")
        ),
    )
    .unwrap();

    let plan = uninstall(
        &home,
        &["uninstall", "--program-dir", program.to_str().unwrap()],
    );
    assert!(plan.contains("removes: nothing"), "{plan}");
    assert!(plan.contains("photos: kept"), "{plan}");
    assert!(plan.contains("program-dir-remove: yes"), "{plan}");
    assert!(plan.contains("data-remove: no"), "{plan}");
    assert!(program.join("albumen.exe").is_file());
    assert_eq!(
        fs::read(photos.join("photo.jpg")).unwrap(),
        b"synthetic-photo"
    );

    let applied = uninstall(
        &home,
        &[
            "uninstall",
            "--apply",
            "--program-dir",
            program.to_str().unwrap(),
        ],
    );
    assert!(applied.contains("removes: applied"), "{applied}");
    assert!(applied.contains("photos: kept"), "{applied}");
    assert!(!program.join("albumen.exe").exists());
    assert!(!program.join("albumen-desktop.exe").exists());
    assert_eq!(
        fs::read(photos.join("photo.jpg")).unwrap(),
        b"synthetic-photo"
    );
    assert!(home.join("paths.json").is_file());

    let dev = uninstall(&home, &["uninstall", "--apply"]);
    assert!(dev.contains("program-dir-remove: no"), "{dev}");
    assert!(dev.contains("photos: kept"), "{dev}");
    assert!(Path::new(env!("CARGO_BIN_EXE_albumen")).is_file());

    fs::write(photos.join("albumen.exe"), b"program").unwrap();
    let refused = uninstall(
        &home,
        &[
            "uninstall",
            "--apply",
            "--remove-data",
            "--program-dir",
            photos.to_str().unwrap(),
        ],
    );
    assert!(refused.contains("program-dir-remove: no"), "{refused}");
    assert!(refused.contains("photos: kept"), "{refused}");
    assert_eq!(
        fs::read(photos.join("photo.jpg")).unwrap(),
        b"synthetic-photo"
    );
    assert_eq!(fs::read(photos.join("albumen.exe")).unwrap(), b"program");
    assert!(
        !home.join("paths.json").exists(),
        "the data folder is not the photo folder, so --remove-data removes it"
    );
}

fn start(home: &Path, log: &Path) -> Gui {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_albumen"));
    cmd.env("ALBUMEN_HOME", home)
        .env("ALBUMEN_BROWSER_LOG", log)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().unwrap();
    let mut stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    let stderr_text = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let stderr_slot = stderr_text.clone();
    std::thread::spawn(move || {
        let mut buf = String::new();
        let _ = stderr.read_to_string(&mut buf);
        *stderr_slot.lock().unwrap() = buf;
    });
    let url = read_url(&mut stdout);
    if let Some(status) = child.try_wait().unwrap() {
        std::thread::sleep(Duration::from_millis(50));
        panic!(
            "gui exited {status} before it served: {}",
            stderr_text.lock().unwrap()
        );
    }
    Gui {
        child,
        url,
        stderr: stderr_text,
    }
}

fn uninstall(home: &Path, args: &[&str]) -> String {
    let output = Command::new(env!("CARGO_BIN_EXE_albumen"))
        .args(args)
        .env("ALBUMEN_HOME", home)
        .output()
        .unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.status.success(), "{text}");
    text
}

fn read_url(stdout: &mut impl Read) -> String {
    let mut buf = Vec::new();
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(10) {
        let mut byte = [0u8; 1];
        match stdout.read(&mut byte) {
            Ok(0) => break,
            Ok(_) => buf.push(byte[0]),
            Err(_) => break,
        }
        let text = String::from_utf8_lossy(&buf);
        if let Some(rest) = text.split("albumen gui: ").nth(1) {
            if let Some(url) = rest.split_whitespace().next() {
                if url.ends_with('/') && url.contains("127.0.0.1") {
                    return url.to_string();
                }
            }
        }
    }
    panic!("gui did not print a url: {}", String::from_utf8_lossy(&buf));
}

fn files_under(root: &Path) -> Vec<String> {
    let mut names = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
            } else {
                names.push(path.strip_prefix(root).unwrap().display().to_string());
            }
        }
    }
    names.sort();
    names
}

fn wait_until_loaded(url: &str, timeout: Duration) -> String {
    let start = Instant::now();
    let mut last = String::new();
    while start.elapsed() < timeout {
        if let Ok(page) = get(url, "/") {
            if !page.contains("Loading library") {
                return page;
            }
            last = page;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    last
}

fn wait_exit(
    child: &mut std::process::Child,
    timeout: Duration,
) -> Option<std::process::ExitStatus> {
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            return Some(status);
        }
        if start.elapsed() > timeout {
            return None;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn get(base: &str, path: &str) -> Result<String, String> {
    let host = base.trim_start_matches("http://").trim_end_matches('/');
    let mut last = String::new();
    for _ in 0..100 {
        if let Ok(mut stream) = TcpStream::connect(host) {
            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
            if write!(
                stream,
                "GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n"
            )
            .is_ok()
            {
                let mut buf = Vec::new();
                let _ = stream.read_to_end(&mut buf);
                let raw = String::from_utf8_lossy(&buf);
                if let Some((_, body)) = raw.split_once("\r\n\r\n") {
                    if !body.is_empty() {
                        return Ok(body.to_string());
                    }
                }
                last = raw.to_string();
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Err(format!("GET {path} failed: {last}"))
}

fn post_library(base: &str, library: &Path) -> String {
    let host = base.trim_start_matches("http://").trim_end_matches('/');
    let mut stream = TcpStream::connect(host).unwrap();
    write!(
        stream,
        "GET / HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let mut page = Vec::new();
    stream.read_to_end(&mut page).unwrap();
    let raw = String::from_utf8_lossy(&page);
    let (headers, html) = raw.split_once("\r\n\r\n").unwrap_or(("", ""));
    let cookie = headers
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("set-cookie")
                .then(|| value.trim().split(';').next().unwrap_or("").to_string())
        })
        .unwrap_or_default();
    let csrf = html
        .split("name=\"albumen-csrf\" content=\"")
        .nth(1)
        .and_then(|rest| rest.split('"').next())
        .unwrap_or("")
        .to_string();
    let body = serde_json::json!({"library": library.display().to_string()}).to_string();
    let mut stream = TcpStream::connect(host).unwrap();
    write!(
        stream,
        "POST /api/library HTTP/1.1\r\nHost: {host}\r\nOrigin: http://{host}\r\nCookie: {cookie}\r\nx-albumen: 1\r\nx-albumen-csrf: {csrf}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut buf = Vec::new();
    stream.read_to_end(&mut buf).unwrap();
    String::from_utf8_lossy(&buf)
        .split_once("\r\n\r\n")
        .map(|(_, body)| body.to_string())
        .unwrap_or_default()
}
