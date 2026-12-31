use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc};
use std::time::Duration;

use protocol::{Candidate, CandidateKind, CaretRect, ContextSnapshot};

#[derive(Debug)]
#[cfg_attr(target_os = "macos", derive(serde::Serialize, serde::Deserialize))]
pub(super) struct ClauseState {
    pub(super) candidates: Vec<Candidate>,
    pub(super) selected_index: usize,
    pub(super) fetched_alts: bool,
    #[cfg_attr(target_os = "macos", serde(skip))]
    pub(super) pending_alts: Option<mpsc::Receiver<Vec<String>>>,
}

pub(super) fn split_punctuation(text: &str) -> (&str, &str) {
    let body = text.trim_end_matches(['!', '?', '！', '？', ',', '.', '、', '。']);
    text.split_at(body.len())
}

pub(super) fn split_learned_punctuation(text: &str) -> (&str, &str) {
    let body = text.trim_end_matches(['。', '、', '！', '？', '!', '?']);
    text.split_at(body.len())
}

pub(super) fn restore_punctuation(text: &str, suffix: &str) -> String {
    if suffix.is_empty() || text.is_empty() {
        return text.to_owned();
    }
    format!("{}{suffix}", split_punctuation(text).0)
}

impl ClauseState {
    pub(super) fn new(initial: Candidate) -> Self {
        Self {
            candidates: vec![initial],
            selected_index: 0,
            fetched_alts: false,
            pending_alts: None,
        }
    }

    pub(super) fn current_text(&self) -> &str {
        self.candidates
            .get(self.selected_index)
            .map(|c| c.text.as_str())
            .unwrap_or("")
    }

    pub(super) fn push_unique(&mut self, text: String, label: CandidateKind) {
        self.push_unique_with_flag(text, label, false);
    }

    pub(super) fn push_unique_learned(&mut self, text: String, label: CandidateKind) {
        self.push_unique_with_flag(text, label, true);
    }

