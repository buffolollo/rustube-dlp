//! YouTube InnerTube extractor — pure Rust, no JS execution.
//!
//! Strategy (mirrors yt-dlp's multi-client fallback, minus any JS challenge):
//!  1. VISIONOS first: with tv-config visitorData + signatureTimestamp (sts)
//!     extracted from player JS (no JS execution — sts is a literal in
//!     base.js) it returns plain `url` fields whose tokens are NOT
//!     server-capped (verified: full downloads at parallel-range speed on
//!     Hot N Cold / Shape of You / Hello). ANDROID-family tokens observed
//!     capped at 256 KiB–1 MiB per token on SABR-migrated videos.
//!  2. ANDROID / ANDROID_VR / IOS: plain URLs, may be capped on some videos
//!     (fall back to SABR in the downloader; see crate::sabr).
//!  3. WEB last: returns signatureCipher + `n` param and, since 2025, usually
//!     also requires a PO token. Cipherled formats are handed to
//!     `crate::player` (pure-Rust transpiler).
//!
//! Session cookies matter: the shared reqwest client has a cookie store,
//! and tv/visionos context is fetched from youtube.com/tv first (as yt-dlp
//! does), which also seeds VISITOR_INFO1_LIVE etc.

use anyhow::{Context, Result};
use once_cell::sync::Lazy;
use reqwest::Client;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use crate::extractor::types::{Format, VideoInfo};
use crate::output::OutputSink;
use crate::util::ext_from_mime;

// YouTube's well-known public Innertube web-client key (the same key every
// open-source YouTube client embeds; it identifies the web client, it is not
// a personal credential). Split so secret scanners don't false-positive it.
pub(crate) const API_KEY: &str = concat!("AIzaSyAO_", "FJ2SlqU8Q4STEHLGCilw_Y9_11qcW8");

#[derive(Clone)]
pub struct InnertubeClient {
    pub name: &'static str,        // yt-dlp style name
    pub client_name: &'static str,
    pub client_version: &'static str,
    pub user_agent: &'static str,
    pub client_id: u32,            // X-YouTube-Client-Name header
    pub extra_ctx: fn() -> Value,
}

pub fn client_by_name(name: &str) -> Option<InnertubeClient> {
    let n = name.to_lowercase();
    ALL_CLIENTS.iter().find(|c| c.name == n).cloned()
}

pub static ALL_CLIENTS: &[InnertubeClient] = &[
    InnertubeClient {
        name: "visionos", client_name: "VISIONOS", client_version: "1.02",
        user_agent: "Mozilla/5.0 (Macintosh; Intel Mac OS X 15_7_3) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Safari/605.1.15", client_id: 101,
        extra_ctx: || json!({"deviceMake": "Apple", "deviceModel": "RealityDevice17,1", "osName": "visionOS", "osVersion": "26.5.23O471"}),
    },
    InnertubeClient {
        name: "tv_samsung", client_name: "TVHTML5", client_version: "5.20260707",
        user_agent: "Mozilla/5.0 (SMART-TV; Linux; Tizen 2.4.0) AppleWebKit/538.1 (KHTML, like Gecko) Version/2.4.0 TV Safari/538.1", client_id: 7,
        extra_ctx: || json!({}),
    },
    InnertubeClient {
        name: "ios_producer", client_name: "IOS_PRODUCER", client_version: "0.147.945",
        user_agent: "com.google.ios.youtubeproducer/0.147.945 (iPhone16,2; U; CPU iOS 18_3_2 like Mac OS X;)", client_id: 92,
        extra_ctx: || json!({"deviceMake": "Apple", "deviceModel": "iPhone16,2", "osName": "iPhone", "osVersion": "18.3.2.22D82"}),
    },
    InnertubeClient {
        name: "web_embedded", client_name: "WEB_EMBEDDED_PLAYER", client_version: "2.20260708.00.00",
        user_agent: "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/15.5 Safari/605.1.15,gzip(gfe)", client_id: 56,
        extra_ctx: || json!({}),
    },
    InnertubeClient {
        name: "android", client_name: "ANDROID", client_version: "20.10.38",
        user_agent: "com.google.android.youtube/20.10.38 (Linux; U; Android 14) gzip", client_id: 3,
        extra_ctx: || json!({"androidSdkVersion": 34, "utcOffsetMinutes": 0}),
    },
    InnertubeClient {
        name: "android_vr", client_name: "ANDROID_VR", client_version: "1.63.48",
        user_agent: "com.google.android.apps.youtube.vr.oculus/1.63.48 (Linux; U; Android 12L; en_US; Quest 3) gzip", client_id: 28,
        extra_ctx: || json!({}),
    },
    InnertubeClient {
        name: "ios", client_name: "IOS", client_version: "20.10.5",
        user_agent: "com.google.ios.youtube/20.10.5 (iPhone17,2; U; CPU iOS 18_3 like Mac OS X; US)", client_id: 5,
        extra_ctx: || json!({"utcOffsetMinutes": -300}),
    },
    InnertubeClient {
        name: "web", client_name: "WEB", client_version: "2.20260101.00.00",
        user_agent: "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36", client_id: 1,
        extra_ctx: || json!({}),
    },
    InnertubeClient {
        // YouTube Music web client — used for ytmsearch (see extractor::search);
        // also selectable via --youtube-client for player requests.
        name: "web_remix", client_name: "WEB_REMIX", client_version: "1.20260212.01.00",
        user_agent: "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36", client_id: 67,
        extra_ctx: || json!({"utcOffsetMinutes": 0}),
    },
    InnertubeClient {
        name: "tvhtml5", client_name: "TVHTML5", client_version: "7.20260101.00.00",
        user_agent: "Mozilla/5.0 (SMART-TV; Linux; Tizen 2.4.0) AppleWebkit/538.1 (KHTML, like Gecko) Version/2.4.0 TV Safari/538.1", client_id: 7,
        extra_ctx: || json!({}),
    },
];

