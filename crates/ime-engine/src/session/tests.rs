use std::time::{Duration, Instant};

use protocol::CaretRect;

use super::state::{split_punctuation, ClauseState, LiveCacheEntry};
use super::*;
use crate::llm::LlmConfig;
use crate::romaji::{hiragana_to_katakana, romaji_to_hiragana};
use std::fs;
use tempfile::TempDir;

fn isolated_core(config: LlmConfig, snippets: &str) -> (TempDir, EngineCore) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    fs::write(path.join("snippets.json"), snippets).unwrap();
    let core = EngineCore::new(
        Arc::new(LlmClient::new(config)),
        Arc::new(UserProfiler::load_from(path.join("profile.json"))),
        Arc::new(PersonalSnippets::load_from(path.join("snippets.json"))),
        Arc::new(TrainingLogger::new(path.join("train.jsonl"))),
        Arc::new(StructuredStorage::open_at(path.join("test.db")).unwrap()),
        Lexicon::default(),
        CandidateUiHandle::spawn(),
    );
    (dir, core)
}

const PRIVATE: &str = "test-only@example.invalid";

fn offline_core() -> (TempDir, EngineCore, tiny_http::Server) {
    mock_core(false)
}

fn mock_core(live: bool) -> (TempDir, EngineCore, tiny_http::Server) {
    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let config = LlmConfig {
        endpoint_url: format!("http://{}/api/chat", server.server_addr()),
        model: "test".into(),
        zenz_url: live.then(|| format!("http://{}/zenz", server.server_addr())),
        api_key: None,
        timeout_ms: 2000,
    };
    let snippets = serde_json::json!({"snippets": {"めーる": [PRIVATE], "egao": ["😀"]}});
    let (dir, mut core) = isolated_core(config, &snippets.to_string());
    // Disable background network activity. Only explicit conversions contact the mock.
    core.live_convert_enabled = live;
    assert!(core.llm.try_claim_preload());
    (dir, core, server)
}

fn send_str(core: &EngineCore, sid: u64, s: &str) {
    for ch in s.chars() {
        let vk = ch.to_ascii_uppercase() as u16;
        core.handle(EngineRequest::KeyDown {
            session_id: sid,
            vkey: vk,
            ch: (ch != ' ').then_some(ch),
            shift: ch == ' ',
            ctrl: false,
            alt: false,
            context: ContextSnapshot::default(),
        });
    }
}

fn send_vk(core: &EngineCore, sid: u64, vkey: u16) -> EngineResponse {
    core.handle(EngineRequest::KeyDown {
        session_id: sid,
        vkey,
        ch: None,
        shift: false,
        ctrl: false,
        alt: false,
        context: ContextSnapshot::default(),
    })
}

#[test]
fn space_reuses_prefetch_with_preceding_text() {
    let (_dir, core, server) = offline_core();
    let raw = "kyouhaiitenkidesu";
    send_str(&core, 1, raw);
    let context = ContextSnapshot {
        left_context: "昨日は雨でした。".into(),
        ..ContextSnapshot::default()
    };
    let key = EngineCore::cache_key(&ContextSnapshot::default(), raw);
    core.conversion_cache
        .lock()
        .unwrap()
        .insert(key, (vec!["今日は".into(), "いい天気です".into()], vec![]));
    let response = core.handle(EngineRequest::KeyDown {
        session_id: 1,
        vkey: VK_SPACE,
        ch: None,
        shift: false,
        ctrl: false,
        alt: false,
        context,
    });
    assert_eq!(display(response), "今日はいい天気です");
    assert!(server.try_recv().unwrap().is_none());
}

#[test]
fn space_keeps_live_conversion_when_both_services_time_out() {
    let (_dir, core, server) = mock_core(true);
    let raw = "kyouhaiitenkidesu";
    let converted = "今日はいい天気です";
    let mut state = SessionState::default();
    state.raw_buffer = raw.into();
    state.live_gen = 1;
    core.sessions.lock().unwrap().insert(1, state);
    core.live_cache.lock().unwrap().insert(
        1,
        LiveCacheEntry {
            raw_prefix: raw.into(),
            converted_prefix: converted.into(),
            generation: 1,
        },
    );
    let response = send_vk(&core, 1, VK_SPACE);
    assert_eq!(display(response), converted);
    assert!(server.try_recv().unwrap().is_some());
    assert!(server.try_recv().unwrap().is_some());
}

#[test]
fn english_fallback_preserves_preview_without_partial_kana() {
    let (_dir, core, _server) = offline_core();
    let context = ContextSnapshot::default();
    for (raw, expected) in [
        ("Classno", "Classの"),
        ("creative", "creative"),
        ("Slackde", "Slackで"),
        ("Discordde", "Discordで"),
        ("PCno", "PCの"),
    ] {
        core.conversion_cache
            .lock()
            .unwrap()
            .insert(EngineCore::cache_key(&context, raw), (vec![], vec![]));
        let clauses = core.build_initial_clauses(&context, raw, false, None);
        let candidates = &clauses[0].candidates;
        assert_eq!(candidates[0].text, expected, "{raw}");
        assert!(candidates.iter().any(|c| c.text == raw));
        let hira = romaji_to_hiragana(raw);
        let kata = hiragana_to_katakana(&hira);
        assert!(candidates
            .iter()
            .all(|c| c.text == expected || (c.text != hira && c.text != kata)));
    }
}

#[test]
fn punctuation_conversion_is_local_and_commits_before_next_symbol() {
    let (_dir, core, server) = offline_core();
    for (raw, wide, emoji) in [
        ("!", "！", "❗"),
        ("!!", "！！", "‼️"),
        ("?", "？", "❓"),
        ("!?", "！？", "⁉️"),
    ] {
        send_str(&core, 1, raw);
        assert_eq!(display(send_vk(&core, 1, VK_SPACE)), wide);
        let response = core.handle(EngineRequest::KeyDown {
            session_id: 1,
            vkey: 0x31,
            ch: Some('!'),
            shift: true,
            ctrl: false,
            alt: false,
            context: ContextSnapshot::default(),
        });
        assert!(
            matches!(response, EngineResponse::CommitAndStart { commit_text, next_display_text }
            if commit_text == wide && next_display_text == "！")
        );
        send_vk(&core, 1, VK_RETURN);
        let clauses =
            core.build_initial_clauses(&ContextSnapshot::default(), wide, false, None);
        assert_eq!(clauses[0].candidates[1].text, raw);
        assert_eq!(clauses[0].candidates[2].text, emoji);
    }
    assert!(server.try_recv().unwrap().is_none());
}

#[test]
fn model_results_preserve_exact_trailing_punctuation() {
    for (raw, suffix) in [
        ("arigatou!", "！"),
        ("sugoi!!", "！！"),
        ("OK!", "！"),
        ("test!?", "！？"),
    ] {
        let kana = romaji_to_hiragana(raw);
        assert_eq!(split_punctuation(&kana).1, suffix);
        let mut clauses = vec!["前".into(), "後?".into(), "！".into()];
        let mut extras = vec!["候補".into()];
        EngineCore::restore_model_suffix(&mut clauses, &mut extras, suffix);
        assert_eq!(clauses.concat(), format!("前後{suffix}"));
        assert_eq!(extras[0], format!("候補{suffix}"));
        assert!(EngineCore::is_complete_live_result(
            &kana,
            &clauses.concat()
        ));
        assert!(!EngineCore::is_complete_live_result(&kana, "前後"));
        assert!(!EngineCore::is_complete_live_result(
            &kana,
            &format!("前後！{suffix}")
        ));
    }
}

#[test]
fn learned_english_survives_space_conversion() {
    let (_dir, core, server) = mock_core(true);
    for _ in 0..2 {
        core.profiler.record_commit(1, "issue", "Issue");
        core.profiler.record_commit(1, "gmail", "Gmail");
    }
    let worker = std::thread::spawn(move || {
        let mut models = 0;
        for text in [
            "調査して",
            "にできるなら",
            "に返信が来ているので確認してください",
            "に返信が来ているので確認してください",
        ] {
            let req = loop {
                let req = server
                    .recv_timeout(Duration::from_secs(2))
                    .unwrap()
                    .unwrap();
                if req.url() != "/api/chat" {
                    break req;
                }
                models += 1;
                req.respond(tiny_http::Response::from_string(
                    r#"{"message":{"content":"誤変換|です"}}"#,
                ))
                .unwrap();
            };
            assert_eq!(req.url(), "/zenz");
            req.respond(tiny_http::Response::from_string(
                serde_json::json!({"choices":[{"text":text}]}).to_string(),
            ))
            .unwrap();
        }
        assert_eq!(models, 2);
    });
    let context = ContextSnapshot::default();
    for (raw, expected) in [
        ("chousasiteissuenidekirunara", "調査してIssueにできるなら"),
        (
            "gmailnihennshingakiteirunodekakuninnshitekudasai.",
            "Gmailに返信が来ているので確認してください。",
        ),
    ] {
        let clauses = core.build_initial_clauses(&context, raw, false, None);
        assert_eq!(clauses[0].current_text(), expected);
    }
    let raw = "gmailnihennshingakiteirunodekakuninnshitekudasai.";
    core.maybe_spawn_live_convert(1, raw, 1, &context);
    let deadline = Instant::now() + Duration::from_secs(2);
    while core.live_cache.lock().unwrap().get(&1).is_none() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        core.render_live_display(1, raw, 1, &context),
        "Gmailに返信が来ているので確認してください。"
    );
    worker.join().unwrap();
}

#[test]
fn learned_english_reuses_segmented_prefetch() {
    let (_dir, core, server) = mock_core(true);
    for _ in 0..2 {
        core.profiler.record_commit(1, "gmail", "Gmail");
    }
    let raw = "gmailnihennshingakiteirunodekakuninnshitekudasai.";
    let context = ContextSnapshot::default();
    core.conversion_cache.lock().unwrap().insert(
        EngineCore::cache_key(&context, raw),
        (
            vec![
                "Gmailに".into(),
                "返信が来ているので".into(),
                "確認してください。".into(),
            ],
            vec![],
        ),
    );
    let clauses = core.build_initial_clauses(&context, raw, false, None);
    assert_eq!(clauses.len(), 3);
    assert_eq!(clauses[0].current_text(), "Gmailに");
    assert!(server.try_recv().unwrap().is_none());
}

#[test]
fn fast_zenz_does_not_preempt_segmented_sentence() {
    let (_dir, core, server) = mock_core(true);
    let worker = std::thread::spawn(move || {
        let mut model = None;
        for _ in 0..2 {
            let req = server
                .recv_timeout(Duration::from_secs(2))
                .unwrap()
                .unwrap();
            if req.url() == "/zenz" {
                req.respond(tiny_http::Response::from_string(
                    r#"{"choices":[{"text":"今日は晴れ"}]}"#,
                ))
                .unwrap();
            } else {
                model = Some(req);
            }
        }
        std::thread::sleep(Duration::from_millis(400));
        model
            .unwrap()
            .respond(tiny_http::Response::from_string(
                r#"{"message":{"content":"今日は|晴れ"}}"#,
            ))
            .unwrap();
    });
    let clauses =
        core.build_initial_clauses(&ContextSnapshot::default(), "kyouhahare", false, None);
    worker.join().unwrap();
    assert_eq!(clauses.len(), 2);
}

#[test]
fn uppercase_live_prefix_keeps_tail() {
    let (_dir, mut core, _) = offline_core();
    core.live_convert_enabled = true;
    core.live_cache.lock().unwrap().insert(
        1,
        LiveCacheEntry {
            raw_prefix: "PCdeha".into(),
            converted_prefix: "PCでは".into(),
            generation: 1,
        },
    );
    assert_eq!(
        core.render_live_display(1, "PCdehakorewo", 1, &ContextSnapshot::default()),
        "PCではこれを"
    );
}

#[test]
fn mixed_ascii_waits_for_slow_segmented_conversion() {
    let (_dir, core, server) = mock_core(true);
    let worker = std::thread::spawn(move || {
        let req = server
            .recv_timeout(Duration::from_secs(2))
            .unwrap()
            .unwrap();
        assert_eq!(req.url(), "/api/chat");
        std::thread::sleep(Duration::from_millis(450));
        req.respond(tiny_http::Response::from_string(
            r#"{"message":{"content":"Gmailに|返信が|来ているので|確認してください。"}}"#,
        ))
        .unwrap();
    });
    let clauses = core.build_initial_clauses(
        &ContextSnapshot::default(),
        "gmailnihennshingakiteirunodekakuninnshitekudasai.",
        false,
        None,
    );
    worker.join().unwrap();
    assert_eq!(
        clauses
            .iter()
            .map(ClauseState::current_text)
            .collect::<Vec<_>>(),
        ["Gmailに", "返信が", "来ているので", "確認してください。"]
    );
}

