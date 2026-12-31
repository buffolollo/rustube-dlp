//! yt-dlp-compatible JSON shaping for `-j` / `-J` output.
//!
//! Downstream tools written against yt-dlp parse its info dict by line
//! (compact JSON, one document per line from `-j`) and index fields that
//! our native dump historically omitted or pretty-printed across lines.
//! This module converts a `VideoInfo` into the yt-dlp-shaped dict:
//! same key set (values null/default where we don't have the data),
//! same `-j` vs `-J` document variants, compact serialisation.
//!
//! Flag behaviour mirrors yt-dlp: `-j` prints one compact document with
//! `filename`/`_filename` set (no `requested_downloads` key); `-J`
//! prints one compact document without `filename` and with
//! `requested_downloads` populated; both flags print both documents.

use serde_json::{json, Map, Value};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::extractor::types::{Format, VideoInfo};
use crate::util::HTTP_USER_AGENT;

pub(crate) fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn num(v: f64) -> Value {
    if v.fract() == 0.0 && v.abs() < 9.0e15 {
        json!(v as i64)
    } else {
        json!(v)
    }
}

fn opt_i64(o: Option<i64>) -> Value {
    match o {
        Some(v) => json!(v),
        None => Value::Null,
    }
}

fn opt_u64(o: Option<u64>) -> Value {
    match o {
        Some(v) => json!(v),
        None => Value::Null,
    }
}

fn opt_f64_num(o: Option<f64>) -> Value {
    o.map(num).unwrap_or(Value::Null)
}

fn opt_str(o: &Option<String>) -> Value {
    match o {
        Some(s) => json!(s),
        None => Value::Null,
    }
}

fn http_headers() -> Value {
    json!({
        "User-Agent": HTTP_USER_AGENT,
        "Accept": "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8",
        "Accept-Language": "en-us,en;q=0.5",
        "Sec-Fetch-Mode": "navigate",
    })
}

/// yt-dlp's quality scale for video heights (see oracle dumps: 144p→0,
/// 240p→5, 360p→6, 480p→7, 720p→8, 1080p→9, …).
fn video_quality(height: i64) -> f64 {
    match height {
        h if h >= 4320 => 12.0,
        h if h >= 2160 => 11.0,
        h if h >= 1440 => 10.0,
        h if h >= 1080 => 9.0,
        h if h >= 720 => 8.0,
        h if h >= 480 => 7.0,
        h if h >= 360 => 6.0,
        h if h >= 240 => 5.0,
        _ => 0.0,
    }
}

/// Effective (abr, tbr, vbr) in yt-dlp semantics. Our internal fields
/// store tbr=bitrate, abr=averageBitrate; yt-dlp reports the average
/// bitrate as tbr for single-kind formats and splits abr/vbr only there.
fn bitrates(f: &Format) -> (Value, Value, Value) {
    let has_v = f.has_video();
    let has_a = f.has_audio();
    let avg = f.abr.or(f.tbr).unwrap_or(0.0);
    if has_v && has_a {
        (Value::Null, f.tbr.map(num).unwrap_or(Value::Null), Value::Null)
    } else if has_a {
        (num(avg), num(avg), json!(0))
    } else {
        (json!(0), num(avg), num(avg))
    }
}

fn quality_and_note(f: &Format) -> (f64, Option<String>) {
    if f.has_video() {
        let q = video_quality(f.height.unwrap_or(0));
        let note = f
            .format_note
            .clone()
            .or_else(|| f.height.map(|h| format!("{}p", h)));
        (q, note)
    } else {
        let abr = f.abr.or(f.tbr).unwrap_or(0.0);
        if abr < 70.0 {
            (2.0, Some("low".into()))
        } else if abr < 160.0 {
            (3.0, Some("medium".into()))
        } else {
            (4.0, Some("high".into()))
        }
    }
}

/// One format as a yt-dlp format dict (all 32 keys the oracle emits).
pub fn format_json(f: &Format) -> Value {
    let has_v = f.has_video();
    let has_a = f.has_audio();
    let (abr, tbr, vbr) = bitrates(f);
    let (quality, note) = quality_and_note(f);
    let resolution = if has_v {
        f.resolution()
    } else {
        "audio only".to_string()
    };
    let format_str = format!(
        "{} - {} ({})",
        f.format_id,
        resolution,
        note.as_deref().unwrap_or("unknown")
    );
    let aspect_ratio = match (f.width, f.height) {
        (Some(w), Some(h)) if h != 0 => json!(w as f64 / h as f64),
        _ => Value::Null,
    };
    let container = if has_v && has_a {
        Value::Null
    } else {
        json!(format!("{}_dash", f.ext))
    };
    let filesize = f.filesize.or(f.content_length);
    json!({
        "format_id": f.format_id,
        "format": format_str,
        "format_note": opt_str(&note),
        "ext": f.ext,
        "protocol": f.protocol,
        "acodec": if has_a { f.acodec.clone() } else { "none".to_string() },
        "vcodec": if has_v { f.vcodec.clone() } else { "none".to_string() },
        "container": container,
        "filesize": opt_u64(filesize),
        "filesize_approx": opt_u64(filesize),
        "tbr": tbr,
        "abr": abr,
        "vbr": vbr,
        "asr": if has_a { opt_i64(f.asr) } else { Value::Null },
        "fps": if has_v { opt_f64_num(f.fps) } else { Value::Null },
        "width": opt_i64(f.width),
        "height": opt_i64(f.height),
        "resolution": resolution,
        "aspect_ratio": aspect_ratio,
        "audio_channels": if has_a { json!(2) } else { Value::Null },
        "dynamic_range": if has_v {
            json!(f.dynamic_range.clone().unwrap_or_else(|| "SDR".into()))
        } else {
            Value::Null
        },
        "language": Value::Null,
        "language_preference": json!(-1),
        "preference": Value::Null,
        "quality": num(quality),
        "source_preference": json!(-1),
        "has_drm": false,
        "available_at": json!(now_secs()),
        "downloader_options": json!({"http_chunk_size": 10485760}),
        "http_headers": http_headers(),
        "url": opt_str(&f.url),
        "video_ext": if has_v { json!(f.ext) } else { json!("none") },
        "audio_ext": if has_a && !has_v { json!(f.ext) } else { json!("none") },
    })
}

