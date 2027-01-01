use std::time::Instant;

use protocol::{Candidate, CandidateKind, ContextSnapshot};

use crate::emoji::lookup_emoji_and_kaomoji;
use crate::lexicon::Lexicon;
use crate::romaji::{
    canonical_acronym, hiragana_to_katakana, romaji_to_hiragana, smart_live_preview,
};

use super::state::{
    restore_punctuation, split_learned_punctuation, split_punctuation, ClauseState,
    FALLBACK_WAIT, INTERACTIVE_WAIT, SEGMENTED_WAIT,
};
use super::EngineCore;

impl EngineCore {
    /// Preserve unrelated clauses even when the model splits a name across rows.
    fn restore_names_in_clauses(&self, raw: &str, segments: &mut Vec<String>) {
        let private = self.snippets.private_values();
        if private.contains_in(raw) {
            return;
        }
        for key in self.profiler.embedded_readings(raw, &private) {
            let reading = romaji_to_hiragana(&key);
            let Some(preferred) = self.profiler.lookup_exact(&key, &private).into_iter().next()
            else {
                continue;
            };
            let parts = self.lexicon.name_parts(&reading, &preferred);
            let people = self.lexicon.lookup(&reading, "person");
            if parts.is_none() && !people.contains(&preferred.as_str()) {
                continue;
            }
            let reading_count = romaji_to_hiragana(raw).matches(&reading).count();
            for _ in 0..reading_count {
                let joined = segments.concat();
                let mut found = None;
                let preferred_count = joined.matches(&preferred).count();

                if preferred_count >= reading_count {
                    break;
                }
                let mut consider = |variant: &str| {
                    if variant == preferred {
                        return;
                    }
                    if let Some(start) = joined.find(variant) {
                        if found.is_none_or(|(_, len)| variant.len() > len) {
                            found = Some((start, variant.len()));
                        }
                    }
                };
                consider(&reading);
                for person in &people {
                    consider(person);
                }
                if let Some((family, given)) = parts {
                    let names = self.lexicon.lookup(given, "given");
                    for surname in self.lexicon.lookup(family, "surname") {
                        if joined.contains(surname) {
                            consider(&format!("{surname}{given}"));
                            for name in &names {
                                consider(&format!("{surname}{name}"));
                            }
                        }
                    }
                    if joined.contains(family) {
                        for name in names {
                            consider(&format!("{family}{name}"));
                        }
                    }
                }
                let Some((start, length)) = found else {
                    break;
                };
                let mut offset = 0;
                for segment in segments.iter_mut() {
                    let end = offset + segment.len();
                    if end > start && offset < start + length {
                        let from = start.saturating_sub(offset);
                        let to = (start + length).min(end) - offset;
                        let replacement = if offset <= start { &preferred } else { "" };
                        segment.replace_range(from..to, replacement);
                    }
                    offset = end;
                }
                segments.retain(|segment| !segment.is_empty());
            }
        }
    }

    pub(super) fn restore_names(&self, raw: &str, text: &str) -> String {
        if raw.len() < 5 || text.is_ascii() {
            return text.to_owned();
        }
        let mut segments = vec![text.to_owned()];
        self.restore_names_in_clauses(raw, &mut segments);
        segments.concat()
    }

