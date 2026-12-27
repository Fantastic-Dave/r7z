#!/usr/bin/env python3
"""Replaces files in DS cartridges, GameCube discs, RARC, Wwise banks and packages, and looks at the result with code of its own.
usage: mend.py <r7z> <scratch folder>"""
import os, random, shutil, struct, subprocess, sys
R, T = os.path.abspath(sys.argv[1]), os.path.abspath(sys.argv[2]); random.seed(3); rb = random.randbytes; P, U = struct.pack, struct.unpack_from; ok = bad = 0
shutil.rmtree(T, ignore_errors=True); os.makedirs(T)
def crc16(b):
    c = 0xffff
    for x in b:
        c ^= x
        for _ in range(8): c = c >> 1 ^ (0xa001 if c & 1 else 0)
    return c
F = {"a.bin": rb(1000), "b.txt": b"hello" * 300, "d/c.bin": rb(3000), "d/e.bin": b"", "z.bin": rb(77)}
al = lambda b, n, f=b"\0": b + f * (-len(b) % n)
def nds():
    root = b"".join(bytes([len(n)]) + n.encode() for n in ("a.bin", "b.txt")) + bytes([0x81]) + b"d" + P("<H", 0xf001) + bytes([5]) + b"z.bin\0"; sub = b"".join(bytes([len(n)]) + n for n in (b"c.bin", b"e.bin")) + b"\0"
    ids = ["a.bin", "b.txt", "z.bin", "d/c.bin", "d/e.bin"]; fnt = P("<IHH", 16, 0, 2) + P("<IHH", 16 + len(root), 3, 0xf000) + root + sub
    b = bytearray(0x4000); arm = rb(512); b += al(arm, 512) + al(rb(100), 512); f0 = len(b); b += al(fnt, 512); a0 = len(b); b += bytes(512); ban = len(b); b += rb(0x840); b = bytearray(al(bytes(b), 512, b"\xff")); fat = b""
    for i in ids: fat += P("<II", len(b), len(b) + len(F[i])); b += F[i]; b = bytearray(al(bytes(b), 512, b"\xff"))
    b[a0:a0 + len(fat)] = fat; b[:12] = b"TESTGAME\0\0\0\0"; b[0x14] = 0; struct.pack_into("<I", b, 0x20, 0x4000); struct.pack_into("<I", b, 0x2c, 512); struct.pack_into("<I", b, 0x30, 0x4200); struct.pack_into("<I", b, 0x3c, 100); struct.pack_into("<4I", b, 0x40, f0, len(fnt), a0, len(fat)); struct.pack_into("<I", b, 0x68, ban); struct.pack_into("<II", b, 0x80, len(b), 0x4000); struct.pack_into("<H", b, 0x15c, 0xcf56); struct.pack_into("<H", b, 0x15e, crc16(b[:0x15e])); return bytes(b), ids
