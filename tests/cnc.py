#!/usr/bin/env python3
"""Command & Conquer archives, made and read by code of their own after EA's source.
usage: cnc.py <r7z> <scratch folder> [CONST.CPP of Red Alert, for encrypted headers]
Real .mix files put into <scratch>/real are compared as well."""
import base64, os, random, re, shutil, struct, subprocess, sys, zlib
R, T = os.path.abspath(sys.argv[1]), os.path.abspath(sys.argv[2]); random.seed(8); ok = bad = 0
P = struct.pack; U = struct.unpack_from
def classic(n):
    b = n.upper().encode(); b += bytes(-len(b) % 4); r = 0
    for (w,) in struct.iter_unpack("<I", b): r = ((r << 1 | r >> 31) + w) & 0xffffffff
    return r
def crc(n):
    b = n.upper().encode(); k = len(b) % 4
    if k: b += bytes([k]) + b[len(b) - k:len(b) - k + 1] * (3 - k)
    return zlib.crc32(b)
def fish(key):
    # Blowfish with its boxes from the digits of pi.
    def pi(n):
        d = n * 32 + 64
        def at(x):
            t = s = (1 << d) // x; k = 1; q = x * x
            while t: t //= q; s += (-t if k % 2 else t) // (2 * k + 1); k += 1
            return s
        v = (16 * at(5) - 4 * at(239) - (3 << d)) >> 64
        return [v >> 32 * (n - 1 - i) & 0xffffffff for i in range(n)]
    w = pi(1042); p, s = w[:18], [w[18 + 256 * i:274 + 256 * i] for i in range(4)]
    def enc(l, r):
        for i in range(16): l ^= p[i]; r ^= ((s[0][l >> 24] + s[1][l >> 16 & 255] ^ s[2][l >> 8 & 255]) + s[3][l & 255]) & 0xffffffff; l, r = r, l
        return r ^ p[17], l ^ p[16]
    for i in range(18): p[i] ^= int.from_bytes(bytes(key[(4 * i + j) % len(key)] for j in range(4)), "big")
    l = r = 0
    for t in (p, *s):
        for i in range(0, len(t), 2): l, r = enc(l, r); t[i], t[i + 1] = l, r
    return lambda b: b"".join(P(">II", *enc(*U(">II", b, i))) for i in range(0, len(b), 8))
def mix(fs, h, flags=None, d=None):
    o, t = b"", []
    for k, v in fs.items(): t.append((h(k) if isinstance(k, str) else k, len(o), len(v))); o += v
    t.sort(key=lambda e: e[0] - (e[0] >> 31 << 32)); x = P("<HI", len(t), len(o)) + b"".join(P("<3I", *e) for e in t)
    if flags is None: return x + o
    if flags & 2:
        n = int.from_bytes(base64.b64decode("AihRvNoIbTn85FZRYNZRcT+i6KpU+maCsEqr3Q5q+LDB5tH7Tz2qQ38V")[2:], "big")
        key = random.randbytes(56); k = key + bytes(22)
        x = b"".join(pow(int.from_bytes(k[i:i + 39], "little"), d, n).to_bytes(40, "little") for i in (0, 39)) + fish(key)(x + bytes(-len(x) % 8))
    return P("<HH", 0, flags) + x + o + (random.randbytes(20) if flags & 1 else b"")
def big(fs, sig):
    h = 16 + sum(len(k) + 9 for k in fs); o, t = b"", b""
    for k, v in fs.items(): t += P(">II", h + len(o), len(v)) + k.replace("/", "\\").encode() + b"\0"; o += v
    return sig + P("<I", h + len(o)) + P(">II", len(fs), h) + t + o
