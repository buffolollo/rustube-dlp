pub mod cli;
pub mod downloader;
pub mod extractor;
pub mod jni_bridge;
pub mod output;
pub mod player;
pub mod postprocess;
pub mod runtime;
pub mod sabr;
pub mod template;
pub mod util;

use anyhow::{Context, Result};
use clap::Parser;
use extractor::format_selector::{select, Selected};
use extractor::types::VideoInfo;
use output::{OutputEvent, OutputSink};
use std::path::PathBuf;
use std::sync::Arc;

/// Result of a buffered CLI invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunResult {
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
}

/// Library version string matching `Cargo.toml`.
pub fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// Execute CLI arguments synchronously, writing directly to process stdio.
/// Used by the `rustube-dlp` CLI binary.
pub fn execute_args_stdio(args: &[String]) -> i32 {
    let rt = match runtime::runtime() {
        Ok(rt) => rt,
        Err(e) => {
            let out = OutputSink::stdio();
            out.stderr_ln(&format!("ERROR: {:#}", e));
            return 1;
        }
    };
    rt.block_on(execute_args_async(args, OutputSink::stdio()))
}

/// Execute CLI arguments synchronously and return captured `(exit_code, stdout, stderr)`.
/// Thread-safe and panic-safe: safe to call concurrently from multiple threads/JNI.
pub fn execute_args(args: &[String]) -> RunResult {
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let rt = match runtime::runtime() {
            Ok(rt) => rt,
            Err(e) => {
                return RunResult {
                    exit_code: 1,
                    stdout: String::new(),
                    stderr: format!("ERROR: {:#}\n", e),
                };
            }
        };
        let out = OutputSink::buffered();
        let exit_code = rt.block_on(execute_args_async(args, out.clone()));
        let (stdout, stderr) = out.take_buffers();
        RunResult {
            exit_code,
            stdout,
            stderr,
        }
    }));
    match res {
        Ok(r) => r,
        Err(_) => RunResult {
            exit_code: 1,
            stdout: String::new(),
            stderr: "ERROR: internal panic in rustube-dlp\n".to_string(),
        },
    }
}

/// Execute CLI arguments while streaming stdout/stderr chunks to `on_event` on
/// the calling thread. If `on_event` returns `false`, the running task is
/// aborted and `1` is returned immediately.
pub fn execute_args_streaming<F>(args: &[String], mut on_event: F) -> i32
where
    F: FnMut(OutputEvent) -> bool,
{
    let args_owned = args.to_vec();
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let rt = match runtime::runtime() {
            Ok(rt) => rt,
            Err(e) => {
                let _ = on_event(OutputEvent::Stderr(format!("ERROR: {:#}\n", e)));
                return 1;
            }
        };
        let (tx, rx) = std::sync::mpsc::channel();
        let out = OutputSink::channel(tx);
        let handle = rt.spawn(async move { execute_args_async(&args_owned, out).await });
        let mut aborted = false;
        while let Ok(ev) = rx.recv() {
            if !on_event(ev) {
                handle.abort();
                aborted = true;
                break;
            }
        }
        if aborted {
            1
        } else {
            match rt.block_on(handle) {
                Ok(code) => code,
                Err(e) => {
                    let _ = on_event(OutputEvent::Stderr(format!("ERROR: task failed: {}\n", e)));
                    1
                }
            }
        }
    }));
    match res {
        Ok(code) => code,
        Err(_) => {
            let _ = on_event(OutputEvent::Stderr(
                "ERROR: internal panic in rustube-dlp\n".to_string(),
            ));
            1
        }
    }
}

/// Parse and execute CLI arguments asynchronously using the provided `OutputSink`.
pub async fn execute_args_async(args: &[String], out: Arc<OutputSink>) -> i32 {
    let parsed = cli::Cli::try_parse_from(
        std::iter::once("rustube-dlp").chain(args.iter().map(|s| s.as_str())),
    );
    let cli = match parsed {
        Ok(c) => c,
        Err(e) => {
            let code = e.exit_code();
            let msg = e.to_string();
            if code == 0 {
                out.stdout(&msg);
            } else {
                out.stderr(&msg);
            }
            return code;
        }
    };
    match run(cli, out.clone()).await {
        Ok(()) => 0,
        Err(e) => {
            out.stderr_ln(&format!("ERROR: {:#}", e));
            1
        }
    }
}

