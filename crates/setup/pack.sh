#!/bin/bash
# Puts a folder of programs behind the installer.
# usage: pack.sh <r7z> <r7z-setup.exe> <folder> <installer to make>
set -e
R=$(realpath "$1"); S=$(realpath "$2"); O=$(realpath -m "$4"); T=$(mktemp -d); cd "$3"
"$R" a -mx=9 "$T/p.7z" * > /dev/null
{ cat "$S" "$T/p.7z"; python3 -c "import sys,struct; sys.stdout.buffer.write(b'r7zSETUP'+struct.pack('<Q',int(sys.argv[1])))" "$(stat -c %s "$S")"; } > "$O"
rm -r "$T"
