//! Search over YouTube (`ytsearch:`), YouTube Music (`ytmsearch:`) via the
//! InnerTube `youtubei/v1/search` endpoint, and SoundCloud (`scsearch:`)
//! via api-v2.soundcloud.com/search — no JS, no scraping.
//!
//! Syntax (yt-dlp compatible superset):
//! - `ytsearch:<query>` / `ytsearch<N>:<query>` / `ytsearchall:<query>`
//! - `ytmsearch:<query>` / `ytmsearch<N>:<query>` / `ytmsearchall:<query>`
//!   (plus `ytmusicsearch` aliases). `ytmsearch` is the historical yt-dlp
//!   prefix (dropped upstream in newer yt-dlp, still recognised here).
//! - `scsearch:<query>` / `scsearch<N>:<query>` / `scsearchall:<query>`
//!   (plus `soundcloudsearch` aliases).
//! - Search-results URLs: `youtube.com/results?search_query=...`,
//!   `music.youtube.com/search?q=...`, `soundcloud.com/search?q=...`
//! - Bare words via `--default-search` (see `classify_inputs`).
//!
//! Counts: a plain prefix means "1 result" when downloading, but listing
//! modes (-j/-J/--flat-playlist/-s/--get-*) fetch one page (20) so the
//! output is actually useful; an explicit `N` / `all` is honoured in every
//! mode. `ytsearch0:` = all (yt-dlp parity). Pagination follows
//! continuation tokens (`continuationItemRenderer` for WEB,
//! `nextContinuationData.continuation` for WEB_REMIX) with safety caps.

use anyhow::{Context, Result};
use reqwest::Client;
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::HashSet;

use crate::extractor::youtube::{client_by_name, InnertubeClient};
use crate::output::OutputSink;

/// Safety caps for `…all:` searches (see module docs).
pub const ALL_CAP_ENTRIES: usize = 1000;
pub const ALL_CAP_PAGES: usize = 60;
/// Entries fetched for implicit-count searches in listing modes.
pub const LISTING_PAGE: usize = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchKind {
    Youtube,
    Music,
    Soundcloud,
}

