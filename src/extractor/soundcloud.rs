//! SoundCloud track extractor (URLs only, no search).
//!
//! Fetches the public SoundCloud page, reads the embedded
//! `window.__sc_hydration` JSON (same data the web player uses), and resolves
//! each media transcoding through api-v2.soundcloud.com with the page's
//! `apiClient.id` and the track's `track_authorization` token.
//!
//! No JS is executed: the hydration array is plain JSON, and transcoding
//! responses give either an HLS playlist URL (handled by `extractor::hls`)
//! or a progressive stream URL (handled by `downloader`).

use anyhow::{Context, Result, bail};
use percent_encoding::percent_decode_str;
use regex::Regex;
use serde_json::{Value, json};
use std::cmp::Ordering;
use std::collections::HashSet;
use std::sync::OnceLock;
use std::time::Duration;
use url::Url;

use crate::extractor::search::{ALL_CAP_PAGES, SearchEntry, SearchKind};
use crate::extractor::types::{Format, VideoInfo};
use crate::output::OutputSink;

pub fn is_soundcloud_url(input: &str) -> bool {
    let s = input.trim();
    if s.is_empty() || s.chars().any(char::is_whitespace) {
        return false;
    }
    let candidate = if s.contains("://") {
        s.to_string()
    } else if s.to_ascii_lowercase().starts_with("soundcloud.com/")
        || s.to_ascii_lowercase().contains(".soundcloud.com/")
    {
        format!("https://{}", s)
    } else {
        return false;
    };
    let Ok(u) = Url::parse(&candidate) else { return false };
    let scheme = u.scheme().to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return false;
    }
    let host = u.host_str().unwrap_or("").trim_end_matches('.').to_ascii_lowercase();
    host == "soundcloud.com" || host.ends_with(".soundcloud.com")
}

/// Canonicalize an accepted SoundCloud URL for fetching: add https if needed,
/// keep the path (which may carry a private secret token), drop query/fragment
/// tracking noise (`si`, `utm_*`, ...).
pub fn normalize_url(input: &str) -> Result<String> {
    let s = input.trim();
    if !is_soundcloud_url(s) {
        bail!("Unsupported SoundCloud URL: {}", input);
    }
    let candidate = if s.contains("://") {
        s.to_string()
    } else {
        format!("https://{}", s)
    };
    let mut u = Url::parse(&candidate).context("invalid SoundCloud URL")?;
    u.set_query(None);
    u.set_fragment(None);
    Ok(u.to_string())
}

/// Extract metadata + formats for one SoundCloud track URL.
pub async fn extract(http: &reqwest::Client, input_url: &str) -> Result<VideoInfo> {
    let url = normalize_url(input_url)?;
    let parsed = Url::parse(&url).context("invalid SoundCloud URL")?;
    if let Some(track_id) = api_track_id(&parsed) {
        return extract_api_track(http, &track_id, &url).await;
    }
    let resp = http
        .get(&url)
        .header("Accept", "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8")
        .header("Accept-Language", "en-US,en;q=0.9")
        .timeout(Duration::from_secs(30))
        .send()
        .await
        .with_context(|| format!("fetching SoundCloud page {}", url))?;
    let status = resp.status();
    let final_url = resp.url().to_string();
    let html = resp.text().await.context("reading SoundCloud page")?;
    if !status.is_success() {
        bail!("SoundCloud HTTP {} for {}", status.as_u16(), url);
    }

    let entry = parse_hydration(&html)
        .with_context(|| format!("parsing SoundCloud page {}", url))?;
    let sound = match find_hydratable(&entry, "sound") {
        Some(s) => s,
        None => {
            if find_hydratable(&entry, "playlist").is_some() {
                bail!("SoundCloud playlist/set URLs are not supported yet; pass an individual track URL");
            }
            if find_hydratable(&entry, "user").is_some() && find_hydratable(&entry, "sound").is_none() {
                bail!("SoundCloud user/profile URLs are not supported; pass an individual track URL");
            }
            bail!("no track data (hydratable \"sound\") found in SoundCloud page");
        }
    };

    let client_id = get_client_id(http, &entry, &html).await?;
    extract_track(http, sound, &client_id, &final_url).await
}

// ---------------------------------------------------------------------------
// Hydration parsing
// ---------------------------------------------------------------------------

