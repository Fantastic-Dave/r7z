#!/usr/bin/env python3
"""Writes classic Macintosh, Korean and CP/M archives, each next to a folder
<name>.d with what must come out. usage: mk_mac.py <folder>"""
import binascii, bz2, os, struct, sys, zlib
P = struct.pack
out = sys.argv[1]; os.makedirs(out, exist_ok=True)
def save(n, b, want):
    open(os.path.join(out, n), "wb").write(b)
    for k, v in want.items():
        p = os.path.join(out, n + ".d", k); os.makedirs(os.path.dirname(p), exist_ok=True); open(p, "wb").write(v)
text = b"".join(b"line %d aaaaaaaaaaaaaaaaaaaa\n" % i for i in range(3000)); res = bytes(range(256)) * 5 + bytes(700)
def crc16(b, c=0):
    for x in b:
        c ^= x
        for _ in range(8): c = c >> 1 ^ (0xA001 if c & 1 else 0)
    return c
def ccitt(b): return binascii.crc_hqx(b, 0)
def rle90(b):
    o = bytearray(); i = 0
    while i < len(b):
        n = 1
        while i + n < len(b) and n < 255 and b[i + n] == b[i]: n += 1
        o += b"\x90\0" if b[i] == 0x90 else b[i:i + 1]
        if n > 3: o += bytes([0x90, n]); i += n
        else: i += 1
    return bytes(o)
class Bits:
    def __init__(s): s.v = []
    def w(s, v, n): s.v += [v >> i & 1 for i in range(n - 1, -1, -1)]
    def done(s): v = s.v + [0] * (-len(s.v) % 8); return bytes(int("".join(map(str, v[i:i + 8])), 2) for i in range(0, len(v), 8))
def huff(b):
    import heapq, collections
    h = [(n, c, c) for c, n in collections.Counter(b).items()]; heapq.heapify(h); k = 256
    while len(h) > 1: a, c = heapq.heappop(h), heapq.heappop(h); heapq.heappush(h, (a[0] + c[0], k, (a[2], c[2]))); k += 1
    bits = Bits(); code = {}
    def tree(t, p):
        if isinstance(t, int): bits.w(1, 1); bits.w(t, 8); code[t] = p
        else: bits.w(0, 1); tree(t[0], p + [0]); tree(t[1], p + [1])
    tree(h[0][2], [])
    for x in b: bits.v += code[x]
    return bits.done()
def lzw(b):
    if not b: return b""
    acc = n = 0; o = bytearray(); tab = {bytes([i]): i for i in range(256)}; nx = 257; w = b""; bw = 9
    def put(c):
        nonlocal acc, n
        acc |= c << n; n += bw
        while n >= 8: o.append(acc & 255); acc >>= 8; n -= 8
    for x in b:
        y = w + bytes([x])
        if y in tab: w = y; continue
        put(tab[w])
        if nx < 1 << 14:
            tab[y] = nx; nx += 1
            if nx > 1 << bw and bw < 14: bw += 1
        w = bytes([x])
    put(tab[w]); o.append(acc & 255); return bytes(o)
packs = {0: lambda b: b, 1: rle90, 2: lzw, 3: huff}
def sit(files):
    b = b""
    for name, m, d, r in files:
        if m > 15: h = bytes([m, m, len(name)]) + name.ljust(63, b"\0"); pd = pr = b""
        else: pd, pr = packs[m](d), packs[m](r); h = bytes([m, m, len(name)]) + name.ljust(63, b"\0")
        h = h + b"TEXTttxt" + P(">HII", 0, 3000000000, 3000000100) + P(">IIIIHH", len(r), len(d), len(pr), len(pd), crc16(r), crc16(d)) + bytes(6)
        b += h + P(">H", crc16(h)) + pr + pd
    return b"SIT!" + P(">HI", len(files), len(b) + 22) + b"rLau\x01\0" + P(">IH", 22, 0) + b
save("old.sit", sit([(b"plain", 0, text, b""), (b"d\x8ar", 32, b"", b""), (b"rle", 1, res, res), (b"lzw", 2, text, b""), (b"huff", 3, text, res), (b"", 33, b"", b""), (b"last", 0, b"x", b"")]),
     {"plain": text, "därDIR": b""} if 0 else {"plain": text, "d\u00e4r/rle": res, "d\u00e4r/rle:rsrc": res, "d\u00e4r/lzw": text, "d\u00e4r/huff": text, "d\u00e4r/huff:rsrc": res, "last": b"x"})

