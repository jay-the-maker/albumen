#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Fail when more than three macOS jobs can start from a pull request.

A matrix leg counts as its own job. A job whose if-condition keeps macOS
on push only is not counted for pull_request. Path filters still count:
those jobs start when the matching paths change.
"""

from __future__ import annotations

import re
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
WORKFLOWS = ROOT / ".github" / "workflows"
MAX_MACOS_PR_JOBS = 3
JOB_HEADER = re.compile(r"(?m)^  ([A-Za-z0-9_-]+):\n")
RUNNER_KEYS = ("os", "runner")


def on_block(text: str) -> str:
    lines = text.splitlines()
    start = None
    for index, line in enumerate(lines):
        if line.startswith("on:"):
            start = index
            break
    if start is None:
        return ""
    block = [lines[start]]
    for line in lines[start + 1 :]:
        if line and not line[0].isspace():
            break
        block.append(line)
    return "\n".join(block)


def triggers_pull_request(text: str) -> bool:
    block = on_block(text)
    if re.search(r"(?m)^on:\s*pull_request\s*$", block):
        return True
    if re.search(r"(?m)^on:\s*\[.*\bpull_request\b", block):
        return True
    return bool(re.search(r"(?m)^  pull_request\s*:", block))


def job_chunks(text: str) -> list[tuple[str, str]]:
    if text.startswith("jobs:\n"):
        body = text[len("jobs:\n") :]
    elif "\njobs:\n" in text:
        body = text.split("\njobs:\n", 1)[1]
    else:
        return []
    parts = JOB_HEADER.split(body)
    return list(zip(parts[1::2], parts[2::2]))


def strip_comment(value: str) -> str:
    in_single = False
    in_double = False
    for index, char in enumerate(value):
        if char == "'" and not in_double:
            in_single = not in_single
        elif char == '"' and not in_single:
            in_double = not in_double
        elif char == "#" and not in_single and not in_double:
            return value[:index].rstrip()
    return value.rstrip()


def unquote(value: str) -> str:
    value = strip_comment(value).strip()
    if len(value) >= 2 and value[0] == value[-1] and value[0] in {'"', "'"}:
        return value[1:-1]
    return value


def indent_of(line: str) -> int:
    return len(line) - len(line.lstrip(" "))


def parse_inline_list(value: str) -> list[str]:
    inner = value.strip()
    if inner.startswith("[") and inner.endswith("]"):
        inner = inner[1:-1]
    items = []
    for item in inner.split(","):
        runner = unquote(item)
        if runner:
            items.append(runner)
    return items


def collect_block_list(lines: list[str], start: int, parent_indent: int) -> tuple[list[str], int]:
    items: list[str] = []
    index = start
    while index < len(lines):
        line = lines[index]
        if not line.strip() or line.lstrip().startswith("#"):
            index += 1
            continue
        if indent_of(line) <= parent_indent:
            break
        stripped = strip_comment(line).strip()
        if stripped.startswith("- "):
            items.append(unquote(stripped[2:]))
        index += 1
    return items, index


def mapping_value(lines: list[str], index: int, key: str) -> tuple[list[str], int] | None:
    line = strip_comment(lines[index])
    match = re.match(rf"^(\s*)(?:- )?{key}:\s*(.*)$", line)
    if not match:
        return None
    rest = match.group(2).strip()
    if rest.startswith("["):
        return parse_inline_list(rest), index + 1
    if rest:
        return [unquote(rest)], index + 1
    return collect_block_list(lines, index + 1, indent_of(lines[index]))


def matrix_runners(chunk: str) -> list[str]:
    lines = chunk.splitlines()
    runners: list[str] = []
    index = 0
    while index < len(lines):
        raw = lines[index]
        stripped = strip_comment(raw).strip()
        if stripped.startswith("runs-on:"):
            rest = stripped.split(":", 1)[1].strip()
            if rest.startswith("["):
                runners.extend(parse_inline_list(rest))
            elif rest and "matrix." not in rest:
                runners.append(unquote(rest))
            elif not rest:
                items, index = collect_block_list(lines, index + 1, indent_of(raw))
                runners.extend(item for item in items if "matrix." not in item)
                continue
        for key in RUNNER_KEYS:
            parsed = mapping_value(lines, index, key)
            if parsed is None:
                continue
            values, next_index = parsed
            runners.extend(values)
            index = next_index
            break
        else:
            index += 1
            continue
        continue
    seen: set[str] = set()
    unique: list[str] = []
    for runner in runners:
        if runner and runner not in seen:
            seen.add(runner)
            unique.append(runner)
    return unique


def is_macos(runner: str) -> bool:
    return runner.startswith("macos")


def job_if(chunk: str) -> str:
    for line in chunk.splitlines():
        stripped = strip_comment(line)
        if stripped.startswith("    if:"):
            return unquote(stripped.split(":", 1)[1])
    return ""


def job_skipped_on_pull_request(chunk: str) -> bool:
    text = " ".join(job_if(chunk).split())
    if not text:
        return False
    return (
        "github.event_name == 'push'" in text
        or 'github.event_name == "push"' in text
        or "github.event_name != 'pull_request'" in text
        or 'github.event_name != "pull_request"' in text
    )


def exclude_block(chunk: str) -> str:
    lines = chunk.splitlines()
    start = None
    indent = 0
    for index, line in enumerate(lines):
        stripped = strip_comment(line)
        if stripped.strip() == "exclude:" or stripped.strip().startswith("exclude:"):
            start = index
            indent = indent_of(line)
            rest = stripped.split(":", 1)[1].strip()
            if rest:
                return rest
            break
    if start is None:
        return ""
    block = []
    for line in lines[start + 1 :]:
        if line.strip() and indent_of(line) <= indent:
            break
        block.append(line)
    return "\n".join(block)


def runner_excluded_on_pull_request(chunk: str, runner: str) -> bool:
    block = exclude_block(chunk)
    if not block:
        return False
    for line in block.splitlines():
        stripped = strip_comment(line).strip()
        match = re.search(r"(?:^|- )(?:os|runner):\s*(.+)$", stripped)
        if not match:
            continue
        value = unquote(match.group(1))
        if value == runner:
            return True
        if runner in value and "pull_request" in value:
            return True
    return False


def job_label(job_id: str, chunk: str, runner: str) -> str:
    for line in chunk.splitlines():
        stripped = strip_comment(line)
        if stripped.startswith("    name:"):
            return f"{unquote(stripped.split(':', 1)[1])} [{runner}]"
    return f"{job_id} [{runner}]"


def macos_pr_jobs(workflows: Path) -> list[str]:
    found: list[str] = []
    paths = sorted(workflows.glob("*.yml")) + sorted(workflows.glob("*.yaml"))
    for path in paths:
        text = path.read_text(encoding="utf-8")
        if not triggers_pull_request(text):
            continue
        for job_id, chunk in job_chunks(text):
            if job_skipped_on_pull_request(chunk):
                continue
            for runner in matrix_runners(chunk):
                if not is_macos(runner):
                    continue
                if runner_excluded_on_pull_request(chunk, runner):
                    continue
                found.append(f"{path.name}: {job_label(job_id, chunk, runner)}")
    return found


def errors(workflows: Path = WORKFLOWS) -> list[str]:
    jobs = macos_pr_jobs(workflows)
    if len(jobs) <= MAX_MACOS_PR_JOBS:
        return []
    listed = ", ".join(jobs)
    return [
        f"{len(jobs)} macOS jobs can start from pull_request; the maximum is "
        f"{MAX_MACOS_PR_JOBS}. Jobs: {listed}. "
        "Fix: keep pull-request macOS jobs at 3 or fewer. Cross-platform "
        "macOS legs run on push to main."
    ]


def write_fixture(directory: Path, name: str, body: str) -> None:
    (directory / name).write_text(body, encoding="utf-8")


def self_test() -> None:
    current = macos_pr_jobs(WORKFLOWS)
    if len(current) != 3:
        raise SystemExit(f"self-test: current tree counted {len(current)} macOS PR jobs, expected 3")

    cases = {
        "block-list.yml": """
