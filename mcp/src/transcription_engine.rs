// SPDX-License-Identifier: Apache-2.0

//! Local speech engines for video transcription on Linux, NAS, and other
//! library computers without a built-in engine.
//!
//! Albumen never installs or downloads a speech engine or a model. It uses a
//! local engine only when the user already has one on PATH (`whisper-cli`,
//! `whisper-cpp`, `whisper.cpp`, or `faster-whisper`) and a model file or
//! folder is set. Otherwise the status reads
//! "Transcription: needs a speech engine" and nothing else happens.
//!
//! Audio is decoded with `ffmpeg` into Albumen's own data folder
//! (`<ALBUMEN_HOME>/transcripts/work/`), the engine writes its output there,
//! and the scratch files are removed afterwards. The library folder is only
//! read. Transcripts are saved with the same fingerprint-keyed sidecar format
//! as the Mac app (`mcp/src/transcripts.rs`).

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use albumen_ingest::dest;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::transcripts::{
    self, LibraryTranscriptEntry, TranscriptRecord, TranscriptSegment, TranscriptionEngine,
    TranscriptionOutput,
};

/// Status text when no usable local engine and model are available.
pub const NEEDS_ENGINE: &str = "Transcription: needs a speech engine";

/// Settings file in Albumen's data folder: `{ "model": "/path/to/model" }`.
pub const SETTINGS_FILE: &str = "transcription.json";

/// Environment override for the model file or folder.
pub const MODEL_ENV: &str = "ALBUMEN_TRANSCRIBE_MODEL";

const ENGINE_NAMES: [(&str, EngineKind); 4] = [
    ("whisper-cli", EngineKind::WhisperCpp),
    ("whisper-cpp", EngineKind::WhisperCpp),
    ("whisper.cpp", EngineKind::WhisperCpp),
    ("faster-whisper", EngineKind::FasterWhisper),
];

/// Longest time one video may spend in the engine.
const ENGINE_TIMEOUT: Duration = Duration::from_secs(2 * 60 * 60);
/// Longest time audio extraction may take.
const DECODE_TIMEOUT: Duration = Duration::from_secs(30 * 60);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EngineKind {
    WhisperCpp,
    FasterWhisper,
}

impl EngineKind {
    pub fn id(self) -> &'static str {
        match self {
            EngineKind::WhisperCpp => "whisper.cpp",
            EngineKind::FasterWhisper => "faster-whisper",
        }
    }
}

/// What detection found on this computer.
#[derive(Clone, Debug, PartialEq)]
pub struct DetectedEngine {
    pub kind: EngineKind,
    pub program: PathBuf,
    pub model: PathBuf,
}

/// Why transcription cannot run here.
#[derive(Clone, Debug, PartialEq)]
pub enum Unavailable {
    Disabled,
    NoEngine,
    NoModel { kind: EngineKind },
    ModelMissing { kind: EngineKind, model: PathBuf },
    NoDecoder { kind: EngineKind },
}

/// The model file or folder from `ALBUMEN_TRANSCRIBE_MODEL`, else from
/// `<home>/transcription.json`. Reads only.
pub fn model_setting(home: &Path, env_model: Option<OsString>) -> Option<PathBuf> {
    if let Some(value) = env_model {
        if !value.is_empty() {
            return Some(PathBuf::from(value));
        }
    }
    let text = fs::read_to_string(home.join(SETTINGS_FILE)).ok()?;
    let value: Value = serde_json::from_str(&text).ok()?;
    let model = value.get("model").and_then(Value::as_str)?.trim();
    if model.is_empty() {
        None
    } else {
        Some(PathBuf::from(model))
    }
}

fn executable(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// Finds the first known engine program in `dirs`, in preference order.
pub fn find_engine_in(dirs: &[PathBuf]) -> Option<(EngineKind, PathBuf)> {
    for (name, kind) in ENGINE_NAMES {
        for dir in dirs {
            if dir.as_os_str().is_empty() {
                continue;
            }
            let candidate = dir.join(name);
            if executable(&candidate) {
                return Some((kind, candidate));
            }
            #[cfg(windows)]
            {
                let exe = dir.join(format!("{name}.exe"));
                if executable(&exe) {
                    return Some((kind, exe));
                }
            }
        }
    }
    None
}

fn search_dirs(path_var: Option<OsString>) -> Vec<PathBuf> {
    path_var
        .map(|paths| std::env::split_paths(&paths).collect())
        .unwrap_or_default()
}

fn find_named(dirs: &[PathBuf], name: &str) -> Option<PathBuf> {
    dirs.iter()
        .filter(|dir| !dir.as_os_str().is_empty())
        .find_map(|dir| {
            let candidate = dir.join(name);
            if executable(&candidate) {
                return Some(candidate);
            }
            #[cfg(windows)]
            {
                let exe = dir.join(format!("{name}.exe"));
                if executable(&exe) {
                    return Some(exe);
                }
            }
            None
        })
}

/// Pure detection over explicit inputs, so tests need no real engine.
pub fn detect_with(
    path_var: Option<OsString>,
    model: Option<PathBuf>,
    enabled: bool,
) -> Result<DetectedEngine, Unavailable> {
    if !enabled {
        return Err(Unavailable::Disabled);
    }
    let dirs = search_dirs(path_var);
    let Some((kind, program)) = find_engine_in(&dirs) else {
        return Err(Unavailable::NoEngine);
    };
    let Some(model) = model else {
        return Err(Unavailable::NoModel { kind });
    };
    let model_ok = match kind {
        EngineKind::WhisperCpp => model.is_file(),
        EngineKind::FasterWhisper => model.exists(),
    };
    if !model_ok {
        return Err(Unavailable::ModelMissing { kind, model });
    }
    if find_named(&dirs, "ffmpeg").is_none() {
        return Err(Unavailable::NoDecoder { kind });
    }
    Ok(DetectedEngine {
        kind,
        program,
        model,
    })
}

/// Matches the Mac app: 0, false, off, and no turn transcription off.
fn transcription_value_enabled(value: &str) -> bool {
    !matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "0" | "false" | "off" | "no"
    )
}

fn transcription_enabled() -> bool {
    match std::env::var("ALBUMEN_TRANSCRIBE") {
        Ok(value) => transcription_value_enabled(&value),
        Err(_) => true,
    }
}

/// Detects a usable local engine on this computer. Reads PATH and settings only.
pub fn detect(home: &Path) -> Result<DetectedEngine, Unavailable> {
    let model = model_setting(home, std::env::var_os(MODEL_ENV));
    detect_with(std::env::var_os("PATH"), model, transcription_enabled())
}

