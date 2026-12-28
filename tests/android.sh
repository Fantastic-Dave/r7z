#!/bin/bash
# Tries the app on a running emulator. usage: android.sh <signed apk> <r7z for this computer> <folder for pictures>
set -e; trap 'echo "::error::stopped at line $LINENO"; adb exec-out screencap -p > "$P/failed.png"' ERR
A=$1; R=$2; P=$3; I=io.github.fantasticdave.r7z; D=/sdcard/Download; T=$(mktemp -d); mkdir -p "$P"
adb() { timeout 60 "$(type -P adb)" "$@"; } # nothing here may hang
say() { echo "ok    $1"; }; die() {
    echo "::error::$1"; adb exec-out screencap -p > "$P/failed.png"; adb root > /dev/null 2>&1; sleep 4; local p; p=$(adb shell pidof $I | tr -d '\r')
    echo "--- why windows came and went"; adb logcat -d -b events | grep -E "wm_(relaunch|destroy|finish|restart|create).*r7z|am_(kill|proc_died|proc_start|crash).*r7z" | tail -20
    adb logcat -d | grep -E "Config changes|r7z" | cut -c1-260 | tail -40; [ -n "$p" ] || exit 1
    # What each thread waits for, and what the app has said
    adb shell "timeout 60 debuggerd -b $p" 2> /dev/null | grep -A28 -E '^"(android_main|main|ntasticdave)' | cut -c1-200 | head -90
    adb logcat -d --pid="$p" | cut -c1-240 | tail -60; adb logcat -d -b crash | tail -40; exit 1
}
pic() { sleep "${2:-3}"; adb exec-out screencap -p > "$P/$1.png"; }
# Running, in front, past its start picture, and not reported as frozen.
alive() {
    adb shell pidof $I > /dev/null || die "$1: the app is gone"
    local w; w=$(adb shell dumpsys window windows; adb shell dumpsys window | grep mCurrentFocus)
    ! grep -q "Splash Screen $I\|Not Responding: $I" <<< "$w" || die "$1: the app hangs"
    [ -n "$2" ] || grep -q "mCurrentFocus=.*$I/" <<< "$w" || die "$1: another window is in front"
    say "$1"
}
# Slow emulators have the system complain about its own parts.
adb shell settings put global hide_error_dialogs 1
adb install -r "$A" > /dev/null; say "installs"
adb logcat -c; adb shell am start -n $I/.Main > /dev/null; pic 1-access 10; alive "starts and asks for the files"
# Through the real question: Continue, then what Android asks.
tap() { # the middle of the part of the screen with this text
    adb shell uiautomator dump /sdcard/ui.xml > /dev/null; local b
    b=$(adb shell cat /sdcard/ui.xml | tr '>' '\n' | grep -iE "$1" | grep -o 'bounds="[^"]*"' | tail -1 | tr -c '0-9\n' ' ')
    [ -n "$b" ] || die "there is no \"$1\" to press"; read -r x0 y0 x1 y1 <<< "$b"; adb shell input tap $(((x0 + x1) / 2)) $(((y0 + y1) / 2)); sleep 3
}
read -r W H < <(adb shell wm size | sed -n 's/.*: \([0-9]*\)x\([0-9]*\).*/\1 \2/p'); S=$(adb shell wm density | sed 's/.*: //' | tail -1)
# Continue is somewhere in the middle: from there up and down until it is hit.
front() { adb shell dumpsys window | grep mCurrentFocus; }
for k in 53 50 47 44 56 59; do
    adb shell input tap $((W / 2)) $((H * k / 100)); sleep 4; front | grep -q "$I/" || break
done
adb exec-out screencap -p > "$P/1-question.png"
if [ "$(adb shell getprop ro.build.version.sdk | tr -d '\r')" -ge 30 ]; then
    tap 'text="Allow access|class="android.widget.Switch"'; pic 1-allowed 2; adb shell input keyevent KEYCODE_BACK
else
    tap 'text="allow"'
