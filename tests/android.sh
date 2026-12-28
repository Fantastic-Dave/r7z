#!/bin/bash
# Tries the app on a running emulator. usage: android.sh <signed apk> <r7z for this computer> <folder for pictures>
set -e
A=$1; R=$2; P=$3; I=io.github.fantasticdave.r7z; D=/sdcard/Download; T=$(mktemp -d); mkdir -p "$P"
say() { echo "ok    $1"; }; die() { echo "::error::$1"; adb exec-out screencap -p > "$P/failed.png"; adb logcat -d | grep -iE "r7z|RustStd|FATAL|AndroidRuntime|DEBUG  " | tail -60; exit 1; }
pic() { sleep "${2:-3}"; adb exec-out screencap -p > "$P/$1.png"; }
alive() { adb shell pidof $I > /dev/null || die "$1: the app is gone"; say "$1"; }
adb install -r "$A" > /dev/null; say "installs"
adb logcat -c; adb shell am start -W -n $I/.Main > /dev/null; pic 1-access 6; alive "starts and asks for the files"
adb shell appops set --uid $I MANAGE_EXTERNAL_STORAGE allow
mkdir "$T/in"; seq 100000 > "$T/in/numbers.txt"; head -c 2000000 /dev/urandom > "$T/in/noise.bin"; "$R" a "$T/test.7z" "$T/in/." > /dev/null; cp "$T/test.7z" "$T/shared.7z"
adb push "$T/test.7z" $D/ > /dev/null; adb push "$T/shared.7z" $D/ > /dev/null
pic 2-home 5; alive "shows the start page"
# From another app, the way a mail program or a browser does it
adb shell am broadcast -a android.intent.action.MEDIA_SCANNER_SCAN_FILE -d file://$D/shared.7z > /dev/null; adb shell cmd media.scan_file $D/shared.7z > /dev/null 2>&1 || true; sleep 4
U=$(adb shell "content query --uri content://media/external/file --projection _id --where \"_display_name='shared.7z'\"" | sed -n 's/.*_id=\([0-9]*\).*/\1/p' | head -1)
[ -n "$U" ] || die "no address for the file"
adb shell am start -W -a android.intent.action.VIEW -d content://media/external/file/$U -t application/x-7z-compressed --grant-read-uri-permission -n $I/.Main > /dev/null
pic 3-shared 5; alive "takes a file from another app"
# Unpack it: the first button below the files
read -r W H < <(adb shell wm size | sed -n 's/.*: \([0-9]*\)x\([0-9]*\).*/\1 \2/p'); S=$(adb shell wm density | sed 's/.*: //' | tail -1)
N=$(adb shell dumpsys window | sed -n 's/.*type=navigationBars.*frame=\[0,\([0-9]*\)\].*/\1/p' | head -1); [ -n "$N" ] || N=$((H - 48 * S / 160))
adb shell input tap $((W / 6)) $((N - 30 * S / 160)); pic 4-extract 3
adb shell input keyevent KEYCODE_BACK; pic 5-back 2; alive "back closes the window only"
adb shell input tap $((W / 6)) $((N - 30 * S / 160)); sleep 2; adb shell input keyevent KEYCODE_ENTER; pic 6-done 5
adb shell "cat $D/shared/numbers.txt" | cmp - "$T/in/numbers.txt" && adb shell "cat $D/shared/noise.bin" | cmp - "$T/in/noise.bin" || die "unpacks to Download"
say "unpacks to Download"
adb shell settings put system accelerometer_rotation 0; adb shell settings put system user_rotation 1; pic 7-turned 4; alive "survives turning"; adb shell settings put system user_rotation 0
adb shell input keyevent KEYCODE_HOME; sleep 2; adb shell am start -W -n $I/.Main > /dev/null; pic 8-again 3; alive "comes back"
adb shell cmd uimode night yes; pic 9-dark 3; alive "goes dark"
