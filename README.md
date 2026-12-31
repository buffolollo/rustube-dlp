# rustube-dlp

A native **yt-dlp in pure Rust** — YouTube / YouTube Music / SoundCloud / Facebook.
**No Python. No JavaScript runtime. No JS engine. No external interpreter processes.**

The only external binary ever invoked is `ffmpeg`, and only for what yt-dlp
also uses it for: muxing separate video+audio streams (stream copy) and
audio extraction/transcoding.

## Status: v1 working (verified live 2026-12-15)

| Capability | Status |
|---|---|
| Extract metadata + all formats (`-F`, `-j`) | ✅ live-verified |
| Download combined format (e.g. `-f 18`) | ✅ ~40 MiB/s, parallel ranges |
| Download + merge `bestvideo+bestaudio` via ffmpeg | ✅ live-verified |
| Audio extraction `-x` (mp3/m4a/opus/flac/wav/best) | ✅ live-verified (Music URL) |
| YouTube Music URLs | ✅ same extractor |
| SoundCloud track URLs + search (`scsearch:`) | ✅ live-verified; hydration/API extraction, HLS AAC (96k/160k) download, paginated search, `-F`/`-j`/`-J`/`-g`/`-x` |
| Facebook public videos/reels/watch/posts (no search) | ✅ live-verified; crawler-UA embedded JSON, SD/HD progressive + DASH video/audio merge, `--cookies` for gated posts |
| Search (`ytsearch:` / `ytmsearch:` + results/search URLs) | ✅ InnerTube search, paginated; `-j`/`-J`/`--flat-playlist`/list modes from flat entries |
| Parallel ranged downloader (`-N`, default 8) | ✅ with per-chunk retry/resume |
| Format selector (`/`, `+`, `[height<=720]` …) | ✅ subset, unit-tested |
| Output templates (`%(title)s [%(id)s].%(ext)s`) | ✅ subset |
| `--write-info-json`, `--get-title/id/duration`, `-a` batch file | ✅ |
| Pure-Rust JS→native transpiler for player sig decipher | ⚠️ classic pattern done; current obfuscated player = Phase 2 (below) |
| WEB `n`-parameter transform + PO Token | 🚧 Phase 2/3 — JS-less clients don't need them today |
| SABR streaming (`src/sabr/`, pure-Rust protobuf+UMP) | ⚠️ fallback implemented; attestation checkpoint remains on gated streams (below) |
| `-g` stream URL | ✅ direct googlevideo URL (VisionOS, uncapped); SABR URL only if legacy is capped |
| HLS fallback (`m3u8_native` synthesis + segment download) | ✅ for SABR-only/capped videos |
| Premium-afterparty canonical redirects | ✅ followed generically |
| Android build (`aarch64-linux-android`, `x86_64-linux-android`) | ✅ `scripts/build-android.sh` → `dist/android/<ABI>/librustube_dlp.so` + `dist/rustube-dlp-android-arm64` |
| Windows build (`x86_64-pc-windows-gnu`) | ✅ `scripts/build-windows.sh` → `dist/rustube_dlp.dll` + `dist/rustube-dlp-windows-x64.exe` |
| Linux JNI shared library (`x86_64-unknown-linux-gnu`) | ✅ `scripts/build-linux.sh` → `dist/librustube_dlp.so` + `dist/rustube-dlp-linux-x64` |
| Playlists, subtitles, thumbnails, cookies | 🚧 roadmap (flags accepted where harmless) |

### Why it works today without running any JS

