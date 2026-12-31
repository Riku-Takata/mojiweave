use std::time::{Duration, Instant};

use crate::snippets::PrivateValues;

use super::{RemoteProfileEntry, UserProfiler, MAX_PROMPT_ENTRIES, SPLIT_COMMIT_WINDOW};

fn test_profiler() -> (tempfile::TempDir, UserProfiler) {
    let dir = tempfile::tempdir().unwrap();
    let profiler = UserProfiler::load_from_with_device(
        dir.path().join("profile.json"),
        "test-device".to_string(),
    );
    (dir, profiler)
}

#[test]
fn unrelated_commits_do_not_learn_a_cancelled_reading() {
    let (_dir, profiler) = test_profiler();
    let private = PrivateValues::default();
    profiler.record_cancel(1, "tanaka");
    profiler.record_commit(1, "kyou", "今日");
    profiler.record_commit(1, "hare", "晴れ");

    assert!(profiler.lookup_exact("tanaka", &private).is_empty());
    assert!(!profiler
        .format_for_prompt(&private, "")
        .contains("tanaka ->"));
    assert!(profiler
        .export_local_for_sync(&private, 0)
        .iter()
        .all(|entry| entry.raw != "tanaka"));
    assert_eq!(profiler.lookup_exact("kyou", &private), vec!["今日"]);
    assert_eq!(profiler.lookup_exact("hare", &private), vec!["晴れ"]);

    let reloaded = UserProfiler::load_from(profiler.path.clone());
    assert!(reloaded.lookup_exact("tanaka", &private).is_empty());
}

#[test]
fn split_correction_waits_for_the_complete_reading() {
    let (_dir, profiler) = test_profiler();
    let private = PrivateValues::default();
    profiler.record_cancel(1, "tameapaka");
    profiler.record_commit(1, "ta", "溜");
    profiler.record_commit(1, "me", "め");
    assert!(profiler.lookup_exact("tameapaka", &private).is_empty());

    profiler.record_commit(1, "apaka", "アパカ");
    assert_eq!(
        profiler.lookup_exact("tameapaka", &private),
        vec!["溜めアパカ"]
    );
    let entries = profiler.export_local_for_sync(&private, 0);
    let correction = entries.iter().find(|e| e.raw == "tameapaka").unwrap();
    assert_eq!(correction.count, 2);

    profiler.record_commit(1, "kyou", "今日");
    assert_eq!(
        profiler.lookup_exact("tameapaka", &private),
        vec!["溜めアパカ"]
    );
}

#[test]
fn split_correction_accepts_equivalent_romaji_spellings() {
    for (cancelled, first_raw, first_text, last_raw, last_text, expected) in [
        (" SHICHOU ", " SI ", "市", "TYOU", "長", "市長"),
        // Each committed reading is converted separately: shin + ai = しんあい.
        ("shinnai", "shin", "信", "ai", "愛", "信愛"),
    ] {
        let (_dir, profiler) = test_profiler();
        profiler.record_cancel(1, cancelled);
        profiler.record_commit(1, first_raw, first_text);
        profiler.record_commit(1, last_raw, last_text);
        assert_eq!(
            profiler.lookup_exact(cancelled, &PrivateValues::default()),
            vec![expected]
        );
    }
}

#[test]
fn full_reading_in_an_alternate_spelling_stops_split_tracking() {
    let (_dir, profiler) = test_profiler();
    let private = PrivateValues::default();
    profiler.record_cancel(1, "shichou");
    profiler.record_commit(1, "sityou", "市長");
    profiler.record_commit(1, "si", "市");
    profiler.record_commit(1, "tyou", "長");
    assert!(profiler.lookup_exact("shichou", &private).is_empty());
    assert_eq!(profiler.lookup_exact("sityou", &private), vec!["市長"]);
}

#[test]
fn mismatched_or_oversized_split_corrections_stop_tracking() {
    let cases = [
        vec![("kyou", "今日"), ("tame", "溜め"), ("apaka", "アパカ")],
        vec![("tame", "溜め"), ("ashita", "明日"), ("apaka", "アパカ")],
        vec![("tame", "溜め"), ("apakaato", "アパカ後")],
        vec![
            ("tame", "あいうえおかきくけこさしすせそたちつてとなにぬねの"),
            ("apaka", "アパカ"),
        ],
    ];
    for commits in cases {
        let (_dir, profiler) = test_profiler();
        profiler.record_cancel(1, "tameapaka");
        for (raw, text) in commits {
            profiler.record_commit(1, raw, text);
        }
        // A later valid split must not reuse the cancelled conversion.
        profiler.record_commit(1, "tame", "溜め");
        profiler.record_commit(1, "apaka", "アパカ");
        assert!(profiler
            .lookup_exact("tameapaka", &PrivateValues::default())
            .is_empty());
    }
}

