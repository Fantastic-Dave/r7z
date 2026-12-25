#!/usr/bin/env python3
"""Writes more archives of games. usage: mk_games2.py <folder>
Needs lz4 and zstandard from pip."""
import bz2, hashlib, os, pickle, random, struct, sys, zlib
import lz4.block, lz4.frame, zstandard
P = struct.pack; out = sys.argv[1]; os.makedirs(out, exist_ok=True); random.seed(5)
def save(n, b, want=None):
    open(os.path.join(out, n), "wb").write(b)
    for k, v in (want or {}).items():
        p = os.path.join(out, n + ".d", k); os.makedirs(os.path.dirname(p), exist_ok=True); open(p, "wb").write(v)
A = b"".join(b"line %d\n" % i for i in range(4000)); B = bytes(range(256)) * 9; C = random.randbytes(70000)
F = {"maps/a.txt": A, "b.dat": B, "sound/x/c.wav": C}
pad = lambda b, n: b + bytes(-len(b) % n)
def kraken(d): return b"".join(b"\x4C\x06" + d[i:i + 0x40000] for i in range(0, len(d), 0x40000))
def lz4b(d): return lz4.block.compress(d, store_size=False)
zstd = zstandard.ZstdCompressor(9).compress
raw = lambda d: zlib.compressobj(9, 8, -15)
def deflate(d): z = raw(d); return z.compress(d) + z.flush()

# Fallout 2 and 1
d = t = b""
for i, (k, v) in enumerate(F.items()):
    z = zlib.compress(v) if i != 1 else v; n = k.replace("/", "\\").encode()
    t += P("<I", len(n)) + n + P("<BIII", i != 1, len(v), len(z), len(d)); d += z
t = P("<I", 3) + t; save("fo2.dat", d + t + P("<II", len(t), len(d) + len(t) + 8), F)
def lzss(d):
    """Greedy, blocks of 16 KB, every other one stored when it is no use."""
    o = b""
    for i in range(0, len(d), 16384):
        b = d[i:i + 16384]; win = bytearray(b" " * 4096); at = 4078; r = bytearray(); p = 0
        seen = {}; full = bytes(b" " * 18) + b
        while p < len(b):
            fl = len(r); r.append(0)
            for bit in range(8):
                if p >= len(b): break
                q = p + 18; key = full[q:q + 3]; m = seen.get(key, -1); l = 0
                if m >= 0 and q - m < 4000:
                    while l < 18 and p + l < len(b) and full[m + l] == full[q + l]: l += 1
                if l >= 3:
                    pos = (4078 - 18 + m) & 4095; r += bytes([pos & 255, pos >> 4 & 0xF0 | l - 3])
                else:
                    l = 1; r[fl] |= 1 << bit; r.append(b[p])
                for j in range(l): seen[full[q + j:q + j + 3]] = q + j
                p += l
        o += P(">h", len(r)) + r if len(r) < len(b) else P(">h", -len(b)) + b
    return o
dirs = {}
for k, v in F.items(): a, _, n = k.rpartition("/"); dirs.setdefault(a or ".", []).append((n, v))
h = P(">IIII", len(dirs), 10, 0, 0) + b"".join(bytes([len(x)]) + x.replace("/", "\\").encode() for x in dirs)
size = len(h) + sum(16 + sum(17 + len(n) for n, _ in f) for f in dirs.values()); d = b""
for f in dirs.values():
    h += P(">IIII", len(f), 10, 16, 0)
    for n, v in f:
        z = v if v is B else lzss(v); h += bytes([len(n)]) + n.encode() + P(">IIII", 0x20 if v is B else 0x40, size + len(d), len(v), 0 if v is B else len(z)); d += z
save("fo1.dat", h + d, F)

# BA2 of later versions: Fallout 4's update (7, 8), Starfield (2, 3)
for v in (7, 8, 2, 3):
    za = zlib.compress(A); more = {2: P("<Q", 1), 3: P("<QI", 1, 0)}.get(v, b""); o = 24 + len(more)
    recs = P("<I4sIIQIII", 0, b"txt\0", 0, 0, o + 72, len(za), len(A), 0xBAADF00D) + P("<I4sIIQIII", 0, b"dat\0", 0, 0, o + 72 + len(za), 0, len(B), 0xBAADF00D)
    save(f"v{v}.ba2", b"BTDX" + P("<I", v) + b"GNRL" + P("<IQ", 2, o + 72 + len(za) + len(B)) + more + recs + za + B + b"".join(P("<H", len(x)) + x for x in (b"maps\\a.txt", b"b.dat")), {"maps/a.txt": A, "b.dat": B})

