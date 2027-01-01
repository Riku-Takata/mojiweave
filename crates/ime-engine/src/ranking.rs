//! Bounded local fallback. Context can select an existing spelling, never supply new text.
use crate::lexicon::Lexicon;
use protocol::ContextSnapshot;

impl Lexicon {
    pub fn recent_spelling(&self, reading: &str, ctx: &ContextSnapshot) -> Option<String> {
        let left = if ctx.local_context.is_empty() {
            &ctx.left_context
        } else {
            &ctx.local_context
        };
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
        best.map(|(_, form)| form)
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
                if i < 6
                    || i > 60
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
    /// Space only: suggest repairs around a stranded consonant. Never edit raw input.
    pub fn spelling_repairs(&self, raw: &str, kana: &str) -> Vec<String> {
        use crate::romaji::romaji_to_hiragana;
        let mut result = Vec::new();
        if !(4..=20).contains(&raw.len())
            || !raw.bytes().all(|b| b.is_ascii_lowercase())
            || kana.is_ascii()
            || kana.bytes().filter(u8::is_ascii_alphabetic).count() != 1
        {
            return result;
        }
        let Some(orphan) = kana.bytes().find(u8::is_ascii_alphabetic) else {
            return result;
        };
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
        for (i, _) in raw
            .bytes()
            .enumerate()
            .filter(|(_, b)| *b == orphan)
            .take(3)
        {
            let mut bytes = raw.as_bytes().to_vec();
            for j in [i.saturating_sub(1), i + 1] {
                if j < bytes.len() && i != j {
                    bytes.swap(i, j);
                    check(&bytes);
                    bytes.swap(i, j);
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
        assert!(lex
            .spelling_repairs("kaig", "かいg")
            .contains(&"会議".to_owned()));
        assert!(lex
            .spelling_repairs("kaixgi", "かいxぎ")
            .contains(&"会議".to_owned()));
    }
}
