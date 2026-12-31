//! Facebook public video extractor (URLs only, no search).
//!
//! Fetches the public page with Facebook's crawler user-agent
//! (`facebookexternalhit/1.1`, like yt-dlp) and parses the embedded
//! `application/json` script data for the video object:
//! - progressive combined MP4 URLs (`browser_native_sd_url` / `_hd_url`)
//! - DASH manifest XML (video-only + audio-only representations)
//!
//! Supports watch, reel, page/video, share/redirect, fb.watch and post URLs.
//! Private/age-gated videos need `--cookies` from a logged-in session.

use anyhow::{Context, Result, bail};
use regex::Regex;
use serde_json::{Value, json};
use std::sync::OnceLock;
use std::time::Duration;
use url::Url;

use crate::extractor::types::{Format, VideoInfo};

const FB_UA: &str = "facebookexternalhit/1.1";
const FB_ACCEPT: &str = "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8";
const FB_LANG: &str = "en-us,en;q=0.5";

fn host_is_facebook(host: &str) -> bool {
    let h = host.trim_end_matches('.').to_ascii_lowercase();
    h == "facebook.com"
        || h.ends_with(".facebook.com")
        || h == "fb.watch"
        || h == "fb.me"
}

pub fn is_facebook_url(input: &str) -> bool {
    let s = input.trim();
    if s.is_empty() || s.chars().any(char::is_whitespace) {
        return false;
    }
    let candidate = if s.contains("://") {
        s.to_string()
    } else if s.to_ascii_lowercase().starts_with("facebook.com/")
        || s.to_ascii_lowercase().starts_with("fb.watch/")
        || s.to_ascii_lowercase().starts_with("fb.me/")
        || s.to_ascii_lowercase().contains(".facebook.com/")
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
    host_is_facebook(u.host_str().unwrap_or(""))
}

/// Normalize a Facebook URL for fetching. Keeps query parameters (`v=`,
/// `story_fbid=`, ...) because they identify the video; converts mobile/web
/// hosts to `www.facebook.com`, which serves public video data to the crawler UA.
pub fn normalize_url(input: &str) -> Result<String> {
    let s = input.trim();
    if !is_facebook_url(s) {
        bail!("Unsupported Facebook URL: {}", input);
    }
    let candidate = if s.contains("://") {
        s.to_string()
    } else {
        format!("https://{}", s)
    };
    let mut u = Url::parse(&candidate).context("invalid Facebook URL")?;
    let host = u.host_str().unwrap_or("").to_ascii_lowercase();
    if matches!(host.as_str(), "m.facebook.com" | "mbasic.facebook.com" | "web.facebook.com" | "free.facebook.com") {
        let _ = u.set_host(Some("www.facebook.com"));
    }
    u.set_fragment(None);
    Ok(u.to_string())
}

fn url_video_id(u: &Url) -> Option<String> {
    for (k, v) in u.query_pairs() {
        if (k == "v" || k == "video_id" || k == "story_fbid") && is_digits(&v) {
            return Some(v.into_owned());
        }
    }
    let segs: Vec<&str> = u.path().split('/').filter(|s| !s.is_empty()).collect();
    for seg in segs.iter().rev() {
        if is_digits(seg) {
            return Some((*seg).to_string());
        }
    }
    // trailing digits in a slug segment, e.g. .../some-slug-123456789
    if let Some(last) = segs.last() {
        let digits: String = last.chars().rev().take_while(|c| c.is_ascii_digit()).collect::<String>().chars().rev().collect();
        if digits.len() >= 5 {
            return Some(digits);
        }
    }
    None
}

fn is_digits(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_digit())
}

