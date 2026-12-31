use anyhow::{bail, Result};
use crate::extractor::types::Format;

#[derive(Debug, Clone)]
pub enum Selected {
    Single(Format),
    Merge(Format, Format), // video, audio
}

impl Selected {
    pub fn format_id(&self) -> String {
        match self { Selected::Single(f) => f.format_id.clone(), Selected::Merge(v, a) => format!("{}+{}", v.format_id, a.format_id) }
    }
    pub fn ext_hint(&self) -> String {
        match self { Selected::Single(f) => f.ext.clone(), Selected::Merge(v, _) => v.ext.clone() }
    }
}

fn apply_filter(formats: &[Format], filter: &str) -> Vec<Format> {
    // filter like "height<=720", "ext=mp4", "vcodec!=none" (single predicate, comma = AND)
    let mut out: Vec<Format> = formats.to_vec();
    for pred in filter.split(',') {
        let pred = pred.trim();
        if pred.is_empty() { continue; }
        let (key, op, val) = if let Some(i) = pred.find("<=") { (&pred[..i], "<=", &pred[i+2..]) }
            else if let Some(i) = pred.find(">=") { (&pred[..i], ">=", &pred[i+2..]) }
            else if let Some(i) = pred.find("!=") { (&pred[..i], "!=", &pred[i+2..]) }
            else if let Some(i) = pred.find('=') { (&pred[..i], "=", &pred[i+1..]) }
            else if let Some(i) = pred.find('<') { (&pred[..i], "<", &pred[i+1..]) }
            else if let Some(i) = pred.find('>') { (&pred[..i], ">", &pred[i+1..]) }
            else { continue; };
        out.retain(|f| cmp_str(f, key.trim(), op, val.trim()));
    }
    out
}

fn cmp_str(f: &Format, key: &str, op: &str, val: &str) -> bool {
    let num_l: Option<f64> = match key {
        "height" => f.height.map(|x| x as f64), "width" => f.width.map(|x| x as f64),
        "fps" => f.fps, "tbr" => f.tbr, "abr" => f.abr, "filesize" => f.filesize.map(|x| x as f64),
        _ => None,
    };
    if let Some(l) = num_l {
        let r: f64 = val.parse().unwrap_or(0.0);
        return match op { "<=" => l <= r, ">=" => l >= r, "<" => l < r, ">" => l > r, "=" => l == r, "!=" => l != r, _ => true };
    }
    let l = match key {
        "ext" => f.ext.clone(), "vcodec" => f.vcodec.clone(), "acodec" => f.acodec.clone(),
        "format_id" => f.format_id.clone(), _ => return true,
    };
    match op { "=" => l == val, "!=" => l != val, _ => true }
}

fn split_filter(spec: &str) -> (&str, Option<String>) {
    if let Some(i) = spec.find('[') {
        let j = spec.rfind(']').unwrap_or(spec.len());
        (spec[..i].trim(), Some(spec[i+1..j].to_string()))
    } else { (spec.trim(), None) }
}

fn best_video(formats: &[Format], worst: bool) -> Option<Format> {
    // Like yt-dlp, bestvideo selects video-only streams; combined streams
    // are left for the `best` fallback so we don't merge a file with itself.
    let mut c: Vec<&Format> = formats.iter().filter(|f| f.has_video() && !f.has_audio()).collect();
    c.sort_by(|a, b| a.score_video().partial_cmp(&b.score_video()).unwrap_or(std::cmp::Ordering::Equal));
    if worst { c.first().map(|f| (*f).clone()) } else { c.last().map(|f| (*f).clone()) }
}
fn best_audio(formats: &[Format], worst: bool) -> Option<Format> {
    let mut c: Vec<&Format> = formats.iter().filter(|f| f.has_audio() && !f.has_video()).collect();
    c.sort_by(|a, b| a.score_audio().partial_cmp(&b.score_audio()).unwrap_or(std::cmp::Ordering::Equal));
    if worst { c.first().map(|f| (*f).clone()) } else { c.last().map(|f| (*f).clone()) }
}
fn best_combined(formats: &[Format], worst: bool) -> Option<Format> {
    let mut c: Vec<&Format> = formats.iter().filter(|f| f.is_combined()).collect();
    c.sort_by(|a, b| a.score_video().partial_cmp(&b.score_video()).unwrap_or(std::cmp::Ordering::Equal));
    if worst { c.first().map(|f| (*f).clone()) } else { c.last().map(|f| (*f).clone()) }
}