#[test]
fn expired_split_correction_is_not_learned() {
    let (_dir, profiler) = test_profiler();
    profiler.record_cancel(1, "tameapaka");
    profiler.record_commit(1, "tame", "溜め");
    {
        let mut trackers = profiler.trackers.lock().unwrap();
        let (_, cancelled_at) = trackers
            .get_mut(&1)
            .unwrap()
            .last_cancelled_raw
            .as_mut()
            .unwrap();
        *cancelled_at = Instant::now() - SPLIT_COMMIT_WINDOW - Duration::from_secs(1);
    }
    profiler.record_commit(1, "apaka", "アパカ");
    assert!(profiler
        .lookup_exact("tameapaka", &PrivateValues::default())
        .is_empty());
}

#[test]
fn split_corrections_are_session_local_and_stop_after_direct_commit() {
    let (_dir, profiler) = test_profiler();
    let private = PrivateValues::default();
    profiler.record_cancel(1, "tameapaka");
    profiler.record_commit(1, "tame", "溜め");
    profiler.record_commit(2, "apaka", "アパカ");
    assert!(profiler.lookup_exact("tameapaka", &private).is_empty());

    profiler.record_commit(1, "tameapaka", "溜めアパカ");
    profiler.record_commit(1, "tame", "ため");
    profiler.record_commit(1, "apaka", "あぱか");
    assert_eq!(
        profiler.lookup_exact("tameapaka", &private),
        vec!["溜めアパカ"]
    );
}

#[test]
fn auto_learns_split_correction_after_cancel() {
    let tmp =
        std::env::temp_dir().join(format!("ai_ime_profile_test_{}.json", std::process::id()));
    let _ = std::fs::remove_file(&tmp);

    let profiler = UserProfiler::load_from(tmp.clone());
    // User types "tameapaka", cancels because AI missed it, then commits "溜め" + "アパカ"
    profiler.record_cancel(1, "tameapaka");
    profiler.record_commit(1, "tame", "溜め");
    profiler.record_commit(1, "apaka", "アパカ");

    let exact = profiler.lookup_exact("tameapaka", &PrivateValues::default());
    assert_eq!(exact, vec!["溜めアパカ"]);
    assert!(profiler
        .format_for_prompt(&PrivateValues::default(), "")
        .contains("tameapaka -> 溜めアパカ"));

    let _ = std::fs::remove_file(&tmp);
}

