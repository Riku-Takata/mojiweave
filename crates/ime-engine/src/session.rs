use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use protocol::{Candidate, CandidateKind, CaretRect, ContextSnapshot, EngineRequest, EngineResponse};

use crate::candidate_ui::{CandidateUiHandle, MAX_VISIBLE_ROWS};
use crate::emoji::lookup_emoji_and_kaomoji;
use crate::llm::LlmClient;
use crate::profile::UserProfiler;
use crate::romaji::{
    canonical_acronym, hiragana_to_katakana, pop_one_display_unit, romaji_to_hiragana,
    smart_live_preview,
};
use crate::snippets::PersonalSnippets;
use crate::storage::StructuredStorage;
use crate::training_log::TrainingLogger;

const VK_BACK: u16 = 0x08;
const VK_TAB: u16 = 0x09;
const VK_RETURN: u16 = 0x0D;
const VK_ESCAPE: u16 = 0x1B;
const VK_SPACE: u16 = 0x20;
const VK_LEFT: u16 = 0x25;
const VK_UP: u16 = 0x26;
const VK_RIGHT: u16 = 0x27;
const VK_DOWN: u16 = 0x28;

#[derive(Debug, Clone)]
struct ClauseState {
    candidates: Vec<Candidate>,
    selected_index: usize,
    fetched_alts: bool,
}

impl ClauseState {
    fn new(initial: Candidate) -> Self {
        Self {
            candidates: vec![initial],
            selected_index: 0,
            fetched_alts: false,
        }
    }

    fn current_text(&self) -> &str {
        self.candidates
            .get(self.selected_index)
            .map(|c| c.text.as_str())
            .unwrap_or("")
    }

    fn push_unique(&mut self, text: String, label: CandidateKind) {
        if !text.is_empty() && !self.candidates.iter().any(|c| c.text == text) {
            self.candidates.push(Candidate { text, label });
        }
    }
}

#[derive(Debug, Clone)]
struct LiveCacheEntry {
    raw_prefix: String,
    converted_prefix: String,
    generation: u64,
}

#[derive(Default)]
struct SessionState {
    raw_buffer: String,
    left_context: String,
    last_context: ContextSnapshot,
    /// The initial #1 AI proposal before the user cycled/changed candidates (for DPO logging).
    initial_ai_proposal: Option<String>,
    caret_rect: Option<CaretRect>,
    converting: bool,
    clauses: Vec<ClauseState>,
    active_clause: usize,
    live_gen: u64,
    /// Most recent commit `(raw_buffer, committed_text)` for `Ctrl+Backspace` undo.
    last_commit: Option<(String, String)>,
}

impl SessionState {
    fn full_display_text(&self) -> String {
        if !self.converting || self.clauses.is_empty() {
            return self.raw_buffer.clone();
        }
        self.clauses.iter().map(|c| c.current_text()).collect()
    }

    /// Computes UTF-16 `(start, len)` span of the currently active clause for TSF bold underline.
    fn active_clause_utf16(&self) -> Option<(usize, usize)> {
        if !self.converting || self.clauses.is_empty() {
            return None;
        }
        let active = self.active_clause.min(self.clauses.len() - 1);
        let start: usize = self
            .clauses
            .iter()
            .take(active)
            .map(|c| c.current_text().encode_utf16().count())
            .sum();
        let len = self.clauses[active].current_text().encode_utf16().count();
        Some((start, len))
    }

    fn clause_header(&self) -> Option<String> {
        if !self.converting || self.clauses.len() <= 1 {
            return None;
        }
        let active = self.active_clause.min(self.clauses.len() - 1);
        Some(format!(
            "文節 {}/{}: {}  (←→移動 / Space変換)",
            active + 1,
            self.clauses.len(),
            self.clauses[active].current_text()
        ))
    }

    fn active_candidates(&self) -> (Vec<Candidate>, usize) {
        if let Some(clause) = self.clauses.get(self.active_clause) {
            (clause.candidates.clone(), clause.selected_index)
        } else {
            (vec![], 0)
        }
    }

    fn surrounding_for_active(&self) -> (String, String, String) {
        let mut before = self.left_context.clone();
        for c in self.clauses.iter().take(self.active_clause) {
            before.push_str(c.current_text());
        }
        let target = self
            .clauses
            .get(self.active_clause)
            .map(|c| c.current_text().to_string())
            .unwrap_or_default();
        let after: String = self
            .clauses
            .iter()
            .skip(self.active_clause + 1)
            .map(|c| c.current_text())
            .collect();
        (before, target, after)
    }
}

type ConversionCacheKey = (String, String, String);
type ConversionCacheVal = (Vec<String>, Vec<String>);

pub struct EngineCore {
    sessions: Mutex<HashMap<u64, SessionState>>,
    live_cache: Arc<Mutex<HashMap<u64, LiveCacheEntry>>>,
    conversion_cache: Arc<Mutex<HashMap<ConversionCacheKey, ConversionCacheVal>>>,
    prefetch_gen: Arc<Mutex<HashMap<u64, u64>>>,
    live_convert_enabled: bool,
    llm: Arc<LlmClient>,
    profiler: Arc<UserProfiler>,
    snippets: Arc<PersonalSnippets>,
    training_log: Arc<TrainingLogger>,
    storage: Arc<StructuredStorage>,
    ui: CandidateUiHandle,
}

