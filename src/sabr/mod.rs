//! SABR (Server-Adaptive Bitrate) streaming client — pure Rust.
//!
//! Protocol adapted from the MIT-licensed `sabr-rs` crate / LuanRT's
//! googlevideo reference: POST protobuf `VideoPlaybackAbrRequest` to
//! `serverAbrStreamingUrl`, parse UMP-framed response, assemble the
//! requested track (init segment + media segments in order).
//!
//! Generalized from sabr-rs's audio-only design: fetch either an audio
//! or a video track, using the "discard trick" for the other track type
//! (report it as fully buffered with MAX ranges so the server never
//! sends it). enabled_track_types_bitfield: AUDIO=1, VIDEO=2.
//!
//! This is the path for videos whose legacy googlevideo URLs are
//! server-capped (observed: "Hot N Cold (Rock Version)" — legacy URLs
//! 403 after 256 KiB–1 MiB depending on itag, across all clients).

pub mod proto;
pub mod ump;

use anyhow::{Context, Result};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use tokio::io::AsyncWriteExt;

use crate::output::OutputSink;
use proto::{float_field, get_all_i32, get_bool, get_i32, get_i64, get_len, get_str, get_varint, len_field, parse_fields, FormatId};

#[derive(Clone)]
struct ClientCfg {
    name: &'static str,
    version: &'static str,
    device_make: &'static str,
    device_model: &'static str,
    os_name: &'static str,
    os_version: &'static str,
    ua: &'static str,
    client_id: i32,
    android_sdk: Option<i32>,
}

const IOS: ClientCfg = ClientCfg {
    name: "IOS", version: "20.10.5", device_make: "Apple", device_model: "iPhone16,2",
    os_name: "iPhone", os_version: "18.3.2.22D82",
    ua: "com.google.ios.youtube/20.10.5 (iPhone16,2; U; CPU iOS 18_3_2 like Mac OS X;)",
    client_id: 5, android_sdk: None,
};
const ANDROID: ClientCfg = ClientCfg {
    name: "ANDROID", version: "20.10.38", device_make: "Google", device_model: "Pixel 8",
    os_name: "Android", os_version: "14",
    ua: "com.google.android.youtube/20.10.38 (Linux; U; Android 14; en_US; Pixel 8) gzip",
    client_id: 3, android_sdk: Some(34),
};

#[derive(Debug, Clone)]
struct SabrFormat {
    #[allow(dead_code)]
    fid: FormatId,
    itag: i32,
    mime: String,
    bitrate: u64,
}

struct PlayerData {
    sabr_url: String,
    ustreamer_config: Vec<u8>,
    formats: Vec<SabrFormat>,
    client: ClientCfg,
}

async fn player_data(http: &reqwest::Client, video_id: &str, po_token_str: Option<&str>) -> Result<PlayerData> {
    let mut last = None;
    for cfg in [&IOS, &ANDROID] {
        match player_data_with(http, video_id, cfg, po_token_str).await {
            Ok(d) => return Ok(d),
            Err(e) => last = Some(e),
        }
    }
    Err(last.unwrap_or_else(|| anyhow::anyhow!("SABR player call failed")))
}

