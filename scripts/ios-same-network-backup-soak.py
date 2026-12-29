#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Same-network backup soak for the Albumen iPhone app.

Starts a test `albumen-mcp --serve-lan` on a free port with a synthetic library,
a temporary ALBUMEN_HOME and a temporary archive folder, puts a small TCP proxy
in front of it, pairs a dedicated iPhone simulator to the proxy address, and
lets the real app back up a mix of synthetic photos, videos and a Live Photo.
Every phone original must reach the archive, byte-for-byte by SHA-256, within
the time limit. Stall shapes: the server restarts mid-upload, the app is sent
to the background and relaunched mid-queue, and the network drops for a while.

Only synthetic files are used. Nothing here opens a user's library.
"""
from __future__ import annotations

import argparse
import datetime as dt
import hashlib
import json
import os
import plistlib
import shutil
import signal
import socket
import sqlite3
import subprocess
import sys
import time
import urllib.error
import urllib.request
from pathlib import Path

BUNDLE = "photos.albumen.browse.ios"
SIM_NAME = "Albumen Backup Soak"
HOST_ID = "soak-test-host-0001"
ROOT = Path(__file__).resolve().parents[1]


def now_iso() -> str:
    return dt.datetime.now().astimezone().isoformat(timespec="seconds")


def free_port() -> int:
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def run(cmd, **kw):
    return subprocess.run(cmd, capture_output=True, text=True, **kw)


class Soak:
    def __init__(self, args):
        self.args = args
        stamp = dt.datetime.now().strftime("%Y%m%dT%H%M%S")
        self.runs = Path(os.environ.get("ALBUMEN_RUNS", str(Path.home() / "albumen" / "runs")))
        self.work = self.runs / "backup-soak" / f"{args.mode}-{stamp}"
        self.work.mkdir(parents=True, exist_ok=True)
        self.log_path = self.work / "soak-log.jsonl"
        self.mcp = Path(args.mcp)
        self.limit = args.limit
        self.procs: list[subprocess.Popen] = []
        self.server: subprocess.Popen | None = None
        self.proxy: subprocess.Popen | None = None
        self.sim: str | None = None
        self.sim_booted_by_us = False
        self.items: dict[str, dict] = {}  # sha -> record
        self.failures: list[str] = []
        self.scenario = "setup"
        self.events: list[dict] = []

    # ---------- logging ----------
    def log(self, event: str, **fields):
        row = {"at": now_iso(), "scenario": self.scenario, "event": event, **fields}
        with open(self.log_path, "a", encoding="utf-8") as f:
            f.write(json.dumps(row, sort_keys=True) + "\n")
        self.events.append(row)
        if event in ("scenario-start", "scenario-end", "fault", "note", "fail"):
            extra = " ".join(f"{k}={v}" for k, v in fields.items())
            print(f"[{row['at']}] {self.scenario}: {event} {extra}".rstrip(), flush=True)

    # ---------- fixtures ----------
    def make_media(self):
        media = self.work / "media"
        media.mkdir(exist_ok=True)
        ff = ["ffmpeg", "-loglevel", "error", "-y"]
        made = []
        for i in range(1, 5):
            p = media / f"soak_photo_{i}.jpg"
            run(ff + ["-f", "lavfi", "-i", "testsrc=size=1600x1200:rate=1", "-frames:v", "1",
                      "-vf", f"hue=h={i * 47}", str(p)], check=True)
            made.append(p)
        small = media / "soak_video_small.mp4"
        run(ff + ["-f", "lavfi", "-i", "testsrc=size=1280x720:rate=30", "-t", "4", "-c:v", "libx264",
                  "-pix_fmt", "yuv420p", str(small)], check=True)
        made.append(small)
        big = media / "soak_video_large.mov"
        run(ff + ["-f", "lavfi", "-i", "testsrc2=size=1920x1080:rate=30", "-t", "30", "-c:v", "libx264",
                  "-pix_fmt", "yuv420p", "-b:v", "20M", str(big)], check=True)
        made.append(big)
        live = media / "live"
        r = run(["bash", str(ROOT / "scripts" / "synthetic-live-photo.sh"), str(live)])
        if r.returncode == 0 and (live / "IMG_LIVE.heic").exists():
            made += [live / "IMG_LIVE.heic", live / "IMG_LIVE.mov"]
            self.live_supported = True
        else:
            self.live_supported = False
            self.log("note", text="synthetic Live Photo could not be generated; continuing without it")
        self.media = media
        self.initial_media = made
        self.fixtures: dict[str, dict] = {}
        self.track_fixtures(made, "initial")
        self.log("note", text="fixtures", files={p.name: p.stat().st_size for p in made})

    def track_fixtures(self, paths: list[Path], label: str):
        for p in paths:
            self.fixtures[sha256_file(p)] = {"name": p.name, "bytes": p.stat().st_size, "label": label,
                                             "added": None, "verified": None, "scenario": self.scenario}

    def later_media(self, tag: str, count_photos: int, video: bool) -> list[Path]:
        ff = ["ffmpeg", "-loglevel", "error", "-y"]
        out = []
        for i in range(count_photos):
            p = self.media / f"soak_{tag}_photo_{i}.jpg"
            run(ff + ["-f", "lavfi", "-i", "testsrc=size=1500x1100:rate=1", "-frames:v", "1",
                      "-vf", f"hue=h={hash(tag + str(i)) % 360},noise=alls={5 + i}:allf=t", str(p)], check=True)
            out.append(p)
        if not video:
            self.track_fixtures(out, tag)
        if video:
            v = self.media / f"soak_{tag}_video.mov"
            run(ff + ["-f", "lavfi", "-i", f"testsrc2=size=1920x1080:rate=30", "-t", "25", "-c:v", "libx264",
                      "-pix_fmt", "yuv420p", "-b:v", "20M", "-vf", f"hue=h={hash(tag) % 180}", str(v)], check=True)
            out.append(v)
        self.track_fixtures(out, tag)
        return out

    # ---------- processes ----------
    def start_server(self):
        env = dict(os.environ)
        env.update({
            "ALBUMEN_HOME": str(self.home),
            "ALBUMEN_LAN_PORT": str(self.server_port),
            "ALBUMEN_LAN_ADVERTISE": "none",
        })
        # The server stops when its parent exits, so a small holder process owns it
        # and keeps its stdin open.
        holder = subprocess.Popen(
            [sys.executable, "-c",
             "import subprocess,sys,time\n"
             "p=subprocess.Popen(sys.argv[1:],stdin=subprocess.PIPE)\n"
             "print(p.pid,flush=True)\n"
             "try:\n  p.wait()\n"
             "except KeyboardInterrupt:\n  p.terminate()\n",
             str(self.mcp), "--library", str(self.library), "--serve-lan"],
            env=env, stdout=subprocess.PIPE, stderr=open(self.work / "server.log", "a"),
            start_new_session=True,
        )
        pid = int(holder.stdout.readline().decode().strip())
        self.server = holder
        self.server_pid = pid
        self.procs.append(holder)
        self.stop_own_bonjour()
        deadline = time.time() + 30
        while time.time() < deadline:
            try:
                with socket.create_connection(("127.0.0.1", self.server_port), timeout=1):
                    return
            except OSError:
                time.sleep(0.2)
        raise RuntimeError("test library server did not start")

    def stop_own_bonjour(self):
        """Stop only the Bonjour advertisement of this soak's server (matched by its port).

        Otherwise the app follows the advertisement straight to the server port and
        bypasses the proxy that injects the network drop.
        """
        time.sleep(0.5)
        out = run(["ps", "-ax", "-o", "pid=,command="]).stdout
        for line in out.splitlines():
            parts = line.strip().split(None, 1)
            if len(parts) != 2:
                continue
            pid, cmd = parts
            if "dns-sd -R" in cmd and f" local {self.server_port} " in cmd + " " and HOST_ID in cmd:
                try:
                    os.kill(int(pid), signal.SIGTERM)
                    self.log("note", text="stopped the soak server's Bonjour advertisement", pid=int(pid))
                except ProcessLookupError:
                    pass

    def stop_server(self, hard: bool):
        if self.server is None:
            return
        sig = signal.SIGKILL if hard else signal.SIGTERM
        try:
            os.kill(self.server_pid, sig)
        except ProcessLookupError:
            pass
        try:
            self.server.wait(timeout=10)
        except subprocess.TimeoutExpired:
            self.server.kill()
        self.server = None

    def start_proxy(self):
        self.control.write_text(json.dumps({"drop": False, "up_bps": 0}))
        self.proxy = subprocess.Popen(
            [sys.executable, str(ROOT / "scripts" / "backup-soak-proxy.py"),
             "--listen", str(self.proxy_port), "--target", str(self.server_port),
             "--control", str(self.control)],
            stdout=open(self.work / "proxy.log", "a"), stderr=subprocess.STDOUT,
        )
        self.procs.append(self.proxy)
        time.sleep(0.5)

    def set_control(self, **kw):
        cur = json.loads(self.control.read_text())
        cur.update(kw)
        tmp = self.control.with_suffix(".tmp")
        tmp.write_text(json.dumps(cur))
        tmp.replace(self.control)

    # ---------- HTTP ----------
    def http(self, method, path, token=None, body=None):
        data = None if body is None else json.dumps(body).encode()
        req = urllib.request.Request(f"http://127.0.0.1:{self.server_port}{path}", method=method, data=data)
        if token:
            req.add_header("Authorization", "Bearer " + token)
        try:
            with urllib.request.urlopen(req, timeout=20) as r:
                raw = r.read()
                return r.status, json.loads(raw or b"{}")
        except urllib.error.HTTPError as e:
            return e.code, e.read().decode(errors="replace")

    # ---------- simulator ----------
    def prepare_simulator(self):
        want = self.args.simulator
        listing = json.loads(run(["xcrun", "simctl", "list", "devices", "-j"]).stdout)
        found = None
        for runtime, devices in listing.get("devices", {}).items():
            if "iOS" not in runtime:
                continue
            for d in devices:
                if want and d["udid"] == want:
                    found = d
                elif not want and d.get("name") == SIM_NAME and d.get("isAvailable"):
                    found = d
        if found is None:
            if want:
                raise RuntimeError(f"simulator {want} not found")
            dtype = "com.apple.CoreSimulator.SimDeviceType.iPhone-17"
            types = json.loads(run(["xcrun", "simctl", "list", "devicetypes", "-j"]).stdout)["devicetypes"]
            if not any(t["identifier"] == dtype for t in types):
                dtype = next(t["identifier"] for t in types if "iPhone" in t["identifier"])
            runtimes = json.loads(run(["xcrun", "simctl", "list", "runtimes", "-j"]).stdout)["runtimes"]
            ios = [r for r in runtimes if r.get("isAvailable") and "iOS" in r["name"]]
            ios.sort(key=lambda r: [int(x) for x in r["version"].split(".")])
            r = run(["xcrun", "simctl", "create", SIM_NAME, dtype, ios[-1]["identifier"]])
            if r.returncode != 0:
                raise RuntimeError("could not create the soak simulator: " + r.stderr)
            found = {"udid": r.stdout.strip(), "state": "Shutdown"}
        self.sim = found["udid"]
        if found.get("state") != "Booted":
            run(["xcrun", "simctl", "boot", self.sim])
            self.sim_booted_by_us = True
        run(["xcrun", "simctl", "bootstatus", self.sim, "-b"], timeout=600)
        self.log("note", text="simulator ready", simulator=SIM_NAME if not want else want)

    def build_app(self) -> Path:
        if self.args.app:
            return Path(self.args.app)
        derived = self.runs / "backup-soak-build"
        log = self.work / "build.log"
        with open(log, "w") as f:
            r = subprocess.run(
                ["xcodebuild", "build", "-project", str(ROOT / "mobile/macos/Albumen.xcodeproj"),
                 "-scheme", "AlbumenIOS", "-destination", "generic/platform=iOS Simulator",
                 "-derivedDataPath", str(derived), "CODE_SIGNING_ALLOWED=NO"],
                stdout=f, stderr=subprocess.STDOUT)
        if r.returncode != 0:
            raise RuntimeError(f"AlbumenIOS simulator build failed; see {log}")
        return derived / "Build/Products/Debug-iphonesimulator/AlbumenIOS.app"

    def app_data_dir(self) -> Path:
        r = run(["xcrun", "simctl", "get_app_container", self.sim, BUNDLE, "data"])
        return Path(r.stdout.strip()) / "Library" / "Application Support" / "albumen"

    def install_and_pair(self, app: Path):
        run(["xcrun", "simctl", "terminate", self.sim, BUNDLE])
        # Install over any earlier copy; its saved pairing and backup record are
        # replaced below, and the fresh archive makes every phone item a candidate again.
        r = run(["xcrun", "simctl", "install", self.sim, str(app)])
        if r.returncode != 0:
            raise RuntimeError("install failed: " + r.stderr)
        run(["xcrun", "simctl", "privacy", self.sim, "grant", "photos", BUNDLE])
        status = json.loads((self.home / "lan-server.json").read_text())
        admin = status["admin_token"]
        host = status["device_id"]
        if host != HOST_ID:
            raise RuntimeError("test server host id is not the soak id; refusing to continue")
        s, _ = self.http("POST", "/v1/devices/roles", admin,
                         {"device_id": host, "roles": {"archive": True},
                          "archive_directory": str(self.archive)})
        if s != 200:
            raise RuntimeError(f"could not choose the archive folder: {s}")
        s, minted = self.http("POST", "/v1/admin/pairing", admin, {})
        if s != 200:
            raise RuntimeError(f"pairing code failed: {s}")
        s, paired = self.http("POST", "/v1/pair", None, {"token": minted["token"], "device_name": "Soak iPhone"})
        if s != 200:
            raise RuntimeError(f"pairing failed: {s} {paired}")
        self.phone_token = paired["token"]
        d = self.app_data_dir()
        d.mkdir(parents=True, exist_ok=True)
        (d / "paired-mac.json").write_text(json.dumps({
            "base_url": f"http://127.0.0.1:{self.proxy_port}",
            "library_name": paired.get("library_name", "Library"),
            "token": paired["token"],
            "device_id": paired["device_id"],
            "host_id": paired["host_id"],
        }))
        self.data_dir = d
        self.log("note", text="installed and paired through the proxy", proxy_port=self.proxy_port)

    def add_media(self, paths: list[Path], label: str):
        r = run(["xcrun", "simctl", "addmedia", self.sim] + [str(p) for p in paths])
        if r.returncode != 0:
            raise RuntimeError("addmedia failed: " + r.stderr)
        self.log("media-added", label=label, files=[p.name for p in paths], t=time.time())
        for p in paths:
            rec = self.fixtures.get(sha256_file(p))
            if rec is not None and rec["added"] is None:
                rec["added"] = time.time()
                rec["scenario"] = self.scenario
        self.added_at[label] = time.time()

    def launch_app(self):
        r = run(["xcrun", "simctl", "launch", self.sim, BUNDLE])
        if r.returncode != 0:
            raise RuntimeError("the app did not launch: " + r.stderr.strip())
        self.log("app-launched")

    def app_running(self) -> bool:
        r = run(["xcrun", "simctl", "spawn", self.sim, "launchctl", "list"])
        return BUNDLE in r.stdout

    # ---------- observation ----------
    def phone_fingerprints(self) -> dict[str, dict]:
        f = self.data_dir / "phone-fingerprints.json"
        try:
            obj = json.loads(f.read_text())
        except (OSError, ValueError):
            return {}
        out = {}
        for pid, row in obj.get("items", {}).items():
            if len(row) >= 4 and row[0] and row[3]:
                out[pid] = {"sha": row[0].lower(), "bytes": row[1]}
        return out

    def phone_states(self) -> tuple[dict[str, str], str | None]:
        f = self.data_dir / "phone-backup-state.json"
        try:
            obj = json.loads(f.read_text())
        except (OSError, ValueError):
            return {}, None
        return obj.get("items", {}), obj.get("problem")

    def phone_log_events(self) -> list[dict]:
        f = self.data_dir / "phone-backup-log.jsonl"
        rows = []
        try:
            for line in f.read_text().splitlines():
                try:
                    rows.append(json.loads(line))
                except ValueError:
                    pass
        except OSError:
            pass
        return rows

    def asset_names(self) -> dict[str, str]:
        db = Path.home() / "Library/Developer/CoreSimulator/Devices" / self.sim / "data/Media/PhotoData/Photos.sqlite"
        try:
            con = sqlite3.connect(f"file:{db}?mode=ro", uri=True)
            rows = con.execute("select ZUUID, ZFILENAME from ZASSET").fetchall()
            con.close()
            return {u: n for u, n in rows}
        except sqlite3.Error:
            return {}

    def archive_hashes(self) -> dict[str, str]:
        out = {}
        for p in self.archive.rglob("*"):
            if p.is_file() and not p.name.startswith("."):
                key = (str(p), p.stat().st_size, p.stat().st_mtime_ns)
                cached = self._hash_cache.get(key)
                if cached is None:
                    cached = sha256_file(p)
                    self._hash_cache[key] = cached
                out[cached] = str(p.relative_to(self.archive))
        return out

    def server_present(self, shas: list[str]) -> set[str]:
        if not shas:
            return set()
        s, body = self.http("POST", "/v1/originals/check", self.phone_token, {"sha256": shas})
        if s != 200 or not isinstance(body, dict):
            return set()
        return {x.lower() for x in body.get("present", [])}

    def observe(self):
        """Update per-item timestamps from the phone's files and the archive."""
        t = time.time()
        prints = self.phone_fingerprints()
        states, problem = self.phone_states()
        names = self.asset_names()
        by_sha: dict[str, list[str]] = {}
        for pid, info in prints.items():
            by_sha.setdefault(info["sha"], []).append(pid)
        for sha, pids in by_sha.items():
            rec = self.items.get(sha)
            if rec is None:
                uuid = pids[0].split(":")[-1].split("/")[0]
                rec = {"sha": sha, "bytes": prints[pids[0]]["bytes"], "name": names.get(uuid, uuid),
                       "scenario": self.scenario, "queued": t, "started": None, "verified": None,
                       "phone_state": None}
                self.items[sha] = rec
                self.log("item-queued", sha=sha[:12], name=rec["name"], bytes=rec["bytes"])
            st = [states.get(p) for p in pids if states.get(p)]
            rec["phone_state"] = st[0] if st else rec["phone_state"]
            if rec["started"] is None and any(s == "backingUp" or s == "backedUp" for s in st):
                rec["started"] = t
        unverified = [sha for sha, rec in self.items.items() if rec["verified"] is None]
        if unverified:
            on_disk = self.archive_hashes()
            present = self.server_present([s for s in unverified if s in on_disk])
            for sha in unverified:
                if sha in on_disk and sha in present:
                    rec = self.items[sha]
                    rec["verified"] = t
                    rec["stored_path"] = on_disk[sha]
                    if rec["started"] is None:
                        rec["started"] = t
                    self.log("item-verified", sha=sha[:12], name=rec["name"], stored_path=on_disk[sha])
        self.apply_phone_log_starts()
        disk = self.archive_hashes()
        for sha, rec in self.fixtures.items():
            if rec["verified"] is None and rec["added"] is not None and sha in disk:
                rec["verified"] = t
                self.log("fixture-verified", sha=sha[:12], name=rec["name"], stored_path=disk[sha])
        self.check_pairing()
        return problem

    def apply_phone_log_starts(self):
        for row in self.phone_log_events():
            sha = str(row.get("sha256", "")).lower()
            if not sha or sha not in self.items:
                continue
            try:
                at = dt.datetime.fromisoformat(row["at"].replace("Z", "+00:00")).timestamp()
            except (KeyError, ValueError):
                continue
            rec = self.items[sha]
            ev = row.get("event")
            if ev in ("item-backed-up", "item-retry-deferred", "item-failed", "item-detached-background"):
                if rec["started"] is None or rec["started"] > at:
                    rec["started"] = at

    def check_pairing(self):
        # The app must stay paired to the soak proxy, never to another library server.
        try:
            paired = json.loads((self.data_dir / "paired-mac.json").read_text())
        except (OSError, ValueError, AttributeError):
            return
        base = paired.get("base_url", "")
        host = paired.get("host_id", "")
        if (host and host != HOST_ID) or (base and not base.endswith(f":{self.proxy_port}")):
            msg = f"the app moved its pairing to {base} (host {host}); soak stopped to protect other libraries"
            if msg not in self.failures:
                self.failures.append(msg)
                self.log("fail", text=msg)
            raise RuntimeError(msg)

    def pending(self) -> list[dict]:
        left = [r for r in self.items.values() if r["verified"] is None]
        left += [r for r in self.fixtures.values() if r["added"] is not None and r["verified"] is None]
        return left

    def wait_until_done(self, deadline: float, fault=None) -> bool:
        """Poll until every known item is verified and the phone has fingerprinted
        everything it holds, or the deadline passes. `fault` is called each poll."""
        stable_since = None
        while time.time() < deadline:
            if fault:
                fault()
            self.observe()
            prints = self.phone_fingerprints()
            known = {i["sha"] for i in prints.values()}
            done = not self.pending() and known and known <= set(self.items)
            if done:
                stable_since = stable_since or time.time()
                if time.time() - stable_since >= 5:
                    return True
            else:
                stable_since = None
            time.sleep(1.0)
        self.observe()
        return not self.pending()

    def backing_up_now(self) -> bool:
        states, _ = self.phone_states()
        if any(s == "backingUp" for s in states.values()):
            return True
        try:
            inflight = json.loads((self.data_dir / "phone-backup-inflight.json").read_text())
            return bool(inflight)
        except (OSError, ValueError):
            return False

    def wait_for_upload(self, timeout: float) -> bool:
        end = time.time() + timeout
        while time.time() < end:
            self.observe()
            if self.backing_up_now() and self.pending():
                return True
            time.sleep(0.3)
        return False

    # ---------- scenarios ----------
    def judge(self, name: str, ok: bool, started: float):
        problem = self.observe()
        left = self.pending()
        states, _ = self.phone_states()
        elapsed = time.time() - started
        if ok and not left:
            self.log("scenario-end", result="PASS", seconds=round(elapsed, 1), items=len(self.items))
            return True
        silent = []
        for rec in left:
            st = rec.get("phone_state") or "(no phone state)"
            visible_error = st.startswith("failed") or bool(problem)
            silent.append(f"{rec['name']} [{st}]" + ("" if visible_error else " SILENT"))
        msg = f"{name}: {len(left)} item(s) not verified within the limit: " + ", ".join(silent)
        if problem:
            msg += f"; phone problem: {problem}"
        self.failures.append(msg)
        self.log("scenario-end", result="FAIL", seconds=round(elapsed, 1), detail=msg)
        return False

    def scenario_steady(self):
        self.scenario = "steady"
        self.log("scenario-start", limit_s=self.limit)
        start = time.time()
        self.add_media(self.initial_media, "initial")
        self.launch_app()
        # Items added while a backup is already running.
        added_late = False
        deadline = start + self.limit

        def maybe_add():
            nonlocal added_late
            if not added_late and (self.backing_up_now() or time.time() - start > 20):
                self.add_media(self.later_media("during", 2, True), "added-during-backup")
                added_late = True
        ok = self.wait_until_done(deadline, maybe_add)
        if not added_late:
            self.add_media(self.later_media("during", 2, True), "added-during-backup")
            ok = self.wait_until_done(deadline)
        return self.judge("steady", ok, start)

    def scenario_server_restart(self):
        self.scenario = "server-restart"
        self.log("scenario-start", limit_s=self.limit)
        start = time.time()
        self.set_control(up_bps=3_000_000)
        self.add_media(self.later_media("restart", 2, True), "restart-batch")
        seen = self.wait_for_upload(90)
        self.log("fault", text="library server killed mid-upload" if seen else "library server killed (no upload seen in time)")
        self.stop_server(hard=True)
        time.sleep(8)
        self.start_server()
        self.log("fault", text="library server restarted")
        self.set_control(up_bps=0)
        ok = self.wait_until_done(start + self.limit + 90)
        return self.judge("server-restart", ok, start)

    def scenario_relaunch(self):
        self.scenario = "background-relaunch"
        self.log("scenario-start", limit_s=self.limit)
        start = time.time()
        self.set_control(up_bps=3_000_000)
        self.add_media(self.later_media("relaunch", 2, True), "relaunch-batch")
        seen = self.wait_for_upload(90)
        # Send the app to the background by opening another app, then relaunch it.
        run(["xcrun", "simctl", "launch", self.sim, "com.apple.Preferences"])
        self.log("fault", text="app sent to background mid-queue" if seen else "app sent to background (no upload seen in time)")
        time.sleep(10)
        run(["xcrun", "simctl", "terminate", self.sim, BUNDLE])
        self.log("fault", text="app terminated")
        time.sleep(3)
        self.launch_app()
        self.set_control(up_bps=0)
        ok = self.wait_until_done(start + self.limit + 90)
        run(["xcrun", "simctl", "terminate", self.sim, "com.apple.Preferences"])
        return self.judge("background-relaunch", ok, start)

    def scenario_network_drop(self):
        self.scenario = "network-drop"
        self.log("scenario-start", limit_s=self.limit)
        start = time.time()
        self.set_control(up_bps=3_000_000)
        self.add_media(self.later_media("drop", 2, True), "drop-batch")
        seen = self.wait_for_upload(90)
        self.set_control(drop=True)
        self.log("fault", text="network dropped mid-upload" if seen else "network dropped (no upload seen in time)")
        time.sleep(self.args.drop_seconds)
        self.set_control(drop=False, up_bps=0)
        self.log("fault", text="network restored")
        ok = self.wait_until_done(start + self.limit + self.args.drop_seconds)
        return self.judge("network-drop", ok, start)

    # ---------- report ----------
    def fmt(self, t):
        return "-" if t is None else dt.datetime.fromtimestamp(t).strftime("%H:%M:%S")

    def summary(self) -> str:
        lines = []
        lines.append(f"Same-network backup soak ({self.args.mode}), limit {self.limit}s per scenario")
        lines.append(f"run log: {self.log_path}")
        hdr = f"{'scenario':<20} {'item':<28} {'MB':>7} {'queued':>8} {'started':>8} {'verified':>8} {'q->v s':>7}  result"
        lines.append(hdr)
        lines.append("-" * len(hdr))
        lines.append("phone originals (queued = first seen fingerprinted on the phone)")
        for rec in sorted(self.items.values(), key=lambda r: r["queued"]):
            qv = "-" if rec["verified"] is None else f"{rec['verified'] - rec['queued']:.1f}"
            res = "verified" if rec["verified"] is not None else f"NOT VERIFIED ({rec.get('phone_state')})"
            lines.append(f"{rec['scenario']:<20} {rec['name'][:28]:<28} {rec['bytes'] / 1e6:>7.2f} "
                         f"{self.fmt(rec['queued']):>8} {self.fmt(rec['started']):>8} {self.fmt(rec['verified']):>8} {qv:>7}  {res}")
        lines.append("")
        lines.append("synthetic files added by the soak (queued = added to the simulator Photos library)")
        for rec in sorted((r for r in self.fixtures.values() if r["added"] is not None), key=lambda r: r["added"]):
            qv = "-" if rec["verified"] is None else f"{rec['verified'] - rec['added']:.1f}"
            res = "verified" if rec["verified"] is not None else "NOT VERIFIED"
            lines.append(f"{rec['scenario']:<20} {rec['name'][:28]:<28} {rec['bytes'] / 1e6:>7.2f} "
                         f"{self.fmt(rec['added']):>8} {'-':>8} {self.fmt(rec['verified']):>8} {qv:>7}  {res}")
        lines.append("")
        for ev in self.events:
            if ev["event"] == "scenario-end":
                lines.append(f"scenario {ev['scenario']}: {ev['result']} in {ev['seconds']}s")
        for f in self.failures:
            lines.append("FAIL " + f)
        return "\n".join(lines)

    # ---------- main ----------
    def main(self) -> int:
        self._hash_cache: dict = {}
        self.added_at: dict = {}
        for sub in ("lib", "home", "archive"):
            (self.work / sub).mkdir(exist_ok=True)
        self.library = self.work / "lib"
        self.home = self.work / "home"
        self.archive = self.work / "archive"
        self.control = self.work / "proxy-control.json"
        # A host id of its own, so the app never follows another library server on this Mac.
        (self.home / "device-id").write_text(HOST_ID + "\n")
        self.server_port = free_port()
        self.proxy_port = free_port()
        self.log("note", text="ports", server=self.server_port, proxy=self.proxy_port, work=str(self.work))
        rc = 1
        try:
            self.make_media()
            app = self.build_app()
            self.prepare_simulator()
            self.start_server()
            self.start_proxy()
            self.install_and_pair(app)
            results = [self.scenario_steady()]
            if self.args.mode == "full":
                results.append(self.scenario_server_restart())
                results.append(self.scenario_relaunch())
                results.append(self.scenario_network_drop())
            # Final library-side check: every phone original is on the archive and hashes match.
            self.observe()
            prints = self.phone_fingerprints()
            disk = self.archive_hashes()
            missing = [p for p in prints.values() if p["sha"] not in disk]
            if missing:
                self.failures.append(f"{len(missing)} phone original(s) missing from the archive at the end")
            missing_fx = [r["name"] for r in self.fixtures.values() if r["added"] is not None and r["verified"] is None]
            if missing_fx:
                self.failures.append("synthetic files missing from the archive: " + ", ".join(missing_fx))
            # Nothing may be written into the synthetic library folder.
            if any(self.library.rglob("*")):
                self.failures.append("the test library folder was written to")
            rc = 0 if all(results) and not self.failures else 1
        except Exception as e:  # noqa: BLE001
            self.failures.append(f"soak error: {e}")
            self.log("fail", text=str(e))
            rc = 1
        finally:
            self.cleanup()
        text = self.summary()
        (self.work / "summary.txt").write_text(text + "\n")
        print(text)
        print("BACKUP SOAK PASSED" if rc == 0 else "BACKUP SOAK FAILED")
        return rc

    def cleanup(self):
        if self.sim:
            run(["xcrun", "simctl", "terminate", self.sim, BUNDLE])
            run(["xcrun", "simctl", "terminate", self.sim, "com.apple.Preferences"])
            if self.sim_booted_by_us and not self.args.keep_simulator:
                run(["xcrun", "simctl", "shutdown", self.sim])
        if self.server is not None:
            self.stop_server(hard=False)
        if self.proxy is not None and self.proxy.poll() is None:
            self.proxy.terminate()
            try:
                self.proxy.wait(timeout=5)
            except subprocess.TimeoutExpired:
                self.proxy.kill()
        for p in self.procs:
            if p.poll() is None:
                p.terminate()


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--mode", choices=["fast", "full"], default="full")
    ap.add_argument("--mcp", required=True, help="albumen-mcp binary")
    ap.add_argument("--app", help="built AlbumenIOS.app for the simulator (built if omitted)")
    ap.add_argument("--simulator", help="simulator UDID (default: a dedicated 'Albumen Backup Soak' simulator)")
    ap.add_argument("--limit", type=int, default=300, help="seconds allowed for each scenario to verify every item")
    ap.add_argument("--drop-seconds", type=int, default=20)
    ap.add_argument("--keep-simulator", action="store_true")
    return Soak(ap.parse_args()).main()


if __name__ == "__main__":
    sys.exit(main())
