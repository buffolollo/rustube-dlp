pub mod facebook;
pub mod format_selector;
pub mod hls;
pub mod search;
pub mod soundcloud;
pub mod types;
pub mod yt_compat;
pub mod youtube;

use anyhow::Result;
use std::sync::OnceLock;
use regex::Regex;

/// Extract the 11-char video ID from any supported YouTube URL form.
/// Returns (id, is_music_url).
pub fn parse_video_id(input: &str) -> Result<(String, bool)> {
    let s = input.trim();
    // bare id
    if s.len() == 11 && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
        return Ok((s.to_string(), false));
    }
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(
        r"(?i)(?:youtube\.com/(?:watch\?[^#]*v=|shorts/|embed/|v/|live/|music\?[^#]*)|youtu\.be/|music\.youtube\.com/watch\?[^#]*v=)([0-9A-Za-z_-]{11})"
    ).unwrap());
    if let Some(cap) = re.captures(s) {
        let is_music = s.to_lowercase().contains("music.youtube.com");
        return Ok((cap[1].to_string(), is_music));
    }
    // fallback: v= param anywhere
    static RE2: OnceLock<Regex> = OnceLock::new();
    let re2 = RE2.get_or_init(|| Regex::new(r"[?&;]v=([0-9A-Za-z_-]{11})").unwrap());
    if let Some(cap) = re2.captures(s) {
        return Ok((cap[1].to_string(), s.to_lowercase().contains("music.")));
    }
    anyhow::bail!("Unsupported URL (only youtube.com / music.youtube.com / youtu.be / soundcloud.com / facebook.com / fb.watch): {}", input)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ids() {
        assert_eq!(parse_video_id("https://www.youtube.com/watch?v=dQw4w9WgXcQ").unwrap().0, "dQw4w9WgXcQ");
        assert_eq!(parse_video_id("https://music.youtube.com/watch?v=dQw4w9WgXcQ&si=x").unwrap(), ("dQw4w9WgXcQ".into(), true));
        assert_eq!(parse_video_id("https://youtu.be/dQw4w9WgXcQ?t=42").unwrap().0, "dQw4w9WgXcQ");
        assert_eq!(parse_video_id("https://www.youtube.com/shorts/dQw4w9WgXcQ").unwrap().0, "dQw4w9WgXcQ");
        assert_eq!(parse_video_id("dQw4w9WgXcQ").unwrap().0, "dQw4w9WgXcQ");
        assert!(parse_video_id("https://vimeo.com/123").is_err());
    }
}
