#!/usr/bin/env python3
"""LUKS and BitLocker volumes, password "secret". usage: mk_locked.py <folder>"""
import base64, hashlib, json, os, random, struct, sys
from struct import pack as P
from cryptography.hazmat.primitives.ciphers import Cipher, algorithms, modes
from cryptography.hazmat.primitives.ciphers.aead import AESCCM
random.seed(5); rnd = random.randbytes; D = sys.argv[1]; os.makedirs(D, exist_ok=True); PW = b"secret"
img = b"".join(b"line %d\n" % (i * i % 977) for i in range(60000))[:400000].ljust(512 * 1024, b"\0") + rnd(8192) + bytes(65536)
def out(n, d, want=img): open(f"{D}/{n}", "wb").write(d); os.makedirs(f"{D}/{n}.d", exist_ok=True); open(f"{D}/{n}.d/{n.rsplit('.', 1)[0]}.img", "wb").write(want)
def ecb(k, b): return Cipher(algorithms.AES(k), modes.ECB()).encryptor().update(b)
def cbc(k, iv, b): return Cipher(algorithms.AES(k), modes.CBC(iv)).encryptor().update(b)
def crypt(mode, k, d, ss=512):
    o = b""
    for i in range(0, len(d), ss):
        n = i // 512; iv = P("<QQ", n, 0); b = d[i:i + ss]
        if mode == "aes-xts-plain64": o += Cipher(algorithms.AES(k), modes.XTS(iv)).encryptor().update(b)
        elif mode == "aes-cbc-essiv:sha256": o += cbc(k, ecb(hashlib.sha256(k).digest(), iv), b)
        else: o += cbc(k, iv, b)
    return o
def split(h, k, n):
    d = bytes(len(k)); o = b""; w = hashlib.new(h).digest_size
    for _ in range(n - 1):
        s = rnd(len(k)); o += s; d = bytes(a ^ b for a, b in zip(d, s)); d = b"".join(hashlib.new(h, P(">I", j) + d[i:i + w]).digest()[:len(d[i:i + w])] for j, i in enumerate(range(0, len(d), w)))
    return o + bytes(a ^ b for a, b in zip(d, k))
