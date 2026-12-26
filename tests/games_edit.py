#!/usr/bin/env python3
"""Changes one file in every archive that can be written, and checks that the
rest stays the same. usage: games_edit.py <r7z> <scratch> <folder>..."""
import glob, os, shutil, subprocess, sys
R, T = os.path.abspath(sys.argv[1]), os.path.abspath(sys.argv[2]); ok = bad = no = 0
def run(*a, cwd=None): r = subprocess.run([R, *a, "-y"], cwd=cwd, capture_output=True, text=True, errors="replace"); return r.returncode, r.stdout + r.stderr
def tree(d): return {os.path.relpath(os.path.join(p, n), d): open(os.path.join(p, n), "rb").read() for p, _, f in os.walk(d) for n in f if n not in ("(listfile)", "(attributes)", "(signature)")}
for folder in sys.argv[3:]:
    os.environ["R7Z_HOME"] = T + "/home"; shutil.rmtree(T + "/home", ignore_errors=True)
    if os.path.isdir(folder + "/home"): shutil.copytree(folder + "/home", T + "/home"); os.environ["R7Z_KEYS"] = folder + "/test.key"
    else: os.environ.pop("R7Z_KEYS", None)
    w = T + "/w"; shutil.rmtree(w, ignore_errors=True); shutil.copytree(folder, w, ignore=shutil.ignore_patterns("*.d", "*.want"))
    for a in sorted(f for f in glob.glob(w + "/*") if os.path.isfile(f)):
        x = T + "/x"; shutil.rmtree(x, ignore_errors=True); c, o = run("x", a, "-o" + x)
        if c or not os.path.isdir(x): continue
        was = tree(x); ks = sorted(k for k in was if was[k])
        if not ks: continue
        k = ks[len(ks) // 2]; new = was[k] + was[k][: 16 + len(was[k]) // 8] + b"!"; d = T + "/in"; shutil.rmtree(d, ignore_errors=True)
        os.makedirs(os.path.dirname(os.path.join(d, k)), exist_ok=True); open(os.path.join(d, k), "wb").write(new)
        c, o = run("u", a, "-up1q1r2x2y2z2w2", *os.listdir(d), cwd=d)
        if c:
            no += 1; print("--", os.path.basename(a), [l for l in o.splitlines() if l.strip() and "rror:" not in l][-2:]); continue
        shutil.rmtree(x); c, o = run("x", a, "-o" + x); now = tree(x) if os.path.isdir(x) else {}; was[k] = new
        if c == 0 and now == was: ok += 1
        else: bad += 1; print("FAIL", os.path.basename(a), k, c, [q for q in was if now.get(q) != was[q]][:4], [q for q in now if q not in was][:4], [l for l in o.splitlines() if "rror" in l][:3])
print(ok, "passed,", bad, "failed,", no, "cannot be changed"); sys.exit(bad > 0)