on:
  pull_request:
jobs:
  extra:
    runs-on: ${{ matrix.os }}
    strategy:
      matrix:
        os:
          - ubuntu-24.04
          - macos-15
""",
        "scalar.yml": """
on:
  pull_request:
jobs:
  extra:
    runs-on: ${{ matrix.os }}
    strategy:
      matrix:
        os: macos-15
""",
        "reordered-include.yml": """
on:
  pull_request:
jobs:
  extra:
    runs-on: ${{ matrix.os }}
    strategy:
      matrix:
        include:
          - label: macos
            os: macos-15  # arm64
""",
        "commented-runs-on.yml": """
on:
  pull_request:
jobs:
  extra:
    runs-on: macos-15  # apple silicon
""",
        "exclude-ubuntu-only.yml": """
on:
  pull_request:
jobs:
  extra:
    runs-on: ${{ matrix.os }}
    strategy:
      matrix:
        include:
          - os: ubuntu-24.04
          - os: macos-15
        exclude:
          - os: ubuntu-24.04
""",
        "exclude-before-include.yml": """
on:
  pull_request:
jobs:
  extra:
    runs-on: ${{ matrix.os }}
    strategy:
      matrix:
        exclude:
          - os: windows-2025
        include:
          - os: macos-15
          - os: windows-2025
""",
    }
    hidden = {
        "exclude-macos.yml": """
on:
  pull_request:
jobs:
  extra:
    runs-on: ${{ matrix.os }}
    strategy:
      matrix:
        include:
          - os: ubuntu-24.04
          - os: macos-15
        exclude:
          - os: macos-15
""",
    }
    with tempfile.TemporaryDirectory() as tmp:
        directory = Path(tmp)
        for name, body in cases.items():
            write_fixture(directory, name, body)
            jobs = macos_pr_jobs(directory)
            if not any("macos-15" in job for job in jobs):
                raise SystemExit(f"self-test: {name} hid a macOS runner: {jobs}")
            (directory / name).unlink()
        for name, body in hidden.items():
            write_fixture(directory, name, body)
            jobs = macos_pr_jobs(directory)
            if jobs:
                raise SystemExit(f"self-test: {name} counted an excluded macOS runner: {jobs}")
            (directory / name).unlink()
    print("check-macos-pr-jobs self-test ok")


def main() -> int:
    if "--self-test" in sys.argv:
        self_test()
        return 0
    jobs = macos_pr_jobs(WORKFLOWS)
    print(f"macOS jobs triggered by pull_request: {len(jobs)}")
    for item in jobs:
        print(f"  {item}")
    failed = errors()
    if failed:
        print(f"FAIL: {failed[0]}", file=sys.stderr)
        return 1
    print(f"PASS: {len(jobs)} <= {MAX_MACOS_PR_JOBS}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
