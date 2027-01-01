use super::state::{split_punctuation, ClauseState, SessionState, FALLBACK_WAIT};
use super::EngineCore;
use crate::romaji::{
    canonical_acronym, inline_term, is_ascii_literal, romaji_to_hiragana, smart_live_preview,
    starts_with_particle, PARTICLES,
};
use protocol::{Candidate, CandidateKind, ContextSnapshot};
use std::time::Instant;

// Even the smaller model has a 256-token output ceiling. Leave room for
// segmentation and alternatives and cut only after a complete kana.
const WINDOW_KANA: usize = 72;

#[derive(Clone, Debug)]
#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct Prefix {
    pub(super) end: usize,
    display: String,
    converted: bool,
}

fn standalone_term(raw: &str) -> Option<String> {
    if is_uppercase(raw) {
        return Some(raw.to_owned());
    }
    if let Some((len, term)) = inline_term(raw, "") {
        if len == raw.len() {
            return Some(term.to_owned());
        }
    }
    canonical_acronym(raw).map(str::to_owned)
}

fn boundary(raw: &str) -> bool {
    raw.ends_with(['.', ',', '?', '!'])
}

// Recognize lowercase abbreviations at explicit word boundaries. A reading
// inside an ordinary word (e.g. the end of "hajime") must stay Japanese.
fn leading_term(raw: &str) -> Option<(usize, String)> {
    if let Some((len, term)) = inline_term(raw, "") {
        return Some((len, term.to_owned()));
    }
    let upper = raw.bytes().take_while(u8::is_ascii_uppercase).count();
    if raw[upper..].starts_with('-') && upper >= 2 {
        return None;
    }
    if upper >= 2 {
        return Some((upper, raw[..upper].to_owned()));
    }
    for end in (3..=raw.len().min(12)).rev() {
        let Some(word) = raw.get(..end) else { continue };
        let tail = &raw[end..];
        if tail.is_empty() || starts_with_particle(tail) || tail.starts_with(['.', ',', '?', '!']) {
            if let Some(term) = canonical_acronym(word) {
                return Some((end, term.to_owned()));
            }
        }
    }
    None
}

impl SessionState {
    fn tail_start(&self) -> usize {
        self.prefixes.last().map_or(0, |prefix| prefix.end)
    }

    // Retain the exact text the user saw, never a prediction that arrived later.
    // These pieces remain marked and can be reopened by deleting back into them.
    pub(super) fn extend_composition(&mut self, ch: char) {
        let start = self.tail_start();
        let raw = &self.raw_buffer[start..];
        let ending = ["desu", "masu", "shita"].iter().any(|s| raw.ends_with(s));
        let punctuation = matches!(ch, '.' | ',' | '!' | '?');
        if ((boundary(raw) || ending || raw.len() >= WINDOW_KANA) && ch.is_ascii_alphabetic()
            || punctuation && !raw.is_empty())
            && !raw.contains([' ', '/', '_', ':'])
        {
            let previous = self
                .last_displayed
                .get(self.prefixes.iter().map(|p| p.display.len()).sum::<usize>()..)
                .unwrap_or_default();
            let preview = smart_live_preview(raw);
            let converted =
                previous != preview && previous.chars().any(|c| ('一'..='龯').contains(&c));
            let complete = raw.ends_with(['a', 'i', 'u', 'e', 'o'])
                && preview.ends_with(|c: char| !c.is_ascii());
            let limit =
                raw.len() >= WINDOW_KANA && complete && preview.chars().count() >= WINDOW_KANA;
            let stable = converted
                && ending
                && preview.chars().count() >= 12
                && EngineCore::is_safe_live_boundary(&preview);
            if !previous.is_empty()
                && (boundary(raw) || limit || stable || (punctuation && converted))
            {
                self.live_gen = self.live_gen.wrapping_add(1);
                self.prefixes.push(Prefix {
                    end: self.raw_buffer.len(),
                    display: previous.to_owned(),
                    converted,
                });
            }
        }
        self.raw_buffer.push(ch);
    }
}

