#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Check that tapping an iPhone search hit that matched spoken words opens the
video at the matched segment.

Generates a synthetic video with `say` speech that starts several seconds in,
transcribes it once on this Mac with the app's on-device engine (via the
VideoTranscriptionTests suite), serves the library with albumen-mcp, pairs a
dedicated simulator, and runs AlbumenTranscriptSeekUITests. No real photo or
video is read. Everything this run creates stays under
~/albumen/runs/transcript-seek, and the simulator it creates is deleted at the end.
"""
from __future__ import annotations

import hashlib
import json
import os
import shutil
import socket
import subprocess
import sys
import time
import urllib.request
import uuid
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
RUNS = Path.home() / "albumen" / "runs"
WORK = RUNS / "transcript-seek"
BUNDLE = "photos.albumen.browse.ios"
SIM_NAME = "Albumen Transcript Seek"
OPENER = urllib.request.build_opener(urllib.request.ProxyHandler({}))
LEAD_SILENCE = 6
PHRASE = "The orange kayak crossed the quiet river at sunrise."
QUERY = "orange kayak"


def log(msg: str) -> None:
    print(f"[{time.strftime('%H:%M:%S')}] {msg}", flush=True)


def run(cmd, **kw):
    kw.setdefault("timeout", 900)
    return subprocess.run([str(c) for c in cmd], capture_output=True, text=True, **kw)


def free_port() -> int:
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def http(method, url, token=None, body=None):
    data = None if body is None else json.dumps(body).encode()
    req = urllib.request.Request(url, data=data, method=method)
    if token:
        req.add_header("Authorization", f"Bearer {token}")
    if data is not None:
        req.add_header("Content-Type", "application/json")
    try:
        with OPENER.open(req, timeout=20) as r:
            return r.status, json.loads(r.read() or b"{}")
    except urllib.error.HTTPError as e:
        return e.code, {}


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def library_key(library: Path) -> str:
    text = os.path.abspath(library).rstrip("/")
    return hashlib.sha256(text.encode()).hexdigest()


def make_fixtures(lib: Path) -> None:
    lib.mkdir(parents=True, exist_ok=True)
    speech = WORK / "speech.aiff"
    r = run(["/usr/bin/say", "-o", speech, PHRASE])
    if r.returncode != 0:
        raise RuntimeError("say failed: " + r.stderr)
    # Speech begins LEAD_SILENCE seconds into a 16 second clip.
    silence = WORK / "silence.wav"
    r = run(["ffmpeg", "-loglevel", "error", "-y", "-f", "lavfi", "-i", "anullsrc=r=22050:cl=mono",
             "-t", str(LEAD_SILENCE), silence])
    if r.returncode != 0:
        raise RuntimeError("ffmpeg silence failed: " + r.stderr[-800:])
    r = run([
        "ffmpeg", "-loglevel", "error", "-y",
        "-i", silence, "-i", speech,
        "-f", "lavfi", "-i", "testsrc=size=640x480:rate=30:duration=16",
        "-filter_complex", "[0:a][1:a]concat=n=2:v=0:a=1,apad[a]",
        "-map", "2:v", "-map", "[a]", "-t", "16",
        "-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "aac",
        lib / "garden-talk.mp4",
    ])
    if r.returncode != 0:
        raise RuntimeError("ffmpeg failed: " + r.stderr[-800:])
    r = run([
        "ffmpeg", "-loglevel", "error", "-y", "-f", "lavfi",
        "-i", "color=c=green:size=640x480:rate=30:duration=3", "-an",
        "-c:v", "libx264", "-pix_fmt", "yuv420p", lib / "silent-clip.mp4",
    ])
    if r.returncode != 0:
        raise RuntimeError("ffmpeg failed: " + r.stderr[-800:])
    for i, color in enumerate(["red", "yellow", "blue"]):
        run([
            "ffmpeg", "-loglevel", "error", "-y", "-f", "lavfi",
            "-i", f"color=c={color}:size=800x600", "-frames:v", "1", lib / f"card-{i}.jpg",
        ])


def manifest(folder: Path) -> dict:
    out = {}
    for p in sorted(folder.rglob("*")):
        if p.is_file():
            st = p.stat()
            out[str(p.relative_to(folder))] = (st.st_size, st.st_mtime_ns, sha256_file(p))
    return out


def main() -> int:
    if shutil.disk_usage(RUNS).free < 50 * 1000**3:
        print("less than 50 GB free", file=sys.stderr)
        return 1
    if WORK.exists():
        shutil.rmtree(WORK)
    lib = WORK / "library"
    home = WORK / "server-home"
    phone = WORK / "phone-home"
    for p in (lib, home, phone):
        p.mkdir(parents=True)
    sim = None
    server = None
    result = 1
    try:
        # Build the phone app from this checkout so the check never drives a stale build.
        log("building the iPhone app")
        ios_log = WORK / "ios-build.log"
        with open(ios_log, "w") as f:
            r = subprocess.run([
                "xcodebuild", "build",
                "-project", str(ROOT / "mobile/macos/Albumen.xcodeproj"),
                "-scheme", "AlbumenIOS", "-configuration", "Debug",
                "-destination", "generic/platform=iOS Simulator",
                "-derivedDataPath", str(RUNS / "transcript-seek-ios"),
                "CODE_SIGNING_ALLOWED=NO",
            ], stdout=f, stderr=subprocess.STDOUT, cwd=ROOT, timeout=1800)
        if r.returncode != 0:
            errors = [l for l in ios_log.read_text(errors="replace").splitlines() if "error:" in l]
            raise RuntimeError(f"iPhone app build failed; see {ios_log}\n" + "\n".join(errors[:8]))

        log("generating synthetic spoken video and photos")
        make_fixtures(lib)
        before = manifest(lib)

        log("building the library server")
        cargo = WORK / "cargo"
        r = run(["cargo", "build", "-q", "--release", "-p", "albumen-mcp", "--locked", "--target-dir", cargo], cwd=ROOT, timeout=3600)
        if r.returncode != 0:
            raise RuntimeError("server build failed: " + r.stderr[-2000:])
        mcp = cargo / "release" / "albumen-mcp"

        port = free_port()
        env = dict(os.environ)
        env.update({
            "ALBUMEN_HOME": str(home),
            "ALBUMEN_LAN_PORT": str(port),
            "ALBUMEN_LAN_ADVERTISE": "none",
            "ALBUMEN_NO_OPEN": "1",
        })
        (home / "device-id").write_text("seek-" + uuid.uuid4().hex + "\n")
        with open(WORK / "scan.log", "w") as f:
            r = subprocess.run([str(mcp), "--library", str(lib), "--scan-stream"], env=env, stdout=subprocess.DEVNULL, stderr=f)
        if r.returncode != 0:
            raise RuntimeError("scan failed")

        log("transcribing the synthetic video on this Mac")
        helper = WORK / "transcribe-fixture"
        r = run(["swiftc", "-O", "-o", helper] + [str(p) for p in sorted((ROOT / "mobile/macos/Shared").glob("*.swift"))
                if p.name not in {"FolderLibrary.swift", "LibraryModel.swift", "LibraryViews.swift", "RemoteSyncViews.swift", "ThumbnailStore.swift"}]
                + [str(ROOT / "scripts/transcript-fixture-main.swift")], timeout=900)
        if r.returncode != 0:
            raise RuntimeError("helper build failed: " + r.stderr[-3000:])
        r = run([helper, lib, home], timeout=600)
        print(r.stdout, r.stderr)
        if r.returncode != 0:
            raise RuntimeError("transcription helper failed")

        index_path = home / "transcripts" / "libraries" / f"{library_key(lib)}.json"
        if not index_path.is_file():
            found = list((home / "transcripts" / "libraries").glob("*.json"))
            raise RuntimeError(f"library index not at {index_path}; found {found}")
        index = json.loads(index_path.read_text())
        entry = index["items"].get("garden-talk.mp4")
        if not entry or entry["status"] != "ready":
            raise RuntimeError(f"spoken video has no ready transcript: {entry}")
        seg = next((s for s in entry["segments"] if "kayak" in s["text"].lower()), None)
        if seg is None:
            raise RuntimeError(f"no segment contains the phrase: {entry['segments']}")
        segment_start = float(seg["start"])
        log(f"transcript: {entry['text']!r}")
        log(f"segments: {json.dumps(entry['segments'])}")
        log(f"matched segment starts at {segment_start:.2f}s")

        with open(WORK / "server.log", "w") as f:
            server = subprocess.Popen([str(mcp), "--library", str(lib), "--serve-lan"], env=env,
                                      stdin=subprocess.PIPE, stdout=f, stderr=subprocess.STDOUT, start_new_session=True)
        status = None
        for _ in range(60):
            try:
                status = json.loads((home / "lan-server.json").read_text())
                if status.get("port") == port:
                    break
            except Exception:
                pass
            time.sleep(1)
        base = f"http://127.0.0.1:{port}"
        code, minted = http("POST", base + "/v1/admin/pairing", status["admin_token"], {})
        if code != 200:
            raise RuntimeError(f"pairing code failed {code}")
        code, paired = http("POST", base + "/v1/pair", None, {"token": minted["token"], "device_name": "Simulator"})
        if code != 200:
            raise RuntimeError(f"pair failed {code}")
        token = paired["token"]
        for _ in range(90):
            code, info = http("GET", base + "/v1/library", token)
            if code == 200:
                break
            time.sleep(2)
        code, tr = http("GET", base + "/v1/transcripts", token)
        log(f"GET /v1/transcripts -> {code}: {json.dumps(tr)[:800]}")
        if code != 200 or not any(i.get("path") == "garden-talk.mp4" and i.get("segments") for i in tr.get("items", [])):
            raise RuntimeError("API did not return segments")

        log("creating the dedicated simulator")
        listing = json.loads(run(["xcrun", "simctl", "list", "devices", "available", "-j"]).stdout)
        ref = None
        for runtime, devices in listing["devices"].items():
            for d in devices:
                if d.get("name") == "Albumen 15 Pro":
                    ref = (runtime, d["deviceTypeIdentifier"])
        if ref is None:
            raise RuntimeError("reference simulator type not found")
        r = run(["xcrun", "simctl", "create", SIM_NAME, ref[1], ref[0]])
        if r.returncode != 0:
            raise RuntimeError("could not create simulator: " + r.stderr)
        sim = r.stdout.strip()
        run(["xcrun", "simctl", "boot", sim])
        run(["xcrun", "simctl", "bootstatus", sim, "-b"], timeout=600)
        app = RUNS / "transcript-seek-ios" / "Build/Products/Debug-iphonesimulator/AlbumenIOS.app"
        r = run(["xcrun", "simctl", "install", sim, app])
        if r.returncode != 0:
            raise RuntimeError("install failed: " + r.stderr)
        pairing = {
            "base_url": base,
            "library_name": paired.get("library_name", "Library"),
            "token": token,
            "device_id": paired["device_id"],
            "host_id": paired["host_id"],
        }
        (phone / "paired-mac.json").write_text(json.dumps(pairing))
        os.chmod(phone / "paired-mac.json", 0o600)
        wenv = dict(os.environ)
        wenv["SIMCTL_CHILD_ALBUMEN_HOME"] = str(phone)
        run(["xcrun", "simctl", "launch", sim, BUNDLE], env=wenv)
        for _ in range(60):
            if (phone / "saved-library.json").exists():
                break
            time.sleep(2)
        time.sleep(8)
        run(["xcrun", "simctl", "terminate", sim, BUNDLE])
        saved = phone / "saved-library.json"
        log(f"phone saved library: {saved.exists()}")

        log("running the UI test")
        tenv = dict(os.environ)
        tenv["TEST_RUNNER_ALBUMEN_SEEK_HOME"] = str(phone)
        tenv["TEST_RUNNER_ALBUMEN_SEEK_QUERY"] = QUERY
        tenv["TEST_RUNNER_ALBUMEN_SEEK_SEGMENT_START"] = f"{segment_start:.3f}"
        with open(WORK / "uitest.log", "w") as f:
            r = subprocess.run([
                "xcodebuild", "test", "-project", str(ROOT / "mobile/macos/UITests/AlbumenUITests.xcodeproj"),
                "-scheme", "AlbumenUITests", "-destination", f"platform=iOS Simulator,id={sim}",
                "-derivedDataPath", str(WORK / "uitest-build"), "CODE_SIGNING_ALLOWED=NO",
                "-only-testing:AlbumenUITests/AlbumenTranscriptSeekUITests/testTranscriptHitOpensVideoAtMatchedSegment",
            ], stdout=f, stderr=subprocess.STDOUT, env=tenv, timeout=1800)
        text = (WORK / "uitest.log").read_text(errors="replace")
        for line in text.splitlines():
            if any(k in line for k in ("SEEK", "error:", "passed", "failed", "XCTAssert", "TEST")):
                print(line)
        result = r.returncode
        if manifest(lib) != before:
            print("FAIL: the synthetic library folder changed")
            result = 1
        else:
            print("PASS: synthetic library folder unchanged (R2)")
    except Exception as e:
        print("ERROR:", e)
        result = 1
    finally:
        if sim:
            run(["xcrun", "simctl", "terminate", sim, BUNDLE])
            run(["xcrun", "simctl", "terminate", sim, "photos.albumen.uitests.xctrunner"])
            run(["xcrun", "simctl", "shutdown", sim])
            run(["xcrun", "simctl", "delete", sim])
            left = run(["xcrun", "simctl", "list", "devices"]).stdout
            print("simulator deleted" if sim not in left else "WARNING: simulator still listed")
        if server is not None and server.poll() is None:
            try:
                server.stdin.close()
                server.wait(timeout=10)
            except Exception:
                server.terminate()
        left = run(["ps", "-ax", "-o", "command="]).stdout
        print("app processes left:", sum(1 for l in left.splitlines() if "transcript-seek" in l and "AlbumenIOS" in l))
    return result


if __name__ == "__main__":
    sys.exit(main())
