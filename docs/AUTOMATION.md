# Breakage automation

rustube-dlp depends on fast-moving YouTube surfaces (InnerTube clients,
player JS, googlevideo token policies, SABR). This automation detects
breakage early, reports it in the working session, and fixes it unattended.

## Flow

```
Session automation (every 6h, always-on server)
        │
        ▼
scripts/canary.sh  (local residential IP — authoritative detection)
        │ pass ──▶ done (one-line summary)
        │ fail ──▶ open/update `breakage: <class>` GitHub issue, then fix loop below
        ▼
Agent fix loop (this session) ──▶ diagnose ─▶ fix ─▶ canary green ─▶ rebuild all targets
                                  ─▶ direct commit to main ─▶ auto-tag patch release
```

The OpenCode server is always active, so the session automation runs even
when the maintainer is away.

> **Why not GitHub Actions for detection?** Verified 2026-12-15: hosted
> runner IPs (datacenter ranges) are bot-blocked by YouTube — every client
> answers `Video unavailable` / `LOGIN_REQUIRED` there, while the same
> canary is fully green locally. `.github/workflows/canary.yml` therefore
> runs only scheduled build+test sanity; breakage *detection* is the local
> canary above. (A self-hosted runner on this server would also work.)

## Canary (`scripts/canary.sh`)

Covers every extraction path with a tiny, rate-limit-friendly set:

| Class | Check |
|---|---|
| `visionos-uncapped` | Hot N Cold (`ycQgsMqnmhs`) `-g -f 140` → direct URL, HTTP 206 |
| `iosproducer-fallback` | Kira e Ray (`8K8F7f3Nm6w`) `-g -f 140` → direct URL, 206 |
| `hls-fallback` | Popoff (`aOtqox2uB3Y`) `-g -f 140` → direct or HLS playlist URL |
| `canonical-redirect` | Premium afterparty (`JHgqjtKw_J8`) `-g -f 140` → direct/HLS URL |
| `music-host` | `music.youtube.com/watch?v=giLpYG11qxQ` `-g -f 251` → 206 |
| `youtu-be-form` | `youtu.be/A51Dd0Crfzs?is=…` `-g -f 251` → 206 |
| `shorts-form` | `/shorts/ycQgsMqnmhs` `-g -f 140` → 206 |
| `search-youtube` | `ytsearch:Hot N Cold Katy Perry` `-g -f 140` → direct 206 or HLS (top hit playable) |
| `search-music` | `ytmsearch:Shape of You Ed Sheeran` `-g -f 140` → direct 206 or HLS (top song playable) |
| `soundcloud` / `search-soundcloud` | SoundCloud track URL / `scsearch:` top hit → HLS playlist URL |
| `facebook` / `facebook-reel` | Facebook public watch video / Reel `-g -f hd` → direct fbcdn URL, 206 |
| `download` | Hot N Cold `-x -f 140` downloads end-to-end, ffprobe-valid |
| `tls-impersonation` | `Kiq9HDUkNxg` — **known-broken, warn-only** (LOGIN_REQUIRED for non-impersonated TLS; yt-dlp passes via curl_cffi) |

Exit-code contract: `0` = all required checks pass, `1` = failure.
Report JSON at `CANARY_REPORT` (default `.tmp/canary-report.json`);
`FAILCLASS <class>` lines on stdout drive issue creation.

Run manually either way:

```sh
cargo build --release
./scripts/canary.sh                       # human log + report
YTDLP_BIN=./target/release/rustube-dlp ./scripts/canary.sh
```

## Fix playbook (agent, per breakage issue)

1. **Reproduce**: run the failing canary check locally; capture the exact error.
2. **Compare with the oracle**: run `.tmp/yt-dlp_linux` (original, v2026.12.12)
   on the same URL (`-g`, `-F`, `--verbose`). Which client/path does it use now?
3. **Classify**:
   - client deprecated / SABR-only formats → add/bump client, check its response shape
   - `UNPLAYABLE / page needs to be reloaded` → signatureTimestamp missing/stale:
     check sts extraction (watch/tv jsUrl chains) and player variant forcing
   - capped tokens (probe 403) → prefer uncapped client, check HLS candidate recording
   - `LOGIN_REQUIRED` everywhere → session/cookie sequence, visitorData source, bot class
   - HLS structure change → inspect master playlist vs `extractor/hls.rs` parser assumptions
   - SABR attestation → compare request construction with googlevideo `SabrStream`
4. **Fix generically** — no per-video-ID hacks. Prefer fallback-chain additions
   (new client, new context source, new parser tolerance) over special cases.
5. **Verify**: `./scripts/canary.sh` green; regression spot-checks
   (`-g` on Hot N Cold, Kira e Ray, SWAG `s-98aXMUJwk`, one Dua Lipa upload);
   `cargo test`.
6. **Rebuild all targets**: `cargo build --release`,
   `./scripts/build-windows.sh`, `./scripts/build-android.sh`.
7. **Land it**: direct commit to `main` referencing the issue
   (`Fix <class>: … (closes #N)`), push. Close the issue with evidence.
8. **Auto-tag**: only after steps 5–7 pass *and* canary is fully green —
   bump patch version in `Cargo.toml` (e.g. `0.1.0 → 0.1.1`), tag `vX.Y.Z`,
   build **all** release assets and `gh release create` with them.
   Required assets (flat names, no release ships without the shared libs):
   - `rustube-dlp-linux-x64` (executable)
   - `librustube_dlp-linux-x86_64.so` (shared library, from `cargo build --release --lib`)
   - `rustube-dlp-windows-x64.exe` (executable)
   - `librustube_dlp-windows-x64.dll` (shared library, from `scripts/build-windows.sh`)
   - `rustube-dlp-android-arm64` (executable)
   - `librustube_dlp-android-arm64-v8a.so` + `librustube_dlp-android-x86_64.so`
     (per-ABI JNI shared libraries from `scripts/build-android.sh`, copied flat from `dist/android/<abi>/`)
   - `SHA256SUMS` covering every asset above
   One tag per fix batch; never tag on a red canary.

## Guardrails

- Max **3 fix attempts** per issue across automation runs; then stop and
  leave a comment on the issue asking for human input (no infinite loops).
- Never publish a release from a red canary.
- Known-broken checks stay warn-only until the underlying class is fixed
  properly (e.g. TLS impersonation), not by deleting the check.
- Canary stays small (10 required checks) — do not turn it into a scraping loop;
  YouTube bot-detection worsens with request volume.

## Files

| Artifact | Purpose |
|---|---|
| `scripts/canary.sh` | Detection + classification + report |
| `.github/workflows/canary.yml` | 6h scheduled build+test sanity (detection is local — runner IPs are bot-blocked) |
| `docs/AUTOMATION.md` | This playbook |
| Session automation `rustube-dlp breakage watcher` | Polls `breakage` issues every 6h and kicks off the fix loop in-session |
