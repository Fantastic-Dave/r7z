import subprocess,sys,os,hashlib,glob
R,d=sys.argv[1:3]; bad=0;n=0
for a in sorted(glob.glob(d+'/*.assets')):
    for l in open(a[:-7]+'.want'):
        h,ln,name=l.rstrip('\n').split(' ',2); ln=int(ln); n+=1
        o=subprocess.run([R,'e','-so',a,name],capture_output=True).stdout
        if len(o)<ln or hashlib.md5(o[len(o)-ln:]).hexdigest()!=h and not name.endswith('.ktx') :
            bad+=1; print(os.path.basename(a),name,len(o),ln)
        if name.endswith('ktx') and hashlib.md5(o[-ln:]).hexdigest()!=h: bad+=1; print(os.path.basename(a),name,'ktx')
print(n,'checked',bad,'bad')
