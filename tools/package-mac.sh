#!/bin/bash
# Makes r7z.app for both kinds of Mac, in a .dmg.
# usage: tools/package-mac.sh <programs for Apple chips> <programs for Intel> <results>
set -e
S=$(cd "$1"; pwd); I=$(cd "$2"; pwd); mkdir -p "$3"; O=$(cd "$3"; pwd); cd "$(dirname "$0")/.."
V=$(sed -n '/^\[workspace.package\]/,/^\[/s/^version = "\(.*\)"$/\1/p' Cargo.toml)
H=$S; [ "$(uname -m)" = arm64 ] || H=$I # the one that runs here
W=$(mktemp -d); C=$W/disk/r7z.app/Contents; mkdir -p "$C/MacOS" "$C/Resources/names"
for p in r7z r7zfm r7z-sfx; do lipo -create "$S/$p" "$I/$p" -output "$C/MacOS/$p"; done
cp assets/names/*.zst "$C/Resources/names/"; cp README.md THIRD-PARTY.txt LICENSE-*.txt "$C/Resources/"
# Icons on a Mac have some room around them.
mkdir "$W/r7z.iconset"; sips -z 824 824 assets/r7z.png --out "$W/s.png" > /dev/null; sips -p 1024 1024 "$W/s.png" --out "$W/l.png" > /dev/null
for n in 16 32 128 256 512; do
    sips -z $n $n "$W/l.png" --out "$W/r7z.iconset/icon_${n}x$n.png" > /dev/null; sips -z $((n * 2)) $((n * 2)) "$W/l.png" --out "$W/r7z.iconset/icon_${n}x$n@2x.png" > /dev/null
done
iconutil -c icns "$W/r7z.iconset" -o "$C/Resources/r7z.icns"
cat > "$C/Info.plist" <<P
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleName</key><string>r7z</string>
<key>CFBundleIdentifier</key><string>io.github.fantastic-dave.r7z</string>
<key>CFBundleExecutable</key><string>r7zfm</string>
<key>CFBundleIconFile</key><string>r7z</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>$V</string>
<key>CFBundleVersion</key><string>$V</string>
<key>LSMinimumSystemVersion</key><string>11.0</string>
<key>LSApplicationCategoryType</key><string>public.app-category.utilities</string>
<key>NSHighResolutionCapable</key><true/>
$("$H/r7zfm" --print-mac-types)
</dict></plist>
P
plutil -lint "$C/Info.plist"
# Signed by nobody in particular, which Apple's chips ask for at the least.
for p in r7z r7z-sfx; do codesign --force -s - "$C/MacOS/$p"; done
codesign --force -s - "$W/disk/r7z.app"; codesign --verify --deep --strict "$W/disk/r7z.app"
ln -s /Applications "$W/disk/Applications"
hdiutil create -volname "r7z $V" -srcfolder "$W/disk" -format UDZO -fs HFS+ -ov "$O/r7z-macos.dmg" > /dev/null
rm -r "$W"
