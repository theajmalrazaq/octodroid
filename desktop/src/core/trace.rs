//! Append-only JSONL run traces.
//!
//! Full run transcripts stay on disk so failures can be diagnosed and benchmarked
//! without guessing from timing counters. Traces contain screen text and tool
//! arguments, never provider API keys.

use serde_json::{json, Value};
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

pub struct RunTrace {
    path: Option<PathBuf>,
    file: Option<File>,
    seq: u64,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn slug(goal: &str) -> String {
    let mut out = String::new();
    let mut dash = false;
    for ch in goal.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            dash = false;
        } else if !dash && !out.is_empty() {
            out.push('-');
            dash = true;
        }
        if out.len() >= 40 {
            break;
        }
    }
    let trimmed = out.trim_end_matches('-');
    if trimmed.is_empty() {
        "run".to_string()
    } else {
        trimmed.to_string()
    }
}

impl RunTrace {
    pub fn start(goal: &str, model: &str) -> Self {
        let dir = super::timing::runs_dir();
        let ts = now_ms();
        let path = dir.join(format!("{ts}-{}-trace.jsonl", slug(goal)));
        let file = (|| -> Result<File, String> {
            fs::create_dir_all(&dir).map_err(|e| format!("create runs dir: {e}"))?;
            let mut opts = OpenOptions::new();
            opts.write(true).create(true).truncate(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                opts.mode(0o600);
            }
            opts.open(&path).map_err(|e| format!("open trace: {e}"))
        })();
        let mut trace = Self {
            path: file.as_ref().ok().map(|_| path),
            file: file.ok(),
            seq: 0,
        };
        trace.record(
            "start",
            json!({
                "goal": goal,
                "model": model,
                "startedAtMs": ts,
            }),
        );
        trace
    }

    pub fn path(&self) -> Option<String> {
        self.path.as_ref().map(|p| p.to_string_lossy().to_string())
    }

    pub fn record(&mut self, kind: &str, data: Value) {
        let Some(file) = self.file.as_mut() else {
            return;
        };
        self.seq = self.seq.saturating_add(1);
        let line = json!({
            "seq": self.seq,
            "ts": now_ms(),
            "kind": kind,
            "data": data,
        });
        if let Ok(text) = serde_json::to_string(&line) {
            let _ = writeln!(file, "{text}");
            let _ = file.flush();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slug_keeps_filenames_safe() {
        assert_eq!(slug("Install F-Droid!!"), "install-f-droid");
        assert_eq!(slug("!!!"), "run");
    }
}
