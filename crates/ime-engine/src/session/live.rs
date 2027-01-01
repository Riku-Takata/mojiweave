use std::time::Duration;

use protocol::ContextSnapshot;

use crate::romaji::{hiragana_to_katakana, romaji_to_hiragana, smart_live_preview};

use super::state::{
    restore_punctuation, split_learned_punctuation, split_punctuation, LiveCacheEntry,
};
use super::EngineCore;

impl EngineCore {
    fn correct_with_history(
        lexicon: &crate::lexicon::Lexicon,
        profiler: &crate::profile::UserProfiler,
        private: &crate::snippets::PrivateValues,
        raw: &str,
        literal: &str,
    ) -> crate::correction::Correction {
        let correction = lexicon.correct_input(raw, literal);
        if correction.kana != literal && profiler.lookup_exact(raw, private).first()
            .is_some_and(|best| best == literal || lexicon.matches_name(literal, best))
        {
            return crate::correction::Correction::literal(raw, literal);
        }
        correction
    }

    pub(super) fn input_correction(&self, raw: &str, literal: &str) -> crate::correction::Correction {
        Self::correct_with_history(
            &self.lexicon, &self.profiler, &self.snippets.private_values(), raw, literal,
        )
    }

    fn preferred_preview(
        &self,
        raw: &str,
        reading: &str,
        context: &ContextSnapshot,
        private: &crate::snippets::PrivateValues,
    ) -> Option<String> {
        if !raw.bytes().all(|b| b.is_ascii_lowercase()) || private.contains_in(raw) {
            return None;
        }
        let local = if self.live_convert_enabled {
            self.lexicon.short_preview(reading)
        } else {
            None
        };
        if let Some(top) = self.ranked_learned(raw, reading, context, private).into_iter().next() {
            if self.lexicon.matches_name(reading, &top)
                || (local.is_some() && (top == reading
                    || self.lexicon.lookup(reading, "word").contains(&top.as_str())))
            {
                return Some(top);
            }
        }
        if self.live_convert_enabled {
            // Only read an existing Space result. The local snapshot is never
            // inserted into a cache or sent to the model during typing.
            if !context.local_context.is_empty() {
                let key = (
                    context.app_name.clone().unwrap_or_default(),
                    context.local_context.clone(),
                    raw.to_owned(),
                );
                if let Ok(cache) = self.contextual_cache.try_lock() {
                    if let Some((segments, _)) = cache.peek(&key) {
                        let text = segments.concat();
                        if !private.contains_in(&text) && Self::is_complete_live_result(reading, &text) {
                            return Some(text);
                        }
                    }
                }
            }
            if let Some(word) = self.lexicon.recent_spelling(reading, context) {
                return Some(word);
            }
        }
        local
    }

