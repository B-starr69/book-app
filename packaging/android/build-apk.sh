#!/usr/bin/env bash
# Builds an Android APK of Novel Reader: crate book-android, run by
# NativeActivity (packaging/android/java). Needs the Android SDK (platform 35, build-tools 35), NDK 27+,
# libclang (for bindgen), a JDK 11+ (javac, keytool) and the Rust targets
# (`rustup target add aarch64-linux-android x86_64-linux-android`).
#
#   ANDROID_HOME=~/Android/Sdk ANDROID_NDK_HOME=~/Android/Sdk/ndk/27.2.12479018 \
#       packaging/android/build-apk.sh [extra cargo args, e.g. --locked]
#
# Output: target/android/NovelReader.apk, signed with a debug key
# (~/.android/debug.keystore, created if missing). Install: adb install -r <apk>
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
: "${ANDROID_HOME:?set ANDROID_HOME to the Android SDK}"
: "${ANDROID_NDK_HOME:?set ANDROID_NDK_HOME to the NDK}"
api=${ANDROID_PLATFORM:-35}
min_api=26
build_tools=${ANDROID_BUILD_TOOLS:-$(ls "$ANDROID_HOME/build-tools" | sort -V | tail -1)}
bt="$ANDROID_HOME/build-tools/$build_tools"
android_jar="$ANDROID_HOME/platforms/android-$api/android.jar"
toolchain="$ANDROID_NDK_HOME/toolchains/llvm/prebuilt/linux-x86_64"
[ -d "$toolchain" ] || toolchain="$ANDROID_NDK_HOME/toolchains/llvm/prebuilt/darwin-x86_64"

# Android ABIs to build: arm64-v8a (phones) by default; add x86_64 for the
# emulator and Chromebooks, e.g. ANDROID_ABIS="arm64-v8a x86_64".
abis=${ANDROID_ABIS:-arm64-v8a}

out="$root/target/android"
stage="$out/stage"
rm -rf "$stage" && mkdir -p "$stage/res/mipmap-xxxhdpi"
cd "$root"