# Ren'Py, with every way Python has written its index
for name, head, key, proto, pre in [("r2", "RPA-2.0 %016x\n", 0, 2, None), ("r3", "RPA-3.0 %016x %08x\n", 0xDEADBEEF, 2, b"maps"), ("r3p0", "RPA-3.0 %016x %08x\n", 0x42424242, 0, ""), ("r3p4", "RPA-3.0 %016x %08x\n", 0x99999999, 4, b"line"), ("r3p5", "RPA-3.0 %016x %08x\n", 7, 5, b""), ("r32", "RPA-3.2 %016x 0 %08x\n", 0x12345678, 3, b"")]:
    d = b"x" * 64; ix = {}
    for k, v in F.items():
        n = len(pre) if pre else 0
        ix[k] = [(((64 if not d else len(d)) ^ key), len(v) ^ key) + ((v[:n] if isinstance(pre, bytes) else pre,) if pre is not None else ())]; d += v[n:]
    ix["two.txt"] = [(ix["maps/a.txt"][0][0], (9 ^ key)), (ix["b.dat"][0][0], 5 ^ key)]
    if pre: ix["two.txt"] = [(ix["b.dat"][0][0], 5 ^ key)]; w2 = B[len(pre):][:5]
    else: w2 = A[:9] + B[:5]
    h = (head % ((len(d), key) if "%08x" in head else len(d))).encode()
    save(name + ".rpa", h.ljust(64, b" ") + d[64:] + zlib.compress(pickle.dumps(ix, proto)), F | {"two.txt": w2})

# RPG Maker
def rgss1():
    k = 0xDEADCAFE; o = b"RGSSAD\0\1"
    st = lambda k: (k * 7 + 3) & 0xFFFFFFFF
    for n, v in F.items():
        n = n.replace("/", "\\").encode(); o += P("<I", len(n) ^ k); k = st(k)
        for c in n: o += bytes([c ^ k & 255]); k = st(k)
        o += P("<I", len(v) ^ k); k = st(k); o += rgx(v, k)
    return o
def rgx(v, k):
    o = bytearray()
    for i in range(0, len(v), 4):
        o += bytes(a ^ b for a, b in zip(v[i:i + 4], P("<I", k))); k = (k * 7 + 3) & 0xFFFFFFFF
    return bytes(o)
save("g.rgssad", rgss1(), F)
def rgss3():
    k = 0x1234 * 9 + 3; at = 12 + sum(16 + len(n) for n in F) + 4; h = b"RGSSAD\0\3" + P("<I", 0x1234); d = b""
    for n, v in F.items():
        n = n.replace("/", "\\").encode(); fk = random.getrandbits(32)
        h += P("<IIII", (at + len(d)) ^ k, len(v) ^ k, fk ^ k, len(n) ^ k) + bytes(c ^ P("<I", k)[i & 3] for i, c in enumerate(n)); d += rgx(v, fk)
    return h + P("<I", k) + d
save("g.rgss3a", rgss3(), F)

