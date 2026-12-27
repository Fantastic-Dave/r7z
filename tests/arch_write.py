#!/usr/bin/env python3
"""Writes and changes the archives that are not from games, and lets other programs read them.
usage: arch_write.py <r7z> <scratch folder> [name ...]"""
import base64, binascii, json, hashlib, os, random, re, shutil, struct, subprocess, sys, zlib
R, T = os.path.abspath(sys.argv[1]), os.path.abspath(sys.argv[2]); only = sys.argv[3:]; random.seed(4); ok = bad = 0; rb = random.randbytes
shutil.rmtree(T, ignore_errors=True); os.makedirs(T)
words = [bytes(random.choices(b"etaoinshrdlu", k=random.randint(2, 9))) for _ in range(3000)]
def prose(n):
    o = bytearray()
    while len(o) < n: o += random.choice(words) + b" "
    return bytes(o[:n])
exe = open("/usr/bin/7z" if os.path.getsize("/usr/bin/7z") > 1e5 else "/bin/bash", "rb").read()[:1500000]
F = {"read me.txt": prose(70000), "empty.dat": b"", "one": b"x", "dir/noise.bin": rb(150001), "dir/sub/zeros": bytes(300000), "dir/Prog.exe": exe, "dir/sub/a rather long name that does not fit.text": prose(33000), "b/ü.txt": b"umlaut"}
A = {k: v for k, v in F.items() if k.isascii()}
FLAT = {"debian-binary-not.txt": b"2.0\n", "a.txt": prose(5001), "a much longer name than sixteen.bin": rb(3333), "z": b""}
def sh(*a, cwd=None, inp=None):
    r = subprocess.run(a, cwd=cwd, input=inp, capture_output=True); return r.returncode, r.stdout + r.stderr
def run(*a, cwd=None): return sh(R, *a, "-y", cwd=cwd)
def tree(d): return {os.path.relpath(os.path.join(p, n), d): open(os.path.join(p, n), "rb").read() for p, _, f in os.walk(d) for n in f if not os.path.islink(os.path.join(p, n))}
def same(what, got, want):
    global ok, bad
    if got == want: ok += 1; return
    bad += 1; print("FAIL", what, sorted(set(got) ^ set(want))[:6], [k for k in want if k in got and got[k] != want[k]][:5])
def fresh(n): d = f"{T}/{n}"; shutil.rmtree(d, ignore_errors=True); os.makedirs(d); return d
def put(fs):
    d = fresh("in")
    for k, v in fs.items(): p = os.path.join(d, k); os.makedirs(os.path.dirname(p), exist_ok=True); open(p, "wb").write(v)
    return d
def mine(a): d = fresh("x"); c, o = run("x", a, "-o" + d); c and print("  rc", c, a, o[-300:].decode(errors="replace")); return tree(d)
def by(*cmd):
    """Reads with a program; {a} is the archive, {d} the folder."""
    def f(a):
        d = fresh("y"); c, o = sh(*[x.format(a=a, d=d) for x in cmd], cwd=d); c and print("  ", cmd[0], "gives", c, o[-200:].decode(errors="replace")); return tree(d)
    return f
def seven(t=None): return by("7z", "x", "-y", "-o{d}", *(["-t" + t] if t else []), "{a}")
unar = by("unar", "-q", "-f", "-D", "-o", "{d}", "{a}")
def cpio(a): d = fresh("y"); sh("cpio", "-idu", "--quiet", cwd=d, inp=open(a, "rb").read()); return tree(d)
def asar(a):
    b = open(a, "rb").read(); w = struct.unpack_from("<4I", b); assert w[0] == 4 and w[1] == w[2] + 4 and w[2] == 4 + (w[3] + 3 & ~3); j = json.loads(b[16:16 + w[3]]); base = 8 + w[1]; o = {}
    def walk(n, p):
        for k, v in n["files"].items():
            if "files" in v: walk(v, p + k + "/"); continue
            s = int(v["offset"]); d = b[base + s:base + s + v["size"]]; i = v["integrity"]; assert hashlib.sha256(d).hexdigest() == i["hash"] and len(i["blocks"]) == (len(d) + i["blockSize"] - 1) // i["blockSize"]; o[p + k] = d
    walk(j, ""); return o
def mar(a):
    b = open(a, "rb").read(); at, size = struct.unpack_from(">IQ", b, 4); assert size == len(b); n, = struct.unpack_from(">I", b, at); p = at + 4; o = {}
    while p < at + 4 + n: s, l, m = struct.unpack_from(">3I", b, p); e = b.index(0, p + 12); o[b[p + 12:e].decode()] = b[s:s + l]; p = e + 1
    return o
