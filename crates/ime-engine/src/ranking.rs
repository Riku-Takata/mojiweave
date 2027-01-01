//! Bounded local fallback. Context can select an existing spelling, never supply new text.
use crate::lexicon::Lexicon;
use protocol::ContextSnapshot;

impl Lexicon {
    pub fn recent_spelling(&self, reading: &str, ctx: &ContextSnapshot) -> Option<String> {
        // Space context can include the current mark. Only rank from a pre-mark snapshot.
        let left = &ctx.local_context;
        if left.is_empty()
            || !(6..=60).contains(&reading.len())
            || !reading
                .chars()
                .all(|c| ('ぁ'..='ゖ').contains(&c) || c == 'ー')
        {
            return None;
        }
        let start = left.char_indices().rev().nth(59).map_or(0, |(i, _)| i);
        let left = &left[start..];
        if !left.chars().any(kanji) {
            return None;
        }
        let mut best = None;
        let mut consider = |form: &str| {
            if form.chars().count() >= 2 && form.chars().any(kanji) {
                if let Some(pos) = left.rfind(form) {
                    let score = (pos + form.len(), form.len());
                    if best.as_ref().is_none_or(|(old, _)| score > *old) {
                        best = Some((score, form.to_owned()));
                    }
                }
            }
        };
        for kind in ["word", "person", "surname", "given"] {
            for form in self.lookup(reading, kind) {
                consider(form);
            }
        }
        // Look up the two halves independently instead of expanding every name pair.
        if let Some((families, given)) = self.split_name(reading) {
            for family in families {
                for (pos, _) in left.match_indices(family) {
                    let rest = &left[pos + family.len()..];
                    for name in &given {
                        if rest.starts_with(name) {
                            consider(&left[pos..pos + family.len() + name.len()]);
                        }
                    }
                }
            }
        }
        if let Some((_, word)) = best {
            return Some(word);
        }

        // A spelling in the preceding text can disambiguate either side of a
        // particle. Require dictionary coverage of both sides and preserve the ending.
        let recent = |stem: &str| {
            self.lookup(stem, "word").into_iter()
                .filter(|form| form.chars().count() >= 2 && form.chars().any(kanji))
                .filter_map(|form| left.rfind(form).map(|pos| (pos + form.len(), form)))
                .max_by_key(|(end, form)| (*end, form.len()))
                .map(|(_, form)| form)
        };
        for suffix in ["でした", "です", "ます", "する", "した", "だ", ""] {
            let Some(body) = reading.strip_suffix(suffix) else { continue };
            let (body, suffix) = if let Some(stem) = body.strip_suffix('を') {
                (stem, &reading[stem.len()..])
            } else {
                (body, suffix)
            };
            if body.chars().count() < 2 || self.short_preview(body).is_none() {
                continue;
            }
            if !suffix.is_empty() && self.lookup(body, "word").len() >= 2 {
                if let Some(word) = recent(body) {
                    return Some(format!("{word}{suffix}"));
                }
            }
            if !self.lookup(body, "word").is_empty() {
                continue;
            }
            for (i, particle) in body.char_indices().skip(2) {
                if !"はがをにでとのもへ".contains(particle) {
                    continue;
                }
                let first = &body[..i];
                let second = &body[i + particle.len_utf8()..];
                let (Some(a), Some(b)) = (self.short_preview(first), self.short_preview(second)) else {
                    continue;
                };
                let first_match = recent(first);
                let second_match = recent(second);
                if first_match.is_some() || second_match.is_some() {
                    return Some(format!("{}{particle}{}{suffix}",
                        first_match.unwrap_or(&a), second_match.unwrap_or(&b)));
                }
            }
        }
        None
    }