# GameMaker
png = b"\x89PNG\r\n\x1a\n" + P(">I", 13) + b"IHDR" + bytes(17) + P(">I", 0) + b"IEND" + bytes(4)
qoi = b"fioq" + P("<HHI", 4, 4, 100) + C[:100]; bzq = b"2zoq" + P("<HHI", 4, 4, 99) + bz2.compress(C[:500]); ogg, wav = b"OggS" + C[:300], b"RIFF" + C[:77]
strs = ["snd_a", ".ogg", "snd_b.wav", ".wav", "snd_c", "line\nbreak"]; so = []
def gm():
    ch = []; pos = 8
    def add(n, f):
        nonlocal pos
        b = f(pos + 8); ch.append(n + P("<I", len(b)) + b); pos += 8 + len(b)
    add(b"GEN8", lambda p: B)
    def strg(p):
        o = p + 4 + 4 * len(strs); h = P("<I", len(strs)); b = b""
        for s in strs: h += P("<I", o + len(b)); so.append(o + len(b) + 4); b += P("<I", len(s)) + s.encode() + b"\0"
        return h + b
    add(b"STRG", strg)
    def sond(p):
        r = [P("<9I", so[0], 1, so[1], so[0], 0, 0, 0, 0, 1), P("<9I", so[2], 1, so[3], so[2], 0, 0, 0, 0, 0), P("<9I", so[4], 1, so[1], so[4], 0, 0, 0, 2, 0)]
        return P("<I", 3) + b"".join(P("<I", p + 16 + 36 * i) for i in range(3)) + b"".join(r)
    add(b"SOND", sond)
    def txtr(p):
        r = p + 16; d = r + 3 * 28; h = P("<IIII", 3, r, r + 28, r + 56); b = b""
        for x in (png, qoi, bzq): h += P("<6II", 0, 0, 0, 4, 4, 0, d + len(b)); b += pad(x, 128) if x is png else x
        return h + b
    add(b"TXTR", txtr)
    add(b"AUDO", lambda p: P("<III", 2, p + 12, p + 16 + len(wav)) + P("<I", len(wav)) + wav + P("<I", len(ogg)) + ogg)
    b = b"".join(ch); return b"FORM" + P("<I", len(b)) + b, ch[2][8:]
b, sd = gm(); T = lambda x: "".join(s.replace("\n", "\\n") + "\n" for s in x).encode()
save("data.win", b, {"data/GEN8.bin": B, "data/SOND.bin": sd, "strings.txt": T(strs), "textures/000.png": png, "textures/001.gmqoi": qoi, "textures/002.gmqoi.bz2": bzq, "sounds/snd_b.wav": wav, "sounds/snd_a.ogg": ogg})
save("audiogroup2.dat", b"FORM" + P("<I", 20 + len(ogg)) + b"AUDO" + P("<III", 12 + len(ogg), 1, 24) + P("<I", len(ogg)) + ogg, {"sounds/snd_c.ogg": ogg})

# Larian
def lspk(v, solid=False, parts=1):
    m = {7: 0, 9: 1}.get(v, None); e = b""; ds = [b""] * parts; names = list(F)
    head = {7: 21 + 272 * 3, 9: 21 + 272 * 3, 10: 24 + 280 * 3, 13: 0, 15: 38, 16: 40, 18: 40}[v]
    big = lz4.frame.compress(b"".join(F.values())) if solid else b""
    for i, k in enumerate(names):
        x = F[k]; q = i % parts; meth = [2, 0, 1][i] if v < 15 else [2, 0, 3][i]; pk = [lambda x: x, zlib.compress, lz4b, zstd]
        if v < 10: meth = i != 1
        z = pk[meth](x)
        at = len(ds[q]) + (head if q == 0 and v > 10 else 0); n = k.encode().ljust(256, b"\0"); u = len(x) if meth else 0
        if solid: z = big; at = 0 if v == 13 else 40; meth = 2; u = len(x)
        else: ds[q] += z
        if v < 10: e += n + P("<IIII", at, len(z), u, q)
        elif v < 15: e += n + P("<IIIIII", at, len(z), u, q, meth | 0x20, zlib.crc32(z))
        elif v < 18: e += n + P("<QQQIIII", at, len(z), u, q, meth | 0x20, 0, 0)
        else: e += n + P("<IHBBII", at & 0xFFFFFFFF, at >> 32, q, meth | 0x20, len(z), u)
    if solid: ds[0] = big
    fl = 4 if solid else 0
    if v < 10: return [P("<IIIIBI", v, head, parts, len(e), 0, 3) + e + ds[0]] + ds[1:]
    if v == 10: return [b"LSPK" + P("<IIIHBBI", v, head, len(e), parts, 0, 0, 3)[:20] + e + ds[0]] + ds[1:]
    z = lz4b(e)
    if v == 13: b = ds[0]; h = P("<IIIHBB", v, len(b), len(z) + 4, parts, fl, 0) + bytes(16); return [b + P("<I", 3) + z + h + P("<I", len(h) + 8) + b"LSPK"] + ds[1:]
    h = b"LSPK" + P("<IQIBB", v, head + len(ds[0]), len(z) + 8, fl, 0) + bytes(16) + (P("<H", parts) if v > 15 else b"")
    return [h + ds[0] + P("<II", 3, len(z)) + z] + ds[1:]