/// Locate and parse the `window.__sc_hydration = [...]` JSON array.
pub(crate) fn parse_hydration(html: &str) -> Result<Vec<Value>> {
    let marker = "window.__sc_hydration";
    let idx = html.find(marker).ok_or_else(|| anyhow::anyhow!("missing {}", marker))?;
    let after_marker = &html[idx + marker.len()..];
    let eq = after_marker.find('=').ok_or_else(|| anyhow::anyhow!("malformed hydration assignment"))?;
    let after_eq = &after_marker[eq + 1..];
    let bracket = after_eq.find('[').ok_or_else(|| anyhow::anyhow!("missing hydration JSON array"))?;
    let start = idx + marker.len() + eq + 1 + bracket;
    let bytes = html.as_bytes();
    let mut depth: i64 = 0;
    let mut in_str = false;
    let mut escape = false;
    let mut end = None;
    for (i, &b) in bytes.iter().enumerate().skip(start) {
        if in_str {
            if escape {
                escape = false;
            } else if b == b'\\' {
                escape = true;
            } else if b == b'"' {
                in_str = false;
            }
            continue;
        }
        match b {
            b'"' => in_str = true,
            b'[' | b'{' => depth += 1,
            b']' | b'}' => {
                depth -= 1;
                if depth == 0 {
                    end = Some(i + 1);
                    break;
                }
            }
            _ => {}
        }
    }
    let end = end.ok_or_else(|| anyhow::anyhow!("unterminated hydration JSON array"))?;
    let parsed: Vec<Value> = serde_json::from_str(&html[start..end])
        .context("invalid hydration JSON")?;
    Ok(parsed)
}

fn find_hydratable<'a>(entries: &'a [Value], name: &str) -> Option<&'a Value> {
    entries
        .iter()
        .find(|e| e.get("hydratable").and_then(|x| x.as_str()) == Some(name))
        .and_then(|e| e.get("data"))
        .filter(|d| !d.is_null())
}

/// Fetch a public `apiClient.id` from the SoundCloud home page hydration
/// (with JS-bundle fallback) for API-only callers like search / API track URLs.
pub(crate) async fn fetch_client_id(http: &reqwest::Client) -> Result<String> {
    let resp = http
        .get("https://soundcloud.com/")
        .header("Accept", "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8")
        .header("Accept-Language", "en-US,en;q=0.9")
        .timeout(Duration::from_secs(30))
        .send()
        .await
        .context("fetching SoundCloud for client_id")?;
    let status = resp.status();
    let html = resp.text().await.context("reading SoundCloud home page")?;
    if !status.is_success() {
        bail!("SoundCloud HTTP {} while fetching client id", status.as_u16());
    }
    let entries = parse_hydration(&html).context("parsing SoundCloud hydration on home page")?;
    get_client_id(http, &entries, &html).await
}

fn api_track_id(url: &Url) -> Option<String> {
    let host = url.host_str()?.trim_end_matches('.').to_ascii_lowercase();
    if host != "api.soundcloud.com" && host != "api-v2.soundcloud.com" {
        return None;
    }
    let segs: Vec<&str> = url.path().split('/').filter(|s| !s.is_empty()).collect();
    if segs.first().copied() != Some("tracks") || segs.len() < 2 {
        return None;
    }
    let decoded = percent_decode_str(segs[1]).decode_utf8_lossy();
    let id = decoded.rsplit(':').next().unwrap_or(&decoded).trim();
    if !id.is_empty() && id.chars().all(|c| c.is_ascii_digit()) {
        Some(id.to_string())
    } else {
        None
    }
}

async fn extract_api_track(
    http: &reqwest::Client,
    track_id: &str,
    original_url: &str,
) -> Result<VideoInfo> {
    let client_id = fetch_client_id(http).await?;
    let mut u = Url::parse(&format!("https://api-v2.soundcloud.com/tracks/{}", track_id))
        .context("building SoundCloud track API URL")?;
    u.query_pairs_mut().append_pair("client_id", &client_id);
    let resp = http
        .get(u)
        .header("Accept", "application/json, text/javascript, */*; q=0.01")
        .timeout(Duration::from_secs(30))
        .send()
        .await
        .with_context(|| format!("fetching SoundCloud track {}", original_url))?;
    let status = resp.status();
    let text = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        bail!("SoundCloud track HTTP {} for {}", status.as_u16(), original_url);
    }
    let track: Value = serde_json::from_str(&text).context("invalid SoundCloud track JSON")?;
    if track.get("kind").and_then(|x| x.as_str()) != Some("track") {
        bail!("SoundCloud API URL is not a track");
    }
    extract_track(http, &track, &client_id, original_url).await
}

