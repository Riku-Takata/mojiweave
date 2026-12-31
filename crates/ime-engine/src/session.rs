use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use protocol::{
    Candidate, CandidateKind, CaretRect, ContextSnapshot, EngineRequest, EngineResponse,
};

use crate::candidate_ui::{CandidateUiHandle, MAX_VISIBLE_ROWS};
use crate::emoji::lookup_emoji_and_kaomoji;
use crate::lexicon::Lexicon;
use crate::llm::LlmClient;
use crate::profile::UserProfiler;
use crate::romaji::{
    canonical_acronym, hiragana_to_katakana, pop_one_display_unit, romaji_to_hiragana,
    smart_live_preview,
};
use crate::snippets::PersonalSnippets;
use crate::storage::StructuredStorage;
use crate::sync::SyncHandle;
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
const VK_DELETE: u16 = 0x2E;

#[derive(Debug)]
struct ClauseState {
    candidates: Vec<Candidate>,
    selected_index: usize,
    fetched_alts: bool,
    pending_alts: Option<mpsc::Receiver<Vec<String>>>,
}

fn split_punctuation(text: &str) -> (&str, &str) {
    let body = text.trim_end_matches(['!', '?', '！', '？']);
    text.split_at(body.len())
}

fn split_learned_punctuation(text: &str) -> (&str, &str) {
    let body = text.trim_end_matches(['。', '、', '！', '？', '!', '?']);
    text.split_at(body.len())
}

fn restore_punctuation(text: &str, suffix: &str) -> String {
    if suffix.is_empty() || text.is_empty() {
        return text.to_owned();
    }
    format!("{}{suffix}", split_punctuation(text).0)
}

impl ClauseState {
    fn new(initial: Candidate) -> Self {
        Self {
            candidates: vec![initial],
            selected_index: 0,
            fetched_alts: false,
            pending_alts: None,
        }
    }

    fn current_text(&self) -> &str {
        self.candidates
            .get(self.selected_index)
            .map(|c| c.text.as_str())
            .unwrap_or("")
    }

    fn push_unique(&mut self, text: String, label: CandidateKind) {
        self.push_unique_with_flag(text, label, false);
    }

    fn push_unique_learned(&mut self, text: String, label: CandidateKind) {
        self.push_unique_with_flag(text, label, true);
    }