impl SearchKind {
    pub fn extractor(&self) -> &'static str {
        match self {
            SearchKind::Youtube => "youtube:search",
            SearchKind::Music => "youtube:music:search",
            SearchKind::Soundcloud => "soundcloud:search",
        }
    }
    /// Playlist id / prefix used in -J output (stable, yt-dlp flavoured).
    pub fn id_prefix(&self) -> &'static str {
        match self {
            SearchKind::Youtube => "ytsearch",
            SearchKind::Music => "ytmsearch",
            SearchKind::Soundcloud => "scsearch",
        }
    }
    pub fn host(&self) -> &'static str {
        match self {
            SearchKind::Youtube => "www.youtube.com",
            SearchKind::Music => "music.youtube.com",
            SearchKind::Soundcloud => "soundcloud.com",
        }
    }
    pub fn watch_url(&self, video_id: &str) -> String {
        match self {
            SearchKind::Soundcloud => {
                format!("https://api.soundcloud.com/tracks/soundcloud%3Atracks%3A{}", video_id)
            }
            _ => format!("https://{}/watch?v={}", self.host(), video_id),
        }
    }
    pub fn results_url(&self, query: &str) -> String {
        let enc: String = url::form_urlencoded::byte_serialize(query.as_bytes()).collect();
        match self {
            SearchKind::Youtube => format!("https://www.youtube.com/results?search_query={}", enc),
            SearchKind::Music => format!("https://music.youtube.com/search?q={}", enc),
            SearchKind::Soundcloud => format!("https://soundcloud.com/search?q={}", enc),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SearchCount {
    /// No explicit `N`: 1 when downloading, one page (20) when listing.
    Implicit,
    Exact(usize),
    All,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchRequest {
    pub kind: SearchKind,
    pub query: String,
    pub count: SearchCount,
}

impl SearchRequest {
    /// Resolve how many entries to fetch for the given operating mode.
    pub fn resolve(&self, listing: bool) -> usize {
        match self.count {
            SearchCount::All => ALL_CAP_ENTRIES,
            SearchCount::Exact(n) => n,
            SearchCount::Implicit => {
                if listing {
                    LISTING_PAGE
                } else {
                    1
                }
            }
        }
    }
}

/// One flat search-result entry (no formats — like yt-dlp `--flat-playlist`).
#[derive(Debug, Clone, Serialize)]
pub struct SearchEntry {
    #[serde(rename = "_type")]
    pub typ: String,
    pub id: String,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uploader: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uploader_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub channel: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub channel_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub view_count: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thumbnail: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub thumbnails: Vec<Value>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub genres: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub artists: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub track: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timestamp: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub modified_timestamp: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub release_timestamp: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub license: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub like_count: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub comment_count: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repost_count: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub formats: Option<Value>,
    #[serde(rename = "__x_forwarded_for_ip", skip_serializing_if = "Option::is_none")]
    pub x_forwarded_for_ip: Option<Value>,
    pub url: String,
    pub webpage_url: String,
    pub extractor: String,
    /// yt-dlp flat-entry key (`ie_key: "Youtube"`), for schema compat.
    pub ie_key: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub channel_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uploader_url: Option<String>,
    #[serde(skip)]
    #[allow(dead_code)] // informational; kind is in `extractor`/`url` too
    pub is_music: bool,
}

impl SearchEntry {
    /// Fill channel/uploader URLs from channel_id (yt-dlp flat shape).
    fn refresh_channel_urls(&mut self) {
        if let Some(id) = self.channel_id.clone() {
            let u = format!("https://www.youtube.com/channel/{}", id);
            self.channel_url = Some(u.clone());
            if self.uploader_id.is_none() {
                self.uploader_id = Some(id);
            }
            self.uploader_url = Some(u);
        }
    }

    /// URL to feed back into the extractor when expanding a search hit for
    /// download. SoundCloud flat entries keep yt-dlp's API `url` while
    /// `webpage_url` is the human track permalink our extractor fetches.
    pub fn download_url(&self) -> String {
        if self.extractor.starts_with("soundcloud") {
            self.webpage_url.clone()
        } else {
            self.url.clone()
        }
    }
}

impl SearchEntry {
    pub(crate) fn new(kind: SearchKind, id: String, title: String) -> Self {
        let url = kind.watch_url(&id);
        SearchEntry {
            typ: "url".into(),
            id,
            title,
            uploader: None,
            uploader_id: None,
            channel: None,
            channel_id: None,
            duration: None,
            view_count: None,
            thumbnail: None,
            thumbnails: Vec::new(),
            tags: Vec::new(),
            genres: Vec::new(),
            artists: Vec::new(),
            track: None,
            description: None,
            timestamp: None,
            modified_timestamp: None,
            release_timestamp: None,
            license: None,
            like_count: None,
            comment_count: None,
            repost_count: None,
            formats: None,
            x_forwarded_for_ip: None,
            url: url.clone(),
            webpage_url: url,
            extractor: kind.extractor().into(),
            ie_key: match kind {
                SearchKind::Soundcloud => "Soundcloud".into(),
                _ => "Youtube".into(),
            },
            channel_url: None,
            uploader_url: None,
            is_music: matches!(kind, SearchKind::Music),
        }
    }
}

// ---------------------------------------------------------------------------
// Prefix / results-URL parsing
// ---------------------------------------------------------------------------

/// Parse `ytsearch[N|all]:q` / `ytmsearch…:q` / `ytmusicsearch…:q` /
/// `scsearch[N|all]:q` / `soundcloudsearch…:q`.
/// Returns None when `input` does not start with a search prefix.
pub fn parse_search_prefix(input: &str) -> Option<SearchRequest> {
    let s = input.trim();
    let lower = s.to_lowercase();
    // Longest names first so `ytsearchall` wins over `ytsearch`.
    const NAMES: &[(&str, SearchKind, bool)] = &[
        ("soundcloudsearchall", SearchKind::Soundcloud, true),
        ("soundcloudsearch", SearchKind::Soundcloud, false),
        ("scsearchall", SearchKind::Soundcloud, true),
        ("scsearch", SearchKind::Soundcloud, false),
        ("ytmusicsearchall", SearchKind::Music, true),
        ("ytmusicsearch", SearchKind::Music, false),
        ("ytmsearchall", SearchKind::Music, true),
        ("ytmsearch", SearchKind::Music, false),
        ("ytsearchall", SearchKind::Youtube, true),
        ("ytsearch", SearchKind::Youtube, false),
    ];
    for (name, kind, all) in NAMES {
        let Some(rest) = lower.strip_prefix(name) else { continue };
        if *all {
            rest.strip_prefix(':')?;
            let q = &s[name.len() + 1..];
            return Some(SearchRequest {
                kind: *kind,
                query: q.trim().to_string(),
                count: SearchCount::All,
            });
        }
        // Optional digits (count) then ':'.
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        let after = &rest[digits.len()..];
        after.strip_prefix(':')?;
        // Query text must come from the original (preserve case).
        let q = &s[name.len() + digits.len() + 1..];
        let count = if digits.is_empty() {
            SearchCount::Implicit
        } else {
            match digits.parse::<usize>().unwrap_or(0) {
                0 => SearchCount::All, // ytsearch0: == all (yt-dlp parity)
                n => SearchCount::Exact(n),
            }
        };
        return Some(SearchRequest {
            kind: *kind,
            query: q.trim().to_string(),
            count,
        });
    }
    None
}

/// Parse `youtube.com/results?search_query=…` / `music.youtube.com/search?q=…`.
pub fn parse_search_url(input: &str) -> Option<SearchRequest> {
    let url = url::Url::parse(input.trim()).ok()?;
    let host = url.host_str()?.to_ascii_lowercase();
    let is_soundcloud_host = host == "soundcloud.com" || host.ends_with(".soundcloud.com");
    if is_soundcloud_host {
        if !url.path().starts_with("/search") {
            return None;
        }
        let q = url
            .query_pairs()
            .find(|(k, _)| k == "q")
            .map(|(_, v)| v.into_owned())?;
        if q.trim().is_empty() {
            return None;
        }
        return Some(SearchRequest {
            kind: SearchKind::Soundcloud,
            query: q,
            count: SearchCount::Implicit,
        });
    }
    let is_music_host = host.contains("music.");
    let is_yt_host = host.contains("youtube.") || host == "youtu.be";
    if !is_yt_host && !is_music_host {
        return None;
    }
    let param = if is_music_host {
        ("q", SearchKind::Music)
    } else {
        ("search_query", SearchKind::Youtube)
    };
    if !(url.path() == "/results" || url.path() == "/search") {
        return None;
    }
    let q = url
        .query_pairs()
        .find(|(k, _)| k.as_ref() == param.0)
        .map(|(_, v)| v.into_owned())?;
    if q.trim().is_empty() {
        return None;
    }
    Some(SearchRequest {
        kind: param.1,
        query: q,
        count: SearchCount::Implicit,
    })
}

/// True when `input` is a standalone video reference (URL or bare 11-char ID)
/// — i.e. not a word that should be folded into a query.
fn is_video_token(input: &str) -> bool {
    if input.len() == 11
        && input.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        && !input.contains("://")
    {
        // Ambiguous with an 11-char bare word, but yt-dlp treats a bare
        // 11-char ID as a video too; only when it is not being absorbed
        // (see classify_inputs) does this matter.
        return true;
    }
    if crate::extractor::soundcloud::is_soundcloud_url(input) {
        return parse_search_url(input).is_none();
    }
    if crate::extractor::facebook::is_facebook_url(input) {
        return true;
    }
    crate::extractor::parse_video_id(input).is_ok()
        && (input.contains('.') || input.contains('/'))
}

fn is_plain_word(input: &str) -> bool {
    !input.contains("://")
        && !input.contains('/')
        && parse_search_prefix(input).is_none()
        && parse_search_url(input).is_none()
}

/// What one CLI positional / batch line turned into.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InputItem {
    Video(String),
    Search(SearchRequest),
}

pub struct ClassifyOutput {
    pub items: Vec<InputItem>,
    /// First bare-word query guessed under auto/auto_warning (for warnings).
    pub guessed_query: Option<String>,
}

const DEFAULT_SEARCH_VALUES: &[&str] = &[
    "auto",
    "auto_warning",
    "fixup_error",
    "error",
    "ytsearch",
    "ytsearchall",
    "ytmsearch",
    "ytmsearchall",
    "ytmusicsearch",
    "ytmusicsearchall",
    "scsearch",
    "scsearchall",
    "soundcloudsearch",
    "soundcloudsearchall",
];

fn bare_default(default_search: &str) -> Option<(SearchKind, SearchCount)> {
    match default_search {
        "ytsearch" => Some((SearchKind::Youtube, SearchCount::Implicit)),
        "ytsearchall" => Some((SearchKind::Youtube, SearchCount::All)),
        "ytmsearch" | "ytmusicsearch" => Some((SearchKind::Music, SearchCount::Implicit)),
        "ytmsearchall" | "ytmusicsearchall" => Some((SearchKind::Music, SearchCount::All)),
        "scsearch" | "soundcloudsearch" => Some((SearchKind::Soundcloud, SearchCount::Implicit)),
        "scsearchall" | "soundcloudsearchall" => Some((SearchKind::Soundcloud, SearchCount::All)),
        _ => None, // auto / auto_warning / fixup_error / error
    }
}

/// Classify positional tokens (argv words and/or batch-file lines) into
/// video inputs and search requests.
///
/// - Search prefixes and results URLs start a search; following plain
///   words (e.g. `rustube-dlp ytsearch:shape of you`, unquoted) are folded
///   into that query until the next URL/ID/prefix token.
/// - Bare words start a search using `--default-search` (`auto` guesses
///   YouTube and records the guess; `error` rejects non-URLs).
pub fn classify_inputs(tokens: &[String], default_search: &str) -> Result<ClassifyOutput> {
    let ds = default_search.trim().to_lowercase();
    if !DEFAULT_SEARCH_VALUES.contains(&ds.as_str()) {
        anyhow::bail!(
            "invalid --default-search '{}' (expected one of: {})",
            default_search,
            DEFAULT_SEARCH_VALUES.join(", ")
        );
    }
    let mut items: Vec<InputItem> = Vec::new();
    let mut guessed_query: Option<String> = None;
    // Index of the pending search item plain words may still fold into.
    let mut pending: Option<usize> = None;

    let flush_check = |items: &[InputItem], idx: Option<usize>| -> Result<()> {
        if let Some(i) = idx {
            if let InputItem::Search(r) = &items[i] {
                if r.query.trim().is_empty() {
                    anyhow::bail!(
                        "empty search query (usage: {}:<query>, e.g. {}:lofi beats)",
                        r.kind.id_prefix(),
                        r.kind.id_prefix()
                    );
                }
            }
        }
        Ok(())
    };

    for tok in tokens {
        let t = tok.trim();
        if t.is_empty() {
            continue;
        }
        if let Some(mut req) = parse_search_prefix(t) {
            flush_check(&items, pending)?;
            if req.query.is_empty() && matches!(req.count, SearchCount::Implicit) {
                // `ytsearch:` with the query following as separate words.
                req.query = String::new();
            } else if req.query.is_empty() {
                // `ytsearch5:` / `ytsearchall:` followed by words: same —
                // words are folded in below; emptiness checked on flush.
            }
            items.push(InputItem::Search(req));
            pending = Some(items.len() - 1);
            continue;
        }
        // Plain words fold into a pending search first (so an 11-char word
        // inside an unquoted query is not mistaken for a bare video ID).
        if let Some(i) = pending {
            if is_plain_word(t) {
                if let InputItem::Search(r) = &mut items[i] {
                    if !r.query.is_empty() {
                        r.query.push(' ');
                    }
                    r.query.push_str(t);
                    continue;
                }
            }
        }
        if is_video_token(t) {
            flush_check(&items, pending)?;
            items.push(InputItem::Video(t.to_string()));
            pending = None;
            continue;
        }
        if let Some(req) = parse_search_url(t) {
            flush_check(&items, pending)?;
            items.push(InputItem::Search(req));
            pending = None; // a results URL is a complete input
            continue;
        }
        // Bare word (no pending search): start a search per --default-search.
        // Start a bare-word search per --default-search.
        flush_check(&items, pending)?;
        let (kind, count) = match bare_default(&ds) {
            Some(v) => v,
            None if ds == "error" => {
                anyhow::bail!(
                    "not a URL: '{}' (--default-search error; use a video URL or a \
                     ytsearch:/ytmsearch: prefix, or change --default-search)",
                    t
                );
            }
            None => {
                if guessed_query.is_none() {
                    guessed_query = Some(t.to_string());
                }
                (SearchKind::Youtube, SearchCount::Implicit)
            }
        };
        items.push(InputItem::Search(SearchRequest {
            kind,
            query: t.to_string(),
            count,
        }));
        pending = Some(items.len() - 1);
    }
    flush_check(&items, pending)?;
    Ok(ClassifyOutput {
        items,
        guessed_query,
    })
}

// ---------------------------------------------------------------------------
// InnerTube search requests
// ---------------------------------------------------------------------------

fn search_context(client: &InnertubeClient) -> Value {
    json!({
        "clientName": client.client_name,
        "clientVersion": client.client_version,
        "hl": "en",
        "gl": "US",
        "utcOffsetMinutes": 0,
    })
}

async fn search_page(
    http: &Client,
    client: &InnertubeClient,
    origin: &str,
    body: &Value,
) -> Result<Value> {
    let url = format!(
        "https://www.youtube.com/youtubei/v1/search?key={}&prettyPrint=false",
        // Same well-known key as the player requests (see youtube.rs).
        crate::extractor::youtube::API_KEY
    );
    let resp = http
        .post(&url)
        .timeout(std::time::Duration::from_secs(30))
        .header("User-Agent", client.user_agent)
        .header("Content-Type", "application/json")
        .header("X-YouTube-Client-Name", client.client_id.to_string())
        .header("X-YouTube-Client-Version", client.client_version)
        .header("Origin", origin)
        .json(body)
        .send()
        .await
        .with_context(|| format!("InnerTube {} search request failed", client.name))?;
    let status = resp.status();
    let text = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        anyhow::bail!(
            "InnerTube {} search HTTP {}: {}",
            client.name,
            status,
            &text[..text.len().min(300)]
        );
    }
    Ok(serde_json::from_str(&text).context("invalid InnerTube search JSON")?)
}

/// YouTube Music "Songs" tab params (captured from the live
/// music.youtube.com search page 2026-12-15). If YouTube rotates these,
/// the unfiltered fallback in `search()` still returns playable videos.
const MUSIC_SONGS_PARAMS: &str = "EgWKAQIIAWoSEAQQAxAFEAoQCRAVEBAQDhAR";

async fn search_with(
    http: &Client,
    client: &InnertubeClient,
    kind: SearchKind,
    query: &str,
    params: Option<&str>,
    want: usize,
    verbose: bool,
    sink: &OutputSink,
) -> Result<Vec<SearchEntry>> {
    let origin = match kind {
        SearchKind::Youtube => "https://www.youtube.com",
        SearchKind::Music => "https://music.youtube.com",
        SearchKind::Soundcloud => "https://soundcloud.com",
    };
    let ctx = search_context(client);
    let mut out: Vec<SearchEntry> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut continuation: Option<String> = None;
    let mut page = 0usize;

    loop {
        page += 1;
        let body = match &continuation {
            None => {
                let mut b = json!({"context": {"client": ctx}, "query": query});
                if let Some(p) = params {
                    b["params"] = json!(p);
                }
                b
            }
            Some(tok) => json!({"context": {"client": ctx}, "continuation": tok}),
        };
        let data = search_page(http, client, origin, &body).await?;
        let (entries, next_cont) = parse_search_response(&data, kind);
        let mut added = 0usize;
        for e in entries {
            if seen.insert(e.id.clone()) {
                out.push(e);
                added += 1;
            }
        }
        if verbose {
            sink.stderr_ln(&format!(
                "[{}] search {:?} ({} page {}): {} results",
                kind.extractor(),
                query,
                client.name,
                page,
                out.len()
            ));
        }
        if out.len() >= want || added == 0 {
            break;
        }
        match next_cont {
            Some(tok) if Some(&tok) != continuation.as_ref() => continuation = Some(tok),
            _ => break,
        }
        if page >= ALL_CAP_PAGES {
            break;
        }
    }
    out.truncate(want);
    Ok(out)
}

/// Search YouTube or YouTube Music for `query`, returning up to `want`
/// flat entries (paginating via continuation tokens when needed).
/// Falls back to a second client/filter when the primary yields nothing.
pub async fn search(
    http: &Client,
    kind: SearchKind,
    query: &str,
    want: usize,
    verbose: bool,
    sink: &OutputSink,
) -> Result<Vec<SearchEntry>> {
    if query.trim().is_empty() {
        anyhow::bail!("empty search query");
    }
    if matches!(kind, SearchKind::Soundcloud) {
        return crate::extractor::soundcloud::search(http, query, want, verbose, sink).await;
    }
    let mut attempts: Vec<(InnertubeClient, Option<&str>)> = Vec::new();
    match kind {
        SearchKind::Youtube => {
            if let Some(c) = client_by_name("web") {
                attempts.push((c, None));
            }
            if let Some(c) = client_by_name("android") {
                attempts.push((c, None));
            }
        }
        SearchKind::Music => {
            if let Some(c) = client_by_name("web_remix") {
                // Songs-filtered first (top hit = the track itself), then
                // the mixed top-results tab as a resilient fallback.
                attempts.push((c.clone(), Some(MUSIC_SONGS_PARAMS)));
                attempts.push((c, None));
            }
        }
        SearchKind::Soundcloud => {}
    }
    if attempts.is_empty() {
        anyhow::bail!("no InnerTube client available for search");
    }
    let mut last_err = String::new();
    for (client, params) in &attempts {
        match search_with(http, client, kind, query, *params, want, verbose, sink).await {
            Ok(entries) if !entries.is_empty() => return Ok(entries),
            Ok(_) => {
                last_err = format!("{} returned no results", client.name);
            }
            Err(e) => {
                last_err = format!("{}: {:#}", client.name, e);
                if verbose {
                    sink.stderr_ln(&format!("[{}] client {} failed: {:#}", kind.extractor(), client.name, e));
                }
            }
        }
    }
    anyhow::bail!(
        "search for {:?} ({}) returned no results. Last error: {}",
        query,
        kind.extractor(),
        last_err
    )
}

// ---------------------------------------------------------------------------
// Response parsing (shape-tolerant, recursive)
// ---------------------------------------------------------------------------

/// Parse one search response page: flat video entries (in result order,
/// de-duplicated within the page) plus the next continuation token.
pub fn parse_search_response(v: &Value, kind: SearchKind) -> (Vec<SearchEntry>, Option<String>) {
    let mut out: Vec<SearchEntry> = Vec::new();
    collect_entries(v, kind, &mut out);
    let mut seen = HashSet::new();
    out.retain(|e| seen.insert(e.id.clone()));
    (out, find_continuation(v))
}

fn collect_entries(v: &Value, kind: SearchKind, out: &mut Vec<SearchEntry>) {
    match v {
        Value::Array(items) => {
            for it in items {
                collect_entries(it, kind, out);
            }
        }
        Value::Object(map) => {
            // Non-video result kinds: never harvest videos from inside
            // playlist/channel previews — they are not search results.
            if map.contains_key("playlistRenderer")
                || map.contains_key("channelRenderer")
                || map.contains_key("movieRenderer")
            {
                return;
            }
            if let Some(r) = map.get("videoRenderer").or_else(|| map.get("compactVideoRenderer")) {
                if let Some(e) = parse_video_renderer(r, kind) {
                    out.push(e);
                }
                return;
            }
            if let Some(r) = map.get("musicResponsiveListItemRenderer") {
                if let Some(e) = parse_music_list_item(r, kind) {
                    out.push(e);
                }
                return;
            }
            if let Some(r) = map.get("musicTwoRowItemRenderer") {
                if let Some(e) = parse_music_two_row(r, kind) {
                    out.push(e);
                }
                return;
            }
            if let Some(r) = map.get("musicCardShelfRenderer") {
                if let Some(e) = parse_music_card_shelf(r, kind) {
                    out.push(e);
                }
                // Related videos live under `contents`; the title/subtitle
                // subtrees would only re-yield the shelf item itself.
                if let Some(contents) = r.get("contents") {
                    collect_entries(contents, kind, out);
                }
                return;
            }
            for value in map.values() {
                collect_entries(value, kind, out);
            }
        }
        _ => {}
    }
}

fn runs_text(v: Option<&Value>) -> String {
    let Some(v) = v else { return String::new() };
    if let Some(runs) = v.get("runs").and_then(|x| x.as_array()) {
        let s: String = runs
            .iter()
            .filter_map(|r| r.get("text").and_then(|x| x.as_str()))
            .collect::<Vec<_>>()
            .join("");
        if !s.is_empty() {
            return s;
        }
    }
    v.get("simpleText").and_then(|x| x.as_str()).unwrap_or("").to_string()
}

fn browse_id(v: Option<&Value>) -> Option<String> {
    let runs = v?.get("runs")?.as_array()?;
    for r in runs {
        if let Some(id) = r
            .get("navigationEndpoint")
            .and_then(|n| n.get("browseEndpoint"))
            .and_then(|b| b.get("browseId"))
            .and_then(|x| x.as_str())
        {
            return Some(id.to_string());
        }
    }
    None
}

/// First `browseEndpoint.browseId` anywhere in a subtree (Music artist
/// runs carry it in their navigationEndpoint).
fn find_browse_id_anywhere(v: &Value) -> Option<String> {
    match v {
        Value::Object(map) => {
            if let Some(id) = map
                .get("browseEndpoint")
                .and_then(|b| b.get("browseId"))
                .and_then(|x| x.as_str())
            {
                return Some(id.to_string());
            }
            for value in map.values() {
                if let Some(id) = find_browse_id_anywhere(value) {
                    return Some(id);
                }
            }
            None
        }
        Value::Array(items) => items.iter().find_map(find_browse_id_anywhere),
        _ => None,
    }
}

fn collect_thumbnails(v: &Value) -> Vec<Value> {
    // First non-empty `thumbnails` array anywhere in the subtree.
    match v {
        Value::Object(map) => {
            if let Some(arr) = map.get("thumbnails").and_then(|x| x.as_array()) {
                let thumbs: Vec<Value> = arr
                    .iter()
                    .filter(|t| t.get("url").and_then(|u| u.as_str()).is_some())
                    .cloned()
                    .collect();
                if !thumbs.is_empty() {
                    return thumbs;
                }
            }
            for value in map.values() {
                let t = collect_thumbnails(value);
                if !t.is_empty() {
                    return t;
                }
            }
            Vec::new()
        }
        Value::Array(items) => {
            for it in items {
                let t = collect_thumbnails(it);
                if !t.is_empty() {
                    return t;
                }
            }
            Vec::new()
        }
        _ => Vec::new(),
    }
}

/// Fallback thumbnail hunt that skips byline/menu subtrees (avatars).
fn collect_thumbnails_skipping(v: &Value) -> Vec<Value> {
    const SKIP: &[&str] = &[
        "longBylineText",
        "ownerText",
        "shortBylineText",
        "channelThumbnail",
        "menu",
        "navigationEndpoint",
    ];
    match v {
        Value::Object(map) => {
            if let Some(arr) = map.get("thumbnails").and_then(|x| x.as_array()) {
                let thumbs: Vec<Value> = arr
                    .iter()
                    .filter(|t| t.get("url").and_then(|u| u.as_str()).is_some())
                    .cloned()
                    .collect();
                if !thumbs.is_empty() {
                    return thumbs;
                }
            }
            for (k, value) in map {
                if SKIP.contains(&k.as_str()) {
                    continue;
                }
                let t = collect_thumbnails_skipping(value);
                if !t.is_empty() {
                    return t;
                }
            }
            Vec::new()
        }
        Value::Array(items) => {
            for it in items {
                let t = collect_thumbnails_skipping(it);
                if !t.is_empty() {
                    return t;
                }
            }
            Vec::new()
        }
        _ => Vec::new(),
    }
}

fn apply_thumbnails(e: &mut SearchEntry, holder: &Value) {
    // Prefer the item's own thumbnail subtree: a blind DFS can hit a
    // channel avatar (byline/menu thumbnails) before the video thumbnail.
    let mut thumbs: Vec<Value> = Vec::new();
    for key in ["thumbnail", "thumbnailRenderer"] {
        if let Some(sub) = holder.get(key) {
            thumbs = collect_thumbnails(sub);
            if !thumbs.is_empty() {
                break;
            }
        }
    }
    if thumbs.is_empty() {
        thumbs = collect_thumbnails_skipping(holder);
    }
    if thumbs.is_empty() {
        return;
    }
    e.thumbnail = thumbs
        .iter()
        .filter_map(|t| {
            Some((
                t.get("width").and_then(|x| x.as_i64()).unwrap_or(0),
                t.get("url")?.as_str()?.to_string(),
            ))
        })
        .max_by_key(|(w, _)| *w)
        .map(|(_, u)| u);
    e.thumbnails = thumbs;
}

/// First `watchEndpoint.videoId` anywhere in the subtree (music items
/// carry it in the play overlay and/or the title run; artist/playlist
/// items have none and are skipped by the callers).
fn find_watch_video_id(v: &Value) -> Option<String> {
    match v {
        Value::Object(map) => {
            if let Some(id) = map
                .get("watchEndpoint")
                .and_then(|w| w.get("videoId"))
                .and_then(|x| x.as_str())
            {
                return Some(id.to_string());
            }
            for value in map.values() {
                if let Some(id) = find_watch_video_id(value) {
                    return Some(id);
                }
            }
            None
        }
        Value::Array(items) => items.iter().find_map(find_watch_video_id),
        _ => None,
    }
}

fn find_continuation(v: &Value) -> Option<String> {
    match v {
        Value::Object(map) => {
            if let Some(tok) = map
                .get("nextContinuationData")
                .and_then(|n| n.get("continuation"))
                .and_then(|x| x.as_str())
            {
                return Some(tok.to_string());
            }
            if map.contains_key("continuationItemRenderer") {
                if let Some(tok) = map
                    .get("continuationItemRenderer")
                    .and_then(|c| c.get("continuationEndpoint"))
                    .and_then(|c| c.get("continuationCommand"))
                    .and_then(|c| c.get("token"))
                    .and_then(|x| x.as_str())
                {
                    return Some(tok.to_string());
                }
            }
            for value in map.values() {
                if let Some(tok) = find_continuation(value) {
                    return Some(tok);
                }
            }
            None
        }
        Value::Array(items) => items.iter().find_map(find_continuation),
        _ => None,
    }
}

/// `4:24` / `1:02:03` -> seconds.
pub fn parse_duration_text(s: &str) -> Option<i64> {
    let s = s.trim();
    let parts: Vec<&str> = s.split(':').collect();
    if !(2..=3).contains(&parts.len()) {
        return None;
    }
    let mut secs: i64 = 0;
    for p in &parts {
        if p.is_empty() || !p.chars().all(|c| c.is_ascii_digit()) {
            return None;
        }
        secs = secs.checked_mul(60)?.checked_add(p.parse().ok()?)?;
    }
    Some(secs)
}

/// `6,864,091,831 views`, `49M views`, `9.6B plays`, `362K plays` -> count.
pub fn parse_view_count(s: &str) -> Option<i64> {
    let t = s.trim();
    let lower = t.to_lowercase();
    if lower.starts_with("no views") || lower == "no view" {
        return Some(0);
    }
    let num = t
        .trim_end_matches(|c: char| c.is_ascii_alphabetic() || c == ' ')
        .trim()
        .replace(',', "");
    if num.is_empty() {
        return None;
    }
    let mult: f64 = match t.chars().find(|c| matches!(c, 'K' | 'M' | 'B')) {
        Some('K') => 1e3,
        Some('M') => 1e6,
        Some('B') => 1e9,
        _ => 1.0,
    };
    // For suffixed values the suffix letters were trimmed above; a plain
    // integer (possibly with a decimal for suffixed forms) parses directly.
    let v: f64 = num.parse().ok()?;
    Some((v * mult).round() as i64)
}

/// Leading type labels in Music result columns ("Song • Ed Sheeran", …).
const TYPE_LABELS: &[&str] = &[
    "song", "video", "album", "single", "playlist", "episode", "podcast", "profile",
    "artist", "ep", "station",
];

fn is_views_segment(seg: &str) -> bool {
    let l = seg.trim().to_lowercase();
    l.ends_with("views") || l.ends_with("view") || l.ends_with("plays") || l.ends_with("play")
}

fn is_year_segment(seg: &str) -> bool {
    let s = seg.trim();
    s.len() == 4 && s.chars().all(|c| c.is_ascii_digit())
}

/// Uploader/artist + duration + views from Music `Artist • …` columns.
/// The uploader is the first segment that is not a type label, views,
/// plays, a year or a duration.
fn music_columns_meta(segments: &[String]) -> (Option<String>, Option<i64>, Option<i64>) {
    let mut uploader: Option<String> = None;
    let mut duration: Option<i64> = None;
    let mut views: Option<i64> = None;
    for (i, seg) in segments.iter().enumerate() {
        let seg = seg.trim();
        if seg.is_empty() {
            continue;
        }
        if i == 0 && TYPE_LABELS.contains(&seg.to_lowercase().as_str()) {
            continue;
        }
        if duration.is_none() {
            if let Some(d) = parse_duration_text(seg) {
                duration = Some(d);
                continue;
            }
        }
        if views.is_none() && is_views_segment(seg) {
            views = parse_view_count(seg);
            continue;
        }
        if is_year_segment(seg) || seg.contains("monthly audience") || seg.contains("subscribers") {
            continue;
        }
        if uploader.is_none() {
            uploader = Some(seg.to_string());
        }
    }
    (uploader, duration, views)
}

fn column_texts(flex_columns: Option<&Value>) -> Vec<String> {
    let Some(arr) = flex_columns.and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    arr.iter()
        .map(|c| {
            let inner = c
                .get("musicResponsiveListItemFlexColumnRenderer")
                .unwrap_or(c);
            runs_text(inner.get("text"))
        })
        .collect()
}

fn parse_video_renderer(r: &Value, kind: SearchKind) -> Option<SearchEntry> {
    let id = r.get("videoId")?.as_str()?.to_string();
    let title = runs_text(r.get("title"));
    if title.is_empty() {
        return None;
    }
    let mut e = SearchEntry::new(kind, id, title);
    let byline = r.get("longBylineText").or_else(|| r.get("ownerText"));
    let uploader = runs_text(byline);
    if !uploader.is_empty() {
        e.uploader = Some(uploader.clone());
        e.channel = Some(uploader);
    }
    if let Some(cid) = browse_id(byline) {
        e.channel_id = Some(cid.clone());
        e.uploader_id = Some(cid);
    }
    e.refresh_channel_urls();
    e.duration = r
        .get("lengthText")
        .and_then(|x| x.get("simpleText"))
        .and_then(|x| x.as_str())
        .and_then(parse_duration_text);
    e.view_count = r
        .get("viewCountText")
        .and_then(|x| x.get("simpleText"))
        .and_then(|x| x.as_str())
        .and_then(parse_view_count);
    apply_thumbnails(&mut e, r);
    Some(e)
}

fn parse_music_list_item(r: &Value, kind: SearchKind) -> Option<SearchEntry> {
    // Artists/albums/playlists have no watchEndpoint -> skipped here.
    let id = find_watch_video_id(r)?;
    let cols = column_texts(r.get("flexColumns"));
    let title = cols.first().cloned().unwrap_or_default();
    if title.is_empty() {
        return None;
    }
    let mut e = SearchEntry::new(kind, id, title);
    // Columns pack several `•`-separated fields ("Song • Ed Sheeran",
    // "Ed Sheeran • 49M views • 4:42"); flatten before the heuristic.
    let segments: Vec<String> = cols[1.min(cols.len())..]
        .iter()
        .flat_map(|c| c.split('•').map(|s| s.trim().to_string()))
        .collect();
    let (uploader, duration, views) = music_columns_meta(&segments);
    e.uploader = uploader.clone();
    e.channel = uploader;
    e.channel_id = r
        .get("flexColumns")
        .and_then(|c| c.as_array())
        .and_then(|a| a.get(1))
        .and_then(find_browse_id_anywhere);
    e.refresh_channel_urls();
    e.duration = duration.or_else(|| {
        // Duration sometimes lives in fixedColumns instead of a flex column.
        r.get("fixedColumns")
            .and_then(|fc| fc.as_array())
            .and_then(|arr| {
                arr.iter().find_map(|c| {
                    let inner = c
                        .get("musicResponsiveListItemFixedColumnRenderer")
                        .unwrap_or(c);
                    parse_duration_text(&runs_text(inner.get("text")))
                })
            })
    });
    e.view_count = views;
    apply_thumbnails(&mut e, r);
    Some(e)
}

fn parse_music_two_row(r: &Value, kind: SearchKind) -> Option<SearchEntry> {
    let id = find_watch_video_id(r)?;
    let title = runs_text(r.get("title"));
    if title.is_empty() {
        return None;
    }
    let mut e = SearchEntry::new(kind, id, title);
    let subtitle = runs_text(r.get("subtitle"));
    let segments: Vec<String> = subtitle.split('•').map(|s| s.trim().to_string()).collect();
    let (uploader, duration, views) = music_columns_meta(&segments);
    e.uploader = uploader.clone();
    e.channel = uploader;
    e.channel_id = r.get("subtitle").and_then(find_browse_id_anywhere);
    e.refresh_channel_urls();
    e.duration = duration;
    e.view_count = views;
    apply_thumbnails(&mut e, r);
    Some(e)
}

fn parse_music_card_shelf(r: &Value, kind: SearchKind) -> Option<SearchEntry> {
    // Top-result card: title run carries the watchEndpoint.
    let id = r
        .get("title")
        .and_then(|t| t.get("runs"))
        .and_then(|runs| runs.as_array())
        .and_then(|runs| runs.first().and_then(|run| find_watch_video_id(run)))?;
    let title = runs_text(r.get("title"));
    if title.is_empty() {
        return None;
    }
    let mut e = SearchEntry::new(kind, id, title);
    let subtitle = runs_text(r.get("subtitle"));
    let segments: Vec<String> = subtitle.split('•').map(|s| s.trim().to_string()).collect();
    let (uploader, duration, views) = music_columns_meta(&segments);
    e.uploader = uploader.clone();
    e.channel = uploader;
    e.channel_id = r.get("subtitle").and_then(find_browse_id_anywhere);
    e.refresh_channel_urls();
    e.duration = duration;
    e.view_count = views;
    apply_thumbnails(&mut e, r);
    Some(e)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefixes() {
        let r = parse_search_prefix("ytsearch:Shape of You").unwrap();
        assert_eq!(r.kind, SearchKind::Youtube);
        assert_eq!(r.query, "Shape of You");
        assert_eq!(r.count, SearchCount::Implicit);

        let r = parse_search_prefix("ytsearch5:lofi").unwrap();
        assert_eq!(r.count, SearchCount::Exact(5));

        let r = parse_search_prefix("ytsearchall:lofi").unwrap();
        assert_eq!(r.count, SearchCount::All);

        let r = parse_search_prefix("ytsearch0:lofi").unwrap();
        assert_eq!(r.count, SearchCount::All);

        let r = parse_search_prefix("ytmsearch:Hot N Cold").unwrap();
        assert_eq!(r.kind, SearchKind::Music);
        assert_eq!(r.query, "Hot N Cold");

        let r = parse_search_prefix("YTMSearch3:Hot N Cold").unwrap();
        assert_eq!((r.kind, r.count), (SearchKind::Music, SearchCount::Exact(3)));

        let r = parse_search_prefix("ytmusicsearchall:x").unwrap();
        assert_eq!((r.kind, r.count), (SearchKind::Music, SearchCount::All));

        let r = parse_search_prefix("scsearch:Christmas Tune").unwrap();
        assert_eq!(r.kind, SearchKind::Soundcloud);
        assert_eq!(r.query, "Christmas Tune");
        assert_eq!(r.count, SearchCount::Implicit);

        let r = parse_search_prefix("scsearch5:lofi").unwrap();
        assert_eq!((r.kind, r.count), (SearchKind::Soundcloud, SearchCount::Exact(5)));

        let r = parse_search_prefix("scsearchall:lofi").unwrap();
        assert_eq!((r.kind, r.count), (SearchKind::Soundcloud, SearchCount::All));

        let r = parse_search_prefix("SCSearch0:lofi").unwrap();
        assert_eq!((r.kind, r.count), (SearchKind::Soundcloud, SearchCount::All));

        let r = parse_search_prefix("soundcloudsearch2:lofi").unwrap();
        assert_eq!((r.kind, r.count), (SearchKind::Soundcloud, SearchCount::Exact(2)));

        assert!(parse_search_prefix("https://www.youtube.com/watch?v=x").is_none());
        assert!(parse_search_prefix("ytsearch").is_none());
        assert!(parse_search_prefix("ytsearchfoo:bar").is_none());
    }

    #[test]
    fn results_urls() {
        let r = parse_search_url("https://www.youtube.com/results?search_query=shape+of+you").unwrap();
        assert_eq!((r.kind, r.query.as_str()), (SearchKind::Youtube, "shape of you"));
        let r = parse_search_url("https://music.youtube.com/search?q=Hot+N+Cold&sp=EgWKAQII").unwrap();
        assert_eq!((r.kind, r.query.as_str()), (SearchKind::Music, "Hot N Cold"));
        let r = parse_search_url("https://soundcloud.com/search?q=Christmas+Tune").unwrap();
        assert_eq!((r.kind, r.query.as_str()), (SearchKind::Soundcloud, "Christmas Tune"));
        assert!(parse_search_url("https://soundcloud.com/explorersoftheinternet/christmas2021").is_none());
        assert!(parse_search_url("https://www.youtube.com/watch?v=dQw4w9WgXcQ").is_none());
        assert!(parse_search_url("https://vimeo.com/results?search_query=x").is_none());
    }

    #[test]
    fn classify_joins_bare_words() {
        let out = classify_inputs(
            &["shape".into(), "of".into(), "you".into()],
            "auto",
        )
        .unwrap();
        assert_eq!(out.items.len(), 1);
        match &out.items[0] {
            InputItem::Search(r) => {
                assert_eq!(r.query, "shape of you");
                assert_eq!(r.kind, SearchKind::Youtube);
            }
            _ => panic!("expected search"),
        }
        assert_eq!(out.guessed_query.as_deref(), Some("shape"));
    }

    #[test]
    fn classify_prefix_then_url_stops_joining() {
        let out = classify_inputs(
            &[
                "ytsearch:shape".into(),
                "of".into(),
                "you".into(),
                "https://www.youtube.com/watch?v=dQw4w9WgXcQ".into(),
            ],
            "auto",
        )
        .unwrap();
        assert_eq!(out.items.len(), 2);
        match &out.items[0] {
            InputItem::Search(r) => assert_eq!(r.query, "shape of you"),
            _ => panic!("expected search"),
        }
        assert!(matches!(&out.items[1], InputItem::Video(u) if u.contains("dQw4w9WgXcQ")));
    }

    #[test]
    fn classify_default_search_and_error_mode() {
        let out = classify_inputs(&["hot".into(), "n".into(), "cold".into()], "ytmsearch").unwrap();
        match &out.items[0] {
            InputItem::Search(r) => {
                assert_eq!((r.kind, r.query.as_str()), (SearchKind::Music, "hot n cold"));
            }
            _ => panic!("expected search"),
        }
        assert!(classify_inputs(&["hello".into()], "error").is_err());
        assert!(classify_inputs(&["hello".into()], "bogus").is_err());
        assert!(classify_inputs(&["ytsearch:".into()], "auto").is_err());
        // Videos still classify as videos in every mode.
        let out = classify_inputs(&["https://youtu.be/dQw4w9WgXcQ".into()], "error").unwrap();
        assert!(matches!(&out.items[0], InputItem::Video(_)));
        let out = classify_inputs(
            &["https://soundcloud.com/explorersoftheinternet/christmas2021?si=x".into()],
            "error",
        )
        .unwrap();
        assert!(matches!(&out.items[0], InputItem::Video(_)));
        let out = classify_inputs(&["https://soundcloud.com/search?q=test".into()], "error").unwrap();
        assert!(matches!(&out.items[0], InputItem::Search(r) if r.kind == SearchKind::Soundcloud));
        let out = classify_inputs(&["hot".into(), "n".into(), "cold".into()], "scsearch").unwrap();
        assert!(matches!(&out.items[0], InputItem::Search(r) if r.kind == SearchKind::Soundcloud && r.query == "hot n cold"));
    }

    #[test]
    fn resolve_counts() {
        let mk = |count: SearchCount| SearchRequest {
            kind: SearchKind::Youtube,
            query: "x".into(),
            count,
        };
        assert_eq!(mk(SearchCount::Implicit).resolve(false), 1);
        assert_eq!(mk(SearchCount::Implicit).resolve(true), LISTING_PAGE);
        assert_eq!(mk(SearchCount::Exact(7)).resolve(true), 7);
        assert_eq!(mk(SearchCount::All).resolve(false), ALL_CAP_ENTRIES);
    }

    #[test]
    fn durations_and_views() {
        assert_eq!(parse_duration_text("4:24"), Some(264));
        assert_eq!(parse_duration_text("1:02:03"), Some(3723));
        assert_eq!(parse_duration_text("0:59"), Some(59));
        assert_eq!(parse_duration_text("2025"), None);
        assert_eq!(parse_duration_text(""), None);

        assert_eq!(parse_view_count("6,864,091,831 views"), Some(6864091831));
        assert_eq!(parse_view_count("49M views"), Some(49_000_000));
        assert_eq!(parse_view_count("9.6B plays"), Some(9_600_000_000));
        assert_eq!(parse_view_count("362K plays"), Some(362_000));
        assert_eq!(parse_view_count("1,234 views"), Some(1234));
        assert_eq!(parse_view_count("No views"), Some(0));
        assert_eq!(parse_view_count(""), None);
    }

    fn runs(texts: &[&str]) -> Value {
        json!({"runs": texts.iter().map(|t| json!({"text": t})).collect::<Vec<_>>()})
    }

    fn flex_col(text: Value) -> Value {
        json!({"musicResponsiveListItemFlexColumnRenderer": {"text": text}})
    }

    #[test]
    fn parse_web_fixture() {
        let video = json!({
            "videoId": "JGwWNGJdvx8",
            "title": runs(&["Ed Sheeran - Shape of You (Official Music Video)"]),
            "longBylineText": {"runs": [{"text": "Ed Sheeran", "navigationEndpoint": {"browseEndpoint": {"browseId": "UC0C-w0YjGpqDXGB8IHb662A"}}}]},
            "publishedTimeText": {"simpleText": "9 years ago"},
            "lengthText": {"simpleText": "4:24"},
            "viewCountText": {"simpleText": "6,864,091,831 views"},
            "thumbnail": {"thumbnails": [{"url": "https://i.ytimg.com/vi/JGwWNGJdvx8/hqdefault.jpg", "width": 480, "height": 270}]},
            "channelThumbnail": {"thumbnails": [{"url": "https://yt3.ggpht.com/avatar.jpg", "width": 68, "height": 68}]},
        });
        let dup = json!({"videoId": "JGwWNGJdvx8", "title": runs(&["duplicate"]), "lengthText": {"simpleText": "4:24"}});
        let playlist = json!({
            "playlistId": "PL123",
            "title": runs(&["Shape of You mix"]),
            "navigationEndpoint": {"watchEndpoint": {"videoId": "shouldNotAppear"}},
        });
        let v = json!({"contents": {"twoColumnSearchResultsRenderer": {"primaryContents": {"sectionListRenderer": {"contents": [
            {"itemSectionRenderer": {"contents": [
                {"videoRenderer": video},
                {"playlistRenderer": playlist},
            ]}},
            {"itemSectionRenderer": {"contents": [{"videoRenderer": dup}]}},
            {"continuationItemRenderer": {"continuationEndpoint": {"continuationCommand": {"token": "WEBTOKEN"}}}},
        ]}}}}});

        let (entries, cont) = parse_search_response(&v, SearchKind::Youtube);
        assert_eq!(cont.as_deref(), Some("WEBTOKEN"));
        assert_eq!(entries.len(), 1); // duplicate + playlist preview dropped
        let e = &entries[0];
        assert_eq!(e.id, "JGwWNGJdvx8");
        assert!(e.title.contains("Shape of You"));
        assert_eq!(e.uploader.as_deref(), Some("Ed Sheeran"));
        assert_eq!(e.channel_id.as_deref(), Some("UC0C-w0YjGpqDXGB8IHb662A"));
        assert_eq!(e.duration, Some(264));
        assert_eq!(e.view_count, Some(6864091831));
        assert_eq!(e.extractor, "youtube:search");
        assert!(e.webpage_url.contains("youtube.com/watch?v=JGwWNGJdvx8"));
        // Video thumbnail, not the channel avatar.
        assert!(e.thumbnail.as_deref().unwrap_or("").contains("/vi/JGwWNGJdvx8/"));
    }

    #[test]
    fn parse_music_fixture() {
        let shelf = json!({
            "title": {"runs": [{"text": "Shape of You", "navigationEndpoint": {"watchEndpoint": {"videoId": "JGwWNGJdvx8"}}}]},
            "subtitle": runs(&["Video", " • ", "Ed Sheeran", " • ", "6.8B views", " • ", "4:24"]),
            "thumbnail": {"musicThumbnailRenderer": {"thumbnail": {"thumbnails": [{"url": "https://i.ytimg.com/vi/JGwWNGJdvx8/hqdefault.jpg", "width": 400, "height": 225}]}}},
            "contents": [{"messageRenderer": {"text": runs(&["x"])}}],
        });
        // Mixed-tab song item: "Song • Ed Sheeran" + plays column.
        let song = json!({
            "thumbnail": {"musicThumbnailRenderer": {"thumbnail": {"thumbnails": [{"url": "https://i.ytimg.com/vi/xTvyyoF_LZY/hqdefault.jpg", "width": 400, "height": 225}]}}},
            "flexColumns": [
                flex_col(runs(&["Shape of You"])),
                flex_col(runs(&["Song", " • ", "Ed Sheeran"])),
                flex_col(runs(&["9.6B plays"])),
            ],
            "navigationEndpoint": {"watchEndpoint": {"videoId": "xTvyyoF_LZY"}},
        });
        // Songs-tab item: "Artist • Title • duration", id only in overlay.
        let song_tab = json!({
            "flexColumns": [
                flex_col(runs(&["Shape of You"])),
                flex_col(runs(&["Ed Sheeran", " • ", "Shape of You", " • ", "3:54"])),
            ],
            "overlay": {"musicItemThumbnailOverlayRenderer": {"content": {"musicPlayButtonRenderer": {"playNavigationEndpoint": {"watchEndpoint": {"videoId": "OvCMJaHeJ8Y"}}}}}},
        });
        // Artist item: no watchEndpoint (menu only has a playlist) -> skipped.
        let artist = json!({
            "flexColumns": [
                flex_col(runs(&["Ed Sheeran"])),
                flex_col(runs(&["Artist", " • ", "215M monthly audience"])),
            ],
            "navigationEndpoint": {"browseEndpoint": {"browseId": "UClmXPfaYhXOYsNn_QUyheWQ"}},
            "menu": {"menuRenderer": {"items": [{"menuNavigationItemRenderer": {"navigationEndpoint": {"watchPlaylistEndpoint": {"playlistId": "RDAMVMxx"}}}}]}},
        });
        let v = json!({"contents": {"tabbedSearchResultsRenderer": {"tabs": [{"tabRenderer": {"content": {"sectionListRenderer": {"contents": [
            {"musicCardShelfRenderer": shelf},
            {"itemSectionRenderer": {"contents": [
                {"musicResponsiveListItemRenderer": song},
                {"musicResponsiveListItemRenderer": song_tab},
                {"musicResponsiveListItemRenderer": artist},
            ]}},
            {"musicShelfRenderer": {"contents": [], "continuations": [{"nextContinuationData": {"continuation": "MUSICTOKEN"}}]}},
        ]}}}}]}}});

        let (entries, cont) = parse_search_response(&v, SearchKind::Music);
        assert_eq!(cont.as_deref(), Some("MUSICTOKEN"));
        // Shelf top hit + two songs; artist skipped.
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].id, "JGwWNGJdvx8");
        assert_eq!(entries[0].uploader.as_deref(), Some("Ed Sheeran"));
        assert_eq!(entries[0].duration, Some(264));
        assert_eq!(entries[1].id, "xTvyyoF_LZY");
        assert_eq!(entries[1].title, "Shape of You");
        assert_eq!(entries[1].uploader.as_deref(), Some("Ed Sheeran"));
        assert_eq!(entries[1].view_count, Some(9_600_000_000));
        assert!(entries[1].webpage_url.contains("music.youtube.com/watch?v=xTvyyoF_LZY"));
        assert!(entries[1].is_music);
        assert_eq!(entries[2].id, "OvCMJaHeJ8Y");
        assert_eq!(entries[2].uploader.as_deref(), Some("Ed Sheeran"));
        assert_eq!(entries[2].duration, Some(234));
    }

    /// Live network test (opt-in): cargo test -- --ignored
    #[tokio::test]
    #[ignore = "requires network"]
    async fn live_search_youtube_and_music() {
        let http = reqwest::Client::builder().cookie_store(true).build().unwrap();
        let yt = search(&http, SearchKind::Youtube, "Shape of You Ed Sheeran", 3, false, &OutputSink::stdio())
            .await
            .unwrap();
        assert_eq!(yt.len(), 3);
        assert!(yt.iter().all(|e| e.id.len() == 11 && !e.title.is_empty()));
        assert!(yt[0].title.contains("Shape of You"));

        let mu = search(&http, SearchKind::Music, "Shape of You Ed Sheeran", 3, false, &OutputSink::stdio())
            .await
            .unwrap();
        assert_eq!(mu.len(), 3);
        assert!(mu.iter().all(|e| e.id.len() == 11 && !e.title.is_empty()));
        assert!(mu.iter().any(|e| e.title.contains("Shape of You")));
    }
}
