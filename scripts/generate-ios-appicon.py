#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Generate Albumen's default 1024x1024 opaque RGB iOS AppIcon PNG using Python stdlib only."""
import math
import os
import pathlib
import struct
import sys
import zlib


def _chunk(tag: bytes, data: bytes) -> bytes:
    crc = zlib.crc32(tag + data) & 0xFFFFFFFF
    return struct.pack(">I", len(data)) + tag + data + struct.pack(">I", crc)


def _write_rgb_png(path: pathlib.Path, width: int, height: int, rows: list[bytes]) -> None:
    raw = b"".join(b"\x00" + r for r in rows)
    ihdr = struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)  # 8-bit RGB, no alpha
    png = (
        b"\x89PNG\r\n\x1a\n"
        + _chunk(b"IHDR", ihdr)
        + _chunk(b"IDAT", zlib.compress(raw, level=6))
        + _chunk(b"IEND", b"")
    )
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(png)


def _sd_round_rect(px: float, py: float, cx: float, cy: float, hw: float, hh: float, r: float) -> float:
    dx = abs(px - cx) - (hw - r)
    dy = abs(py - cy) - (hh - r)
    return math.hypot(max(dx, 0.0), max(dy, 0.0)) + min(max(dx, dy), 0.0) - r


def _smoothstep(edge0: float, edge1: float, x: float) -> float:
    t = max(0.0, min(1.0, (x - edge0) / (edge1 - edge0)))
    return t * t * (3.0 - 2.0 * t)


def _blend(bg: tuple[float, float, float], fg: tuple[float, float, float], a: float) -> tuple[float, float, float]:
    inv = 1.0 - a
    return (bg[0] * inv + fg[0] * a, bg[1] * inv + fg[1] * a, bg[2] * inv + fg[2] * a)


def _ridge_y(u: float, pts: list[tuple[float, float]]) -> float:
    for i in range(len(pts) - 1):
        u0, y0 = pts[i]
        u1, y1 = pts[i + 1]
        if u0 <= u <= u1:
            t = (u - u0) / (u1 - u0)
            return y0 + (y1 - y0) * t
    return pts[-1][1]