async fn player_data_with(http: &reqwest::Client, video_id: &str, cfg: &ClientCfg, po_token_str: Option<&str>) -> Result<PlayerData> {
    let mut client = serde_json::json!({
        "clientName": cfg.name, "clientVersion": cfg.version,
        "deviceMake": cfg.device_make, "deviceModel": cfg.device_model,
        "osName": cfg.os_name, "osVersion": cfg.os_version, "hl": "en", "gl": "US",
    });
    if let Some(sdk) = cfg.android_sdk { client["androidSdkVersion"] = serde_json::json!(sdk); }
    let mut body = serde_json::json!({
        "videoId": video_id, "context": {"client": client},
        "contentCheckOk": true, "racyCheckOk": true,
        "playbackContext": {"contentPlaybackContext": {"vis": 0, "splay": false}},
    });
    // Attest the session up-front: SABR stream-protection may bind to the
    // session that minted serverAbrStreamingUrl, not just per-request tokens.
    if let Some(tok) = po_token_str {
        body["serviceIntegrityDimensions"] = serde_json::json!({"poToken": tok});
    }
    let resp = http.post("https://www.youtube.com/youtubei/v1/player?prettyPrint=false")
        .header("User-Agent", cfg.ua)
        .header("Content-Type", "application/json")
        .json(&body).send().await.context("SABR player call")?;
    if !resp.status().is_success() { anyhow::bail!("SABR player HTTP {}", resp.status()); }
    let j: serde_json::Value = resp.json().await?;
    let status = j["playabilityStatus"]["status"].as_str().unwrap_or("");
    if status != "OK" {
        anyhow::bail!("SABR player: {} {}", status, j["playabilityStatus"]["reason"].as_str().unwrap_or(""));
    }
    let sabr_url = j["streamingData"]["serverAbrStreamingUrl"].as_str()
        .ok_or_else(|| anyhow::anyhow!("missing serverAbrStreamingUrl"))?.to_string();
    let ust_b64 = j["playerConfig"]["mediaCommonConfig"]["mediaUstreamerRequestConfig"]["videoPlaybackUstreamerConfig"].as_str().unwrap_or("");
    let ustreamer_config = crate::util::base64_url_decode(ust_b64);
    let mut formats = Vec::new();
    if let Some(arr) = j["streamingData"]["adaptiveFormats"].as_array() {
        for f in arr {
            let itag = f["itag"].as_i64().unwrap_or(0) as i32;
            formats.push(SabrFormat {
                fid: FormatId {
                    itag,
                    last_modified: f["lastModified"].as_str().and_then(|s| s.parse().ok()).unwrap_or(0),
                    xtags: f["xtags"].as_str().map(|s| s.to_string()),
                },
                itag,
                mime: f["mimeType"].as_str().unwrap_or("").to_string(),
                bitrate: f["bitrate"].as_u64().unwrap_or(0),
            });
        }
    }
    Ok(PlayerData { sabr_url, ustreamer_config, formats, client: cfg.clone() })
}

#[derive(Clone)]
struct Track {
    fid: FormatId,
    max_segment: i32,
    downloaded_ms: i64,
    initialized: bool,
    total_end_ms: i64,
    end_segment: i64,
}
impl Track {
    fn new(fid: FormatId) -> Self { Self { fid, max_segment: -1, downloaded_ms: 0, initialized: false, total_end_ms: 0, end_segment: 0 } }
    fn done(&self) -> bool {
        (self.end_segment > 0 && self.max_segment >= self.end_segment as i32)
            || (self.total_end_ms > 0 && self.downloaded_ms >= self.total_end_ms)
    }
}

struct State {
    server_url: String,
    request_number: u32,
    playback_cookie: Option<Vec<u8>>,
    backoff_time_ms: u32,
    headers: HashMap<u32, HeaderInfo>,
    target: Track,
    discard: Track,
    target_is_audio: bool,
    sabr_contexts: HashMap<i32, Vec<u8>>,
    sabr_send: HashSet<i32>,
    sabr_discard: HashSet<i32>,
    ustreamer_config: Vec<u8>,
    client: ClientCfg,
    /// PO Token (field 2 of StreamerContext) when supplied via --po-token.
    /// Introduced only after the server first reports attestation pending
    /// (mirrors googlevideo, which mints on pending rather than upfront).
    po_token: Option<Vec<u8>>,
    po_introduced: bool,
    /// Optional bgutil-compatible POT provider base URL. When set, a fresh
    /// token is minted via POST /get_pot at the moment attestation becomes
    /// pending (mirrors googlevideo's onMintPoToken flow).
    pot_provider_url: Option<String>,
    pot_minted_this_stall: bool,
    video_id: String,
    last_protection_status: i32,
    done: bool,
}

#[derive(Clone)]
struct HeaderInfo { is_target: bool, is_init_seg: bool, sequence_number: i32, start_ms: i64, duration_ms: i64 }