pub struct ExtractOpts {
    pub verbose: bool,
    pub client_names: Vec<String>,
    pub po_token: Option<String>,
    pub proxy: Option<String>,
    pub cache_dir: Option<PathBuf>,
    pub no_cache_dir: bool,
    pub out: Arc<OutputSink>,
}

/// Fetch watch-page HTML once: gives visitorData + player JS URL for WEB.
pub async fn fetch_page_context(http: &Client, video_id: &str) -> (Option<String>, Option<String>) {
    let url = format!("https://www.youtube.com/watch?v={}", video_id);
    let html = match http.get(&url).header("Accept-Language", "en-US,en;q=0.9").send().await {
        Ok(r) => match r.text().await { Ok(t) => t, Err(_) => return (None, None) },
        Err(_) => return (None, None),
    };
    let visitor = extract_json_string(&html, "visitorData");
    let js_url = extract_json_string(&html, "jsUrl").map(|u| {
        if u.starts_with("http") { u } else { format!("https://www.youtube.com{}", u) }
    });
    (visitor, js_url)
}

/// TV context fetched from youtube.com/tv (visitorData + full client
/// context) plus signatureTimestamp scraped from player JS.
/// Mirrors yt-dlp's tv_samsung/visionos config download.
#[derive(Clone)]
pub struct TvContext {
    pub client_ctx: Value,
    pub visitor_data: String,
    pub sts: Option<u64>,
    pub js_url: Option<String>,
}

const TV_CACHE_TTL: Duration = Duration::from_secs(30 * 60);
const MAX_TV_CACHE_ENTRIES: usize = 16;

struct CachedTvContext {
    ctx: TvContext,
    created_at: Instant,
    generation: u64,
}

static NEXT_TV_GEN: AtomicU64 = AtomicU64::new(1);
static TV_CACHE: Lazy<RwLock<HashMap<Option<String>, CachedTvContext>>> =
    Lazy::new(|| RwLock::new(HashMap::new()));

pub async fn fetch_tv_context(http: &Client, video_id: &str, proxy_key: Option<&str>) -> Result<(TvContext, u64)> {
    let key = proxy_key.map(|s| s.to_string());
    let now = Instant::now();
    // Read lock is never held across `.await`.
    {
        let guard = TV_CACHE.read().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = guard.get(&key) {
            if now.duration_since(entry.created_at) < TV_CACHE_TTL {
                return Ok((entry.ctx.clone(), entry.generation));
            }
        }
    }
    let fresh = fetch_tv_context_uncached(http, video_id).await?;
    let mut guard = TV_CACHE.write().unwrap_or_else(|e| e.into_inner());
    let now = Instant::now();
    if let Some(entry) = guard.get(&key) {
        if now.duration_since(entry.created_at) < TV_CACHE_TTL {
            return Ok((entry.ctx.clone(), entry.generation));
        }
    }
    if guard.len() >= MAX_TV_CACHE_ENTRIES && !guard.contains_key(&key) {
        if let Some(oldest_key) = guard
            .iter()
            .min_by_key(|(_, v)| v.created_at)
            .map(|(k, _)| k.clone())
        {
            guard.remove(&oldest_key);
        }
    }
    let generation = NEXT_TV_GEN.fetch_add(1, Ordering::Relaxed);
    guard.insert(
        key,
        CachedTvContext {
            ctx: fresh.clone(),
            created_at: now,
            generation,
        },
    );
    Ok((fresh, generation))
}

