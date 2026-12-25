#!/usr/bin/env python3
"""Writes disc images of many kinds around one ISO image, each next to a
folder <name>.d with what must come out. usage: mk_disc.py <iso> <folder>
The names of the ISO's own files must be given in <iso>.d"""
import os, shutil, struct, subprocess, sys, zlib
P = struct.pack
iso = open(sys.argv[1], "rb").read(); src = sys.argv[1] + ".d"; out = sys.argv[2]
os.makedirs(out, exist_ok=True)
iso += bytes(-len(iso) % 2048); n = len(iso) // 2048
import math, array
pcm = array.array("h", [int(9000 * math.sin(i / 9)) for i in range(588 * 2 * 40)]).tobytes(); an = len(pcm) // 2352
def wav(d): return b"RIFF" + P("<I", len(d) + 36) + b"WAVEfmt \x10\0\0\0\1\0\2\0" + P("<IIHH", 44100, 176400, 4, 16) + b"data" + P("<I", len(d)) + d
f = [0] * 256; b_ = [0] * 256; e_ = [0] * 256
for i in range(256):
    j = (i << 1 ^ (0x11D if i & 128 else 0)) & 255; f[i] = j; b_[i ^ j] = i; x = i
    for _ in range(8): x = x >> 1 ^ (0xD8018001 if x & 1 else 0)
    e_[i] = x
def edc(b, e=0):
    for x in b: e = e >> 8 ^ e_[(e ^ x) & 255]
    return e
def ecc(s, major, minor, mul, inc, o):
    for m in range(major):
        i = (m >> 1) * mul + (m & 1); a = b = 0
        for _ in range(minor):
            t = s[12 + i]; i += inc
            if i >= major * minor: i -= major * minor
            a = f[a ^ t]; b ^= t
        a = b_[f[a] ^ b]; s[o + m] = a; s[o + m + major] = a ^ b