def rd_nds(b):
    _, ids = nds(); a, n = U("<II", b, 0x48); assert crc16(b[:0x15e]) == U("<H", b, 0x15e)[0], "header"; assert (128 << 10) << b[0x14] >= len(b) and U("<I", b, 0x80)[0] <= len(b); o = {"data/" + ids[i]: b[U("<I", b, a + i * 8)[0]:U("<I", b, a + i * 8 + 4)[0]] for i in range(n // 8)}; assert b[0x4000:0x4200] == nds_arm; return o
def rarc():
    names = b".\0..\0"; pos = {}
    for n in ("root", "d", "a.bin", "b.txt", "z.bin", "c.bin", "e.bin"): pos[n] = len(names); names += n.encode() + b"\0"
    data = b""; at = {}
    for k, v in F.items(): at[k] = len(data); data = al(data + v, 32)
    e = lambda i, n, d, o, l: P(">HHIIII", i, 0, (2 if d else 0x11) << 24 | pos.get(n, 0 if n == "." else 2), o, l, 0)
    ents = [e(i, k, 0, at[k], len(F[k])) for i, k in enumerate(("a.bin", "b.txt", "z.bin"))] + [e(0xffff, "d", 1, 1, 16), e(0xffff, ".", 1, 0, 16), e(0xffff, "..", 1, 0xffffffff, 16)] + [e(3 + i, k, 0, at["d/" + k], len(F["d/" + k])) for i, k in enumerate(("c.bin", "e.bin"))] + [e(0xffff, ".", 1, 1, 16), e(0xffff, "..", 1, 0, 16)]
    nodes = P(">4sIHHI", b"ROOT", pos["root"], 0, 6, 0) + P(">4sIHHI", b"D   ", pos["d"], 0, 4, 6); eo = 0x20 + len(nodes); eo = (eo + 31) & ~31; en = b"".join(ents); so = (eo + len(en) + 31) & ~31; st = al(names, 32); do = so + len(st)
    info = P(">8I", 2, 0x20, len(ents), eo, len(st), so, 5 << 16 | 0x100, 0); body = al(info + nodes, 32) + b""; body = body.ljust(eo, b"\0") + en; body = body.ljust(so, b"\0") + st
    return b"RARC" + P(">7I", 0x20 + do + len(data), 0x20, do, len(data), len(data), 0, 0) + body + data
def rd_rarc(b):
    assert U(">I", b, 4)[0] == len(b); d = U(">I", b, 12)[0] + 0x20; assert d + U(">I", b, 16)[0] == len(b); n, no, en, eo, sl, so = U(">6I", b, 0x20); nm = lambda p: b[0x20 + so + p:b.index(0, 0x20 + so + p)].decode(); o = {}
    for i, pre in ((0, ""), (1, "d/")):
        c, f = U(">HI", b, 0x20 + no + i * 16 + 10)
        for k in range(f, f + c):
            t, off, l = U(">III", b, 0x20 + eo + k * 20 + 4)
            if not t >> 24 & 2: assert off % 32 == 0; o[pre + nm(t & 0xffffff)] = b[d + off:d + off + l]
    return o
S = {"11.wem": rb(900), "22.wem": rb(33), "4000000000.wem": rb(2000)}
def bnk():
    data = b""; idx = b""
    for k, v in S.items(): data = al(data, 16); idx += P("<III", int(k[:-4]), len(data), len(v)); data += v
    return b"BKHD" + P("<I", 20) + rb(20) + b"DIDX" + P("<I", len(idx)) + idx + b"DATA" + P("<I", len(data)) + data + b"HIRC" + P("<I", 40) + bytes(40)
def rd_bnk(b):
    p = 0; s = {}
    while p < len(b): l, = U("<I", b, p + 4); s[b[p:p + 4]] = b[p + 8:p + 8 + l]; p += 8 + l
    assert p == len(b) and list(s) == [b"BKHD", b"DIDX", b"DATA", b"HIRC"] and s[b"HIRC"] == bytes(40); o = {}
    for i in range(0, len(s[b"DIDX"]), 12): n, a, l = U("<III", s[b"DIDX"], i); assert a % 16 == 0; o[f"{n}.wem"] = s[b"DATA"][a:a + l]
    return o
K = {"banks/7.bnk": rb(500), "sounds/english/9.wem": rb(3000), "sounds/10.wem": rb(100)}
def akpk():
    lang = P("<I", 2) + P("<II", 20, 0) + P("<II", 28, 1) + al("sfx".encode("utf-16le") + b"\0\0", 4) + "english".encode("utf-16le") + b"\0\0"; lang = al(lang, 4)
    head = 0x18 + len(lang) + 24 + 44; at = head + 15 & ~15; pos = {}
    for k, v in K.items(): pos[k] = at; at = at + len(v) + 15 & ~15
    e = lambda i, k, l: P("<5I", i, 16, len(K[k]), pos[k] // 16, l); b = b"AKPK" + P("<5I", head - 8, 1, len(lang), 24, 44) + lang + P("<I", 1) + e(7, "banks/7.bnk", 0) + P("<I", 2) + e(9, "sounds/english/9.wem", 1) + e(10, "sounds/10.wem", 0)
    for k, v in K.items(): b = b.ljust(pos[k], b"\0") + v
    return b
def rd_akpk(b):
    h, _, l = U("<III", b, 4); p = 0x18 + l; o = {}
    for q, k in ((p + 4, "banks/7.bnk"), (p + 28, "sounds/english/9.wem"), (p + 48, "sounds/10.wem")): i, u, l, a, _ = U("<5I", b, q); assert a * u >= h; o[k] = b[a * u:a * u + l]
    return o
G = {"opening.bnr": rb(6000), "audio/a.adp": rb(70000), "audio/x/b.txt": b"bb" * 99, "last": b"L"}
def gcm():
    names = b""; T_ = []
    def nm(n): nonlocal names; p = len(names); names += n.encode() + b"\0"; return p
    off = {}; at = 0x20000
    for k, v in G.items(): a = 0x8000 if k.endswith("adp") else 4; at = at + a - 1 & -a; off[k] = at; at += len(v)
    T_ = [P(">III", 1 << 24, 0, 7), P(">III", nm("opening.bnr"), off["opening.bnr"], 6000), P(">III", 1 << 24 | nm("audio"), 0, 6), P(">III", nm("a.adp"), off["audio/a.adp"], 70000), P(">III", 1 << 24 | nm("x"), 2, 6), P(">III", nm("b.txt"), off["audio/x/b.txt"], 198), P(">III", nm("last"), off["last"], 1)]
    fst = b"".join(T_) + names; b = bytearray(at); b[:6] = b"GTSE01"; struct.pack_into(">I", b, 0x1c, 0xc2339f3d); b[0x20:0x24] = b"Test"; dol = bytearray(rb(0x300)); dol[:0x100] = bytes(0x100); struct.pack_into(">I", dol, 0, 0x100); struct.pack_into(">I", dol, 0x90, 0x200); b[0x3000:0x3300] = dol; b[0x4000:0x4000 + len(fst)] = fst; struct.pack_into(">III", b, 0x420, 0x3000, 0x4000, len(fst))
    for k, v in G.items(): b[off[k]:off[k] + len(v)] = v
    return bytes(b) + bytes(100000)
def rd_gcm(b):
    f = U(">I", b, 0x424)[0]; n = 7; o = {}; q = {1: "opening.bnr", 3: "audio/a.adp", 5: "audio/x/b.txt", 6: "last"}
    for i, k in q.items(): _, a, l = U(">III", b, f + 12 * i); o["files/" + k] = b[a:a + l]; assert not k.endswith("adp") or a % 0x8000 == 0
    return o
nds_arm = None
def go(kind, ext, data, read, files, grow, add=None):
    global ok, bad
    def t(w, c, n=""):
        global ok, bad
        if c: ok += 1
        else: bad += 1; print("FAIL", kind, w, str(n)[:400])
    a = f"{T}/x.{ext}"; open(a, "wb").write(data); want = dict(files)
    t("as made", read(data) == want)
    for k, v in grow.items():
        d = f"{T}/in"; shutil.rmtree(d, ignore_errors=True); p = f"{d}/{k}"; os.makedirs(os.path.dirname(p), exist_ok=True); open(p, "wb").write(v); r = subprocess.run([R, "a", "-t" + kind, a, k.split("/")[0], "-y"], cwd=d, capture_output=True, text=True); want[k] = v
        t(f"{k} is now {len(v)}", r.returncode == 0, r.stdout[-300:] + r.stderr[-300:])
        try: g = read(open(a, "rb").read()); t(f"after {k}", g == want, [x for x in want if g.get(x) != want[x]])
        except Exception as e: t(f"after {k}", False, repr(e))
        y = f"{T}/y"; shutil.rmtree(y, ignore_errors=True); subprocess.run([R, "x", "-t" + kind, a, "-o" + y, "-y"], capture_output=True); t(f"r7z after {k}", all(os.path.exists(f"{y}/{x}") and open(f"{y}/{x}", "rb").read() == v for x, v in want.items()))
    if not add:
        k = next(iter(files)); r = subprocess.run([R, "d", "-t" + kind, a, k], capture_output=True, text=True); t("nothing can be deleted", r.returncode != 0 and read(open(a, "rb").read()) == want)
d, _ = nds(); nds_arm = d[0x4000:0x4200]
go("Nds", "nds", d, rd_nds, {"data/" + k: v for k, v in F.items()}, {"data/a.bin": rb(500), "data/b.txt": rb(200000), "data/d/e.bin": b"now something"})
go("Rarc", "rarc", rarc(), rd_rarc, F, {"a.bin": rb(5000), "d/c.bin": rb(3), "d/e.bin": b"now something"})
go("Bnk", "bnk", bnk(), rd_bnk, S, {"11.wem": rb(5000), "77.wem": rb(50)}, True)
go("Akpk", "pck", akpk(), rd_akpk, K, {"banks/7.bnk": rb(9000), "sounds/english/9.wem": rb(5)})
go("GameCube", "gcm", gcm(), rd_gcm, {"files/" + k: v for k, v in G.items()}, {"files/opening.bnr": rb(9999), "files/audio/a.adp": rb(100), "files/last": rb(90000)})
print(ok, "ok,", bad, "bad"); sys.exit(bad > 0)
