use std::collections::HashMap;
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use protocol::ContextSnapshot;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::paths::app_root_dir;
use crate::profile::{RemoteProfileEntry, SyncProfileEntry};
use crate::snippets::PrivateValues;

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

/// Automatically classifies the active context into a coarse writing-style domain
/// so future LoRA / Note-writing pipelines can separate casual, coding, research, and Note styles.
pub fn classify_domain(app_name: Option<&str>, window_title: Option<&str>) -> &'static str {
    let app = app_name.unwrap_or("").to_ascii_lowercase();
    let title = window_title.unwrap_or("");
    let title_lower = title.to_ascii_lowercase();

    // Note / Blog / Writing
    if title_lower.contains("note")
        || title.contains("ノート")
        || title_lower.contains("obsidian")
        || title_lower.contains("notion")
        || title_lower.contains("zenn")
        || title_lower.contains("qiita")
    {
        return "note";
    }

    // Research / Satellite / Academic
    if app.contains("qgis")
        || app.contains("arcgis")
        || app.contains("matlab")
        || app == "winword.exe"
        || app == "excel.exe"
        || title_lower.contains("overleaf")
        || title_lower.contains("latex")
        || title_lower.contains("arxiv")
        || title_lower.contains("scholar")
        || title.contains("論文")
        || title.contains("修論")
        || title.contains("卒論")
        || title.contains("衛星")
        || title_lower.contains("geotiff")
        || title_lower.contains("insar")
    {
        return "research";
    }

    // Coding / Terminal / Dev
    if matches!(
        app.as_str(),
        "code.exe"
            | "windowsterminal.exe"
            | "wt.exe"
            | "powershell.exe"
            | "pwsh.exe"
            | "cmd.exe"
            | "devenv.exe"
            | "cursor.exe"
            | "antigravity.exe"
            | "pycharm64.exe"
            | "idea64.exe"
    ) || title_lower.contains("visual studio code")
        || title_lower.contains("github")
        || title_lower.ends_with(".rs")
        || title_lower.ends_with(".py")
        || title_lower.ends_with(".ts")
    {
        return "coding";
    }

    // Chat / SNS
    if matches!(
        app.as_str(),
        "discord.exe" | "slack.exe" | "line.exe" | "ms-teams.exe" | "teams.exe"
    ) || title_lower.contains("discord")
        || title_lower.contains("slack")
        || title_lower.contains("twitter")
        || title_lower.contains(" / x")
        || title_lower.contains("gmail")
    {
        return "chat";
    }

    "general"
}

pub struct StructuredStorage {
    path: PathBuf,
    conn: Mutex<Connection>,
}

impl StructuredStorage {
    pub fn open_default() -> Result<Self, rusqlite::Error> {
        let path = std::env::var("AI_IME_DB_PATH")
            .map(PathBuf::from)
            .unwrap_or_else(|_| app_root_dir().join("data").join("ai_ime.db"));
        Self::open_at(path)
    }

