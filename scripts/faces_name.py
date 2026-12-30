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
    parent = list(range(len(units)))

    def find(x):
        while parent[x] != x:
            parent[x] = parent[parent[x]]
            x = parent[x]
        return x

    pairs = []
    for i in range(len(units)):
        for j in range(i + 1, len(units)):
            a, b = units[i], units[j]
            if a["cluster_id"] == b["cluster_id"] or a["centroid"] is None or b["centroid"] is None:
                continue
            if set(a["photos"]) & set(b["photos"]):
                continue
            s = dot(a["centroid"], b["centroid"])
            if s >= link_threshold:
                pairs.append((s, i, j))
    pairs.sort(reverse=True)
    members_of = {i: [i] for i in range(len(units))}
    for s, i, j in pairs:
        ri, rj = find(i), find(j)
        if ri == rj:
            continue
        photos_i = set(p for m in members_of[ri] for p in units[m]["photos"])
        photos_j = set(p for m in members_of[rj] for p in units[m]["photos"])
        if photos_i & photos_j:
            continue
        parent[rj] = ri
        members_of[ri] += members_of.pop(rj)
    groups = defaultdict(list)
    for i in range(len(units)):
        groups[find(i)].append(i)
    entries = []
    for members in groups.values():
        entries.append(members)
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