async fn run(cli: cli::Cli, out: Arc<OutputSink>) -> Result<()> {
    if cli.cookies.is_some() && cli.verbose && !cli.quiet {
        out.stderr_ln("[youtube] applying cookies from file for authenticated requests");
    }
    if cli.po_token.is_some() && !cli.quiet && cli.verbose {
        out.stderr_ln("[youtube] --po-token will be sent for SABR attestation when needed.");
    }
    let mut urls = cli.urls.clone();
    if let Some(batch) = &cli.batch_file {
        let text = tokio::fs::read_to_string(batch)
            .await
            .with_context(|| format!("reading batch file {}", batch))?;
        for line in text.lines() {
            let l = line.trim();
            if !l.is_empty() && !l.starts_with('#') {
                urls.push(l.to_string());
            }
        }
    }
    if urls.is_empty() {
        anyhow::bail!("no URL or search query given. Usage: rustube-dlp [OPTIONS] URL... | ytsearch:<query> | ytmsearch:<query> | scsearch:<query>  (try --help)");
    }

    let proxy_opt = cli.proxy.as_deref();
    let (mut http, mut http_gen) = runtime::get_http_client(proxy_opt, cli.cookies.as_deref())?;
    let cache_dir = cli.cache_dir.as_ref().map(PathBuf::from);

    // ---- search inputs: classify, list, or expand to watch URLs ----
    // Listing modes (-j/-J/--flat-playlist/-s/--get-*) are served from the
    // flat search entries with no per-video extraction; download modes
    // (default, -g, -F, -x, ...) expand entries to watch URLs below.
    let classified = extractor::search::classify_inputs(&urls, &cli.default_search)?;
    if cli.default_search.trim().eq_ignore_ascii_case("auto_warning") && !cli.no_warnings {
        if let Some(q) = &classified.guessed_query {
            out.stderr_ln(&format!(
                "WARNING: '{}' is not a URL; assuming it is a search query (--default-search auto_warning). Prefix with ytsearch:/ytmsearch:/scsearch: to be explicit.",
                q
            ));
        }
    }
    let listing_mode = cli.dump_json || cli.dump_single_json || cli.flat_playlist
        || cli.simulate || cli.get_title || cli.get_id || cli.get_duration;
    let mut expanded_urls: Vec<String> = Vec::new();
    for item in classified.items {
        match item {
            extractor::search::InputItem::Video(u) => expanded_urls.push(u),
            extractor::search::InputItem::Search(req) => {
                let want = req.resolve(listing_mode);
                let entries = extractor::search::search(
                    &http,
                    req.kind,
                    &req.query,
                    want,
                    cli.verbose && !cli.quiet,
                    &out,
                )
                .await
                .with_context(|| format!("searching {} {:?}", req.kind.extractor(), req.query))?;
                if listing_mode {
                    print_search_listing(&cli, &req, &entries, &out)?;
                } else {
                    for e in &entries {
                        expanded_urls.push(e.download_url());
                    }
                }
            }
        }
    }
    let urls = expanded_urls;
    let client_names: Vec<String> = cli.youtube_client.as_deref()
        .map(|s| s.split(',').map(|x| x.trim().to_lowercase()).filter(|x| !x.is_empty()).collect())
        .unwrap_or_else(|| vec![
            "visionos".into(), "tv_samsung".into(), "ios_producer".into(),
            "web_embedded".into(), "android".into(), "android_vr".into(),
            "ios".into(), "web".into(),
        ]);

    for url in &urls {
        let is_facebook = extractor::facebook::is_facebook_url(url);
        let is_soundcloud = extractor::soundcloud::is_soundcloud_url(url);
        let (mut info, mut used_client, video_id, is_music, yt_opts) = if is_facebook {
            let info = extractor::facebook::extract(&http, url)
                .await
                .with_context(|| format!("extracting Facebook URL '{}'", url))?;
            if cli.verbose && !cli.quiet {
                out.stderr_ln(&format!(
                    "[facebook] {}: {} formats",
                    info.id,
                    info.formats.len()
                ));
            }
            let vid = info.id.clone();
            (info, "facebook".to_string(), vid, false, None)
        } else if is_soundcloud {
            let info = extractor::soundcloud::extract(&http, url)
                .await
                .with_context(|| format!("extracting SoundCloud URL '{}'", url))?;
            if cli.verbose && !cli.quiet {
                out.stderr_ln(&format!(
                    "[soundcloud] {}: {} formats",
                    info.id,
                    info.formats.len()
                ));
            }
            let vid = info.id.clone();
            (info, "soundcloud".to_string(), vid, false, None)
        } else {
            let (video_id, is_music) = extractor::parse_video_id(url)
                .with_context(|| format!("parsing URL '{}'", url))?;
            let opts = extractor::youtube::ExtractOpts {
                verbose: cli.verbose,
                client_names: client_names.clone(),
                po_token: cli.po_token.clone(),
                proxy: cli.proxy.clone(),
                cache_dir: cache_dir.clone(),
                no_cache_dir: cli.no_cache_dir,
                out: out.clone(),
            };
            let (info, used_client, _js_url) = extractor::youtube::extract(&http, &video_id, is_music, &opts).await
                .with_context(|| format!("extracting {}", video_id))?;
            if cli.verbose && !cli.quiet {
                out.stderr_ln(&format!("[youtube] {} via {}: {} formats", video_id, used_client, info.formats.len()));
            }
            (info, used_client, video_id, is_music, Some(opts))
        };
        // VisionOS tokens are uncapped; other clients may be server-capped.
        // VisionOS occasionally fails transiently (bot checks) — retry extraction
        // a couple of times before accepting a fallback client's tokens.
        if !is_soundcloud && !is_facebook && !matches!(used_client.as_str(), "visionos" | "ios_producer") && client_names.iter().any(|c| c == "visionos") {
            if let Some(opts) = yt_opts.as_ref() {
                for _ in 0..2 {
                    extractor::youtube::invalidate_tv_cache(proxy_opt, None);
                    runtime::invalidate_http_session(proxy_opt, http_gen);
                    if let Ok((fresh_http, fresh_gen)) = runtime::get_http_client(proxy_opt, cli.cookies.as_deref()) {
                        http = fresh_http;
                        http_gen = fresh_gen;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(1200)).await;
                    if let Ok((info2, used2, _)) = extractor::youtube::extract(&http, &video_id, is_music, opts).await {
                        if matches!(used2.as_str(), "visionos" | "ios_producer") {
                            info = info2;
                            used_client = used2;
                            break;
                        }
                    }
                }
            }
            if cli.verbose && !cli.quiet {
                out.stderr_ln(&format!("[youtube] {} via {} after retry: {} formats", video_id, used_client, info.formats.len()));
            }
        }

        if cli.get_title { out.stdout_ln(&info.title); }
        if cli.get_id { out.stdout_ln(&info.id); }
        if cli.get_duration { out.stdout_ln(&info.duration.unwrap_or(0).to_string()); }
        if cli.get_title || cli.get_id || cli.get_duration { continue; }

        if cli.list_formats {
            print_formats(&info, &out);
            continue;
        }
        if cli.dump_json || cli.dump_single_json {
            // yt-dlp-compatible dump: compact one-line documents; -j and
            // -J each print their own document variant (both => two lines).
            let spec = if cli.extract_audio {
                cli.format.clone().unwrap_or_else(|| "bestaudio/best".into())
            } else {
                cli.format.clone().unwrap_or_else(|| "bestvideo+bestaudio/best".into())
            };
            let requested = match select(&info.formats, &spec) {
                Ok(Selected::Single(f)) => vec![f.clone()],
                Ok(Selected::Merge(v, a)) => vec![v.clone(), a.clone()],
                Err(_) => match select(&info.formats, "best") {
                    Ok(Selected::Single(f)) => vec![f.clone()],
                    Ok(Selected::Merge(v, a)) => vec![v.clone(), a.clone()],
                    Err(_) => Vec::new(),
                },
            };
            if cli.dump_json {
                out.stdout_ln(&serde_json::to_string(&extractor::yt_compat::video_json(&info, false, url, &requested))?);
            }
            if cli.dump_single_json {
                out.stdout_ln(&serde_json::to_string(&extractor::yt_compat::video_json(&info, true, url, &requested))?);
            }
            continue;
        }

        if cli.get_url {
            // -g: print direct stream URL(s) only (clean stdout, pipeable).
            // Combined (video+audio) selections print one URL per line: video, then audio.
            // If the result would be a SABR endpoint (legacy capped), re-extract
            // up to 2 more times hoping for uncapped VisionOS tokens.
            let spec = if cli.extract_audio {
                cli.format.clone().unwrap_or_else(|| "bestaudio/best".into())
            } else {
                cli.format.clone().unwrap_or_else(|| "bestvideo+bestaudio/best".into())
            };
            let mut attempt = 0u32;
            loop {
                let sel = match select(&info.formats, &spec) {
                    Ok(s) => s,
                    Err(e) => {
                        if attempt == 0 && !cli.no_warnings {
                            out.stderr_ln(&format!("WARNING: format selection failed ({}), falling back to 'best'", e));
                        }
                        select(&info.formats, "best")?
                    }
                };
                let (urls, any_sabr) = match &sel {
                    Selected::Single(f) => {
                        let (u, s) = effective_stream_url(&http, f, &info, &cli, &out).await?;
                        (vec![u], s)
                    }
                    Selected::Merge(v, a) => {
                        let (uv, sv) = effective_stream_url(&http, v, &info, &cli, &out).await?;
                        let (ua, sa) = effective_stream_url(&http, a, &info, &cli, &out).await?;
                        (vec![uv, ua], sv || sa)
                    }
                };
                if !any_sabr || attempt >= 3 {
                    // Last resort for -g: HLS rendition playlist URL (ready to stream).
                    if any_sabr {
                        let manifest = match &info.hls_manifest_url {
                            Some(m) => Some(m.clone()),
                            None => match yt_opts.as_ref() {
                                Some(opts) => extractor::youtube::find_hls_manifest(&http, &video_id, opts).await,
                                None => None,
                            },
                        };
                        if let Some(m) = manifest {
                            if let Ok(rends) = extractor::hls::fetch_master(&http, &m).await {
                                let mut picks: Vec<String> = Vec::new();
                                if cli.extract_audio {
                                    if let Some(r) = extractor::hls::best_audio(&rends).or_else(|| extractor::hls::best_video(&rends)) {
                                        picks.push(r.uri.clone());
                                    }
                                } else {
                                    if let Some(r) = extractor::hls::best_video(&rends) { picks.push(r.uri.clone()); }
                                    if let Some(r) = extractor::hls::best_audio(&rends) { picks.push(r.uri.clone()); }
                                    if picks.is_empty() {
                                        if let Some(r) = renditions_first(&rends) { picks.push(r.uri.clone()); }
                                    }
                                }
                                if !picks.is_empty() {
                                    for u in picks { out.stdout_ln(&u); }
                                    break;
                                }
                            }
                        }
                    }
                    if any_sabr && !cli.quiet && !cli.no_warnings {
                        out.stderr_ln("WARNING: legacy URL is server-capped (SABR-only stream); printing SABR stream URL. Use a normal download to fetch via SABR.");
                    }
                    for u in urls { out.stdout_ln(&u); }
                    break;
                }
                attempt += 1;
                if cli.verbose && !cli.quiet {
                    out.stderr_ln(&format!("[youtube] stream URL capped (attempt {}); re-extracting…", attempt));
                }
                extractor::youtube::invalidate_tv_cache(proxy_opt, None);
                runtime::invalidate_http_session(proxy_opt, http_gen);
                if let Ok((fresh_http, fresh_gen)) = runtime::get_http_client(proxy_opt, cli.cookies.as_deref()) {
                    http = fresh_http;
                    http_gen = fresh_gen;
                }
                tokio::time::sleep(std::time::Duration::from_millis(1200)).await;
                let Some(opts) = yt_opts.as_ref() else {
                    for u in urls { out.stdout_ln(&u); }
                    break;
                };
                match extractor::youtube::extract(&http, &video_id, is_music, opts).await {
                    Ok((info2, _u2, _)) => { info = info2; }
                    Err(_) => { for u in urls { out.stdout_ln(&u); } break; }
                }
            }
            continue;
        }

        // ---- format selection ----
        let out_dir = cli.paths.clone().map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
        tokio::fs::create_dir_all(&out_dir).await.ok();

        if cli.extract_audio {
            let spec = cli.format.clone().unwrap_or_else(|| "bestaudio/best".into());
            let sel = select(&info.formats, &spec).context("format selection")?;
            let (src_fmt, src_ext) = match &sel {
                Selected::Single(f) => (f.clone(), f.ext.clone()),
                Selected::Merge(_, a) => (a.clone(), a.ext.clone()),
            };
            info.selected_format_id = Some(src_fmt.format_id.clone());
            let target_ext = if cli.audio_format == "best" && src_fmt.is_combined() {
                match src_ext.as_str() {
                    "mp4" => "m4a".to_string(),
                    "webm" => "ogg".to_string(),
                    _ => src_ext.clone(),
                }
            } else {
                postprocess::audio_ext_for(&cli.audio_format, &src_ext)
            };
            info.ext = target_ext.clone();
            let mut dest_name = expand_output(&cli, &info);
            dest_name = replace_ext(&dest_name, &target_ext);
            let dest = out_dir.join(&dest_name);
            if cli.write_info_json { write_info_json(&info, &dest).await?; }
            if cli.simulate {
                if !cli.quiet {
                    out.stderr_ln(&format!("[simulate] would download audio {} to {}", src_fmt.format_id, dest.display()));
                }
                continue;
            }
            let tmp = out_dir.join(format!("{}.f{}.{}", strip_ext(&dest_name), src_fmt.format_id, src_ext));
            download_format(&http, &src_fmt, &tmp, &cli, &info.id, info.hls_manifest_url.as_deref(), &out).await?;
            if cli.audio_format == "best" && target_ext == src_ext && !src_fmt.has_video() {
                tokio::fs::rename(&tmp, &dest).await?;
            } else {
                let bin = postprocess::ffmpeg_bin(cli.ffmpeg_location.as_deref());
                postprocess::extract_audio(&bin, &tmp, &dest, &cli.audio_format, cli.audio_quality, &out).await?;
            }
            if !cli.quiet {
                out.stderr_ln(&format!("[ExtractAudio] Destination: {}", dest.display()));
            }
            continue;
        }

        let spec = cli.format.clone().unwrap_or_else(|| "bestvideo+bestaudio/best".into());
        let sel = match select(&info.formats, &spec) {
            Ok(s) => s,
            Err(e) => {
                if !cli.no_warnings {
                    out.stderr_ln(&format!("WARNING: format selection failed ({}), falling back to 'best'", e));
                }
                select(&info.formats, "best")?
            }
        };
        info.selected_format_id = Some(sel.format_id());
        info.ext = sel.ext_hint();
        let dest_name0 = expand_output(&cli, &info);
        if cli.write_info_json {
            let d = out_dir.join(replace_ext(&dest_name0, &info.ext));
            write_info_json(&info, &d).await?;
        }
        if cli.simulate {
            if !cli.quiet {
                let desc = match &sel {
                    Selected::Single(f) => f.resolution(),
                    Selected::Merge(v, a) => format!("{}+{}", v.resolution(), a.ext),
                };
                out.stderr_ln(&format!("[simulate] would download format {} ({})", sel.format_id(), desc));
            }
            continue;
        }

        match sel {
            Selected::Single(f) => {
                let dest_name = replace_ext(&dest_name0, &f.ext);
                let dest = out_dir.join(&dest_name);
                if dest.exists() {
                    if !cli.quiet {
                        out.stderr_ln(&format!("[download] {} already exists, skipping", dest.display()));
                    }
                    continue;
                }
                download_format(&http, &f, &dest, &cli, &info.id, info.hls_manifest_url.as_deref(), &out).await?;
            }
            Selected::Merge(v, mut a) => {
                // Container-compatible pairing (like yt-dlp): WebM video needs
                // WebM/Opus audio; MP4 video needs M4A/AAC audio. Re-pick audio
                // if the selector paired incompatible containers.
                let compatible = |v: &str, a: &str| match v {
                    "webm" => a == "webm",
                    "mp4" => a == "m4a" || a == "mp4",
                    _ => true,
                };
                if !compatible(&v.ext, &a.ext) {
                    if let Some(alt) = info.formats.iter()
                        .filter(|f| f.has_audio() && !f.has_video() && compatible(&v.ext, &f.ext))
                        .max_by(|x, y| x.score_audio().partial_cmp(&y.score_audio()).unwrap_or(std::cmp::Ordering::Equal))
                    {
                        if !cli.quiet {
                            out.stderr_ln(&format!("[info] Pairing video {} ({}) with compatible audio {} ({}) for merging", v.format_id, v.ext, alt.format_id, alt.ext));
                        }
                        a = alt.clone();
                    }
                }
                let out_ext = if compatible(&v.ext, &a.ext) { v.ext.clone() } else { "mkv".to_string() };
                let dest_name = replace_ext(&dest_name0, &out_ext);
                // mp4 video + m4a audio can merge into mp4; webm+opus -> webm (ffmpeg copy handles both)
                let dest = out_dir.join(&dest_name);
                if dest.exists() {
                    if !cli.quiet {
                        out.stderr_ln(&format!("[download] {} already exists, skipping", dest.display()));
                    }
                    continue;
                }
                let vtmp = out_dir.join(format!("{}.f{}.{}", strip_ext(&dest_name), v.format_id, v.ext));
                let atmp = out_dir.join(format!("{}.f{}.{}", strip_ext(&dest_name), a.format_id, a.ext));
                download_format(&http, &v, &vtmp, &cli, &info.id, info.hls_manifest_url.as_deref(), &out).await?;
                download_format(&http, &a, &atmp, &cli, &info.id, info.hls_manifest_url.as_deref(), &out).await?;
                let bin = postprocess::ffmpeg_bin(cli.ffmpeg_location.as_deref());
                postprocess::merge(&bin, &vtmp, &atmp, &dest, &out).await
                    .context("merging video+audio with ffmpeg")?;
                if !cli.quiet {
                    out.stderr_ln(&format!("[Merger] Merged formats into {}", dest.display()));
                }
            }
        }
    }
    Ok(())
}

