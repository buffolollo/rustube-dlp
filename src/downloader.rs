//! Maximum-speed ranged downloader.
//! Splits the file into many Range chunks and downloads them concurrently
//! (like aria2c -xN, but native Rust): each chunk is fetched with reqwest
//! (HTTP/2 + rustls) and written with write_at() — no seek races, no
//! whole-file buffering. A single aggregate progress line goes to stderr.

use anyhow::{Context, Result};
use reqwest::Client;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Instant;
use tokio::io::AsyncWriteExt;

use crate::output::OutputSink;

pub struct DownloadOpts {
    pub concurrency: usize,
    pub quiet: bool,
    pub cont: bool,
    pub out: Arc<OutputSink>,
}

pub async fn download(http: &Client, url: &str, dest: &Path, total_hint: Option<u64>, opts: &DownloadOpts) -> Result<u64> {
    let part = dest.with_extension(format!("{}.part", dest.extension().and_then(|s| s.to_str()).unwrap_or("bin")));
    // Resolve total size: hint from InnerTube contentLength, else probe Range.
    let total = match total_hint {
        Some(n) if n > 0 => n,
        _ => probe_total(http, url).await?,
    };
    let concurrency = opts.concurrency.max(1).min(32);

    // Resume (single-stream append) when continuing and a .part exists.
    if opts.cont {
        if let Ok(meta) = tokio::fs::metadata(&part).await {
            let have = meta.len();
            if have > 0 && have < total {
                return download_single(http, url, &part, dest, have, total, opts).await;
            } else if have == total {
                tokio::fs::rename(&part, dest).await.context("finalizing resumed download")?;
                if !opts.quiet { opts.out.stderr_ln(&format!("[download] {} already downloaded", dest.display())); }
                return Ok(total);
            }
        }
    }

    // Parallel ranges for anything non-trivial: googlevideo paces a single
    // sequential stream hard (observed ~0.03 MiB/s on audio itags), while
    // ranged chunks run at full speed. Single-stream only for tiny files.
    if concurrency == 1 || total < 256 * 1024 {
        return download_single(http, url, &part, dest, 0, total, opts).await;
    }

    // Ensure file preallocated.
    let _ = tokio::fs::remove_file(&part).await;
    tokio::fs::write(&part, b"").await?;
    {
        let f = tokio::fs::OpenOptions::new().write(true).open(&part).await?;
        f.set_len(total).await.context("preallocating .part")?;
    }
    let file = Arc::new(std::fs::OpenOptions::new().write(true).open(&part)?);
    let downloaded = Arc::new(AtomicU64::new(0));
    let started = Instant::now();

    // Chunk sizing: at least 256 KiB, ~concurrency*8 chunks for load balancing.
    let chunk = ((total / (concurrency as u64 * 8)).max(256 * 1024)).min(total);
    let mut set = tokio::task::JoinSet::new();
    let mut off = 0u64;
    while off < total {
        let end = (off + chunk - 1).min(total - 1);
        let (http2, url2, file2, dl2) = (http.clone(), url.to_string(), file.clone(), downloaded.clone());
        let quiet = opts.quiet;
        set.spawn(async move {
            fetch_range(&http2, &url2, off, end, &file2, &dl2, quiet).await
        });
        off = end + 1;
    }
    let progress_task = {
        let dl = downloaded.clone();
        tokio::spawn(async move {
            let mut last = 0u64;
            loop {
                tokio::time::sleep(std::time::Duration::from_millis(300)).await;
                let cur = dl.load(Ordering::Relaxed);
                if cur == last { continue; }
                last = cur;
                // printed by main loop below via shared counter; keep task lightweight
                if cur >= total { break; }
            }
        })
    };
    let mut err: Option<anyhow::Error> = None;
    while let Some(res) = set.join_next().await {
        match res {
            Ok(Ok(())) => {
                if !opts.quiet {
                    let cur = downloaded.load(Ordering::Relaxed);
                    let pct = if total > 0 { cur as f64 * 100.0 / total as f64 } else { 0.0 };
                    let el = started.elapsed().as_secs_f64().max(0.001);
                    opts.out.stderr(&format!("\r[download] {:5.1}% of {} at {:.2} MiB/s ({} chunks in flight)   ",
                        pct, crate::util::human_bytes(total), (cur as f64 / 1048576.0) / el, concurrency));
                }
            }
            Ok(Err(e)) => { err = Some(e); }
            Err(e) => { err = Some(anyhow::anyhow!("worker panic: {}", e)); }
        }
        if err.is_some() { set.abort_all(); break; }
    }
    progress_task.abort();
    if let Some(e) = err { anyhow::bail!("parallel download failed: {} (partial file kept at {})", e, part.display()); }
    if !opts.quiet { opts.out.stderr_ln(""); }
    tokio::fs::rename(&part, dest).await.context("finalizing parallel download")?;
    Ok(total)
}