fn value_to_string(v: &Value) -> Option<String> {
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

fn value_text(v: &Value) -> Option<String> {
    if let Some(s) = v.as_str() {
        let s = s.trim();
        if !s.is_empty() {
            return Some(s.to_string());
        }
        return None;
    }
    if let Some(obj) = v.as_object() {
        if let Some(t) = obj.get("text").and_then(value_text) {
            return Some(t);
        }
    }
    None
}

fn html_unescape(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'&' {
            let ch = s[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
            continue;
        }
        if let Some(semi) = s[i..].find(';').map(|p| i + p) {
            let ent = &s[i + 1..semi];
            let decoded = match ent {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                "nbsp" => Some(' '),
                _ if ent.starts_with("#x") || ent.starts_with("#X") => {
                    u32::from_str_radix(&ent[2..], 16).ok().and_then(char::from_u32)
                }
                _ if ent.starts_with('#') => ent[1..].parse::<u32>().ok().and_then(char::from_u32),
                _ => None,
            };
            if let Some(c) = decoded {
                out.push(c);
                i = semi + 1;
                continue;
            }
        }
        out.push('&');
        i += 1;
    }
    out
}

#[derive(Debug, Default, Clone)]
struct Meta {
    map: std::collections::HashMap<String, String>,
    title_tag: String,
}

fn parse_meta(html: &str) -> Meta {
    static META_RE: OnceLock<Regex> = OnceLock::new();
    static ATTR_RE: OnceLock<Regex> = OnceLock::new();
    static TITLE_RE: OnceLock<Regex> = OnceLock::new();
    let meta_re = META_RE.get_or_init(|| Regex::new(r"(?is)<meta\b[^>]*>").unwrap());
    let attr_re = ATTR_RE.get_or_init(|| Regex::new(r#"(?is)([a-zA-Z_:][a-zA-Z0-9_:.-]*)\s*=\s*"([^"]*)""#).unwrap());
    let title_re = TITLE_RE.get_or_init(|| Regex::new(r"(?is)<title[^>]*>(.*?)</title>").unwrap());

    let mut meta = Meta::default();
    for tag in meta_re.find_iter(html) {
        let mut key = None;
        let mut content = None;
        for cap in attr_re.captures_iter(tag.as_str()) {
            let name = cap[1].to_ascii_lowercase();
            let val = html_unescape(&cap[2]);
            match name.as_str() {
                "property" | "name" | "itemprop" => key = Some(val.to_ascii_lowercase()),
                "content" => content = Some(val),
                _ => {}
            }
        }
        if let (Some(k), Some(c)) = (key, content) {
            meta.map.entry(k).or_insert(c);
        }
    }
    if let Some(cap) = title_re.captures(html) {
        meta.title_tag = html_unescape(cap[1].trim());
    }
    meta
}

struct Candidate<'a> {
    legacy: &'a Value,
    ancestors: Vec<&'a Value>, // closest first (media object, then ancestors)
}

fn collect_candidates<'a>(
    v: &'a Value,
    stack: &mut Vec<&'a Value>,
    out: &mut Vec<Candidate<'a>>,
) {
    match v {
        Value::Object(map) => {
            let has_url = map
                .get("browser_native_sd_url")
                .and_then(|x| x.as_str())
                .filter(|s| !s.is_empty())
                .is_some()
                || map
                    .get("browser_native_hd_url")
                    .and_then(|x| x.as_str())
                    .filter(|s| !s.is_empty())
                    .is_some();
            if has_url {
                out.push(Candidate {
                    legacy: v,
                    ancestors: stack.iter().rev().cloned().collect(),
                });
            }
            stack.push(v);
            for value in map.values() {
                collect_candidates(value, stack, out);
            }
            stack.pop();
        }
        Value::Array(items) => {
            stack.push(v);
            for value in items {
                collect_candidates(value, stack, out);
            }
            stack.pop();
        }
        _ => {}
    }
}

fn candidate_id(c: &Candidate<'_>) -> Option<String> {
    if let Some(obj) = c.legacy.as_object() {
        if let Some(id) = obj.get("id").and_then(value_to_string) {
            return Some(id);
        }
    }
    for a in &c.ancestors {
        if let Some(obj) = a.as_object() {
            if let Some(id) = obj.get("id").and_then(value_to_string) {
                if id != "0" {
                    return Some(id);
                }
            }
        }
    }
    None
}

fn candidate_urls(c: &Candidate<'_>) -> (Option<String>, Option<String>, Option<String>) {
    let obj = c.legacy.as_object();
    let get = |k: &str| {
        obj.and_then(|m| m.get(k))
            .and_then(|x| x.as_str())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
    };
    let sd = get("browser_native_sd_url").or_else(|| get("playable_url"));
    let hd = get("browser_native_hd_url")
        .or_else(|| get("playable_url_quality_hd"))
        .or_else(|| get("hd_src"));
    let dash_xml = get("dash_manifest_xml_string");
    (sd, hd, dash_xml)
}

fn candidate_has_any_url(c: &Candidate<'_>) -> bool {
    let (sd, hd, _) = candidate_urls(c);
    sd.is_some() || hd.is_some()
}

fn find_owner_in<'a>(v: &'a Value, owner_id: &str) -> Option<&'a Value> {
    match v {
        Value::Object(map) => {
            if map.get("id").and_then(value_to_string).as_deref() == Some(owner_id)
                && map.get("name").and_then(|x| x.as_str()).is_some_and(|s| !s.trim().is_empty())
            {
                return Some(v);
            }
            for value in map.values() {
                if let Some(found) = find_owner_in(value, owner_id) {
                    return Some(found);
                }
            }
            None
        }
        Value::Array(items) => items.iter().find_map(|x| find_owner_in(x, owner_id)),
        _ => None,
    }
}

