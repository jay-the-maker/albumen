#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Measure iPhone launch, photo opening and grid scrolling in the simulator.

Generates a synthetic library, serves it with albumen-mcp --serve-lan, pairs the
app using a data folder of its own, and repeats an XCUITest. No real photo is
read. See docs/design/speed-baseline.md.
"""
from __future__ import annotations

import argparse
import csv
import datetime as dt
import fcntl
import json
import math
import os
import shutil
import signal
import threading
import socket
import sqlite3
import statistics
import struct
import subprocess
import sys
import tempfile
import time
import unittest
import urllib.error
import urllib.request
import uuid
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
BUNDLE = "photos.albumen.browse.ios"
SIM_NAME = "Albumen Speed Baseline"
REFERENCE_SIM = "Albumen 15 Pro"
OPENER = urllib.request.build_opener(urllib.request.ProxyHandler({}))


def run(cmd, **kw):
    return subprocess.run([str(c) for c in cmd], capture_output=True, text=True, **kw)


def log(text: str) -> None:
    print(f"[{dt.datetime.now().astimezone().isoformat(timespec='seconds')}] {text}", flush=True)


def read_events(path: Path) -> list:
    if not path.exists():
        return []
    rows = []
    for line in path.read_bytes().splitlines():
        try:
            rows.append(json.loads(line))
        except ValueError:
            continue  # a line may still be in the middle of a write
    return rows


def percentile(values: list, p: float) -> float:
    ordered = sorted(values)
    return ordered[max(0, math.ceil(p * len(ordered)) - 1)]


def summarize(runs: list) -> dict:
    collected: dict = {}
    for item in runs:
        if not item.get("ok"):
            continue
        for name, metric in item["metrics"].items():
            entry = collected.setdefault(name, {"unit": metric["unit"], "values": []})
            entry["values"].extend(metric["values"])
    result = {}
    for name, entry in collected.items():
        v = entry["values"]
        if v:
            result[name] = {
                "unit": entry["unit"],
                "count": len(v),
                "median": round(statistics.median(v), 3),
                "p95": round(percentile(v, 0.95), 3),
                "min": round(min(v), 3),
                "max": round(max(v), 3),
            }
    return result


def parse_run(app: list, test: list, xctest: list) -> dict:
    """Turn one run's app events, test events and XCTest metrics into samples."""
    metrics: dict = {}

    def put(name, unit, values):
        values = [float(v) for v in values]
        if not values or any(not math.isfinite(v) or v < 0 for v in values):
            raise RuntimeError(f"missing or invalid measurement: {name}")
        metrics[name] = {"unit": unit, "values": [round(v, 3) for v in values]}

    grid = [e for e in app if e.get("event") == "grid"]
    opened = [e for e in app if e.get("event") == "open"]
    observed = [e for e in test if e.get("event") == "opened"]
    if len(grid) != 1 or len(opened) != 4 or len(observed) != 4:
        raise RuntimeError(
            f"incomplete run: {len(grid)} grid events, {len(opened)} photo events, "
            f"{len(observed)} observed openings"
        )
    first = [e["photo"] for e in opened[:3]]
    if len(set(first)) != 3 or opened[3]["photo"] != first[0]:
        raise RuntimeError("the test did not open three different photos and then reopen the first")
    if any(e["photo"].startswith("phone:") for e in opened):
        raise RuntimeError("the test opened a photo from the simulator itself instead of the synthetic library")
    put("first_grid_ms", "ms", [grid[0].get("launch_ms", float("nan"))])
    put("process_to_first_grid_ms", "ms", [grid[0].get("process_ms", float("nan"))])
    put("open_photo_ms", "ms", [e["ms"] for e in opened[:3]])
    put("open_photo_cached_ms", "ms", [opened[3]["ms"]])
    put("open_photo_test_ms", "ms", [e["ms"] for e in observed[:3]])

    windows = []
    start = None
    for e in test:
        if e.get("event") == "scroll_start" and e.get("measured"):
            start = e["t"]
        elif e.get("event") == "scroll_end" and e.get("measured") and start is not None:
            windows.append((start, e["t"]))
            start = None
    frames = [
        f for e in app if e.get("event") == "frames" for f in e["frames"]
        if any(a <= f[0] <= b for a, b in windows)
    ]
    if not frames:
        raise RuntimeError("no display frames were recorded while scrolling")
    intervals = [f[1] for f in frames]
    hitches = [f for f in frames if f[1] > 1.5 * f[2]]
    hitch_ms = sum(f[1] - f[2] for f in hitches)
    seconds = sum(intervals) / 1000
    put("scroll_fps", "fps", [1000 / statistics.mean(intervals)])
    put("scroll_frame_p95_ms", "ms", [percentile(intervals, 0.95)])
    put("scroll_frames", "count", [len(frames)])
    put("scroll_hitches", "count", [len(hitches)])
    put("scroll_hitch_ms", "ms", [hitch_ms])
    put("scroll_hitch_time_ratio", "ms/s", [hitch_ms / seconds])

    found_clock = False
    for test_case in xctest:
        for test_run in test_case.get("testRuns", []):
            for metric in test_run.get("metrics", []):
                values = metric.get("measurements") or []
                if not values:
                    continue
                label = metric.get("displayName", "metric")
                identifier = metric.get("identifier", "")
                unit = metric.get("unitOfMeasurement", "")
                name = "xctest: " + label
                if identifier:
                    name += f" [{identifier}]"
                # XCTest can report values that are not finite when a metric is unavailable.
                finite = [float(v) for v in values if isinstance(v, (int, float)) and math.isfinite(v) and v >= 0]
                if finite:
                    put(name, unit, finite)
                    if "clock" in (label + identifier).lower():
                        found_clock = True
    if not found_clock:
        raise RuntimeError("XCTest did not report its clock metric")
    return metrics


