//! ffmpeg postprocessing: merge separate video+audio streams (lossless
//! stream copy) and audio extraction. Everything else is native Rust.
//! ffmpeg is an external binary only for mux/transcode — same approach
//! as yt-dlp; no Python/JS is involved anywhere.

use anyhow::{Context, Result};
use std::path::{Path, PathBuf};
use std::process::Stdio;

use crate::output::OutputSink;

pub fn ffmpeg_bin(location: Option<&str>) -> String {
    if let Some(loc) = location {
        let p = Path::new(loc);
        if p.is_dir() { return p.join("ffmpeg").to_string_lossy().into_owned(); }
        return loc.to_string();
    }
    "ffmpeg".to_string()
}

async fn run_ffmpeg(bin: &str, args: &[String], out: &OutputSink) -> Result<()> {
    if out.is_stdio() {
        let status = tokio::process::Command::new(bin)
            .args(args)
            .stdin(Stdio::null())
            .status()
            .await
            .with_context(|| format!("failed to run '{}' — is ffmpeg installed? (yt-dlp also needs it for merging). Pass --ffmpeg-location.", bin))?;
        if !status.success() {
            anyhow::bail!("ffmpeg exited with {}", status);
        }
        return Ok(());
    }
    let output = tokio::process::Command::new(bin)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .await
        .with_context(|| format!("failed to run '{}' — is ffmpeg installed? (yt-dlp also needs it for merging). Pass --ffmpeg-location.", bin))?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    if !stdout.is_empty() {
        out.stdout(&stdout);
    }
    if !stderr.is_empty() {
        out.stderr(&stderr);
    }
    if !output.status.success() {
        let tail = stderr.trim();
        if tail.is_empty() {
            anyhow::bail!("ffmpeg exited with {}", output.status);
        } else {
            anyhow::bail!("ffmpeg exited with {}: {}", output.status, tail);
        }
    }
    Ok(())
}

/// Merge video+audio with stream copy into `dest`. On success removes inputs.
pub async fn merge(bin: &str, video: &Path, audio: &Path, dest: &Path, out: &OutputSink) -> Result<()> {
    let args: Vec<String> = vec![
        "-y".into(), "-i".into(), video.to_string_lossy().into(),
        "-i".into(), audio.to_string_lossy().into(),
        "-map".into(), "0:v:0".into(), "-map".into(), "1:a:0".into(),
        "-c".into(), "copy".into(),
        "-movflags".into(), "+faststart".into(),
        dest.to_string_lossy().into(),
    ];
    match run_ffmpeg(bin, &args, out).await {
        Ok(()) => {
            let _ = tokio::fs::remove_file(video).await;
            let _ = tokio::fs::remove_file(audio).await;
            Ok(())
        }
        Err(e) => {
            let _ = tokio::fs::remove_file(dest).await; // drop partial container
            Err(e)
        }
    }
}

/// Extract/convert audio. `target`: best|mp3|m4a|opus|flac|wav
pub async fn extract_audio(bin: &str, input: &Path, dest: &Path, target: &str, quality: u8, out: &OutputSink) -> Result<()> {
    let q = quality.min(10);
    let mut args: Vec<String> = vec!["-y".into(), "-i".into(), input.to_string_lossy().into(), "-vn".into()];
    match target {
        "best" => { args.extend(["-c:a".into(), "copy".into()]); }
        "mp3" => { args.extend(["-c:a".into(), "libmp3lame".into(), "-q:a".into(), q.to_string()]); }
        "m4a" => { args.extend(["-c:a".into(), "aac".into(), "-b:a".into(), "192k".into()]); }
        "opus" => { args.extend(["-c:a".into(), "libopus".into(), "-q:a".into(), q.to_string()]); }
        "flac" => { args.extend(["-c:a".into(), "flac".into()]); }
        "wav" => { args.extend(["-c:a".into(), "pcm_s16le".into()]); }
        other => anyhow::bail!("unsupported --audio-format '{}'", other),
    }
    args.push(dest.to_string_lossy().into());
    run_ffmpeg(bin, &args, out).await?;
    if input != dest { let _ = tokio::fs::remove_file(input).await; }
    Ok(())
}

pub fn audio_ext_for(target: &str, src_ext: &str) -> String {
    match target {
        "best" => src_ext.to_string(),
        "m4a" => "m4a".into(),
        other => other.to_string(),
    }
}

pub fn part_path(dest: &Path) -> PathBuf { dest.with_extension("part") }
