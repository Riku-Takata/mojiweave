mod export;
mod sync_store;

use std::path::PathBuf;
use std::sync::Mutex;

use protocol::ContextSnapshot;
use rusqlite::{params, Connection};

use crate::paths::app_root_dir;

pub use self::sync_store::{SyncCommitRecord, SyncPreferenceRecord};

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

    #[allow(clippy::too_many_arguments)]
    pub fn record_commit(
        &self,
        session_id: u64,
        context: &ContextSnapshot,
        raw: &str,
        kana: &str,
        committed: &str,
        commit_method: &str,
        rejected: Option<&str>,
    ) -> Result<(), CommitError> {
        let raw = raw.trim();
        let committed = committed.trim();
        if raw.len() < 2 || committed.is_empty() {
            return Ok(());
        }
        let now = epoch_secs();
        let domain = classify_domain(context.app_name.as_deref(), context.window_title.as_deref());
        let raw_lower = raw.to_ascii_lowercase();

        let mut conn = self.conn.lock().map_err(|_| CommitError::Poisoned)?;
        let tx = conn.transaction()?;
        tx.execute(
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
        )?;

        if committed.chars().count() <= 32 {
            tx.execute(
                "INSERT INTO vocabulary (raw_romaji, text, domain, count, last_ts)
                 VALUES (?1, ?2, ?3, 1, ?4)
                 ON CONFLICT(raw_romaji, text, domain)
                 DO UPDATE SET count = count + 1, last_ts = excluded.last_ts",
                params![raw_lower, committed, domain, now],
            )?;
        }

        if let Some(rejected) = rejected
            .map(str::trim)
            .filter(|r| !r.is_empty() && *r != committed)
        {
            tx.execute(
                "INSERT INTO preferences (ts_epoch, domain, app_name, left_context, raw_romaji, kana, chosen, rejected, reason)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'alt_candidate')",
                params![now, domain, context.app_name.as_deref(), context.left_context,
                        raw, kana, committed, rejected],
            )?;
        }
        tx.commit()?;
        Ok(())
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
}

#[derive(Debug)]
pub enum CommitError {
    Poisoned,
    Sqlite(rusqlite::Error),
}

impl From<rusqlite::Error> for CommitError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Sqlite(error)
    }
}

pub(super) fn epoch_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::SyncProfileEntry;

    #[test]
    fn classifies_domains_accurately() {
        assert_eq!(
            classify_domain(Some("Code.exe"), Some("main.rs - Visual Studio Code")),
            "coding"
        );
        assert_eq!(
            classify_domain(Some("chrome.exe"), Some("記事編集 - note")),
            "note"
        );
        assert_eq!(
            classify_domain(Some("chrome.exe"), Some("Overleaf - 修論")),
            "research"
        );
        assert_eq!(
            classify_domain(Some("Discord.exe"), Some("general - Discord")),
            "chat"
        );
        assert_eq!(
            classify_domain(Some("Notepad.exe"), Some("無題 - メモ帳")),
            "general"
        );
    }

    #[test]
    fn failed_preference_rolls_back_history_and_vocabulary_update() {
        let dir = tempfile::tempdir().unwrap();
        let storage = StructuredStorage::open_at(dir.path().join("test.db")).unwrap();
        let ctx = ContextSnapshot::default();
        let save = |rejected| {
            storage.record_commit(1, &ctx, "kana", "かな", "仮名", "space_enter", rejected)
        };
        save(None).unwrap();
        storage
            .conn
            .lock()
            .unwrap()
            .execute_batch(
                "CREATE TEMP TRIGGER fail_preference BEFORE INSERT ON preferences
             BEGIN SELECT RAISE(ABORT, 'injected failure'); END;",
            )
            .unwrap();
        assert!(matches!(save(Some("かな")), Err(CommitError::Sqlite(_))));
        let conn = storage.conn.lock().unwrap();
        let counts: (i64, i64, i64) = conn
            .query_row(
                "SELECT (SELECT COUNT(*) FROM commits), (SELECT count FROM vocabulary),
                    (SELECT COUNT(*) FROM preferences)",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(counts, (1, 1, 0));
        conn.execute_batch("DROP TRIGGER fail_preference").unwrap();
        drop(conn);
        save(Some("かな")).unwrap();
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
            local_context: String::new(),
            caret_rect: None,
        };

        storage
            .record_commit(
                1,
                &ctx,
                "shuseisuru",
                "しゅうせいする",
                "修正する",
                "space_enter",
                Some("守勢する"),
            )
            .unwrap();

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

    #[test]
    fn bulk_sync_retries_and_paging_preserve_counts() {
        let dir = tempfile::tempdir().unwrap();
        let source = StructuredStorage::open_at(dir.path().join("source.db")).unwrap();
        let hub = StructuredStorage::open_at(dir.path().join("hub.db")).unwrap();
        let private = crate::snippets::PrivateValues::default();
        let rows: Vec<_> = (1..=10_000)
            .map(|id| SyncCommitRecord {
                local_id: id,
                ts_epoch: id,
                session_id: 1,
                domain: "general".into(),
                app_name: None,
                window_title: None,
                left_context: String::new(),
                raw_romaji: format!("kana{}", id % 1000),
                kana: "かな".into(),
                committed: format!("仮名{}", id % 1000),
                commit_method: "live_enter".into(),
            })
            .collect();
        source.hub_ingest_training("seed", &rows, &[]).unwrap();
        let (mut cursor, mut total) = (0, 0);
        loop {
            let (page, next) = source.export_commits_since(cursor, 257, &private);
            if page.is_empty() {
                break;
            }
            assert!(next > cursor && page.len() <= 257);
            assert_eq!(
                hub.hub_ingest_training("client", &page, &[]).unwrap().2,
                page.len()
            );
            assert_eq!(hub.hub_ingest_training("client", &page, &[]).unwrap().2, 0);
            total += page.len();
            cursor = next;
        }
        assert_eq!((total, cursor), (10_000, 10_000));
        let counts: (i64, i64, i64) = hub
            .conn
            .lock()
            .unwrap()
            .query_row(
                "SELECT COUNT(*), MIN(count), MAX(count) FROM vocabulary",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(counts, (1000, 10, 10));
    }
}
