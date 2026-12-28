#!/bin/bash
# Puts a folder of programs behind the installer.
# usage: pack.sh <r7z> <r7z-setup.exe> <folder> <installer to make>
set -e
R=$(realpath "$1"); S=$(realpath "$2"); O=$(realpath -m "$4"); T=$(mktemp -d); cd "$3"
"$R" a -mx=9 "$T/p.7z" * > /dev/null
N=$(wc -c < "$S"); H=$(printf '%016x' "$N"); L=
for i in 14 12 10 8 6 4 2 0; do L="$L\\x${H:$i:2}"; done
{ cat "$S" "$T/p.7z"; printf "r7zSETUP$L"; } > "$O"
rm -r "$T"
