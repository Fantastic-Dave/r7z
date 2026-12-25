#!/usr/bin/env python3
"""Writes samples of the formats added from 7-Zip's forks, each next to a
folder <name>.d with what must come out. usage: mk_forks.py <folder>"""
import json, os, struct, subprocess, sys, zlib
P = struct.pack
out = sys.argv[1]
os.makedirs(out, exist_ok=True)
def save(n, b, want):
    open(os.path.join(out, n), "wb").write(b)
    for k, v in want.items():
        p = os.path.join(out, n + ".d", k)
        os.makedirs(os.path.dirname(p), exist_ok=True)
        open(p, "wb").write(v)
pad = lambda b, n: b + bytes(-len(b) % n)
text = b"".join(b"sample line %d\n" % i for i in range(5000))

# asar
j = json.dumps({"files": {"a.txt": {"size": 5, "offset": "0"}, "d": {"files": {"b \"q\".js": {"size": 7, "offset": "5", "executable": True}}}}}).replace('\\"q\\"', "q").encode()
jp = pad(P("<I", len(j)) + j, 4)
save("a.asar", P("<III", 4, len(jp) + 4, len(jp)) + jp + b"hello" + b"world!\n", {"a.txt": b"hello", "d/b q.js": b"world!\n"})

# models
hdr = json.dumps({"__metadata__": {"x": "y"}, "w1": {"dtype": "F32", "shape": [2, 2], "data_offsets": [0, 16]}, "b/1": {"dtype": "I8", "shape": [3], "data_offsets": [16, 19]}}).encode()
save("m.safetensors", P("<Q", len(hdr)) + hdr + bytes(range(19)), {"manifest.json": hdr, "w1.F32": bytes(range(16)), "b_1.I8": bytes(range(16, 19))})
S = lambda s: P("<Q", len(s)) + s
kv = S(b"general.name") + P("<I", 8) + S(b"test") + S(b"general.alignment") + P("<II", 4, 64) + S(b"arr") + P("<IIQ", 9, 4, 2) + P("<II", 7, 8) + S(b"f") + P("<If", 6, 0.5)
ti = S(b"t0") + P("<IQQIQ", 2, 4, 2, 0, 0) + S(b"t1") + P("<IQIQ", 1, 64, 2, 64)
b = pad(b"GGUF" + P("<IQQ", 3, 2, 4) + kv + ti, 64)
save("m.gguf", b + text[:32] + bytes(32) + text[:36], {"tensors/t0.F32": text[:32], "tensors/t1.Q4_0": text[:36], "metadata.json": b'{\n  "general.name": "test",\n  "general.alignment": 64,\n  "arr": [7, 8],\n  "f": 0.5\n}\n'})

# .NET bundle
sig = bytes.fromhex("8b1202b96a612038727b930214d7a03213f5b9e6efae3318ee3b2dce24b36aae")
z = zlib.compressobj(9, zlib.DEFLATED, -15); zt = z.compress(text) + z.flush()
host = bytearray(b"\x7fELF" + bytes(5000)); at = len(host) + 40
body = b"dllbytes" + zt
o0 = at; o1 = at + 8
str7 = lambda s: bytes([len(s)]) + s
head = P("<III", 6, 0, 2) + str7(b"bundleid") + P("<QQQQQ", 0, 0, 0, 0, 0)
head += P("<QQQB", o0, 8, 0, 1) + str7(b"app.dll") + P("<QQQB", o1, len(text), len(zt), 2) + str7(b"sub/n.so")
host += P("<Q", at + len(body)) + sig
save("app.dotnet", bytes(host) + body + head, {"app.dll": b"dllbytes", "sub/n.so": text})

# WebAssembly
save("x.wasm", b"\0asm\1\0\0\0" + b"\x01\x04abcd" + b"\x00\x08\x04namexyz" + b"\x0a\x81\x01" + b"c" * 129, {"0.type": b"abcd", "1.custom.name": b"xyz", "2.code": b"c" * 129})

