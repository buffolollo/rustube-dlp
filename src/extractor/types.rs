use serde::Serialize;

#[derive(Debug, Clone, Default, Serialize)]
pub struct Format {
    pub format_id: String,
    pub ext: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    pub protocol: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub format_note: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fps: Option<f64>,
    pub vcodec: String,
    pub acodec: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tbr: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub abr: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub asr: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub filesize: Option<u64>,
    /// Estimated size when the extractor only knows bitrate × duration
    /// (e.g. SoundCloud transcodings); not a hard download length.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub filesize_approx: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dynamic_range: Option<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub audio_channels: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    // internal, not serialized
    #[serde(skip)]
    pub mime_type: String,
    #[serde(skip)]
    pub quality_label: Option<String>,
    #[serde(skip)]
    pub signature_cipher: Option<String>,
    #[serde(skip)]
    pub content_length: Option<u64>,
    #[serde(skip)]
    pub last_modified: Option<u64>,
    #[serde(skip)]
    pub xtags: Option<String>,
}

impl Format {
    pub fn has_video(&self) -> bool { self.vcodec != "none" && !self.vcodec.is_empty() }
    pub fn has_audio(&self) -> bool { self.acodec != "none" && !self.acodec.is_empty() }
    pub fn is_combined(&self) -> bool { self.has_video() && self.has_audio() }
    pub fn resolution(&self) -> String {
        match (self.width, self.height) {
            (Some(w), Some(h)) => format!("{}x{}", w, h),
            (_, Some(h)) => format!("{}p", h),
            _ => "audio only".to_string(),
        }
    }
    pub fn score_video(&self) -> f64 {
        self.height.unwrap_or(0) as f64 * 1000.0 + self.fps.unwrap_or(0.0) + self.tbr.unwrap_or(0.0) / 10_000.0
    }
    pub fn score_audio(&self) -> f64 {
        self.abr.or(self.tbr).unwrap_or(0.0)
    }
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct VideoInfo {
    pub id: String,
    pub title: String,
    pub ext: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uploader: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uploader_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uploader_url: Option<String>,
    /// Display artist when it differs from the uploader (SoundCloud publisher
    /// metadata); falls back to uploader when absent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub artist: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub channel: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub channel_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration: Option<i64>,
    /// Exact duration in milliseconds when available (SoundCloud); used for
    /// yt-dlp-compatible JSON while `duration` stays whole seconds.
    #[serde(skip)]
    pub duration_ms: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub view_count: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub like_count: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub comment_count: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repost_count: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub license: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub modified_timestamp: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub release_timestamp: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub upload_date: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timestamp: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thumbnail: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub thumbnails: Vec<serde_json::Value>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub categories: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub webpage_url: Option<String>,
    pub extractor: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub formats: Vec<Format>,
    #[serde(skip)]
    pub selected_format_id: Option<String>,
    #[serde(skip)]
    pub player_js_url: Option<String>,
    #[serde(skip)]
    pub is_music: bool,
    /// SABR streaming endpoint (serverAbrStreamingUrl) when present.
    #[serde(skip)]
    pub server_abr_url: Option<String>,
    #[serde(skip)]
    pub hls_manifest_url: Option<String>,
    #[serde(skip)]
    pub ustreamer_config: Vec<u8>,
}

impl VideoInfo {
    pub fn best_combined_ext(&self) -> String {
        if let Some(f) = self.formats.iter().filter(|f| f.is_combined()).max_by(|a, b| a.score_video().partial_cmp(&b.score_video()).unwrap_or(std::cmp::Ordering::Equal)) {
            f.ext.clone()
        } else { "mp4".into() }
    }
}
