#!/bin/bash
# Tries the file associations of this user, and a double click. Changes the
# settings of the account, so for a test machine only. Needs a screen.
# usage: types.sh <installed r7zfm>
F=$1; bad=0; T=$(mktemp -d); cd "$T" || exit 1
check() { if [ "$2" = 0 ]; then echo "ok    $1"; else echo "::error::$1"; bad=1; fi; }
who() { "$F" --print-openers | awk -F '\t' -v e="$1" '$1 == e { print $2 " " $3 }'; }
mac() { [ "$(uname)" = Darwin ]; }
S=${XDG_CONFIG_HOME:-$HOME/.config}/r7z
printf hello > hello.txt; R=$(dirname "$F")/r7z; for n in first second; do "$R" a $n.7z hello.txt > /dev/null; done; head -c 5000 /dev/urandom > rare.uha
# Opens a file the way a double click does, and waits for r7z to have done so.
double() {
    if mac; then open "$T/$1"; else gio open "$T/$1" > /dev/null 2>&1; fi
    for _ in $(seq 30); do sleep 1; grep -qs "recent=.*/$1" -r "$S" && return 0; done; return 1
}
stop() { pkill -x r7zfm; sleep 2; }
if mac; then /System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister -f "${F%/Contents/*}"; sleep 3; fi
echo "before: zip $(who zip), 7z $(who 7z), uha $(who uha), pdf $(who pdf)"
[ "$(who uha)" = "r7z r7z" ]; check "a type nobody else has opens with r7z once installed" $?
if ! mac; then gio info -a standard::content-type rare.uha | grep -q application/x-r7z-uha; check "the system knows a rare type" $?; fi
[[ "$(who dat) $(who config)" != *r7z* ]]; check "leaves shared types alone" $?
"$F" --register-types dat config zip; [ "$(who dat) $(who config) $(who zip)" = "r7z r7z r7z r7z r7z r7z" ]; check "opens a shared type once it is chosen" $?; "$F" --unregister-types
Z=$(who zip); P=$(who pdf)
time "$F" --register-types; check "sets the types" $?
"$F" --print-openers > all; n=$(awk -F '\t' '$2 == "r7z"' all | wc -l); echo "$n types open with r7z"; [ "$n" -ge 290 ]; check "hundreds of types" $?
for e in 7z zip rar gz tgz uha rpf cab; do [ "$(who $e)" = "r7z r7z" ]; check "$e opens with r7z" $?; done
[ "$(who pdf)" = "$P" ]; check "leaves pdf alone" $?
if mac; then [[ "$(who dmg)" != r7z* ]]; check "leaves dmg to the Mac" $?
else
    # Asked of the desktop itself, too
    for m in application/zip application/x-7z-compressed application/x-r7z-rpf; do [ "$(xdg-mime query default $m)" = r7z.desktop ]; check "xdg-mime: $m" $?; done
    gio mime application/zip | grep -q "r7z.desktop"; check "gio: zip" $?
fi
double first.7z; check "a double click opens the archive" $?
double second.7z; check "and another one while r7z runs" $?
if mac; then [ "$(pgrep -x r7zfm | wc -l)" -eq 1 ]; check "in the same window" $?; screencapture -x "${PIC:-/dev/null}" || true; fi
stop
"$F" --unregister-types; check "takes the types back" $?
echo "after: zip $(who zip), 7z $(who 7z), uha $(who uha)"
[ "$(who zip)" = "$Z" ]; check "zip is with its old program again" $?
exit $bad
