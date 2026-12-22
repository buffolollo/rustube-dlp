#!/usr/bin/env bash
# Build rustube-dlp for Linux x86_64: both the CLI binary and the JNI shared library.
#
# Usage:
#   ./scripts/build-linux.sh
# Outputs:
#   dist/librustube_dlp.so
#   dist/rustube-dlp-linux-x64
set -euo pipefail
cd "$(dirname "$0")/.."

cargo build --release "$@"

mkdir -p dist
SO="dist/librustube_dlp.so"
BIN="dist/rustube-dlp-linux-x64"
cp "target/release/librustube_dlp.so" "$SO"
cp "target/release/rustube-dlp" "$BIN"

echo "Built: $SO"
file "$SO" || true
ls -lh "$SO"
echo "JNI exports:"
nm -D --defined-only "$SO" | grep -E "JNI_OnLoad|Java_com_rustubedlp_RustubeDlp_" || {
    echo "error: missing expected JNI exports in $SO" >&2
    exit 1
}

echo "Built: $BIN"
file "$BIN" || true
ls -lh "$BIN"
