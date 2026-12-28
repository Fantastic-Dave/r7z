#!/bin/bash
# Has Linux or macOS read what r7z makes. usage: unix.sh <folder with the programs>
R=$1/r7z; bad=0; export LC_ALL=${LC_ALL:-en_US.UTF-8}
T=$(mktemp -d); cd "$T" || exit 1; mkdir -p "in/sub folder" m
check() { if [ "$2" = 0 ]; then echo "ok    $1"; else echo "::error::$1"; bad=1; fi; }
"$R" i > /dev/null; check "starts" $?
cp "$R" in/program; echo grüße > "in/sub folder/ü.txt"; head -c 3000001 /dev/urandom > in/noise; seq 200000 > in/numbers.txt
list in > want
(cd in && "$R" a ../a.7z . && "$R" a ../a.zip . && "$R" a ../a.tar . && "$R" a ../a.iso . -mlabel=R7ZTEST && "$R" a ../a.cpio . && "$R" a -tFAT ../fat.img . -msize=64m) > log 2>&1; check "makes archives" $?
# macOS writes ü as u and two dots: names are compared after joining them.
if [ "$(uname)" = Darwin ]; then join() { iconv -f UTF-8-MAC -t UTF-8; }; else join() { cat; }; fi
list() { (cd "$1" && find . -type f ! -path '*/.fseventsd/*' -exec cksum {} +) | join | sort; }
same() { list "$2" | diff want - > diff; local r=$?; check "$1" $r; [ $r = 0 ] || head -8 diff; }
for k in 7z zip tar iso cpio; do "$R" x a.$k -ox-$k -y > /dev/null; same "r7z reads its $k" x-$k; done
mkdir z t; unzip -q a.zip -d z; same "unzip reads a zip" z
tar -xf a.tar -C t; same "tar reads a tar" t
head -c 40000000 fat.img > /dev/null; "$R" a -tVHD d.vhd fat.img > /dev/null
if [ "$(uname)" = Darwin ]; then
    mkdir s; tar -xf a.7z -C s; same "macOS reads a 7z" s
    hdiutil attach -quiet -readonly -nobrowse -mountpoint "$T/m" a.iso; same "macOS mounts an iso" m; hdiutil detach -quiet m
    "$R" a fat.dmg fat.img > /dev/null; hdiutil verify -quiet fat.dmg; check "macOS verifies a dmg" $?
    hdiutil attach -quiet -readonly -nobrowse -mountpoint "$T/m" fat.dmg; same "macOS mounts a dmg" m; hdiutil detach -quiet m
else
    sudo mount -o ro,loop a.iso m; same "Linux mounts an iso" m; sudo umount m
    sudo mount -o ro,loop,utf8 fat.img m; same "Linux mounts a FAT image" m; sudo umount m
    (cd in && "$R" a -tSquashFS ../s.sqfs .) > /dev/null; sudo mount -o ro,loop s.sqfs m; same "Linux mounts a SquashFS" m; sudo umount m
fi
exit $bad