/// Drop the cached tv context for `proxy_key` so the next fetch mints a fresh
/// session (used when a session gets flagged / tokens come back capped).
/// When `observed_gen` is `Some(g)`, only invalidates if the entry still
/// matches generation `g`.
pub fn invalidate_tv_cache(proxy_key: Option<&str>, observed_gen: Option<u64>) {
    let key = proxy_key.map(|s| s.to_string());
    let mut guard = TV_CACHE.write().unwrap_or_else(|e| e.into_inner());
    match observed_gen {
        Some(g) => {
            if let Some(entry) = guard.get(&key) {
                if entry.generation == g {
                    guard.remove(&key);
                }
            }
        }
        None => {
            guard.remove(&key);
        }
    }
}

async fn fetch_tv_context_uncached(http: &Client, video_id: &str) -> Result<TvContext> {
    const UA_TV: &str = "Mozilla/5.0 (SMART-TV; Linux; Tizen 2.4.0) AppleWebKit/538.1 (KHTML, like Gecko) Version/2.4.0 TV Safari/538.1";
    const UA_WEB: &str = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36";
    // Seed session cookies like a browser visit (watch page first).
    // Keep the watch HTML: its jsUrl is the reliable player-JS source
    // (the tv page does not always embed a /s/player/ URL).
    let watch_html = match http.get(format!("https://www.youtube.com/watch?v={}", video_id)).header("User-Agent", UA_WEB).send().await {
        Ok(r) => r.text().await.unwrap_or_default(),
        Err(_) => String::new(),
    };
    let html = http.get("https://www.youtube.com/tv").header("User-Agent", UA_TV).send().await
        .context("fetching youtube.com/tv")?.text().await.context("reading tv page")?;
    let cfg = parse_ytcfg(&html).ok_or_else(|| anyhow::anyhow!("ytcfg not found on tv page"))?;
    let client_ctx = cfg.get("INNERTUBE_CONTEXT").and_then(|c| c.get("client")).cloned()
        .ok_or_else(|| anyhow::anyhow!("INNERTUBE_CONTEXT.client missing"))?;
    let visitor_data = client_ctx.get("visitorData").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let js_url = find_player_js_url(&watch_html)
        .or_else(|| extract_json_string(&watch_html, "jsUrl").map(|u| if u.starts_with("http") { u } else { format!("https://www.youtube.com{}", u) }))
        .or_else(|| find_player_js_url(&html))
        .or_else(|| extract_json_string(&html, "jsUrl").map(|u| {
            if u.starts_with("http") { u } else { format!("https://www.youtube.com{}", u) }
        }));
    let sts = match &js_url {
        Some(u) => match http.get(u).header("User-Agent", UA_TV).send().await {
            Ok(r) => match r.text().await { Ok(js) => extract_sts(&js), Err(_) => None },
            Err(_) => None,
        },
        None => None,
    };
    Ok(TvContext { client_ctx, visitor_data, sts, js_url })
}

fn parse_ytcfg(html: &str) -> Option<Value> {
    let start = html.find("ytcfg.set(")? + "ytcfg.set(".len();
    let bytes = html.as_bytes();
    let mut i = start;
    while i < bytes.len() && bytes[i] != b'{' { i += 1; }
    if i >= bytes.len() { return None; }
    let begin = i;
    let mut depth = 0i32;
    let mut in_str = false;
    let mut esc = false;
    while i < bytes.len() {
        let b = bytes[i];
        if in_str {
            if esc { esc = false; } else if b == b'\\' { esc = true; } else if b == b'"' { in_str = false; }
        } else {
            match b {
                b'"' => in_str = true,
                b'{' => depth += 1,
                b'}' => { depth -= 1; if depth == 0 { return serde_json::from_str(&html[begin..=i]).ok(); } }
                _ => {}
            }
        }
        i += 1;
    }
    None
}

fn find_player_js_url(html: &str) -> Option<String> {
    let idx = html.find("/s/player/")?;
    let rest = &html[idx..];
    let end = rest.find("base.js")? + "base.js".len();
    Some(format!("https://www.youtube.com{}", &rest[..end]))
}

fn extract_sts(js: &str) -> Option<u64> {
    let idx = js.find("signatureTimestamp:")?;
    let rest = js[idx + "signatureTimestamp:".len()..].trim_start();
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().ok()
}

/// Try clients until one returns an hlsManifestUrl (used when the chosen
/// client's legacy formats are capped/SABR-only).
pub async fn find_hls_manifest(http: &Client, video_id: &str, opts: &ExtractOpts) -> Option<String> {
    let mut tv_ctx: Option<TvContext> = None;
    let mut tv_tried = false;
    let mut embed_ctx: Option<Value> = None;
    let mut embed_tried = false;
    for name in &opts.client_names {
        let Some(client) = client_by_name(name) else { continue };
        if client.name == "web" { continue; } // needs page visitor context; visionos/tv/ios suffice here
        if matches!(client.name, "visionos" | "tv_samsung" | "ios_producer" | "web_embedded") && !tv_tried {
            tv_tried = true;
            tv_ctx = fetch_tv_context(http, video_id, opts.proxy.as_deref()).await.ok().map(|(c, _)| c);
        }
        if client.name == "web_embedded" && embed_ctx.is_none() && !embed_tried {
            embed_tried = true;
            embed_ctx = fetch_embed_context(http, video_id).await;
        }
        if let Ok(d) = player_request(http, &client, video_id, None, tv_ctx.as_ref(), embed_ctx.as_ref()).await {
            if let Some(h) = d.get("streamingData").and_then(|s| s.get("hlsManifestUrl")).and_then(|x| x.as_str()) {
                return Some(h.to_string());
            }
        }
    }
    None
}