fn find_owner_id(c: &Candidate<'_>) -> Option<(String, Option<String>, Option<String>)> {
    for a in &c.ancestors {
        let Some(obj) = a.as_object() else { continue };
        for key in ["video_owner", "owner", "owner_as_page"] {
            if let Some(o) = obj.get(key).and_then(|x| x.as_object()) {
                if let Some(id) = o.get("id").and_then(value_to_string) {
                    if id != "0" {
                        let name = o.get("name").and_then(|x| x.as_str()).map(|s| s.to_string());
                        let url = o.get("url").and_then(|x| x.as_str()).map(|s| s.to_string());
                        return Some((id, name, url));
                    }
                }
            }
        }
    }
    None
}

fn ancestor_text_field(c: &Candidate<'_>, keys: &[&str]) -> Option<String> {
    for a in &c.ancestors {
        if let Some(obj) = a.as_object() {
            for key in keys {
                if let Some(v) = obj.get(*key) {
                    if let Some(t) = value_text(v) {
                        return Some(t);
                    }
                }
            }
        }
    }
    None
}

fn ancestor_i64_field(c: &Candidate<'_>, keys: &[&str]) -> Option<i64> {
    for a in &c.ancestors {
        if let Some(obj) = a.as_object() {
            for key in keys {
                if let Some(v) = obj.get(*key) {
                    if let Some(n) = v.as_i64() {
                        if n > 0 {
                            return Some(n);
                        }
                    }
                }
            }
        }
    }
    None
}

fn ancestor_f64_field(c: &Candidate<'_>, keys: &[&str]) -> Option<f64> {
    for a in &c.ancestors {
        if let Some(obj) = a.as_object() {
            for key in keys {
                if let Some(v) = obj.get(*key) {
                    if let Some(n) = v.as_f64() {
                        if n > 0.0 {
                            return Some(n);
                        }
                    }
                    if let Some(n) = v.as_str().and_then(|s| s.parse::<f64>().ok()) {
                        if n > 0.0 {
                            return Some(n);
                        }
                    }
                }
            }
        }
    }
    None
}

fn find_associated_view_count(v: &Value, video_id: &str) -> Option<i64> {
    match v {
        Value::Object(map) => {
            if let Some(av) = map.get("associated_video").and_then(|x| x.as_object()) {
                if av.get("id").and_then(value_to_string).as_deref() == Some(video_id) {
                    if let Some(n) = map
                        .get("video_view_count")
                        .and_then(|x| x.as_i64())
                        .or_else(|| map.get("play_count").and_then(|x| x.as_i64()))
                    {
                        if n > 0 {
                            return Some(n);
                        }
                    }
                }
            }
            for value in map.values() {
                if let Some(n) = find_associated_view_count(value, video_id) {
                    return Some(n);
                }
            }
            None
        }
        Value::Array(items) => items
            .iter()
            .find_map(|x| find_associated_view_count(x, video_id)),
        _ => None,
    }
}