/// Status shown in settings.
#[derive(Clone, Debug, PartialEq)]
pub struct TranscriptionStatus {
    pub state: &'static str,
    pub label: String,
    pub engine: Option<&'static str>,
    pub detail: Option<String>,
}

impl TranscriptionStatus {
    pub fn to_json(&self) -> Value {
        json!({
            "state": self.state,
            "label": self.label,
            "engine": self.engine,
            "detail": self.detail,
        })
    }
}

/// Status for the library computer. On macOS the app transcribes with the
/// system's built-in on-device speech recognition, so it is always on unless
/// `ALBUMEN_TRANSCRIBE=0`.
pub fn status(home: &Path) -> TranscriptionStatus {
    if cfg!(target_os = "macos") {
        if transcription_enabled() {
            return TranscriptionStatus {
                state: "ready",
                label: "Transcription: on".to_string(),
                engine: Some("apple-speech"),
                detail: None,
            };
        }
        return TranscriptionStatus {
            state: "off",
            label: "Transcription: off".to_string(),
            engine: None,
            detail: None,
        };
    }
    match detect(home) {
        Ok(found) => TranscriptionStatus {
            state: "ready",
            label: format!("Transcription: on ({})", found.kind.id()),
            engine: Some(found.kind.id()),
            detail: None,
        },
        Err(Unavailable::Disabled) => TranscriptionStatus {
            state: "off",
            label: "Transcription: off".to_string(),
            engine: None,
            detail: None,
        },
        Err(reason) => TranscriptionStatus {
            state: "needs_engine",
            label: NEEDS_ENGINE.to_string(),
            engine: None,
            detail: Some(match reason {
                Unavailable::NoEngine => "No local speech engine was found on PATH.".to_string(),
                Unavailable::NoModel { kind } => {
                    format!("{} was found, and no model file is set.", kind.id())
                }
                Unavailable::ModelMissing { kind, .. } => format!(
                    "{} was found, and the model path that is set does not exist.",
                    kind.id()
                ),
                Unavailable::NoDecoder { kind } => format!(
                    "{} was found, and ffmpeg is needed to read audio from videos.",
                    kind.id()
                ),
                Unavailable::Disabled => String::new(),
            }),
        },
    }
}

// MARK: output parsing

fn clean(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn seconds(value: Option<&Value>) -> Option<f64> {
    match value? {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => parse_clock(s),
        _ => None,
    }
}

/// Parses `HH:MM:SS,mmm`, `HH:MM:SS.mmm`, `MM:SS.mmm`, or plain seconds.
pub fn parse_clock(text: &str) -> Option<f64> {
    let text = text.trim().replace(',', ".");
    if text.is_empty() {
        return None;
    }
    let mut total = 0.0;
    for part in text.split(':') {
        let value: f64 = part.trim().parse().ok()?;
        total = total * 60.0 + value;
    }
    if total.is_finite() {
        Some(total.max(0.0))
    } else {
        None
    }
}

fn segment_from_object(item: &Value) -> Option<TranscriptSegment> {
    let text = clean(item.get("text").and_then(Value::as_str).unwrap_or(""));
    if text.is_empty() {
        return None;
    }
    if let Some(offsets) = item.get("offsets") {
        // whisper.cpp JSON: offsets are milliseconds.
        let start = seconds(offsets.get("from"))? / 1000.0;
        let end = seconds(offsets.get("to"))? / 1000.0;
        return Some(TranscriptSegment {
            start,
            end: end.max(start),
            text,
        });
    }
    if let (Some(start), Some(end)) = (seconds(item.get("start")), seconds(item.get("end"))) {
        return Some(TranscriptSegment {
            start,
            end: end.max(start),
            text,
        });
    }
    if let Some(stamps) = item.get("timestamps") {
        let start = parse_clock(stamps.get("from").and_then(Value::as_str)?)?;
        let end = parse_clock(stamps.get("to").and_then(Value::as_str)?)?;
        return Some(TranscriptSegment {
            start,
            end: end.max(start),
            text,
        });
    }
    None
}

fn language_of(root: &Value) -> String {
    for pointer in ["/result/language", "/language", "/info/language"] {
        if let Some(lang) = root.pointer(pointer).and_then(Value::as_str) {
            if !lang.is_empty() {
                return lang.to_string();
            }
        }
    }
    String::new()
}

/// Parses engine output: whisper.cpp JSON (`transcription` with `offsets` in
/// milliseconds), a JSON list or `segments` list of `{start, end, text}` in
/// seconds, JSON lines of segments, or SRT.
pub fn parse_engine_output(text: &str) -> Option<(Vec<TranscriptSegment>, String)> {
    let trimmed = text.trim_start_matches('\u{feff}').trim();
    if trimmed.is_empty() {
        return Some((Vec::new(), String::new()));
    }
    if let Ok(root) = serde_json::from_str::<Value>(trimmed) {
        let language = language_of(&root);
        let list = match &root {
            Value::Array(items) => Some(items.clone()),
            Value::Object(_) => root
                .get("transcription")
                .or_else(|| root.get("segments"))
                .and_then(Value::as_array)
                .cloned(),
            _ => None,
        };
        if let Some(items) = list {
            let segments = items.iter().filter_map(segment_from_object).collect();
            return Some((segments, language));
        }
        return None;
    }
    // JSON lines: one segment object per line.
    let lines: Vec<&str> = trimmed.lines().filter(|l| !l.trim().is_empty()).collect();
    if lines.iter().all(|l| l.trim_start().starts_with('{')) {
        let mut segments = Vec::new();
        let mut language = String::new();
        for line in &lines {
            let Ok(value) = serde_json::from_str::<Value>(line) else {
                return None;
            };
            if language.is_empty() {
                language = language_of(&value);
            }
            if let Some(segment) = segment_from_object(&value) {
                segments.push(segment);
            }
        }
        return Some((segments, language));
    }
    if trimmed.contains("-->") {
        return Some((parse_srt(trimmed), String::new()));
    }
    None
}

/// Parses SRT subtitles into segments.
pub fn parse_srt(text: &str) -> Vec<TranscriptSegment> {
    let mut out = Vec::new();
    let normalized = text.replace("\r\n", "\n");
    for block in normalized.split("\n\n") {
        let mut lines = block.lines().map(str::trim).filter(|l| !l.is_empty());
        let Some(mut timing) = lines.next() else {
            continue;
        };
        if !timing.contains("-->") {
            let Some(next) = lines.next() else { continue };
            timing = next;
        }
        let Some((from, to)) = timing.split_once("-->") else {
            continue;
        };
        let to = to.split_whitespace().next().unwrap_or("");
        let (Some(start), Some(end)) = (parse_clock(from), parse_clock(to)) else {
            continue;
        };
        let body = clean(&lines.collect::<Vec<_>>().join(" "));
        if body.is_empty() {
            continue;
        }
        out.push(TranscriptSegment {
            start,
            end: end.max(start),
            text: body,
        });
    }
    out
}

/// Timestamped console lines such as
/// `[00:00:00.000 --> 00:00:04.000]  text` printed by faster-whisper CLIs.
pub fn parse_console_lines(text: &str) -> Vec<TranscriptSegment> {
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        let Some(rest) = line.strip_prefix('[') else {
            continue;
        };
        let Some((timing, body)) = rest.split_once(']') else {
            continue;
        };
        let Some((from, to)) = timing.split_once("-->") else {
            continue;
        };
        let from = from.trim().trim_end_matches('s');
        let to = to.trim().trim_end_matches('s');
        let (Some(start), Some(end)) = (parse_clock(from), parse_clock(to)) else {
            continue;
        };
        let body = clean(body);
        if body.is_empty() {
            continue;
        }
        out.push(TranscriptSegment {
            start,
            end: end.max(start),
            text: body,
        });
    }
    out
}

