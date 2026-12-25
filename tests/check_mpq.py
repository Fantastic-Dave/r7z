import subprocess,sys,glob
R,d=sys.argv[1:3]; n=bad=0
def fnv(b):
    h=0xcbf29ce484222325
    for c in b: h=((h^c)*0x100000001b3)&(2**64-1)
    return '%016x'%h
for a in sorted(glob.glob(d+'/*.mpq')):
    if 'nolist' in a:
        r=subprocess.run([R,'t',a],capture_output=True,text=True); print(a, r.returncode, r.stdout[-300:].replace('\n',' | '), r.stderr[-400:]); continue
    for l in open(a+'.want'):
        h,s,name=l.rstrip('\n').split(' ',2); n+=1
        o=subprocess.run([R,'e','-so',a,name.replace('\\','/')],capture_output=True)
        if len(o.stdout)!=int(s) or fnv(o.stdout)!=h: bad+=1; print(a,name,len(o.stdout),s,o.stderr[-200:])
print(n,bad)
