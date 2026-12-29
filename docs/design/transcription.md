# Transcription: opening a search hit at the spoken moment, and Linux/NAS engines

**First principle: metadata and original quality are never lost, and speech stays on the user's own hardware.**

This note extends [local-transcription.md](local-transcription.md), which describes how videos are transcribed on the Mac, how transcripts are stored, and how phones search them.

## Opening a transcript search hit at the spoken moment

- Each transcript keeps timed segments: `{ "start": <seconds>, "end": <seconds>, "text": <string> }`.
- `GET /v1/transcripts` returns those segments for every ready transcript, so a paired phone knows when each phrase was spoken.
- When a search result matched spoken words, the result carries the start of the matched segment. The matched segment is the first segment that contains every search term, or else the first segment that contains any term.
- Tapping that result opens the video and starts playback about one second before the matched segment's start (never before 0:00), so the first syllable is not cut off. The matched phrase appears briefly at the top of the viewer.
- Moving to another item in the viewer clears the jump, so the next video starts normally.

### Existing transcripts

Transcripts written by earlier versions already carried segments. A ready transcript that stored only plain text, with no segments, is given one segment covering the whole text from the start (`start: 0`, `end: 0`).

- Stored sidecars and the per-library index under `<ALBUMEN_HOME>/transcripts/` are migrated by the library server's background transcription loop on Linux/NAS. On macOS, the Mac app migrates them in its serialized transcription queue before writing any transcript, even when transcription is turned off.
- The migration is idempotent: a second run finds segments already present and rewrites nothing.
- `GET /v1/transcripts` also fills in that segment when it answers, so phones receive segment times even before the stored files are migrated.
- Phones fill in the same segment when they read a saved transcript.

## Linux/NAS speech engines

On Linux, NAS, and other library computers without a built-in engine, the library server transcribes videos with a local speech engine the user already has. Albumen never installs, downloads, or updates an engine or a model.

### Finding an engine

The server looks on `PATH`, in this order:

| Program | Engine |
| --- | --- |
| `whisper-cli` | whisper.cpp |
| `whisper-cpp` | whisper.cpp |
| `whisper.cpp` | whisper.cpp |
| `faster-whisper` | faster-whisper |

A model must also be set, either by the environment variable `ALBUMEN_TRANSCRIBE_MODEL` or in `<ALBUMEN_HOME>/transcription.json`:

```json
{ "model": "/path/to/ggml-model.bin" }
```

For whisper.cpp the model is a model file. For faster-whisper it is a model folder or file already on the computer. `ffmpeg` on `PATH` is used to read the audio from each video. `ALBUMEN_TRANSCRIBE=0` (or `false`, `off`, `no`) turns transcription off.

### Running

- Audio is decoded to 16 kHz mono WAV inside `<ALBUMEN_HOME>/transcripts/work/`, the engine writes its output there, and the scratch files are removed afterwards.
- whisper.cpp runs as `whisper-cli -m <model> -f <wav> -oj -np -of <work>/out` and reads `out.json`.
- faster-whisper runs with `--model_size_or_path <model> --output_format json --output_dir <work>/fw`, and falls back to `--model <model>` with timestamped console lines for command lines that use that form.
- Segment times from the engine are stored with the transcript, keyed by the video's SHA-256 fingerprint, in the same sidecar format the Mac uses.
- Videos are read only. Every write stays in Albumen's data folder, and `python3 scripts/check-dest-writes.py` checks this.
- The pass runs one video at a time at low priority, skips unchanged files, and retries failures with the same backoff as the Mac.

### Status

`GET /v1/transcripts` includes a `transcription` object with a `label`. Settings on paired devices and on the library computer show that label as one quiet line:

| Situation | Label |
| --- | --- |
| Engine and model found | `Transcription: on (whisper.cpp)` or `Transcription: on (faster-whisper)` |
| No engine, no model, missing model, or no ffmpeg | `Transcription: needs a speech engine` |
| Turned off with `ALBUMEN_TRANSCRIBE=0` | `Transcription: off` |
| macOS, where the app uses the built-in on-device engine | `Transcription: on` |

When no engine is found, nothing else happens: no dialog, no prompt, and no suggestion to install anything.

## Checks

- `bash scripts/check-transcript-seek.sh` builds the current iPhone app and a synthetic video with generated speech that starts six seconds in, transcribes it on the Mac, serves it, and uses a dedicated simulator to tap the search hit and confirm the video opens near the matched segment.
- `cargo test -p albumen-mcp --locked --test transcripts_lan` and the `transcription_engine` unit tests cover segment migration, engine detection, output parsing, and storage staying in the data folder.
- `swift test --filter VideoTranscriptionTests` covers the phone and Mac side, including segment migration.
