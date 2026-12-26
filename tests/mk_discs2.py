#!/usr/bin/env python3
"""Makes small images of the newer kinds: <name> and <name>.d with its contents.
usage: mk_discs2.py <folder>"""
import hashlib, os, random, struct, sys, zlib, lzma, bz2
from struct import pack as P
random.seed(8); D = sys.argv[1]; os.makedirs(D, exist_ok=True)
def out(name, data, want, more=()):
    open(f"{D}/{name}", "wb").write(data)
    for n, d in more: open(f"{D}/{n}", "wb").write(d)
    for k, v in want.items():
        p = f"{D}/{name}.d/{k}"; os.makedirs(os.path.dirname(p), exist_ok=True); open(p, "wb").write(v)
text = b"".join(b"line %d\n" % (i * i % 977) for i in range(30000)); rnd = random.randbytes
iso = open(sys.argv[2], "rb").read() if len(sys.argv) > 2 else (text + rnd(5000)).ljust(300 * 2048, b"\0")
iso = iso.ljust((len(iso) + 2047) // 2048 * 2048, b"\0"); N = len(iso) // 2048
ch = lambda d, n: [d[i:i + n] for i in range(0, len(d), n)]
wav = lambda p: b"RIFF" + P("<I", len(p) + 36) + b"WAVEfmt " + P("<IHHIIHH", 16, 1, 2, 44100, 176400, 4, 16) + b"data" + P("<I", len(p)) + p
raw_deflate = lambda d: zlib.compress(d, 9)[2:-4]
# PowerISO 1: lengths of three bytes, middle one last
bs = 0x10000; z = [raw_deflate(c) for c in ch(iso, bs)]; z = [a if len(a) < bs else c for a, c in zip(z, ch(iso, bs))]
def daa(sig, ver, tab, data, chunk, f2=bytes(16)):
    h = sig.ljust(16, b"\0") + P("<IIIIIIQQ", 76, ver, data, 1, 0, chunk, len(iso), data + sum(map(len, z))) + f2
    return h + P("<I", zlib.crc32(h)) + tab
t = b"".join(bytes([len(a) >> 16, len(a) & 255, len(a) >> 8 & 255]) for a in z)
out("v1.daa", daa(b"DAA", 0x100, t, 76 + len(t), bs) + b"".join(z), {"v1.iso": iso})
# PowerISO 2: LZMA, a list of bits, scrambled
f = [{"id": lzma.FILTER_LZMA1, "dict_size": 1 << 16, "lc": 3, "lp": 0, "pb": 2}]
z = [lzma.compress(c, lzma.FORMAT_ALONE, filters=f) for c in ch(iso, bs)]; z = [a[:5] + a[13:] for a in z]; z = [a if len(a) < bs else c for a, c in zip(z, ch(iso, bs))]
v = n = 0
for a in z: v |= (len(a) - 5) << n; n += 18; v |= 0 << n; n += 2
t = bytearray(v.to_bytes((n + 7) // 8, "little")); a, c = N >> 8 & 255, N & 255
for i in range(len(t)): t[i] = (t[i] + c) & 255; c = (c + a) & 255
out("v2.daa", daa(b"DAA", 0x110, bytes(t), (76 + len(t)) | 1 << 24, bs >> 14 | 0x8000000, b"\1" + P("<I", 0) + bytes([8 << 3 | 2]) + bytes(10)) + b"".join(z), {"v2.iso": iso})
# MagicISO
b, e = b"", []
for i in range(0, N, 40):
    c = iso[i * 2048:(i + 40) * 2048]; k = 3 if not any(c) else 5; q = zlib.compress(c) if k == 5 else b""
    e.append(P("<QIIII", 64 + len(b), len(q), i, len(c) // 2048, k)); b += q
q = zlib.compress(b"".join(e)); at = 64 + len(b)
out("a.uif", bytes(64) + b + b"blhr" + P("<III", len(q) + 8, 1, len(e)) + q + b"bbis" + P("<IHHHHIIIQI", 64, 1, 8, 0, 0, N, 2048, 0, at, 0) + bytes(24), {"a.iso": iso})
# Easy CD Creator, WinOnCD, cdrdao
pcm = rnd(2352 * 320)
riff = lambda t, d: b"RIFF" + P("<I", len(d) + 4) + t + d
im = riff(b"imag", b""); o1 = len(im); im += riff(b"info", iso); o2 = len(im); im += riff(b"adio", pcm)
ent = lambda t, l, o: b"RIFF" + P("<I", l + 4) + t + P("<I", o) + bytes(6)
im += riff(b"disc", bytes(8) + P("<HHHHHHHH", 16, 1, 2, 0, 16, 0, 2, 0) + P("<9H", 18, 2, 0, 0, 0, 1, 0, 0, 0) + b"".join(P("<HHIHHHHHHHH", 24, 0, n, 0, t, 0, 0, 0, 4, 0, 2048) for n, t in ((N, 1), (320, 0))))
im += riff(b"ofs ", bytes(8) + P("<H", 2) + ent(b"info", len(iso), o1) + ent(b"adio", len(pcm), o2))
out("a.cif", im, {"a (Track 01).iso": iso, "a (Track 02).wav": wav(pcm)})
tr = lambda a, b, o, s, p, m: P("<IIIQI12sBBBBBBH", 44, a, b, o, s, b"", 4, 1, p, 1, m, 0, 0)
h = b"Roxio Image File Format 3.0".ljust(32, b"\0") + P("<HH", 222, 0) + bytes(13) + b"\0" + P("<HIII", 2, 0, 222, 0) + bytes(128) + P("<I", 0)
out("a.c2d", h.ljust(222, b"\0") + tr(0, N - 1, 310, 2048, 1, 1) + tr(N, N + 319, 310 + len(iso), 2352, 2, 0) + iso + pcm, {"a (Track 01).iso": iso, "a (Track 02).wav": wav(pcm)})
sw = bytearray(pcm); sw[::2], sw[1::2] = pcm[1::2], pcm[::2]
out("a.toc", b'CD_ROM\n// Track 1\nTRACK MODE1\nDATAFILE "a_toc.img" %02d:%02d:%02d\nTRACK AUDIO\nFILE "a_toc.img" #%d 0 00:04:20\n' % (N // 4500, N // 75 % 60, N % 75, len(iso)), {"a (Track 01).iso": iso, "a (Track 02).wav": wav(bytes(sw))}, [("a_toc.img", iso + pcm)])
# Floppies and disks
img = (text + rnd(9999))[:737280].ljust(737280, b"\0"); S = 512
out("a.dc42", b"\4disk".ljust(64, b"\0") + P(">IIIIBBH", len(img), 0, 0, 0, 1, 0x22, 0x100) + img, {"a.img": img})
d = b"IMD 1.18: test\r\nhello\x1a"; o = 0
for c in range(80):
    for h in range(2):
        d += bytes([5, c, h, 9, 2]) + bytes([1, 3, 5, 7, 9, 2, 4, 6, 8]); tk = ch(img[o:o + 4608], S); o += 4608
        for s in (1, 3, 5, 7, 9, 2, 4, 6, 8): x = tk[s - 1]; d += bytes([2, x[0]]) if len(set(x)) == 1 else b"\1" + x
out("a.imd", d, {"a.img": img})
tk, off, o = b"", [], 0
for c in range(80):
    for h in range(2):
        off.append(0x2b0 + len(tk))
        for s in range(9): tk += bytes([c, h, s + 1, 2]) + P("<H", 9) + bytes(8) + P("<H", 512) + img[o:o + S]; o += S
out("a.d88", b"disk".ljust(17, b"\0") + bytes(9) + bytes([0, 0x10]) + P("<I", 0x2b0 + len(tk)) + b"".join(P("<I", x) for x in off).ljust(164 * 4, b"\0") + tk, {"a.img": img})
cl = ch(img, 65536); bat, body = [], b""
for c in cl:
    if any(c): bat.append(128 + len(body) // 512); body += c.ljust(65536, b"\0")
    else: bat.append(0)
out("a.hdd", (b"WithoutFreeSpace" + P("<IIIIIII", 2, 16, 45, 128, len(cl), len(img) // 512, 0)).ljust(64, b"\0") + b"".join(P("<I", x) for x in bat).ljust(65536 - 64, b"\0") + body, {"a.img": img})
cl = ch(img, 4096); l2, body = b"", b""
for c in cl:
    if any(c): l2 += P("<Q", 4096 * 3 + len(body)); body += c
    else: l2 += P("<Q", 0)
out("a.qed", (b"QED\0" + P("<IIIQQQQQ", 4096, 1, 1, 0, 0, 0, 4096, len(img))).ljust(4096, b"\0") + P("<Q", 8192).ljust(4096, b"\0") + l2.ljust(4096, b"\0") + body, {"a.img": img})
# GameCube disc
def gc(shift, first):
    files = [("opening.bnr", text[:3000]), ("audio/a.adp", rnd(40000)), ("audio/x/b.txt", text[:777])]
    st = b"\0"; nm = {}
    for n in ("opening.bnr", "audio", "a.adp", "x", "b.txt"): nm[n] = len(st); st += n.encode() + b"\0"
    F = 0x4000; o = 0x8000; body = {}; w = lambda n, a, b, d=0: P(">III", nm.get(n, 0) | d << 24, a, b)
    for n, d in files: body[n] = o; o = (o + len(d) + 0x7fff) // 0x8000 * 0x8000
    fst = P(">III", 1 << 24, 0, 6) + w("opening.bnr", body["opening.bnr"] >> shift, 3000) + w("audio", 0, 6, 1) + w("a.adp", body["audio/a.adp"] >> shift, 40000) + w("x", 2, 6, 1) + w("b.txt", body["audio/x/b.txt"] >> shift, 777) + st
    m = bytearray(o); dol = P(">18I", 0x100, *[0] * 17) + P(">18I", *[0] * 18) + P(">18I", 0x900, *[0] * 17); dol = dol.ljust(0x100, b"\0") + rnd(0x900)
    m[:6] = b"GTST01"; m[0x18:0x20] = P(">II", *((0x5d1c9ea3, 0) if shift else (0, 0xc2339f3d))); m[0x20:0x24] = b"Test"
    m[0x420:0x42c] = P(">III", 0x3000 >> shift, F >> shift, len(fst) + 3 >> 2 << 2 if not shift else (len(fst) + 3) // 4)
    m[0x2440:0x2460] = b"2004/01/01".ljust(20, b"\0") + P(">II", 0x200, 0) + bytes(4); m[0x3000:0x3000 + len(dol)] = dol; m[F:F + len(fst)] = fst
    for n, d in files: m[body[n]:body[n] + len(d)] = d
    q = {"files/" + n: d for n, d in files}; m = bytes(m); L = (len(fst) + 3) // 4 * 4
    q.update({"sys/boot.bin": m[:0x440], "sys/bi2.bin": m[0x440:0x2440], "sys/apploader.img": m[0x2440:0x2660], "sys/main.dol": dol, "sys/fst.bin": m[F:F + L]})
    return m, q
disc, want = gc(0, 0); out("a.gcm", disc, want)
big = disc + bytes(3 << 20) + rnd(1 << 20); Z = 1 << 21
# WBFS with 2 MB blocks
c = [x.ljust(Z, b"\0") for x in ch(big, Z)]; nb = -(-143432 * 2 * 0x8000 // Z); inf = big[:0x100]; tab = b""; body = b""
for x in c:
    if any(x): tab += P(">H", 1 + len(body) // Z); body += x
    else: tab += b"\0\0"
open(f"{D}/a.wbfs", "wb").write(((b"WBFS" + P(">I", 9999) + bytes([9, 21, 1, 0]) + b"\1").ljust(512, b"\0") + inf + tab.ljust(nb * 2, b"\0")).ljust(Z, b"\0") + body)
open(f"{D}/a.wbfs.head", "wb").write(big)
# WIA and RVZ; the Wii disc with one partition, hashed and locked as on a real one
from cryptography.hazmat.primitives.ciphers import Cipher, algorithms, modes
sha = lambda b: hashlib.sha1(b).digest(); enc = lambda k, iv, d: Cipher(algorithms.AES(k), modes.CBC(iv)).encryptor().update(d)
def wii(key, common, odd):
    inner, q = gc(2, 0); n = -(-len(inner) // 0x7c00); inner = inner.ljust(n * 0x7c00, b"\0"); s = ch(inner, 0x7c00); H = []
    for g in range(0, n, 64):
        G = s[g:g + 64] + [bytes(0x7c00)] * (64 - len(s[g:g + 64])); h0 = [b"".join(sha(x[i:i + 1024]) for i in range(0, 0x7c00, 1024)) for x in G]
        h1 = [b"".join(sha(x) for x in h0[i // 8 * 8:i // 8 * 8 + 8]) for i in range(64)]; h2 = b"".join(sha(h1[i]) for i in range(0, 64, 8))
        H += [(h0[i] + bytes(20) + h1[i] + bytes(32) + h2 + bytes(32)) for i in range(len(s[g:g + 64]))]
    if odd: H[3] = H[3][:40] + bytes(20) + H[3][60:]
    p = b""
    for h, d in zip(H, s): e = enc(key, bytes(16), h); p += e + enc(key, e[0x3d0:0x3e0], d)
    tid = b"\0\1\0\0TEST"; hd = bytearray(0x20000); hd[0x1bf:0x1cf] = enc(common, tid + bytes(8), key); hd[0x1dc:0x1e4] = tid; hd[0x2b8:0x2c0] = P(">II", 0x20000 >> 2, len(p) >> 2)
    top = bytearray(0x50000); top[:6] = b"RTST01"; top[0x18:0x1c] = P(">I", 0x5d1c9ea3); top[0x20:0x24] = b"Test"; top[0x40000:0x40008] = P(">II", 1, 0x40020 >> 2); top[0x40020:0x40028] = P(">II", 0x50000 >> 2, 0)
    return bytes(top) + bytes(hd) + p, inner, n, {"DATA/" + k: v for k, v in q.items()}
key, common = rnd(16), rnd(16); os.makedirs(D + "/home/keys", exist_ok=True); open(D + "/home/keys/wii-common-key.bin", "wb").write(common)
W, inner, n, q = wii(key, common, False); out("w.iso", W, q); W, inner, n, _ = wii(key, common, True)
def pack(rvz, comp, chunk, junk=False):
    f = {0: lambda d: d, 2: bz2.compress, 3: lambda d: lzma.compress(d, lzma.FORMAT_RAW, filters=[{"id": lzma.FILTER_LZMA1, "dict_size": 1 << 20}]), 4: lambda d: lzma.compress(d, lzma.FORMAT_RAW, filters=[{"id": lzma.FILTER_LZMA2, "dict_size": 1 << 20}])}
    if comp == 5: import zstandard; f[5] = zstandard.ZstdCompressor().compress
    f = f[comp]; pr = {3: b"\x5d" + P("<I", 1 << 20), 4: bytes([16])}.get(comp, b""); body = b""; G = []; B0 = 0x1000
    def group(d, ex=None):
        nonlocal body
        if not any(d) and not ex or not d: G.append((0, 0, 0)); return
        lists = b"" if ex is None else b"".join(P(">H", len(l)) + b"".join(P(">H", o) + x for o, x in l) for l in ex); pk = 0; raw = lists + d
        z = f(raw) if comp else None; c = comp and (not rvz or len(z) < len(raw))
        if not c: z = lists + bytes(-len(lists) % 4) + d
        body += bytes(-len(body) % 4); G.append(((B0 + len(body)) >> 2, len(z) | (1 << 31 if rvz and c else 0), 0)); body += z
    P0 = 0x70000; raws = [(0x80, P0 - 0x80, 0)]
    for c in ch(W[:P0], chunk): group(c)
    raws = [(0x80, P0 - 0x80, 0, len(G))]; g0 = len(G); per = chunk // 0x8000
    for i in range(0, n, per): group(inner[i * 0x7c00:(i + per) * 0x7c00], [[(3 * 0x400 + 40 - i * 0x400, bytes(20))] if i <= 3 < i + per else []] + [[]] * (max(1, chunk // 0x200000) - 1))
    parts = key + P(">IIII", P0 // 0x8000, n, g0, len(G) - g0) + P(">IIII", P0 // 0x8000 + n, 0, len(G), 0)
    rt = f(b"".join(P(">QQII", *r) for r in raws)); gt = f(b"".join(P(">III", *g) if rvz else P(">II", *g[:2]) for g in G))
    e = B0 + len(body); e += -e % 4; body = body.ljust(e - B0, b"\0"); po = e; ro = po + 48; go = ro + len(rt)
    h2 = P(">IIiI", 2, comp, 5, chunk) + W[:0x80] + P(">IIQ", 1, 48, po) + sha(parts) + P(">IQI", 1, ro, len(rt)) + P(">IQI", len(G), go, len(gt)) + bytes([len(pr)]) + pr.ljust(7, b"\0")
    h1 = (b"RVZ\1" if rvz else b"WIA\1") + P(">III", 0x1000000, 0x30000, len(h2)) + sha(h2) + P(">QQ", len(W), 0); return (h1 + sha(h1) + h2).ljust(B0, b"\0") + body + parts + rt + gt
for nm, a in (("none.wia", (0, 0, 1 << 21)), ("bz.wia", (0, 2, 1 << 21)), ("lz.wia", (0, 3, 1 << 22)), ("lz2.rvz", (1, 4, 1 << 17)), ("plain.rvz", (1, 0, 1 << 15)), ("zst.rvz", (1, 5, 1 << 17))):
    try: out(nm, pack(*a), {nm[:-4] + ".iso": W})
    except ImportError: print("no zstandard:", nm)