pub fn duration_string(secs: i64) -> String {
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    if h > 0 {
        format!("{}:{:02}:{:02}", h, m, s)
    } else {
        format!("{}:{:02}", m, s)
    }
}

fn strip_topic(s: &str) -> String {
    s.strip_suffix(" - Topic").unwrap_or(s).to_string()
}

fn set(map: &mut Map<String, Value>, key: &str, value: Value) {
    map.insert(key.to_string(), value);
}

/// Merged/requested-format dict (yt-dlp's `requested_downloads[0]` shape).
fn merged_json(requested: &[Format], filename: &str) -> Value {
    if requested.is_empty() {
        return Value::Null;
    }
    let v = &requested[0];
    let vj = format_json(v);
    let get = |src: &Value, k: &str| src.get(k).cloned().unwrap_or(Value::Null);
    let mut out = Map::new();
    let mut put = |k: &str, val: Value| set(&mut out, k, val);
    put("_type", json!("video"));
    put(
        "_version",
        json!({
            "version": env!("CARGO_PKG_VERSION"),
            "current_git_head": Value::Null,
            "release_git_head": Value::Null,
            "repository": "yt-dlp/yt-dlp",
        }),
    );
    put("__write_download_archive", json!(false));
    put("_filename", json!(filename));
    put("filename", json!(filename));
    put("requested_formats", Value::Array(requested.iter().map(format_json).collect()));
    if requested.len() == 1 {
        for k in [
            "abr", "acodec", "aspect_ratio", "asr", "audio_channels", "dynamic_range", "ext",
            "filesize_approx", "format", "format_id", "format_note", "fps", "height", "protocol",
            "resolution", "tbr", "vbr", "vcodec", "width",
        ] {
            put(k, get(&vj, k));
        }
        // Single-format requested_downloads carries the extents of `format`
        // above; filesize_approx falls back to filesize.
        if get(&vj, "filesize_approx").is_null() {
            put("filesize_approx", get(&vj, "filesize"));
        }
    } else {
        let a = &requested[1];
        let aj = format_json(a);
        let v_ext = v.ext.clone();
        // Container-compatible pairing (mirrors the merger in main.rs):
        // mp4 video + m4a/mp4 audio merges into mp4; anything else -> mkv.
        let ext = if v_ext == a.ext {
            v_ext
        } else if v_ext == "mp4" && (a.ext == "m4a" || a.ext == "mp4") {
            "mp4".to_string()
        } else {
            "mkv".to_string()
        };
        put("format_id", json!(format!("{}+{}", v.format_id, a.format_id)));
        put(
            "format",
            json!(format!(
                "{}+{}",
                get(&vj, "format").as_str().unwrap_or(""),
                get(&aj, "format").as_str().unwrap_or("")
            )),
        );
        put(
            "format_note",
            json!(format!(
                "{}+{}",
                get(&vj, "format_note").as_str().unwrap_or(""),
                get(&aj, "format_note").as_str().unwrap_or("")
            )),
        );
        put("protocol", json!(format!("{}+{}", v.protocol, a.protocol)));
        put("ext", json!(ext));
        for k in ["width", "height", "fps", "resolution", "aspect_ratio", "vcodec", "tbr", "vbr", "dynamic_range"] {
            put(k, get(&vj, k));
        }
        for k in ["abr", "acodec", "asr", "audio_channels"] {
            put(k, get(&aj, k));
        }
        let approx = match (v.filesize.or(v.content_length), a.filesize.or(a.content_length)) {
            (Some(x), Some(y)) => json!(x + y),
            (Some(x), None) | (None, Some(x)) => json!(x),
            _ => Value::Null,
        };
        put("filesize_approx", approx);
    }
    Value::Object(out)
}

fn default_filename(info: &VideoInfo, ext: &str) -> String {
    let mut clone = info.clone();
    clone.ext = ext.to_string();
    crate::template::expand(crate::template::default_template(), &clone, false)
}

fn sc_format_json(f: &Format, best_abr: Option<f64>) -> Value {
    let abr = f.abr.or(f.tbr).unwrap_or(0.0);
    let is_best = best_abr.map(|b| (abr - b).abs() < 0.001).unwrap_or(false);
    json!({
        "format_id": f.format_id,
        "url": opt_str(&f.url),
        "ext": f.ext,
        "acodec": f.acodec,
        "vcodec": "none",
        "abr": num(abr),
        "protocol": f.protocol,
        "container": format!("{}_dash", f.ext),
        "quality": if is_best { 0 } else { -1 },
        "format_note": Value::Null,
        "preference": Value::Null,
        "audio_ext": f.ext,
        "video_ext": "none",
        "vbr": 0,
        "tbr": num(abr),
        "resolution": "audio only",
        "aspect_ratio": Value::Null,
        "filesize_approx": opt_u64(f.filesize_approx.or(f.filesize).or(f.content_length)),
        "http_headers": http_headers(),
        "format": format!("{} - audio only", f.format_id),
    })
}

