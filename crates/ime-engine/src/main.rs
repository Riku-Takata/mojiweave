use std::path::PathBuf;
use std::sync::Arc;

#[cfg(windows)]
use protocol::PIPE_NAME as IPC_ENDPOINT;
#[cfg(unix)]
use protocol::UNIX_SOCKET_PATH as IPC_ENDPOINT;

mod candidate_ui;
mod correction;
mod diagnostics;
mod emoji;
mod lexicon;
mod ranking;
mod llm;
mod paths;
mod pipe_server;
mod profile;
mod romaji;
mod session;
mod snippets;
mod storage;
mod sync;
mod training_log;

use candidate_ui::CandidateUiHandle;
use llm::{LlmClient, LlmConfig};
use profile::UserProfiler;
use session::EngineCore;
use snippets::PersonalSnippets;
use storage::StructuredStorage;
use sync::{SyncConfig, SyncHandle};
use training_log::TrainingLogger;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let storage = Arc::new(StructuredStorage::open_default().unwrap_or_else(|e| {
        eprintln!("Failed to open SQLite database: {e}");
        std::process::exit(1);
    }));

    // CLI utilities: --stats, --export-sft [path], --export-dpo [path]
    if let Some(cmd) = args.get(1).map(|s| s.as_str()) {
        match cmd {
            "--stats" => {
                if let Err(e) = storage.print_stats() {
                    eprintln!("Error reading stats: {e}");
                    std::process::exit(1);
                }
                return;
            }
            "--export-sft" => {
                let out = args
                    .get(2)
                    .map(PathBuf::from)
                    .unwrap_or_else(|| paths::app_root_dir().join("data").join("sft_export.jsonl"));
                match storage.export_sft_jsonl(&out) {
                    Ok(n) => println!("Exported {n} SFT examples -> {}", out.display()),
                    Err(e) => {
                        eprintln!("SFT export failed: {e}");
                        std::process::exit(1);
                    }
                }
                return;
            }
            "--export-dpo" => {
                let out = args
                    .get(2)
                    .map(PathBuf::from)
                    .unwrap_or_else(|| paths::app_root_dir().join("data").join("dpo_export.jsonl"));
                match storage.export_dpo_jsonl(&out) {
                    Ok(n) => println!("Exported {n} DPO preference pairs -> {}", out.display()),
                    Err(e) => {
                        eprintln!("DPO export failed: {e}");
                        std::process::exit(1);
                    }
                }
                return;
            }
            "--report" => {
                let llm_cfg = LlmConfig::from_env();
                let sync_cfg = SyncConfig::from_env();
                print!(
                    "{}",
                    diagnostics::build_issue_report(&paths::app_root_dir(), &llm_cfg, &sync_cfg)
                );
                return;
            }
            "--sync-server" => {
                let mut bind = std::env::var("AI_IME_SYNC_BIND")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| "127.0.0.1:8082".to_string());
                let mut token = SyncConfig::from_env().token;
                let mut i = 2;
                while i < args.len() {
                    match args[i].as_str() {
                        "--bind" if i + 1 < args.len() => {
                            bind = args[i + 1].clone();
                            i += 2;
                        }
                        "--token" if i + 1 < args.len() => {
                            token = Some(args[i + 1].clone());
                            i += 2;
                        }
                        _ => i += 1,
                    }
                }
                if let Err(e) = sync::run_sync_server(&bind, token, storage) {
                    eprintln!("Sync hub server error: {e}");
                    std::process::exit(1);
                }
                return;
            }
            _ => {}
        }
    }

    diagnostics::start();
    let cfg = LlmConfig::from_env();
    let sync_cfg = SyncConfig::from_env();
    let profiler = Arc::new(UserProfiler::load_default_for_device(
        sync_cfg.device_id.clone(),
    ));
    let snippets = Arc::new(PersonalSnippets::load_default());
    let training_log = Arc::new(TrainingLogger::load_default());
    let sync_url_display = sync_cfg.hub_url.clone();
    let sync_device_display = sync_cfg.device_id.clone();
    let sync_handle = SyncHandle::spawn(
        sync_cfg,
        Arc::clone(&profiler),
        Arc::clone(&snippets),
        Arc::clone(&storage),
    );

    println!("=== MojiWeave Engine (Cross-Platform: Windows TSF / macOS InputMethodKit) ===");
    println!("  IPC Endpoint : {IPC_ENDPOINT}");
    println!("  LLM Endpoint : {}", cfg.endpoint_url);
    println!("  LLM Model    : {}", cfg.model);
    println!(
        "  Zenz Endpoint: {}",
        cfg.zenz_url.as_deref().unwrap_or("(disabled)")
    );
    println!(
        "  Sync Hub     : {} (device={})",
        sync_url_display.as_deref().unwrap_or("(disabled)"),
        sync_device_display
    );
    println!("  SQLite DB    : {}", storage.path_display());
    println!("  User Profile : {}", profiler.path_display());
    println!("  Snippets     : {}", snippets.path_display());
    println!("  LoRA Log     : {}", training_log.path_display());
    println!("  VRAM Policy  : Predictive preload on 1st keystroke, auto-release after 5m idle");

    let llm = Arc::new(LlmClient::new(cfg));
    let ui = CandidateUiHandle::spawn();
    let core = Arc::new(
        EngineCore::new(
            llm,
            profiler,
            snippets,
            training_log,
            storage,
            lexicon::Lexicon::load(),
            ui,
        )
        .with_sync(sync_handle),
    );

    println!("Waiting for IME frontend connections...");

    if let Err(err) = pipe_server::run_ipc_server(core) {
        eprintln!("Fatal IPC server error: {err}");
        std::process::exit(1);
    }
}
