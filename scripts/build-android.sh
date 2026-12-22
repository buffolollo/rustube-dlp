#!/usr/bin/env bash
# Cross-compile rustube-dlp for Android (API 21+, 16 KB page-size aligned).
# Builds both the JNI shared library (dist/android/<ABI>/librustube_dlp.so)
# and, for arm64-v8a, the standalone CLI binary (dist/rustube-dlp-android-arm64).
#
# Prerequisites (one-time):
#   rustup target add aarch64-linux-android x86_64-linux-android
#   Android NDK — either:
#     * project-local: .tools/android-ndk-r27c (see README), or
#     * env ANDROID_NDK_HOME / ANDROID_HOME/ndk/<version> pointing at an NDK.
#
# Usage:
#   ./scripts/build-android.sh                # arm64-v8a (default)
#   ABI=x86_64 ./scripts/build-android.sh     # x86_64 emulator/device
#   ALL_ABIS=1 ./scripts/build-android.sh     # both arm64-v8a and x86_64
#   API_LEVEL=24 ./scripts/build-android.sh
set -euo pipefail
cd "$(dirname "$0")/.."

API_LEVEL="${API_LEVEL:-21}"
ALL_ABIS="${ALL_ABIS:-0}"
ABI="${ABI:-arm64-v8a}"

# --- locate NDK -----------------------------------------------------------
NDK=""
for cand in \
    "${ANDROID_NDK_HOME:-}" \
    "$HOME/Android/Sdk/ndk/"* \
    "/opt/android-sdk/ndk/"* \
    ".tools/android-ndk-r27c" \
    ".tools/android-ndk-r27" \
    ".tools/android-ndk"; do
    if [ -n "$cand" ] && [ -x "$cand/toolchains/llvm/prebuilt/linux-x86_64/bin/aarch64-linux-android${API_LEVEL}-clang" ]; then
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

NDK="$(cd "$NDK" && pwd)"
BIN="$NDK/toolchains/llvm/prebuilt/linux-x86_64/bin"
export PATH="$BIN:$PATH"

build_abi() {
    local abi="$1"
    local target=""
    local triple_prefix=""
    local env_prefix=""
    local linker_env=""

    case "$abi" in
        arm64-v8a)
            target="aarch64-linux-android"
            triple_prefix="aarch64-linux-android"
            env_prefix="aarch64_linux_android"
            linker_env="CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER"
            ;;
        x86_64)
            target="x86_64-linux-android"
            triple_prefix="x86_64-linux-android"
            env_prefix="x86_64_linux_android"
            linker_env="CARGO_TARGET_X86_64_LINUX_ANDROID_LINKER"
            ;;
        *)
            echo "error: unsupported ABI '$abi' (expected arm64-v8a or x86_64)" >&2
            exit 1
            ;;
    esac

    local triple="${triple_prefix}${API_LEVEL}"
    if [ ! -x "$BIN/${triple}-clang" ]; then
        triple="$(basename "$BIN"/${triple_prefix}*-clang | sed 's/-clang$//' | sort -V | head -1)"
        echo "Requested API level not available for $abi; using $triple"
    fi

    export "CC_${env_prefix}=$BIN/${triple}-clang"
    export "CXX_${env_prefix}=$BIN/${triple}-clang++"
    export "AR_${env_prefix}=$BIN/llvm-ar"
    export "RANLIB_${env_prefix}=$BIN/llvm-ranlib"
    export "${linker_env}=$BIN/${triple}-clang"
    # Android 15+ requires 16 KB ELF LOAD segment alignment.
    export RUSTFLAGS="-C link-arg=-Wl,-z,max-page-size=16384"

    echo "NDK:      $NDK"
    echo "ABI:      $abi ($target, API ${triple#${triple_prefix}})"
    echo "Linker:   $BIN/${triple}-clang"

    cargo build --target "$target" --release

    mkdir -p "dist/android/${abi}"
    local so_out="dist/android/${abi}/librustube_dlp.so"
    cp "target/${target}/release/librustube_dlp.so" "$so_out"
    "$BIN/llvm-strip" --strip-unneeded "$so_out"

    echo "Built: $so_out"
    file "$so_out" || true
    ls -lh "$so_out"
    echo "JNI exports ($abi):"
    "$BIN/llvm-readelf" --dyn-syms "$so_out" | grep -E "JNI_OnLoad|Java_com_rustubedlp_RustubeDlp_" || {
        echo "error: missing expected JNI exports in $so_out" >&2
        exit 1
    }
    echo "NEEDED libraries ($abi):"
    "$BIN/llvm-readelf" -d "$so_out" | grep "NEEDED" || true
    echo "LOAD segment alignment ($abi):"
    "$BIN/llvm-readelf" -l "$so_out" | grep -A1 "LOAD" | head -n 8 || true

    if [ "$abi" = "arm64-v8a" ]; then
        local cli_out="dist/rustube-dlp-android-arm64"
        cp "target/${target}/release/rustube-dlp" "$cli_out"
        "$BIN/llvm-strip" "$cli_out"
        echo "Built: $cli_out"
        ls -lh "$cli_out"
    fi
}

if [ "$ALL_ABIS" = "1" ]; then
    build_abi "arm64-v8a"
    build_abi "x86_64"
else
    build_abi "$ABI"
fi