fn sc_merged_json(requested: &[Format], filename: &str, best_abr: Option<f64>) -> Value {
    let Some(v) = requested.first() else { return Value::Null };
    let mut out = match sc_format_json(v, best_abr) {
        Value::Object(m) => m,
        _ => Map::new(),
    };
    for k in ["format_note", "preference", "aspect_ratio"] {
        out.remove(k);
    }
    set(&mut out, "_filename", json!(filename));
    set(&mut out, "filename", json!(filename));
    set(&mut out, "__write_download_archive", json!(false));
    Value::Object(out)
}

fn soundcloud_video_json(info: &VideoInfo, single: bool, original_url: &str, requested: &[Format]) -> Value {
    let mut map = Map::new();
    let best_abr = info
        .formats
        .iter()
        .filter_map(|f| f.abr.or(f.tbr))
        .fold(None::<f64>, |acc, v| Some(acc.map_or(v, |a| a.max(v))));
    let uploader = info.uploader.clone();
    let artist = info.artist.clone().or_else(|| uploader.clone());
    let title = info.title.clone();

    let put = |m: &mut Map<String, Value>, k: &str, v: Value| {
        m.insert(k.to_string(), v);
    };
    put(&mut map, "uploader", opt_str(&uploader));
    put(&mut map, "uploader_id", opt_str(&info.uploader_id));
    put(&mut map, "uploader_url", opt_str(&info.uploader_url));
    put(&mut map, "timestamp", opt_i64(info.timestamp));
    put(&mut map, "title", json!(title));
    put(&mut map, "track", json!(title));
    put(&mut map, "description", opt_str(&info.description));
    let dur = info
        .duration_ms
        .map(|ms| num(ms as f64 / 1000.0))
        .or_else(|| info.duration.map(|d| num(d as f64)))
        .unwrap_or(Value::Null);
    put(&mut map, "duration", dur);
    put(&mut map, "webpage_url", opt_str(&info.webpage_url));
    put(&mut map, "license", opt_str(&info.license));
    put(&mut map, "view_count", opt_i64(info.view_count));
    put(&mut map, "like_count", opt_i64(info.like_count));
    put(&mut map, "comment_count", opt_i64(info.comment_count));
    put(&mut map, "repost_count", opt_i64(info.repost_count));
    if let Some(ts) = info.release_timestamp {
        put(&mut map, "release_timestamp", json!(ts));
        put(
            &mut map,
            "release_date",
            json!(crate::extractor::soundcloud::format_date_ymd(ts)),
        );
    }
    if let Some(ts) = info.modified_timestamp {
        put(&mut map, "modified_timestamp", json!(ts));
    }
    put(&mut map, "genres", json!(info.categories));
    put(&mut map, "artists", match &artist {
        Some(u) => json!([u]),
        None => json!([]),
    });
    put(&mut map, "id", json!(info.id));
    put(&mut map, "thumbnails", Value::Array(info.thumbnails.clone()));
    put(
        &mut map,
        "formats",
        Value::Array(
            info.formats
                .iter()
                .map(|f| sc_format_json(f, best_abr))
                .collect(),
        ),
    );
    put(&mut map, "original_url", json!(original_url.split(['?', '#']).next().unwrap_or(original_url)));
    let webpage = info.webpage_url.clone().unwrap_or_default();
    let (basename, domain) = match webpage.split_once("://") {
        Some((_, rest)) => {
            let host = rest.split('/').next().unwrap_or("");
            let domain = host.strip_prefix("www.").unwrap_or(host).to_string();
            let path = rest.splitn(2, '/').nth(1).unwrap_or("");
            let base = path.trim_end_matches('/').rsplit('/').next().unwrap_or("").to_string();
            (base, domain)
        }
        None => (String::new(), String::new()),
    };
    put(&mut map, "webpage_url_basename", json!(basename));
    put(&mut map, "webpage_url_domain", json!(domain));
    put(&mut map, "extractor", json!("soundcloud"));
    put(&mut map, "extractor_key", json!("Soundcloud"));
    put(&mut map, "playlist", Value::Null);
    put(&mut map, "playlist_index", Value::Null);
    put(&mut map, "thumbnail", opt_str(&info.thumbnail));
    put(&mut map, "display_id", json!(info.id));
    put(&mut map, "fulltitle", json!(title));
    put(
        &mut map,
        "duration_string",
        info.duration.map(|d| json!(duration_string(d))).unwrap_or(Value::Null),
    );
    put(&mut map, "upload_date", opt_str(&info.upload_date));
    if let Some(ts) = info.modified_timestamp {
        put(
            &mut map,
            "modified_date",
            json!(crate::extractor::soundcloud::format_date_ymd(ts)),
        );
    }
    put(
        &mut map,
        "release_year",
        info.release_timestamp
            .map(|ts| json!(crate::extractor::soundcloud::year_utc(ts)))
            .unwrap_or(Value::Null),
    );
    put(&mut map, "artist", opt_str(&artist));
    put(
        &mut map,
        "genre",
        info.categories
            .first()
            .map(|g| json!(g))
            .unwrap_or(Value::Null),
    );
    put(&mut map, "requested_subtitles", Value::Null);
    put(&mut map, "_has_drm", Value::Null);
    put(&mut map, "epoch", json!(now_secs()));

    // Selected-format fields at top level (yt-dlp mirrors formats[0]'s key set).
    let selected = requested.first().or_else(|| info.formats.last());
    let mut filename = default_filename(info, &info.ext);
    if let Some(f) = selected {
        if let Value::Object(fm) = sc_format_json(f, best_abr) {
            for (k, v) in fm {
                map.insert(k, v);
            }
        }
        let ext = if requested.is_empty() { info.ext.as_str() } else { f.ext.as_str() };
        filename = default_filename(info, ext);
    }
    put(&mut map, "tags", json!(info.tags));
    if info.tags.is_empty() {
        map.remove("tags");
    }

    put(&mut map, "_type", json!("video"));
    put(
        &mut map,
        "_version",
        json!({
            "version": env!("CARGO_PKG_VERSION"),
            "current_git_head": Value::Null,
            "release_git_head": Value::Null,
            "repository": "yt-dlp/yt-dlp",
        }),
    );
    if single {
        map.remove("filename");
        map.remove("_filename");
        let req: Vec<Format> = if !requested.is_empty() {
            requested.to_vec()
        } else if let Some(f) = info.formats.last() {
            vec![f.clone()]
        } else {
            Vec::new()
        };
        put(
            &mut map,
            "requested_downloads",
            if req.is_empty() {
                Value::Null
            } else {
                json!([sc_merged_json(&req, &filename, best_abr)])
            },
        );
    } else {
        put(&mut map, "filename", json!(filename));
        put(&mut map, "_filename", json!(filename));
        map.remove("requested_downloads");
    }

    Value::Object(map)
}

