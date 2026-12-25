#!/usr/bin/env python3
"""Packs files the way "compact /exe" does into a mounted ntfs-3g volume
(mounted with streams_interface=windows). Needs libwim.
usage: mk_wof.py <source folder> <mounted folder>"""
import ctypes, os, struct, sys
L = ctypes.CDLL("libwim.so.15")
L.wimlib_compress.restype = ctypes.c_size_t
L.wimlib_compress.argtypes = [ctypes.c_char_p, ctypes.c_size_t, ctypes.c_char_p, ctypes.c_size_t, ctypes.c_void_p]
for alg, (kind, unit) in enumerate(((1, 4096), (2, 32768), (1, 8192), (1, 16384))):
    c = ctypes.c_void_p()
    assert L.wimlib_create_compressor(kind, ctypes.c_size_t(unit), 50, ctypes.byref(c)) == 0
    for n in os.listdir(sys.argv[1]):
        d = open(os.path.join(sys.argv[1], n), "rb").read()
        ch = []
        for i in range(0, len(d), unit):
            x = d[i:i + unit]; b = ctypes.create_string_buffer(unit)
            k = L.wimlib_compress(x, len(x), b, len(x) - 1, c)
            ch.append(b.raw[:k] if k else x)
        t, at = b"", 0
        for x in ch[:-1]: at += len(x); t += struct.pack("<I", at)
        os.makedirs(os.path.join(sys.argv[2], str(alg)), exist_ok=True)
        p = os.path.join(sys.argv[2], str(alg), n)
        open(p, "wb").truncate(len(d))
        open(p + ":WofCompressedData", "wb").write(t + b"".join(ch))
        os.setxattr(p, "system.ntfs_reparse_data", struct.pack("<IHHIIII", 0x80000017, 16, 0, 1, 2, 1, alg))