async fn get_client_id(http: &reqwest::Client, entries: &[Value], html: &str) -> Result<String> {
    if let Some(id) = find_hydratable(entries, "apiClient")
        .and_then(|d| d.get("id"))
        .and_then(|x| x.as_str())
        .filter(|s| !s.is_empty())
    {
        return Ok(id.to_string());
    }
    // Fallback: scrape a public client_id from the player JS bundles.
    static SCRIPT_RE: OnceLock<Regex> = OnceLock::new();
    let re = SCRIPT_RE.get_or_init(|| Regex::new(r#"<script[^>]+src="([^"]+\.js[^"]*)""#).unwrap());
    for cap in re.captures_iter(html) {
        let src = cap[1].trim();
        if !src.contains("sndcdn.com/assets/") {
            continue;
        }
        let Ok(r) = http.get(src).timeout(Duration::from_secs(20)).send().await else { continue };
        if !r.status().is_success() {
            continue;
        }
        let Ok(js) = r.text().await else { continue };
        if let Some(id) = find_client_id_in_js(&js) {
            return Ok(id);
        }
    }
    bail!("could not find SoundCloud apiClient id (page layout changed?)")
}

fn find_client_id_in_js(js: &str) -> Option<String> {
    static CLIENT_RE: OnceLock<Regex> = OnceLock::new();
    let re = CLIENT_RE.get_or_init(|| {
        Regex::new(r#"client_id\s*[:=]\s*["']?([0-9A-Za-z]{32})"#).unwrap()
    });
    re.captures(js).map(|c| c[1].to_string())
}

// ---------------------------------------------------------------------------
// Track extraction
// ---------------------------------------------------------------------------

async fn extract_track(
    http: &reqwest::Client,
    sound: &Value,
    client_id: &str,
    page_url: &str,
) -> Result<VideoInfo> {
    let id = value_to_id(sound.get("id"))
        .ok_or_else(|| anyhow::anyhow!("SoundCloud track is missing its id"))?;
    let title = sound
        .get("title")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string();

    let duration_ms = sound
        .get("duration")
        .and_then(|x| x.as_i64())
        .or_else(|| sound.get("full_duration").and_then(|x| x.as_i64()))
        .filter(|ms| *ms > 0);
    let duration = duration_ms.map(|ms| ms / 1000);

    let created_raw = sound
        .get("created_at")
        .and_then(|x| x.as_str())
        .or_else(|| sound.get("display_date").and_then(|x| x.as_str()));
    let timestamp = created_raw.and_then(parse_iso8601_utc);
    let upload_date = timestamp
        .map(format_date_ymd)
        .or_else(|| created_raw.map(raw_date_digits));
    let modified_timestamp = sound
        .get("last_modified")
        .and_then(|x| x.as_str())
        .and_then(parse_iso8601_utc);
    let release_timestamp = sound
        .get("release_date")
        .and_then(|x| x.as_str())
        .and_then(parse_iso8601_utc);

    let user = sound.get("user").cloned().unwrap_or(Value::Null);
    let publisher = sound.get("publisher_metadata").cloned().unwrap_or(Value::Null);
    let publisher_artist = publisher
        .get("artist")
        .and_then(|x| x.as_str())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string());
    let uploader = user
        .get("username")
        .and_then(|x| x.as_str())
        .filter(|s| !s.is_empty())
        .or(publisher_artist.as_deref())
        .or_else(|| user.get("permalink").and_then(|x| x.as_str()))
        .map(|s| s.to_string());
    let artist = publisher_artist.clone().or_else(|| uploader.clone());
    let uploader_id = value_to_id(user.get("id"))
        .or_else(|| value_to_id(sound.get("user_id")));
    let uploader_url = user
        .get("permalink_url")
        .and_then(|x| x.as_str())
        .map(|s| s.to_string())
        .or_else(|| {
            user.get("permalink")
                .and_then(|x| x.as_str())
                .map(|p| format!("https://soundcloud.com/{}", p))
        });

    let genre = sound
        .get("genre")
        .and_then(|x| x.as_str())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string());
    let categories = genre.clone().map(|g| vec![g]).unwrap_or_default();
    let tags = sound
        .get("tag_list")
        .and_then(|x| x.as_str())
        .map(parse_tag_list)
        .unwrap_or_default();

    let artwork = sound
        .get("artwork_url")
        .and_then(|x| x.as_str())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            user.get("avatar_url")
                .and_then(|x| x.as_str())
                .filter(|s| !s.is_empty())
        });
    let (thumbnail, thumbnails) = match artwork {
        Some(u) => {
            let (orig, list) = build_thumbnails(u);
            (Some(orig), list)
        }
        None => (None, Vec::new()),
    };

    let webpage_url = sound
        .get("permalink_url")
        .and_then(|x| x.as_str())
        .map(|s| s.to_string())
        .unwrap_or_else(|| page_url.to_string());

    let track_auth = sound
        .get("track_authorization")
        .and_then(|x| x.as_str())
        .unwrap_or("");

    let transcodings = sound
        .get("media")
        .and_then(|m| m.get("transcodings"))
        .and_then(|t| t.as_array())
        .cloned()
        .unwrap_or_default();
    let mut formats: Vec<Format> = Vec::new();
    let mut skipped: Vec<String> = Vec::new();
    for t in &transcodings {
        let preset = t.get("preset").and_then(|x| x.as_str()).unwrap_or("");
        if preset.is_empty() || preset.starts_with("abr") {
            continue;
        }
        let fmt = t.get("format").cloned().unwrap_or(Value::Null);
        let protocol = fmt.get("protocol").and_then(|x| x.as_str()).unwrap_or("");
        if protocol != "hls" && protocol != "progressive" {
            continue;
        }
        let mime = fmt.get("mime_type").and_then(|x| x.as_str()).unwrap_or("");
        // Adaptive HLS manifests (audio/mpegurl) are not supported here and
        // SoundCloud's endpoint currently rejects them anyway.
        if mime.to_ascii_lowercase().contains("mpegurl") {
            continue;
        }
        let Some(turl) = t.get("url").and_then(|x| x.as_str()) else { continue };
        let resolved = match resolve_transcoding(http, turl, client_id, track_auth).await {
            Ok(u) => u,
            Err(e) => {
                skipped.push(format!("{}: {:#}", preset, e));
                continue;
            }
        };
        let abr = preset_bitrate(preset);
        let transcode_ms = t
            .get("duration")
            .and_then(|x| x.as_i64())
            .filter(|ms| *ms > 0)
            .or(duration_ms);
        let dur_sec = transcode_ms
            .map(|ms| ms as f64 / 1000.0)
            .or_else(|| duration.map(|d| d as f64));
        let filesize_approx = match (abr, dur_sec) {
            (Some(a), Some(d)) => Some(((a * 1000.0 / 8.0) * d).round() as u64),
            _ => None,
        };
        let (ext, acodec) = audio_codec_from_mime(mime, preset);
        let format_id = if protocol == "hls" {
            format!("hls_{}", preset)
        } else {
            preset.to_string()
        };
        formats.push(Format {
            format_id,
            ext,
            url: Some(resolved),
            protocol: if protocol == "hls" { "m3u8_native".into() } else { "https".into() },
            format_note: None,
            width: None,
            height: None,
            fps: None,
            vcodec: "none".into(),
            acodec,
            tbr: abr,
            abr,
            asr: None,
            filesize: None,
            filesize_approx,
            dynamic_range: None,
            audio_channels: String::new(),
            language: None,
            mime_type: mime.to_string(),
            quality_label: None,
            signature_cipher: None,
            content_length: None,
            last_modified: None,
            xtags: None,
        });
    }
    if formats.is_empty() {
        let detail = if skipped.is_empty() {
            String::new()
        } else {
            format!(" ({})", skipped.join("; "))
        };
        bail!("no downloadable SoundCloud formats for track {}{}", id, detail);
    }
    formats.sort_by(|a, b| {
        a.abr
            .unwrap_or(0.0)
            .partial_cmp(&b.abr.unwrap_or(0.0))
            .unwrap_or(Ordering::Equal)
            .then_with(|| a.format_id.cmp(&b.format_id))
    });
    let ext = formats
        .iter()
        .max_by(|a, b| a.abr.unwrap_or(0.0).partial_cmp(&b.abr.unwrap_or(0.0)).unwrap_or(Ordering::Equal))
        .map(|f| f.ext.clone())
        .unwrap_or_else(|| "m4a".into());

    Ok(VideoInfo {
        id,
        title,
        ext,
        uploader: uploader.clone(),
        uploader_id,
        uploader_url,
        artist,
        duration,
        duration_ms,
        view_count: sound.get("playback_count").and_then(|x| x.as_i64()),
        like_count: sound.get("likes_count").and_then(|x| x.as_i64()),
        comment_count: sound.get("comment_count").and_then(|x| x.as_i64()),
        repost_count: sound.get("reposts_count").and_then(|x| x.as_i64()),
        license: sound.get("license").and_then(|x| x.as_str()).map(|s| s.to_string()),
        modified_timestamp,
        release_timestamp,
        upload_date,
        timestamp,
        thumbnail,
        thumbnails,
        categories,
        tags,
        description: sound.get("description").and_then(|x| x.as_str()).map(|s| s.to_string()),
        webpage_url: Some(webpage_url),
        extractor: "soundcloud".into(),
        formats,
        ..Default::default()
    })
}

