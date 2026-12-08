#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Build a synthetic library and time albumen-mcp against it.

The library is generated at test time and never committed. Every item is a
4-byte synthetic JPEG (FF D8 FF D9) in a YYYY/MM/ tree with camera-style
names, so the walk sees the same directory shape a photo library has. No
real photo is read. The generator is deterministic: the same --items and
--seed give the same paths, and the script prints a SHA-256 of the sorted
path list so two runs can be compared.

Measured through the real stdio MCP server (`albumen-mcp --library`):

- first index build: `albumen-mcp --build-index` on a library with no saved
  index, timed on its own. The index is saved outside the library, under
  --index-dir. This is a one-time cost and has no target.
- cold start: process spawn until `initialize` and `tools/list` have both
  answered, which is the moment the first query can be sent. The first
  search's own latency is reported beside it.
- search: at least 200 fixed `search` calls, nearest-rank p50 and p95.
- first thumbnail: a fresh `albumen-mcp` with the saved index and an empty
  thumbnail cache (outside the library) asks for the `thumbnail` of one
  sample item. Reported from the request to the decoded thumbnail bytes, and
  from process spawn to those bytes. Then the other samples are asked for
  cold (p50/p95), then all again from the cache. Target 300 ms. The samples
  are copies of the CC0 fixture JPEG fixtures/jpeg-gps/IMG_0001.jpg (640x480)
  placed at fixed item positions; every other item is the 4-byte stub.
- peak memory: peak RSS (Linux, macOS) or peak working set (Windows) of the
  albumen-mcp process.

