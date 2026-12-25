#!/usr/bin/env python3
"""Writes small samples of formats for which no tool is at hand:
LVM, Android super and AVB, SWF, TE, COFF, SquashFS 1-3.
usage: mk_images.py <folder>"""
import hashlib, os, struct, sys, zlib
out = sys.argv[1]
os.makedirs(out, exist_ok=True)
P = struct.pack
def save(n, b): open(os.path.join(out, n), "wb").write(b)
def pad(b, n): return b + bytes(-len(b) % n)
text = b"".join(b"line %d of the sample\n" % i for i in range(9000))

# ---- LVM
T = [0] * 256
for i in range(256):
    c = i
    for _ in range(8): c = c >> 1 ^ (0xEDB88320 if c & 1 else 0)
    T[i] = c
def lcrc(b, c=0xF597A6CF):
    for x in b: c = c >> 8 ^ T[(c ^ x) & 255]
    return c
uid = b"abcdefABCDabcdABCDabcdABCDabcd12"
dash = b"abcdef-ABCD-abcd-ABCD-abcd-ABCD-abcd12"
cfg = b"""VolGroup00 {
id = "x"
seqno = 1
extent_size = 8
physical_volumes {
pv0 {
id = "%s"
device = "/dev/sda" # Hint only
pe_start = 2048
pe_count = 100
}
}
logical_volumes {
root {
segment_count = 1
segment1 {
start_extent = 0
extent_count = 50
type = "striped"
stripe_count = 1
stripes = [
"pv0", 3
]
}
}
}
}
creation_time = 1700000000
""" % dash + b"\0"
mda = bytearray(512)
mda[4:20] = b" LVM2 x[5A%r0N*>"
mda[20:40] = P("<IQQ", 1, 4096, 1044480)
mda[40:64] = P("<QQII", 512, len(cfg), lcrc(cfg), 0)
mda[0:4] = P("<I", lcrc(mda[4:]))
lab = bytearray(512)
lab[:8] = b"LABELONE"; lab[8:16] = P("<Q", 1); lab[20:24] = P("<I", 32); lab[24:32] = b"LVM2 001"
lab[32:64] = uid; lab[64:72] = P("<Q", 1 << 21)
lab[72:136] = P("<8Q", 1 << 20, 0, 0, 0, 4096, 1044480, 0, 0)
lab[16:20] = P("<I", lcrc(lab[20:]))
img = bytearray((1 << 20) + 400 * 1024)
img[512:1024] = lab; img[4096:4608] = mda; img[4608:4608 + len(cfg)] = cfg
img[(1 << 20) + 3 * 4096:(1 << 20) + 3 * 4096 + len(text[:204800])] = text[:204800]
save("vg.lvm", bytes(img))

# ---- Android super
def geo():
    g = P("<II32sIII", 0x616C4467, 52, bytes(32), 65536, 2, 4096)
    return g[:8] + hashlib.sha256(g).digest() + g[40:]
parts = P("<36sIIII", b"system_a", 1, 0, 2, 0) + P("<36sIIII", b"vendor_a", 1, 2, 1, 0)
exts = P("<QIQI", 100, 0, 2048, 0) + P("<QIQI", 8, 1, 0, 0) + P("<QIQI", 40, 0, 2200, 0)
grp = P("<36sIQ", b"default", 0, 0)
dev = P("<QIIQ36sI", 2048, 1 << 20, 0, 2 << 20, b"super", 0)
tab = parts + exts + grp + dev
d = lambda o, n, s: P("<III", o, n, s)
h = P("<IHHI32sI32s", 0x414C5030, 10, 0, 128, bytes(32), len(tab), hashlib.sha256(tab).digest())
h += d(0, 2, 52) + d(104, 3, 24) + d(176, 1, 48) + d(224, 1, 64)
h = h[:12] + hashlib.sha256(h).digest() + h[44:]
b = bytearray(2 << 20)
b[4096:4096 + 52] = geo(); b[8192:8192 + 52] = geo()
for i in range(4): b[12288 + i * 65536:12288 + i * 65536 + len(h + tab)] = h + tab
b[1 << 20:(1 << 20) + 100 * 512] = text[:51200]
b[2200 * 512:2200 * 512 + 40 * 512] = text[60000:60000 + 20480]
save("super.img", bytes(b))