async fn resolve_transcoding(
    http: &reqwest::Client,
    raw_url: &str,
    client_id: &str,
    track_authorization: &str,
) -> Result<String> {
    let mut u = Url::parse(raw_url).context("invalid transcoding URL")?;
    {
        let mut q = u.query_pairs_mut();
        q.append_pair("client_id", client_id);
        if !track_authorization.is_empty() {
            q.append_pair("track_authorization", track_authorization);
        }
    }
    let resp = http
        .get(u)
        .header("Accept", "application/json, text/javascript, */*; q=0.01")
        .timeout(Duration::from_secs(30))
        .send()
        .await
        .context("transcoding request")?;
    let status = resp.status();
    let text = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        bail!("HTTP {}", status.as_u16());
    }
    let v: Value = serde_json::from_str(&text).context("invalid transcoding JSON")?;
    v.get("url")
        .and_then(|x| x.as_str())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .ok_or_else(|| anyhow::anyhow!("transcoding response has no url"))
}

fn value_to_id(v: Option<&Value>) -> Option<String> {
    let v = v?;
    if let Some(s) = v.as_str() {
        return (!s.is_empty()).then(|| s.to_string());
    }
    if let Some(n) = v.as_i64() {
        return Some(n.to_string());
    }
    if let Some(n) = v.as_u64() {
        return Some(n.to_string());
    }
    None
}