def luks1(name, mode, h, kl):
    mk, salt, s2 = rnd(kl), rnd(32), rnd(32); c, m = mode.split("-", 1); km = 8; pay = 4096
    head = b"LUKS\xba\xbe\0\1" + c.encode().ljust(32, b"\0") + m.encode().ljust(32, b"\0") + h.encode().ljust(32, b"\0") + P(">II", pay, kl) + hashlib.pbkdf2_hmac(h, mk, salt, 1000, 20) + salt + P(">I", 1000) + b"x".ljust(40, b"\0")
    head += P(">II", 0xdead, 0) + bytes(40) + P(">II32sII", 0xac71f3, 2000, s2, km, 4000) + (P(">II", 0xdead, 0) + bytes(40)) * 6
    a = split(h, mk, 4000); a = a.ljust(-(-len(a) // 512) * 512, b"\0"); out(name, head.ljust(km * 512, b"\0") + crypt(mode, hashlib.pbkdf2_hmac(h, PW, s2, 2000, kl), a).ljust((pay - km) * 512, b"\0") + crypt(mode, mk, img))
luks1("l1xts.luks", "aes-xts-plain64", "sha256", 64); luks1("l1old.luks", "aes-cbc-essiv:sha256", "sha1", 32); luks1("l1cbc.luks", "aes-cbc-plain64", "sha512", 16)
def luks2(name, kdf, ss):
    b = lambda x: base64.b64encode(x).decode(); mk, salt, s2 = rnd(64), rnd(32), rnd(32)
    if kdf == "pbkdf2": k = {"type": "pbkdf2", "hash": "sha256", "iterations": 1500, "salt": b(s2)}; key = hashlib.pbkdf2_hmac("sha256", PW, s2, 1500, 64)
    else:
        from cryptography.hazmat.primitives.kdf.argon2 import Argon2id
        k = {"type": "argon2id", "time": 3, "memory": 65536, "cpus": 2, "salt": b(s2)}; key = Argon2id(salt=s2, length=64, iterations=3, lanes=2, memory_cost=65536).derive(PW)
    j = {"keyslots": {"0": {"type": "luks2", "key_size": 64, "af": {"type": "luks1", "stripes": 4000, "hash": "sha256"}, "area": {"type": "raw", "offset": "32768", "size": "258048", "encryption": "aes-xts-plain64", "key_size": 64}, "kdf": k}}, "tokens": {}, "segments": {"0": {"type": "crypt", "offset": "1048576", "size": "dynamic", "iv_tweak": "0", "encryption": "aes-xts-plain64", "sector_size": ss}}, "digests": {"0": {"type": "pbkdf2", "keyslots": ["0"], "segments": ["0"], "hash": "sha256", "iterations": 1000, "salt": b(salt), "digest": b(hashlib.pbkdf2_hmac("sha256", mk, salt, 1000, 32))}}, "config": {"json_size": "12288", "keyslots_size": "1015808"}}
    h = (b"LUKS\xba\xbe\0\2" + P(">Q", 16384)).ljust(4096, b"\0") + json.dumps(j).encode().ljust(12288, b"\0")
    out(name, (h * 2 + crypt("aes-xts-plain64", key, split("sha256", mk, 4000))).ljust(1 << 20, b"\0") + crypt("aes-xts-plain64", mk, img, ss))
luks2("l2pb.luks", "pbkdf2", 512); luks2("l2big.luks", "pbkdf2", 4096)
try: luks2("l2argon.luks", "argon2id", 4096)
except ImportError: print("no Argon2 in this cryptography")
def bit(name, method):
    R = lambda x, n: (x << n | x >> 32 - n) & 0xffffffff
    fk = rnd(64); vmk = rnd(32); salt = rnd(16); kl = 16 if method in (0x8002, 0x8000, 0x8004) else 32
    e = lambda t, v, d: P("<HHHH", len(d) + 8, t, v, 1) + d; wrap = lambda k, d: (lambda n, c: n + c[-16:] + c[:-16])(*(lambda n: (n, AESCCM(k).encrypt(n, d, None)))(rnd(12)))
    pw = PW.decode().encode("utf-16le"); s = b = hashlib.sha256(hashlib.sha256(pw).digest()).digest(); last = bytes(32)
    for i in range(0x100000): last = hashlib.sha256(last + s + salt + P("<Q", i)).digest()
    v = rnd(16) + P("<QHH", 0, 0, 0x2000) + e(0, 3, P("<I", 0x1000) + salt) + e(0, 5, wrap(last, P("<IHHI", 44, 1, 0, 0x2000) + vmk))
    es = e(2, 8, v) + e(3, 5, wrap(vmk, P("<IHHI", 76, 1, 0, method) + fk)); at = [0x20000, 0x40000, 0x60000]; hv = 0x70000; n = 16
    meta = b"-FVE-FS-" + P("<HHHHQII", 64, 2, 4, 4, len(img), 0, n) + P("<QQQQ", *at, hv) + P("<IIII", 48 + len(es), 1, 48, 48 + len(es)) + rnd(16) + P("<IIQ", 0, method, 0) + es; meta = meta.ljust(65536, b"\0")
    want = bytearray(img)
    for a in at: want[a:a + 65536] = bytes(65536)
    want[hv:hv + n * 512] = bytes(n * 512)
    def sect(off, d):
        k = fk[:kl]
        if method in (0x8004, 0x8005): return Cipher(algorithms.AES(fk[:2 * kl]), modes.XTS(P("<QQ", off // 512, 0))).encryptor().update(d)
        if method in (0x8000, 0x8001):
            sk = fk[32:32 + kl]; x = ecb(sk, P("<QQ", off, 0)) + ecb(sk, P("<Q", off) + bytes(7) + b"\x80"); d = bytes(a ^ x[i % 32] for i, a in enumerate(d)); w = list(struct.unpack("<128I", d))
            for i in reversed(range(5 * 128)): i %= 128; w[i] = (w[i] - (w[i - 2] ^ R(w[i - 5], (9, 0, 13, 0)[i % 4]))) & 0xffffffff
            for i in reversed(range(3 * 128)): i %= 128; w[i] = (w[i] - (w[(i + 2) % 128] ^ R(w[(i + 5) % 128], (0, 10, 0, 25)[i % 4]))) & 0xffffffff
            d = P("<128I", *w)
        return cbc(k, ecb(k, P("<QQ", off, 0)), d)
    d = bytearray(b"".join(sect(i, bytes(want[i:i + 512])) for i in range(0, len(want), 512)))
    d[hv:hv + n * 512] = b"".join(sect(hv + i, bytes(want[i:i + 512])) for i in range(0, n * 512, 512))
    for a in at: d[a:a + 65536] = meta
    d[:512] = (b"\xeb\x58\x90-FVE-FS-" + P("<H", 512)).ljust(176, b"\0") + P("<QQQ", *at) + bytes(312); d[510:512] = b"\x55\xaa"
    out(name, bytes(d), bytes(want))
for n, m in (("bxts128.vol", 0x8004), ("bxts256.vol", 0x8005), ("bcbc.vol", 0x8003), ("belephant.vol", 0x8000)): bit(n, m)
