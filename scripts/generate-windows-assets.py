#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Generate the MSIX logo assets for Albumen from the existing Albumen icon.

The icon is the one scripts/generate-ios-appicon.py draws. It is rendered once
at 1024x1024 and scaled down with a box filter, using only the Python standard
library. Output files, in the folder given (default packaging/windows/Assets):

  StoreLogo.png            50x50
  Square44x44Logo.png      44x44
  Square150x150Logo.png    150x150
  Wide310x150Logo.png      310x150, the icon centered on the icon background
  Square44x44Logo.targetsize-<n>.png and the _altform-unplated variants, for
  the taskbar, Start list, and search results.
"""
import importlib.util
import pathlib
import struct
import sys
import tempfile
import zlib

HERE = pathlib.Path(__file__).resolve().parent
TARGET_SIZES = [16, 20, 24, 30, 32, 36, 40, 48, 60, 64, 72, 80, 96, 256]


def _load_icon_module():
    spec = importlib.util.spec_from_file_location(
        "generate_ios_appicon", HERE / "generate-ios-appicon.py"
    )
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def _read_rgb_png(path):
    data = path.read_bytes()
    assert data[:8] == b"\x89PNG\r\n\x1a\n", "not a PNG"
    pos = 8
    idat = b""
    width = height = 0
    while pos < len(data):
        (length,) = struct.unpack(">I", data[pos : pos + 4])
        tag = data[pos + 4 : pos + 8]
        body = data[pos + 8 : pos + 8 + length]
        if tag == b"IHDR":
            width, height, depth, color = struct.unpack(">IIBB", body[:10])
            assert depth == 8 and color == 2, "expected 8-bit RGB"
        elif tag == b"IDAT":
            idat += body
        pos += 12 + length
    raw = zlib.decompress(idat)
    stride = width * 3
    rows = []
    prev = bytearray(stride)
    p = 0
    for _ in range(height):
        filt = raw[p]
        line = bytearray(raw[p + 1 : p + 1 + stride])
        p += 1 + stride
        for i in range(stride):
            a = line[i - 3] if i >= 3 else 0
            b = prev[i]
            c = prev[i - 3] if i >= 3 else 0
            if filt == 1:
                line[i] = (line[i] + a) & 0xFF
            elif filt == 2:
                line[i] = (line[i] + b) & 0xFF
            elif filt == 3:
                line[i] = (line[i] + (a + b) // 2) & 0xFF
            elif filt == 4:
                pp = a + b - c
                pa, pb, pc = abs(pp - a), abs(pp - b), abs(pp - c)
                pr = a if pa <= pb and pa <= pc else (b if pb <= pc else c)
                line[i] = (line[i] + pr) & 0xFF
        rows.append(bytes(line))
        prev = line
    return width, height, rows


def _scale(width, height, rows, out_w, out_h):
    """Box filter downscale of an RGB image."""
    out = []
    for oy in range(out_h):
        y0 = oy * height // out_h
        y1 = max(y0 + 1, (oy + 1) * height // out_h)
        row = bytearray(out_w * 3)
        for ox in range(out_w):
            x0 = ox * width // out_w
            x1 = max(x0 + 1, (ox + 1) * width // out_w)
            r = g = b = n = 0
            for y in range(y0, y1):
                line = rows[y]
                for x in range(x0, x1):
                    r += line[x * 3]
                    g += line[x * 3 + 1]
                    b += line[x * 3 + 2]
                    n += 1
            row[ox * 3] = r // n
            row[ox * 3 + 1] = g // n
            row[ox * 3 + 2] = b // n
        out.append(bytes(row))
    return out


def _wide(width, height, rows, out_w, out_h):
    """The icon centered on a wide tile, filled with the icon's corner color."""
    icon = _scale(width, height, rows, out_h, out_h)
    bg = rows[0][0:3]
    left = (out_w - out_h) // 2
    out = []
    for y in range(out_h):
        row = bytearray(bg * out_w)
        row[left * 3 : (left + out_h) * 3] = icon[y]
        out.append(bytes(row))
    return out


def main() -> int:
    root = HERE.parent
    out_dir = pathlib.Path(sys.argv[1]) if len(sys.argv) > 1 else root / "packaging/windows/Assets"
    out_dir.mkdir(parents=True, exist_ok=True)
    icon = _load_icon_module()
    with tempfile.TemporaryDirectory() as tmp:
        src = pathlib.Path(tmp) / "icon.png"
        icon.generate_icon(src)
        width, height, rows = _read_rgb_png(src)
    write = icon._write_rgb_png
    write(out_dir / "StoreLogo.png", 50, 50, _scale(width, height, rows, 50, 50))
    write(out_dir / "Square44x44Logo.png", 44, 44, _scale(width, height, rows, 44, 44))
    write(out_dir / "Square150x150Logo.png", 150, 150, _scale(width, height, rows, 150, 150))
    write(out_dir / "Wide310x150Logo.png", 310, 150, _wide(width, height, rows, 310, 150))
    for n in TARGET_SIZES:
        scaled = _scale(width, height, rows, n, n)
        write(out_dir / f"Square44x44Logo.targetsize-{n}.png", n, n, scaled)
        write(out_dir / f"Square44x44Logo.targetsize-{n}_altform-unplated.png", n, n, scaled)
    count = len(list(out_dir.glob("*.png")))
    print(f"wrote {count} MSIX logo assets to {out_dir}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
