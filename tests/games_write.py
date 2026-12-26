#!/usr/bin/env python3
"""Writes, changes and reads back archives of games.
usage: games_write.py <r7z> <scratch folder> [filter]"""
import hashlib, os, random, shutil, subprocess, sys
R, T = os.path.abspath(sys.argv[1]), os.path.abspath(sys.argv[2]); only = sys.argv[3] if len(sys.argv) > 3 else ""
random.seed(3); ok = bad = 0
A = b"".join(b"line %d of a text\n" % (i * i % 977) for i in range(9000)); B = bytes(range(256)) * 9; C = random.randbytes(70000)
def run(*a, cwd=None):
    r = subprocess.run([R, *a, "-y"], cwd=cwd, capture_output=True, text=True, errors="replace"); return r.returncode, r.stdout + r.stderr
def tree(d):
    o = {}
    for p, _, f in os.walk(d):
        for n in f:
            if n in ("(listfile)", "(attributes)"): continue
            q = os.path.join(p, n); o[os.path.relpath(q, d).replace(os.sep, "/")] = open(q, "rb").read()
    return o
def put(d, fs):
    shutil.rmtree(d, ignore_errors=True)
    for k, v in fs.items(): p = os.path.join(d, k); os.makedirs(os.path.dirname(p), exist_ok=True); open(p, "wb").write(v)
def check(what, arc, want, pw=(), base=""):
    global ok, bad
    x = T + "/x"; shutil.rmtree(x, ignore_errors=True); c, o = run("x", arc, "-o" + x, *pw)
    got = tree(x); low = lambda d: {k.lower(): v for k, v in d.items()}
    want = {(base + k): v for k, v in want.items()}
    if c == 0 and low(got) == low(want): ok += 1; return True
    bad += 1; g, w = low(got), low(want)
    print("FAIL", what, c, [k for k in w if g.get(k) != w[k]][:4], [k for k in g if k not in w][:4], [l for l in o.splitlines() if "rror" in l or "ERR" in l][:3]); return False