const MAX_I32: i32 = i32::MAX;
const MAX_I64: i64 = MAX_I32 as i64;

fn buffered_range(fid: &FormatId, duration_ms: i64, start_seg: i32, end_seg: i32) -> Vec<u8> {
    let mut out = Vec::new();
    len_field(&mut out, 1, &fid.encode());
    proto::i64_field(&mut out, 2, 0);
    proto::i64_field(&mut out, 3, duration_ms);
    proto::int32_field(&mut out, 4, start_seg);
    proto::int32_field(&mut out, 5, end_seg);
    let mut tr = Vec::new();
    proto::i64_field(&mut tr, 1, 0);
    proto::i64_field(&mut tr, 2, duration_ms);
    proto::int32_field(&mut tr, 3, 1000);
    len_field(&mut out, 6, &tr);
    out
}

impl State {
    fn build_request(&self) -> Vec<u8> {
        // ClientAbrState
        let mut cas = Vec::new();
        proto::i64_field(&mut cas, 23, 5_000_000); // bandwidth_estimate
        proto::i64_field(&mut cas, 28, self.target.downloaded_ms); // player_time_ms advances with buffered media
        proto::int32_field(&mut cas, 34, 1); // visibility
        float_field(&mut cas, 35, 1.0); // playback_rate
        proto::int32_field(&mut cas, 40, if self.target_is_audio { 1 } else { 2 });
        proto::i64_field(&mut cas, 44, 1); // player_state
        // ClientInfo
        let mut ci = Vec::new();
        proto::str_field(&mut ci, 12, self.client.device_make);
        proto::str_field(&mut ci, 13, self.client.device_model);
        proto::int32_field(&mut ci, 16, self.client.client_id);
        proto::str_field(&mut ci, 17, self.client.version);
        proto::str_field(&mut ci, 18, self.client.os_name);
        proto::str_field(&mut ci, 19, self.client.os_version);
        if let Some(sdk) = self.client.android_sdk { proto::int32_field(&mut ci, 64, sdk); }
        // StreamerContext
        let mut sc = Vec::new();
        len_field(&mut sc, 1, &ci);
        if self.po_introduced { if let Some(t) = &self.po_token { len_field(&mut sc, 2, t); } }
        if let Some(c) = &self.playback_cookie { len_field(&mut sc, 3, c); }
        for (t, v) in &self.sabr_contexts {
            if self.sabr_discard.contains(t) || !self.sabr_send.contains(t) { continue; }
            let mut ctx = Vec::new();
            proto::int32_field(&mut ctx, 1, *t);
            len_field(&mut ctx, 2, v);
            len_field(&mut sc, 5, &ctx);
        }
        // VideoPlaybackAbrRequest
        let mut req = Vec::new();
        len_field(&mut req, 1, &cas);
        len_field(&mut req, 2, &self.discard.fid.encode());
        if self.target.initialized { len_field(&mut req, 2, &self.target.fid.encode()); }
        if self.target.max_segment >= 0 {
            len_field(&mut req, 3, &buffered_range(&self.target.fid, self.target.downloaded_ms, 0, self.target.max_segment));
        }
        len_field(&mut req, 3, &buffered_range(&self.discard.fid, MAX_I64, MAX_I32, MAX_I32));
        if !self.ustreamer_config.is_empty() { len_field(&mut req, 5, &self.ustreamer_config); }
        let (audio_fid, video_fid) = if self.target_is_audio {
            (&self.target.fid, &self.discard.fid)
        } else { (&self.discard.fid, &self.target.fid) };
        len_field(&mut req, 16, &audio_fid.encode());
        len_field(&mut req, 17, &video_fid.encode());
        len_field(&mut req, 19, &sc);
        req
    }
}

