//! HLS master-playlist parsing + segment downloading.
//! Fallback for videos whose legacy formats are SABR-only/capped but
//! whose player response carries an hlsManifestUrl (VisionOS/TV/iOS).
//! Rendition playlist URLs are themselves ready-to-stream URLs (-g).

use anyhow::{Context, Result};
use reqwest::Client;
use tokio::io::AsyncWriteExt;

use crate::output::OutputSink;

#[derive(Debug, Clone)]
pub struct Rendition {
    pub uri: String,
    pub bandwidth: u64,
    pub codecs: String,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub is_audio: bool,
    pub is_video: bool,
}

pub fn parse_master(text: &str) -> Vec<Rendition> {
    let mut out = Vec::new();
    let mut lines = text.lines().peekable();
    while let Some(line) = lines.next() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("#EXT-X-STREAM-INF:") {
            let attrs = parse_attrs(rest);
            if let Some(uri) = lines.next().map(|s| s.trim().to_string()) {
                if uri.starts_with('#') || uri.is_empty() { continue; }
                let codecs = attrs.get("CODECS").cloned().unwrap_or_default();
                let (w, h) = attrs.get("RESOLUTION").and_then(|r| {
                    let mut p = r.split('x');
                    let w = p.next()?.parse().ok(); let h = p.next()?.parse().ok();
                    Some((w, h))
                }).unwrap_or((None, None));
                let is_audio_only = attrs.get("CODECS").map(|c| {
                    let c = c.to_lowercase();
                    (c.contains("mp4a") || c.contains("opus") || c.contains("aac")) && !(c.contains("avc") || c.contains("vp9") || c.contains("av01") || c.contains("hev") || c.contains("hvc"))
                }).unwrap_or(false);
                out.push(Rendition {
                    uri,
                    bandwidth: attrs.get("BANDWIDTH").and_then(|b| b.parse().ok()).unwrap_or(0),
                    codecs, width: w, height: h,
                    is_audio: true, is_video: !is_audio_only,
                });
            }
        } else if let Some(rest) = line.strip_prefix("#EXT-X-MEDIA:") {
            let attrs = parse_attrs(rest);
            if attrs.get("TYPE").map(|t| t == "AUDIO").unwrap_or(false) {
                if let Some(uri) = attrs.get("URI") {
                    out.push(Rendition {
                        uri: uri.clone(),
                        bandwidth: attrs.get("BANDWIDTH").and_then(|b| b.parse().ok()).unwrap_or(0),
                        codecs: String::new(), width: None, height: None,
                        is_audio: true, is_video: false,
                    });
                }
            }
        }
    }
    out
}

fn parse_attrs(s: &str) -> std::collections::HashMap<String, String> {
    let mut out = std::collections::HashMap::new();
    // Split on commas not inside quotes.
    let mut parts: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut q = false;
    for c in s.chars() {
        if c == '"' { q = !q; cur.push(c); }
        else if c == ',' && !q { parts.push(std::mem::take(&mut cur)); }
        else { cur.push(c); }
    }
    if !cur.is_empty() { parts.push(cur); }
    for p in parts {
        if let Some((k, v)) = p.split_once('=') {
            out.insert(k.trim().to_string(), v.trim().trim_matches('"').to_string());
        }
    }
    out
}

pub fn itag_from_uri(uri: &str) -> Option<u64> {
    // Path-style: /itag/140/...
    if let Some(idx) = uri.find("/itag/") {
        let rest = &uri[idx + 6..];
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        if let Ok(n) = digits.parse() { return Some(n); }
    }
    // Query/encoded style: itag=140, itag%3D140, itag%253D140 (sgovp params)
    for pat in ["itag%253D", "itag%3D", "itag="] {
        if let Some(idx) = uri.find(pat) {
            let rest = &uri[idx + pat.len()..];
            let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
            if let Ok(n) = digits.parse() { return Some(n); }
        }
    }
    None
}

pub async fn fetch_master(http: &Client, url: &str) -> Result<Vec<Rendition>> {
    let text = http.get(url).send().await.context("fetching HLS master")?.text().await.context("reading HLS master")?;
    Ok(parse_master(&text))
}

pub fn best_video(renditions: &[Rendition]) -> Option<&Rendition> {
    renditions.iter().filter(|r| r.is_video).max_by_key(|r| (r.height.unwrap_or(0), r.bandwidth))
}
pub fn best_audio(renditions: &[Rendition]) -> Option<&Rendition> {
    renditions.iter().filter(|r| r.is_audio && !r.is_video).max_by_key(|r| r.bandwidth)
}

/// Download a media playlist's segments (init segment first) into dest (.part then rename).
pub async fn download_hls(http: &Client, playlist_url: &str, dest: &std::path::Path, quiet: bool, out: &OutputSink) -> Result<u64> {
    let text = http.get(playlist_url).send().await.context("fetching HLS media playlist")?.text().await.context("reading HLS media playlist")?;
    let mut segments: Vec<String> = Vec::new();
    let mut init_seg: Option<String> = None;
    for line in text.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("#EXT-X-MAP:") {
            let attrs = parse_attrs(rest);
            if let Some(u) = attrs.get("URI") { init_seg = Some(u.clone()); }
        } else if !line.is_empty() && !line.starts_with('#') {
            segments.push(line.to_string());
        }
    }
    if segments.is_empty() { anyhow::bail!("HLS media playlist has no segments"); }
    let part = std::path::Path::new(&format!("{}.part", dest.display())).to_path_buf();
    if let Some(parent) = part.parent() { tokio::fs::create_dir_all(parent).await.ok(); }
    let mut file = tokio::fs::OpenOptions::new().create(true).write(true).truncate(true).open(&part).await?;
    let mut total: u64 = 0;
    let fetch_one = |url: String| {
        let http = http.clone();
        async move {
            let bytes = http.get(&url).send().await?.error_for_status()?.bytes().await?;
            Ok::<_, anyhow::Error>(bytes)
        }
    };
    if let Some(init) = init_seg {
        let b = fetch_one(init).await?;
        file.write_all(&b).await?;
        total += b.len() as u64;
    }
    let n = segments.len();
    for (i, seg) in segments.into_iter().enumerate() {
        let b = fetch_one(seg).await?;
        file.write_all(&b).await?;
        total += b.len() as u64;
        if !quiet { out.stderr(&format!("\r[HLS] {}/{} segments   ", i + 1, n)); }
    }
    file.flush().await.ok();
    if !quiet { out.stderr_ln(""); }
    drop(file);
    tokio::fs::rename(&part, dest).await.context("finalizing HLS download")?;
    Ok(total)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parse_master_playlist() {
        let m = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=800000,CODECS=\"avc1.4d401f,mp4a.40.2\",RESOLUTION=1280x720\nhttps://x/itag/136/index.m3u8\n#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"a\",URI=\"https://x/itag/251/index.m3u8\"\n";
        let r = parse_master(m);
        assert_eq!(r.len(), 2);
        assert_eq!(r[0].height, Some(720));
        assert!(r[1].is_audio && !r[1].is_video);
        assert_eq!(itag_from_uri(&r[1].uri), Some(251));
    }
}
