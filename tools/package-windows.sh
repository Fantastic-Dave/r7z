#!/bin/bash
# Puts the finished Windows programs into an installer and a zip.
# usage: tools/package-windows.sh <folder with the programs> <folder for the results> [r7z that runs here]
set -e
T=$(realpath "$1"); mkdir -p "$2"; O=$(realpath "$2"); R=$(realpath "${3:-$1/r7z.exe}"); cd "$(dirname "$0")/.."
D=$O/r7z-windows-x64
mkdir "$D" "$D/names"
cp "$T/r7z.exe" "$T/r7zfm.exe" "$T/r7z-sfx.exe" README.md SECURITY.md THIRD-PARTY.txt LICENSE-*.txt "$D/"
cp assets/names/*.zst "$D/names/"
bash crates/setup/pack.sh "$R" "$T/r7z-setup.exe" "$D" "$O/r7z-setup-x64.exe"
cd "$O"; "$R" a -tzip -mx=9 r7z-windows-x64.zip r7z-windows-x64 > /dev/null
