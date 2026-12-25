#!/usr/bin/env python3
"""Writes InstallShield cabinets, version 6 with a header of its own and a
file split over two cabinets, and version 5. usage: mk_ishield.py <folder>"""
import hashlib, os, struct, sys, zlib
P = struct.pack; out = sys.argv[1]
text = b"".join(b"line %d\n" % i for i in range(30000)); rnd = hashlib.shake_128(b"x").digest(200000)
files = [("Docs", "a.txt", text, 4), ("Docs", "obf.txt", text[:70000], 6), ("Bin", "raw.dat", rnd, 0), ("Bin\\x64", "split.dat", rnd[::-1], 4), ("Bin", "last.txt", b"end", 2)]
def pack(d, fl):
    if fl & 4:
        o = b""
        for i in range(0, len(d), 0x8000): c = zlib.compressobj(9, zlib.DEFLATED, -15); x = c.compress(d[i:i + 0x8000]) + c.flush(); o += P("<H", len(x)) + x
        d = o
    if fl & 2: d = bytes((((x + i % 0x47) & 255) << 2 | ((x + i % 0x47) & 255) >> 6) & 255 ^ 0xD5 for i, x in enumerate(d))
    return d
def write(folder, major, limit):
    os.makedirs(os.path.join(out, folder), exist_ok=True); w = lambda n, b: open(os.path.join(out, folder, n), "wb").write(b)
    v = 0x01000000 | major << 12; hl = 20 + (64 if major > 5 else 40)
    cabs, cur, info = [b""], 0, []
    for i, (d, n, b, fl) in enumerate(files):
        p = pack(b, fl); start = (len(cabs), 0x200 + len(cabs[-1])); parts = []
        while p:
            room = limit - len(cabs[-1]); x = p[:room]; parts.append((len(cabs), 0x200 + len(cabs[-1]), len(x))); cabs[-1] += x; p = p[room:]
            if p or len(cabs[-1]) >= limit: cabs.append(b"")
        info.append((start, parts, fl | (1 if len(parts) > 1 and major > 5 else 0)))
    if not cabs[-1]: cabs.pop()
    for k, c in enumerate(cabs, 1):
        inside = [(i, x) for i, y in enumerate(info) for x in y[1] if x[0] == k]; f, l = inside[0], inside[-1]
        q = lambda x: (x[1][1], len(files[x[0]][2]), x[1][2])
        h = b"ISc(" + P("<IIII", v, 0, 0, 0)
        if major > 5: h += P("<QII", 0x200, f[0], l[0]) + P("<QQQ", *q(f)) + P("<QQQ", *q(l))
        else: h += P("<IIII", 0x200, 0, f[0], l[0]) + P("<III", *q(f)) + P("<III", *q(l))
        w("data%d.cab" % k, h.ljust(0x200, b"\0") + c)
    dirs = sorted({f[0] for f in files}); strs = b""; nt = len(dirs) + (len(files) if major <= 5 else 0)
    base = nt * 4; off = {}; rec = b""; recs = []
    for s in dirs + [f[1] for f in files]: off[s] = base + len(strs); strs += s.encode() + b"\0"
    at = base + len(strs)
    for (d, n, b, fl), (st, parts, f2) in zip(files, info):
        md = hashlib.md5(b).digest(); comp = sum(x[2] for x in parts)
        if major > 5: r = P("<HQQQ", f2, len(b), comp, parts[0][1]) + md + bytes(16) + P("<IH", off[n], dirs.index(d)) + bytes(12) + P("<IIBH", 0, 0, 0, parts[0][0])
        else: r = P("<IHHHII", off[n], dirs.index(d), 0, fl, len(b), comp) + bytes(20) + P("<I", parts[0][1]) + md
        recs.append(at + len(rec)); rec += r
    table = b"".join(P("<I", off[d]) for d in dirs) + (b"".join(P("<I", x) for x in recs) if major <= 5 else b"") + strs
    desc = (bytes(12) + P("<IIIIII", 0x300, 0, len(table) + len(rec), len(table) + len(rec), len(dirs), 0) + P("<IIII", 0, len(files), len(table), 0)).ljust(0x300, b"\0")
    body = desc + table + rec
    w("data1.hdr", (b"ISc(" + P("<IIII", v, 0, 0x200, len(body))).ljust(0x200, b"\0") + body)
    for d, n, b, fl in files:
        p = os.path.join(out, folder, "data1.hdr.d", d.replace("\\", "/")); os.makedirs(p, exist_ok=True); open(os.path.join(p, n), "wb").write(b)
write("v6", 6, 260000); write("v5", 5, 260000); write("v6one", 6, 1 << 30)
