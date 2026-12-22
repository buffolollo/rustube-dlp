#!/usr/bin/env bash
# Cross-compile rustube-dlp for Windows x86_64 (windows-gnu target, static CRT).
# Builds both the CLI executable and the JNI shared library (.dll).
#
# Prerequisites (one-time):
#   rustup target add x86_64-pc-windows-gnu
#   llvm-mingw — either:
#     * project-local: .tools/llvm-mingw-*-ucrt-ubuntu-*-x86_64 (see README), or
#     * env LLVM_MINGW_HOME pointing at an llvm-mingw install, or
#     * x86_64-w64-mingw32-clang already on PATH.
#
# Usage:
#   ./scripts/build-windows.sh
# Outputs:
#   dist/rustube_dlp.dll
#   dist/rustube-dlp-windows-x64.exe
set -euo pipefail
cd "$(dirname "$0")/.."

TARGET="x86_64-pc-windows-gnu"
HOST_TRIPLE="x86_64-w64-mingw32"

# --- locate llvm-mingw ----------------------------------------------------
LLVM_MINGW=""
for cand in \
    "${LLVM_MINGW_HOME:-}" \
    .tools/llvm-mingw-*-ucrt-ubuntu-*-x86_64 \
    .tools/llvm-mingw; do
    # glob may be unexpanded if no match; test for the clang driver directly
    if [ -n "$cand" ] && [ -x "$cand/bin/${HOST_TRIPLE}-clang" ]; then
        LLVM_MINGW="$cand"
        break
    fi
done

if [ -z "$LLVM_MINGW" ]; then
    if command -v "${HOST_TRIPLE}-clang" >/dev/null 2>&1; then
        LLVM_MINGW="$(dirname "$(command -v "${HOST_TRIPLE}-clang")")/.."
    else
        echo "error: llvm-mingw not found." >&2
        echo "Download llvm-mingw-*-ucrt-ubuntu-*-x86_64.tar.xz from" >&2
        echo "github.com/mstorsjo/llvm-mingw releases into .tools/, or set LLVM_MINGW_HOME." >&2
        exit 1
    fi
fi

LLVM_MINGW="$(cd "$LLVM_MINGW" && pwd)"
BIN="$LLVM_MINGW/bin"
# Rust's windows-gnu target links -lgcc_eh/-lgcc (GCC runtime), but llvm-mingw
# ships compiler-rt/libunwind instead. Provide stub archives (idempotent).
LIBDIR="$LLVM_MINGW/x86_64-w64-mingw32/lib"
BUILTINS="$(find "$LLVM_MINGW/lib/clang" -name 'libclang_rt.builtins-x86_64.a' 2>/dev/null | head -1)"
if [ -n "$BUILTINS" ]; then
    [ -e "$LIBDIR/libgcc.a" ] || ln -s "$BUILTINS" "$LIBDIR/libgcc.a"
    [ -e "$LIBDIR/libgcc_eh.a" ] || ln -s "$LIBDIR/libunwind.a" "$LIBDIR/libgcc_eh.a"
fi
export PATH="$BIN:$PATH"
export CC_x86_64_pc_windows_gnu="$BIN/${HOST_TRIPLE}-clang"
export CXX_x86_64_pc_windows_gnu="$BIN/${HOST_TRIPLE}-clang++"
export AR_x86_64_pc_windows_gnu="$BIN/llvm-ar"
export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER="$BIN/${HOST_TRIPLE}-clang"
# Static CRT/libgcc: only Windows system DLLs remain as dependencies.
export RUSTFLAGS="${RUSTFLAGS:-} -C target-feature=+crt-static"

echo "llvm-mingw: $LLVM_MINGW"
echo "Target:     $TARGET (crt-static)"
echo "Linker:     $BIN/${HOST_TRIPLE}-clang"

cargo build --target "$TARGET" --release "$@"

mkdir -p dist
EXE="dist/rustube-dlp-windows-x64.exe"
DLL="dist/rustube_dlp.dll"
cp "target/${TARGET}/release/rustube-dlp.exe" "$EXE"
cp "target/${TARGET}/release/rustube_dlp.dll" "$DLL"
STRIP="$BIN/${HOST_TRIPLE}-strip"
[ -x "$STRIP" ] || STRIP="$BIN/llvm-strip"
if [ -x "$STRIP" ]; then
    "$STRIP" "$EXE" || true
    "$STRIP" --strip-unneeded "$DLL" || true
fi

echo "Built: $DLL"
file "$DLL" || true
ls -lh "$DLL"
echo "JNI exports:"
"$BIN/llvm-objdump" -p "$DLL" | grep -E "JNI_OnLoad|Java_com_rustubedlp_RustubeDlp_" || {
    echo "error: missing expected JNI exports in $DLL" >&2
    exit 1
}
echo "DLL imports:"
"$BIN/llvm-objdump" -p "$DLL" | grep "DLL Name:" || true

echo "Built: $EXE"
file "$EXE" || true
ls -lh "$EXE"
