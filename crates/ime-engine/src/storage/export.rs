use std::collections::HashMap;
use std::fs::File;
use std::io::Write;
use std::path::Path;

use serde_json::json;

use super::StructuredStorage;

impl StructuredStorage {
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