fn preset_bitrate(preset: &str) -> Option<f64> {
    let trimmed = preset.trim_end_matches(['k', 'K']);
    let digits: String = trimmed
        .chars()
        .rev()
        .take_while(|c| c.is_ascii_digit())
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    digits.parse::<f64>().ok().filter(|n| *n > 0.0)
}

fn audio_codec_from_mime(mime: &str, preset: &str) -> (String, String) {
    let base = mime.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    let codecs = mime
        .split("codecs=")
        .nth(1)
        .map(|s| s.trim().trim_matches('"'))
        .unwrap_or("");
    let first_codec = codecs
        .split(',')
        .next()
        .unwrap_or("")
        .trim()
        .trim_matches('"')
        .to_string();
    match base.as_str() {
        "audio/mp4" => {
            let ac = if first_codec.is_empty() { "mp4a.40.2".to_string() } else { first_codec };
            ("m4a".into(), ac)
        }
        "audio/mpeg" => {
            let ac = if first_codec.is_empty() { "mp3".to_string() } else { first_codec };
            ("mp3".into(), ac)
        }
        "audio/ogg" => {
            let ac = if first_codec.is_empty() { "opus".to_string() } else { first_codec };
            ("ogg".into(), ac)
        }
        "audio/webm" => {
            let ac = if first_codec.is_empty() { "opus".to_string() } else { first_codec };
            ("webm".into(), ac)
        }
        _ => {
            let p = preset.to_ascii_lowercase();
            if p.starts_with("mp3") {
                ("mp3".into(), "mp3".into())
            } else if p.starts_with("opus") {
                ("opus".into(), "opus".into())
            } else {
                ("m4a".into(), "mp4a.40.2".into())
            }
        }
    }
}

