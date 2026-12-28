#!/bin/bash
# Makes a .tar.gz and a .deb. usage: tools/package-linux.sh <programs> <results> <x64|arm64>
set -e
T=$(realpath "$1"); mkdir -p "$2"; O=$(realpath "$2"); A=$3; cd "$(dirname "$0")/.."
V=$(sed -n '/^\[workspace.package\]/,/^\[/s/^version = "\(.*\)"$/\1/p' Cargo.toml)
W=$(mktemp -d); "$T/r7zfm" --print-linux-entry > "$W/r7z.desktop"; "$T/r7zfm" --print-linux-types > "$W/r7z.xml"; D=$W/r7z-linux-$A
fill() { mkdir -p "$1/names"; install -m 755 "$T/r7z" "$T/r7zfm" "$T/r7z-sfx" "$1/"; install -m 644 assets/names/*.zst "$1/names/"; }
fill "$D"; install -m 644 README.md SECURITY.md THIRD-PARTY.txt LICENSE-*.txt assets/r7z.png "$D/"
tar -C "$W" --owner=0 --group=0 --numeric-owner -czf "$O/r7z-linux-$A.tar.gz" "r7z-linux-$A"

P=$W/deb; fill "$P/usr/lib/r7z"; mkdir -p "$P/DEBIAN" "$P/usr/bin" "$P/usr/share/doc/r7z"
ln -s ../lib/r7z/r7z ../lib/r7z/r7zfm "$P/usr/bin/"
install -Dm 644 "$W/r7z.desktop" "$P/usr/share/applications/r7z.desktop"; install -Dm 644 "$W/r7z.xml" "$P/usr/share/mime/packages/r7z.xml"
install -Dm 644 assets/r7z.png "$P/usr/share/icons/hicolor/1024x1024/apps/r7z.png"
install -m 644 README.md THIRD-PARTY.txt LICENSE-*.txt "$P/usr/share/doc/r7z/"
# The window loads its libraries when it starts, so the command line alone does without them.
cat > "$P/DEBIAN/control" <<C
Package: r7z
Version: $V
Architecture: $([ "$A" = arm64 ] && echo arm64 || echo amd64)
Maintainer: Fantastic-Dave <https://github.com/Fantastic-Dave/r7z/issues>
Installed-Size: $(du -sk "$P/usr" | cut -f1)
Depends: libc6 (>= 2.35), libgcc-s1
Recommends: libgl1, libegl1, libx11-6, libxcursor1, libxi6, libxkbcommon0, libxkbcommon-x11-0, libwayland-client0, xdg-desktop-portal, shared-mime-info, desktop-file-utils, fonts-open-sans, curl
Section: utils
Priority: optional
Homepage: https://github.com/Fantastic-Dave/r7z
Description: File archiver after 7-Zip, written in Rust
 Command line and file manager for archives, disc and disk images and
 game files.
C
dpkg-deb --root-owner-group -Zxz -b "$P" "$O/r7z-linux-$A.deb" > /dev/null
rm -r "$W"
