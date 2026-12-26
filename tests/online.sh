#!/bin/bash
# Unpacks what mk_online.py made and compares. usage: online.sh <r7z> <folder> <scratch>
R=$(realpath "$1"); D=$(realpath "$2"); mkdir -p "$3"; cd "$3" || exit 2; ok=0; bad=0; export R7Z_HOME=$D/home
one() { # name, file to open
  rm -rf o; "$R" x -y -oo "$2" > log 2>&1; c=$?
  if [ $c -le 1 ] && (cd o && find . -type f -printf '%P\n' | LC_ALL=C sort | xargs -d '\n' md5sum) | cmp -s - <(LC_ALL=C sort -k2 "$D/$1.txt"); then ok=$((ok+1)); else bad=$((bad+1)); echo "FAIL $1 ($c) $(grep -m3 -iE 'error' log)"; (cd o 2>/dev/null && find . -type f -printf '%P\n' | LC_ALL=C sort | xargs -d '\n' md5sum) | diff - <(LC_ALL=C sort -k2 "$D/$1.txt") | head -6; fi
}
for n in tvfs wow0 wow1 wow2 wow3 sc1 d3; do one $n "$D/$n/.build.info"; done
one tvfs "$(ls "$D"/tvfs/Data/data/03*02.idx)"
S=$D/ff/game/sqpack/ffxiv
one ff_exd $S/0a0000.win32.index; one ff_exd $S/0a0000.win32.index2; one ff_exd $S/0a0000.win32.dat0
one ff_music $S/0c0000.win32.index; one ff_music $S/0c0000.win32.index2; one ff_bg $S/020000.win32.index; one ff_chara $S/040000.win32.index; one ff_chara $S/040000.win32.index2; one ff_ui $S/060000.win32.index
echo "passed $ok, failed $bad"