for abi in $abis; do
    case $abi in
        arm64-v8a) triple=aarch64-linux-android ;;
        x86_64) triple=x86_64-linux-android ;;
        *) echo "unsupported ABI: $abi" >&2; exit 1 ;;
    esac
    var=$(echo "$triple" | tr '[:lower:]-' '[:upper:]_')
    clang="$toolchain/bin/${triple}${min_api}-clang"

    # The NDK's clang links, and builds the C parts (SQLite, QuickJS, ring, oboe).
    export "CARGO_TARGET_${var}_LINKER=$clang"
    export "CC_${triple//-/_}=$clang"
    export "CXX_${triple//-/_}=${clang}++"
    export "AR_${triple//-/_}=$toolchain/bin/llvm-ar"
    # rquickjs generates its bindings with bindgen (libclang) against the NDK's
    # headers. NDK 30+ rejects a target without an API level, which bindgen passes.
    export "BINDGEN_EXTRA_CLANG_ARGS_${triple//-/_}=--sysroot=$toolchain/sysroot --target=${triple}${min_api}"
    # 16 KB pages: required for new apps on Android 15+ devices.
    export "CARGO_TARGET_${var}_RUSTFLAGS=-C link-arg=-Wl,-z,max-page-size=16384"

    # llama.cpp builds with CMake through the NDK's toolchain file.
    export ANDROID_NDK="$ANDROID_NDK_HOME" ANDROID_API_LEVEL="$min_api"

    cargo build --release --target "$triple" -p book-android "$@"

    lib="$stage/lib/$abi"
    mkdir -p "$lib"
    cp "target/$triple/release/libbook_android.so" "$lib/"
    "$toolchain/bin/llvm-strip" --strip-debug "$lib/libbook_android.so"

    # Ship the shared libraries it loads, and theirs: sherpa-onnx and onnxruntime,
    # which the build copies beside it, and the NDK's C++ runtime (llama.cpp).
    queue=(libbook_android.so)
    while [ ${#queue[@]} -gt 0 ]; do
        current=${queue[0]}
        queue=("${queue[@]:1}")
        needed=$("$toolchain/bin/llvm-readelf" -d "$lib/$current" | sed -n 's/.*NEEDED.*\[\(.*\)\]/\1/p')
        for dep in $needed; do
            [ -f "$lib/$dep" ] && continue
            if [ -f "target/$triple/release/$dep" ]; then
                cp "target/$triple/release/$dep" "$lib/"
            elif [ -f "$toolchain/sysroot/usr/lib/$triple/$dep" ]; then
                cp "$toolchain/sysroot/usr/lib/$triple/$dep" "$lib/"
            elif [ -f "$toolchain/sysroot/usr/lib/$triple/$min_api/$dep" ]; then
                continue # provided by Android (libc, liblog, libandroid...)
            else
                echo "error: $current needs $dep, which is neither built nor part of Android" >&2
                exit 1
            fi
            queue+=("$dep")
        done
    done
    ls -la "$lib"

    # What Android's loader will check: every symbol these libraries import is
    # defined by one of them or by Android itself (at the minimum API level).
    # A miss means the app dies at launch ("cannot locate symbol ...").
    nm="$toolchain/bin/llvm-nm"
    system="$toolchain/sysroot/usr/lib/$triple/$min_api"
    { "$nm" -D --defined-only --format=just-symbols "$lib"/*.so "$system"/*.so 2>/dev/null || true; } \
        | sed 's/@.*//' | LC_ALL=C sort -u > "$stage/defined-$abi.txt"
    "$nm" -D --undefined-only "$lib"/*.so | awk '$1 == "U" { print $2 }' | sed 's/@.*//' \
        | LC_ALL=C sort -u | LC_ALL=C comm -23 - "$stage/defined-$abi.txt" > "$stage/missing-$abi.txt"
    if [ -s "$stage/missing-$abi.txt" ]; then
        echo "error: $abi libraries need symbols nothing provides:" >&2
        head -20 "$stage/missing-$abi.txt" >&2
        exit 1
    fi
done

cp "$root/book-iced/assets/icon.png" "$stage/res/mipmap-xxxhdpi/ic_launcher.png"
"$bt/aapt2" compile --dir "$stage/res" -o "$stage/res.zip"
"$bt/aapt2" link -o "$stage/unsigned.apk" -I "$android_jar" \
    --manifest "$here/AndroidManifest.xml" "$stage/res.zip" \
    --min-sdk-version "$min_api" --target-sdk-version "$api" \
    --version-code "${VERSION_CODE:-1}" --version-name "${VERSION_NAME:-0.1.0}"
# MainActivity: NativeActivity plus the document picker (Java 11 → DEX).
mkdir -p "$stage/classes"
javac --release 11 -nowarn -classpath "$android_jar" -d "$stage/classes" \
    "$here"/java/io/github/bookapp/novelreader/*.java
"$bt/d8" --release --min-api "$min_api" --lib "$android_jar" --output "$stage" \
    $(find "$stage/classes" -name '*.class')
(cd "$stage" && zip -qr unsigned.apk lib classes.dex)
"$bt/zipalign" -f -P 16 4 "$stage/unsigned.apk" "$stage/aligned.apk"

keystore=${ANDROID_KEYSTORE:-$HOME/.android/debug.keystore}
if [ ! -f "$keystore" ]; then
    mkdir -p "$(dirname "$keystore")"
    keytool -genkeypair -keystore "$keystore" -storepass android -keypass android \
        -alias androiddebugkey -keyalg RSA -keysize 2048 -validity 10000 \
        -dname "CN=Android Debug,O=Android,C=US" >/dev/null
fi
"$bt/apksigner" sign --ks "$keystore" --ks-pass pass:android --key-pass pass:android \
    --out "$out/NovelReader.apk" "$stage/aligned.apk"
echo "Built $out/NovelReader.apk"
