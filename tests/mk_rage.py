#!/usr/bin/env python3
"""Writes Rockstar and Unreal Engine archives. usage: mk_rage.py <folder>
Encrypted ones use the made-up key in test.key and home/keys/unreal.txt."""
import hashlib, os, struct, sys, zlib
from cryptography.hazmat.primitives.ciphers import Cipher, algorithms, modes
P = struct.pack; out = sys.argv[1]; os.makedirs(out + "/home/keys", exist_ok=True)
KEY = bytes((i * 37 + 11) & 255 for i in range(32))
open(out + "/test.key", "wb").write(KEY); open(out + "/home/keys/unreal.txt", "w").write("Some Game = 0x" + KEY.hex() + "\n")
def save(n, b, want):
    open(os.path.join(out, n), "wb").write(b)
    for k, v in want.items():
        p = os.path.join(out, n + ".d", k); os.makedirs(os.path.dirname(p), exist_ok=True); open(p, "wb").write(v)
def aes(d, times=1):
    n = len(d) & ~15; h, t = d[:n], d[n:]
    for _ in range(times): h = Cipher(algorithms.AES(KEY), modes.ECB()).encryptor().update(h)
    return h + t
def raw(d): c = zlib.compressobj(9, 8, -15); return c.compress(d) + c.flush()
pad = lambda x, n: x + bytes(-len(x) % n)
A = b"".join(b"line %d\n" % i for i in range(40000)); B = bytes(range(256)) * 9; T = b"small text"
RSC = b"RSC\5" + P("<II", 110, 0) + zlib.compress(B); W = {"common/a.txt": A, "common/data/b.bin": B, "t.txt": T}
def zstd(d):  # raw blocks
    o = P("<I", 0xFD2FB528) + b"\xA0" + P("<I", len(d)); n = 100000
    for i in range(0, len(d), n): c = d[i:i + n]; o += P("<I", len(c) << 3 | (i + n >= len(d)))[:3] + c
    return o
# folders of W, breadth first: root, common, t.txt, a.txt, data, b.bin
TREE = [("", 1, 2), ("common", 3, 2), ("t.txt", T), ("a.txt", A), ("data", 5, 1), ("b.bin", B)]
def joaat(s):
    h = 0
    for c in s.lower().encode(): h = h + c & 0xffffffff; h = h + (h << 10) & 0xffffffff; h ^= h >> 6
    h = h + (h << 3) & 0xffffffff; h ^= h >> 11; return h + (h << 15) & 0xffffffff
def old(v, enc=False, files=False):
    at = 0x800 + 0x800; t = nm = d = b""
    for n, *x in TREE + [("car.wtd", RSC)]:
        o = len(nm) if v != 3 else joaat(n); nm += n.encode() + b"\0"; sh = 3 if v == 4 else 0
        if len(x) == 2:
            i, c = x; c += i == 1  # the resource joins the root folder's end
            t += P("<IIII", o | 1 << 31, i, c, c) if v == 0 else P("<IIII", o, 0, i | 1 << 31, c); continue
        b, = x; z = raw(b) if len(b) > 100 and b is not RSC else b; pos = at + len(d)
        if v == 0: t += P("<IIII", o, pos, len(z), len(b))
        elif b is RSC: t += P("<IIII", o, len(b), pos >> sh | 110, 1 << 31 | 1 << 30 | 5)
        else: t += P("<IIII", o, len(b), pos >> sh, len(z) | (z is not b) << 30)
        d += pad(aes(z, 16) if files else z, 2048)
    return t, nm, d
def fix(t, each, order):  # root's children must lie together: swap the resource next to them
    r = [t[i:i + each] for i in range(0, len(t), each)]; return b"".join(r[i] for i in order)
def oldfile(v, enc=False, files=False):
    t, nm, d = old(v, enc, files); r = [t[i:i + 16] for i in range(0, len(t), 16)]
    r = [r[0], r[1], r[2], r[6], r[3], r[4], r[5]]; e = [list(P and struct.unpack("<IIII", x)) for x in r]
    f = 1 if v == 0 else 2
    for i in (1, 5): e[i][f] += 1
    e[0][2 if v == 0 else 3] = 3; e[0][3] = 3
    t = b"".join(P("<IIII", *x) for x in e)
    if enc: t, nm = aes(t, 16), aes(nm, 16)
    return pad(b"RPF%d" % v + P("<IIIII", len(t + nm), len(e), 0, 0xFFFFFFFF if enc else 0, 1 if files else 0), 2048) + pad(t + nm, 2048) + d
