#!/bin/bash
# Extracts every <file> that has a <file>.d next to it and compares.
# usage: samples.sh <r7z> <folder>...
R=$(readlink -f "$1"); shift; ok=0; bad=0; T=$(mktemp -d); [ -d "$1/home" ] && { cp -r "$1/home" "$T/home"; export R7Z_KEYS=$1/test.key; }; export R7Z_HOME=$T/home
for w in $(find "$@" -name "*.d" -type d -prune | sort); do
  f=${w%.d}; [ -f "$f" ] || continue
  rm -rf "$T/o"; "$R" x "$f" -o"$T/o" -y -psecret > "$T/log" 2>&1
  if diff -r --no-dereference "$w" "$T/o" > "$T/d" 2>&1; then ok=$((ok+1)); else bad=$((bad+1)); echo "FAIL $f"; grep -E "ERROR" -A2 "$T/log" | head -3; head -3 "$T/d" | cut -c1-200; fi
done
rm -rf "$T"; echo "$ok passed, $bad failed"; [ $bad = 0 ]