# ---- AVB
name = b"system"
desc = P(">I Q Q Q I I I Q Q".replace(" ", ""), 1, 40960, 0, 0, 4096, 4096, 0, 0, 0) + b"sha1".ljust(32, b"\0") + P(">IIII", len(name), 0, 0, 0) + bytes(60) + name
desc = pad(desc, 8)
aux = pad(P(">QQ", 1, len(desc)) + desc, 64)
v = b"AVB0" + P(">IIQQI", 1, 0, 0, len(aux), 0) + P(">QQQQQQQQ", 0, 0, 0, 0, 0, 0, 0, 0) + P(">QQ", 0, 16 + len(desc)) + P(">QII", 0, 0, 0) + b"avbtool 1.3.0".ljust(48, b"\0") + bytes(80)
v += aux
foot = b"AVBf" + P(">IIQQQ", 1, 0, 40960, 40960, len(v)) + bytes(28)
save("sys_avb.img", text[:40960] + pad(v, 4096) + bytes(4096 - 64) + foot)

# ---- Flash
tags = P("<H", 9 << 6 | 3) + b"\1\2\3" + P("<HI", 82 << 6 | 63, 5000) + text[:5000] + P("<H", 1 << 6) + P("<H", 0)
body = bytes([0]) + P("<HH", 24 << 8, 1) + tags
save("a.swf", b"FWS\x0a" + P("<I", 8 + len(body)) + body)
save("c.swf", b"CWS\x0a" + P("<I", 8 + len(body)) + zlib.compress(body))

# ---- TE and COFF
sec = P("<8sIIIIIIHHI", b".text", 1000, 0x1000, 1024, 0x400, 0, 0, 0, 0, 0x60000020)
save("m.te", P("<2sHBBHIIQQQ", b"VZ", 0x8664, 1, 11, 0x200, 0x1000, 0x1000, 0, 0, 0) + sec + bytes(0x400 - 0x200 + 40 - 80) + text[:1024])
s2 = P("<8sIIIIIIHHI", b"/4", 0, 0, 300, 100, 0, 0, 0, 0, 0x60000020) + P("<8sIIIIIIHHI", b".data", 0, 0, 50, 400, 0, 0, 0, 0, 0x60000020)
strs = b"long_section_name\0"
save("o.obj", P("<HHIIIHH", 0x8664, 2, 0, 450, 1, 0, 0) + s2 + text[:350] + b"sym".ljust(18, b"\1") + P("<I", 4 + len(strs)) + strs)

