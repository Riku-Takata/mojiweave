//! Synthetic, isolated keystroke probes. scripts/evaluate_quality.py scores the observations.
use super::*;
use serde_json::{json, Value};

const CASES: &str = include_str!("../../../testdata/quality.tsv");

fn cases() -> impl Iterator<Item = (&'static str, &'static str, &'static str)> {
    CASES
        .lines()
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(|line| {
            let fields: Vec<_> = line.split('\t').collect();
            assert_eq!(fields.len(), 3, "{line}");
            assert!(
                fields[1].is_ascii() && fields.iter().all(|s| !s.is_empty()),
                "{line}"
            );
            (fields[0], fields[1], fields[2])
        })
}

#[derive(Default)]
struct Report(Vec<Value>);

impl Report {
    fn observe(&mut self, group: &str, raw: &str, want: &str, actual: &str) {
        self.0
            .push(json!({"group":group,"input":raw,"expected":want,"actual":actual}));
    }

    fn save(self) {
        let path = std::env::var_os("MOJIWEAVE_QUALITY_OUTPUT")
            .expect("run via scripts/evaluate_quality.py");
        fs::write(path, serde_json::to_vec_pretty(&self.0).unwrap()).unwrap();
    }
}

fn preview_engine() -> (TempDir, EngineCore, tiny_http::Server) {
    let (dir, mut core, server) = offline_core();
    core.live_convert_enabled = true;
    let mut lexicon = Lexicon::from_data("こんにちは\tword\t今日は\n".into());
    lexicon.load_preview("きょう\t今日\nこんにち\t今日\nじどう\t自動\nじどうほかん\t自動補完\nもじ\t文字\nにゅうりょく\t入力\n");
    core.lexicon = Arc::new(lexicon);
    (dir, core, server)
}

#[test]
fn composition_updates_on_each_keystroke() {
    let (_dir, core, _server) = preview_engine();
    let steps = include_str!("../../../testdata/composition.tsv");
    assert_eq!(steps.lines().count(), 10);
    for step in steps.lines() {
        let (key, want) = step.split_once('\t').unwrap();
        let ch = key.parse::<char>().unwrap();
        let response = core.handle(EngineRequest::KeyDown {
            session_id: 1,
            vkey: ch.to_ascii_uppercase() as u16,
            ch: Some(ch),
            shift: false,
            ctrl: false,
            alt: false,
            context: ContextSnapshot::default(),
        });
        assert_eq!(display(response), want, "after {ch}");
    }
    assert_eq!(display(send_vk(&core, 1, VK_BACK)), "じどうほか");
    assert_eq!(commit(&core, 1), "じどうほか");
}

fn shown(core: &EngineCore, id: u64) -> String {
    core.sessions.lock().unwrap()[&id].last_displayed.clone()
}

fn commit(core: &EngineCore, id: u64) -> String {
    let EngineResponse::Commit { text } = send_vk(core, id, VK_RETURN) else {
        panic!("expected commit for session {id}")
    };
    text
}

