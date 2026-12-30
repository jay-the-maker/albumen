#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Review and name face groups from an existing faces.csv.

Standard library only. Reads faces.csv, optional face embeddings, an optional
roster, an optional list of possibly mixed groups and optional face crops.
Writes one offline review page, or a named faces.csv in a new folder.
Photo folders and the input folder are only read. A name is written only when
a reviewer confirmed it; suggestions are never exported.
"""

import argparse
import base64
import csv
import hashlib
import io
import json
import math
import os
import re
import sys
from collections import defaultdict

ADDED_COLUMNS = ["roster_id", "birth_date", "birth_year", "age_precision", "confirmed_by"]
LABELS_FORMAT = "albumen-face-labels/1"


class Fail(Exception):
    pass


def sha256_file(path):
    h = hashlib.sha256()
    with open(path, "rb") as fh:
        for chunk in iter(lambda: fh.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def read_faces(path):
    with open(path, newline="", encoding="utf-8-sig") as fh:
        reader = csv.reader(fh)
        try:
            header = next(reader)
        except StopIteration:
            raise Fail("faces.csv is empty")
        rows = [dict(zip(header, r + [""] * (len(header) - len(r)))) for r in reader]
    for col in ("sha256", "cluster_id"):
        if col not in header:
            raise Fail("faces.csv has no %s column" % col)
    return header, rows


def bbox_key(values):
    try:
        return tuple(round(float(v), 3) for v in values)
    except (TypeError, ValueError):
        return None


def norm(vec):
    n = math.sqrt(sum(v * v for v in vec))
    return [v / n for v in vec] if n else list(vec)


def dot(a, b):
    return sum(x * y for x, y in zip(a, b))


def attach_embeddings(rows, path):
    """Give each row an embedding and a face index when the file has one."""
    for i, r in enumerate(rows):
        r["_emb"] = None
        r["_index"] = i
    if not path:
        return False
    with open(path, encoding="utf-8") as fh:
        doc = json.load(fh)
    faces = doc["faces"] if isinstance(doc, dict) else doc
    if not isinstance(faces, list):
        raise Fail("embeddings file has no faces list")
    if len(faces) == len(rows) and all(
        str(f.get("sha256")) == r["sha256"] and str(f.get("cluster_id")) == r["cluster_id"]
        and bbox_key(f.get("bbox") or []) == bbox_key([r.get("bbox_x"), r.get("bbox_y"), r.get("bbox_w"), r.get("bbox_h")])
        for r, f in zip(rows, faces)
    ):
        for i, (r, f) in enumerate(zip(rows, faces)):
            r["_emb"] = norm([float(v) for v in f["embedding"]])
            r["_index"] = f.get("index", i)
        return True
    by_key = defaultdict(list)
    for f in faces:
        by_key[(str(f.get("sha256")), str(f.get("cluster_id")), bbox_key(f.get("bbox") or []))].append(f)
    hit = 0
    for r in rows:
        k = (r["sha256"], r["cluster_id"], bbox_key([r.get("bbox_x"), r.get("bbox_y"), r.get("bbox_w"), r.get("bbox_h")]))
        if by_key.get(k):
            f = by_key[k][0]
            r["_emb"] = norm([float(v) for v in f["embedding"]])
            r["_index"] = f.get("index", r["_index"])
            hit += 1
    return hit > 0


def mean(vectors):
    vectors = [v for v in vectors if v]
    if not vectors:
        return None
    width = len(vectors[0])
    return norm([sum(v[i] for v in vectors) / len(vectors) for i in range(width)])


def cluster_faces(members, threshold):
    """Complete-linkage agglomerative clustering; returns lists of row positions.

    Two groups merge only while every pair of faces across them is at least
    the threshold similar, so one bridging face cannot chain different people.
    """
    groups = [[m] for m in members]
    while len(groups) > 1:
        best, pair = -2.0, None
        for i in range(len(groups)):
            for j in range(i + 1, len(groups)):
                if any(rows_emb[a] is None or rows_emb[b] is None for a in groups[i] for b in groups[j]):
                    continue
                s = min(dot(rows_emb[a], rows_emb[b]) for a in groups[i] for b in groups[j])
                if s > best:
                    best, pair = s, (i, j)
        if pair is None or best < threshold:
            break
        i, j = pair
        groups[i] = groups[i] + groups[j]
        del groups[j]
    groups.sort(key=lambda g: (-len(g), min(g)))
    return groups


rows_emb = []


def build_units(rows, mixed, split_threshold, link_threshold):
    global rows_emb
    rows_emb = [r["_emb"] for r in rows]
    by_cluster = defaultdict(list)
    for i, r in enumerate(rows):
        by_cluster[r["cluster_id"]].append(i)
    units = []
    for cid in sorted(by_cluster):
        members = by_cluster[cid]
        if cid in mixed and any(rows_emb[i] for i in members):
            parts = cluster_faces(members, split_threshold)
        else:
            parts = [members]
        for n, part in enumerate(parts, 1):
            units.append({
                "id": cid if len(parts) == 1 else "%s#%d" % (cid, n),
                "cluster_id": cid,
                "members": part,
                "mixed": cid in mixed,
                "split": len(parts) > 1,
            })
    for u in units:
        u["centroid"] = mean(rows_emb[i] for i in u["members"])
        u["photos"] = sorted(set(rows[i]["sha256"] for i in u["members"]))
    # Link similar units from different clusters that never share a photo.
    # Complete linkage: every pair of units in an entry must meet the threshold,
    # because one choice names every group in the entry. A possibly mixed group
    # that could not be split is never linked.
    def linkable(i):
        u = units[i]
        return u["centroid"] is not None and not (u["mixed"] and not u["split"])

    def compatible(i, j):
        a, b = units[i], units[j]
        if a["cluster_id"] == b["cluster_id"]:
            return False
        if set(a["photos"]) & set(b["photos"]):
            return False
        return dot(a["centroid"], b["centroid"]) >= link_threshold

    entries = [[i] for i in range(len(units))]
    while True:
        best, pair = None, None
        for x in range(len(entries)):
            for y in range(x + 1, len(entries)):
                if not all(linkable(i) for i in entries[x] + entries[y]):
                    continue
                if not all(compatible(i, j) for i in entries[x] for j in entries[y]):
                    continue
                score = min(dot(units[i]["centroid"], units[j]["centroid"]) for i in entries[x] for j in entries[y])
                if best is None or score > best:
                    best, pair = score, (x, y)
        if pair is None:
            break
        x, y = pair
        entries[x] = entries[x] + entries[y]
        del entries[y]
    entries.sort(key=lambda m: (-sum(len(units[i]["members"]) for i in m), units[m[0]]["id"]))
    return units, entries


def unit_signature(rows, members):
    h = hashlib.sha256()
    for i in sorted(members):
        r = rows[i]
        h.update(("%d|%s|%s\n" % (i, r["sha256"], r["cluster_id"])).encode())
    return h.hexdigest()[:16]


def read_roster(path):
    if not path:
        return []
    with open(path, newline="", encoding="utf-8-sig") as fh:
        out = []
        for r in csv.DictReader(fh):
            rid = (r.get("id") or "").strip()
            if not rid:
                continue
            precision = (r.get("precision") or "").strip().lower()
            out.append({
                "id": rid,
                "name": (r.get("name") or "").strip(),
                "aliases": [a.strip() for a in re.split(r"[|;]", r.get("aliases") or "") if a.strip()],
                "birth_date": (r.get("birth_date") or "").strip(),
                "birth_year": (r.get("birth_year") or "").strip(),
                "precision": "exact" if precision == "exact" else ("approx" if (r.get("birth_date") or r.get("birth_year") or "").strip() else ""),
            })
    ids = [p["id"] for p in out]
    if len(ids) != len(set(ids)):
        raise Fail("roster has duplicate ids")
    return out


def read_suggestions(path, units, roster):
    """Optional suggestions from names that already exist elsewhere.

    JSON: {"suggestions": [{"units": [unit id, ...], "name": "...",
    "roster_id": "optional", "source": "plain words, e.g. your Contacts"}]}
    A CSV with columns units,name,roster_id,source is also accepted; units are
    separated by spaces or semicolons. Suggestions are never confirmations.
    """
    if not path:
        return []
    known = {u["id"] for u in units}
    roster_ids = {p["id"] for p in roster}
    if path.lower().endswith(".csv"):
        with open(path, newline="", encoding="utf-8-sig") as fh:
            items = list(csv.DictReader(fh))
    else:
        with open(path, encoding="utf-8") as fh:
            doc = json.load(fh)
        items = doc.get("suggestions", doc) if isinstance(doc, dict) else doc
        if not isinstance(items, list):
            raise Fail("suggestions file must be a list")
    out = []
    for item in items:
        if not isinstance(item, dict):
            raise Fail("each suggestion must be an object")
        raw = item.get("units") or item.get("unit") or ""
        if isinstance(raw, str):
            ids = [x for x in re.split(r"[\s;]+", raw) if x]
        else:
            ids = [str(x).strip() for x in raw if str(x).strip()]
        name = (item.get("name") or "").strip()
        source = (item.get("source") or "").strip()
        rid = (item.get("roster_id") or "").strip()
        if not ids or not name or not source:
            raise Fail("a suggestion needs units, a name and a source")
        missing = [i for i in ids if i not in known]
        if missing:
            raise Fail("suggestion names unknown group %s" % missing[0])
        if rid and rid not in roster_ids:
            raise Fail("suggestion uses roster id %s that is not in the roster" % rid)
        out.append({"units": ids, "name": name, "roster_id": rid, "source": source})
    return out


def read_mixed(path):
    if not path:
        return set()
    out = set()
    with open(path, encoding="utf-8-sig") as fh:
        for line in fh:
            line = line.strip()
            if not line or line.lower().startswith("cluster_id"):
                continue
            out.add(line.split(",")[0].strip())
    return out


def spread(items, n):
    """Up to n items spread evenly across the list."""
    if len(items) <= n:
        return list(items)
    step = len(items) / float(n)
    return [items[int(k * step + step / 2)] for k in range(n)]


def find_crops(crops_dir, rows, unit, limit=4):
    if not crops_dir:
        return []
    cid = unit["cluster_id"]
    found = []
    for i in unit["members"]:
        r = rows[i]
        names = ["%s-%s.jpg" % (r["sha256"][:12], r["_index"]), "%s-%s.jpg" % (r["sha256"], r["_index"])]
        cands = []
        for n in names:
            cands += [os.path.join(crops_dir, r.get("year", ""), cid, n), os.path.join(crops_dir, cid, n), os.path.join(crops_dir, n)]
        for c in cands:
            if os.path.isfile(c) and c not in found:
                found.append(c)
                break
    if not found and not unit["split"]:
        # Fall back to the cluster's own crop folder, never to the crops root.
        dirs = [os.path.join(crops_dir, cid)]
        for year in sorted(os.listdir(crops_dir)) if os.path.isdir(crops_dir) else []:
            dirs.append(os.path.join(crops_dir, year, cid))
        for d in dirs:
            if os.path.isdir(d):
                found = [os.path.join(d, f) for f in sorted(os.listdir(d)) if f.lower().endswith(".jpg") and not f.startswith("._")]
                if found:
                    break
    return spread(found, limit)


SHRINK_TOOLS = None


def shrink_crop(path, size=200):
    """Return JPEG bytes about size px on the long side, using a tool already installed."""
    global SHRINK_TOOLS
    import shutil
    import subprocess
    if SHRINK_TOOLS is None:
        try:
            import PIL  # noqa: F401
            SHRINK_TOOLS = "pil"
        except ImportError:
            SHRINK_TOOLS = "ffmpeg" if shutil.which("ffmpeg") else ("sips" if shutil.which("sips") else "none")
    if SHRINK_TOOLS == "pil":
        try:
            from PIL import Image
            im = Image.open(path)
            im.thumbnail((size, size))
            buf = io.BytesIO()
            im.convert("RGB").save(buf, "JPEG", quality=82)
            return buf.getvalue()
        except Exception:
            pass
    if SHRINK_TOOLS == "ffmpeg":
        p = subprocess.run(["ffmpeg", "-v", "error", "-i", path, "-vf", "scale=%d:%d:force_original_aspect_ratio=decrease" % (size, size),
                            "-q:v", "4", "-f", "image2pipe", "-vcodec", "mjpeg", "-"], capture_output=True)
        if p.returncode == 0 and p.stdout:
            return p.stdout
    if SHRINK_TOOLS == "sips" or SHRINK_TOOLS == "ffmpeg":
        import tempfile
        fd, tmp = tempfile.mkstemp(suffix=".jpg", prefix="albumen-crop-")
        os.close(fd)
        p = subprocess.run(["sips", "-Z", str(size), "-s", "format", "jpeg", path, "--out", tmp], capture_output=True)
        data = open(tmp, "rb").read() if p.returncode == 0 else b""
        if data:
            return data
    with open(path, "rb") as fh:
        return fh.read()



PHOTO_INDEX = None


def locate_photo(row, photo_roots):
    """Find a photo read-only: its recorded path, then by file name and SHA-256 under the photo roots."""
    global PHOTO_INDEX
    p = os.path.expanduser(row.get("path") or "")
    cands = [p] if os.path.isabs(p) else [os.path.join(root, p) for root in photo_roots]
    for c in cands:
        if c and os.path.isfile(c):
            return c
    if PHOTO_INDEX is None:
        PHOTO_INDEX = {}
        for root in photo_roots:
            for dp, dn, fn in os.walk(root):
                dn[:] = [d for d in dn if not d.endswith(".photoslibrary")]
                for f in fn:
                    if not f.startswith("._"):
                        PHOTO_INDEX.setdefault(f.lower(), []).append(os.path.join(dp, f))
    for c in PHOTO_INDEX.get(os.path.basename(p).lower(), []):
        try:
            if sha256_file(c) == row["sha256"]:
                return c
        except OSError:
            continue
    return None


def crop_from_photo(row, photo_roots, size=200):
    """Cut the face box, with a margin, from the photo and return small JPEG bytes. Reads only."""
    import shutil
    import subprocess
    src = locate_photo(row, photo_roots)
    if not src or not shutil.which("ffmpeg"):
        return None
    try:
        x, y, w, h = (float(row[k]) for k in ("bbox_x", "bbox_y", "bbox_w", "bbox_h"))
    except (KeyError, ValueError):
        return None
    mx, my = w * 0.35, h * 0.35
    x0, y0 = max(0, x - mx), max(0, y - my)
    cw, ch = w + 2 * mx, h + 2 * my
    vf = "crop=%d:%d:%d:%d,scale=%d:%d:force_original_aspect_ratio=decrease" % (cw, ch, x0, y0, size, size)
    p = subprocess.run(["ffmpeg", "-v", "error", "-i", src, "-vf", vf, "-frames:v", "1", "-q:v", "4",
                        "-f", "image2pipe", "-vcodec", "mjpeg", "-"], capture_output=True)
    return p.stdout if p.returncode == 0 and p.stdout else None



def inside(child, parent):
    child, parent = os.path.realpath(child), os.path.realpath(parent)
    return child == parent or child.startswith(parent.rstrip(os.sep) + os.sep)


def guard_output(target, faces_path, rows, photo_roots, library_roots):
    if os.path.exists(target):
        raise Fail("refusing to overwrite existing path: %s" % target)
    if inside(target, os.path.dirname(os.path.abspath(faces_path))):
        raise Fail("refusing to write inside the input folder")
    roots = [os.path.expanduser(x) for x in photo_roots] + list(library_roots)
    for r in rows:
        p = r.get("path") or ""
        if not p:
            continue
        p = os.path.expanduser(p)
        if not os.path.isabs(p):
            p = os.path.join(os.path.dirname(os.path.abspath(faces_path)), p)
        roots.append(os.path.dirname(p))
    for root in roots:
        if root and inside(target, root):
            raise Fail("refusing to write inside a photo source folder: %s" % root)


def cmd_review(args):
    header, rows = read_faces(args.faces)
    have_emb = attach_embeddings(rows, args.embeddings)
    mixed = read_mixed(args.mixed)
    roster = read_roster(args.roster)
    units, entries = build_units(rows, mixed, args.split_threshold, args.link_threshold)
    references = read_suggestions(args.suggestions or args.references, units, roster)
    guard_output(args.out, args.faces, rows, args.photo_root, [])
    data_units = []
    made_from_photos = 0
    for n, u in enumerate(units):
        crops = []
        for c in find_crops(args.crops, rows, u, 3):
            with open(c, "rb") as fh:
                crops.append("data:image/jpeg;base64," + base64.b64encode(shrink_crop(c)).decode("ascii"))
        if not crops and args.photo_root:
            picked = spread(u["members"], 3)
            order = picked + [i for i in u["members"] if i not in picked]
            order.sort(key=lambda i: 0 if os.path.splitext(rows[i].get("path", ""))[1].lower() in (".jpg", ".jpeg", ".png", ".heic") else 1)
            for i in order:
                if len(crops) >= 3:
                    break
                data = crop_from_photo(rows[i], args.photo_root)
                if data:
                    crops.append("data:image/jpeg;base64," + base64.b64encode(data).decode("ascii"))
                    made_from_photos += 1
        years = sorted(set(rows[i].get("year", "") for i in u["members"]))
        data_units.append({
            "id": u["id"], "cluster_id": u["cluster_id"], "count": len(u["members"]),
            "years": years, "mixed": u["mixed"], "split": u["split"], "crops": crops,
            "centroid": [round(v, 5) for v in u["centroid"]] if u["centroid"] else None,
            "photos": u["photos"],
            "faces": list(u["members"]),
            "sig": unit_signature(rows, u["members"]),
        })
    data = {
        "format": LABELS_FORMAT,
        "source": os.path.basename(args.faces),
        "source_sha256": sha256_file(args.faces),
        "units": data_units,
        "entries": entries,
        "roster": roster,
        "suggest_threshold": args.suggest_threshold,
        "suggest_margin": args.suggest_margin,
        "has_embeddings": have_emb,
        "reviewer": args.reviewer or "",
        "references": references,
    }
    os.makedirs(args.out)
    page = HTML.replace("/*DATA*/null", json.dumps(data, ensure_ascii=True).replace("<", "\\u003c"))
    with open(os.path.join(args.out, "Name faces.html"), "w", encoding="utf-8") as fh:
        fh.write(page)
    with open(os.path.join(args.out, "review-data.json"), "w", encoding="utf-8") as fh:
        json.dump({k: v for k, v in data.items() if k != "units"} | {"units": [{k: v for k, v in u.items() if k != "crops"} for u in data_units]}, fh)
    faces_total = len(rows)
    print("REVIEW_OK entries=%d units=%d clusters=%d faces=%d embeddings=%s" % (
        len(entries), len(units), len(set(r["cluster_id"] for r in rows)), faces_total, "yes" if have_emb else "no"))
    for top in (20, 30):
        covered = sum(data_units[i]["count"] for e in entries[:top] for i in e)
        groups = sum(len(e) for e in entries[:top])
        print("TOP_%d entries cover %d units and %d of %d faces" % (top, groups, covered, faces_total))
    print("CROPS_FROM_PHOTOS %d" % made_from_photos)
    print("NO_CROPS groups=%d of %d" % (sum(1 for u in data_units if not u["crops"]), len(data_units)))
    split = [u for u in units if u["split"]]
    print("SPLIT mixed clusters=%d subgroups=%d linked entries=%d" % (
        len(set(u["cluster_id"] for u in split)), len(split), sum(1 for e in entries if len(e) > 1)))
    return 0


def load_labels(path):
    with open(path, encoding="utf-8") as fh:
        doc = json.load(fh)
    if not isinstance(doc, dict) or doc.get("format") != LABELS_FORMAT:
        raise Fail("labels file is not %s" % LABELS_FORMAT)
    return doc


def cmd_export(args):
    header, rows = read_faces(args.faces)
    attach_embeddings(rows, args.embeddings)
    labels = load_labels(args.labels)
    roster = {p["id"]: p for p in read_roster(args.roster)}
    if not labels.get("source_sha256") or labels["source_sha256"] != sha256_file(args.faces):
        raise Fail("labels were made from a different faces.csv")
    units = {u["id"]: u for u in labels.get("units", [])}
    # Each unit lists the row numbers (0-based data rows) of faces.csv it holds.
    row_unit = {}
    for uid, u in units.items():
        faces = u.get("faces", [])
        if all(isinstance(n, int) and 0 <= n < len(rows) for n in faces) and u.get("sig") != unit_signature(rows, faces):
            raise Fail("labels unit %s does not match this faces.csv; make the labels again from the current review page" % uid)
    for uid, u in units.items():
        for n in u.get("faces", []):
            if not isinstance(n, int) or n < 0 or n >= len(rows):
                raise Fail("labels refer to a row outside faces.csv")
            if n in row_unit:
                raise Fail("row %d is in two units" % n)
            row_unit[n] = uid
    confirmed = {}
    for lab in labels.get("labels", []):
        if lab.get("status") != "confirmed":
            continue
        uid = lab.get("unit")
        if uid not in units:
            raise Fail("label refers to unknown unit %s" % uid)
        if uid in confirmed:
            raise Fail("unit %s has two confirmed labels" % uid)
        confirmed[uid] = lab
    guard_output(args.out, args.faces, rows, args.photo_root, [])
    before = sha256_file(args.faces)
    out_rows = []
    named = 0
    for n, r in enumerate(rows):
        uid = row_unit.get(n)
        lab = confirmed.get(uid) if uid else None
        extra = {c: "" for c in ADDED_COLUMNS}
        name = ""
        if lab:
            rid = (lab.get("roster_id") or "").strip()
            if rid:
                if rid not in roster:
                    raise Fail("label uses roster id %s that is not in the roster" % rid)
                person = roster[rid]
                name = person["name"]
                extra.update(roster_id=rid, birth_date=person["birth_date"], birth_year=person["birth_year"],
                             age_precision=person["precision"])
            else:
                name = (lab.get("name") or "").strip()
            if name:
                extra["confirmed_by"] = (lab.get("confirmed_by") or labels.get("confirmed_by") or "").strip()
                if not extra["confirmed_by"]:
                    raise Fail("confirmed label for %s has no confirmed_by; add the reviewer's name and download again" % uid)
                named += 1
            else:
                extra = {c: "" for c in ADDED_COLUMNS}
        row = dict(r)
        row["name"] = name
        row.update(extra)
        out_rows.append(row)
    out_header = list(header) + [c for c in ADDED_COLUMNS if c not in header]
    if "name" not in header:
        out_header.append("name")
    os.makedirs(args.out)
    buf = io.StringIO()
    w = csv.DictWriter(buf, fieldnames=out_header, extrasaction="ignore", lineterminator="\n")
    w.writeheader()
    for row in out_rows:
        w.writerow(row)
    with open(os.path.join(args.out, "faces.csv"), "w", encoding="utf-8", newline="") as fh:
        fh.write(buf.getvalue())
    after = sha256_file(args.faces)
    print("EXPORT_OK rows=%d named=%d blank=%d confirmed_units=%d input_unchanged=%s" % (
        len(rows), named, len(rows) - named, len(confirmed), "yes" if before == after else "NO"))
    return 0 if before == after else 1


HTML = r"""<!doctype html>
<html lang="en"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>Name faces</title>
<style>
body{font:16px -apple-system,system-ui,sans-serif;margin:0;background:#f5f5f7;color:#1d1d1f}
header{position:sticky;top:0;background:#fff;border-bottom:1px solid #ddd;padding:10px 16px;z-index:2}
.bar{display:flex;gap:12px;align-items:center;flex-wrap:wrap}
.help{margin:6px 0 0;color:#333}
main{padding:8px 16px 40px;max-width:1100px;margin:auto}
.entry{background:#fff;border:1px solid #ddd;border-radius:10px;margin:12px 0;padding:12px}
.entry.done{border-color:#34c759;background:#f6fff8}
.groups{display:flex;gap:10px;flex-wrap:wrap;margin:6px 0}
.group{border:1px solid #e5e5ea;border-radius:8px;padding:6px}
.group img{height:120px;margin:2px;border-radius:4px;background:#eee}
.meta{color:#555;font-size:14px}
.decide{display:flex;gap:6px;align-items:flex-start;flex-wrap:wrap;margin-top:6px}
.pick{position:relative;display:inline-block}
.pick input[type=text]{width:320px;padding:7px;font-size:16px}
.list{position:absolute;background:#fff;border:1px solid #bbb;max-height:280px;overflow:auto;z-index:3;width:420px;box-shadow:0 4px 12px rgba(0,0,0,.12)}
.list div{padding:6px 8px;cursor:pointer}
.list div.active{background:#e8f0fe}
.list div.sug{background:#fff8e1}
.list div.sug.active{background:#f6e7b0}
button{padding:6px 12px;font-size:15px;cursor:pointer}
button.primary{background:#0a66d6;color:#fff;border:1px solid #0a66d6;border-radius:6px}
.suggest{margin-top:6px}
.tag{font-size:12px;background:#eee;border-radius:4px;padding:1px 5px}
.need{color:#b25000}
</style></head><body>
<header>
 <div class="bar">
  <strong>Name faces</strong>
  <span id="progress" class="meta"></span>
  <label>Your name <input id="reviewer" type="text" size="16"></label>
  <label><input id="showDone" type="checkbox"> Show finished</label>
  <button id="download" class="primary">Download names</button>
  <label class="meta">Load saved names <input id="load" type="file" accept=".json"></label>
  <span id="notice" class="need"></span>
 </div>
 <p class="help">Look at the faces in each group and choose the person from the list, or type a name. If a group shows someone else, click "Not this person" so it can be named on its own. When you are done, download the names.</p>
</header>
<main id="main"></main>
<script>
const DATA = /*DATA*/null;
const KEY = "albumen-face-names:" + DATA.source_sha256 + ":" + DATA.units.map(u => u.sig).join(",");
let state = {labels:{}, separated:{}, reviewer: DATA.reviewer || ""};
try { const s = localStorage.getItem(KEY); if (s) state = Object.assign(state, JSON.parse(s)); } catch (e) {}
const units = DATA.units;
const rosterById = {}; DATA.roster.forEach(p => rosterById[p.id] = p);
const nodes = {};
let order = [];
function save(){ try { localStorage.setItem(KEY, JSON.stringify(state)); } catch (e) {} }
function esc(s){ return String(s == null ? "" : s).replace(/[&<>"']/g, c => ({"&":"&amp;","<":"&lt;",">":"&gt;",'"':"&quot;","'":"&#39;"}[c])); }
function labelName(l){ if (!l) return ""; if (l.roster_id && rosterById[l.roster_id]) return rosterById[l.roster_id].name; return l.name || ""; }
function personKey(l){ return l.roster_id ? "r:" + l.roster_id : "n:" + (l.name || "").trim().toLowerCase(); }
function dot(a,b){ let s=0; for (let i=0;i<a.length;i++) s+=a[i]*b[i]; return s; }
function decided(id){ const l = state.labels[id]; return !!(l && l.status); }

// Entries as shown: a group marked "Not this person" becomes its own entry.
function shownEntries(){
  const out = [];
  DATA.entries.forEach((entry, n) => {
    const kept = entry.filter(i => !(entry.length > 1 && state.separated[units[i].id]));
    if (kept.length) out.push({key: "e" + n, units: kept, linked: entry.length > 1});
    entry.forEach(i => { if (entry.length > 1 && state.separated[units[i].id]) out.push({key: "s" + i, units: [i], linked: true, separated: true}); });
  });
  return out;
}
function entryOfUnit(){ const m = {}; shownEntries().forEach(e => e.units.forEach(i => m[i] = e.key)); return m; }
function sharesPhoto(a,b){ const s = new Set(units[a].photos); return units[b].photos.some(p => s.has(p)); }

// Suggestions compare an unnamed group with confirmed groups. Strict threshold plus a margin over the next person.
function suggestions(){
  const out = {};
  const where = entryOfUnit();
  const conf = Object.keys(state.labels).map(u => units.findIndex(x => x.id === u)).filter(i => i >= 0 && state.labels[units[i].id].status === "confirmed" && units[i].centroid);
  units.forEach((u, i) => {
    if (decided(u.id) || !u.centroid) return;
    const best = {}, blocked = new Set();
    conf.forEach(j => {
      if (j === i) return;
      const k = personKey(state.labels[units[j].id]);
      if (sharesPhoto(i, j)) { blocked.add(k); return; }
      if (where[i] !== where[j] && state.separated[u.id] && DATA.entries.some(e => e.includes(i) && e.includes(j))) return;
      const s = dot(u.centroid, units[j].centroid);
      if (!(k in best) || s > best[k]) best[k] = s;
    });
    blocked.forEach(k => delete best[k]);
    const ranked = Object.entries(best).sort((a,b) => b[1]-a[1]);
    if (!ranked.length) return;
    const [k, s] = ranked[0];
    const second = ranked.length > 1 ? ranked[1][1] : -1;
    if (s >= DATA.suggest_threshold && s - second >= DATA.suggest_margin) {
      const src = Object.keys(state.labels).map(id => state.labels[id]).find(x => x.status === "confirmed" && personKey(x) === k);
      out[u.id] = {roster_id: src.roster_id || "", name: labelName(src)};
    }
  });
  return out;
}
function referenceSuggestion(entry){
  const ids = new Set(entry.units.map(i => units[i].id));
  const hits = (DATA.references || []).filter(r => (r.units || []).some(id => ids.has(id)));
  if (!hits.length) return null;
  const k = personKey(hits[0]);
  if (!hits.every(h => personKey(h) === k)) return null;
  const sources = [];
  hits.forEach(h => { if (h.source && !sources.includes(h.source)) sources.push(h.source); });
  return {roster_id: hits[0].roster_id || "", name: hits[0].name, source: sources.join(" and ")};
}
function entrySuggestion(entry, sug){
  const hits = entry.units.map(i => sug[units[i].id]).filter(Boolean);
  let fromConfirmed = null;
  if (hits.length) {
    const k = personKey(hits[0]);
    if (hits.every(h => personKey(h) === k)) fromConfirmed = hits[0];
  }
  const fromRef = referenceSuggestion(entry);
  if (fromConfirmed && fromRef && personKey(fromConfirmed) !== personKey(fromRef)) return fromConfirmed;
  if (fromRef) return fromRef;
  return fromConfirmed;
}
function tokens(s){ return String(s).toLowerCase().split(/[^a-z0-9#]+/).filter(Boolean); }
function searchRoster(q){
  const qt = tokens(q);
  if (!qt.length) return DATA.roster.slice(0, 30);
  return DATA.roster.filter(p => {
    const words = tokens(p.name + " " + p.aliases.join(" ") + " #" + p.id + " " + p.id);
    return qt.every(t => words.some(w => w.startsWith(t) || w.includes(t)));
  }).slice(0, 30);
}
function rosterLabel(p){ const y = p.birth_year || (p.birth_date || "").slice(0,4); return p.name + (y ? " (born " + y + ")" : "") + " #" + p.id + (p.aliases.length ? ", also " + p.aliases.join(", ") : ""); }

function entryDone(e){ return e.units.every(i => decided(units[i].id)); }
function setEntry(entry, lab){
  entry.units.forEach(i => { const id = units[i].id; if (lab) state.labels[id] = Object.assign({unit: id}, lab); else delete state.labels[id]; });
  save(); refresh();
}
function confirmEntry(entry, choice, via){
  setEntry(entry, {status: "confirmed", roster_id: choice.roster_id || "", name: choice.roster_id ? "" : (choice.name || "").trim(), confirmed_by: state.reviewer || "", via: via});
}

function groupHtml(entry, i){
  const u = units[i];
  const pics = u.crops.slice(0, entry.units.length > 1 ? 2 : 4);
  let h = '<div class="group" data-unit="' + esc(u.id) + '"><div class="meta">' + u.count + (u.count === 1 ? ' face' : ' faces') + (u.years.length ? ' · ' + esc(u.years.join(", ")) : '') + (u.mixed && !u.split ? ' · <span class="tag">may mix people</span>' : '') + '</div>';
  h += '<div>' + pics.map(c => '<img src="' + c + '" alt="face">').join("") + (pics.length ? '' : '<span class="meta">No picture saved for this group</span>') + '</div>';
  if (entry.units.length > 1) h += '<button class="separate" data-unit="' + esc(u.id) + '">Not this person</button>';
  if (entry.separated) h += '<button class="rejoin" data-unit="' + esc(u.id) + '">Put back with its group</button>';
  return h + '</div>';
}
function entryHtml(entry, n, sug){
  const total = entry.units.reduce((s,i) => s + units[i].count, 0);
  const ids = entry.units.map(i => units[i].id);
  const done = entryDone(entry);
  let h = '<div><strong>' + (n + 1) + '.</strong> ' + total + (total === 1 ? ' face' : ' faces');
  if (entry.units.length > 1) h += ' <span class="meta">in ' + entry.units.length + ' groups that look like the same person</span>';
  if (entry.separated) h += ' <span class="meta">moved out of a linked group</span>';
  h += '</div><div class="groups">' + entry.units.map(i => groupHtml(entry, i)).join("") + '</div>';
  const l = state.labels[ids[0]];
  if (done && l && l.status === "confirmed") {
    const names = ids.map(id => labelName(state.labels[id]));
    h += '<div class="decide">Named: <strong>' + esc(names.every(x => x === names[0]) ? names[0] : names.join(", ")) + '</strong> <button class="change">Change</button></div>';
  } else if (done) {
    h += '<div class="decide"><span class="meta">Skipped</span> <button class="change">Change</button></div>';
  } else {
    const s = entrySuggestion(entry, sug);
    if (s && s.source) h += '<div class="suggest">Looks like <strong>' + esc(s.name) + '</strong>, from ' + esc(s.source) + '. <button class="accept primary" data-roster="' + esc(s.roster_id) + '" data-name="' + esc(s.name) + '">Yes, ' + esc(s.name) + '</button></div>';
    else if (s) h += '<div class="suggest">Is this <strong>' + esc(s.name) + '</strong>? <button class="accept primary" data-roster="' + esc(s.roster_id) + '" data-name="' + esc(s.name) + '">Yes, ' + esc(s.name) + '</button></div>';
    h += '<div class="decide"><div class="pick"><input type="text" class="q" placeholder="Type a name" autocomplete="off"><div class="list" hidden></div></div><button class="skip">Skip</button></div>';
  }
  return h;
}
function renderAll(){
  const main = document.getElementById("main");
  main.innerHTML = "";
  Object.keys(nodes).forEach(k => delete nodes[k]);
  shownEntries().forEach(e => { const d = document.createElement("div"); d.className = "entry"; d.dataset.key = e.key; nodes[e.key] = d; main.appendChild(d); });
  order = [];
  refresh(true);
}
function refresh(all){
  const sug = suggestions();
  const showDone = document.getElementById("showDone").checked;
  const entries = shownEntries();
  const keys = entries.map(e => e.key).join("|");
  if (!all && keys !== Object.keys(nodes).sort().join("|") && keys.split("|").length !== Object.keys(nodes).length) { renderAll(); return; }
  if (entries.some(e => !nodes[e.key])) { renderAll(); return; }
  // Entries with a suggestion come next, then the rest in size order.
  const open = entries.filter(e => !entryDone(e));
  const withSug = open.filter(e => entrySuggestion(e, sug));
  const rest = open.filter(e => !entrySuggestion(e, sug));
  const finished = entries.filter(entryDone);
  const seq = withSug.concat(rest, showDone ? finished : []);
  const main = document.getElementById("main");
  entries.forEach(e => { nodes[e.key].hidden = !seq.includes(e); });
  seq.forEach((e, n) => {
    const d = nodes[e.key];
    const sig = JSON.stringify([n, e.units, e.units.map(i => state.labels[units[i].id] || null), entrySuggestion(e, sug), e.separated || false]);
    if (d.dataset.sig !== sig) { d.innerHTML = entryHtml(e, n, sug); d.dataset.sig = sig; wire(d, e); }
    d.className = "entry" + (entryDone(e) ? " done" : "");
    main.appendChild(d);
  });
  document.getElementById("progress").textContent = finished.length + " of " + entries.length + " done";
}
function wire(d, entry){
  const inp = d.querySelector(".q");
  if (inp) {
    const list = inp.parentNode.querySelector(".list");
    let items = [], active = 0;
    const draw = () => {
      const sug = entrySuggestion(entry, suggestions());
      items = [];
      let h = "";
      if (sug && (!inp.value.trim() || tokens(inp.value).every(t => tokens(sug.name).some(w => w.includes(t))))) {
        items.push({kind: "sug", roster_id: sug.roster_id, name: sug.name});
        h += '<div class="sug" data-k="' + (items.length - 1) + '">Suggested: ' + esc(sug.name) + '</div>';
      }
      searchRoster(inp.value).forEach(p => { items.push({kind: "roster", roster_id: p.id}); h += '<div data-k="' + (items.length - 1) + '">' + esc(rosterLabel(p)) + '</div>'; });
      const typed = inp.value.trim();
      if (typed) { items.push({kind: "new", name: typed}); h += '<div data-k="' + (items.length - 1) + '">Add "' + esc(typed) + '" as a new person</div>'; }
      if (active >= items.length) active = 0;
      list.innerHTML = h; list.hidden = items.length === 0;
      list.querySelectorAll("div").forEach(x => {
        if (+x.dataset.k === active) x.classList.add("active");
        x.onmousedown = ev => { ev.preventDefault(); choose(+x.dataset.k); };
      });
    };
    const choose = k => { const it = items[k]; if (!it) return; list.hidden = true;
      if (it.kind === "new") confirmEntry(entry, {name: it.name}, "typed");
      else confirmEntry(entry, {roster_id: it.roster_id, name: it.name}, it.kind === "sug" ? "accepted-suggestion" : "picked"); };
    inp.onfocus = () => { active = 0; draw(); };
    inp.oninput = () => { active = 0; draw(); };
    inp.onblur = () => setTimeout(() => { list.hidden = true; }, 150);
    inp.onkeydown = ev => {
      if (ev.key === "ArrowDown") { ev.preventDefault(); active = Math.min(active + 1, items.length - 1); draw(); }
      else if (ev.key === "ArrowUp") { ev.preventDefault(); active = Math.max(active - 1, 0); draw(); }
      else if (ev.key === "Enter") { ev.preventDefault(); if (list.hidden) draw(); choose(active); }
      else if (ev.key === "Escape") { list.hidden = true; }
    };
  }
  d.querySelectorAll(".skip").forEach(b => b.onclick = () => setEntry(entry, {status: "skipped"}));
  d.querySelectorAll(".accept").forEach(b => b.onclick = () => confirmEntry(entry, {roster_id: b.dataset.roster, name: b.dataset.name}, "accepted-suggestion"));
  d.querySelectorAll(".change").forEach(b => b.onclick = () => setEntry(entry, null));
  d.querySelectorAll(".separate").forEach(b => b.onclick = () => { state.separated[b.dataset.unit] = true; save(); renderAll(); });
  d.querySelectorAll(".rejoin").forEach(b => b.onclick = () => { delete state.separated[b.dataset.unit]; save(); renderAll(); });
}
function exportLabels(){
  const labels = units.map(u => state.labels[u.id]).filter(Boolean).map(l => ({unit: l.unit, status: l.status, roster_id: l.roster_id || "", name: l.name || "", confirmed_by: l.status === "confirmed" ? (l.confirmed_by || state.reviewer || "") : "", via: l.via || ""}));
  return {format: DATA.format, source: DATA.source, source_sha256: DATA.source_sha256, confirmed_by: state.reviewer || "",
          units: units.map(u => ({id: u.id, cluster_id: u.cluster_id, faces: u.faces, sig: u.sig})), labels: labels};
}
const reviewerInput = document.getElementById("reviewer");
reviewerInput.value = state.reviewer || "";
reviewerInput.oninput = e => { state.reviewer = e.target.value; save(); document.getElementById("notice").textContent = ""; };
document.getElementById("showDone").onchange = () => refresh();
document.getElementById("download").onclick = () => {
  if (!state.reviewer.trim()) { document.getElementById("notice").textContent = "Please type your name at the top before downloading."; reviewerInput.focus(); return; }
  Object.keys(state.labels).forEach(k => { if (state.labels[k].status === "confirmed") state.labels[k].confirmed_by = state.reviewer.trim(); });
  save();
  const blob = new Blob([JSON.stringify(exportLabels(), null, 1)], {type: "application/json"});
  const a = document.createElement("a"); a.href = URL.createObjectURL(blob); a.download = "face-labels.json"; document.body.appendChild(a); a.click(); a.remove();
};
document.getElementById("load").onchange = e => {
  const f = e.target.files[0]; if (!f) return;
  f.text().then(t => { const d = JSON.parse(t); if (d.source_sha256 !== DATA.source_sha256) { alert("These names are for a different list of faces."); return; }
    const sig = {}; (d.units || []).forEach(u => sig[u.id] = u.sig);
    const next = {}; let dropped = 0;
    (d.labels || []).forEach(l => { const u = units.find(x => x.id === l.unit); if (u && sig[l.unit] === u.sig) next[l.unit] = l; else dropped++; });
    state.labels = next; if (d.confirmed_by) { state.reviewer = d.confirmed_by; reviewerInput.value = d.confirmed_by; }
    if (dropped) alert(dropped + " saved names were for groups that changed and were not loaded.");
    save(); renderAll(); });
};
renderAll();
</script></body></html>
"""

def main(argv=None):
    p = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    sub = p.add_subparsers(dest="cmd", required=True)
    r = sub.add_parser("review", help="write an offline review page into a new folder")
    e = sub.add_parser("export", help="write a named faces.csv into a new folder")
    for s in (r, e):
        s.add_argument("--faces", required=True, help="existing faces.csv")
        s.add_argument("--embeddings", help="embeddings JSON saved with the faces")
        s.add_argument("--roster", help="CSV: id,name,aliases,birth_date,birth_year,precision")
        s.add_argument("--photo-root", action="append", default=[], help="photo folder that must never be written; repeat")
        s.add_argument("--out", required=True, help="new folder to create")
    r.add_argument("--mixed", help="file of possibly mixed cluster ids, one per line")
    r.add_argument("--crops", help="folder of face crops")
    r.add_argument("--link-threshold", type=float, default=0.60)
    r.add_argument("--split-threshold", type=float, default=0.30)
    r.add_argument("--suggest-threshold", type=float, default=0.50)
    r.add_argument("--suggest-margin", type=float, default=0.08)
    r.add_argument("--reviewer", default="", help="reviewer name filled in on the page")
    r.add_argument("--suggestions", help="JSON or CSV of name suggestions from existing sources; never treated as confirmed")
    r.add_argument("--references", help="same as --suggestions")
    e.add_argument("--labels", required=True, help="labels JSON downloaded from the review page")
    args = p.parse_args(argv)
    try:
        return cmd_review(args) if args.cmd == "review" else cmd_export(args)
    except Fail as err:
        print("ERROR: %s" % err, file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())
