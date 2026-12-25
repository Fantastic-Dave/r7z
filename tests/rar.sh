#!/bin/bash
# Needs the `rar` tool to make samples. Usage: rar.sh <r7z> <dir with in/>
export LC_ALL=C.UTF-8; R=$(realpath $1); cd $2 || exit 1; ok=0; bad=0
t(){ local n="$1"; shift; rm -rf x*.rar x.r* o; rar a -r -idq "$@" in >l1 2>&1 || { echo "rar cannot: $n"; tail -2 l1; return; }
 f=$(ls x.rar x.part1.rar x.part01.rar 2>/dev/null | head -1); "$R" x -y -oo $P $f >l2 2>&1 </dev/null; if diff -r in o/in >/dev/null 2>&1; then ok=$((ok+1)); else bad=$((bad+1)); echo "FAIL $n"; grep -i error l2 | head -4; fi; }
for m in 0 1 3 5; do t "rar5 m$m" -m$m x.rar; done
t "rar5 solid" -s -m5 x.rar; t "rar5 64m dict" -md64m -s x.rar; t "rar5 volumes" -v300k x.rar; t "rar5 solid volumes" -s -v300k x.rar
P=-psecret; t "rar5 pw" -psecret x.rar; t "rar5 hp" -hpsecret x.rar; t "rar5 hp solid vol" -hpsecret -s -v400k x.rar; P=
t "rar5 blake2" -htb x.rar; t "rar7 dict" -ma5 -md6g x.rar
echo "passed $ok, failed $bad"; [ $bad = 0 ]