for v in (7, 9, 10, 13, 15, 16, 18):
    for n in (1, 2):
        if n == 2 and v == 15: continue
        p = lspk(v, parts=n); s = f"l{v}" + ("m" if n > 1 else ""); save(s + (".lsv" if v == 15 else ".pak"), p[0], F)
        for i, x in enumerate(p[1:]): save(f"{s}_{i + 1}.pak", x)
save("l18s.pak", lspk(18, True)[0], F); save("l13s.pak", lspk(13, True)[0], F)

# The Witcher 3; Doboz with matches of every form
def doboz(d):
    o = bytearray(); toks = []; p = 0; last = {}
    while p < len(d):
        m = last.get(d[p:p + 3], -1); l = 0
        if m >= 0:
            while l < 258 and p + l < len(d) and d[m + l] == d[p + l]: l += 1
        l = min(l, len(d) - 8 - p); l = l if l >= 3 else 0; D = p - m
        if l:
            if l == 3 and D < 64: c = P("<B", D << 2 | 0)
            elif l == 3 and D < 16384: c = P("<H", D << 2 | 1)
            elif l < 19 and D < 1024: c = P("<H", D << 6 | (l - 3) << 2 | 2)
            elif l < 35 and D < 65536: c = P("<I", D << 8 | (l - 3) << 3 | 3)[:3]
            else: l = min(l, 258); c = P("<I", D << 11 | (l - 3) << 3 | 7)
        else: l = 1; c = d[p:p + 1]
        toks.append((c, l > 1))
        for j in range(min(l, 40)): last[d[p + j:p + j + 3]] = p + j
        p += l
    for i in range(0, len(toks), 31):
        g = toks[i:i + 31]; o += P("<I", sum(x[1] << j for j, x in enumerate(g)) | 1 << 31) + b"".join(x[0] for x in g)
    o += bytes(4); return bytes([3 << 3]) + P("<II", len(d), len(o) + 9) + o
snap = lambda d: (lambda v: v + b"".join(P("<BH", 61 << 2, len(d[i:i + 65536]) - 1) + d[i:i + 65536] for i in range(0, len(d), 65536)))(bytes([len(d) & 127 | 128, len(d) >> 7 & 127 | 128, len(d) >> 14]))
Wf = {"a/none.txt": (A, 0, A), "a/zlib.txt": (A, 1, zlib.compress(A)), "a/snap.bin": (C, 2, snap(C)), "a/doboz.txt": (A, 3, doboz(A)), "a/doboz.bin": (B + C + B, 3, doboz(B + C + B)), "a/lz4.txt": (A, 4, lz4b(A)), "a/lz5.txt": (A, 5, lz4b(A))}
t = d = b""; base = 4096
for k, (v, m, z) in Wf.items(): t += k.replace("/", "\\").encode().ljust(256, b"\0") + bytes(16) + P("<IIIIQ", 0, len(v), len(z), base + len(d), 0) + bytes(16) + P("<II", 0, m); d = pad(d + z, 4096)
save("w.bundle", b"POTATO70" + P("<IIIHHQ", base + len(d), 0, len(t), 3, 1, 0x13131313) + t + bytes(base - 32 - len(t)) + d, {k: v[0] for k, v in Wf.items()})

# Cyberpunk 2077
fnv = lambda s: __import__("functools").reduce(lambda h, c: ((h ^ c) * 0x100000001B3) & (1 << 64) - 1, s.encode(), 0xCBF29CE484222325)
os.makedirs(out + "/home/names", exist_ok=True)
def rdar(own):
    names = [k.replace("/", "\\") for k in F]; nm = b"".join(n.encode() + b"\0" for n in names); lx = b"SRXL" + P("<IIII", 1, len(nm), len(nm), len(names)) + nm if own else b""
    d = b""; base = 0xAC + len(lx); fs = sg = b""; n = 0; w = {}
    for k, v in zip(names, F.values()):
        z = b"KARK" + P("<I", len(v)) + kraken(v) if v is not B else v; segs = [(z, len(v))] + ([(b"KARK" + b"buffer" * 9, 200)] if v is A else [])
        fs += P("<QQIIIII", fnv(k), 0, 0, n, n + len(segs), 0, 0) + bytes(20); n += len(segs)
        for z, l in segs: sg += P("<QII", base + len(d), len(z), l); d += z
        w[k.replace("\\", "/")] = v + b"".join(s[0] for s in segs[1:])
    ix = P("<IIQIII", 8, 0, 0, len(F), n, 0) + fs + sg
    h = b"RDAR" + P("<IQIQIQI", 12, base + len(d), len(ix), 0, 0, base + len(d) + len(ix), len(lx))
    return h.ljust(0xAC, b"\0") + lx + d + ix, w