fn parse_tag_list(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_quote = false;
    for c in s.chars() {
        if c == '"' {
            if in_quote {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
                in_quote = false;
            } else {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
                in_quote = true;
            }
        } else if c.is_whitespace() && !in_quote {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
        } else {
            cur.push(c);
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn artwork_variant(url: &str, variant: &str) -> Option<String> {
    let (stem, ext) = url.rsplit_once('.')?;
    let dash = stem.rfind('-')?;
    Some(format!("{}-{}.{}", &stem[..dash], variant, ext))
}

fn build_thumbnails_with(artwork_url: &str, include_resolution: bool) -> (String, Vec<Value>) {
    const SIZES: &[(&str, i64)] = &[
        ("mini", 16),
        ("tiny", 20),
        ("small", 32),
        ("badge", 47),
        ("t67x67", 67),
        ("large", 100),
        ("t300x300", 300),
        ("crop", 400),
        ("t500x500", 500),
    ];
    let mut thumbs = Vec::new();
    for &(id, w) in SIZES {
        if let Some(u) = artwork_variant(artwork_url, id) {
            let mut t = json!({
                "id": id,
                "url": u,
                "width": w,
                "height": w,
            });
            if include_resolution {
                t["resolution"] = json!(format!("{}x{}", w, w));
            }
            thumbs.push(t);
        }
    }
    let original = artwork_variant(artwork_url, "original")
        .unwrap_or_else(|| artwork_url.to_string());
    thumbs.push(json!({
        "id": "original",
        "url": original,
        "preference": 10,
    }));
    (original, thumbs)
}

fn build_thumbnails(artwork_url: &str) -> (String, Vec<Value>) {
    build_thumbnails_with(artwork_url, true)
}

// ---------------------------------------------------------------------------
// Search (api-v2.soundcloud.com/search)
// ---------------------------------------------------------------------------

/// Search SoundCloud tracks for `query`, returning up to `want` flat entries.
/// Pages via `next_href` (`linked_partitioning=1`), filtering out non-track
/// results (users, playlists) the API mixes into the collection.
pub async fn search(
    http: &reqwest::Client,
    query: &str,
    want: usize,
    verbose: bool,
    sink: &OutputSink,
) -> Result<Vec<SearchEntry>> {
    if query.trim().is_empty() {
        bail!("empty search query");
    }
    if want == 0 {
        return Ok(Vec::new());
    }
    let client_id = fetch_client_id(http).await?;
    let limit = want.clamp(1, 50);
    let mut url = Url::parse("https://api-v2.soundcloud.com/search")
        .context("building SoundCloud search URL")?;
    url.query_pairs_mut()
        .append_pair("q", query)
        .append_pair("client_id", &client_id)
        .append_pair("limit", &limit.to_string())
        .append_pair("offset", "0")
        .append_pair("linked_partitioning", "1");

    let mut out: Vec<SearchEntry> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut page = 0usize;
    loop {
        page += 1;
        if !url.query_pairs().any(|(k, _)| k == "client_id") {
            url.query_pairs_mut().append_pair("client_id", &client_id);
        }
        let resp = http
            .get(url.clone())
            .header("Accept", "application/json, text/javascript, */*; q=0.01")
            .timeout(Duration::from_secs(30))
            .send()
            .await
            .with_context(|| format!("SoundCloud search request (page {}) failed", page))?;
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            bail!(
                "SoundCloud search HTTP {}: {}",
                status.as_u16(),
                text.chars().take(300).collect::<String>()
            );
        }
        let data: Value = serde_json::from_str(&text).context("invalid SoundCloud search JSON")?;
        let collection = data
            .get("collection")
            .and_then(|x| x.as_array())
            .cloned()
            .unwrap_or_default();
        for item in &collection {
            if item.get("kind").and_then(|x| x.as_str()) != Some("track") {
                continue;
            }
            if let Some(entry) = parse_search_track(item) {
                if seen.insert(entry.id.clone()) {
                    out.push(entry);
                }
            }
        }
        if verbose {
            sink.stderr_ln(&format!(
                "[soundcloud:search] search {:?} (page {}): {} results",
                query,
                page,
                out.len()
            ));
        }
        if out.len() >= want {
            break;
        }
        let Some(next) = data
            .get("next_href")
            .and_then(|x| x.as_str())
            .filter(|s| !s.is_empty())
        else {
            break;
        };
        let Ok(next_url) = Url::parse(next) else { break };
        if next_url == url {
            break;
        }
        url = next_url;
        if page >= ALL_CAP_PAGES {
            break;
        }
    }
    out.truncate(want);
    if out.is_empty() {
        bail!("search for {:?} (soundcloud:search) returned no results", query);
    }
    Ok(out)
}

fn parse_search_track(item: &Value) -> Option<SearchEntry> {
    let id = value_to_id(item.get("id"))?;
    let title = item
        .get("title")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string();
    let permalink = item.get("permalink_url").and_then(|x| x.as_str())?.to_string();
    let api_uri = item
        .get("uri")
        .and_then(|x| x.as_str())
        .map(|s| s.to_string())
        .unwrap_or_else(|| {
            format!("https://api.soundcloud.com/tracks/soundcloud%3Atracks%3A{}", id)
        });

    let mut e = SearchEntry::new(SearchKind::Soundcloud, id, title.clone());
    e.url = api_uri;
    e.webpage_url = permalink;
    e.track = Some(title.clone());

    let user = item.get("user").cloned().unwrap_or(Value::Null);
    let publisher = item.get("publisher_metadata").cloned().unwrap_or(Value::Null);
    let publisher_artist = publisher
        .get("artist")
        .and_then(|x| x.as_str())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string());
    let uploader = user
        .get("username")
        .and_then(|x| x.as_str())
        .filter(|s| !s.is_empty())
        .or(publisher_artist.as_deref())
        .map(|s| s.to_string());
    e.uploader = uploader.clone();
    if let Some(artist) = publisher_artist.or_else(|| uploader.clone()) {
        e.artists = vec![artist];
    }
    e.uploader_id = value_to_id(user.get("id")).or_else(|| value_to_id(item.get("user_id")));
    e.uploader_url = user
        .get("permalink_url")
        .and_then(|x| x.as_str())
        .map(|s| s.to_string());

    e.duration = item
        .get("duration")
        .and_then(|x| x.as_i64())
        .filter(|ms| *ms > 0)
        .map(|ms| ms / 1000);
    e.view_count = item.get("playback_count").and_then(|x| x.as_i64());
    e.like_count = item.get("likes_count").and_then(|x| x.as_i64());
    e.comment_count = item.get("comment_count").and_then(|x| x.as_i64());
    e.repost_count = item.get("reposts_count").and_then(|x| x.as_i64());
    e.description = item.get("description").and_then(|x| x.as_str()).map(|s| s.to_string());
    e.license = item.get("license").and_then(|x| x.as_str()).map(|s| s.to_string());
    e.timestamp = item.get("created_at").and_then(|x| x.as_str()).and_then(parse_iso8601_utc);
    e.modified_timestamp = item
        .get("last_modified")
        .and_then(|x| x.as_str())
        .and_then(parse_iso8601_utc);
    e.release_timestamp = item
        .get("release_date")
        .and_then(|x| x.as_str())
        .and_then(parse_iso8601_utc);
    if let Some(g) = item.get("genre").and_then(|x| x.as_str()).filter(|s| !s.is_empty()) {
        e.genres = vec![g.to_string()];
    }
    if let Some(tags) = item.get("tag_list").and_then(|x| x.as_str()) {
        e.tags = parse_tag_list(tags);
    }
    let artwork = item
        .get("artwork_url")
        .and_then(|x| x.as_str())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            user.get("avatar_url")
                .and_then(|x| x.as_str())
                .filter(|s| !s.is_empty())
        });
    if let Some(art) = artwork {
        let (_, thumbs) = build_thumbnails_with(art, false);
        e.thumbnails = thumbs;
    }
    e.thumbnail = None; // yt-dlp flat search entries carry only `thumbnails`
    e.formats = Some(Value::Null);
    e.x_forwarded_for_ip = Some(Value::Null);
    Some(e)
}

