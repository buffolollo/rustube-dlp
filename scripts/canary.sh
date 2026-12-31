#!/usr/bin/env bash
# Canary breakage detection for rustube-dlp.
#
# Runs a small set of checks covering every extraction path (VisionOS,
# ios_producer fallback, HLS fallback, Music host, shorts/youtu.be forms,
# premium canonical redirect). Each check: -g stream URL must be a direct
# googlevideo URL answering HTTP 206 (or an HLS playlist URL where that's
# the expected class). One check also downloads a small file end-to-end.
#
# Output: human log on stdout + JSON report at ${CANARY_REPORT:-.tmp/canary-report.json}
# Exit:   0 = all required checks pass, 1 = at least one failure
# Known-broken checks are WARN-only and never fail the suite.
#
# Binary resolution: $YTDLP_BIN, else ./target/release/rustube-dlp (built if missing).
set -u
cd "$(dirname "$0")/.."

BIN="${YTDLP_BIN:-./target/release/rustube-dlp}"
if [ ! -x "$BIN" ]; then
    echo "[canary] building release binary..."
    cargo build --release || exit 2
fi
REPORT="${CANARY_REPORT:-.tmp/canary-report.json}"
mkdir -p "$(dirname "$REPORT")" .tmp/canary-tmp
TMPD="$(mktemp -d .tmp/canary-tmp/run.XXXXXX)"
trap 'rm -rf "$TMPD"' EXIT

FAILURES=0
declare -a RESULTS

# check <class> <name> <url> <format-args...> ; env: EXPECT=hls|direct, KNOWN=1 for warn-only
check() {
    local class="$1" name="$2" url="$3"; shift 3
    local out rc first status
    out="$("$BIN" -g "$@" "$url" 2>"$TMPD/err.txt")"; rc=$?
    first="$(printf '%s' "$out" | head -n1)"
    status="FAIL"
    local detail="rc=$rc"
    if [ $rc -eq 0 ] && [ -n "$first" ]; then
        case "$first" in
            *manifest.googlevideo.com*|*index.m3u8|*playlist.m3u8*)
                if [ "${EXPECT:-direct}" = "hls" ] || [ "${EXPECT:-direct}" = "any" ]; then status="OK"; detail="HLS playlist URL"; fi
                ;;
            *sabr=1*)
                status="FAIL"; detail="printed SABR endpoint (legacy capped/absent)"
                ;;
            http*)
                local code
                # -L: googlevideo occasionally 302-redirects between rr hosts;
                # the product downloader follows redirects too, so verify the final status.
                code="$(curl -sL -o /dev/null -w '%{http_code}' -H 'Range: bytes=0-1023' --max-time 25 "$first")"
                if [ "$code" = "206" ]; then status="OK"; detail="direct URL 206"; else detail="direct URL HTTP $code"; fi
                ;;
            *)
                detail="unexpected -g output: ${first:0:80}"
                ;;
        esac
    fi
    if [ "$status" != "OK" ] && [ "${KNOWN:-0}" = "1" ]; then
        status="WARN-KNOWN"
        detail="known-broken: $detail"
    fi
    if [ "$status" = "FAIL" ]; then FAILURES=$((FAILURES+1)); fi
    printf '[canary] %-18s %-28s %s (%s)\n' "$class" "$name" "$status" "$detail"
    RESULTS+=("$(printf '{"class":"%s","name":"%s","url":"%s","status":"%s","detail":"%s"}' "$class" "$name" "$url" "$status" "$(printf '%s' "$detail" | sed 's/"/\\"/g')")")
    unset EXPECT KNOWN
}

