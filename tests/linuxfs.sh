#!/bin/bash
# Compares what r7z takes out of Btrfs and XFS images with what Linux saw in
# them. usage: linuxfs.sh <r7z> <folder with *.img and ref/*.txt> <scratch>
R=$(realpath "$1"); D=$(realpath "$2"); mkdir -p "$3"; cd "$3" || exit 2; ok=0; bad=0; export TZ=UTC
for t in "$D"/ref/*.txt; do
  n=$(basename "$t" .txt); rm -rf m; mkdir m
  "$R" x -y -om -snl "$D/$n.img" > log 2>&1 || { echo "FAIL $n: $(grep -m2 -E 'ERR|rror' log)"; bad=$((bad+1)); continue; }
  { (cd m && find . -type f -printf '%P\n' | LC_ALL=C sort | xargs -d '\n' md5sum; find . -type l -printf '%P -> %l\n' | LC_ALL=C sort; find . -type d -printf 'd %P\n' | LC_ALL=C sort; find . -type f -printf '%P %s %TY-%Tm-%Td %TH:%TM:%.2TS\n' | LC_ALL=C sort); } > got
  if cmp -s got "$t"; then ok=$((ok+1)); else bad=$((bad+1)); echo "FAIL $n"; diff got "$t" | head -${LINES_SHOWN:-6}; fi
done
echo "passed $ok, failed $bad"