def rmix(fs):
    b, t = b"MIX1" + bytes(12), []
    for k, v in fs.items(): t.append((zlib.crc32(k.upper().encode()), len(b), len(v), k)); b += v; b += bytes(-len(b) % 8)
    t.sort(); a = len(b); b += P("<I", len(t)) + b"".join(P("<3I", *e[:3]) for e in t); n = len(b)
    b += P("<I", len(t)) + b"".join(bytes([len(e[3]) + 1]) + e[3].encode() + b"\0" for e in t); return b[:4] + P("<II", a, n) + b[12:]
def meg(fs, ver):
    L = sorted((zlib.crc32(k.upper().replace("/", "\\").encode()), k.upper().replace("/", "\\").encode(), v) for k, v in fs.items()); s = b"".join(P("<H", len(e[1])) + e[1] for e in L); n = len(L)
    z = {1: 8, 2: 20, 3: 24}[ver] + len(s) + 20 * n; t = o = b""
    for i, (c, _, v) in enumerate(L):
        a = z + len(o); o += v; t += P("<HIIIIH", 0, c, i, len(v), a, i) if ver == 3 else P("<5I", c, i, len(v), a, i)
    return {1: P("<II", n, n), 2: P("<IfIII", 0xffffffff, .99, z, n, n), 3: P("<IfIIII", 0xffffffff, .99, z, n, n, len(s))}[ver] + s + t + o
def rd_mix(b, names):
    """{name: contents}; checks what the games rely on."""
    if b[:4] == b"MIX1":
        a, n = U("<II", b, 4); c = U("<I", b, a)[0]; e = [U("<3I", b, a + 4 + 12 * i) for i in range(c)]; assert e == sorted(e) and U("<I", b, n)[0] == c; p = n + 4; o = {}
        for i, f, l in e: k = b[p + 1:p + b[p]].decode(); p += 1 + b[p]; assert zlib.crc32(k.upper().encode()) == i and f % 8 == 0; o[k] = b[f:f + l]
        return o
    td = U("<H", b)[0]; p = 0 if td else 4; c, z = U("<HI", b, p); p += 6; e = [U("<3I", b, p + 12 * i) for i in range(c)]; p += 12 * c
    ids = [x[0] - (x[0] >> 31 << 32) for x in e]; assert ids == sorted(set(ids)) and p + z == len(b), "table"
    d = {i: b[p + f:p + f + l] for i, f, l in e}; h = classic if td or classic("local mix database.dat") in d else crc
    q = d.pop(h("local mix database.dat")); assert U("<I", q, 32)[0] == len(q); l = q[52:].split(b"\0")[:-1]; assert len(l) == U("<I", q, 48)[0]
    m = {h(x.decode()): x.decode() for x in l}; return {m.get(i, "%08X" % i): v for i, v in d.items()}
def rd_big(b, _):
    z, = U("<I", b, 4); n, h = U(">II", b, 8); assert z == len(b); p = 16; o = {}
    for _ in range(n): f, l = U(">II", b, p); e = b.index(0, p + 8); o[b[p + 8:e].decode().replace("\\", "/")] = b[f:f + l]; p = e + 1
    assert p == h; return o
def rd_meg(b, _):
    if b[:4] != b"\xff" * 4: ver, z, n, p = 1, None, U("<I", b)[0], 8
    else: z, n, _, s = U("<4I", b, 8); ver, p = (3, 24) if 24 + s + 20 * n == z else (2, 20)
    N = []; o = {}; last = 0
    for _ in range(n): l, = U("<H", b, p); N.append(b[p + 2:p + 2 + l].decode()); p += 2 + l
    for i in range(n):
        c, j, l, f, k = U("<HIIIIH", b, p)[1:] if ver == 3 else U("<5I", b, p); p += 20
        assert c >= last and j == i and c == zlib.crc32(N[k].encode()); last = c; o[N[k].replace("\\", "/")] = b[f:f + l]
    assert z in (None, p); return o
def run(*a, cwd=None):
    r = subprocess.run([R, *a, "-y"], cwd=cwd, capture_output=True, text=True, errors="replace"); return r.returncode, r.stdout + r.stderr
