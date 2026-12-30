#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Proof for scripts/faces_name.py on synthetic faces and made-up names.

Prints one PASS or FAIL line per check and ends with FACES_NAME_TEST_OK
or FACES_NAME_TEST_FAILED.
"""
import csv
import hashlib
import json
import math
import os
import random
import shutil
import subprocess
import sys
import tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
TOOL = os.path.join(HERE, "faces_name.py")
results = []


def check(name, ok, detail=""):
    results.append(ok)
    print("%s %s%s" % ("PASS" if ok else "FAIL", name, (": " + detail) if detail else ""))


def sha(path):
    return hashlib.sha256(open(path, "rb").read()).hexdigest()


def tree_hashes(root):
    out = {}
    for dp, dn, fn in os.walk(root):
        for f in fn:
            p = os.path.join(dp, f)
            out[os.path.relpath(p, root)] = sha(p)
    return out


def person_vec(rng, base, noise):
    return [b + rng.gauss(0, noise) for b in base]


def basis(i, dim=16):
    v = [0.0] * dim
    v[i] = 1.0
    return v


def build(tmp):
    rng = random.Random(7)
    photos = os.path.join(tmp, "photos")
    src = os.path.join(tmp, "faces-pass")
    os.makedirs(photos)
    os.makedirs(os.path.join(src, "crops"))
    people = {"alex": basis(0), "blair": basis(1), "casey": basis(2), "drew": basis(3)}
    # Similar to alex but below the link threshold, so it should be suggested rather than linked.
    far = basis(0)
    far[5] = 1.6
    people["alex-far"] = far
    # (cluster, person, photo) plan. Two people share the made-up name "Alex Sample".
    plan = []
    for k in range(6):
        plan.append(("2030-c001", "alex", "p%02d" % k))
    for k in range(4):
        plan.append(("2031-c001", "alex", "q%02d" % k))
    for k in range(5):
        plan.append(("2030-c002", "blair", "p%02d" % (k + 6)))
    for k in range(3):
        plan.append(("2031-c002", "casey", "q%02d" % (k + 4)))
    # mixed cluster: two people
    for k in range(3):
        plan.append(("2030-c003", "drew", "r%02d" % k))
    for k in range(3):
        plan.append(("2030-c003", "blair", "r%02d" % (k + 3)))
    plan.append(("2030-c004", "casey", "s00"))
    for k in range(3):
        plan.append(("2032-c001", "alex-far", "t%02d" % k))
    rows, faces = [], []
    originals = {}
    for n, (cid, who, photo) in enumerate(plan):
        path = os.path.join(photos, photo + ".jpg")
        if path not in originals:
            with open(path, "wb") as fh:
                fh.write(b"synthetic original " + photo.encode())
            originals[path] = sha(path)
        digest = originals[path]
        bbox = [10 * n, 5, 40, 40]
        rows.append([digest, path, cid[:4], *bbox, cid, "0.99", ""])
        faces.append({"sha256": digest, "cluster_id": cid, "index": n, "bbox": bbox,
                      "embedding": person_vec(rng, people[who], 0.05)})
        crop_dir = os.path.join(src, "crops", cid[:4], cid)
        os.makedirs(crop_dir, exist_ok=True)
        crop_path = os.path.join(crop_dir, "%s-%d.jpg" % (digest[:12], n))
        try:
            from PIL import Image, ImageDraw
            shade = {"alex": (220, 180, 140), "blair": (150, 190, 220), "casey": (190, 220, 160), "drew": (220, 170, 200)}.get(who, (200, 200, 150))
            im = Image.new("RGB", (240, 300), shade)
            d = ImageDraw.Draw(im)
            d.ellipse((60, 50, 180, 190), fill=(250, 225, 200), outline=(80, 60, 50), width=4)
            d.ellipse((90, 100, 105, 115), fill=(40, 40, 40))
            d.ellipse((135, 100, 150, 115), fill=(40, 40, 40))
            im.save(crop_path, "JPEG")
        except ImportError:
            with open(crop_path, "wb") as fh:
                fh.write(b"\xff\xd8synthetic crop")
    faces_csv = os.path.join(src, "faces.csv")
    with open(faces_csv, "w", newline="") as fh:
        w = csv.writer(fh, lineterminator="\n")
        w.writerow(["sha256", "path", "year", "bbox_x", "bbox_y", "bbox_w", "bbox_h", "cluster_id", "confidence", "name"])
        w.writerows(rows)
    emb = os.path.join(tmp, "embeddings.json")
    json.dump({"faces": faces}, open(emb, "w"))
    roster = os.path.join(tmp, "roster.csv")
    with open(roster, "w", newline="") as fh:
        w = csv.writer(fh, lineterminator="\n")
        w.writerow(["id", "name", "aliases", "birth_date", "birth_year", "precision"])
        w.writerow(["11", "Alex Sample", "Al", "1990-04-02", "1990", "exact"])
        w.writerow(["12", "Alex Sample", "", "", "1985", "year"])
        w.writerow(["13", "Blair Sample", "", "", "1970", "approx year"])
        w.writerow(["14", "Casey Sample", "", "2001-01-09", "2001", "exact"])
        w.writerow(["15", "Drew Sample", "", "", "", "missing"])
    mixed = os.path.join(tmp, "mixed.txt")
    open(mixed, "w").write("cluster_id\n2030-c003\n")
    who_of = [p[1] for p in plan]
    return photos, src, faces_csv, emb, roster, mixed, rows, who_of


def run(*args):
    return subprocess.run([sys.executable, TOOL, *args], capture_output=True, text=True)


def main():
    tmp = tempfile.mkdtemp(prefix="faces-name-test-")
    photos, src, faces_csv, emb, roster, mixed, rows, who_of = build(tmp)
    csv_before = sha(faces_csv)
    photos_before = tree_hashes(photos)
    src_before = tree_hashes(src)

    review = os.path.join(tmp, "review")
    r = run("review", "--faces", faces_csv, "--embeddings", emb, "--roster", roster, "--mixed", mixed,
            "--crops", os.path.join(src, "crops"), "--photo-root", photos, "--out", review)
    print(r.stdout.strip())
    check("review page written", r.returncode == 0 and os.path.isfile(os.path.join(review, "Name faces.html")), r.stderr.strip())
    page = open(os.path.join(review, "Name faces.html")).read()
    check("page is offline", "http://" not in page and "https://" not in page and "<script src" not in page)
    data = json.load(open(os.path.join(review, "review-data.json")))
    units = {u["id"]: u for u in data["units"]}
    check("mixed cluster split into subgroups", "2030-c003#1" in units and "2030-c003#2" in units,
          "units=" + ",".join(sorted(units)))
    linked = [e for e in data["entries"] if len(e) > 1]
    linked_ids = sorted(sorted(data["units"][i]["id"] for i in e) for e in linked)
    check("same person linked across years", ["2030-c001", "2031-c001"] in linked_ids, str(linked_ids))
    crops = page.count("data:image/jpeg;base64")
    check("crops embedded", crops > 0, "count=%d" % crops)

    # Labels as the page downloads them: confirm 2030-c001 as roster #12 (one of two "Alex Sample"),
    # accept nothing else, leave a suggestion unconfirmed, skip one group, name one subgroup by roster.
    labels = {
        "format": "albumen-face-labels/1",
        "source": "faces.csv",
        "source_sha256": csv_before,
        "units": [{"id": u["id"], "cluster_id": u["cluster_id"], "faces": u["faces"], "sig": u["sig"]} for u in data["units"]],
        "labels": [
            {"unit": "2030-c001", "status": "confirmed", "roster_id": "12", "name": "", "confirmed_by": "Reviewer A"},
            {"unit": "2031-c001", "status": "suggested", "roster_id": "12", "name": "", "confirmed_by": ""},
            {"unit": "2030-c002", "status": "skipped"},
            {"unit": "2030-c003#1", "status": "confirmed", "roster_id": "15", "name": "", "confirmed_by": "Reviewer A"},
            {"unit": "2031-c002", "status": "confirmed", "roster_id": "", "name": "Guest Person", "confirmed_by": "Reviewer A"},
        ],
    }
    lab_path = os.path.join(tmp, "labels.json")
    json.dump(labels, open(lab_path, "w"))
    out = os.path.join(tmp, "faces-named")
    r = run("export", "--faces", faces_csv, "--embeddings", emb, "--roster", roster, "--labels", lab_path,
            "--photo-root", photos, "--out", out)
    print(r.stdout.strip())
    check("export written", r.returncode == 0, r.stderr.strip())
    got = list(csv.DictReader(open(os.path.join(out, "faces.csv"), newline="")))
    header = list(got[0].keys())
    check("existing columns kept in order", header[:10] == ["sha256", "path", "year", "bbox_x", "bbox_y", "bbox_w", "bbox_h", "cluster_id", "confidence", "name"])
    check("columns added", header[10:] == ["roster_id", "birth_date", "birth_year", "age_precision", "confirmed_by"], str(header[10:]))
    check("cluster ids unchanged", [g["cluster_id"] for g in got] == [x[7] for x in rows])

    row_unit = {}
    for u in data["units"]:
        for n in u["faces"]:
            row_unit[n] = u["id"]
    expect = {"2030-c001": ("Alex Sample", "12"), "2030-c003#1": ("Drew Sample", "15"), "2031-c002": ("Guest Person", "")}
    mism = []
    for n, g in enumerate(got):
        uid = row_unit[n]
        want = expect.get(uid)
        if want:
            if g["name"] != want[0] or g["roster_id"] != want[1] or not g["confirmed_by"]:
                mism.append((n, uid, g["name"], g["roster_id"]))
        elif g["name"] or any(g[c] for c in ["roster_id", "birth_date", "birth_year", "age_precision", "confirmed_by"]):
            mism.append((n, uid, g["name"], "should be blank"))
    named = sum(1 for g in got if g["name"])
    check("named rows match confirmed labels", not mism, "named=%d mismatches=%s" % (named, mism))
    sug = [g for n, g in enumerate(got) if row_unit[n] == "2031-c001"]
    check("unconfirmed suggestion stays blank", sug and all(not g["name"] for g in sug), "rows=%d" % len(sug))
    unnamed = [g for n, g in enumerate(got) if row_unit[n] in ("2030-c002", "2030-c003#2", "2030-c004")]
    check("unnamed, skipped and unreviewed groups stay blank", unnamed and all(not g["name"] for g in unnamed), "rows=%d" % len(unnamed))
    dup = [g for g in got if g["cluster_id"] == "2030-c001"]
    check("duplicate names resolve by roster id", all(g["roster_id"] == "12" and g["birth_year"] == "1985" and g["age_precision"] == "approx" for g in dup))
    drew = [g for n, g in enumerate(got) if row_unit[n] == "2030-c003#1"]
    other = [g for n, g in enumerate(got) if row_unit[n] == "2030-c003#2"]
    check("split subgroup named without renaming the other subgroup",
          all(g["name"] == "Drew Sample" and g["age_precision"] == "" for g in drew) and all(not g["name"] for g in other),
          "subgroup sizes %d/%d" % (len(drew), len(other)))
    check("input faces.csv unchanged by hash", sha(faces_csv) == csv_before, csv_before)
    check("originals unchanged by hash", tree_hashes(photos) == photos_before, "files=%d" % len(photos_before))
    check("input folder unchanged by hash", tree_hashes(src) == src_before)

    r = run("export", "--faces", faces_csv, "--roster", roster, "--labels", lab_path, "--out", out)
    check("refuses to overwrite", r.returncode == 2 and "overwrite" in r.stderr, r.stderr.strip())
    r = run("export", "--faces", faces_csv, "--roster", roster, "--labels", lab_path, "--out", os.path.join(src, "named"))
    check("refuses to write into the input folder", r.returncode == 2 and "input folder" in r.stderr, r.stderr.strip())
    r = run("export", "--faces", faces_csv, "--roster", roster, "--labels", lab_path, "--out", os.path.join(photos, "named"))
    check("refuses to write into a photo folder", r.returncode == 2 and "photo source" in r.stderr, r.stderr.strip())
    bad = dict(labels)
    bad["source_sha256"] = "0" * 64
    bad_path = os.path.join(tmp, "labels-other.json")
    json.dump(bad, open(bad_path, "w"))
    r = run("export", "--faces", faces_csv, "--roster", roster, "--labels", bad_path, "--out", os.path.join(tmp, "x"))
    check("refuses labels from a different faces.csv", r.returncode == 2, r.stderr.strip())
    nohash = dict(labels)
    nohash.pop("source_sha256")
    nohash_path = os.path.join(tmp, "labels-nohash.json")
    json.dump(nohash, open(nohash_path, "w"))
    r = run("export", "--faces", faces_csv, "--roster", roster, "--labels", nohash_path, "--out", os.path.join(tmp, "y"))
    check("refuses labels without the source hash", r.returncode == 2, r.stderr.strip())
    changed = json.loads(json.dumps(labels))
    changed["units"][0]["sig"] = "0000"
    changed_path = os.path.join(tmp, "labels-changed.json")
    json.dump(changed, open(changed_path, "w"))
    r = run("export", "--faces", faces_csv, "--roster", roster, "--labels", changed_path, "--out", os.path.join(tmp, "z"))
    check("refuses labels whose group contents changed", r.returncode == 2, r.stderr.strip())
    rel_src = os.path.join(tmp, "rel")
    os.makedirs(os.path.join(rel_src, "pics"))
    rel_rows = list(csv.reader(open(faces_csv)))
    for row in rel_rows[1:]:
        row[1] = os.path.join("..", "photos", os.path.basename(row[1]))
    with open(os.path.join(rel_src, "faces.csv"), "w", newline="") as fh:
        csv.writer(fh, lineterminator="\n").writerows(rel_rows)
    r = run("review", "--faces", os.path.join(rel_src, "faces.csv"), "--roster", roster,
            "--out", os.path.join(photos, "named-rel"))
    check("refuses to write into a photo folder named by relative paths", r.returncode == 2 and "photo source" in r.stderr, r.stderr.strip())

    node = shutil.which("node")
    chrome = os.environ.get("CHROME") or shutil.which("google-chrome") or shutil.which("chromium")
    if node and chrome and os.path.exists(chrome):
        work = os.path.join(tmp, "browser")
        h = subprocess.run([node, os.path.join(HERE, "faces_name_page_test.js"), os.path.join(review, "Name faces.html"), work, chrome],
                           capture_output=True, text=True, timeout=180)
        print(h.stdout.strip())
        check("review page works in headless Chrome", h.returncode == 0, h.stderr.strip()[-400:])
        labels = os.path.join(work, "face-labels.json")
        if os.path.isfile(labels):
            out2 = os.path.join(tmp, "faces-named-browser")
            r = run("export", "--faces", faces_csv, "--roster", roster, "--labels", labels, "--photo-root", photos, "--out", out2)
            print(r.stdout.strip())
            got2 = list(csv.DictReader(open(os.path.join(out2, "faces.csv"), newline=""))) if r.returncode == 0 else []
            named2 = [g for g in got2 if g["name"]]
            check("export from the downloaded labels names confirmed rows only",
                  r.returncode == 0 and named2 and all(g["confirmed_by"] == "Reviewer A" for g in named2)
                  and all(g["name"] == "Alex Sample" for g in named2 if g["roster_id"]),
                  "named=%d" % len(named2))
            shot = os.environ.get("FACES_NAME_SCREENSHOTS")
            if shot:
                os.makedirs(shot, exist_ok=True)
                for f in sorted(os.listdir(work)):
                    if f.endswith(".png"):
                        shutil.copy(os.path.join(work, f), os.path.join(shot, f))
    else:
        print("SKIP headless Chrome or node not available; page not driven in a browser")
    noby = json.load(open(lab_path))
    for lab in noby["labels"]:
        lab["confirmed_by"] = ""
    noby["confirmed_by"] = ""
    noby_path = os.path.join(tmp, "labels-noby.json")
    json.dump(noby, open(noby_path, "w"))
    r = run("export", "--faces", faces_csv, "--roster", roster, "--labels", noby_path, "--out", os.path.join(tmp, "noby"))
    check("refuses a confirmed label with no confirmed_by", r.returncode == 2 and "confirmed_by" in r.stderr, r.stderr.strip())

    # Existing-name suggestions are shown, and never exported as confirmed.
    sug_path = os.path.join(tmp, "suggestions.json")
    unit_ids = [u["id"] for u in json.load(open(os.path.join(review, "review-data.json")))["units"]]
    json.dump({"suggestions": [
        {"units": [unit_ids[-1]], "name": "Jordan Example", "source": "your Contacts"},
    ]}, open(sug_path, "w"))
    sug_review = os.path.join(tmp, "review-suggestions")
    r = run("review", "--faces", faces_csv, "--embeddings", emb, "--roster", roster, "--mixed", mixed,
            "--crops", os.path.join(src, "crops"), "--photo-root", photos, "--suggestions", sug_path,
            "--out", sug_review)
    sug_data = json.load(open(os.path.join(sug_review, "review-data.json"))) if r.returncode == 0 else {}
    refs = sug_data.get("references") or []
    page2 = open(os.path.join(sug_review, "Name faces.html")).read() if r.returncode == 0 else ""
    check("suggestions input is stored on the review page",
          r.returncode == 0 and len(refs) == 1 and refs[0]["name"] == "Jordan Example" and refs[0]["source"] == "your Contacts",
          r.stderr.strip())
    check("suggestion wording is on the page", "Looks like" in page2 and "from " in page2)
    bad = os.path.join(tmp, "suggestions-bad.json")
    json.dump({"suggestions": [{"units": ["no-such-group"], "name": "Nobody", "source": "your Contacts"}]}, open(bad, "w"))
    r = run("review", "--faces", faces_csv, "--roster", roster, "--suggestions", bad, "--out", os.path.join(tmp, "review-bad"))
    check("unknown suggestion group is refused", r.returncode == 2 and "unknown group" in r.stderr, r.stderr.strip())
    ref_review = os.path.join(tmp, "review-references")
    r = run("review", "--faces", faces_csv, "--roster", roster, "--references", sug_path, "--out", ref_review)
    check("--references is the same input", r.returncode == 0 and (json.load(open(os.path.join(ref_review, "review-data.json"))).get("references") or [{}])[0].get("name") == "Jordan Example", r.stderr.strip())

    ok = all(results)
    print("FACES_NAME_TEST_OK" if ok else "FACES_NAME_TEST_FAILED")
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