fi
mkdir "$T/in"; seq 100000 > "$T/in/numbers.txt"; head -c 2000000 /dev/urandom > "$T/in/noise.bin"; "$R" a "$T/test.7z" "$T/in/." > /dev/null; cp "$T/test.7z" "$T/shared.7z"
adb shell rm -rf $D/shared; adb push "$T/test.7z" $D/ > /dev/null; adb push "$T/shared.7z" $D/ > /dev/null
pic 2-home 5; alive "shows the start page"
# What Android would ask r7z to open: not the types that belong to other apps, unless they are turned on.
offers() { adb shell cmd package query-activities --brief -a android.intent.action.VIEW -c android.intent.category.DEFAULT -t "$1" -d "content://some.app/$2" | grep -q "$I/"; }
for t in "application/zip 7" "application/vnd.rar 7" "application/x-7z-compressed 7" "application/x-iso9660-image 7" "application/octet-stream 7" "image/x-coreldraw some.disc.cdr"; do offers $t || die "is not offered for $t"; done
for t in "application/java-archive 7" "application/pdf 7" "image/png 7"; do ! offers $t || die "is offered for $t"; done; say "is offered for its own types only"
# From another app, the way a mail program or a browser does it
adb shell am broadcast -a android.intent.action.MEDIA_SCANNER_SCAN_FILE -d file:///storage/emulated/0/Download/shared.7z > /dev/null; adb shell cmd media.scan_file $D/shared.7z > /dev/null 2>&1 || true; sleep 4
U=$(adb shell "content query --uri content://media/external/file --projection _id --where \"_data LIKE '%/shared.7z'\"" | sed -n 's/.*_id=\([0-9]*\).*/\1/p' | head -1)
[ -n "$U" ] || die "no address for the file"
adb shell am start -a android.intent.action.VIEW -d content://media/external/file/$U -t application/x-7z-compressed --grant-read-uri-permission -n $I/.Archives > /dev/null
pic 3-shared 5; alive "takes a file from another app"
# The same while r7z is not running
adb shell am force-stop $I; adb logcat -c; adb shell am start -a android.intent.action.VIEW -d content://media/external/file/$U -t application/x-7z-compressed --grant-read-uri-permission -n $I/.Archives > /dev/null
pic 3-started 8; alive "starts with a file from another app"
# Unpack it: the first button below the files
N=$(adb shell dumpsys window | sed -n 's/.*type=navigationBars.*frame=\[0,\([0-9]*\)\].*/\1/p' | head -1); [ -n "$N" ] || N=$((H - 48 * S / 160))
adb shell input tap $((W / 6)) $((N - 30 * S / 160)); pic 4-extract 3
adb shell input keyevent KEYCODE_BACK; pic 5-back 2; alive "back closes the window only"
adb shell input tap $((W / 6)) $((N - 30 * S / 160)); sleep 2; adb shell input keyevent KEYCODE_ENTER; pic 6-done 5
adb shell "cat $D/shared/numbers.txt" | cmp - "$T/in/numbers.txt" && adb shell "cat $D/shared/noise.bin" | cmp - "$T/in/noise.bin" || die "unpacks to Download"
say "unpacks to Download"
adb shell settings put system accelerometer_rotation 0; adb shell settings put system user_rotation 1; pic 7-turned 4; alive "survives turning"; adb shell settings put system user_rotation 0
adb shell input keyevent KEYCODE_HOME; sleep 2; adb shell am start -n $I/.Main > /dev/null; pic 8-again 3; alive "comes back"
adb shell cmd uimode night yes; pic 9-dark 5; alive "goes dark"
# An empty spot of the list must have turned dark, where the system can do so (Android 10 and later).
if [ "$(adb shell getprop ro.build.version.sdk | tr -d '\r')" -ge 29 ]; then
    adb exec-out screencap > "$T/raw"; V=$(od -An -tu1 -j $((16 + 4 * (W * (H / 2) + 40))) -N1 "$T/raw" | tr -d ' ')
    [ "$V" -lt 100 ] || die "follows dark mode: the list has brightness $V"; say "follows dark mode"
fi
# Android may take the window away at any time, and give it back later.
adb shell cmd uimode night no; adb shell settings put global always_finish_activities 1; adb shell input keyevent KEYCODE_HOME; sleep 5
adb shell am start -n $I/.Main > /dev/null; pic 10-afresh 6; alive "starts afresh after Android closed it"; adb shell settings put global always_finish_activities 0