fn ancestor_uri_field(c: &Candidate<'_>, keys: &[&str]) -> Option<String> {
    fn extract_uri(v: &Value) -> Option<String> {
        if let Some(s) = v.as_str() {
            return (!s.is_empty()).then(|| s.to_string());
        }
        if let Some(obj) = v.as_object() {
            for k in ["uri", "url"] {
                if let Some(s) = obj.get(k).and_then(|x| x.as_str()).filter(|s| !s.is_empty()) {
                    return Some(s.to_string());
                }
            }
            for k in ["image", "thumbnailImage", "preferred_thumbnail", "thumbnail"] {
                if let Some(sub) = obj.get(k) {
                    if let Some(u) = extract_uri(sub) {
                        return Some(u);
                    }
                }
            }
        }
        None
    }
    for a in &c.ancestors {
        if let Some(obj) = a.as_object() {
            for key in keys {
                if let Some(v) = obj.get(*key) {
                    if let Some(u) = extract_uri(v) {
                        return Some(u);
                    }
                }
            }
        }
    }
    None
}

fn duration_ms(c: &Candidate<'_>) -> Option<i64> {
    if let Some(ms) = ancestor_i64_field(c, &["playable_duration_in_ms"]) {
        return Some(ms);
    }
    if let Some(secs) = ancestor_f64_field(c, &["length_in_second"]) {
        return Some((secs * 1000.0).round() as i64);
    }
    None
}

fn uploader_from_meta_title(title: &str) -> Option<String> {
    let part = title.rsplit(" | ").next()?;
    let p = part.trim();
    if p.is_empty() || p.eq_ignore_ascii_case("facebook") && title.matches(" | ").count() < 2 {
        None
    } else {
        Some(p.to_string())
    }
}

fn query_bitrate_kbps(url: &str) -> Option<f64> {
    let u = Url::parse(url).ok()?;
    for (k, v) in u.query_pairs() {
        if k == "bitrate" {
            if let Ok(bps) = v.parse::<f64>() {
                if bps > 0.0 {
                    return Some(bps / 1000.0);
                }
            }
        }
    }
    None
}