#[test]
fn merges_remote_device_counts_monotonically_without_double_counting() {
    let tmp = std::env::temp_dir().join(format!(
        "ai_ime_profile_crdt_test_{}.json",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&tmp);

    let profiler = UserProfiler::load_from_with_device(tmp.clone(), "mac".to_string());
    profiler.record_commit(1, "rust", "Rust");
    profiler.record_commit(1, "rust", "Rust");

    let private = PrivateValues::default();
    let remote = vec![
        RemoteProfileEntry {
            device_id: "windows".to_string(),
            raw: "rust".to_string(),
            text: "Rust".to_string(),
            count: 5,
            updated_epoch_secs: 200,
            deleted_epoch_secs: 0,
        },
        // Own device ID is ignored during remote merge
        RemoteProfileEntry {
            device_id: "mac".to_string(),
            raw: "rust".to_string(),
            text: "Rust".to_string(),
            count: 99,
            updated_epoch_secs: 999,
            deleted_epoch_secs: 0,
        },
    ];

    assert_eq!(profiler.merge_remote_entries(&remote, &private), 1);
    // Re-applying same or older count is a no-op
    assert_eq!(profiler.merge_remote_entries(&remote, &private), 0);

    let exported = profiler.export_local_for_sync(&private, 0);
    assert_eq!(exported.len(), 1);
    assert_eq!(exported[0].count, 2); // local count only, not merged sum

    let _ = std::fs::remove_file(&tmp);
}

#[test]
fn prompt_prioritizes_current_input() {
    let (_dir, profiler) = test_profiler();
    profiler.record_commit(1, "issue", "Issue");
    for index in 0..MAX_PROMPT_ENTRIES {
        let word = format!("word{index}");
        profiler.record_commit(1, &word, &word);
        profiler.record_commit(1, &word, &word);
    }
    let prompt = profiler.format_for_prompt(&PrivateValues::default(), "Issuewo");
    assert_eq!(prompt.lines().nth(2), Some("- issue -> Issue"));
}

#[test]
fn delete_entry_tombstone_persists_syncs_and_allows_relearning() {
    let dir = std::env::temp_dir().join(format!(
        "ai_ime_profile_tombstone_test_{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::create_dir_all(&dir);
    let mac_path = dir.join("mac_profile.json");
    let win_path = dir.join("win_profile.json");
    let private = PrivateValues::default();

    let mac = UserProfiler::load_from_with_device(mac_path.clone(), "mac".to_string());
    let win = UserProfiler::load_from_with_device(win_path.clone(), "windows".to_string());

    // Both devices learned a bogus entry
    mac.record_commit(1, "yamada", "関係ない文言");
    win.record_commit(1, "yamada", "関係ない文言");
    assert_eq!(mac.lookup_exact("yamada", &private), vec!["関係ない文言"]);

    // Delete on Mac -> immediately hidden and persisted across reload
    assert!(mac.delete_entry("yamada", "関係ない文言"));
    assert!(!mac.delete_entry("yamada", "関係ない文言"));
    assert!(mac.lookup_exact("yamada", &private).is_empty());
    assert!(!mac.format_for_prompt(&private, "").contains("関係ない文言"));

    let mac_reloaded = UserProfiler::load_from_with_device(mac_path.clone(), "mac".to_string());
    assert!(mac_reloaded.lookup_exact("yamada", &private).is_empty());

    // Export tombstone from Mac and merge into Windows -> suppressed on Windows too
    let exported = mac_reloaded.export_local_for_sync(&private, 0);
    assert_eq!(exported.len(), 1);
    assert!(exported[0].deleted_epoch_secs > 0);
    let remote_from_mac: Vec<RemoteProfileEntry> = exported
        .into_iter()
        .map(|e| RemoteProfileEntry {
            device_id: "mac".to_string(),
            raw: e.raw,
            text: e.text,
            count: e.count,
            updated_epoch_secs: e.updated_epoch_secs,
            deleted_epoch_secs: e.deleted_epoch_secs,
        })
        .collect();
    assert!(win.merge_remote_entries(&remote_from_mac, &private) > 0);
    assert!(win.lookup_exact("yamada", &private).is_empty());

    // Stale count from Windows does NOT resurrect the deleted entry on Mac
    let stale_win = vec![RemoteProfileEntry {
        device_id: "windows".to_string(),
        raw: "yamada".to_string(),
        text: "関係ない文言".to_string(),
        count: 5,
        updated_epoch_secs: 100,
        deleted_epoch_secs: 0,
    }];
    mac_reloaded.merge_remote_entries(&stale_win, &private);
    assert!(mac_reloaded.lookup_exact("yamada", &private).is_empty());

    // Explicitly committing the entry again cleanly resurrects it
    mac_reloaded.record_commit(1, "yamada", "関係ない文言");
    assert_eq!(
        mac_reloaded.lookup_exact("yamada", &private),
        vec!["関係ない文言"]
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn bulk_profile_replay_preserves_deletions_after_reload() {
    let (dir, profiler) = test_profiler();
    let private = PrivateValues::default();
    let remote: Vec<_> = (0..10_000)
        .map(|i| RemoteProfileEntry {
            device_id: "remote".into(),
            raw: format!("word{i}"),
            text: format!("単語{i}"),
            count: 2,
            updated_epoch_secs: 100,
            deleted_epoch_secs: 0,
        })
        .collect();
    assert_eq!(
        profiler.merge_remote_entries(&remote, &private),
        remote.len()
    );
    let deletions: Vec<_> = remote
        .iter()
        .step_by(10)
        .cloned()
        .map(|mut entry| {
            entry.deleted_epoch_secs = 200;
            entry
        })
        .collect();
    assert_eq!(profiler.merge_remote_entries(&deletions, &private), 1000);
    drop(profiler);
    let reloaded =
        UserProfiler::load_from_with_device(dir.path().join("profile.json"), "test-device".into());
    assert_eq!(reloaded.merge_remote_entries(&remote, &private), 0);
    assert!(reloaded.lookup_exact("word9990", &private).is_empty());
    assert_eq!(reloaded.lookup_exact("word9999", &private), ["単語9999"]);
    assert!(reloaded
        .export_local_for_sync(&private, 0)
        .iter()
        .all(|entry| entry.count == 0));
}
