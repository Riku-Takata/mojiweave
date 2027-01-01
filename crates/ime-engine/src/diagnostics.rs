//! Opt-in, bounded local diagnostics. Never send request or response bodies to this module.
use serde_json::{json, Value};
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::Path;
use std::sync::{mpsc, OnceLock};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

#[cfg(windows)]
mod cursor;

static EVENTS: OnceLock<mpsc::SyncSender<Value>> = OnceLock::new();

pub fn start() {
    let dir = crate::paths::app_root_dir().join("logs");
    if !dir.join("diagnostics.enabled").is_file() {
        return;
    }
    let (tx, rx) = mpsc::sync_channel(256);
    if std::thread::Builder::new()
        .name("diagnostic-log".into())
        .spawn(move || {
            for event in rx {
                if append(&dir, &event, 2 * 1024 * 1024).is_err() {
                    eprintln!("Cannot write IME diagnostics");
                    break;
                }
            }
        })
        .is_err()
    {
        return;
    }
    if EVENTS.set(tx).is_err() {
        return;
    }
    record(json!({"event":"started","pid":std::process::id()}));
    #[cfg(windows)]
    let _ = std::thread::Builder::new()
        .name("cursor-monitor".into())
        .spawn(cursor::monitor);
}

fn append(dir: &Path, event: &Value, limit: u64) -> io::Result<()> {
    let path = dir.join("diagnostics.jsonl");
    if fs::metadata(&path).is_ok_and(|m| m.len() >= limit) {
        fs::rename(&path, dir.join("diagnostics.previous.jsonl"))?;
    }
    let mut file = OpenOptions::new().append(true).create(true).open(path)?;
    writeln!(file, "{event}")
}

fn now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
}

fn record(mut event: Value) {
    if let Some(tx) = EVENTS.get() {
        event["ts_ms"] = json!(now_ms());
        let _ = tx.try_send(event);
    }
}

pub fn commit_storage(elapsed: std::time::Duration, error: Option<crate::storage::CommitError>) {
    if EVENTS.get().is_some() {
        // Never log SQLite messages, file paths or input contents.
        use crate::storage::CommitError;
        let (result, code) = match error {
            None => ("ok", None),
            Some(CommitError::Poisoned) => ("lock_poisoned", None),
            Some(CommitError::Sqlite(e)) => (
                "sqlite_error",
                e.sqlite_error().map(|err| err.extended_code),
            ),
        };
        record(json!({
            "event": "commit_storage",
            "elapsed_us": elapsed.as_micros(),
            "result": result,
            "sqlite_code": code,
        }));
    }
}

pub fn conversion(result: &'static str) {
    if EVENTS.get().is_some() {
        record(json!({"event":"conversion","result":result}));
    }
}

pub struct Request {
    operation: &'static str,
    started: Instant,
    result: &'static str,
    status: Option<u16>,
}

impl Request {
    pub fn new(operation: &'static str) -> Self {
        Self {
            operation,
            started: Instant::now(),
            result: "invalid_response",
            status: None,
        }
    }
    pub fn error(&mut self, e: &ureq::Error) {
        match e {
            ureq::Error::Status(code, _) => {
                self.status = Some(*code);
                self.result = "http_error";
            }
            ureq::Error::Transport(t) => {
                use std::error::Error;
                let mut cause = t.source();
                self.result = "transport_error";
                while let Some(err) = cause {
                    if err
                        .downcast_ref::<io::Error>()
                        .is_some_and(|e| e.kind() == io::ErrorKind::TimedOut)
                    {
                        self.result = "timeout";
                        break;
                    }
                    cause = err.source();
                }
            }
        }
    }
    pub fn body_error(&mut self, e: &io::Error) {
        if e.kind() == io::ErrorKind::TimedOut {
            self.result = "timeout";
        }
    }
    pub fn complete(&mut self, text: &str) {
        self.result = if text.trim().is_empty() {
            "empty"
        } else {
            "ok"
        };
    }
    fn event(&self) -> Value {
        json!({"event":"request","operation":self.operation,"result":self.result,
            "status":self.status,"elapsed_ms":self.started.elapsed().as_millis()})
    }
}
impl Drop for Request {
    fn drop(&mut self) {
        if EVENTS.get().is_some() {
            record(self.event());
        }
    }
}

fn classify_endpoint(url: &str) -> &'static str {
    let lower = url.trim().to_ascii_lowercase();
    let is_local = lower.starts_with("http://127.0.0.1")
        || lower.starts_with("http://localhost")
        || lower.starts_with("http://[::1]")
        || lower.starts_with("https://127.0.0.1")
        || lower.starts_with("https://localhost");
    if is_local {
        "local"
    } else if lower.starts_with("https://") {
        "remote-https"
    } else if lower.starts_with("http://") {
        "remote-http"
    } else {
        "custom"
    }
}