fn output_from_segments(segments: Vec<TranscriptSegment>, language: String) -> TranscriptionOutput {
    let text = segments
        .iter()
        .map(|s| s.text.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    TranscriptionOutput {
        text,
        segments,
        language,
    }
}

// MARK: running an engine

static WORK_COUNTER: AtomicU64 = AtomicU64::new(0);

fn work_dir(home: &Path) -> Result<PathBuf, String> {
    let n = WORK_COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = home
        .join("transcripts")
        .join("work")
        .join(format!("{}-{nanos}-{n}", std::process::id()));
    dest::create_dir_all(&dir).map_err(|e| e.to_string())?;
    Ok(dir)
}

fn clear_work_dir(dir: &Path) {
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                clear_work_dir(&path);
            } else {
                dest::remove_file_best_effort(&path);
            }
        }
    }
    let _ = dest::remove_dir(dir);
}

/// Runs `command`, capturing stdout and stderr, and stops it after `timeout`
/// or when `stop` is set.
fn run_capture(
    mut command: Command,
    timeout: Duration,
    stop: Option<&AtomicBool>,
) -> Result<(bool, String, String), String> {
    if stop.is_some_and(|s| s.load(Ordering::Relaxed)) {
        return Err("stopped".to_string());
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn().map_err(|e| e.to_string())?;
    let mut stdout = child.stdout.take();
    let mut stderr = child.stderr.take();
    let out_thread = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(s) = stdout.as_mut() {
            let _ = std::io::Read::read_to_end(s, &mut buf);
        }
        buf
    });
    let err_thread = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(s) = stderr.as_mut() {
            let _ = std::io::Read::read_to_end(s, &mut buf);
        }
        buf
    });
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Ok(None) => {
                let stopping = stop.is_some_and(|s| s.load(Ordering::Relaxed));
                if started.elapsed() > timeout || stopping {
                    let _ = child.kill();
                    let _ = child.wait();
                    break Err(if stopping {
                        "stopped".to_string()
                    } else {
                        "timed out".to_string()
                    });
                }
                std::thread::sleep(Duration::from_millis(200));
            }
            Err(e) => break Err(e.to_string()),
        }
    };
    let out = out_thread.join().unwrap_or_default();
    let err = err_thread.join().unwrap_or_default();
    let status = status?;
    Ok((
        status.success(),
        String::from_utf8_lossy(&out).into_owned(),
        String::from_utf8_lossy(&err).into_owned(),
    ))
}

/// A detected local engine that transcribes videos into timestamped segments.
pub struct LocalEngine {
    pub detected: DetectedEngine,
    pub home: PathBuf,
    pub ffmpeg: PathBuf,
    pub stop: Option<Arc<AtomicBool>>,
    version: String,
}

impl LocalEngine {
    pub fn new(detected: DetectedEngine, home: &Path) -> Option<Self> {
        let dirs = search_dirs(std::env::var_os("PATH"));
        let ffmpeg = find_named(&dirs, "ffmpeg")?;
        let version = engine_version_of(&detected.program);
        Some(Self {
            detected,
            home: home.to_path_buf(),
            ffmpeg,
            stop: None,
            version,
        })
    }

    fn decode_audio(&self, video: &Path, wav: &Path) -> Result<bool, String> {
        let mut cmd = Command::new(&self.ffmpeg);
        cmd.args(["-nostdin", "-loglevel", "error", "-y", "-i"])
            .arg(video)
            .args(["-vn", "-ac", "1", "-ar", "16000", "-c:a", "pcm_s16le"])
            .arg(wav);
        let (ok, _, err) = run_capture(cmd, DECODE_TIMEOUT, self.stop.as_deref())?;
        if !ok {
            let lower = err.to_lowercase();
            if lower.contains("does not contain any stream")
                || lower.contains("matches no streams")
                || lower.contains("output file is empty")
            {
                return Ok(false);
            }
            return Err(format!("audio could not be read: {}", err.trim()));
        }
        let size = fs::metadata(wav).map(|m| m.len()).unwrap_or(0);
        Ok(size > 44)
    }

    fn run_whisper_cpp(
        &self,
        wav: &Path,
        work: &Path,
        language: Option<&str>,
    ) -> Result<TranscriptionOutput, String> {
        let prefix = work.join("out");
        let mut cmd = Command::new(&self.detected.program);
        cmd.arg("-m")
            .arg(&self.detected.model)
            .arg("-f")
            .arg(wav)
            .args(["-oj", "-np", "-of"])
            .arg(&prefix);
        if let Some(lang) = language {
            cmd.args(["-l", lang]);
        }
        let (ok, _, stderr) = run_capture(cmd, ENGINE_TIMEOUT, self.stop.as_deref())?;
        if !ok {
            return Err(format!("speech engine failed: {}", tail(&stderr)));
        }
        let json_path = work.join("out.json");
        let text = fs::read_to_string(&json_path)
            .map_err(|e| format!("speech engine did not write a readable transcript: {e}"))?;
        let (segments, lang) = parse_engine_output(&text)
            .ok_or_else(|| "speech engine output was not understood".to_string())?;
        Ok(output_from_segments(segments, lang))
    }

