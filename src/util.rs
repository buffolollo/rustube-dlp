/// User-Agent used by the shared downloader client (see `main::build_http`);
/// also advertised in yt-dlp-compatible `http_headers` (see yt_compat).
pub const HTTP_USER_AGENT: &str = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36";

pub fn sanitize_filename(s: &str, restrict: bool) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if restrict {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ' ' | '[' | ']' | '(' | ')') {
                out.push(c);
            } else {
                out.push('_');
            }
        } else if matches!(c, '/' | '\\' | '\n' | '\r' | '\t') || (c as u32) < 0x20 {
            out.push(' ');
        } else {
            out.push(c);
        }
    }
    let trimmed = out.trim().trim_matches('.');
    let mut s = if trimmed.is_empty() { "video".to_string() } else { trimmed.to_string() };
    // Keep individual template fields well below filesystem NAME_MAX so a
    // long Facebook title/post message plus " [id].ext" still fits.
    const MAX_FIELD_BYTES: usize = 180;
    if s.len() > MAX_FIELD_BYTES {
        let mut end = MAX_FIELD_BYTES;
        while end > 0 && !s.is_char_boundary(end) {
            end -= 1;
        }
        s.truncate(end);
        let t = s.trim().trim_matches('.').to_string();
        s = if t.is_empty() { "video".to_string() } else { t };
    }
    s
}

pub fn human_bytes(n: u64) -> String {
    const U: [&str; 6] = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"];
    let mut v = n as f64;
    let mut i = 0;
    while v >= 1024.0 && i < U.len() - 1 { v /= 1024.0; i += 1; }
    if i == 0 { format!("{} {}", n, U[i]) } else { format!("{:.2} {}", v, U[i]) }
}

/// Lenient URL-safe base64 decode (padding optional) — for ustreamer config.
pub fn base64_url_decode(s: &str) -> Vec<u8> {
    fn val(c: u8) -> Option<u32> {
        match c {
            b'A'..=b'Z' => Some((c - b'A') as u32),
            b'a'..=b'z' => Some((c - b'a' + 26) as u32),
            b'0'..=b'9' => Some((c - b'0' + 52) as u32),
            b'-' | b'+' => Some(62),
            b'_' | b'/' => Some(63),
            _ => None,
        }
    }
    let bytes: Vec<u8> = s.bytes().filter(|b| val(*b).is_some()).collect();
    let mut out = Vec::with_capacity(bytes.len() * 3 / 4 + 4);
    for chunk in bytes.chunks(4) {
        let mut acc: u32 = 0;
        for (i, &c) in chunk.iter().enumerate() {
            acc |= val(c).unwrap() << (18 - 6 * i);
        }
        let n = chunk.len();
        if n >= 2 { out.push((acc >> 16) as u8); }
        if n >= 3 { out.push((acc >> 8) as u8); }
        if n >= 4 { out.push(acc as u8); }
    }
    out
}

pub fn ext_from_mime(mime: &str) -> String {
    let base = mime.split(';').next().unwrap_or("").trim();
    match base {
        "video/mp4" => "mp4", "video/webm" => "webm", "video/x-flv" => "flv",
        "audio/mp4" => "m4a", "audio/webm" => "webm", "audio/mpeg" => "mp3",
        "audio/ogg" => "ogg", "audio/x-wav" | "audio/wav" => "wav",
        _ => return base.split('/').nth(1).unwrap_or("bin").to_string(),
    }.to_string()
}