impl EngineCore {
    pub fn new(
        llm: Arc<LlmClient>,
        profiler: Arc<UserProfiler>,
        snippets: Arc<PersonalSnippets>,
        training_log: Arc<TrainingLogger>,
        storage: Arc<StructuredStorage>,
        ui: CandidateUiHandle,
    ) -> Self {
        let live_convert_enabled = std::env::var("AI_IME_LIVE_CONVERT")
            .map(|v| v != "0" && !v.eq_ignore_ascii_case("false"))
            .unwrap_or(true);
        Self {
            sessions: Mutex::new(HashMap::new()),
            live_cache: Arc::new(Mutex::new(HashMap::new())),
            conversion_cache: Arc::new(Mutex::new(HashMap::new())),
            prefetch_gen: Arc::new(Mutex::new(HashMap::new())),
            live_convert_enabled,
            llm,
            profiler,
            snippets,
            training_log,
            storage,
            ui,
        }
    }

    fn cache_key(context: &ContextSnapshot, raw: &str) -> ConversionCacheKey {
        let app = context.app_name.clone().unwrap_or_default();
        let tail: String = context
            .left_context
            .chars()
            .rev()
            .take(8)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        (app, tail, raw.to_string())
    }

    fn record_commit_all(
        &self,
        session_id: u64,
        context: &ContextSnapshot,
        raw: &str,
        committed: &str,
        commit_method: &str,
        initial_ai_proposal: Option<&str>,
    ) {
        self.profiler.record_commit(session_id, raw, committed);
        if !self.snippets.is_private_value(committed) {
            let kana = romaji_to_hiragana(raw);
            self.training_log.log_commit(context, raw, &kana, committed);
            self.storage
                .record_commit(session_id, context, raw, &kana, committed, commit_method);
            if let Some(rejected) = initial_ai_proposal {
                if rejected != committed {
                    self.storage.record_preference(
                        context,
                        raw,
                        &kana,
                        committed,
                        rejected,
                        "alt_candidate",
                    );
                }
            }
        }
    }