X = dict(W, **{"car.wtd": RSC}); H = lambda p: "/".join("%08X" % joaat(x) for x in p.split("/"))
save("tt.rpf", oldfile(0), X); save("iv.rpf", oldfile(2), X); save("ive.rpf", oldfile(2, True), X); save("ivf.rpf", oldfile(2, True, True), X)
save("mc.rpf", oldfile(3), {H(k): v for k, v in X.items()}); save("mp3.rpf", oldfile(4, True), X)
def img3(enc):
    F = [("a.wdr", RSC), ("b.txt", A)]; nm = b"".join(n.encode() + b"\0" for n, _ in F); t = d = b""
    for n, b in F: s = pad(b, 2048); t += P("<IIIHH", len(b), 110, 1 + len(d) // 2048, len(s) // 2048, len(s) - len(b)); d += s
    h = P("<IIII", 0xA94E2A52, 3, 2, len(t + nm))
    if enc: h, t, nm = aes(h, 16), aes(t, 16), aes(nm, 16)
    save("i3e.img" if enc else "i3.img", pad(h + P("<HH", 16, 0xE9) + t + nm, 2048) + d, dict(F))
img3(False); img3(True)
save("vc.img", pad(A, 2048) + pad(B, 2048), {"a.dff": pad(A, 2048), "b.txd": pad(B, 2048)})
open(out + "/vc.dir", "wb").write(P("<II", 0, len(pad(A, 2048)) // 2048) + b"a.dff".ljust(24, b"\0") + P("<II", len(pad(A, 2048)) // 2048, 2) + b"b.txd".ljust(24, b"\0"))
def rpf6(enc, dbg):
    R = b"\x85CSR" + bytes(12) + b"x" * 5000; t = nm = de = d = b""; at = 2048
    L = [("root", 1, 5), ("a.txt", A, raw(A)), ("b.bin", B, zlib.compress(B, 9)), ("z.txt", A, zstd(A)), ("sub", 6, 1), ("car.wft", R), ("t.txt", T)]
    for n, *x in L:
        de += P(">II", len(nm), 1000); nm += n.encode() + b"\0"; h = joaat(n)
        if isinstance(x[0], int): t += P(">IIIII", h, 0, x[0] | 1 << 31, x[1], 0); continue
        z = x[-1]; o = at + len(d) >> 3
        t += P(">IIIII", h, len(z), o | 138, 3 << 30, 1 << 31 | 5) if x[0] is R else P(">IIIII", h, len(z), o, len(x[0]) | (len(x) > 1) << 30, 0); d += pad(z, 2048)
    t = pad(t, 16); q = pad(de + nm, 16)
    if enc: t, q = aes(t, 16), aes(q, 16)
    w = {"a.txt": A, "b.bin": B, "z.txt": A, "car.wft": R, "sub/t.txt": T}
    save("rdr%d%d.rpf" % (enc, dbg), pad(b"RPF6" + P(">III", len(L), (at + len(d)) // 8 if dbg else 0, 0xFFFFFFFD if enc else 0) + t, 2048) + d + (q if dbg else b""), w if dbg else {H(k): v for k, v in w.items()})
rpf6(0, 1); rpf6(1, 1); rpf6(1, 0)
def rpf7(tag, inner=None, be=False):
    q = ">" if be else "<"; o = 4096; t = nm = d = b""; body = raw(B)
    L = [("", 1, 5), ("a.txt", A, raw(A)), ("b.bin", B), ("sub", 6, 1), ("x.ytd", body), ("s.ysc", body), ("lock.txt", A, raw(A))]
    if inner: L[2] = ("in.rpf", inner)
    for n, *x in L:
        no = len(nm); nm += n.encode() + b"\0"
        if isinstance(x[0], int): t += P(q + "QII", no | 0x7FFFFF << 40, x[0], x[1]); continue
        at = o + len(d) >> 9
        if n[-4:] in (".ytd", ".ysc"):
            v, g = 13 >> 4 << 28 | 0x20021, 13 << 28 | 0x40; z = aes(body) if tag and n[-3:] == "ysc" else body
            t += P(q + "QII", no | len(z) + 16 << 16 | at << 40 | 1 << 63, v, g); d += pad(b"RSC7" + b"?" * 12 + z, 512); continue
        z = x[-1]; lk = tag and n == "lock.txt"
        t += P(q + "QII", no | (len(z) if len(x) > 1 else 0) << 16 | at << 40, len(x[0]), 1 if lk else 0); d += pad(aes(z) if lk else z, 512)
    nm = pad(nm, 16); n = len(L); r = b"RSC7" + P("<III", 13, 0x20021, 13 << 28 | 0x40) + body
    if tag: t, nm = aes(t), aes(nm)
    w = {"a.txt": A, L[2][0]: L[2][1], "x.ytd": r, "s.ysc": r, "sub/lock.txt": A}
    return pad((b"RPF7" if be else b"7FPR") + P(q + "III", n, len(nm), tag or 0x4E45504F) + t + nm, 4096) + d, w
save("v.rpf", *rpf7(0)); save("ve.rpf", *rpf7(0x0FFFFFF9)); save("nest.rpf", *rpf7(0, rpf7(0)[0])); save("ps3.rpf", *rpf7(0xFFFFFF8, be=True))
def kraken(d):  # stored blocks of 256 KB
    return b"".join(b"\x4C\x06" + d[i:i + 0x40000] for i in range(0, len(d), 0x40000))
def rpf8():
    t = d = b""; w = {}; at = 4096; r1, r2 = 0x2000 | 1, 0x100 | 13; R = (A * 2)[:0x2100]
    for n, ext, e, body, comp, res, sig in [("aa", 255, "bin", B, 0, 0, 0), ("bb", 0, "rpf", A, 1, 0, 0), ("cc", 11, "ymt", A, 2, 0, 0), ("dd", 5, "ytd", R, 1, 1, 0), ("ee", 73, "ymap", B, 1, 0, 1)]:
        z = [lambda x: x, raw, kraken][comp](body); z = (bytes(16) if res else b"") + pad(z, 16) + (bytes(256) if sig else b"")
        t += P("<QQQ", joaat(n) | 255 << 40 | ext << 48 | res << 56 | sig << 57, len(z) >> 4 | at + len(d) >> 4 << 28 | comp << 59, r1 | r2 << 32 if res else len(body)); d += pad(z, 4096)
        w["%08X.%s" % (joaat(n), e)] = b"RSC8" + P("<III", 0x1F1D, r1, r2) + body if res else body
    save("rdr2.rpf", pad(b"8FPR" + P("<IIHH", 5, 0, 255, ord("y")) + bytes(256) + t, 4096) + d, w)
rpf8()
def rpf9():
    LOC, LOCR, NAME, CH = 0x33F70DFAF2C50989, 0xBA180AFB232D1B4B, 0x73BCB72DCE74F11F, 0xE0C12D7A5D4884C5
    # aa: as is; bb: raw deflate; cc: pieces of 64 KB; dd: a resource
    pz = [A[i:i + 65536] for i in range(0, len(A), 65536)]; cz = [zlib.compress(p, 9) for p in pz]; cc = b"".join(pad(c, 16) for c in cz)
    R = (A * 2)[:0x3000]; rz = zlib.compress(R, 9); dd = bytes(16) + pad(rz, 16); bb = raw(A); d = b""; o = 4096; at = []
    for b in (B, bb, cc, dd): at.append(o + len(d)); d += pad(b, 4096)
    loc = lambda a, n, s, f: P("<QQQ", a >> 4 | 255 << 40 | f << 48, n + 15 >> 4, s)
    L = loc(at[0], len(B), len(B), 0) + loc(at[1], len(bb), len(A), 1) + loc(at[2], len(cc), len(A), 0); N = P("<QQQQ", 1, 2, 3, 4)
    LR = P("<IIIIBBH", 0x2000 | 1 << 31 | 11, 0x1000 | 1, len(dd) >> 4, at[3] >> 4, 255, 0, 0); c3 = b""; p = 0
    for c, u in zip(cz, pz): c3 += P("<Q", 3 << 60 | p >> 4 << 32 | (0x10000 - len(c) & 0xFFFF) << 16 | 0x10000 - len(u) & 0xFFFF); p += len(pad(c, 16))
    c2 = P("<Q", 3 << 62 | (-len(rz) % 16) << 58 | len(pad(rz, 16)) >> 4 << 32 | len(R) >> 4)
    cols = [(LOC, 24, L), (NAME, 8, N), (LOCR, 20, LR), (CH, 8, None)]; E = b""; desc = b""; off = []
    for h, st, v in cols:
        E = pad(E, 8); off.append(len(E))
        if v is None: k = len(E); v = P("<IHBB", 16, len(cz), 8, 3) + P("<IHBB", 8 + len(c3), 1, 8, 2) + c3 + c2; cnt = 2
        else: cnt = len(v) // st
        desc += P("<QIIHHI", h, cnt, off[-1], st, 0, 0); E += v
    idx = bytes([0, 0, 255, 255, 1, 1, 255, 255, 2, 2, 255, 0, 255, 3, 0, 1])
    toc = pad(desc + idx, 8) + E; end = 64 + len(toc); h = b"9FPR" + P("<IIIQHHIHHII", end, end, 0, 0, 0x7A00, 0, 0, 4, 0, 4, 0) + bytes([1, 15, 0, 0]) + bytes(16)
    r = b"RSC8" + bytes([0xB1, 0x1F, 0, 0]) + LR[:8] + R
    save("vi.rpf", pad(h + toc, 4096) + d, {"%016x" % 1: B, "%016x" % 2: A, "%016x" % 3: A, "%016x" % 4: r})
rpf9()
# --------------------------------------------------------------- Unreal
s = lambda x: P("<I", len(x) + 1) + x.encode() + b"\0"
def ue(ver, enc, method):
    F = {"Content/a.uasset": A, "Content/Sub/b.bin": B, "t.txt": T}; bs = 65536; body = b""; recs = []; f = 1 if enc else 0
    for k, v in F.items():
        bl = [v] if method == 0 else [v[i:i + bs] for i in range(0, len(v), bs)]; z = [b if method == 0 else [zlib.compress, kraken][method - 1](b) for b in bl]
        head = 53 + (4 + 16 * len(z) if method else 0); p = head; tab = b""; dat = b""
        for c in z: q = len(c); c = aes(pad(c, 16)) if enc else c; tab += P("<QQ", p, p + q); p += len(c); dat += c
        pk = len(dat) if method else len(v); rec = lambda o: P("<QQQI", o, pk, len(v), method) + hashlib.sha1(dat[:pk]).digest() + (P("<I", len(z)) + tab if method else b"") + bytes([f]) + P("<I", bs if method else 0)
        o = len(body); body += rec(0) + dat; recs.append((k, rec(o), o, pk, len(v), len(z), z))
    names = b"".join(x.encode().ljust(32, b"\0") for x in ("Zlib", "Oodle", "", "", "")); m = s("../../../Game/"); e2 = (lambda x: aes(pad(x, 16))) if enc else lambda x: x
    if ver < 10: idx = e2(m + P("<I", 3) + b"".join(s(k) + r for k, r, *_ in recs)); tail = b""
    else:
        small = b""; where = []
        for k, r, o, pk, sz, n, z in recs:
            where.append(len(small)); small += P("<III", 32 | (n << 6 if method else 0) | f << 22 | method << 23 | 7 << 29, o, sz)
            if method: small += P("<I", pk) + (b"".join(P("<I", len(c)) for c in z) if n > 1 or enc else b"")
        tree = P("<I", 3) + b"".join(s(dn) + P("<I", len(fs)) + b"".join(s(n) + P("<i", w) for n, w in fs) for dn, fs in [("/", [("t.txt", where[2])]), ("Content/", [("a.uasset", where[0])]), ("Content/Sub/", [("b.bin", where[1]), ("gone.txt", -1 << 31)])]); tree = e2(tree)
        body2 = lambda o: m + P("<IQ", 3, 7) + P("<I", 0) + P("<IQQ", 1, o, len(tree)) + hashlib.sha1(tree).digest() + P("<I", len(small)) + small + P("<I", 0)
        o = len(body) + len(pad(body2(0), 16) if enc else body2(0)); idx = e2(body2(o)); tail = tree
    pl = idx if not enc else Cipher(algorithms.AES(KEY), modes.ECB()).decryptor().update(idx)
    foot = (bytes(16) if ver >= 7 else b"") + bytes([f]) + P("<IIQQ", 0x5A6F12E1, ver, len(body), len(idx)) + hashlib.sha1(pl).digest() + (names if ver >= 8 else b"")
    save("ue%d%s%d.pak" % (ver, "e" if enc else "", method), body + idx + tail + foot, {"Game/" + k: v for k, v in F.items()})
for v in (5, 7, 8, 10, 11):
    for e in (0, 1):
        for m in ((0, 1, 2) if v >= 8 else (0, 1)): ue(v, e, m)
def io(ver, enc, comp):
    F = [("a.uasset", A, 0), ("b.ubulk", B, 1), (None, T, 0)]; bs = 65536; part = 200000 if ver >= 3 else 1 << 62; parts = [b""]; blk = b""; pl = b""; meta = b""; vb = 0
    for n, v, _ in F:
        pl += (vb * bs).to_bytes(5, "big") + len(v).to_bytes(5, "big"); h = blake(v); meta += h + (P("<I", 0) if ver >= 8 else bytes(12) + b"\0")
        for i in range(0, len(v), bs):
            u = v[i:i + bs]; z = [u, zlib.compress(u, 9), kraken(u)][comp]; k = pad(aes(pad(z, 16)) if enc else z, 16)
            if len(parts[-1]) + len(k) > part: parts.append(b"")
            blk += ((len(parts) - 1) * (part if ver >= 3 else 0) + len(parts[-1])).to_bytes(5, "little") + len(z).to_bytes(3, "little") + len(u).to_bytes(3, "little") + bytes([1 if comp else 0]); parts[-1] += k; vb += 1
    N = 0xFFFFFFFF; ix = s("../../../Game/Content/") + P("<I", 2) + P("<IIII", N, 1, N, 0) + P("<IIII", 1, N, N, 1) + P("<I", 2) + P("<III", 0, N, 0) + P("<III", 2, N, 1) + P("<I", 3) + s("a.uasset") + s("Sub") + s("b.ubulk")
    ix = aes(pad(ix, 16)) if enc else ix; ids = P("<QHBB", 1, 0, 0, 1) + P("<QHBB", 1, 0, 0, 2) + P("<QHBB", 9, 0, 0, 5)
    seeds = P("<3i", 0, 0, 0) if ver >= 4 else b""; over = P("<i", 0) if ver >= 5 else b""; mth = [b"", b"Zlib", b"Oodle"][comp].ljust(32, b"\0") if comp else b""
    h = b"-==--==--==--==-" + bytes([ver, 0, 0, 0]) + P("<IIIIIIIII", 144, 3, vb, 12, 1 if comp else 0, 32, bs, len(ix), len(parts)) + P("<Q", 5) + bytes(16) + bytes([8 | (2 if enc else 0) | (1 if comp else 0), 0, 0, 0]) + P("<IQII", len(seeds) // 4, part if ver >= 3 else 0, len(over) // 4, 0) + bytes(40)
    name = "io%d%s%d" % (ver, "e" if enc else "", comp); t = {1: "bin"}; kind = "scriptobjects" if ver > 4 else "m.ubulk"
    save(name + ".utoc", h + ids + pl + seeds + over + blk + mth + ix + meta, {"Game/Content/a.uasset": A, "Game/Content/Sub/b.ubulk": B, "chunks/%s.%s" % (ids[24:35].hex(), kind): T})
    for i, p in enumerate(parts): open(os.path.join(out, name + ("_s%d" % i if i else "") + ".ucas"), "wb").write(p)
def blake(v):
    try:
        import blake3; return blake3.blake3(v).digest()[:20]
    except ImportError: return bytes(20)
for v in (2, 3, 4, 5, 8):
    for e in (0, 1):
        for c in (0, 1, 2): io(v, e, c)
# ---- GTA VI, encrypted: a made-up game program holding made-up keys as AES tables
def gta6():
    xt = lambda a: (a << 1 ^ (0x1B if a & 0x80 else 0)) & 255
    def mul(a, b):
        r = 0
        while b: r ^= a if b & 1 else 0; a = xt(a); b >>= 1
        return r
    S = []
    for x in range(256):
        v = next((y for y in range(256) if mul(x, y) == 1), 0); s = v
        for k in range(1, 5): s ^= (v << k | v >> 8 - k) & 255
        S.append(s ^ 0x63)
    I = [S.index(x) for x in range(256)]; w4 = lambda b: int.from_bytes(bytes(b), "big"); by = lambda w, r: w >> 24 - 8 * r & 255; ror = lambda v, n: (v >> n | v << 32 - n) & 0xFFFFFFFF if n else v
    def expand(key):
        w = []; rc = 1
        for i in range(60):
            if i < 8: w.append(w4(key[4 * i:4 * i + 4])); continue
            t = w[-1]
            if i % 8 == 0: t = w4([S[by(t, 1)], S[by(t, 2)], S[by(t, 3)], S[by(t, 0)]]) ^ rc << 24; rc = xt(rc)
            elif i % 8 == 4: t = w4([S[by(t, r)] for r in range(4)])
            w.append(w[i - 8] ^ t)
        return w
    te = [w4([mul(S[x], 2), S[x], S[x], mul(S[x], 3)]) for x in range(256)]; td = [w4([mul(I[x], k) for k in (14, 9, 13, 11)]) for x in range(256)]
    TE = [0] * 16; TD = [0] * 16
    for c in range(4):
        for r in range(4): TE[(4 * c + 5 * r) % 16] = [ror(v, 8 * r) for v in te]; TD[(4 * c + 13 * r) % 16] = [ror(v, 8 * r) for v in td]
    tab = lambda T: bytes(range(256)) * 16 + b"".join(P("<256I", *t) for t in T)
    imc = lambda v: w4([mul(by(v, r), 14) ^ mul(by(v, (r + 1) % 4), 11) ^ mul(by(v, (r + 2) % 4), 13) ^ mul(by(v, (r + 3) % 4), 9) for r in range(4)])
    def blob(key, dec):
        w = expand(key)
        if dec:
            rk = [w[4 * (14 - n) + c] if n in (0, 14) else imc(w[4 * (14 - n) + c]) for n in range(15) for c in range(4)]; f = [bytes(I[x] ^ by(w[i // 4], i % 4) for x in range(256)) for i in range(16)]
        else: rk = w; f = [bytes(S[x] ^ by(w[56 + i // 4], i % 4) for x in range(256)) for i in range(16)]
        return P("<I60I", 0x4E3B9B8E if dec else 0x2718CE5D, *rk) + b"".join(f)
    k = [hashlib.sha256(b"key %d" % i).digest() for i in range(3)]; iv = [hashlib.md5(b"iv %d" % i).digest() for i in range(4)]; VA = 0x140001000
    ext = "rpf zmf zdr zft zdd ztd zbn zbd zpd zbs zsd zmt zsc zcs zdatb zbdr zbdd zbft zvert".split(); rd = b""; ptr = b""
    for e in ext: ptr += P("<Q", VA + len(rd)); rd += e.encode().ljust(8, b"\0")
    rd += ptr; rec = b""
    for i, (n, d) in enumerate([(0x10000001, 1), (7, 1), (8, 0)]): b = blob(k[i], d); rd = pad(rd, 16); rec += P("<QQQ", n << 32 | 2 << 24, VA + len(rd), len(b)); rd += b
    rd = pad(pad(rd, 16) + rec, 16) + iv[0]; rd += tab(TD) + bytes(64) + tab(TE) + bytes(64); rd = pad(rd, 512)
    pe = b"MZ".ljust(0x3C, b"\0") + P("<I", 0x40) + b"PE\0\0" + P("<HHIIIHH", 0x8664, 1, 0, 0, 0, 240, 0x22) + P("<H", 0x20B).ljust(24, b"\0") + P("<Q", 0x140000000) + bytes(208) + b".rdata\0\0" + P("<IIII", len(rd), 0x1000, len(rd), 0x1000) + bytes(16)
    os.makedirs(out + "/gta6/deep/er", exist_ok=True); open(out + "/gta6/game_scarlett_master.exe", "wb").write(pad(pe, 0x1000) + rd)
    cbc = lambda key, v, d: Cipher(algorithms.AES(key), modes.CBC(v)).encryptor().update(d)
    def ctr(v, d):
        ks = Cipher(algorithms.AES(k[2]), modes.CTR(v)).encryptor().update(bytes(len(d))); o = bytearray(d); n = len(d); head, enc, skip, tail = ST; end = max(n - tail, min(head, n)); sp = [(0, min(head, n))]; p = head
        while p < end: sp.append((p, min(p + enc, end))); p += enc + skip
        for a, b in sp + [(end, n)]: o[a:b] = bytes(x ^ y for x, y in zip(d[a:b], ks[a:b]))
        return bytes(o)
    ST = (0x400, 0x400, 0x1C00, 0x200); LOC, NAME, CH, CI = 0x33F70DFAF2C50989, 0x73BCB72DCE74F11F, 0xE0C12D7A5D4884C5, 0x286030A358A789FB
    pz = [A[i:i + 65536] for i in range(0, len(A), 65536)]; cz = [zlib.compress(p, 9) for p in pz]; ch = b""; p = 0
    for c, u in zip(cz, pz): ch += P("<Q", 3 << 60 | p >> 4 << 32 | (0x10000 - len(c) & 0xFFFF) << 16 | 0x10000 - len(u) & 0xFFFF); p += len(pad(c, 16))
    da = ctr(iv[2], b"".join(pad(c, 16) for c in cz)); db = ctr(iv[3], pad(B, 16)); inner = open(out + "/vi.rpf", "rb").read(); at = [4096, 4096 + len(pad(da, 4096))]; at.append(at[1] + 4096)
    ci = lambda v: P("<IH", 8, 0x11) + v + bytes(2) + P("<QQQQ", *ST) + P("<II", 0, 0); loc = lambda a, n, s, t: P("<QQQ", a >> 4 | t << 40, n + 15 >> 4, s)
    cols = [(LOC, 24, loc(at[0], len(da), len(A), 14) + loc(at[1], len(db), len(B), 255) + loc(at[2], len(inner), len(inner), 0)), (NAME, 8, P("<QQQ", 0xB25191F9E85DFDA4, 6, 7)), (CI, 64, ci(iv[2]) + ci(iv[3])), (CH, 8, P("<IHBB", 8, len(cz), 8, 3) + ch)]; E = desc = b""
    for h, st, v in cols: E = pad(E, 8); desc += P("<QIIHHI", h, 1 if h == CH else len(v) // st, len(E), st, 0, 0); E += v
    aB = P("<HHI", 1, 0, 0) + P("<HHI", 5, 0, 24) + P("<IH", 7, 0x10) + iv[1] + bytes(2) + bytes(8); rest = pad(pad(desc + bytes([0, 0, 0, 0, 1, 1, 1, 255, 2, 2, 255, 255]), 8) + E, 16); end = 64 + len(aB) + len(rest)
    h = b"9FPR" + P("<IIIQHHIHHII", end, end, 0, 0, 0x7A00, 2, 32, 4, 0, 3, 0) + bytes([1, 15, 9, 0]) + bytes(16)
    save("gta6/deep/er/enc.rpf", pad(h + cbc(k[0], iv[0], aB) + cbc(k[1], iv[1], rest), 4096) + pad(da, 4096) + pad(db, 4096) + inner, {"%016x.zdatb" % 0xB25191F9E85DFDA4: A, "%016x" % 6: B, "%016x.rpf" % 7: inner})
gta6()
