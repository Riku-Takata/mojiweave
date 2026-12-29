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
}