# NE with a segment, relocations and a bitmap resource
ne = bytearray(0x100); ne[:2] = b"NE"
def put(o, f, *a): ne[o:o + struct.calcsize(f)] = P(f, *a)
put(0x1C, "<H", 1); put(0x22, "<H", 0x40); put(0x24, "<H", 0x50); put(0x26, "<H", 0x80); put(0x32, "<H", 4)
put(0x40, "<HHHH", 0x20, 100, 0x100, 100)
put(0x50, "<HHHI", 4, 0x800A, 1, 0); put(0x5A, "<HHHHI", 0x30, 2, 0, 0x8007, 0); put(0x66, "<H", 0)
ne[0x80:0x86] = b"\4PROG\0"
exe = bytearray(0x320); exe[:2] = b"MZ"; exe[60:64] = P("<I", 0x80); exe[0x80:0x180] = ne
exe[0x200:0x264] = text[:100]; exe[0x264:0x26E] = P("<H", 1) + b"relocate"; exe[0x300:0x320] = text[:32]
save("p.exe", bytes(exe), {"Segment1.text": text[:100], "Segment1.reloc": b"relocate", ".rsrc/RCDATA/7": text[:32]})

# LE and the two driver libraries
def le(at):
    h = bytearray(0xC4); h[:2] = b"LE"
    for o, v in ((0x14, 3), (0x28, 4096), (0x2C, 100), (0x40, 0xC4), (0x44, 2), (0x48, 0xC4 + 48), (0x58, 0xC4 + 60), (0x80, 0x1000)): h[o:o + 4] = P("<I", v)
    h += P("<IIIIII", 9000, 0, 5, 1, 2, 0) + P("<IIIIII", 100, 0, 3, 3, 1, 0) + b"\0\0\1\0\0\0\2\0\0\0\3\0" + b"\3VXD\0"
    e = bytearray(pad(b"MZ" + bytes(58) + P("<I", 0x40) + bytes(h), 4096))
    return bytes(e) + text[:8192] + b"tail" * 25
le1 = le(0)
save("d.vxd", le1, {"Object1.text": text[:8192], "Object2.data": b"tail" * 25})
def lib(base):
    d = [b"ONE     ", b"TWO     "]; blobs = [text[:3000], text[3000:12000]]
    o = base + 16 + 32; t = b""
    for n, x in zip(d, blobs): t += n + P("<II", o, 0); o += len(x)
    return b"W3" + P("<HH", 0x400, 2) + bytes(10) + t + b"".join(blobs), {"ONE.vxd": blobs[0], "TWO.vxd": blobs[1]}
mz = b"MZ" + bytes(58) + P("<I", 64)
l3, want = lib(64)
save("w3.vxd", mz + l3, want)
def dspack(b):
    bits = []
    w = lambda v, n: bits.extend(v >> i & 1 for i in range(n))
    i = 0
    while i < len(b):
        best = (0, 0)
        for d in range(1, min(i, 1200) + 1):
            n = 0
            while i + n < len(b) and n < 500 and b[i + n] == b[i + n - d]: n += 1
            if n > best[0]: best = (n, d)
            if n > 60: break
        n, d = best
        if n >= 3:
            if d < 64: w(0, 2); w(d, 6)
            elif d < 320: w(3, 2); w(0, 1); w(d - 64, 8)
            else: w(3, 2); w(1, 1); w(d - 320, 12)
            x = (n - 1).bit_length() - 1
            w(0, x); w(1, 1); w(n - 1 - (1 << x), x); i += n
        else: w(1 if b[i] & 128 else 2, 2); w(b[i] & 127, 7); i += 1
    w(0, 2); w(0, 6)
    return bytes(sum(b << k for k, b in enumerate(bits[i:i + 8])) for i in range(0, len(bits), 8))
ch = [dspack(l3[i:i + 8192]) for i in range(0, len(l3), 8192)]
o = 64 + 16 + 4 * len(ch); tab = b""
for c in ch: tab += P("<I", o); o += len(c)
save("w4.vxd", mz + b"W4" + P("<HHH", 0x400, 8192, len(ch)) + b"DS" + bytes(6) + tab + b"".join(ch), want)

