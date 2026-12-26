#!/usr/bin/env python3
"""Replaces every object of Unity files that can be, and reads them back, for
bundles with UnityPy too. usage: unity_edit.py <r7z> <scratch> <file>..."""
import os, shutil, subprocess, sys
R, T = os.path.abspath(sys.argv[1]), os.path.abspath(sys.argv[2]); ok = bad = 0
def run(*a, cwd=None): r = subprocess.run([R, *a, "-y"], cwd=cwd, capture_output=True, text=True, errors="replace"); return r.returncode, r.stdout + r.stderr
def tree(d): return {os.path.relpath(os.path.join(p, n), d): open(os.path.join(p, n), "rb").read() for p, _, f in os.walk(d) for n in f}
for a in sys.argv[3:]:
    w = T + "/w"; shutil.rmtree(w, ignore_errors=True); os.makedirs(w); stem = a.rsplit(".", 1)[0]
    b = w + "/" + os.path.basename(a); shutil.copy(a, b)
    for x in (a + ".resS", stem + ".resource"):
        if os.path.exists(x): shutil.copy(x, w)
    x = T + "/x"; shutil.rmtree(x, ignore_errors=True); run("x", b, "-o" + x); was = tree(x); d = T + "/in"; shutil.rmtree(d, ignore_errors=True); os.makedirs(d); n = 0
    for k, v in was.items():
        e = k.rsplit(".", 1)[-1]; h = {"dds": 148 if v[84:88] == b"DX10" else 128, "astc": 16, "ktx": 68, "crn": 0}.get(e)
        if e == "fsb" and a.endswith(".assets"): continue
        if h is not None: v = v[:h] + bytes(c ^ 85 for c in v[h:])
        elif e in ("txt", "ttf", "otf", "fsb"): v = v + b"more of it" * 9
        else: continue
        was[k] = v; q = os.path.join(d, k); os.makedirs(os.path.dirname(q), exist_ok=True); open(q, "wb").write(v); n += 1
    c, o = run("u", b, "-up1q1r2x2y2z2w2", *os.listdir(d), cwd=d) if n else (0, "")
    shutil.rmtree(x); c2, o2 = run("x", b, "-o" + x); now = tree(x) if os.path.isdir(x) else {}
    good = c == 0 and c2 == 0 and now == was and n
    if not a.endswith(".assets") and good:
        import UnityPy
        for y in UnityPy.load(b).objects:
            z = y.read()
            if y.type.name == "Texture2D": q = bytes(z.get_image_data()); good &= any(v.endswith(q) and q for v in was.values())
            if y.type.name == "AudioClip": good &= any(bytes(z.m_AudioData or b"") == v for v in was.values()) if getattr(z, "m_AudioData", None) else good
    ok += bool(good); bad += not good
    if not good: print("FAIL", os.path.basename(a), n, c, c2, [k for k in was if now.get(k) != was[k]][:5], (o + o2)[-200:] if c or c2 else "")
print(ok, "passed,", bad, "failed"); sys.exit(bad > 0)