#[test]
#[ignore = "run with scripts/evaluate_quality.py"]
fn offline() {
    let mut report = Report::default();
    let (_dir, core, server) = preview_engine();
    let mut id = 0;
    // Check the Latin token independently of kanji choice on either side.
    let terms = "OS os IME ime GPU gpu API api URL SQL ID UI AI PC USB HTTP HTTPS
        WiFi iOS macOS Windows GitHub TypeScript OpenAI ChatGPT Python Google Rust
        Excel Docker JavaScript Linux lol www w LOL GPT4 USB-C";
    for term in terms.split_ascii_whitespace() {
        let (group, expected) = match term {
            "os" | "ime" | "gpu" | "api" => ("acronym", term.to_ascii_uppercase()),
            "lol" | "www" | "w" => ("slang", term.to_owned()),
            _ if term.bytes().all(|c| c.is_ascii_uppercase()) => ("uppercase", term.to_owned()),
            _ => ("mixed", term.to_owned()),
        };
        for prefix in ["", "kyouha", "kyouha,"] {
            for tail in ["de", "wo", "no", "ni", "demojiwonyuuryokusuru"] {
                id += 1;
                let raw = format!("{prefix}{term}{tail}");
                send_str(&core, id, &raw);
                report.observe(group, &raw, &expected, &shown(&core, id));
            }
        }
    }
    for n in [
        1, 2, 3, 8, 15, 31, 35, 36, 37, 69, 70, 71, 72, 73, 74, 90, 143, 144, 145, 180,
    ] {
        for (mid, expected) in [
            ("OS", "OS"),
            ("AI", "AI"),
            ("GPU", "GPU"),
            ("API", "API"),
            ("", ""),
            ("kya", "きゃ"),
            ("nno", "んお"),
            ("tta", "った"),
            ("nn", "ん"),
            ("kki", "っき"),
            ("!", "！"),
            (",", "、"),
        ] {
            id += 1;
            let raw = format!("{}{mid}kikikiki", "ka".repeat(n));
            send_str(&core, id, &raw);
            report.observe(
                "length",
                &raw,
                &format!("{}{expected}きききき", "か".repeat(n)),
                &shown(&core, id),
            );
        }
    }
    assert!(server.try_recv().unwrap().is_none());
    for (group, raw, want) in cases().filter(|c| c.0 != "model") {
        // Commits update the profile immediately. Never share it between cases.
        let (_dir, engine, server) = preview_engine();
        send_str(&engine, 1, raw);
        let text = match group {
            "preview" => shown(&engine, 1),
            "literal" => commit(&engine, 1),
            "shift_space" => {
                send_str(&engine, 1, " ");
                // Include a following character to make whitespace visible in TSV.
                send_str(&engine, 1, "x");
                commit(&engine, 1)
            }
            "backspace" => display(send_vk(&engine, 1, VK_BACK)),
            "retype" => {
                send_vk(&engine, 1, VK_BACK);
                send_str(&engine, 1, "ma");
                commit(&engine, 1)
            }
            _ => panic!("unknown quality case: {group}"),
        };
        report.observe(group, raw, want, &text);
        assert!(server.try_recv().unwrap().is_none());
    }

    // A plausible but incorrect suffix arrives after typing, before Space.
    for raw in ["kanji", "kyouhaOSdemojiwonyuuryokusuru"] {
        let (_dir, engine, server) = preview_engine();
        send_str(&engine, 1, raw);
        let before = shown(&engine, 1);
        cache_piece(&engine, "kanji", "漢字");
        cache_piece(&engine, "kyouha", "今日は");
        // Seed both the old unsplit reading and the new segment. Cancellation
        // must restore the preedit even when the new segment is also wrong.
        cache_piece(&engine, "demojiwonyuuryokusuru", "絵文字を入力する");
        cache_piece(&engine, "mojiwonyuuryokusuru", "文字を入力する");
        let converted = display(send_vk(&engine, 1, VK_SPACE));
        if raw.starts_with("kyouha") {
            assert_eq!(converted, "今日はOSで文字を入力する");
        }
        let restored = display(send_vk(&engine, 1, VK_ESCAPE));
        report.observe("escape", raw, &before, &restored);
        report.observe("cancel_commit", raw, &before, &commit(&engine, 1));
        assert!(server.try_recv().unwrap().is_none());
    }
    report.save();
}