    fn run_faster_whisper(
        &self,
        wav: &Path,
        work: &Path,
        language: Option<&str>,
    ) -> Result<TranscriptionOutput, String> {
        let out_dir = work.join("fw");
        dest::create_dir_all(&out_dir).map_err(|e| e.to_string())?;
        let mut cmd = Command::new(&self.detected.program);
        cmd.arg(wav)
            .arg("--model_size_or_path")
            .arg(&self.detected.model)
            .args(["--output_format", "json", "--output_dir"])
            .arg(&out_dir);
        if let Some(lang) = language {
            cmd.args(["--language", lang]);
        }
        let (first_ok, first_stdout, first_stderr) =
            run_capture(cmd, ENGINE_TIMEOUT, self.stop.as_deref())?;
        // Only a successful run may provide a transcript. A failed run can
        // leave partial output behind.
        if first_ok {
            if let Some(found) = read_outputs(&out_dir) {
                return Ok(found);
            }
            let parsed = parse_console_lines(&first_stdout);
            if !parsed.is_empty() {
                return Ok(output_from_segments(parsed, String::new()));
            }
        }
        if self
            .stop
            .as_ref()
            .is_some_and(|stop| stop.load(Ordering::Relaxed))
        {
            return Err("stopped".to_string());
        }
        // Some faster-whisper command lines use --model and print timestamped lines.
        // Use a separate folder so partial output from the first run is never read.
        let fallback_dir = work.join("fw-fallback");
        dest::create_dir_all(&fallback_dir).map_err(|e| e.to_string())?;
        // Some command lines write the transcript beside the input audio.
        // Discard anything the first attempt left there.
        let adjacent = [
            wav.with_extension("json"),
            wav.with_extension("srt"),
            wav.with_file_name(format!(
                "{}.json",
                wav.file_name().unwrap_or_default().to_string_lossy()
            )),
            wav.with_file_name(format!(
                "{}.srt",
                wav.file_name().unwrap_or_default().to_string_lossy()
            )),
        ];
        for path in &adjacent {
            dest::remove_file_best_effort(path);
        }
        let absolute = |path: &Path| std::path::absolute(path).map_err(|e| e.to_string());
        let mut cmd = Command::new(absolute(&self.detected.program)?);
        cmd.current_dir(absolute(&fallback_dir)?)
            .arg(absolute(wav)?)
            .arg("--model")
            .arg(absolute(&self.detected.model)?);
        if let Some(lang) = language {
            cmd.args(["--language", lang]);
        }
        let (ok, stdout, stderr) = run_capture(cmd, ENGINE_TIMEOUT, self.stop.as_deref())?;
        if !ok {
            let detail = if stderr.trim().is_empty() && !first_ok {
                &first_stderr
            } else {
                &stderr
            };
            return Err(format!("speech engine failed: {}", tail(detail)));
        }
        if let Some(found) = read_outputs(&fallback_dir) {
            return Ok(found);
        }
        let mut unreadable_adjacent = false;
        for path in &adjacent {
            if path.is_file() {
                if let Some((segments, lang)) = fs::read_to_string(path)
                    .ok()
                    .and_then(|text| parse_engine_output(&text))
                {
                    return Ok(output_from_segments(segments, lang));
                }
                unreadable_adjacent = true;
            }
        }
        let wrote_fallback_file = fs::read_dir(&fallback_dir)
            .map(|entries| {
                entries.flatten().any(|e| {
                    matches!(
                        e.path().extension().and_then(|x| x.to_str()),
                        Some("json") | Some("srt")
                    )
                })
            })
            .unwrap_or(false);
        if wrote_fallback_file {
            return Err("speech engine output was not understood".to_string());
        }
        let parsed = parse_console_lines(&stdout);
        if !parsed.is_empty() {
            return Ok(output_from_segments(parsed, String::new()));
        }
        if unreadable_adjacent && stdout.trim().is_empty() {
            return Err("speech engine output was not understood".to_string());
        }
        if let Some((segments, lang)) = parse_engine_output(&stdout) {
            if unreadable_adjacent && segments.is_empty() {
                return Err("speech engine output was not understood".to_string());
            }
            // A successful fallback with no output means the audio had no speech.
            return Ok(output_from_segments(segments, lang));
        }
        let detail = if stderr.trim().is_empty() {
            &first_stderr
        } else {
            &stderr
        };
        Err(format!(
            "speech engine output was not understood: {}",
            tail(detail)
        ))
    }
}

fn read_outputs(dir: &Path) -> Option<TranscriptionOutput> {
    let mut files: Vec<PathBuf> = fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file())
        .collect();
    files.sort();
    for ext in ["json", "srt"] {
        for file in files
            .iter()
            .filter(|p| p.extension().is_some_and(|e| e == ext))
        {
            let Ok(text) = fs::read_to_string(file) else {
                continue;
            };
            if let Some((segments, lang)) = parse_engine_output(&text) {
                return Some(output_from_segments(segments, lang));
            }
        }
    }
    None
}

fn tail(text: &str) -> String {
    let text = text.trim();
    let start = text.len().saturating_sub(300);
    let start = (start..text.len())
        .find(|i| text.is_char_boundary(*i))
        .unwrap_or(text.len());
    text[start..].replace('\n', " ")
}

fn engine_version_of(program: &Path) -> String {
    let mut cmd = Command::new(program);
    cmd.arg("--version");
    match run_capture(cmd, Duration::from_secs(20), None) {
        Ok((_, out, err)) => {
            let text = if out.trim().is_empty() { err } else { out };
            text.lines()
                .map(str::trim)
                .find(|l| !l.is_empty())
                .map(|l| l.chars().take(80).collect())
                .unwrap_or_else(|| "unknown".to_string())
        }
        Err(_) => "unknown".to_string(),
    }
}

impl TranscriptionEngine for LocalEngine {
    fn engine_id(&self) -> &str {
        self.detected.kind.id()
    }

    fn engine_version(&self) -> &str {
        &self.version
    }

    fn is_available(&self) -> bool {
        self.detected.program.is_file() && self.detected.model.exists()
    }

    fn transcribe(
        &self,
        video_path: &Path,
        language_hint: Option<&str>,
    ) -> Result<TranscriptionOutput, String> {
        let work = work_dir(&self.home)?;
        let result = (|| {
            let wav = work.join("audio.wav");
            if !self.decode_audio(video_path, &wav)? {
                return Ok(output_from_segments(Vec::new(), String::new()));
            }
            match self.detected.kind {
                EngineKind::WhisperCpp => self.run_whisper_cpp(&wav, &work, language_hint),
                EngineKind::FasterWhisper => self.run_faster_whisper(&wav, &work, language_hint),
            }
        })();
        clear_work_dir(&work);
        result
    }
}