impl EngineCore {
    pub(super) fn render_composition(
        &self,
        st: &mut SessionState,
        id: u64,
        context: &ContextSnapshot,
        prefetch: bool,
    ) -> String {
        let old_start = st.tail_start();
        st.prefixes.retain(|part| part.end < st.raw_buffer.len());
        let mut start = st.tail_start();
        let raw = &st.raw_buffer[start..];
        let private = self.snippets.private_values();
        let local = private.contains_in(&st.raw_buffer)
            || ((start > 0 || ch_is_uppercase_run(raw) || leading_term(raw).is_some())
                && !self
                    .snippets
                    .lookup(&st.raw_buffer, &romaji_to_hiragana(&st.raw_buffer))
                    .is_empty());
        if local || is_ascii_literal(&st.raw_buffer) || st.raw_buffer.contains([' ', '/', '_', ':']) {
            if old_start > 0 {
                st.live_gen = st.live_gen.wrapping_add(1);
            }
            st.prefixes.clear();
            return smart_live_preview(&st.raw_buffer);
        }
        // A mixed-case term can start inside a kana sequence, including after a particle.
        let split = raw.char_indices().skip(1).find_map(|(index, _)| {
            inline_term(&raw[index..], &raw[..index]).map(|_| index)
        });
        if split.is_some() || (ch_is_uppercase_run(raw) && inline_term(raw, "").is_none()) {
            let split = split.unwrap_or_else(|| raw.trim_end_matches(|c: char| c.is_ascii_uppercase()).len());
            if split > 0 {
                let before = &raw[..split];
                let mut display = self.render_live_display(id, before, st.live_gen, context);
                let converted = display != smart_live_preview(before);
                // The next uppercase character resolves a pending Japanese n.
                // Preserve ASCII stems (e.g. English words ending in n).
                if before.ends_with('n') && display.ends_with('n') && !display.is_ascii() {
                    display.pop();
                    display.push('ん');
                }
                st.prefixes.push(Prefix {
                    end: start + split,
                    converted,
                    display,
                });
                start += split;
            }
        }
        let raw = &st.raw_buffer[start..];
        if let Some((len, term)) = leading_term(raw) {
            if len < raw.len() {
                start += len;
                st.prefixes.push(Prefix {
                    end: start,
                    display: term,
                    converted: true,
                });
            }
        }
        // Preserve the particle before a recognized noun. For example,
        // passing でもじ as a single reading can produce 絵文字.
        if ["demoji", "dekeisan"].iter().any(|s| st.raw_buffer[start..].starts_with(s))
            && st.prefixes.last().is_some_and(|p| p.converted && p.display.is_ascii())
        {
            start += 2;
            st.prefixes.push(Prefix {
                end: start,
                display: "で".to_owned(),
                converted: true,
            });
        }
        if start != old_start {
            st.live_gen = st.live_gen.wrapping_add(1);
        }
        let mut display = String::new();
        for prefix in &st.prefixes {
            display.push_str(&prefix.display);
        }
        let tail = &st.raw_buffer[start..];
        if let Some(term) = standalone_term(tail) {
            display.push_str(&term);
        } else if let Some((term, pending)) = pending_particle(tail) {
            display.push_str(term);
            display.push_str(pending);
        } else {
            let mut preview = self.render_live_display(id, tail, st.live_gen, context);
            // Keep full-reading results ahead of the dictionary fallback.
            if self.live_convert_enabled
                && starts_with_particle(tail)
                && st.prefixes.last().is_some_and(|p| p.converted && p.display.is_ascii())
                && preview == smart_live_preview(tail)
                && !private.contains_in(tail)
                && self.snippets.lookup(tail, &romaji_to_hiragana(tail)).is_empty()
            {
                if let Some(particle) = PARTICLES.iter().find(|p| tail.starts_with(**p)) {
                    let rest = &tail[particle.len()..];
                    if let Some(word) = self.lexicon.short_preview(&romaji_to_hiragana(rest)) {
                        preview = romaji_to_hiragana(particle) + &word;
                    }
                }
            }
            display.push_str(&preview);
            if prefetch {
                self.maybe_spawn_live_convert(id, tail, st.live_gen, context);
                self.schedule_speculative_prefetch(id, tail, context);
            }
        }
        display
    }

