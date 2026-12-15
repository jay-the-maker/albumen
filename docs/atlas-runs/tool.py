import hashlib, os, sys
def h(p):
    d = hashlib.sha256()
    with open(p, "rb") as f:
        for b in iter(lambda: f.read(1 << 24), b""): d.update(b)
    return d.hexdigest()
cmd = sys.argv[1]
if cmd == "snap":
    root, out = sys.argv[2], sys.argv[3]
    with open(out, "w") as o:
        for dp, _, ns in os.walk(root):
            for n in sorted(ns):
                p = os.path.join(dp, n); st = os.stat(p)
                o.write(f"{os.path.relpath(p, root)}\t{st.st_size}\t{st.st_mtime_ns}\t{h(p)}\n")
elif cmd == "verify":
    root = sys.argv[2]; ok = bad = 0
    for line in open(os.path.join(root, "SHA256SUMS"), encoding="utf-8"):
        line = line.rstrip("\n")
        if not line: continue
        digest, rel = line.split("  ", 1)
        p = os.path.join(root, rel)
        if os.path.exists(p) and h(p) == digest: ok += 1
        else: bad += 1; print("BAD", rel)
    print(f"sha256 verify over SMB: OK {ok} not-OK {bad}")
    sys.exit(1 if bad else 0)
elif cmd == "partials":
    root = sys.argv[2]; n = 0
    for dp, _, ns in os.walk(root):
        for x in ns:
            if "albumen-partial" in x or x.endswith(".albumen-verify"):
                n += 1; print("partial:", os.path.join(dp, x), os.path.getsize(os.path.join(dp, x)))
    print("partials:", n)