/// Fetch one track (by itag) via SABR and write it to `dest` (.part then rename).
pub async fn fetch_track(http: &reqwest::Client, video_id: &str, itag: i64, dest: &Path, quiet: bool, po_token_str: Option<&str>, pot_provider_url: Option<&str>, out: &OutputSink) -> Result<u64> {
    let po_token: Option<Vec<u8>> = po_token_str.map(|t| {
        let d = crate::util::base64_url_decode(t);
        if d.is_empty() { t.as_bytes().to_vec() } else { d }
    });
    let player = player_data(http, video_id, po_token_str).await.context("SABR: player data")?;
    let target_fmt = player.formats.iter().find(|f| f.itag as i64 == itag)
        .ok_or_else(|| anyhow::anyhow!("SABR: itag {} not in player response", itag))?.clone();
    let target_is_audio = target_fmt.mime.starts_with("audio/");
    let discard_fmt = player.formats.iter()
        .filter(|f| if target_is_audio { f.mime.starts_with("video/") } else { f.mime.starts_with("audio/") })
        .min_by_key(|f| f.bitrate)
        .ok_or_else(|| anyhow::anyhow!("SABR: no opposite-track format for discard trick"))?.clone();

    let part = Path::new(&format!("{}.part", dest.display())).to_path_buf();
    if let Some(parent) = part.parent() { tokio::fs::create_dir_all(parent).await.ok(); }
    let mut file = tokio::fs::OpenOptions::new().create(true).write(true).truncate(true).open(&part).await
        .with_context(|| format!("SABR: creating {}", part.display()))?;

    let mut state = State {
        server_url: player.sabr_url, request_number: 0, playback_cookie: None, backoff_time_ms: 0,
        headers: HashMap::new(),
        target: Track::new(target_fmt.fid.clone()), discard: Track::new(discard_fmt.fid.clone()),
        target_is_audio, sabr_contexts: HashMap::new(), sabr_send: HashSet::new(), sabr_discard: HashSet::new(),
        ustreamer_config: player.ustreamer_config, client: player.client.clone(),
        po_token, po_introduced: false,
        pot_provider_url: pot_provider_url.map(|s| s.trim_end_matches('/').to_string()),
        pot_minted_this_stall: false,
        video_id: video_id.to_string(),
        last_protection_status: 0, done: false,
    };
    let target_itag = target_fmt.itag;
    let mut written: u64 = 0;
    let mut errors: u32 = 0;
    let mut stall_cycles: u32 = 0;
    let mut last_progress_ms: i64 = -1;
    loop {
        match cycle(http, &mut state, target_itag, &mut file, &mut written, quiet, out).await {
            Ok(()) => {
                errors = 0;
                if state.done || state.target.done() { break; }
                // Stall guard: successful cycles that make no progress
                // (e.g. server keeps re-sending buffered ranges) must not loop forever.
                if state.target.downloaded_ms == last_progress_ms {
                    stall_cycles += 1;
                    if stall_cycles > 12 {
                        let hint = if state.last_protection_status == 2 {
                            " — server is waiting for attestation (stream protection pending): supply a PO Token with --po-token (e.g. minted by a bgutil POT provider)"
                        } else if state.last_protection_status != 0 {
                            " — server stream protection rejected the session"
                        } else { "" };
                        anyhow::bail!("SABR stalled: no progress after {} cycles ({} ms buffered, init={}){}",
                            stall_cycles, state.target.downloaded_ms, state.target.initialized, hint);
                    }
                } else {
                    stall_cycles = 0;
                    last_progress_ms = state.target.downloaded_ms;
                }
            }
            Err(e) => {
                errors += 1;
                if errors > 5 { anyhow::bail!("SABR failed after {} retries: {}", 5, e); }
                tokio::time::sleep(std::time::Duration::from_millis(500 * 2u64.pow(errors - 1))).await;
                continue;
            }
        }
        if state.backoff_time_ms > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(state.backoff_time_ms as u64)).await;
        }
    }
    file.flush().await.ok();
    drop(file);
    tokio::fs::rename(&part, dest).await.context("SABR: finalizing file")?;
    if !quiet { out.stderr_ln(""); }
    Ok(written)
}