// ---------------------------------------------------------------------------
// Date helpers (UTC, no chrono dependency)
// ---------------------------------------------------------------------------

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y, m, d)
}

pub(crate) fn parse_iso8601_utc(s: &str) -> Option<i64> {
    let s = s.trim();
    if s.len() < 19 {
        return None;
    }
    let b = s.as_bytes();
    if b[4] != b'-' || b[7] != b'-' || (b[10] != b'T' && b[10] != b' ') || b[13] != b':' || b[16] != b':' {
        return None;
    }
    let y: i64 = s[0..4].parse().ok()?;
    let mo: i64 = s[5..7].parse().ok()?;
    let d: i64 = s[8..10].parse().ok()?;
    let hh: i64 = s[11..13].parse().ok()?;
    let mm: i64 = s[14..16].parse().ok()?;
    let ss: i64 = s[17..19].parse().ok()?;
    let days = days_from_civil(y, mo, d);
    let mut ts = days * 86400 + hh * 3600 + mm * 60 + ss;
    let rest = &s[19..];
    if let Some(pos) = rest.find(['+', '-']) {
        let sign = if rest.as_bytes()[pos] == b'+' { 1 } else { -1 };
        let tz = &rest[pos + 1..];
        let mut it = tz.split(':');
        let oh: i64 = it.next()?.parse().ok()?;
        let om: i64 = it.next().and_then(|x| x.parse().ok()).unwrap_or(0);
        ts -= sign * (oh * 3600 + om * 60);
    }
    Some(ts)
}

fn raw_date_digits(s: &str) -> String {
    s.chars().take(10).filter(|c| c.is_ascii_digit()).collect()
}

pub(crate) fn format_date_ymd(ts: i64) -> String {
    let days = ts.div_euclid(86400);
    let (y, m, d) = civil_from_days(days);
    format!("{:04}{:02}{:02}", y, m, d)
}

