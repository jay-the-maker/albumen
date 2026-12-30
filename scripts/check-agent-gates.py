#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Fail when a mechanical agent gate drifts.

Each message names the fix. --self-test runs the same checks against
violation fixtures and exits non-zero if a fixture is accepted.
"""

from __future__ import annotations

import importlib.util
import re
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]

VOLATILE_TAGS = [
    "SourceFile",
    "System:Directory",
    "System:FileAccessDate",
    "System:FileInodeChangeDate",
    "System:FileCreateDate",
    "System:FilePermissions",
    "System:ZoneIdentifier",
]

LOCAL_ONLY_ENV = {
    "ALBUMEN_BENCH_ITEMS": (
        "Fix: remove ALBUMEN_BENCH_ITEMS from CI. "
        "The performance job uses the compiled default. "
        "A larger run is local only."
    ),
    "ALBUMEN_REAL_CORPUS": (
        "Fix: remove ALBUMEN_REAL_CORPUS from CI. "
        "The real-device corpus stays on the machine that holds it."
    ),
    "ALBUMEN_RAID_ITEMS": (
        "Fix: remove ALBUMEN_RAID_ITEMS from CI. "
        "The raid-scale job uses the compiled default of at least one million items."
    ),
    "ALBUMEN_TAKEOUT_ITEMS": (
        "Fix: remove ALBUMEN_TAKEOUT_ITEMS from CI. "
        "The takeout-scale job uses the compiled default."
    ),
}

MEDIA_EXT = {
    "jpg",
    "jpeg",
    "png",
    "gif",
    "webp",
    "heic",
    "heif",
    "tif",
    "tiff",
    "mov",
    "mp4",
    "dng",
    "cr2",
    "cr3",
    "nef",
    "arw",
    "raf",
    "orf",
    "rw2",
    "aae",
    "xmp",
}

BANNED_VENDOR_DIRS = {"immich", "ente", "minio", "rclone"}

FACE_FORBIDDEN = re.compile(
    r"\b(?:reqwest|hyper::|attohttpc|isahc::|TcpStream|UdpSocket|ureq::(?!get\b))\b"
)
# The library server listens on this machine. Its sockets are not an upload.
LOCAL_LISTENERS = {
    "mcp/src/lan.rs",
    "mcp/src/browser.rs",
}


def strip_comment(line: str) -> str:
    return line.split("#", 1)[0]


def toolchain_channel(text: str) -> str | None:
    match = re.search(r'(?m)^channel\s*=\s*"([^"]+)"', text)
    return match.group(1) if match else None


def check_toolchain(channel: str | None, workflows: list[tuple[str, str]]) -> list[str]:
    if not channel:
        return [
            "rust-toolchain.toml: Fix: set channel to the toolchain CI pins "
            "with dtolnay/rust-toolchain@."
        ]
    errors: list[str] = []
    pins = 0
    for name, text in workflows:
        for number, line in enumerate(text.splitlines(), start=1):
            code = strip_comment(line)
            for match in re.finditer(r"dtolnay/rust-toolchain@(\S+)", code):
                pins += 1
                got = match.group(1)
                if got != channel:
                    errors.append(
                        f"{name}:{number}: workflow toolchain is {got}. "
                        f"Fix: set dtolnay/rust-toolchain@ to the channel in "
                        f"rust-toolchain.toml ({channel})."
                    )
    if pins == 0:
        errors.append(
            "Fix: pin dtolnay/rust-toolchain@ to the channel in "
            f"rust-toolchain.toml ({channel})."
        )
    return errors


def check_ci_env(workflows: list[tuple[str, str]]) -> list[str]:
    errors: list[str] = []
    for name, text in workflows:
        for number, line in enumerate(text.splitlines(), start=1):
            code = strip_comment(line)
            for var, fix in LOCAL_ONLY_ENV.items():
                if re.search(rf"\b{var}\b\s*[:=]", code):
                    errors.append(f"{name}:{number}: {fix}")
    return errors


def volatile_blocks(text: str) -> list[tuple[int, list[str]]]:
    found: list[tuple[int, list[str]]] = []
    for match in re.finditer(
        r"const VOLATILE_TAGS\s*:\s*&\[&str\]\s*=\s*&\[(.*?)\];",
        text,
        re.DOTALL,
    ):
        line = text[: match.start()].count("\n") + 1
        tags = re.findall(r'"([^"]+)"', match.group(1))
        found.append((line, tags))
    return found


def check_volatile_tags(files: list[tuple[str, str]]) -> list[str]:
    errors: list[str] = []
    saw_roundtrip = False
    for name, text in files:
        blocks = volatile_blocks(text)
        if name.endswith("ingest/tests/roundtrip.rs") and blocks:
            saw_roundtrip = True
        for line, tags in blocks:
            if tags == VOLATILE_TAGS:
                continue
            extra = [tag for tag in tags if tag not in VOLATILE_TAGS]
            missing = [tag for tag in VOLATILE_TAGS if tag not in tags]
            errors.append(
                f"{name}:{line}: VOLATILE_TAGS is {tags}. "
                "Fix: set VOLATILE_TAGS to only the filesystem identity tags "
                f"{VOLATILE_TAGS}. Remove {extra or 'nothing'}. "
                f"Restore {missing or 'nothing'}. "
                "FileModifyDate, FileName, and embedded EXIF, XMP, IPTC, GPS, "
                "and QuickTime tags must stay in the comparison."
            )
    if not saw_roundtrip:
        errors.append(
            "ingest/tests/roundtrip.rs: Fix: keep const VOLATILE_TAGS as the "
            "filesystem identity tags only. FileModifyDate, FileName, and "
            "embedded EXIF, XMP, IPTC, GPS, and QuickTime tags must stay in "
            "the comparison."
        )
    return errors


def on_block(text: str) -> str:
    lines = [strip_comment(line) for line in text.splitlines()]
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


def vstar_only(block: str) -> bool:
    if not block.startswith("on:"):
        return False
    if not re.search(r"""tags\s*:\s*\[\s*["']v\*["']\s*\]""", block):
        return False
    for word in ("workflow_dispatch", "pull_request", "schedule", "branches"):
        if word in block:
            return False
    return True


def check_publish(workflows: list[tuple[str, str]]) -> list[str]:
    errors: list[str] = []
    publishers = []
    for name, text in workflows:
        if "mcp-publisher publish" not in strip_hash_comments(text):
            continue
        publishers.append(name)
        if not vstar_only(on_block(text)):
            errors.append(
                f"{name}: publishes server.json outside a v* tag push. "
                "Fix: publish server.json only from "
                ".github/workflows/publish-mcp.yml on push tags [\"v*\"]. "
                "Remove every other trigger from that workflow."
            )
    if not publishers:
        errors.append(
            "Fix: publish server.json from .github/workflows/publish-mcp.yml "
            'on push tags ["v*"] only.'
        )
    return errors


def strip_hash_comments(text: str) -> str:
    return "\n".join(strip_comment(line) for line in text.splitlines())


def check_face_sources(files: list[tuple[str, str]]) -> list[str]:
    errors: list[str] = []
    for name, text in files:
        if not name.startswith("mcp/src/") or not name.endswith(".rs"):
            continue
        listener = name in LOCAL_LISTENERS
        for number, line in enumerate(text.splitlines(), start=1):
            code = line.split("//", 1)[0]
            if listener and re.search(r"\b(TcpStream|UdpSocket)\b", code):
                if not re.search(
                    r"\b(?:reqwest|hyper::|attohttpc|isahc::|ureq::(?!get\b))\b", code
                ):
                    continue
            if FACE_FORBIDDEN.search(code):
                errors.append(
                    f"{name}:{number}: HTTP client is not a model GET. "
                    "Fix: keep face and embedding bytes on this machine. "
                    "The only HTTP call in mcp/src is ureq::get of the pinned "
                    "model URL in mcp/src/faces_onnx.rs. Do not POST, PUT, or "
                    "open a socket that uploads a photo, a crop, or an embedding."
                )
            if "ureq::get" in code and re.search(r"\b(embedding|crop)\b", code):
                errors.append(
                    f"{name}:{number}: ureq::get is carrying a crop or embedding. "
                    "Fix: pass only the pinned model URL. Do not upload a photo, "
                    "a crop, or an embedding."
                )
    return errors


def check_vendored(dirs: list[str]) -> list[str]:
    errors: list[str] = []
    for rel in dirs:
        name = Path(rel).name.lower()
        if name in BANNED_VENDOR_DIRS:
            errors.append(
                f"{rel}: Fix: keep Immich, Ente, MinIO, and rclone source out of this tree. "
                "MinIO and rclone are the external CI binaries. "
                "AGPL photo-library source stays in those projects."
            )
    return errors


def check_media(files: list[str], sums_text: str) -> list[str]:
    listed: set[str] = set()
    for line in sums_text.splitlines():
        if "  " not in line:
            continue
        _digest, name = line.split("  ", 1)
        listed.add(name.strip())
    errors: list[str] = []
    for path in files:
        suffix = Path(path).suffix.lower().lstrip(".")
        if suffix not in MEDIA_EXT:
            continue
        if not path.startswith("fixtures/") or path[len("fixtures/") :] not in listed:
            errors.append(
                f"{path}: Fix: tracked media belongs in fixtures/ and in "
                "fixtures/SHA256SUMS. Do not commit a real photograph. "
                "A local corpus stays on that machine as ALBUMEN_REAL_CORPUS "
                "(gitignored: real-corpus/, fixtures/real-device/, *.real-corpus)."
            )
    return errors


def workflow_texts(root: Path) -> list[tuple[str, str]]:
    directory = root / ".github" / "workflows"
    if not directory.is_dir():
        return []
    return [
        (path.relative_to(root).as_posix(), path.read_text(encoding="utf-8"))
        for path in sorted(directory.glob("*.yml"))
    ]


def rust_texts(root: Path) -> list[tuple[str, str]]:
    found: list[tuple[str, str]] = []
    for path in sorted(root.rglob("*.rs")):
        rel = path.relative_to(root).as_posix()
        if rel.startswith("target/"):
            continue
        found.append((rel, path.read_text(encoding="utf-8")))
    return found


def vendor_dirs(root: Path) -> list[str]:
    found: list[str] = []
    for path in root.rglob("*"):
        if not path.is_dir():
            continue
        rel = path.relative_to(root).as_posix()
        if rel == ".git" or rel.startswith(".git/") or rel == "target" or rel.startswith("target/"):
            continue
        if path.name.lower() in BANNED_VENDOR_DIRS:
            found.append(rel)
    return found


def tracked_files(root: Path) -> list[str]:
    result = subprocess.run(
        ["git", "ls-files", "-z"],
        cwd=root,
        check=True,
        capture_output=True,
    )
    return [item for item in result.stdout.decode().split("\0") if item]


def check_script_executables(root: Path) -> list[str]:
    result = subprocess.run(
        ["git", "ls-files", "-s", "-z", "--", "scripts/"],
        cwd=root,
        check=True,
        capture_output=True,
    )
    entries: list[tuple[str, str, str]] = []
    for item in result.stdout.decode().split("\0"):
        if not item:
            continue
        metadata, path = item.split("\t", 1)
        mode, object_id, _stage = metadata.split()
        # Submodules are commits rather than script files.
        if mode not in ("100755", "160000"):
            entries.append((path, mode, object_id))
    if not entries:
        return []
    blobs = subprocess.run(
        ["git", "cat-file", "--batch"],
        input="".join(f"{object_id}\n" for _path, _mode, object_id in entries).encode(),
        cwd=root,
        check=True,
        capture_output=True,
    ).stdout
    errors: list[str] = []
    offset = 0
    for path, mode, _object_id in entries:
        end = blobs.index(b"\n", offset)
        size = int(blobs[offset:end].split()[2])
        start = end + 1
        if blobs[start : start + 2] == b"#!":
            errors.append(
                f"{path}: script starts with #! and has git mode {mode}. "
                f"Fix: run git update-index --chmod=+x {path}."
            )
        offset = start + size + 1
    return errors


def rule_path_tokens(text: str) -> list[str]:
    found: list[str] = []
    for token in re.findall(r"`([^`\n]+)`", text):
        token = token.strip().strip(".,")
        if " " in token or "/" not in token or token.startswith("http"):
            continue
        if not re.fullmatch(r"[A-Za-z0-9_./-]+", token):
            continue
        found.append(token)
    return found


def check_rule_paths(root: Path, files: list[tuple[str, str]] | None = None) -> list[str]:
    if files is None:
        directory = root / ".cursor" / "rules"
        files = []
        if directory.is_dir():
            files = [
                (path.relative_to(root).as_posix(), path.read_text(encoding="utf-8"))
                for path in sorted(directory.glob("*.mdc"))
            ]
    errors: list[str] = []
    for name, text in files:
        for token in rule_path_tokens(text):
            if (root / token).exists():
                continue
            errors.append(
                f"{name}: `{token}` does not exist. "
                "Fix: point this rule at a path that exists, or delete the path."
            )
    return errors


def cargo_test_runs(chunk: str) -> list[str]:
    runs: list[str] = []
    lines = chunk.splitlines()
    index = 0
    while index < len(lines):
        stripped = lines[index].strip()
        if not stripped.startswith("run:"):
            index += 1
            continue
        rest = stripped[4:].strip()
        if rest in {"|", ">", "|-", ">-"}:
            block: list[str] = []
            index += 1
            while index < len(lines) and (lines[index].startswith(" ") or lines[index] == ""):
                if lines[index] and not lines[index].startswith(" " * 8):
                    break
                block.append(lines[index])
                index += 1
            rest = "\n".join(block)
        else:
            index += 1
        if "cargo test" in rest:
            runs.append(rest)
    return runs


def check_repeated_cargo_tests(workflows: list[tuple[str, str]]) -> list[str]:
    errors: list[str] = []
    for name, text in workflows:
        if text.startswith("jobs:\n"):
            job_body = text[len("jobs:\n") :]
        elif "\njobs:\n" in text:
            job_body = text.split("\njobs:\n", 1)[1]
        else:
            continue
        parts = re.split(r"(?m)^  ([A-Za-z0-9_-]+):\n", job_body)
        pairs = zip(parts[1::2], parts[2::2])
        for job, chunk in pairs:
            named: list[str] = []
            broad = False
            for run in cargo_test_runs(chunk):
                tests = re.findall(r"--test\s+(\S+)", run)
                if "--all-targets" in run and not tests:
                    broad = True
                elif tests and "--all-targets" not in run:
                    named.extend(tests)
            if broad and named:
                listed = ", ".join(named)
                errors.append(
                    f"{name}: job {job} runs --test {listed} and also "
                    "cargo test --all-targets. "
                    "Fix: delete the step that names those tests. "
                    "--all-targets already runs them on that runner."
                )
    return errors


def exception_crates(deny_text: str) -> set[str]:
    return set(re.findall(r'crate\s*=\s*"([^"]+)"', deny_text))


def lock_direct_deps(lock_text: str, packages: tuple[str, ...]) -> set[str]:
    wanted = set(packages)
    deps: set[str] = set()
    for part in re.split(r"(?m)^\[\[package\]\]\n", lock_text):
        name = re.match(r'name = "([^"]+)"', part)
        if name is None or name.group(1) not in wanted:
            continue
        block = re.search(r"dependencies = \[(.*?)\]", part, re.DOTALL)
        if block is None:
            continue
        deps.update(re.findall(r'"([^" ]+)', block.group(1)))
    return deps


def onnx_exception_crates(deny_text: str, lock_text: str) -> list[str]:
    parents = ("ort", "ort-sys", "ureq")
    return sorted(exception_crates(deny_text) & lock_direct_deps(lock_text, parents))


def license_exception_block(models_text: str) -> list[str] | None:
    match = re.search(r"```license-exceptions\n(.*?)```", models_text, re.DOTALL)
    if match is None:
        return None
    return [line.strip() for line in match.group(1).splitlines() if line.strip()]


def check_onnx_license_exceptions(deny_text: str, lock_text: str, models_text: str) -> list[str]:
    required = onnx_exception_crates(deny_text, lock_text)
    block = license_exception_block(models_text)
    if block is None:
        listed = ", ".join(required) if required else "none"
        return [
            "docs/THIRD_PARTY_MODELS.md: deny.toml license exceptions that Cargo.lock "
            f"shows under ort, ort-sys, or ureq ({listed}) have no license-exceptions block. "
            "Fix: add a license-exceptions block that lists those crates, one per line. "
            "deny.toml stays the cargo-deny list."
        ]
    if sorted(block) != required:
        return [
            "docs/THIRD_PARTY_MODELS.md: the license-exceptions block lists "
            f"{block or ['nothing']}, and the deny.toml exceptions under ort, ort-sys, "
            f"or ureq are {required}. "
            "Fix: list exactly those crates in the block, one per line."
        ]
    return []


def check_macos_library_claim(text: str, app_exists: bool) -> list[str]:
    if not app_exists:
        return []
    errors: list[str] = []
    for number, line in enumerate(text.splitlines(), start=1):
        if "macOS library UI is not started" in line or "That UI is not started" in line:
            errors.append(
                f"docs/architecture.md:{number}: mobile/macos/Mac/AlbumenMacApp.swift is the Mac library. "
                "Fix: describe that read-only window. Delete the claim that the macOS library UI is not started."
            )
    return errors


def check_family_sync_claim(files: list[tuple[str, str]], sync_exists: bool) -> list[str]:
    if not sync_exists:
        return []
    errors: list[str] = []
    for name, text in files:
        for number, line in enumerate(text.splitlines(), start=1):
            if (
                "no `albumen family sync` command" in line
                or "Remaining: an `albumen family sync` command" in line
            ):
                errors.append(
                    f"{name}:{number}: `albumen family sync` is cli/src/family.rs Sync. "
                    "Fix: describe that additive sync. Delete the claim that the command is absent."
                )
    return errors


def check_family_key_claim(files: list[tuple[str, str]], keygen_exists: bool) -> list[str]:
    if not keygen_exists:
        return []
    errors: list[str] = []
    for name, text in files:
        for number, line in enumerate(text.splitlines(), start=1):
            if "Signing keys" in line and "are not built" in line:
                errors.append(
                    f"{name}:{number}: `albumen family keygen` writes the signing key. "
                    "Fix: describe that local key file. Delete the claim that signing keys are not built."
                )
    return errors


def check_exiftool_batch(
    rust_files: list[tuple[str, str]], scale_text: str, trial_text: str
) -> list[str]:
    errors: list[str] = []
    consts = [name for name, text in rust_files if "EXIFTOOL_BATCH_DEFAULT" in text]
    copies = []
    for name, text in rust_files:
        if "ALBUMEN_EXIFTOOL_BATCH" not in text:
            continue
        body = re.sub(r"EXIFTOOL_BATCH_DEFAULT:\s*usize\s*=\s*\d+\s*;", "", text)
        if re.search(r"unwrap_or\(\s*64\s*\)|=>\s*64\b", body):
            copies.append(name)
    if consts != ["ingest/src/exiftool.rs"] or copies:
        listed = ", ".join(copies) if copies else "none"
        errors.append(
            "ALBUMEN_EXIFTOOL_BATCH's default is copied "
            f"({listed}). Fix: one EXIFTOOL_BATCH_DEFAULT in ingest/src/exiftool.rs. "
            "Scan and metadata call exiftool_batch. Delete the other 64."
        )
    source = ""
    for name, text in rust_files:
        if name == "ingest/src/exiftool.rs":
            source = text
            break
    found = re.search(r"EXIFTOOL_BATCH_DEFAULT:\s*usize\s*=\s*(\d+)\s*;", source)
    if found is None:
        return errors
    default = found.group(1)
    row = re.search(r"\|\s*ExifTool batch\s*\|\s*(\d+)\s*\|", scale_text)
    if row is None or row.group(1) != default:
        got = row.group(1) if row else "missing"
        errors.append(
            f"docs/scale.md: the ExifTool batch cell is {got}. "
            f"Fix: set it to {default}, EXIFTOOL_BATCH_DEFAULT in ingest/src/exiftool.rs."
        )
    for number, line in enumerate(trial_text.splitlines(), start=1):
        if "ALBUMEN_EXIFTOOL_BATCH" not in line:
            continue
        match = re.search(r"\(default\s+(\d+)\)", line)
        if match and match.group(1) != default:
            errors.append(
                f"docs/trial-macos.md:{number}: the ExifTool batch default is {match.group(1)}. "
                f"Fix: set it to {default}, EXIFTOOL_BATCH_DEFAULT in ingest/src/exiftool.rs."
            )
    return errors


def check_feature_branch_checkout(files: list[tuple[str, str]]) -> list[str]:
    errors: list[str] = []
    for name, text in files:
        for number, line in enumerate(text.splitlines(), start=1):
            if re.search(r"\bgit (?:switch|checkout|fetch)\b.*\bcursor/", line):
                errors.append(
                    f"{name}:{number}: this checks out a feature branch. "
                    "Fix: delete the git fetch and git switch lines. "
                    "The commands below run on main."
                )
    return errors


def markdown_texts(root: Path) -> list[tuple[str, str]]:
    found: list[tuple[str, str]] = []
    for path in sorted(root.rglob("*.md")):
        rel = path.relative_to(root).as_posix()
        if rel.startswith("target/") or rel.startswith(".git/"):
            continue
        found.append((rel, path.read_text(encoding="utf-8")))
    return found


def library_scale():
    path = ROOT / "scripts" / "library-scale.py"
    spec = importlib.util.spec_from_file_location("albumen_library_scale", path)
    if spec is None or spec.loader is None:
        raise SystemExit(f"Fix: keep {path} so the library-scale target check can load it.")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def macos_pr_jobs():
    path = ROOT / "scripts" / "check-macos-pr-jobs.py"
    spec = importlib.util.spec_from_file_location("albumen_macos_pr_jobs", path)
    if spec is None or spec.loader is None:
        raise SystemExit(f"Fix: keep {path} so the macOS pull-request job check can load it.")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def collect(root: Path) -> list[str]:
    workflows = workflow_texts(root)
    channel = None
    toolchain = root / "rust-toolchain.toml"
    if toolchain.is_file():
        channel = toolchain_channel(toolchain.read_text(encoding="utf-8"))
    sums = root / "fixtures" / "SHA256SUMS"
    sums_text = sums.read_text(encoding="utf-8") if sums.is_file() else ""
    errors: list[str] = []
    errors.extend(check_toolchain(channel, workflows))
    errors.extend(check_ci_env(workflows))
    errors.extend(check_volatile_tags(rust_texts(root)))
    errors.extend(check_publish(workflows))
    errors.extend(check_face_sources(rust_texts(root)))
    errors.extend(check_vendored(vendor_dirs(root)))
    errors.extend(check_media(tracked_files(root), sums_text))
    errors.extend(check_script_executables(root))
    errors.extend(library_scale().scale_tree_errors(root))
    errors.extend(macos_pr_jobs().errors(root / ".github" / "workflows"))
    errors.extend(check_rule_paths(root))
    errors.extend(check_repeated_cargo_tests(workflows))
    deny = root / "deny.toml"
    lock = root / "Cargo.lock"
    models = root / "docs" / "THIRD_PARTY_MODELS.md"
    if deny.is_file() and lock.is_file() and models.is_file():
        errors.extend(
            check_onnx_license_exceptions(
                deny.read_text(encoding="utf-8"),
                lock.read_text(encoding="utf-8"),
                models.read_text(encoding="utf-8"),
            )
        )
    arch = root / "docs" / "architecture.md"
    if arch.is_file():
        app = root / "mobile" / "macos" / "Mac" / "AlbumenMacApp.swift"
        errors.extend(
            check_macos_library_claim(arch.read_text(encoding="utf-8"), app.is_file())
        )
    docs = markdown_texts(root)
    errors.extend(check_feature_branch_checkout(docs))
    family = root / "cli" / "src" / "family.rs"
    family_text = family.read_text(encoding="utf-8") if family.is_file() else ""
    sync_exists = "Sync {" in family_text and "sync_family(" in family_text
    errors.extend(check_family_sync_claim(docs, sync_exists))
    keygen_exists = "Command::Keygen" in family_text and "create_key(" in family_text
    errors.extend(check_family_key_claim(docs, keygen_exists))
    scale = root / "docs" / "scale.md"
    trial = root / "docs" / "trial-macos.md"
    errors.extend(
        check_exiftool_batch(
            rust_texts(root),
            scale.read_text(encoding="utf-8") if scale.is_file() else "",
            trial.read_text(encoding="utf-8") if trial.is_file() else "",
        )
    )
    return errors


def require(errors: list[str], label: str) -> None:
    if not errors:
        raise SystemExit(f"self-test: {label} was accepted")
    if not any("Fix:" in error for error in errors):
        raise SystemExit(f"self-test: {label} did not name the fix: {errors}")
    print(f"self-test violation ({label}): {errors[0]}")


def self_test() -> None:
    require(
        check_toolchain(
            "1.99.1",
            [(".github/workflows/ci.yml", "uses: dtolnay/rust-toolchain@1.80.0\n")],
        ),
        "toolchain mismatch",
    )
    if check_toolchain(
        "1.99.1",
        [(".github/workflows/ci.yml", "uses: dtolnay/rust-toolchain@1.99.1\n")],
    ):
        raise SystemExit("self-test: matching toolchain was rejected")

    require(
        check_ci_env(
            [
                (
                    ".github/workflows/ci.yml",
                    "env:\n  ALBUMEN_BENCH_ITEMS: 380000\n",
                )
            ]
        ),
        "bench items in CI",
    )
    require(
        check_ci_env(
            [(".github/workflows/raid-scale.yml", "ALBUMEN_RAID_ITEMS: 10\n")]
        ),
        "raid items in CI",
    )
    require(
        check_ci_env(
            [(".github/workflows/ci.yml", "ALBUMEN_REAL_CORPUS: /tmp/photos\n")]
        ),
        "real corpus in CI",
    )
    require(
        check_ci_env(
            [(".github/workflows/takeout-scale.yml", "ALBUMEN_TAKEOUT_ITEMS=10\n")]
        ),
        "takeout items in CI",
    )
    if check_ci_env(
        [(".github/workflows/ci.yml", "# do not assign ALBUMEN_BENCH_ITEMS here\n")]
    ):
        raise SystemExit("self-test: a comment naming the variable was rejected")

    good_tags = ",\n".join(f'"{tag}"' for tag in VOLATILE_TAGS)
    good_rs = f"const VOLATILE_TAGS: &[&str] = &[{good_tags}];\n"
    if check_volatile_tags([("ingest/tests/roundtrip.rs", good_rs)]):
        raise SystemExit("self-test: the filesystem identity tags were rejected")
    require(
        check_volatile_tags(
            [
                (
                    "ingest/tests/roundtrip.rs",
                    good_rs + 'const VOLATILE_TAGS: &[&str] = &["EXIF:GPSLatitude"];\n',
                )
            ]
        ),
        "GPS tag ignored",
    )

    good_publish = 'on:\n  push:\n    tags: ["v*"]\n\njobs:\n  publish:\n    run: ./mcp-publisher publish ./server.json\n'
    if check_publish([(".github/workflows/publish-mcp.yml", good_publish)]):
        raise SystemExit("self-test: v* publish workflow was rejected")
    require(
        check_publish(
            [
                (
                    ".github/workflows/publish-mcp.yml",
                    "on:\n  workflow_dispatch:\n  push:\n    tags: [\"v*\"]\n"
                    "jobs:\n  run: ./mcp-publisher publish ./server.json\n",
                )
            ]
        ),
        "publish on workflow_dispatch",
    )

    if check_face_sources(
        [("mcp/src/faces_onnx.rs", "let response = ureq::get(url)\n")]
    ):
        raise SystemExit("self-test: model GET was rejected")
    require(
        check_face_sources(
            [("mcp/src/faces_onnx.rs", "let response = ureq::post(url)\n")]
        ),
        "face POST",
    )
    require(
        check_face_sources(
            [("mcp/src/upload.rs", "TcpStream::connect(addr)\n")]
        ),
        "face socket",
    )
    if check_face_sources([("mcp/src/lan.rs", "let _stream: TcpStream;\n")]):
        raise SystemExit("self-test: the library listener was rejected")
    require(
        check_face_sources([("mcp/src/lan.rs", "ureq::post(url)\n")]),
        "listener POST",
    )

    require(check_vendored(["third_party/minio"]), "vendored minio")
    if check_vendored(["scripts"]):
        raise SystemExit("self-test: scripts/ was treated as vendored source")

    sums = "abc  jpeg-gps/IMG_0001.jpg\n"
    if check_media(["fixtures/jpeg-gps/IMG_0001.jpg"], sums):
        raise SystemExit("self-test: a listed fixture was rejected")
    require(check_media(["notes/real-photo.jpg"], sums), "media outside fixtures")
    require(
        check_media(["fixtures/secret/real-photo.jpg"], sums),
        "fixture missing from SHA256SUMS",
    )
    require(
        check_rule_paths(
            ROOT,
            [(".cursor/rules/cli.mdc", "The comparison is `cli/tests/gui_lessons.rs`.")],
        ),
        "missing rule path",
    )
    if check_rule_paths(
        ROOT, [(".cursor/rules/mcp.mdc", "Refused names are `mcp/src/gate.rs`.")]
    ):
        raise SystemExit("self-test: an existing rule path was rejected")
    if check_rule_paths(ROOT, [(".cursor/rules/cli.mdc", "Run `albumen export` from this crate.")]):
        raise SystemExit("self-test: a command in backticks was treated as a path")

    repeated = (
        "jobs:\n"
        "  ingest:\n"
        "    steps:\n"
        "      - name: Scanner lock and parent death\n"
        "        run: cargo test -p albumen-mcp --locked --test scan_lock --test scan_resume\n"
        "      - name: Round-trip\n"
        "        run: scripts/with-minio.sh cargo test --locked --all-targets\n"
    )
    require(check_repeated_cargo_tests([("ci.yml", repeated)]), "repeated scan tests")
    if check_repeated_cargo_tests(
        [
            (
                "ci.yml",
                "jobs:\n  corpus:\n    steps:\n      - run: cargo test --locked -p albumen-ingest --test commons_corpus\n",
            )
        ]
    ):
        raise SystemExit("self-test: a single named test was treated as a repeat")

    past_deny = (
        '{ crate = "ring", allow = ["ISC"] },\n'
        '{ crate = "hmac-sha256", allow = ["ISC"] },\n'
        '{ crate = "webpki-roots", allow = ["CDLA-Permissive-2.0"] },\n'
    )
    past_lock = (
        '[[package]]\nname = "ort-sys"\nversion = "2.0.0-rc.15"\n'
        'dependencies = [\n "hmac-sha256",\n "ureq",\n]\n\n'
        '[[package]]\nname = "ureq"\nversion = "3.5.2"\n'
        'dependencies = [\n "webpki-roots",\n]\n'
    )
    past_models = "ONNX Runtime itself is MIT licensed: https://example.invalid/LICENSE\n"
    require(
        check_onnx_license_exceptions(past_deny, past_lock, past_models),
        "onnx exceptions with no block",
    )
    partial = past_models + "```license-exceptions\nhmac-sha256\n```\n"
    require(
        check_onnx_license_exceptions(past_deny, past_lock, partial),
        "webpki-roots omitted from the block",
    )
    tracked = past_models + "```license-exceptions\nhmac-sha256\nwebpki-roots\n```\n"
    if check_onnx_license_exceptions(past_deny, past_lock, tracked):
        raise SystemExit("self-test: the ort exception block was rejected")
    extra = past_models + "```license-exceptions\nhmac-sha256\nring\nwebpki-roots\n```\n"
    require(
        check_onnx_license_exceptions(past_deny, past_lock, extra),
        "grandfather exception listed in the block",
    )

    stale_mac = (
        "| macOS, iOS, and Android apps | The macOS library UI is not started |\n"
        "- macOS: SwiftUI for the library UI. That UI is not started.\n"
    )
    require(check_macos_library_claim(stale_mac, True), "macOS library called unstarted")
    if check_macos_library_claim(
        "The Mac library is `mobile/macos`, a read-only SwiftUI window.\n", True
    ):
        raise SystemExit("self-test: the Mac library window was rejected")
    if check_macos_library_claim(stale_mac, False):
        raise SystemExit("self-test: a missing Mac app was still required")

    stale_sync = (
        "There is no `albumen family sync` command between two live family libraries yet.\n"
        "Remaining: an `albumen family sync` command, and the real-device soak (XO-52).\n"
    )
    require(check_family_sync_claim([("docs/architecture.md", stale_sync)], True), "family sync called absent")
    if check_family_sync_claim(
        [("docs/architecture.md", "`albumen family sync` adds the files one live library lacks.\n")],
        True,
    ):
        raise SystemExit("self-test: a present family sync command was rejected")
    if check_family_sync_claim([("docs/architecture.md", stale_sync)], False):
        raise SystemExit("self-test: a missing family sync command was still required")

    stale_key = (
        "Signing keys for a shared library are described in the family design and are not built.\n"
    )
    require(check_family_key_claim([("docs/architecture.md", stale_key)], True), "signing keys called unbuilt")
    if check_family_key_claim(
        [("docs/architecture.md", "`albumen family keygen` writes the signing key to a local file.\n")],
        True,
    ):
        raise SystemExit("self-test: a present family keygen was rejected")
    if check_family_key_claim([("docs/architecture.md", stale_key)], False):
        raise SystemExit("self-test: a missing family keygen was still required")

    copied_batch = [
        (
            "ingest/src/scan.rs",
            'std::env::var("ALBUMEN_EXIFTOOL_BATCH").ok();\nunwrap_or(64)\n',
        ),
        (
            "mcp/src/metadata.rs",
            'std::env::var("ALBUMEN_EXIFTOOL_BATCH").ok();\nunwrap_or(64)\n',
        ),
    ]
    require(
        check_exiftool_batch(copied_batch, "| ExifTool batch | 64 | `ALBUMEN_EXIFTOOL_BATCH` |\n", ""),
        "copied exiftool batch",
    )
    single = [
        (
            "ingest/src/exiftool.rs",
            'pub const EXIFTOOL_BATCH_DEFAULT: usize = 64;\n'
            'std::env::var("ALBUMEN_EXIFTOOL_BATCH")\n'
            ".unwrap_or(EXIFTOOL_BATCH_DEFAULT)\n",
        )
    ]
    if check_exiftool_batch(
        single,
        "| ExifTool batch | 64 | `ALBUMEN_EXIFTOOL_BATCH` |\n",
        "`ALBUMEN_EXIFTOOL_BATCH` sets the batch (default 64).\n",
    ):
        raise SystemExit("self-test: the one ExifTool batch default was rejected")
    require(
        check_exiftool_batch(
            single,
            "| ExifTool batch | 32 | `ALBUMEN_EXIFTOOL_BATCH` |\n",
            "",
        ),
        "scale doc drifts from the exiftool batch",
    )

    branch_doc = "git fetch origin cursor/apple-library-shell-159d\ngit switch cursor/apple-library-shell-159d\n"
    require(
        check_feature_branch_checkout([("mobile/macos/README.md", branch_doc)]),
        "feature branch checkout",
    )
    if check_feature_branch_checkout(
        [("docs/plans/note.md", "There is no cursor/mac-app-shell-ff9d branch.\n")]
    ):
        raise SystemExit("self-test: a historical branch name was treated as a checkout")

    with tempfile.TemporaryDirectory() as directory:
        fixture = Path(directory)

        def fixture_git(*args: str) -> None:
            subprocess.run(
                ["git", *args], cwd=fixture, check=True, capture_output=True
            )

        fixture_git("init", "-q")
        (fixture / "scripts").mkdir()
        (fixture / "scripts" / "example.sh").write_bytes(b"#!/bin/sh\n")
        (fixture / "scripts" / "data.json").write_bytes(b"{}\n")
        fixture_git("add", "scripts")
        fixture_git("update-index", "--chmod=-x", "scripts/example.sh", "scripts/data.json")
        script_errors = check_script_executables(fixture)
        require(script_errors, "non-executable shebang script")
        if len(script_errors) != 1 or "git update-index --chmod=+x scripts/example.sh" not in script_errors[0]:
            raise SystemExit(
                f"self-test: non-executable shebang script did not name its fix: {script_errors}"
            )
        fixture_git("update-index", "--chmod=+x", "scripts/example.sh")
        if check_script_executables(fixture):
            raise SystemExit("self-test: an executable shebang script was rejected")

    library_scale().self_test()
    subprocess.run(
        ["bash", str(ROOT / "scripts" / "test-apple.sh"), "--self-test"],
        check=True,
    )
    subprocess.run(
        ["bash", str(ROOT / "scripts" / "macos-readonly-sandbox.sh"), "--self-test"],
        check=True,
    )
    host_self = subprocess.run(
        [sys.executable, str(ROOT / "scripts" / "check-android-host-copy.py"), "--self-test"],
        capture_output=True,
        text=True,
        check=False,
    )
    if host_self.returncode != 0:
        raise SystemExit(
            "self-test: check-android-host-copy.py --self-test failed: "
            + (host_self.stderr.strip() or host_self.stdout.strip())
        )

    macos_pr_jobs().self_test()
    print("check-agent-gates self-test ok")


def main() -> int:
    if "--self-test" in sys.argv:
        self_test()
        return 0
    errors = collect(ROOT)
    host_copy = subprocess.run(
        [sys.executable, str(ROOT / "scripts" / "check-android-host-copy.py")],
        capture_output=True,
        text=True,
        check=False,
    )
    if host_copy.returncode != 0:
        errors.append(
            host_copy.stderr.strip()
            or "scripts/check-android-host-copy.py failed. Fix: name the library computer in the Android connection copy."
        )
    if errors:
        print("agent gates failed:", file=sys.stderr)
        for error in errors:
            print(error, file=sys.stderr)
        return 1
    print("agent gates passed")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
