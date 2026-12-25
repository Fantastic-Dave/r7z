#!/usr/bin/env python3
"""Speed, size and peak memory against the original (Linux).
Usage: bench.py <r7z> <7zz> <text file> <binary file> [runs]
Runs of both programs alternate; the best time and the peak memory are kept."""
import os, sys, tempfile, time

M, O, S, B = [os.path.abspath(p) for p in sys.argv[1:5]]
N = int(sys.argv[5]) if len(sys.argv) > 5 else 3
W = tempfile.mkdtemp()
ENV = {k: v for k, v in os.environ.items() if not k.startswith("MALLOC_")}

def run(a):
    t = time.perf_counter()
    p = os.fork()
    if p == 0:
        n = os.open("/dev/null", os.O_WRONLY)
        os.dup2(n, 1); os.dup2(n, 2)
        os.execve(a[0], a, ENV)
    _, st, ru = os.wait4(p, 0)
    if st: sys.exit(f"failed: {a}")
    return time.perf_counter() - t, ru.ru_maxrss / 1024

ops = [("LZMA2 fastest, text", "7z", S, ["-mx1"]), ("LZMA2 fastest, binary", "7z", B, ["-mx1"]),
       ("LZMA2 normal, text", "7z", S, ["-mx5"]), ("LZMA2 normal, binary", "7z", B, ["-mx5"]),
       ("LZMA2 ultra, text", "7z", S, ["-mx9"]), ("LZMA2 ultra, binary", "7z", B, ["-mx9"]),
       ("LZMA2 normal, 1 thread", "7z", S, ["-mx5", "-mmt1"]), ("PPMd, text", "7z", S, ["-m0=PPMd"]),
       ("zip normal, text", "zip", S, ["-mx5"]), ("zip ultra, text", "zip", S, ["-mx9"]),
       ("bzip2, text", "bz2", S, ["-mx5"]), ("AES-256 + LZMA2", "7z", S, ["-mx5", "-ppw"])]
print(f"{'':24}|{'compress s':^22}|{'extract s':^22}|{'memory MB':^18}| size")
print(f"{'':24}|{'orig':>7}{'r7z':>7}{'x':>7} |{'orig':>7}{'r7z':>7}{'x':>7} |{'orig':>8}{'r7z':>8}  |")
for name, ext, f, sw in ops:
    t = {(x, k): [9e9, 0] for x in "OM" for k in "at"}
    for _ in range(N):
        for x, exe in (("O", O), ("M", M)):
            fn = f"{W}/{x}.{ext}"
            if os.path.exists(fn): os.remove(fn)
            for k, a in (("a", [exe, "a", fn, f, "-y"] + sw), ("t", [exe, "t", f"{W}/{x}.{ext}"] + [s for s in sw if s.startswith("-p")])):
                s, m = run(a); c = t[x, k]
                t[x, k] = [min(c[0], s), max(c[1], m)]
    z = [os.path.getsize(f"{W}/{x}.{ext}") for x in "OM"]
    a, b, c, d = t["O", "a"], t["M", "a"], t["O", "t"], t["M", "t"]
    print(f"{name:24}|{a[0]:7.2f}{b[0]:7.2f}{b[0]/a[0]:7.2f} |{c[0]:7.2f}{d[0]:7.2f}{d[0]/c[0]:7.2f} |{a[1]:8.0f}{b[1]:8.0f}  | {(z[1]/z[0]-1)*100:+.2f}%", flush=True)
for x in "OM":
    for e in ("7z", "zip", "bz2"):
        if os.path.exists(f"{W}/{x}.{e}"): os.remove(f"{W}/{x}.{e}")
os.rmdir(W)
