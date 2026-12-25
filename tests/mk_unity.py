#!/usr/bin/env python3
"""Makes .assets files as every version of Unity since 5.0 would write them,
from the type descriptions that come with UnityPy (pip install UnityPy).
Usage: mk_unity.py <folder>. Next to each file.assets lies file.want."""
import os, struct, sys, hashlib
from UnityPy.helpers.Tpk import get_typetree, get_typetree_node
from UnityPy.helpers.UnityVersion import UnityVersion
out = sys.argv[1]
os.makedirs(out, exist_ok=True)

INT = {'SInt8': 'b', 'UInt8': 'B', 'char': 'B', 'bool': 'B', 'SInt16': 'h', 'short': 'h', 'UInt16': 'H', 'unsigned short': 'H',
       'SInt32': 'i', 'int': 'i', 'UInt32': 'I', 'unsigned int': 'I', 'Type*': 'i', 'SInt64': 'q', 'long long': 'q', 'UInt64': 'Q',
       'unsigned long long': 'Q', 'FileSize': 'Q', 'float': 'f', 'double': 'd'}

def write(n, val, b, path=''):
    """Writes a node; `val` gives values by path, everything else is 0."""
    p = f'{path}.{n.m_Name}' if path else ''
    v = val.get(p)
    t, ch = n.m_Type, n.m_Children
    if t in INT:
        b += struct.pack('<' + INT[t], v or 0)
    elif t == 'string':
        v = (v or '').encode()
        b += struct.pack('<I', len(v)) + v
        while len(b) % 4: b.append(0)
    elif t == 'TypelessData' or (t == 'vector' and isinstance(v, bytes)):
        v = v or b''
        b += struct.pack('<I', len(v)) + v
        while len(b) % 4: b.append(0)
    elif ch and ch[0].m_Type == 'Array' or t == 'Array':
        a = ch[0] if t != 'Array' else n
        b += struct.pack('<I', len(v or []))
        for x in v or []:
            item(a.m_Children[1], x, b)
        if (a.m_MetaFlag or 0) & 0x4000:
            while len(b) % 4: b.append(0)
    else:
        for c in ch:
            write(c, val, b, p if path else 'x')
    if (n.m_MetaFlag or 0) & 0x4000:
        while len(b) % 4: b.append(0)

def item(n, x, b):
    """Writes an entry of a list, given as nested tuples."""
    if n.m_Type in INT or n.m_Type == 'string':
        write(n, {'x.' + n.m_Name: x}, b, 'x')
    else:
        for c, y in zip(n.m_Children, x):
            item(c, y, b)

def record(cls, ver, val):
    b = bytearray()
    write(get_typetree_node(cls, ver), {'x.' + k: v for k, v in val.items()}, b)
    return bytes(b)

def serial(ver, recs, fmt):
    kinds = sorted({c for _, c, _ in recs})
    meta = bytearray(str(ver).encode() + b'\0' + struct.pack('<IB', 19, 0))
    meta += struct.pack('<I', len(kinds))
    for k in kinds:
        meta += struct.pack('<i', k)
        if fmt >= 16: meta += b'\0'
        if fmt >= 17: meta += b'\xff\xff'
        meta += bytes(16)
    body = bytearray()
    meta += struct.pack('<I', len(recs))
    head = 48 if fmt >= 22 else 20
    for i, c, d in recs:
        while (len(meta) + head) % 4: meta.append(0)
        while len(body) % 8: body.append(0)
        meta += struct.pack('<q', i) + struct.pack('<Q' if fmt >= 22 else '<I', len(body))
        meta += struct.pack('<Ii', len(d), kinds.index(c) if fmt >= 16 else c)
        if fmt < 16: meta += struct.pack('<h', c)
        if fmt < 17: meta += struct.pack('<h', -1)
        if fmt in (15, 16): meta += b'\0'
        body += d
    meta += bytes(12)
    data = (head + len(meta) + 15) & ~15
    total = data + len(body)
    if fmt >= 22:
        h = struct.pack('>IIII', 0, 0, fmt, 0) + bytes(4) + struct.pack('>IQQQ', len(meta), total, data, 0)
    else:
        h = struct.pack('>IIII', len(meta), total, fmt, data) + bytes(4)
    return (h + meta).ljust(data, b'\0') + bytes(body)