    /// Substitute one unambiguous span at a time, keeping the model's surrounding spelling.
    pub(crate) fn sentence_variants(&self, reading: &str, base: &str) -> Vec<String> {
        let mut variants = Vec::new();
        let bounds: Vec<_> = reading
            .char_indices()
            .map(|(i, _)| i)
            .chain(std::iter::once(reading.len()))
            .collect();
        for start in 0..bounds.len() - 1 {
            if start > 0
                && !reading[..bounds[start]]
                    .ends_with(['は', 'が', 'を', 'に', 'で', 'と', 'の', 'も', 'へ'])
            {
                continue;
            }
            for end in (start + 2..bounds.len().min(start + 9)).rev() {
                let span = &reading[bounds[start]..bounds[end]];
                let mut forms = self.lookup(span, "word");
                let mut ending = "";
                let inflected;
                if forms.is_empty() {
                    // Dictionary entries for verbs normally use the plain form.
                    if let Some(stem) = span
                        .strip_suffix("った")
                        .or_else(|| span.strip_suffix("って"))
                    {
                        inflected = format!("{stem}る");
                        forms = self.lookup(&inflected, "word");
                        ending = &span[stem.len()..];
                    }
                }
                if forms.len() < 2 {
                    continue;
                }
                let spellings: Vec<_> = forms
                    .iter()
                    .take(8)
                    .filter_map(|form| {
                        if ending.is_empty() {
                            Some((*form).to_owned())
                        } else {
                            form.strip_suffix('る')
                                .map(|stem| format!("{stem}{ending}"))
                        }
                    })
                    .collect();
                let source = std::iter::once(span)
                    .chain(spellings.iter().map(String::as_str))
                    .find(|part| base.match_indices(part).count() == 1);
                let Some(source) = source else { continue };
                for spelling in &spellings {
                    let variant = base.replacen(source, spelling, 1);
                    if variant != base && !variants.contains(&variant) {
                        variants.push(variant);
                    }
                    if variants.len() == 7 {
                        return variants;
                    }
                }
                break;
            }
        }
        variants
    }

    // Extend the short dictionary grammar only across explicit particle boundaries.
    // Memoize failed suffixes and limit work even for adversarial repeated particles.
    pub fn phrase_preview(&self, reading: &str) -> Option<String> {
        if !(18..=120).contains(&reading.len())
            || !reading
                .chars()
                .all(|c| ('ぁ'..='ゖ').contains(&c) || c == 'ー')
        {
            return None;
        }
        let mut failed = [false; 121];
        fn solve(
            lex: &Lexicon,
            text: &str,
            failed: &mut [bool],
            budget: &mut usize,
        ) -> Option<String> {
            if failed[text.len()] || *budget == 0 {
                return None;
            }
            failed[text.len()] = true;
            let mut checked = false;
            for (i, c) in text.char_indices().rev() {
                if !(6..=60).contains(&i)
                    || !matches!(
                        c,
                        'が' | 'を' | 'で' | 'の' | 'に' | 'は' | 'も' | 'へ' | 'と'
                    )
                {
                    continue;
                }
                let tail = &text[i + c.len_utf8()..];
                if tail.len() < 6 {
                    continue;
                }
                if !checked {
                    if !lex.lookup(text, "word").is_empty() {
                        return None;
                    }
                    checked = true;
                }
                *budget = budget.checked_sub(1)?;
                let Some(word) = lex.short_preview(&text[..i]) else {
                    continue;
                };
                if let Some(end) = lex
                    .short_preview(tail)
                    .or_else(|| solve(lex, tail, failed, budget))
                {
                    return Some(format!("{word}{c}{end}"));
                }
            }
            None
        }
        solve(self, reading, &mut failed, &mut 16)
    }
}

fn kanji(c: char) -> bool {
    ('一'..='龯').contains(&c)
}