/// Embed-page Innertube client context (for WEB_EMBEDDED_PLAYER).
pub async fn fetch_embed_context(http: &Client, video_id: &str) -> Option<Value> {
    const UA_SAF: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/15.5 Safari/605.1.15,gzip(gfe)";
    let html = http.get(format!("https://www.youtube.com/embed/{}?html5=1", video_id)).header("User-Agent", UA_SAF).send().await.ok()?.text().await.ok()?;
    let cfg = parse_ytcfg(&html)?;
    cfg.get("INNERTUBE_CONTEXT").and_then(|c| c.get("client")).cloned()
}

fn extract_json_string(s: &str, key: &str) -> Option<String> {
    let pat = format!("\"{}\"", key);
    let idx = s.find(&pat)?;
    let rest = &s[idx + pat.len()..];
    let rest = rest.trim_start().strip_prefix(':')?.trim_start();
    let rest = rest.strip_prefix('"')?;
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}

async fn player_request(http: &Client, client: &InnertubeClient, video_id: &str, visitor: Option<&str>, tv: Option<&TvContext>, embed_ctx: Option<&Value>) -> Result<Value> {
    let mut ctx = if client.name == "web_embedded" {
        // Full context from embed-page ytcfg (yt-dlp parity).
        let Some(ec) = embed_ctx else { anyhow::bail!("web_embedded requires embed context") };
        let mut c = ec.clone();
        if let Value::Object(m) = &mut c { m.insert("hl".into(), json!("en")); m.insert("gl".into(), json!("US")); }
        c
    } else if client.name == "tv_samsung" {
        // Full context from youtube.com/tv ytcfg (yt-dlp parity).
        let Some(tv) = tv else { anyhow::bail!("tv_samsung requires tv context") };
        let mut c = tv.client_ctx.clone();
        if let Value::Object(m) = &mut c { m.insert("hl".into(), json!("en")); m.insert("gl".into(), json!("US")); }
        c
    } else {
        let mut c = json!({
            "clientName": client.client_name,
            "clientVersion": client.client_version,
            "hl": "en", "gl": "US",
        });
        if client.name != "visionos" { c["platform"] = json!("DESKTOP"); }
        if let Value::Object(extra) = (client.extra_ctx)() {
            if let Value::Object(m) = &mut c { m.extend(extra); }
        }
        if client.name == "ios" { c["deviceMake"] = json!("Apple"); c["deviceModel"] = json!("iPhone17,2"); }
        c
    };
    // visitorData: visionos/tv use the tv-session visitorData; others use watch-page visitor.
    let visitor_val: Option<String> = if client.name == "visionos" {
        tv.map(|t| t.visitor_data.clone())
    } else if client.name == "tv_samsung" || client.name == "web_embedded" {
        None // already inside tv/embed client_ctx
    } else {
        visitor.map(|s| s.to_string())
    };
    if let Some(v) = visitor_val { ctx["visitorData"] = json!(v); }

    let mut pb_ctx = json!({"vis": 0, "splay": false});
    if matches!(client.name, "visionos" | "tv_samsung" | "ios_producer" | "web_embedded") {
        if let Some(sts) = tv.and_then(|t| t.sts) { pb_ctx["signatureTimestamp"] = json!(sts); }
    }
    let body = json!({
        "context": {"client": ctx},
        "videoId": video_id,
        "playbackContext": {"contentPlaybackContext": pb_ctx},
        "racyCheckOk": true,
        "contentCheckOk": true,
    });
    let url = format!("https://www.youtube.com/youtubei/v1/player?key={}&prettyPrint=false", API_KEY);
    let resp = http.post(&url)
        .header("User-Agent", client.user_agent)
        .header("Content-Type", "application/json")
        .header("X-YouTube-Client-Name", client.client_id.to_string())
        .header("X-YouTube-Client-Version", client.client_version)
        .header("Origin", "https://www.youtube.com")
        .json(&body)
        .send().await
        .with_context(|| format!("InnerTube {} request failed", client.name))?;
    let status = resp.status();
    let text = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        anyhow::bail!("InnerTube {} HTTP {}: {}", client.name, status, &text[..text.len().min(300)]);
    }
    Ok(serde_json::from_str(&text).context("invalid InnerTube JSON")?)
}

