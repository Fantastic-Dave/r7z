#!/usr/bin/env python3
"""Turns a dynamic VHDX from qemu-img into a differencing pair.
usage: mk_vhdx.py <base.vhdx> <child.vhdx> <expected.img> (all in one folder)"""
import struct, sys, uuid
b = bytearray(open(sys.argv[1], "rb").read())
G = lambda s: uuid.UUID(s).bytes_le
r = 0x30000
reg = {b[r + 16 + i * 32:r + 32 + i * 32].hex(): struct.unpack_from("<QI", b, r + 32 + i * 32) for i in range(struct.unpack_from("<I", b, r + 8)[0])}
bat = reg[G("2DC27766-F623-4200-9D64-115E9BFD4A08").hex()][0]; meta = reg[G("8B7CA206-4790-4B9A-B8FE-575F050F886E").hex()][0]
n = struct.unpack_from("<H", b, meta + 10)[0]
ents = {bytes(b[meta + 32 + i * 32:meta + 48 + i * 32]): (i, *struct.unpack_from("<II", b, meta + 48 + i * 32)) for i in range(n)}
fp = ents[G("CAA16737-FA36-4D43-B3B6-33F0AA44E76B")]
bs = struct.unpack_from("<I", b, meta + fp[1])[0]
struct.pack_into("<I", b, meta + fp[1] + 4, 2)
size = struct.unpack_from("<Q", b, meta + ents[G("2FA54224-CD1B-4876-B211-5DBED83BF4B8")][1])[0]
kv = [("parent_linkage", "{x}"), ("relative_path", ".\\" + sys.argv[1].rsplit("/", 1)[-1])]
loc = bytearray(G("B04AEFB7-D19E-4A81-B789-25B8E9445913") + struct.pack("<HH", 0, len(kv)))
data, off = b"", 20 + 12 * len(kv)
for k, v in kv:
    k, v = k.encode("utf-16le"), v.encode("utf-16le")
    loc += struct.pack("<IIHH", off, off + len(k), len(k), len(v)); data += k + v; off += len(k) + len(v)
loc += data
at = 0x18000
b[meta + at:meta + at + len(loc)] = loc
b[meta + 32 + n * 32:meta + 64 + n * 32] = G("A8D35F2D-B30B-454D-ABF7-D3D84834AB0C") + struct.pack("<IIII", at, len(loc), 4, 0)
struct.pack_into("<H", b, meta + 10, n + 1)
# Block 0: partly present (every third sector). Block 1: zero. Rest: parent.
ratio = (1 << 23) * 512 // bs
blocks = -(-size // bs)
b += bytes(-len(b) % (1 << 20))
bm, blk = len(b), len(b) + (1 << 20)
mapb, new = bytearray(1 << 20), bytearray(bs)
exp = bytearray(open(sys.argv[3], "rb").read())
for s in range(0, bs // 512, 3):
    mapb[s // 8] |= 1 << s % 8
    new[s * 512:s * 512 + 512] = exp[s * 512:s * 512 + 512] = b"child %06d" % s + bytes(500)
exp[bs:2 * bs] = bytes(bs)
for i in range(blocks + blocks // ratio + 1): struct.pack_into("<Q", b, bat + i * 8, 0)
struct.pack_into("<Q", b, bat, blk | 7); struct.pack_into("<Q", b, bat + 8, 2)
struct.pack_into("<Q", b, bat + ratio * 8, bm | 6)
open(sys.argv[2], "wb").write(bytes(b) + mapb + new); open(sys.argv[3], "wb").write(exp)
