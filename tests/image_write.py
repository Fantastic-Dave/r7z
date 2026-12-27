#!/usr/bin/env python3
"""Writes disk images and file systems and lets other programs check them.
usage: image_write.py <r7z> <scratch folder> [name ...]"""
import os, random, shutil, struct, subprocess, sys, zlib
R, T = os.path.abspath(sys.argv[1]), os.path.abspath(sys.argv[2]); only = sys.argv[3:]; random.seed(9); ok = bad = 0; rb = random.randbytes; U = struct.unpack_from
shutil.rmtree(T, ignore_errors=True); os.makedirs(T)
def sh(*a, cwd=None): r = subprocess.run(a, cwd=cwd, capture_output=True); return r.returncode, (r.stdout + r.stderr).decode(errors="replace")
def same(what, good, note=""):
    global ok, bad
    if good: ok += 1
    else: bad += 1; print("FAIL", what, str(note)[:400])
def prose(n): w = [b"alpha", b"beta", b"gamma", b"delta", b"omega", b"0123"]; return b" ".join(random.choices(w, k=n // 5 + 1))[:n]
def disk(mb):
    b = bytearray(mb << 20)
    for i in range(0, mb): k = i % 4; b[i << 20:(i << 20) + 700000] = rb(700000) if k == 0 else prose(700000) if k == 1 else bytes(700000) if k == 2 else b"\x11\x22\x33\x44" * 175000
    return bytes(b)
D = {"small": prose(40 << 10), "odd": rb(3 << 20) + bytes(5 << 20) + prose(512 * 777), "disk": disk(37), "holes": bytes(200 << 20) + prose(1 << 20) + bytes(100 << 20), "zero": bytes(9 << 20)}
Q = {"VHD": ("vhd", "vpc", [[], ["-mkind=fixed"]]), "VHDX": ("vhdx", "vhdx", [[]]), "VDI": ("vdi", "vdi", [[]]), "VMDK": ("vmdk", "vmdk", [[]]), "QCOW": ("qcow2", "qcow2", [[], ["-mx0"], ["-mx9"]]), "Qed": ("qed", "qed", [[]]), "Parallels": ("hdd", "parallels", [[]])}
def simg(b):
    m, _, _, h, c, bs, n, k, _ = U("<IHHHHIIII", b); p = h; o = bytearray()
    for _ in range(k):
        t, _, z, s = U("<HHII", b, p); d = b[p + c:p + s]; p += s; o += d if t == 0xcac1 else d * (z * bs // 4) if t == 0xcac2 else bytes(z * bs); assert t != 0xcac1 or len(d) == z * bs
    assert m == 0xed26ff3a and len(o) == n * bs and p == len(b); return bytes(o)
def make(t, ext, name, data, m):
    d = T + "/in"; shutil.rmtree(d, ignore_errors=True); os.makedirs(d); open(d + "/disk.img", "wb").write(data); a = f"{T}/disk.{ext}"; os.path.exists(a) and os.remove(a)
    c, o = sh(R, "a", "-t" + t, a, "disk.img", *m, "-y", cwd=d); same(f"{t} {name} {m} made", c == 0, o[-300:]); x = T + "/x"; shutil.rmtree(x, ignore_errors=True); c, o = sh(R, "x", "-t" + t, a, "-o" + x, "-y")
    g = [open(os.path.join(x, n), "rb").read() for n in os.listdir(x)] if os.path.isdir(x) else []; same(f"{t} {name} {m} read by r7z ({len(data)} to {os.path.getsize(a)})", g == [data], (c, o[-200:], [len(y) for y in g])); return a
for t, (ext, q, modes) in Q.items():
    if only and t not in only: continue
    for m in modes:
        for name, data in D.items():
            a = make(t, ext, name, data, m)
            if t in ("QCOW", "VDI", "VHDX", "Qed", "Parallels", "VMDK"): c, o = sh("qemu-img", "check", "-f", q, a); same(f"{t} {name} {m} checked by qemu", c == 0, o)
            c, o = sh("qemu-img", "convert", "-f", q, "-O", "raw", a, T + "/raw"); r = open(T + "/raw", "rb").read() if c == 0 else b""
            same(f"{t} {name} {m} read by qemu", r[:len(data)] == data and not any(r[len(data):]) and len(r) - len(data) < 1 << 20, (c, o, len(r), len(data)))
for name, data in D.items():
    if not only or "Sparse" in only: a = make("Sparse", "simg", name, data[:len(data) & ~4095], []); same("Sparse " + name, simg(open(a, "rb").read()) == data[:len(data) & ~4095])
    if not only or "Isz" in only:
        for m in ([], ["-mx0"]): make("Isz", "isz", name, data[:len(data) & ~2047], m)
    if not only or "Dmg" in only:
        for m in ([], ["-mx0"]): a = make("Dmg", "dmg", name, data, m); c, o = sh("7z", "t", "-tdmg", a); same(f"Dmg {name} {m} by 7-Zip", c == 0, o[-300:]); r = subprocess.run(["7z", "e", "-so", "-tdmg", a], capture_output=True).stdout; same(f"Dmg {name} {m} contents by 7-Zip", r == data, len(r))
if not only or "DiskCopy" in only:
    for k in (400, 720, 800, 1440): make("DiskCopy", "image", str(k), prose(k << 10), [])
if not only or "Ecm" in only:
    # Sectors of each kind, with the error correction worked out here
    f, b_, e = [0] * 256, [0] * 256, [0] * 256
    for i in range(256):
        j = (i << 1 ^ (0x11d if i & 128 else 0)) & 255; f[i] = j; b_[i ^ j] = i; x = i
        for _ in range(8): x = x >> 1 ^ (0xd8018001 if x & 1 else 0)
        e[i] = x
    def edc(b, x=0):
        for y in b: x = x >> 8 ^ e[(x ^ y) & 255]
        return struct.pack("<I", x)
    def ecc(s, major, minor, mul, inc, out):
        size = major * minor
        for m in range(major):
            i = (m >> 1) * mul + (m & 1); a = b = 0
            for _ in range(minor):
                t = s[12 + i]; i += inc; i -= size if i >= size else 0; a = f[a ^ t]; b ^= t
            a = b_[f[a] ^ b]; s[out + m] = a; s[out + m + major] = a ^ b
    def sector(n, kind):
        s = bytearray(2352); s[:12] = b"\0" + b"\xff" * 10 + b"\0"; s[12:15] = bytes([n // 4500, n // 75 % 60, n % 75])
        if kind == 1: s[15] = 1; s[16:2064] = rb(2048); s[2064:2068] = edc(s[:2064]); ecc(s, 86, 24, 2, 86, 0x81c); ecc(s, 52, 43, 86, 88, 0x8c8)
        elif kind in (2, 3):
            z = 2048 if kind == 2 else 2324; s[15] = 2; s[16:24] = bytes([1, 0, 8 if kind == 2 else 0x28, 0]) * 2; s[24:24 + z] = rb(z); s[24 + z:28 + z] = edc(s[16:24 + z])
            if kind == 2: h = bytes(s[12:16]); s[12:16] = bytes(4); ecc(s, 86, 24, 2, 86, 0x81c); ecc(s, 52, 43, 86, 88, 0x8c8); s[12:16] = h
        else: s = bytearray(rb(2352))
        return bytes(s)
    cd = b"".join(sector(i, [1, 1, 2, 3, 0, 2, 2][i * 7 // 900]) for i in range(900)) + rb(100)
    a = make("Ecm", "ecm", "cd", cd, []); same("Ecm saves the error correction", os.path.getsize(a) < len(cd) - 500 * 250); make("Ecm", "ecm", "noise", rb(5000), []); make("Ecm", "ecm", "empty", b"", [])
# File systems
F = {"big.exe": open(R, "rb").read(), "read me.txt": prose(70000), "empty.dat": b"", "one": b"x", "dir/noise.bin": rb(450001), "dir/sub/zeros": bytes(3000000), "dir/exact": rb(131072), "dir/sub/a rather long name that does not fit.text": prose(1300000), "b/ü.txt": b"umlaut", **{f"many/f{i:04}.txt": prose(i * 3) for i in range(900)}}
def put(fs):
    d = T + "/fs"; shutil.rmtree(d, ignore_errors=True)
    for k, v in fs.items(): p = os.path.join(d, k); os.makedirs(os.path.dirname(p), exist_ok=True); open(p, "wb").write(v)
    return d
def tree(d): return {os.path.relpath(os.path.join(p, n), d): open(os.path.join(p, n), "rb").read() for p, _, f in os.walk(d) for n in f}
def romfs(b):
    n, = U(">I", b, 8); s = lambda x: sum(U(f">{len(x) // 4}I", x)) & 0xffffffff; assert s(b[:min(512, n)]) == 0; name = lambda p: (b[p:b.index(0, p)].decode(), (b.index(0, p) // 16 + 1) * 16); o = {}
    def walk(p, pre):
        while p:
            nx, info, size, _ = U(">4I", b, p); nm, d = name(p + 16); assert s(b[p:d]) == 0, nm
            if nm not in (".", ".."): walk(info, pre + nm + "/") if nx & 7 == 1 else o.__setitem__(pre + nm, b[d:d + size])
            p = nx & ~15
    walk(name(16)[1], ""); return o
def ex(*c):
    def f(a): y = T + "/y"; shutil.rmtree(y, ignore_errors=True); c[0] == "mcopy" and os.makedirs(y); r, o = sh(*[x.format(a=a, d=y) for x in c]); return tree(y) if os.path.isdir(y) else {"rc": r, "o": o}
    return f
S = {"SquashFS": ("squashfs", [[], ["-mkind=zstd"], ["-mx0"], ["-mx9"]], [ex("unsquashfs", "-q", "-n", "-d", "{d}", "{a}"), lambda a: ex("7z", "x", "-y", "-o{d}", a)(a) if open(a, "rb").read(22)[20] == 1 else ex("unsquashfs", "-n", "-d", "{d}", "{a}")(a)]),
     "CramFS": ("cramfs", [[]], [ex("fsck.cramfs", "--extract={d}", "{a}"), ex("7z", "x", "-y", "-o{d}", "{a}")]),
     "ROMFS": ("romfs", [[]], [lambda a: romfs(open(a, "rb").read())]),
     "FAT": ("fat", [[], ["-msize=25m"], ["-msize=100m", "-mlabel=My disk"], ["-msize=900m"]], [ex("mcopy", "-s", "-n", "-Q", "-i", "{a}", "::*", "{d}"), ex("7z", "x", "-y", "-o{d}", "{a}")])}
for t, (ext, modes, readers) in S.items():
    if only and t not in only: continue
    for m in modes:
        a = f"{T}/f.{ext}"; os.path.exists(a) and os.remove(a); d = put(F); c, o = sh(R, "a", "-t" + t, a, *sorted(os.listdir(d)), *m, "-y", cwd=d); same(f"{t} {m} made", c == 0, o[-300:])
        def check(what, w):
            for i, r in enumerate([ex(R, "x", a, "-o{d}", "-y")] + readers):
                try: g = r(a); same(f"{t} {m} {what} ({os.path.getsize(a)}) by reader {i}", g == w, (sorted(set(g) ^ set(w))[:5], [k for k in w if k in g and g[k] != w[k]][:5], g.get("o") if "rc" in g else ""))
                except Exception as e: same(f"{t} {m} {what} by reader {i}", False, repr(e))
        check("new", F)
        if t == "FAT": c, o = sh("fsck.fat", "-n", a); same(f"FAT {m} by fsck", c == 0, o); c, o = sh(R, "d", a, "one"); same("FAT is not changed", c != 0); continue
        w = dict(F); w["one"] = prose(200000); w["new/x"] = b"1"; d = put({"one": w["one"], "new/x": b"1"}); sh(R, "a", a, "one", "new", *m, "-y", cwd=d); check("changed", w); del w["read me.txt"]; sh(R, "d", a, "read me.txt", *m); check("deleted", w)
if not only or "FAT" in only:
    for n, k in [(3, "1440k"), (2, "720k"), (1, "3m"), (4, "33m"), (5, "513m")]:
        fs = {f"d{j}/File {i}.txt": prose(20000 * n) for j in range(2) for i in range(n)} | {"UPPER.TXT": b"u"}; a = T + "/g.fat"; os.path.exists(a) and os.remove(a); d = put(fs); c, o = sh(R, "a", "-tFAT", a, *os.listdir(d), "-msize=" + k, "-y", cwd=d); c2, o2 = sh("fsck.fat", "-n", a); same("FAT of " + k, c == 0 and c2 == 0 and S["FAT"][2][0](a) == fs, (o[-200:], o2))
if not only or "SquashFS" in only:
    d = T + "/ln"; os.makedirs(d); open(d + "/f", "w").write("x"); os.chmod(d + "/f", 0o4751); os.symlink("f", d + "/l"); os.makedirs(d + "/dd", 0o711); os.chown(d + "/f", 12, 34); a = T + "/ln.sqfs"; sh("mksquashfs", d, a, "-quiet", "-noappend"); open(d + "/n", "w").write("n"); c, o = sh(R, "a", "-tSquashFS", a, "n", "-y", cwd=d); y = T + "/ly"; sh("unsquashfs", "-q", "-d", y, a)
    st = lambda p: (oct(os.lstat(p).st_mode), os.lstat(p).st_uid, os.lstat(p).st_gid); same("SquashFS keeps links, rights and owners", {n: st(y + "/" + n) for n in os.listdir(y)} == {n: st(d + "/" + n) for n in os.listdir(d)}, (o[-200:], os.listdir(y)))
print(ok, "ok,", bad, "bad"); sys.exit(bad > 0)
