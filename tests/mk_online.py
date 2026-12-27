#!/usr/bin/env python3
"""Makes small CASC storages and SqPack archives for testing.
usage: mk_online.py <folder>   (makes <folder>/<name>/... and <name>.txt with
what each of them holds: md5 and path)"""
import sys, os, struct, zlib, hashlib, random, shutil
R = os.path.abspath(sys.argv[1]); random.seed(3)
md5 = lambda b: hashlib.md5(b).digest()
M = 0xffffffff
rot = lambda x, k: (x << k | x >> (32 - k)) & M
def hashlittle2(d, pc=0, pb=0):
    a = b = c = (0xdeadbeef + len(d) + pc) & M; c = (c + pb) & M
    if not d: return c, b
    while len(d) > 12:
        x = struct.unpack("<3I", d[:12]); a = (a + x[0]) & M; b = (b + x[1]) & M; c = (c + x[2]) & M
        a = (a - c) & M ^ rot(c, 4); c = (c + b) & M
        b = (b - a) & M ^ rot(a, 6); a = (a + c) & M
        c = (c - b) & M ^ rot(b, 8); b = (b + a) & M
        a = (a - c) & M ^ rot(c, 16); c = (c + b) & M
        b = (b - a) & M ^ rot(a, 19); a = (a + c) & M
        c = (c - b) & M ^ rot(b, 4); b = (b + a) & M
        d = d[12:]
    x = struct.unpack("<3I", d.ljust(12, b"\0")); a = (a + x[0]) & M; b = (b + x[1]) & M; c = (c + x[2]) & M
    c = ((c ^ b) - rot(b, 14)) & M; a = ((a ^ c) - rot(c, 11)) & M; b = ((b ^ a) - rot(a, 25)) & M
    c = ((c ^ b) - rot(b, 16)) & M; a = ((a ^ c) - rot(c, 4)) & M; b = ((b ^ a) - rot(a, 14)) & M; c = ((c ^ b) - rot(b, 24)) & M
    return c, b
