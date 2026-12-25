#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Property-style model of device roles across a server and N synthetic devices.

Random sequences of relaunch, offline, online, flush and explicit user edits.
Asserts that roles change only through an explicit edit addressed to that
device's real id, that no device's archive or source role changes implicitly,
and that a phone with Source on stays Source unless someone edits it.

Usage: device-roles-model.py <albumen-mcp binary> [seed]
"""
from __future__ import annotations

import json
import os
import random
import shutil
import socket
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request

BIN = sys.argv[1]
SEED = int(sys.argv[2]) if len(sys.argv) > 2 else 20261224
PORT = 63230


def free_port(port: int) -> bool:
    with socket.socket() as s:
        return s.connect_ex(("127.0.0.1", port)) != 0


class Server:
    def __init__(self, root: str):
        self.home = os.path.join(root, "home")
        self.lib = os.path.join(root, "lib")
        os.makedirs(self.home, exist_ok=True)
        os.makedirs(self.lib, exist_ok=True)
        self.proc = None

    def start(self):
        env = dict(os.environ, ALBUMEN_HOME=self.home, ALBUMEN_LAN_PORT=str(PORT), ALBUMEN_LAN_ADVERTISE="none")
        self.proc = subprocess.Popen(
            [BIN, "--library", self.lib, "--serve-lan"],
            stdin=subprocess.PIPE, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, env=env,
        )
        for _ in range(100):
            try:
                self.call("GET", "/v1/devices", None)
                return
            except Exception:
                time.sleep(0.1)
        raise SystemExit("model server did not start")

    def stop(self):
        if self.proc and self.proc.poll() is None:
            self.proc.stdin.close()
            try:
                self.proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                self.proc.terminate()
                self.proc.wait(timeout=5)

    def admin(self) -> str:
        with open(os.path.join(self.home, "lan-server.json")) as f:
            return json.load(f)["admin_token"]

    def call(self, method, path, token, body=None):
        req = urllib.request.Request(f"http://127.0.0.1:{PORT}{path}", method=method)
        if token:
            req.add_header("Authorization", f"Bearer {token}")
        data = None
        if body is not None:
            data = json.dumps(body).encode()
            req.add_header("Content-Type", "application/json")
        try:
            with urllib.request.urlopen(req, data=data, timeout=5) as resp:
                return resp.status, json.loads(resp.read() or b"{}")
        except urllib.error.HTTPError as err:
            raw = err.read()
            try:
                return err.code, json.loads(raw or b"{}")
            except Exception:
                return err.code, {}


def records(listing):
    out = {}
    host = listing["device"]
    out[host["device_id"]] = dict(host["roles"], version=host.get("roles_version", 0))
    for row in listing["devices"]:
        out[row["device_id"]] = dict(row["roles"], version=row.get("roles_version", 0))
    return out


class Client:
    """A client that follows the app's rules: edits name the target's real id
    and the version the card showed; offline edits queue; flush sends them."""

    def __init__(self, token, own_id):
        self.token = token
        self.own_id = own_id
        self.online = True
        self.seen = {}
        self.queue = []

    def refresh(self, server):
        status, listing = server.call("GET", "/v1/devices", self.token)
        assert status == 200
        self.seen = records(listing)

    def edit(self, server, target, roles):
        base = self.seen.get(target, {}).get("version", 0)
        if not self.online:
            self.queue = [e for e in self.queue if e[0] != target] + [(target, base, roles)]
            return "queued"
        status, listing = server.call("POST", "/v1/devices/roles", self.token,
                                      {"device_id": target, "base_version": base, "roles": roles})
        if status == 200:
            self.seen = records(listing)
        return status

    def flush(self, server):
        kept = []
        for target, base, roles in self.queue:
            status, listing = server.call("POST", "/v1/devices/roles", self.token,
                                          {"device_id": target, "base_version": base, "roles": roles})
            if status not in (200, 409, 400, 404):
                kept.append((target, base, roles))
        self.queue = kept
        self.refresh(server)


def main():
    if not free_port(PORT):
        raise SystemExit(f"port {PORT} is busy")
    rng = random.Random(SEED)
    root = tempfile.mkdtemp(prefix="albumen-roles-model-", dir=os.path.expanduser("~/albumen/runs"))
    server = Server(root)
    failures = []
    try:
        server.start()
        admin = server.admin()
        status, listing = server.call("GET", "/v1/devices", admin)
        mac_id = listing["device"]["device_id"]
        # The Mac is the archive, set by an explicit admin edit with its real id.
        status, _ = server.call("POST", "/v1/devices/roles", admin, {
            "device_id": mac_id, "device_name": "Archive Mac", "device_type": "mac",
            "roles": {"archive": True, "source": False, "viewer": True}})
        assert status == 200
        clients = [Client(admin, mac_id)]
        for n in range(3):
            _, minted = server.call("POST", "/v1/admin/pairing", admin, {})
            _, paired = server.call("POST", "/v1/pair", None, {
                "token": minted["token"], "device_name": f"Phone {n}", "device_type": "iphone"})
            clients.append(Client(paired["token"], paired["device_id"]))
        for c in clients:
            c.refresh(server)
        ids = list(clients[0].seen)
        model_versions.update({i: clients[0].seen[i]["version"] for i in ids})
        expected = {i: {k: clients[0].seen[i][k] for k in ("archive", "source", "viewer")} for i in ids}
        phones = [c.own_id for c in clients[1:]]
        for p in phones:
            if not expected[p]["source"]:
                failures.append(f"paired phone {p[:6]} did not start as Source")

        def check(step):
            _, listing = server.call("GET", "/v1/devices", admin)
            now = records(listing)
            for i in ids:
                for role in ("archive", "source", "viewer"):
                    if now[i][role] != expected[i][role]:
                        failures.append(f"step {step}: device {i[:6]} {role} is {now[i][role]}, expected {expected[i][role]}")
            for p in phones:
                if expected[p]["source"] and not now[p]["source"]:
                    failures.append(f"step {step}: source phone {p[:6]} lost Source")

        steps = 400
        for step in range(steps):
            c = rng.choice(clients)
            action = rng.choice(["relaunch", "offline", "online", "flush", "edit", "edit", "ambiguous"])
            if action == "relaunch":
                c.online = True
                c.refresh(server)
            elif action == "offline":
                c.online = False
            elif action == "online":
                c.online = True
                c.refresh(server)
            elif action == "flush":
                if c.online:
                    before = dict(expected)
                    queued = list(c.queue)
                    c.flush(server)
                    # Apply queued edits in order, honouring versions.
                    versions = {}
                    _, listing = server.call("GET", "/v1/devices", admin)
                    # recompute expected by replaying against versions tracked below
                    for target, base, roles in queued:
                        if target in expected and base == model_versions.get(target, 0):
                            expected[target] = dict(roles)
                            model_versions[target] = base + 1
                    del before
            elif action == "edit":
                target = rng.choice(ids)
                roles = {"archive": rng.random() < 0.5, "source": rng.random() < 0.5, "viewer": rng.random() < 0.8}
                if c.online:
                    c.refresh(server)
                result = c.edit(server, target, roles)
                if result == 200:
                    expected[target] = dict(roles)
                    model_versions[target] = model_versions.get(target, 0) + 1
            elif action == "ambiguous":
                alias = rng.choice(["this", "", "unknown-device"])
                status, _ = server.call("POST", "/v1/devices/roles", c.token,
                                        {"device_id": alias, "roles": {"archive": False, "source": False, "viewer": False}})
                if status not in (400, 404):
                    failures.append(f"step {step}: ambiguous id {alias!r} was accepted ({status})")
            if action != "flush" or c.online:
                check(step)
            if failures:
                break
        # Server restart keeps every record.
        server.stop()
        server.start()
        admin = server.admin()
        clients[0].token = admin
        check("restart")
    finally:
        server.stop()
        shutil.rmtree(root, ignore_errors=True)
    if failures:
        print(f"device-roles model FAILED (seed {SEED})")
        for f in failures[:10]:
            print("  " + f)
        return 1
    print(f"device-roles model passed (seed {SEED}, {steps} steps, 4 synthetic devices)")
    return 0


model_versions: dict = {}

if __name__ == "__main__":
    sys.exit(main())