#[test]
#[ignore = "opt in to synthetic requests on loopback with --models"]
fn models() {
    assert!(
        std::env::var_os("MOJIWEAVE_QUALITY_OUTPUT").is_some(),
        "use scripts/evaluate_quality.py --models to opt in"
    );
    let (_dir, engine) = loopback_core();
    let mut report = Report::default();
    let ctx = ContextSnapshot::default();
    engine.llm.preload_now();
    engine
        .llm
        .convert_zenz("quality", &ctx, "カナ")
        .expect("zenz unavailable");
    for (raw, left, want) in [
        ("demojiwonyuuryokusuru", "", "で文字を入力する"),
        ("demojiwonyuuryokusuru", "今日はOS", "で文字を入力する"),
        ("mojiwonyuuryokusuru", "今日はOSで", "文字を入力する"),
    ] {
        let context = ContextSnapshot {
            left_context: left.into(),
            ..Default::default()
        };
        let (reply, _) = engine
            .llm
            .convert_segmented("quality", &context, raw, &romaji_to_hiragana(raw), "")
            .expect("Ollama unavailable");
        report.observe(
            "context",
            &format!("{left}/{raw}"),
            want,
            &reply.clauses.concat(),
        );
    }
    for (i, (_, raw, want)) in cases().filter(|c| c.0 == "model").enumerate() {
        let id = i as u64 + 1;
        let mut trace = Vec::new();
        for ch in raw.chars() {
            send_str(&engine, id, &ch.to_string());
            trace.push(shown(&engine, id));
            std::thread::sleep(Duration::from_millis(90));
        }
        report.observe("live", raw, want, &shown(&engine, id));
        report.0.last_mut().unwrap()["trace"] = json!(trace);
        std::thread::sleep(Duration::from_millis(500));
        report.observe("space", raw, want, &display(send_vk(&engine, id, VK_SPACE)));
        engine.handle(EngineRequest::Reset { session_id: id });
    }
    report.save();
}

