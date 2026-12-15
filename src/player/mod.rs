//! Player JS fetching/caching + pure-Rust sig/n handling.
//!
//! Cache lives in `./.cache/rustube-dlp/player/<player-id>/base.js`
//! (project-local, per workspace rules — no /tmp, no $HOME cache in v1).
//! Set YTDLP_RUST_CACHE_DIR to override (must still be inside the project).

pub mod js;
pub mod transpile;

use anyhow::{Context, Result};
use reqwest::Client;
use std::path::PathBuf;
use std::sync::OnceLock;

pub struct Player {
    pub id: String,
    pub js: String,
    pub program: transpile::Program,
}

fn cache_dir() -> PathBuf {
    if let Ok(d) = std::env::var("YTDLP_RUST_CACHE_DIR") {
        if !d.is_empty() { return PathBuf::from(d); }
    }
    PathBuf::from(".cache").join("rustube-dlp").join("player")
}

fn player_id_from_url(url: &str) -> String {
    // https://www.youtube.com/s/player/<id>/player_.../base.js
    let mut parts = url.split('/');
    while let Some(p) = parts.next() {
        if p == "player" {
            if let Some(id) = parts.next() { return id.to_string(); }
        }
    }
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    let mut h = DefaultHasher::new(); url.hash(&mut h);
    format!("{:x}", h.finish())
}

static CACHE: OnceLock<std::collections::HashMap<String, std::sync::Arc<Player>>> = OnceLock::new();

pub async fn load_player(http: &Client, js_url: &str) -> Result<std::sync::Arc<Player>> {
    let id = player_id_from_url(js_url);
    {
        let map = CACHE.get_or_init(std::collections::HashMap::new);
        if let Some(p) = map.get(&id) { return Ok(p.clone()); }
    }
    let dir = cache_dir().join(&id);
    let file = dir.join("base.js");
    let js = if let Ok(content) = tokio::fs::read_to_string(&file).await {
        if !content.is_empty() { content } else { fetch(http, js_url).await? }
    } else {
        let content = fetch(http, js_url).await?;
        let _ = tokio::fs::create_dir_all(&dir).await;
        let _ = tokio::fs::write(&file, &content).await;
        content
    };
    let stmts = js::parse(&js).map_err(|e| anyhow::anyhow!("failed to parse player JS with pure-Rust parser: {}", e))?;
    let program = transpile::build_program(&stmts);
    let player = std::sync::Arc::new(Player { id: id.clone(), js, program });
    // insert into cache (best effort; race-safe enough for CLI single-run)
    if let Some(map) = CACHE.get() {
        // cannot mutate through OnceLock< HashMap > without interior mutability;
        // CLI is short-lived, so simply return the freshly built player.
        let _ = map;
    }
    Ok(player)
}

async fn fetch(http: &Client, url: &str) -> Result<String> {
    http.get(url).send().await?.text().await.context("fetching player JS")
}

/// Resolve one signatureCipher entry ("s=...&sp=sig&url=...") to a full URL.
/// Returns Err(Unsupported) in the anyhow chain message when the current
/// player's decipher shape is not yet transpiled (Phase-2 roadmap).
pub async fn decipher_cipher(http: &Client, js_url: &str, cipher: &str) -> Result<String> {
    let mut s_val: Option<String> = None;
    let mut sp: Option<String> = None;
    let mut base_url: Option<String> = None;
    for part in cipher.split('&') {
        if let Some((k, v)) = part.split_once('=') {
            let v = urlencoding_decode(v);
            match k { "s" => s_val = Some(v), "sp" => sp = Some(v), "url" => base_url = Some(v), _ => {} }
        }
    }
    let (s, sp, base) = match (s_val, sp, base_url) {
        (Some(s), Some(sp), Some(u)) => (s, sp, u),
        _ => anyhow::bail!("malformed signatureCipher: {}", &cipher[..cipher.len().min(120)]),
    };
    let player = load_player(http, js_url).await?;
    let sig = transpile::decipher(&player.program, &s).context("sig transpiler")?;
    let _ = &player;
    let sep = if base.contains('?') { "&" } else { "?" };
    Ok(format!("{}{}{}={}", base, sep, sp, urlencoding_encode(&sig)))
}

/// Apply the `n` throttling-parameter transform to a URL, if present.
/// Phase 2: the current player's n-function is not in classic split/join
/// form; JS-less clients (android/ios/...) currently return URLs that work
/// without it (verified live), so this is a no-op pass-through today and
/// becomes mandatory for WEB formats once Phase-2 lands.
pub fn transform_n(url: &str) -> Result<String> {
    Ok(url.to_string())
}

fn urlencoding_decode(s: &str) -> String {
    // minimal percent-decode (signatureCipher values are percent-encoded)
    let mut out = Vec::with_capacity(s.len());
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(v) = u8::from_str_radix(std::str::from_utf8(&b[i+1..i+3]).unwrap_or(""), 16) {
                out.push(v); i += 3; continue;
            }
        }
        out.push(b[i]); i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn urlencoding_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cipher_parse() {
        assert_eq!(urlencoding_decode("a%26b%3D"), "a&b=");
        assert_eq!(player_id_from_url("https://www.youtube.com/s/player/abc123/player_es6_tcl.vflset/en_US/base.js"), "abc123");
    }
}
