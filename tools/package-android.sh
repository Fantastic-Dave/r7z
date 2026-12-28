#!/bin/bash
# Makes the app from the libraries: an APK without a signature.
# usage: tools/package-android.sh <folder with arm64-v8a/libr7z_android.so ...> <results>
# Needs ANDROID_HOME with a platform and build tools, and a JDK.
set -e
L=$(realpath "$1"); mkdir -p "$2"; O=$(realpath "$2"); cd "$(dirname "$0")/.."
V=$(sed -n '/^\[workspace.package\]/,/^\[/s/^version = "\(.*\)"$/\1/p' Cargo.toml); IFS=. read -r a b c <<< "$V"
B=$(ls -d "$ANDROID_HOME"/build-tools/* | sort -V | tail -1); J=$(ls "$ANDROID_HOME"/platforms/android-*/android.jar | sort -V | tail -1)
W=$(mktemp -d); mkdir -p "$W/classes" "$W/assets/names" "$W/apk/lib"
"$B/aapt2" compile --dir crates/android/res -o "$W/res.zip"
cp assets/names/*.zst "$W/assets/names/"
# Names of files as they are, not packed twice: the app reads them where they lie.
"$B/aapt2" link -o "$W/base.apk" -I "$J" --manifest crates/android/AndroidManifest.xml -A "$W/assets" -0 zst \
    --min-sdk-version 26 --target-sdk-version 34 --version-code $((a * 10000 + b * 100 + c)) --version-name "$V" "$W/res.zip"
javac -nowarn --release 11 -cp "$J" -d "$W/classes" $(find crates/android/java -name '*.java')
"$B/d8" --release --min-api 26 --lib "$J" --output "$W/apk" $(find "$W/classes" -name '*.class')
for d in "$L"/*/; do d=$(basename "$d"); mkdir -p "$W/apk/lib/$d"; cp "$L/$d/libr7z_android.so" "$W/apk/lib/$d/"; done
cp "$W/base.apk" "$W/all.apk"; (cd "$W/apk"; zip -q -9 -r "$W/all.apk" classes.dex lib)
"$B/zipalign" -f -P 16 4 "$W/all.apk" "$O/r7z-android-unsigned.apk"
rm -r "$W"