fn fb_headers() -> Value {
    json!({
        "User-Agent": "facebookexternalhit/1.1",
        "Accept": "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8",
        "Accept-Language": "en-us,en;q=0.5",
        "Sec-Fetch-Mode": "navigate",
    })
}

fn fb_format_json(f: &Format) -> Value {
    if f.format_id == "sd" || f.format_id == "hd" {
        let quality = if f.format_id == "sd" { -3 } else { -2 };
        return json!({
            "format_id": f.format_id,
            "quality": quality,
            "url": opt_str(&f.url),
            "http_headers": fb_headers(),
            "downloader_options": json!({"http_chunk_size": 262144000u64}),
            "protocol": f.protocol,
            "ext": f.ext,
            "video_ext": "mp4",
            "audio_ext": "none",
            "vbr": Value::Null,
            "abr": Value::Null,
            "tbr": Value::Null,
            "resolution": Value::Null,
            "dynamic_range": "SDR",
            "aspect_ratio": Value::Null,
            "filesize_approx": Value::Null,
            "format": format!("{} - unknown", f.format_id),
        });
    }
    let has_v = f.has_video();
    let has_a = f.has_audio();
    let is_audio = has_a && !has_v;
    let abr = f.abr.or(if is_audio { f.tbr } else { None });
    let vbr = if has_v { f.tbr } else { None };
    let resolution = if is_audio { "audio only".to_string() } else { f.resolution() };
    let note = f.format_note.as_deref().unwrap_or("unknown");
    let format_str = if is_audio {
        format!("{} - {} ({})", f.format_id, resolution, note)
    } else {
        format!("{} - {} ({})", f.format_id, resolution, note)
    };
    let container = if is_audio || (has_v && !has_a) {
        json!(format!("{}_dash", f.ext))
    } else {
        Value::Null
    };
    json!({
        "format_id": f.format_id,
        "format_note": opt_str(&f.format_note),
        "ext": f.ext,
        "protocol": f.protocol,
        "vcodec": if has_v { f.vcodec.clone() } else { "none".to_string() },
        "acodec": if has_a { f.acodec.clone() } else { "none".to_string() },
        "width": opt_i64(f.width),
        "height": opt_i64(f.height),
        "fps": opt_f64_num(f.fps),
        "tbr": opt_f64_num(f.tbr),
        "vbr": opt_f64_num(vbr),
        "abr": opt_f64_num(abr),
        "asr": opt_i64(f.asr),
        "filesize": opt_u64(f.filesize),
        "filesize_approx": opt_u64(f.filesize_approx),
        "quality": Value::Null,
        "dynamic_range": if has_v {
            json!(f.dynamic_range.clone().unwrap_or_else(|| "SDR".into()))
        } else {
            Value::Null
        },
        "resolution": resolution,
        "aspect_ratio": Value::Null,
        "container": container,
        "http_headers": fb_headers(),
        "downloader_options": json!({"http_chunk_size": 262144000u64}),
        "format": format_str,
        "url": opt_str(&f.url),
        "video_ext": if has_v { json!(f.ext) } else { json!("none") },
        "audio_ext": if is_audio { json!(f.ext) } else { json!("none") },
        "language": opt_str(&f.language),
        "preference": Value::Null,
        "source_preference": -1,
        "has_drm": false,
        "available_at": json!(now_secs()),
    })
}

