#!/usr/bin/env bash
# Installs the APK on a running emulator or device, starts it and checks it is
# still running after a while. Leaves a screenshot and the log in
# target/android/smoke/. Used by CI; works locally with `adb` and one device.
set -uo pipefail

pkg=io.github.bookapp.novelreader
out=target/android/smoke
mkdir -p "$out"

adb install -r target/android/NovelReader.apk
adb logcat -c
adb shell am start -W -n "$pkg/android.app.NativeActivity"
# First start: creates the database, loads fonts and draws the library.
sleep 30

adb exec-out screencap -p > "$out/screen.png"
adb logcat -d > "$out/logcat.txt"
pid=$(adb shell pidof "$pkg" | tr -d '\r')

echo "--- app log ---"
grep -E "NovelReader|AndroidRuntime|DEBUG|libc|wgpu" "$out/logcat.txt" | tail -80

if [ -z "$pid" ]; then
    echo "::error::Novel Reader is not running 30 s after starting (crashed?); see the log above"
    exit 1
fi
echo "Novel Reader is running (pid $pid)"
