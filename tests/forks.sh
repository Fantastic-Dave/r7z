#!/bin/bash
# Codecs and formats of 7-Zip ZS, checked both ways against its own build.
# usage: forks.sh <r7z> <7-Zip ZS 7zz> <empty work folder>
R=$(readlink -f "$1"); Z=$(readlink -f "$2"); W=$3
rm -rf "$W"; mkdir -p "$W/in/sub"; cd "$W" || exit 1
cat "$Z" > in/prog.bin; seq 1 300000 > in/nums.txt; head -c 3000000 /dev/urandom > in/rand.bin
head -c 9000000 /dev/zero > in/zero.bin; : > in/empty; echo hi > in/sub/small.txt
for i in $(seq 200); do cat in/sub/small.txt; seq $i 50; done > in/rep.txt
ok=0; bad=0
t() { if "${@:2}" > log 2>&1; then ok=$((ok+1)); else bad=$((bad+1)); echo "FAIL $1"; tail -4 log; fi; }
same() { rm -rf o; "$1" x "$2" -oo -y $3 && diff -r in o/in; }
one() { rm -rf o; "$1" x "$2" -oo -y && cmp "$3" o/*; }
for m in zstd brotli lz4 lz5 lizard; do
  for l in 1 3 5 9 11 17 22; do
    case $m-$l in brotli-1[7]|brotli-22|lz4-1[37]|lz4-22|lz5-17|lz5-22) continue;; esac
    x=$l; [ $m = lizard ] && x=$((l * 2 + 8))
    $Z a z.7z in -m0=$m -mx$x -y > /dev/null || echo "7zs cannot make $m $x"
    t "read 7z $m $x" same $R z.7z; rm -f z.7z
    $R a r.7z in -m0=$m -mx$l -y > log 2>&1 || tail -3 log
    t "write 7z $m $l" same $Z r.7z; t "own 7z $m $l" same $R r.7z; rm -f r.7z
  done
  e=$m; case $m in zstd) e=zst;; brotli) e=br;; lizard) e=liz;; esac
  for f in prog.bin nums.txt zero.bin sub/small.txt rand.bin; do
    $Z a -t$m z.$e in/$f -y > /dev/null; t "read $e $f" one $R z.$e in/$f; rm -f z.$e
    $R a -t$m r.$e in/$f -y > log 2>&1 || tail -3 log
    t "write $e $f" one $Z r.$e in/$f; t "own $e $f" one $R r.$e in/$f; rm -f r.$e
  done
done
for m in 20 25 30 35 39 40 45 49; do $Z a z.7z in -m0=lizard -mx$m > /dev/null; t "lizard $m" same $R z.7z; rm -f z.7z; done
for f in prog.bin nums.txt sub/small.txt empty; do
  $Z a -tlz z.lz in/$f > /dev/null 2>&1 && { t "read lz $f" one $R z.lz in/$f; rm -f z.lz; }
  $R a -tlzip r.lz in/$f > log 2>&1 || tail -3 log
  t "write lz $f" one $Z r.lz in/$f; t "own lz" one $R r.lz in/$f; rm -f r.lz
done
for c in XChaCha20 XChaCha20-Poly1305; do
  $Z a z.7z in -psecret -mem=$c > log 2>&1 || tail -3 log
  t "$c" same $R z.7z -psecret; $R t z.7z -pwrong > /dev/null 2>&1 && echo "FAIL $c wrong password accepted"; rm -f z.7z
done
for h in $($Z i | sed -n '/Hashers/,$p' | awk 'NF==3 {print $3}'); do
  a=$($Z h -scrc$h in/nums.txt | grep -i "for data" | awk '{print toupper($NF)}'); b=$($R h -scrc$h in/nums.txt | grep -i "for data" | awk '{print toupper($NF)}')
  # 7-Zip ZS prints this one byte swapped compared to xxhsum.
  [ $h = XXH3-64 ] && a=$(echo $a | fold -w2 | tac | tr -d '\n')
  [ -n "$b" ] && [ "$a" = "$b" ] && ok=$((ok+1)) || { bad=$((bad+1)); echo "FAIL hash $h $a $b"; }
done
echo "$ok passed, $bad failed"; [ $bad = 0 ]