    pub(super) fn name_clauses(&self, reading: &str) -> Vec<ClauseState> {
        pub(super) fn clause(values: Vec<&str>) -> ClauseState {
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

    pub(super) fn normalize_model_result(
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

    pub(super) fn restore_model_suffix(clauses: &mut Vec<String>, extras: &mut [String], suffix: &str) {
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

    pub(super) fn learned_clauses(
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

    pub(super) fn build_initial_clauses(
        &self,
        context: &ContextSnapshot,
        raw: &str,
        names_only: bool,
        live_session: Option<(u64, u64)>,
    ) -> Vec<ClauseState> {
        self.build_clauses_until(context, raw, names_only, live_session, None)
    }

    pub(super) fn build_clauses_until(
        &self,
        context: &ContextSnapshot,
        raw: &str,
        names_only: bool,
        live_session: Option<(u64, u64)>,
        limit: Option<Instant>,
    ) -> Vec<ClauseState> {
        let literal = romaji_to_hiragana(raw);
        let correction = self.input_correction(raw, &literal);
        let hira = correction.kana.clone();
        let kata = hiragana_to_katakana(&hira);

        // 0. Local-only private snippets (0ms, NEVER sent over the network to any LLM!)
        let private_hits = self.snippets.lookup(raw, &literal);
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
        let (body, _) = split_punctuation(&correction.raw);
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
        let cached = self.conversion_cache.lock().ok().and_then(|mut cache| {
            cache
                .get(&cache_key)
                .filter(|(segs, _)| preserves_learned(segs))
                .cloned()
                .or_else(|| {
                    let mut prefetch_key = cache_key.clone();
                    prefetch_key.1.clear();
                    cache
                        .get(&prefetch_key)
                        .filter(|(segs, _)| preserves_learned(segs))
                        .cloned()
                })
        });

        let mut learned_fallback = None;
        let (segments, extra_candidates, zenz_res) = if let Some((segs, extra)) = cached {
            crate::diagnostics::conversion("cache_hit");
            println!("[CACHE HIT 0ms] raw=\"{raw}\" -> {:?}", segs);
            (segs, extra, None)
        } else {
            let started = Instant::now();
            let deadline = started + INTERACTIVE_WAIT;
            let deadline = deadline.min(limit.unwrap_or(deadline));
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
                && !(self.live_convert_enabled && self.lexicon.short_preview(split_punctuation(&hira).0).is_some())
                && self.lexicon.lookup(&hira, "person").is_empty()
                && self.lexicon.lookup(&hira, "word").is_empty()
            {
                started + FALLBACK_WAIT
            } else {
                deadline
            };
            let deadline = deadline.min(limit.unwrap_or(deadline));
            if let Some(rx) = model {
                let _ = rx.recv_timeout(deadline.saturating_duration_since(Instant::now()));
            }
            let (segments, extra_candidates) = self
                .conversion_cache
                .lock()
                .ok()
                .and_then(|mut cache| cache.get(&cache_key).cloned())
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

        // A truncated model answer must never replace an entire long reading.
        let length = hira.chars().count();
        let complete = |text: &str| length < 24 || text.chars().count() * 3 >= length;
        let mut segments = segments;
        if !complete(&segments.concat()) {
            segments.clear();
        }
        let zenz_res = zenz_res.filter(|(text, _)| complete(text));
        let extra_candidates = extra_candidates.into_iter().filter(|text| complete(text));
        self.restore_names_in_clauses(raw, &mut segments);
        if literal != hira {
            for segment in &mut segments {
                *segment = correction.apply(segment);
            }
        }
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
            let text = self.restore_names(raw, &text);
            let text = if literal != hira {
                correction.apply(&text)
            } else {
                text
            };
            clause.push_unique_learned(text, CandidateKind::AiBest);
        }
        if body.bytes().all(|b| b.is_ascii_lowercase()) {
            if let Some(word) = self.lexicon.recent_spelling(reading, context) {
                clause.push_unique(restore_punctuation(&word, suffix), CandidateKind::Kanji);
            }
        }
        for person in people {
            clause.push_unique(person.into(), CandidateKind::Kanji);
        }
        clause.push_unique(segments.concat(), CandidateKind::AiBest);
        for alt in extra_candidates {
            clause.push_unique(self.restore_names(raw, &alt), CandidateKind::Kanji);
        }
        if let Some((text, _)) = zenz_res {
            let text = if literal != hira {
                correction.apply(&text)
            } else {
                text
            };
            clause.push_unique(self.restore_names(raw, &text), CandidateKind::Kanji);
        }
        if self.live_convert_enabled && body.bytes().all(|b| b.is_ascii_lowercase()) {
            if let Some(word) = self.lexicon.short_preview(reading).or_else(|| self.lexicon.phrase_preview(reading)) {
                clause.push_unique(restore_punctuation(&word, suffix), CandidateKind::Kanji);
            }
        }
        for text in self.lexicon.lookup(reading, "word") {
            clause.push_unique(restore_punctuation(text, suffix), CandidateKind::Kanji);
        }
        for text in self.lexicon.lookup(reading, "kanji") {
            clause.push_unique(restore_punctuation(text, suffix), CandidateKind::Kanji);
        }
        let preview = smart_live_preview(raw);
        if !preview.is_ascii() && reading.bytes().any(|b| b.is_ascii_alphabetic()) {
            // Keep the literal preview ahead of speculative repairs when offline.
            if clause.candidates.is_empty() {
                clause.push_unique(preview.clone(), CandidateKind::RawAscii);
            }
            for word in self.lexicon.spelling_repairs(body, reading) {
                clause.push_unique(restore_punctuation(&word, suffix), CandidateKind::Kanji);
            }
        }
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
            clause.push_unique(literal, CandidateKind::Hiragana);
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
            {
                clause.push_unique(text.into(), CandidateKind::Kanji);
            }
        }
        if let Some((surnames, given)) = split {
            for name in given {
                clause.push_unique(format!("{}{name}", surnames[0]), CandidateKind::Kanji);
            }
        }
        vec![clause]
    }
}

impl EngineCore {
    pub(super) fn generate_alternatives(
        &self,
        before: String,
        target: String,
        after: String,
        full_kana: &str,
    ) -> super::state::Alternatives {
        use std::sync::mpsc;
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

        let dictionary = lex_match
            .into_iter()
            .flat_map(|(_, list)| list)
            .map(|alt| restore_punctuation(&alt, suffix))
            .collect();
        super::state::Alternatives {
            model: alts,
            dictionary,
            pending,
        }
    }
}