Targets are the library-scale-targets block in docs/performance-budgets.md.
This script reads that block. The exit code is non-zero only when the harness
itself fails, not when a number misses a target.
"""

import argparse
import hashlib
import json
import os
import random
import re
import subprocess
import sys
import time

TARGET_KEYS = (
    "cold_start_ms",
    "first_answer_ms",
    "search_p95_ms",
    "first_thumbnail_ms",
)
THUMBNAIL_SAMPLES = 32
RUNNERS = ("ubuntu-" + "24.04", "macos-" + "15", "windows-" + "2025")
DEFAULT_SAMPLE_JPEG = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "fixtures", "jpeg-gps", "IMG_0001.jpg")
BUDGETS = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "docs", "performance-budgets.md")
JPEG = b"\xff\xd8\xff\xd9"


def parse_scale_targets(text):
    """Read the one library-scale-targets block. Other copies are rejected."""
    match = re.search(r"```library-scale-targets\n(.*?)```", text, re.DOTALL)
    if not match:
        raise SystemExit(
            "docs/performance-budgets.md: Fix: add a library-scale-targets block "
            "with cold_start_ms, first_answer_ms, search_p95_ms, and "
            "first_thumbnail_ms. scripts/library-scale.py reads that block."
        )
    found = {}
    for line in match.group(1).splitlines():
        if not line.strip() or ":" not in line:
            continue
        key, raw = line.split(":", 1)
        found[key.strip()] = float(raw.strip())
    missing = [key for key in TARGET_KEYS if key not in found]
    if missing:
        raise SystemExit(
            "docs/performance-budgets.md: library-scale-targets is missing "
            f"{missing}. Fix: set cold_start_ms, first_answer_ms, "
            "search_p95_ms, and first_thumbnail_ms in that block."
        )
    return {key: found[key] for key in TARGET_KEYS}


def load_scale_targets():
    with open(BUDGETS, encoding="utf-8") as handle:
        return parse_scale_targets(handle.read())


def metric_met(measured_ms, target_ms):
    """True when a sample is inside the target, including the target itself."""
    return measured_ms <= target_ms


def target_label(target_ms):
    return f"≤ {target_ms:.0f} ms"


def _without_target_block(text):
    return re.sub(r"```library-scale-targets\n.*?```", "", text, flags=re.DOTALL)


def restates_threshold_pair(text):
    body = _without_target_block(text)
    return (
        re.search(r"1\.5\s*s.{0,160}200\s*ms|200\s*ms.{0,160}1\.5\s*s", body, re.DOTALL)
        is not None
    )


def restates_runner_list(name, text):
    if name.endswith("library-scale.yml"):
        comment = text.split("\non:", 1)[0]
        return all(runner in comment for runner in RUNNERS)
    for para in re.split(r"\n\s*\n", text):
        if "library-scale" not in para and "library scale" not in para:
            continue
        if all(runner in para for runner in RUNNERS):
            return True
    return False


def scale_text_errors(name, text):
    errors = []
    if restates_threshold_pair(text):
        errors.append(
            f"{name}: library-scale cold start and search p95 are copied here. "
            "Fix: delete that copy. The numbers live in the library-scale-targets "
            "block in docs/performance-budgets.md. scripts/library-scale.py reads that block."
        )
    if restates_runner_list(name, text):
        errors.append(
            f"{name}: the library-scale runner list is copied here. "
            "Fix: delete the copied runner list. The matrix in "
            ".github/workflows/library-scale.yml is the list."
        )
    return errors


def thumbnail_row_error(text, targets):
    expected = f"{targets['first_thumbnail_ms']:.0f} ms"
    for number, line in enumerate(text.splitlines(), start=1):
        if "First thumbnail (library scale)" not in line:
            continue
        if expected in line:
            return None
        return (
            f"docs/performance-budgets.md:{number}: the library-scale thumbnail row "
            f"does not say {expected}. Fix: set that cell from first_thumbnail_ms "
            "in the library-scale-targets block."
        )
    return (
        "docs/performance-budgets.md: Fix: keep the First thumbnail (library scale) "
        "row, and set its milliseconds from first_thumbnail_ms in the "
        "library-scale-targets block."
    )


def scale_tree_errors(root):
    root = os.path.abspath(root)
    paths = [
        "docs/performance-budgets.md",
        "docs/ci.md",
        "scripts/library-scale.py",
        ".github/workflows/library-scale.yml",
    ]
    errors = []
    budgets = ""
    for rel in paths:
        path = os.path.join(root, rel)
        with open(path, encoding="utf-8") as handle:
            text = handle.read()
        if rel == "docs/performance-budgets.md":
            budgets = text
        errors.extend(scale_text_errors(rel, text))
    if budgets:
        try:
            targets = parse_scale_targets(budgets)
        except SystemExit as exc:
            errors.append(str(exc))
        else:
            row = thumbnail_row_error(budgets, targets)
            if row:
                errors.append(row)
    return errors
PREFIXES = ("IMG_", "DSC_", "PXL_", "DJI_")


def item_path(index, items):
    # Spread items evenly over 2010-01 .. 2026-12 (204 months).
    month_index = index * 204 // items
    year = 2010 + month_index // 12
    month = 1 + month_index % 12
    prefix = PREFIXES[index % len(PREFIXES)]
    return f"{year:04d}/{month:02d}/{prefix}{index:07d}.jpg"


def sample_indexes(items):
    """Fixed, spread-out item positions that hold a real JPEG."""
    count = min(THUMBNAIL_SAMPLES, items)
    return sorted({(k * 2654435761 + 7) % items for k in range(count)})


def generate(root, items, sample_bytes):
    samples = set(sample_indexes(items))
    os.makedirs(root, exist_ok=True)
    if os.listdir(root):
        raise SystemExit(f"refusing to generate into a non-empty directory: {root}")
    digest = hashlib.sha256()
    made = set()
    for index in range(items):
        relative = item_path(index, items)
        parent = os.path.dirname(relative)
        if parent not in made:
            os.makedirs(os.path.join(root, parent), exist_ok=True)
            made.add(parent)
        with open(os.path.join(root, relative), "wb") as handle:
            handle.write(sample_bytes if index in samples else JPEG)
        digest.update(relative.encode() + b"\n")
    return digest.hexdigest()


def count_files(root):
    total = 0
    for _, _, files in os.walk(root):
        total += len(files)
    return total


def fixed_queries(items, count, seed):
    """Deterministic mix of hits, page-filling prefixes, and misses."""
    rng = random.Random(seed)
    queries = []
    for n in range(count):
        kind = n % 4
        if kind in (0, 1):
            index = rng.randrange(items)
            name = os.path.basename(item_path(index, items))[:-4].lower()
            queries.append({"query": name, "limit": 100})
        elif kind == 2:
            index = rng.randrange(items)
            month = os.path.dirname(item_path(index, items)) + "/"
            queries.append({"query": month, "limit": 100})
        else:
            queries.append({"query": f"no-such-item-{rng.randrange(10**9):09d}", "limit": 100})
    return queries


class Server:
    def __init__(self, binary, library, index_dir, thumbnail_dir):
        self.started = time.perf_counter()
        self.proc = subprocess.Popen(
            [binary, "--library", library, "--index-dir", index_dir, "--thumbnail-dir", thumbnail_dir],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=sys.stderr,
            bufsize=0,
        )
        self.next_id = 0

    def send(self, method, params):
        self.next_id += 1
        body = json.dumps({"jsonrpc": "2.0", "id": self.next_id, "method": method, "params": params}).encode()
        self.proc.stdin.write(b"Content-Length: %d\r\n\r\n" % len(body) + body)
        self.proc.stdin.flush()
        return self.read(self.next_id)

    def read(self, want):
        out = self.proc.stdout
        while True:
            length = None
            while True:
                line = out.readline()
                if not line:
                    raise SystemExit("albumen-mcp closed stdout")
                if line in (b"\r\n", b"\n"):
                    break
                name, _, value = line.decode().partition(":")
                if name.strip().lower() == "content-length":
                    length = int(value.strip())
            body = b""
            while len(body) < length:
                chunk = out.read(length - len(body))
                if not chunk:
                    raise SystemExit("albumen-mcp closed stdout mid-body")
                body += chunk
            message = json.loads(body)
            if message.get("id") == want:
                if "error" in message:
                    raise SystemExit(f"albumen-mcp error: {message['error']}")
                return message["result"]

    def search(self, arguments):
        result = self.send("tools/call", {"name": "search", "arguments": arguments})
        if result.get("isError"):
            raise SystemExit(f"search {arguments} failed: {result['content'][0]['text']}")
        return json.loads(result["content"][0]["text"])

    def thumbnail(self, path):
        """Ask for a thumbnail and return (decoded bytes, result)."""
        import base64

        result = self.send("tools/call", {"name": "thumbnail", "arguments": {"path": path}})
        if result.get("isError"):
            raise SystemExit(f"thumbnail {path} failed: {result['content'][0]['text']}")
        value = json.loads(result["content"][0]["text"])
        data = base64.b64decode(value["data_base64"])
        if not (data.startswith(b"\xff\xd8") and data.endswith(b"\xff\xd9")) or len(data) != value["bytes"]:
            raise SystemExit(f"thumbnail {path} is not a JPEG")
        if max(value["width"], value["height"]) > 256:
            raise SystemExit(f"thumbnail {path} is {value['width']}x{value['height']}")
        return data, value

    def peak_bytes(self):
        """Peak RSS / working set while the process is alive, or None."""
        if sys.platform.startswith("linux"):
            with open(f"/proc/{self.proc.pid}/status") as handle:
                for line in handle:
                    if line.startswith("VmHWM:"):
                        return int(line.split()[1]) * 1024
        if os.name == "nt":
            import ctypes
            from ctypes import wintypes

            class Counters(ctypes.Structure):
                _fields_ = [
                    ("cb", wintypes.DWORD),
                    ("PageFaultCount", wintypes.DWORD),
                    ("PeakWorkingSetSize", ctypes.c_size_t),
                    ("WorkingSetSize", ctypes.c_size_t),
                    ("QuotaPeakPagedPoolUsage", ctypes.c_size_t),
                    ("QuotaPagedPoolUsage", ctypes.c_size_t),
                    ("QuotaPeakNonPagedPoolUsage", ctypes.c_size_t),
                    ("QuotaNonPagedPoolUsage", ctypes.c_size_t),
                    ("PagefileUsage", ctypes.c_size_t),
                    ("PeakPagefileUsage", ctypes.c_size_t),
                ]

            counters = Counters()
            counters.cb = ctypes.sizeof(Counters)
            psapi = ctypes.WinDLL("psapi")
            psapi.GetProcessMemoryInfo.argtypes = [wintypes.HANDLE, ctypes.POINTER(Counters), wintypes.DWORD]
            handle = wintypes.HANDLE(int(self.proc._handle))
            if psapi.GetProcessMemoryInfo(handle, ctypes.byref(counters), counters.cb):
                return int(counters.PeakWorkingSetSize)
        return None

    def close(self):
        self.proc.stdin.close()
        code = self.proc.wait(timeout=120)
        if code != 0:
            raise SystemExit(f"albumen-mcp exited {code}")
        if sys.platform == "darwin":
            import resource

            # ru_maxrss is bytes on macOS. albumen-mcp is the only child.
            return resource.getrusage(resource.RUSAGE_CHILDREN).ru_maxrss
        return None


def nearest_rank(sorted_values, pct):
    rank = max(1, -(-len(sorted_values) * pct // 100))
    return sorted_values[int(rank) - 1]


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--binary", required=True, help="path to albumen-mcp")
    parser.add_argument("--library", required=True, help="empty directory to generate into, or an existing generated library with --reuse")
    parser.add_argument("--items", type=int, default=380000)
    parser.add_argument("--queries", type=int, default=200)
    parser.add_argument("--seed", type=int, default=380000)
    parser.add_argument("--leg", default=sys.platform)
    parser.add_argument("--reuse", action="store_true", help="time an existing generated library")
    parser.add_argument("--json", help="write the report here")
    parser.add_argument("--index-dir", help="where albumen-mcp saves its index (default: a sibling of --library)")
    parser.add_argument("--thumbnail-dir", help="where albumen-mcp caches thumbnails (default: a sibling of --library); must start empty")
    parser.add_argument("--sample-jpeg", default=DEFAULT_SAMPLE_JPEG, help="real JPEG copied to the thumbnail sample positions")
    args = parser.parse_args()
    targets = load_scale_targets()
    if args.queries < 200 and args.items >= 380000:
        raise SystemExit("the 380,000-item run uses at least 200 queries")

    library = os.path.abspath(args.library)
    generate_s = 0.0
    paths_sha256 = None
    if not args.reuse:
        began = time.perf_counter()
        with open(args.sample_jpeg, "rb") as handle:
            sample_bytes = handle.read()
        paths_sha256 = generate(library, args.items, sample_bytes)
        generate_s = time.perf_counter() - began
    on_disk = count_files(library)
    if on_disk != args.items:
        raise SystemExit(f"library has {on_disk} files, expected {args.items}")

    index_dir = os.path.abspath(args.index_dir or library.rstrip("/\\") + ".albumen-index")
    if os.path.commonpath([index_dir, library]) == library:
        raise SystemExit("--index-dir must be outside --library")
    os.makedirs(index_dir, exist_ok=True)
    if os.listdir(index_dir) and not args.reuse:
        raise SystemExit(f"index directory is not empty: {index_dir}")

    # The first index build, timed on its own.
    began = time.perf_counter()
    built = subprocess.run(
        [args.binary, "--library", library, "--index-dir", index_dir, "--build-index"],
        check=True,
        stdout=subprocess.PIPE,
    )
    index_build_ms = (time.perf_counter() - began) * 1000.0
    index_report = json.loads(built.stdout)
    print(f"library-scale {args.leg}: first index build {index_build_ms:.1f} ms ({index_report})", file=sys.stderr, flush=True)
    library_files_after_build = count_files(library)
    if library_files_after_build != args.items:
        raise SystemExit(f"index build changed the library file count to {library_files_after_build}")

    thumbnail_dir = os.path.abspath(args.thumbnail_dir or library.rstrip("/\\") + ".albumen-thumbnails")
    if os.path.commonpath([thumbnail_dir, library]) == library:
        raise SystemExit("--thumbnail-dir must be outside --library")
    os.makedirs(thumbnail_dir, exist_ok=True)
    if os.listdir(thumbnail_dir):
        raise SystemExit(f"thumbnail directory is not empty: {thumbnail_dir}")
    search_thumbnail_dir = thumbnail_dir + "-search"
    os.makedirs(search_thumbnail_dir, exist_ok=True)

    server = Server(args.binary, library, index_dir, search_thumbnail_dir)
    server.send("initialize", {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "library-scale", "version": "1"}})
    tools = server.send("tools/list", {})
    ready_ms = (time.perf_counter() - server.started) * 1000.0
    print(f"library-scale {args.leg}: generated {args.items} items in {generate_s:.1f} s, ready in {ready_ms:.1f} ms", file=sys.stderr, flush=True)
    if not any(tool.get("name") == "search" for tool in tools.get("tools", [])):
        raise SystemExit("albumen-mcp did not list the search tool")

    queries = fixed_queries(args.items, args.queries, args.seed)
    began = time.perf_counter()
    first = server.search(queries[0])
    first_query_ms = (time.perf_counter() - began) * 1000.0
    first_answer_ms = (time.perf_counter() - server.started) * 1000.0

    latencies = []
    hits = 0
    for arguments in queries:
        began = time.perf_counter()
        page = server.search(arguments)
        latencies.append((time.perf_counter() - began) * 1000.0)
        hits += len(page.get("files", []))
        done = len(latencies)
        if done % 20 == 0:
            so_far = sorted(latencies)
            print(f"library-scale {args.leg}: {done}/{len(queries)} queries, p50 so far {nearest_rank(so_far, 50):.1f} ms, p95 so far {nearest_rank(so_far, 95):.1f} ms", file=sys.stderr, flush=True)
        if arguments["query"].startswith("no-such-item") and page.get("files"):
            raise SystemExit(f"miss query {arguments['query']} returned files")
        if not arguments["query"].startswith("no-such-item") and not page.get("files"):
            raise SystemExit(f"hit query {arguments['query']} returned nothing")

    peak = server.peak_bytes()
    after_exit = server.close()
    if peak is None:
        peak = after_exit
    latencies.sort()

    # First thumbnail: a fresh process, the saved index, an empty cache.
    samples = [item_path(index, args.items) for index in sample_indexes(args.items)]
    thumbs = Server(args.binary, library, index_dir, thumbnail_dir)
    thumbs.send("initialize", {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "library-scale", "version": "1"}})
    thumbs.send("tools/list", {})
    began = time.perf_counter()
    first_thumb, first_value = thumbs.thumbnail(samples[0])
    first_thumbnail_ms = (time.perf_counter() - began) * 1000.0
    spawn_to_thumbnail_ms = (time.perf_counter() - thumbs.started) * 1000.0
    if first_value.get("cached"):
        raise SystemExit("the first thumbnail came from a cache that should be empty")
    cold = []
    for path in samples[1:]:
        began = time.perf_counter()
        _, value = thumbs.thumbnail(path)
        cold.append((time.perf_counter() - began) * 1000.0)
        if value.get("cached"):
            raise SystemExit(f"cold thumbnail {path} came from the cache")
    warm = []
    for path in samples:
        began = time.perf_counter()
        _, value = thumbs.thumbnail(path)
        warm.append((time.perf_counter() - began) * 1000.0)
        if not value.get("cached"):
            raise SystemExit(f"repeat thumbnail {path} was not cached")
    thumbs.close()
    cold.sort()
    warm.sort()
    print(f"library-scale {args.leg}: first thumbnail {first_thumbnail_ms:.1f} ms after request, {spawn_to_thumbnail_ms:.1f} ms after spawn; cold p95 {nearest_rank(cold, 95) if cold else 0:.1f} ms, cached p95 {nearest_rank(warm, 95):.1f} ms", file=sys.stderr, flush=True)
    if count_files(library) != args.items:
        raise SystemExit("thumbnails changed the library file count")
    report = {
        "leg": args.leg,
        "items": args.items,
        "queries": len(queries),
        "seed": args.seed,
        "paths_sha256": paths_sha256,
        "generate_seconds": round(generate_s, 3),
        "first_index_build_ms": round(index_build_ms, 1),
        "first_index_build_in_process_ms": index_report.get("index_ms"),
        "cold_start_ms": round(ready_ms, 1),
        "first_query_ms": round(first_query_ms, 1),
        "spawn_to_first_answer_ms": round(first_answer_ms, 1),
        "search_p50_ms": round(nearest_rank(latencies, 50), 1),
        "search_p95_ms": round(nearest_rank(latencies, 95), 1),
        "search_max_ms": round(latencies[-1], 1),
        "peak_memory_mib": round(peak / 1048576.0, 1) if peak else None,
        "hits_returned": hits,
        "thumbnail_samples": len(samples),
        "first_thumbnail_ms": round(first_thumbnail_ms, 1),
        "spawn_to_first_thumbnail_ms": round(spawn_to_thumbnail_ms, 1),
        "first_thumbnail_bytes": len(first_thumb),
        "first_thumbnail_size": f"{first_value['width']}x{first_value['height']}",
        "thumbnail_cold_p50_ms": round(nearest_rank(cold, 50), 1) if cold else None,
        "thumbnail_cold_p95_ms": round(nearest_rank(cold, 95), 1) if cold else None,
        "thumbnail_cached_p50_ms": round(nearest_rank(warm, 50), 1),
        "thumbnail_cached_p95_ms": round(nearest_rank(warm, 95), 1),
        "first_thumbnail_target_ms": targets["first_thumbnail_ms"],
        "first_thumbnail_met": metric_met(first_thumbnail_ms, targets["first_thumbnail_ms"]),
        "spawn_to_first_thumbnail_met": metric_met(spawn_to_thumbnail_ms, targets["first_thumbnail_ms"]),
        "cold_start_target_ms": targets["cold_start_ms"],
        "search_p95_target_ms": targets["search_p95_ms"],
        "first_answer_target_ms": targets["first_answer_ms"],
        "first_answer_met": metric_met(first_answer_ms, targets["first_answer_ms"]),
        "cold_start_met": metric_met(ready_ms, targets["cold_start_ms"]),
        "search_p95_met": metric_met(nearest_rank(latencies, 95), targets["search_p95_ms"]),
        "first_result_count": len(first.get("files", [])),
    }
    text = json.dumps(report, indent=2)
    print(text)
    if args.json:
        with open(args.json, "w", encoding="utf-8") as handle:
            handle.write(text + "\n")
    summary = os.environ.get("GITHUB_STEP_SUMMARY")
    if summary:
        def mark(met):
            return "met" if met else "not yet"
        with open(summary, "a", encoding="utf-8") as handle:
            handle.write(f"### library scale ({args.leg}, {args.items:,} items)\n\n")
            handle.write("| Metric | Measured | Target | Status |\n| --- | --- | --- | --- |\n")
            handle.write(f"| Cold start (spawn to first query ready) | {report['cold_start_ms']} ms | {target_label(targets['cold_start_ms'])} | {mark(report['cold_start_met'])} |\n")
            handle.write(f"| Search p95 over {len(queries)} fixed queries | {report['search_p95_ms']} ms | {target_label(targets['search_p95_ms'])} | {mark(report['search_p95_met'])} |\n")
            handle.write(f"| Search p50 | {report['search_p50_ms']} ms | | |\n")
            handle.write(f"| First query after ready | {report['first_query_ms']} ms | | |\n")
            handle.write(f"| Time to first answer (spawn to first search result, saved index) | {report['spawn_to_first_answer_ms']} ms | {target_label(targets['first_answer_ms'])} | {mark(report['first_answer_met'])} |\n")
            handle.write(f"| First index build (one time, reported separately) | {report['first_index_build_ms']} ms | | |\n")
            handle.write(f"| Peak memory | {report['peak_memory_mib']} MiB | | |\n")
            handle.write(f"| First thumbnail (request to bytes, empty cache) | {report['first_thumbnail_ms']} ms | {target_label(targets['first_thumbnail_ms'])} | {mark(report['first_thumbnail_met'])} |\n")
            handle.write(f"| First thumbnail (spawn to bytes, empty cache) | {report['spawn_to_first_thumbnail_ms']} ms | {target_label(targets['first_thumbnail_ms'])} | {mark(report['spawn_to_first_thumbnail_met'])} |\n")
            handle.write(f"| Thumbnail p95, {len(samples) - 1} more cold | {report['thumbnail_cold_p95_ms']} ms | | |\n")
            handle.write(f"| Thumbnail p95, cached | {report['thumbnail_cached_p95_ms']} ms | | |\n")
            handle.write(f"| Generate library (not timed against a target) | {report['generate_seconds']} s | | |\n\n")
            handle.write("Report only. A miss is a measurement, not a failed build.\n\n")


def _joined(*parts):
    return "".join(parts)


def self_test():
    block = _joined(
        "```library-scale-targets\n",
        "cold_start_ms: 1500\n",
        "first_answer_ms: 1500\n",
        "search_p95_ms: 200\n",
        "first_thumbnail_ms: 300\n",
        "```\n",
    )
    targets = parse_scale_targets(block)
    if not metric_met(targets["cold_start_ms"], targets["cold_start_ms"]):
        raise SystemExit("self-test: a sample at the cold-start target was a miss")
    if metric_met(targets["cold_start_ms"] + 0.1, targets["cold_start_ms"]):
        raise SystemExit("self-test: cold start over the target was marked met")
    if not metric_met(targets["search_p95_ms"], targets["search_p95_ms"]):
        raise SystemExit("self-test: a sample at the search target was a miss")
    if metric_met(targets["search_p95_ms"] + 0.1, targets["search_p95_ms"]):
        raise SystemExit("self-test: search p95 over the target was marked met")
    if not metric_met(targets["first_thumbnail_ms"], targets["first_thumbnail_ms"]):
        raise SystemExit("self-test: a sample at the thumbnail target was a miss")
    if metric_met(targets["first_thumbnail_ms"] + 0.1, targets["first_thumbnail_ms"]):
        raise SystemExit("self-test: a thumbnail over the target was marked met")
    if target_label(targets["search_p95_ms"]) != "≤ 200 ms":
        raise SystemExit("self-test: the summary label did not use the target")
    if parse_scale_targets("before\n" + block + "after\n") != targets:
        raise SystemExit("self-test: the target block was not read")

    # Pull request 209 copied the runner list and both thresholds into the
    # workflow comment, docs/ci.md, and the budget sentence.
    cold = _joined("1.5", " s")
    search = _joined("200", " ms")
    runners = ", ".join(RUNNERS)
    workflow = (
        "# Times albumen-mcp on a synthetic 380,000-item library on "
        + runners
        + ". Cold start and search p95 fail the job when they miss "
        + cold
        + " and "
        + search
        + ".\n\non:\n  pull_request:\n"
    )
    workflow_errors = scale_text_errors(".github/workflows/library-scale.yml", workflow)
    if len(workflow_errors) < 2 or not any("Fix:" in error for error in workflow_errors):
        raise SystemExit(f"self-test: pull request 209 workflow comment was accepted: {workflow_errors}")
    print(f"self-test violation (pr 209 workflow): {workflow_errors[0]}")

    ci = (
        "The library-scale job runs on "
        + runners
        + ". Cold start above "
        + cold
        + " or search p95 above "
        + search
        + " fails the job.\n"
    )
    ci_errors = scale_text_errors("docs/ci.md", ci)
    if not ci_errors or not any("Fix:" in error for error in ci_errors):
        raise SystemExit(f"self-test: pull request 209 ci.md paragraph was accepted: {ci_errors}")
    print(f"self-test violation (pr 209 ci.md): {ci_errors[0]}")

    sentence = _joined(
        "Targets: time to first answer ≤ ",
        cold,
        ", search p95 ≤ ",
        search,
        ".",
    )
    sentence_errors = scale_text_errors("docs/performance-budgets.md", "The library scale workflow. " + sentence)
    if not sentence_errors:
        raise SystemExit("self-test: the copied budget sentence was accepted")
    print(f"self-test violation (copied budget sentence): {sentence_errors[0]}")

    if scale_text_errors("docs/performance-budgets.md", "Search, warm is p95 ≤ " + cold + ".\n"):
        raise SystemExit("self-test: the warm-search budget was treated as a library-scale copy")
    if scale_text_errors(
        ".github/workflows/library-scale.yml",
        "# each desktop OS\n\non:\n  pull_request:\n    runs-on: " + runners + "\n",
    ):
        raise SystemExit("self-test: runners in the job body were treated as a copied comment")

    root = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..")
    tree = scale_tree_errors(root)
    if tree:
        raise SystemExit("self-test: this tree still copies a library-scale target:\n" + "\n".join(tree))
    print("library-scale self-test ok")


if __name__ == "__main__":
    if "--self-test" in sys.argv:
        self_test()
    else:
        main()