    /// Prefetch at safe boundaries or after a 180ms pause while `gemma4:12b`
    /// is warm in VRAM, pre-computes the conversion in background so `Space` hits in ~0ms!
    pub(super) fn schedule_speculative_prefetch(&self, session_id: u64, raw: &str, context: &ContextSnapshot) {
        let my_gen = {
            let mut gens = self.prefetch_gen.lock().unwrap();
            let entry = gens.entry(session_id).or_insert(0);
            *entry = entry.wrapping_add(1);
            *entry
        };
        if raw.len() < 3 || !self.llm.is_warm() {
            return;
        }
        let hira = romaji_to_hiragana(raw);
        if !self.snippets.lookup(raw, &hira).is_empty()
            || self.preferred_preview(raw, &hira, context, &self.snippets.private_values()).is_some()
        {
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
            let literal = romaji_to_hiragana(&raw_owned);
            let private = snippets.private_values();
            if private.contains_in(&raw_owned) || !snippets.lookup(&raw_owned, &literal).is_empty() {
                return;
            }
            let correction = Self::correct_with_history(
                &lexicon, &profiler, &private, &raw_owned, &literal,
            );
            private.clear_sensitive_fields(&mut ctx_owned);
            let profile_snippet = profiler.format_for_prompt(&private, &raw_owned);
            let (reading, suffix) = split_punctuation(&correction.kana);
            if let Ok((mut res, elapsed)) = llm.convert_segmented(
                "prefetch",
                &ctx_owned,
                split_punctuation(&correction.raw).0,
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

    pub(super) fn cancel_prefetch(&self, session_id: u64) {
        if let Ok(mut gens) = self.prefetch_gen.lock() {
            if let Some(generation) = gens.get_mut(&session_id) {
                *generation = generation.wrapping_add(1);
            }
        }
    }

    pub(super) fn clear_live_cache(&self, session_id: u64) {
        self.cancel_prefetch(session_id);
        if let Ok(mut cache) = self.live_cache.lock() {
            cache.remove(&session_id);
        }
    }

    /// Returns `true` if `kana` ends on a safe Japanese clause/particle boundary where
    /// `zenz` won't over-predict the next syllable of an unfinished word (preventing bugs
    /// like `de-tabunnse` -> `データ分析` + `ki` -> `データ分析き`).
    pub(super) fn is_safe_live_boundary(kana: &str) -> bool {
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

    pub(super) fn is_complete_live_result(kana: &str, converted: &str) -> bool {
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

    pub(super) fn render_live_display(
        &self,
        session_id: u64,
        raw: &str,
        generation: u64,
        context: &ContextSnapshot,
    ) -> String {
        let mut preview = smart_live_preview(raw);
        let literal = romaji_to_hiragana(raw);
        // Reuse one privacy snapshot for the entire keystroke.
        let private = self.snippets.private_values();
        if private.contains_in(raw) || !self.snippets.lookup(raw, &literal).is_empty() {
            return preview;
        }
        let correction = Self::correct_with_history(
            &self.lexicon, &self.profiler, &private, raw, &literal,
        );
        if correction.kana != literal {
            preview = correction.apply(&preview);
        }
        if let Some(learned) = self.profiler.live_preview(raw, &private) {
            if self.live_convert_enabled {
                if let Ok(cache) = self.live_cache.lock() {
                    if let Some(entry) = cache.get(&session_id) {
                        if entry.generation == generation
                            && entry.raw_prefix == raw
                            && entry.converted_prefix.starts_with(
                                learned.trim_end_matches(|c: char| !c.is_ascii_alphabetic()),
                            )
                        {
                            return self.restore_names_with_context(raw, &correction.apply(&entry.converted_prefix), context);
                        }
                    }
                }
            }
            return learned;
        }

        if preview == raw {
            return preview;
        }
        if let Some(word) = self.preferred_preview(raw, &correction.kana, context, &private) {
            return word;
        }
        if self.live_convert_enabled {
            let key = Self::cache_key(context, raw);
            let prefetched = self
                .conversion_cache
                .try_lock()
                .ok()
                .and_then(|mut cache| cache.get(&key).map(|(segments, _)| segments.concat()));
            if let Some(text) = prefetched {
                if Self::is_complete_live_result(&literal, &text) {
                    return self.restore_names_with_context(raw, &correction.apply(&text), context);
                }
            }
        }
        if let Ok(cache) = self.live_cache.lock() {
            if let Some(entry) = cache.get(&session_id) {
                if entry.generation == generation && !entry.raw_prefix.is_empty() {
                    if entry.raw_prefix == raw {
                        return self.restore_names_with_context(raw, &correction.apply(&entry.converted_prefix), context);
                    }
                    // Only stitch a prefix with a new tail if the prefix ended at a safe
                    // clause/particle boundary so mid-word predictions never duplicate syllables.
                    let prefix_kana = smart_live_preview(&entry.raw_prefix);
                    if raw.starts_with(&entry.raw_prefix)
                        && Self::is_safe_live_boundary(&prefix_kana)
                    {
                        // Keep the full input's Japanese/English classification for the tail.
                        if let Some(tail) = preview.strip_prefix(&prefix_kana) {
                            return self.restore_names_with_context(raw, &format!("{}{}", entry.converted_prefix, tail), context);
                        }
                    }
                }
            }
        }
        if self.live_convert_enabled && raw.bytes().all(|b| b.is_ascii_lowercase()) {
            if let Some(phrase) = self.lexicon.phrase_preview(&preview) {
                return phrase;
            }
            if let Some(partial) = self.lexicon.partial_preview(&preview) {
                return self.restore_names_with_context(raw, &partial, context);
            }
        }
        self.restore_names_with_context(raw, &preview, context)
    }

    /// Spawns a non-blocking background `zenz-v3.2-small` (~35-50ms) live kanji conversion
    /// ONLY at safe Japanese clause/particle boundaries so mid-word typing never triggers
    /// ahead-of-caret completion bugs like `データ分析き`.
    pub(super) fn maybe_spawn_live_convert(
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
        let hira = learned.unwrap_or_else(|| self.input_correction(raw, &hira).kana);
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

}