def life(name, ext, fs, sw=(), new=None, base="", pw=()):
    """Create, replace, add, delete, rename; every state is read back."""
    if only not in name: return
    d, a = T + "/in", T + "/" + name.replace(" ", "_") + ext
    if os.path.exists(a): os.remove(a)
    put(d, fs); fs = dict(fs); ks = sorted(fs); c, o = run("a", a, *os.listdir(d), *sw, *pw, cwd=d)
    if c: print("FAIL create", name, o[-300:]); global bad; bad += 1; return
    if not check(name + " create", a, fs, pw, base): return
    k = ks[len(ks) // 2]; fs[k] = (new or (lambda k, v: v[: len(v) // 3] + b"changed" + v))(k, fs[k])
    # Replacing goes by the path inside the archive.
    put(d, {base + k: fs[k]}); run("a", a, *os.listdir(d), *pw, cwd=d); check(name + " replace", a, fs, pw, base)
    e = os.path.splitext(ks[0])[1]; n = (os.path.dirname(ks[0]) + "/" if "/" in ks[0] else "") + "NEW" + e; fs[n] = fs[ks[0]][::1]
    put(d, {base + n: fs[n]}); run("a", a, *os.listdir(d), *pw, cwd=d); check(name + " add", a, fs, pw, base)
    del fs[ks[-1]]; run("d", a, base + ks[-1], *pw); check(name + " delete", a, fs, pw, base)
    m = n.replace("NEW", "REN"); fs[m] = fs.pop(n); run("rn", a, base + n, base + m, *pw); check(name + " rename", a, fs, pw, base)
os.makedirs(T, exist_ok=True)
F = {"maps/a.txt": A, "maps/b.dat": B, "sound/x/c.wav": C, "d.bin": b"tiny", "e/empty.txt": b""}
U = {k.upper(): v for k, v in F.items()}
one = {k.split("/")[-1]: v for k, v in F.items()}
lump = {k.split(".")[0].upper(): v for k, v in one.items()}
life("pak", ".pak", F, ["-tPak"])
for v in ("PWAD", "WAD3"): life("wad " + v, ".wad", lump, ["-tWad", "-mver=" + v])
life("grp", ".grp", {k.upper(): v for k, v in one.items()})
life("img", ".img", {k: v + bytes(-len(v) % 2048) for k, v in one.items() if v}, new=lambda k, v: v + bytes(2048), sw=["-tGtaImg"])
for v in "123": life("pck " + v, ".pck", F, ["-mver=" + v])
for v in "12": life("vpk " + v, ".vpk", F, ["-mver=" + v])
for v in "12":
    for x in ("5", "0"): life(f"fallout {v} {x}", ".dat", U, ["-mver=" + v, "-mx=" + x])
for v in ("100", "103", "104", "105"):
    for x in ("5", "0"): life(f"bsa {v} {x}", ".bsa", F, ["-mver=" + v, "-mx=" + x])
for v in "12378":
    for x in ("5", "0"): life(f"ba2 {v} {x}", ".ba2", F, ["-mver=" + v, "-mx=" + x])
def dds(w, h, mips, fmt=98, size=16):
    import struct
    n = sum(max(1, (w >> m) + 3 >> 2) * max(1, (h >> m) + 3 >> 2) * size for m in range(mips))
    P = struct.pack; b = b"DDS " + P("<7I", 124, 0x0a1007, h, w, 0, 1, mips) + bytes(44) + P("<II", 32, 4) + b"DX10" + bytes(20) + P("<10I", 0x401008, 0, 0, 0, 0, fmt, 3, 0, 1, 0)
    return b + (A * 200)[:n]
D = {"textures/a.dds": dds(1024, 512, 11), "textures/b.dds": dds(64, 64, 1, 71, 8), "textures/c_n.dds": dds(2048, 2048, 12, 77)}
life("ba2 dx10", ".ba2", D, ["-mkind=dx10"], new=lambda k, v: dds(256, 256, 9))
os.makedirs(T + "/home/names", exist_ok=True); os.environ["R7Z_HOME"] = T + "/home"
open(T + "/home/names/re.txt", "w").write("".join(f"{k}\n{k.replace(os.path.basename(k), 'NEW' + os.path.splitext(k)[1])}\n{k.replace(os.path.basename(k), 'REN' + os.path.splitext(k)[1])}\n" for k in F))
open(T + "/home/names/rage.txt", "w").write(open(T + "/home/names/re.txt").read().replace("/", "\n") + "\n".join(k.split("/")[0] for k in F))
for v in ("2.0", "3.0"): life("rpa " + v, ".rpa", F, ["-mver=" + v])
for v in "13": life("rgss " + v, ".rgss3a", F, ["-mver=" + v])
for v in ("7", "9", "10", "13", "15", "16", "18"):
    for x in ("5", "0"): life(f"larian {v} {x}", ".pak", F, ["-tLarian", "-mver=" + v, "-mx=" + x])
life("witcher", ".bundle", F, ["-tWitcher"])
life("cyberpunk", ".archive", F)
life("re", ".pak", F, ["-tREEngine"])
for v in "12":
    for x in ("5", "0"): life(f"mpq {v} {x}", ".mpq", F, ["-mver=" + v, "-mx=" + x])
life("webdata", ".data", F, ["-tUnityWebData"])
for v in range(1, 12):
    for x in ("5", "0"): life(f"unreal {v} {x}", ".pak", F, ["-tUnrealPak", f"-mver={v}", "-mx=" + x])
for v in range(3, 12): life(f"unreal key {v}", ".pak", F, ["-tUnrealPak", f"-mver={v}"], pw=["-p" + "0123456789abcdef" * 4])
life("unreal mount", ".pak", F, ["-tUnrealPak", "-mmount=../../../Game/Content/"], base="Game/Content/")
P32 = __import__("struct").pack; RS = {"x64/a.ydr": b"RSC7" + P32("<III", 9, 0x20001, 0x90000004) + C, "x64/b.ytd": b"RSC7" + P32("<III", 2, 1, 0x20000000) + random.randbytes(17 << 20), "x64/in.rpf": A, "common/c.meta": A, "d.bin": b""}
life("rpf 7", ".rpf", RS, new=lambda k, v: v[:16] + b"z" * 99 + v[16:] if v[:4] == b"RSC7" else v + b"changed")
for v in "02346":
    for x in ("5", "0"): life(f"rpf {v} {x}", ".rpf", F, ["-mver=" + v, "-mx=" + x])
life("rpf img3", ".img", one, ["-tRpf", "-mver=img3"])
print(ok, "passed,", bad, "failed"); sys.exit(bad > 0)
