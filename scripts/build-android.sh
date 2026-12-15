#!/usr/bin/env bash
# Cross-compile rustube-dlp for Android (aarch64-linux-android, API 21+).
#
# Prerequisites (one-time):
#   rustup target add aarch64-linux-android
#   Android NDK — either:
#     * project-local: .tools/android-ndk-r27c (see README), or
#     * env ANDROID_NDK_HOME / ANDROID_HOME/ndk/<version> pointing at an NDK.
#
# Usage:
#   ./scripts/build-android.sh            # release build -> dist/rustube-dlp-android-arm64
#   API_LEVEL=24 ./scripts/build-android.sh
set -euo pipefail
cd "$(dirname "$0")/.."

API_LEVEL="${API_LEVEL:-21}"
TARGET="aarch64-linux-android"
TRIPLE="${TRIPLE:-aarch64-linux-android${API_LEVEL}}"

# --- locate NDK -----------------------------------------------------------
NDK=""
for cand in \
    "${ANDROID_NDK_HOME:-}" \
    "$HOME/Android/Sdk/ndk/"* \
    "/opt/android-sdk/ndk/"* \
    ".tools/android-ndk-r27c" \
    ".tools/android-ndk-r27" \
    ".tools/android-ndk"; do
    # glob may be unexpanded if no match; test for the clang binary directly
    if [ -n "$cand" ] && [ -x "$cand/toolchains/llvm/prebuilt/linux-x86_64/bin/${TRIPLE}-clang" ]; then
        NDK="$cand"
        break
    fi
    if [ -n "$cand" ] && [ -x "$cand/toolchains/llvm/prebuilt/linux-x86_64/bin/aarch64-linux-android21-clang" ]; then
        NDK="$cand"
        break
    fi
done

if [ -z "$NDK" ]; then
    echo "error: Android NDK not found." >&2
    echo "Download android-ndk-r27c-linux.zip from dl.google.com into .tools/," >&2
    echo "or set ANDROID_NDK_HOME to an installed NDK. See README." >&2
    exit 1
fi

# Pick the highest available API-level clang wrapper <= requested if needed.
BIN="$NDK/toolchains/llvm/prebuilt/linux-x86_64/bin"
if [ ! -x "$BIN/${TRIPLE}-clang" ]; then
    # fall back to any aarch64-linux-androidXX-clang present (lowest >= 21)
    TRIPLE="$(basename "$BIN"/aarch64-linux-android*-clang | sed 's/-clang$//' | sort -V | head -1)"
    echo "Requested API level not available; using $TRIPLE"
fi

NDK="$(cd "$NDK" && pwd)"
BIN="$NDK/toolchains/llvm/prebuilt/linux-x86_64/bin"
export PATH="$BIN:$PATH"
export CC_aarch64_linux_android="$BIN/${TRIPLE}-clang"
export CXX_aarch64_linux_android="$BIN/${TRIPLE}-clang++"
export AR_aarch64_linux_android="$BIN/llvm-ar"
export RANLIB_aarch64_linux_android="$BIN/llvm-ranlib"
export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="$BIN/${TRIPLE}-clang"

echo "NDK:      $NDK"
echo "Target:   $TARGET (API ${TRIPLE#aarch64-linux-android})"
echo "Linker:   $BIN/${TRIPLE}-clang"

cargo build --target "$TARGET" --release "$@"

mkdir -p dist
OUT="dist/rustube-dlp-android-arm64"
cp "target/${TARGET}/release/rustube-dlp" "$OUT"
if command -v llvm-strip >/dev/null 2>&1; then llvm-strip "$OUT"; elif [ -x "$BIN/llvm-strip" ]; then "$BIN/llvm-strip" "$OUT"; fi

echo "Built: $OUT"
file "$OUT" || true
ls -lh "$OUT"
