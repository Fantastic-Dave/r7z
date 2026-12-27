#!/bin/bash
# Archives made by 7-Zip must extract with r7z and the other way round.
# Usage: interop.sh <r7z> [workdir]
export LC_ALL=C.UTF-8; R=$(realpath "$1"); W=${2:-$(mktemp -d)}; mkdir -p "$W"; cd "$W" || exit 1
rm -rf in o x.*; mkdir -p in/sub/deep "in/emptydir"
cp /usr/bin/ls in/prog; cp /usr/bin/bash in/sub/bash; seq 1 60000 > in/numbers.txt
head -c 300000 /dev/urandom > in/random.bin; : > in/zero; printf x > in/one
head -c 2000000 /dev/zero > in/zeros; echo héllo > "in/sub/ünï cödé.txt"
cat /usr/include/*.h > in/sub/deep/headers.h
python3 -c "
import struct,math
d=b''.join(struct.pack('<hh',int(9000*math.sin(i/20)),int(7000*math.sin(i/31))) for i in range(60000))
open('in/tone.wav','wb').write(b'RIFF'+struct.pack('<I',36+len(d))+b'WAVEfmt '+struct.pack('<IHHIIHH',16,1,2,44100,176400,4,16)+b'data'+struct.pack('<I',len(d))+d)"
touch -d '2021-03-04 05:06:08' in/numbers.txt
ok=0; bad=0
chk(){ if diff -r in o/in >/dev/null 2>&1; then ok=$((ok+1)); else bad=$((bad+1)); echo "FAIL $1"; fi; rm -rf o; }
pair(){ # ext, switches: both directions
  local e=$1; shift
  rm -f x.*; 7z a -y "x.$e" in "$@" >l1 2>&1 || { echo "7z cannot: $*"; tail -3 l1; }
  "$R" x -y -oo "x.$e" ${P:-} >l2 2>&1 </dev/null || { echo "r7z x failed: $e $*"; grep -i error l2 | head -3; }
  chk "7z->r7z $e $*"
  rm -f x.*; "$R" a "x.$e" in "$@" >l3 2>&1 </dev/null || { echo "r7z a failed: $e $*"; tail -4 l3; }
  7z t ${P:-} "x.$e" >l4 2>&1 || { echo "7z t failed: $e $*"; grep -A3 -i error l4 | head -5; }
  7z x -y -oo "x.$e" ${P:-} >l4 2>&1
  chk "r7z->7z $e $*"
  "$R" x -y -oo "x.$e" ${P:-} >l2 2>&1 </dev/null; chk "r7z->r7z $e $*"
}
for l in 0 1 3 5 7 9; do pair 7z -mx$l; pair zip -mx$l; done
pair 7z -ms=off; pair 7z -ms=1m; pair 7z -mhc=off
for m in LZMA PPMd BZip2 Deflate Deflate64 Copy; do pair 7z -m0=$m; done
for f in BCJ BCJ2 Delta:4 ARM ARMT PPC SPARC IA64 ARM64; do pair 7z -mf=$f; done
pair 7z -m0=LZMA:lc=4:lp=2:pb=0; pair 7z -m0=PPMd:o=32:mem=64k; pair 7z -m0=lzma2:d=1m:c=2m -mmt4
P=-ppässword; pair 7z $P; pair 7z $P -mhe=on; pair 7z $P -mhe -m0=PPMd -mf=BCJ2; pair 7z $P -mx9
# Once 7-Zip refused one in three of these, by the random bytes in them.
for i in $(seq 20); do rm -f x.7z; "$R" a x.7z in -mx9 -ppw >l1 2>&1 </dev/null; if 7z t x.7z -ppw >l4 2>&1; then ok=$((ok+1)); else bad=$((bad+1)); echo "FAIL encrypted, round $i"; fi; done
P=-psecret; for e in ZipCrypto AES128 AES192 AES256; do pair zip $P -mem=$e; done; P=
for m in LZMA PPMd BZip2 Deflate64 Copy; do pair zip -mm=$m; done
pair zip -mm=PPMd:o=16:mem=1m -mx9; pair tar
one(){ local e=$1; shift; for f in numbers.txt prog random.bin zero; do
  rm -rf x.* o; 7z a "x.$e" in/$f "$@" >/dev/null 2>&1; "$R" x -y -oo "x.$e" >l2 2>&1 </dev/null; cmp -s in/$f "$(find o -type f | head -1)" && ok=$((ok+1)) || { bad=$((bad+1)); echo "FAIL 7z->r7z $e $f"; }
  rm -rf x.* o; "$R" a "x.$e" in/$f "$@" >l3 2>&1 </dev/null; 7z x -y -oo "x.$e" >/dev/null 2>&1; cmp -s in/$f "$(find o -type f | head -1)" && ok=$((ok+1)) || { bad=$((bad+1)); echo "FAIL r7z->7z $e $f"; tail -3 l3; }
done; }
one gz; one gz -mx9; one bz2; one bz2 -mx9; one xz; one xz -mmt4 -md=1m; one xz -mx1
# native tools
rm -rf o x.*; tar czf x.tgz in; "$R" x -y -oo x.tgz >/dev/null; "$R" x -y -oo o/x.tar >/dev/null; rm -f o/x.tar; chk "gnu tar.gz"
for fm in gnu pax ustar v7; do rm -f x.*; tar --format=$fm -cf x.tar in 2>/dev/null; "$R" x -y -oo x.tar >/dev/null; [ $fm = v7 ] && rm -rf o || chk "tar $fm"; done
rm -f x.*; "$R" a x.tar in >/dev/null; mkdir o; tar xf x.tar -C o; chk "r7z tar -> tar"
rm -f x.*; "$R" a -mm=pax x.tar in >/dev/null; mkdir o; tar xf x.tar -C o 2>l5; chk "r7z pax -> tar"
rm -f x.*; zip -qr x.zip in; "$R" x -y -oo x.zip >/dev/null; chk "info-zip"
rm -f x.*; "$R" a x.zip in >/dev/null; unzip -q x.zip -d o; chk "r7z -> unzip"
rm -f x.*; tar cf - in | zstd -q -o x.tar.zst; "$R" x -y -oo x.tar.zst >/dev/null; "$R" x -y -oo o/x.tar >/dev/null; rm -f o/x.tar; chk zstd
rm -f x.*; tar cf x.tar in; compress -f x.tar; "$R" x -y -oo x.tar.Z >/dev/null; "$R" x -y -oo o/x.tar >/dev/null; rm -f o/x.tar; chk compress
rm -f x.*; tar cf - in | xz --lzma2=dict=1MiB --block-size=1MiB -C sha256 > x.txz; "$R" x -y -oo x.txz >/dev/null; "$R" x -y -oo o/x.tar >/dev/null; rm -f o/x.tar; chk "xz multi-block"
# volumes, updates, rename, delete, sfx
rm -f x.*; "$R" a -v500k x.7z in >/dev/null; 7z x -y -oo x.7z.001 >/dev/null; chk "r7z volumes -> 7z"
rm -f x.*; 7z a -v300k x.7z in >/dev/null; "$R" x -y -oo x.7z.001 >/dev/null; chk "7z volumes -> r7z"
for e in 7z zip; do rm -f x.*; 7z a x.$e in/sub >/dev/null; (cd in; "$R" a ../x.$e prog numbers.txt >/dev/null); "$R" d x.$e prog >/dev/null; "$R" rn x.$e numbers.txt nn.txt >/dev/null
 7z t x.$e >/dev/null || echo "FAIL update test $e"; n=$(7z l -ba x.$e | awk '{print $NF}' | sort | tr '\n' ' '); case "$n" in *nn.txt*) ok=$((ok+1));; *) bad=$((bad+1)); echo "FAIL update $e: $n";; esac; case "$n" in *prog*) echo "FAIL delete $e";; esac; done
for h in CRC32 CRC64 SHA256 SHA1 BLAKE2sp; do a=$(7z h -scrc$h in | grep "for data"); b=$("$R" h -scrc$h in | grep "for data"); [ "$(echo $a)" = "$(echo $b)" ] && ok=$((ok+1)) || { bad=$((bad+1)); echo "FAIL hash $h"; echo "$a"; echo "$b"; }; done
[ "$("$R" h -scrcSHA512 in/prog | grep -o '[0-9a-f]\{128\}' | head -1)" = "$(sha512sum in/prog | cut -d' ' -f1)" ] && ok=$((ok+1)) || echo FAIL sha512
echo "passed $ok, failed $bad"; [ $bad = 0 ]