bcd = lambda v: v // 10 * 16 + v % 10
def raw(k, mode):
    d = iso[k * 2048:k * 2048 + 2048]; l = k + 150
    s = bytearray(b"\0" + b"\xff" * 10 + b"\0" + bytes([bcd(l // 4500), bcd(l // 75 % 60), bcd(l % 75), mode]))
    if mode == 1: s += d; s += P("<I", edc(s)) + bytes(8 + 276)
    else: s += b"\0\0\x08\0" * 2 + d; s += P("<I", edc(s[16:])) + bytes(276); h = s[12:16]; s[12:16] = bytes(4)
    ecc(s, 86, 24, 2, 86, 0x81C); ecc(s, 52, 43, 86, 88, 0x8C8)
    if mode == 2: s[12:16] = h
    return bytes(s)
r1 = [raw(k, 1) for k in range(n)]; r2 = [raw(k, 2) for k in range(n)]
def want(name, files):
    d = os.path.join(out, name + ".d"); shutil.rmtree(d, True); os.makedirs(d)
    if files is None: shutil.copytree(src, d, dirs_exist_ok=True)
    else:
        for k, v in files.items(): open(os.path.join(d, k), "wb").write(v)
def w(name, b): open(os.path.join(out, name), "wb").write(b)
two = lambda s: {s + " (Track 01).iso": iso, s + " (Track 02).wav": wav(pcm)}
w("raw1.bin", b"".join(r1)); want("raw1.bin", None)
w("raw2.img", b"".join(r2)); want("raw2.img", None)
w("sub.bin", b"".join(s + bytes(96) for s in r1)); want("sub.bin", None)
gap = bytes(2352 * 150); mm = lambda s: "%02d:%02d:%02d" % (s // 4500, s // 75 % 60, s % 75)
w("mix.img0", b"".join(r2) + gap + pcm)
w("mix.cue", ('FILE "mix.img0" BINARY\r\n  TRACK 01 MODE2/2352\r\n    INDEX 01 00:00:00\r\n  TRACK 02 AUDIO\r\n    INDEX 00 %s\r\n    INDEX 01 %s\r\n' % (mm(n), mm(n + 150))).encode()); want("mix.cue", two("mix"))
w("cooked.img0", iso); w("audio.img0", pcm)
w("files.cue", b'FILE "cooked.img0" BINARY\n TRACK 01 MODE1/2048\n INDEX 01 00:00:00\nFILE "audio.img0" BINARY\n TRACK 02 AUDIO\n INDEX 01 00:00:00\n'); want("files.cue", two("files"))
w("one.cue", b'FILE "raw1.bin" BINARY\n TRACK 01 MODE1/2352\n INDEX 01 00:00:00\n'); want("one.cue", None)
w("disc.gdi", b'2\n1 0 4 2352 raw1.bin 0\n2 %d 0 2352 audio.img0 0\n' % (n + 150)); want("disc.gdi", two("disc"))
w("cl.img", b"".join(r1) + pcm)
ent = lambda i, p, c, l: "[Entry %d]\nSession=1\nPoint=0x%02x\nADR=0x01\nControl=0x%02x\nPLBA=%d\n" % (i, p, c, l)
w("cl.ccd", ("[CloneCD]\nVersion=3\n[Disc]\nTocEntries=5\n" + ent(0, 0xA0, 4, 0) + ent(1, 0xA1, 0, 0) + ent(2, 0xA2, 0, n + an) + ent(3, 1, 4, 0) + ent(4, 2, 0, n)).encode()); want("cl.ccd", two("cl"))
def nrg(v2):
    b = b"".join(r1) + pcm; W = ">QQQ" if v2 else ">III"
    ch = lambda i, d: i + P(">I", len(d)) + d
    t = lambda m, a, z: bytes(12) + P(">HBxH", 2352, m, 1) + P(W, a, a, z)
    c = ch(b"CUEX", bytes(16)) + ch(b"DAOX" if v2 else b"DAOI", bytes(20) + b"\1\2" + t(5, 0, n * 2352) + t(7, n * 2352, len(b))) + ch(b"END!", b"")
    return b + c + (b"NER5" + P(">Q", len(b)) if v2 else b"NERO" + P(">I", len(b)))
w("new.nrg", nrg(True)); want("new.nrg", two("new")); w("old.nrg", nrg(False)); want("old.nrg", two("old"))
def cdi():
    t = lambda mode, rd, start, ln: bytes(16) + b"\x05a.bin" + bytes(31) + P("<HII", 2, 150, ln) + P("<I", 0) + bytes(2) + P("<I", mode) + bytes(12) + P("<II", start, ln + 150) + bytes(16) + P("<I", rd) + bytes(4 + 9 + 12 + 4 + 99)
    d = b"\1" + b"\0\2" + bytes(13) + t(2, 1, 0, n) + t(0, 2, n + 300, an) + bytes(15) + bytes(16) + b"\0" + bytes(31) + P("<I", 0x80000006)
    d += P("<I", len(d) + 4)
    return bytes(2336 * 150) + b"".join(s[16:] for s in r2) + gap + pcm + d
w("j.cdi", cdi()); want("j.cdi", two("j"))
def mds():
    h = b"MEDIA DESCRIPTOR\1\3" + P("<HH", 0, 1); h = h.ljust(80, b"\0") + P("<II", 88, 0)
    tb = 88 + 24; ex = tb + 80 * 3; ft = ex + 16; nm = ft + 16
    h += P("<iiHBBHHII", -150, n + an, 1, 3, 1, 1, 2, 0, tb)
    def t(m, p, x, sec, off): return (bytes([m, 0, 0x14, 0, p]) + bytes(7) + P("<IH", x, 2352)).ljust(36, b"\0") + P("<IQII", sec, off, 1, ft) + bytes(24)
    return h + t(0xAA, 0xA0, 0, 0, 0) + t(0xAA, 1, ex, 0, 0) + t(0xA9, 2, ex + 8, n, n * 2352) + P("<IIII", 150, n, 0, an) + P("<IIII", nm, 0, 0, 0) + b"*.mdf\0"
w("al.mds", mds()); shutil.copy(os.path.join(out, "cl.img"), os.path.join(out, "al.mdf")); want("al.mds", two("al"))
def cso(magic, ver, bs, pack, shift):
    idx, body = [], b""; at = (24 + 4 * (len(iso) // bs + (len(iso) % bs > 0) + 1) + (1 << shift) - 1) >> shift << shift; head = at
    for i in range(0, len(iso), bs):
        d = iso[i:i + bs]; p, m = pack(d); idx.append((head + len(body)) >> shift | m << 31); body += p + bytes(-(head + len(body) + len(p)) % (1 << shift))
    idx.append((head + len(body)) >> shift)
    h = magic + P("<IQIBBH", 24, len(iso), bs, ver, shift, 0) + b"".join(P("<I", x) for x in idx)
    return h.ljust(head, b"\0") + body
def defl(d): c = zlib.compressobj(9, zlib.DEFLATED, -15); p = c.compress(d) + c.flush(); return (p, 0) if len(p) < len(d) else (d, 1)
def lz(d):
    # literals and runs of one byte
    o = b""; i = lit = 0
    while i < len(d) - 12:
        k = 0
        while i + 1 + k < len(d) - 5 and d[i + 1 + k] == d[i]: k += 1
        if k > 8:
            L = d[lit:i + 1]; m = k - 4; e = lambda v: b"" if v < 15 else b"\xff" * ((v - 15) // 255) + bytes([(v - 15) % 255])
            o += bytes([min(len(L), 15) << 4 | min(m, 15)]) + e(len(L)) + L + b"\1\0" + e(m); i += k + 1; lit = i
        else: i += 1
    L = d[lit:]; o += bytes([min(len(L), 15) << 4]) + (b"" if len(L) < 15 else b"\xff" * ((len(L) - 15) // 255) + bytes([(len(L) - 15) % 255])) + L
    return (o, 0) if len(o) < len(d) else (d, 1)
def mix(d):
    a, b = defl(d), lz(d)
    if len(b[0]) < min(len(a[0]), len(d)): return b[0], 1
    return (a[0], 0)
w("a.cso", cso(b"CISO", 1, 2048, defl, 0)); want("a.cso", None)
w("b.cso", cso(b"CISO", 1, 16384, defl, 3)); want("b.cso", None)
w("c.zso", cso(b"ZISO", 1, 2048, lz, 2)); want("c.zso", None)
w("d.cso", cso(b"CISO", 2, 2048, mix, 2)); want("d.cso", None)
g = 32768; m = [iso[i:i + g].ljust(g, b"\0") for i in range(0, len(iso), g)]
w("g.ciso", b"CISO" + P("<I", g) + bytes(1 if any(x) else 0 for x in m).ljust(0x7FF8, b"\0") + b"".join(x for x in m if any(x))); want("g.ciso", None)
import bz2
def isz(bs, parts):
    key = lambda b: bytes(x ^ b"\xb6\x8c\xa5\xde"[i & 3] for i, x in enumerate(b)); t = body = b""; k = 0
    for i in range(0, len(iso), bs):
        d = iso[i:i + bs]; k += 1
        if not any(d): t += P("<I", len(d))[:3]; continue
        p, m = (zlib.compress(d), 2) if k & 1 else (b"\0\0\0" + bz2.compress(d)[3:], 3)
        if len(p) >= len(d): p, m = d, 1
        t += P("<I", len(p) | m << 22)[:3]; body += p
    blk = (len(iso) + bs - 1) // bs; so = 48 + len(t) if parts > 1 else 0; do = 48 + len(t) + (24 * (parts + 1) if parts > 1 else 0)
    h = b"IsZ!" + P("<BBIHIBqIIBbIIIB", 48, 1, 7, 2048, n, 0, 0, blk, bs, 3, 0, 48, so, do, 0)
    if parts == 1: return [h + key(t) + body]
    c = len(body) // parts + 1; ch = [body[i:i + c] for i in range(0, len(body), c)]; st = b""
    for i, x in enumerate(ch): st += P("<QIIII", len(x) + (do if i == 0 else 64), 0, 0, do if i == 0 else 64, 0)
    return [h + key(t) + key(st + bytes(24)) + ch[0]] + [h.ljust(64, b"\0") + x for x in ch[1:]]
w("u.isz", isz(65536, 1)[0]); want("u.isz", None)
for i, x in enumerate(isz(65536, 3)): w("v.isz" if i == 0 else "v.i%02d" % i, x)
want("v.isz", None)
def ecm(runs, raw):
    o = b"ECM\0"
    def hd(k, c):
        c -= 1; r = [k | (c & 31) << 2]; c >>= 5
        while c: r[-1] |= 128; r.append(c & 127); c >>= 7
        return bytes(r)
    for k, c, d in runs: o += hd(k, c) + d
    return o + b"\xfc\xff\xff\xff\x3f" + P("<I", edc(raw))
x = b"head" + b"".join(r1) + b"".join(s[16:] for s in r2)
w("x.bin.ecm", ecm([(0, 4, b"head"), (1, n, b"".join(s[12:15] + s[16:2064] for s in r1)), (2, n, b"".join(s[20:24 + 2048] for s in r2))], x)); want("x.bin.ecm", {"x.bin": x})
sh = lambda *a: subprocess.run(a, check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, cwd=out)
if shutil.which("chdman"):
    shutil.copy(sys.argv[1], os.path.join(out, "dvd.img0"))
    sh("chdman", "createcd", "-f", "-i", "files.cue", "-o", "cd.chd"); want("cd.chd", two("cd"))
    sh("chdman", "createcd", "-f", "-i", "mix.cue", "-o", "cd2.chd"); want("cd2.chd", two("cd2"))
    sh("chdman", "createhd", "-f", "-i", "cooked.img0", "-o", "hd.chd", "-c", "none"); want("hd.chd", None)
    for c in ("zlib", "lzma", "huff", "flac", "zstd", "lzma,zlib,huff,flac"):
        k = c.split(",")[0] if "," not in c else "mix"
        try: sh("chdman", "createhd", "-f", "-i", "cooked.img0", "-o", "h%s.chd" % k, "-c", c); want("h%s.chd" % k, None)
        except Exception: print("no", c)
    try: sh("chdman", "createdvd", "-f", "-i", "cooked.img0", "-o", "dvd.chd"); want("dvd.chd", None)
    except Exception: print("no createdvd")
if shutil.which("ewfacquire"):
    for i, c in enumerate(("none", "fast", "best")):
        sh("ewfacquire", "-u", "-q", "-t", "e%d" % i, "-c", "deflate:" + c, "-S", "1MiB" if i == 0 else "1GiB", "-f", "encase%d" % (5 + i if i < 2 else 5), "-D", "about it", "cooked.img0"); want("e%d.E01" % i, None)