YouTube's InnerTube API serves several clients. **VisionOS is primary**
(like yt-dlp's default): with the tv-config `visitorData` plus the
`signatureTimestamp` literal scraped from player JS (no JS executed —
`sts` is just a number in `base.js`), it returns plain `url` fields
whose googlevideo tokens are **not server-capped** — full downloads at
parallel-range speed (verified 20–40 MiB/s on Hot N Cold, Shape of
You, Hello, Gangnam Style, Big Buck Bunny, `giLpYG11qxQ`, …).
Fallback order: `visionos → tv_samsung → ios_producer → web_embedded →
android → android_vr → ios → web`, with extraction retries and fresh
tv-session invalidation on transient failures. Android-family tokens were
observed capped at 256 KiB–1 MiB per token on SABR-migrated videos,
hence VisionOS first; capped legacy failures fall back to HLS
renditions, then to the pure-Rust SABR fetcher (`src/sabr/`).

`-g` prints the direct googlevideo stream URL for the selected
format (one per line for merged video+audio). If a legacy URL is
server-capped (final-range probe → non-206, after retries) it prints
an HLS rendition playlist URL when available, else the SABR streaming
URL, with a warning on stderr.

The WEB client is different: it returns `signatureCipher` + `n`, and since
2025 usually also demands a **PO Token** (it answered
`UNPLAYABLE / "The page needs to be reloaded"` in our live probe with no
token). WEB is therefore last-resort, behind the transpiler (below).

## Build & use

```sh
./scripts/build-linux.sh          # -> dist/librustube_dlp.so + dist/rustube-dlp-linux-x64
./target/release/rustube-dlp --help
```

### Shared library (JNI) — Java / Android

`rustube-dlp` also compiles as a **thread-safe shared library** (`cdylib`) that
stays resident in RAM (shared Tokio runtime, pooled HTTP/TLS connections, and
in-memory TV/player caches) so Java and Android apps do not have to spawn a new
process per invocation. You pass the exact same CLI arguments as `rustube-dlp`.

| Platform | Artifact |
|---|---|
| Linux x86_64 | `dist/librustube_dlp.so` |
| Windows x86_64 | `dist/rustube_dlp.dll` |
| Android `arm64-v8a` | `dist/android/arm64-v8a/librustube_dlp.so` |
| Android `x86_64` | `dist/android/x86_64/librustube_dlp.so` |

Java wrapper classes live under `java/com/rustubedlp/` (Java 8+ / Android API 21+ compatible):

```java
import com.rustubedlp.ExecutionResult;
import com.rustubedlp.OutputListener;
import com.rustubedlp.RustubeDlp;

// Optional: load from an explicit path (otherwise System.loadLibrary("rustube_dlp") is used)
RustubeDlp.load("/path/to/librustube_dlp.so"); // or rustube_dlp.dll

// Buffered execution — thread-safe, stdout/stderr strictly isolated per call
ExecutionResult res = RustubeDlp.run("-j", "https://www.youtube.com/watch?v=xxxxxxxxxxx");
if (res.isSuccess()) {
    System.out.println(res.stdout);
} else {
    System.err.println(res.stderr);
}

// Streaming execution — callbacks run on the calling thread; throwing aborts the task
int code = RustubeDlp.run(new String[]{"-o", "%(title)s.%(ext)s", "-P", outDir, url},
    new OutputListener() {
        @Override public void onStdout(String chunk) { System.out.print(chunk); }
        @Override public void onStderr(String chunk) { System.err.print(chunk); }
    });
```

Notes for Android / long-lived JVMs:
- Copy `dist/android/arm64-v8a/librustube_dlp.so` (and `x86_64` if needed) into `app/src/main/jniLibs/<ABI>/`. Both are built with 16 KB ELF page alignment for Android 15+.
- Pass `--cache-dir <context.getCacheDir()>` (or `--no-cache-dir`) when running from Android where the current working directory is read-only.
- If using R8 / ProGuard, keep the JNI class names and callbacks:
  ```proguard
  -keep class com.rustubedlp.** { *; }
  ```
- All JNI strings use UTF-16 (`NewString` / `GetStringChars`), so 4-byte UTF-8 emojis in video titles work safely on Android ART, Windows, and Linux.
- Native panics are caught at the FFI boundary and converted into Java exceptions / error codes instead of crashing the JVM.

### Android (`arm64-v8a` / `x86_64`)

```sh
rustup target add aarch64-linux-android x86_64-linux-android
# NDK: download android-ndk-r27c-linux.zip from dl.google.com and unzip into .tools/
./scripts/build-android.sh                # -> dist/android/arm64-v8a/librustube_dlp.so + dist/rustube-dlp-android-arm64
ALL_ABIS=1 ./scripts/build-android.sh     # also builds dist/android/x86_64/librustube_dlp.so
# or with an installed NDK:
ANDROID_NDK_HOME=/path/to/ndk ./scripts/build-android.sh
```

The script locates the NDK (`$ANDROID_NDK_HOME`, `$HOME/Android/Sdk/ndk/*`,
`/opt/android-sdk/ndk/*`, or project-local `.tools/android-ndk-r27c`), sets
the NDK clang linker + `CC/CXX/AR` for ring, cross-builds with 16 KB page
alignment, strips with `--strip-unneeded`, verifies JNI exports and `NEEDED`
libraries, and copies outputs to `dist/`.

### Windows (x86_64, GNU toolchain)

```sh
rustup target add x86_64-pc-windows-gnu
# llvm-mingw: download llvm-mingw-*-ucrt-ubuntu-*-x86_64.tar.xz from
# github.com/mstorsjo/llvm-mingw releases and extract into .tools/
./scripts/build-windows.sh        # -> dist/rustube_dlp.dll + dist/rustube-dlp-windows-x64.exe
```

Uses llvm-mingw's clang as the linker with `crt-static` (only Windows
system DLLs remain as imports; the script shims `libgcc.a`/`libgcc_eh.a`
from compiler-rt/libunwind, which Rust's GNU target expects). Put an
`ffmpeg.exe` next to the binary (or on PATH) for merging/conversion.

### Usage examples

```sh
# list formats / dump JSON (no download)
rustube-dlp -F  "https://music.youtube.com/watch?v=xxxxxxxxxxx"
rustube-dlp -j  "https://www.youtube.com/watch?v=xxxxxxxxxxx"

# best merged video+audio (default), or a specific format
rustube-dlp "https://www.youtube.com/watch?v=xxxxxxxxxxx"
rustube-dlp -f 18 "URL"
rustube-dlp -f "bestvideo[height<=720]+bestaudio/best" "URL"

# audio only, from YouTube Music
rustube-dlp -x --audio-format mp3 "https://music.youtube.com/watch?v=xxxxxxxxxxx"

# SoundCloud track URLs (no search): metadata, formats, download, audio extraction
rustube-dlp -F "https://soundcloud.com/explorersoftheinternet/christmas2021"
rustube-dlp -j "https://soundcloud.com/explorersoftheinternet/christmas2021"
rustube-dlp -x --audio-format mp3 "https://soundcloud.com/explorersoftheinternet/christmas2021"
rustube-dlp "https://soundcloud.com/<user>/<track>"   # default selects best HLS AAC (160k)

# Facebook public video / reel / watch / share / post URLs (no search)
rustube-dlp -F "https://www.facebook.com/watch/?v=10153231379946729"
rustube-dlp "https://www.facebook.com/reel/1535656380759655"
rustube-dlp -x --audio-format mp3 "https://www.facebook.com/watch/?v=10153231379946729"
rustube-dlp --cookies cookies.txt "https://www.facebook.com/<page>/posts/<id>"

# output control
rustube-dlp -o "%(uploader)s - %(title)s.%(ext)s" -P ~/Music "URL"   # -P accepts any dir you choose
rustube-dlp -N 16 "URL"        # 16 parallel ranged chunks
rustube-dlp --youtube-client android,ios "URL"
```

Supported URL forms: `youtube.com/watch?v=`, `music.youtube.com/watch?v=`,
`youtu.be/`, `/shorts/`, `/embed/`, `/live/`, bare 11-char video ID, and
SoundCloud track URLs (`soundcloud.com/<user>/<track>`, `www.`/`m.` hosts,
`on.soundcloud.com` short links, private `/secret-token` paths, API track
URLs; tracking query params such as `?si=`/`utm_*` are ignored), and
SoundCloud search URLs (`soundcloud.com/search?q=...`). Facebook public
video URLs: `facebook.com/watch/?v=...`, `/reel/...`,
`/<page>/videos/...`, `/share/v/...`, `/share/r/...`, `/posts/...`,
`permalink.php`, `story.php`, `fb.watch/...`, mobile hosts (`m.`/`mbasic.`
are normalized to `www.`). Facebook search is not supported.

### Search

```sh
# list results only (flat entries: id, title, uploader, duration-seconds)
rustube-dlp --flat-playlist "ytsearch5:Shape of You Ed Sheeran"
rustube-dlp --flat-playlist "ytmsearch5:Shape of You Ed Sheeran"
rustube-dlp --flat-playlist "scsearch5:christmas explorers of the internet"

# download the top hit(s) — plain prefix = 1, N = N, all = paginate (cap 1000)
rustube-dlp "ytsearch:Shape of You Ed Sheeran"
rustube-dlp -x --audio-format mp3 "ytmsearch:Shape of You Ed Sheeran"
rustube-dlp -g -f 140 "ytsearch2:Shape of You Ed Sheeran"
rustube-dlp -x --audio-format mp3 "scsearch:christmas explorers of the internet"

# results / search-page URLs, and bare words (quoting optional: words join)
rustube-dlp --flat-playlist "https://www.youtube.com/results?search_query=lofi+beats"
rustube-dlp --flat-playlist "https://music.youtube.com/search?q=lofi+beats"
rustube-dlp --flat-playlist "https://soundcloud.com/search?q=christmas+explorers+of+the+internet"
rustube-dlp --default-search ytmsearch --flat-playlist hot n cold katy perry
rustube-dlp --default-search scsearch --flat-playlist christmas explorers of the internet
rustube-dlp lofi beats            # --default-search auto (YouTube search)

# machine-readable: -j one flat JSON per entry, -J one playlist JSON
rustube-dlp -J "ytmsearch3:Shape of You Ed Sheeran"
rustube-dlp -J "scsearch3:christmas explorers of the internet"
```

Search uses the InnerTube `youtubei/v1/search` endpoint (WEB client for
YouTube, WEB_REMIX Songs-filtered for `ytmsearch:` with an unfiltered
Music fallback; ANDROID fallback for YouTube), follows continuation
tokens across pages (safety cap: 1000 entries / 60 pages for `…all:`),
and parser-collects only playable video entries (playlists/channels/
artists in Music results are skipped). SoundCloud search uses
`api-v2.soundcloud.com/search` with a public `apiClient` id scraped from
SoundCloud's hydration JSON, filters `kind == "track"`, and follows
`next_href` (`linked_partitioning=1`) across pages. A plain `ytsearch:`/
`ytmsearch:`/`scsearch:` downloads 1 result, but listing modes (`-j`, `-J`,
`--flat-playlist`, `-s`, `--get-title/id/duration`) fetch one page (20) so
the listing is useful; an explicit count (`ytsearch5:`, `scsearch5:`,
`…all:`) is honoured everywhere.
`-s` on a search lists the flat entries instead of downloading (for
plain video URLs `-s` still simulates the download).

### yt-dlp option subset (v1)

`-f/--format`, `-F/--list-formats`, `-g/--get-url`, `-j/--dump-json`, `--write-info-json`,
`-s/--simulate`, `-x/--extract-audio`, `--audio-format`, `--audio-quality`,
`-o/--output`, `-P/--paths`, `--restrict-filenames`, `-t/--no-playlist`
(accepted; playlists not expanded yet), `-c/--continue`,
`-N/--concurrent-fragments`, `--ffmpeg-location`, `-a/--batch-file`,
`--get-title/--get-id/--get-duration`, `--youtube-client`, `--po-token`,
`--default-search`, `--flat-playlist` (search inputs; accepted no-op for
plain video URLs), search prefixes `ytsearch[N|all]:`, `ytmsearch[N|all]:`,
`scsearch[N|all]:`
(SABR attestation), `--pot-provider-url` (bgutil-compatible POT provider;
fresh token minted when SABR attestation becomes pending), `--proxy`,
`--cookies` (accepted, not yet applied), `--verbose`, `-q/--quiet`,
`--no-warnings`.

Format spec subset: `best`, `worst`, `bestvideo`, `worstvideo`,
`bestaudio`, `worstaudio`, bare itag (`140`), `a+b` merge, `a/b` fallback,
`[height<=720]`-style filters (`height,width,fps,tbr,abr,filesize,ext,
vcodec,acodec,format_id` with `<= >= < > = !=`).

## Architecture (all inside this repo)

```
src/
  main.rs                  CLI orchestration, output, format listing
  cli.rs                   clap definition (yt-dlp-compatible subset)
  extractor/
    youtube.rs             InnerTube clients (VISIONOS/TV_SAMSUNG/IOS_PRODUCER/
                           WEB_EMBEDDED/ANDROID/ANDROID_VR/IOS/WEB), tv-config +
                           signatureTimestamp bootstrap, multi-client fallback,
                           metadata + format parsing, canonical redirects
    soundcloud.rs          SoundCloud track + search extractor: hydration/API
                           JSON parsing, apiClient id + track_authorization,
                           transcoding resolution, paginated track search
    facebook.rs            Facebook public video extractor: crawler UA page
                           fetch, embedded JSON parsing, SD/HD progressive +
                           DASH manifest parsing, watch/reel/post URL forms
    hls.rs                 HLS master-playlist parsing, format synthesis,
                           segment downloading (m3u8_native fallback)
    search.rs              InnerTube search (WEB / WEB_REMIX + Songs
                           filter), continuation pagination, flat-entry
                           parsing, ytsearch/ytmsearch/scsearch/results URLs
    format_selector.rs     best/bestaudio/bestvideo, +, /, [filters]
    types.rs               VideoInfo / Format (yt-dlp info-dict shaped JSON)
  player/                  ── pure-Rust player-JS handling (no JS engine) ──
    js.rs                  JS tokenizer + Pratt parser → AST (subset)
    transpile.rs           AST → native ops (Reverse/DropFirst/Swap…),
                           applied directly to Vec<char> — zero interpreter overhead
    mod.rs                 player fetch + project-local cache, signatureCipher resolution
  sabr/                    ── pure-Rust SABR protocol (fallback) ──
    proto.rs               hand-rolled protobuf codec for SABR messages
    ump.rs                 UMP framing parser (YT varints, chunked streams)
    mod.rs                 SABR session loop (discard trick, PO-token mint-on-pending)
  downloader.rs            parallel Range-chunk downloader (write_at, retry),
                           single-stream resume fallback for -c
  postprocess.rs           ffmpeg merge (stream copy, container-compatible
                           pairing) + audio extraction only
  template.rs / util.rs    %(field)s templates, filename sanitising, base64
scripts/
  build-android.sh         aarch64-linux-android cross-build -> dist/
  build-windows.sh         x86_64-pc-windows-gnu cross-build -> dist/
```

Release profile: `opt-level=3`, fat LTO, `codegen-units=1`, stripped.
Network stack is reqwest + rustls + HTTP/2 — no OpenSSL, no Python, no Node.

Player cache: `./.cache/rustube-dlp/player/<player-id>/base.js`
(project-local; override with `YTDLP_RUST_CACHE_DIR`).

## ⚡ Benchmark vs original yt-dlp

> **16 videos** · extraction: `-g -f 140` ×3 runs, median · download: full itag-140
> file with each tool's defaults (ours: parallel ranges; yt-dlp: single stream) ·
> yt-dlp v2026.12.12, same machine/network, successive runs.

| Video | `-g` ours | `-g` yt-dlp | Download ours | Download yt-dlp | Winner |
|---|---:|---:|---:|---:|:---:|
| Hot N Cold — Katy Perry | 1.05s | 4.77s | 1.32s | 10.26s | 🏆 ours |
| Shape of You — Ed Sheeran | 1.31s | 4.94s | 1.24s | 9.14s | 🏆 ours |
| Hello — Adele | 1.26s | 5.01s | 1.18s | 10.19s | 🏆 ours |
| Gangnam Style — PSY | 1.29s | 4.96s | 1.39s | 10.13s | 🏆 ours |
| Smells Like Teen Spirit — Nirvana | 1.24s | 5.02s | 1.50s | 9.32s | 🏆 ours |
| Sweet Child O' Mine — Guns N' Roses | 1.27s | 4.80s | 1.29s | 10.31s | 🏆 ours |
| Toxicity — System Of A Down | 1.30s | 5.28s | 6.28s | 24.33s | 🏆 ours |
| Bring Me To Life — Evanescence | 1.09s | 4.89s | 1.36s | 10.16s | 🏆 ours |
| Locked Out Of Heaven — Bruno Mars | 1.20s | 5.08s | 1.05s | 5.47s | 🏆 ours |
| Love The Way You Lie — Eminem ft. Rihanna | 4.47s | 4.79s | 1.10s | 9.26s | 🏆 ours |
| All About That Bass — Meghan Trainor | 1.25s | 4.59s | 1.31s | 34.09s | 🏆 ours |
| Alone — Marshmello | 4.66s | 5.00s | 1.37s | 9.13s | 🏆 ours |
| Eye Of The Tiger — Survivor | 1.20s | 4.79s | 1.69s | 9.18s | 🏆 ours |
| All I Want For Christmas — Mariah Carey | 1.04s | 4.67s | 1.15s | 5.25s | 🏆 ours |
| Big Buck Bunny (general) | 1.11s | 4.78s | 1.38s | 5.11s | 🏆 ours |
| R U Mine? — Arctic Monkeys (Music) | 1.07s | 4.68s | 1.35s | 9.97s | 🏆 ours |
| **Median** | **1.25s** | **4.84s** | **1.33s** | **9.64s** | **16/16 extraction · 16/16 download** |

- 🚀 **Extraction: ~3.9× faster** (median) — no Python startup, no deno/node JS-challenge subprocesses
- 🚀 **Download: ~7.3× faster** (median wall time; totals 42.2s vs 181.3s) — parallel ranges bypass googlevideo single-stream pacing
- ✅ Files verified identical content: sizes within 0.08%, durations equal
  (byte diffs are only MP4 init-segment branding: `dash/iso6` vs `isom`)

## Tests

```sh
cargo test                    # unit: URL/search parsing, templates, format selection, transpiler
cargo test -- --ignored       # live extraction + search tests (needs network)
```

Verified end-to-end on famous music videos — Katy Perry "Hot N Cold"
(`ycQgsMqnmhs`), Ed Sheeran "Shape of You" (`JGwWNGJdvx8`), Adele
"Hello" (`YQHsXMglC9A`): `-F`, `-j`, `-g` (prints the SABR stream URL
when the legacy URL is server-capped), plus full downloads on
uncapped-legacy videos (`-f 18`, `bestvideo[height<=360]+bestaudio`
merge, `-x --audio-format mp3 -f 139` from a Music URL — all
`ffprobe`-checked). SABR segment delivery is verified up to the
attestation checkpoint described in Roadmap item 1.

A 39-link list and a 57-song list (Shawn Mendes … Mariah Carey) were
also verified: `-g` returns working direct stream URLs for all but
one (`Kiq9HDUkNxg`, drum-cover upload — every Innertube client answers
LOGIN_REQUIRED to non-impersonated TLS stacks; yt-dlp passes via its
curl_cffi Chrome impersonation, which pure rustls cannot replicate).
Fallback clients ios_producer/web_embedded + HLS-manifest synthesis
cover the SABR-only/capped cases (e.g. `8K8F7f3Nm6w`, `aOtqox2uB3Y`).
Premium-afterparty canonical redirects are followed generically.
The full Dua Lipa official-channel catalog (241 uploads, 2015–today)
plus features/collabs was verified with `-g`: all working URLs.

## Roadmap

1. **SABR attestation completion.** `src/sabr/` implements the SABR
   protocol in pure Rust (hand-rolled protobuf + UMP, adapted from the
   MIT-licensed sabr-rs/googlevideo references) and is used automatically
   when a legacy googlevideo URL fails mid-download, and for `-g` when a
   legacy URL is server-capped (probe of the final range → non-206).
   Verified on famous music videos (Hot N Cold `ycQgsMqnmhs`, Shape of
   You `JGwWNGJdvx8`, Hello `YQHsXMglC9A`): legacy URLs for these are
   capped at 256 KiB–1 MiB per token, `-g` prints the SABR stream URL,
   and SABR delivers segments correctly — but after ~70 s of media the
   server replies `stream protection status=2` (attestation pending)
   and stops sending segments. `--po-token` is wired into both the
   player request (`serviceIntegrityDimensions.poToken`) and
   `StreamerContext.po_token` (introduced on pending, googlevideo-style),
   and `--pot-provider-url http://127.0.0.1:4416` mints a fresh token
   via a bgutil-compatible provider at the pending moment; in our tests
   bgutil-minted tokens (videoId- and visitorData-bound, upfront and
   on-pending, IOS/Android/WEB streamer contexts) did not clear this
   checkpoint, which indicates a remaining request-construction diff
   vs googlevideo's full `SabrStream` (its `initializationFormatIds`
   semantics and full `ClientAbrState`). Next step: port that request
   construction faithfully. Until then SABR is partial on
   attestation-gated streams; uncapped legacy downloads are unaffected.

2. **Phase 2 — current-player transpiler.** Lift today's obfuscated
   decipher + `n` challenge functions (dispatch-table style, not the
   classic split/join shape) to the same native-op IR, using the AST
   evaluator as the bridge. The classic-pattern transpiler, parser, and
   cipher plumbing are already in place, tested, and cached per player id.
   Until then, ciphered WEB formats are skipped with a warning and the
   JS-less clients (which work today) are used.
3. **Phase 3 — PO Token for WEB** (`--po-token` plumbing into the
   `serviceIntegrity` / GVS token fields) so WEB-only formats unlock.
4. Playlists (`--flat-playlist`, ranges), subtitles, thumbnails,
   cookies/auth, DASH-manifest formats, more yt-dlp flags
   (postprocessors, `--download-sections`, …) — in that order of demand.

## Disclaimer

For personal/archival use where permitted. Respect YouTube's Terms of
Service and copyright. This is an independent implementation, not
affiliated with YouTube or yt-dlp.