#[test]
#[ignore = "scripts/benchmark_ime.py supplies the public cases and dictionaries"]
fn public_replay() {
    let path = |key| std::path::PathBuf::from(std::env::var_os(key).unwrap());
    let data = path("MW_BENCH_DATA");
    let mut lex = Lexicon::from_data(fs::read_to_string(data.join("lexicon.tsv")).unwrap());
    lex.load_preview(&fs::read_to_string(data.join("preview.tsv")).unwrap());
    lex.load_sentence_index(&data.join("sentence.tsv"));
    let mode = std::env::var("MW_BENCH_MODE").unwrap();
    let models = mode == "loopback";
    let verify_commit = std::env::var("MW_BENCH_VERIFY_COMMIT").as_deref() == Ok("1");
    let live_replay = mode == "context-live";
    let contextual = mode == "context" || live_replay;
    let (_dir, mut core, _server) = if contextual {
        let config_path = std::env::var("MW_BENCH_CONFIG").unwrap_or_default();
        let mut config = LlmConfig {
            endpoint_url: "http://127.0.0.1:11434/api/chat".into(),
            model: std::env::var("MW_BENCH_MODEL").unwrap(),
            zenz_url: None,
            api_key: None,
            timeout_ms: 8000,
        };
        if !config_path.is_empty() {
            let settings: Value = serde_json::from_slice(&fs::read(&config_path).unwrap()).unwrap();
            config.endpoint_url = settings["llm_url"].as_str().unwrap().to_owned();
            config.zenz_url = Some(settings["zenz_url"].as_str().unwrap().to_owned());
            config.api_key = settings["api_key"]
                .as_str()
                .filter(|key| !key.is_empty())
                .map(str::to_owned);
            config.timeout_ms = settings["timeout_ms"].as_u64().unwrap_or(8000);
        }
        let (dir, core) = isolated_core(config, r#"{"snippets":{}}"#);
        if !config_path.is_empty() {
            core.llm
                .convert_zenz("quality", &ContextSnapshot::default(), "カナ")
                .expect("Zenz unavailable");
        }
        core.llm.preload_now();
        core.llm
            .convert_in_context("駅で待った。", "ともだちがきた", &["友達が来た".into()])
            .expect("Ollama unavailable");
        (dir, core, None)
    } else if models {
        let (dir, core) = loopback_core();
        core.llm.preload_now();
        let ctx = ContextSnapshot::default();
        core.llm
            .convert_zenz("quality", &ctx, "カナ")
            .expect("zenz unavailable");
        core.llm
            .convert_segmented("quality", &ctx, "kana", "かな", "")
            .expect("Ollama unavailable");
        (dir, core, None)
    } else {
        let (dir, core, server) = offline_core();
        // Exercise normal no-model fallback without blocking on a mock HTTP timeout.
        core.interactive_count.store(8, Ordering::Relaxed);
        (dir, core, Some(server))
    };
    core.live_convert_enabled = true;
    core.lexicon = Arc::new(lex);
    let mut rows = Vec::new();
    for (i, line) in fs::read_to_string(path("MW_BENCH_KEYS"))
        .unwrap()
        .lines()
        .enumerate()
    {
        let (raw, left) = line.split_once('\t').unwrap();
        let id = i as u64 + 1;
        if contextual && !live_replay {
            // Isolate Space inference from speculative requests during typing.
            core.interactive_count.store(8, Ordering::Relaxed);
        }
        let key = |vkey, ch| {
            core.handle(EngineRequest::KeyDown {
                session_id: id,
                vkey,
                ch,
                shift: false,
                ctrl: false,
                alt: false,
                context: ContextSnapshot {
                    left_context: if vkey == VK_SPACE {
                        left.to_owned()
                    } else {
                        String::new()
                    },
                    local_context: left.to_owned(),
                    ..Default::default()
                },
            })
        };
        let mut times = Vec::new();
        let mut empty_updates = 0;
        for ch in raw.chars() {
            let now = Instant::now();
            key(ch.to_ascii_uppercase() as u16, Some(ch));
            times.push(now.elapsed().as_micros());
            if shown(&core, id).is_empty() {
                empty_updates += 1;
            }
            if models || live_replay {
                std::thread::sleep(Duration::from_millis(90));
            }
        }
        let live = shown(&core, id);
        if models {
            std::thread::sleep(Duration::from_millis(360));
        }
        let now = Instant::now();
        if contextual && !live_replay {
            core.interactive_count.store(0, Ordering::Relaxed);
        }
        super::super::convert::CONTEXT_TIMING.set(None);
        super::super::convert::SENTENCE_REVIEW.set(None);
        super::super::convert::BEFORE_NAME_REPAIR.set(None);
        super::super::convert::BEFORE_RANKING.set(None);
        let space = match key(VK_SPACE, None) {
            EngineResponse::UpdateComposition { display_text, .. } => display_text,
            _ => String::new(),
        };
        let elapsed = now.elapsed().as_micros();
        let mut choices = vec![space.clone()];
        let mut model_result = false;
        let clause_count;
        {
            let sessions = core.sessions.lock().unwrap();
            let clauses = &sessions[&id].clauses;
            clause_count = clauses.len();
            if let [one] = clauses.as_slice() {
                model_result = contextual && one.candidates.first()
                    .is_some_and(|c| c.label == CandidateKind::AiBest);
                choices = one
                    .candidates
                    .iter()
                    .take(5)
                    .map(|c| c.text.clone())
                    .collect();
            }
        }
        if contextual {
            while core.interactive_count.load(Ordering::Relaxed) > 0 {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        rows.push(json!({
            "model_result": model_result,
            "clause_count": clause_count,
            "context_timing": super::super::convert::CONTEXT_TIMING.take(),
            "sentence_review": super::super::convert::SENTENCE_REVIEW.take(),
            "before_name_repair": super::super::convert::BEFORE_NAME_REPAIR.take(),
            "before_ranking": super::super::convert::BEFORE_RANKING.take(),
            "live": live,
            "space": space,
            "choices": choices,
            "key_us": times,
            "empty": empty_updates,
            "space_us": elapsed,
        }));
        if !verify_commit {
            core.handle(EngineRequest::Reset { session_id: id });
        }
    }
    // Keep the original sessions until all conversions finish. Committing earlier
    // would teach the temporary profile spellings from preceding public cases.
    if verify_commit {
        for (i, row) in rows.iter_mut().enumerate() {
            let id = i as u64 + 1;
            row["commit"] = json!(commit(&core, id));
            core.handle(EngineRequest::Reset { session_id: id });
        }
        core.persistence.flush();
    }
    fs::write(path("MW_BENCH_RESULTS"), serde_json::to_vec(&rows).unwrap()).unwrap();
}

fn loopback_core() -> (TempDir, EngineCore) {
    let config = LlmConfig {
        endpoint_url: "http://127.0.0.1:11434/api/chat".into(),
        model: "gemma4:12b".into(),
        zenz_url: Some("http://127.0.0.1:8081/v1/completions".into()),
        api_key: None,
        timeout_ms: 8000,
    };
    let (dir, mut engine) = isolated_core(config, r#"{"snippets":{}}"#);
    engine.live_convert_enabled = true;
    (dir, engine)
}