    pub fn open_at(path: PathBuf) -> Result<Self, rusqlite::Error> {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let conn = Connection::open(&path)?;
        conn.execute_batch(
            "
            PRAGMA journal_mode = WAL;
            PRAGMA synchronous = NORMAL;

            CREATE TABLE IF NOT EXISTS commits (
                id            INTEGER PRIMARY KEY AUTOINCREMENT,
                ts_epoch      INTEGER NOT NULL,
                session_id    INTEGER NOT NULL,
                domain        TEXT NOT NULL,
                app_name      TEXT,
                window_title  TEXT,
                left_context  TEXT NOT NULL,
                raw_romaji    TEXT NOT NULL,
                kana          TEXT NOT NULL,
                committed     TEXT NOT NULL,
                commit_method TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS preferences (
                id            INTEGER PRIMARY KEY AUTOINCREMENT,
                ts_epoch      INTEGER NOT NULL,
                domain        TEXT NOT NULL,
                app_name      TEXT,
                left_context  TEXT NOT NULL,
                raw_romaji    TEXT NOT NULL,
                kana          TEXT NOT NULL,
                chosen        TEXT NOT NULL,
                rejected      TEXT NOT NULL,
                reason        TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS vocabulary (
                raw_romaji    TEXT NOT NULL,
                text          TEXT NOT NULL,
                domain        TEXT NOT NULL,
                count         INTEGER NOT NULL DEFAULT 1,
                last_ts       INTEGER NOT NULL,
                PRIMARY KEY (raw_romaji, text, domain)
            );

            CREATE INDEX IF NOT EXISTS idx_commits_domain ON commits(domain);
            CREATE INDEX IF NOT EXISTS idx_vocab_raw ON vocabulary(raw_romaji, count DESC);

            CREATE TABLE IF NOT EXISTS sync_state (
                key   TEXT PRIMARY KEY,
                value TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS remote_profile_entries (
                device_id          TEXT NOT NULL,
                raw_romaji         TEXT NOT NULL,
                text               TEXT NOT NULL,
                count              INTEGER NOT NULL,
                updated_epoch_secs INTEGER NOT NULL,
                deleted_epoch_secs INTEGER NOT NULL DEFAULT 0,
                server_ts          INTEGER NOT NULL,
                PRIMARY KEY (device_id, raw_romaji, text)
            );
            CREATE INDEX IF NOT EXISTS idx_remote_profile_server_ts
                ON remote_profile_entries(server_ts);

            CREATE TABLE IF NOT EXISTS synced_commits (
                device_id TEXT NOT NULL,
                local_id  INTEGER NOT NULL,
                PRIMARY KEY (device_id, local_id)
            );

            CREATE TABLE IF NOT EXISTS synced_preferences (
                device_id TEXT NOT NULL,
                local_id  INTEGER NOT NULL,
                PRIMARY KEY (device_id, local_id)
            );
            ",
        )?;
        // Safe schema migration for existing hub DBs created before tombstone support.
        let _ = conn.execute(
            "ALTER TABLE remote_profile_entries ADD COLUMN deleted_epoch_secs INTEGER NOT NULL DEFAULT 0",
            [],
        );
        Ok(Self {
            path,
            conn: Mutex::new(conn),
        })
    }

    pub fn path_display(&self) -> String {
        self.path.display().to_string()
    }

    pub fn record_commit(
        &self,
        session_id: u64,
        context: &ContextSnapshot,
        raw: &str,
        kana: &str,
        committed: &str,
        commit_method: &str,
    ) {
        let raw = raw.trim();
        let committed = committed.trim();
        if raw.len() < 2 || committed.is_empty() {
            return;
        }
        let now = epoch_secs();
        let domain = classify_domain(context.app_name.as_deref(), context.window_title.as_deref());
        let raw_lower = raw.to_ascii_lowercase();

        let Ok(conn) = self.conn.lock() else {
            return;
        };
        let _ = conn.execute(
            "INSERT INTO commits (ts_epoch, session_id, domain, app_name, window_title, left_context, raw_romaji, kana, committed, commit_method)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                now,
                session_id as i64,
                domain,
                context.app_name.as_deref(),
                context.window_title.as_deref(),
                context.left_context,
                raw,
                kana,
                committed,
                commit_method,
            ],
        );

        if committed.chars().count() <= 32 {
            let _ = conn.execute(
                "INSERT INTO vocabulary (raw_romaji, text, domain, count, last_ts)
                 VALUES (?1, ?2, ?3, 1, ?4)
                 ON CONFLICT(raw_romaji, text, domain)
                 DO UPDATE SET count = count + 1, last_ts = excluded.last_ts",
                params![raw_lower, committed, domain, now],
            );
        }
    }

    /// Records a DPO preference pair: AI proposed `rejected`, but user chose `chosen`.
    #[allow(clippy::too_many_arguments)]
    pub fn record_preference(
        &self,
        context: &ContextSnapshot,
        raw: &str,
        kana: &str,
        chosen: &str,
        rejected: &str,
        reason: &str,
    ) {
        let raw = raw.trim();
        let chosen = chosen.trim();
        let rejected = rejected.trim();
        if raw.len() < 2 || chosen.is_empty() || rejected.is_empty() || chosen == rejected {
            return;
        }
        let now = epoch_secs();
        let domain = classify_domain(context.app_name.as_deref(), context.window_title.as_deref());

        let Ok(conn) = self.conn.lock() else {
            return;
        };
        let _ = conn.execute(
            "INSERT INTO preferences (ts_epoch, domain, app_name, left_context, raw_romaji, kana, chosen, rejected, reason)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                now,
                domain,
                context.app_name.as_deref(),
                context.left_context,
                raw,
                kana,
                chosen,
                rejected,
                reason,
            ],
        );
    }

    pub fn print_stats(&self) -> Result<(), rusqlite::Error> {
        let conn = self.conn.lock().unwrap();
        let total_commits: i64 =
            conn.query_row("SELECT COUNT(*) FROM commits", [], |r| r.get(0))?;
        let total_prefs: i64 =
            conn.query_row("SELECT COUNT(*) FROM preferences", [], |r| r.get(0))?;
        let total_vocab: i64 =
            conn.query_row("SELECT COUNT(*) FROM vocabulary", [], |r| r.get(0))?;

        println!("=== MojiWeave Structured Data Stats ===");
        println!("  Database        : {}", self.path.display());
        println!("  Total Commits   : {total_commits}  (お試しLoRA目安: 500 / 本番目安: 2000)");
        println!("  DPO Preferences : {total_prefs}  (却下vs採用ペア)");
        println!("  Unique Vocab    : {total_vocab}");

        println!("\n  [By Domain]");
        let mut stmt = conn.prepare(
            "SELECT domain, COUNT(*) FROM commits GROUP BY domain ORDER BY COUNT(*) DESC",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
        for row in rows.flatten() {
            println!("    - {:<10}: {}", row.0, row.1);
        }

        println!("\n  [Top Vocabulary]");
        let mut vstmt = conn.prepare(
            "SELECT raw_romaji, text, domain, count FROM vocabulary ORDER BY count DESC, last_ts DESC LIMIT 10",
        )?;
        let vrows = vstmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)?,
            ))
        })?;
        for (raw, text, domain, count) in vrows.flatten() {
            println!("    - {raw} -> {text}  [{domain}] (x{count})");
        }
        Ok(())
    }

    /// Exports deduplicated SFT dataset (max 3 duplicates per `(raw, committed)`) for Unsloth QLoRA.
    pub fn export_sft_jsonl(&self, out_path: &Path) -> Result<usize, String> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare(
                "SELECT domain, app_name, left_context, raw_romaji, kana, committed
                 FROM commits ORDER BY id ASC",
            )
            .map_err(|e| e.to_string())?;

        let mut file = File::create(out_path).map_err(|e| e.to_string())?;
        let mut seen: HashMap<(String, String), usize> = HashMap::new();
        let mut exported = 0usize;

        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                ))
            })
            .map_err(|e| e.to_string())?;

        for row in rows.flatten() {
            let (domain, app, left_ctx, raw, kana, committed) = row;
            let key = (raw.to_ascii_lowercase(), committed.clone());
            let cnt = seen.entry(key).or_insert(0);
            if *cnt >= 3 {
                continue;
            }
            *cnt += 1;

            let prompt = format_prompt(&domain, app.as_deref(), &left_ctx, &raw, &kana);
            let obj = json!({
                "domain": domain,
                "messages": [
                    { "role": "user", "content": prompt },
                    { "role": "assistant", "content": committed }
                ]
            });
            writeln!(file, "{obj}").map_err(|e| e.to_string())?;
            exported += 1;
        }
        Ok(exported)
    }

    /// Exports DPO preference pairs (`prompt`, `chosen`, `rejected`) for Unsloth DPO training.
    pub fn export_dpo_jsonl(&self, out_path: &Path) -> Result<usize, String> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare(
                "SELECT domain, app_name, left_context, raw_romaji, kana, chosen, rejected, reason
                 FROM preferences ORDER BY id ASC",
            )
            .map_err(|e| e.to_string())?;

        let mut file = File::create(out_path).map_err(|e| e.to_string())?;
        let mut exported = 0usize;

        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, String>(6)?,
                    r.get::<_, String>(7)?,
                ))
            })
            .map_err(|e| e.to_string())?;

        for row in rows.flatten() {
            let (domain, app, left_ctx, raw, kana, chosen, rejected, reason) = row;
            let prompt = format_prompt(&domain, app.as_deref(), &left_ctx, &raw, &kana);
            let obj = json!({
                "domain": domain,
                "reason": reason,
                "prompt": prompt,
                "chosen": chosen,
                "rejected": rejected,
            });
            writeln!(file, "{obj}").map_err(|e| e.to_string())?;
            exported += 1;
        }
        Ok(exported)
    }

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

