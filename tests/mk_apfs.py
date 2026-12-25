#!/usr/bin/env python3
"""Writes a small APFS container: folders, files, a sparse file, a link and
a compressed file. usage: mk_apfs.py <out.apfs> [volumes]"""
import struct, sys, zlib
BS, P = 4096, struct.pack
def fletcher(b):
    a = c = 0
    for (x,) in struct.iter_unpack("<I", b): a = (a + x) % 0xFFFFFFFF; c = (c + a) % 0xFFFFFFFF
    x = 0xFFFFFFFF - (a + c) % 0xFFFFFFFF
    return P("<II", x, 0xFFFFFFFF - (a + x) % 0xFFFFFFFF)
def obj(oid, ty, sub, body):
    b = P("<QQII", oid, 2, ty, sub) + body
    b += bytes(BS - 8 - len(b))
    return fletcher(b) + b
def tree(oid, ty, sub, kv, fixed=None):
    flags = 3 | (4 if fixed else 0)
    kv = sorted(kv, key=lambda x: x[2])
    ts = max(len(kv) * (4 if fixed else 8), 64)
    toc, keys, vals = b"", b"", b""
    for k, v, _ in kv:
        ko = len(keys); keys += k; vals = v + vals; vo = len(vals)
        toc += P("<HH", ko, vo) if fixed else P("<HHHH", ko, len(k), vo, len(v))
    toc = toc.ljust(ts, b"\0")
    info = P("<IIIIIIQQ", 0, BS, *(fixed or (0, 0)), max([len(k) for k, _, _ in kv] + [0]), max([len(v) for _, v, _ in kv] + [0]), len(kv), 1)
    free = BS - 56 - ts - len(keys) - len(vals) - 40
    assert free >= 0
    hd = P("<HHIHHHHHHHH", flags, 0, len(kv), 0, ts, len(keys), free, 0xFFFF, 0, 0xFFFF, 0)
    return obj(oid, ty, sub, hd + toc + keys + bytes(free) + vals + info)
T = [0] * 256
for i in range(256):
    c = i
    for _ in range(8): c = c >> 1 ^ (0x82F63B78 if c & 1 else 0)
    T[i] = c
def nh(n):
    c = 0xFFFFFFFF
    for ch in n.lower():
        for x in P("<I", ord(ch)): c = c >> 8 ^ T[(c ^ x) & 255]
    return c & 0x3FFFFF
nv = int(sys.argv[2]) if len(sys.argv) > 2 else 1
text = b"".join(b"apfs line %d\n" % i for i in range(3000))
blocks = {}
nxt = [40]
def alloc(d):
    at = nxt[0]
    for i in range(0, len(d), BS): blocks[nxt[0]] = d[i:i + BS].ljust(BS, b"\0"); nxt[0] += 1
    return at