def tree(d): return {os.path.relpath(os.path.join(p, n), d): open(os.path.join(p, n), "rb").read() for p, _, f in os.walk(d) for n in f}
def same(what, got, want):
    global ok, bad
    l = lambda d: {k.lower(): v for k, v in d.items()}
    if l(got) == l(want): ok += 1; return
    bad += 1; print("FAIL", what, sorted(set(l(got)) ^ set(l(want)))[:6], [k for k in l(want) if k in l(got) and l(got)[k] != l(want)[k]][:5])
def out(a):
    x = T + "/x"; shutil.rmtree(x, ignore_errors=True); c, o = run("x", a, "-o" + x); t = tree(x) if os.path.isdir(x) else {}
    if c: print("rc", c, a, o[-200:])
    return t
def put(fs):
    d = T + "/in"; shutil.rmtree(d, ignore_errors=True)
    for k, v in fs.items(): p = os.path.join(d, k); os.makedirs(os.path.dirname(p), exist_ok=True); open(p, "wb").write(v)
    return d
os.makedirs(T, exist_ok=True); rb = random.randbytes
F = {"rules.ini": b"[General]\r\n" * 90, "conquer.mix": rb(5000), "a10icnh.tem": rb(77), "Speech.mix": b"", "e1.shp": rb(4097), "temperat.pal": rb(768)}
G = {"Data/INI/Object/Tank.ini": F["rules.ini"], "Art/Textures/t.dds": rb(3000), "Maps/a/b.map": rb(9), "x.csf": b""}
key = None
if len(sys.argv) > 3: key = int.from_bytes(base64.b64decode(re.findall(r'"1=([^\\]+)\\n"', open(sys.argv[3], errors="replace").read().split("CHEAT_KEYS")[-1])[0])[2:], "big")
odd = {**F, 0x12345678: rb(10), 0xfedcba98: b"FORM\0\0\0\1WVQA" + rb(9)}
S = lambda d: {k if isinstance(k, str) else "%08X" % k + (".vqa" if v[8:12] == b"WVQA" else ""): v for k, v in d.items()}
J = {"td": (mix(odd, classic), S(odd), rd_mix, ".mix"), "ra": (mix(odd, classic, 0), S(odd), rd_mix, ".mix"), "ra sum": (mix(F, classic, 1), F, rd_mix, ".mix"), "ts": (mix(odd, crc, 0), S(odd), rd_mix, ".mix"),
     "renegade": (rmix(F), F, rd_mix, ".mix"), "bigf": (big(G, b"BIGF"), G, rd_big, ".big"), "big4": (big(G, b"BIG4"), G, rd_big, ".big"), **{f"meg{v}": (meg(G, v), G, rd_meg, ".meg") for v in (1, 2, 3)}}
if key: J.update({"ra locked": (mix(odd, classic, 2, key), S(odd), rd_mix, ".mix"), "ts locked": (mix(odd, crc, 3, key), S(odd), rd_mix, ".mix"), "ts many": (mix({f"{i:08}.shp": rb(i % 60) for i in range(3000)} | {"rules.ini": b"x"}, crc, 2, key), None, rd_mix, ".mix")})
if not key: print("encrypted headers not tested: no CONST.CPP given")
for n, (b, want, rdr, ext) in J.items():
    a = T + "/" + n.replace(" ", "_") + ext; open(a, "wb").write(b); g = out(a)
    if want is None: same(n, {k: v for k, v in g.items() if k == "rules.ini"} | {"n": len(g)}, {"rules.ini": b"x", "n": 3001}); continue
    same(n + " read", g, want); w = dict(want); k = sorted(w)[2]; w[k] = b"changed" + rb(50); m = (sorted(w)[0].rsplit("/", 1)[0] + "/" if "/" in sorted(w)[0] else "") + "new.txt"; w[m] = b"new"; z = sorted(w)[-1]
    c, o = run("a", a, *os.listdir(put({k: w[k], m: w[m]})), cwd=T + "/in"); same(n + " changed", out(a), w); del w[z]; run("d", a, z)
    same(n + " deleted", out(a), w)
    try: same(n + " by itself", {k: v for k, v in rdr(open(a, "rb").read(), w).items()}, {(k.split(".")[0] if ext == ".mix" and re.match("[0-9A-F]{8}", k) else k): v for k, v in w.items()})
    except Exception as e: bad += 1; print("FAIL", n, "by itself", repr(e))