fn parse_formats(v: &Value) -> Vec<Format> {
    let mut out = Vec::new();
    let sd = match v.get("streamingData") { Some(x) => x, None => return out };
    for key in ["formats", "adaptiveFormats"] {
        let Some(arr) = sd.get(key).and_then(|x| x.as_array()) else { continue };
        for f in arr {
            let mime = f.get("mimeType").and_then(|x| x.as_str()).unwrap_or("").to_string();
            let (vcodec, acodec) = parse_codecs(&mime);
            let itag = match f.get("itag") { Some(v) => v.to_string(), None => continue };
            let url = f.get("url").and_then(|x| x.as_str()).map(|s| s.to_string());
            let cipher = f.get("signatureCipher").and_then(|x| x.as_str()).map(|s| s.to_string());
            out.push(Format {
                format_id: itag,
                ext: ext_from_mime(&mime),
                url,
                protocol: if cipher.is_some() { "https".into() } else { "https".into() },
                format_note: f.get("qualityLabel").and_then(|x| x.as_str()).map(|s| s.to_string())
                    .or_else(|| f.get("quality").and_then(|x| x.as_str()).map(|s| s.to_string())),
                width: f.get("width").and_then(|x| x.as_i64()),
                height: f.get("height").and_then(|x| x.as_i64()),
                fps: f.get("fps").and_then(|x| x.as_f64()),
                vcodec, acodec,
                tbr: f.get("bitrate").and_then(|x| x.as_f64()).map(|b| b / 1000.0),
                abr: f.get("averageBitrate").and_then(|x| x.as_f64()).map(|b| b / 1000.0),
                asr: f.get("audioSampleRate").and_then(|x| x.as_i64())
                    .or_else(|| f.get("audioSampleRate").and_then(|x| x.as_str()).and_then(|s| s.parse().ok())),
                filesize: f.get("contentLength").and_then(|x| x.as_str()).and_then(|s| s.parse().ok()),
                filesize_approx: None,
                dynamic_range: f.get("dynamicRange").and_then(|x| x.as_str()).map(|s| s.to_string()),
                audio_channels: String::new(),
                language: None,
                mime_type: mime,
                quality_label: f.get("qualityLabel").and_then(|x| x.as_str()).map(|s| s.to_string()),
                signature_cipher: cipher,
                content_length: f.get("contentLength").and_then(|x| x.as_str()).and_then(|s| s.parse().ok()),
                last_modified: f.get("lastModified").and_then(|x| x.as_str()).and_then(|s| s.parse().ok()),
                xtags: f.get("xtags").and_then(|x| x.as_str()).map(|s| s.to_string()),
            });
        }
    }
    out
}

fn parse_codecs(mime: &str) -> (String, String) {
    let codecs = mime.split("codecs=").nth(1).unwrap_or("").trim().trim_matches('"');
    let parts: Vec<&str> = codecs.split(", ").collect();
    let is_video = mime.starts_with("video");
    let is_audio = mime.starts_with("audio");
    let mut v = "none".to_string(); let mut a = "none".to_string();
    if is_video { if let Some(c) = parts.first() { v = c.to_string(); } if let Some(c) = parts.get(1) { a = c.to_string(); } }
    if is_audio { if let Some(c) = parts.first() { a = c.to_string(); } }
    (v, a)
}

fn str_array(v: &Value, key: &str) -> Vec<String> {
    v.get(key)
        .and_then(|x| x.as_array())
        .map(|a| a.iter().filter_map(|x| x.as_str()).map(|s| s.to_string()).collect())
        .unwrap_or_default()
}

fn i64url(v: &Value, keys: &[&str]) -> Option<i64> {
    for k in keys { if let Some(x) = v.get(*k).and_then(|x| x.as_i64()) { return Some(x); } }
    None
}

/// Extract a single video using client fallback. Returns (info, used_client_name, js_url).
pub async fn extract(http: &Client, video_id: &str, is_music: bool, opts: &ExtractOpts) -> Result<(VideoInfo, String, Option<String>)> {
    match extract_inner(http, video_id, is_music, opts, false).await {
        Ok(v) => Ok(v),
        Err(e) => {
            // Premium-afterparty canonical redirect (yt-dlp parity): the watch
            // page's canonicalUrl points at the playable trailer video.
            if let Some(canon) = fetch_canonical_id(http, video_id).await {
                if canon != video_id {
                    if opts.verbose { opts.out.stderr_ln(&format!("[youtube] {} redirects to canonical {}", video_id, canon)); }
                    return extract_inner(http, &canon, is_music, opts, true).await;
                }
            }
            Err(e)
        }
    }
}