/// -g URL resolution: prefer a working legacy URL; if the format is
/// SABR-only or its legacy URL is server-capped (probe of the final
/// range returns non-206 — observed on SABR-migrated music videos),
/// return the SABR streaming endpoint instead.
/// Returns (url, is_sabr_endpoint).
async fn effective_stream_url(
    http: &reqwest::Client,
    f: &extractor::types::Format,
    info: &VideoInfo,
    cli: &cli::Cli,
    out: &OutputSink,
) -> Result<(String, bool)> {
    if f.protocol == "m3u8_native" {
        if let Some(u) = &f.url { return Ok((u.clone(), false)); }
    }
    if let Some(sabr_url) = &info.server_abr_url {
        match &f.url {
            None => return Ok((sabr_url.clone(), true)),
            Some(u) => {
                // A format whose own URL already *is* the SABR endpoint
                // (sabr=1, no itag) counts as SABR without probing.
                if u.contains("sabr=1") { return Ok((sabr_url.clone(), true)); }
                if legacy_is_capped_verbose(http, u, f.content_length.or(f.filesize), cli.verbose, out).await {
                    if cli.verbose && !cli.quiet {
                        out.stderr_ln(&format!("[probe] format {} capped", f.format_id));
                    }
                    return Ok((sabr_url.clone(), true));
                }
                return Ok((u.clone(), false));
            }
        }
    }
    Ok((f.url.clone().ok_or_else(|| anyhow::anyhow!("format {} has no URL (cipher/POT/SABR unresolved)", f.format_id))?, false))
}