    fn push_unique_with_flag(&mut self, text: String, label: CandidateKind, learned: bool) {
        if !text.is_empty() && !self.candidates.iter().any(|c| c.text == text) {
            self.candidates.push(Candidate {
                text,
                label,
                learned,
            });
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
    /// Exact pre-conversion text most recently displayed to the user (WYSIWYG Enter commit).
    last_displayed: String,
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

const INTERACTIVE_WAIT: Duration = Duration::from_millis(300);
const SEGMENTED_WAIT: Duration = Duration::from_millis(800);
const FALLBACK_WAIT: Duration = Duration::from_secs(2);

// Slow endpoints can outlive the key event. Bound outstanding requests per engine.
struct InteractiveSlot(Arc<AtomicUsize>);

impl Drop for InteractiveSlot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

pub struct EngineCore {
    interactive_count: Arc<AtomicUsize>,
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
    lexicon: Arc<Lexicon>,
    ui: CandidateUiHandle,
    sync: Option<Arc<SyncHandle>>,
}

impl EngineCore {
    pub fn new(
        llm: Arc<LlmClient>,
        profiler: Arc<UserProfiler>,
        snippets: Arc<PersonalSnippets>,
        training_log: Arc<TrainingLogger>,
        storage: Arc<StructuredStorage>,
        lexicon: Lexicon,
        ui: CandidateUiHandle,
    ) -> Self {
        let live_convert_enabled = std::env::var("AI_IME_LIVE_CONVERT")
            .map(|v| v != "0" && !v.eq_ignore_ascii_case("false"))
            .unwrap_or(true);
        Self {
            sessions: Mutex::new(HashMap::new()),
            live_cache: Arc::new(Mutex::new(HashMap::new())),
            interactive_count: Arc::default(),
            conversion_cache: Arc::new(Mutex::new(HashMap::new())),
            prefetch_gen: Arc::new(Mutex::new(HashMap::new())),
            live_convert_enabled,
            llm,
            profiler,
            snippets,
            training_log,
            storage,
            lexicon: Arc::new(lexicon),
            ui,
            sync: None,
        }
    }

    pub fn with_sync(mut self, sync: Option<Arc<SyncHandle>>) -> Self {
        self.sync = sync;
        self
    }

    fn start_interactive<T: Send + 'static>(
        &self,
        request: impl FnOnce() -> T + Send + 'static,
    ) -> Option<mpsc::Receiver<T>> {
        let slot = InteractiveSlot(self.interactive_count.clone());
        if self.interactive_count.fetch_add(1, Ordering::Relaxed) >= 8 {
            return None;
        }
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new()
            .spawn(move || {
                let _slot = slot;
                let _ = tx.send(request());
            })
            .ok()?;
        Some(rx)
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
        let private = self.snippets.private_values();
        // A rejected first choice also goes to DPO, even if the final choice is public.
        if private.contains_in(raw)
            || private.contains_in(committed)
            || initial_ai_proposal.is_some_and(|text| private.contains_in(text))
        {
            return;
        }
        self.profiler.record_commit(session_id, raw, committed);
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
        if let Some(sync) = &self.sync {
            sync.notify_activity();
        }
    }

    /// Prefetch at safe boundaries or after a 180ms pause while `gemma4:12b`
    /// is warm in VRAM, pre-computes the conversion in background so `Space` hits in ~0ms!
    fn schedule_speculative_prefetch(&self, session_id: u64, raw: &str, context: &ContextSnapshot) {
        if raw.len() < 3 || !self.llm.is_warm() {
            return;
        }
        let hira = romaji_to_hiragana(raw);
        if !self.snippets.lookup(raw, &hira).is_empty() {
            return;
        }
        let (body, _) = split_punctuation(raw);
        if body.is_empty() {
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
        let lexicon = self.lexicon.clone();
        let profiler = self.profiler.clone();
        let snippets = self.snippets.clone();
        let cache_arc = self.conversion_cache.clone();
        let raw_owned = raw.to_string();
        let mut ctx_owned = context.clone();

        let at_boundary = Self::is_safe_live_boundary(&hira);
        let prefetch = move || {
            if !at_boundary {
                std::thread::sleep(Duration::from_millis(180));
            }
            let still_latest = gens_arc
                .lock()
                .ok()
                .and_then(|m| m.get(&session_id).copied())
                == Some(my_gen);
            if !still_latest {
                return;
            }
            let hira = romaji_to_hiragana(&raw_owned);
            let private = snippets.private_values();
            if private.contains_in(&raw_owned) || !snippets.lookup(&raw_owned, &hira).is_empty() {
                return;
            }
            private.clear_sensitive_fields(&mut ctx_owned);
            let profile_snippet = profiler.format_for_prompt(&private, &raw_owned);
            let (reading, suffix) = split_punctuation(&hira);
            if let Ok((mut res, elapsed)) = llm.convert_segmented(
                "prefetch",
                &ctx_owned,
                split_punctuation(&raw_owned).0,
                reading,
                &profile_snippet,
            ) {
                Self::normalize_model_result(&lexicon, reading, suffix, &mut res);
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
        };
        if at_boundary {
            self.start_interactive(prefetch);
        } else {
            std::thread::spawn(prefetch);
        }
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
        if matches!(last, '!' | '?' | '！' | '？' | '。' | '、')
            || kana.ends_with("です")
            || kana.ends_with("ます")
            || kana.ends_with("した")
        {
            return true;
        }
        // Require at least 4 kana before triggering on single-char particles so short
        // mid-word prefixes like "たの"(tanoshii), "とも"(tomodachi), or "なが"(nagai)
        // do not fire live conversion mid-word and conflict with rapid typing.
        kana.chars().count() >= 4
            && matches!(
                last,
                'は' | 'が' | 'を' | 'に' | 'で' | 'の' | 'と' | 'も' | 'へ'
            )
    }

    fn is_complete_live_result(kana: &str, converted: &str) -> bool {
        let length = kana.chars().count();
        let conv_len = converted.chars().count();
        if converted.is_empty() || (length >= 6 && conv_len * 3 < length) {
            return false;
        }
        // Reject ahead-of-caret AI over-prediction / hallucinated suffixes that would
        // conflict with the user's ongoing typing.
        if conv_len > length + 1 {
            return false;
        }
        let (_, suffix) = split_punctuation(kana);
        if !suffix.is_empty() {
            return split_punctuation(converted).1 == suffix;
        }
        // Reject invented sentence-ending punctuation that the user has not typed.
        if !split_punctuation(converted).1.is_empty() {
            return false;
        }
        // A prediction past the typed boundary would overlap the next keystrokes.
        if Self::is_safe_live_boundary(kana) {
            return kana.chars().last() == converted.chars().last();
        }
        true
    }

    fn render_live_display(
        &self,
        session_id: u64,
        raw: &str,
        generation: u64,
        context: &ContextSnapshot,
    ) -> String {
        let preview = smart_live_preview(raw);
        if let Some(learned) = self
            .profiler
            .live_preview(raw, &self.snippets.private_values())
        {
            if self.live_convert_enabled {
                if let Ok(cache) = self.live_cache.lock() {
                    if let Some(entry) = cache.get(&session_id) {
                        if entry.generation == generation
                            && entry.raw_prefix == raw
                            && entry.converted_prefix.starts_with(
                                learned.trim_end_matches(|c: char| !c.is_ascii_alphabetic()),
                            )
                        {
                            return entry.converted_prefix.clone();
                        }
                    }
                }
            }
            return learned;
        }
        // Never apply Japanese live kanji conversion to English/code input
        if preview == raw {
            return preview;
        }
        if self.live_convert_enabled {
            let key = Self::cache_key(context, raw);
            let prefetched = self
                .conversion_cache
                .try_lock()
                .ok()
                .and_then(|cache| cache.get(&key).map(|(segments, _)| segments.concat()));
            if let Some(text) = prefetched {
                let hira = romaji_to_hiragana(raw);
                if Self::is_complete_live_result(&hira, &text)
                    && self.snippets.lookup(raw, &hira).is_empty()
                    && !self.snippets.private_values().contains_in(raw)
                {
                    return text;
                }
            }
        }
        if let Ok(cache) = self.live_cache.lock() {
            if let Some(entry) = cache.get(&session_id) {
                if entry.generation == generation && !entry.raw_prefix.is_empty() {
                    if entry.raw_prefix == raw {
                        return entry.converted_prefix.clone();
                    }
                    // Only stitch a prefix with a new tail if the prefix ended at a safe
                    // clause/particle boundary so mid-word predictions never duplicate syllables.
                    let prefix_kana = smart_live_preview(&entry.raw_prefix);
                    if raw.starts_with(&entry.raw_prefix)
                        && Self::is_safe_live_boundary(&prefix_kana)
                    {
                        // Keep the full input's Japanese/English classification for the tail.
                        if let Some(tail) = preview.strip_prefix(&prefix_kana) {
                            return format!("{}{}", entry.converted_prefix, tail);
                        }
                    }
                }
            }
        }
        preview
    }

    /// Spawns a non-blocking background `zenz-v3.2-small` (~35-50ms) live kanji conversion
    /// ONLY at safe Japanese clause/particle boundaries so mid-word typing never triggers
    /// ahead-of-caret completion bugs like `データ分析き`.
    fn maybe_spawn_live_convert(
        &self,
        session_id: u64,
        raw: &str,
        generation: u64,
        context: &ContextSnapshot,
    ) {
        if !self.live_convert_enabled || raw.len() < 4 {
            return;
        }

        let private = self.snippets.private_values();
        let learned = self.profiler.live_preview(raw, &private);
        if learned.is_none() && smart_live_preview(raw) == raw {
            return;
        }
        let hira = romaji_to_hiragana(raw);
        if !Self::is_safe_live_boundary(&hira)
            || !self.snippets.lookup(raw, &hira).is_empty()
            || private.contains_in(raw)
        {
            return;
        }
        let split = if learned.is_some() {
            split_learned_punctuation
        } else {
            split_punctuation
        };
        let hira = learned.unwrap_or(hira);
        let tail_start = hira
            .rfind(|c: char| c.is_ascii_alphabetic())
            .map_or(0, |index| index + 1);
        let kata = hiragana_to_katakana(split(&hira[tail_start..]).0);
        if kata.is_empty() {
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
        // handle_key_down has already filtered sensitive context fields.
        let ctx = ContextSnapshot {
            left_context: context.left_context.clone(),
            ..ContextSnapshot::default()
        };
        std::thread::spawn(move || {
            if let Some((converted, _elapsed)) = llm.convert_zenz("live_zenz", &ctx, &kata) {
                let (prefix, tail) = hira.split_at(tail_start);
                let converted = restore_punctuation(&converted, split(tail).1);
                // Truncation guard: reject suspiciously short outputs (< 30% of kana length)
                // so a truncated live conversion can never hide the tail of a long sentence.
                if !Self::is_complete_live_result(tail, &converted) {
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
                                converted_prefix: format!("{prefix}{converted}"),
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
                    let restore_display = smart_live_preview(&raw);
                    st.last_displayed = restore_display.clone();
                    self.clear_live_cache(session_id);
                    self.ui.hide();
                    return EngineResponse::UndoCommit {
                        delete_utf16_len: committed.encode_utf16().count(),
                        restore_display,
                    };
                }
                EngineResponse::PassThrough
            }
            EngineRequest::DeleteLearnedCandidate {
                session_id,
                candidate_index,
            } => {
                let mut map = self.sessions.lock().unwrap();
                let st = map.entry(session_id).or_default();
                self.delete_learned_candidate_locked(session_id, st, Some(candidate_index))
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
        mut context: ContextSnapshot,
    ) -> EngineResponse {
        if ctrl || alt {
            return EngineResponse::PassThrough;
        }

        if !context.left_context.is_empty()
            || context.window_title.is_some()
            || context.app_name.is_some()
        {
            self.snippets
                .private_values()
                .clear_sensitive_fields(&mut context);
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
            InitialConvert(String, bool, u64),
            ClauseAlts {
                active_idx: usize,
                before: String,
                target: String,
                after: String,
                full_kana: String,
            },
        }

        let pending = {
            let mut map = self.sessions.lock().unwrap();
            let st = map.entry(session_id).or_default();

            if matches!(vkey, VK_SPACE | VK_TAB)
                && !shift
                && !st.raw_buffer.is_empty()
                && !st.converting
            {
                PendingNetwork::InitialConvert(st.raw_buffer.clone(), vkey == VK_TAB, st.live_gen)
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
                let full_kana = romaji_to_hiragana(&st.raw_buffer);
                PendingNetwork::ClauseAlts {
                    active_idx: st.active_clause,
                    before,
                    target,
                    after,
                    full_kana,
                }
            } else {
                PendingNetwork::None
            }
        };

        match pending {
            PendingNetwork::InitialConvert(raw_to_convert, names_only, generation) => {
                let clauses = self.build_initial_clauses(
                    &context,
                    &raw_to_convert,
                    names_only,
                    Some((session_id, generation)),
                );
                if clauses.is_empty() {
                    return EngineResponse::PassThrough;
                }
                let mut map = self.sessions.lock().unwrap();
                let st = map.entry(session_id).or_default();
                st.left_context = context.left_context.clone();
                st.last_context = context.clone();
                st.caret_rect = context.caret_rect;
                st.converting = true;
                st.clauses = clauses;
                st.active_clause = 0;

                let display_text = st.full_display_text();
                st.initial_ai_proposal = Some(display_text.clone());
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
            PendingNetwork::ClauseAlts {
                active_idx,
                before,
                target,
                after,
                full_kana,
            } => {
                let (target, suffix) = split_punctuation(&target);
                let lex_match = self
                    .lexicon
                    .clause_alternatives(target, split_punctuation(&full_kana).0);
                let reading_hint = lex_match.as_ref().map(|(r, _)| r.as_str());
                let profile_snippet = self
                    .profiler
                    .format_for_prompt(&self.snippets.private_values(), target);
                let llm = self.llm.clone();
                let target = target.to_owned();
                let model_suffix = suffix.to_owned();
                let reading = reading_hint.map(str::to_owned);
                let mut pending = self.start_interactive(move || {
                    let (list, _) = llm
                        .convert_clause_alternatives(
                            &before,
                            &target,
                            &after,
                            reading.as_deref(),
                            &profile_snippet,
                        )
                        .unwrap_or_default();
                    list.into_iter()
                        .map(|alt| restore_punctuation(&alt, &model_suffix))
                        .collect::<Vec<_>>()
                });
                let alts = match pending.as_ref().map(|rx| rx.recv_timeout(INTERACTIVE_WAIT)) {
                    Some(Err(mpsc::RecvTimeoutError::Timeout)) => vec![],
                    result => {
                        pending = None;
                        result.and_then(Result::ok).unwrap_or_default()
                    }
                };

                let mut map = self.sessions.lock().unwrap();
                let st = map.entry(session_id).or_default();
                if let Some(clause) = st.clauses.get_mut(active_idx) {
                    clause.pending_alts = pending;
                    for alt in alts {
                        clause.push_unique(alt, CandidateKind::AiBest);
                    }
                    if let Some((_, lex_alts)) = lex_match {
                        for alt in lex_alts.into_iter().take(3 * MAX_VISIBLE_ROWS) {
                            clause.push_unique(
                                restore_punctuation(&alt, suffix),
                                CandidateKind::Kanji,
                            );
                        }
                    }
                    clause.fetched_alts = true;
                    if clause.candidates.len() > 1 {
                        clause.selected_index =
                            (clause.selected_index + 1) % clause.candidates.len();
                    }
                }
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
                VK_BACK | VK_DELETE if shift => {
                    return self.delete_learned_candidate_locked(session_id, st, None);
                }
                VK_LEFT => {
                    if !st.clauses.is_empty() && st.active_clause > 0 {
                        st.active_clause -= 1;
                    }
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
                VK_RIGHT => {
                    if !st.clauses.is_empty() && st.active_clause + 1 < st.clauses.len() {
                        st.active_clause += 1;
                    }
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
                VK_SPACE | VK_TAB | VK_DOWN => {
                    if let Some(clause) = st.clauses.get_mut(st.active_clause) {
                        if let Some(rx) = &clause.pending_alts {
                            match rx.try_recv() {
                                Ok(alts) => {
                                    clause.pending_alts = None;
                                    for alt in alts {
                                        clause.push_unique(alt, CandidateKind::AiBest);
                                    }
                                }
                                Err(mpsc::TryRecvError::Disconnected) => clause.pending_alts = None,
                                Err(mpsc::TryRecvError::Empty) => {}
                            }
                        }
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
                    let display = smart_live_preview(&st.raw_buffer);
                    st.last_displayed = display.clone();
                    self.ui.hide();
                    return EngineResponse::UpdateComposition {
                        display_text: display,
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
                    let display = smart_live_preview(&st.raw_buffer);
                    st.last_displayed = display.clone();
                    self.ui.hide();
                    return EngineResponse::UpdateComposition {
                        display_text: display,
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
                            last_displayed: next_display.clone(),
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
                st.last_displayed = st.raw_buffer.clone();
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
            let displayed = std::mem::take(&mut st.last_displayed);
            // WYSIWYG: commit the exact pre-conversion string already shown on screen,
            // never swapping it for a late background prefetch/live_zenz result on Enter.
            let committed = if !displayed.is_empty() {
                displayed
            } else {
                self.render_live_display(session_id, &raw, st.live_gen, &context)
            };
            st.live_gen = st.live_gen.wrapping_add(1);
            st.last_commit = Some((raw.clone(), committed.clone()));
            self.clear_live_cache(session_id);
            self.record_commit_all(session_id, &context, &raw, &committed, "live_enter", None);
            return EngineResponse::Commit { text: committed };
        }

        if vkey == VK_ESCAPE && !st.raw_buffer.is_empty() {
            self.profiler.record_cancel(session_id, &st.raw_buffer);
            st.raw_buffer.clear();
            st.last_displayed.clear();
            st.live_gen = st.live_gen.wrapping_add(1);
            self.clear_live_cache(session_id);
            return EngineResponse::Cancel;
        }

        if vkey == VK_BACK && !st.raw_buffer.is_empty() {
            pop_one_display_unit(&mut st.raw_buffer);
            if st.raw_buffer.is_empty() {
                st.last_displayed.clear();
                st.live_gen = st.live_gen.wrapping_add(1);
                self.clear_live_cache(session_id);
                return EngineResponse::Cancel;
            }
            let display =
                self.render_live_display(session_id, &st.raw_buffer, st.live_gen, &context);
            st.last_displayed = display.clone();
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
            let display =
                self.render_live_display(session_id, &st.raw_buffer, st.live_gen, &context);
            st.last_displayed = display.clone();
            self.maybe_spawn_live_convert(session_id, &st.raw_buffer, st.live_gen, &context);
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

    fn delete_learned_candidate_locked(
        &self,
        session_id: u64,
        st: &mut SessionState,
        target_index: Option<usize>,
    ) -> EngineResponse {
        if !st.converting {
            return EngineResponse::PassThrough;
        }
        let Some(clause) = st.clauses.get_mut(st.active_clause) else {
            return EngineResponse::PassThrough;
        };
        let idx = target_index.unwrap_or(clause.selected_index);
        let Some(candidate) = clause.candidates.get(idx) else {
            return EngineResponse::PassThrough;
        };

        let text = candidate.text.clone();
        if self.profiler.delete_entry(&st.raw_buffer, &text) {
            let cache_key = Self::cache_key(&st.last_context, &st.raw_buffer);
            if let Ok(mut cache) = self.conversion_cache.lock() {
                cache.remove(&cache_key);
            }
            self.clear_live_cache(session_id);
            if let Some(sync) = &self.sync {
                sync.notify_activity();
            }

            if clause.candidates.len() == 1 {
                let fallback = romaji_to_hiragana(&st.raw_buffer);
                if !fallback.is_empty() && fallback != text {
                    clause.push_unique(fallback, CandidateKind::Hiragana);
                } else {
                    clause.push_unique(st.raw_buffer.clone(), CandidateKind::RawAscii);
                }
            }
            if clause.candidates.len() > 1 {
                clause.candidates.remove(idx);
                if idx < clause.selected_index {
                    clause.selected_index -= 1;
                } else if clause.selected_index >= clause.candidates.len() {
                    clause.selected_index = clause.candidates.len() - 1;
                }
            } else if let Some(only) = clause.candidates.first_mut() {
                only.learned = false;
            }
        }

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
        EngineResponse::UpdateComposition {
            display_text,
            candidates,
            selected_index,
            clause_header: header,
            active_clause_utf16,
        }
    }

    fn name_clauses(&self, reading: &str) -> Vec<ClauseState> {
        fn clause(values: Vec<&str>) -> ClauseState {
            let mut result = ClauseState::new(Candidate {
                text: values[0].into(),
                label: CandidateKind::Kanji,
                learned: false,
            });
            for text in values.into_iter().skip(1) {
                result.push_unique(text.into(), CandidateKind::Kanji);
            }
            result.fetched_alts = true;
            result
        }
        if let Some((surname, given)) = self.lexicon.split_name(reading) {
            return vec![clause(surname), clause(given)];
        }
        let mut names = self.lexicon.lookup(reading, "person");
        names.extend(self.lexicon.lookup(reading, "surname"));
        names.extend(self.lexicon.lookup(reading, "given"));
        if names.is_empty() {
            return vec![];
        }
        vec![clause(names)]
    }

    fn normalize_model_result(
        lexicon: &Lexicon,
        reading: &str,
        suffix: &str,
        result: &mut crate::llm::ConversionResult,
    ) {
        // Some models put whole-reading alternatives on the first line.
        if result.clauses.len() > 1 {
            let words = lexicon.lookup(reading, "word");
            if result
                .clauses
                .iter()
                .all(|text| words.contains(&text.as_str()))
            {
                let mut alternatives = result.clauses.split_off(1);
                alternatives.append(&mut result.extra_candidates);
                result.extra_candidates = alternatives;
            }
        }
        Self::restore_model_suffix(&mut result.clauses, &mut result.extra_candidates, suffix);
    }

    fn restore_model_suffix(clauses: &mut Vec<String>, extras: &mut [String], suffix: &str) {
        if suffix.is_empty() {
            return;
        }
        while clauses
            .last()
            .is_some_and(|text| split_punctuation(text).0.is_empty())
        {
            clauses.pop();
        }
        if let Some(last) = clauses.last_mut() {
            *last = restore_punctuation(last, suffix);
        }
        for extra in extras {
            *extra = restore_punctuation(extra, suffix);
        }
    }

    fn learned_clauses(
        &self,
        context: &ContextSnapshot,
        raw: &str,
        preview: String,
        live_session: Option<(u64, u64)>,
    ) -> Vec<ClauseState> {
        let fallback = live_session.map_or_else(
            || preview.clone(),
            |(id, generation)| self.render_live_display(id, raw, generation, context),
        );
        let (body, suffix) = split_learned_punctuation(&preview);
        let deadline = Instant::now() + INTERACTIVE_WAIT;
        let mut converted = String::new();
        let mut rest = body;
        while !rest.is_empty() {
            let ascii = rest.as_bytes()[0].is_ascii_alphabetic();
            let end = rest
                .find(|c: char| c.is_ascii_alphabetic() != ascii)
                .unwrap_or(rest.len());
            let (part, tail) = rest.split_at(end);
            if ascii {
                converted.push_str(part);
            } else {
                let kata = hiragana_to_katakana(part);
                let llm = self.llm.clone();
                let ctx = context.clone();
                let result = self
                    .start_interactive(move || llm.convert_zenz("zenz", &ctx, &kata))
                    .and_then(|rx| {
                        rx.recv_timeout(deadline.saturating_duration_since(Instant::now()))
                            .ok()
                    })
                    .flatten();
                let Some((text, _)) =
                    result.filter(|(text, _)| Self::is_complete_live_result(part, text))
                else {
                    converted = fallback.trim_end_matches(suffix).to_owned();
                    break;
                };
                converted.push_str(&text);
            }
            rest = tail;
        }
        let mut clause = ClauseState::new(Candidate {
            text: restore_punctuation(&converted, suffix),
            label: CandidateKind::AiBest,
            learned: false,
        });
        clause.push_unique(preview, CandidateKind::Hiragana);
        clause.push_unique(raw.to_owned(), CandidateKind::RawAscii);
        vec![clause]
    }

    fn build_initial_clauses(
        &self,
        context: &ContextSnapshot,
        raw: &str,
        names_only: bool,
        live_session: Option<(u64, u64)>,
    ) -> Vec<ClauseState> {
        let hira = romaji_to_hiragana(raw);
        let kata = hiragana_to_katakana(&hira);

        // 0. Local-only private snippets (0ms, NEVER sent over the network to any LLM!)
        let private_hits = self.snippets.lookup(raw, &hira);
        if !private_hits.is_empty() {
            let mut clause = ClauseState::new(Candidate {
                text: private_hits[0].clone(),
                label: CandidateKind::AiBest,
                learned: false,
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

        let private = self.snippets.private_values();
        if private.contains_in(raw) {
            let mut clause = ClauseState::new(Candidate {
                text: raw.to_string(),
                label: CandidateKind::RawAscii,
                learned: false,
            });
            clause.fetched_alts = true;
            return vec![clause];
        }
        let (body, _) = split_punctuation(raw);
        let (reading, suffix) = split_punctuation(&hira);
        if body.is_empty() {
            let mut clause = ClauseState::new(Candidate {
                text: hira.clone(),
                label: CandidateKind::Hiragana,
                learned: false,
            });
            clause.push_unique(
                hira.replace('！', "!").replace('？', "?"),
                CandidateKind::RawAscii,
            );
            let emojis: &[&str] = match hira.as_str() {
                "！" => &["❗", "❕"],
                "！！" => &["‼️"],
                "？" => &["❓", "❔"],
                "！？" => &["⁉️"],
                _ => &[],
            };
            for emoji in emojis {
                clause.push_unique(emoji.to_string(), CandidateKind::Kanji);
            }
            clause.fetched_alts = true;
            return vec![clause];
        }
        if names_only {
            return self.name_clauses(&hira);
        }
        let exact_learned = self.profiler.lookup_exact(raw, &private);
        let learned = exact_learned
            .is_empty()
            .then(|| self.profiler.live_preview(raw, &private))
            .flatten();
        let preserves_learned = |segments: &[String]| {
            let Some(preview) = &learned else { return true };
            let joined = segments.concat();
            let mut rest = joined.as_str();
            for word in preview
                .split(|c: char| !c.is_ascii_alphabetic())
                .filter(|s| !s.is_empty())
            {
                let Some((_, tail)) = rest.split_once(word) else {
                    return false;
                };
                rest = tail;
            }
            true
        };
        let profile_snippet = self.profiler.format_for_prompt(&private, raw);
        let cache_key = Self::cache_key(context, raw);

        // 1. Check local LRU / Speculative Prefetch cache first (0ms hit!)
        let cached = self.conversion_cache.lock().ok().and_then(|cache| {
            cache
                .get(&cache_key)
                .filter(|(segs, _)| preserves_learned(segs))
                .or_else(|| {
                    let mut prefetch_key = cache_key.clone();
                    prefetch_key.1.clear();
                    cache
                        .get(&prefetch_key)
                        .filter(|(segs, _)| preserves_learned(segs))
                })
                .cloned()
        });

        let mut learned_fallback = None;
        let (segments, extra_candidates, zenz_res) = if let Some((segs, extra)) = cached {
            crate::diagnostics::conversion("cache_hit");
            println!("[CACHE HIT 0ms] raw=\"{raw}\" -> {:?}", segs);
            (segs, extra, None)
        } else {
            let started = Instant::now();
            let deadline = started + INTERACTIVE_WAIT;
            let llm = self.llm.clone();
            let lexicon = self.lexicon.clone();
            let cache = self.conversion_cache.clone();
            let ctx = context.clone();
            let model_body = body.to_owned();
            let long_reading = reading.chars().count() >= 4;
            let reading = reading.to_owned();
            let model_suffix = suffix.to_owned();
            let key = cache_key.clone();
            let model = self.start_interactive(move || {
                if let Ok((mut res, _)) = llm.convert_segmented(
                    "segmented",
                    &ctx,
                    &model_body,
                    &reading,
                    &profile_snippet,
                ) {
                    if !res.clauses.is_empty() {
                        Self::normalize_model_result(&lexicon, &reading, &model_suffix, &mut res);
                        if let Ok(mut cache) = cache.lock() {
                            if cache.len() >= 512 {
                                cache.clear();
                            }
                            cache.insert(key, (res.clauses, res.extra_candidates));
                        }
                    }
                }
            });
            if let Some(preview) = &learned {
                learned_fallback =
                    Some(self.learned_clauses(context, raw, preview.clone(), live_session));
            }
            let zenz = if learned.is_none() && !kata.chars().any(|c| c.is_ascii_alphabetic()) {
                let llm = self.llm.clone();
                let ctx = context.clone();
                let input = split_punctuation(&kata).0.to_owned();
                self.start_interactive(move || llm.convert_zenz("zenz", &ctx, &input))
            } else {
                None
            };
            let mut zenz_res = zenz.as_ref().and_then(|rx| {
                rx.recv_timeout(deadline.saturating_duration_since(Instant::now()))
                    .ok()
                    .flatten()
            });
            let deadline = if learned.is_some() || (zenz_res.is_some() && long_reading) {
                started + SEGMENTED_WAIT
            } else if zenz_res.is_none()
                && exact_learned.is_empty()
                && canonical_acronym(body).is_none()
                && self.lexicon.lookup(&hira, "person").is_empty()
                && self.lexicon.lookup(&hira, "word").is_empty()
            {
                started + FALLBACK_WAIT
            } else {
                deadline
            };
            if let Some(rx) = model {
                let _ = rx.recv_timeout(deadline.saturating_duration_since(Instant::now()));
            }
            let (segments, extra_candidates) = self
                .conversion_cache
                .lock()
                .ok()
                .and_then(|cache| cache.get(&cache_key).cloned())
                .unwrap_or_default();

            if segments.is_empty() && zenz_res.is_none() {
                zenz_res = zenz.and_then(|rx| {
                    rx.recv_timeout(deadline.saturating_duration_since(Instant::now()))
                        .ok()
                        .flatten()
                });
            }
            if let Some((zenz_text, elapsed)) = &zenz_res {
                println!(
                    "[ZENZ] kata=\"{kata}\" -> \"{zenz_text}\" ({} ms)",
                    elapsed.as_millis()
                );
            }
            (
                segments,
                extra_candidates,
                zenz_res.map(|(text, elapsed)| (restore_punctuation(&text, suffix), elapsed)),
            )
        };

        if let Some(fallback) = learned_fallback {
            if !preserves_learned(&segments) {
                return fallback;
            }
        }
        // If the raw input is a canonical tech/research acronym (e.g. "ime" -> "IME", "vram" -> "VRAM"),
        // put it at the very top immediately so it is never mangled.
        if let Some(canon) = canonical_acronym(body) {
            let mut clause = ClauseState::new(Candidate {
                text: format!("{canon}{suffix}"),
                label: CandidateKind::AiBest,
                learned: false,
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

        // Only a complete person match or a previously selected full name
        // should override sentence segmentation. Keep the joined model output.
        let people = self.lexicon.lookup(&hira, "person");
        let split = self.lexicon.split_name(&hira);
        let learned_name = split.as_ref().is_some_and(|(surnames, given)| {
            exact_learned.iter().any(|text| {
                surnames.iter().any(|s| {
                    text.strip_prefix(s)
                        .is_some_and(|rest| given.contains(&rest))
                })
            })
        });
        if segments.len() > 1 && people.is_empty() && !learned_name {
            return segments
                .into_iter()
                .map(|text| {
                    ClauseState::new(Candidate {
                        text,
                        label: CandidateKind::AiBest,
                        learned: false,
                    })
                })
                .collect();
        }

        let mut clause = ClauseState {
            candidates: vec![],
            selected_index: 0,
            fetched_alts: true,
            pending_alts: None,
        };
        for text in exact_learned {
            clause.push_unique_learned(text, CandidateKind::AiBest);
        }
        for person in people {
            clause.push_unique(person.into(), CandidateKind::Kanji);
        }
        clause.push_unique(segments.concat(), CandidateKind::AiBest);
        for alt in extra_candidates {
            clause.push_unique(alt, CandidateKind::Kanji);
        }
        if let Some((text, _)) = zenz_res {
            clause.push_unique(text, CandidateKind::Kanji);
        }
        for text in self.lexicon.lookup(&hira, "word") {
            clause.push_unique(text.into(), CandidateKind::Kanji);
        }
        let preview = smart_live_preview(raw);
        if clause.candidates.is_empty() && self.live_convert_enabled {
            if let Some((session_id, generation)) = live_session {
                let live = self.render_live_display(session_id, raw, generation, context);
                if live != preview && live != hira && live != kata && live != raw {
                    clause.push_unique(live, CandidateKind::AiBest);
                }
            }
        }
        let preserve_preview = hira.chars().any(|c| c.is_ascii_alphabetic());
        if clause.candidates.is_empty() {
            crate::diagnostics::conversion("kana_fallback");
            if !preserve_preview {
                clause.push_unique(hira.clone(), CandidateKind::Hiragana);
            }
        }
        for em in lookup_emoji_and_kaomoji(&hira, 21) {
            clause.push_unique(em, CandidateKind::Kanji);
        }
        if preserve_preview {
            clause.push_unique(preview, CandidateKind::RawAscii);
        } else {
            clause.push_unique(hira.clone(), CandidateKind::Hiragana);
            clause.push_unique(kata, CandidateKind::Katakana);
        }
        clause.push_unique(raw.to_string(), CandidateKind::RawAscii);

        // Preserve quick keys for common words. Avoid a Cartesian product of
        // name variants here: Tab exposes the full independent lists.
        for kind in ["surname", "given"] {
            for text in self
                .lexicon
                .lookup(&hira, kind)
                .into_iter()
                .take(MAX_VISIBLE_ROWS)
            {
                clause.push_unique(text.into(), CandidateKind::Kanji);
            }
        }
        if let Some((surnames, given)) = split {
            for name in given.into_iter().take(6 * MAX_VISIBLE_ROWS) {
                clause.push_unique(format!("{}{name}", surnames[0]), CandidateKind::Kanji);
            }
        }
        vec![clause]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::LlmConfig;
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
                caret_rect: None,
            },
        });
        let body = reply.join().unwrap();
        assert!(!body.contains(PRIVATE) && !body.contains("OldEditor"));
        assert!(body.contains("仕事") && body.contains("TextEdit"));
        assert!(
            matches!(result, EngineResponse::UpdateComposition {display_text, candidates, ..}
            if display_text == "commit" && candidates.iter().all(|c| !c.text.contains("TextEdit")))
        );
        send_vk(&core, 1, 0x32);
        let path = dir.path();
        assert_eq!(core.storage.export_sft_jsonl(&path.join("sft")).unwrap(), 1);
        assert_eq!(core.storage.export_dpo_jsonl(&path.join("dpo")).unwrap(), 1);
        for file in ["train.jsonl", "sft", "dpo"] {
            let contents = fs::read_to_string(path.join(file)).unwrap();
            assert!(!contents.contains(PRIVATE));
            assert!(contents.contains("コミット"));
        }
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
            "かんじ\tword\t完治\t幹事\t感じ\t漢字\n".into(),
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

        let (dir, core, _server) = offline_core();
        let client = dir.path().join("client");
        let build = Command::new("swiftc")
            .current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../../macos"))
            .args([
                "Sources/UnixSocketClient.swift",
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
        let worker = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            crate::pipe_server::serve_stream(stream.try_clone().unwrap(), stream, Arc::new(core));
        });
        let status = Command::new(client).arg(socket).status().unwrap();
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
}