# Compact Pro: run length only, and Huffman with the literals alone
def cptrle(b):
    o = bytearray(); i = 0
    while i < len(b):
        n = 1
        while i + n < len(b) and n < 255 and b[i + n] == b[i]: n += 1
        assert b[i] != 0x81
        o.append(b[i])
        if n > 4: o += bytes([0x81, 0x82, n]); i += n
        else: i += 1
    return bytes(o)
def cptlzh(b):
    bits = Bits()
    for i in range(0, len(b), 0x1fff0 // 2):
        c = b[i:i + 0x1fff0 // 2]
        if i: bits.w(0, -len(bits.v) % 8); bits.w(0, 24 if (len(bits.v) // 8 - st) & 1 else 16)
        bits.w(128, 8)
        for _ in range(128): bits.w(0x88, 8)
        bits.w(1, 8); bits.w(0x11, 8); bits.w(1, 8); bits.w(0x11, 8); st = len(bits.v) // 8
        for x in c: bits.w(1, 1); bits.w(x, 8)
    return bits.done()
def cpt(files):
    body = b"\1\1\0\0\0\0\0\0"; d = b""
    for name, lz, dat, r in files:
        if dat is None: d += bytes([len(name) | 128]) + name + P(">H", lz); continue
        pr, pd = cptrle(r), cptrle(dat)
        if lz: pr, pd = cptlzh(pr), cptlzh(pd)
        d += bytes([len(name)]) + name + P(">BIIIIIHIHIIII", 1, len(body), 0, 0, 3000000000, 3000000100, 0, zlib.crc32(r + dat) ^ 0xffffffff, 6 if lz else 0, len(r), len(dat), len(pr), len(pd))
        body += pr + pd
    d = P(">HB", len(files), 0) + d
    return body[:4] + P(">I", len(body)) + body[8:] + P(">I", zlib.crc32(d) ^ 0xffffffff) + d
r2 = bytes(range(128)) * 4 + bytes(300)
save("a.cpt", cpt([(b"one", 0, text, b""), (b"dir", 2, None, b""), (b"two", 1, text, r2), (b"three", 0, r2, b"")]), {"one": text, "dir/two": text, "dir/two:rsrc": r2, "dir/three": r2})

# BinHex around a StuffIt archive, MacBinary, AppleSingle
def hqx(name, d, r):
    h = bytes([len(name)]) + name + b"\0SIT!SIT!" + P(">HII", 0, len(d), len(r))
    b = rle90(h + P(">H", ccitt(h)) + d + P(">H", ccitt(d)) + r + P(">H", ccitt(r)))
    al = b"!\"#$%&'()*+,-012345689@ABCDEFGHIJKLMNPQRSTUVXYZ[`abcdefhijklmpqr"
    v = int.from_bytes(b + bytes(-len(b) % 3), "big"); n = (len(b) + 2) // 3 * 4
    s = bytes(al[v >> 6 * (n - 1 - i) & 63] for i in range(n)); s = b":" + s + b":"
    return b"From someone\n\n(This file must be converted with BinHex 4.0)\n\n" + b"\n".join(s[i:i + 64] for i in range(0, len(s), 64)) + b"\n"
save("t.hqx", hqx(b"note", b"some text \x90\x90 end" * 30, res), {"note": b"some text \x90\x90 end" * 30, "note:rsrc": res})
def macbin(name, d, r):
    h = bytes([0, len(name)]) + name.ljust(63, b"\0") + b"TEXTttxt" + bytes(10) + P(">IIII", len(d), len(r), 3000000000, 3000000100)
    h = h.ljust(122, b"\0") + b"\x81\x81"; h += P(">H", ccitt(h)) + b"\0\0"
    pad = lambda x: x + bytes(-len(x) % 128)
    return h + pad(d) + pad(r)
save("m.bin", macbin(b"mac file", text, res), {"mac file": text, "mac file:rsrc": res})
e = [(3, b"single"), (1, text), (2, res)]; o = 26 + 12 * len(e); t = b""
for k, d in e: t += P(">III", k, o, len(d)); o += len(d)
save("s.as", P(">II", 0x51600, 0x20000) + bytes(16) + P(">H", len(e)) + t + b"".join(d for _, d in e), {"single": text, "single:rsrc": res})
# PackIt, stored
def pit(name, d, r):
    h = bytes([len(name)]) + name.ljust(63, b"\0") + b"TEXTttxt" + P(">HHIIII", 0, 0, len(d), len(r), 3000000000, 3000000100)
    return b"PMag" + h + P(">H", ccitt(h)) + d + r + P(">H", ccitt(d + r))
save("p.pit", pit(b"one", text, b"") + pit(b"two", b"abc", res) + b"PEnd", {"one": text, "two": b"abc", "two:rsrc": res})

# ALZip
def alz(files):
    b = b"ALZ\1\x0a\0\0\0"
    for n, m, d in files:
        c = zlib.compressobj(9, zlib.DEFLATED, -15)
        p = d if m == 0 else bz2.compress(d) if m == 1 else c.compress(d) + c.flush()
        n = n.encode("euc-kr"); b += b"BLZ\1" + P("<HBIBB", len(n), 0x20, 0x21212121 & 0x5fffffff, 0x40, 0) + P("<BBIII", m, 0, zlib.crc32(d), len(p), len(d)) + n + p
    return b + b"CLZ\1" + bytes(8) + b"CLZ\2"
save("k.alz", alz([("s.txt", 0, text), ("d.txt", 2, text)]), {"s.txt": text, "d.txt": text})

# EGG with one stored and one deflated file
def egg(files):
    b = b"EGGA\0\1" + P("<III", 1234, 0, 0x08E28222)
    for i, (n, m, d) in enumerate(files):
        c = zlib.compressobj(9, zlib.DEFLATED, -15); p = d if m == 0 else c.compress(d) + c.flush(); n = n.encode()
        b += P("<IIQ", 0x0A8590E3, i, len(d)) + P("<IBH", 0x0A8591AC, 0, len(n)) + n + P("<I", 0x08E28222)
        b += P("<IBBIII", 0x02B50C13, m, 0, len(d), len(p), zlib.crc32(d)) + P("<I", 0x08E28222) + p
    return b + P("<I", 0x08E28222)
save("e.egg", egg([("한글.txt", 0, text), ("dir/b.txt", 1, text)]), {"한글.txt": text, "dir/b.txt": text})

# CP/M library
fs = [(b"READ    ME ", text[:500]), (b"PROG    COM", res[:1000])]; at = 1; d = b"\0" + b" " * 11 + P("<HHH", 0, 1, 0) + bytes(14); body = b""
for n, x in fs:
    k = -(-len(x) // 128); d += b"\0" + n + P("<HHHHHHH", at, k, ccitt(x + bytes(-len(x) % 128)), 100, 100, 0x6000, 0x6000) + bytes([k * 128 - len(x)]) + bytes(5); body += x + bytes(-len(x) % 128); at += k
save("c.lbr", d.ljust(128, b"\xff") + body, {"READ.ME": text[:500], "PROG.COM": res[:1000]})
uu = b"begin 644 u.bin\n" + b"".join(binascii.b2a_uu(res[i:i + 45]) for i in range(0, len(res), 45)) + b"`\nend\n"
save("u.uue", uu, {"u.bin": res})
def xx(b):
    al = b"+-0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz"; o = b"begin 644 x.bin\n"
    for i in range(0, len(b), 45):
        c = b[i:i + 45]; o += bytes([al[len(c)]]); c += bytes(-len(c) % 3)
        for k in range(0, len(c), 3): v = int.from_bytes(c[k:k + 3], "big"); o += bytes(al[v >> s & 63] for s in (18, 12, 6, 0))
        o += b"\n"
    return o + b"+\nend\n"
save("x.xxe", b"Some mail text\n\n" + xx(res) + b"\n" + uu, {"x.bin": res, "u.bin": res})
def yenc(name, parts, size):
    o = b"text before\r\n"
    for i, (at, d) in enumerate(parts):
        o += b"=ybegin part=%d line=128 size=%d name=%s\r\n=ypart begin=%d end=%d\r\n" % (i + 1, size, name, at + 1, at + len(d))
        l = b""
        for x in d:
            c = (x + 42) & 255
            l += bytes([61, (c + 64) & 255]) if c in (0, 10, 13, 61) or c == 46 and not l else bytes([c])
            if len(l) >= 128: o += l + b"\r\n"; l = b""
        o += l + b"\r\n=yend size=%d part=%d pcrc32=%08x\r\n" % (len(d), i + 1, zlib.crc32(d))
    return o
save("y.yenc", yenc(b"two parts.bin", [(5000, text[5000:9000]), (0, text[:5000])], 9000), {"two parts.bin": text[:9000]})