/// Position-independent write at an offset (thread-safe for shared file handles).
#[cfg(unix)]
fn write_at_file(file: &std::fs::File, buf: &[u8], offset: u64) -> std::io::Result<()> {
    use std::os::unix::fs::FileExt;
    file.write_all_at(buf, offset)
}
#[cfg(windows)]
fn write_at_file(file: &std::fs::File, mut buf: &[u8], mut offset: u64) -> std::io::Result<()> {
    use std::os::windows::fs::FileExt;
    while !buf.is_empty() {
        let n = file.seek_write(buf, offset)?;
        if n == 0 { return Err(std::io::Error::new(std::io::ErrorKind::WriteZero, "seek_write wrote 0 bytes")); }
        buf = &buf[n..];
        offset += n as u64;
    }
    Ok(())
}

async fn fetch_range(http: &Client, url: &str, start: u64, end: u64, file: &Arc<std::fs::File>, downloaded: &Arc<AtomicU64>, _quiet: bool) -> Result<()> {
    let mut offset = start;
    let mut attempt: u32 = 0;
    while offset <= end {
        attempt += 1;
        let range = format!("bytes={}-{}", offset, end);
        let result: Result<()> = async {
            let mut resp = http.get(url).header("Range", &range).send().await.context("range request")?;
            if !resp.status().is_success() && resp.status() != reqwest::StatusCode::PARTIAL_CONTENT {
                anyhow::bail!("range {} HTTP {}", range, resp.status());
            }
            while let Some(chunk) = resp.chunk().await.context("reading chunk")? {
                let len = chunk.len() as u64;
                write_at_file(file, &chunk, offset).context("write_at")?;
                offset += len;
                downloaded.fetch_add(len, Ordering::Relaxed);
            }
            Ok(())
        }.await;
        match result {
            Ok(()) => break,
            Err(e) => {
                if attempt >= 10 { return Err(e).context(format!("range {}-{} failed after {} attempts", start, end, attempt)); }
                let backoff = (200 * attempt as u64).min(3000);
                tokio::time::sleep(std::time::Duration::from_millis(backoff)).await;
            }
        }
    }
    Ok(())
}

async fn probe_total(http: &Client, url: &str) -> Result<u64> {
    let resp = http.get(url).header("Range", "bytes=0-0").send().await?.error_for_status()?;
    let cr = resp.headers().get("content-range").and_then(|v| v.to_str().ok()).unwrap_or("");
    // "bytes 0-0/12345"
    if let Some(total) = cr.rsplit('/').next() {
        if let Ok(n) = total.parse::<u64>() { return Ok(n); }
    }
    anyhow::bail!("could not determine file size (no contentLength from API and no Content-Range)")
}

async fn download_single(http: &Client, url: &str, part: &Path, dest: &Path, resume_from: u64, total: u64, opts: &DownloadOpts) -> Result<u64> {
    let mut f = tokio::fs::OpenOptions::new().create(true).append(resume_from > 0).write(true)
        .open(part).await.context("opening .part")?;
    if resume_from == 0 { f.set_len(0).await.ok(); }
    let mut req = http.get(url);
    if resume_from > 0 { req = req.header("Range", format!("bytes={}-", resume_from)); }
    let mut resp = req.send().await?.error_for_status()?;
    // If server ignored Range on resume, restart from scratch.
    if resume_from > 0 && resp.status() == reqwest::StatusCode::OK {
        drop(f);
        return Box::pin(download_single(http, url, part, dest, 0, total, opts)).await;
    }
    let mut done = resume_from;
    let started = Instant::now();
    while let Some(chunk) = resp.chunk().await? {
        f.write_all(&chunk).await?;
        done += chunk.len() as u64;
        if !opts.quiet {
            let pct = if total > 0 { done as f64 * 100.0 / total as f64 } else { 0.0 };
            opts.out.stderr(&format!("\r[download] {:5.1}% of {} at {:.2} MiB/s   ", pct, crate::util::human_bytes(total),
                (done as f64 / 1048576.0) / started.elapsed().as_secs_f64().max(0.001)));
        }
    }
    f.flush().await.ok();
    if !opts.quiet { opts.out.stderr_ln(""); }
    tokio::fs::rename(part, dest).await.context("finalizing download")?;
    Ok(done)
}