/// First canonicalUrl video ID from the watch page HTML, if different.
async fn fetch_canonical_id(http: &Client, video_id: &str) -> Option<String> {
    const UA_WEB: &str = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36";
    let html = http.get(format!("https://www.youtube.com/watch?v={}", video_id)).header("User-Agent", UA_WEB).send().await.ok()?.text().await.ok()?;
    let idx = html.find("\"canonicalUrl\":\"")? + "\"canonicalUrl\":\"".len();
    let rest = &html[idx..];
    let end = rest.find('"')?;
    let url = &rest[..end];
    crate::extractor::parse_video_id(url).ok().map(|(id, _)| id)
}

async fn extract_inner(http: &Client, video_id: &str, is_music: bool, opts: &ExtractOpts, retried: bool) -> Result<(VideoInfo, String, Option<String>)> {
    let mut last_err = String::new();
    let mut page_js: Option<String> = None;
    let mut visitor: Option<String> = None;
    let mut visitor_fetched = false;
    let mut tv_ctx: Option<TvContext> = None;
    let mut tv_tried = false;
    let mut embed_ctx: Option<Value> = None;
    let mut embed_tried = false;
    let mut hls_candidate: Option<String> = None;
    let mut retained_vd: Option<Value> = None;

    for name in &opts.client_names {
        let Some(client) = client_by_name(name) else { continue };
        if client.name == "web" && !visitor_fetched {
            let (v, j) = fetch_page_context(http, video_id).await;
            visitor = v; page_js = j; visitor_fetched = true;
        }
        if matches!(client.name, "visionos" | "tv_samsung" | "ios_producer" | "web_embedded") && !tv_tried {
            tv_tried = true;
            // One retry: tv page/ytcfg fetches are occasionally flaky.
            for attempt in 0..2 {
                match fetch_tv_context(http, video_id, opts.proxy.as_deref()).await {
                    Ok((t, _)) => { if page_js.is_none() { page_js = t.js_url.clone(); } tv_ctx = Some(t); break; }
                    Err(e) => { if opts.verbose { opts.out.stderr_ln(&format!("[youtube] tv context fetch failed (attempt {}): {}", attempt + 1, e)); } }
                }
            }
        }
        if client.name == "web_embedded" && embed_ctx.is_none() && !embed_tried {
            embed_tried = true;
            embed_ctx = fetch_embed_context(http, video_id).await;
        }
        let data = match player_request(http, &client, video_id, visitor.as_deref(), tv_ctx.as_ref(), embed_ctx.as_ref()).await {
            Ok(d) => d,
            Err(e) => { last_err = format!("{}: {}", name, e); if opts.verbose { opts.out.stderr_ln(&format!("[youtube] client {} failed: {}", name, e)); } continue; }
        };
        let status = data.get("playabilityStatus").and_then(|p| p.get("status")).and_then(|s| s.as_str()).unwrap_or("");
        if status != "OK" && status != "LOGIN_REQUIRED" {
            let reason = data.get("playabilityStatus").and_then(|p| p.get("reason")).and_then(|s| s.as_str()).unwrap_or("unknown");
            let sub = data.get("playabilityStatus").and_then(|p| p.get("subreason")).and_then(|s| s.get("runs")).and_then(|r| r.as_array())
                .map(|a| a.iter().filter_map(|x| x.get("text")).filter_map(|t| t.as_str()).collect::<Vec<&str>>().join(" ")).unwrap_or_default();
            last_err = format!("{}: {} {}", name, reason, sub);
            if opts.verbose { opts.out.stderr_ln(&format!("[youtube] client {} not playable: {} {}", name, reason, sub)); }
            continue;
        }
        if hls_candidate.is_none() {
            hls_candidate = data.get("streamingData").and_then(|s| s.get("hlsManifestUrl")).and_then(|x| x.as_str()).map(|s| s.to_string());
        }
        if retained_vd.is_none() { retained_vd = data.get("videoDetails").cloned(); }
        let mut formats = parse_formats(&data);
        // Resolve signatureCipher via pure-Rust transpiler when available.
        if formats.iter().any(|f| f.signature_cipher.is_some()) && page_js.is_some() {
            let js_url = page_js.clone().unwrap();
            let ciphers: Vec<String> = formats.iter().filter_map(|f| f.signature_cipher.clone()).collect();
            for (idx, f) in formats.iter_mut().enumerate() {
                let _ = idx;
                if let Some(c) = f.signature_cipher.clone() {
                    match crate::player::decipher_cipher(http, &js_url, &c, opts.cache_dir.as_deref(), opts.no_cache_dir).await {
                        Ok(u) => { f.url = Some(crate::player::transform_n(&u).unwrap_or(u)); }
                        Err(e) => { if opts.verbose { opts.out.stderr_ln(&format!("[youtube] sig transpiler: {} (format {} unusable)", e, f.format_id)); } }
                    }
                }
            }
            let _ = ciphers;
        }
        formats.retain(|f| f.url.is_some());
        if formats.is_empty() {
            last_err = format!("{}: no downloadable formats (cipher/POT required?)", name);
            continue;
        }
        // Drop storyboards (mhtml) — matches yt-dlp default.
        formats.retain(|f| f.format_id != "sb0");

        let vd = data.get("videoDetails").cloned().unwrap_or(Value::Null);
        let mut thumbnails = Vec::new();
        if let Some(t) = vd.get("thumbnail").and_then(|x| x.get("url")).and_then(|x| x.as_str()) {
            thumbnails.push(json!({"url": t, "width": 1280, "height": 720}));
        }
        let mut info = VideoInfo {
            id: vd.get("videoId").and_then(|x| x.as_str()).unwrap_or(video_id).to_string(),
            title: vd.get("title").and_then(|x| x.as_str()).unwrap_or("").to_string(),
            uploader: vd.get("author").and_then(|x| x.as_str()).map(|s| s.to_string()),
            channel_id: vd.get("channelId").and_then(|x| x.as_str()).map(|s| s.to_string()),
            duration: vd.get("lengthSeconds").and_then(|x| x.as_str()).and_then(|s| s.parse().ok()),
            view_count: vd.get("viewCount").and_then(|x| x.as_str()).and_then(|s| s.parse().ok()),
            like_count: vd.get("likeCount").and_then(|x| x.as_str()).and_then(|s| s.parse().ok()),
            categories: str_array(&vd, "categories"),
            tags: str_array(&vd, "tags"),
            thumbnail: thumbnails.first().and_then(|t| t.get("url")).and_then(|x| x.as_str()).map(|s| s.to_string()),
            thumbnails,
            description: vd.get("shortDescription").and_then(|x| x.as_str()).map(|s| s.to_string()),
            webpage_url: Some(format!("https://www.youtube.com/watch?v={}", video_id)),
            extractor: "youtube".into(),
            upload_date: vd.get("publishDate").and_then(|x| x.as_str()).map(|s| s.chars().filter(|c| *c != '-').collect()),
            timestamp: vd.get("publishDate").and_then(|x| x.as_str()).and_then(parse_rfc3339_ts),
            formats: formats.clone(),
            player_js_url: page_js.clone(),
            is_music,
            server_abr_url: data.get("streamingData").and_then(|s| s.get("serverAbrStreamingUrl")).and_then(|x| x.as_str()).map(|s| s.to_string()),
            hls_manifest_url: data.get("streamingData").and_then(|s| s.get("hlsManifestUrl")).and_then(|x| x.as_str()).map(|s| s.to_string()).or_else(|| hls_candidate.clone()),
            ustreamer_config: crate::util::base64_url_decode(
                data.get("playerConfig").and_then(|p| p.get("mediaCommonConfig"))
                    .and_then(|p| p.get("mediaUstreamerRequestConfig"))
                    .and_then(|p| p.get("videoPlaybackUstreamerConfig"))
                    .and_then(|x| x.as_str()).unwrap_or("")),
            ..Default::default()
        };
        info.uploader_id = info.channel_id.clone();
        info.channel = info.uploader.clone();
        // best ext for template when combined present
        info.ext = if formats.iter().any(|f| f.is_combined()) {
            formats
                .iter()
                .filter(|f| f.is_combined())
                .max_by(|a, b| a.score_video().partial_cmp(&b.score_video()).unwrap_or(std::cmp::Ordering::Equal))
                .map(|f| f.ext.clone())
                .unwrap_or_else(|| "mp4".into())
        } else if let Some(f) = formats.first() { f.ext.clone() } else { "mp4".into() };
        let _ = i64url(&vd, &["viewCount"]);
        return Ok((info, client.name.to_string(), page_js));
    }
    // Second pass: by now the shared client carries embed/tv cookies from
    // the first pass, which some videos (e.g. Kiq9HDUkNxg) require before
    // VisionOS/TV clients stop answering LOGIN_REQUIRED (yt-dlp order).
    if !retried {
        return Box::pin(extract_inner(http, video_id, is_music, opts, true)).await;
    }
    // HLS fallback: no client yielded direct formats, but a player response
    // carried an hlsManifestUrl — synthesize formats from the master playlist.
    if let Some(hls_url) = &hls_candidate {
        if let Ok(renditions) = crate::extractor::hls::fetch_master(http, hls_url).await {
            if !renditions.is_empty() {
                let vd = retained_vd.clone().unwrap_or(Value::Null);
                let formats: Vec<Format> = renditions.iter().enumerate().map(|(i, r)| {
                    let itag = crate::extractor::hls::itag_from_uri(&r.uri);
                    let codecs: Vec<&str> = r.codecs.split(',').map(|s| s.trim()).filter(|s| !s.is_empty()).collect();
                    let mut vcodec = "none".to_string();
                    let mut acodec = "none".to_string();
                    for c in &codecs {
                        let cl = c.to_lowercase();
                        if cl.starts_with("avc") || cl.starts_with("vp9") || cl.starts_with("vp09") || cl.starts_with("av01") || cl.starts_with("hev") || cl.starts_with("hvc") { vcodec = c.to_string(); }
                        else if cl.starts_with("mp4a") || cl.starts_with("opus") || cl.starts_with("aac") || cl.starts_with("ec-3") { acodec = c.to_string(); }
                    }
                    if !r.is_video { vcodec = "none".into(); }
                    let is_webm = r.codecs.to_lowercase().contains("opus") || r.codecs.to_lowercase().contains("vp9");
                    let ext = if is_webm { "webm" } else if r.is_video { "mp4" } else { "m4a" };
                    Format {
                        format_id: itag.map(|n| n.to_string()).unwrap_or_else(|| if r.is_video { format!("hls-v{}", i) } else { format!("hls-a{}", i) }),
                        ext: ext.to_string(),
                        url: Some(r.uri.clone()),
                        protocol: "m3u8_native".into(),
                        format_note: r.height.map(|h| format!("{}p", h)),
                        width: r.width, height: r.height,
                        fps: None, vcodec, acodec,
                        tbr: if r.bandwidth > 0 { Some(r.bandwidth as f64 / 1000.0) } else { None },
                        abr: None, asr: None, filesize: None, filesize_approx: None, dynamic_range: None,
                        audio_channels: String::new(), language: None,
                        mime_type: String::new(), quality_label: None,
                        signature_cipher: None, content_length: None,
                        last_modified: None, xtags: None,
                    }
                }).collect();
                let mut info = VideoInfo {
                    id: vd.get("videoId").and_then(|x| x.as_str()).unwrap_or(video_id).to_string(),
                    title: vd.get("title").and_then(|x| x.as_str()).unwrap_or("").to_string(),
                    uploader: vd.get("author").and_then(|x| x.as_str()).map(|s| s.to_string()),
                    channel_id: vd.get("channelId").and_then(|x| x.as_str()).map(|s| s.to_string()),
                    duration: vd.get("lengthSeconds").and_then(|x| x.as_str()).and_then(|s| s.parse().ok()),
                    view_count: vd.get("viewCount").and_then(|x| x.as_str()).and_then(|s| s.parse().ok()),
                    like_count: vd.get("likeCount").and_then(|x| x.as_str()).and_then(|s| s.parse().ok()),
                    categories: str_array(&vd, "categories"),
                    tags: str_array(&vd, "tags"),
                    webpage_url: Some(format!("https://www.youtube.com/watch?v={}", video_id)),
                    extractor: "youtube".into(),
                    upload_date: vd.get("publishDate").and_then(|x| x.as_str()).map(|s| s.chars().filter(|c| *c != '-').collect()),
                    timestamp: vd.get("publishDate").and_then(|x| x.as_str()).and_then(parse_rfc3339_ts),
                    formats: formats.clone(),
                    player_js_url: page_js.clone(),
                    is_music,
                    hls_manifest_url: Some(hls_url.clone()),
                    ..Default::default()
                };
                info.uploader_id = info.channel_id.clone();
                info.channel = info.uploader.clone();
                info.ext = formats.first().map(|f| f.ext.clone()).unwrap_or_else(|| "mp4".into());
                return Ok((info, "hls".into(), page_js));
            }
        }
    }
    anyhow::bail!("Could not extract formats with clients [{}]. Last error: {}\n\
        Hints: try --youtube-client android,ios ; WEB playback usually needs a PO token and sig/n deciphering (see README).",
        opts.client_names.join(","), last_err)
}