save("mod.archive", *rdar(True)); save("game.archive", *rdar(False))
open(out + "/home/names/cyberpunk.txt", "w").write("other\\name.ent\n" + "".join(k.replace("/", "\\") + "\n" for k in F))

# RE Engine
def mur(b, h=0xFFFFFFFF):
    M = 0xFFFFFFFF; rot = lambda x, r: (x << r | x >> 32 - r) & M; b2 = pad(b, 4)
    for i in range(0, len(b2), 4):
        k = rot(int.from_bytes(b2[i:i + 4], "little") * 0xCC9E2D51 & M, 15) * 0x1B873593 & M; h ^= k
        if i + 4 <= len(b): h = (rot(h, 13) * 5 + 0xE6546B64) & M
    h ^= len(b); h = (h ^ h >> 16) * 0x85EBCA6B & M; h = (h ^ h >> 13) * 0xC2B2AE35 & M; return h ^ h >> 16
src = open(os.path.join(os.path.dirname(__file__), "../crates/core/src/fmt/games2.rs")).read(); import re
MT = int(re.search(r'RE_TABLE: &str = "(\w+)', src)[1], 16); MF, EF = (int(x, 16) for x in re.search(r'RE_FILE: .*?= \("(\w+)", "(\w+)"', src).groups())
def tab(b):
    k = random.getrandbits(1000).to_bytes(128, "little"); s = pow(int.from_bytes(k, "little"), 65537, MT).to_bytes(128, "little")
    return bytes(c ^ (i + s[i % 32] * s[i % 29]) & 255 for i, c in enumerate(b)), k
def res(v):
    o = P("<Q", len(v))
    for i in range(0, len(v), 8): k = random.getrandbits(240); m = pow(k, EF, MF); o += k.to_bytes(64, "little") + (int.from_bytes(v[i:i + 8], "little") * m + random.randrange(m)).to_bytes(64, "little")
    return o