def uu(a):
    o = {}; cur = None
    for l in open(a, "rb").read().split(b"\n"):
        if cur is None:
            if l.startswith(b"begin "): cur = l.split(b" ", 2)[2].decode(); o[cur] = b""
        elif l == b"end": cur = None
        else: o[cur] += binascii.a2b_uu(l)
    return o
def yenc(a):
    o = {}; cur = None
    for l in open(a, "rb").read().split(b"\r\n"):
        if l.startswith(b"=ybegin"): cur = l.split(b"name=")[1].decode(); d = bytearray()
        elif l.startswith(b"=yend"): assert int(l.split(b"crc32=")[1], 16) == zlib.crc32(d); o[cur] = bytes(d); cur = None
        elif cur is not None:
            i = 0
            while i < len(l):
                if l[i] == 61: i += 1; d.append(l[i] - 106 & 255)
                else: d.append(l[i] - 42 & 255)
                i += 1
    return o
def low(f): return lambda a: {k.lower(): v for k, v in f(a).items()}
L = {k.lower(): v for k, v in A.items()}
base_ = lambda fs: {os.path.basename(k): v for k, v in fs.items()}
Q = {
    "cab": ("cab", F, [["-mkind=lzx"], ["-mkind=mszip"], ["-mx0"], ["-mkind=lzx:15", "-mx1"], ["-mx9"]], [by("cabextract", "-q", "-d", "{d}", "{a}"), by("gcab", "-x", "-C", "{d}", "{a}"), seven()]),
    "lzh": ("lzh", F, [[], ["-mver=6"], ["-mx9"], ["-mx0"]], [by("lha", "xqfw={d}", "{a}"), seven()]),
    "arj": ("arj", A, [[], ["-mx9"], ["-mx0"]], [by("arj", "x", "-y", "{a}", "{d}/"), seven()]),
    "zoo": ("zoo", A, [[], ["-mx0"]], [unar]),
    "ar": ("ar", FLAT, [[]], [by("ar", "x", "{a}"), seven()]),
    "cpio": ("cpio", F, [[]], [cpio, seven()]),
    "xar": ("xar", F, [[], ["-mx0"]], [lambda a: {k: v for k, v in seven("xar")(a).items() if k != "[TOC].xml"}]),
    "asar": ("asar", F, [[]], [asar]),
    "mar": ("mar", F, [[]], [mar]),
    "alz": ("alz", A, [[], ["-mx0"]], [unar]),
    "egg": ("egg", F, [[], ["-mx0"]], []),
    "uu": ("uue", FLAT, [[]], [uu]), "yenc": ("yenc", FLAT, [[]], [yenc]),
}
for n, (ext, fs, modes, readers) in Q.items():
    if only and n not in only: continue
    for m in modes:
        t = n + " " + " ".join(m); a = f"{T}/{n}.{ext}"; os.path.exists(a) and os.remove(a); d = put(fs)
        def check(what, w):
            same(f"{t} {what}", mine(a), w)
            for i, r in enumerate(readers):
                try: same(f"{t} {what} by reader {i + 1}", r(a), w)
                except Exception as e: globals().__setitem__("bad", bad + 1); print("FAIL", t, what, "reader", i + 1, repr(e)[:200])
        c, o = run("a", a, *sorted(os.listdir(d)), *m, cwd=d); c and print("  rc", c, o[-300:].decode(errors="replace")); check(f"new ({os.path.getsize(a)})", fs)
        w = dict(fs); k = sorted(w)[0]; w[k] = prose(40000); w["new.txt"] = b"new"; d = put({k: w[k], "new.txt": b"new"})
        c, o = run("a", a, k, "new.txt", *m, cwd=d); c and print("  rc", c, o[-300:].decode(errors="replace")); check("changed", w)
        z = sorted(w)[1]; del w[z]; run("d", a, z, *m); w["renamed"] = w.pop("new.txt"); run("rn", a, "new.txt", "renamed", *m); check("deleted and renamed", w)
# More than one window, portion and block of everything, with one thread and with more
LARGE = {"big.exe": open(R, "rb").read(), "big.txt": prose(5000001), "noise": rb(3000003), "zz.txt": prose(70001)}
for n, (ext, fs, modes, readers) in Q.items():
    if only and n not in only: continue
    for m in modes if n != "cab" else [["-mkind=mszip"], []] + [["-mx1", f"-mkind=lzx:{b}"] for b in range(15, 22)]:
        for th in "13":
            a = f"{T}/{n}.{ext}"; os.path.exists(a) and os.remove(a); d = put(LARGE); c, o = run("a", a, *sorted(LARGE), *m, "-mmt" + th, cwd=d); c and print("  rc", c, o[-300:].decode(errors="replace"))
            t = f"{n} {m} large, {th} threads ({os.path.getsize(a)})"; same(t, mine(a), LARGE)
            for i, r in enumerate(readers if th == "3" else readers[:1]):
                try: same(f"{t} by reader {i + 1}", r(a), LARGE)
                except Exception as e: bad += 1; print("FAIL", t, "reader", i + 1, repr(e)[:200])
