use std::path::PathBuf;
use std::sync::Arc;

#[cfg(windows)]
use protocol::PIPE_NAME as IPC_ENDPOINT;
#[cfg(unix)]
use protocol::UNIX_SOCKET_PATH as IPC_ENDPOINT;

mod candidate_ui;
mod diagnostics;
mod emoji;
mod lexicon;
mod llm;
mod paths;
mod pipe_server;
mod profile;
mod romaji;
mod session;
mod snippets;
mod storage;
mod training_log;

use candidate_ui::CandidateUiHandle;
use llm::{LlmClient, LlmConfig};
use profile::UserProfiler;
use session::EngineCore;
use snippets::PersonalSnippets;
use storage::StructuredStorage;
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
            _ => {}
        }
    }

    diagnostics::start();
    let cfg = LlmConfig::from_env();
    let profiler = Arc::new(UserProfiler::load_default());
    let snippets = Arc::new(PersonalSnippets::load_default());
    let training_log = Arc::new(TrainingLogger::load_default());

    println!("=== MojiWeave Engine (Cross-Platform: Windows TSF / macOS InputMethodKit) ===");
    println!("  IPC Endpoint : {IPC_ENDPOINT}");
    println!("  LLM Endpoint : {}", cfg.endpoint_url);
    println!("  LLM Model    : {}", cfg.model);
    println!(
        "  Zenz Endpoint: {}",
        cfg.zenz_url.as_deref().unwrap_or("(disabled)")
    );
    println!("  SQLite DB    : {}", storage.path_display());
    println!("  User Profile : {}", profiler.path_display());
    println!("  Snippets     : {}", snippets.path_display());
    println!("  LoRA Log     : {}", training_log.path_display());
    println!("  VRAM Policy  : Predictive preload on 1st keystroke, auto-release after 5m idle");

    let llm = Arc::new(LlmClient::new(cfg));
    let ui = CandidateUiHandle::spawn();
    let core = Arc::new(EngineCore::new(
        llm,
        profiler,
        snippets,
        training_log,
        storage,
        lexicon::Lexicon::load(),
        ui,
    ));

    println!("Waiting for IME frontend connections...");

    if let Err(err) = pipe_server::run_ipc_server(core) {
        eprintln!("Fatal IPC server error: {err}");
        std::process::exit(1);
    }
}