// MARK: background pass

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Same backoff as the Mac app: 60 s, 5 m, 30 m, 2 h, 12 h, capped at 24 h.
pub fn retry_delay_ms(attempts: u32) -> u64 {
    const STEPS: [u64; 6] = [
        60_000, 300_000, 1_800_000, 7_200_000, 43_200_000, 86_400_000,
    ];
    let index = (attempts.max(1) as usize - 1).min(STEPS.len() - 1);
    STEPS[index]
}

fn file_sha256(path: &Path) -> Option<String> {
    use std::io::Read;
    let mut file = fs::File::open(path).ok()?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = file.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Some(
        hasher
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect(),
    )
}

fn mtime_ms(meta: &fs::Metadata) -> i64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Counters from one transcription pass.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PassReport {
    pub transcribed: usize,
    pub reused: usize,
    pub skipped: usize,
    pub no_speech: usize,
    pub failed: usize,
}

fn catalog_videos(home: &Path, library: &Path) -> Vec<String> {
    let path = home
        .join("catalog")
        .join(crate::library_scan::library_key(library))
        .join("photos.jsonl");
    let Ok(text) = fs::read_to_string(&path) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for line in text.lines().skip(1) {
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let Some(rel) = value.get("path").and_then(Value::as_str) else {
            continue;
        };
        if crate::library_file::relative_rejected(rel) {
            continue;
        }
        if crate::media_kind::kind_for(rel) == "video" {
            out.push(rel.to_string());
        }
    }
    out
}

/// Transcribes every catalogued video that has no transcript yet, one at a
/// time, keyed by content fingerprint. Writes only inside
/// `<home>/transcripts/`. Unchanged files are skipped without hashing.
pub fn run_pass(
    home: &Path,
    library: &Path,
    engine: &dyn TranscriptionEngine,
    stop: Option<&AtomicBool>,
    throttle: Duration,
) -> Result<PassReport, String> {
    let mut report = PassReport::default();
    if !engine.is_available() {
        return Ok(report);
    }
    let _ = transcripts::migrate_segments(home, library).map_err(|e| format!("{e:?}"))?;
    let mut index = transcripts::load_library_index(home, library).map_err(|e| format!("{e:?}"))?;
    let videos = catalog_videos(home, library);
    let mut dirty = false;
    for rel in videos {
        if stop.is_some_and(|s| s.load(Ordering::Relaxed)) {
            break;
        }
        let path = library.join(&rel);
        let Ok(meta) = fs::metadata(&path) else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let size = meta.len();
        let mtime = mtime_ms(&meta);
        let now = now_ms();
        if let Some(existing) = index.items.get(&rel) {
            if existing.size == size
                && existing.mtime_ms == mtime
                && transcripts::valid_fingerprint(&existing.fingerprint)
            {
                match transcripts::load_sidecar(home, library, &existing.fingerprint) {
                    Ok(Some(rec)) => {
                        if rec.status == "ready" || rec.status == "no_speech" {
                            report.skipped += 1;
                            continue;
                        }
                        if rec.status == "failed" && rec.next_retry_at_ms > now {
                            report.skipped += 1;
                            continue;
                        }
                    }
                    Ok(None) => {}
                    Err(_) => {}
                }
            }
        }
        let Some(fingerprint) = file_sha256(&path) else {
            continue;
        };
        let mut previous_attempts = 0;
        if let Ok(Some(rec)) = transcripts::load_sidecar(home, library, &fingerprint) {
            if rec.status == "ready" || rec.status == "no_speech" {
                index.items.insert(
                    rel.clone(),
                    LibraryTranscriptEntry {
                        fingerprint: fingerprint.clone(),
                        size,
                        mtime_ms: mtime,
                        status: rec.status.clone(),
                        text: rec.text.clone(),
                        segments: rec.segments.clone(),
                        language: rec.language.clone(),
                        updated_at_ms: rec.updated_at_ms,
                    },
                );
                dirty = true;
                report.reused += 1;
                continue;
            }
            if rec.status == "failed" {
                if rec.next_retry_at_ms > now {
                    report.skipped += 1;
                    continue;
                }
                previous_attempts = rec.attempts;
            }
        }
        let attempt = previous_attempts + 1;
        let (record, outcome) = match engine.transcribe(&path, None) {
            Ok(output) => {
                let text = output.text.trim().to_string();
                let ready = !text.is_empty();
                (
                    TranscriptRecord {
                        v: 1,
                        fingerprint: fingerprint.clone(),
                        status: if ready { "ready" } else { "no_speech" }.to_string(),
                        text,
                        segments: if ready { output.segments } else { Vec::new() },
                        language: output.language,
                        engine: engine.engine_id().to_string(),
                        engine_version: engine.engine_version().to_string(),
                        updated_at_ms: now,
                        attempts: attempt,
                        next_retry_at_ms: 0,
                        last_error: None,
                        content_sha256: String::new(),
                    },
                    ready,
                )
            }
            Err(err) => {
                if stop.is_some_and(|s| s.load(Ordering::Relaxed)) {
                    break;
                }
                // Backoff starts when the failure is recorded.
                let now = now_ms();
                let record = TranscriptRecord {
                    v: 1,
                    fingerprint: fingerprint.clone(),
                    status: "failed".to_string(),
                    text: String::new(),
                    segments: Vec::new(),
                    language: String::new(),
                    engine: engine.engine_id().to_string(),
                    engine_version: engine.engine_version().to_string(),
                    updated_at_ms: now,
                    attempts: attempt,
                    next_retry_at_ms: now + retry_delay_ms(attempt),
                    last_error: Some(err.chars().take(200).collect()),
                    content_sha256: String::new(),
                };
                transcripts::save_sidecar(home, library, &record).map_err(|e| format!("{e:?}"))?;
                index.items.insert(
                    rel.clone(),
                    LibraryTranscriptEntry {
                        fingerprint,
                        size,
                        mtime_ms: mtime,
                        status: record.status,
                        text: String::new(),
                        segments: Vec::new(),
                        language: String::new(),
                        updated_at_ms: now,
                    },
                );
                transcripts::save_library_index(home, library, &index)
                    .map_err(|e| format!("{e:?}"))?;
                dirty = false;
                report.failed += 1;
                continue;
            }
        };
        transcripts::save_sidecar(home, library, &record).map_err(|e| format!("{e:?}"))?;
        index.items.insert(
            rel.clone(),
            LibraryTranscriptEntry {
                fingerprint,
                size,
                mtime_ms: mtime,
                status: record.status.clone(),
                text: record.text.clone(),
                segments: record.segments.clone(),
                language: record.language.clone(),
                updated_at_ms: now,
            },
        );
        transcripts::save_library_index(home, library, &index).map_err(|e| format!("{e:?}"))?;
        dirty = false;
        if outcome {
            report.transcribed += 1;
        } else {
            report.no_speech += 1;
        }
        if !throttle.is_zero() {
            std::thread::sleep(throttle);
        }
    }
    if dirty {
        transcripts::save_library_index(home, library, &index).map_err(|e| format!("{e:?}"))?;
    }
    // Drop entries for nothing; keep the index as saved.
    let _ = BTreeMap::<String, String>::new();
    Ok(report)
}