# ---- SquashFS 1 to 3
class Sq:
    def __init__(s, ver, be): s.v, s.e = ver, ">" if be else "<"; s.be = be
    def p(s, f, *a): return P(s.e + f, *a)
    def meta(s, b):
        o, pos = b"", {}
        for i in range(0, len(b), 8192):
            pos[i] = len(o)
            z = zlib.compress(b[i:i + 8192])
            o += s.p("H", len(z)) + z if len(z) < len(b[i:i + 8192]) else s.p("H", len(b[i:i + 8192]) | 0x8000) + b[i:i + 8192]
        return o, pos
    def base(s, t, mode, u=0, g=0):
        w = t << 12 | mode if s.be else t | mode << 4
        if s.v == 1: return s.p("H", w) + bytes([u << 4 | g if s.be else u | g << 4])
        return s.p("H", w) + bytes([u, g])
    def build(s, files):
        bs, v = 131072 if s.v > 1 else 32768, s.v
        data, frag, frs = bytearray(0x77 if v == 3 else 0x3F if v == 2 else 0x33), b"", []
        ino, names = [], []
        for n, c in files:
            start = len(data); sizes = []
            if n.endswith("@"):
                b = c
                if v == 3: i = s.base(3, 0o777) + s.p("III", 5, 1, 1) + s.p("H", len(b)) + b
                elif v == 2: i = s.base(3, 0o777) + s.p("H", len(b)) + b
                else: i = s.base(3, 0o777) + s.p("H", len(b)) + b
                ino.append((3, i)); names.append(n[:-1]); continue
            full = len(c) if v == 1 else len(c) // bs * bs
            for k in range(0, full, bs):
                z = zlib.compress(c[k:k + bs]); raw = len(z) >= len(c[k:k + bs])
                z = c[k:k + bs] if raw else z
                sizes.append(len(z) | (raw << (15 if v == 1 else 24))); data += z
            f, fo = 0xFFFFFFFF, 0
            if full < len(c): f, fo = 0, len(frag); frag += c[full:]
            if v == 1: i = s.base(2, 0o644) + s.p("III", 1700000000, start, len(c)) + b"".join(s.p("H", x) for x in sizes)
            elif v == 2: i = s.base(2, 0o644) + s.p("IIIII", 1700000000, start, f, fo, len(c)) + b"".join(s.p("I", x) for x in sizes)
            else: i = s.base(2, 0o644) + s.p("II", 1700000000, 5) + s.p("QIII", start, f, fo, len(c)) + b"".join(s.p("I", x) for x in sizes)
            ino.append((2, i)); names.append(n)
        fr = None
        if frag:
            z = zlib.compress(frag); fr = (len(data), len(z)); data += z
        def direc(ents):
            o = b""
            for (blk, off, t, n) in ents:
                b = n.encode()
                if v == 3: o += bytes([0]) + s.p("II", blk, 1)
                else: o += s.p("I", 0 << 24 | blk if s.be else 0 | blk << 8)
                o += s.p("H", off << 3 | t if s.be else off | t << 13) + bytes([len(b) - 1]) + (s.p("H", 0) if v == 3 else b"") + b
            return o
        def dnode(size, blk, off):
            sz = size + (3 if v == 3 else 0)
            w = sz << 13 | off if s.be else sz | off << 19
            sb = blk if s.be else blk << 8
            if v == 3: return s.base(1, 0o755) + s.p("III", 1700000000, 9, 2) + s.p("II", w, blk) + s.p("I", 0)
            if v == 2: return s.base(1, 0o755) + s.p("II", w, 1700000000)[:7] + s.p("I", blk | (1700000000 & 255) << 24 if s.be else sb | 0x65) if False else s.base(1, 0o755) + s.p("I", w) + (s.p("I", 1700000000) + s.p("I", blk)[1:] if s.be else s.p("I", 1700000000) + s.p("I", blk)[:3])
            return s.base(1, 0o755) + s.p("I", w) + (s.p("I", 1700000000) + s.p("I", blk)[1:] if s.be else s.p("I", 1700000000) + s.p("I", blk)[:3])
        # All inodes fit one metadata block: files, folder "sub", root.
        off, at = [], 0
        for t, i in ino: off.append(at); at += len(i)
        k = len(ino) // 2
        sub = direc([(0, off[j], ino[j][0], names[j]) for j in range(k)])
        si = dnode(len(sub), 0, 0)
        root = direc([(0, off[j], ino[j][0], names[j]) for j in range(k, len(ino))] + [(0, at, 1, "sub")])
        ri = dnode(len(root), 0, len(sub))
        inodes = b"".join(i for _, i in ino) + si + ri
        assert len(inodes) < 8192 and len(sub + root) < 8192
        rootpos = at + len(si)
        itab = len(data); data += s.meta(inodes)[0]
        dtab = len(data); data += s.meta(sub + root)[0]
        ftab = len(data); nf = 0
        if fr:
            m = len(data); nf = 1
            data += s.meta(s.p("QII", fr[0], fr[1], 0) if v == 3 else s.p("II", *fr))[0]
            ftab = len(data); data += s.p("Q", m) if v == 3 else s.p("I", m)
        ut = len(data); data += s.p("I", 1000); gt = len(data); data += s.p("I", 100)
        if v == 1: ftab = ut
        n = len(data); lg = bs.bit_length() - 1
        w = lambda o, b: data.__setitem__(slice(o, o + len(b)), b)
        w(0, s.p("I", 0x73717368)); w(4, s.p("I", len(ino) + 2))
        w(8, s.p("IIIII", n & 0xFFFFFFFF, ut, gt, itab, dtab)); w(0x1C, s.p("HHHH", v, 0, bs & 0xFFFF, lg)); w(0x24, bytes([0, 1, 1]))
        w(0x27, s.p("I", 1700000000)); w(0x2B, s.p("Q", rootpos))
        if v > 1: w(0x33, s.p("III", bs, nf, ftab))
        if v == 3: w(0x3F, s.p("QQQQQQQ", n, ut, gt, itab, dtab, ftab, 0xFFFFFFFFFFFFFFFF))
        return pad(bytes(data), 4096)
files = [("a.txt", text[:180000]), ("b.bin", bytes(range(256)) * 512), ("link@", b"a.txt"), ("small", b"hello\n"), ("z.txt", text[:20000]), ("zero", b"x" * 131072)]
for ver in (1, 2, 3):
    for be in (0, 1): save("sq%d%s.sqfs" % (ver, "be" if be else "le"), Sq(ver, be).build(files))