echo "[canary] binary: $BIN"
EXPECT=direct check visionos-uncapped "Hot N Cold audio"  "https://www.youtube.com/watch?v=ycQgsMqnmhs" -f 140
EXPECT=direct check iosproducer-fallback "Kira e Ray audio" "https://www.youtube.com/watch?v=8K8F7f3Nm6w" -f 140
EXPECT=any    check hls-fallback "Popoff (HLS/SABR class)" "https://www.youtube.com/watch?v=aOtqox2uB3Y" -f 140
EXPECT=any    check canonical-redirect "Premium afterparty" "https://www.youtube.com/watch?v=JHgqjtKw_J8" -f 140
EXPECT=direct check music-host "R U Mine? (Music)" "https://music.youtube.com/watch?v=giLpYG11qxQ" -f 251
EXPECT=direct check youtu-be-form "Flipper One (youtu.be)" "https://youtu.be/A51Dd0Crfzs?is=0FoLR46TqxHelaaa" -f 251
EXPECT=direct check shorts-form "Hot N Cold (shorts form)" "https://www.youtube.com/shorts/ycQgsMqnmhs" -f 140
EXPECT=any    check search-youtube "ytsearch Hot N Cold" "ytsearch:Hot N Cold Katy Perry" -f 140
EXPECT=any    check search-music "ytmsearch Shape of You" "ytmsearch:Shape of You Ed Sheeran" -f 140
EXPECT=hls    check soundcloud "SoundCloud HLS track" "https://soundcloud.com/explorersoftheinternet/christmas2021" -f hls_aac_160k
EXPECT=any    check search-soundcloud "scsearch Christmas Tune" "scsearch:christmas explorers of the internet" -f hls_aac_160k
EXPECT=direct check facebook "Facebook watch video" "https://www.facebook.com/watch/?v=10153231379946729" -f hd
EXPECT=direct check facebook-reel "Facebook reel HD" "https://www.facebook.com/reel/1535656380759655" -f hd

# End-to-end download check (primary path): 140 audio must download playable.
DL_NAME="download-e2e"; DL_CLASS="download"
DL_OUT="$TMPD/out.m4a"
if timeout 120 "$BIN" -x --audio-format best -f 140 -o "$DL_OUT" "https://www.youtube.com/watch?v=ycQgsMqnmhs" >/dev/null 2>"$TMPD/dlerr.txt" \
   && [ -s "$DL_OUT" ]; then
    DL_STATUS="OK"; DL_DETAIL="downloaded $(stat -c%s "$DL_OUT" 2>/dev/null || stat -f%z "$DL_OUT") bytes"
    if command -v ffprobe >/dev/null 2>&1; then
        if ffprobe -v error -show_entries format=duration "$DL_OUT" >/dev/null 2>&1; then
            DL_DETAIL="$DL_DETAIL, ffprobe OK"
        else
            DL_STATUS="FAIL"; DL_DETAIL="downloaded file not probeable"
        fi
    fi
else
    DL_STATUS="FAIL"; DL_DETAIL="download failed: $(tail -c 200 "$TMPD/dlerr.txt" | tr '\n' ' ')"
fi
if [ "$DL_STATUS" = "FAIL" ]; then FAILURES=$((FAILURES+1)); fi
printf '[canary] %-18s %-28s %s (%s)\n' "$DL_CLASS" "$DL_NAME" "$DL_STATUS" "$DL_DETAIL"
RESULTS+=("$(printf '{"class":"%s","name":"%s","status":"%s","detail":"%s"}' "$DL_CLASS" "$DL_NAME" "$DL_STATUS" "$(printf '%s' "$DL_DETAIL" | sed 's/"/\\"/g')")")

# Known-broken class (informational; does not fail the suite):
# TLS-fingerprint bot detection (LOGIN_REQUIRED for non-impersonated stacks).
KNOWN=1 EXPECT=any check tls-impersonation "Kiq9 drum cover (known)" "https://www.youtube.com/watch?v=Kiq9HDUkNxg" -f 140

{
    printf '{"generated":"%s","failures":%d,"checks":[\n' "$(date -u +%Y-%m-%dT%H:%M:%SZ)" "$FAILURES"
    ( IFS=','; echo "${RESULTS[*]}" )
    printf ']}\n'
} > "$REPORT"

echo "[canary] report: $REPORT (failures=$FAILURES)"
# Machine-readable failure classes for CI issue creation (one per line).
for r in "${RESULTS[@]}"; do
    case "$r" in *'"status":"FAIL"'*) printf 'FAILCLASS %s\n' "$(printf '%s' "$r" | sed -n 's/.*"class":"\([^"]*\)".*/\1/p')";; esac
done

exit $([ "$FAILURES" -gt 0 ] && echo 1 || echo 0)