/// Starts the background transcription loop for the library server on
/// computers that use a local engine. On macOS the app itself transcribes.
/// Does nothing, quietly, when no engine and model are available.
pub fn start_background(library: PathBuf, home: PathBuf, stop: Arc<AtomicBool>) {
    if cfg!(target_os = "macos") {
        // The Mac app is the only writer of stored transcripts here. It
        // migrates them in its serialized transcription queue before any
        // pass, including when transcription is off. Until then, readers
        // fill in missing segments without rewriting stored files.
        let _ = (library, home, stop);
        return;
    }
    std::thread::spawn(move || {
        crate::fingerprint::lower_thread_priority();
        // Give existing transcripts their segment times before serving them.
        let _ = transcripts::migrate_segments(&home, &library);
        loop {
            if stop.load(Ordering::Relaxed) {
                return;
            }
            if let Ok(detected) = detect(&home) {
                if let Some(mut engine) = LocalEngine::new(detected, &home) {
                    engine.stop = Some(Arc::clone(&stop));
                    let _ = run_pass(
                        &home,
                        &library,
                        &engine,
                        Some(&stop),
                        Duration::from_millis(250),
                    );
                }
            } else {
                let _ = transcripts::migrate_segments(&home, &library);
            }
            for _ in 0..60 {
                if stop.load(Ordering::Relaxed) {
                    return;
                }
                std::thread::sleep(Duration::from_secs(5));
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn fake_program(dir: &Path, name: &str) -> PathBuf {
        let path = dir.join(name);
        fs::write(&path, b"#!/bin/sh\nexit 0\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        }
        path
    }

    fn path_of(dirs: &[&Path]) -> Option<OsString> {
        Some(std::env::join_paths(dirs.iter().map(|d| d.to_path_buf())).unwrap())
    }

    #[test]
    fn detects_whisper_cli_with_model_and_ffmpeg() {
        let bin = tempdir().unwrap();
        fake_program(bin.path(), "whisper-cli");
        fake_program(bin.path(), "ffmpeg");
        let model = bin.path().join("ggml-model.bin");
        fs::write(&model, b"model").unwrap();
        let found = detect_with(path_of(&[bin.path()]), Some(model.clone()), true).unwrap();
        assert_eq!(found.kind, EngineKind::WhisperCpp);
        assert_eq!(found.program, bin.path().join("whisper-cli"));
        assert_eq!(found.model, model);
    }

    #[test]
    fn detects_faster_whisper_and_prefers_whisper_cli() {
        let bin = tempdir().unwrap();
        fake_program(bin.path(), "faster-whisper");
        fake_program(bin.path(), "ffmpeg");
        let model = tempdir().unwrap();
        let found = detect_with(
            path_of(&[bin.path()]),
            Some(model.path().to_path_buf()),
            true,
        )
        .unwrap();
        assert_eq!(found.kind, EngineKind::FasterWhisper);
        fake_program(bin.path(), "whisper-cli");
        let file = bin.path().join("m.bin");
        fs::write(&file, b"m").unwrap();
        let found = detect_with(path_of(&[bin.path()]), Some(file), true).unwrap();
        assert_eq!(found.kind, EngineKind::WhisperCpp);
    }

    #[test]
    fn no_engine_or_no_model_means_needs_speech_engine() {
        let bin = tempdir().unwrap();
        assert_eq!(
            detect_with(path_of(&[bin.path()]), None, true),
            Err(Unavailable::NoEngine)
        );
        fake_program(bin.path(), "whisper-cli");
        assert_eq!(
            detect_with(path_of(&[bin.path()]), None, true),
            Err(Unavailable::NoModel {
                kind: EngineKind::WhisperCpp
            })
        );
        let missing = bin.path().join("missing.bin");
        assert!(matches!(
            detect_with(path_of(&[bin.path()]), Some(missing), true),
            Err(Unavailable::ModelMissing { .. })
        ));
        let model = bin.path().join("m.bin");
        fs::write(&model, b"m").unwrap();
        assert_eq!(
            detect_with(path_of(&[bin.path()]), Some(model.clone()), true),
            Err(Unavailable::NoDecoder {
                kind: EngineKind::WhisperCpp
            })
        );
        assert_eq!(
            detect_with(path_of(&[bin.path()]), Some(model), false),
            Err(Unavailable::Disabled)
        );
        assert_eq!(NEEDS_ENGINE, "Transcription: needs a speech engine");
    }

    #[test]
    fn non_executable_file_is_not_an_engine() {
        let bin = tempdir().unwrap();
        fs::write(bin.path().join("whisper-cli"), b"not a program").unwrap();
        #[cfg(unix)]
        assert_eq!(find_engine_in(&[bin.path().to_path_buf()]), None);
    }

    #[test]
    fn model_setting_reads_env_then_settings_file() {
        let home = tempdir().unwrap();
        assert_eq!(model_setting(home.path(), None), None);
        fs::write(
            home.path().join(SETTINGS_FILE),
            br#"{"model": "/models/ggml-small.bin"}"#,
        )
        .unwrap();
        assert_eq!(
            model_setting(home.path(), None),
            Some(PathBuf::from("/models/ggml-small.bin"))
        );
        assert_eq!(
            model_setting(home.path(), Some(OsString::from("/other/model"))),
            Some(PathBuf::from("/other/model"))
        );
    }

    #[test]
    fn parses_whisper_cpp_json_offsets() {
        let canned = r#"{
          "systeminfo": "WHISPER",
          "model": {"type": "small"},
          "result": {"language": "en"},
          "transcription": [
            {"timestamps": {"from": "00:00:00,000", "to": "00:00:03,200"},
             "offsets": {"from": 0, "to": 3200}, "text": " Welcome to the garden."},
            {"timestamps": {"from": "00:00:04,000", "to": "00:00:07,500"},
             "offsets": {"from": 4000, "to": 7500}, "text": " The orange kayak crossed the river."},
            {"offsets": {"from": 7600, "to": 7800}, "text": "  "}
          ]
        }"#;
        let (segments, language) = parse_engine_output(canned).unwrap();
        assert_eq!(language, "en");
        assert_eq!(segments.len(), 2);
        assert_eq!(segments[1].start, 4.0);
        assert_eq!(segments[1].end, 7.5);
        assert_eq!(segments[1].text, "The orange kayak crossed the river.");
    }

    #[test]
    fn parses_segment_lists_json_lines_and_srt() {
        let list = r#"[{"start": 0.06, "end": 2.5, "text": " Hello there"}, {"start": 5, "end": 6.25, "text": "Second line"}]"#;
        let (segments, _) = parse_engine_output(list).unwrap();
        assert_eq!(segments.len(), 2);
        assert_eq!(segments[0].start, 0.06);
        assert_eq!(segments[1].end, 6.25);

        let wrapped =
            r#"{"language": "fr", "segments": [{"start": 1.0, "end": 2.0, "text": "Bonjour"}]}"#;
        let (segments, language) = parse_engine_output(wrapped).unwrap();
        assert_eq!(language, "fr");
        assert_eq!(segments[0].text, "Bonjour");

        let lines = "{\"start\": 0.0, \"end\": 1.0, \"text\": \"one\"}\n{\"start\": 3.5, \"end\": 4.0, \"text\": \"two\"}\n";
        let (segments, _) = parse_engine_output(lines).unwrap();
        assert_eq!(segments.len(), 2);
        assert_eq!(segments[1].start, 3.5);

        let srt = "1\n00:00:01,000 --> 00:00:02,500\nHello world\n\n2\n00:01:03,250 --> 00:01:05,000\nThe orange kayak\ncrossed the river\n";
        let (segments, _) = parse_engine_output(srt).unwrap();
        assert_eq!(segments.len(), 2);
        assert_eq!(segments[1].start, 63.25);
        assert_eq!(segments[1].text, "The orange kayak crossed the river");
    }

    #[test]
    fn parses_timestamped_console_lines() {
        let console = "Detected language 'en'\n[00:00:00.000 --> 00:00:02.000]  Hello there\n[00:00:06.120 --> 00:00:08.000]  The orange kayak\n";
        let segments = parse_console_lines(console);
        assert_eq!(segments.len(), 2);
        assert_eq!(segments[1].start, 6.12);
        assert_eq!(segments[1].text, "The orange kayak");
        let short = "[1.5s -> 3.0s] hi";
        let _ = short;
        assert_eq!(parse_clock("00:01:02,500"), Some(62.5));
        assert_eq!(parse_clock("02.25"), Some(2.25));
    }

    #[test]
    fn unreadable_output_is_rejected() {
        assert!(parse_engine_output("Segmentation fault").is_none());
        assert_eq!(parse_engine_output("").unwrap().0.len(), 0);
    }

    #[test]
    fn disabled_values_match_the_mac_app() {
        for value in ["0", "false", " FALSE ", "off", "No"] {
            assert!(!transcription_value_enabled(value), "{value}");
        }
        for value in ["", "1", "true", "on", "yes"] {
            assert!(transcription_value_enabled(value), "{value}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn detects_windows_ffmpeg_executable() {
        let bin = tempdir().unwrap();
        fake_program(bin.path(), "whisper-cli.exe");
        let ffmpeg = fake_program(bin.path(), "ffmpeg.exe");
        let model = bin.path().join("model.bin");
        fs::write(&model, b"model").unwrap();
        assert!(detect_with(path_of(&[bin.path()]), Some(model), true).is_ok());
        assert_eq!(
            find_named(&[bin.path().to_path_buf()], "ffmpeg"),
            Some(ffmpeg)
        );
    }
}

#[cfg(unix)]
#[cfg(test)]
mod pass_tests {
    use super::*;
    use tempfile::tempdir;

    fn script(path: &Path, body: &str) {
        // Write through a child process so parallel tests cannot inherit an
        // open handle to the executable ("Text file busy").
        use std::io::Write;
        let mut child = Command::new("/bin/sh")
            .args(["-c", "cat > \"$1\" && chmod 755 \"$1\"", "sh"])
            .arg(path)
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(body.as_bytes())
            .unwrap();
        assert!(child.wait().unwrap().success());
    }

    fn listing(dir: &Path) -> Vec<(PathBuf, u64, SystemTime)> {
        let mut out = Vec::new();
        for entry in fs::read_dir(dir).unwrap().flatten() {
            let meta = entry.metadata().unwrap();
            out.push((entry.path(), meta.len(), meta.modified().unwrap()));
            if meta.is_dir() {
                out.extend(listing(&entry.path()));
            }
        }
        out.sort();
        out
    }

    /// A stand-in whisper-cli that writes canned whisper.cpp JSON, and a
    /// stand-in ffmpeg that writes a small WAV, so the pass runs end to end
    /// without installing anything.
    #[test]
    fn pass_with_local_engine_stores_timed_segments_and_never_writes_library() {
        let root = tempdir().unwrap();
        let library = root.path().join("library");
        let home = root.path().join("data");
        let bin = root.path().join("bin");
        fs::create_dir_all(&library).unwrap();
        fs::create_dir_all(&bin).unwrap();
        fs::write(library.join("talk.mp4"), b"video-with-speech").unwrap();
        fs::write(library.join("quiet.mov"), b"video-without-audio").unwrap();
        fs::write(library.join("photo.jpg"), b"photo").unwrap();
        let key = crate::library_scan::library_key(&library);
        let catalog = home.join("catalog").join(&key);
        fs::create_dir_all(&catalog).unwrap();
        fs::write(
            catalog.join("photos.jsonl"),
            "{\"library\":\"x\"}\n{\"path\":\"talk.mp4\"}\n{\"path\":\"quiet.mov\"}\n{\"path\":\"photo.jpg\"}\n",
        )
        .unwrap();
        script(
            &bin.join("ffmpeg"),
            "#!/bin/sh\nfor a in \"$@\"; do out=\"$a\"; done\ncase \"$*\" in *quiet.mov*) echo 'Output file #0 does not contain any stream' >&2; exit 1;; esac\nprintf 'RIFF0000WAVEfmt data0000000000000000000000000000000000000000' > \"$out\"\n",
        );
        script(
            &bin.join("whisper-cli"),
            "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo 'whisper.cpp test'; exit 0; fi\nprefix=''\nwhile [ $# -gt 0 ]; do if [ \"$1\" = \"-of\" ]; then prefix=\"$2\"; fi; shift; done\nprintf '%s' '{\"result\":{\"language\":\"en\"},\"transcription\":[{\"offsets\":{\"from\":0,\"to\":2500},\"text\":\" Welcome to the garden.\"},{\"offsets\":{\"from\":6000,\"to\":9000},\"text\":\" The orange kayak crossed the river.\"}]}' > \"$prefix.json\"\n",
        );
        let model = bin.join("model.bin");
        fs::write(&model, b"model").unwrap();
        let before = listing(&library);

        let engine = LocalEngine {
            detected: DetectedEngine {
                kind: EngineKind::WhisperCpp,
                program: bin.join("whisper-cli"),
                model,
            },
            home: home.clone(),
            ffmpeg: bin.join("ffmpeg"),
            stop: None,
            version: "test".to_string(),
        };
        let report = run_pass(&home, &library, &engine, None, Duration::ZERO).unwrap();
        assert_eq!(report.transcribed, 1, "{report:?}");
        assert_eq!(report.no_speech, 1, "{report:?}");

        let listed = transcripts::list(&home, &library, Some("orange kayak")).unwrap();
        let items = listed["items"].as_array().unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["path"], "talk.mp4");
        assert_eq!(items[0]["segments"][1]["start"], 6.0);
        assert_eq!(items[0]["segments"][1]["end"], 9.0);

        // R2: the library folder is unchanged, and scratch audio is gone.
        assert_eq!(listing(&library), before);
        let work = home.join("transcripts").join("work");
        let leftovers = fs::read_dir(&work).map(|d| d.count()).unwrap_or(0);
        assert_eq!(leftovers, 0);

        // Second pass skips unchanged videos.
        let again = run_pass(&home, &library, &engine, None, Duration::ZERO).unwrap();
        assert_eq!(again.skipped, 2, "{again:?}");
        assert_eq!(again.transcribed, 0);
    }

    fn fake_engine(root: &Path, kind: EngineKind, body: &str) -> LocalEngine {
        let program = root.join("engine");
        script(&program, body);
        LocalEngine {
            detected: DetectedEngine {
                kind,
                program: program.clone(),
                model: root.join("model.bin"),
            },
            home: root.join("data"),
            ffmpeg: root.join("ffmpeg"),
            stop: None,
            version: "test".to_string(),
        }
    }

    #[test]
    fn missing_whisper_json_is_a_failure_not_silence() {
        let root = tempdir().unwrap();
        let engine = fake_engine(root.path(), EngineKind::WhisperCpp, "#!/bin/sh\nexit 0\n");
        let wav = root.path().join("audio.wav");
        assert!(engine
            .run_whisper_cpp(&wav, root.path(), None)
            .unwrap_err()
            .contains("did not write a readable transcript"));
    }

    #[test]
    fn failed_faster_whisper_partial_output_is_not_saved() {
        let root = tempdir().unwrap();
        let engine = fake_engine(
            root.path(),
            EngineKind::FasterWhisper,
            "#!/bin/sh\nout=''\nwhile [ $# -gt 0 ]; do if [ \"$1\" = \"--output_dir\" ]; then out=\"$2\"; fi; shift; done\nif [ -n \"$out\" ]; then printf '%s' '[{\"start\":0,\"end\":1,\"text\":\"partial\"}]' > \"$out/a.json\"; exit 1; fi\nexit 1\n",
        );
        let wav = root.path().join("audio.wav");
        let work = root.path().join("work");
        fs::create_dir_all(&work).unwrap();
        assert!(engine.run_faster_whisper(&wav, &work, None).is_err());

        // A successful fallback still returns its own complete transcript.
        let work2 = root.path().join("work2");
        fs::create_dir_all(&work2).unwrap();
        script(
            &engine.detected.program,
            "#!/bin/sh\ncase \" $* \" in *' --model '*) echo '[00:00:02.000 --> 00:00:03.000] complete'; exit 0;; esac\nout=''\nwhile [ $# -gt 0 ]; do if [ \"$1\" = \"--output_dir\" ]; then out=\"$2\"; fi; shift; done\nprintf '%s' '[{\"start\":0,\"end\":1,\"text\":\"partial\"}]' > \"$out/a.json\"\nexit 1\n",
        );
        let output = engine.run_faster_whisper(&wav, &work2, None).unwrap();
        assert_eq!(output.text, "complete");
        assert_eq!(output.segments[0].start, 2.0);
    }

    #[test]
    fn stopped_faster_whisper_does_not_run_fallback() {
        let root = tempdir().unwrap();
        let marker = root.path().join("fallback-ran");
        let body = format!(
            "#!/bin/sh\ncase \" $* \" in *' --model '*) touch '{}';; esac\nsleep 5\n",
            marker.display()
        );
        let mut engine = fake_engine(root.path(), EngineKind::FasterWhisper, &body);
        engine.stop = Some(Arc::new(AtomicBool::new(true)));
        let wav = root.path().join("audio.wav");
        let work = root.path().join("work");
        fs::create_dir_all(&work).unwrap();
        assert_eq!(
            engine.run_faster_whisper(&wav, &work, None).unwrap_err(),
            "stopped"
        );
        assert!(!marker.exists());
    }

    #[test]
    fn retry_backoff_starts_when_transcription_fails() {
        struct Failing;
        impl TranscriptionEngine for Failing {
            fn engine_id(&self) -> &str {
                "test"
            }
            fn engine_version(&self) -> &str {
                "test"
            }
            fn is_available(&self) -> bool {
                true
            }
            fn transcribe(
                &self,
                _video: &Path,
                _language: Option<&str>,
            ) -> Result<TranscriptionOutput, String> {
                std::thread::sleep(Duration::from_millis(30));
                FAILED_AT.store(now_ms(), Ordering::SeqCst);
                Err("failed".to_string())
            }
        }
        static FAILED_AT: AtomicU64 = AtomicU64::new(0);

        let root = tempdir().unwrap();
        let library = root.path().join("library");
        let home = root.path().join("data");
        fs::create_dir_all(&library).unwrap();
        let video = library.join("talk.mp4");
        fs::write(&video, b"video").unwrap();
        let catalog = home
            .join("catalog")
            .join(crate::library_scan::library_key(&library));
        fs::create_dir_all(&catalog).unwrap();
        fs::write(
            catalog.join("photos.jsonl"),
            "{\"library\":\"x\"}\n{\"path\":\"talk.mp4\"}\n",
        )
        .unwrap();
        let report = run_pass(&home, &library, &Failing, None, Duration::ZERO).unwrap();
        assert_eq!(report.failed, 1);
        let fp = file_sha256(&video).unwrap();
        let record = transcripts::load_sidecar(&home, &library, &fp)
            .unwrap()
            .unwrap();
        assert!(record.next_retry_at_ms >= FAILED_AT.load(Ordering::SeqCst) + retry_delay_ms(1));
    }
}