#[test]
fn mixed_ascii_live_converts_only_japanese_tail() {
    let (_dir, core, server) = mock_core(true);
    let raw = "gmailnihennshinga";
    let context = ContextSnapshot::default();
    core.maybe_spawn_live_convert(1, raw, 1, &context);
    let mut req = server
        .recv_timeout(Duration::from_secs(2))
        .unwrap()
        .unwrap();
    assert_eq!(req.url(), "/zenz");
    let body: serde_json::Value = serde_json::from_reader(req.as_reader()).unwrap();
    assert_eq!(body["prompt"], "\u{EE00}ニヘンシンガ\u{EE01}");
    req.respond(tiny_http::Response::from_string(
        r#"{"choices":[{"text":"に返信が"}]}"#,
    ))
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    while core.live_cache.lock().unwrap().get(&1).is_none() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        core.render_live_display(1, raw, 1, &context),
        "gまいlに返信が"
    );
}

#[test]
fn live_zenz_receives_only_filtered_left_context() {
    let (_dir, core, server) = mock_core(true);
    for (sid, left, expected) in [(1, "昨日", "昨日"), (2, PRIVATE, "")] {
        send_str(&core, sid, "kyouh");
        core.handle(EngineRequest::KeyDown {
            session_id: sid,
            vkey: 65,
            ch: Some('a'),
            shift: false,
            ctrl: false,
            alt: false,
            context: ContextSnapshot {
                left_context: left.into(),
                ..ContextSnapshot::default()
            },
        });
        let mut req = server
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap()
            .unwrap();
        assert_eq!(req.url(), "/zenz");
        let body: serde_json::Value = serde_json::from_reader(req.as_reader()).unwrap();
        req.respond(tiny_http::Response::from_string(
            r#"{"choices":[{"text":"今日は"}]}"#,
        ))
        .unwrap();
        let prompt = body["prompt"].as_str().unwrap();
        assert!(!prompt.contains(PRIVATE));
        assert_eq!(
            prompt
                .split('\u{EE00}')
                .next()
                .unwrap()
                .trim_start_matches('\u{EE02}'),
            expected
        );
    }
}

#[test]
fn live_display_uses_active_learned_english_at_particle_boundaries() {
    let (_dir, core, _server) = offline_core();
    let render = |raw| core.render_live_display(1, raw, 1, &ContextSnapshot::default());
    core.profiler.record_commit(1, "issue", "Issue");
    assert_eq!(render("issue"), "いっすえ");
    core.profiler.record_commit(1, "issue", "Issue");
    assert_eq!(render("issue"), "Issue");
    assert_eq!(render("issuewo"), "Issueを");
    assert_eq!(render("issuewodasu"), "Issueをだす");
    assert_eq!(
        render("chousasiteissuenidekirunara"),
        "ちょうさしてIssueにできるなら"
    );
    assert_eq!(render("kissueni"), "きっすえに");
    assert_eq!(render("issueka"), "いっすえか");
    assert!(core.profiler.delete_entry("issue", "Issue"));
    assert_eq!(render("issuewo"), "いっすえを");
}

#[test]
fn live_display_preserves_continuous_input_after_converted_prefix() {
    let (_dir, mut core, _server) = offline_core();
    core.live_convert_enabled = true;
    let ctx = ContextSnapshot::default();
    let raw = "kyouha";
    let predicted = "今日はいい";
    assert!(!EngineCore::is_complete_live_result("きょうは", predicted));
    core.conversion_cache.lock().unwrap().insert(
        EngineCore::cache_key(&ctx, raw),
        (vec![predicted.into()], vec![]),
    );
    assert_eq!(core.render_live_display(1, raw, 1, &ctx), "きょうは");

    core.live_cache.lock().unwrap().insert(
        1,
        LiveCacheEntry {
            raw_prefix: raw.into(),
            converted_prefix: "今日は".into(),
            generation: 1,
        },
    );
    assert_eq!(
        core.render_live_display(1, "kyouhaii", 1, &ctx),
        "今日はいい"
    );
    assert_eq!(
        core.render_live_display(1, "kyouhaiikt", 1, &ctx),
        "今日はいいkt"
    );
}

#[test]
fn live_display_prefers_matching_prefetch_and_preserves_guards() {
    let (_dir, mut core, _server) = offline_core();
    core.live_convert_enabled = true;
    let ctx = ContextSnapshot::default();
    let raw = "kyouhaiitenkidesu";
    core.live_cache.lock().unwrap().insert(
        1,
        LiveCacheEntry {
            raw_prefix: raw.into(),
            converted_prefix: "今日はいい天気です".into(),
            generation: 1,
        },
    );
    let insert = |input: &str, segments: Vec<String>| {
        core.conversion_cache
            .lock()
            .unwrap()
            .insert(EngineCore::cache_key(&ctx, input), (segments, vec![]));
    };
    let render = |input: &str| core.render_live_display(1, input, 1, &ctx);
    insert(raw, vec!["今日は".into(), "良い天気です".into()]);
    assert_eq!(render(raw), "今日は良い天気です");
    assert_eq!(render("kyouha"), "きょうは");
    insert(raw, vec!["今".into()]);
    assert_eq!(render(raw), "今日はいい天気です");
    insert("docker", vec!["変換".into()]);
    assert_eq!(render("docker"), "docker");
}

#[test]
fn shift_space_handles_fullwidth_and_raw_space() {
    let (_dir, core, _server) = offline_core();

    // 1. Empty buffer + Shift+Space -> Full-width space (　)
    let r_fw = core.handle(EngineRequest::KeyDown {
        session_id: 900,
        vkey: VK_SPACE,
        ch: None,
        shift: true,
        ctrl: false,
        alt: false,
        context: ContextSnapshot::default(),
    });
    assert!(matches!(r_fw, EngineResponse::Commit { ref text } if text == "\u{3000}"));

    // 2. Empty buffer + plain Space -> PassThrough (half-width space)
    let r_hw = core.handle(EngineRequest::KeyDown {
        session_id: 900,
        vkey: VK_SPACE,
        ch: None,
        shift: false,
        ctrl: false,
        alt: false,
        context: ContextSnapshot::default(),
    });
    assert!(matches!(r_hw, EngineResponse::PassThrough));

    // 3. Typing "docker" + Shift+Space -> "docker " without triggering AI conversion
    send_str(&core, 900, "docker");
    let r_raw = core.handle(EngineRequest::KeyDown {
        session_id: 900,
        vkey: VK_SPACE,
        ch: None,
        shift: true,
        ctrl: false,
        alt: false,
        context: ContextSnapshot::default(),
    });
    assert!(
        matches!(r_raw, EngineResponse::UpdateComposition { ref display_text, .. } if display_text == "docker ")
    );
}

fn display(response: EngineResponse) -> String {
    match response {
        EngineResponse::UpdateComposition { display_text, .. } => display_text,
        other => panic!("expected composition, got {other:?}"),
    }
}

#[test]
fn escape_backspace_and_focus_are_session_local() {
    let (_dir, core, _server) = offline_core();
    send_str(&core, 1, "kana");
    send_str(&core, 2, "egao");
    assert_eq!(display(send_vk(&core, 1, VK_BACK)), "か");
    assert_eq!(display(send_vk(&core, 2, VK_SPACE)), "😀");
    assert_eq!(display(send_vk(&core, 2, VK_ESCAPE)), "えがお");
    assert!(matches!(
        send_vk(&core, 2, VK_ESCAPE),
        EngineResponse::Cancel
    ));
    assert!(matches!(
        send_vk(&core, 2, VK_RETURN),
        EngineResponse::PassThrough
    ));
    assert!(
        matches!(send_vk(&core, 1, VK_RETURN), EngineResponse::Commit { text } if text == "か")
    );
    core.handle(EngineRequest::FocusChanged {
        session_id: 1,
        focused: false,
    });
    assert!(matches!(
        core.handle(EngineRequest::UndoLastCommit { session_id: 1 }),
        EngineResponse::PassThrough
    ));
}

#[test]
fn initial_conversion_clears_missing_caret() {
    let (_dir, core, _server) = offline_core();
    send_str(&core, 1, "ka");
    core.sessions
        .lock()
        .unwrap()
        .get_mut(&1)
        .unwrap()
        .caret_rect = Some(CaretRect {
        left: -800,
        top: 100,
        right: -799,
        bottom: 120,
    });
    send_vk(&core, 1, VK_SPACE);
    assert!(core.sessions.lock().unwrap()[&1].caret_rect.is_none());
}

#[test]
fn ctrl_and_alt_shortcuts_do_not_change_the_composition() {
    let (_dir, core, _server) = offline_core();
    send_str(&core, 1, "ka");
    for (ctrl, alt) in [(true, false), (false, true)] {
        let response = core.handle(EngineRequest::KeyDown {
            session_id: 1,
            vkey: 65,
            ch: Some('a'),
            shift: false,
            ctrl,
            alt,
            context: ContextSnapshot::default(),
        });
        assert!(matches!(response, EngineResponse::PassThrough));
    }
    assert!(
        matches!(send_vk(&core, 1, VK_RETURN), EngineResponse::Commit { text } if text == "か")
    );
}

#[test]
fn undo_uses_utf16_and_can_only_be_consumed_once() {
    let (_dir, core, _server) = offline_core();
    send_str(&core, 1, "egao");
    send_vk(&core, 1, VK_SPACE);
    assert!(
        matches!(send_vk(&core, 1, VK_RETURN), EngineResponse::Commit { text } if text == "😀")
    );
    let undo = EngineRequest::UndoLastCommit { session_id: 1 };
    assert!(
        matches!(core.handle(undo.clone()), EngineResponse::UndoCommit {
        delete_utf16_len: 2, restore_display
    } if restore_display == "えがお")
    );
    assert!(matches!(core.handle(undo), EngineResponse::PassThrough));
}

#[test]
fn private_commits_and_rejected_snippets_never_train() {
    let (dir, core, server) = offline_core();
    for key in [VK_RETURN, 0x31, 0x32] {
        send_str(&core, 1, "me-ru");
        assert_eq!(display(send_vk(&core, 1, VK_SPACE)), PRIVATE);
        let expected = if key == 0x32 { "めーる" } else { PRIVATE };
        assert!(
            matches!(send_vk(&core, 1, key), EngineResponse::Commit { text } if text == expected)
        );
    }
    send_str(&core, 1, "me-ru");
    send_vk(&core, 1, VK_SPACE);
    let auto = core.handle(EngineRequest::KeyDown {
        session_id: 1,
        vkey: 65,
        ch: Some('a'),
        shift: false,
        ctrl: false,
        alt: false,
        context: ContextSnapshot::default(),
    });
    assert!(
        matches!(auto, EngineResponse::CommitAndStart { commit_text, .. } if commit_text == PRIVATE)
    );
    core.persistence.flush();
    assert!(!dir.path().join("profile.json").exists());
    assert!(!dir.path().join("train.jsonl").exists());
    assert_eq!(
        core.storage
            .export_sft_jsonl(&dir.path().join("sft"))
            .unwrap(),
        0
    );
    assert_eq!(
        core.storage
            .export_dpo_jsonl(&dir.path().join("dpo"))
            .unwrap(),
        0
    );
    assert!(server.try_recv().unwrap().is_none());
}

// Observe the actual HTTP request, including system prompt and context, before replying.
fn reply_once(
    server: tiny_http::Server,
    reply: &'static str,
) -> std::thread::JoinHandle<String> {
    std::thread::spawn(move || {
        let mut req = server
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap()
            .unwrap();
        assert_eq!(req.url(), "/api/chat");
        let mut request = String::new();
        req.as_reader().read_to_string(&mut request).unwrap();
        let body = serde_json::json!({"message":{"content":reply}});
        req.respond(tiny_http::Response::from_string(body.to_string()))
            .unwrap();
        request
    })
}

