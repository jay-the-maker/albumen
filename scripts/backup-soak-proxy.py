#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""A small TCP proxy for the same-network backup soak.

The simulator's Albumen app talks to this proxy, and the proxy forwards to the
test library server. It can slow the phone-to-server direction so a large video
is still uploading when a fault is injected, and it can drop the link entirely
to stand in for a short network outage. It never writes into a library.

Control file (JSON), re-read about every 50 ms:
  {"drop": false, "up_bps": 0}
  drop=true closes every open connection and refuses new ones.
  up_bps>0 limits bytes per second from the phone to the server.
  hold_sha holds that original's upload after its first 256 KiB.
"""
from __future__ import annotations

import argparse
import json
import selectors
import socket
import sys
import time


def read_control(path: str) -> dict:
    try:
        with open(path, "r", encoding="utf-8") as handle:
            value = json.load(handle)
            return value if isinstance(value, dict) else {}
    except (OSError, ValueError):
        return {}


class Conn:
    def __init__(self, client: socket.socket, upstream: socket.socket):
        self.client = client
        self.upstream = upstream
        self.to_upstream = bytearray()
        self.to_client = bytearray()
        self.client_eof = False
        self.upstream_eof = False
        self.header = bytearray()
        self.header_done = False
        self.upload_sha = ""
        self.forwarded = 0


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--listen", type=int, required=True)
    parser.add_argument("--target", type=int, required=True)
    parser.add_argument("--control", required=True)
    parser.add_argument("--uploads", help="JSON-lines file recording when each original upload begins")
    args = parser.parse_args()

    def record_upload(conn: "Conn", data: bytes) -> None:
        # The library server closes each connection after one response.
        if not args.uploads or conn.header_done:
            return
        conn.header.extend(data[: max(0, 65536 - len(conn.header))])
        end = conn.header.find(b"\r\n\r\n")
        if end < 0:
            if len(conn.header) >= 65536:
                conn.header_done = True
                conn.header.clear()
            return
        conn.header_done = True
        lines = bytes(conn.header[:end]).decode("latin-1").split("\r\n")
        conn.header.clear()
        if not lines[0].startswith("POST /v1/originals "):
            return
        for line in lines[1:]:
            name, _, value = line.partition(":")
            if name.strip().lower() == "x-albumen-sha256":
                conn.upload_sha = value.strip().lower()
                with open(args.uploads, "a", encoding="utf-8") as handle:
                    handle.write(json.dumps({"t": time.time(), "sha256": value.strip().lower()}) + "\n")

    listener = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    listener.bind(("0.0.0.0", args.listen))
    listener.listen(64)
    listener.setblocking(False)
    sel = selectors.DefaultSelector()
    sel.register(listener, selectors.EVENT_READ, None)
    conns: dict[socket.socket, Conn] = {}
    allowance = 0.0
    last = time.monotonic()
    print(f"proxy listening on {args.listen} -> {args.target}", flush=True)

    def close(conn: Conn) -> None:
        for sock in (conn.client, conn.upstream):
            try:
                sel.unregister(sock)
            except (KeyError, ValueError):
                pass
            conns.pop(sock, None)
            try:
                sock.close()
            except OSError:
                pass

    while True:
        control = read_control(args.control)
        drop = bool(control.get("drop", False))
        up_bps = float(control.get("up_bps", 0) or 0)
        now = time.monotonic()
        if up_bps > 0:
            # Cap the burst at a quarter second of the limit, so turning the
            # limit on after an unlimited stretch does not release a burst.
            allowance = min(up_bps * 0.25, allowance + up_bps * (now - last))
        last = now
        if drop:
            for conn in list({id(c): c for c in conns.values()}.values()):
                close(conn)

        for key, _ in sel.select(timeout=0.05):
            sock = key.fileobj
            if sock is listener:
                try:
                    client, _ = listener.accept()
                except OSError:
                    continue
                if drop:
                    client.close()
                    continue
                try:
                    upstream = socket.create_connection(("127.0.0.1", args.target), timeout=5)
                except OSError:
                    client.close()
                    continue
                client.setblocking(False)
                upstream.setblocking(False)
                conn = Conn(client, upstream)
                conns[client] = conn
                conns[upstream] = conn
                sel.register(client, selectors.EVENT_READ, conn)
                sel.register(upstream, selectors.EVENT_READ, conn)
                continue
            conn = key.data
            try:
                data = sock.recv(65536)
            except (BlockingIOError, InterruptedError):
                continue
            except OSError:
                close(conn)
                continue
            if sock is conn.client:
                if not data:
                    conn.client_eof = True
                    try:
                        conn.upstream.shutdown(socket.SHUT_WR)
                    except OSError:
                        pass
                else:
                    record_upload(conn, data)
                    conn.to_upstream.extend(data)
            else:
                if not data:
                    conn.upstream_eof = True
                    try:
                        conn.client.shutdown(socket.SHUT_WR)
                    except OSError:
                        pass
                else:
                    conn.to_client.extend(data)

        for conn in list({id(c): c for c in conns.values()}.values()):
            if conn.to_upstream:
                limit = len(conn.to_upstream)
                if up_bps > 0:
                    limit = min(limit, int(allowance))
                # Hold one selected large upload after its first bytes, so the
                # soak can act while that upload is certainly in progress.
                hold = str(control.get("hold_sha", "") or "")
                if hold and conn.upload_sha == hold:
                    limit = min(limit, max(0, 256 * 1024 - conn.forwarded))
                if limit > 0:
                    try:
                        sent = conn.upstream.send(conn.to_upstream[:limit])
                        del conn.to_upstream[:sent]
                        conn.forwarded += sent
                        if up_bps > 0:
                            allowance -= sent
                    except (BlockingIOError, InterruptedError):
                        pass
                    except OSError:
                        close(conn)
                        continue
            if conn.to_client:
                try:
                    sent = conn.client.send(conn.to_client)
                    del conn.to_client[:sent]
                except (BlockingIOError, InterruptedError):
                    pass
                except OSError:
                    close(conn)
                    continue
            if conn.client_eof and conn.upstream_eof and not conn.to_client and not conn.to_upstream:
                close(conn)
    return 0


if __name__ == "__main__":
    sys.exit(main())