# registry hive
class Hive:
    def __init__(s): s.b = bytearray(32)
    def cell(s, d):
        at = len(s.b); n = (len(d) + 4 + 7) // 8 * 8
        s.b += P("<i", -n) + d + bytes(n - 4 - len(d)); return at
    def val(s, name, ty, d):
        if len(d) <= 4: off, size = struct.unpack("<I", d.ljust(4, b"\0"))[0], len(d) | 1 << 31
        elif len(d) > 16344:
            seg = [s.cell(d[i:i + 16344]) for i in range(0, len(d), 16344)]
            off, size = s.cell(b"db" + P("<HI", len(seg), s.cell(b"".join(P("<I", x) for x in seg)))), len(d)
        else: off, size = s.cell(d), len(d)
        return s.cell(b"vk" + P("<HIIIHH", len(name), size, off, ty, 1, 0) + name)
    def key(s, name, vals, subs, kind=b"lh"):
        vl = s.cell(b"".join(P("<I", v) for v in vals)) if vals else 0xFFFFFFFF
        if kind == b"ri": sl = s.cell(b"ri" + P("<HII", 2, s.cell(b"li" + P("<HI", 1, subs[0])), s.cell(b"li" + P("<H", len(subs) - 1) + b"".join(P("<I", x) for x in subs[1:]))))
        else: sl = s.cell(kind + P("<H", len(subs)) + b"".join(P("<II", x, 0) for x in subs)) if subs else 0xFFFFFFFF
        return s.cell(b"nk" + P("<HQIIIIIIIIII", 0x20, 133000000000000000, 0, 0, len(subs), 0, sl, 0xFFFFFFFF, len(vals), vl, 0xFFFFFFFF, 0xFFFFFFFF) + bytes(20) + P("<HH", len(name), 0) + name)
h = Hive(); big = text[:40000]
k1 = h.key(b"Run/One", [h.val(b"", 1, "dflt".encode("utf-16le")), h.val(b"num", 4, P("<I", 77)), h.val(b"big", 3, big)], [])
k2 = h.key(b"Two", [], [h.key(b"Deep", [h.val(b"x", 99, b"")], [])])
k3 = h.key(b"Three", [], [])
root = h.key(b"ROOT", [], [k1, k2, k3], b"ri")
h.b = pad(bytes(h.b), 4096); h.b = b"hbin" + P("<II", 0, len(h.b)) + h.b[12:]
reg = b"regf" + P("<IIQIIIIII", 1, 1, 0, 1, 5, 0, 1, root, len(h.b)) + P("<I", 1) + "HIVE".encode("utf-16le")
save("r.hiv", reg.ljust(4096, b"\0") + h.b, {"Run%2FOne/@.REG_SZ": "dflt".encode("utf-16le"), "Run%2FOne/num.REG_DWORD": P("<I", 77), "Run%2FOne/big.REG_BINARY": big, "Two/Deep/x.[00000063]": b"", "Three/": b""} if False else {"Run%2FOne/@.REG_SZ": "dflt".encode("utf-16le"), "Run%2FOne/num.REG_DWORD": P("<I", 77), "Run%2FOne/big.REG_BINARY": big, "Two/Deep/x.[00000063]": b""})
os.makedirs(os.path.join(out, "r.hiv.d", "Three"), exist_ok=True)

