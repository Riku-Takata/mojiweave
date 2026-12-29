use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;

use protocol::ContextSnapshot;
use serde::Serialize;

use crate::paths::app_root_dir;

/// Automatically collects committed conversions in JSONL format ready for Unsloth / QLoRA
/// fine-tuning on the sub-machine (RTX 4070 SUPER).
pub struct TrainingLogger {
    path: PathBuf,
    lock: Mutex<()>,
}

#[derive(Serialize)]
struct ChatTurn<'a> {
    role: &'a str,
    content: String,
}

#[derive(Serialize)]
struct TrainingRecord<'a> {
    timestamp: u64,
    app: Option<&'a str>,
    title: Option<&'a str>,
    left_context: &'a str,
    raw: &'a str,
    kana: &'a str,
    output: &'a str,
    messages: [ChatTurn<'a>; 2],
}

impl TrainingLogger {
    pub fn load_default() -> Self {
        let path = std::env::var("AI_IME_TRAINING_LOG_PATH")
            .map(PathBuf::from)
            .unwrap_or_else(|_| app_root_dir().join("data").join("training_log.jsonl"));
        Self::new(path)
    }

    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            lock: Mutex::new(()),
        }
    }

    pub fn path_display(&self) -> String {
        self.path.display().to_string()
    }

    /// Appends a training example if the commit is meaningful (len >= 2).
    /// Private snippet commits should be skipped by the caller so personal info is never baked into LoRA.
    pub fn log_commit(
        &self,
        context: &ContextSnapshot,
        raw: &str,
        kana: &str,
        committed: &str,
    ) {
        let raw = raw.trim();
        let committed = committed.trim();
        if raw.len() < 2 || committed.is_empty() {
            return;
        }

        let timestamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);

        let mut user_parts = Vec::new();
        if let Some(app) = context.app_name.as_deref().filter(|s| !s.is_empty()) {
            user_parts.push(format!("app=\"{app}\""));
        }
        if let Some(title) = context.window_title.as_deref().filter(|s| !s.is_empty()) {
            let short_title: String = title.chars().take(40).collect();
            user_parts.push(format!("title=\"{short_title}\""));
        }
        if !context.left_context.is_empty() {
            user_parts.push(format!("left_context=\"{}\"", context.left_context));
        }
        user_parts.push(format!("raw=\"{raw}\""));
        user_parts.push(format!("kana=\"{kana}\""));
        let user_content = user_parts.join(" ");

        let record = TrainingRecord {
            timestamp,
            app: context.app_name.as_deref(),
            title: context.window_title.as_deref(),
            left_context: &context.left_context,
            raw,
            kana,
            output: committed,
            messages: [
                ChatTurn {
                    role: "user",
                    content: user_content,
                },
                ChatTurn {
                    role: "assistant",
                    content: committed.to_string(),
                },
            ],
        };

        let Ok(line) = serde_json::to_string(&record) else {
            return;
        };

        if let Ok(_guard) = self.lock.lock() {
            if let Some(parent) = self.path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            if let Ok(mut file) = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&self.path)
            {
                let _ = writeln!(file, "{line}");
            }
        }
    }
}