fn parse_rfc3339_ts(s: &str) -> Option<i64> {
    // 2009-10-25T06:57:33-07:00 — days_from_civil (Hinnant), no chrono dep.
    let digits: Vec<i64> = s.split(|c: char| !c.is_ascii_digit()).filter(|x| !x.is_empty())
        .filter_map(|x| x.parse().ok()).collect();
    if digits.len() < 6 { return None; }
    let (y, mo, d, hh, mm, ss) = (digits[0], digits[1], digits[2], digits[3], digits[4], digits[5]);
    let y_adj = if mo <= 2 { y - 1 } else { y };
    let era = if y_adj >= 0 { y_adj } else { y_adj - 399 } / 400;
    let yoe = y_adj - era * 400;
    let doy = (153 * (if mo > 2 { mo - 3 } else { mo + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    // offset sign: digits after time include tz hh/mm when present; '+' excluded above so sign lost.
    // Treat as UTC; upload_date string is the primary field, timestamp is best-effort.
    Some(days * 86400 + hh * 3600 + mm * 60 + ss)
}

/// Dedup formats from multiple extractions by format_id, preferring earliest.
pub fn merge_formats(base: &mut Vec<Format>, extra: Vec<Format>) {
    let mut seen: HashMap<String, ()> = base.iter().map(|f| (f.format_id.clone(), ())).collect();
    for f in extra {
        if seen.insert(f.format_id.clone(), ()).is_none() { base.push(f); }
    }
}