    /// Debounced 180ms speculative prefetch: when the user pauses typing while `gemma4:12b`
    /// is warm in VRAM, pre-computes the conversion in background so `Space` hits in ~0ms!
    fn schedule_speculative_prefetch(&self, session_id: u64, raw: &str, context: &ContextSnapshot) {
        if raw.len() < 3 || !self.llm.is_warm() {
            return;
        }
        let hira = romaji_to_hiragana(raw);
        if !self.snippets.lookup(raw, &hira).is_empty() {
            return;
        }
        let key = Self::cache_key(context, raw);
        if let Ok(cache) = self.conversion_cache.lock() {
            if cache.contains_key(&key) {
                return;
            }
        }

        let my_gen = {
            let mut gens = self.prefetch_gen.lock().unwrap();
            let entry = gens.entry(session_id).or_insert(0);
            *entry = entry.wrapping_add(1);
            *entry
        };

        let gens_arc = self.prefetch_gen.clone();
        let llm = self.llm.clone();
        let profiler = self.profiler.clone();
        let cache_arc = self.conversion_cache.clone();
        let raw_owned = raw.to_string();
        let ctx_owned = context.clone();

        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(180));
            let still_latest = gens_arc
                .lock()
                .ok()
                .and_then(|m| m.get(&session_id).copied())
                == Some(my_gen);
            if !still_latest {
                return;
            }
            let hira = romaji_to_hiragana(&raw_owned);
            let profile_snippet = profiler.format_for_prompt();
            if let Ok((res, elapsed)) =
                llm.convert_segmented(&ctx_owned, &raw_owned, &hira, &profile_snippet)
            {
                if !res.clauses.is_empty() {
                    println!(
                        "[PREFETCH ready] raw=\"{raw_owned}\" -> {:?} ({} ms)",
                        res.clauses,
                        elapsed.as_millis()
                    );
                    if let Ok(mut cache) = cache_arc.lock() {
                        if cache.len() >= 512 {
                            cache.clear();
                        }
                        cache.insert(key, (res.clauses, res.extra_candidates));
                    }
                }
            }
        });
    }

    fn clear_live_cache(&self, session_id: u64) {
        if let Ok(mut cache) = self.live_cache.lock() {
            cache.remove(&session_id);
        }
    }

    /// Returns `true` if `kana` ends on a safe Japanese clause/particle boundary where
    /// `zenz` won't over-predict the next syllable of an unfinished word (preventing bugs
    /// like `de-tabunnse` -> `データ分析` + `ki` -> `データ分析き`).
    fn is_safe_live_boundary(kana: &str) -> bool {
        let Some(last) = kana.chars().last() else {
            return false;
        };
        if matches!(last, '。' | '、' | 'は' | 'が' | 'を' | 'に' | 'で' | 'の' | 'と' | 'も' | 'へ') {
            return true;
        }
        kana.ends_with("です") || kana.ends_with("ます") || kana.ends_with("した")
    }

    /// Renders the 0ms live display text for `raw`, seamlessly stitching any ready
    /// background `zenz` live-kanji prefix with the newly typed tail!
    fn render_live_display(&self, session_id: u64, raw: &str, generation: u64) -> String {
        let preview = smart_live_preview(raw);
        // Never apply Japanese live kanji conversion to English/code input
        if preview == raw {
            return preview;
        }
        if let Ok(cache) = self.live_cache.lock() {
            if let Some(entry) = cache.get(&session_id) {
                if entry.generation == generation && !entry.raw_prefix.is_empty() {
                    if entry.raw_prefix == raw {
                        return entry.converted_prefix.clone();
                    }
                    // Only stitch a prefix with a new tail if the prefix ended at a safe
                    // clause/particle boundary so mid-word predictions never duplicate syllables.
                    let prefix_kana = romaji_to_hiragana(&entry.raw_prefix);
                    if raw.starts_with(&entry.raw_prefix)
                        && Self::is_safe_live_boundary(&prefix_kana)
                    {
                        let tail_raw = &raw[entry.raw_prefix.len()..];
                        let tail_preview = smart_live_preview(tail_raw);
                        return format!("{}{}", entry.converted_prefix, tail_preview);
                    }
                }
            }
        }
        preview
    }

    /// Spawns a non-blocking background `zenz-v3.2-small` (~35-50ms) live kanji conversion
    /// ONLY at safe Japanese clause/particle boundaries so mid-word typing never triggers
    /// ahead-of-caret completion bugs like `データ分析き`.
    fn maybe_spawn_live_convert(&self, session_id: u64, raw: &str, generation: u64) {
        if !self.live_convert_enabled || raw.len() < 4 {
            return;
        }

        let preview = smart_live_preview(raw);
        if preview == raw {
            return;
        }
        let hira = romaji_to_hiragana(raw);
        if !Self::is_safe_live_boundary(&hira) {
            return;
        }
        let kata = hiragana_to_katakana(&hira);
        if kata.is_empty() || kata.chars().any(|c| c.is_ascii_alphabetic()) {
            return;
        }

        // Skip if we already have this exact prefix cached
        if let Ok(cache) = self.live_cache.lock() {
            if let Some(entry) = cache.get(&session_id) {
                if entry.generation == generation && entry.raw_prefix == raw {
                    return;
                }
            }
        }

        let llm = self.llm.clone();
        let cache = self.live_cache.clone();
        let raw_owned = raw.to_string();
        std::thread::spawn(move || {
            let ctx = ContextSnapshot::default();
            let kata_chars = kata.chars().count();
            if let Some((converted, _elapsed)) = llm.convert_zenz(&ctx, &kata) {
                // Truncation guard: reject suspiciously short outputs (< 30% of kana length)
                // so a truncated live conversion can never hide the tail of a long sentence.
                if kata_chars >= 6 && converted.chars().count() * 3 < kata_chars {
                    return;
                }
                if let Ok(mut map) = cache.lock() {
                    let should_update = match map.get(&session_id) {
                        Some(existing) if existing.generation > generation => false,
                        Some(existing)
                            if existing.generation == generation
                                && existing.raw_prefix.len() > raw_owned.len() =>
                        {
                            false
                        }
                        _ => true,
                    };
                    if should_update {
                        map.insert(
                            session_id,
                            LiveCacheEntry {
                                raw_prefix: raw_owned,
                                converted_prefix: converted,
                                generation,
                            },
                        );
                    }
                }
            }
        });
    }

    pub fn handle(&self, req: EngineRequest) -> EngineResponse {
        match req {
            EngineRequest::Reset { session_id } => {
                if let Ok(mut map) = self.sessions.lock() {
                    map.remove(&session_id);
                }
                self.clear_live_cache(session_id);
                self.ui.hide();
                EngineResponse::Cancel
            }
            EngineRequest::UndoLastCommit { session_id } => {
                let mut map = self.sessions.lock().unwrap();
                let st = map.entry(session_id).or_default();
                if let Some((raw, committed)) = st.last_commit.take() {
                    st.raw_buffer = raw.clone();
                    st.converting = false;
                    st.clauses.clear();
                    st.active_clause = 0;
                    st.live_gen = st.live_gen.wrapping_add(1);
                    self.clear_live_cache(session_id);
                    self.ui.hide();
                    return EngineResponse::UndoCommit {
                        delete_utf16_len: committed.encode_utf16().count(),
                        restore_display: smart_live_preview(&raw),
                    };
                }
                EngineResponse::PassThrough
            }
            EngineRequest::FocusChanged {
                session_id,
                focused,
            } => {
                if !focused {
                    if let Ok(mut map) = self.sessions.lock() {
                        map.remove(&session_id);
                    }
                    self.clear_live_cache(session_id);
                    self.ui.hide();
                }
                EngineResponse::PassThrough
            }
            EngineRequest::KeyDown {
                session_id,
                vkey,
                ch,
                shift,
                ctrl,
                alt,
                context,
            } => self.handle_key_down(session_id, vkey, ch, shift, ctrl, alt, context),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_key_down(
        &self,
        session_id: u64,
        vkey: u16,
        ch: Option<char>,
        shift: bool,
        ctrl: bool,
        alt: bool,
        context: ContextSnapshot,
    ) -> EngineResponse {
        if ctrl || alt {
            return EngineResponse::PassThrough;
        }

        // Predictive background VRAM preload on first keystroke after idle (>4 min)
        if ch.is_some() && self.llm.try_claim_preload() {
            let llm_bg = self.llm.clone();
            std::thread::spawn(move || {
                llm_bg.preload_now();
            });
        }

        // 1. Check if this key triggers initial segmented conversion OR lazy per-clause alternative fetch
        enum PendingNetwork {
            None,
            InitialConvert(String),
            ClauseAlts {
                active_idx: usize,
                before: String,
                target: String,
                after: String,
            },
        }

        let pending = {
            let mut map = self.sessions.lock().unwrap();
            let st = map.entry(session_id).or_default();

            if vkey == VK_SPACE && !shift && !st.raw_buffer.is_empty() && !st.converting {
                PendingNetwork::InitialConvert(st.raw_buffer.clone())
            } else if st.converting
                && matches!(vkey, VK_SPACE | VK_TAB | VK_DOWN)
                && !shift
                && st
                    .clauses
                    .get(st.active_clause)
                    .map(|c| !c.fetched_alts)
                    .unwrap_or(false)
            {
                let (before, target, after) = st.surrounding_for_active();
                PendingNetwork::ClauseAlts {
                    active_idx: st.active_clause,
                    before,
                    target,
                    after,
                }
            } else {
                PendingNetwork::None
            }
        };

        match pending {
            PendingNetwork::InitialConvert(raw_to_convert) => {
                let clauses = self.build_initial_clauses(&context, &raw_to_convert);
                let mut map = self.sessions.lock().unwrap();
                let st = map.entry(session_id).or_default();
                st.left_context = context.left_context.clone();
                st.last_context = context.clone();
                if context.caret_rect.is_some() {
                    st.caret_rect = context.caret_rect;
                }
                st.converting = true;
                st.clauses = clauses;
                st.active_clause = 0;

                let display_text = st.full_display_text();
                st.initial_ai_proposal = Some(display_text.clone());
                let (candidates, selected_index) = st.active_candidates();
                let header = st.clause_header();
                let active_clause_utf16 = st.active_clause_utf16();
                self.ui
                    .show(candidates.clone(), selected_index, st.caret_rect, header.clone());
                return EngineResponse::UpdateComposition {
                    display_text,
                    candidates,
                    selected_index,
                    clause_header: header,
                    active_clause_utf16,
                };
            }
            PendingNetwork::ClauseAlts {
                active_idx,
                before,
                target,
                after,
            } => {
                let profile_snippet = self.profiler.format_for_prompt();
                let alts = match self.llm.convert_clause_alternatives(
                    &before,
                    &target,
                    &after,
                    &profile_snippet,
                ) {
                    Ok((list, elapsed)) => {
                        println!(
                            "[CLAUSE_ALT] target=\"{target}\" -> {:?} ({} ms)",
                            list,
                            elapsed.as_millis()
                        );
                        list
                    }
                    Err(err) => {
                        eprintln!("[CLAUSE_ALT fallback] {err}");
                        vec![]
                    }
                };

                let mut map = self.sessions.lock().unwrap();
                let st = map.entry(session_id).or_default();
                if let Some(clause) = st.clauses.get_mut(active_idx) {
                    for alt in alts {
                        clause.push_unique(alt, CandidateKind::AiBest);
                    }
                    clause.fetched_alts = true;
                    if clause.candidates.len() > 1 {
                        clause.selected_index = (clause.selected_index + 1) % clause.candidates.len();
                    }
                }
                let display_text = st.full_display_text();
                let (candidates, selected_index) = st.active_candidates();
                let header = st.clause_header();
                let active_clause_utf16 = st.active_clause_utf16();
                self.ui
                    .show(candidates.clone(), selected_index, st.caret_rect, header.clone());
                return EngineResponse::UpdateComposition {
                    display_text,
                    candidates,
                    selected_index,
                    clause_header: header,
                    active_clause_utf16,
                };
            }
            PendingNetwork::None => {}
        }

        let mut map = self.sessions.lock().unwrap();
        let st = map.entry(session_id).or_default();

        // 2. Active conversion navigation, digit-key quick select, & candidate cycling (0ms local)
        if st.converting {
            // Digit keys '1'..'7' select candidate directly on the current page
            if !shift && (0x31..=0x37).contains(&vkey) {
                let page_offset = (vkey - 0x31) as usize;
                let idx = st
                    .clauses
                    .get(st.active_clause)
                    .map(|c| (c.selected_index / MAX_VISIBLE_ROWS) * MAX_VISIBLE_ROWS + page_offset)
                    .unwrap_or(page_offset);
                let valid = st
                    .clauses
                    .get(st.active_clause)
                    .map(|c| idx < c.candidates.len())
                    .unwrap_or(false);
                if valid {
                    st.clauses[st.active_clause].selected_index = idx;
                    if st.clauses.len() == 1 || st.active_clause + 1 >= st.clauses.len() {
                        let raw = st.raw_buffer.clone();
                        let committed = st.full_display_text();
                        let ctx = st.last_context.clone();
                        let init_prop = st.initial_ai_proposal.clone();
                        let next_gen = st.live_gen.wrapping_add(1);
                        *st = SessionState {
                            live_gen: next_gen,
                            last_commit: Some((raw.clone(), committed.clone())),
                            ..SessionState::default()
                        };
                        self.clear_live_cache(session_id);
                        self.ui.hide();
                        self.record_commit_all(
                            session_id,
                            &ctx,
                            &raw,
                            &committed,
                            "digit",
                            init_prop.as_deref(),
                        );
                        return EngineResponse::Commit { text: committed };
                    } else {
                        st.active_clause += 1;
                        let display_text = st.full_display_text();
                        let (candidates, selected_index) = st.active_candidates();
                        let header = st.clause_header();
                        let active_clause_utf16 = st.active_clause_utf16();
                        self.ui.show(
                            candidates.clone(),
                            selected_index,
                            st.caret_rect,
                            header.clone(),
                        );
                        return EngineResponse::UpdateComposition {
                            display_text,
                            candidates,
                            selected_index,
                            clause_header: header,
                            active_clause_utf16,
                        };
                    }
                }
            }

            match vkey {
                VK_LEFT => {
                    if !st.clauses.is_empty() && st.active_clause > 0 {
                        st.active_clause -= 1;
                    }
                    let display_text = st.full_display_text();
                    let (candidates, selected_index) = st.active_candidates();
                    let header = st.clause_header();
                    let active_clause_utf16 = st.active_clause_utf16();
                    self.ui
                        .show(candidates.clone(), selected_index, st.caret_rect, header.clone());
                    return EngineResponse::UpdateComposition {
                        display_text,
                        candidates,
                        selected_index,
                        clause_header: header,
                        active_clause_utf16,
                    };
                }
                VK_RIGHT => {
                    if !st.clauses.is_empty() && st.active_clause + 1 < st.clauses.len() {
                        st.active_clause += 1;
                    }
                    let display_text = st.full_display_text();
                    let (candidates, selected_index) = st.active_candidates();
                    let header = st.clause_header();
                    let active_clause_utf16 = st.active_clause_utf16();
                    self.ui
                        .show(candidates.clone(), selected_index, st.caret_rect, header.clone());
                    return EngineResponse::UpdateComposition {
                        display_text,
                        candidates,
                        selected_index,
                        clause_header: header,
                        active_clause_utf16,
                    };
                }
                VK_SPACE | VK_TAB | VK_DOWN => {
                    if let Some(clause) = st.clauses.get_mut(st.active_clause) {
                        if !clause.candidates.is_empty() {
                            if shift {
                                clause.selected_index =
                                    (clause.selected_index + clause.candidates.len() - 1)
                                        % clause.candidates.len();
                            } else {
                                clause.selected_index =
                                    (clause.selected_index + 1) % clause.candidates.len();
                            }
                        }
                    }
                    let display_text = st.full_display_text();
                    let (candidates, selected_index) = st.active_candidates();
                    let header = st.clause_header();
                    let active_clause_utf16 = st.active_clause_utf16();
                    self.ui
                        .show(candidates.clone(), selected_index, st.caret_rect, header.clone());
                    return EngineResponse::UpdateComposition {
                        display_text,
                        candidates,
                        selected_index,
                        clause_header: header,
                        active_clause_utf16,
                    };
                }
                VK_UP => {
                    if let Some(clause) = st.clauses.get_mut(st.active_clause) {
                        if !clause.candidates.is_empty() {
                            clause.selected_index =
                                (clause.selected_index + clause.candidates.len() - 1)
                                    % clause.candidates.len();
                        }
                    }
                    let display_text = st.full_display_text();
                    let (candidates, selected_index) = st.active_candidates();
                    let header = st.clause_header();
                    let active_clause_utf16 = st.active_clause_utf16();
                    self.ui
                        .show(candidates.clone(), selected_index, st.caret_rect, header.clone());
                    return EngineResponse::UpdateComposition {
                        display_text,
                        candidates,
                        selected_index,
                        clause_header: header,
                        active_clause_utf16,
                    };
                }
                VK_RETURN => {
                    let raw = st.raw_buffer.clone();
                    let committed = st.full_display_text();
                    let ctx = st.last_context.clone();
                    let init_prop = st.initial_ai_proposal.clone();
                    let next_gen = st.live_gen.wrapping_add(1);
                    *st = SessionState {
                        live_gen: next_gen,
                        last_commit: Some((raw.clone(), committed.clone())),
                        ..SessionState::default()
                    };
                    self.clear_live_cache(session_id);
                    self.ui.hide();
                    self.record_commit_all(
                        session_id,
                        &ctx,
                        &raw,
                        &committed,
                        "space_enter",
                        init_prop.as_deref(),
                    );
                    return EngineResponse::Commit { text: committed };
                }
                VK_ESCAPE => {
                    // Record cancellation so if the user manually re-types & commits parts,
                    // we automatically learn the intended conversion with zero manual effort.
                    self.profiler.record_cancel(session_id, &st.raw_buffer);
                    st.converting = false;
                    st.clauses.clear();
                    st.active_clause = 0;
                    self.ui.hide();
                    return EngineResponse::UpdateComposition {
                        display_text: smart_live_preview(&st.raw_buffer),
                        candidates: vec![],
                        selected_index: 0,
                        clause_header: None,
                        active_clause_utf16: None,
                    };
                }
                VK_BACK => {
                    self.profiler.record_cancel(session_id, &st.raw_buffer);
                    st.converting = false;
                    st.clauses.clear();
                    st.active_clause = 0;
                    self.ui.hide();
                    return EngineResponse::UpdateComposition {
                        display_text: smart_live_preview(&st.raw_buffer),
                        candidates: vec![],
                        selected_index: 0,
                        clause_header: None,
                        active_clause_utf16: None,
                    };
                }
                _ => {
                    if let Some(c) = ch {
                        let raw = st.raw_buffer.clone();
                        let committed = st.full_display_text();
                        let ctx = st.last_context.clone();
                        let init_prop = st.initial_ai_proposal.clone();
                        let next_raw = c.to_string();
                        let next_gen = st.live_gen.wrapping_add(1);
                        let next_display = smart_live_preview(&next_raw);
                        *st = SessionState {
                            raw_buffer: next_raw,
                            caret_rect: st.caret_rect,
                            live_gen: next_gen,
                            ..SessionState::default()
                        };
                        self.clear_live_cache(session_id);
                        self.ui.hide();
                        self.record_commit_all(
                            session_id,
                            &ctx,
                            &raw,
                            &committed,
                            "auto_commit",
                            init_prop.as_deref(),
                        );
                        return EngineResponse::CommitAndStart {
                            commit_text: committed,
                            next_display_text: next_display,
                        };
                    }
                }
            }
        }

        // 3. Normal (pre-conversion) typing: 0ms local response
        if vkey == VK_SPACE && shift {
            if st.raw_buffer.is_empty() {
                return EngineResponse::Commit {
                    text: "\u{3000}".to_string(),
                };
            } else {
                st.raw_buffer.push(' ');
                return EngineResponse::UpdateComposition {
                    display_text: st.raw_buffer.clone(),
                    candidates: vec![],
                    selected_index: 0,
                    clause_header: None,
                    active_clause_utf16: None,
                };
            }
        }

        if vkey == VK_RETURN && !st.raw_buffer.is_empty() {
            let raw = std::mem::take(&mut st.raw_buffer);
            let committed = self.render_live_display(session_id, &raw, st.live_gen);
            st.live_gen = st.live_gen.wrapping_add(1);
            st.last_commit = Some((raw.clone(), committed.clone()));
            self.clear_live_cache(session_id);
            self.record_commit_all(session_id, &context, &raw, &committed, "live_enter", None);
            return EngineResponse::Commit { text: committed };
        }

        if vkey == VK_ESCAPE && !st.raw_buffer.is_empty() {
            self.profiler.record_cancel(session_id, &st.raw_buffer);
            st.raw_buffer.clear();
            st.live_gen = st.live_gen.wrapping_add(1);
            self.clear_live_cache(session_id);
            return EngineResponse::Cancel;
        }

        if vkey == VK_BACK && !st.raw_buffer.is_empty() {
            pop_one_display_unit(&mut st.raw_buffer);
            if st.raw_buffer.is_empty() {
                st.live_gen = st.live_gen.wrapping_add(1);
                self.clear_live_cache(session_id);
                return EngineResponse::Cancel;
            }
            let display = self.render_live_display(session_id, &st.raw_buffer, st.live_gen);
            return EngineResponse::UpdateComposition {
                display_text: display,
                candidates: vec![],
                selected_index: 0,
                clause_header: None,
                active_clause_utf16: None,
            };
        }

        if let Some(c) = ch {
            st.raw_buffer.push(c);
            let display = self.render_live_display(session_id, &st.raw_buffer, st.live_gen);
            self.maybe_spawn_live_convert(session_id, &st.raw_buffer, st.live_gen);
            self.schedule_speculative_prefetch(session_id, &st.raw_buffer, &context);
            return EngineResponse::UpdateComposition {
                display_text: display,
                candidates: vec![],
                selected_index: 0,
                clause_header: None,
                active_clause_utf16: None,
            };
        }

        EngineResponse::PassThrough
    }

    fn build_initial_clauses(&self, context: &ContextSnapshot, raw: &str) -> Vec<ClauseState> {
        let hira = romaji_to_hiragana(raw);
        let kata = hiragana_to_katakana(&hira);

        // 0. Local-only private snippets (0ms, NEVER sent over the network to any LLM!)
        let private_hits = self.snippets.lookup(raw, &hira);
        if !private_hits.is_empty() {
            let mut clause = ClauseState::new(Candidate {
                text: private_hits[0].clone(),
                label: CandidateKind::AiBest,
            });
            for v in private_hits.into_iter().skip(1) {
                clause.push_unique(v, CandidateKind::AiBest);
            }
            clause.push_unique(hira, CandidateKind::Hiragana);
            clause.push_unique(kata, CandidateKind::Katakana);
            clause.push_unique(raw.to_string(), CandidateKind::RawAscii);
            clause.fetched_alts = true;
            return vec![clause];
        }

        let exact_learned = self.profiler.lookup_exact(raw);
        let profile_snippet = self.profiler.format_for_prompt();
        let cache_key = Self::cache_key(context, raw);

        // 1. Check local LRU / Speculative Prefetch cache first (0ms hit!)
        let cached = self
            .conversion_cache
            .lock()
            .ok()
            .and_then(|m| m.get(&cache_key).cloned());

        let (segments, extra_candidates, zenz_res) = if let Some((segs, extra)) = cached {
            println!("[CACHE HIT 0ms] raw=\"{raw}\" -> {:?}", segs);
            (segs, extra, None)
        } else {
            let run_zenz = !kata.chars().any(|c| c.is_ascii_alphabetic());
            let (llm_res, zenz_res) = std::thread::scope(|s| {
                let llm_handle =
                    s.spawn(|| self.llm.convert_segmented(context, raw, &hira, &profile_snippet));
                let zenz_handle = s.spawn(|| {
                    if run_zenz {
                        self.llm.convert_zenz(context, &kata)
                    } else {
                        None
                    }
                });
                (
                    llm_handle
                        .join()
                        .unwrap_or_else(|_| Err("llm thread panicked".to_string())),
                    zenz_handle.join().ok().flatten(),
                )
            });

            let (segments, extra_candidates) = match llm_res {
                Ok((res, elapsed)) if !res.clauses.is_empty() => {
                    println!(
                        "[LLM] raw=\"{raw}\" -> clauses={:?} extra={:?} ({} ms)",
                        res.clauses,
                        res.extra_candidates,
                        elapsed.as_millis()
                    );
                    if let Ok(mut cache) = self.conversion_cache.lock() {
                        if cache.len() >= 512 {
                            cache.clear();
                        }
                        cache.insert(
                            cache_key,
                            (res.clauses.clone(), res.extra_candidates.clone()),
                        );
                    }
                    (res.clauses, res.extra_candidates)
                }
                Ok((_, _)) => (vec![], vec![]),
                Err(err) => {
                    eprintln!("[LLM fallback] {err}");
                    (vec![], vec![])
                }
            };

            if let Some((zenz_text, elapsed)) = &zenz_res {
                println!(
                    "[ZENZ] kata=\"{kata}\" -> \"{zenz_text}\" ({} ms)",
                    elapsed.as_millis()
                );
            }
            (segments, extra_candidates, zenz_res)
        };

        // If the raw input is a canonical tech/research acronym (e.g. "ime" -> "IME", "vram" -> "VRAM"),
        // put it at the very top immediately so it is never mangled.
        if let Some(canon) = canonical_acronym(raw) {
            let mut clause = ClauseState::new(Candidate {
                text: canon.to_string(),
                label: CandidateKind::AiBest,
            });
            for seg in segments {
                clause.push_unique(seg, CandidateKind::AiBest);
            }
            for alt in extra_candidates {
                clause.push_unique(alt, CandidateKind::Kanji);
            }
            clause.push_unique(raw.to_string(), CandidateKind::RawAscii);
            clause.push_unique(hira, CandidateKind::Hiragana);
            clause.push_unique(kata, CandidateKind::Katakana);
            clause.fetched_alts = true;
            return vec![clause];
        }

        // If user has an exact learned correction for this raw input, prioritize it immediately!
        if !exact_learned.is_empty() && segments.len() <= 1 {
            let mut clause = ClauseState::new(Candidate {
                text: exact_learned[0].clone(),
                label: CandidateKind::AiBest,
            });
            for learned in exact_learned.into_iter().skip(1) {
                clause.push_unique(learned, CandidateKind::AiBest);
            }
            for seg in segments {
                clause.push_unique(seg, CandidateKind::AiBest);
            }
            for alt in extra_candidates {
                clause.push_unique(alt, CandidateKind::Kanji);
            }
            if let Some((zenz_text, _)) = zenz_res {
                clause.push_unique(zenz_text, CandidateKind::Kanji);
            }
            for em in lookup_emoji_and_kaomoji(&hira, 21) {
                clause.push_unique(em, CandidateKind::Kanji);
            }
            clause.push_unique(hira, CandidateKind::Hiragana);
            clause.push_unique(kata, CandidateKind::Katakana);
            clause.push_unique(raw.to_string(), CandidateKind::RawAscii);
            clause.fetched_alts = true;
            return vec![clause];
        }

        if segments.len() > 1 {
            segments
                .into_iter()
                .map(|seg| {
                    ClauseState::new(Candidate {
                        text: seg,
                        label: CandidateKind::AiBest,
                    })
                })
                .collect()
        } else {
            let mut clause = if let Some(first) = segments.into_iter().next() {
                ClauseState::new(Candidate {
                    text: first,
                    label: CandidateKind::AiBest,
                })
            } else if let Some((zenz_text, _)) = zenz_res.clone() {
                ClauseState::new(Candidate {
                    text: zenz_text,
                    label: CandidateKind::Kanji,
                })
            } else {
                ClauseState::new(Candidate {
                    text: hira.clone(),
                    label: CandidateKind::Hiragana,
                })
            };

            // Add LLM Line-2 homophone/kanji alternatives first so user sees rich kanji choices immediately!
            for alt in extra_candidates {
                clause.push_unique(alt, CandidateKind::Kanji);
            }
            if let Some((zenz_text, _)) = zenz_res {
                clause.push_unique(zenz_text, CandidateKind::Kanji);
            }
            for em in lookup_emoji_and_kaomoji(&hira, 21) {
                clause.push_unique(em, CandidateKind::Kanji);
            }
            clause.push_unique(hira, CandidateKind::Hiragana);
            clause.push_unique(kata, CandidateKind::Katakana);
            clause.push_unique(raw.to_string(), CandidateKind::RawAscii);
            clause.fetched_alts = clause.candidates.len() > 1;
            vec![clause]
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::LlmConfig;

    fn send_str(core: &EngineCore, sid: u64, s: &str) {
        for ch in s.chars() {
            let vk = ch.to_ascii_uppercase() as u16;
            core.handle(EngineRequest::KeyDown {
                session_id: sid,
                vkey: vk,
                ch: Some(ch),
                shift: false,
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
    fn shift_space_handles_fullwidth_and_raw_space() {
        let tmp = std::env::temp_dir().join(format!(
            "ai_ime_shift_space_test_{}.json",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&tmp);
        let llm = Arc::new(LlmClient::new(LlmConfig::from_env()));
        let profiler = Arc::new(UserProfiler::load_from(tmp.clone()));
        let snippets = Arc::new(PersonalSnippets::load_default());
        let training_log = Arc::new(TrainingLogger::load_default());
        let storage = Arc::new(StructuredStorage::open_at(tmp.with_extension("db")).unwrap());
        let ui = CandidateUiHandle::spawn();
        let core = EngineCore::new(llm, profiler, snippets, training_log, storage, ui);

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
        assert!(matches!(r_raw, EngineResponse::UpdateComposition { ref display_text, .. } if display_text == "docker "));

        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    #[ignore]
    fn live_e2e_multi_candidate_and_auto_learning() {
        let tmp = std::env::temp_dir().join(format!(
            "ai_ime_live_e2e_{}.json",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&tmp);

        let llm = Arc::new(LlmClient::new(LlmConfig::from_env()));
        let profiler = Arc::new(UserProfiler::load_from(tmp.clone()));
        let snippets = Arc::new(PersonalSnippets::load_default());
        let training_log = Arc::new(TrainingLogger::load_default());
        let storage = Arc::new(StructuredStorage::open_at(tmp.with_extension("db")).unwrap());
        let ui = CandidateUiHandle::spawn();
        let core = EngineCore::new(llm, profiler, snippets, training_log, storage, ui);

        // 1. Multi-candidate homophone on first Space + digit '2' quick commit
        send_str(&core, 1, "koukai");
        let r1 = send_vk(&core, 1, VK_SPACE);
        println!("1) koukai + Space -> {:?}", r1);
        let r1_commit = send_vk(&core, 1, 0x32); // '2'
        println!("   Digit '2' -> {:?}", r1_commit);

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
        let _ = send_vk(&core, 2, VK_RETURN);

        // 3. Brand-new compound sentence using the auto-learned term!
        send_str(&core, 3, "tameapakawoutsu");
        let r3 = send_vk(&core, 3, VK_SPACE);
        println!("3) compound 'tameapakawoutsu' -> {:?}", r3);
        let _ = send_vk(&core, 3, VK_RETURN);

        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    #[ignore]
    fn live_e2e_live_convert_and_typos() {
        let tmp = std::env::temp_dir().join(format!(
            "ai_ime_live_conv_e2e_{}.json",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&tmp);
        let llm = Arc::new(LlmClient::new(LlmConfig::from_env()));
        let profiler = Arc::new(UserProfiler::load_from(tmp.clone()));
        let snippets = Arc::new(PersonalSnippets::load_default());
        let training_log = Arc::new(TrainingLogger::load_default());
        let storage = Arc::new(StructuredStorage::open_at(tmp.with_extension("db")).unwrap());
        let ui = CandidateUiHandle::spawn();
        let core = EngineCore::new(llm, profiler, snippets, training_log, storage, ui);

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
        let _ = send_vk(&core, 701, VK_RETURN);

        send_str(&core, 702, "git comit -m fix");
        let r_en = send_vk(&core, 702, VK_SPACE);
        println!("3) Typo 'git comit -m fix' + Space -> {:?}", r_en);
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
        let _ = send_vk(&core, 704, VK_RETURN);

        let _ = std::fs::remove_file(&tmp);
    }
}