Rn = {f"natives/stm/{k}": v for k, v in F.items()}; open(out + "/home/names/re.txt", "w").write("".join(k + "\n" for k in Rn) + "natives/STM/Locked.txt\n")
def kpka(maj, mi, fl):
    rn = dict(Rn); rn["natives/STM/Locked.txt"] = A[:3000]
    d = b""; t = b""; each = 24 if (maj, mi) == (2, 0) else 48; bs = 0x8000; blk = b""; nb = 0
    extra = (4 if fl & 16 else 0) + (9 if fl & 4 else 0) + (8 + 32 if fl & 64 else 0) + (128 if fl & 8 else 0)
    if fl & 32: extra += 8 + 8 * sum(-(-len(v) // bs) for v in rn.values())
    base = 16 + each * len(rn) + extra
    for i, (k, v) in enumerate(rn.items()):
        lo, up = mur(k.lower().encode("utf-16le")), mur(k.upper().encode("utf-16le")); at = base + len(d)
        if each == 24: t += P("<QQII", at, len(v), lo, up); d += v; continue
        if fl & 32 and i < 3:
            t += P("<IIQQQQQ", lo, up, nb, len(v), len(v), 1 << 24 | (2 if i else 0), 0)
            for j in range(0, len(v), bs):
                z = zstd(v[j:j + bs]); z = z if len(z) < bs else v[j:j + bs]; p = base + len(d); blk += P("<II", p & 0xFFFFFFFF, len(z) << 10 | p >> 32); d += z; nb += 1
            continue
        m = [2, 0, 1, 1][i]; z = [lambda x: x, deflate, zstd][m](v); enc = 3 if i == 3 else 0
        if enc: z = res(z)
        t += P("<IIQQQQQ", lo, up, at, len(z), len(v), m | enc << 16, 0); d += z
    k = b""
    if fl & 8: t, k = tab(t)
    ex = (bytes(4) if fl & 16 else b"") + (bytes(9) if fl & 4 else b"") + (P("<Q", 2) + bytes(32) if fl & 64 else b"") + k + (P("<II", bs, nb) + blk.ljust(8 * (extra // 8 - 1) if fl == 32 else len(blk), b"\0") if fl & 32 else b"")
    return b"KPKA" + P("<BBHII", maj, mi, fl, len(rn), 0) + t + ex.ljust(extra, b"\0") + d, rn
for a in [(2, 0, 0), (4, 0, 0), (4, 0, 8), (4, 1, 0x18), (4, 2, 0x2C), (4, 2, 0x68), (4, 2, 0x20)]: b, w = kpka(*a); save("re%d_%d_%x.pak" % a, b, w)

# Unity's web builds
o = 20 + sum(12 + len(k) for k in F); t = d = b""
for k, v in F.items(): t += P("<III", o + len(d), len(v), len(k)) + k.encode(); d += v
save("web.data", b"UnityWebData1.0\0" + P("<I", o) + t + d, F)

# Unity's bundles, of every kind of compression and layout
import lzma
N = {k.replace("/", "_"): v for k, v in F.items()}
def lz(d): z = lzma.compress(d, lzma.FORMAT_RAW, filters=[{"id": lzma.FILTER_LZMA1, "dict_size": 1 << 20, "lc": 3, "lp": 0, "pb": 2}]); return b"\x5d" + P("<I", 1 << 20) + z
Z = [lambda x: x, lz, lz4b, lz4b]
def fs(v, eng, meth, end, padd, info=3, bs=0x20000):
    body = b"".join(N.values()); bl = [body[i:i + bs] for i in range(0, len(body), bs)]; zs = [Z[meth](b) for b in bl]; o = 0
    t = bytes(16) + P(">I", len(bl)) + b"".join(P(">IIH", len(b), len(z), meth | 0x40) for b, z in zip(bl, zs)) + P(">I", len(N))
    for k, x in N.items(): t += P(">QQI", o, len(x), 0) + k.encode() + b"\0"; o += len(x)
    ti = Z[info](t); fl = info | 0x40 | (0x80 if end else 0) | (0x200 if padd else 0); h = b"UnityFS\0" + P(">I", v) + b"5.x.x\0" + eng + b"\0"
    a = lambda b: pad(b, 16) if v >= 7 or eng.startswith(b"2019.4") else b
    x = a(h + bytes(20)) + (b"" if end else ti)
    if padd: x = pad(x, 16)
    x += b"".join(zs); n = len(x) + (len(ti) if end else 0)
    return h + P(">QIII", n, len(ti), len(t), fl) + x[len(h) + 20:] + (ti if end else b"")
for i, a in enumerate([(6, b"2018.4.11f1", 1, 0, 0, 3, 1 << 30), (6, b"5.6.7f1", 3, 0, 0), (6, b"2019.4.40f1", 2, 1, 0), (7, b"2020.3.1f1", 3, 0, 0), (8, b"2022.3.5f1", 3, 0, 1), (8, b"6000.0.1f1", 0, 1, 1, 1)]): save("u%d.bundle" % i, fs(*a), N)
def old(kind, v):
    t = P(">I", len(N)); o = 4 + sum(len(k) + 9 for k in N); o += -o % 4; b = b""
    for k, x in N.items(): t += k.encode() + b"\0" + P(">II", o + len(b), len(x)); b += x
    d = pad(t, 4) + b; z = d if kind == b"UnityRaw" else lz(d)[:5] + P("<Q", len(d)) + lz(d)[5:]
    h = kind + b"\0" + P(">I", v) + b"3.x.x\0" + b"4.7.2f1\0" + (bytes(20) if v >= 4 else b""); n = len(h) + 4 * 4 + 8 + 4 * (v >= 2) + 4 * (v >= 3); m = n + -n % 4
    return (h + P(">IIIIII", m + len(z), m, 1, 1, len(z), len(d)) + (P(">I", m + len(z)) if v >= 2 else b"") + (P(">I", len(pad(t, 4))) if v >= 3 else b"")).ljust(m, b"\0") + z
for v in (2, 3): save("raw%d.unity3d" % v, old(b"UnityRaw", v), N); save("web%d.unity3d" % v, old(b"UnityWeb", v), N)