# exFAT: fragmented file, contiguous file, folder over two clusters
cs = 4096; heap = 0x20000; img = bytearray(4 << 20); fat = 0x10000
def clus(n, d): img[heap + (n - 2) * cs:heap + (n - 2) * cs + len(d)] = d
def setfat(n, v): img[fat + n * 4:fat + n * 4 + 4] = P("<I", v)
def ent(name, attr, first, size, flat, valid=None):
    n = name.encode("utf-16le"); k = (len(n) + 29) // 30
    t = (2023 - 1980) << 25 | 5 << 21 | 6 << 16 | 7 << 11 | 8 << 5 | 9
    e = bytes([0x85, 1 + k]) + P("<HHHIIIBBBBB", 0, attr, 0, t, t, t, 0, 150, 0x84, 0x84, 0x84) + bytes(7)
    e += bytes([0xC0, 3 if flat else 1, 0, len(n) // 2]) + P("<HHQIIQ", 0, 0, size if valid is None else valid, 0, first, size)
    for i in range(k): e += (bytes([0xC1, 0]) + n[i * 30:i * 30 + 30]).ljust(32, b"\0")
    return e
boot = bytearray(512); boot[:11] = b"\xeb\x76\x90EXFAT   "
boot[72:80] = P("<Q", len(img) // 512); boot[80:100] = P("<IIIII", fat // 512, 16, heap // 512, 900, 5); boot[108:112] = bytes([9, 3, 1, 128]); boot[510:] = b"\x55\xaa"
img[:512] = boot
a = text[:10000]
for i, c in enumerate((10, 14, 12)): clus(c, a[i * cs:i * cs + cs]); setfat(c, (14, 12, 0xFFFFFFFF)[i])
clus(20, text)
names = ["n%03d with a rather long file name.txt" % i for i in range(40)]
sub = b"".join(ent(n, 0x20, 0, 0, False) for n in names)
clus(60, sub[:4096]); clus(63, sub[4096:]); setfat(60, 63); setfat(63, 0xFFFFFFFF)
root = bytes([0x83, 3]) + "VOL".encode("utf-16le").ljust(30, b"\0") + bytes([0x81]) + bytes(31) + ent("frag.bin", 0x20, 10, len(a), False) + ent("dir ü", 0x10, 60, 8192, False) + ent("whole.txt", 0x21, 20, len(text), True, len(text) - 1000)
clus(5, root); setfat(5, 0xFFFFFFFF)
save("e.exfat", bytes(img), {**{"dir ü/" + n: b"" for n in names}, "frag.bin": a, "whole.txt": text[:-1000] + bytes(1000)})

# ZealFS 1 and 2
T = bytes([0x20, 0x23, 5, 6, 6, 7, 8, 9])
v1 = bytearray(64 * 256); v1[:4] = P("BBBB", 90, 1, 8, 0); v1[4:12] = b"\xff" * 8
def e1(f, n, st, sz): return bytes([f]) + n.ljust(16, b"\0") + bytes([st]) + P("<H", sz) + T + bytes(4)
v1[64:128] = e1(0x80, b"a.txt", 3, 600) + e1(0x81, b"d", 9, 0)
for i, (pg, nx) in enumerate(((3, 5), (5, 4), (4, 0))): d = text[:600][i * 255:i * 255 + 255]; v1[pg * 256:pg * 256 + 1 + len(d)] = bytes([nx]) + d
v1[9 * 256:9 * 256 + 32] = e1(0x80, b"in", 10, 3); v1[2560:2564] = b"\0abc"
save("1.zealfs", bytes(v1), {"a.txt": text[:600], "d/in": b"abc"})
v2 = bytearray(64 * 512); v2[:7] = P("<BBHHB", 90, 2, 8, 0, 1); v2[7:15] = b"\xff" * 8
def e2(f, n, st, sz): return bytes([f]) + n.ljust(16, b"\0") + P("<HI", st, sz) + T + b"\0"
v2[32:96] = e2(0x80, b"a.txt", 6, 1200) + e2(0x81, b"d", 9, 0)
for i, (pg, nx) in enumerate(((6, 5), (5, 7), (7, 0))): v2[512 + pg * 2:514 + pg * 2] = P("<H", nx); v2[pg * 512:pg * 512 + 512] = pad(text[:1200], 512)[i * 512:i * 512 + 512]
v2[9 * 512:9 * 512 + 32] = e2(0x80, b"in", 10, 3); v2[5120:5123] = b"abc"
save("2.zealfs", bytes(v2), {"a.txt": text[:1200], "d/in": b"abc"})

# ZFS, one device
def zfs(E):
    img = bytearray(16 << 20); nxt = [0]
    def bp(d, comp=2, lvl=0, ls=None):
        n = pad(d, 512); ls = ls or len(n)
        if comp == 6:
            z = pad(zlib.compress(n.ljust(ls, b"\0")), 512); n = z
        at = nxt[0]; nxt[0] += len(n); img[0x400000 + at:0x400000 + at + len(n)] = n
        w = (ls // 512 - 1) | (len(n) // 512 - 1) << 16 | comp << 32 | 7 << 40 | lvl << 56 | (0 if E == ">" else 1) << 63
        return P(E + "QQ", len(n) // 512, at // 512) + bytes(32) + P(E + "QQQQQ", w, 0, 0, 0, 7) + P(E + "Q", 1) + bytes(32)
    def emb(d, ls):
        b = d.ljust(112, b"\0"); w = (ls - 1) | (len(d) - 1) << 25 | 2 << 32 | 1 << 39 | (0 if E == ">" else 1) << 63
        return b[:48] + P(E + "Q", w) + b[48:72] + P(E + "Q", 7) + b[72:112]
    def dn(ty, d=b"", bs=512, bonus=b"", bt=0, comp=2, embed=False):
        nb = max(1, -(-len(d) // bs))
        blocks = [d[i * bs:i * bs + bs].ljust(bs, b"\0") for i in range(nb)]
        bps = [bytes(128) if not any(b) else emb(d, bs) if embed else bp(b, comp) for b in blocks]; lv = 1
        while len(bps) > 1 or lv < 2 and nb > 1:
            bps = [bp(b"".join(bps[i:i + 32]), lvl=lv, ls=4096) if any(b"".join(bps[i:i + 32])) else bytes(128) for i in range(0, len(bps), 32)]; lv += 1
        return (bytes([ty, 12, lv, 1, bt, 0, 0, 0]) + P(E + "HH", bs // 512, len(bonus)) + bytes(4) + P(E + "QQ", nb - 1, 0) + bytes(32) + bps[0] + bonus).ljust(512, b"\0")
    def mzap(kv):
        b = P(E + "QQQ", 1 << 63 | 3, 1, 0).ljust(64, b"\0")
        for k, v in kv: b += P(E + "QIH", v, 0, 0) + k.encode().ljust(50, b"\0")
        return pad(b, 512)
    def fzap(kv):
        bs = 4096; hd = P(E + "QQ", 1 << 63 | 1, 0x2F52AB2AB).ljust(bs, b"\0")
        c0 = 48 + bs // 32 * 2; ch = []
        def arr(d):
            first = len(ch); ps = [d[i:i + 21] for i in range(0, len(d), 21)]
            for i, x in enumerate(ps): ch.append(b"\xfb" + x.ljust(21, b"\0") + P(E + "H", len(ch) + 1 if i + 1 < len(ps) else 0xFFFF))
            return first
        for k, v in kv:
            n = k.encode() + b"\0"; a = arr(n); b = arr(P(">Q", v))
            ch.append(bytes([252, 8]) + P(E + "HHHHHHIQ", 0xFFFF, a, len(n), b, 1, 0, 0, 0)[:22])
        lf = (P(E + "QQQI", 1 << 63, 0, 0, 0x2AB1EAF).ljust(48, b"\0") + b"\xff" * (bs // 16)).ljust(c0, b"\0") + b"".join(ch)
        lf = lf + (b"\xfd" + bytes(23)) * ((bs - len(lf)) // 24)
        return hd + lf.ljust(bs, b"\0")
    def sa(mode, size, tail=b""):
        a = P(E + "QQQQQQQ", mode, size, 5, 1000, 100, 0, 0) + P(E + "QQQQQQQQ", *[1700000000, 0] * 4) + P(E + "Q", 1)
        a = a.ljust(160, b"\0") + tail
        return P(E + "IH", 0x2F505A, 2 | 1 << 10).ljust(8, b"\0") + a
    def objset(dns, ty):
        m = b"".join(dns); md = dn(10, m, 16384)
        return (md + bytes(192) + P(E + "QQ", ty, 0)).ljust(1024, b"\0")
    many = [("file%03d" % i, 8 << 60 | 6) for i in range(30)]
    big = text[:70000] + bytes(200000) + b"END" * 1000
    fs = objset([bytes(512), dn(21, mzap([("ROOT", 3), ("VERSION", 5)])), bytes(512), dn(20, fzap([("a.txt", 8 << 60 | 4), ("many", 4 << 60 | 5), ("link", 10 << 60 | 7), ("sparse.bin", 8 << 60 | 8), ("tiny", 8 << 60 | 9)]), 4096, sa(0o40755, 5), 44),
                 dn(19, text, 131072, sa(0o100644, len(text)), 44, comp=6), dn(20, mzap(many), 2048, sa(0o40755, 30), 44), dn(19, b"six\n", 512, sa(0o100600, 4), 44), dn(19, b"", 512, sa(0o120777, 5, b"a.txt"), 44), dn(19, big, 4096, sa(0o100644, len(big)), 44), dn(19, b"embedded", 512, sa(0o100644, 8), 44, embed=True)], 2)
    vol = objset([bytes(512), dn(23, text, 8192), dn(24, mzap([("size", 65536)]))], 3)
    ds = lambda b: dn(16, b"", 512, bytes(128) + b + bytes(64), 16)
    dd = lambda head, kids: dn(12, b"", 512, P(E + "QQQQQ", 0, head, 0, 0, kids) + bytes(216), 12)
    mos = objset([bytes(512), dn(1, mzap([("root_dataset", 2)])), dd(3, 4), ds(bp(fs)), dn(13, mzap([("vol1", 5), ("$MOS", 7)])), dd(6, 0), ds(bp(vol)), dd(0, 0)], 1)
    ub = P(E + "QQQQQ", 0xBAB10C, 5000, 9, 0, 1700000000) + bp(mos)
    for l in (0, 0x40000):
        img[l + 0x4000:l + 0x4000 + 40] = bytes([1, 1, 0, 0]) + P(">II", 0, 1) + P(">III", 36, 32, 7) + b"version\0" + bytes(8)
        img[l + 0x20000:l + 0x20000 + len(ub)] = ub
    w = {"file%03d" % i: b"six\n" for i in range(30)}
    return bytes(img), {**{"many/" + k: v for k, v in w.items()}, "a.txt": text, "sparse.bin": big, "tiny": b"embedded", "vol1.img": text[:65536]}
for n, E in (("le", "<"), ("be", ">")):
    save(n + ".zfs", *zfs(E)); os.symlink("a.txt", os.path.join(out, n + ".zfs.d", "link")) if not os.path.lexists(os.path.join(out, n + ".zfs.d", "link")) else None

# PRI with one map: a string, a file reference and embedded data
u = lambda s: s.encode("utf-16le")
names = [("Resources", 0, 0), ("Hello", 1, None), ("Files", 0, 0), ("logo.png", 3, None), ("blob", 3, None)]
pool = b""; nodes = P("<HHHBBHH", 0, 0, 0, 0, 0x30, 0, 0)
for n, par, _ in names:
    full = {0: "", 1: "Resources/", 3: "Files/"}[par] + n
    nodes += P("<HHHBBHH", par, len(full), ord(n[0]), len(n), 0x20, len(pool), 0); pool += n.encode() + b"\0"
idx = P("<HHH", 2, 4, 5)
hn = P("<HHIIIII", 20, 0, 6, 0, 3, 0, 24 + len(nodes) + 6 + len(pool)) + nodes + idx + pool
sch = P("<HHHH", 1, 4, 4, 0) + P("<HHIIII", 1, 0, 0, 0, 0, 3) + u("abc\0") + u("App\0") + hn
qual = P("<HHHHHH", 2, 2, 3, 2, 6, 12) + P("<HH", 0, 1) + P("<HH", 1, 2) + P("<HHHHHH", 3, 0, 3, 1, 4, 1) + P("<HHHH", 0, 0, 0, 0) + P("<HHHH", 1, 0, 0, 0) + P("<HHHHI", 0, 0, 0, 0, 0) + P("<HHHHI", 0, 2, 0, 0, 6) + P("<HHHHHH", 0, 1, 2, 0, 1, 0) + u("EN-US\x00200\0\0\0")
inner = u("Hi!\0") + b"Assets/logo.scale-200.png\0" + b"Salut\0"
types = b"".join(P("<ii", 0, i) for i in range(7))
mp = P("<HHhHhHHHHHIII", 0, 0, 0, 0, 1, 7, 1, 1, 3, 0, 4, len(inner), 0) + types + P("<HH", 0, 0) + P("<HH", 3, 0) + P("<HH", 1, 0) + P("<HH", 0, 2) + P("<HH", 0, 3)
mp += P("<BBHI", 0, 0, 8, 0) + P("<BBHI", 0, 4, 6, 34) + P("<BBHI", 0, 5, 26, 8) + P("<BBHHH", 1, 2, 0, 0, 3) + inner
di = P("<IHHI", 0, 1, 0, 9) + P("<HH", 0, 9) + b"embeddata"
secs = [(b"[mrm_hschema]  \0", sch), (b"[mrm_decn_info]\0", qual), (b"[mrm_res_map__]\0", mp), (b"[mrm_dataitem] \0", di)]
toc, bodyb = b"", b""
for t, d in secs:
    n = len(d) + 40; toc += t + P("<HHIII", 0, 0, 0, len(bodyb), n)
    bodyb += pad(t + P("<IHHII", 0, 0, 0, n, 0) + d + P("<II", 0xDEF5FADE, n), 8)
base = 32 + len(toc); tot = base + len(bodyb) + 16
save("r.pri", b"mrm_pri2" + P("<HHIIIhhI", 0, 1, tot, 32, base, len(secs), 0, 0) + toc + bodyb + P("<II", 0xDEFFFADE, tot) + b"mrm_pri2",
     {"Resources/Hello/en-us.txt": u("Hi!"), "Resources/Hello/scale-200.txt": b"Salut", "Files/blob": b"embeddata", "[FileList].txt": b"Assets/logo.scale-200.png\r\n"})

# DCS with stored blocks
bl = [text[:5000], text[5000:9000]]
save("c.dll.dcs", b"DCS\1" + P("<II", 2, 9000) + b"".join(P("<II", len(x) + 4, len(x)) + x for x in bl), {"c.dll": text[:9000]})
