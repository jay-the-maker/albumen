#!/usr/bin/env bash
# Write a synthetic archive corpus. Bytes are markers, not photographs.
# Usage: scripts/generate-archive-corpus.sh DIRECTORY
# ALBUMEN_LARGE_BYTES overrides the stream length (default: 4 GiB + 1).
set -euo pipefail

dest=${1:?usage: scripts/generate-archive-corpus.sh DIRECTORY}
large=${ALBUMEN_LARGE_BYTES:-4294967297}

python3 - "$dest" "$large" <<'PY'
import os
import sys

dest = sys.argv[1]
large = int(sys.argv[2])
os.makedirs(dest, exist_ok=True)

def put(rel, data):
    path = os.path.join(dest, rel)
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "wb") as handle:
        handle.write(data if isinstance(data, bytes) else data.encode("utf-8"))

put("photos/2020-01-02-view.jpg", "synthetic-jpeg")
put("raw/IMG_0003.dng", "synthetic-raw")
put("video/2020-03-04-clip.mov", "synthetic-video")
put("live/IMG_0002.heic", "synthetic-live-still")
put("live/IMG_0002.mov", "synthetic-live-movie")
put("live/IMG_0002.xmp", "synthetic-sidecar-xmp")
put("live/IMG_0002.aae", "synthetic-sidecar-aae")
put("dates/nodate.jpg", "synthetic-missing-date")
put("dates/trip-2021-08-09-view.jpg", "synthetic-date-not-at-start")
put("dup/alpha.jpg", "synthetic-duplicate-bytes")
put("dup/beta.jpg", "synthetic-duplicate-bytes")
put("clash/SAME.jpg", "synthetic-case-a")
put("clash/same.JPG", "synthetic-case-b")
put("errata/.DS_Store", "synthetic-dotfile")
put("errata/._sidecar.jpg", "synthetic-appledouble")
put("errata/empty.jpg", b"")
put("errata/fetch.part", "synthetic-partial")
put("errata/page.crdownload", "synthetic-crdownload")
put("notes/notes.txt", "synthetic-note")
# NFC café. A second spelling is not required for the coverage check.
put("unicode/caf\u00e9.jpg", "synthetic-unicode")

large_rel = "large/2020-06-01-stream.mov"
large_path = os.path.join(dest, large_rel)
os.makedirs(os.path.dirname(large_path), exist_ok=True)
fd = os.open(large_path, os.O_CREAT | os.O_TRUNC | os.O_WRONLY, 0o644)
os.ftruncate(fd, large)
os.close(fd)
print(f"corpus {dest} files={sum(len(names) for _, _, names in os.walk(dest))} large_bytes={large}")
PY
