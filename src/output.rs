//! Per-invocation, thread-safe output sink.
//!
//! Tokio tasks can migrate between worker threads across `.await` points, so
//! process-global stdio or `thread_local!` redirection cannot safely isolate
//! concurrent calls. Passing an `Arc<OutputSink>` explicitly guarantees that
//! every concurrent JNI call receives only its own stdout/stderr output.

use std::io::Write;
use std::sync::{mpsc, Arc, Mutex};

/// A single output chunk emitted during a streaming invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OutputEvent {
    Stdout(String),
    Stderr(String),
}

enum OutputMode {
    Stdio,
    Buffered {
        stdout: Mutex<String>,
        stderr: Mutex<String>,
    },
    Channel(mpsc::Sender<OutputEvent>),
}

/// Destination for stdout and stderr output produced by a single invocation.
pub struct OutputSink {
    mode: OutputMode,
}

impl OutputSink {
    /// Write directly to process stdout/stderr (used by the CLI binary).
    pub fn stdio() -> Arc<Self> {
        Arc::new(Self {
            mode: OutputMode::Stdio,
        })
    }

    /// Capture stdout/stderr into per-invocation in-memory buffers.
    pub fn buffered() -> Arc<Self> {
        Arc::new(Self {
            mode: OutputMode::Buffered {
                stdout: Mutex::new(String::new()),
                stderr: Mutex::new(String::new()),
            },
        })
    }

    /// Stream stdout/stderr chunks through an `mpsc::Sender`.
    pub fn channel(tx: mpsc::Sender<OutputEvent>) -> Arc<Self> {
        Arc::new(Self {
            mode: OutputMode::Channel(tx),
        })
    }

    /// Returns `true` when this sink writes to process-global stdio.
    pub fn is_stdio(&self) -> bool {
        matches!(self.mode, OutputMode::Stdio)
    }

    pub fn stdout(&self, s: &str) {
        if s.is_empty() {
            return;
        }
        match &self.mode {
            OutputMode::Stdio => {
                let mut out = std::io::stdout().lock();
                let _ = out.write_all(s.as_bytes());
                let _ = out.flush();
            }
            OutputMode::Buffered { stdout, .. } => {
                let mut buf = stdout.lock().unwrap_or_else(|e| e.into_inner());
                buf.push_str(s);
            }
            OutputMode::Channel(tx) => {
                let _ = tx.send(OutputEvent::Stdout(s.to_string()));
            }
        }
    }

    pub fn stdout_ln(&self, s: &str) {
        match &self.mode {
            OutputMode::Stdio => {
                let mut out = std::io::stdout().lock();
                let _ = out.write_all(s.as_bytes());
                let _ = out.write_all(b"\n");
                let _ = out.flush();
            }
            OutputMode::Buffered { stdout, .. } => {
                let mut buf = stdout.lock().unwrap_or_else(|e| e.into_inner());
                buf.push_str(s);
                buf.push('\n');
            }
            OutputMode::Channel(tx) => {
                let mut line = String::with_capacity(s.len() + 1);
                line.push_str(s);
                line.push('\n');
                let _ = tx.send(OutputEvent::Stdout(line));
            }
        }
    }

    pub fn stderr(&self, s: &str) {
        if s.is_empty() {
            return;
        }
        match &self.mode {
            OutputMode::Stdio => {
                let mut err = std::io::stderr().lock();
                let _ = err.write_all(s.as_bytes());
                let _ = err.flush();
            }
            OutputMode::Buffered { stderr, .. } => {
                let mut buf = stderr.lock().unwrap_or_else(|e| e.into_inner());
                buf.push_str(s);
            }
            OutputMode::Channel(tx) => {
                let _ = tx.send(OutputEvent::Stderr(s.to_string()));
            }
        }
    }

    pub fn stderr_ln(&self, s: &str) {
        match &self.mode {
            OutputMode::Stdio => {
                let mut err = std::io::stderr().lock();
                let _ = err.write_all(s.as_bytes());
                let _ = err.write_all(b"\n");
                let _ = err.flush();
            }
            OutputMode::Buffered { stderr, .. } => {
                let mut buf = stderr.lock().unwrap_or_else(|e| e.into_inner());
                buf.push_str(s);
                buf.push('\n');
            }
            OutputMode::Channel(tx) => {
                let mut line = String::with_capacity(s.len() + 1);
                line.push_str(s);
                line.push('\n');
                let _ = tx.send(OutputEvent::Stderr(line));
            }
        }
    }

    /// Drain and return the accumulated `(stdout, stderr)` buffers.
    /// Returns empty strings for non-buffered sinks.
    pub fn take_buffers(&self) -> (String, String) {
        match &self.mode {
            OutputMode::Buffered { stdout, stderr } => {
                let mut o = stdout.lock().unwrap_or_else(|e| e.into_inner());
                let mut e = stderr.lock().unwrap_or_else(|e| e.into_inner());
                (std::mem::take(&mut *o), std::mem::take(&mut *e))
            }
            _ => (String::new(), String::new()),
        }
    }
}
