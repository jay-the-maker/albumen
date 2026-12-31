#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Generate the Mac AppIcon images for every Mac build, including clean checkouts."""
import importlib.util
import pathlib
import subprocess
import sys
import tempfile

sys.dont_write_bytecode = True
ROOT = pathlib.Path(__file__).resolve().parent.parent
DEST = ROOT / "mobile/macos/Mac/Assets.xcassets/AppIcon.appiconset"
SIZES = (16, 32, 64, 128, 256, 512, 1024)


def main() -> int:
    outputs = {size: DEST / f"icon_{size}x{size}.png" for size in SIZES}
    source_time = max(
        pathlib.Path(__file__).stat().st_mtime,
        (ROOT / "scripts/generate-ios-appicon.py").stat().st_mtime,
    )
    if "--force" not in sys.argv[1:] and all(
        p.is_file() and p.stat().st_size > 0 and p.stat().st_mtime >= source_time
        for p in outputs.values()
    ):
        return 0
    spec = importlib.util.spec_from_file_location("albumen_appicon", ROOT / "scripts/generate-ios-appicon.py")
    artwork = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(artwork)
    DEST.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="albumen-mac-icons-") as tmp:
        source = pathlib.Path(tmp) / "AppIcon.png"
        artwork.generate_icon(source)
        for size, output in outputs.items():
            scaled = pathlib.Path(tmp) / f"icon_{size}.png"
            subprocess.run(
                ["/usr/bin/sips", "-z", str(size), str(size), str(source), "--out", str(scaled)],
                check=True,
                stdout=subprocess.DEVNULL,
            )
            output.write_bytes(scaled.read_bytes())
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
