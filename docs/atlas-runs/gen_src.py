import os, sys
out = sys.argv[1]; nfiles = int(sys.argv[2]); big = int(sys.argv[3])
os.makedirs(out, exist_ok=True)
def w(name, n):
    with open(os.path.join(out, name), "wb") as f:
        left = n
        while left:
            c = min(left, 16 << 20); f.write(os.urandom(c)); left -= c
for i in range(1, nfiles + 1): w(f"2020-02-{i:02d}-file.jpg", 25_000_000)
w("2020-03-01-big.mov", big)
open(os.path.join(out, "2020-03-02-dup.jpg"), "wb").write(open(os.path.join(out, "2020-02-01-file.jpg"), "rb").read())
open(os.path.join(out, ".DS_Store"), "wb").write(b"x"); open(os.path.join(out, "empty.jpg"), "wb").close(); open(os.path.join(out, "clip.part"), "wb").write(b"p")
print("src ready", sum(os.path.getsize(os.path.join(out, n)) for n in os.listdir(out)), "bytes")
