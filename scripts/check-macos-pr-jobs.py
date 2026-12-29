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
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
WORKFLOWS = ROOT / ".github" / "workflows"
MAX_MACOS_PR_JOBS = 3
JOB_HEADER = re.compile(r"(?m)^  ([A-Za-z0-9_-]+):\n")
RUNS_ON = re.compile(r"(?m)^    runs-on:\s*(.+)$")
JOB_IF = re.compile(r"(?m)^    if:\s*(.+)$")
MATRIX_OS_LIST = re.compile(r"(?m)^        (?:os|runner):\s*\[([^\]]+)\]")
MATRIX_INCLUDE_RUNNER = re.compile(r"(?m)^          - (?:os|runner):\s*(\S+)\s*$")
MATRIX_EXCLUDE_VALUE = re.compile(r"(?m)^          - (?:os|runner):\s*(.+)$")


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


def unquote(value: str) -> str:
    value = value.strip()
    if len(value) >= 2 and value[0] == value[-1] and value[0] in {'"', "'"}:
        return value[1:-1]
    return value


def matrix_runners(chunk: str) -> list[str]:
    runners: list[str] = []
    runs = RUNS_ON.search(chunk)
    if runs:
        runs_on = unquote(runs.group(1))
        if "matrix." not in runs_on:
            runners.append(runs_on)
    for match in MATRIX_OS_LIST.finditer(chunk):
        for item in match.group(1).split(","):
            runner = unquote(item)
            if runner:
                runners.append(runner)
    for match in MATRIX_INCLUDE_RUNNER.finditer(chunk):
        runners.append(unquote(match.group(1)))
    seen: set[str] = set()
    unique: list[str] = []
    for runner in runners:
        if runner not in seen:
            seen.add(runner)
            unique.append(runner)
    return unique


def is_macos(runner: str) -> bool:
    return runner.startswith("macos")


def macos_skipped_on_pull_request(chunk: str) -> bool:
    condition = JOB_IF.search(chunk)
    if condition:
        text = " ".join(unquote(condition.group(1)).split())
        push_only = (
            "github.event_name == 'push'" in text
            or 'github.event_name == "push"' in text
            or "github.event_name != 'pull_request'" in text
            or 'github.event_name != "pull_request"' in text
        )
        if push_only:
            return True
    if "exclude:" not in chunk:
        return False
    exclude = chunk.split("exclude:", 1)[1]
    for match in MATRIX_EXCLUDE_VALUE.finditer("exclude:\n" + exclude):
        value = unquote(match.group(1))
        if value.startswith("macos"):
            return True
        if "pull_request" in value and "macos" in value:
            return True
    return "pull_request" in exclude and "macos" in exclude


def job_label(job_id: str, chunk: str, runner: str) -> str:
    name = re.search(r"(?m)^    name:\s*(.+)$", chunk)
    if name:
        return f"{unquote(name.group(1))} [{runner}]"
    return f"{job_id} [{runner}]"


def macos_pr_jobs(workflows: Path) -> list[str]:
    found: list[str] = []
    paths = sorted(workflows.glob("*.yml")) + sorted(workflows.glob("*.yaml"))
    for path in paths:
        text = path.read_text(encoding="utf-8")
        if not triggers_pull_request(text):
            continue
        for job_id, chunk in job_chunks(text):
            skip_macos = macos_skipped_on_pull_request(chunk)
            for runner in matrix_runners(chunk):
                if not is_macos(runner):
                    continue
                if skip_macos:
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


def main() -> int:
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