def find_crops(crops_dir, rows, unit):
    if not crops_dir:
        return []
    found = []
    cid = unit["cluster_id"]
    for i in unit["members"]:
        r = rows[i]
        names = ["%s-%s.jpg" % (r["sha256"][:12], r["_index"]), "%s-%s.jpg" % (r["sha256"], r["_index"])]
        cands = []
        for n in names:
            cands += [os.path.join(crops_dir, r.get("year", ""), cid, n), os.path.join(crops_dir, cid, n), os.path.join(crops_dir, n)]
        for c in cands:
            if os.path.isfile(c):
                found.append(c)
                break
        if len(found) >= 6:
            break
    if not found and not unit["split"]:
        # Fall back to the cluster's own crop folder, never to the crops root.
        dirs = [os.path.join(crops_dir, cid)]
        for year in sorted(os.listdir(crops_dir)) if os.path.isdir(crops_dir) else []:
            dirs.append(os.path.join(crops_dir, year, cid))
        for d in dirs:
            if os.path.isdir(d):
                found = [os.path.join(d, f) for f in sorted(os.listdir(d)) if f.lower().endswith(".jpg") and not f.startswith("._")][:6]
                if found:
                    break
    return found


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
    guard_output(args.out, args.faces, rows, args.photo_root, [])
    data_units = []
    for n, u in enumerate(units):
        crops = []
        for c in find_crops(args.crops, rows, u):
            with open(c, "rb") as fh:
                crops.append("data:image/jpeg;base64," + base64.b64encode(fh.read()).decode("ascii"))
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
    }
    os.makedirs(args.out)
    page = HTML.replace("/*DATA*/null", json.dumps(data, ensure_ascii=True).replace("<", "\\u003c"))
    with open(os.path.join(args.out, "review.html"), "w", encoding="utf-8") as fh:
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
<title>Name face groups</title>
<style>
body{font:15px -apple-system,system-ui,sans-serif;margin:0;background:#f5f5f7;color:#1d1d1f}
header{position:sticky;top:0;background:#fff;border-bottom:1px solid #ddd;padding:10px 16px;display:flex;gap:12px;align-items:center;flex-wrap:wrap;z-index:2}
main{padding:12px 16px;max-width:1200px;margin:auto}
.entry{background:#fff;border:1px solid #ddd;border-radius:10px;margin:12px 0;padding:12px}
.entry.done{border-color:#34c759}
.units{display:flex;gap:12px;flex-wrap:wrap}
.unit{border:1px solid #e5e5ea;border-radius:8px;padding:8px;min-width:180px}
.unit.excluded{opacity:.45}
.crops img{height:84px;margin:2px;border-radius:4px;background:#eee}
.meta{color:#555;font-size:13px}
.pick{position:relative;display:inline-block}
.pick input[type=text]{width:260px;padding:5px}
.list{position:absolute;background:#fff;border:1px solid #bbb;max-height:240px;overflow:auto;z-index:3;width:340px}
.list div{padding:4px 6px;cursor:pointer}
.list div:hover,.list div.active{background:#e8f0fe}
button{padding:5px 10px;margin:2px;cursor:pointer}
.sug{background:#fff8e1;border:1px solid #f0d58c;border-radius:6px;padding:6px;margin-top:6px}
.tag{font-size:12px;background:#eee;border-radius:4px;padding:1px 5px}
.warn{color:#b25000}
</style></head><body>
<header>
 <strong>Name face groups</strong>
 <span id="progress" class="meta"></span>
 <label>Your name <input id="reviewer" type="text" size="14"></label>
 <label><input id="hideDone" type="checkbox"> hide finished</label>
 <button id="download">Download labels</button>
 <label>Load labels <input id="load" type="file" accept=".json"></label>
 <span class="meta">Progress is saved in this browser. Suggestions are never exported unless you accept them.</span>
</header>
<main id="main"></main>
<script>
const DATA = /*DATA*/null;
const KEY = "albumen-face-labels:" + DATA.source_sha256 + ":" + DATA.units.map(u => u.sig).join(",");
let state = {labels:{}, excluded:{}, reviewer:""};
try { const s = localStorage.getItem(KEY); if (s) state = Object.assign(state, JSON.parse(s)); } catch (e) {}
const units = DATA.units;
const rosterById = {}; DATA.roster.forEach(p => rosterById[p.id] = p);
function save(){ try { localStorage.setItem(KEY, JSON.stringify(state)); } catch (e) {} }
function esc(s){ return String(s == null ? "" : s).replace(/[&<>"']/g, c => ({"&":"&amp;","<":"&lt;",">":"&gt;",'"':"&quot;","'":"&#39;"}[c])); }
function labelName(l){ if (!l) return ""; if (l.roster_id && rosterById[l.roster_id]) return rosterById[l.roster_id].name; return l.name || ""; }
function personKey(l){ return l.roster_id ? "r:" + l.roster_id : "n:" + (l.name || "").trim().toLowerCase(); }
function dot(a,b){ let s=0; for (let i=0;i<a.length;i++) s+=a[i]*b[i]; return s; }
function confirmedUnits(){ return Object.keys(state.labels).filter(u => state.labels[u].status === "confirmed" && units.some(x => x.id === u)); }
const entryOf = {}; DATA.entries.forEach((e, n) => e.forEach(i => entryOf[i] = n));
function excludedFromLink(i, j){
  if (entryOf[i] !== entryOf[j]) return false;
  return !!(state.excluded[units[i].id] || state.excluded[units[j].id]);
}
function sharesPhoto(a,b){ const s = new Set(units[a].photos); return units[b].photos.some(p => s.has(p)); }
// Suggestions: compare an unnamed unit with confirmed units. Strict threshold plus a margin over the best other person.
function suggestions(){
  const out = {};
  const conf = confirmedUnits().map(u => units.findIndex(x => x.id === u)).filter(i => units[i].centroid);
  units.forEach((u, i) => {
    const l = state.labels[u.id];
    if ((l && l.status) || !u.centroid) return;
    const best = {};
    const blocked = new Set();
    conf.forEach(j => {
      const k = personKey(state.labels[units[j].id]);
      if (sharesPhoto(i, j)) { blocked.add(k); return; }
      if (excludedFromLink(i, j)) return;
      const s = dot(u.centroid, units[j].centroid);
      if (!(k in best) || s > best[k]) best[k] = s;
    });
    blocked.forEach(k => delete best[k]);
    const ranked = Object.entries(best).sort((a,b) => b[1]-a[1]);
    if (!ranked.length) return;
    const [k, s] = ranked[0];
    const second = ranked.length > 1 ? ranked[1][1] : -1;
    if (s >= DATA.suggest_threshold && s - second >= DATA.suggest_margin) {
      const src = confirmedUnits().map(id => state.labels[id]).find(x => personKey(x) === k);
      out[u.id] = {roster_id: src.roster_id || "", name: labelName(src), score: s};
    }
  });
  return out;
}
function searchRoster(q){
  q = q.trim().toLowerCase();
  if (!q) return DATA.roster.slice(0, 30);
  return DATA.roster.filter(p => (p.name + " " + p.aliases.join(" ") + " #" + p.id).toLowerCase().includes(q)).slice(0, 30);
}
function rosterLabel(p){ const y = p.birth_year || (p.birth_date || "").slice(0,4); return "#" + p.id + " " + p.name + (y ? " (b. " + y + ")" : "") + (p.aliases.length ? " aka " + p.aliases.join(", ") : ""); }
function setLabel(uid, lab){ if (lab) state.labels[uid] = lab; else delete state.labels[uid]; save(); render(); }
function render(){
  const main = document.getElementById("main");
  main.innerHTML = "";
  const sug = suggestions();
  const hide = document.getElementById("hideDone").checked;
  let done = 0;
  const shown = [];
  DATA.entries.forEach(entry => {
    const kept = entry.filter(i => !(entry.length > 1 && state.excluded[units[i].id]));
    if (kept.length) shown.push(kept);
    entry.forEach(i => { if (entry.length > 1 && state.excluded[units[i].id]) shown.push([i]); });
  });
  shown.forEach((entry, n) => {
    const ids = entry.map(i => units[i].id);
    const finished = ids.every(id => state.labels[id] && state.labels[id].status);
    if (finished) done++;
    if (hide && finished) return;
    const box = document.createElement("div");
    box.className = "entry" + (finished ? " done" : "");
    const total = entry.reduce((s,i) => s + units[i].count, 0);
    let html = '<div><strong>' + (n+1) + '.</strong> ' + total + ' faces' + (entry.length > 1 ? ' <span class="tag">linked ' + entry.length + ' groups</span>' : '') + '</div><div class="units">';
    entry.forEach(i => {
      const u = units[i];
      const l = state.labels[u.id];
      const ex = !!state.excluded[u.id];
      html += '<div class="unit' + (ex ? ' excluded' : '') + '" data-unit="' + esc(u.id) + '"><div><strong>' + esc(u.id) + '</strong> <span class="meta">' + u.count + ' faces, ' + esc(u.years.join(", ")) + '</span>' + (u.mixed ? ' <span class="tag warn">possibly mixed</span>' : '') + (u.split ? ' <span class="tag">subgroup</span>' : '') + '</div>';
      html += '<div class="crops">' + u.crops.map(c => '<img src="' + c + '" alt="">').join("") + '</div>';
      if (entry.length > 1 || ex) html += '<label class="meta"><input type="checkbox" class="exclude" data-unit="' + esc(u.id) + '"' + (ex ? ' checked' : '') + '> exclude from link</label>';
      if (l && l.status === "confirmed") html += '<div>Confirmed: <strong>' + esc(labelName(l)) + '</strong>' + (l.roster_id ? ' <span class="meta">#' + esc(l.roster_id) + '</span>' : '') + ' <button class="clear" data-unit="' + esc(u.id) + '">Change</button></div>';
      else if (l && l.status === "skipped") html += '<div class="meta">Skipped <button class="clear" data-unit="' + esc(u.id) + '">Undo</button></div>';
      else {
        html += '<div class="pick"><input type="text" class="q" data-unit="' + esc(u.id) + '" placeholder="Search roster or type a name"><div class="list" hidden></div></div>';
        html += ' <button class="use" data-unit="' + esc(u.id) + '">Use typed name</button> <button class="skip" data-unit="' + esc(u.id) + '">Skip</button>';
        if (sug[u.id]) html += '<div class="sug">Suggested: <strong>' + esc(sug[u.id].name) + '</strong> <span class="meta">' + sug[u.id].score.toFixed(3) + '</span> <button class="accept" data-unit="' + esc(u.id) + '">Accept</button></div>';
      }
      html += '</div>';
    });
    html += '</div>';
    box.innerHTML = html;
    main.appendChild(box);
  });
  document.getElementById("progress").textContent = done + " of " + shown.length + " entries finished";
  wire();
}
function targets(uid){
  // A choice applies to the chosen unit only. Linked units get a suggestion the reviewer accepts with one click.
  return [uid];
}
function confirmChoice(uid, choice, via){
  const by = state.reviewer || "";
  targets(uid).forEach(id => { state.labels[id] = {unit:id, status:"confirmed", roster_id: choice.roster_id || "", name: choice.roster_id ? "" : (choice.name || ""), confirmed_by: by, via: via}; });
  save(); render();
}
function wire(){
  document.querySelectorAll(".q").forEach(inp => {
    const list = inp.parentNode.querySelector(".list");
    const show = () => {
      const hits = searchRoster(inp.value);
      list.innerHTML = hits.map(p => '<div data-id="' + esc(p.id) + '">' + esc(rosterLabel(p)) + '</div>').join("");
      list.hidden = false;
      list.querySelectorAll("div").forEach(d => d.onclick = () => confirmChoice(inp.dataset.unit, {roster_id: d.dataset.id}, "picked"));
    };
    inp.onfocus = show; inp.oninput = show;
    inp.onblur = () => setTimeout(() => { list.hidden = true; }, 200);
  });
  document.querySelectorAll(".use").forEach(b => b.onclick = () => {
    const inp = b.parentNode.querySelector(".q"); const v = inp.value.trim();
    if (v) confirmChoice(b.dataset.unit, {name: v}, "typed");
  });
  document.querySelectorAll(".skip").forEach(b => b.onclick = () => { targets(b.dataset.unit).forEach(id => state.labels[id] = {unit:id, status:"skipped"}); save(); render(); });
  document.querySelectorAll(".accept").forEach(b => b.onclick = () => { const s = suggestions()[b.dataset.unit]; if (s) confirmChoice(b.dataset.unit, s, "accepted-suggestion"); });
  document.querySelectorAll(".clear").forEach(b => b.onclick = () => setLabel(b.dataset.unit, null));
  document.querySelectorAll(".exclude").forEach(c => c.onchange = () => { state.excluded[c.dataset.unit] = c.checked; save(); render(); });
}
function exportLabels(){
  const labels = units.map(u => state.labels[u.id]).filter(Boolean).map(l => ({unit:l.unit, status:l.status, roster_id:l.roster_id || "", name:l.name || "", confirmed_by:l.confirmed_by || "", via:l.via || ""}));
  return {format: DATA.format, source: DATA.source, source_sha256: DATA.source_sha256, confirmed_by: state.reviewer || "",
          units: units.map(u => ({id:u.id, cluster_id:u.cluster_id, faces:u.faces, sig:u.sig})), labels: labels};
}
document.getElementById("reviewer").value = state.reviewer || "";
document.getElementById("reviewer").oninput = e => { state.reviewer = e.target.value; save(); };
document.getElementById("hideDone").onchange = render;
document.getElementById("download").onclick = () => {
  const blob = new Blob([JSON.stringify(exportLabels(), null, 1)], {type:"application/json"});
  const a = document.createElement("a"); a.href = URL.createObjectURL(blob); a.download = "face-labels.json"; a.click();
};
document.getElementById("load").onchange = e => {
  const f = e.target.files[0]; if (!f) return;
  f.text().then(t => { const d = JSON.parse(t); if (d.source_sha256 !== DATA.source_sha256) { alert("These labels are for a different faces.csv"); return; }
    const sig = {}; (d.units || []).forEach(u => sig[u.id] = u.sig);
    const next = {}; let dropped = 0;
    (d.labels || []).forEach(l => { const u = units.find(x => x.id === l.unit); if (u && sig[l.unit] === u.sig) next[l.unit] = l; else dropped++; });
    state.labels = next; if (d.confirmed_by) state.reviewer = d.confirmed_by;
    document.getElementById("reviewer").value = state.reviewer || "";
    if (dropped) alert(dropped + " labels were for groups that changed and were not loaded");
    save(); render(); });
};
render();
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
    e.add_argument("--labels", required=True, help="labels JSON downloaded from the review page")
    args = p.parse_args(argv)
    try:
        return cmd_review(args) if args.cmd == "review" else cmd_export(args)
    except Fail as err:
        print("ERROR: %s" % err, file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())
