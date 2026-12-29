#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Fail when more than three macOS jobs can start from a pull request.

A matrix leg counts as its own job. A job whose if-condition keeps macOS
on push only is not counted for pull_request. Path filters still count:
those jobs start when the matching paths change.
"""

from __future__ import annotations

import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
WORKFLOWS = ROOT / ".github" / "workflows"
MAX_MACOS_PR_JOBS = 3


def load_workflow(path: Path) -> dict:
    try:
        import yaml
    except ImportError as exc:
        raise SystemExit(
            "PyYAML is required to parse the workflows. "
            "Fix: python3 -m pip install pyyaml"
        ) from exc
    data = yaml.safe_load(path.read_text(encoding="utf-8"))
    if not isinstance(data, dict):
        raise SystemExit(f"{path}: workflow is not a mapping")
    return data


def workflow_on(data: dict):
    # PyYAML 1.1 loads the key `on` as boolean True.
    if "on" in data:
        return data["on"]
    return data.get(True)


def triggers_pull_request(on) -> bool:
    if on == "pull_request":
        return True
    if isinstance(on, list):
        return "pull_request" in on
    if isinstance(on, dict):
        return "pull_request" in on
    return False


def as_list(value) -> list:
    if value is None:
        return []
    if isinstance(value, list):
        return value
    return [value]


def matrix_runners(job: dict) -> list[str]:
    runs_on = job.get("runs-on")
    strategy = job.get("strategy") or {}
    matrix = strategy.get("matrix") if isinstance(strategy, dict) else None
    runners: list[str] = []

    if isinstance(matrix, dict):
        for key in ("os", "runner"):
            for item in as_list(matrix.get(key)):
                if isinstance(item, str):
                    runners.append(item)
        for item in as_list(matrix.get("include")):
            if not isinstance(item, dict):
                continue
            for key in ("os", "runner"):
                value = item.get(key)
                if isinstance(value, str):
                    runners.append(value)

    if isinstance(runs_on, str) and "matrix." not in runs_on:
        runners.append(runs_on)
    elif isinstance(runs_on, list):
        runners.extend(str(item) for item in runs_on)

    # Keep order, drop duplicates.
    seen: set[str] = set()
    unique: list[str] = []
    for runner in runners:
        if runner not in seen:
            seen.add(runner)
            unique.append(runner)
    return unique


def is_macos(runner: str) -> bool:
    return runner.startswith("macos")


def macos_skipped_on_pull_request(job: dict) -> bool:
    condition = job.get("if")
    if isinstance(condition, str):
        text = " ".join(condition.split())
        push_only = (
            "github.event_name == 'push'" in text
            or 'github.event_name == "push"' in text
            or "github.event_name != 'pull_request'" in text
            or 'github.event_name != "pull_request"' in text
        )
        if push_only and ("macos" in text or "matrix." in text):
            return True
        if push_only and "matrix" not in text and "macos" not in text:
            return True

    strategy = job.get("strategy") or {}
    matrix = strategy.get("matrix") if isinstance(strategy, dict) else None
    if not isinstance(matrix, dict):
        return False
    exclude = matrix.get("exclude")
    if isinstance(exclude, str):
        text = " ".join(exclude.split())
        return "pull_request" in text and "macos" in text
    if isinstance(exclude, list):
        for item in exclude:
            if not isinstance(item, dict):
                continue
            for value in item.values():
                if not isinstance(value, str):
                    continue
                if value.startswith("macos"):
                    return True
                if "pull_request" in value and "macos" in value:
                    return True
    return False


def job_label(job_id: str, job: dict, runner: str) -> str:
    name = job.get("name")
    if isinstance(name, str) and name:
        return f"{name} [{runner}]"
    return f"{job_id} [{runner}]"


def macos_pr_jobs(workflows: Path) -> list[str]:
    found: list[str] = []
    for path in sorted(workflows.glob("*.yml")) + sorted(workflows.glob("*.yaml")):
        data = load_workflow(path)
        if not triggers_pull_request(workflow_on(data)):
            continue
        jobs = data.get("jobs") or {}
        if not isinstance(jobs, dict):
            continue
        for job_id, job in jobs.items():
            if not isinstance(job, dict):
                continue
            skip_macos = macos_skipped_on_pull_request(job)
            for runner in matrix_runners(job):
                if not is_macos(runner):
                    continue
                if skip_macos:
                    continue
                found.append(f"{path.name}: {job_label(str(job_id), job, runner)}")
    return found


def main() -> int:
    jobs = macos_pr_jobs(WORKFLOWS)
    print(f"macOS jobs triggered by pull_request: {len(jobs)}")
    for item in jobs:
        print(f"  {item}")
    if len(jobs) > MAX_MACOS_PR_JOBS:
        print(
            f"FAIL: {len(jobs)} macOS pull_request jobs; the maximum is {MAX_MACOS_PR_JOBS}",
            file=sys.stderr,
        )
        return 1
    print(f"PASS: {len(jobs)} <= {MAX_MACOS_PR_JOBS}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