fn select_one(formats: &[Format], spec: &str) -> Result<Selected> {
    let (mut base, filter) = split_filter(spec);
    base = base.trim_end_matches('*'); // yt-dlp "prefer webm" marker — accepted & ignored in v1 ranking
    let pool_holder: Vec<Format> = if let Some(f) = &filter { apply_filter(formats, f) } else { formats.to_vec() };
    let pool: &[Format] = &pool_holder;
    let _ = &mut base;
    match base {
        "best" => best_combined(pool, false)
            .or_else(|| best_video(pool, false))
            .or_else(|| best_audio(pool, false))
            .map(Selected::Single)
            .ok_or_else(|| anyhow::anyhow!("no format matches '{}'", spec)),
        "worst" => best_combined(pool, true)
            .or_else(|| best_video(pool, true))
            .or_else(|| best_audio(pool, true))
            .map(Selected::Single)
            .ok_or_else(|| anyhow::anyhow!("no format matches '{}'", spec)),
        "bestvideo" => best_video(pool, false).map(Selected::Single)
            .ok_or_else(|| anyhow::anyhow!("no video format matches '{}'", spec)),
        "worstvideo" => best_video(pool, true).map(Selected::Single)
            .ok_or_else(|| anyhow::anyhow!("no video format matches '{}'", spec)),
        "bestaudio" => best_audio(pool, false).or_else(|| best_combined(pool, false)).map(Selected::Single)
            .ok_or_else(|| anyhow::anyhow!("no audio format matches '{}'", spec)),
        "worstaudio" => best_audio(pool, true).map(Selected::Single)
            .ok_or_else(|| anyhow::anyhow!("no audio format matches '{}'", spec)),
        _ => {
            // exact format_id (itag)
            if let Some(f) = pool.iter().find(|f| f.format_id == base) { Ok(Selected::Single(f.clone())) }
            else { bail!("format '{}' not available", spec) }
        }
    }
}

/// yt-dlp format selection subset:
///  spec := alt ('/' alt)* ; alt := term ('+' term)? ; term := name [filter]
pub fn select(formats: &[Format], spec: &str) -> Result<Selected> {
    let mut last_err = None;
    for alt in spec.split('/') {
        let alt = alt.trim();
        if alt.is_empty() { continue; }
        let terms: Vec<&str> = alt.split('+').collect();
        let result = (|| -> Result<Selected> {
            if terms.len() == 1 {
                select_one(formats, terms[0])
            } else if terms.len() == 2 {
                let v = select_one(formats, terms[0])?;
                let a = select_one(formats, terms[1])?;
                match (v, a) {
                    (Selected::Single(vf), Selected::Single(af)) => Ok(Selected::Merge(vf, af)),
                    _ => bail!("unsupported merge in '{}'", alt),
                }
            } else { bail!("unsupported format spec '{}'", alt) }
        })();
        match result { Ok(s) => return Ok(s), Err(e) => last_err = Some(e) }
    }
    Err(last_err.unwrap_or_else(|| anyhow::anyhow!("empty format spec")))
}

pub fn default_spec() -> &'static str {
    "bestvideo*+bestaudio/bestvideo+bestaudio/best"
    // note: '*' (prefer free/webm) is stripped by caller before select if unsupported
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extractor::types::Format;
    fn f(id: &str, h: i64, vc: &str, ac: &str, abr: f64) -> Format {
        Format { format_id: id.into(), ext: if vc=="none" {"m4a"} else {"mp4"}.into(), vcodec: vc.into(), acodec: ac.into(), height: if vc=="none" {None} else {Some(h)}, width: if vc=="none" {None} else {Some(h*16/9)}, tbr: Some(1000.0), abr: if ac=="none" {None} else {Some(abr)}, fps: Some(30.0), ..Default::default() }
    }
    #[test]
    fn selects_audio_only_best() {
        let fmts = vec![
            f("hls_aac_96k", 0, "none", "mp4a.40.2", 96.0),
            f("hls_aac_160k", 0, "none", "mp4a.40.2", 160.0),
        ];
        assert_eq!(select(&fmts, "best").unwrap().format_id(), "hls_aac_160k");
        assert_eq!(select(&fmts, "bestvideo+bestaudio/best").unwrap().format_id(), "hls_aac_160k");
        assert_eq!(select(&fmts, "bestaudio/best").unwrap().format_id(), "hls_aac_160k");
        assert_eq!(select(&fmts, "worst").unwrap().format_id(), "hls_aac_96k");
    }

    #[test]
    fn combined_only_falls_back_to_best() {
        let fmts = vec![
            f("sd", 0, "avc", "aac", 100.0),
            f("hd", 0, "avc", "aac", 200.0),
        ];
        assert!(select(&fmts, "bestvideo+bestaudio").is_err());
        let sel = select(&fmts, "bestvideo+bestaudio/best").unwrap();
        assert!(matches!(sel, Selected::Single(_)));
        assert_eq!(sel.format_id(), "hd");
    }

    #[test]
    fn selects() {
        let fmts = vec![
            f("18", 360, "avc", "aac", 96.0),
            f("137", 1080, "avc", "none", 0.0),
            f("248", 1080, "vp9", "none", 0.0),
            f("140", 0, "none", "aac", 128.0),
            f("251", 0, "none", "opus", 160.0),
        ];
        assert_eq!(select(&fmts, "bestvideo+bestaudio").unwrap().format_id(), "248+251");
        assert_eq!(select(&fmts, "18").unwrap().format_id(), "18");
        assert_eq!(select(&fmts, "best[height<=360]").unwrap().format_id(), "18");
        assert_eq!(select(&fmts, "137/18").unwrap().format_id(), "137");
        assert_eq!(select(&fmts, "999/18").unwrap().format_id(), "18");
    }
}
