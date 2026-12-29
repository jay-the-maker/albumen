# Automatic local video transcription

**First principle: metadata and original quality are never lost, and speech stays on the user's own hardware.**

Every video in an Albumen library gets a local transcript built once on the user's library computer—no cloud service, no account, no model-download prompts. Paired phones receive compact transcript sidecars alongside the catalog so typing a spoken phrase in search finds the video, even offline.

## Engine choice

- **macOS 26+ (primary):** Apple's built-in on-device `SpeechAnalyzer` and `SpeechTranscriber` (`Speech` framework, `.timeIndexedTranscriptionWithAlternatives` preset). It runs 100% on-device with preinstalled OS assets, reads audio directly from `.mp4` / `.mov` / `.m4v` via `AVAudioFile` (after checking for an audio track with `AVURLAsset`), produces word/segment timestamps, and requires no external tools, no installs, and no permission prompts.
- **macOS 14–25 (fallback):** `SFSpeechRecognizer` with `requiresOnDeviceRecognition = true`, used only when already authorized and supported on-device. Never prompts or nags.
- **Unavailable locales/systems:** Degrades quietly (no transcript written, no dialog, no nag).
- **Linux / NAS (follow-up):** Both Swift (`VideoTranscriptionEngine` protocol) and Rust (`TranscriptionEngine` trait in `mcp/src/transcripts.rs`) define a clean engine interface over the exact same on-disk sidecar schema. A future local engine (such as `whisper.cpp`) can plug into `mcp/src/transcripts.rs` on Linux/NAS without changing storage, LAN sync, or iPhone search.

## Storage layout

All transcript data lives exclusively inside Albumen's own data folder (`<ALBUMEN_HOME>/transcripts/`), never in the user's photo folders and never on an archive volume:

```text
<ALBUMEN_HOME>/transcripts/
  by-sha/<hh>/<sha256>.json        # Content-addressed transcript sidecar
  libraries/<library-key>.json     # Per-library path -> fingerprint + search index
```

### Sidecar schema (`by-sha/<hh>/<sha256>.json`, `v: 1`)

- `v`: `1`
- `fingerprint`: 64-character lowercase SHA-256 hex of the video file bytes
- `status`: `"ready"` | `"no_speech"` | `"failed"`
- `text`: normalized full transcript text
- `segments`: array of `{ "start": <seconds>, "end": <seconds>, "text": <string> }`
- `language`: BCP-47 / locale identifier (e.g. `"en_US"`)
- `engine`: engine identifier (e.g. `"apple-speech-analyzer"`)
- `engine_version`: engine version string
- `updated_at_ms`: Unix epoch milliseconds
- `attempts`: failure/attempt counter
- `next_retry_at_ms`: earliest Unix epoch milliseconds for next retry when `status == "failed"`
- `last_error`: optional error summary when `status == "failed"`
- `content_sha256`: SHA-256 of canonical `fingerprint|status|language|engine|engine_version|text|segments` for corruption detection

### Per-library index (`libraries/<library-key>.json`, `v: 1`)

Maps each catalog relative path to `{ fingerprint, size, mtime_ms, status, text, segments, language, updated_at_ms }`.
- Unchanged `(size, mtime_ms)` with a valid `by-sha` sidecar skips both hashing and transcription.
- A renamed or moved video hashes to the same `fingerprint` and reuses the existing `by-sha` sidecar without re-transcribing.
- A video with no audio track or no recognized speech records `status: "no_speech"` so it is not retried forever.

## Throttling and self-healing

- The Mac background worker runs at `TaskPriority.background` with concurrency 1 and yields between videos (`throttleDelayMs`, default 250 ms; configurable, and `ALBUMEN_TRANSCRIBE=0` disables background transcription).
- Transient failures record `status: "failed"` with exponential backoff (60 s, 5 m, 30 m, 2 h, 12 h, capped at 24 h).
- Corrupted, truncated, mismatched-fingerprint, or checksum-invalid sidecars are detected on load and rebuilt automatically.

## Phone sync and search

- `albumen-mcp` exposes `GET /v1/transcripts` (same paired-device bearer auth as `/v1/annotations`, with optional `?q=<phrase>` filter).
- The iPhone fetches `/v1/transcripts` during library sync and stores it in `SavedLibrarySnapshot` for offline search. The iPhone never transcribes originals itself.
- `LibrarySearch` matches query terms against transcript text alongside filenames, folders, dates, favorites, ratings, and albums, and extracts a concise matching snippet with timestamp.
- During active search, matching video tiles show a compact bottom snippet overlay without reducing the iPhone grid area.

## Requirements check (R1–R10)

| Req | How this design upholds it |
| --- | --- |
| **R1** | Videos are opened read-only; originals and metadata are never modified. |
| **R2** | All writes stay under `<ALBUMEN_HOME>/transcripts/`; both Swift (`AlbumenDataFolder.refuseInsideLibrary`) and Rust (`albumen_ingest::dest` + inside-library guard) enforce zero writes outside the data folder. `check-dest-writes.py` stays clean. |
| **R3** | Sidecars are keyed by full 256-bit SHA-256 content fingerprint; moving or renaming a video reuses its transcript. |
| **R4** | Sharded 2-hex `by-sha/` layout, incremental `(size, mtime_ms)` skip, fingerprint deduplication, background QoS, concurrency 1, inter-file throttle. |
| **R5** | iPhone only reads synced transcript sidecars (`GET /v1/transcripts` + offline snapshot); transcription worker is `#if os(macOS)` only. |
| **R6** | Transcript match snippets appear only as a compact overlay inside matching video tiles during active search; grid remains >=75% of screen. |
| **R7** | On by default with sane defaults, zero accounts, zero nags, zero model-download prompts; degrades quietly when speech recognition is unavailable. |
| **R8** | Failed runs retry with exponential backoff; corrupted or checksum-mismatched sidecars are detected and rebuilt. |
| **R9** | General-case design with no hardcoded paths, device names, or serial numbers; engine interface supports future Linux/NAS engines. |
| **R10** | Search runs in memory over the synced transcript dictionary off the main actor; video playback remains unaffected. |