def salsa(key, iv, d):
    o = b""
    for n in range(0, len(d), 64):
        k = struct.unpack("<4I", key); s = [0x61707865, *k, 0x3120646e, *struct.unpack("<2I", iv), n // 64, 0, 0x79622d36, *k, 0x6b206574]; x = s[:]
        for _ in range(10):
            for a, b, c, e in ((0,4,8,12),(5,9,13,1),(10,14,2,6),(15,3,7,11),(0,1,2,3),(5,6,7,4),(10,11,8,9),(15,12,13,14)):
                x[b] ^= rot((x[a] + x[e]) & M, 7); x[c] ^= rot((x[b] + x[a]) & M, 9); x[e] ^= rot((x[c] + x[b]) & M, 13); x[a] ^= rot((x[e] + x[c]) & M, 18)
        ks = struct.pack("<16I", *[(p + q) & M for p, q in zip(x, s)])
        o += bytes(p ^ q for p, q in zip(d[n:n + 64], ks))
    return o
KN, KEY = 0x1122334455667788, bytes(range(16))
class Casc:
    def __init__(s, name, data="Data", cut=1 << 30):
        s.root = f"{R}/{name}"; shutil.rmtree(s.root, ignore_errors=True); s.d = f"{s.root}/{data}"; os.makedirs(s.d + "/data"); s.ix = []; s.enc = []; s.arc = [b""]; s.want = {}; s.cut = cut; s.name = name
    def blte(s, b, how="Z", piece=1 << 16):
        def fr(i, c):
            z = b"Z" + zlib.compress(c, 9) if how != "N" else b"N" + c
            if how == "E":
                iv = b"\1\2\3\4" + bytes(4); iv = bytes(p ^ q for p, q in zip(iv, struct.pack("<I", i) + bytes(4)))
                z = b"E\x08" + struct.pack("<Q", KN) + b"\x04\1\2\3\4S" + salsa(KEY, iv, z)
            return z
        if how == "1": return b"BLTE\0\0\0\0" + fr(0, b)
        c = [b[i:i + piece] for i in range(0, len(b), piece)] or [b""]; f = [fr(i, x) for i, x in enumerate(c)]
        h = b"".join(struct.pack(">II", len(z), len(x)) + md5(z) for z, x in zip(f, c))
        return b"BLTE" + struct.pack(">I", 12 + len(h)) + b"\x0f" + len(f).to_bytes(3, "big") + h + b"".join(f)
    def put(s, b, how="Z", listed=True):
        """Stores contents; gives the content key, encoded key and size."""
        e = s.blte(b, how); ck = md5(b)
        hs = struct.unpack(">I", e[4:8])[0]; ek = md5(e[:hs] if hs else e)
        if any(x[0] == ek for x in s.ix): return ck, ek, len(e)
        if len(s.arc[-1]) > s.cut: s.arc.append(b"")
        s.ix.append((ek, len(s.arc) - 1, len(s.arc[-1]), len(e) + 30))
        s.arc[-1] += ek[::-1] + struct.pack("<I", len(e) + 30) + bytes(10) + e
        if listed and not any(x[0] == ck for x in s.enc): s.enc.append((ck, ek, len(b)))
        return ck, ek, len(e)
    def add(s, name, b, how="Z"):
        s.want[name] = b; return s.put(b, how)
    def done(s, conf):
        s.enc.sort(); pages = [b""]; first = []
        for c, e, n in s.enc:
            x = b"\1" + n.to_bytes(5, "big") + c + e
            if len(pages[-1]) + len(x) > 1024: pages.append(b"")
            if not pages[-1]: first.append(c)
            pages[-1] += x
        pages = [p.ljust(1024, b"\0") for p in pages]
        ks = sorted((e, n) for c, e, n in s.enc); ep = [b""]; ef = []
        for e, n in ks:
            x = e + struct.pack(">I", 0) + n.to_bytes(5, "big")
            if len(ep[-1]) + len(x) > 1024: ep.append(b"")
            if not ep[-1]: ef.append(e)
            ep[-1] += x
        ep = [p + b"\xff" * (1024 - len(p)) for p in ep]
        spec = b"z\0"
        b = b"EN\1\x10\x10" + struct.pack(">HHIIBI", 1, 1, len(pages), len(ep), 0, len(spec)) + spec + b"".join(f + md5(p) for f, p in zip(first, pages)) + b"".join(pages) + b"".join(f + md5(p) for f, p in zip(ef, ep)) + b"".join(ep)
        ck, ek, z = s.put(b, listed=False)
        t = "# Build Configuration\n\n" + "".join(f"{k} = {v}\n" for k, v in conf) + f"encoding = {ck.hex()} {ek.hex()}\nencoding-size = {len(b)} {z}\nbuild-name = B1\nbuild-product = Test\nbuild-uid = test\n"
        k = md5(t.encode()).hex(); cd = md5(b"c").hex()
        for k, t in ((k, t), (cd, "# CDN Configuration\n\n")):
            os.makedirs(f"{s.d}/config/{k[:2]}/{k[2:4]}", exist_ok=True); open(f"{s.d}/config/{k[:2]}/{k[2:4]}/{k}", "w", newline="").write(t)
            if t.startswith("# B"): bk = k
        open(s.root + "/.build.info", "w", newline="").write("Branch!STRING:0|Active!DEC:1|Build Key!HEX:16|CDN Key!HEX:16|Install Key!HEX:16|IM Size!DEC:4|CDN Path!STRING:0|CDN Hosts!STRING:0|Tags!STRING:0|Version!STRING:0|Product!STRING:0\n" + f"us|0|{'0' * 32}|{cd}|||tpr/x|h|enUS|1|test\n" + f"eu|1|{bk}|{cd}|||tpr/x|h|enUS speech?:enUS text?|1.0.0.1|test\n")
        for i in range(16):
            v = []
            for ek, a, o, n in s.ix:
                x = 0
                for c in ek[:9]: x ^= c
                if (x & 15) ^ (x >> 4) == i: v.append(ek[:9] + (a << 30 | o).to_bytes(5, "big") + struct.pack("<I", n))
            v.sort(); h = struct.pack("<HBBBBBBQ", 7, i, 0, 4, 5, 9, 30, 0x4000000000)
            hp = 0; hq = 0
            for x in v: hp, hq = hashlittle2(x, hp, hq)
            b = struct.pack("<II", 16, hashlittle2(h)[0]) + h + bytes(8) + struct.pack("<II", 18 * len(v), hp) + b"".join(v)
            open(f"{s.d}/data/{i:02x}00000002.idx", "wb").write(b.ljust(0x10000, b"\0")); open(f"{s.d}/data/{i:02x}00000001.idx", "wb").write(b"old")
        for i, a in enumerate(s.arc): open(f"{s.d}/data/data.{i:03}", "wb").write(a)
        write(s.name, s.want)
def write(n, want): open(f"{R}/{n}.txt", "w").write("".join(f"{hashlib.md5(b).hexdigest()}  {p}\n" for p, b in sorted(want.items())))
def files(n=40):
    for i in range(n): yield i, (b"%d line of text\n" % i) * random.randrange(1, 9000) if i % 5 else random.randbytes(random.randrange(200000))

def tree(items):
    """items: {path: vfs offset}"""
    d = {}
    for p, v in items.items():
        k = d; *a, l = p.split("/")
        for x in a: k = k.setdefault(x, {})
        k[l] = v
    def go(k):
        o = b""
        for n, v in sorted(k.items()):
            n = n.encode()
            if isinstance(v, dict):
                x = go(v); o += bytes([len(n)]) + n + b"\0\xff" + struct.pack(">I", 0x80000000 | len(x) + 4) + x
            else:
                # Long names are given in pieces.
                if len(n) > 9: o += bytes([len(n)]) + n + b"\xff" + struct.pack(">I", v)
                else: o += bytes([len(n)]) + n + b"\xff" + struct.pack(">I", v)
        return o
    x = go(d); return b"\xff" + struct.pack(">I", 0x80000000 | len(x) + 4) + x
def tvfs(fs):
    """fs: {path: [(ekey, encoded size, size), ...]}"""
    cft = b""; at = {}
    for v in fs.values():
        for e, z, n in v:
            if e not in at: at[e] = len(cft); cft += e[:9] + struct.pack(">I", z) + struct.pack(">I", n)
    w = 1 if len(cft) <= 0xff else 2 if len(cft) <= 0xffff else 3
    vfs = b""; pos = {}
    for p, v in fs.items():
        pos[p] = len(vfs); vfs += bytes([len(v)]); o = 0
        for e, z, n in v: vfs += struct.pack(">II", o, n) + at[e].to_bytes(w, "big"); o += n
    path = tree(pos); h = 46
    return b"TVFS\x01" + bytes([h, 9, 9]) + struct.pack(">IIIIIIIHII", 0, h, len(path), h + len(path), len(vfs), h + len(path) + len(vfs), len(cft), 6, 0, 0) + path + vfs + cft

def make_tvfs():
    c = Casc("tvfs", cut=300000); fs = {}; sub = {}
    for i, b in files():
        n = ["data/a%d.txt", "data/deep/er/%d.bin", "top%d"][i % 3] % i; k = c.add(n, b, "ZN1"[i % 3] if len(b) else "Z"); fs[n] = [(k[1], k[2], len(b))]
    b = b"secret " * 20000; k = c.add("data/locked.txt", b, "E"); fs["data/locked.txt"] = [(k[1], k[2], len(b))]
    p = [random.randbytes(100000), b"middle" * 9999, b"end"]; v = [(*c.put(x)[1:], len(x)) for x in p]; fs["data/pieces.xpak"] = v; c.want["data/pieces.xpak"] = b"".join(p)
    for i in range(5):
        b = b"inner %d" % i * 300; k = c.put(b); sub[f"units/u{i}.txt"] = [(k[1], k[2], len(b))]; c.want[f"war.mod/units/u{i}.txt"] = b
    t = tvfs(sub); k1 = c.put(t); fs["war.mod"] = [(k1[1], k1[2], len(t))]
    t0 = tvfs(fs); k0 = c.put(t0)
    c.done([("root", md5(b"none").hex()), ("vfs-root", f"{k0[0].hex()} {k0[1].hex()}"), ("vfs-root-size", f"{len(t0)} {k0[2]}"), ("vfs-1", f"{k0[0].hex()} {k0[1].hex()}"), ("vfs-1-size", f"{len(t0)} {k0[2]}"), ("vfs-2", f"{k1[0].hex()} {k1[1].hex()}"), ("vfs-2-size", f"{len(t)} {k1[2]}")])
def jen(n):
    c, b = hashlittle2(n.upper().replace("/", "\\").encode()); return c << 32 | b
def make_wow(ver):
    c = Casc(f"wow{ver}"); g = {}; os.makedirs(R + "/home/names", exist_ok=True); lst = open(f"{R}/home/names/wow.txt", "a")
    for i, b in files():
        id = 100 + i * 3 + ver * 100000; n = f"world/w{ver}/f{i}.m2" if i % 4 else None
        k = c.add(n or f"unnamed/{id // 10000:03}/{id}", b)
        g.setdefault(0 if n else 0x10000000, []).append((id, k[0], jen(n or "")))
        if n: lst.write(f"{id};{n}\n" if ver else n + "\n")
    if not ver: g = {0: [x for v in g.values() for x in v]}
    b = b"deutsch" * 99; k = c.put(b); c.want[f"deDE/world/w{ver}/f1.m2"] = b
    blocks = [(f, 2, sorted(v)) for f, v in g.items()] + [(0, 0x20, [(103 + ver * 100000, k[0], jen(f"world/w{ver}/f1.m2"))])]
    r = b""
    if ver == 1: r = b"TSFM" + struct.pack("<II", 41, 31)
    if ver == 2: r = b"TSFM" + struct.pack("<IIIII", 24, 1, 41, 31, 0)
    if ver == 3: r = b"TSFM" + struct.pack("<IIIII", 24, 2, 41, 31, 0)
    for f, l, v in blocks:
        r += struct.pack("<IIIIB", len(v), l, f, 0, 0) if ver == 3 else struct.pack("<III", len(v), f, l)
        p = -1
        for id, *_ in v: r += struct.pack("<I", id - p - 1); p = id
        if ver: r += b"".join(x[1] for x in v) + (b"" if f else b"".join(struct.pack("<Q", x[2]) for x in v))
        else: r += b"".join(x[1] + struct.pack("<Q", x[2]) for x in v)
    k = c.put(r); c.done([("root", k[0].hex())])
def make_sc1():
    c = Casc("sc1"); r = ""
    for i, b in files(12): n = f"locales/enUS/Assets/{i}.ogg"; r += f"{n}|{c.add(n, b)[0].hex()}\n"
    k = c.put(r.encode()); c.done([("root", k[0].hex())])
def make_d3():
    c = Casc("d3"); toc = [b""] * 70; nm = [b""] * 70; a1 = b""; a2 = b""
    for i, b in files(12):
        d, e = [(1, "acr"), (0x29, "sbk")][i % 2]; n = f"Thing{i}"; dn = ["Actor", "SoundBank"][i % 2]
        toc[d] += struct.pack("<III", d, 1000 + i, len(nm[d])); nm[d] += n.encode() + b"\0"
        if i % 4 == 1: k = c.add(f"Base/{dn}/{n}/0007.{e}", b); a2 += k[0] + struct.pack("<II", 1000 + i, 7)
        else: k = c.add(f"Base/{dn}/{n}.{e}", b); a1 += k[0] + struct.pack("<I", 1000 + i)
    o = []; body = b""
    for t, n in zip(toc, nm): o.append(len(body)); body += t + n
    t = struct.pack("<70I", *[len(x) // 12 for x in toc]) + struct.pack("<70I", *o) + bytes(284) + body
    k = c.add("Base/CoreTOC.dat", t); sub = struct.pack("<II", 0xeaf1fe87, len(a1) // 20) + a1 + struct.pack("<I", len(a2) // 24) + a2 + struct.pack("<I", 1) + k[0] + b"CoreTOC.dat\0"
    # A second folder, for a language. CascLib takes a list below 33 bytes for a checksum.
    l = c.add("enUS/Text/Help.txt", b"help me " * 500); l = struct.pack("<IIII", 0xeaf1fe87, 0, 0, 1) + l[0] + b"Text\\Help.txt\0"
    k = c.put(sub); l = c.put(l); r = struct.pack("<II", 0x8007d0c4, 2) + k[0] + b"Base\0" + l[0] + b"enUS\0"; k = c.put(r); c.done([("root", k[0].hex())])

# ---------------------------------------------------------------- SqPack
crc = lambda s: zlib.crc32(s.encode()) ^ M
def blk(b, raw=False):
    c = zlib.compressobj(9, zlib.DEFLATED, -15); z = c.compress(b) + c.flush()
    if raw or len(z) >= len(b): x = struct.pack("<IIII", 16, 0, 32000, len(b)) + b
    else: x = struct.pack("<IIII", 16, 0, len(z), len(b)) + z
    return x + bytes(-len(x) % 128)
def cut(b, raw=False): return [blk(b[i:i + 16000], raw) for i in range(0, len(b), 16000)]
def entry(kind, size, n, table, body):
    h = struct.pack("<IIIIII", 0, kind, size, 0, len(body) // 128, n) + table; h += bytes(-len(h) % 128); return struct.pack("<I", len(h)) + h[4:] + body
def std(b, raw=False):
    v = cut(b, raw); t = b""; o = 0
    for i, x in enumerate(v): t += struct.pack("<IHH", o, len(x), len(b[i * 16000:(i + 1) * 16000])); o += len(x)
    return entry(2, len(b), len(v), t, b"".join(v))
def tex(b, sizes):
    """b: 80 bytes of header, then pictures of these sizes."""
    t = b""; s = b""; body = b[:80]; p = 80; k = 0
    for n in sizes:
        v = cut(b[p:p + n]); at = len(body); body += b"".join(v); t += struct.pack("<IIIII", at, sum(map(len, v)), n, k, len(v)); s += b"".join(struct.pack("<H", len(x)) for x in v); k += len(v); p += n
    return entry(4, len(b), len(sizes), t + s, body)
def mdl(parts):
    """parts: 11 pieces of bytes, by kind"""
    v = [cut(x) for x in parts]; off = []; first = []; o = 0; k = 0; s = b""
    for x in v: off.append(o); first.append(k); o += sum(map(len, x)); k += len(x); s += b"".join(struct.pack("<H", len(y)) for y in x)
    t = struct.pack("<11I", *map(len, parts)) + struct.pack("<11I", *[sum(map(len, x)) for x in v]) + struct.pack("<11I", *off) + struct.pack("<11H", *first) + struct.pack("<11H", *map(len, v)) + struct.pack("<HHBBBB", 1, 2, 3, 0, 0, 0)
    pos = 68 + len(parts[0]) + len(parts[1]); body = parts[0] + parts[1]; vo = []; xo = []
    for l in range(3): vo.append(pos if parts[2 + l] else 0); body += parts[2 + l] + parts[5 + l]; pos += len(parts[2 + l]) + len(parts[5 + l]); xo.append(pos if parts[8 + l] else 0); body += parts[8 + l]; pos += len(parts[8 + l])
    h = struct.pack("<III HH 3I 3I 3I 3I BBBB", 0x1000005, len(parts[0]), len(parts[1]), 1, 2, *vo, *xo, *[len(parts[2 + l]) for l in range(3)], *[len(parts[8 + l]) for l in range(3)], 3, 0, 0, 0)
    return h + body, entry(3, 68 + len(body), 0x1000005, t + s, b"".join(b"".join(x) for x in v))
def sqhead(kind): return (b"SqPack\0\0" + struct.pack("<IIII", 0, 1024, 1, kind)).ljust(1024, b"\0")
def sqpack(d, stem, fs, two=True, names={}):
    os.makedirs(d, exist_ok=True); dat = [bytearray(sqhead(1) + bytes(1024)) for _ in range(2)]; i1 = []; i2 = []; syn = b""
    for i, (n, raw) in enumerate(fs.items()):
        k = i % 2; at = len(dat[k]); dat[k] += raw + bytes(-len(raw) % 128); v = at // 8 | k << 1
        if n in names: syn += struct.pack("<IIII", crc(n.rsplit("/", 1)[1]), crc(n.rsplit("/", 1)[0]), v, 0) + n.encode().ljust(240, b"\0"); v = 1
        a, b = n.lower().rsplit("/", 1); i1.append((crc(a), crc(b), v)); i2.append((crc(n.lower()), v))
    i1.sort(); i2.sort(); syn += struct.pack("<IIII", M, M, 0, M) + bytes(240)
    for ext, ty, tab in (("index", 0, b"".join(struct.pack("<IIII", f, p, v, 0) for p, f, v in i1)), ("index2", 2, b"".join(struct.pack("<II", *x) for x in i2))):
        o = 2048; sec = lambda a, b: struct.pack("<II", a, len(b)) + hashlib.sha1(b).digest() + bytes(44)
        h = struct.pack("<II", 1024, 1) + sec(o, tab) + struct.pack("<I", 2) + sec(o + len(tab), syn) + sec(o + len(tab) + len(syn), b"") + sec(o + len(tab) + len(syn), b"") + struct.pack("<I", ty)
        open(f"{d}/{stem}.win32.{ext}", "wb").write(sqhead(2) + h.ljust(1024, b"\0") + tab + syn)
    for k, x in enumerate(dat): open(f"{d}/{stem}.win32.dat{k}", "wb").write(x)
def exh(cols, pages, langs): return (b"EXHF" + struct.pack(">HHHHHHH", 3, 4, cols, pages, langs, 0, 0)).ljust(32, b"\0") + bytes(4 * cols) + b"".join(struct.pack(">II", i * 500, 500) for i in range(pages)) + b"".join(bytes([l, 0]) for l in ([0] if langs == 1 else [1, 2, 3, 4]))
def make_ff():
    shutil.rmtree(R + "/ff", ignore_errors=True); d = R + "/ff/game/sqpack/ffxiv"
    ex = {"exd/root.exl": b"EXLT,2\r\nBGM,1\r\nquest/000/Man_1,-1\r\nTerritoryType,5\r\nItem,7\r\n", "exd/bgm.exh": exh(2, 1, 1), "exd/bgm_0.exd": b"EXDF\0\0music/ffxiv/BGM_System_Title.scd\0\0music/ffxiv/BGM_Battle.scd\0", "exd/territorytype.exh": exh(3, 2, 1), "exd/territorytype_0.exd": b"EXDF\0ffxiv/sea_s1/twn/s1t1/level/s1t1\0", "exd/territorytype_500.exd": b"EXDF\0", "exd/item.exh": exh(1, 3, 4), "exd/quest/000/man_1.exh": exh(1, 1, 4)}
    for p in (0, 500, 1000):
        for l in ("ja", "en", "de", "fr"): ex[f"exd/item_{p}_{l}.exd"] = b"EXDF" + (l * 5000 + str(p)).encode()
    for l in ("ja", "en", "de", "fr"): ex[f"exd/quest/000/man_1_0_{l}.exd"] = random.randbytes(40000)
    sqpack(d, "0a0000", {n: std(b) for n, b in ex.items()}); write("ff_exd", ex)
    mu = {"music/ffxiv/bgm_system_title.scd": random.randbytes(300000), "music/ffxiv/bgm_battle.scd": b"scd" * 50000, "music/ffxiv/bgm_clash.scd": b"clash"}
    sqpack(d, "0c0000", {n: std(b, True) for n, b in mu.items()}, names={"music/ffxiv/bgm_clash.scd"}); write("ff_music", mu)
    bg = {"bg/ffxiv/sea_s1/twn/s1t1/level/s1t1.lvb": b"LVB1" * 99, "bg/ffxiv/sea_s1/twn/s1t1/level/bg.lgb": b"LGB1" * 9999, "bg/ffxiv/sea_s1/twn/s1t1/collision/list.pcb": b"pcb"}
    sqpack(d, "020000", {n: std(b) for n, b in bg.items()}); write("ff_bg", bg)
    ch = {}; raw = {}; sz = [87380, 21845, 5461]
    h = struct.pack("<IIHHHH3I", 0x800000, 0x3420, 256, 256, 1, 3, 0, 1, 2) + struct.pack("<13I", 80, 80 + sz[0], 80 + sz[0] + sz[1], *[0] * 10); b = h + b"pixels.." * (sum(sz) // 8 + 1); b = b[:80 + sum(sz)]
    n = "chara/equipment/e0001/texture/v01_c0101e0001_top_d.tex"; ch[n] = b; raw[n] = tex(b, sz)
    n = "chara/equipment/e0001/model/c0101e0001_top.mdl"; ch[n], raw[n] = mdl([b"stack" * 30, b"runtime" * 9000, b"v0" * 9000, b"v1" * 90, b"", b"", b"", b"", b"i0" * 20000, b"i1" * 9, b""])
    n = "chara/weapon/w0101/obj/body/b0001/model/w0101b0001.mdl"; ch[n], raw[n] = mdl([b"s", b"r" * 20000, b"v" * 40000, b"", b"", b"edge" * 8000, b"", b"", b"i" * 100, b"", b""])
    n = "chara/equipment/e0001/material/v0001/mt_c0101e0001_top_a.mtrl"; ch[n] = b"mtrl" * 100; raw[n] = std(ch[n])
    n = "chara/equipment/e0001/e0001.imc"; ch[n] = b"imc"; raw[n] = std(ch[n])
    sqpack(d, "040000", raw); write("ff_chara", ch)
    ui = {"ui/icon/060000/060453.tex": b, "ui/icon/060000/en/060454_hr1.tex": b}; sqpack(d, "060000", {n: tex(b, sz) for n, b in ui.items()}); write("ff_ui", ui)
os.makedirs(R, exist_ok=True); shutil.rmtree(R + "/home", ignore_errors=True)
make_tvfs(); [make_wow(v) for v in range(4)]; make_sc1(); make_d3(); make_ff()
os.makedirs(R + "/home/keys", exist_ok=True); open(R + "/home/keys/casc.txt", "w").write(f"{KN:016X} {KEY.hex()}\n")