def generate_icon(out_path: pathlib.Path) -> None:
    S = 1024
    # Front print card geometry
    fcx, fcy, fhw, fhh, fr = 498.0, 521.0, 310.0, 330.0, 44.0
    # Inner photo window inside front card
    px0, py0 = fcx - fhw + 38.0, fcy - fhh + 38.0
    px1, py1 = fcx + fhw - 38.0, fcy + fhh - 122.0
    pcx, pcy = (px0 + px1) * 0.5, (py0 + py1) * 0.5
    phw, phh, pr = (px1 - px0) * 0.5, (py1 - py0) * 0.5, 19.0
    pw, ph = px1 - px0, py1 - py0

    # Back stacked print geometry (rotated +6.5 deg clockwise)
    ang = math.radians(-6.5)
    ca, sa = math.cos(ang), math.sin(ang)
    bcx, bcy, bhw, bhh, br = 532.0, 517.0, 300.0, 320.0, 42.0

    # Sun & mountain ridges in normalized photo coords (0..1)
    sun_x, sun_y, sun_r = px0 + pw * 0.67, py0 + ph * 0.34, pw * 0.145
    ridge1 = [(0.0, 0.68), (0.24, 0.48), (0.46, 0.60), (0.72, 0.44), (1.0, 0.59)]
    ridge2 = [(0.0, 0.76), (0.31, 0.50), (0.56, 0.70), (0.80, 0.56), (1.0, 0.73)]

    cream = (247.0, 241.0, 230.0)
    back_cream = (214.0, 202.0, 184.0)
    back_inner = (44.0, 54.0, 68.0)
    sun_col = (255.0, 239.0, 198.0)
    mtn1_col = (64.0, 74.0, 92.0)
    mtn2_col = (28.0, 36.0, 48.0)

    # Precompute mountain ridge heights per column for speed
    u_cols = [(x - px0) / pw for x in range(S)]
    r1_y = [py0 + _ridge_y(max(0.0, min(1.0, u)), ridge1) * ph for u in u_cols]
    r2_y = [py0 + _ridge_y(max(0.0, min(1.0, u)), ridge2) * ph for u in u_cols]

    rows: list[bytes] = []
    for y in range(S):
        ty = y / (S - 1)
        rb = 34.0 * (1.0 - ty) + 18.0 * ty
        gb = 38.0 * (1.0 - ty) + 21.0 * ty
        bb = 49.0 * (1.0 - ty) + 28.0 * ty

        # Sky gradient for this scanline inside photo window
        pt = max(0.0, min(1.0, (y - py0) / ph))
        sky_r = min(255.0, 38.0 * ((1.0 - pt) ** 1.4) + 230.0 * (pt ** 1.1))
        sky_g = min(255.0, 58.0 * ((1.0 - pt) ** 1.4) + 168.0 * (pt ** 1.1))
        sky_b = min(255.0, 84.0 * ((1.0 - pt) ** 1.4) + 102.0 * (pt ** 1.1))

        dy_bg = (y - S * 0.42) / (S * 0.72)
        dy_bg2 = dy_bg * dy_bg
        dy_rot = y - 512.0

        row = bytearray(S * 3)
        idx = 0
        for x in range(S):
            dx_bg = (x - S * 0.5) / (S * 0.72)
            dist = math.sqrt(dx_bg * dx_bg + dy_bg2)
            glow = (1.0 - dist) * (1.0 - dist) if dist < 1.0 else 0.0
            col = (min(255.0, rb + 24.0 * glow), min(255.0, gb + 18.0 * glow), min(255.0, bb + 10.0 * glow))

            # Back rotated card
            dx_rot = x - 512.0
            rx = dx_rot * ca - dy_rot * sa + 512.0
            ry = dx_rot * sa + dy_rot * ca + 512.0
            sd_back = _sd_round_rect(rx, ry, bcx, bcy, bhw, bhh, br)
            if sd_back < 1.5:
                a = 1.0 - _smoothstep(-1.0, 1.0, sd_back)
                sd_bi = _sd_round_rect(rx, ry, bcx, bcy - 33.0, bhw - 34.0, bhh - 67.0, 18.0)
                if sd_bi < 1.5:
                    ai = 1.0 - _smoothstep(-1.0, 1.0, sd_bi)
                    bcol = _blend(back_cream, back_inner, ai)
                else:
                    bcol = back_cream
                col = _blend(col, bcol, a * 0.92)

            # Soft drop shadow under front card
            sd_sh = _sd_round_rect(x, y, fcx + 9.0, fcy + 18.0, fhw, fhh, fr)
            if sd_sh < 36.0:
                sh_a = (1.0 - _smoothstep(-4.0, 36.0, sd_sh)) * 0.42
                col = _blend(col, (0.0, 0.0, 0.0), sh_a)

            # Front card
            sd_front = _sd_round_rect(x, y, fcx, fcy, fhw, fhh, fr)
            if sd_front < 1.5:
                af = 1.0 - _smoothstep(-1.0, 1.0, sd_front)
                fcol = cream
                sd_photo = _sd_round_rect(x, y, pcx, pcy, phw, phh, pr)
                if sd_photo < 1.5:
                    ap = 1.0 - _smoothstep(-1.0, 1.0, sd_photo)
                    pcol = (sky_r, sky_g, sky_b)
                    # Sun disc
                    dsun = math.hypot(x - sun_x, y - sun_y) - sun_r
                    if dsun < 1.5:
                        pcol = _blend(pcol, sun_col, 1.0 - _smoothstep(-1.0, 1.0, dsun))
                    # Mountain ridge 1 (distant)
                    dm1 = r1_y[x] - y
                    if dm1 < 1.5:
                        pcol = _blend(pcol, mtn1_col, 1.0 - _smoothstep(-1.0, 1.0, dm1))
                    # Mountain ridge 2 (foreground)
                    dm2 = r2_y[x] - y
                    if dm2 < 1.5:
                        pcol = _blend(pcol, mtn2_col, 1.0 - _smoothstep(-1.0, 1.0, dm2))
                    fcol = _blend(fcol, pcol, ap)
                col = _blend(col, fcol, af)

            row[idx] = int(col[0] + 0.5)
            row[idx + 1] = int(col[1] + 0.5)
            row[idx + 2] = int(col[2] + 0.5)
            idx += 3
        rows.append(bytes(row))

    _write_rgb_png(out_path, S, S, rows)


def main() -> int:
    force = "--force" in sys.argv[1:]
    args = [a for a in sys.argv[1:] if a != "--force"]
    if args:
        out = pathlib.Path(args[0])
    else:
        root = pathlib.Path(__file__).resolve().parent.parent
        out = root / "mobile/macos/iOS/Assets.xcassets/AppIcon.appiconset/AppIcon-1024.png"
    if out.exists() and not force:
        return 0
    generate_icon(out)
    print(f"Generated opaque 1024x1024 RGB AppIcon: {out}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