fn format_prompt(
    domain: &str,
    app: Option<&str>,
    left_ctx: &str,
    raw: &str,
    kana: &str,
) -> String {
    let mut parts = vec![format!("domain=\"{domain}\"")];
    if let Some(a) = app.filter(|s| !s.is_empty()) {
        parts.push(format!("app=\"{a}\""));
    }
    if !left_ctx.is_empty() {
        parts.push(format!("left_context=\"{left_ctx}\""));
    }
    parts.push(format!("raw=\"{raw}\""));
    parts.push(format!("kana=\"{kana}\""));
    parts.join(" ")
}

fn epoch_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_domains_accurately() {
        assert_eq!(classify_domain(Some("Code.exe"), Some("main.rs - Visual Studio Code")), "coding");
        assert_eq!(classify_domain(Some("chrome.exe"), Some("記事編集 - note")), "note");
        assert_eq!(classify_domain(Some("chrome.exe"), Some("Overleaf - 修論")), "research");
        assert_eq!(classify_domain(Some("Discord.exe"), Some("general - Discord")), "chat");
        assert_eq!(classify_domain(Some("Notepad.exe"), Some("無題 - メモ帳")), "general");
    }

    #[test]
    fn records_commits_preferences_and_exports_sft_dpo() {
        let dir = std::env::temp_dir().join(format!("ai_ime_sql_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let db_path = dir.join("ai_ime.db");
        let storage = StructuredStorage::open_at(db_path).unwrap();

        let ctx = ContextSnapshot {
            left_context: "衛星データの".to_string(),
            app_name: Some("Code.exe".to_string()),
            window_title: Some("sar_analysis.py - Visual Studio Code".to_string()),
            caret_rect: None,
        };

        storage.record_commit(1, &ctx, "sanrann", "さんらん", "散乱", "space_enter");
        storage.record_preference(&ctx, "shuseisuru", "しゅうせいする", "修正する", "守勢する", "alt_candidate");

        let sft_path = dir.join("sft.jsonl");
        let dpo_path = dir.join("dpo.jsonl");
        assert_eq!(storage.export_sft_jsonl(&sft_path).unwrap(), 1);
        assert_eq!(storage.export_dpo_jsonl(&dpo_path).unwrap(), 1);

        let dpo_content = std::fs::read_to_string(&dpo_path).unwrap();
        assert!(dpo_content.contains("\"chosen\":\"修正する\""));
        assert!(dpo_content.contains("\"rejected\":\"守勢する\""));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn hub_profile_sync_propagates_tombstones() {
        let dir = std::env::temp_dir().join(format!(
            "ai_ime_sql_tombstone_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let storage = StructuredStorage::open_at(dir.join("hub.db")).unwrap();

        let entry = SyncProfileEntry {
            raw: "yamada".to_string(),
            text: "誤学習".to_string(),
            count: 1,
            updated_epoch_secs: 100,
            deleted_epoch_secs: 200,
        };
        storage.hub_upsert_profile_entries("mac", &[entry]).unwrap();
        let (_ts, fetched) = storage.hub_fetch_profile_entries("windows", 0).unwrap();
        assert_eq!(fetched.len(), 1);
        assert_eq!(fetched[0].deleted_epoch_secs, 200);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