def unique_jpeg(base: bytes, index: int) -> bytes:
    if base[:2] != b"\xff\xd8":
        raise RuntimeError("generated image is not a JPEG")
    payload = f"albumen synthetic {index:08d}".encode("ascii")
    return base[:2] + b"\xff\xfe" + struct.pack(">H", len(payload) + 2) + payload + base[2:]


def generate_library(folder: Path, items: int) -> None:
    with tempfile.TemporaryDirectory(prefix="generate-", dir=str(folder.parent)) as tmp:
        bases = []
        for i in range(12):
            out = Path(tmp) / f"base-{i}.jpg"
            r = run([
                "ffmpeg", "-loglevel", "error", "-y", "-f", "lavfi",
                "-i", f"gradients=size=1280x960:rate=1:seed={i + 1}", "-frames:v", "1",
                "-vf", f"hue=h={i * 30}", "-q:v", "6", str(out),
            ])
            if r.returncode != 0:
                raise RuntimeError("could not generate synthetic images: " + r.stderr[-500:])
            bases.append(out.read_bytes())
        first_day = dt.datetime(2024, 1, 1, 12, 0, 0)
        for i in range(items):
            day = first_day + dt.timedelta(days=i // 100)
            sub = folder / day.strftime("%Y-%m-%d")
            if i % 100 == 0:
                sub.mkdir(parents=True, exist_ok=True)
            path = sub / f"IMG_{i + 1:05d}.jpg"
            path.write_bytes(unique_jpeg(bases[i % len(bases)], i))
            stamp = (day + dt.timedelta(seconds=i % 100)).timestamp()
            os.utime(path, (stamp, stamp))


def manifest(folder: Path) -> dict:
    result = {}
    for base, _dirs, files in os.walk(folder):
        for name in files:
            p = Path(base) / name
            st = p.stat()
            result[str(p.relative_to(folder))] = (st.st_size, st.st_mtime_ns)
    return result


def other_builds() -> list:
    """Builds, UI tests and requirement gates already running on this Mac."""
    out = run(["ps", "-ax", "-o", "pid=,ppid=,command="]).stdout
    rows = []
    parents = {}
    for line in out.splitlines():
        parts = line.strip().split(None, 2)
        if len(parts) != 3:
            continue
        pid, ppid, cmd = int(parts[0]), int(parts[1]), parts[2]
        parents[pid] = ppid
        rows.append((pid, cmd))
    me = os.getpid()
    busy = []
    for pid, cmd in rows:
        ancestor = pid
        seen = set()
        while ancestor in parents and ancestor != me and ancestor not in seen:
            seen.add(ancestor)
            ancestor = parents[ancestor]
        if ancestor == me:
            continue
        words = cmd.split()
        executable = os.path.basename(words[0])
        scripts = [os.path.basename(w) for w in words[1:3]]
        names = [executable] + (scripts if executable in ("bash", "sh", "zsh", "env") else [])
        if executable in ("xcodebuild", "cargo") or any(
            n.startswith("archive-ios-testflight") or n == "requirements-gate.sh" for n in names
        ):
            busy.append(f"{pid} {executable} " + " ".join(scripts))
    return busy


def port_busy(port: int) -> bool:
    for family, host in ((socket.AF_INET, "127.0.0.1"), (socket.AF_INET6, "::1")):
        try:
            with socket.socket(family, socket.SOCK_STREAM) as s:
                s.settimeout(0.5)
                if s.connect_ex((host, port)) == 0:
                    return True
        except OSError:
            pass
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        try:
            s.bind(("0.0.0.0", port))
        except OSError:
            return True
    return False


class Harness:
    def __init__(self, args):
        self.args = args
        self.runs_dir = Path(os.environ.get("ALBUMEN_RUNS", str(Path.home() / "albumen" / "runs"))).expanduser().resolve()
        stamp = dt.datetime.now().strftime("%Y%m%dT%H%M%S")
        self.work = self.runs_dir / "ios-speed" / f"{stamp}-{uuid.uuid4().hex[:6]}"
        self.lib = self.work / "lib"
        self.home = self.work / "home"
        self.phone = self.work / "phone"
        self.port = args.port
        self.sim = None
        self.sim_info = {}
        self.booted = False
        self.installed = False
        self.previous_app = None
        self.server = None
        self.token = None
        self.results = []
        self.discarded = []
        self.failures = []
        self.started = dt.datetime.now().astimezone().isoformat(timespec="seconds")
        self.app_build = self.runs_dir / "ios-speed-build"
        self.test_build = self.runs_dir / "ios-speed-uitest-build"
        self.cargo = self.runs_dir / "ios-speed-cargo"

    def wait_idle(self):
        deadline = time.time() + self.args.wait
        announced = False
        while True:
            busy = other_builds()
            if not busy:
                return
            if not announced:
                log("waiting for other builds or tests: " + "; ".join(busy))
                announced = True
            if time.time() >= deadline:
                raise RuntimeError("other builds or tests are still running: " + "; ".join(busy))
            time.sleep(10)

    def step(self, label: str, cmd: list, logfile: str, env=None, timeout=1800):
        self.wait_idle()
        log(label)
        path = self.work / logfile
        with open(path, "w") as f:
            p = subprocess.Popen([str(c) for c in cmd], cwd=str(ROOT), env=env, stdout=f,
                                 stderr=subprocess.STDOUT, start_new_session=True)
            try:
                rc = p.wait(timeout=timeout)
            except BaseException:
                # Only the process group this command started.
                try:
                    os.killpg(p.pid, signal.SIGTERM)
                    p.wait(timeout=10)
                except (ProcessLookupError, subprocess.TimeoutExpired):
                    try:
                        os.killpg(p.pid, signal.SIGKILL)
                    except ProcessLookupError:
                        pass
                    p.wait()
                raise
        if rc != 0:
            tail = path.read_text(errors="replace").splitlines()[-25:]
            errors = [line for line in path.read_text(errors="replace").splitlines() if "error:" in line]
            detail = "\n".join(errors[:15] if errors else tail)
            raise RuntimeError(f"{label} failed with exit code {rc}; see {path}\n{detail}")

    def http(self, method, path, token=None, body=None):
        data = None if body is None else json.dumps(body).encode()
        req = urllib.request.Request(f"http://127.0.0.1:{self.port}{path}", method=method, data=data)
        if token:
            req.add_header("Authorization", "Bearer " + token)
        try:
            with OPENER.open(req, timeout=30) as r:
                return r.status, json.loads(r.read() or b"{}")
        except urllib.error.HTTPError as e:
            return e.code, None
        except (urllib.error.URLError, OSError, ValueError):
            return 0, None

    def until(self, label, check, timeout=None):
        deadline = time.time() + (timeout or self.args.setup_timeout)
        last_note = time.time()
        while time.time() < deadline:
            if self.server is not None and self.server.poll() is not None:
                raise RuntimeError(f"the library server stopped; see {self.work / 'server.log'}")
            value = check()
            if value:
                return value
            if time.time() - last_note >= 30:
                log("still waiting: " + label)
                last_note = time.time()
            time.sleep(2)
        raise RuntimeError("timed out waiting: " + label)

    def simulator(self):
        listing = json.loads(run(["xcrun", "simctl", "list", "devices", "available", "-j"]).stdout)
        available = [(runtime, d) for runtime, devices in listing.get("devices", {}).items()
                     if "iOS" in runtime for d in devices]
        if self.args.simulator:
            matches = [(r, d) for r, d in available if d["udid"] == self.args.simulator]
            if len(matches) != 1:
                raise RuntimeError("the requested simulator was not found")
        else:
            matches = [(r, d) for r, d in available if d.get("name") == SIM_NAME]
            if not matches:
                reference = [(r, d) for r, d in available if d.get("name") == REFERENCE_SIM]
                if reference:
                    runtime, ref = reference[-1]
                    dtype = ref.get("deviceTypeIdentifier")
                else:
                    runtime, dtype = None, None
                runtimes = json.loads(run(["xcrun", "simctl", "list", "runtimes", "-j"]).stdout)["runtimes"]
                ios = [r for r in runtimes if r.get("isAvailable") and r.get("name", "").startswith("iOS")]
                ios.sort(key=lambda r: [int(x) for x in r["version"].split(".")])
                if runtime is None:
                    if not ios:
                        raise RuntimeError("no iOS simulator runtime is available")
                    runtime = ios[-1]["identifier"]
                if not dtype:
                    selected = next((r for r in ios if r["identifier"] == runtime), {})
                    phones = [t for t in selected.get("supportedDeviceTypes", []) if t.get("productFamily") == "iPhone"]
                    if not phones:
                        raise RuntimeError("no iPhone simulator type is available; choose one with --simulator")
                    dtype = phones[-1]["identifier"]
                log(f"creating the dedicated simulator '{SIM_NAME}'")
                created = run(["xcrun", "simctl", "create", SIM_NAME, dtype, runtime])
                if created.returncode != 0:
                    raise RuntimeError("could not create the simulator: " + created.stderr.strip())
                matches = [(runtime, {
                    "udid": created.stdout.strip(), "deviceTypeIdentifier": dtype, "state": "Shutdown",
                })]
            if len(matches) != 1:
                raise RuntimeError(f"more than one simulator is named '{SIM_NAME}'; choose one with --simulator")
        runtime, d = matches[0]
        self.sim = d["udid"]
        self.sim_info = {
            "model_identifier": d.get("deviceTypeIdentifier", ""),
            "runtime": runtime.rsplit(".", 1)[-1],
            "state": d.get("state"),
        }

    def simulator_refresh(self):
        listing = json.loads(run(["xcrun", "simctl", "list", "devices", "-j"]).stdout)
        for devices in listing.get("devices", {}).values():
            for d in devices:
                if d["udid"] == self.sim:
                    self.sim_info["state"] = d.get("state")

    def app_running(self) -> bool:
        out = run(["ps", "-ax", "-o", "command="]).stdout
        marker = f"/Devices/{self.sim}/"
        return any(marker in line and "/AlbumenIOS.app/AlbumenIOS" in line for line in out.splitlines())

    def start(self):
        if shutil.disk_usage(self.runs_dir).free < 50 * 1000**3:
            raise RuntimeError("less than 50 GB of disk space is free")
        self.wait_idle()
        self.simulator()
        log(f"generating {self.args.items} synthetic photos in {self.work}")
        generate_library(self.lib, self.args.items)
        self.before = manifest(self.lib)

        common = ["-destination", f"platform=iOS Simulator,id={self.sim}", "CODE_SIGNING_ALLOWED=NO"]
        if not self.args.skip_build:
            self.step("building the library server",
                      ["cargo", "build", "-q", "--release", "-p", "albumen-mcp", "--locked", "--target-dir", self.cargo],
                      "build-server.log", timeout=3600)
            self.step("building the iPhone app",
                      ["xcodebuild", "build", "-project", ROOT / "mobile/macos/Albumen.xcodeproj",
                       "-scheme", "AlbumenIOS", "-derivedDataPath", self.app_build] + common,
                      "build-app.log", timeout=3600)
            self.step("building the UI test",
                      ["xcodebuild", "build-for-testing", "-project", ROOT / "mobile/macos/UITests/AlbumenUITests.xcodeproj",
                       "-scheme", "AlbumenUITests", "-derivedDataPath", self.test_build] + common,
                      "build-uitest.log", timeout=3600)
        mcp = self.cargo / "release" / "albumen-mcp"
        app = self.app_build / "Build/Products/Debug-iphonesimulator/AlbumenIOS.app"
        for p in (mcp, app):
            if not p.exists():
                raise RuntimeError(f"missing build output: {p}")

        self.wait_idle()
        log("starting the synthetic library server")
        if port_busy(self.port):
            raise RuntimeError(f"port {self.port} is already in use; stop that server or choose --port")
        host_id = "speed-" + uuid.uuid4().hex
        (self.home / "device-id").write_text(host_id + "\n")
        env = dict(os.environ)
        env.update({
            "ALBUMEN_HOME": str(self.home),
            "ALBUMEN_LAN_PORT": str(self.port),
            "ALBUMEN_LAN_ADVERTISE": "none",
            "ALBUMEN_NO_OPEN": "1",
            "ALBUMEN_PREVIEW_THREADS": "8",
        })
        # --serve-lan serves the saved catalog, so scan the generated library first.
        with open(self.work / "scan.log", "w") as f:
            r = subprocess.run([str(mcp), "--library", str(self.lib), "--scan-stream"],
                               env=env, stdout=subprocess.DEVNULL, stderr=f, timeout=self.args.setup_timeout)
        if r.returncode != 0:
            raise RuntimeError(f"scanning the synthetic library failed; see {self.work / 'scan.log'}")
        with open(self.work / "server.log", "w") as f:
            self.server = subprocess.Popen(
                [str(mcp), "--library", str(self.lib), "--serve-lan"],
                env=env, stdin=subprocess.PIPE, stdout=f, stderr=subprocess.STDOUT,
                start_new_session=True,
            )

        def server_status():
            try:
                return json.loads((self.home / "lan-server.json").read_text())
            except (OSError, ValueError):
                return None

        status = self.until("library server", server_status, 120)
        if status.get("port") != self.port or status.get("device_id") != host_id:
            raise RuntimeError("the library server did not start with the requested port and identity")
        code, minted = self.http("POST", "/v1/admin/pairing", status["admin_token"], {})
        if code != 200:
            raise RuntimeError(f"could not create a pairing code ({code})")
        code, paired = self.http("POST", "/v1/pair", None,
                                 {"token": minted["token"], "device_name": "Speed test iPhone"})
        if code != 200:
            raise RuntimeError(f"could not pair ({code})")
        self.token = paired["token"]

        def server_ready():
            code, info = self.http("GET", "/v1/library", self.token)
            if code != 200 or not isinstance(info, dict):
                return False
            previews = info.get("previews") or {}
            return info.get("photo_count") == self.args.items and previews.get("built") == self.args.items

        self.until("server catalog and previews", server_ready)

        self.wait_idle()
        self.simulator_refresh()
        if self.sim_info["state"] != "Booted":
            r = run(["xcrun", "simctl", "boot", self.sim])
            if r.returncode != 0:
                raise RuntimeError("could not boot the simulator: " + r.stderr)
            self.booted = True
        r = run(["xcrun", "simctl", "bootstatus", self.sim, "-b"], timeout=600)
        if r.returncode != 0:
            raise RuntimeError("simulator did not finish booting: " + r.stderr)
        self.wait_idle()
        if self.app_running():
            raise RuntimeError("Albumen is already running on this simulator; quit it first")
        old = run(["xcrun", "simctl", "get_app_container", self.sim, BUNDLE, "app"])
        if old.returncode == 0 and old.stdout.strip() and Path(old.stdout.strip()).is_dir():
            existing = Path(old.stdout.strip())
            if not self.args.simulator:
                # The dedicated simulator holds only this harness's own app.
                removed = run(["xcrun", "simctl", "uninstall", self.sim, BUNDLE])
                if removed.returncode != 0:
                    raise RuntimeError("could not remove the previous test app: " + removed.stderr)
            elif existing.is_dir():
                previous = self.work / "previous-app" / "AlbumenIOS.app"
                previous.parent.mkdir()
                copied = run(["ditto", existing, previous])
                if copied.returncode != 0:
                    raise RuntimeError("could not save the simulator's existing app: " + copied.stderr)
                self.previous_app = previous
        r = run(["xcrun", "simctl", "install", self.sim, app])
        self.installed = r.returncode == 0 or self.previous_app is not None
        if r.returncode != 0:
            raise RuntimeError("could not install the app: " + r.stderr)

        # The simulator's own apps can use host folders; synthetic phone data
        # stays in this run's folder, apart from the simulator's usual library.
        pairing = self.phone / "paired-mac.json"
        pairing.write_text(json.dumps({
            "base_url": f"http://127.0.0.1:{self.port}",
            "library_name": paired.get("library_name", "Library"),
            "token": paired["token"],
            "device_id": paired["device_id"],
            "host_id": paired["host_id"],
        }))
        os.chmod(pairing, 0o600)

        log("warming up: saving the library and previews on the simulator")
        warm = self.work / "warmup.app.jsonl"
        env = dict(os.environ)
        env["SIMCTL_CHILD_ALBUMEN_HOME"] = str(self.phone)
        env["SIMCTL_CHILD_ALBUMEN_SPEED_LOG"] = str(warm)
        r = run(["xcrun", "simctl", "launch", self.sim, BUNDLE], env=env)
        if r.returncode != 0:
            raise RuntimeError("could not launch the app: " + r.stderr)

        warm_started = [time.time()]
        relaunches = [0]

        def phone_ready():
            if time.time() - warm_started[0] > 10 and not self.app_running():
                # Another test or a launch right after installation can end the app.
                if relaunches[0] >= 2:
                    raise RuntimeError("the app exited repeatedly during warm-up")
                relaunches[0] += 1
                log("the app exited during warm-up; launching it again")
                again = run(["xcrun", "simctl", "launch", self.sim, BUNDLE], env=env)
                if again.returncode != 0:
                    raise RuntimeError("could not relaunch the app: " + again.stderr)
                warm_started[0] = time.time()
                return False
            db = self.phone / "previews" / "previews.sqlite"
            if not db.exists() or not (self.phone / "saved-library.json").exists():
                return False
            if not any(e.get("event") == "grid" for e in read_events(warm)):
                return False
            try:
                con = sqlite3.connect(db.as_uri() + "?mode=ro", uri=True, timeout=5)
                try:
                    n = con.execute("SELECT COUNT(*) FROM item WHERE space='g'").fetchone()[0]
                finally:
                    con.close()
            except sqlite3.Error:
                return False
            return n >= self.args.items

        self.until("phone previews", phone_ready)
        time.sleep(2)
        self.terminate_app()
        time.sleep(2)

        for n in range(1, self.args.runs + 1):
            self.measure(n)
            if self.failures:
                break

    def terminate_app(self):
        run(["xcrun", "simctl", "terminate", self.sim, BUNDLE])

    def measure(self, n: int):
        """Repeat a run only when another build or test overlapped it."""
        for attempt in range(1, 4):
            self.wait_idle()
            stop = threading.Event()
            overlaps = set()

            def watch():
                while not stop.wait(2):
                    overlaps.update(other_builds())

            watcher = threading.Thread(target=watch, daemon=True)
            watcher.start()
            before = len(self.failures)
            try:
                self._measure(n)
            finally:
                stop.set()
                watcher.join(timeout=5)
            if not overlaps:
                return
            item = self.results.pop()
            del self.failures[before:]
            suffix = f"overlap-{n}-{attempt}"
            log(f"run {n}: another build or test overlapped this measurement; discarding it")
            item["ok"] = False
            item["error"] = "another build or test ran during this measurement"
            self.discarded.append({"run": n, "attempt": attempt})
            for path in list(self.work.glob(f"run-{n}.*")):
                path.rename(self.work / (suffix + "." + path.name.split(".", 1)[1]))
            self.save()
            if self.server is not None and self.server.poll() is not None:
                raise RuntimeError("the library server stopped while another build or test was running")
        self.failures.append(f"run {n}: other builds or tests overlapped three attempts")

    def reset_phone_screen_previews(self):
        """Every run opens its first photos without a screen preview saved on the phone.

        Only the isolated test data of this run is touched. Grid previews stay.
        """
        db = self.phone / "previews" / "previews.sqlite"
        con = sqlite3.connect(str(db), timeout=10)
        try:
            with con:
                con.execute("DELETE FROM item WHERE space='s'")
        finally:
            con.close()

    def _measure(self, n: int):
        self.wait_idle()
        self.terminate_app()
        self.reset_phone_screen_previews()
        result = self.work / f"run-{n}.xcresult"
        env = dict(os.environ)
        env.update({
            "TEST_RUNNER_SPEED_DIR": str(self.work),
            "TEST_RUNNER_SPEED_RUN": str(n),
            "TEST_RUNNER_SPEED_PHONE_HOME": str(self.phone),
        })
        item = {"run": n, "ok": False}
        try:
            self.step(f"measuring run {n} of {self.args.runs}",
                      ["xcodebuild", "test-without-building",
                       "-project", ROOT / "mobile/macos/UITests/AlbumenUITests.xcodeproj",
                       "-scheme", "AlbumenUITests",
                       "-destination", f"platform=iOS Simulator,id={self.sim}",
                       "-derivedDataPath", self.test_build, "CODE_SIGNING_ALLOWED=NO",
                       "-parallel-testing-enabled", "NO", "-resultBundlePath", result,
                       "-only-testing:AlbumenUITests/AlbumenSpeedUITests/testSpeedBaseline"],
                      f"run-{n}.log", env=env, timeout=600)
            r = run(["xcrun", "xcresulttool", "get", "test-results", "metrics", "--path", result, "--compact"])
            if r.returncode != 0:
                raise RuntimeError("could not read XCTest metrics: " + r.stderr[-500:])
            app = read_events(self.work / f"run-{n}.app.jsonl")
            test = read_events(self.work / f"run-{n}.test.jsonl")
            item["metrics"] = parse_run(app, test, json.loads(r.stdout or "[]"))
            item["opened_pixels"] = [[e["width"], e["height"]] for e in app if e.get("event") == "open"]
            item["ok"] = True
            for name in ("first_grid_ms", "open_photo_ms", "scroll_fps", "scroll_hitches"):
                log(f"run {n}: {name} = {item['metrics'][name]['values']}")
        except RuntimeError as e:
            item["error"] = str(e).splitlines()[0]
            self.failures.append(f"run {n}: {item['error']}")
            log(str(e))
        finally:
            self.terminate_app()
        self.results.append(item)
        self.save()

    def save(self):
        commit = run(["git", "-C", ROOT, "rev-parse", "HEAD"]).stdout.strip()
        dirty = bool(run(["git", "-C", ROOT, "status", "--porcelain"]).stdout.strip())
        data = {
            "started_at": self.started,
            "commit": commit,
            "working_tree_modified": dirty,
            "items": self.args.items,
            "requested_runs": self.args.runs,
            "successful_runs": sum(1 for r in self.results if r["ok"]),
            "simulator": {k: v for k, v in self.sim_info.items() if k != "state"},
            "summary": summarize(self.results),
            "runs": self.results,
            "discarded_runs": self.discarded,
            "failures": self.failures,
        }
        (self.work / "results.json").write_text(json.dumps(data, indent=2) + "\n")
        with open(self.work / "results.csv", "w", newline="") as f:
            w = csv.writer(f)
            w.writerow(["run", "metric", "sample", "value", "unit"])
            for r in self.results:
                if r["ok"]:
                    for name, m in r["metrics"].items():
                        for i, v in enumerate(m["values"], 1):
                            w.writerow([r["run"], name, i, v, m["unit"]])
        return data

    def cleanup(self):
        problems = []
        if self.sim and self.installed:
            self.terminate_app()
            if self.previous_app is not None:
                r = run(["xcrun", "simctl", "install", self.sim, self.previous_app])
            else:
                r = run(["xcrun", "simctl", "uninstall", self.sim, BUNDLE])
            if r.returncode != 0:
                problems.append("could not restore the simulator's previous app: " + r.stderr.strip())
            # The UI test runner can outlive its test by a moment.
            run(["xcrun", "simctl", "terminate", self.sim, "photos.albumen.uitests.xctrunner"])
            if self.app_running():
                problems.append("the Albumen app is still running on the simulator")
        if self.sim and self.booted:
            run(["xcrun", "simctl", "shutdown", self.sim])
        if self.server is not None:
            if self.server.poll() is None:
                try:
                    self.server.stdin.close()
                except OSError:
                    pass
                try:
                    self.server.wait(timeout=10)
                except subprocess.TimeoutExpired:
                    self.server.terminate()
                    try:
                        self.server.wait(timeout=5)
                    except subprocess.TimeoutExpired:
                        self.server.kill()
                        self.server.wait()
        if hasattr(self, "before") and manifest(self.lib) != self.before:
            problems.append("the synthetic library folder changed during the run")
        if self.args.clean_data:
            for p in (self.lib, self.home, self.phone):
                shutil.rmtree(p, ignore_errors=True)
            if self.previous_app is not None and not problems:
                shutil.rmtree(self.previous_app.parent, ignore_errors=True)
        self.failures.extend(problems)
        for p in problems:
            log(p)

    def main(self) -> int:
        for p in (self.lib, self.home, self.phone):
            p.mkdir(parents=True, exist_ok=True)
        try:
            self.start()
        except (Exception, KeyboardInterrupt, SystemExit) as e:
            text = str(e) or type(e).__name__
            self.failures.append(text.splitlines()[0])
            log("failed: " + text)
        finally:
            # A second interrupt must not leave the cleanup half done.
            signal.signal(signal.SIGINT, signal.SIG_IGN)
            signal.signal(signal.SIGTERM, signal.SIG_IGN)
            self.cleanup()
        data = self.save()
        print_summary(data)
        print(f"Results: {self.work / 'results.json'}")
        return 0 if not self.failures and data["successful_runs"] == self.args.runs else 1


def print_summary(data: dict) -> None:
    print(f"\nSuccessful runs: {data['successful_runs']} of {data['requested_runs']}")
    if data["summary"]:
        width = max(len(n) for n in data["summary"])
        print(f"{'metric'.ljust(width)}  {'unit':>6}  {'n':>3}  {'median':>10}  {'p95':>10}")
        for name, s in data["summary"].items():
            print(f"{name.ljust(width)}  {s['unit']:>6}  {s['count']:>3}  {s['median']:>10.2f}  {s['p95']:>10.2f}")


class SelfTest(unittest.TestCase):
    def sample(self):
        app = [
            {"event": "grid", "t": 1, "launch_ms": 500, "process_ms": 300},
            *[{"event": "open", "t": 2 + i, "photo": p, "ms": 100 + i}
              for i, p in enumerate(["a", "b", "c", "a"])],
            {"event": "frames", "t": 10, "frames": [
                [9.0, 100.0, 16.0], [10.1, 16.0, 16.0], [10.2, 16.0, 16.0], [10.3, 48.0, 16.0],
            ]},
        ]
        test = [
            *[{"event": "opened", "index": i, "ms": 200} for i in range(4)],
            {"event": "scroll_start", "t": 8.5, "measured": False},
            {"event": "scroll_end", "t": 9.5, "measured": False},
            {"event": "scroll_start", "t": 10.0, "measured": True},
            {"event": "scroll_end", "t": 10.5, "measured": True},
        ]
        xc = [{"testRuns": [{"metrics": [
            {"displayName": "Clock Monotonic Time", "unitOfMeasurement": "s", "measurements": [2.0]}
        ]}]}]
        return app, test, xc

    def test_only_measured_scroll_frames_count(self):
        m = parse_run(*self.sample())
        self.assertEqual(m["scroll_frames"]["values"], [3])
        self.assertEqual(m["scroll_hitches"]["values"], [1])
        self.assertEqual(m["scroll_hitch_ms"]["values"], [32])
        self.assertEqual(m["open_photo_ms"]["values"], [100, 101, 102])
        self.assertEqual(m["open_photo_cached_ms"]["values"], [103])

    def test_incomplete_run_is_rejected(self):
        app, test, xc = self.sample()
        with self.assertRaises(RuntimeError):
            parse_run(app[1:], test, xc)

    def test_summary_ignores_failed_runs(self):
        def item(v, ok=True):
            return {"ok": ok, "metrics": {"x": {"unit": "ms", "values": [v]}}}
        s = summarize([item(v) for v in range(1, 21)] + [item(1000, False)])
        self.assertEqual((s["x"]["count"], s["x"]["median"], s["x"]["p95"]), (20, 10.5, 19))

    def test_generated_jpegs_are_distinct(self):
        base = b"\xff\xd8\xff\xd9"
        a, b = unique_jpeg(base, 1), unique_jpeg(base, 2)
        self.assertNotEqual(a, b)
        length = struct.unpack(">H", a[4:6])[0]
        self.assertEqual(a[4 + length:], b"\xff\xd9")


def interrupted(signum, _frame):
    raise SystemExit(128 + signum)


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("-n", "--runs", type=int, default=5, help="number of measured runs (default 5)")
    ap.add_argument("--items", type=int, default=10000, help="generated photos (default 10000)")
    ap.add_argument("--simulator", help=f"simulator UDID (default: the simulator named '{SIM_NAME}')")
    ap.add_argument("--port", type=int, default=63220)
    ap.add_argument("--setup-timeout", type=int, default=900, help="seconds to wait for each setup stage")
    ap.add_argument("--wait", type=int, default=1800, help="seconds to wait for other builds or tests")
    ap.add_argument("--skip-build", action="store_true", help="reuse this harness's previous builds")
    ap.add_argument("--clean-data", action="store_true",
                    help="remove this run's generated library and caches afterwards, keeping results and logs")
    ap.add_argument("--self-test", action="store_true", help="check the measurement analysis without a simulator")
    args = ap.parse_args()
    if args.self_test:
        result = unittest.TextTestRunner(verbosity=2).run(unittest.defaultTestLoader.loadTestsFromTestCase(SelfTest))
        return 0 if result.wasSuccessful() else 1
    if args.runs < 1 or args.items < 100:
        ap.error("--runs must be at least 1 and --items at least 100")
    if sys.platform != "darwin":
        ap.error("this measurement needs macOS with Xcode and an iOS simulator")
    os.environ["ALBUMEN_NO_OPEN"] = "1"
    runs = Path(os.environ.get("ALBUMEN_RUNS", str(Path.home() / "albumen" / "runs"))).expanduser()
    runs.mkdir(parents=True, exist_ok=True)
    lock = open(runs / "ios-speed.lock", "w")
    try:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
    except OSError:
        print("another iPhone speed measurement is running", file=sys.stderr)
        return 1
    signal.signal(signal.SIGTERM, interrupted)
    signal.signal(signal.SIGHUP, interrupted)
    return Harness(args).main()


if __name__ == "__main__":
    sys.exit(main())