def noise(n, s):
    return hashlib.shake_128(str(s).encode()).digest(n)

seen = {}
allv = sorted({v for c in (28, 83, 49, 142, 128) for v, _ in get_typetree().ClassInformation[c]}, key=lambda v: (v.major, v.minor, v.build))
for tv in allv:
    ver = UnityVersion.from_str(f"{tv.major}.{tv.minor}.{tv.build}f1")
    M = (ver.major, ver.minor)
    if M < (5, 1): continue  # 5.0 is described as an early beta
    trees = tuple(id(get_typetree_node(c, ver)) for c in (28, 83, 49, 142, 128))
    if trees in seen: continue
    seen[trees] = 1
    fmt = 15 if M < (5, 5) else 17 if M < (2019, 1) else 21 if M < (2020, 1) else 22
    name = str(ver)
    res = bytearray(b'\0' * 32)
    recs, want = [], []
    def far(d):
        while len(res) % 16: res.append(0)
        res.extend(d)
        return len(res) - len(d)
    def tex(i, n, w, h, f, mips, data, inside, ext, body):
        v = {'m_Name': n, 'm_Width': w, 'm_Height': h, 'm_CompleteImageSize': len(data), 'm_TextureFormat': f, 'm_MipCount': mips,
             'm_MipMap': mips > 1, 'm_ImageCount': 1, 'm_TextureDimension': 2, 'm_IsReadable': 1}
        if inside or M < (5, 3): v['image data'] = data
        else: v |= {'m_StreamData.offset': far(data), 'm_StreamData.size': len(data), 'm_StreamData.path': 'archive:/x/' + name + '.assets.resS'}
        recs.append((i, 28, record(28, ver, v)))
        want.append((f'Texture2D/{n}.{ext}', len(body), hashlib.md5(body).hexdigest()))
    tex(1, 'rgba', 8, 4, 4, 4, d := noise(8*4*4 + 4*2*4 + 2*4 + 4, 1), True, 'dds', d)
    tex(2, 'dxt5', 16, 16, 12, 1, d := noise(256, 2), False, 'dds', d)
    tex(3, 'crunch', 16, 16, 29, 1, d := noise(77, 3), False, 'crn', d)
    tex(4, 'rgb', 5, 3, 3, 1, d := noise(45, 4), True, 'dds', d)
    tex(5, 'etc2', 8, 8, 47, 1, d := noise(64, 5), False, 'ktx', d)
    snd = b'FSB5' + noise(100, 6)
    recs.append((6, 83, record(83, ver, {'m_Name': 'beep', 'm_Resource.m_Source': name + '.resource', 'm_Resource.m_Offset': 16, 'm_Resource.m_Size': len(snd)})))
    want.append(('AudioClip/beep.fsb', len(snd), hashlib.md5(snd).hexdigest()))
    txt = 'grüße\nzwei\n'
    recs.append((-7, 49, record(49, ver, {'m_Name': 'note', 'm_Script': txt})))
    want.append(('assets/texts/note.txt', len(txt.encode()), hashlib.md5(txt.encode()).hexdigest()))
    ttf = b'\0\1\0\0' + noise(300, 8)
    recs.append((8, 128, record(128, ver, {'m_Name': 'Arial', 'm_FontData': ttf})))
    want.append(('Font/Arial.ttf', len(ttf), hashlib.md5(ttf).hexdigest()))
    b = record(142, ver, {'m_Name': 'bun', 'm_PreloadTable': [(0, 5), (1, 6)], 'm_Container': [('assets/texts/note.bytes', (0, 1, (0, -7)))]})
    recs.append((9, 142, b))
    want.append(('AssetBundle/bun.dat', len(b), hashlib.md5(b).hexdigest()))
    open(f'{out}/{name}.assets', 'wb').write(serial(ver, recs, fmt))
    open(f'{out}/{name}.assets.resS', 'wb').write(res)
    open(f'{out}/{name}.resource', 'wb').write(bytes(16) + snd + b'end')
    with open(f'{out}/{name}.want', 'w') as f:
        for n, l, h in want: f.write(f'{h} {l} {n}\n')
print(len(seen), 'versions')