NOW = 1700000000 * 10**9
def volume(vi):
    kv = []
    def rec(oid, t, k, v, order=b""): kv.append((P("<Q", oid | t << 60) + k, v, (oid, t, order)))
    def inode(oid, par, mode, size=None, n=1):
        v = P("<QQQQQQQIIIIIIHHQ", par, oid, NOW, NOW, NOW, NOW, 0, n, 0, 0, 0, 501, 20, mode, 0, 0)
        if size is not None: v += P("<HH", 1, 40) + P("<BBH", 8, 0x20, 40) + P("<QQQQQ", size, -(-size // BS) * BS, 0, 0, 0)
        rec(oid, 3, b"", v)
    def drec(par, name, oid, ty):
        b = name.encode() + b"\0"
        h = nh(name) << 10 | len(b)
        rec(par, 9, P("<I", h) + b, P("<QQH", oid, NOW, ty), P(">I", nh(name)) + b)
    def ext(oid, at, n, blk): rec(oid, 8, P("<Q", at), P("<QQQ", n, blk, 0), P(">Q", at))
    def xattr(oid, name, v): b = name.encode() + b"\0"; rec(oid, 4, P("<H", len(b)) + b, P("<HH", 2, len(v)) + v, b)
    def file(oid, par, name, d, sparse=False):
        drec(par, name, oid, 8); inode(oid, par, 0o100644, len(d))
        rec(oid, 6, b"", P("<I", 1))
        if sparse:
            ext(oid, 0, BS, alloc(d[:BS])); ext(oid, BS, len(d) - 2 * BS, 0); ext(oid, len(d) - BS, BS, alloc(d[-BS:]))
        elif d: ext(oid, 0, -(-len(d) // BS) * BS, alloc(d))
    inode(2, 1, 0o40755, n=3); drec(1, "root", 2, 4); inode(3, 1, 0o40755, n=0); drec(1, "private-dir", 3, 4)
    inode(16, 2, 0o40755, n=2); drec(2, "Folder", 16, 4)
    file(17, 2, "read me.txt", text + b"vol %d" % vi)
    file(18, 16, "empty", b"")
    file(19, 16, "sparse.bin", b"A" * BS + bytes(6 * BS) + b"B" * BS, True)
    drec(2, "link", 20, 10); inode(20, 2, 0o120755); xattr(20, "com.apple.fs.symlink", b"Folder/empty\0")
    drec(16, "packed.txt", 21, 8)
    inode(21, 16, 0o100644)
    body = b"tiny compressed file\n" * 40
    xattr(21, "com.apple.decmpfs", b"fpmc" + P("<IQ", 3, len(body)) + zlib.compress(body))
    b0 = 3 + vi * 4
    blocks[b0 + 3] = tree(1028 + vi * 8, 2, 0xE, kv)
    blocks[b0 + 2] = tree(b0 + 2, 0x40000002, 0xB, [(P("<QQ", 1028 + vi * 8, 2), P("<IIQ", 0, BS, b0 + 3), 0)], (16, 16))
    blocks[b0 + 1] = obj(b0 + 1, 0x4000000B, 0, P("<IIIIQQQIIQQ", 1, 0, 0x40000002, 0x40000002, b0 + 2, 0, 0, 0, 0, 0, 0))
    s = P("<4sIQQQQQQQ", b"APSB", vi, 2, 0, 1, NOW, 0, 0, 20) + bytes(20) + P("<III", 2, 0x40000002, 0x40000002)
    s += P("<QQQQQQ", b0 + 1, 1028 + vi * 8, 0, 0, 0, 0) + P("<QQQQQQQQ", 100, 4, 1, 1, 0, 0, 20, 0) + bytes([vi + 1] * 16)
    s += P("<QQ", NOW, 1) + b"test".ljust(32, b"\0") + P("<QQ", NOW, 2) + bytes(48 * 8) + (b"Vol%d" % vi).ljust(256, b"\0") + P("<IHHQQ", 3, 0, 0, 0, 0)
    blocks[b0] = obj(1026 + vi * 8, 0xD, 0, s)
    return 1026 + vi * 8, b0
vols = [volume(i) for i in range(nv)]
blocks[2] = tree(2, 0x40000002, 0xB, [(P("<QQ", o, 2), P("<IIQ", 0, BS, b), o) for o, b in vols], (16, 16))
blocks[1] = obj(1, 0x4000000B, 0, P("<IIIIQQQIIQQ", 1, 0, 0x40000002, 0x40000002, 2, 0, 0, 0, 0, 0, 0))
total = nxt[0] + 8
s = P("<4sIQQQQ", b"NXSB", BS, total, 0, 0, 2) + b"\7" * 16 + P("<QQ", 2000, 3)
s += P("<IIQQIIIIII", 2, 1, 30, 32, 0, 0, 0, 2, 0, 0) + P("<QQQII", 1024, 1, 1025, 0, 100) + b"".join(P("<Q", o) for o, _ in vols).ljust(800, b"\0")
blocks[0] = blocks[31] = obj(1, 0x80000001, 0, s)
blocks[30] = obj(30, 0x4000000C, 0, P("<II", 1, 0))
with open(sys.argv[1], "wb") as f:
    for i in range(total): f.write(blocks.get(i, bytes(BS)))