    pub(super) fn push_unique_with_flag(&mut self, text: String, label: CandidateKind, learned: bool) {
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
pub(super) struct LiveCacheEntry {
    pub(super) raw_prefix: String,
    pub(super) converted_prefix: String,
    pub(super) generation: u64,
}

#[derive(Default)]
#[cfg_attr(target_os = "macos", derive(serde::Serialize, serde::Deserialize))]
pub(super) struct SessionState {
    pub(super) raw_buffer: String,
    pub(super) prefixes: Vec<super::composition::Prefix>,
    #[cfg_attr(target_os = "macos", serde(skip))]
    pub(super) left_context: String,
    #[cfg_attr(target_os = "macos", serde(skip))]
    pub(super) last_context: ContextSnapshot,
    /// The initial #1 AI proposal before the user cycled/changed candidates (for DPO logging).
    #[cfg_attr(target_os = "macos", serde(skip))]
    pub(super) initial_ai_proposal: Option<String>,
    #[cfg_attr(target_os = "macos", serde(skip))]
    pub(super) caret_rect: Option<CaretRect>,
    pub(super) converting: bool,
    pub(super) clauses: Vec<ClauseState>,
    pub(super) active_clause: usize,
    #[cfg_attr(target_os = "macos", serde(skip))]
    pub(super) live_gen: u64,
    #[cfg_attr(target_os = "macos", serde(skip))]
    pub(super) pending_request: Option<Arc<()>>,
    /// Exact pre-conversion text most recently displayed to the user (WYSIWYG Enter commit).
    pub(super) last_displayed: String,
    /// Most recent commit `(raw_buffer, committed_text)` for `Ctrl+Backspace` undo.
    #[cfg_attr(target_os = "macos", serde(skip))]
    pub(super) last_commit: Option<(String, String)>,
}

impl SessionState {
    pub(super) fn full_display_text(&self) -> String {
        if !self.converting || self.clauses.is_empty() {
            return self.raw_buffer.clone();
        }
        self.clauses.iter().map(|c| c.current_text()).collect()
    }

    /// Computes UTF-16 `(start, len)` span of the currently active clause for TSF bold underline.
    pub(super) fn active_clause_utf16(&self) -> Option<(usize, usize)> {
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

    pub(super) fn clause_header(&self) -> Option<String> {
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

    pub(super) fn active_candidates(&self) -> (Vec<Candidate>, usize) {
        if let Some(clause) = self.clauses.get(self.active_clause) {
            (clause.candidates.clone(), clause.selected_index)
        } else {
            (vec![], 0)
        }
    }

    pub(super) fn surrounding_for_active(&self) -> (String, String, String) {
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

pub(super) type ConversionCacheKey = (String, String, String);
pub(super) type ConversionCacheVal = (Vec<String>, Vec<String>);

pub(super) const INTERACTIVE_WAIT: Duration = Duration::from_millis(300);
pub(super) const SEGMENTED_WAIT: Duration = Duration::from_millis(800);
pub(super) const FALLBACK_WAIT: Duration = Duration::from_secs(2);

// Slow endpoints can outlive the key event. Bound outstanding requests per engine.
pub(super) struct InteractiveSlot(pub(super) Arc<AtomicUsize>);

impl Drop for InteractiveSlot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

pub(super) enum PendingNetwork {
    InitialConvert(String, bool, u64, Vec<super::composition::Prefix>, String),
    ClauseAlts {
        active_idx: usize,
        before: String,
        target: String,
        after: String,
        full_kana: String,
    },
}

pub(super) struct Alternatives {
    pub(super) model: Vec<String>,
    pub(super) dictionary: Vec<String>,
    pub(super) pending: Option<mpsc::Receiver<Vec<String>>>,
}

impl SessionState {
    pub(super) fn plan_conversion(&self, vkey: u16, shift: bool) -> Option<PendingNetwork> {
        use super::{romaji_to_hiragana, VK_DOWN, VK_SPACE, VK_TAB};
        if matches!(vkey, VK_SPACE | VK_TAB)
            && !shift
            && !self.raw_buffer.is_empty()
            && !self.converting
        {
            Some(PendingNetwork::InitialConvert(
                self.raw_buffer.clone(),
                vkey == VK_TAB,
                self.live_gen,
                self.prefixes.clone(),
                self.last_displayed.clone(),
            ))
        } else if self.converting
            && matches!(vkey, VK_SPACE | VK_TAB | VK_DOWN)
            && !shift
            && self
                .clauses
                .get(self.active_clause)
                .map(|c| !c.fetched_alts)
                .unwrap_or(false)
        {
            let (before, target, after) = self.surrounding_for_active();
            let full_kana = romaji_to_hiragana(&self.raw_buffer);
            Some(PendingNetwork::ClauseAlts {
                active_idx: self.active_clause,
                before,
                target,
                after,
                full_kana,
            })
        } else {
            None
        }
    }

    pub(super) fn accept_request(&mut self, token: &Arc<()>) -> bool {
        if self
            .pending_request
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, token))
        {
            self.pending_request = None;
            return true;
        }
        false
    }

    pub(super) fn begin_conversion(&mut self, context: ContextSnapshot, clauses: Vec<ClauseState>) {
        self.left_context = context.left_context.clone();
        self.caret_rect = context.caret_rect;
        self.last_context = context;
        self.converting = true;
        self.clauses = clauses;
        self.active_clause = 0;
        self.initial_ai_proposal = Some(self.full_display_text());
    }
}

impl ClauseState {
    pub(super) fn apply_alternatives(&mut self, alts: Alternatives) {
        self.pending_alts = alts.pending;
        for text in alts.model {
            self.push_unique(text, CandidateKind::AiBest);
        }
        for text in alts.dictionary {
            self.push_unique(text, CandidateKind::Kanji);
        }
        self.fetched_alts = true;
        if self.candidates.len() > 1 {
            self.selected_index = (self.selected_index + 1) % self.candidates.len();
        }
    }
}
