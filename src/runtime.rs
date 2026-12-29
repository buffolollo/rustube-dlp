//! Persistent, thread-safe Tokio runtime and pooled HTTP/TLS clients.
//!
//! Keeping both the Tokio runtime and `reqwest::Client` instances resident in
//! RAM across JNI calls eliminates process startup overhead and reuses TLS
//! sessions, HTTP/2 connections, and cookies safely across concurrent threads.

use anyhow::{Context, Result};
use once_cell::sync::{Lazy, OnceCell};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::RwLock;
use std::time::{Duration, Instant};

use crate::util;

const SESSION_TTL: Duration = Duration::from_secs(30 * 60);
const MAX_POOLED_CLIENTS: usize = 16;

struct PooledClient {
    client: reqwest::Client,
    created_at: Instant,
    generation: u64,
}

static RUNTIME: OnceCell<tokio::runtime::Runtime> = OnceCell::new();
static NEXT_GEN: AtomicU64 = AtomicU64::new(1);
type PoolKey = (Option<String>, Option<String>); // (proxy, cookies file)
static HTTP_POOL: Lazy<RwLock<HashMap<PoolKey, PooledClient>>> =
    Lazy::new(|| RwLock::new(HashMap::new()));

/// Return the process-wide multi-threaded Tokio runtime, initializing it once.
pub fn runtime() -> Result<&'static tokio::runtime::Runtime> {
    RUNTIME.get_or_try_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .thread_name("rustube-dlp-worker")
            .build()
            .context("initializing Tokio runtime")
    })
}

/// Parse a Netscape cookies.txt into (domain, path, name, value) tuples.
fn parse_cookies_file(text: &str) -> Vec<(String, String, String, String)> {
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.strip_prefix("#HttpOnly_").unwrap_or(line);
        if line.starts_with('#') || line.trim().is_empty() { continue; }
        let p: Vec<&str> = line.splitn(7, '\t').collect();
        if p.len() < 7 { continue; }
        out.push((p[0].to_string(), p[2].to_string(), p[5].to_string(), p[6].to_string()));
    }
    out
}

fn load_cookie_jar(path: &str) -> Result<std::sync::Arc<reqwest::cookie::Jar>> {
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("reading cookies file {}", path))?;
    let jar = reqwest::cookie::Jar::default();
    for (domain, cpath, name, value) in parse_cookies_file(&text) {
        let host = domain.trim_start_matches('.');
        let base_path = if cpath.starts_with('/') { cpath.as_str() } else { "/" };
        let url = format!("https://{}{}", host, base_path);
        if let Ok(u) = url.parse::<reqwest::Url>() {
            jar.add_cookie_str(&format!("{}={}; Domain={}; Path={}", name, value, domain, base_path), &u);
        }
    }
    Ok(std::sync::Arc::new(jar))
}

fn build_client(proxy: Option<&str>, cookies: Option<&str>) -> Result<reqwest::Client> {
    let mut b = reqwest::Client::builder()
        .user_agent(util::HTTP_USER_AGENT)
        .redirect(reqwest::redirect::Policy::limited(10))
        // NOTE: no total .timeout() — that would kill long downloads.
        // Idle/connect bounds only; InnerTube calls set their own per-request timeout.
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(60))
        .tcp_keepalive(Duration::from_secs(30));
    if let Some(p) = proxy {
        b = b.proxy(reqwest::Proxy::all(p).context("invalid --proxy")?);
    }
    if let Some(cp) = cookies {
        b = b.cookie_provider(load_cookie_jar(cp)?);
    } else {
        b = b.cookie_store(true);
    }
    b.build().context("building HTTP client")
}

/// Get a cloned `reqwest::Client` (cheap `Arc` clone) and its session
/// generation for the given proxy key.
pub fn get_http_client(proxy: Option<&str>, cookies: Option<&str>) -> Result<(reqwest::Client, u64)> {
    let key: PoolKey = (proxy.map(|s| s.to_string()), cookies.map(|s| s.to_string()));
    let now = Instant::now();
    {
        let guard = HTTP_POOL.read().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = guard.get(&key) {
            if now.duration_since(entry.created_at) < SESSION_TTL {
                return Ok((entry.client.clone(), entry.generation));
            }
        }
    }
    // Build outside the lock so concurrent proxy configs do not block each other.
    let client = build_client(proxy, cookies)?;
    let mut guard = HTTP_POOL.write().unwrap_or_else(|e| e.into_inner());
    let now = Instant::now();
    if let Some(entry) = guard.get(&key) {
        if now.duration_since(entry.created_at) < SESSION_TTL {
            return Ok((entry.client.clone(), entry.generation));
        }
    }
    if guard.len() >= MAX_POOLED_CLIENTS && !guard.contains_key(&key) {
        if let Some(oldest_key) = guard
            .iter()
            .min_by_key(|(_, v)| v.created_at)
            .map(|(k, _)| k.clone())
        {
            guard.remove(&oldest_key);
        }
    }
    let generation = NEXT_GEN.fetch_add(1, Ordering::Relaxed);
    guard.insert(
        key,
        PooledClient {
            client: client.clone(),
            created_at: now,
            generation,
        },
    );
    Ok((client, generation))
}

/// Drop the cached client for `proxy` only if its generation still matches
/// `observed_gen`, so in-flight calls keep their cloned client intact while
/// subsequent calls obtain a fresh cookie store.
pub fn invalidate_http_session(proxy: Option<&str>, observed_gen: u64) {
    let mut guard = HTTP_POOL.write().unwrap_or_else(|e| e.into_inner());
    guard.retain(|k, entry| !(k.0.as_deref() == proxy && entry.generation == observed_gen));
}

#[cfg(test)]
mod tests {
    use super::parse_cookies_file;
    #[test]
    fn parses_netscape_cookies() {
        let text = "# Netscape HTTP Cookie File\n.youtube.com\tTRUE\t/\tTRUE\t1893456000\tVISITOR_INFO1_LIVE\tabc123\n#HttpOnly_.youtube.com\tTRUE\t/\tFALSE\t1893456000\tSID\tx\tval\nbadline\n";
        let cookies = parse_cookies_file(text);
        assert_eq!(cookies.len(), 2);
        assert_eq!(cookies[0].2, "VISITOR_INFO1_LIVE");
        assert_eq!(cookies[1].2, "SID");
        assert_eq!(cookies[1].3, "x\tval");
    }
}
