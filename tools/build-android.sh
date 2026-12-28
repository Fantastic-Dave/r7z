#!/bin/bash
# Compiles the app's library. usage: tools/build-android.sh <results> <arm64-v8a|armeabi-v7a|x86_64> ...
# Needs ANDROID_NDK_HOME. BUILD_STD=1 builds Rust's own library too, for a
# toolchain without the Android targets.
set -e
mkdir -p "$1"; O=$(realpath "$1"); shift; cd "$(dirname "$0")/.."
T=$(ls -d "$ANDROID_NDK_HOME"/toolchains/llvm/prebuilt/*/bin | head -1)
for a in "$@"; do
    case $a in
        arm64-v8a) t=aarch64-linux-android; c=aarch64-linux-android ;;
        armeabi-v7a) t=armv7-linux-androideabi; c=armv7a-linux-androideabi ;;
        x86_64) t=x86_64-linux-android; c=x86_64-linux-android ;;
        *) echo "unknown: $a"; exit 2 ;;
    esac
    u=${t//-/_}
    # Memory pages are 16 KB on newer phones.
    env "CC_$u=$T/${c}26-clang" "CXX_$u=$T/${c}26-clang++" "AR_$u=$T/llvm-ar" "CARGO_TARGET_${u^^}_LINKER=$T/${c}26-clang" \
        "CARGO_TARGET_${u^^}_RUSTFLAGS=-C link-arg=-Wl,-z,max-page-size=16384" \
        cargo build --release --locked ${BUILD_STD:+-Zbuild-std=std,panic_unwind} --target "$t" -p r7z-android
    mkdir -p "$O/$a"; cp "target/$t/release/libr7z_android.so" "$O/$a/"
done