def one(n, ext, name, data, m, read, inner=None):
    if only and n not in only: return
    a = f"{T}/o{ext}"; os.path.exists(a) and os.remove(a); d = put({name: data}); c, o = run("a", "-t" + n, a, name, *m, cwd=d); c and print("  rc", c, o[-300:].decode(errors="replace"))
    g = mine(a); same(f"{n} {m} {name}", list(g.values()), [data])
    if read:
        try: x = read(a); same(f"{n} {m} {name} ({len(data)} to {os.path.getsize(a)}) by the other", x if isinstance(x, bytes) else list(x.values())[0], data)
        except Exception as e: globals().__setitem__("bad", bad + 1); print("FAIL", n, name, repr(e)[:200])
def out(*c): return lambda a: subprocess.run([x.format(a=a) for x in c], capture_output=True, check=True).stdout
big = prose(3000000)
for nm, d in [("large.exe", LARGE["big.exe"] + LARGE["big.txt"]), ("prose.txt", big), ("prog.exe", exe), ("noise.bin", rb(200000)), ("empty", b""), ("tiny", b"abc"), ("zeros", bytes(1000000))]:
    if d: one("Z", ".Z", nm, d, [], out("uncompress", "-c", "{a}"))
    for l in "159": one("lzop", ".lzo", nm, d, ["-mx" + l], out("lzop", "-dc", "{a}"))
    if d: one("MsLZ", ".ex_", nm, d, [], out("7z", "e", "-so", "-tMslz", "{a}"))
    for l in "159": one("Ppmd", ".pmd", nm, d, ["-mx" + l], out("7z", "e", "-so", "-tPpmd", "{a}"))
    one("Base64", ".b64", nm, d, [], lambda a: base64.b64decode(open(a, "rb").read())) if d else None
s = b"FWS\x09" + struct.pack("<I", 100008) + prose(100000); one("SWFc", ".swf", "film.swf", s, [], lambda a: b"FWS" + open(a, "rb").read()[3:8] + zlib.decompress(open(a, "rb").read()[8:]))
# A package dpkg accepts, and is changed without losing its order
if not only or "deb" in only:
    d = fresh("pk"); os.makedirs(d + "/DEBIAN"); os.makedirs(d + "/usr/share/t"); open(d + "/DEBIAN/control", "w").write("Package: t\nVersion: 1\nArchitecture: all\nMaintainer: x <x@y.z>\nDescription: t\n"); open(d + "/usr/share/t/f", "w").write("hello")
    sh("dpkg-deb", "-Zxz", "-b", d, T + "/a.deb"); x = fresh("dx"); sh("ar", "x", T + "/a.deb", cwd=x); c, o = run("a", "-tar", T + "/b.deb", *sorted(os.listdir(x), reverse=True), cwd=x); c, o = sh("dpkg-deb", "-c", T + "/b.deb"); same("deb by dpkg", {"c": c, "f": b"./usr/share/t/f" in o}, {"c": 0, "f": True})
# Links, rights, owners and devices of a cpio
if not only or "cpio" in only:
    d = fresh("ln"); open(d + "/f", "w").write("x"); os.chmod(d + "/f", 0o4751); os.symlink("f", d + "/l"); os.makedirs(d + "/dd", 0o711); os.chown(d + "/f", 12, 34); sh("mknod", d + "/null", "c", "1", "3")
    a = T + "/ln.cpio"; subprocess.run("find . | cpio -o -H newc --quiet > " + a, shell=True, cwd=d); open(d + "/n", "w").write("n"); run("a", a, "n", cwd=d); y = fresh("ly"); sh("cpio", "-idmu", "--quiet", cwd=y, inp=open(a, "rb").read())
    st = lambda p: (oct(os.lstat(p).st_mode), os.lstat(p).st_uid, os.lstat(p).st_gid, os.lstat(p).st_rdev); same("cpio links and rights", {n: st(y + "/" + n) for n in os.listdir(y)}, {n: st(d + "/" + n) for n in os.listdir(d)})
print(ok, "ok,", bad, "bad"); sys.exit(bad > 0)
