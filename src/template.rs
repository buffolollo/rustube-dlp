use crate::extractor::types::VideoInfo;
use crate::util::sanitize_filename;

/// Expand yt-dlp-style %(field)s / %(field)0Nd templates (subset).
pub fn expand(tpl: &str, info: &VideoInfo, restrict: bool) -> String {
    let mut out = String::with_capacity(tpl.len());
    let mut chars = tpl.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '%' { out.push(c); continue; }
        if chars.peek() == Some(&'%') { chars.next(); out.push('%'); continue; }
        if chars.peek() != Some(&'(') { out.push(c); continue; }
        chars.next(); // (
        let mut field = String::new();
        for f in chars.by_ref() { if f == ')' { break; } field.push(f); }
        // flags: optional width like 0>... keep simple: strip leading pad spec until 's'/'d'
        let mut spec = String::new();
        while let Some(&p) = chars.peek() {
            if p == 's' || p == 'd' || p == 'f' { chars.next(); break; }
            spec.push(chars.next().unwrap());
        }
        let _ = spec;
        let val = match field.as_str() {
            "title" => info.title.clone(),
            "id" => info.id.clone(),
            "ext" => info.ext.clone(),
            "uploader" => info.uploader.clone().unwrap_or_default(),
            "channel" => info.uploader.clone().unwrap_or_default(),
            "upload_date" => info.upload_date.clone().unwrap_or_default(),
            "duration" => info.duration.map(|d| d.to_string()).unwrap_or_default(),
            "format_id" => info.selected_format_id.clone().unwrap_or_default(),
            "artist" => info.uploader.clone().unwrap_or_default(),
            "album" => String::new(),
            _ => String::new(),
        };
        out.push_str(&sanitize_filename(&val_for_path(&val), restrict));
    }
    out
}

fn val_for_path(v: &str) -> String { v.to_string() }

pub fn default_template() -> &'static str { "%(title)s [%(id)s].%(ext)s" }

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn expands() {
        let info = VideoInfo { id: "dQw4w9WgXcQ".into(), title: "Never Gonna/Give".into(), ext: "mp4".into(), ..Default::default() };
        assert_eq!(expand("%(title)s [%(id)s].%(ext)s", &info, false), "Never Gonna Give [dQw4w9WgXcQ].mp4");
    }
}