    pub(super) fn convert_composition(
        &self,
        context: &ContextSnapshot,
        raw: &str,
        names_only: bool,
        live: (u64, u64),
        prefixes: Vec<Prefix>,
        displayed: &str,
    ) -> Vec<ClauseState> {
        if names_only
            || self.snippets.private_values().contains_in(raw)
            || !self
                .snippets
                .lookup(raw, &romaji_to_hiragana(raw))
                .is_empty()
        {
            return self.build_initial_clauses(context, raw, names_only, Some(live));
        }
        if prefixes.is_empty() && standalone_term(raw).is_none() {
            let mut clauses = self.build_initial_clauses(context, raw, false, Some(live));
            self.repair_displayed_name(raw, &mut clauses);
            return clauses;
        }
        let mut deadline = Instant::now() + FALLBACK_WAIT;
        // A punctuation key freezes the preview before the full reading has
        // been converted. Recheck a single Japanese sentence as one request.
        let (body, suffix) = split_punctuation(raw);
        let review = self.live_convert_enabled
            && !suffix.is_empty()
            && !prefixes.is_empty()
            && prefixes.iter().all(|part| !part.display.is_ascii())
            && body.bytes().all(|b| b.is_ascii_lowercase() || b == b',')
            && body.split(',').all(|piece| standalone_term(piece).is_none())
            && !displayed.chars().any(|ch| ch.is_ascii_alphanumeric());
        if review {
            let kana = romaji_to_hiragana(raw);
            if kana.chars().count() <= WINDOW_KANA && !kana.chars().any(|ch| ch.is_ascii_alphabetic()) {
                let mut clauses = self.build_clauses_until(context, raw, false, None, Some(deadline));
                let result: String = clauses.iter().map(ClauseState::current_text).collect();
                let complete = Self::is_complete_live_result(&kana, &result)
                    && result.matches('、').count() == kana.matches('、').count()
                    && !result.chars().any(|ch| ch.is_ascii_alphanumeric())
                    && (result != kana || displayed == kana);
                #[cfg(test)]
                super::convert::SENTENCE_REVIEW.set(Some(complete));
                if complete {
                    if let [one] = clauses.as_mut_slice() {
                        one.push_unique(displayed.to_owned(), CandidateKind::Kanji);
                    }
                    self.repair_displayed_name(raw, &mut clauses);
                    return clauses;
                }
                // Use the existing frozen pieces without starting another request.
                deadline = Instant::now();
            }
        }
        let mut prefixes = prefixes;
        let tail = &raw[prefixes.last().map_or(0, |p| p.end)..];
        prefixes.push(Prefix {
            end: raw.len(),
            display: displayed
                .get(prefixes.iter().map(|p| p.display.len()).sum::<usize>()..)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| smart_live_preview(tail)),
            converted: standalone_term(tail).is_some(),
        });
        let mut clauses = Vec::new();
        let mut start = 0;
        for part in prefixes {
            let piece = &raw[start..part.end];
            start = part.end;
            if part.converted || Instant::now() >= deadline {
                let mut clause = ClauseState::new(Candidate {
                    text: part.display,
                    label: CandidateKind::AiBest,
                    learned: false,
                });
                clause.push_unique(romaji_to_hiragana(piece), CandidateKind::Hiragana);
                clause.push_unique(piece.to_owned(), CandidateKind::RawAscii);
                clause.fetched_alts = true;
                clauses.push(clause);
            } else {
                let session = (start == raw.len()).then_some(live);
                let converted = self.build_clauses_until(
                    context,
                    piece,
                    false,
                    session,
                    Some(deadline),
                );
                clauses.extend(converted);
            }
        }
        self.repair_displayed_name(raw, &mut clauses);
        clauses
    }

    pub(super) fn repair_displayed_name(&self, raw: &str, clauses: &mut Vec<ClauseState>) {
        // A punctuation boundary can split a name across frozen previews.
        // Match against the complete display and keep the untouched suffix clauses.
        if !raw.bytes().all(|b| b.is_ascii_lowercase() || b".,!?".contains(&b))
            || clauses.iter().any(|clause| clause.candidates.first().is_some_and(|c| c.learned))
        {
            return;
        }
        let joined: String = clauses.iter().map(ClauseState::current_text).collect();
        let Some((end, name)) = self.name_prefix_repair(&romaji_to_hiragana(raw), &joined) else {
            return;
        };
        #[cfg(test)]
        super::convert::BEFORE_NAME_REPAIR.set(Some(joined.clone()));
        let mut remaining = end;
        for (index, clause) in clauses.iter().enumerate() {
            let text = clause.current_text();
            if remaining > text.len() {
                remaining -= text.len();
                continue;
            }
            let replacement = format!("{name}{}", &text[remaining..]);
            let mut first = ClauseState::new(Candidate {
                text: replacement,
                label: CandidateKind::Kanji,
                learned: false,
            });
            if index == 0 {
                for original in &clause.candidates {
                    first.push_unique(original.text.clone(), original.label.clone());
                }
            } else {
                let original: String = clauses[..=index].iter().map(ClauseState::current_text).collect();
                first.push_unique(original, CandidateKind::AiBest);
            }
            first.fetched_alts = true;
            clauses.splice(..=index, [first]);
            break;
        }
    }
}

fn ch_is_uppercase_run(raw: &str) -> bool {
    raw.as_bytes()
        .last_chunk::<2>()
        .is_some_and(|pair| pair.iter().all(u8::is_ascii_uppercase))
}

fn is_uppercase(raw: &str) -> bool {
    raw.len() >= 2 && raw.bytes().all(|b| b.is_ascii_uppercase())
}

// A single consonant may begin a particle or continue an ordinary word.
// Preview the abbreviation without recording a split until the particle exists.
fn pending_particle(raw: &str) -> Option<(&'static str, &str)> {
    if raw.len() < 4 || !raw.ends_with(['w', 'n', 'd', 'h', 'g', 't', 'm', 'k']) {
        return None;
    }
    let (word, suffix) = raw.split_at(raw.len() - 1);
    Some((canonical_acronym(word)?, suffix))
}