/// Ask a bgutil-compatible POT provider to mint a fresh token for `binding`.
async fn mint_pot(http: &reqwest::Client, base: &str, binding: &str) -> Result<Vec<u8>> {
    let resp = http.post(format!("{}/get_pot", base))
        .json(&serde_json::json!({"content_binding": binding, "bypass_cache": true}))
        .send().await.context("POT provider request")?;
    if !resp.status().is_success() { anyhow::bail!("POT provider HTTP {}", resp.status()); }
    let j: serde_json::Value = resp.json().await.context("POT provider JSON")?;
    let tok = j["poToken"].as_str().ok_or_else(|| anyhow::anyhow!("POT provider response missing poToken: {}", &j.to_string()[..j.to_string().len().min(200)]))?;
    let d = crate::util::base64_url_decode(tok);
    if d.is_empty() { anyhow::bail!("POT provider returned empty token"); }
    Ok(d)
}

async fn cycle(http: &reqwest::Client, st: &mut State, target_itag: i32, file: &mut tokio::fs::File, written: &mut u64, quiet: bool, out: &OutputSink) -> Result<()> {
    let body = st.build_request();
    let url = if st.server_url.contains('?') { format!("{}&rn={}", st.server_url, st.request_number) } else { format!("{}?rn={}", st.server_url, st.request_number) };
    let resp = http.post(&url)
        .header("User-Agent", st.client.ua)
        .header("Content-Type", "application/x-protobuf")
        .header("Accept", "application/vnd.yt-ump")
        .body(body).send().await.context("SABR POST")?;
    if !resp.status().is_success() { anyhow::bail!("SABR HTTP {}", resp.status()); }
    let mut parser = ump::UmpParser::new();
    let mut stream = resp.bytes_stream();
    use futures::StreamExt;
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.context("SABR streaming response")?;
        parser.push(&chunk);
        while let Some(part) = parser.next_part() {
            match part.part_type {
                ump::FORMAT_INITIALIZATION_METADATA => {
                    let f = parse_fields(&part.data);
                    let itag = get_len(&f, 2).map(|b| FormatId::decode(b).itag).unwrap_or(0);
                    if itag == target_itag {
                        st.target.initialized = true;
                        st.target.total_end_ms = get_i64(&f, 3).unwrap_or(0);
                        st.target.end_segment = get_i64(&f, 4).unwrap_or(0);
                    }
                }
                ump::MEDIA_HEADER => {
                    let f = parse_fields(&part.data);
                    let header_id = get_varint(&f, 1).unwrap_or(0) as u32;
                    let itag = get_i32(&f, 3).unwrap_or(0);
                    let (mut start_ms, mut duration_ms) = (get_i64(&f, 11).unwrap_or(0), get_i64(&f, 12).unwrap_or(0));
                    if duration_ms == 0 {
                        if let Some(tr) = get_len(&f, 15) {
                            let tf = parse_fields(tr);
                            let timescale = get_i64(&tf, 3).unwrap_or(1000);
                            if start_ms == 0 { start_ms = get_i64(&tf, 1).unwrap_or(0) * 1000 / timescale.max(1); }
                            duration_ms = get_i64(&tf, 2).unwrap_or(0) * 1000 / timescale.max(1);
                        }
                    }
                    st.headers.insert(header_id, HeaderInfo {
                        is_target: itag == target_itag,
                        is_init_seg: get_bool(&f, 8).unwrap_or(false),
                        sequence_number: get_i32(&f, 9).unwrap_or(0),
                        start_ms, duration_ms,
                    });
                }
                ump::MEDIA => {
                    if part.data.is_empty() { continue; }
                    let hid = part.data[0] as u32;
                    let Some(info) = st.headers.get(&hid).cloned() else { continue };
                    if !info.is_target || part.data.len() < 2 { continue; }
                    let payload = &part.data[1..];
                    file.write_all(payload).await.context("SABR write")?;
                    *written += payload.len() as u64;
                }
                ump::MEDIA_END => {
                    if part.data.is_empty() { continue; }
                    let hid = part.data[0] as u32;
                    let Some(info) = st.headers.get(&hid).cloned() else { continue };
                    if !info.is_target || info.is_init_seg { continue; }
                    st.pot_minted_this_stall = false;
                    if info.sequence_number > st.target.max_segment { st.target.max_segment = info.sequence_number; }
                    let end = info.start_ms + info.duration_ms;
                    if end > st.target.downloaded_ms { st.target.downloaded_ms = end; }
                    if !quiet && st.target.total_end_ms > 0 {
                        out.stderr(&format!("\r[SABR] {:5.1}% ({} ms / {} ms)   ", st.target.downloaded_ms as f64 * 100.0 / st.target.total_end_ms as f64, st.target.downloaded_ms, st.target.total_end_ms));
                    } else if !quiet {
                        out.stderr(&format!("\r[SABR] segment {} ({} ms)   ", info.sequence_number, st.target.downloaded_ms));
                    }
                }
                ump::NEXT_REQUEST_POLICY => {
                    let f = parse_fields(&part.data);
                    st.backoff_time_ms = get_i32(&f, 4).unwrap_or(0) as u32;
                    if let Some(c) = get_len(&f, 7) { st.playback_cookie = Some(c.to_vec()); }
                }
                ump::SABR_REDIRECT => {
                    let f = parse_fields(&part.data);
                    if let Some(u) = get_str(&f, 1) { st.server_url = u; }
                }
                ump::SABR_ERROR => {
                    let f = parse_fields(&part.data);
                    anyhow::bail!("SABR error: type={} code={}", get_str(&f, 1).unwrap_or_default(), get_i32(&f, 2).unwrap_or(0));
                }
                ump::SABR_CONTEXT_UPDATE => {
                    let f = parse_fields(&part.data);
                    let t = get_i32(&f, 1).unwrap_or(0);
                    if let Some(v) = get_len(&f, 3) { st.sabr_contexts.insert(t, v.to_vec()); }
                    if get_bool(&f, 4).unwrap_or(false) { st.sabr_send.insert(t); }
                }
                ump::SABR_CONTEXT_SENDING_POLICY => {
                    let f = parse_fields(&part.data);
                    for t in get_all_i32(&f, 1) { st.sabr_send.insert(t); }
                    for t in get_all_i32(&f, 2) { st.sabr_send.remove(&t); }
                    for t in get_all_i32(&f, 3) { st.sabr_discard.insert(t); st.sabr_contexts.remove(&t); }
                }
                ump::STREAM_PROTECTION_STATUS => {
                    let f = parse_fields(&part.data);
                    let status = get_i32(&f, 1).unwrap_or(0);
                    st.last_protection_status = status;
                    if status == 2 {
                        if st.po_token.is_some() { st.po_introduced = true; }
                        if !st.pot_minted_this_stall {
                            if let Some(base) = st.pot_provider_url.clone() {
                                // Mint a fresh token *now* (on pending), like googlevideo.
                                st.pot_minted_this_stall = true;
                                match mint_pot(http, &base, &st.video_id).await {
                                    Ok(tok) => { st.po_token = Some(tok); st.po_introduced = true; if !quiet { out.stderr_ln("\n[SABR] minted fresh PO token from provider"); } }
                                    Err(e) => { if !quiet { out.stderr_ln(&format!("\n[SABR] WARNING: POT provider mint failed: {}", e)); } }
                                }
                            }
                        }
                    }
                    if status == 2 && !st.po_token.is_some() {
                        // googlevideo: status 2 = attestation pending, needs PO token mint + resume.
                        if !quiet { out.stderr_ln("\n[SABR] stream protection: attestation pending (PO token required to continue)"); }
                    } else if status != 0 && !quiet {
                        out.stderr_ln(&format!("\n[SABR] WARNING: stream protection status={}", status));
                    }
                }
                _ => {}
            }
        }
    }
    st.request_number += 1;
    if st.target.done() { st.done = true; }
    Ok(())
}