async fn legacy_is_capped_verbose(
    http: &reqwest::Client,
    url: &str,
    clen: Option<u64>,
    verbose: bool,
    out: &OutputSink,
) -> bool {
    let Some(clen) = clen else { return false };
    if clen < 8192 { return false; }
    let start = clen - 1024;
    let range = format!("bytes={}-{}", start, clen - 1);
    // Up to 3 attempts: single transient 403s must not misclassify.
    for attempt in 0..3 {
        match http.get(url).header("Range", &range).send().await {
            Ok(r) => {
                let capped = r.status() != reqwest::StatusCode::PARTIAL_CONTENT;
                if verbose {
                    out.stderr_ln(&format!("[probe] {} attempt {} -> {} (capped={})", range, attempt + 1, r.status(), capped));
                }
                if !capped { return false; }
            }
            Err(e) => {
                if verbose {
                    out.stderr_ln(&format!("[probe] {} error: {}", range, e));
                }
                return false;
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    }
    true
}

async fn sabr_fetch(
    http: &reqwest::Client,
    f: &extractor::types::Format,
    dest: &std::path::Path,
    cli: &cli::Cli,
    video_id: &str,
    out: &OutputSink,
) -> Result<()> {
    let itag: i64 = f.format_id.parse().with_context(|| format!("SABR: non-numeric itag {}", f.format_id))?;
    if !cli.quiet {
        out.stderr_ln(&format!("[sabr] Fetching format {} via SABR ...", f.format_id));
    }
    sabr::fetch_track(
        http,
        video_id,
        itag,
        dest,
        cli.quiet,
        cli.po_token.as_deref(),
        cli.pot_provider_url.as_deref(),
        out,
    )
    .await
    .with_context(|| format!("SABR download of format {}", f.format_id))?;
    Ok(())
}

fn renditions_first(r: &[extractor::hls::Rendition]) -> Option<&extractor::hls::Rendition> { r.first() }

async fn hls_fetch_for_format(
    http: &reqwest::Client,
    f: &extractor::types::Format,
    manifest_url: &str,
    dest: &std::path::Path,
    cli: &cli::Cli,
    out: &OutputSink,
) -> Result<()> {
    let rends = extractor::hls::fetch_master(http, manifest_url).await?;
    let want_itag: Option<u64> = f.format_id.parse().ok();
    let by_itag = want_itag.and_then(|it| rends.iter().find(|r| extractor::hls::itag_from_uri(&r.uri) == Some(it)));
    let pick = by_itag
        .or_else(|| {
            if f.has_video() && !f.has_audio() {
                extractor::hls::best_video(&rends)
            } else if f.has_audio() && !f.has_video() {
                // Audio-only target: never substitute a video rendition.
                extractor::hls::best_audio(&rends)
            } else {
                extractor::hls::best_video(&rends)
            }
        })
        .ok_or_else(|| anyhow::anyhow!("no HLS rendition matches format {}", f.format_id))?;
    if !cli.quiet {
        out.stderr_ln(&format!("[HLS] Fetching format {} via HLS rendition {} ...", f.format_id, pick.uri.chars().take(80).collect::<String>()));
    }
    extractor::hls::download_hls(http, &pick.uri.clone(), dest, cli.quiet, out).await?;
    Ok(())
}

async fn download_format(
    http: &reqwest::Client,
    f: &extractor::types::Format,
    dest: &std::path::Path,
    cli: &cli::Cli,
    video_id: &str,
    hls_manifest_url: Option<&str>,
    out: &Arc<OutputSink>,
) -> Result<()> {
    if !cli.quiet {
        let tag = if f.has_video() && !f.has_audio() { "vid" } else if !f.has_video() { "aud" } else { "dl" };
        out.stderr_ln(&format!("[{}] Downloading {} ...", tag, f.format_id));
    }
    if f.protocol == "m3u8_native" {
        if let Some(u) = &f.url {
            extractor::hls::download_hls(http, u, dest, cli.quiet, out).await
                .with_context(|| format!("HLS download of format {}", f.format_id))?;
            return Ok(());
        }
    }
    if let Some(url) = &f.url {
        let opts = downloader::DownloadOpts {
            concurrency: cli.concurrent_fragments,
            quiet: cli.quiet,
            cont: cli.continue_download,
            out: out.clone(),
        };
        match downloader::download(http, url, dest, f.content_length.or(f.filesize), &opts).await {
            Ok(_) => return Ok(()),
            Err(legacy_err) => {
                if !cli.no_warnings {
                    out.stderr_ln(&format!("\nWARNING: legacy download of format {} failed ({}); trying HLS/SABR fallback", f.format_id, legacy_err));
                }
                // clean partials so fallback starts fresh
                let _ = tokio::fs::remove_file(dest.with_extension(format!("{}.part", f.ext))).await;
                if let Some(manifest) = hls_manifest_url {
                    match hls_fetch_for_format(http, f, manifest, dest, cli, out).await {
                        Ok(()) => return Ok(()),
                        Err(he) => {
                            if !cli.no_warnings {
                                out.stderr_ln(&format!("WARNING: HLS fallback failed ({}); trying SABR", he));
                            }
                        }
                    }
                }
                if f.format_id.parse::<i64>().is_ok() {
                    return sabr_fetch(http, f, dest, cli, video_id, out).await;
                }
                return Err(legacy_err);
            }
        }
    }
    if let Some(manifest) = hls_manifest_url {
        if hls_fetch_for_format(http, f, manifest, dest, cli, out).await.is_ok() { return Ok(()); }
    }
    sabr_fetch(http, f, dest, cli, video_id, out).await
}

fn expand_output(cli: &cli::Cli, info: &VideoInfo) -> String {
    let tpl = cli.output.as_deref().unwrap_or(template::default_template());
    template::expand(tpl, info, cli.restrict_filenames)
}

fn replace_ext(name: &str, ext: &str) -> String {
    match name.rfind('.') {
        Some(i) if i > 0 && !name[i+1..].contains('/') => format!("{}.{}", &name[..i], ext),
        _ => format!("{}.{}", name, ext),
    }
}
fn strip_ext(name: &str) -> String {
    match name.rfind('.') {
        Some(i) if i > 0 && !name[i+1..].contains('/') => name[..i].to_string(),
        _ => name.to_string(),
    }
}

async fn write_info_json(info: &VideoInfo, dest: &std::path::Path) -> Result<()> {
    let p = PathBuf::from(format!("{}.info.json", strip_ext(&dest.to_string_lossy())));
    tokio::fs::write(p, serde_json::to_string_pretty(info)?).await?;
    Ok(())
}

/// Listing-mode output for a search input, served from flat entries.
/// Dump modes are yt-dlp-compatible compact JSON: `-j` prints one
/// compact line per entry, `-J` one compact playlist document (both
/// flags print both, entries first). Then --get-title/id/duration,
/// then --flat-playlist / -s tab-separated lines (id, title, uploader, duration).
fn print_search_listing(
    cli: &cli::Cli,
    req: &extractor::search::SearchRequest,
    entries: &[extractor::search::SearchEntry],
    out: &OutputSink,
) -> Result<()> {
    if cli.dump_json {
        for e in entries {
            out.stdout_ln(&serde_json::to_string(e)?);
        }
    }
    if cli.dump_single_json {
        let extractor_key = match req.kind {
            extractor::search::SearchKind::Youtube => "YoutubeSearch",
            extractor::search::SearchKind::Music => "YoutubeMusicSearch",
            extractor::search::SearchKind::Soundcloud => "SoundcloudSearch",
        };
        let playlist = serde_json::json!({
            "_type": "playlist",
            "id": format!("{}:{}", req.kind.id_prefix(), req.query),
            "title": req.query,
            "extractor": req.kind.extractor(),
            "extractor_key": extractor_key,
            "webpage_url": req.kind.results_url(&req.query),
            "epoch": extractor::yt_compat::now_secs(),
            "entries": entries,
        });
        out.stdout_ln(&serde_json::to_string(&playlist)?);
    }
    if cli.dump_json || cli.dump_single_json {
        return Ok(());
    }
    if cli.get_title || cli.get_id || cli.get_duration {
        for e in entries {
            if cli.get_title { out.stdout_ln(&e.title); }
            if cli.get_id { out.stdout_ln(&e.id); }
            if cli.get_duration { out.stdout_ln(&e.duration.unwrap_or(0).to_string()); }
        }
        return Ok(());
    }
    // --flat-playlist / --simulate: one TSV line per entry on stdout.
    if !cli.quiet {
        out.stderr_ln(&format!("[{}] {:?}: {} result(s)", req.kind.extractor(), req.query, entries.len()));
    }
    for e in entries {
        out.stdout_ln(&format!(
            "{}\t{}\t{}\t{}",
            e.id,
            e.title,
            e.uploader.as_deref().unwrap_or(""),
            e.duration.map(|d| d.to_string()).unwrap_or_default()
        ));
    }
    Ok(())
}

fn print_formats(info: &VideoInfo, out: &OutputSink) {
    out.stdout_ln(&format!("[{}] Available formats for {}:", info.extractor, info.id));
    out.stdout_ln(&format!(
        "{:<10} {:<6} {:<28} {:<12} {:<14} {:<10} tbr",
        "ID", "EXT", "RESOLUTION", "FPS", "VCODEC", "ACODEC"
    ));
    let mut fmts = info.formats.clone();
    fmts.sort_by(|a, b| {
        a.score_video().partial_cmp(&b.score_video()).unwrap_or(std::cmp::Ordering::Equal)
            .then(a.score_audio().partial_cmp(&b.score_audio()).unwrap_or(std::cmp::Ordering::Equal))
    });
    for f in &fmts {
        out.stdout_ln(&format!(
            "{:<10} {:<6} {:<28} {:<12} {:<14} {:<10} {}",
            f.format_id,
            f.ext,
            f.resolution(),
            f.fps.map(|x| x.to_string()).unwrap_or_default(),
            truncate(&f.vcodec, 13),
            truncate(&f.acodec, 9),
            f.tbr.or(f.abr).map(|t| format!("{:.0}k", t)).unwrap_or_default()
        ));
    }
}

fn truncate(s: &str, n: usize) -> String {
    if s.len() > n { format!("{}…", &s[..n-1]) } else { s.to_string() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn concurrent_execute_args_isolated() {
        let mut handles = Vec::new();
        for i in 0..16 {
            handles.push(std::thread::spawn(move || {
                for j in 0..10 {
                    match (i + j) % 5 {
                        0 => {
                            let r = execute_args(&["--version".into()]);
                            assert_eq!(r.exit_code, 0);
                            assert!(r.stdout.contains("rustube-dlp"));
                            assert!(r.stderr.is_empty());
                        }
                        1 => {
                            let r = execute_args(&["--help".into()]);
                            assert_eq!(r.exit_code, 0);
                            assert!(r.stdout.contains("--format"));
                            assert!(r.stdout.contains("--cache-dir"));
                            assert!(r.stderr.is_empty());
                        }
                        2 => {
                            let r = execute_args(&["--nonexistent-flag".into()]);
                            assert_ne!(r.exit_code, 0);
                            assert!(r.stdout.is_empty());
                            assert!(r.stderr.contains("unexpected argument"));
                        }
                        3 => {
                            let r = execute_args(&[]);
                            assert_eq!(r.exit_code, 1);
                            assert!(r.stdout.is_empty());
                            assert!(r.stderr.contains("no URL or search query given"));
                        }
                        _ => {
                            let token = format!("🎵🔥日本語-{}-{}", i, j);
                            let r = execute_args(&["--default-search".into(), token.clone(), "abc".into()]);
                            assert_eq!(r.exit_code, 1);
                            assert!(r.stdout.is_empty());
                            assert!(r.stderr.contains(&token), "missing token in stderr: {}", r.stderr);
                        }
                    }
                }
            }));
        }
        for h in handles {
            h.join().expect("worker thread panicked");
        }
    }
}

#[cfg(test)]
mod live_tests {
    /// Live network test (opt-in): cargo test -- --ignored
    #[tokio::test]
    #[ignore = "requires network"]
    async fn extract_hot_n_cold() {
        let mut builder = reqwest::Client::builder();
        builder = builder.cookie_store(true);
        let http = builder.build().unwrap();
        let opts = super::extractor::youtube::ExtractOpts {
            verbose: false,
            client_names: vec!["visionos".into()],
            po_token: None,
            proxy: None,
            cache_dir: None,
            no_cache_dir: false,
            out: super::output::OutputSink::stdio(),
        };
        let (info, client, _) = super::extractor::youtube::extract(&http, "ycQgsMqnmhs", false, &opts).await.unwrap();
        assert_eq!(client, "visionos");
        assert!(!info.title.is_empty());
        assert!(info.formats.iter().any(|f| f.format_id == "140"));
        assert!(info.formats.iter().all(|f| f.url.is_some()));
    }
}
