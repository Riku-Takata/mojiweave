use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use protocol::ContextSnapshot;

use serde::{Deserialize, Serialize};

use crate::paths::app_root_dir;

#[derive(Debug, Default, Serialize, Deserialize)]
struct SnippetsFile {
    /// Map of reading (hiragana or lowercase romaji) -> list of private expansion strings.
    /// Kept 100% local on this PC (never sent to LLM or logged to LoRA training data).
    snippets: HashMap<String, Vec<String>>,
}

/// A consistent snapshot for filtering context and legacy profile entries.
#[derive(Clone, Default)]
pub struct PrivateValues(Arc<[String]>);

impl PrivateValues {
    pub fn contains_in(&self, text: &str) -> bool {
        self.0.iter().any(|value| text.contains(value))
    }

    pub fn clear_sensitive_fields(&self, context: &mut ContextSnapshot) {
        if self.contains_in(&context.local_context) {
            context.local_context.clear();
        }
        if self.contains_in(&context.left_context) {
            context.left_context.clear();
        }
        for field in [&mut context.app_name, &mut context.window_title] {
            if field.as_deref().is_some_and(|text| self.contains_in(text)) {
                *field = None;
            }
        }
    }
}

struct CachedSnippets {
    values: PrivateValues,
    modified: Option<SystemTime>,
    map: HashMap<String, Vec<String>>,
}

/// Local-only, hot-reloading private snippet store (`personal_snippets.json`).
/// Ideal for email addresses, lab affiliation, GitHub URLs, phone numbers, standard signatures, etc.
pub struct PersonalSnippets {
    path: PathBuf,
    cache: Mutex<CachedSnippets>,
}

impl PersonalSnippets {
    pub fn load_default() -> Self {
        let path = std::env::var("AI_IME_SNIPPETS_PATH")
            .map(PathBuf::from)
            .unwrap_or_else(|_| app_root_dir().join("personal_snippets.json"));

        Self::load_from(path)
    }

    pub fn load_from(path: PathBuf) -> Self {
        if !path.exists() {
            let template = r#"{
  "snippets": {
    "めーる": [],
    "しょぞく": [],
    "じゅうしょ": [],
    "ぎっとはぶ": []
  }
}
"#;
            let _ = std::fs::write(&path, template);
        }

        let store = Self {
            path,
            cache: Mutex::new(CachedSnippets {
                modified: None,
                values: PrivateValues::default(),
                map: HashMap::new(),
            }),
        };
        store.reload_if_changed();
        store
    }

    pub fn path_display(&self) -> String {
        self.path.display().to_string()
    }

    fn reload_if_changed(&self) {
        let current_mod = std::fs::metadata(&self.path)
            .and_then(|m| m.modified())
            .ok();
        let Ok(mut guard) = self.cache.lock() else {
            return;
        };
        if guard.modified == current_mod && current_mod.is_some() {
            return;
        }
        if let Ok(content) = std::fs::read_to_string(&self.path) {
            if let Ok(parsed) = serde_json::from_str::<SnippetsFile>(&content) {
                guard.map = parsed
                    .snippets
                    .into_iter()
                    .map(|(k, v)| {
                        let cleaned: Vec<String> = v
                            .into_iter()
                            .map(|s| s.trim().to_string())
                            .filter(|s| !s.is_empty())
                            .collect();
                        (k.trim().to_ascii_lowercase(), cleaned)
                    })
                    .filter(|(_, v)| !v.is_empty())
                    .collect();
                guard.values = PrivateValues(guard.map.values().flatten().cloned().collect());
                guard.modified = current_mod;
            }
        }
    }

    /// 0ms local lookup by raw romaji or hiragana reading.
    pub fn lookup(&self, raw: &str, hiragana: &str) -> Vec<String> {
        self.reload_if_changed();
        let Ok(guard) = self.cache.lock() else {
            return vec![];
        };
        let mut out = Vec::new();
        for key in [raw.trim().to_ascii_lowercase(), hiragana.trim().to_string()] {
            if let Some(vals) = guard.map.get(&key) {
                for v in vals {
                    if !out.contains(v) {
                        out.push(v.clone());
                    }
                }
            }
        }
        out
    }

    pub fn private_values(&self) -> PrivateValues {
        self.reload_if_changed();
        self.cache.lock().unwrap().values.clone()
    }
}