pub(crate) fn year_utc(ts: i64) -> i64 {
    let days = ts.div_euclid(86400);
    civil_from_days(days).0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_soundcloud_urls() {
        assert!(is_soundcloud_url("https://soundcloud.com/explorersoftheinternet/christmas2021?si=abc&utm_source=x"));
        assert!(is_soundcloud_url("https://www.soundcloud.com/a/b"));
        assert!(is_soundcloud_url("https://m.soundcloud.com/a/b"));
        assert!(is_soundcloud_url("https://on.soundcloud.com/abc123"));
        assert!(is_soundcloud_url("soundcloud.com/a/b"));
        assert!(!is_soundcloud_url("https://notsoundcloud.com/a/b"));
        assert!(!is_soundcloud_url("https://youtube.com/watch?v=dQw4w9WgXcQ"));
        assert!(!is_soundcloud_url("hello"));
    }

    #[test]
    fn normalizes_url_drops_tracking_query() {
        let u = normalize_url(
            "https://soundcloud.com/explorersoftheinternet/christmas2021?si=930e&utm_source=clipboard&utm_medium=text",
        )
        .unwrap();
        assert_eq!(u, "https://soundcloud.com/explorersoftheinternet/christmas2021");
        // Private/secret path segment must survive.
        let p = normalize_url("https://soundcloud.com/a/b/s-abc123?si=1").unwrap();
        assert_eq!(p, "https://soundcloud.com/a/b/s-abc123");
    }

    #[test]
    fn parses_hydration_array_with_brackets_in_strings() {
        let html = r#"<html><script>window.__sc_hydration = [{"hydratable":"sound","data":{"title":"a ] } [ b","id":1}}];</script></html>"#;
        let v = parse_hydration(html).unwrap();
        assert_eq!(v.len(), 1);
        assert_eq!(v[0]["data"]["title"], "a ] } [ b");
        assert!(parse_hydration("<html></html>").is_err());
    }

    #[test]
    fn dates_and_tags() {
        assert_eq!(parse_iso8601_utc("2021-12-01T16:39:25Z"), Some(1638376765));
        assert_eq!(format_date_ymd(1638376765), "20211201");
        assert_eq!(
            parse_iso8601_utc("2023-10-11T00:00:00Z"),
            Some(1696982400)
        );
        assert_eq!(format_date_ymd(1696982400), "20231011");
        assert_eq!(year_utc(1696982400), 2023);
        assert_eq!(
            parse_tag_list(r#""all you want for christmas" "all I want for christmas" EOTI 2021 "all u want 4 kristmas""#),
            vec![
                "all you want for christmas",
                "all I want for christmas",
                "EOTI",
                "2021",
                "all u want 4 kristmas"
            ]
        );
        assert!(parse_tag_list("").is_empty());
    }

    #[test]
    fn preset_and_mime_mapping() {
        assert_eq!(preset_bitrate("aac_160k"), Some(160.0));
        assert_eq!(preset_bitrate("mp3_128"), Some(128.0));
        assert_eq!(preset_bitrate("abr_sq"), None);
        let (ext, ac) = audio_codec_from_mime(r#"audio/mp4; codecs="mp4a.40.2""#, "aac_160k");
        assert_eq!((ext.as_str(), ac.as_str()), ("m4a", "mp4a.40.2"));
        let (ext, ac) = audio_codec_from_mime("audio/mpeg", "mp3_128");
        assert_eq!((ext.as_str(), ac.as_str()), ("mp3", "mp3"));
    }

    #[test]
    fn api_track_urls() {
        let u = Url::parse("https://api.soundcloud.com/tracks/soundcloud%3Atracks%3A2457713067").unwrap();
        assert_eq!(api_track_id(&u).as_deref(), Some("2457713067"));
        let u = Url::parse("https://api-v2.soundcloud.com/tracks/1169959861?client_id=x").unwrap();
        assert_eq!(api_track_id(&u).as_deref(), Some("1169959861"));
        let u = Url::parse("https://soundcloud.com/a/b").unwrap();
        assert!(api_track_id(&u).is_none());
    }

    #[test]
    fn parses_search_track_entry() {
        let item = json!({
            "kind": "track",
            "id": 2457713067u64,
            "title": "Christmas Tune",
            "duration": 296585,
            "created_at": "2026-12-15T23:27:32Z",
            "last_modified": "2026-12-16T20:50:38Z",
            "release_date": "2026-12-16T00:00:00Z",
            "description": "desc",
            "license": "all-rights-reserved",
            "playback_count": 9335,
            "likes_count": 909,
            "comment_count": 145,
            "reposts_count": 85,
            "genre": "Holidays",
            "tag_list": "Christmas \"hard dance\"",
            "artwork_url": "https://i1.sndcdn.com/artworks-UIyFa8Hn71wvgpEt-Z4yy0A-large.jpg",
            "permalink_url": "https://soundcloud.com/explorersoftheinternet/christmastune",
            "uri": "https://api.soundcloud.com/tracks/soundcloud%3Atracks%3A2457713067",
            "user_id": 162401981,
            "user": {
                "id": 162401981,
                "username": "Explorers of the Internet",
                "permalink_url": "https://soundcloud.com/explorersoftheinternet"
            }
        });
        let e = parse_search_track(&item).unwrap();
        assert_eq!(e.id, "2457713067");
        assert_eq!(e.title, "Christmas Tune");
        assert_eq!(e.track.as_deref(), Some("Christmas Tune"));
        assert_eq!(e.uploader.as_deref(), Some("Explorers of the Internet"));
        assert_eq!(e.uploader_id.as_deref(), Some("162401981"));
        assert_eq!(e.uploader_url.as_deref(), Some("https://soundcloud.com/explorersoftheinternet"));
        assert_eq!(e.duration, Some(296));
        assert_eq!(e.view_count, Some(9335));
        assert_eq!(e.like_count, Some(909));
        assert_eq!(e.comment_count, Some(145));
        assert_eq!(e.repost_count, Some(85));
        assert_eq!(e.license.as_deref(), Some("all-rights-reserved"));
        assert_eq!(e.timestamp, Some(1797377252));
        assert_eq!(e.genres, vec!["Holidays"]);
        assert_eq!(e.tags, vec!["Christmas", "hard dance"]);
        assert_eq!(e.artists, vec!["Explorers of the Internet"]);
        assert_eq!(e.extractor, "soundcloud:search");
        assert_eq!(e.ie_key, "Soundcloud");
        assert_eq!(e.url, "https://api.soundcloud.com/tracks/soundcloud%3Atracks%3A2457713067");
        assert_eq!(e.webpage_url, "https://soundcloud.com/explorersoftheinternet/christmastune");
        assert_eq!(e.download_url(), "https://soundcloud.com/explorersoftheinternet/christmastune");
        assert!(e.thumbnail.is_none());
        assert_eq!(e.thumbnails.len(), 10);
        assert!(e.thumbnails[0].get("resolution").is_none());
        assert_eq!(e.formats, Some(Value::Null));
    }

    #[test]
    fn artwork_variants() {
        let base = "https://i1.sndcdn.com/artworks-WFYczSLKHAlbBpwT-dhBsXw-large.jpg";
        let (orig, list) = build_thumbnails(base);
        assert!(orig.ends_with("-original.jpg"));
        assert_eq!(list.len(), 10);
        assert_eq!(list[0]["id"], "mini");
        assert_eq!(list[0]["width"], 16);
        assert_eq!(list[9]["preference"], 10);
    }
}