fn parse_dash_formats(xml: &str, duration_ms: Option<i64>) -> Vec<Format> {
    static REP_RE: OnceLock<Regex> = OnceLock::new();
    static ATTR_RE: OnceLock<Regex> = OnceLock::new();
    static BASE_RE: OnceLock<Regex> = OnceLock::new();
    let rep_re = REP_RE.get_or_init(|| Regex::new(r"(?is)<Representation\b([^>]*)>(.*?)</Representation>").unwrap());
    let attr_re = ATTR_RE.get_or_init(|| Regex::new(r#"(?is)([a-zA-Z_:][a-zA-Z0-9_:.-]*)\s*=\s*"([^"]*)""#).unwrap());
    let base_re = BASE_RE.get_or_init(|| Regex::new(r"(?is)<BaseURL[^>]*>(.*?)</BaseURL>").unwrap());

    let mut out: Vec<Format> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let dur_sec = duration_ms.map(|ms| ms as f64 / 1000.0);
    for cap in rep_re.captures_iter(xml) {
        let attrs_src = &cap[1];
        let inner = &cap[2];
        let mut attrs = std::collections::HashMap::new();
        for a in attr_re.captures_iter(attrs_src) {
            attrs.insert(a[1].to_ascii_lowercase(), html_unescape(&a[2]));
        }
        let Some(base) = base_re
            .captures(inner)
            .map(|c| html_unescape(c[1].trim()))
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let id = attrs.get("id").cloned().unwrap_or_else(|| format!("fb{}", out.len()));
        if !seen.insert(id.clone()) {
            continue;
        }
        let mime = attrs.get("mimetype").cloned().unwrap_or_default();
        let codecs = attrs.get("codecs").cloned().unwrap_or_default();
        let width = attrs.get("width").and_then(|s| s.parse::<i64>().ok());
        let height = attrs.get("height").and_then(|s| s.parse::<i64>().ok());
        let is_audio = mime.to_ascii_lowercase().starts_with("audio/")
            || (width.is_none() && height.is_none() && {
                let c = codecs.to_ascii_lowercase();
                c.starts_with("mp4a") || c.starts_with("opus") || c.starts_with("ec-3") || c.starts_with("ac-3")
            });
        let is_video = mime.to_ascii_lowercase().starts_with("video/") || width.is_some() || height.is_some();
        if !is_audio && !is_video {
            continue;
        }
        // ignore unknown/encrypted representations
        if mime.to_ascii_lowercase().contains("encrypted") {
            continue;
        }
        let bandwidth_kbps = attrs.get("bandwidth").and_then(|s| s.parse::<f64>().ok()).map(|b| b / 1000.0);
        let ext = if is_audio {
            if mime.to_ascii_lowercase() == "audio/webm" { "webm" } else { "m4a" }
        } else if mime.to_ascii_lowercase() == "video/webm" {
            "webm"
        } else {
            "mp4"
        };
        let filesize_approx = match (attrs.get("bandwidth").and_then(|s| s.parse::<f64>().ok()), dur_sec) {
            (Some(bw), Some(d)) => Some((bw / 8.0 * d).round() as u64),
            _ => None,
        };
        out.push(Format {
            format_id: id,
            ext: ext.to_string(),
            url: Some(base),
            protocol: "https".into(),
            format_note: Some(if is_audio { "DASH audio".into() } else { "DASH video".into() }),
            width: if is_audio { None } else { width },
            height: if is_audio { None } else { height },
            fps: None,
            vcodec: if is_audio { "none".into() } else if codecs.is_empty() { "unknown".into() } else { codecs.clone() },
            acodec: if is_audio { if codecs.is_empty() { "unknown".into() } else { codecs.clone() } } else { "none".into() },
            tbr: bandwidth_kbps,
            abr: if is_audio { bandwidth_kbps } else { None },
            asr: None,
            filesize: None,
            filesize_approx,
            dynamic_range: Some("SDR".into()),
            audio_channels: String::new(),
            language: None,
            mime_type: mime,
            quality_label: None,
            signature_cipher: None,
            content_length: None,
            last_modified: None,
            xtags: None,
        });
    }
    out
}

pub async fn extract(http: &reqwest::Client, input_url: &str) -> Result<VideoInfo> {
    let url = normalize_url(input_url)?;
    let parsed = Url::parse(&url).context("invalid Facebook URL")?;
    let wanted_id = url_video_id(&parsed);

    let resp = http
        .get(&url)
        .header("User-Agent", FB_UA)
        .header("Accept", FB_ACCEPT)
        .header("Accept-Language", FB_LANG)
        .header("Sec-Fetch-Mode", "navigate")
        .timeout(Duration::from_secs(30))
        .send()
        .await
        .with_context(|| format!("fetching Facebook page {}", url))?;
    let status = resp.status();
    let final_url = resp.url().to_string();
    let html = resp.text().await.context("reading Facebook page")?;
    if !status.is_success() {
        bail!("Facebook HTTP {} for {}", status.as_u16(), url);
    }

    extract_from_html(http, &html, &url, &final_url, wanted_id.as_deref()).await
}

async fn extract_from_html(
    http: &reqwest::Client,
    html: &str,
    url: &str,
    final_url: &str,
    wanted_id: Option<&str>,
) -> Result<VideoInfo> {
    let meta = parse_meta(html);

    static SCRIPT_RE: OnceLock<Regex> = OnceLock::new();
    let script_re = SCRIPT_RE.get_or_init(|| {
        Regex::new(r#"(?is)<script[^>]*\btype\s*=\s*"application/json"[^>]*>(.*?)</script>"#).unwrap()
    });
    let mut roots: Vec<Value> = Vec::new();
    for cap in script_re.captures_iter(html) {
        let body = &cap[1];
        if !(body.contains("browser_native_sd_url")
            || body.contains("browser_native_hd_url")
            || body.contains("videoDeliveryLegacyFields")
            || body.contains("video_owner")
            || body.contains("video_view_count"))
        {
            continue;
        }
        if let Ok(v) = serde_json::from_str::<Value>(body) {
            roots.push(v);
        }
    }
    let mut candidates: Vec<Candidate<'_>> = Vec::new();
    for root in &roots {
        let mut stack = Vec::new();
        collect_candidates(root, &mut stack, &mut candidates);
    }
    let chosen = if let Some(id) = wanted_id {
        candidates
            .iter()
            .find(|c| candidate_id(c).as_deref() == Some(id))
            .or_else(|| candidates.iter().find(|c| candidate_has_any_url(c)))
    } else {
        candidates.iter().find(|c| candidate_has_any_url(c))
    };
    let Some(cand) = chosen else {
        let hint = if html.contains("login") || html.contains("consent") {
            " (page may require login/cookies: try --cookies)"
        } else {
            ""
        };
        bail!("No public Facebook video data found for {}{}", url, hint);
    };
    let _ = final_url;

    let id = candidate_id(cand)
        .or_else(|| wanted_id.map(|s| s.to_string()))
        .ok_or_else(|| anyhow::anyhow!("Facebook video is missing its id"))?;

    let (sd, hd, dash_xml) = candidate_urls(cand);

    // Uploader/owner
    let owner = find_owner_id(cand);
    let owner_id = owner.as_ref().map(|(id, _, _)| id.clone());
    let mut uploader = owner.as_ref().and_then(|(_, name, _)| name.clone());
    let mut uploader_url = owner.as_ref().and_then(|(_, _, url)| url.clone());
    if uploader.is_none() {
        if let Some(oid) = &owner_id {
            for root in &roots {
                if let Some(found) = find_owner_in(root, oid) {
                    uploader = found.get("name").and_then(|x| x.as_str()).map(|s| s.to_string());
                    uploader_url = found.get("url").and_then(|x| x.as_str()).map(|s| s.to_string());
                    break;
                }
            }
        }
    }
    if uploader.is_none() {
        uploader = meta.map.get("og:title").and_then(|t| uploader_from_meta_title(t));
    }

    // Title / description
    let mut title = ancestor_text_field(cand, &["title"])
        .or_else(|| ancestor_text_field(cand, &["seo_llm_content"]))
        .unwrap_or_default();
    if title.is_empty() {
        let tt = meta.title_tag.trim();
        if !tt.is_empty() && !tt.eq_ignore_ascii_case("facebook") && !tt.eq_ignore_ascii_case("log in") {
            title = tt.to_string();
        } else if let Some(og) = meta.map.get("og:title") {
            let cleaned = og
                .split(" | ")
                .filter(|s| !s.eq_ignore_ascii_case("facebook"))
                .collect::<Vec<_>>()
                .join(" | ");
            title = if cleaned.trim().is_empty() { og.clone() } else { cleaned.trim().to_string() };
        }
    }
    if title.is_empty() {
        title = format!("Facebook video {}", id);
    }
    let description = ancestor_text_field(cand, &["message"])
        .or_else(|| meta.map.get("description").cloned())
        .or_else(|| meta.map.get("og:description").cloned());

    let dur_ms = duration_ms(cand);
    let duration = dur_ms.map(|ms| ms / 1000);
    let timestamp = ancestor_i64_field(cand, &["publish_time", "creation_time"]);
    let upload_date = timestamp.map(crate::extractor::soundcloud::format_date_ymd);
    let view_count = ancestor_i64_field(cand, &["play_count", "video_view_count", "view_count"])
        .or_else(|| roots.iter().find_map(|r| find_associated_view_count(r, &id)));
    let thumbnail = ancestor_uri_field(cand, &["thumbnailImage", "preferred_thumbnail", "image"])
        .or_else(|| meta.map.get("og:image").cloned());

    // Formats: progressive combined SD/HD first, then DASH video/audio.
    let mut formats: Vec<Format> = Vec::new();
    let mut dims = (None, None);
    for a in &cand.ancestors {
        if let Some(obj) = a.as_object() {
            if let (Some(w), Some(h)) = (
                obj.get("width").and_then(|x| x.as_i64()),
                obj.get("height").and_then(|x| x.as_i64()),
            ) {
                if w > 0 && h > 0 {
                    dims = (Some(w), Some(h));
                    break;
                }
            }
        }
    }
    let mut add_progressive = |format_id: &str, maybe_url: Option<String>| {
        let Some(u) = maybe_url else { return };
        let tbr = query_bitrate_kbps(&u);
        formats.push(Format {
            format_id: format_id.to_string(),
            ext: "mp4".into(),
            url: Some(u),
            protocol: "https".into(),
            format_note: None,
            width: dims.0,
            height: dims.1,
            fps: None,
            vcodec: "unknown".into(),
            acodec: "unknown".into(),
            tbr,
            abr: None,
            asr: None,
            filesize: None,
            filesize_approx: None,
            dynamic_range: Some("SDR".into()),
            audio_channels: String::new(),
            language: None,
            mime_type: "video/mp4".into(),
            quality_label: None,
            signature_cipher: None,
            content_length: None,
            last_modified: None,
            xtags: None,
        });
    };
    add_progressive("sd", sd);
    add_progressive("hd", hd);

    let mut dash = dash_xml;
    if dash.as_deref().map(|s| s.trim().is_empty()).unwrap_or(true) {
        if let Some(manifest_url) = cand
            .legacy
            .get("dash_manifest_url")
            .and_then(|x| x.as_str())
            .filter(|s| !s.is_empty())
        {
            if let Ok(r) = http
                .get(manifest_url)
                .header("User-Agent", FB_UA)
                .timeout(Duration::from_secs(20))
                .send()
                .await
            {
                if r.status().is_success() {
                    if let Ok(t) = r.text().await {
                        if t.contains("<MPD") {
                            dash = Some(t);
                        }
                    }
                }
            }
        }
    }
    if let Some(xml) = dash.as_deref().filter(|s| !s.trim().is_empty()) {
        formats.extend(parse_dash_formats(xml, dur_ms));
    }
    if formats.is_empty() {
        bail!("No video formats found for Facebook video {}", id);
    }

    let ext = if formats.iter().any(|f| f.ext == "mp4") {
        "mp4".to_string()
    } else {
        formats.first().map(|f| f.ext.clone()).unwrap_or_else(|| "mp4".into())
    };
    let thumbnails = thumbnail
        .as_ref()
        .map(|u| vec![json!({"url": u, "id": "0"})])
        .unwrap_or_default();

    Ok(VideoInfo {
        id,
        title,
        ext,
        uploader,
        uploader_id: owner_id,
        uploader_url,
        duration,
        duration_ms: dur_ms,
        view_count,
        timestamp,
        upload_date,
        thumbnail,
        thumbnails,
        description,
        webpage_url: Some(url.to_string()),
        extractor: "facebook".into(),
        formats,
        ..Default::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_facebook_urls() {
        assert!(is_facebook_url("https://www.facebook.com/watch/?v=10153231379946729"));
        assert!(is_facebook_url("https://m.facebook.com/reel/1535656380759655"));
        assert!(is_facebook_url("https://fb.watch/abcDEF/"));
        assert!(is_facebook_url("facebook.com/page/videos/123/"));
        assert!(!is_facebook_url("https://notfacebook.com/watch/?v=1"));
        assert!(!is_facebook_url("https://youtube.com/watch?v=dQw4w9WgXcQ"));
        assert!(!is_facebook_url("hello"));
    }

    #[test]
    fn normalizes_mobile_hosts_and_keeps_query() {
        let u = normalize_url("https://m.facebook.com/watch/?v=1535656380759655&_rdr").unwrap();
        assert!(u.starts_with("https://www.facebook.com/watch/?v=1535656380759655"));
        let u = normalize_url("https://m.facebook.com/reel/1535656380759655").unwrap();
        assert_eq!(u, "https://www.facebook.com/reel/1535656380759655");
    }

    #[test]
    fn unescapes_html_entities() {
        assert_eq!(html_unescape("a &amp; b &#xb7; c &#x1f346;"), "a & b · c 🍆");
        assert_eq!(html_unescape("plain"), "plain");
    }

    #[test]
    fn parses_mpd_formats() {
        let xml = r#"<?xml version="1.0"?><MPD><Period><AdaptationSet contentType="video"><Representation id="123v" bandwidth="1032325" codecs="av01.0.08M.08" mimeType="video/mp4" width="1080" height="1920"><BaseURL>https://video.example/v.mp4?a=1&amp;b=2</BaseURL><SegmentBase/></Representation></AdaptationSet><AdaptationSet contentType="audio"><Representation id="456a" bandwidth="51049" codecs="mp4a.40.5" mimeType="audio/mp4"><BaseURL>https://video.example/a.m4a</BaseURL><SegmentBase/></Representation></AdaptationSet></Period></MPD>"#;
        let fmts = parse_dash_formats(xml, Some(23360));
        assert_eq!(fmts.len(), 2);
        let v = &fmts[0];
        assert_eq!(v.format_id, "123v");
        assert_eq!(v.width, Some(1080));
        assert_eq!(v.height, Some(1920));
        assert_eq!(v.vcodec, "av01.0.08M.08");
        assert_eq!(v.acodec, "none");
        assert_eq!(v.url.as_deref(), Some("https://video.example/v.mp4?a=1&b=2"));
        let a = &fmts[1];
        assert_eq!(a.ext, "m4a");
        assert_eq!(a.vcodec, "none");
        assert_eq!(a.acodec, "mp4a.40.5");
        assert_eq!(a.abr, Some(51.049));
    }

    #[test]
    fn extracts_embedded_page_data() {
        let html = r#"<html><head><title>Test Clip</title><meta property="og:title" content="A | Test Clip | Tester"/><meta name="description" content="desc &amp; more"/></head><body>
        <script type="application/json">{"require":[[{"__bbox":{"data":{"video":{"owner":{"id":"42"},"title":{"text":"Test Clip"},"video_owner":{"id":"42","name":"Tester"},"publish_time":1700000000,"play_count":123,"playable_duration_in_ms":23360,"thumbnailImage":{"uri":"https://img.example/t.jpg"},"attachments":[{"media":{"id":"999","owner":{"id":"42"},"videoDeliveryLegacyFields":{"id":"999","browser_native_sd_url":"https://video.example/sd.mp4?bitrate=100000","browser_native_hd_url":"https://video.example/hd.mp4?bitrate=500000","dash_manifest_xml_string":null,"dash_manifest_url":null}}}]}}}}]]}</script></body></html>"#;
        let http = reqwest::Client::new();
        let info = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(extract_from_html(
                &http,
                html,
                "https://www.facebook.com/watch/?v=999",
                "https://www.facebook.com/watch/?v=999",
                Some("999"),
            ))
            .unwrap();
        assert_eq!(info.id, "999");
        assert_eq!(info.title, "Test Clip");
        assert_eq!(info.uploader.as_deref(), Some("Tester"));
        assert_eq!(info.uploader_id.as_deref(), Some("42"));
        assert_eq!(info.duration, Some(23));
        assert_eq!(info.duration_ms, Some(23360));
        assert_eq!(info.view_count, Some(123));
        assert_eq!(info.upload_date.as_deref(), Some("20231114"));
        assert_eq!(info.thumbnail.as_deref(), Some("https://img.example/t.jpg"));
        assert_eq!(info.formats.len(), 2);
        assert_eq!(info.formats[0].format_id, "sd");
        assert_eq!(info.formats[1].format_id, "hd");
    }
}
