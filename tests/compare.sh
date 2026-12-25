#!/bin/bash
# Extract each sample with 7z and r7z and compare results.
# Usage: compare.sh <r7z> <files...>
export LC_ALL=C.UTF-8; R=$(realpath "$1"); shift; T=$(mktemp -d); same=0; diffc=0; better=0; both=0
for f in "$@"; do f=$(realpath "$f"); rm -rf $T/*; mkdir $T/a $T/b
 (cd $T/a; timeout 60 7z x -y ${P:--px} "$f" </dev/null >../la 2>&1); a=$?
 (cd $T/b; timeout 60 "$R" x -y ${P:--px} "$f" </dev/null >../lb 2>&1); b=$?
 n=$(basename "$f")
 if grep -q "panicked" $T/lb || [ $b = 124 ] || [ $b -ge 128 ] && [ $b != 255 ]; then echo "CRASH/HANG $n rc=$b $(grep -m1 panicked -A1 $T/lb | tr '\n' ' ')"; diffc=$((diffc+1)); continue; fi
 if diff -r $T/a $T/b >$T/d 2>&1; then if [ $a = 0 ] && [ $b != 0 ]; then echo "STATUS $n 7z=ok r7z=$b $(grep -m1 -i 'error\|warn' -A1 $T/lb | tr '\n' ' ')"; diffc=$((diffc+1)); elif [ $a = 0 ]; then same=$((same+1)); else both=$((both+1)); fi
 elif [ $a != 0 ] && [ $b = 0 ]; then better=$((better+1)); [ -n "$V" ] && echo "better $n"
 elif [ $a != 0 ]; then both=$((both+1)); [ -n "$V" ] && echo "partial $n"
 else echo "DIFF $n 7z=$a r7z=$b | $(head -2 $T/d | cut -c1-150 | sed "s#$T/##g" | tr '\n' ';') | $(grep -m1 -i error -A1 $T/lb | tr '\n' ' ')"; diffc=$((diffc+1)); fi
done
echo "same $same, both reject or partial $both, only r7z ok $better, PROBLEMS $diffc"; rm -rf $T
