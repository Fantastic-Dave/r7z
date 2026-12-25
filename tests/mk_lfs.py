import littlefs, os, sys
fs = littlefs.LittleFS(block_size=4096, block_count=1024)
src = sys.argv[1]
for d, ds, fs_ in os.walk(src):
    r = os.path.relpath(d, src)
    if r != ".": fs.mkdir(r)
    for f in fs_:
        p = os.path.join(d, f)
        if os.path.islink(p) or os.path.getsize(p) > 2000000: continue
        n = os.path.normpath(os.path.join(r, f))
        with fs.open(n, "wb") as o: o.write(open(p, "rb").read())
for i in range(50): fs.remove("dir/file_with_a_long_name_%d" % (i * 3 + 1))
with fs.open("nums.txt", "ab") as o: o.write(b"more")
open(sys.argv[2], "wb").write(fs.context.buffer)
