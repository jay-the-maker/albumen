#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Check library screenshots for a black, white, and grey square grid."""

import struct
import sys
import zlib
from pathlib import Path

NAMES = ("albumen-events.png", "albumen-event-pictures.png", "albumen-picture.png")


def paeth(a: int, b: int, c: int) -> int:
    p = a + b - c
    pa, pb, pc = abs(p - a), abs(p - b), abs(p - c)
    if pa <= pb and pa <= pc:
        return a
    if pb <= pc:
        return b
    return c


def read_png(path: Path):
    data = path.read_bytes()
    if data[:8] != b"\x89PNG\r\n\x1a\n":
        raise SystemExit(f"{path.name} is not a png")
    pos = 8
    width = height = color = None
    idat = bytearray()
    while pos + 8 <= len(data):
        length = struct.unpack(">I", data[pos : pos + 4])[0]
        kind = data[pos + 4 : pos + 8]
        chunk = data[pos + 8 : pos + 8 + length]
        pos += 12 + length
        if kind == b"IHDR":
            width, height, bit, color = struct.unpack(">IIBB", chunk[:10])
            if bit != 8 or color not in (2, 6):
                raise SystemExit(f"{path.name} is not 8-bit rgb")
        elif kind == b"IDAT":
            idat += chunk
        elif kind == b"IEND":
            break
    raw = zlib.decompress(bytes(idat))
    channels = 3 if color == 2 else 4
    stride = width * channels
    rows = []
    index = 0
    prev = bytearray(stride)
    for _ in range(height):
        filt = raw[index]
        index += 1
        row = bytearray(raw[index : index + stride])
        index += stride
        for x in range(stride):
            left = row[x - channels] if x >= channels else 0
            up = prev[x]
            up_left = prev[x - channels] if x >= channels else 0
            if filt == 0:
                extra = 0
            elif filt == 1:
                extra = left
            elif filt == 2:
                extra = up
            elif filt == 3:
                extra = (left + up) // 2
            elif filt == 4:
                extra = paeth(left, up, up_left)
            else:
                raise SystemExit(f"{path.name} uses filter {filt}")
            row[x] = (row[x] + extra) & 255
        prev = row
        rows.append(row)
    return width, height, channels, rows


def pixel(rows, channels, x, y):
    row = rows[y]
    i = x * channels
    return row[i], row[i + 1], row[i + 2]


def check(path: Path) -> None:
    if path.stat().st_size >= 5 * 1024 * 1024:
        raise SystemExit(f"{path.name} is over 5 MB")
    width, height, channels, rows = read_png(path)
    if width < 50 or height < 50:
        raise SystemExit(f"{path.name} is {width}x{height}")
    color = black = white = seen = 0
    for y in range(0, height, 4):
        for x in range(0, width, 4):
            r, g, b = pixel(rows, channels, x, y)
            if abs(r - g) > 12 or abs(g - b) > 12:
                color += 1
            if r < 20 and g < 20 and b < 20:
                black += 1
            if r > 230 and g > 230 and b > 230:
                white += 1
            seen += 1
    if color * 50 >= seen:
        raise SystemExit(f"{path.name} is not grey ({color} of {seen})")
    if black < 20:
        raise SystemExit(f"{path.name} has no black ground")
    if white < 5:
        raise SystemExit(f"{path.name} has no white text")
    grey = [[False] * width for _ in range(height)]
    for y in range(height):
        for x in range(width):
            r, g, b = pixel(rows, channels, x, y)
            grey[y][x] = 40 <= r <= 210 and abs(r - g) < 8 and abs(g - b) < 8
    found = False
    for y in range(height):
        for x in range(width):
            if not grey[y][x]:
                continue
            right = x
            while right + 1 < width and grey[y][right + 1]:
                right += 1
            bottom = y
            while bottom + 1 < height and grey[bottom + 1][x]:
                bottom += 1
            wide, high = right - x, bottom - y
            if wide < 40 or high < 40 or abs(wide - high) > 8:
                continue
            corners = (
                grey[y][x],
                grey[y][right],
                grey[bottom][x],
                grey[bottom][right],
            )
            if not all(corners):
                raise SystemExit(f"{path.name} tile corners are rounded")
            found = True
            break
        if found:
            break
    if not found:
        raise SystemExit(f"{path.name} has no square grey tile")
    print(f"{path.name} {width}x{height} grey square grid")


def main() -> None:
    root = Path(sys.argv[1] if len(sys.argv) > 1 else "/opt/cursor/artifacts")
    for name in NAMES:
        check(root / name)


if __name__ == "__main__":
    main()
