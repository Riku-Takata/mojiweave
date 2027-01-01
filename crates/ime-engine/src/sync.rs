use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tiny_http::{Header, Method, Request, Response, Server};

use crate::paths::app_root_dir;
use crate::profile::{default_device_id, RemoteProfileEntry, SyncProfileEntry, UserProfiler};
use crate::snippets::PersonalSnippets;
use crate::storage::{StructuredStorage, SyncCommitRecord, SyncPreferenceRecord};

const MAX_SYNC_BODY_BYTES: usize = 4 * 1024 * 1024;
const DEFAULT_SYNC_INTERVAL_SECS: u64 = 60;
const DEBOUNCE_SECS: u64 = 5;
const TRAINING_BATCH_LIMIT: usize = 200;

#[derive(Debug, Default, Deserialize)]
struct LocalSyncConfigFile {
    sync_url: Option<String>,
    sync_token: Option<String>,
    device_id: Option<String>,
    sync_interval_secs: Option<u64>,
}

#[derive(Debug, Clone)]
pub struct SyncConfig {
    pub hub_url: Option<String>,
    pub token: Option<String>,
    pub device_id: String,
    pub interval_secs: u64,
}

impl SyncConfig {
    pub fn from_env() -> Self {
        let local_path = app_root_dir().join("ai-ime.local.json");
        let file_cfg: LocalSyncConfigFile = std::fs::read_to_string(&local_path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();

        let hub_url = match std::env::var("AI_IME_SYNC_URL") {
            Ok(v) if v.trim().is_empty() || v.eq_ignore_ascii_case("off") => None,
            Ok(v) => Some(v.trim().trim_end_matches('/').to_string()),
            Err(_) => file_cfg
                .sync_url
                .map(|v| v.trim().trim_end_matches('/').to_string())
                .filter(|v| !v.is_empty() && !v.eq_ignore_ascii_case("off")),
        };

        let token = std::env::var("AI_IME_SYNC_TOKEN")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .or_else(|| {
                file_cfg
                    .sync_token
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
            });

        let device_id = std::env::var("AI_IME_DEVICE_ID")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .or_else(|| {
                file_cfg
                    .device_id
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or_else(default_device_id);

        let interval_secs = std::env::var("AI_IME_SYNC_INTERVAL_SECS")
            .ok()
            .and_then(|s| s.parse::<u64>().ok())
            .or(file_cfg.sync_interval_secs)
            .unwrap_or(DEFAULT_SYNC_INTERVAL_SECS)
            .max(5);

        Self {
            hub_url,
            token,
            device_id,
            interval_secs,
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct ProfileSyncRequest {
    device_id: String,
    since_server_ts: u64,
    entries: Vec<SyncProfileEntry>,
}

#[derive(Debug, Serialize, Deserialize)]
struct ProfileSyncResponse {
    server_ts: u64,
    entries: Vec<RemoteProfileEntry>,
}

#[derive(Debug, Serialize, Deserialize)]
struct TrainingSyncRequest {
    device_id: String,
    commits: Vec<SyncCommitRecord>,
    preferences: Vec<SyncPreferenceRecord>,
}

#[derive(Debug, Serialize, Deserialize)]
struct TrainingSyncResponse {
    accepted_commit_max_id: i64,
    accepted_pref_max_id: i64,
    inserted_commits: usize,
    inserted_prefs: usize,
}

/// Runs the MojiWeave Sync Hub HTTP server on `bind_addr` (intended to be exposed over Tailscale Serve).
pub fn run_sync_server(
    bind_addr: &str,
    token: Option<String>,
    storage: Arc<StructuredStorage>,
) -> Result<(), String> {
    let server = Server::http(bind_addr).map_err(|e| format!("Failed to bind {bind_addr}: {e}"))?;
    println!("=== MojiWeave Sync Hub ===");
    println!("  Listen Addr : http://{bind_addr}");
    println!("  SQLite DB   : {}", storage.path_display());
    println!(
        "  Auth Token  : {}",
        if token.is_some() {
            "enabled (Bearer)"
        } else {
            "disabled (Tailscale-only recommended)"
        }
    );
    println!("Waiting for sync clients...");

    for request in server.incoming_requests() {
        handle_hub_request(request, token.as_deref(), &storage);
    }
    Ok(())
}

pub(crate) fn handle_hub_request(
    mut request: Request,
    expected_token: Option<&str>,
    storage: &StructuredStorage,
) {
    let url = request.url().split('?').next().unwrap_or(request.url()).to_string();
    let method = request.method().clone();

    if method == Method::Get && url == "/health" {
        respond_json(
            request,
            200,
            r#"{"status":"ok","service":"mojiweave-sync-hub"}"#,
        );
        return;
    }

    if !is_authorized(&request, expected_token) {
        respond_json(request, 401, r#"{"error":"unauthorized"}"#);
        return;
    }

    if method != Method::Post {
        respond_json(request, 405, r#"{"error":"method_not_allowed"}"#);
        return;
    }

    let body = match read_limited_body(&mut request, MAX_SYNC_BODY_BYTES) {
        Ok(b) => b,
        Err(status) => {
            respond_json(request, status, r#"{"error":"invalid_body"}"#);
            return;
        }
    };

    match url.as_str() {
        "/v1/sync/profile" => {
            let Ok(req) = serde_json::from_slice::<ProfileSyncRequest>(&body) else {
                respond_json(request, 400, r#"{"error":"invalid_json"}"#);
                return;
            };
            let device_id = req.device_id.trim();
            if device_id.is_empty() {
                respond_json(request, 400, r#"{"error":"missing_device_id"}"#);
                return;
            }
            if let Err(e) = storage.hub_upsert_profile_entries(device_id, &req.entries) {
                eprintln!("[SYNC HUB] profile upsert failed: {e}");
                respond_json(request, 500, r#"{"error":"db_error"}"#);
                return;
            }
            match storage.hub_fetch_profile_entries(device_id, req.since_server_ts) {
                Ok((server_ts, entries)) => {
                    let resp = ProfileSyncResponse { server_ts, entries };
                    let payload = serde_json::to_string(&resp).unwrap_or_else(|_| "{}".to_string());
                    respond_json(request, 200, &payload);
                }
                Err(e) => {
                    eprintln!("[SYNC HUB] profile fetch failed: {e}");
                    respond_json(request, 500, r#"{"error":"db_error"}"#);
                }
            }
        }
        "/v1/sync/training" => {
            let Ok(req) = serde_json::from_slice::<TrainingSyncRequest>(&body) else {
                respond_json(request, 400, r#"{"error":"invalid_json"}"#);
                return;
            };
            let device_id = req.device_id.trim();
            if device_id.is_empty() {
                respond_json(request, 400, r#"{"error":"missing_device_id"}"#);
                return;
            }
            match storage.hub_ingest_training(device_id, &req.commits, &req.preferences) {
                Ok((max_c, max_p, ins_c, ins_p)) => {
                    let resp = TrainingSyncResponse {
                        accepted_commit_max_id: max_c,
                        accepted_pref_max_id: max_p,
                        inserted_commits: ins_c,
                        inserted_prefs: ins_p,
                    };
                    let payload = serde_json::to_string(&resp).unwrap_or_else(|_| "{}".to_string());
                    respond_json(request, 200, &payload);
                }
                Err(e) => {
                    eprintln!("[SYNC HUB] training ingest failed: {e}");
                    respond_json(request, 500, r#"{"error":"db_error"}"#);
                }
            }
        }
        _ => respond_json(request, 404, r#"{"error":"not_found"}"#),
    }
}

fn is_authorized(request: &Request, expected_token: Option<&str>) -> bool {
    let Some(expected) = expected_token.filter(|s| !s.is_empty()) else {
        return true;
    };
    let expected_header = format!("Bearer {expected}");
    request.headers().iter().any(|h| {
        h.field.equiv("Authorization") && constant_time_eq(h.value.as_str().trim(), &expected_header)
    })
}

fn constant_time_eq(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    if ab.len() != bb.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in ab.iter().zip(bb.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn read_limited_body(request: &mut Request, max_bytes: usize) -> Result<Vec<u8>, u16> {
    if let Some(len) = request.body_length() {
        if len > max_bytes {
            return Err(413);
        }
    }
    let mut buf = Vec::new();
    let mut limited = request.as_reader().take((max_bytes + 1) as u64);
    limited.read_to_end(&mut buf).map_err(|_| 400u16)?;
    if buf.len() > max_bytes {
        return Err(413);
    }
    Ok(buf)
}

fn respond_json(request: Request, status: u16, body: &str) {
    let header = Header::from_bytes("Content-Type", "application/json; charset=utf-8").unwrap();
    let resp = Response::from_string(body)
        .with_status_code(status)
        .with_header(header);
    let _ = request.respond(resp);
}

#[derive(Default)]
struct WakeState {
    dirty: bool,
    last_activity: Option<Instant>,
}

/// Non-blocking background sync handle. Never delays keystrokes or conversions.
pub struct SyncHandle {
    config: SyncConfig,
    profiler: Arc<UserProfiler>,
    snippets: Arc<PersonalSnippets>,
    storage: Arc<StructuredStorage>,
    agent: ureq::Agent,
    wake: Arc<(Mutex<WakeState>, Condvar)>,
    hub_reachable: AtomicBool,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct SyncStats {
    pub pushed_profile: usize,
    pub merged_profile: usize,
    pub pushed_commits: usize,
    pub pushed_prefs: usize,
}

impl SyncHandle {
    pub fn spawn(
        config: SyncConfig,
        profiler: Arc<UserProfiler>,
        snippets: Arc<PersonalSnippets>,
        storage: Arc<StructuredStorage>,
    ) -> Option<Arc<Self>> {
        config.hub_url.as_ref()?;
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(3))
            .timeout_read(Duration::from_secs(5))
            .timeout_write(Duration::from_secs(5))
            .build();
        let handle = Arc::new(Self {
            config,
            profiler,
            snippets,
            storage,
            agent,
            wake: Arc::new((Mutex::new(WakeState::default()), Condvar::new())),
            hub_reachable: AtomicBool::new(true),
        });

        let bg = Arc::clone(&handle);
        std::thread::spawn(move || bg.run_loop());
        Some(handle)
    }

    pub fn notify_activity(&self) {
        let (lock, cvar) = &*self.wake;
        if let Ok(mut st) = lock.lock() {
            st.dirty = true;
            st.last_activity = Some(Instant::now());
            cvar.notify_one();
        }
    }

    fn run_loop(self: Arc<Self>) {
        // Initial pull/push shortly after startup
        let _ = self.sync_once();
        let interval = Duration::from_secs(self.config.interval_secs);

        loop {
            let (lock, cvar) = &*self.wake;
            let mut st = match lock.lock() {
                Ok(g) => g,
                Err(_) => return,
            };
            if !st.dirty {
                let (guard, _) = cvar.wait_timeout(st, interval).unwrap();
                st = guard;
            }
            if st.dirty {
                if let Some(last) = st.last_activity {
                    let debounce = Duration::from_secs(DEBOUNCE_SECS);
                    if let Some(remaining) = debounce.checked_sub(last.elapsed()) {
                        let _ = cvar.wait_timeout(st, remaining).unwrap();
                        continue;
                    }
                }
                st.dirty = false;
                st.last_activity = None;
            }
            drop(st);

            let _ = self.sync_once();
        }
    }

    /// Runs a single bidirectional profile sync + training uplink cycle.
    pub fn sync_once(&self) -> Result<SyncStats, String> {
        let Some(base_url) = self.config.hub_url.as_deref() else {
            return Ok(SyncStats::default());
        };
        let private = self.snippets.private_values();
        let mut stats = SyncStats::default();

        // 1. Bidirectional profile sync (CRDT per-device counts)
        let last_push_ts = self.storage.get_sync_cursor("profile_push_ts").max(0) as u64;
        let last_pull_ts = self.storage.get_sync_cursor("profile_pull_ts").max(0) as u64;
        let local_entries = self.profiler.export_local_for_sync(&private, last_push_ts);
        stats.pushed_profile = local_entries.len();

        let profile_req = ProfileSyncRequest {
            device_id: self.config.device_id.clone(),
            since_server_ts: last_pull_ts,
            entries: local_entries,
        };
        let profile_url = format!("{base_url}/v1/sync/profile");
        let resp: ProfileSyncResponse = match self.post_json(&profile_url, &profile_req) {
            Ok(r) => {
                if !self.hub_reachable.swap(true, Ordering::Relaxed) {
                    println!("[SYNC] Reconnected to hub: {base_url}");
                }
                r
            }
            Err(e) => {
                if self.hub_reachable.swap(false, Ordering::Relaxed) {
                    eprintln!("[SYNC] Hub unreachable (offline mode): {e}");
                }
                return Err(e);
            }
        };

        stats.merged_profile = self.profiler.merge_remote_entries(&resp.entries, &private);
        let now_secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        self.storage.set_sync_cursor("profile_push_ts", now_secs);
        self.storage
            .set_sync_cursor("profile_pull_ts", resp.server_ts as i64);

        // 2. Training data uplink (commits + DPO preference pairs)
        let last_commit_id = self.storage.get_sync_cursor("training_commit_id");
        let last_pref_id = self.storage.get_sync_cursor("training_pref_id");
        let (commits, max_seen_commit) =
            self.storage
                .export_commits_since(last_commit_id, TRAINING_BATCH_LIMIT, &private);
        let (prefs, max_seen_pref) =
            self.storage
                .export_preferences_since(last_pref_id, TRAINING_BATCH_LIMIT, &private);

        if !commits.is_empty() || !prefs.is_empty() {
            let training_url = format!("{base_url}/v1/sync/training");
            let req = TrainingSyncRequest {
                device_id: self.config.device_id.clone(),
                commits,
                preferences: prefs,
            };
            let tr_resp: TrainingSyncResponse = self.post_json(&training_url, &req)?;
            stats.pushed_commits = tr_resp.inserted_commits;
            stats.pushed_prefs = tr_resp.inserted_prefs;
            self.storage.set_sync_cursor(
                "training_commit_id",
                max_seen_commit.max(tr_resp.accepted_commit_max_id),
            );
            self.storage.set_sync_cursor(
                "training_pref_id",
                max_seen_pref.max(tr_resp.accepted_pref_max_id),
            );
        } else {
            if max_seen_commit > last_commit_id {
                self.storage
                    .set_sync_cursor("training_commit_id", max_seen_commit);
            }
            if max_seen_pref > last_pref_id {
                self.storage
                    .set_sync_cursor("training_pref_id", max_seen_pref);
            }
        }

        if stats.merged_profile > 0 || stats.pushed_commits > 0 || stats.pushed_prefs > 0 {
            println!(
                "[SYNC] profile(push={}, merged={}) training(commits={}, prefs={})",
                stats.pushed_profile,
                stats.merged_profile,
                stats.pushed_commits,
                stats.pushed_prefs
            );
        }
        Ok(stats)
    }

    fn post_json<Req: Serialize, Resp: for<'de> Deserialize<'de>>(
        &self,
        url: &str,
        body: &Req,
    ) -> Result<Resp, String> {
        let mut req = self
            .agent
            .post(url)
            .set("Content-Type", "application/json; charset=utf-8");
        if let Some(tok) = self.config.token.as_deref() {
            req = req.set("Authorization", &format!("Bearer {tok}"));
        }
        let payload = serde_json::to_string(body).map_err(|e| e.to_string())?;
        let resp = req.send_string(&payload).map_err(|e| e.to_string())?;
        resp.into_json::<Resp>().map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::snippets::PrivateValues;
    use protocol::ContextSnapshot;
    use tempfile::tempdir;

    fn spawn_test_hub(
        storage: Arc<StructuredStorage>,
        token: Option<String>,
    ) -> (String, std::thread::JoinHandle<()>) {
        let server = Server::http("127.0.0.1:0").unwrap();
        let addr = server.server_addr().to_ip().unwrap();
        let url = format!("http://{addr}");
        let handle = std::thread::spawn(move || {
            for req in server.incoming_requests() {
                if req.url() == "/__shutdown" {
                    let _ = req.respond(Response::from_string("bye"));
                    break;
                }
                handle_hub_request(req, token.as_deref(), &storage);
            }
        });
        (url, handle)
    }

    #[test]
    fn bidirectional_profile_and_training_sync_across_mac_and_windows() {
        let dir = tempdir().unwrap();
        let hub_storage = Arc::new(StructuredStorage::open_at(dir.path().join("hub.db")).unwrap());
        let token = Some("secret-hub-token".to_string());
        let (hub_url, hub_thread) = spawn_test_hub(Arc::clone(&hub_storage), token.clone());

        // Mac device
        let mac_profiler = Arc::new(UserProfiler::load_from_with_device(
            dir.path().join("mac_profile.json"),
            "macbook".to_string(),
        ));
        let mac_snippets_path = dir.path().join("mac_snippets.json");
        std::fs::write(
            &mac_snippets_path,
            r#"{"snippets":{"めーる":["secret@example.com"]}}"#,
        )
        .unwrap();
        let mac_snippets = Arc::new(PersonalSnippets::load_from(mac_snippets_path));
        let mac_storage =
            Arc::new(StructuredStorage::open_at(dir.path().join("mac.db")).unwrap());

        // Windows device
        let win_profiler = Arc::new(UserProfiler::load_from_with_device(
            dir.path().join("win_profile.json"),
            "windows".to_string(),
        ));
        let win_snippets = Arc::new(PersonalSnippets::load_from(
            dir.path().join("win_snippets.json"),
        ));
        let win_storage =
            Arc::new(StructuredStorage::open_at(dir.path().join("win.db")).unwrap());

        let mac_sync = SyncHandle {
            config: SyncConfig {
                hub_url: Some(hub_url.clone()),
                token: token.clone(),
                device_id: "macbook".to_string(),
                interval_secs: 60,
            },
            profiler: Arc::clone(&mac_profiler),
            snippets: Arc::clone(&mac_snippets),
            storage: Arc::clone(&mac_storage),
            agent: ureq::AgentBuilder::new().build(),
            wake: Arc::new((Mutex::new(WakeState::default()), Condvar::new())),
            hub_reachable: AtomicBool::new(true),
        };
        let win_sync = SyncHandle {
            config: SyncConfig {
                hub_url: Some(hub_url.clone()),
                token: token.clone(),
                device_id: "windows".to_string(),
                interval_secs: 60,
            },
            profiler: Arc::clone(&win_profiler),
            snippets: Arc::clone(&win_snippets),
            storage: Arc::clone(&win_storage),
            agent: ureq::AgentBuilder::new().build(),
            wake: Arc::new((Mutex::new(WakeState::default()), Condvar::new())),
            hub_reachable: AtomicBool::new(true),
        };

        let ctx = ContextSnapshot {
            left_context: "衛星の".to_string(),
            app_name: Some("Code.exe".to_string()),
            window_title: Some("main.rs - Visual Studio Code".to_string()),
            local_context: String::new(),
            caret_rect: None,
        };

        // Mac learns a term + a private snippet value (which must never sync!)
        mac_profiler.record_commit(1, "tameapaka", "溜めアパカ");
        mac_profiler.record_commit(1, "me-ru", "secret@example.com");
        mac_storage
            .record_commit(
                1,
                &ctx,
                "tameapaka",
                "ためあぱか",
                "溜めアパカ",
                "space_enter",
                Some("ためアバカ"),
            )
            .unwrap();
        mac_storage
            .record_commit(
                1,
                &ctx,
                "me-ru",
                "めーる",
                "secret@example.com",
                "snippet",
                None,
            )
            .unwrap();

        // Windows learns another term
        win_profiler.record_commit(2, "insar", "InSAR");
        win_storage
            .record_commit(2, &ctx, "insar", "いんさー", "InSAR", "space_enter", None)
            .unwrap();

        // 1. Mac pushes to hub
        let mac_res = mac_sync.sync_once().unwrap();
        assert_eq!(mac_res.pushed_profile, 1); // private entry excluded
        assert_eq!(mac_res.pushed_commits, 1); // private commit excluded
        assert_eq!(mac_res.pushed_prefs, 1);

        // 2. Windows pushes its entry and receives Mac's entry
        let win_res = win_sync.sync_once().unwrap();
        assert_eq!(win_res.pushed_profile, 1);
        assert_eq!(win_res.merged_profile, 1);
        assert_eq!(win_res.pushed_commits, 1);
        assert_eq!(
            win_profiler.lookup_exact("tameapaka", &PrivateValues::default()),
            vec!["溜めアパカ"]
        );
        assert!(win_profiler
            .lookup_exact("me-ru", &PrivateValues::default())
            .is_empty());

        // 3. Mac syncs again and receives Windows' entry
        let mac_res2 = mac_sync.sync_once().unwrap();
        assert_eq!(mac_res2.merged_profile, 1);
        assert_eq!(
            mac_profiler.lookup_exact("insar", &PrivateValues::default()),
            vec!["InSAR"]
        );

        // 4. Hub's SFT/DPO export includes both Mac and Windows commits (and zero private values)
        let sft_path = dir.path().join("hub_sft.jsonl");
        let dpo_path = dir.path().join("hub_dpo.jsonl");
        assert_eq!(hub_storage.export_sft_jsonl(&sft_path).unwrap(), 2);
        assert_eq!(hub_storage.export_dpo_jsonl(&dpo_path).unwrap(), 1);
        let sft_text = std::fs::read_to_string(&sft_path).unwrap();
        assert!(sft_text.contains("溜めアパカ"));
        assert!(sft_text.contains("InSAR"));
        assert!(!sft_text.contains("secret@example.com"));

        // 5. Unauthorized request is rejected
        let bad_sync = SyncHandle {
            config: SyncConfig {
                hub_url: Some(hub_url.clone()),
                token: Some("wrong-token".to_string()),
                device_id: "intruder".to_string(),
                interval_secs: 60,
            },
            profiler: Arc::clone(&win_profiler),
            snippets: Arc::clone(&win_snippets),
            storage: Arc::clone(&win_storage),
            agent: ureq::AgentBuilder::new().build(),
            wake: Arc::new((Mutex::new(WakeState::default()), Condvar::new())),
            hub_reachable: AtomicBool::new(true),
        };
        assert!(bad_sync.sync_once().is_err());

        let _ = ureq::get(&format!("{hub_url}/__shutdown")).call();
        let _ = hub_thread.join();
    }
}
