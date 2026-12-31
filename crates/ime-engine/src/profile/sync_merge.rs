use std::collections::HashMap;

use crate::snippets::PrivateValues;

use super::{make_key, LearnedEntry, RemoteProfileEntry, SyncProfileEntry, UserProfiler};

impl UserProfiler {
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
                    reading: Default::default(),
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
                    reading: Default::default(),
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
}