impl Lexicon {
    /// Space only: suggest dictionary-backed single edits without changing the raw input.
    pub fn spelling_repairs(&self, raw: &str, kana: &str) -> Vec<String> {
        use crate::romaji::romaji_to_hiragana;
        let mut result = Vec::new();
        if !(4..=20).contains(&raw.len())
            || !raw.bytes().all(|b| b.is_ascii_lowercase())
            || kana.is_ascii()
            || kana.bytes().filter(u8::is_ascii_alphabetic).count() > 1
        {
            return result;
        }
        let orphan = kana.bytes().find(u8::is_ascii_alphabetic);
        if orphan.is_none() && (self.short_preview(kana).is_some() || !self.lookup(kana, "word").is_empty()) {
            return result;
        }
        let mut check = |bytes: &[u8]| {
            let reading = romaji_to_hiragana(std::str::from_utf8(bytes).unwrap());
            if reading.len() >= 9 && !reading.is_ascii() {
                if let Some(word) = self.short_preview(&reading) {
                    if !result.contains(&word) && result.len() < 3 {
                        result.push(word);
                    }
                }
            }
        };
        for (i, key) in raw.bytes().enumerate().filter(|(_, b)| orphan.is_none_or(|o| *b == o)) {
            let mut bytes = raw.as_bytes().to_vec();
            for j in [i.saturating_sub(1), i + 1] {
                if j < bytes.len() && i != j {
                    bytes.swap(i, j);
                    check(&bytes);
                    bytes.swap(i, j);
                }
            }
            // Try an adjacent key on the same row before dropping the consonant.
            for row in [b"qwertyuiop".as_slice(), b"asdfghjkl", b"zxcvbnm"] {
                if let Some(pos) = row.iter().position(|&candidate| candidate == key) {
                    for neighbor in [pos.wrapping_sub(1), pos + 1] {
                        if let Some(&key) = row.get(neighbor) {
                            bytes[i] = key;
                            check(&bytes);
                        }
                    }
                    break;
                }
            }
            bytes.remove(i);
            check(&bytes);
            for vowel in b"aiueo" {
                let mut added = raw.as_bytes().to_vec();
                added.insert(i + 1, *vowel);
                check(&added);
            }
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spelling_must_match_reading_and_recent_context() {
        let lex = Lexicon::from_data(
            "あおき\tsurname\t青木\t青城\nかいとう\tword\t回答\t解凍\nみな\tgiven\t美奈\t美菜\n"
                .into(),
        );
        let mut ctx = ContextSnapshot {
            local_context: "回答を読んでから解凍。青城美菜".into(),
            ..Default::default()
        };
        assert_eq!(
            lex.recent_spelling("かいとう", &ctx).as_deref(),
            Some("解凍")
        );
        assert_eq!(
            lex.recent_spelling("あおきみな", &ctx).as_deref(),
            Some("青城美菜")
        );
        assert_eq!(lex.recent_spelling("あおきみ", &ctx), None);
        let ipc = serde_json::to_string(&ctx).unwrap();
        assert_eq!(
            serde_json::from_str::<ContextSnapshot>(&ipc)
                .unwrap()
                .local_context,
            ctx.local_context
        );
        ctx.local_context.push_str(&"。".repeat(60));
        assert_eq!(lex.recent_spelling("かいとう", &ctx), None);
    }

    #[test]
    fn sentence_variants_keep_surrounding_text_and_verb_endings() {
        let lex = Lexicon::from_data(
            "はかる\tword\t測る\t計る\nはやい\tword\t早い\t速い\n".into(),
        );
        let variants = lex.sentence_variants("ほんとうにはやいね", "本当にはやいね");
        assert!(variants.contains(&"本当に速いね".into()));
        let variants = lex.sentence_variants("じっさいにはかってみた", "実際に測ってみた");
        assert!(variants.contains(&"実際に計ってみた".into()));
        assert!(lex.sentence_variants("はやいはやい", "はやいはやい").is_empty());
    }

    #[test]
    fn phrase_requires_complete_coverage_and_repairs_are_bounded() {
        let mut lex = Lexicon::default();
        lex.load_preview("けいかく\t計画\nせつめい\t説明\nかいぎ\t会議\n");
        assert_eq!(
            lex.phrase_preview("かいぎでけいかくをせつめいする")
                .as_deref(),
            Some("会議で計画を説明する")
        );
        assert_eq!(lex.phrase_preview("かいぎでけいかくをせつ"), None);
        assert!(lex.spelling_repairs("kaigi", "かいぎ").is_empty());
        assert!(lex.spelling_repairs("kaihi", "かいひ").contains(&"会議".to_owned()));
        assert!(lex
            .spelling_repairs("kaig", "かいg")
            .contains(&"会議".to_owned()));
        assert!(lex
            .spelling_repairs("kaixgi", "かいxぎ")
            .contains(&"会議".to_owned()));
    }
}
