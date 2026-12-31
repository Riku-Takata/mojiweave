use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::profile::{RemoteProfileEntry, SyncProfileEntry};
use crate::snippets::PrivateValues;

use super::{epoch_secs, StructuredStorage};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncCommitRecord {
    pub local_id: i64,
    pub ts_epoch: i64,
    pub session_id: i64,
    pub domain: String,
    pub app_name: Option<String>,
    pub window_title: Option<String>,
    pub left_context: String,
    pub raw_romaji: String,
    pub kana: String,
    pub committed: String,
    pub commit_method: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncPreferenceRecord {
    pub local_id: i64,
    pub ts_epoch: i64,
    pub domain: String,
    pub app_name: Option<String>,
    pub left_context: String,
    pub raw_romaji: String,
    pub kana: String,
    pub chosen: String,
    pub rejected: String,
    pub reason: String,
}

impl StructuredStorage {
    pub fn get_sync_cursor(&self, key: &str) -> i64 {
        let Ok(conn) = self.conn.lock() else {
            return 0;
        };
        conn.query_row(
            "SELECT value FROM sync_state WHERE key = ?1",
            params![key],
            |r| r.get::<_, String>(0),
        )
        .optional()
        .ok()
        .flatten()
        .and_then(|v| v.parse::<i64>().ok())
        .unwrap_or(0)
    }

    pub fn set_sync_cursor(&self, key: &str, value: i64) {
        let Ok(conn) = self.conn.lock() else {
            return;
        };
        let _ = conn.execute(
            "INSERT INTO sync_state (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value.to_string()],
        );
    }

    pub fn export_commits_since(
        &self,
        after_id: i64,
        limit: usize,
        private: &PrivateValues,
    ) -> (Vec<SyncCommitRecord>, i64) {
        let Ok(conn) = self.conn.lock() else {
            return (vec![], after_id);
        };
        let Ok(mut stmt) = conn.prepare(
            "SELECT id, ts_epoch, session_id, domain, app_name, window_title, left_context,
                    raw_romaji, kana, committed, commit_method
             FROM commits
             WHERE id > ?1
             ORDER BY id ASC
             LIMIT ?2",
        ) else {
            return (vec![], after_id);
        };
        let mut max_seen = after_id;
        let mut out = Vec::new();
        let Ok(rows) = stmt.query_map(params![after_id, limit as i64], |r| {
            Ok(SyncCommitRecord {
                local_id: r.get(0)?,
                ts_epoch: r.get(1)?,
                session_id: r.get(2)?,
                domain: r.get(3)?,
                app_name: r.get(4)?,
                window_title: r.get(5)?,
                left_context: r.get(6)?,
                raw_romaji: r.get(7)?,
                kana: r.get(8)?,
                committed: r.get(9)?,
                commit_method: r.get(10)?,
            })
        }) else {
            return (vec![], after_id);
        };

        for row in rows.flatten() {
            max_seen = max_seen.max(row.local_id);
            let contains_private = private.contains_in(&row.raw_romaji)
                || private.contains_in(&row.committed)
                || private.contains_in(&row.left_context)
                || row
                    .app_name
                    .as_deref()
                    .is_some_and(|s| private.contains_in(s))
                || row
                    .window_title
                    .as_deref()
                    .is_some_and(|s| private.contains_in(s));
            if !contains_private {
                out.push(row);
            }
        }
        (out, max_seen)
    }

    pub fn export_preferences_since(
        &self,
        after_id: i64,
        limit: usize,
        private: &PrivateValues,
    ) -> (Vec<SyncPreferenceRecord>, i64) {
        let Ok(conn) = self.conn.lock() else {
            return (vec![], after_id);
        };
        let Ok(mut stmt) = conn.prepare(
            "SELECT id, ts_epoch, domain, app_name, left_context,
                    raw_romaji, kana, chosen, rejected, reason
             FROM preferences
             WHERE id > ?1
             ORDER BY id ASC
             LIMIT ?2",
        ) else {
            return (vec![], after_id);
        };
        let mut max_seen = after_id;
        let mut out = Vec::new();
        let Ok(rows) = stmt.query_map(params![after_id, limit as i64], |r| {
            Ok(SyncPreferenceRecord {
                local_id: r.get(0)?,
                ts_epoch: r.get(1)?,
                domain: r.get(2)?,
                app_name: r.get(3)?,
                left_context: r.get(4)?,
                raw_romaji: r.get(5)?,
                kana: r.get(6)?,
                chosen: r.get(7)?,
                rejected: r.get(8)?,
                reason: r.get(9)?,
            })
        }) else {
            return (vec![], after_id);
        };

        for row in rows.flatten() {
            max_seen = max_seen.max(row.local_id);
            let contains_private = private.contains_in(&row.raw_romaji)
                || private.contains_in(&row.chosen)
                || private.contains_in(&row.rejected)
                || private.contains_in(&row.left_context)
                || row
                    .app_name
                    .as_deref()
                    .is_some_and(|s| private.contains_in(s));
            if !contains_private {
                out.push(row);
            }
        }
        (out, max_seen)
    }

    /// Hub-side: stores per-device profile counts monotonically and returns the server timestamp.
    pub fn hub_upsert_profile_entries(
        &self,
        device_id: &str,
        entries: &[SyncProfileEntry],
    ) -> Result<u64, rusqlite::Error> {
        let now = epoch_secs().max(1) as u64;
        let conn = self.conn.lock().unwrap();
        let tx = conn.unchecked_transaction()?;
        {
            let mut stmt = tx.prepare(
                "INSERT INTO remote_profile_entries
                    (device_id, raw_romaji, text, count, updated_epoch_secs, deleted_epoch_secs, server_ts)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT(device_id, raw_romaji, text)
                 DO UPDATE SET
                    count = MAX(remote_profile_entries.count, excluded.count),
                    updated_epoch_secs = MAX(remote_profile_entries.updated_epoch_secs, excluded.updated_epoch_secs),
                    deleted_epoch_secs = MAX(remote_profile_entries.deleted_epoch_secs, excluded.deleted_epoch_secs),
                    server_ts = CASE
                        WHEN excluded.count > remote_profile_entries.count
                          OR excluded.updated_epoch_secs > remote_profile_entries.updated_epoch_secs
                          OR excluded.deleted_epoch_secs > remote_profile_entries.deleted_epoch_secs
                        THEN excluded.server_ts
                        ELSE remote_profile_entries.server_ts
                    END",
            )?;
            for e in entries {
                let raw = e.raw.trim().to_ascii_lowercase();
                let text = e.text.trim();
                if raw.is_empty() || text.is_empty() || (e.count == 0 && e.deleted_epoch_secs == 0)
                {
                    continue;
                }
                stmt.execute(params![
                    device_id,
                    raw,
                    text,
                    e.count as i64,
                    e.updated_epoch_secs as i64,
                    e.deleted_epoch_secs as i64,
                    now as i64,
                ])?;
            }
        }
        tx.commit()?;
        Ok(now)
    }

    /// Hub-side: fetches other devices' profile entries updated at or after `since_server_ts`.
    pub fn hub_fetch_profile_entries(
        &self,
        exclude_device_id: &str,
        since_server_ts: u64,
    ) -> Result<(u64, Vec<RemoteProfileEntry>), rusqlite::Error> {
        let now = epoch_secs().max(1) as u64;
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT device_id, raw_romaji, text, count, updated_epoch_secs, deleted_epoch_secs
             FROM remote_profile_entries
             WHERE device_id != ?1 AND server_ts >= ?2
             ORDER BY server_ts ASC",
        )?;
        let rows = stmt.query_map(params![exclude_device_id, since_server_ts as i64], |r| {
            Ok(RemoteProfileEntry {
                device_id: r.get(0)?,
                raw: r.get(1)?,
                text: r.get(2)?,
                count: r.get::<_, i64>(3)?.max(0) as u32,
                updated_epoch_secs: r.get::<_, i64>(4)?.max(0) as u64,
                deleted_epoch_secs: r.get::<_, i64>(5)?.max(0) as u64,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok((now, out))
    }

    /// Hub-side: idempotently ingests commits & DPO preference pairs from a client device
    /// directly into the hub's SQLite tables so `--export-sft` / `--export-dpo` include all devices.
    pub fn hub_ingest_training(
        &self,
        device_id: &str,
        commits: &[SyncCommitRecord],
        preferences: &[SyncPreferenceRecord],
    ) -> Result<(i64, i64, usize, usize), rusqlite::Error> {
        let conn = self.conn.lock().unwrap();
        let tx = conn.unchecked_transaction()?;
        let mut max_commit_id = 0i64;
        let mut max_pref_id = 0i64;
        let mut inserted_commits = 0usize;
        let mut inserted_prefs = 0usize;

        for c in commits {
            max_commit_id = max_commit_id.max(c.local_id);
            let marked = tx.execute(
                "INSERT OR IGNORE INTO synced_commits (device_id, local_id) VALUES (?1, ?2)",
                params![device_id, c.local_id],
            )?;
            if marked == 0 {
                continue;
            }
            tx.execute(
                "INSERT INTO commits (ts_epoch, session_id, domain, app_name, window_title, left_context, raw_romaji, kana, committed, commit_method)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![
                    c.ts_epoch,
                    c.session_id,
                    c.domain,
                    c.app_name.as_deref(),
                    c.window_title.as_deref(),
                    c.left_context,
                    c.raw_romaji,
                    c.kana,
                    c.committed,
                    c.commit_method,
                ],
            )?;
            if c.committed.chars().count() <= 32 {
                let raw_lower = c.raw_romaji.trim().to_ascii_lowercase();
                tx.execute(
                    "INSERT INTO vocabulary (raw_romaji, text, domain, count, last_ts)
                     VALUES (?1, ?2, ?3, 1, ?4)
                     ON CONFLICT(raw_romaji, text, domain)
                     DO UPDATE SET count = count + 1, last_ts = MAX(vocabulary.last_ts, excluded.last_ts)",
                    params![raw_lower, c.committed, c.domain, c.ts_epoch],
                )?;
            }
            inserted_commits += 1;
        }

        for p in preferences {
            max_pref_id = max_pref_id.max(p.local_id);
            let marked = tx.execute(
                "INSERT OR IGNORE INTO synced_preferences (device_id, local_id) VALUES (?1, ?2)",
                params![device_id, p.local_id],
            )?;
            if marked == 0 {
                continue;
            }
            tx.execute(
                "INSERT INTO preferences (ts_epoch, domain, app_name, left_context, raw_romaji, kana, chosen, rejected, reason)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![
                    p.ts_epoch,
                    p.domain,
                    p.app_name.as_deref(),
                    p.left_context,
                    p.raw_romaji,
                    p.kana,
                    p.chosen,
                    p.rejected,
                    p.reason,
                ],
            )?;
            inserted_prefs += 1;
        }

        tx.commit()?;
        Ok((max_commit_id, max_pref_id, inserted_commits, inserted_prefs))
    }
}