/// Builds a privacy-safe Markdown diagnostic summary for GitHub Issues.
/// Never includes hostnames, IPs, tokens, API keys, user profiles, snippets, or typed text.
pub fn build_issue_report(
    root_dir: &Path,
    llm_cfg: &crate::llm::LlmConfig,
    sync_cfg: &crate::sync::SyncConfig,
) -> String {
    let mut out = String::new();
    out.push_str("### Environment\n");
    out.push_str(&format!(
        "- MojiWeave: `ime-engine {}`\n",
        env!("CARGO_PKG_VERSION")
    ));
    out.push_str(&format!(
        "- OS / Arch: `{}` / `{}`\n",
        std::env::consts::OS,
        std::env::consts::ARCH
    ));
    out.push_str(&format!(
        "- LLM: `{}` (endpoint=`{}`, timeout=`{}ms`, api_key=`{}`)\n",
        llm_cfg.model,
        classify_endpoint(&llm_cfg.endpoint_url),
        llm_cfg.timeout_ms,
        if llm_cfg.api_key.is_some() {
            "set"
        } else {
            "none"
        }
    ));
    let zenz_state = llm_cfg
        .zenz_url
        .as_deref()
        .map(|u| format!("enabled ({})", classify_endpoint(u)))
        .unwrap_or_else(|| "disabled".to_string());
    out.push_str(&format!("- Zenz: `{zenz_state}`\n"));

    let sync_state = sync_cfg
        .hub_url
        .as_deref()
        .map(|u| {
            format!(
                "enabled ({}, token={})",
                classify_endpoint(u),
                if sync_cfg.token.is_some() {
                    "set"
                } else {
                    "none"
                }
            )
        })
        .unwrap_or_else(|| "disabled".to_string());
    out.push_str(&format!("- Sync Hub: `{sync_state}`\n"));

    let data_dir = root_dir.join("data");
    let present = |name: &str| {
        if data_dir.join(name).is_file() {
            "present"
        } else {
            "missing"
        }
    };
    out.push_str(&format!(
        "- Dictionaries: lexicon=`{}`, preview=`{}`, emoticon=`{}`, emoji=`{}`\n",
        present("lexicon.tsv"),
        present("preview.tsv"),
        present("emoticon.tsv"),
        present("emoji_data.tsv")
    ));

    #[cfg(unix)]
    {
        let sock_state = if Path::new(protocol::UNIX_SOCKET_PATH).exists() {
            "present"
        } else {
            "missing"
        };
        out.push_str(&format!("- IPC Socket: `{sock_state}`\n"));
    }

    let logs_dir = root_dir.join("logs");
    let diag_enabled = logs_dir.join("diagnostics.enabled").is_file();
    out.push_str(&format!(
        "- Opt-in Diagnostics: `{}`\n",
        if diag_enabled { "enabled" } else { "disabled" }
    ));

    if let Ok(content) = fs::read_to_string(logs_dir.join("diagnostics.jsonl")) {
        let tail: Vec<&str> = content
            .lines()
            .filter(|l| !l.trim().is_empty())
            .rev()
            .take(15)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        if !tail.is_empty() {
            out.push_str("\n### Recent Diagnostics (`diagnostics.jsonl`)\n```json\n");
            for line in tail {
                out.push_str(line);
                out.push('\n');
            }
            out.push_str("```\n");
        }
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn request_metadata_only() {
        let mut r = Request::new("zenz");
        assert_eq!(r.event()["result"], "invalid_response");
        r.body_error(&io::Error::from(io::ErrorKind::TimedOut));
        assert_eq!(r.event()["result"], "timeout");
        r.complete(" ");
        assert_eq!(r.event()["result"], "empty");
        r.complete("private response");
        assert_eq!(r.event()["result"], "ok");
        assert!(!r.event().to_string().contains("private"));
        r.error(&ureq::Error::Status(
            503,
            ureq::Response::new(503, "private", "private").unwrap(),
        ));
        assert_eq!(r.event()["status"], 503);
        assert!(!r.event().to_string().contains("private"));
    }
    #[test]
    fn rotates_and_replaces_old_backup() {
        let dir = tempfile::tempdir().unwrap();
        for n in 0..3 {
            append(dir.path(), &json!({"n":n}), 1).unwrap();
        }
        for (name, n) in [("diagnostics.jsonl", 2), ("diagnostics.previous.jsonl", 1)] {
            let line = fs::read_to_string(dir.path().join(name)).unwrap();
            assert_eq!(
                serde_json::from_str::<Value>(&line).unwrap(),
                json!({"n":n})
            );
        }
    }
    #[test]
    fn issue_report_redacts_hostnames_and_secrets() {
        let dir = tempfile::tempdir().unwrap();
        let llm_cfg = crate::llm::LlmConfig {
            endpoint_url: "https://secret-host.tail1234.ts.net:11434/api/chat".to_string(),
            model: "gemma4:12b".to_string(),
            zenz_url: Some("https://secret-host.tail1234.ts.net:8081/v1/completions".to_string()),
            api_key: Some("super-secret-api-key".to_string()),
            timeout_ms: 8000,
        };
        let sync_cfg = crate::sync::SyncConfig {
            hub_url: Some("https://secret-host.tail1234.ts.net:8082".to_string()),
            token: Some("super-secret-sync-token".to_string()),
            device_id: "my-private-mac".to_string(),
            interval_secs: 60,
        };

        let data = dir.path().join("data");
        fs::create_dir(&data).unwrap();
        fs::write(data.join("lexicon.tsv"), "").unwrap();
        let report = build_issue_report(dir.path(), &llm_cfg, &sync_cfg);
        assert!(report.contains("lexicon=`present`, preview=`missing`"));
        fs::write(data.join("preview.tsv"), "じどう\t自動\n").unwrap();
        assert!(build_issue_report(dir.path(), &llm_cfg, &sync_cfg).contains("preview=`present`"));
        assert!(report.contains("gemma4:12b"));
        assert!(report.contains("remote-https"));
        assert!(!report.contains("secret-host"));
        assert!(!report.contains("tail1234"));
        assert!(!report.contains("super-secret-api-key"));
        assert!(!report.contains("super-secret-sync-token"));
        assert!(!report.contains("my-private-mac"));
    }
}
