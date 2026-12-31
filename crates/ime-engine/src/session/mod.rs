mod convert;
mod live;
mod state;
#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};

use protocol::{CandidateKind, ContextSnapshot, EngineRequest, EngineResponse};

use crate::candidate_ui::{CandidateUiHandle, MAX_VISIBLE_ROWS};
use crate::lexicon::Lexicon;
use crate::llm::LlmClient;
use crate::profile::UserProfiler;
use crate::romaji::{pop_one_display_unit, romaji_to_hiragana, smart_live_preview};
use crate::snippets::PersonalSnippets;
use crate::storage::StructuredStorage;
use crate::sync::SyncHandle;
use crate::training_log::TrainingLogger;

use self::state::{
    restore_punctuation, split_punctuation, ConversionCacheKey, ConversionCacheVal,
    InteractiveSlot, LiveCacheEntry, SessionState, INTERACTIVE_WAIT,
};

const CONVERSION_CACHE_CAPACITY: usize = 512;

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

pub struct EngineCore {
    interactive_count: Arc<AtomicUsize>,
    sessions: Mutex<HashMap<u64, SessionState>>,
    live_cache: Arc<Mutex<HashMap<u64, LiveCacheEntry>>>,
    conversion_cache: Arc<Mutex<hashlink::LruCache<ConversionCacheKey, ConversionCacheVal>>>,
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
            conversion_cache: Arc::new(Mutex::new(hashlink::LruCache::new(
                CONVERSION_CACHE_CAPACITY,
            ))),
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

    #[allow(clippy::too_many_arguments)]
    fn record_commit_all(
        &self,
        sessions: std::sync::MutexGuard<'_, HashMap<u64, SessionState>>,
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
        // Keep learning ordered with session edits, but release other sessions before training log and SQLite writes.
        drop(sessions);
        let kana = romaji_to_hiragana(raw);
        self.training_log.log_commit(context, raw, &kana, committed);
        let started = std::time::Instant::now();
        let result = self.storage.record_commit(
            session_id,
            context,
            raw,
            &kana,
            committed,
            commit_method,
            initial_ai_proposal,
        );
        crate::diagnostics::commit_storage(started.elapsed(), result.err());
        if let Some(sync) = &self.sync {
            sync.notify_activity();
        }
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
                            map,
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
                        map,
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
                            map,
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
            self.record_commit_all(
                map,
                session_id,
                &context,
                &raw,
                &committed,
                "live_enter",
                None,
            );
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

}
