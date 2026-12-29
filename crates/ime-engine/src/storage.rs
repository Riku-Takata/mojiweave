use std::collections::HashMap;
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use protocol::ContextSnapshot;
use rusqlite::{params, Connection};
use serde_json::json;

use crate::paths::app_root_dir;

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
            ",
        )?;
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
}
