use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::romaji::romaji_to_hiragana;
use crate::snippets::PrivateValues;

const MAX_PROMPT_ENTRIES: usize = 40;
const SPLIT_COMMIT_WINDOW: Duration = Duration::from_secs(12);

fn is_zero(v: &u64) -> bool {
    *v == 0
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LearnedEntry {
    pub raw: String,
    pub text: String,
    pub count: u32,
    pub updated_epoch_secs: u64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub deleted_epoch_secs: u64,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub device_counts: HashMap<String, u32>,
}

/// Shareable per-device profile delta exchanged with the sync hub.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SyncProfileEntry {
    pub raw: String,
    pub text: String,
    pub count: u32,
    pub updated_epoch_secs: u64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub deleted_epoch_secs: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RemoteProfileEntry {
    pub device_id: String,
    pub raw: String,
    pub text: String,
    pub count: u32,
    pub updated_epoch_secs: u64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub deleted_epoch_secs: u64,
}

impl LearnedEntry {
    fn is_active(&self) -> bool {
        self.count > 0
            && (self.deleted_epoch_secs == 0 || self.updated_epoch_secs > self.deleted_epoch_secs)
    }

    fn is_shareable(&self, private: &PrivateValues) -> bool {
        // Older conversions could include an echoed application field.
        let echoed_app = self.text.starts_with("app=\"") && !self.raw.starts_with("app=");
        !echoed_app && !private.contains_in(&self.raw) && !private.contains_in(&self.text)
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct ProfileFile {
    entries: Vec<LearnedEntry>,
}

#[derive(Default)]
struct SessionTracker {
    /// If the user cancels a conversion (e.g. `tameapaka` failed to convert nicely),
    /// we remember it briefly so if they immediately re-type & commit parts (`溜め` + `アパカ`),
    /// we automatically learn `tameapaka -> 溜めアパカ` with zero user effort!
    last_cancelled_raw: Option<(String, Instant)>,
    /// Tracks (reading, text) pairs whose combined reading must match the cancelled input.
    recent_commits_after_cancel: Vec<(String, String)>,
}

/// Zero-effort, automatic user profiler persisted to `user_profile.json`.
/// Learns from:
/// 1. Every committed conversion (`raw_romaji -> committed_text`)
/// 2. Cancelled conversions followed by manual split commits (e.g. cancel `tameapaka`, then commit `溜め` + `アパカ` -> auto-learns `tameapaka -> 溜めアパカ`)
pub struct UserProfiler {
    path: PathBuf,
    device_id: String,
    entries: Mutex<HashMap<String, LearnedEntry>>,
    trackers: Mutex<HashMap<u64, SessionTracker>>,
}

impl UserProfiler {
    pub fn load_default_for_device(device_id: String) -> Self {
        let path = std::env::var("AI_IME_PROFILE_PATH")
            .map(PathBuf::from)
            .unwrap_or_else(|_| {
                std::env::current_exe()
                    .ok()
                    .and_then(|p| p.parent().map(|d| d.join("user_profile.json")))
                    .unwrap_or_else(|| PathBuf::from("user_profile.json"))
            });
        Self::load_from_with_device(path, device_id)
    }

    #[cfg(test)]
    pub fn load_from(path: PathBuf) -> Self {
        Self::load_from_with_device(path, default_device_id())
    }

    pub fn load_from_with_device(path: PathBuf, device_id: String) -> Self {
        let mut map = HashMap::new();
        if let Ok(content) = std::fs::read_to_string(&path) {
            if let Ok(parsed) = serde_json::from_str::<ProfileFile>(&content) {
                for mut e in parsed.entries {
                    if e.device_counts.is_empty() && e.count > 0 {
                        e.device_counts.insert(device_id.clone(), e.count);
                    }
                    let key = make_key(&e.raw, &e.text);
                    map.insert(key, e);
                }
            }
        }
        Self {
            path,
            device_id,
            entries: Mutex::new(map),
            trackers: Mutex::new(HashMap::new()),
        }
    }

    pub fn path_display(&self) -> String {
        self.path.display().to_string()
    }

    /// Record when a user cancels a conversion so we can auto-learn their manual correction.
    pub fn record_cancel(&self, session_id: u64, raw_romaji: &str) {
        let raw = raw_romaji.trim();
        if raw.len() < 2 {
            return;
        }
        if let Ok(mut trackers) = self.trackers.lock() {
            let tr = trackers.entry(session_id).or_default();
            tr.last_cancelled_raw = Some((raw.to_ascii_lowercase(), Instant::now()));
            tr.recent_commits_after_cancel.clear();
        }
    }

    /// Record a committed text. Automatically updates frequencies AND detects split-typed
    /// corrections after a cancelled conversion.
    pub fn record_commit(&self, session_id: u64, raw_romaji: &str, committed_text: &str) {
        let raw = raw_romaji.trim().to_ascii_lowercase();
        let text = committed_text.trim();
        if raw.is_empty() || text.is_empty() {
            return;
        }

        // 1. Direct learning when raw != text (or user repeatedly commits an exact domain term)
        let mut learned_something = false;
        if raw.len() >= 2 && text.chars().count() <= 32 {
            self.upsert_entry(&raw, text, 1);
            learned_something = true;
        }

        // 2. Check if this commit is part of a manual correction after a recent cancellation
        let mut merged_correction: Option<(String, String)> = None;
        if let Ok(mut trackers) = self.trackers.lock() {
            let tr = trackers.entry(session_id).or_default();
            let now = Instant::now();
            if let Some((cancelled_raw, cancelled_at)) = tr.last_cancelled_raw.clone() {
                if raw == cancelled_raw {
                    // User just committed the cancelled raw directly; stop tracking split correction
                    tr.last_cancelled_raw = None;
                    tr.recent_commits_after_cancel.clear();
                } else if now.duration_since(cancelled_at) <= SPLIT_COMMIT_WINDOW {
                    tr.recent_commits_after_cancel
                        .push((romaji_to_hiragana(&raw), text.to_string()));
                    let combined_reading: String = tr
                        .recent_commits_after_cancel
                        .iter()
                        .map(|(reading, _)| reading.as_str())
                        .collect();
                    let combined_text: String = tr
                        .recent_commits_after_cancel
                        .iter()
                        .map(|(_, text)| text.as_str())
                        .collect();
                    let cancelled_reading = romaji_to_hiragana(&cancelled_raw);
                    if !cancelled_reading.starts_with(&combined_reading)
                        || combined_text.chars().count() > 24
                    {
                        // Unrelated input ends this correction attempt permanently.
                        *tr = SessionTracker::default();
                    } else if combined_reading == cancelled_reading {
                        if tr.recent_commits_after_cancel.len() >= 2 {
                            merged_correction = Some((cancelled_raw, combined_text));
                        }
                        // Stop even if the full reading was committed in one alternate spelling.
                        *tr = SessionTracker::default();
                    }
                } else {
                    tr.last_cancelled_raw = None;
                    tr.recent_commits_after_cancel.clear();
                }
            }
        }

        if let Some((cancelled_raw, combined_text)) = merged_correction {
            println!(
                "[PROFILE auto-learned correction] \"{cancelled_raw}\" -> \"{combined_text}\""
            );
            // Boost weight (+2) so the corrected form wins immediately next time
            self.upsert_entry(&cancelled_raw, &combined_text, 2);
            learned_something = true;
        }

        if learned_something {
            self.save_best_effort();
        }
    }

    /// Marks a learned `(raw_romaji, text)` entry as deleted using a tombstone timestamp so it
    /// disappears immediately locally and does not resurrect on multi-device sync.
    /// Returns `true` if an active entry was found and deleted.
    pub fn delete_entry(&self, raw_romaji: &str, text: &str) -> bool {
        let raw = raw_romaji.trim().to_ascii_lowercase();
        let text = text.trim();
        if raw.is_empty() || text.is_empty() {
            return false;
        }
        let now_secs = current_epoch_secs();
        let key = make_key(&raw, text);
        let mut deleted = false;
        if let Ok(mut map) = self.entries.lock() {
            if let Some(entry) = map.get_mut(&key) {
                if entry.is_active() {
                    entry.deleted_epoch_secs = now_secs
                        .max(entry.updated_epoch_secs)
                        .max(entry.deleted_epoch_secs)
                        .max(1);
                    deleted = true;
                }
            }
        }
        if deleted {
            self.save_best_effort();
        }
        deleted
    }

    fn upsert_entry(&self, raw: &str, text: &str, delta: u32) {
        let now_secs = current_epoch_secs();
        let key = make_key(raw, text);
        if let Ok(mut map) = self.entries.lock() {
            let entry = map.entry(key).or_insert_with(|| LearnedEntry {
                raw: raw.to_string(),
                text: text.to_string(),
                count: 0,
                updated_epoch_secs: now_secs,
                deleted_epoch_secs: 0,
                device_counts: HashMap::new(),
            });
            let local = entry
                .device_counts
                .entry(self.device_id.clone())
                .or_insert(0);
            *local = local.saturating_add(delta);
            entry.count = entry
                .device_counts
                .values()
                .fold(0u32, |acc, &v| acc.saturating_add(v));
            let effective_now = if entry.deleted_epoch_secs > 0 {
                now_secs.max(entry.deleted_epoch_secs.saturating_add(1))
            } else {
                now_secs
            };
            entry.updated_epoch_secs = entry.updated_epoch_secs.max(effective_now);
        }
    }

    /// Exports local-device shareable entries (including tombstones) updated at or after `since_epoch_secs`.
    pub fn export_local_for_sync(
        &self,
        private: &PrivateValues,
        since_epoch_secs: u64,
    ) -> Vec<SyncProfileEntry> {
        let Ok(map) = self.entries.lock() else {
            return vec![];
        };
        map.values()
            .filter(|e| {
                e.updated_epoch_secs.max(e.deleted_epoch_secs) >= since_epoch_secs
                    && e.is_shareable(private)
            })
            .filter_map(|e| {
                let local_count = e.device_counts.get(&self.device_id).copied().unwrap_or(0);
                if local_count == 0 && e.deleted_epoch_secs == 0 {
                    return None;
                }
                Some(SyncProfileEntry {
                    raw: e.raw.clone(),
                    text: e.text.clone(),
                    count: local_count,
                    updated_epoch_secs: e.updated_epoch_secs,
                    deleted_epoch_secs: e.deleted_epoch_secs,
                })
            })
            .collect()
    }

    /// Merges remote device counts and tombstones using a monotonic CRDT so offline edits and
    /// deletions never conflict or resurrect stale entries.
    pub fn merge_remote_entries(
        &self,
        remote: &[RemoteProfileEntry],
        private: &PrivateValues,
    ) -> usize {
        let mut changed = 0usize;
        if let Ok(mut map) = self.entries.lock() {
            for item in remote {
                if item.device_id.is_empty()
                    || item.device_id == self.device_id
                    || item.raw.trim().is_empty()
                    || item.text.trim().is_empty()
                    || (item.count == 0 && item.deleted_epoch_secs == 0)
                {
                    continue;
                }
                let raw = item.raw.trim().to_ascii_lowercase();
                let text = item.text.trim().to_string();
                let candidate = LearnedEntry {
                    raw: raw.clone(),
                    text: text.clone(),
                    count: item.count,
                    updated_epoch_secs: item.updated_epoch_secs,
                    deleted_epoch_secs: item.deleted_epoch_secs,
                    device_counts: HashMap::new(),
                };
                if !candidate.is_shareable(private) {
                    continue;
                }
                let key = make_key(&raw, &text);
                let entry = map.entry(key).or_insert_with(|| LearnedEntry {
                    raw,
                    text,
                    count: 0,
                    updated_epoch_secs: item.updated_epoch_secs,
                    deleted_epoch_secs: 0,
                    device_counts: HashMap::new(),
                });
                if item.count > 0 {
                    let slot = entry
                        .device_counts
                        .entry(item.device_id.clone())
                        .or_insert(0);
                    if item.count > *slot {
                        *slot = item.count;
                        changed += 1;
                    }
                }
                if item.updated_epoch_secs > entry.updated_epoch_secs {
                    entry.updated_epoch_secs = item.updated_epoch_secs;
                    changed += 1;
                }
                if item.deleted_epoch_secs > entry.deleted_epoch_secs {
                    entry.deleted_epoch_secs = item.deleted_epoch_secs;
                    changed += 1;
                }
                entry.count = entry
                    .device_counts
                    .values()
                    .fold(0u32, |acc, &v| acc.saturating_add(v));
            }
        }
        if changed > 0 {
            self.save_best_effort();
        }
        changed
    }

    /// Returns exact learned candidates for `raw_romaji`, sorted by highest frequency & recency.
    pub fn lookup_exact(&self, raw_romaji: &str, private: &PrivateValues) -> Vec<String> {
        let target = raw_romaji.trim().to_ascii_lowercase();
        let Ok(map) = self.entries.lock() else {
            return vec![];
        };
        let mut matches: Vec<&LearnedEntry> = map
            .values()
            .filter(|e| e.raw == target && e.is_active() && e.is_shareable(private))
            .collect();
        matches.sort_by(|a, b| {
            b.count
                .cmp(&a.count)
                .then_with(|| b.updated_epoch_secs.cmp(&a.updated_epoch_secs))
        });
        matches
            .into_iter()
            .map(|e| e.text.clone())
            .take(3)
            .collect()
    }

    pub fn live_preview(&self, raw: &str, private: &PrivateValues) -> Option<String> {
        let body = raw.trim_end_matches(['.', ',', '!', '?']);
        if !body.bytes().all(|b| b.is_ascii_alphabetic()) || private.contains_in(raw) {
            return None;
        }
        let input = body.to_ascii_lowercase();
        let map = self.entries.lock().ok()?;
        let mut preview = String::new();
        let mut start = 0;
        for offset in 0..input.len() {
            if offset < start || (offset > 0 && !b"aeioun".contains(&input.as_bytes()[offset - 1]))
            {
                continue;
            }
            let entry = map
                .values()
                .filter(|e| {
                    e.count >= 2
                        && e.is_active()
                        && (offset == 0 || e.raw.len() >= 4)
                        && !e.raw.is_empty()
                        && e.text.eq_ignore_ascii_case(&e.raw)
                        && input[offset..].strip_prefix(&e.raw).is_some_and(|suffix| {
                            suffix.is_empty() || crate::romaji::starts_with_particle(suffix)
                        })
                        && e.is_shareable(private)
                })
                .max_by_key(|e| (e.raw.len(), e.count, e.updated_epoch_secs));
            if let Some(entry) = entry {
                preview.push_str(&crate::romaji::romaji_to_hiragana_live(&raw[start..offset]));
                preview.push_str(&entry.text);
                start = offset + entry.raw.len();
            }
        }
        if start == 0 {
            return None;
        }
        preview.push_str(&crate::romaji::romaji_to_hiragana_live(&raw[start..]));
        Some(preview)
    }

    /// Formats the top learned terms into a compact prompt snippet injected into `gemma4:12b`'s
    /// cached system prompt so the LLM adapts to the user's vocabulary (e.g. fighting games, tech).
    pub fn format_for_prompt(&self, private: &PrivateValues, raw: &str) -> String {
        let input = raw.to_ascii_lowercase();
        let Ok(map) = self.entries.lock() else {
            return String::new();
        };
        // Older versions learned private expansions. Never send these back to a model.
        let mut list: Vec<&LearnedEntry> = map
            .values()
            .filter(|e| e.is_active() && e.is_shareable(private))
            .collect();
        if list.is_empty() {
            return String::new();
        }

        let relevant = |entry: &LearnedEntry| !entry.raw.is_empty() && input.contains(&entry.raw);
        list.sort_by(|a, b| {
            relevant(b)
                .cmp(&relevant(a))
                .then_with(|| b.count.cmp(&a.count))
                .then_with(|| b.updated_epoch_secs.cmp(&a.updated_epoch_secs))
        });

        let mut out = String::from("\nユーザー頻出・学習済み語彙(優先して反映):\n");
        for e in list.into_iter().take(MAX_PROMPT_ENTRIES) {
            out.push_str(&format!("- {} -> {}\n", e.raw, e.text));
        }
        out
    }

    fn save_best_effort(&self) {
        let snapshot: Vec<LearnedEntry> = match self.entries.lock() {
            Ok(map) => map.values().cloned().collect(),
            Err(_) => return,
        };
        let file = ProfileFile { entries: snapshot };
        if let Ok(json) = serde_json::to_string_pretty(&file) {
            let _ = std::fs::write(&self.path, json);
        }
    }
}

fn make_key(raw: &str, text: &str) -> String {
    format!("{raw}\0{text}")
}

fn current_epoch_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn default_device_id() -> String {
    let raw = std::env::var("AI_IME_DEVICE_ID")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            std::env::var("COMPUTERNAME")
                .ok()
                .filter(|s| !s.trim().is_empty())
        })
        .or_else(|| {
            std::env::var("HOSTNAME")
                .ok()
                .filter(|s| !s.trim().is_empty())
        })
        .unwrap_or_else(|| format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH));
    let cleaned: String = raw
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    if cleaned.is_empty() {
        "device".to_string()
    } else {
        cleaned
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_profiler() -> (tempfile::TempDir, UserProfiler) {
        let dir = tempfile::tempdir().unwrap();
        let profiler = UserProfiler::load_from_with_device(
            dir.path().join("profile.json"),
            "test-device".to_string(),
        );
        (dir, profiler)
    }

    #[test]
    fn unrelated_commits_do_not_learn_a_cancelled_reading() {
        let (_dir, profiler) = test_profiler();
        let private = PrivateValues::default();
        profiler.record_cancel(1, "tanaka");
        profiler.record_commit(1, "kyou", "今日");
        profiler.record_commit(1, "hare", "晴れ");

        assert!(profiler.lookup_exact("tanaka", &private).is_empty());
        assert!(!profiler
            .format_for_prompt(&private, "")
            .contains("tanaka ->"));
        assert!(profiler
            .export_local_for_sync(&private, 0)
            .iter()
            .all(|entry| entry.raw != "tanaka"));
        assert_eq!(profiler.lookup_exact("kyou", &private), vec!["今日"]);
        assert_eq!(profiler.lookup_exact("hare", &private), vec!["晴れ"]);

        let reloaded = UserProfiler::load_from(profiler.path.clone());
        assert!(reloaded.lookup_exact("tanaka", &private).is_empty());
    }

    #[test]
    fn split_correction_waits_for_the_complete_reading() {
        let (_dir, profiler) = test_profiler();
        let private = PrivateValues::default();
        profiler.record_cancel(1, "tameapaka");
        profiler.record_commit(1, "ta", "溜");
        profiler.record_commit(1, "me", "め");
        assert!(profiler.lookup_exact("tameapaka", &private).is_empty());

        profiler.record_commit(1, "apaka", "アパカ");
        assert_eq!(
            profiler.lookup_exact("tameapaka", &private),
            vec!["溜めアパカ"]
        );
        let entries = profiler.export_local_for_sync(&private, 0);
        let correction = entries.iter().find(|e| e.raw == "tameapaka").unwrap();
        assert_eq!(correction.count, 2);

        profiler.record_commit(1, "kyou", "今日");
        assert_eq!(
            profiler.lookup_exact("tameapaka", &private),
            vec!["溜めアパカ"]
        );
    }

    #[test]
    fn split_correction_accepts_equivalent_romaji_spellings() {
        for (cancelled, first_raw, first_text, last_raw, last_text, expected) in [
            (" SHICHOU ", " SI ", "市", "TYOU", "長", "市長"),
            // Each committed reading is converted separately: shin + ai = しんあい.
            ("shinnai", "shin", "信", "ai", "愛", "信愛"),
        ] {
            let (_dir, profiler) = test_profiler();
            profiler.record_cancel(1, cancelled);
            profiler.record_commit(1, first_raw, first_text);
            profiler.record_commit(1, last_raw, last_text);
            assert_eq!(
                profiler.lookup_exact(cancelled, &PrivateValues::default()),
                vec![expected]
            );
        }
    }

    #[test]
    fn full_reading_in_an_alternate_spelling_stops_split_tracking() {
        let (_dir, profiler) = test_profiler();
        let private = PrivateValues::default();
        profiler.record_cancel(1, "shichou");
        profiler.record_commit(1, "sityou", "市長");
        profiler.record_commit(1, "si", "市");
        profiler.record_commit(1, "tyou", "長");
        assert!(profiler.lookup_exact("shichou", &private).is_empty());
        assert_eq!(profiler.lookup_exact("sityou", &private), vec!["市長"]);
    }

    #[test]
    fn mismatched_or_oversized_split_corrections_stop_tracking() {
        let cases = [
            vec![("kyou", "今日"), ("tame", "溜め"), ("apaka", "アパカ")],
            vec![("tame", "溜め"), ("ashita", "明日"), ("apaka", "アパカ")],
            vec![("tame", "溜め"), ("apakaato", "アパカ後")],
            vec![
                ("tame", "あいうえおかきくけこさしすせそたちつてとなにぬねの"),
                ("apaka", "アパカ"),
            ],
        ];
        for commits in cases {
            let (_dir, profiler) = test_profiler();
            profiler.record_cancel(1, "tameapaka");
            for (raw, text) in commits {
                profiler.record_commit(1, raw, text);
            }
            // A later valid split must not reuse the cancelled conversion.
            profiler.record_commit(1, "tame", "溜め");
            profiler.record_commit(1, "apaka", "アパカ");
            assert!(profiler
                .lookup_exact("tameapaka", &PrivateValues::default())
                .is_empty());
        }
    }

    #[test]
    fn expired_split_correction_is_not_learned() {
        let (_dir, profiler) = test_profiler();
        profiler.record_cancel(1, "tameapaka");
        profiler.record_commit(1, "tame", "溜め");
        {
            let mut trackers = profiler.trackers.lock().unwrap();
            let (_, cancelled_at) = trackers
                .get_mut(&1)
                .unwrap()
                .last_cancelled_raw
                .as_mut()
                .unwrap();
            *cancelled_at = Instant::now() - SPLIT_COMMIT_WINDOW - Duration::from_secs(1);
        }
        profiler.record_commit(1, "apaka", "アパカ");
        assert!(profiler
            .lookup_exact("tameapaka", &PrivateValues::default())
            .is_empty());
    }

    #[test]
    fn split_corrections_are_session_local_and_stop_after_direct_commit() {
        let (_dir, profiler) = test_profiler();
        let private = PrivateValues::default();
        profiler.record_cancel(1, "tameapaka");
        profiler.record_commit(1, "tame", "溜め");
        profiler.record_commit(2, "apaka", "アパカ");
        assert!(profiler.lookup_exact("tameapaka", &private).is_empty());

        profiler.record_commit(1, "tameapaka", "溜めアパカ");
        profiler.record_commit(1, "tame", "ため");
        profiler.record_commit(1, "apaka", "あぱか");
        assert_eq!(
            profiler.lookup_exact("tameapaka", &private),
            vec!["溜めアパカ"]
        );
    }

    #[test]
    fn auto_learns_split_correction_after_cancel() {
        let tmp =
            std::env::temp_dir().join(format!("ai_ime_profile_test_{}.json", std::process::id()));
        let _ = std::fs::remove_file(&tmp);

        let profiler = UserProfiler::load_from(tmp.clone());
        // User types "tameapaka", cancels because AI missed it, then commits "溜め" + "アパカ"
        profiler.record_cancel(1, "tameapaka");
        profiler.record_commit(1, "tame", "溜め");
        profiler.record_commit(1, "apaka", "アパカ");

        let exact = profiler.lookup_exact("tameapaka", &PrivateValues::default());
        assert_eq!(exact, vec!["溜めアパカ"]);
        assert!(profiler
            .format_for_prompt(&PrivateValues::default(), "")
            .contains("tameapaka -> 溜めアパカ"));

        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn merges_remote_device_counts_monotonically_without_double_counting() {
        let tmp = std::env::temp_dir().join(format!(
            "ai_ime_profile_crdt_test_{}.json",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&tmp);

        let profiler = UserProfiler::load_from_with_device(tmp.clone(), "mac".to_string());
        profiler.record_commit(1, "rust", "Rust");
        profiler.record_commit(1, "rust", "Rust");

        let private = PrivateValues::default();
        let remote = vec![
            RemoteProfileEntry {
                device_id: "windows".to_string(),
                raw: "rust".to_string(),
                text: "Rust".to_string(),
                count: 5,
                updated_epoch_secs: 200,
                deleted_epoch_secs: 0,
            },
            // Own device ID is ignored during remote merge
            RemoteProfileEntry {
                device_id: "mac".to_string(),
                raw: "rust".to_string(),
                text: "Rust".to_string(),
                count: 99,
                updated_epoch_secs: 999,
                deleted_epoch_secs: 0,
            },
        ];

        assert_eq!(profiler.merge_remote_entries(&remote, &private), 1);
        // Re-applying same or older count is a no-op
        assert_eq!(profiler.merge_remote_entries(&remote, &private), 0);

        let exported = profiler.export_local_for_sync(&private, 0);
        assert_eq!(exported.len(), 1);
        assert_eq!(exported[0].count, 2); // local count only, not merged sum

        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn prompt_prioritizes_current_input() {
        let (_dir, profiler) = test_profiler();
        profiler.record_commit(1, "issue", "Issue");
        for index in 0..MAX_PROMPT_ENTRIES {
            let word = format!("word{index}");
            profiler.record_commit(1, &word, &word);
            profiler.record_commit(1, &word, &word);
        }
        let prompt = profiler.format_for_prompt(&PrivateValues::default(), "Issuewo");
        assert_eq!(prompt.lines().nth(2), Some("- issue -> Issue"));
    }

    #[test]
    fn delete_entry_tombstone_persists_syncs_and_allows_relearning() {
        let dir = std::env::temp_dir().join(format!(
            "ai_ime_profile_tombstone_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::create_dir_all(&dir);
        let mac_path = dir.join("mac_profile.json");
        let win_path = dir.join("win_profile.json");
        let private = PrivateValues::default();

        let mac = UserProfiler::load_from_with_device(mac_path.clone(), "mac".to_string());
        let win = UserProfiler::load_from_with_device(win_path.clone(), "windows".to_string());

        // Both devices learned a bogus entry
        mac.record_commit(1, "yamada", "関係ない文言");
        win.record_commit(1, "yamada", "関係ない文言");
        assert_eq!(mac.lookup_exact("yamada", &private), vec!["関係ない文言"]);

        // Delete on Mac -> immediately hidden and persisted across reload
        assert!(mac.delete_entry("yamada", "関係ない文言"));
        assert!(!mac.delete_entry("yamada", "関係ない文言"));
        assert!(mac.lookup_exact("yamada", &private).is_empty());
        assert!(!mac.format_for_prompt(&private, "").contains("関係ない文言"));

        let mac_reloaded = UserProfiler::load_from_with_device(mac_path.clone(), "mac".to_string());
        assert!(mac_reloaded.lookup_exact("yamada", &private).is_empty());

        // Export tombstone from Mac and merge into Windows -> suppressed on Windows too
        let exported = mac_reloaded.export_local_for_sync(&private, 0);
        assert_eq!(exported.len(), 1);
        assert!(exported[0].deleted_epoch_secs > 0);
        let remote_from_mac: Vec<RemoteProfileEntry> = exported
            .into_iter()
            .map(|e| RemoteProfileEntry {
                device_id: "mac".to_string(),
                raw: e.raw,
                text: e.text,
                count: e.count,
                updated_epoch_secs: e.updated_epoch_secs,
                deleted_epoch_secs: e.deleted_epoch_secs,
            })
            .collect();
        assert!(win.merge_remote_entries(&remote_from_mac, &private) > 0);
        assert!(win.lookup_exact("yamada", &private).is_empty());

        // Stale count from Windows does NOT resurrect the deleted entry on Mac
        let stale_win = vec![RemoteProfileEntry {
            device_id: "windows".to_string(),
            raw: "yamada".to_string(),
            text: "関係ない文言".to_string(),
            count: 5,
            updated_epoch_secs: 100,
            deleted_epoch_secs: 0,
        }];
        mac_reloaded.merge_remote_entries(&stale_win, &private);
        assert!(mac_reloaded.lookup_exact("yamada", &private).is_empty());

        // Explicitly committing the entry again cleanly resurrects it
        mac_reloaded.record_commit(1, "yamada", "関係ない文言");
        assert_eq!(
            mac_reloaded.lookup_exact("yamada", &private),
            vec!["関係ない文言"]
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