#[test]
fn legacy_profile_and_context_are_filtered_before_http_and_storage() {
    let (dir, core, server) = offline_core();
    core.profiler.record_commit(1, "me-ru", PRIVATE);
    core.profiler.record_commit(1, "work", "仕事");
    core.profiler
        .record_commit(1, "comit", r#"app="OldEditor" commit"#);
    let reply = reply_once(
        server,
        "app=\"TextEdit\" commit\nコミット|app=\"TextEdit\" commit",
    );
    send_str(&core, 1, "comit");
    let result = core.handle(EngineRequest::KeyDown {
        session_id: 1,
        vkey: VK_SPACE,
        ch: None,
        shift: false,
        ctrl: false,
        alt: false,
        context: ContextSnapshot {
            app_name: Some("TextEdit".into()),
            left_context: format!("連絡先 {PRIVATE} です"),
            window_title: Some(format!("下書き {PRIVATE}")),
            local_context: "LOCAL_ONLY_MARKER".into(),
            caret_rect: None,
        },
    });
    let body = reply.join().unwrap();
    assert!(!body.contains("LOCAL_ONLY_MARKER"));
    assert!(!body.contains(PRIVATE) && !body.contains("OldEditor"));
    assert!(body.contains("仕事") && body.contains("TextEdit"));
    assert!(
        matches!(result, EngineResponse::UpdateComposition {display_text, candidates, ..}
        if display_text == "commit" && candidates.iter().all(|c| !c.text.contains("TextEdit")))
    );
    send_vk(&core, 1, 0x32);
    let path = dir.path();
    core.persistence.flush();
    assert_eq!(core.storage.export_sft_jsonl(&path.join("sft")).unwrap(), 1);
    assert_eq!(core.storage.export_dpo_jsonl(&path.join("dpo")).unwrap(), 1);
    for file in ["train.jsonl", "sft", "dpo"] {
        let contents = fs::read_to_string(path.join(file)).unwrap();
        assert!(!contents.contains(PRIVATE));
        assert!(!contents.contains("LOCAL_ONLY_MARKER"));
        assert!(contents.contains("コミット"));
    }
}

#[test]
fn confirmed_name_is_restored_inside_a_sentence_and_across_clauses() {
    let (_dir, mut core, server) = offline_core();
    core.lexicon = Arc::new(Lexicon::from_data(
        "はな\tgiven\t華\t花\nやまだ\tsurname\t山田\n".into(),
    ));
    core.profiler.record_commit(1, "yamadahana", "山田花");
    let raw = "watashihayamadahanadesu";
    let reply = reply_once(server, "私は|山田|華です");
    send_str(&core, 1, raw);
    assert_eq!(display(send_vk(&core, 1, VK_SPACE)), "私は山田花です");
    assert_eq!(display(send_vk(&core, 1, VK_RIGHT)), "私は山田花です");
    reply.join().unwrap();
    assert_eq!(core.restore_names("hanadesu", "華です"), "華です");
    assert_eq!(core.restore_names(raw, "私はやまだはなです"), "私は山田花です");
    assert_eq!(core.restore_names(raw, "私は山田華です。華もいます"), "私は山田花です。華もいます");
}

#[test]
fn names_use_readings_and_dictionary_evidence_without_suffix_rules() {
    let (_dir, mut core, _server) = offline_core();
    core.lexicon = Arc::new(Lexicon::from_data(concat!(
        "こうじ\tgiven\t浩司\t浩二\n",
        "さいとう\tsurname\t斉藤\t斎藤\n",
        "しおり\tgiven\t栞\t詩織\n",
        "たなか\tsurname\t田中\n",
        "みなと\tperson\t湊\t港\n",
    ).into()));
    core.profiler.record_commit(1, "saitoukouji", "斉藤浩司");
    core.profiler.record_commit(1, "tanakashion", "田中詩音");
    core.profiler.record_commit(1, "tanakashiori", "田中栞");
    core.profiler.record_commit(1, "minato", "湊");
    for (raw, text, expected) in [
        ("saitoukouzisensei", "斎藤浩二先生", "斉藤浩司先生"),
        ("tanakasiorisensei", "田中詩織先生", "田中栞先生"),
        ("minatotosaitoukouji", "港と斎藤浩二", "湊と斉藤浩司"),
        ("tanakashiori", "詩織", "詩織"),
        ("tanakashioritotanakashiori", "田中詩織と田中詩織", "田中栞と田中栞"),
        ("tanakashion", "田中詩音", "田中詩音"),
        ("tanakasiorisensei", "田中詩音先生", "田中詩音先生"),
    ] {
        assert_eq!(core.restore_names(raw, text), expected, "{raw}");
    }
}

#[test]
fn repeated_vowel_in_polite_ending_is_corrected_before_conversion() {
    let (_dir, mut core, server) = offline_core();
    core.lexicon = Arc::new(Lexicon::from_data(
        "です\taux\tです\nね\tparticle\tね\nよ\tparticle\tよ\n".into(),
    ));
    let raw = "narundeesuyone";
    send_str(&core, 1, raw);
    assert_eq!(core.render_live_display(1, raw, 1, &ContextSnapshot::default()), "なるんですよね");
    let reply = reply_once(server, "なるんでえすよね");
    assert_eq!(display(send_vk(&core, 1, VK_SPACE)), "なるんですよね");
    let request = reply.join().unwrap();
    assert!(request.contains("narundesuyone"));
    assert!(request.contains("なるんですよね"));
    core.profiler.record_commit(1, raw, "なるんでえすよね");
    assert_eq!(core.input_correction(raw, "なるんでえすよね").kana, "なるんでえすよね");

}

#[test]
fn learned_name_wins_over_prefetch_only_for_the_complete_reading() {
    let (_dir, mut core, _server) = offline_core();
    core.lexicon = Arc::new(Lexicon::from_data(
        "はな\tgiven\t華\t花\nやまだ\tsurname\t山田\n".into(),
    ));
    core.live_convert_enabled = true;
    let ctx = ContextSnapshot::default();
    core.profiler.record_commit(1, "yamadahana", "山田花");
    core.conversion_cache.lock().unwrap().insert(
        EngineCore::cache_key(&ctx, "yamadahana"),
        (vec!["山田華".into()], vec![]),
    );
    assert_eq!(core.render_live_display(1, "yamadahana", 1, &ctx), "山田花");
    assert_eq!(core.render_live_display(1, "yamadaha", 1, &ctx), "やまだは");
    core.profiler.record_commit(1, "yamadahana", "山田華");
    core.profiler.record_commit(1, "yamadahana", "山田華");
    assert_eq!(core.render_live_display(1, "yamadahana", 1, &ctx), "山田華");
}

#[test]
fn tab_splits_unlisted_names_and_learns_the_full_selection() {
    let (_dir, mut core, server) = offline_core();
    core.lexicon = Arc::new(Lexicon::from_data(
        "はな\tgiven\t華\t花\nやまだ\tsurname\t山田\t山多\n".into(),
    ));
    send_str(&core, 1, "yamadahana");
    assert_eq!(display(send_vk(&core, 1, VK_TAB)), "山田華");
    assert_eq!(display(send_vk(&core, 1, 0x32)), "山多華");
    assert_eq!(display(send_vk(&core, 1, VK_DOWN)), "山多花");
    assert!(
        matches!(send_vk(&core, 1, VK_RETURN), EngineResponse::Commit { text } if text == "山多花")
    );
    assert!(server.try_recv().unwrap().is_none());
    let reply = reply_once(server, "山田|花");
    send_str(&core, 1, "yamadahana");
    assert_eq!(display(send_vk(&core, 1, VK_SPACE)), "山多花");
    reply.join().unwrap();
}

#[test]
fn full_person_matches_survive_model_segmentation() {
    let (_dir, mut core, server) = offline_core();
    core.lexicon = Arc::new(Lexicon::from_data(
        "なつめそうせき\tperson\t夏目漱石".into(),
    ));
    let reply = reply_once(server, "夏目|そうせき");
    send_str(&core, 1, "natsumesouseki");
    assert_eq!(display(send_vk(&core, 1, VK_SPACE)), "夏目漱石");
    assert_eq!(display(send_vk(&core, 1, VK_DOWN)), "夏目そうせき");
    reply.join().unwrap();
}

#[test]
fn first_line_homophones_form_one_clause_in_model_order() {
    let (_dir, mut core, server) = offline_core();
    core.lexicon = Arc::new(Lexicon::from_data("はし\tword\t箸\t橋\t端".into()));
    let reply = reply_once(server, "橋|端|端|橋\n箸|端");
    send_str(&core, 1, "hashi");
    assert_eq!(display(send_vk(&core, 1, VK_SPACE)), "橋");
    assert_eq!(display(send_vk(&core, 1, VK_DOWN)), "端");
    assert_eq!(display(send_vk(&core, 1, VK_DOWN)), "箸");
    reply.join().unwrap();
}

#[test]
fn partial_dictionary_match_preserves_segmentation() {
    let (_dir, mut core, server) = offline_core();
    core.lexicon = Arc::new(Lexicon::from_data("はし\tword\t橋\t端".into()));
    let reply = reply_once(server, "橋|を渡る");
    let clauses = core.build_initial_clauses(&ContextSnapshot::default(), "hashi", false, None);
    assert_eq!(clauses.len(), 2);
    assert_eq!(clauses[0].current_text(), "橋");
    assert_eq!(clauses[1].current_text(), "を渡る");
    reply.join().unwrap();
}

#[test]
fn dictionary_augments_model_without_duplicates() {
    let (_dir, mut core, server) = offline_core();
    core.lexicon = Arc::new(Lexicon::from_data(
        "こうかい\tword\t公開\t航海\t後悔".into(),
    ));
    let reply = reply_once(server, "公開");
    send_str(&core, 1, "koukai");
    assert_eq!(display(send_vk(&core, 1, VK_SPACE)), "公開");
    assert_eq!(display(send_vk(&core, 1, VK_DOWN)), "航海");
    assert_eq!(display(send_vk(&core, 1, VK_DOWN)), "後悔");
    reply.join().unwrap();
}

#[test]
fn numbered_selection_uses_current_page_after_wrapping() {
    let (_dir, mut core, _server) = offline_core();
    core.lexicon = Arc::new(Lexicon::from_data(
        "あい\tgiven\t愛\t藍\t亜衣\t亜依\t愛衣\t愛依\t愛唯\t亜伊\t愛伊".into(),
    ));
    send_str(&core, 1, "ai");
    assert_eq!(display(send_vk(&core, 1, VK_TAB)), "愛");
    assert_eq!(display(send_vk(&core, 1, VK_UP)), "愛伊");
    assert!(
        matches!(send_vk(&core, 1, 0x31), EngineResponse::Commit { text } if text == "亜伊")
    );
}

#[test]
fn slow_model_preserves_zenz_selection_and_caches_late_result() {
    let (_dir, mut core, server) = mock_core(true);
    core.live_convert_enabled = false;
    send_str(&core, 1, "kanji");
    let (release, wait) = mpsc::channel();
    let worker = std::thread::spawn(move || {
        let mut model = None;
        for _ in 0..2 {
            let req = server
                .recv_timeout(Duration::from_secs(2))
                .unwrap()
                .unwrap();
            if req.url() == "/zenz" {
                req.respond(tiny_http::Response::from_string(
                    r#"{"choices":[{"text":"??"}]}"#,
                ))
                .unwrap();
            } else {
                model = Some(req);
            }
        }
        wait.recv_timeout(Duration::from_secs(1)).unwrap();
        model
            .unwrap()
            .respond(tiny_http::Response::from_string(
                r#"{"message":{"content":"??"}}"#,
            ))
            .unwrap();
    });
    assert_eq!(display(send_vk(&core, 1, VK_SPACE)), "??");
    release.send(()).unwrap();
    worker.join().unwrap();
    let key = EngineCore::cache_key(&ContextSnapshot::default(), "kanji");
    let deadline = Instant::now() + Duration::from_secs(1);
    while !core.conversion_cache.lock().unwrap().contains_key(&key) {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(core.sessions.lock().unwrap()[&1].full_display_text(), "??");
    send_str(&core, 2, "kanji");
    assert_eq!(display(send_vk(&core, 2, VK_SPACE)), "??");
}

#[test]
fn slow_alternatives_cycle_local_candidates_before_late_model_result() {
    let (_dir, mut core, server) = offline_core();
    core.lexicon = Arc::new(Lexicon::from_data("???\tword\t??\t??\n".into()));
    let (release, wait) = mpsc::channel();
    let worker = std::thread::spawn(move || {
        let first = server
            .recv_timeout(Duration::from_secs(2))
            .unwrap()
            .unwrap();
        first
            .respond(tiny_http::Response::from_string(
                r#"{"message":{"content":"??|??"}}"#,
            ))
            .unwrap();
        let second = server
            .recv_timeout(Duration::from_secs(2))
            .unwrap()
            .unwrap();
        wait.recv_timeout(Duration::from_secs(1)).unwrap();
        second
            .respond(tiny_http::Response::from_string(
                r#"{"message":{"content":"??"}}"#,
            ))
            .unwrap();
    });
    send_str(&core, 1, "kanjidesu");
    assert_eq!(display(send_vk(&core, 1, VK_SPACE)), "????");
    assert_eq!(display(send_vk(&core, 1, VK_SPACE)), "????");
    release.send(()).unwrap();
    worker.join().unwrap();
    let deadline = Instant::now() + Duration::from_secs(1);
    while core.interactive_count.load(Ordering::Relaxed) != 0 {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(display(send_vk(&core, 1, VK_SPACE)), "????");
}

#[test]
fn multi_clause_navigation_and_commit_keep_utf16_offsets() {
    let (_dir, core, server) = offline_core();
    let reply = reply_once(server, "😀で|試す");
    send_str(&core, 1, "egaodetamesu");
    assert_eq!(display(send_vk(&core, 1, VK_SPACE)), "😀で試す");
    reply.join().unwrap();
    for (key, span) in [(VK_RIGHT, (3, 2)), (VK_RIGHT, (3, 2)), (VK_LEFT, (0, 3))] {
        assert!(
            matches!(send_vk(&core, 1, key), EngineResponse::UpdateComposition {
            active_clause_utf16, .. } if active_clause_utf16 == Some(span))
        );
    }
    assert!(
        matches!(send_vk(&core, 1, VK_RETURN), EngineResponse::Commit { text } if text == "😀で試す")
    );
}

#[test]
fn multi_clause_alternatives_include_lexicon_homophones_and_pass_reading() {
    let (_dir, mut core, server) = offline_core();
    core.lexicon = Arc::new(Lexicon::from_data(
        format!("かんじ\tkanji\t{}\nかんじ\tword\t完治\t幹事\t感じ\t漢字\n",
            (0..25).map(|n| format!("候補{n}")).collect::<Vec<_>>().join("\t")),
    ));
    let worker = std::thread::spawn(move || {
        let mut first = server.recv().unwrap();
        let mut body1 = String::new();
        first.as_reader().read_to_string(&mut body1).unwrap();
        first
            .respond(tiny_http::Response::from_string(
                serde_json::json!({"message": {"content": "違う|感じの|使い方"}}).to_string(),
            ))
            .unwrap();

        let mut second = server.recv().unwrap();
        let mut body2 = String::new();
        second.as_reader().read_to_string(&mut body2).unwrap();
        second
            .respond(tiny_http::Response::from_string(
                serde_json::json!({"message": {"content": "感じの|かんじの"}}).to_string(),
            ))
            .unwrap();
        body2
    });

    send_str(&core, 1, "chigaukanjinotsukaikata");
    assert_eq!(display(send_vk(&core, 1, VK_SPACE)), "違う感じの使い方");
    assert_eq!(display(send_vk(&core, 1, VK_RIGHT)), "違う感じの使い方");

    let EngineResponse::UpdateComposition { candidates, .. } = send_vk(&core, 1, VK_SPACE)
    else {
        panic!("expected candidates");
    };
    let texts: Vec<&str> = candidates.iter().map(|c| c.text.as_str()).collect();
    assert!(texts.contains(&"漢字の"), "missing 漢字の in {texts:?}");
    assert!(texts.contains(&"幹事の"), "missing 幹事の in {texts:?}");

    assert!(texts.contains(&"候補24の"));
    let alt_req_body = worker.join().unwrap();
    assert!(
        alt_req_body.contains(r#"reading=\"かんじ\""#),
        "expected reading hint in {alt_req_body}"
    );
}

#[test]
fn empty_model_output_falls_back_to_local_candidates() {
    let (_dir, core, server) = offline_core();
    let reply = reply_once(server, "");
    send_str(&core, 1, "kana");
    assert_eq!(display(send_vk(&core, 1, VK_SPACE)), "かな");
    reply.join().unwrap();
    assert_eq!(display(send_vk(&core, 1, VK_DOWN)), "カナ");
    assert_eq!(display(send_vk(&core, 1, VK_UP)), "かな");
    assert_eq!(display(send_vk(&core, 1, VK_UP)), "kana");
}

#[test]
fn ci_regression_matrix_covers_punctuation_homophones_and_english_fallbacks() {
    let (_dir, mut core, _server) = offline_core();
    core.lexicon = Arc::new(Lexicon::from_data(
        "しこう\tword\t思考\t施行\t試行\nはし\tword\t橋\t箸\t端\n".into(),
    ));
    let context = ContextSnapshot::default();

    // 1. Standalone punctuation is always handled locally without network dependency.
    for (raw, expected_top, expected_alt) in [
        ("!", "！", "!"),
        ("!!", "！！", "!!"),
        ("?", "？", "?"),
        ("!?", "！？", "!?"),
    ] {
        let clauses = core.build_initial_clauses(&context, raw, false, None);
        assert_eq!(clauses.len(), 1, "{raw}");
        assert_eq!(clauses[0].current_text(), expected_top, "{raw}");
        assert!(
            clauses[0].candidates.iter().any(|c| c.text == expected_alt),
            "missing {expected_alt} for {raw}"
        );
    }

    // 2. Empty/failed model output on English+particle never falls back to mangled half-kana.
    for (raw, expected, forbidden) in [
        ("Classno", "Classの", "cぁっsの"),
        ("Slackde", "Slackで", "sぁckで"),
        ("Discordde", "Discordで", "ぢscおrっで"),
        ("Gmailni", "Gmailに", "gまいlに"),
        ("creative", "creative", "cれあちゔぇ"),
    ] {
        core.conversion_cache
            .lock()
            .unwrap()
            .insert(EngineCore::cache_key(&context, raw), (vec![], vec![]));
        let clauses = core.build_initial_clauses(&context, raw, false, None);
        assert_eq!(clauses[0].current_text(), expected, "{raw}");
        assert!(
            clauses[0].candidates.iter().all(|c| c.text != forbidden),
            "mangled candidate {forbidden} leaked for {raw}"
        );
    }

    // 3. First-line pipe-separated homophones normalize into a single clause with deduplicated alts.
    let mut res = crate::llm::ConversionResult {
        clauses: vec!["思考".into(), "施行".into(), "試行".into(), "思考".into()],
        extra_candidates: vec![],
    };
    EngineCore::normalize_model_result(&core.lexicon, "しこう", "", &mut res);
    assert_eq!(res.clauses, vec!["思考"]);
    assert_eq!(res.extra_candidates, vec!["施行", "試行", "思考"]);
}

#[test]
fn live_enter_commits_exact_displayed_text_ignoring_late_background_updates() {
    let (_dir, mut core, _server) = offline_core();
    core.live_convert_enabled = true;
    let ctx = ContextSnapshot::default();
    send_str(&core, 1, "kyouha");
    // Simulate a late background prefetch/live_zenz arriving right before Enter.
    core.conversion_cache.lock().unwrap().insert(
        EngineCore::cache_key(&ctx, "kyouha"),
        (vec!["驚破".into()], vec![]),
    );
    core.live_cache.lock().unwrap().insert(
        1,
        LiveCacheEntry {
            raw_prefix: "kyouha".into(),
            converted_prefix: "今日は".into(),
            generation: 0,
        },
    );
    // Enter must commit what was actually displayed ("きょうは"), not the unseen late update.
    assert!(matches!(
        send_vk(&core, 1, VK_RETURN),
        EngineResponse::Commit { text } if text == "きょうは"
    ));
}

#[test]
fn live_guards_reject_overprediction_and_short_midword_particles() {
    // Ahead-of-caret suffix prediction and invented punctuation are rejected.
    assert!(!EngineCore::is_complete_live_result(
        "さきにかいぜんのいっすえをだしてお",
        "先に改善のIssueを出しておいてください。"
    ));
    assert!(!EngineCore::is_complete_live_result("きょうは", "今日は。"));
    // Normal kanji conversion is accepted.
    assert!(EngineCore::is_complete_live_result("きょうは", "今日は"));
    // Short 2-3 char mid-word prefixes ending in particle-like kana are not safe boundaries.
    assert!(!EngineCore::is_safe_live_boundary("たの"));
    assert!(!EngineCore::is_safe_live_boundary("とも"));
    assert!(!EngineCore::is_safe_live_boundary("なが"));
    assert!(EngineCore::is_safe_live_boundary("きょうは"));
}

#[test]
fn shift_backspace_and_delete_request_remove_learned_candidates_from_popup() {
    let (_dir, core, server) = offline_core();
    core.profiler.record_commit(1, "yamada", "誤学習フレーズ");
    core.profiler.record_commit(1, "yamada", "山田");

    let reply = reply_once(server, "山田");
    send_str(&core, 1, "yamada");
    let EngineResponse::UpdateComposition {
        candidates,
        selected_index,
        ..
    } = send_vk(&core, 1, VK_SPACE)
    else {
        panic!("expected UpdateComposition");
    };
    reply.join().unwrap();

    assert_eq!(selected_index, 0);
    assert!(candidates
        .iter()
        .any(|c| c.text == "誤学習フレーズ" && c.learned));
    assert!(candidates.iter().any(|c| c.text == "山田" && c.learned));
    assert!(candidates.iter().any(|c| c.text == "やまだ" && !c.learned));

    // Delete the non-selected or specific learned candidate via DeleteLearnedCandidate
    let bogus_idx = candidates
        .iter()
        .position(|c| c.text == "誤学習フレーズ")
        .unwrap();
    let EngineResponse::UpdateComposition {
        candidates: after_click,
        ..
    } = core.handle(EngineRequest::DeleteLearnedCandidate {
        session_id: 1,
        candidate_index: bogus_idx,
    })
    else {
        panic!("expected UpdateComposition after DeleteLearnedCandidate");
    };
    assert!(!after_click.iter().any(|c| c.text == "誤学習フレーズ"));
    assert!(!core
        .profiler
        .lookup_exact("yamada", &crate::snippets::PrivateValues::default())
        .contains(&"誤学習フレーズ".to_string()));

    // Now delete the currently selected learned candidate ("山田") via Shift+Backspace
    let EngineResponse::UpdateComposition {
        candidates: after_shift_bs,
        ..
    } = core.handle(EngineRequest::KeyDown {
        session_id: 1,
        vkey: VK_BACK,
        ch: None,
        shift: true,
        ctrl: false,
        alt: false,
        context: ContextSnapshot::default(),
    })
    else {
        panic!("expected UpdateComposition after Shift+Backspace");
    };
    assert!(!after_shift_bs.iter().any(|c| c.text == "山田"));

    // Pressing Shift+Backspace on a non-learned candidate ("やまだ") is a safe no-op
    let before_len = after_shift_bs.len();
    let EngineResponse::UpdateComposition {
        candidates: after_noop,
        ..
    } = core.handle(EngineRequest::KeyDown {
        session_id: 1,
        vkey: VK_BACK,
        ch: None,
        shift: true,
        ctrl: false,
        alt: false,
        context: ContextSnapshot::default(),
    })
    else {
        panic!("expected UpdateComposition no-op on non-learned candidate");
    };
    assert_eq!(after_noop.len(), before_len);
}

#[cfg(target_os = "macos")]
#[test]
fn macos_swift_client_handles_cancel_and_reuses_socket() {
    use std::os::unix::net::UnixListener;
    use std::process::Command;

    let dir = tempfile::tempdir().unwrap();
    let client = dir.path().join("client");
    let build = Command::new("swiftc")
        .current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../../macos"))
        .args([
            "Sources/UnixSocketClient.swift",
            "Sources/CompositionLock.swift",
            "Sources/CandidatePage.swift",
            "Tests/main.swift",
            "-o",
        ])
        .arg(&client)
        .status()
        .unwrap();
    assert!(build.success());

    // Darwin limits sun_path to 104 bytes. The default TMPDIR may be much longer.
    let sockets = tempfile::tempdir_in("/tmp").unwrap();
    let socket = sockets.path().join("test.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    // End the first connection immediately after a successful marked-text
    // update. Swift must discover the stale descriptor on its next send.
    struct CrashAfterMark(std::os::unix::net::UnixStream);
    impl std::io::Write for CrashAfterMark {
        fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
            self.0.write_all(data)?;
            if String::from_utf8_lossy(data).contains(r#""display_text":"きょうは、文字""#) {
                self.0.shutdown(std::net::Shutdown::Both)?;
            }
            Ok(data.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let done = stop.clone();
    let worker = std::thread::spawn(move || {
        for stream in listener.incoming() {
            if done.load(Ordering::Acquire) {
                break;
            }
            // Each new connection gets a fresh engine with no session history.
            let stream = stream.unwrap();
            let (_dir, mut core, _server) = offline_core();
            core.live_convert_enabled = true;
            Arc::get_mut(&mut core.lexicon).unwrap().load_preview("もじ\t文字\n");
            let context = ContextSnapshot {
                app_name: Some("MojiWeave tests".into()),
                ..ContextSnapshot::default()
            };
            core.conversion_cache.lock().unwrap().insert(
                EngineCore::cache_key(&context, "hashi"),
                (vec!["橋".into()], vec!["箸".into()]),
            );
            crate::pipe_server::serve_stream(
                stream.try_clone().unwrap(), CrashAfterMark(stream), Arc::new(core),
            );
        }
    });
    let status = Command::new(client).arg(&socket).status().unwrap();
    stop.store(true, Ordering::Release);
    let _ = std::os::unix::net::UnixStream::connect(socket);
    assert!(status.success());
    worker.join().unwrap();
}

#[test]
#[ignore]
fn live_e2e_multi_candidate_and_auto_learning() {
    let (_dir, core) = isolated_core(LlmConfig::from_env(), r#"{"snippets":{}}"#);

    // 1. Multi-candidate homophone on first Space + digit '2' quick commit
    send_str(&core, 1, "koukai");
    let r1 = send_vk(&core, 1, VK_SPACE);
    println!("1) koukai + Space -> {:?}", r1);
    let r1_commit = send_vk(&core, 1, 0x32); // '2'
    println!("   Digit '2' -> {:?}", r1_commit);

    let EngineResponse::UpdateComposition { candidates, .. } = r1 else {
        panic!("missing candidates");
    };
    assert!(matches!(r1_commit, EngineResponse::Commit { text } if text == candidates[1].text));

    // 2. Zero-effort auto-learning: cancel "tameapaka", split-commit "溜め" + "アパカ"
    send_str(&core, 2, "tameapaka");
    let r2_before = send_vk(&core, 2, VK_SPACE);
    println!("2a) tameapaka (before) -> {:?}", r2_before);
    send_vk(&core, 2, VK_ESCAPE);
    send_vk(&core, 2, VK_ESCAPE);

    // Split-type "tame" -> Space -> Enter, then "apaka" -> Space -> Enter
    send_str(&core, 2, "tame");
    let _ = send_vk(&core, 2, VK_SPACE);
    let c1 = send_vk(&core, 2, VK_RETURN);
    send_str(&core, 2, "apaka");
    let _ = send_vk(&core, 2, VK_SPACE);
    let c2 = send_vk(&core, 2, VK_RETURN);
    println!("2b) split commits -> {:?} + {:?}", c1, c2);

    // Retry "tameapaka" -> should now immediately propose "溜めアパカ" (or combined split)!
    send_str(&core, 2, "tameapaka");
    let r2_after = send_vk(&core, 2, VK_SPACE);
    println!("2c) tameapaka (AFTER auto-learn) -> {:?}", r2_after);
    let (EngineResponse::Commit { text: first }, EngineResponse::Commit { text: second }) =
        (c1, c2)
    else {
        panic!("missing split commits");
    };
    assert_eq!(display(r2_after), format!("{first}{second}"));
    let _ = send_vk(&core, 2, VK_RETURN);

    // 3. Brand-new compound sentence using the auto-learned term!
    send_str(&core, 3, "tameapakawoutsu");
    let r3 = send_vk(&core, 3, VK_SPACE);
    println!("3) compound 'tameapakawoutsu' -> {:?}", r3);
    let _ = send_vk(&core, 3, VK_RETURN);
}

#[test]
#[ignore]
fn live_e2e_live_convert_and_typos() {
    let (_dir, core) = isolated_core(LlmConfig::from_env(), r#"{"snippets":{}}"#);

    // 1. Live kanji conversion WITHOUT pressing Space (simulated human typing ~90ms/key)
    let mut last_display = String::new();
    for ch in "kyouhaiitenkidesu.".chars() {
        let vk = ch.to_ascii_uppercase() as u16;
        let resp = core.handle(EngineRequest::KeyDown {
            session_id: 700,
            vkey: vk,
            ch: Some(ch),
            shift: false,
            ctrl: false,
            alt: false,
            context: ContextSnapshot::default(),
        });
        if let EngineResponse::UpdateComposition { display_text, .. } = resp {
            last_display = display_text;
        }
        std::thread::sleep(std::time::Duration::from_millis(90));
    }
    println!("1) Live convert (NO Space): '{}'", last_display);
    let commit = send_vk(&core, 700, VK_RETURN);
    println!("   Enter commit (NO Space): {:?}", commit);

    // 2. Typo auto-correction via Space (Japanese & English typos)
    send_str(&core, 701, "konichiha");
    let r_jp = send_vk(&core, 701, VK_SPACE);
    println!("2) Typo 'konichiha' + Space -> {:?}", r_jp);
    assert_eq!(display(r_jp), "こんにちは");
    let _ = send_vk(&core, 701, VK_RETURN);

    send_str(&core, 702, "git comit -m fix");
    let r_en = send_vk(&core, 702, VK_SPACE);
    println!("3) Typo 'git comit -m fix' + Space -> {:?}", r_en);
    assert_eq!(display(r_en), "git commit -m fix");
    let _ = send_vk(&core, 702, VK_RETURN);

    // 4. Verify NO over-prediction on "de-tabunnseki" (must NOT become "データ分析き"!)
    let mut trace = Vec::new();
    for ch in "de-tabunnsekiwo".chars() {
        let vk = ch.to_ascii_uppercase() as u16;
        let resp = core.handle(EngineRequest::KeyDown {
            session_id: 703,
            vkey: vk,
            ch: Some(ch),
            shift: false,
            ctrl: false,
            alt: false,
            context: ContextSnapshot::default(),
        });
        if let EngineResponse::UpdateComposition { display_text, .. } = resp {
            trace.push(display_text);
        }
        std::thread::sleep(std::time::Duration::from_millis(80));
    }
    println!("4) Live trace 'de-tabunnsekiwo': {:?}", trace.last());
    assert!(!trace.iter().any(|s| s.contains("データ分析き")));
    let _ = send_vk(&core, 703, VK_RETURN);

    // 5. Typo "deta-bunnseki" + Space -> "データ分析"
    send_str(&core, 704, "deta-bunnseki");
    let r_typo = send_vk(&core, 704, VK_SPACE);
    println!("5) Typo 'deta-bunnseki' + Space -> {:?}", r_typo);
    assert_eq!(display(r_typo), "データ分析");
    let _ = send_vk(&core, 704, VK_RETURN);
}

#[test]
fn conversion_cache_keeps_recent_hits_and_updates_at_capacity() {
    let (_dir, core, _server) = offline_core();
    let mut cache = core.conversion_cache.lock().unwrap();
    let key = |i: usize| EngineCore::cache_key(&ContextSnapshot::default(), &format!("kana{i}"));
    for i in 0..CONVERSION_CACHE_CAPACITY {
        cache.insert(key(i), (vec![i.to_string()], vec![]));
    }
    assert!(cache.get(&key(0)).is_some());
    cache.insert(key(2), (vec!["updated".into()], vec![]));
    assert!(cache.contains_key(&key(1)));
    cache.insert(key(CONVERSION_CACHE_CAPACITY), (vec![], vec![]));
    assert_eq!(cache.len(), CONVERSION_CACHE_CAPACITY);
    assert!(cache.contains_key(&key(0)));
    assert!(!cache.contains_key(&key(1)));
    assert_eq!(cache.get(&key(2)).unwrap().0, ["updated"]);
}

#[test]
fn sqlite_failure_preserves_commit_and_next_input() {
    let (dir, core, _server) = offline_core();
    let db = rusqlite::Connection::open(dir.path().join("test.db")).unwrap();
    db.execute_batch(
        "CREATE TRIGGER fail_vocab BEFORE INSERT ON vocabulary
         BEGIN SELECT RAISE(ABORT, 'injected failure'); END;",
    )
    .unwrap();
    send_str(&core, 1, "ka");
    assert!(
        matches!(send_vk(&core, 1, VK_RETURN), EngineResponse::Commit { text } if text == "か")
    );
    let count = || {
        db.query_row("SELECT COUNT(*) FROM commits", [], |r| r.get::<_, i64>(0))
            .unwrap()
    };
    core.persistence.flush();
    assert_eq!(count(), 0);
    db.execute_batch("DROP TRIGGER fail_vocab").unwrap();
    send_str(&core, 1, "ki");
    assert!(
        matches!(send_vk(&core, 1, VK_RETURN), EngineResponse::Commit { text } if text == "き")
    );
    core.persistence.flush();
    assert_eq!(count(), 1);
}

#[test]
fn blocked_sqlite_writer_releases_session_lock() {
    let (dir, core, _server) = offline_core();
    let mut db = rusqlite::Connection::open(dir.path().join("test.db")).unwrap();
    let writer = db
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .unwrap();
    send_str(&core, 1, "ka");
    let (tx, rx) = mpsc::channel();
    std::thread::scope(|scope| {
        scope.spawn(|| tx.send(send_vk(&core, 1, VK_RETURN)).unwrap());
        let response = rx.recv_timeout(Duration::from_secs(2));
        writer.rollback().unwrap();
        assert!(matches!(response, Ok(EngineResponse::Commit { text }) if text == "か"));
    });
    core.persistence.flush();
    let count: i64 = db
        .query_row("SELECT COUNT(*) FROM commits", [], |row| row.get(0))
        .unwrap();
    assert_eq!(count, 1);
}

#[test]
#[ignore = "release latency sample, run separately from parallel tests"]
fn offline_input_latency() {
    let (_dir, core, _server) = offline_core();
    let mut typing = Vec::new();
    let mut enter = Vec::new();
    let mut drained = Vec::new();
    for i in 0..220 {
        let start = Instant::now();
        send_str(&core, 1, "kana");
        let typed = start.elapsed();
        let start = Instant::now();
        let result = send_vk(&core, 1, VK_RETURN);
        let committed = start.elapsed();
        core.persistence.flush();
        let persisted = start.elapsed();
        assert!(matches!(result, EngineResponse::Commit { text } if text == "かな"));
        if i >= 20 {
            typing.push(typed.as_nanos());
            enter.push(committed.as_nanos());
            drained.push(persisted.as_nanos());
        }
    }
    report_latency("typing_4_keys", typing);
    report_latency("enter", enter);
    report_latency("enter_through_flush", drained);
}

fn report_latency(label: &str, mut samples: Vec<u128>) {
    samples.sort_unstable();
    let us = |p: usize| samples[samples.len() * p / 100 - 1] as f64 / 1000.0;
    println!(
        "latency {label} (us, n=200) p50={:.2} p95={:.2} p99={:.2}",
        us(50),
        us(95),
        us(99)
    );
}

#[test]
fn invalid_model_json_falls_back_without_poisoning_retry() {
    let (_dir, core, server) = offline_core();
    let worker = std::thread::spawn(move || {
        for body in ["{", r#"{"message":{"content":"漢字"}}"#] {
            let req = server
                .recv_timeout(Duration::from_secs(3))
                .unwrap()
                .unwrap();
            assert_eq!(req.url(), "/api/chat");
            req.respond(tiny_http::Response::from_string(body)).unwrap();
        }
    });
    send_str(&core, 1, "kanji");
    assert_eq!(display(send_vk(&core, 1, VK_SPACE)), "かんじ");
    let key = EngineCore::cache_key(&ContextSnapshot::default(), "kanji");
    assert!(!core.conversion_cache.lock().unwrap().contains_key(&key));
    send_vk(&core, 1, VK_ESCAPE);
    assert_eq!(display(send_vk(&core, 1, VK_SPACE)), "漢字");
    worker.join().unwrap();
}

#[test]
#[ignore = "isolated persistence costs, use release build"]
fn persistence_phase_latency() {
    let (dir, core, _server) = offline_core();
    let log = TrainingLogger::new(dir.path().join("phase.jsonl"));
    let ctx = ContextSnapshot::default();
    let mut samples = [Vec::new(), Vec::new(), Vec::new()];
    for i in 0..220 {
        let start = Instant::now();
        core.profiler.record_commit(1, "kana", "かな");
        let profile = start.elapsed();
        let start = Instant::now();
        log.log_commit(&ctx, "kana", "かな", "かな");
        let training = start.elapsed();
        let start = Instant::now();
        core.storage
            .record_commit(1, &ctx, "kana", "かな", "かな", "live_enter", None)
            .unwrap();
        if i >= 20 {
            let sqlite = start.elapsed();
            for (sample, duration) in samples.iter_mut().zip([profile, training, sqlite]) {
                sample.push(duration.as_nanos());
            }
        }
    }
    for (label, values) in ["profile", "training", "sqlite"].into_iter().zip(samples) {
        report_latency(label, values);
    }
}

#[test]
fn late_conversion_cannot_replace_reused_session() {
    let (_dir, core, server) = offline_core();
    send_str(&core, 1, "kanji");
    std::thread::scope(|scope| {
        let request = scope.spawn(|| send_vk(&core, 1, VK_SPACE));
        let req = server
            .recv_timeout(Duration::from_secs(2))
            .unwrap()
            .unwrap();
        core.handle(EngineRequest::Reset { session_id: 1 });
        send_str(&core, 1, "ka");
        req.respond(tiny_http::Response::from_string(
            r#"{"message":{"content":"漢字"}}"#,
        ))
        .unwrap();
        assert!(matches!(
            request.join().unwrap(),
            EngineResponse::PassThrough
        ));
        assert!(
            matches!(send_vk(&core, 1, VK_RETURN), EngineResponse::Commit { text } if text == "か")
        );
    });
}

#[test]
fn shutdown_drains_ordered_commits_and_learning_is_immediate() {
    let (dir, core, _server) = offline_core();
    for raw in ["ka", "ki", "ku"] {
        send_str(&core, 1, raw);
        send_vk(&core, 1, VK_RETURN);
    }
    assert_eq!(
        core.profiler.lookup_exact("ka", &Default::default()),
        ["か"]
    );
    drop(core);
    let storage = StructuredStorage::open_at(dir.path().join("test.db")).unwrap();
    let (rows, _) = storage.export_commits_since(0, 10, &Default::default());
    assert_eq!(
        rows.iter()
            .map(|r| r.committed.as_str())
            .collect::<Vec<_>>(),
        ["か", "き", "く"]
    );
    let loaded = UserProfiler::load_from(dir.path().join("profile.json"));
    assert_eq!(loaded.lookup_exact("ku", &Default::default()), ["く"]);
}

#[test]
fn offline_conversion_quality() {
    let (_dir, mut core, _server) = offline_core();
    core.lexicon = Arc::new(Lexicon::from_data(
        "あめ\tword\t雨\t飴\nかみ\tword\t紙\t神\t髪\nしこう\tword\t思考\t試行\t施行\nはし\tword\t橋\t箸\t端".into()
    ));
    let context = ContextSnapshot::default();
    let mut total = 0;
    let mut top1 = 0;
    let mut top3 = 0;
    let mut failures = Vec::new();
    for row in include_str!("../../testdata/conversion.tsv")
        .lines()
        .filter(|s| !s.starts_with('#') && !s.is_empty())
    {
        let fields: Vec<_> = row.split('\t').collect();
        let [category, raw, expected, limit] = fields.as_slice() else {
            panic!("bad fixture {row}")
        };
        core.conversion_cache
            .lock()
            .unwrap()
            .insert(EngineCore::cache_key(&context, raw), (vec![], vec![]));
        let clauses = core.build_initial_clauses(&context, raw, false, None);
        assert_eq!(clauses.len(), 1, "{row}");
        let rank = clauses[0]
            .candidates
            .iter()
            .position(|c| c.text == *expected)
            .map_or(usize::MAX, |i| i + 1);
        total += 1;
        top1 += usize::from(rank == 1);
        top3 += usize::from(rank <= 3);
        if rank > limit.parse::<usize>().unwrap() {
            failures.push(format!(
                "{category}/{raw} expected {expected}, got {:?}",
                clauses[0].candidates
            ));
        }
    }
    println!("offline quality top1={top1}/{total} top3={top3}/{total}");
    assert!(total >= 30 && failures.is_empty(), "{failures:#?}");
}

fn cache_piece(core: &EngineCore, raw: &str, text: &str) {
    core.conversion_cache.lock().unwrap().insert(
        EngineCore::cache_key(&ContextSnapshot::default(), raw),
        (vec![text.to_owned()], vec![]),
    );
}

#[test]
fn inline_terms_survive_live_space_escape_and_deletion() {
    let (_dir, core, server) = offline_core();
    cache_piece(&core, "kyouha,", "今日は、");
    cache_piece(&core, "nitsuite", "について");
    for (id, term, expected) in [
        (1, "ime", "IME"),
        (2, "GPU", "GPU"),
        (3, "XYZ", "XYZ"),
        (4, "api", "API"),
    ] {
        send_str(&core, id, &format!("kyouha,{term}nitsuite"));
        let preview = format!("きょうは、{expected}について");
        assert_eq!(core.sessions.lock().unwrap()[&id].last_displayed, preview);
        assert_eq!(
            display(send_vk(&core, id, VK_SPACE)),
            format!("今日は、{expected}について")
        );
        assert_eq!(display(send_vk(&core, id, VK_ESCAPE)), preview);
        for _ in 0..4 {
            send_vk(&core, id, VK_BACK);
        }
        assert_eq!(
            core.sessions.lock().unwrap()[&id].last_displayed,
            format!("きょうは、{expected}")
        );
    }
    assert!(server.try_recv().unwrap().is_none());
}

#[test]
fn long_unpunctuated_composition_keeps_all_kana_and_uppercase_runs() {
    let (_dir, core, server) = offline_core();
    for (id, len) in [71, 72, 73, 180].into_iter().enumerate() {
        let id = id as u64;
        for size in 1..=72 {
            cache_piece(&core, &"ka".repeat(size), &"か".repeat(size));
        }
        let expected = format!("{}XYZ{}", "か".repeat(len), "か".repeat(len));
        send_str(
            &core,
            id,
            &format!("{}XYZ{}", "ka".repeat(len), "ka".repeat(len)),
        );
        assert_eq!(core.sessions.lock().unwrap()[&id].last_displayed, expected);
        assert_eq!(display(send_vk(&core, id, VK_SPACE)), expected);
        assert!(
            matches!(send_vk(&core, id, VK_RETURN), EngineResponse::Commit { text } if text == expected)
        );
    }
    assert!(server.try_recv().unwrap().is_none());
}

#[test]
fn displayed_sentence_remains_editable_after_cache_changes() {
    let (_dir, core, server) = offline_core();
    let raw = "ashitahakittoiitenkidesu";
    core.live_cache.lock().unwrap().insert(
        1,
        LiveCacheEntry {
            generation: 0,
            raw_prefix: raw.into(),
            converted_prefix: "明日はきっと良い天気です".into(),
        },
    );
    send_str(&core, 1, raw);
    send_str(&core, 1, "ka");
    cache_piece(&core, raw, "別の結果です");
    cache_piece(&core, "ka", "か");
    assert_eq!(
        display(send_vk(&core, 1, VK_SPACE)),
        "明日はきっと良い天気ですか"
    );
    send_vk(&core, 1, VK_ESCAPE);
    send_vk(&core, 1, VK_BACK);
    send_vk(&core, 1, VK_BACK);
    assert_eq!(
        core.sessions.lock().unwrap()[&1].raw_buffer,
        "ashitahakittoiitenkide"
    );
    assert!(server.try_recv().unwrap().is_none());
}

#[test]
fn truncated_candidates_do_not_replace_long_readings() {
    let (_dir, core, _server) = offline_core();
    let raw = "kana".repeat(15);
    cache_piece(&core, &raw, "仮名");
    send_str(&core, 1, &raw);
    assert_eq!(display(send_vk(&core, 1, VK_SPACE)), "かな".repeat(15));
    send_str(&core, 2, "hajimeni");
    assert_eq!(core.sessions.lock().unwrap()[&2].last_displayed, "はじめに");
}

#[test]
fn punctuation_after_live_text_preserves_the_visible_conversion() {
    let (_dir, core, server) = offline_core();
    core.live_cache.lock().unwrap().insert(
        1,
        LiveCacheEntry {
            generation: 0,
            raw_prefix: "kyouha".into(),
            converted_prefix: "今日は".into(),
        },
    );
    send_str(&core, 1, "kyouha,apin");
    assert_eq!(
        core.sessions.lock().unwrap()[&1].last_displayed,
        "今日は、APIn"
    );
    send_str(&core, 1, "o");
    cache_piece(&core, "no", "の");
    assert_eq!(display(send_vk(&core, 1, VK_SPACE)), "今日は、APIの");
    assert!(server.try_recv().unwrap().is_none());
}

#[test]
fn split_conversion_excludes_marked_text_from_the_prompt_context() {
    let (_dir, core, server) = offline_core();
    cache_piece(&core, "kana", "仮名");
    for (id, left, expected) in [(1, "前文。XYZかな", "前文。"), (2, "Zかな", "")] {
        send_str(&core, id, "XYZkana");
        let response = core.handle(EngineRequest::KeyDown {
            session_id: id,
            vkey: VK_SPACE,
            ch: None,
            shift: false,
            ctrl: false,
            alt: false,
            context: ContextSnapshot {
                left_context: left.into(),
                ..ContextSnapshot::default()
            },
        });
        assert_eq!(display(response), "XYZ仮名");
        assert_eq!(core.sessions.lock().unwrap()[&id].left_context, expected);
    }
    assert!(server.try_recv().unwrap().is_none());
}

#[test]
fn mixed_live_composition_converts_japanese_on_both_sides() {
    let (_dir, mut core, server) = offline_core();
    core.live_convert_enabled = true;
    let mut lexicon = Lexicon::from_data(String::new());
    lexicon.load_preview("きょう\t今日\nもじ\t文字\nにゅうりょく\t入力\n");
    core.lexicon = Arc::new(lexicon);
    for (id, term) in [(1, "OS"), (2, "Windows"), (3, "lol"), (4, "www")] {
        send_str(&core, id, &format!("kyouha{term}demojiwonyuuryokusuru"));
        assert_eq!(
            core.sessions.lock().unwrap()[&id].last_displayed,
            format!("今日は{term}で文字を入力する")
        );
    }
    // A different particle exercises the dictionary fallback without the
    // explicit separation of で before 文字.
    send_str(&core, 5, "OSwomoji");
    assert_eq!(core.sessions.lock().unwrap()[&5].last_displayed, "OSを文字");
    cache_piece(&core, "womoji", "を文字列");
    send_str(&core, 6, "OSwomoji");
    assert_eq!(core.sessions.lock().unwrap()[&6].last_displayed, "OSを文字列");
    assert!(server.try_recv().unwrap().is_none());
}

#[test]
fn acronym_boundary_resolves_a_pending_n_without_freezing_the_reading() {
    let (_dir, core, server) = offline_core();
    cache_piece(&core, "nihon", "日本");
    send_str(&core, 1, "nihonXYZ");
    assert_eq!(core.sessions.lock().unwrap()[&1].last_displayed, "にほんXYZ");
    assert_eq!(display(send_vk(&core, 1, VK_SPACE)), "日本XYZ");
    assert!(server.try_recv().unwrap().is_none());
}

#[test]
fn short_preview_uses_local_words_compounds_and_reversible_boundaries() {
    let (_dir, mut core, server) = offline_core();
    core.live_convert_enabled = true;
    let mut lexicon = Lexicon::from_data("こんにちは\tword\t今日は\n".into());
    lexicon.load_preview(concat!(
        "でんしゃ\t電車\nきょう\t今日\nじかん\t時間\nこんにち\t今日\n",
        "じどう\t自動\nじどうほかん\t自動補完\nもじ\t文字\nもじれつ\t文字列\n",
        "にゅうりょく\t入力\nえがお\t笑顔\n"
    ));
    core.lexicon = Arc::new(lexicon);
    for (raw, expected) in [
        ("moji", "文字"),
        ("mojiw", "文字w"),
        ("mojiretsu", "文字列"),
        ("jidouhokan", "自動補完"),
        ("jidouhokann", "自動補完"),
        ("mojiwonyuu", "文字をにゅう"),
        ("mojiwonyuuryokusuru", "文字を入力する"),
        ("denshanojikanndesu", "電車の時間です"),
        ("konnnichiha", "こんにちは"),
        ("egao", "えがお"),
        ("moji_path", "moji_path"),
        ("ha", "は"),
    ] {
        assert_eq!(
            core.render_live_display(1, raw, 0, &ContextSnapshot::default()),
            expected,
            "{raw}"
        );
    }
    send_str(&core, 1, "moji");
    assert_eq!(display(send_vk(&core, 1, VK_BACK)), "も");
    send_str(&core, 1, "ji");
    assert!(
        matches!(send_vk(&core, 1, VK_RETURN), EngineResponse::Commit { text } if text == "文字")
    );
    assert!(server.try_recv().unwrap().is_none());
    core.live_convert_enabled = false;
    assert_eq!(
        core.render_live_display(1, "moji", 0, &ContextSnapshot::default()),
        "もじ"
    );
}

#[test]
fn short_preview_respects_a_confirmed_homophone_and_keeps_space_options() {
    let (_dir, mut core, server) = offline_core();
    let mut lexicon = Lexicon::from_data("かんじ\tword\t漢字\t感じ\n".into());
    lexicon.load_preview("かんじ\t感じ\n");
    core.lexicon = Arc::new(lexicon);
    core.live_convert_enabled = true;
    let context = ContextSnapshot::default();
    assert_eq!(core.render_live_display(1, "kanji", 0, &context), "感じ");
    cache_piece(&core, "kanji", "漢字");
    let clauses = core.build_initial_clauses(&context, "kanji", false, None);
    assert!(clauses[0].candidates.iter().any(|c| c.text == "感じ"));
    core.profiler.record_commit(1, "kanji", "漢字");
    assert_eq!(core.render_live_display(1, "kanji", 0, &context), "漢字");
    assert!(server.try_recv().unwrap().is_none());
}

#[test]
fn recovery_rejects_mismatched_sessions_and_omits_surrounding_text() {
    let (_dir, core, server) = offline_core();
    let reply = core
        .recoverable_response(EngineRequest::KeyDown {
            session_id: 41,
            vkey: 75,
            ch: Some('k'),
            shift: false,
            ctrl: false,
            alt: false,
            context: ContextSnapshot {
                left_context: "not-in-snapshot".into(),
                ..ContextSnapshot::default()
            },
        })
        .unwrap();
    assert!(!reply.contains("not-in-snapshot"));
    let json: serde_json::Value = serde_json::from_str(&reply).unwrap();
    let data = &json["UpdateComposition"]["recovery"];
    let resume = |id: u64| {
        serde_json::json!({
            "Resume": {"session_id": id, "snapshot": data}
        })
        .to_string()
    };
    assert_eq!(
        core.resume_request(&resume(42)),
        Some("{\"restored\":false}\n")
    );
    assert!(!core.sessions.lock().unwrap().contains_key(&42));
    core.handle(EngineRequest::Reset { session_id: 41 });
    assert_eq!(
        core.resume_request(&resume(41)),
        Some("{\"restored\":true}\n")
    );
    send_str(&core, 41, "a");
    assert_eq!(core.sessions.lock().unwrap()[&41].last_displayed, "か");
    assert!(server.try_recv().unwrap().is_none());
}

#[cfg(windows)]
#[test]
fn updater_cannot_take_an_exclusive_handle_during_composition() {
    use std::fs::OpenOptions;
    use std::os::windows::fs::OpenOptionsExt;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("composition.lock");
    let take = || OpenOptions::new().write(true).share_mode(0).open(&path);
    let first = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .unwrap();
    let second = OpenOptions::new().append(true).open(&path).unwrap();
    drop(first);
    assert_eq!(take().unwrap_err().raw_os_error(), Some(32));
    drop(second);
    let _installer = take().unwrap();
    assert_eq!(
        OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap_err()
            .raw_os_error(),
        Some(32)
    );
}

// Exercise the very same NDJSON codec and client state machine used by TSF.
// Each exchange can be cut off or routed to an entirely new engine.
mod portable_recovery {
    use super::*;
    use protocol::recovery::CompositionClient;

    fn key(vkey: u16, ch: Option<char>) -> EngineRequest {
        EngineRequest::KeyDown {
            session_id: u64::MAX - 1,
            vkey,
            ch,
            shift: false,
            ctrl: false,
            alt: false,
            context: ContextSnapshot::default(),
        }
    }

    fn letter(ch: char) -> EngineRequest {
        key(ch.to_ascii_uppercase() as u16, Some(ch))
    }

    fn exchange(core: &Arc<EngineCore>, line: &str) -> Option<String> {
        let mut result = Vec::new();
        crate::pipe_server::serve_stream(line.as_bytes(), &mut result, core.clone());
        String::from_utf8(result).ok().filter(|s| !s.is_empty())
    }

    fn send(
        client: &mut CompositionClient,
        core: &Arc<EngineCore>,
        request: EngineRequest,
    ) -> EngineResponse {
        client.send(&request, |line| exchange(core, line)).unwrap()
    }

    #[test]
    fn stale_connection_restores_before_retrying_the_first_key() {
        let (_a, old, _s1) = offline_core();
        let (_b, new, _s2) = offline_core();
        let (old, new) = (Arc::new(old), Arc::new(new));
        let mut client = CompositionClient::default();
        for c in "kyouha,XYZni".chars() {
            send(&mut client, &old, letter(c));
        }
        let mut calls = 0;
        let update = client
            .send(&letter('k'), |line| {
                calls += 1;
                match calls {
                    1 => None,
                    2 => {
                        assert!(protocol::recovery::Resume::from_line(line).is_some());
                        exchange(&new, line)
                    }
                    _ => exchange(&new, line),
                }
            })
            .unwrap();
        assert_eq!(calls, 3);
        assert_eq!(display(update), "きょうは、XYZにk");
        assert_eq!(
            display(send(&mut client, &new, letter('a'))),
            "きょうは、XYZにか"
        );
        assert_eq!(
            display(send(&mut client, &new, key(VK_BACK, None))),
            "きょうは、XYZに"
        );
        assert!(matches!(send(&mut client, &new, key(VK_RETURN, None)),
            EngineResponse::Commit { text } if text == "きょうは、XYZに"));
        client.disconnected();
        assert!(matches!(
            send(&mut client, &new, key(VK_ESCAPE, None)),
            EngineResponse::PassThrough
        ));
    }

    #[test]
    fn outage_buffers_new_keys_and_skips_deleted_keys() {
        let (_dir, core, _server) = offline_core();
        let core = Arc::new(core);
        let mut client = CompositionClient::default();
        assert_eq!(display(client.send(&letter('k'), |_| None).unwrap()), "k");
        assert_eq!(display(send(&mut client, &core, letter('a'))), "か");
        for c in "nq".chars() {
            client.send(&letter(c), |_| None).unwrap();
        }
        assert_eq!(
            display(client.send(&key(VK_BACK, None), |_| None).unwrap()),
            "かn"
        );
        assert_eq!(display(send(&mut client, &core, letter('a'))), "かな");
        assert!(matches!(client.send(&key(VK_RETURN, None), |_| None),
            Some(EngineResponse::Commit { text }) if text == "かな"));
        assert_eq!(display(send(&mut client, &core, letter('i'))), "い");
        assert!(matches!(
            client.send(&key(VK_ESCAPE, None), |_| None),
            Some(EngineResponse::Cancel)
        ));
        assert_eq!(display(send(&mut client, &core, letter('a'))), "あ");
        client.send(
            &EngineRequest::FocusChanged {
                session_id: u64::MAX - 1,
                focused: false,
            },
            |_| None,
        );
        assert_eq!(display(send(&mut client, &core, letter('u'))), "う");
    }

    #[test]
    fn candidate_selection_survives_two_engine_replacements() {
        let (_a, old, _s1) = offline_core();
        let (_b, new, _s2) = offline_core();
        let (_c, last, _s3) = offline_core();
        old.conversion_cache.lock().unwrap().insert(
            EngineCore::cache_key(&ContextSnapshot::default(), "hashi"),
            (vec!["橋".into()], vec!["箸".into()]),
        );
        let (old, new, last) = (Arc::new(old), Arc::new(new), Arc::new(last));
        let mut client = CompositionClient::default();
        for c in "hashi".chars() {
            send(&mut client, &old, letter(c));
        }
        assert_eq!(display(send(&mut client, &old, key(VK_SPACE, None))), "橋");
        client.disconnected();
        assert_eq!(display(send(&mut client, &new, key(VK_SPACE, None))), "箸");
        client.disconnected();
        assert!(matches!(send(&mut client, &last, key(VK_RETURN, None)),
            EngineResponse::Commit { text } if text == "箸"));
        client.disconnected();
        assert!(matches!(
            send(&mut client, &last, key(VK_RETURN, None)),
            EngineResponse::PassThrough
        ));
    }
}

mod quality;

#[test]
fn local_context_ranks_exact_homophones_for_live_and_space_without_learning() {
    let (_dir, mut core, _server) = offline_core();
    let mut lex = Lexicon::from_data("しこう\tword\t思考\t試行\n".into());
    lex.load_preview("しこう\t思考\n");
    core.lexicon = Arc::new(lex);
    core.live_convert_enabled = true;
    core.interactive_count.store(8, Ordering::Relaxed);
    for (session_id, left, expected) in [(1, "試行の結果", "試行"), (2, "", "思考")] {
        let key = |vkey, ch| core.handle(EngineRequest::KeyDown {
            session_id, vkey, ch, shift: false, ctrl: false, alt: false,
            context: ContextSnapshot { local_context: left.into(), ..Default::default() },
        });
        for ch in "shikou".chars() {
            key(ch.to_ascii_uppercase() as u16, Some(ch));
        }
        assert_eq!(core.sessions.lock().unwrap()[&session_id].last_displayed, expected);
        assert_eq!(display(key(VK_SPACE, None)), expected);
    }
}

#[test]
fn space_offers_a_repair_after_the_original_preview() {
    let (_dir, mut core, _server) = offline_core();
    let mut lex = Lexicon::default();
    lex.load_preview("しんぶんしゃ\t新聞社\n");
    core.lexicon = Arc::new(lex);
    core.live_convert_enabled = true;
    core.interactive_count.store(8, Ordering::Relaxed);
    send_str(&core, 1, "shinnbunnxsha");
    let original = core.sessions.lock().unwrap()[&1].last_displayed.clone();
    assert_eq!(display(send_vk(&core, 1, VK_SPACE)), original);
    let sessions = core.sessions.lock().unwrap();
    let candidates = &sessions[&1].clauses[0].candidates;
    assert!(candidates.iter().skip(1).any(|c| c.text == "新聞社"));
}

#[test]
fn ordinary_conversion_excludes_the_current_mark_from_context() {
    let (_dir, core, server) = offline_core();
    send_str(&core, 1, "kana");
    let marked = core.sessions.lock().unwrap()[&1].last_displayed.clone();
    let reply = reply_once(server, "仮名");
    let response = core.handle(EngineRequest::KeyDown {
        session_id: 1,
        vkey: VK_SPACE,
        ch: None,
        shift: false,
        ctrl: false,
        alt: false,
        context: ContextSnapshot {
            left_context: format!("前文。{marked}"),
            ..Default::default()
        },
    });
    assert_eq!(display(response), "仮名");
    assert_eq!(core.sessions.lock().unwrap()[&1].left_context, "前文。");
    reply.join().unwrap();
}

#[test]
fn contextual_conversion_selects_a_homophone_and_keeps_alternatives() {
    let (_dir, mut core, server) = offline_core();
    core.live_convert_enabled = true;
    core.lexicon = Arc::new(Lexicon::from_data("しこう\tword\t思考\t試行\n".into()));
    let reply = reply_once(server, "試行");
    let context = ContextSnapshot {
        left_context: "実験を繰り返す。".into(),
        local_context: "ローカル限定".into(),
        ..Default::default()
    };
    let clauses = core.build_initial_clauses(&context, "shikou.", false, None);
    let request = reply.join().unwrap();
    assert!(request.contains("思考") && request.contains("試行"));
    assert!(request.contains("実験を繰り返す。"));
    assert!(!request.contains("ローカル限定"));
    assert_eq!(clauses[0].current_text(), "試行。");
    assert!(clauses[0].candidates.iter().any(|c| c.text == "思考。"));
}

#[test]
fn contextual_conversion_rejects_echoed_context() {
    let (_dir, mut core, server) = offline_core();
    core.live_convert_enabled = true;
    core.lexicon = Arc::new(Lexicon::from_data("しこう\tword\t思考\t試行\n".into()));
    let reply = reply_once(server, "実験");
    let context = ContextSnapshot {
        left_context: "実験を繰り返す。".into(),
        ..Default::default()
    };
    let clauses = core.build_initial_clauses(&context, "shikou", false, None);
    reply.join().unwrap();
    assert_eq!(clauses[0].current_text(), "思考");
}

#[test]
fn contextual_conversion_scores_the_zenz_proposal_with_dictionary_candidates() {
    let (_dir, mut core, server) = mock_core(true);
    core.lexicon = Arc::new(Lexicon::from_data("しこう\tword\t思考\n".into()));
    let worker = std::thread::spawn(move || {
        let request = server
            .recv_timeout(Duration::from_secs(2))
            .unwrap()
            .unwrap();
        assert_eq!(request.url(), "/zenz");
        request
            .respond(tiny_http::Response::from_string(
                r#"{"choices":[{"text":"試行"}]}"#,
            ))
            .unwrap();
        let mut request = server
            .recv_timeout(Duration::from_secs(2))
            .unwrap()
            .unwrap();
        assert_eq!(request.url(), "/api/chat");
        let mut body = String::new();
        request.as_reader().read_to_string(&mut body).unwrap();
        request
            .respond(tiny_http::Response::from_string(
                r#"{"message":{"content":"試行"}}"#,
            ))
            .unwrap();
        body
    });
    let context = ContextSnapshot {
        left_context: "繰り返し実験する。".into(),
        ..Default::default()
    };
    let clauses = core.build_initial_clauses(&context, "shikou", false, None);
    let prompt = worker.join().unwrap();
    assert!(prompt.contains("試行") && prompt.contains("思考"));
    assert_eq!(clauses[0].current_text(), "試行");
    assert_eq!(
        clauses[0]
            .candidates
            .iter()
            .filter(|c| c.text == "試行")
            .count(),
        1
    );
}

#[test]
fn space_rechecks_a_punctuated_preview_with_context() {
    let (_dir, mut core, server) = offline_core();
    core.live_convert_enabled = true;
    let mut lex = Lexicon::from_data("しこう\tword\t思考\t試行\n".into());
    lex.load_preview("しこう\t思考\n");
    core.lexicon = Arc::new(lex);
    send_str(&core, 1, "shikou.");
    assert_eq!(core.sessions.lock().unwrap()[&1].last_displayed, "思考。");
    let reply = reply_once(server, "試行");
    let response = core.handle(EngineRequest::KeyDown {
        session_id: 1,
        vkey: VK_SPACE,
        ch: None,
        shift: false,
        ctrl: false,
        alt: false,
        context: ContextSnapshot {
            left_context: "実験を繰り返した。".into(),
            ..Default::default()
        },
    });
    assert_eq!(display(response), "試行。");
    assert!(reply.join().unwrap().contains("実験を繰り返した。"));
    assert_eq!(core.sessions.lock().unwrap()[&1].clauses.len(), 1);

    // A repeated conversion uses the full-context result, even when busy.
    core.interactive_count.store(8, Ordering::Relaxed);
    let same = ContextSnapshot {
        left_context: "実験を繰り返した。".into(),
        ..Default::default()
    };
    let cached = core.build_initial_clauses(&same, "shikou.", false, None);
    assert_eq!(cached[0].current_text(), "試行。");

    // With all inference slots occupied the visible spelling remains first.
    send_str(&core, 2, "shikou.");
    let fallback = core.handle(EngineRequest::KeyDown {
        session_id: 2,
        vkey: VK_SPACE,
        ch: None,
        shift: false,
        ctrl: false,
        alt: false,
        context: ContextSnapshot {
            left_context: "思索を繰り返した。".into(),
            ..Default::default()
        },
    });
    assert_eq!(display(fallback), "思考。");
    assert_eq!(core.sessions.lock().unwrap()[&2].clauses[0].selected_index, 0);
}

#[test]
fn live_preview_uses_local_spelling_before_a_verb_ending() {
    let (_dir, mut core, server) = offline_core();
    core.live_convert_enabled = true;
    let mut lex = Lexicon::from_data("かいとう\tword\t回答\t解凍\n".into());
    lex.load_preview("かいとう\t回答\n");
    core.lexicon = Arc::new(lex);
    for ch in "kaitousuru".chars() {
        core.handle(EngineRequest::KeyDown {
            session_id: 1,
            vkey: ch.to_ascii_uppercase() as u16,
            ch: Some(ch),
            shift: false,
            ctrl: false,
            alt: false,
            context: ContextSnapshot {
                local_context: "解凍が必要です。".into(),
                ..Default::default()
            },
        });
    }
    assert_eq!(core.sessions.lock().unwrap()[&1].last_displayed, "解凍する");
    assert!(server.try_recv().unwrap().is_none());
}

#[test]
fn contextual_prompt_includes_short_word_alternatives_and_prefetch() {
    let (_dir, mut core, server) = offline_core();
    core.live_convert_enabled = true;
    let mut lex = Lexicon::from_data("かいとう\tword\t回答\t解凍\n".into());
    lex.load_preview("かいとう\t回答\n");
    core.lexicon = Arc::new(lex);
    cache_piece(&core, "kaitousuru", "解答する");
    let reply = reply_once(server, "解凍する");
    let context = ContextSnapshot {
        left_context: "冷凍食品を買った。".into(),
        ..Default::default()
    };
    let clauses = core.build_initial_clauses(&context, "kaitousuru.", false, None);
    let request = reply.join().unwrap();
    assert!(request.contains("回答する") && request.contains("解凍する"));
    assert!(request.contains("解答する"));
    assert_eq!(clauses[0].current_text(), "解凍する。");
}

#[test]
fn live_phrase_ranks_both_words_from_local_context() {
    let (_dir, mut core, server) = offline_core();
    core.live_convert_enabled = true;
    let mut lex = Lexicon::from_data(
        "かいとう\tword\t回答\t解凍\nせんたく\tword\t選択\t洗濯\n".into(),
    );
    lex.load_preview("かいとう\t回答\nせんたく\t選択\n");
    core.lexicon = Arc::new(lex);
    let context = ContextSnapshot {
        local_context: "先に洗濯を済ませて解凍した。".into(),
        ..Default::default()
    };
    let raw = "kaitoutosentakuwosuru";
    assert_eq!(
        core.render_live_display(1, "kaitoutosentakusuru", 0, &context),
        "解凍と洗濯する"
    );
    assert_eq!(
        core.render_live_display(1, raw, 0, &context),
        "解凍と洗濯をする"
    );
    assert!(server.try_recv().unwrap().is_none());
}

#[test]
fn live_preview_reuses_only_the_matching_contextual_result() {
    let (_dir, mut core, server) = offline_core();
    core.live_convert_enabled = true;
    let mut lex = Lexicon::from_data("かいとう\tword\t回答\t解凍\n".into());
    lex.load_preview("かいとう\t回答\n");
    core.lexicon = Arc::new(lex);
    let left = "冷凍食品を買った。";
    let reply = reply_once(server, "解凍");
    let context = ContextSnapshot {
        left_context: left.into(),
        ..Default::default()
    };
    core.build_initial_clauses(&context, "kaitou", false, None);
    reply.join().unwrap();
    for (previous, expected) in [(left, "解凍"), ("質問を受け取った。", "回答")] {
        let local = ContextSnapshot {
            local_context: previous.into(),
            ..Default::default()
        };
        assert_eq!(core.render_live_display(1, "kaitou", 0, &local), expected);
    }
    assert_eq!(core.contextual_cache.lock().unwrap().len(), 1);
}

#[test]
fn contextual_ranking_combines_agreement_and_preserves_alternatives() {
    let mut best = "機会が増えた。".to_owned();
    let mut alternatives = vec!["機械が増えた。".into(), "機械が増えた。".into()];
    let dictionary = vec!["機械が増えた".to_owned(), "機会が増えた".to_owned()];
    EngineCore::rank_context_candidates(
        &mut best,
        Some(0.25),
        &mut alternatives,
        Some(("機械が増えた。".into(), Some(0.95))),
        &dictionary,
        "。",
    );
    assert_eq!(best, "機械が増えた。");
    assert_eq!(alternatives, ["機会が増えた。"]);
    EngineCore::rank_context_candidates(
        &mut best,
        None,
        &mut alternatives,
        Some(("機会が増えた。".into(), None)),
        &dictionary,
        "。",
    );
    assert_eq!(best, "機械が増えた。");
}

#[test]
fn recent_confirmed_name_wins_in_live_space_and_sentences() {
    let (_dir, mut core, _server) = offline_core();
    core.lexicon = Arc::new(Lexicon::from_data(
        "はな\tgiven\t華\t花\nやまだ\tsurname\t山田\n".into(),
    ));
    core.live_convert_enabled = true;
    core.interactive_count.store(8, Ordering::Relaxed);
    for text in ["山田花", "山田華", "山田華"] {
        core.profiler.record_commit(1, "yamadahana", text);
    }
    for (session_id, left, expected) in [(1, "山田華と山田花", "山田花"), (2, "", "山田華")] {
        let context = ContextSnapshot { local_context: left.into(), ..Default::default() };
        let key = |vkey, ch| core.handle(EngineRequest::KeyDown {
            session_id, vkey, ch, shift: false, ctrl: false, alt: false,
            context: context.clone(),
        });
        for ch in "yamadahana".chars() {
            key(ch.to_ascii_uppercase() as u16, Some(ch));
        }
        assert_eq!(core.sessions.lock().unwrap()[&session_id].last_displayed, expected);
        assert_eq!(display(key(VK_SPACE, None)), expected);
        assert_eq!(
            core.render_live_display(session_id, "yamadahanasann", 1, &context),
            format!("{expected}さん")
        );
        assert_eq!(
            core.restore_names_with_context("yamadahanasan", "山田華さん", &context),
            format!("{expected}さん")
        );
    }
}

#[test]
fn alternative_family_boundaries_are_available_in_space_and_context() {
    let (_dir, mut core, server) = offline_core();
    core.lexicon = Arc::new(Lexicon::from_data(concat!(
        "おり\tgiven\t織\n",
        "しおり\tgiven\t栞\n",
        "たなか\tsurname\t田中\n",
        "たなかし\tsurname\t田中志\n",
    ).into()));
    let context = ContextSnapshot { local_context: "田中栞さん".into(), ..Default::default() };
    assert_eq!(core.lexicon.recent_spelling("たなかしおり", &context).as_deref(), Some("田中栞"));
    let reply = reply_once(server, "たなかしおり");
    send_str(&core, 1, "tanakashiori");
    send_vk(&core, 1, VK_SPACE);
    reply.join().unwrap();
    let sessions = core.sessions.lock().unwrap();
    let candidates = &sessions[&1].clauses[0].candidates;
    assert!(candidates.iter().any(|c| c.text == "田中栞"));
    assert!(candidates.iter().any(|c| c.text == "田中志織"));
}

#[test]
fn unique_person_prefix_requires_a_matching_particle_and_keeps_other_clauses() {
    let (_dir, mut core, _server) = offline_core();
    core.lexicon = Arc::new(Lexicon::from_data(concat!(
        "たなか\tsurname\t田中\n",
        "たなかしおり\tperson\t田中栞\n",
        "ほんだな\tword\t本棚\n",
        "やまだはな\tperson\t山田華\t山田花\n",
    ).into()));
    assert_eq!(core.name_prefix_repair("たなかさんは", "たなかさんは"), Some(("たなか".len(), "田中")));
    assert_eq!(core.name_prefix_repair("たなかさんは", "田中さんは"), None);
    assert_eq!(core.name_prefix_repair("たなかは", "たなかは"), None);
    let text = "田中潮里の本棚";
    assert_eq!(
        core.name_prefix_repair("たなかしおりのほんだなを", text),
        Some(("田中潮里".len(), "田中栞"))
    );
    let mut clauses: Vec<_> = ["田中", "潮里", "の", "本棚"].into_iter().map(|text| {
        ClauseState::new(protocol::Candidate { text: text.into(), label: CandidateKind::AiBest, learned: false })
    }).collect();
    core.repair_displayed_name("tanakashiorinohondanawo", &mut clauses);
    assert_eq!(clauses.iter().map(ClauseState::current_text).collect::<Vec<_>>(), ["田中栞", "の", "本棚"]);
    assert_eq!(clauses[0].candidates[1].text, "田中潮里");
    for reading in ["やまだはなのほん", "たなかしおりがほん", "たなかしおりだけ"] {
        assert_eq!(core.name_prefix_repair(reading, text), None);
    }
}

#[test]
fn space_reviews_a_frozen_japanese_sentence_without_prior_context() {
    let (_dir, mut core, server) = offline_core();
    core.live_convert_enabled = true;
    cache_piece(&core, "kyouha", "今日は");
    cache_piece(&core, "iitenkidesu", "いい天気です");
    send_str(&core, 1, "kyouha,iitenkidesu.");
    let reply = reply_once(server, "今日は、|良い天気です");
    assert_eq!(display(send_vk(&core, 1, VK_SPACE)), "今日は、良い天気です。");
    let request = reply.join().unwrap();
    assert!(request.contains("kyouha,iitenkidesu"));
    assert!(request.contains("きょうは、いいてんきです"));
    assert_eq!(display(send_vk(&core, 1, VK_RIGHT)), "今日は、良い天気です。");
}

#[test]
fn space_keeps_a_frozen_preview_if_the_model_drops_text_or_punctuation() {
    let (_dir, mut core, server) = offline_core();
    core.live_convert_enabled = true;
    let raw = "kyouha,iitenkidesu.";
    cache_piece(&core, "kyouha", "今日は");
    cache_piece(&core, "iitenkidesu", "いい天気です");
    for (id, answer) in [(1, "今日。"), (2, "今日は良い天気です。")] {
        cache_piece(&core, raw, answer);
        send_str(&core, id, raw);
        let preview = core.sessions.lock().unwrap()[&id].last_displayed.clone();
        assert_eq!(preview, "今日は、いい天気です。");
        assert_eq!(display(send_vk(&core, id, VK_SPACE)), preview);
    }
    assert!(server.try_recv().unwrap().is_none());
}
