#!/usr/bin/env python3
"""Writes a small .chm and .hxs with a "compressed" (stored LZX) section.
usage: mk_help.py <folder>"""
import struct, sys, uuid
P = struct.pack
def enc(n):
    o = [n & 127]; n >>= 7
    while n: o.append(n & 127 | 128); n >>= 7
    return bytes(reversed(o))
def lzx(d):
    out, off = b"", []
    d += bytes(-len(d) % 32768)
    for i in range(0, len(d), 32768):
        off.append(len(out))
        v = (0b0011 << 24 | 32768) << 4
        out += P("<HH", v >> 16, v & 0xFFFF) + P("<III", 1, 1, 1) + d[i:i + 32768]
    return out, off
def content(guid, ver):
    files = [("/index.html", b"<html>" + b"help me\n" * 6000), ("/img/a.txt", b"abc"), ("/plain.txt", b"stored")]
    comp = files[0][1] + files[1][1]
    z, off = lzx(comp)
    size = len(comp)
    rt = P("<IIII", ver, len(off) + 1, 8, 40) + P("<QQQ", size, len(z), 32768) + b"".join(P("<Q", x) for x in off + [len(z)])
    ns = b"".join(P("<H", len(n)) + n.encode("utf-16le") + b"\0\0" for n in ("Uncompressed", "MSCompressed"))
    pre = "::DataSpace/Storage/MSCompressed/"
    g = "{" + guid.upper() + "}"
    st = [("::DataSpace/NameList", P("<HH", len(ns) // 2 + 2, 2) + ns), (pre + "ControlData", P("<I4sIIIII", 6, b"LZXC", ver, 1, 1, 0, 0)), (pre + "SpanInfo", P("<Q", size)),
          (pre + "Transform/List", uuid.UUID(guid).bytes_le), (pre + "Transform/" + g + "/InstanceData/ResetTable", rt), (pre + "Content", z), files[2]]
    ent, blob = [("/", 0, 0, 0), ("/img/", 0, 0, 0)], b""
    for n, d in st: ent.append((n, 0, len(blob), len(d))); blob += d
    at = 0
    for n, d in files[:2]: ent.append((n, 1, at, len(d))); at += len(d)
    ent.sort(key=lambda e: e[0].lower())
    return ent, blob, b"".join(enc(len(n)) + n.encode() + enc(s) + enc(o) + enc(l) for n, s, o, l in ent)
ent, blob, lst = content("7FC28940-9D31-11D0-9B27-00A0C91E9C7C", 2)
CS = 4096
q = CS - 20 - len(lst)
chunk = b"PMGL" + P("<IIii", q, 0, -1, -1) + lst + bytes(q - 2) + P("<H", len(ent))
itsp = b"ITSP" + P("<IIIIIIiIIiI", 1, 0x54, 10, CS, 2, 1, -1, 0, 0, -1, 1) + P("<I", 0x409) + uuid.UUID("5D02926A-212E-11D0-9DF9-00A0C922E6EC").bytes_le + P("<Iiii", 0x54, -1, -1, -1)
base = 0x60 + 0x18 + len(itsp) + CS
g = uuid.UUID("7C01FD10-7BAA-11D0-9E0C-00A0C922E6EC").bytes_le + uuid.UUID("7C01FD11-7BAA-11D0-9E0C-00A0C922E6EC").bytes_le
h = b"ITSF" + P("<IIIII", 3, 0x60, 1, 0, 0x409) + g + P("<QQQQQ", 0x60, 0x18, 0x78, len(itsp) + CS, base)
open(sys.argv[1] + "/t.chm", "wb").write(h + P("<IIQII", 0x1FE, 0, base + len(blob), 0, 0) + itsp + chunk + blob)
ent, blob, lst = content("0A9007C6-4076-11D3-8789-0000F8105754", 3)
CS = 8192
q = CS - 48 - len(lst)
chunk = b"AOLL" + P("<IQqqQII", q, 0, -1, -1, 0, 1, 0) + lst + bytes(q - 2) + P("<H", len(ent))
caol = b"CAOL" + P("<IIHHIIIIIIII", 2, 0x50, 0, 0, 0, CS, 512, 0x100000, 0x20000, 0, 0, 0) + b"ITSF" + P("<III", 4, 0x20, 1)
post = P("<IIqQQQIIIIQQqQQQIIIIQQIIQ", 2, 0x98, -1, 0, 0, 0, CS, 2, 0, 1, 0, len(ent), -1, 0, 0, 0, 512, 2, 0, 1, 1, 1, 0x100000, 0x20000, 0)
assert len(post) == 0x98, len(post)
s0 = 0x28 + 80 + len(post) + 0x50
s1 = s0 + 0x18
dirs = b"IFCM" + P("<IIIiiII", 1, CS, 0x100000, -1, -1, 1, 0) + chunk
base = s1 + len(dirs)
caol += P("<QII", base, 0, 0x409)
tab = P("<QQQQQQQQQQ", s0, 0x18, s1, len(dirs), base, 0, base, 0, base, 0)
h = b"ITOLITLS" + P("<IIII", 1, 0x28, 5, len(post) + 0x50) + uuid.UUID("0A9007C1-4076-11D3-8789-0000F8105754").bytes_le
open(sys.argv[1] + "/t.hxs", "wb").write(h + tab + post + caol + P("<IIQII", 0x1FE, 0, base + len(blob), 0, 0) + dirs + blob)
