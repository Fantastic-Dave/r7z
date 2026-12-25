#!/usr/bin/env python3
"""Writes archives of games and a few others. usage: mk_games.py <folder>"""
import hashlib, os, struct, sys, zlib
P = struct.pack; out = sys.argv[1]; os.makedirs(out, exist_ok=True)
def save(n, b, want):
    open(os.path.join(out, n), "wb").write(b)
    for k, v in want.items():
        p = os.path.join(out, n + ".d", k); os.makedirs(os.path.dirname(p), exist_ok=True); open(p, "wb").write(v)
A = b"".join(b"line %d\n" % i for i in range(4000)); B = bytes(range(256)) * 9; F = {"maps/a.txt": A, "b.dat": B}
def flat(head, each):
    o = head; t = b""; d = b""
    for k, v in F.items(): t += each(k, o, len(v)); d += v; o += len(v)
    return t, d
t, d = flat(12, lambda k, o, n: k.encode().ljust(56, b"\0") + P("<II", o, n)); save("q.pak", b"PACK" + P("<II", 12 + len(d), len(t)) + d + t, F)
G = {"MAP01": b"", "THINGS": A, "LINES": B, "MAP02": b"", "THINGS~2": b"xx"}; o = 12; t = d = b""
for k, v in G.items(): t += P("<II", o, len(v)) + k.split("~")[0].encode().ljust(8, b"\0"); d += v; o += len(v)
save("d.wad", b"PWAD" + P("<II", len(G), 12 + len(d)) + d + t, G)
save("h.wad", b"WAD3" + P("<II", 1, 12 + len(A)) + A + P("<IIIBBH", 12, len(A), len(A), 67, 0, 0) + b"tex".ljust(16, b"\0"), {"tex": A})
save("k.grp", b"KenSilverman" + P("<I", 2) + b"A.TXT".ljust(12, b"\0") + P("<I", len(A)) + b"B.DAT".ljust(12, b"\0") + P("<I", len(B)) + A + B, {"A.TXT": A, "B.DAT": B})
pad = lambda x: x + bytes(-len(x) % 2048)
save("g.img", pad(b"VER2" + P("<I", 1) + P("<IHH", 1, len(pad(A)) // 2048, 0) + b"car.dff".ljust(24, b"\0")) + pad(A), {"car.dff": pad(A)})
def pck(v):
    base = 0 if v == 1 else 4096; t = P("<I", 2); o = 4096 - base; d = b""
    for k, x in F.items(): n = ("res://" + k).encode(); n += bytes(-len(n) % 4); t += P("<I", len(n)) + n + P("<QQ", o, len(x)) + hashlib.md5(x).digest() + (P("<I", 0) if v > 1 else b""); d += x; o += len(x)
    h = b"GDPC" + P("<IIII", v, 4, 1, 0)
    if v > 1: h += P("<IQ", 0, base)
    if v == 3: return (h + P("<Q", 4096 + len(d))).ljust(4096, b"\0") + d + t
    return (h + bytes(64) + t).ljust(4096, b"\0") + d
for v in (1, 2, 3): save("v%d.pck" % v, pck(v), F)
def vpk(v):
    e = lambda x, k, o, pre: P("<IHHII", zlib.crc32(x), pre, k, o, len(x) - pre) + b"\xff\xff" + x[:pre]
    t = b"txt\0maps\0a\0" + e(A, 0, 0, 100) + b"\0\0" + b"dat\0 \0b\0" + e(B, 0x7FFF, 0, 0) + b"\0\0" + b"\0"
    return P("<III", 0x55AA1234, v, len(t)) + (bytes(16) if v == 2 else b"") + t + B
for v in (1, 2):
    save("p%d_dir.vpk" % v, vpk(v), F); open(os.path.join(out, "p%d_000.vpk" % v), "wb").write(A[100:])
def lz4f(d): return b"\x04\x22\x4d\x18\x60\x40\x82" + b"".join(P("<I", len(d[i:i + 65536]) | 1 << 31) + d[i:i + 65536] for i in range(0, len(d), 65536)) + bytes(4)
def bsa(v, fl):
    each = 24 if v == 105 else 16; names = b"a.txt\0b.dat\0"; dn = [b"maps\0", b"tex\\x\0"]; fs = [[("a.txt", A)], [("b.dat", B)]]
    blk = b""; at = 36 + 2 * each + sum(1 + len(x) + 16 for x in dn) + len(names); dat = b""; dr = b""
    for x, f in zip(dn, fs):
        dr += P("<QI", 1, len(f)) + (P("<IQ", 0, 0) if v == 105 else P("<I", 0)); blk += bytes([len(x)]) + x
        for n, c in f:
            p = P("<I", len(c)) + (lz4f(c) if v == 105 else zlib.compress(c)) if fl & 4 else c
            if fl & 256 and v > 103: q = x[:-1] + b"\\" + n.encode(); p = bytes([len(q)]) + q + p
            blk += P("<QII", 5, len(p), at + len(dat)); dat += p
    return b"BSA\0" + P("<IIIIIII", v, 36, fl | 3, 2, 2, sum(map(len, dn)), len(names)) + P("<I", 0) + dr + blk + names + dat
W = {"maps/a.txt": A, "tex/x/b.dat": B}
for v in (103, 104, 105):
    for f in (0, 4, 260): save("s%d_%d.bsa" % (v, f), bsa(v, f), W)
n = b"maps\\a.txt\0b.dat\0"; t = P("<IIII", len(A), 0, len(B), len(A)) + P("<II", 0, 11) + n
save("m.bsa", P("<III", 256, len(t), 2) + t + bytes(16) + A + B, F)
za = zlib.compress(A)
save("f.ba2", b"BTDX" + P("<I", 1) + b"GNRL" + P("<IQ", 2, 24 + 72 + len(za) + len(B)) + P("<I4sIIQIII", 0, b"txt\0", 0, 0, 96, len(za), len(A), 0xBAADF00D) + P("<I4sIIQIII", 0, b"dat\0", 0, 0, 96 + len(za), 0, len(B), 0xBAADF00D) + za + B + b"".join(P("<H", len(x)) + x for x in (b"maps\\a.txt", b"b.dat")), F)
mar = b"".join(P(">III", o, len(v), 0o644) + k.encode() + b"\0" for (k, v), o in zip(F.items(), (8, 8 + len(A))))
save("u.mar", b"MAR1" + P(">I", 8 + len(A) + len(B)) + A + B + P(">I", len(mar)) + mar, F)
rec = lambda ty, u, b: (b"WARC/1.0\r\nWARC-Type: " + ty + b"\r\nWARC-Target-URI: " + u + b"\r\nWARC-Date: 2024-05-06T07:08:09Z\r\nContent-Length: %d\r\n\r\n" % len(b)) + b + b"\r\n\r\n"
save("w.warc", rec(b"response", b"http://ex.org/a.txt", b"HTTP/1.1 200 OK\r\nX: y\r\n\r\n" + A) + rec(b"resource", b"http://ex.org/", B), {"ex.org/a.txt": A, "ex.org/index.html": B})
import lzma
save("p.pbzx", b"pbzx" + P(">Q", 1 << 24) + b"".join(P(">QQ", len(c), len(x)) + x for c, x in ((A, lzma.compress(A)), (B, B))), {"p": A + B})
z = zlib.compress(A); toc = b""
for nme, at, c, u, f, ty in (("run", 0, len(z), len(A), 1, b"s"), ("lib/b.dat", len(z), len(B), len(B), 0, b"x")):
    x = nme.encode() + b"\0"; x += bytes(-(18 + len(x)) % 16); toc += P(">IIIIB", 18 + len(x), at, c, u, f) + ty + x
body = z + B; ck = b"MEI\x0c\x0b\x0a\x0b\x0e" + P(">IIII", len(body) + len(toc) + 88, len(body), len(toc), 312) + b"libpython3.12.so".ljust(64, b"\0")
save("pyi.elf", b"\x7fELF\2\1\1" + bytes(9) + bytes(5000) + body + toc + ck, {"run.pyc": A, "lib/b.dat": B})