for v, fs, e, rdr in [("td", F, "mix", rd_mix), ("ra", F, "mix", rd_mix), ("ts", F, "mix", rd_mix), ("renegade", F, "mix", rd_mix), ("F", G, "big", rd_big), ("4", G, "big", rd_big), ("1", G, "meg", rd_meg), ("2", G, "meg", rd_meg), ("3", G, "meg", rd_meg)]:
    a = f"{T}/new_{v}.{e}"; os.path.exists(a) and os.remove(a); c, o = run("a", a, *os.listdir(put(fs)), "-mver=" + v, cwd=T + "/in")
    if c: print(o[-300:])
    same(f"new {e} {v}", out(a), fs)
    try: same(f"new {e} {v} by itself", rdr(open(a, "rb").read(), fs), fs)
    except Exception as x: bad += 1; print("FAIL new", e, v, repr(x))
# Sounds: plain, stereo and ADPCM.
D = [("gsound1", rb(400), 22050, 2 | 4, 0), ("st", rb(800), 44100, 3, 0), ("adp", rb(1024), 22050, 12, 512)]; bag = b"".join(d[1] for d in D); p = 0; i = b"GABA" + P("<II", 2, 3)
for n, b, r, f, c in D: i += n.encode().ljust(16, b"\0") + P("<5I", p, len(b), r, f, c); p += len(b)
open(T + "/audio.idx", "wb").write(i); open(T + "/audio.bag", "wb").write(bag)
for e in ("idx", "bag"): g = out(T + "/audio." + e); same("audio." + e, {k: v[v.index(b"data") + 8:] for k, v in g.items()}, {n + ".wav": b for n, b, *_ in D})
import wave; w = wave.open(T + "/x/st.wav"); same("wav", {"a": (w.getnchannels(), w.getframerate(), w.getnframes())}, {"a": (2, 44100, 200)})
if os.path.isdir(T + "/real"):
    for n in sorted(os.listdir(T + "/real")):
        b = open(T + "/real/" + n, "rb").read(); td = U("<H", b)[0]; q = 0 if td else 4; c, z = U("<HI", b, q); e = [U("<3I", b, q + 6 + 12 * i) for i in range(c)]; s = q + 6 + 12 * c; g = out(T + "/real/" + n)
        have = [b[s + f:s + f + l] for _, f, l in e]; same("real " + n, {"n": sorted(g.values())}, {"n": sorted(x for x in have if not x.startswith(b"XCC by Olaf"))}); print("real", n, len(g), "files,", sum(bool(re.match("[0-9A-F]{8}(\\.|$)", k)) for k in g), "without a name")
# One name for all files once took minutes.
import time
for e, b in (("big", b"BIGF" + P("<I", 0) + P(">II", 200000, 16) + (bytes(8) + b"a\0") * 200000), ("mix", P("<HI", 65535, 1) + P("<3I", 5, 0, 1) * 65535 + b"x")):
    open(f"{T}/same.{e}", "wb").write(b); t = time.time(); c, o = run("l", f"{T}/same.{e}"); same("many of one name " + e, {"c": (c, time.time() - t < 15)}, {"c": (0, True)}); os.remove(f"{T}/same.{e}")
print(ok, "ok,", bad, "bad"); sys.exit(bad > 0)