fn facebook_video_json(
    info: &VideoInfo,
    single: bool,
    original_url: &str,
    requested: &[Format],
) -> Value {
    let mut map = Map::new();
    let put = |m: &mut Map<String, Value>, k: &str, v: Value| {
        m.insert(k.to_string(), v);
    };
    let webpage = info.webpage_url.clone().unwrap_or_else(|| original_url.to_string());
    let (basename, domain) = match webpage.split_once("://") {
        Some((_, rest)) => {
            let host = rest.split('/').next().unwrap_or("");
            let domain = host.strip_prefix("www.").unwrap_or(host).to_string();
            let path = rest.splitn(2, '/').nth(1).unwrap_or("");
            let base = path.trim_end_matches('/').rsplit('/').next().unwrap_or("").to_string();
            (base, domain)
        }
        None => (String::new(), String::new()),
    };

    put(&mut map, "title", json!(info.title));
    put(&mut map, "description", opt_str(&info.description));
    put(&mut map, "uploader", opt_str(&info.uploader));
    put(&mut map, "uploader_id", opt_str(&info.uploader_id));
    if info.uploader_url.is_some() {
        put(&mut map, "uploader_url", opt_str(&info.uploader_url));
    }
    if info.thumbnail.is_some() {
        put(&mut map, "thumbnail", opt_str(&info.thumbnail));
    }
    put(&mut map, "view_count", opt_i64(info.view_count));
    put(&mut map, "concurrent_view_count", json!(0));
    let dur = info
        .duration_ms
        .map(|ms| num(ms as f64 / 1000.0))
        .or_else(|| info.duration.map(|d| num(d as f64)))
        .unwrap_or(Value::Null);
    put(&mut map, "duration", dur);
    put(&mut map, "id", json!(info.id));
    put(
        &mut map,
        "formats",
        Value::Array(info.formats.iter().map(fb_format_json).collect()),
    );
    put(&mut map, "timestamp", opt_i64(info.timestamp));
    put(&mut map, "automatic_captions", json!({}));
    put(&mut map, "subtitles", json!({}));
    put(&mut map, "webpage_url", json!(webpage));
    put(&mut map, "original_url", json!(original_url));
    put(&mut map, "webpage_url_basename", json!(basename));
    put(&mut map, "webpage_url_domain", json!(domain));
    put(&mut map, "extractor", json!("facebook"));
    put(&mut map, "extractor_key", json!("Facebook"));
    put(&mut map, "playlist", Value::Null);
    put(&mut map, "playlist_index", Value::Null);
    put(&mut map, "display_id", json!(info.id));
    put(&mut map, "fulltitle", json!(info.title));
    put(
        &mut map,
        "duration_string",
        info.duration.map(|d| json!(duration_string(d))).unwrap_or(Value::Null),
    );
    put(&mut map, "upload_date", opt_str(&info.upload_date));
    put(&mut map, "release_year", Value::Null);
    put(&mut map, "requested_subtitles", Value::Null);
    put(&mut map, "_has_drm", Value::Null);
    put(&mut map, "epoch", json!(now_secs()));
    if !info.thumbnails.is_empty() {
        put(&mut map, "thumbnails", Value::Array(info.thumbnails.clone()));
    }

    let req: Vec<Format> = if requested.is_empty() {
        info.formats
            .iter()
            .max_by(|a, b| {
                a.score_video()
                    .partial_cmp(&b.score_video())
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .cloned()
            .into_iter()
            .collect()
    } else {
        requested.to_vec()
    };

    let mut selected_top = Map::new();
    let mut filename = default_filename(info, &info.ext);
    let mut requested_formats: Option<Vec<Value>> = None;

    if req.len() == 1 {
        if let Value::Object(m) = fb_format_json(&req[0]) {
            selected_top = m;
        }
        let merged_ext = req[0].ext.clone();
        filename = default_filename(info, &merged_ext);
    } else if req.len() >= 2 {
        let v = &req[0];
        let a = &req[1];
        let vj = fb_format_json(v);
        let aj = fb_format_json(a);
        let ext = if v.ext == a.ext {
            v.ext.clone()
        } else if v.ext == "mp4" && (a.ext == "m4a" || a.ext == "mp4") {
            "mp4".to_string()
        } else {
            "mkv".to_string()
        };
        filename = default_filename(info, &ext);
        let fstr = |j: &Value| j.get("format").and_then(|x| x.as_str()).unwrap_or("").to_string();
        let num_or = |f: &Format| f.tbr.unwrap_or(0.0);
        put(&mut selected_top, "format_id", json!(format!("{}+{}", v.format_id, a.format_id)));
        put(&mut selected_top, "format", json!(format!("{}+{}", fstr(&vj), fstr(&aj))));
        put(&mut selected_top, "format_note", json!(format!("{}+{}", v.format_note.as_deref().unwrap_or(""), a.format_note.as_deref().unwrap_or(""))));
        put(&mut selected_top, "ext", json!(ext));
        put(&mut selected_top, "protocol", json!(format!("{}+{}", v.protocol, a.protocol)));
        put(&mut selected_top, "vcodec", json!(v.vcodec));
        put(&mut selected_top, "acodec", json!(a.acodec));
        put(&mut selected_top, "width", opt_i64(v.width));
        put(&mut selected_top, "height", opt_i64(v.height));
        put(&mut selected_top, "fps", opt_f64_num(v.fps));
        put(&mut selected_top, "resolution", json!(v.resolution()));
        put(&mut selected_top, "aspect_ratio", Value::Null);
        put(&mut selected_top, "dynamic_range", json!(v.dynamic_range.clone().unwrap_or_else(|| "SDR".into())));
        put(&mut selected_top, "tbr", opt_f64_num(Some(num_or(v) + num_or(a))));
        put(&mut selected_top, "vbr", opt_f64_num(v.tbr));
        put(&mut selected_top, "abr", opt_f64_num(a.abr.or(a.tbr)));
        put(&mut selected_top, "asr", opt_i64(a.asr));
        put(&mut selected_top, "audio_channels", json!(2));
        put(&mut selected_top, "language", opt_str(&a.language));
        let approx = match (v.filesize_approx, a.filesize_approx) {
            (Some(x), Some(y)) => Some(x + y),
            (Some(x), None) | (None, Some(x)) => Some(x),
            _ => None,
        };
        put(&mut selected_top, "filesize_approx", opt_u64(approx));
        requested_formats = Some(vec![vj, aj]);
    }

    for (k, v) in selected_top.clone() {
        map.insert(k, v);
    }
    if let Some(rf) = &requested_formats {
        put(&mut map, "requested_formats", Value::Array(rf.clone()));
    }

    let mut section = selected_top.clone();
    put(&mut section, "_filename", json!(filename));
    put(&mut section, "filename", json!(filename));
    if let Some(rf) = requested_formats {
        put(&mut section, "requested_formats", Value::Array(rf));
    }
    put(&mut section, "_type", json!("video"));
    put(&mut section, "__write_download_archive", json!(false));
    put(
        &mut section,
        "_version",
        json!({
            "version": env!("CARGO_PKG_VERSION"),
            "current_git_head": Value::Null,
            "release_git_head": Value::Null,
            "repository": "yt-dlp/yt-dlp",
        }),
    );

    put(&mut map, "_type", json!("video"));
    put(
        &mut map,
        "_version",
        json!({
            "version": env!("CARGO_PKG_VERSION"),
            "current_git_head": Value::Null,
            "release_git_head": Value::Null,
            "repository": "yt-dlp/yt-dlp",
        }),
    );
    if single {
        map.remove("filename");
        map.remove("_filename");
        put(&mut map, "requested_downloads", json!([section]));
    } else {
        put(&mut map, "filename", json!(filename));
        put(&mut map, "_filename", json!(filename));
        map.remove("requested_downloads");
    }
    Value::Object(map)
}

/// Build the yt-dlp-shaped info dict for `-j` (single=false) or `-J`
/// (single=true). `requested` is the default-selected format list
/// (1 entry, or [video, audio] for a merged selection).
pub fn video_json(info: &VideoInfo, single: bool, original_url: &str, requested: &[Format]) -> Value {
    if info.extractor.eq_ignore_ascii_case("soundcloud") {
        return soundcloud_video_json(info, single, original_url, requested);
    }
    if info.extractor.eq_ignore_ascii_case("facebook") {
        return facebook_video_json(info, single, original_url, requested);
    }
    let base = serde_json::to_value(info).unwrap_or(Value::Null);
    let mut map = match base {
        Value::Object(m) => m,
        _ => Map::new(),
    };

    // Formats in yt-dlp shape.
    set(
        &mut map,
        "formats",
        Value::Array(info.formats.iter().map(format_json).collect()),
    );

    let pre_ext = requested
        .first()
        .map(|f| f.ext.clone())
        .unwrap_or_else(|| info.ext.clone());
    let merged = merged_json(requested, &default_filename(info, &pre_ext));
    // Recompute filename with the merged ext (mkv when containers differ).
    let merged_ext = merged
        .get("ext")
        .and_then(|e| e.as_str())
        .unwrap_or(&info.ext)
        .to_string();
    let filename = default_filename(info, &merged_ext);
    let merged = merged_json(requested, &filename);

    let get_merged = |k: &str| merged.get(k).cloned().unwrap_or(Value::Null);
    if !requested.is_empty() {
        for k in [
            "format_id", "format", "format_note", "ext", "protocol", "width", "height", "fps",
            "resolution", "aspect_ratio", "vcodec", "acodec", "abr", "tbr", "vbr", "asr",
            "audio_channels", "dynamic_range", "filesize_approx",
        ] {
            set(&mut map, k, get_merged(k));
        }
    }
    set(
        &mut map,
        "requested_formats",
        Value::Array(requested.iter().map(format_json).collect()),
    );

    // Identity / origin fields.
    set(&mut map, "_type", json!("video"));
    set(
        &mut map,
        "_version",
        json!({
            "version": env!("CARGO_PKG_VERSION"),
            "current_git_head": Value::Null,
            "release_git_head": Value::Null,
            "repository": "yt-dlp/yt-dlp",
        }),
    );
    set(&mut map, "_has_drm", Value::Null);
    set(
        &mut map,
        "_format_sort_fields",
        json!(["quality", "res", "fps", "hdr:12", "source", "vcodec", "channels", "acodec", "lang", "proto"]),
    );
    set(&mut map, "extractor_key", json!("Youtube"));
    set(&mut map, "display_id", json!(info.id));
    set(&mut map, "fulltitle", json!(info.title));
    set(&mut map, "original_url", json!(original_url));
    let webpage = info.webpage_url.clone().unwrap_or_default();
    let (basename, domain) = match webpage.split_once("://") {
        Some((_, rest)) => {
            let host = rest.split('/').next().unwrap_or("");
            let domain = host.strip_prefix("www.").unwrap_or(host).to_string();
            let path = rest.splitn(2, '/').nth(1).unwrap_or("");
            let base = path.trim_end_matches('/').rsplit('/').next().unwrap_or("").to_string();
            (base, domain)
        }
        None => (String::new(), String::new()),
    };
    set(&mut map, "webpage_url_basename", json!(basename));
    set(&mut map, "webpage_url_domain", json!(domain));

    // Channel/uploader (yt-dlp strips the auto-generated " - Topic" suffix).
    let channel_clean = info.channel.as_deref().map(strip_topic);
    let uploader_clean = info.uploader.as_deref().map(strip_topic);
    set(&mut map, "channel", opt_str(&channel_clean));
    set(&mut map, "uploader", opt_str(&uploader_clean));
    let channel_url = info.channel_id.as_ref().map(|id| format!("https://www.youtube.com/channel/{}", id));
    set(&mut map, "channel_url", opt_str(&channel_url));
    let uploader_url = info.uploader_id.as_ref().map(|id| format!("https://www.youtube.com/channel/{}", id));
    set(&mut map, "uploader_url", opt_str(&uploader_url));
    set(&mut map, "channel_follower_count", Value::Null);
    set(&mut map, "channel_is_verified", Value::Null);
    set(&mut map, "creator", opt_str(&uploader_clean));
    set(
        &mut map,
        "creators",
        match &uploader_clean {
            Some(u) => json!([u]),
            None => json!([]),
        },
    );
    set(&mut map, "artist", opt_str(&uploader_clean));
    set(
        &mut map,
        "artists",
        match &uploader_clean {
            Some(u) => json!([u]),
            None => json!([]),
        },
    );
    set(&mut map, "track", json!(info.title));
    set(&mut map, "album", Value::Null);
    set(&mut map, "alt_title", json!(info.title));

    // Dates / counts (null where the player response gave us nothing).
    set(&mut map, "epoch", json!(now_secs()));
    set(&mut map, "timestamp", opt_i64(info.timestamp));
    set(&mut map, "upload_date", opt_str(&info.upload_date));
    set(&mut map, "release_date", opt_str(&info.upload_date));
    set(
        &mut map,
        "release_timestamp",
        opt_i64(info.timestamp),
    );
    let release_year = info
        .upload_date
        .as_ref()
        .and_then(|d| d.get(..4))
        .and_then(|y| y.parse::<i64>().ok());
    set(&mut map, "release_year", opt_i64(release_year));
    set(
        &mut map,
        "duration_string",
        info.duration.map(|d| json!(duration_string(d))).unwrap_or(Value::Null),
    );
    set(&mut map, "like_count", opt_i64(info.like_count));
    set(&mut map, "comment_count", Value::Null);
    set(&mut map, "average_rating", Value::Null);
    set(&mut map, "view_count", opt_i64(info.view_count));

    // Thumbnails: normalise entries to yt-dlp's shape.
    let thumbs: Vec<Value> = info
        .thumbnails
        .iter()
        .enumerate()
        .map(|(i, t)| {
            let mut tm = match t.clone() {
                Value::Object(m) => m,
                _ => Map::new(),
            };
            if !tm.contains_key("id") {
                set(&mut tm, "id", json!(i.to_string()));
            }
            if !tm.contains_key("resolution") {
                if let (Some(w), Some(h)) = (
                    tm.get("width").and_then(|x| x.as_i64()),
                    tm.get("height").and_then(|x| x.as_i64()),
                ) {
                    set(&mut tm, "resolution", json!(format!("{}x{}", w, h)));
                }
            }
            if !tm.contains_key("preference") {
                set(&mut tm, "preference", json!(-1));
            }
            Value::Object(tm)
        })
        .collect();
    let thumb_url = info
        .thumbnail
        .clone()
        .or_else(|| thumbs.last().and_then(|t| t.get("url")).and_then(|u| u.as_str()).map(|s| s.to_string()));
    set(&mut map, "thumbnail", opt_str(&thumb_url));
    set(&mut map, "thumbnails", Value::Array(thumbs));

    set(&mut map, "categories", json!(info.categories));
    set(&mut map, "tags", json!(info.tags));
    set(&mut map, "subtitles", json!({}));
    set(&mut map, "automatic_captions", json!({}));
    set(&mut map, "requested_subtitles", Value::Null);
    set(&mut map, "chapters", Value::Null);
    set(&mut map, "heatmap", Value::Null);
    set(&mut map, "playlist", Value::Null);
    set(&mut map, "playlist_index", Value::Null);

    set(&mut map, "age_limit", json!(0));
    set(&mut map, "is_live", json!(false));
    set(&mut map, "was_live", json!(false));
    set(&mut map, "live_status", json!("not_live"));
    set(&mut map, "media_type", json!("video"));
    set(&mut map, "availability", json!("public"));
    set(&mut map, "playable_in_embed", json!(true));
    set(&mut map, "language", Value::Null);
    set(&mut map, "stretched_ratio", Value::Null);

    if single {
        map.remove("filename");
        map.remove("_filename");
        set(
            &mut map,
            "requested_downloads",
            if requested.is_empty() {
                Value::Null
            } else {
                json!([merged])
            },
        );
    } else {
        // Oracle `-j` docs carry filename/_filename and omit
        // requested_downloads entirely (verified against yt-dlp).
        set(&mut map, "filename", json!(filename));
        set(&mut map, "_filename", json!(filename));
        map.remove("requested_downloads");
    }

    Value::Object(map)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extractor::types::Format;

    fn audio_fmt() -> Format {
        Format {
            format_id: "140".into(),
            ext: "m4a".into(),
            url: Some("https://example/140".into()),
            protocol: "https".into(),
            format_note: Some("tiny".into()),
            vcodec: "none".into(),
            acodec: "mp4a.40.2".into(),
            tbr: Some(131.072),
            abr: Some(129.621),
            asr: Some(44100),
            filesize: Some(2698224),
            ..Default::default()
        }
    }

    fn video_fmt() -> Format {
        Format {
            format_id: "137".into(),
            ext: "mp4".into(),
            url: Some("https://example/137".into()),
            protocol: "https".into(),
            format_note: Some("1080p".into()),
            width: Some(1920),
            height: Some(1080),
            fps: Some(25.0),
            vcodec: "avc1.640020".into(),
            acodec: "none".into(),
            tbr: Some(311.191),
            abr: Some(192.057),
            filesize: Some(3997680),
            ..Default::default()
        }
    }

    #[test]
    fn audio_format_shape() {
        let j = format_json(&audio_fmt());
        assert_eq!(j["format_id"], json!("140"));
        assert_eq!(j["format"], json!("140 - audio only (medium)"));
        assert_eq!(j["format_note"], json!("medium"));
        assert_eq!(j["quality"], json!(3));
        assert_eq!(j["abr"], json!(129.621));
        assert_eq!(j["tbr"], json!(129.621));
        assert_eq!(j["vbr"], json!(0));
        assert_eq!(j["container"], json!("m4a_dash"));
        assert_eq!(j["video_ext"], json!("none"));
        assert_eq!(j["audio_ext"], json!("m4a"));
        assert!(j["fps"].is_null());
        assert!(j["dynamic_range"].is_null());
        assert_eq!(j["audio_channels"], json!(2));
        assert_eq!(j["downloader_options"]["http_chunk_size"], json!(10485760));
        assert!(j["http_headers"]["User-Agent"].as_str().unwrap().contains("Mozilla"));
    }

    #[test]
    fn video_only_format_shape() {
        let j = format_json(&video_fmt());
        assert_eq!(j["format"], json!("137 - 1920x1080 (1080p)"));
        assert_eq!(j["abr"], json!(0));
        assert_eq!(j["tbr"], json!(192.057));
        assert_eq!(j["vbr"], json!(192.057));
        assert_eq!(j["container"], json!("mp4_dash"));
        assert_eq!(j["quality"], json!(9));
        assert!(j["audio_channels"].is_null());
        assert_eq!(j["fps"], json!(25));
    }

    #[test]
    fn video_json_variants() {
        let v = video_fmt();
        let a = audio_fmt();
        let info = VideoInfo {
            id: "ew5SltGQefE".into(),
            title: "Met Gala".into(),
            duration: Some(167),
            webpage_url: Some("https://www.youtube.com/watch?v=ew5SltGQefE".into()),
            formats: vec![v.clone(), a.clone()],
            ..Default::default()
        };
        let req = vec![v, a];
        let jdoc = video_json(&info, false, "https://music.youtube.com/watch?v=ew5SltGQefE", &req);
        assert_eq!(jdoc["_type"], json!("video"));
        assert_eq!(jdoc["extractor_key"], json!("Youtube"));
        assert_eq!(jdoc["duration_string"], json!("2:47"));
        assert_eq!(jdoc["original_url"], json!("https://music.youtube.com/watch?v=ew5SltGQefE"));
        assert_eq!(jdoc["webpage_url_domain"], json!("youtube.com"));
        assert_eq!(jdoc["format_id"], json!("137+140"));
        assert_eq!(jdoc["requested_formats"].as_array().unwrap().len(), 2);
        assert!(jdoc.get("requested_downloads").is_none());
        assert!(jdoc["filename"].as_str().unwrap().ends_with(".mp4"));

        let sdoc = video_json(&info, true, "https://music.youtube.com/watch?v=ew5SltGQefE", &req);
        assert!(sdoc.get("filename").is_none());
        let rd = &sdoc["requested_downloads"][0];
        assert_eq!(rd["format_id"], json!("137+140"));
        assert_eq!(rd["requested_formats"].as_array().unwrap().len(), 2);
        assert_eq!(rd["format_note"], json!("1080p+medium"));
    }

    #[test]
    fn soundcloud_video_json_variants() {
        let f = Format {
            format_id: "hls_aac_160k".into(),
            ext: "m4a".into(),
            url: Some("https://example/playlist.m3u8".into()),
            protocol: "m3u8_native".into(),
            vcodec: "none".into(),
            acodec: "mp4a.40.2".into(),
            abr: Some(160.0),
            tbr: Some(160.0),
            filesize_approx: Some(4480140),
            ..Default::default()
        };
        let info = VideoInfo {
            id: "1169959861".into(),
            title: "ALL U WANT FOR CHRISTMAS 3 [2021 edition]".into(),
            ext: "m4a".into(),
            uploader: Some("Explorers of the Internet".into()),
            uploader_id: Some("162401981".into()),
            uploader_url: Some("https://soundcloud.com/explorersoftheinternet".into()),
            duration: Some(224),
            duration_ms: Some(224007),
            timestamp: Some(1638376765),
            upload_date: Some("20211201".into()),
            modified_timestamp: Some(1738432964),
            view_count: Some(314649),
            like_count: Some(11417),
            comment_count: Some(1052),
            repost_count: Some(834),
            license: Some("all-rights-reserved".into()),
            categories: vec!["Comedy".into()],
            tags: vec!["EOTI".into()],
            thumbnail: Some("https://i1.sndcdn.com/artworks-x-original.jpg".into()),
            webpage_url: Some("https://soundcloud.com/explorersoftheinternet/christmas2021".into()),
            extractor: "soundcloud".into(),
            formats: vec![f.clone()],
            ..Default::default()
        };
        let req = vec![f];
        let orig = "https://soundcloud.com/explorersoftheinternet/christmas2021?si=x&utm_source=y";
        let jdoc = video_json(&info, false, orig, &req);
        assert_eq!(jdoc["extractor"], json!("soundcloud"));
        assert_eq!(jdoc["extractor_key"], json!("Soundcloud"));
        assert_eq!(jdoc["original_url"], json!("https://soundcloud.com/explorersoftheinternet/christmas2021"));
        assert_eq!(jdoc["duration"], json!(224.007));
        assert_eq!(jdoc["duration_string"], json!("3:44"));
        assert_eq!(jdoc["format_id"], json!("hls_aac_160k"));
        assert_eq!(jdoc["quality"], json!(0));
        assert_eq!(jdoc["filesize_approx"], json!(4480140));
        assert!(jdoc["filename"].as_str().unwrap().ends_with(".m4a"));
        assert!(jdoc.get("requested_downloads").is_none());

        let sdoc = video_json(&info, true, orig, &req);
        assert!(sdoc.get("filename").is_none());
        let rd = &sdoc["requested_downloads"][0];
        assert_eq!(rd["format_id"], json!("hls_aac_160k"));
        assert_eq!(rd["__write_download_archive"], json!(false));
        assert!(rd.get("format_note").is_none());
        assert!(rd.get("preference").is_none());
        assert!(rd.get("aspect_ratio").is_none());
    }

    #[test]
    fn duration_strings() {
        assert_eq!(duration_string(47), "0:47");
        assert_eq!(duration_string(167), "2:47");
        assert_eq!(duration_string(3723), "1:02:03");
        assert_eq!(duration_string(3600), "1:00:00");
    }
}
