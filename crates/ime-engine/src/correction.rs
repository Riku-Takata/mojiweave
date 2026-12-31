use crate::lexicon::Lexicon;
use crate::romaji::romaji_to_hiragana;

/// A single input edit is shared by preview, prefetch, conversion and fallback.
/// Keep the original reading available for explicit selection.
pub struct Correction {
    pub raw: String,
    pub kana: String,
    edits: Vec<(String, String)>,
}

impl Correction {
    pub fn literal(raw: &str, kana: &str) -> Self {
        Self {
            raw: raw.to_owned(),
            kana: kana.to_owned(),
            edits: Vec::new(),
        }
    }

    pub fn apply(&self, text: &str) -> String {
        let mut result = text.to_owned();
        for (original, corrected) in &self.edits {
            result = result.replacen(original, corrected, 1);
        }
        result
    }
}

impl Lexicon {
    fn known(&self, reading: &str) -> bool {
        ["word", "kana", "person", "surname", "given", "aux"]
            .iter()
            .any(|kind| !self.lookup(reading, kind).is_empty())
    }

    // Look for a dictionary word spanning the edit, or an auxiliary followed
    // by a sequence of particles. Favor longer matches and preserve known
    // literal words, including names and words with long vowels.
    fn evidence(&self, kana: &str, point: usize) -> Option<(usize, usize)> {
        let mut end = kana.len();
        let mut best = None;
        while end >= point {
            let prefix = &kana[..end];
            if prefix.chars().count() >= 2 && self.known(prefix) {
                return Some((0, end));
            }
            for (start, _) in kana[..point].char_indices().rev().take(10) {
                let word = &kana[start..end];
                if word.chars().count() >= 2
                    && !self.lookup(word, "aux").is_empty()
                    && best.is_none_or(|(a, b)| end - start > b - a)
                {
                    best = Some((start, end));
                }
            }
            let Some((last, _)) = prefix.char_indices().next_back() else {
                break;
            };
            if self.lookup(&prefix[last..], "particle").is_empty() {
                break;
            }
            end = last;
        }
        best
    }

    pub fn correct_input(&self, raw: &str, literal: &str) -> Correction {
        let mut result = Correction::literal(raw, literal);
        if !raw.is_ascii()
            || raw.len() > 512
            || !raw
                .as_bytes()
                .windows(2)
                .any(|pair| pair[0] == pair[1] && b"aiueo".contains(&pair[0]))
        {
            return result;
        }
        let mut offset = 0;
        for part in raw.split_inclusive(['.', ',', '!', '?']) {
            let body = part.trim_end_matches(['.', ',', '!', '?']);
            let reading = romaji_to_hiragana(body);
            if self.known(&reading) {
                offset += part.len();
                continue;
            }
            let mut changed = false;
            for (i, pair) in body.as_bytes().windows(2).enumerate() {
                if pair[0] != pair[1] || !b"aiueo".contains(&pair[0]) {
                    continue;
                }
                let point = romaji_to_hiragana(&body[..=i]).len();
                let mut shorter = body.to_owned();
                shorter.remove(i + 1);
                let candidate = romaji_to_hiragana(&shorter);
                if !candidate.is_char_boundary(point)
                    || !reading.is_char_boundary(point + 3)
                    || reading.len() != candidate.len() + 3
                    || reading[..point] != candidate[..point]
                    || reading[point + 3..] != candidate[point..]
                {
                    continue;
                }
                let Some((start, end)) = self.evidence(&candidate, point) else {
                    continue;
                };
                if self.known(&reading[start..end + 3]) || self.known(&reading[..end + 3]) {
                    continue;
                }
                result.edits.push((
                    reading[start..end + 3].to_owned(),
                    candidate[start..end].to_owned(),
                ));
                result.raw.remove(offset + i + 1);
                changed = true;
                break;
            }
            offset += part.len() - usize::from(changed);
        }
        if !result.edits.is_empty() {
            result.kana = romaji_to_hiragana(&result.raw);
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_vowels_need_dictionary_evidence() {
        let lex = Lexicon::from_data(
            concat!(
                "おおきい\tword\t大きい\n",
                "かいしゃ\tword\t会社\n",
                "きいろ\tword\t黄色\n",
                "たのしい\tword\t楽しい\n",
                "ね\tparticle\tね\n",
                "はじめて\tword\t初めて\n",
                "ます\taux\tます\n",
                "よ\tparticle\tよ\n",
            )
            .into(),
        );
        for (raw, expected) in [
            ("kaaisya", "かいしゃ"),
            ("haajimete", "はじめて"),
            ("tanooshii", "たのしい"),
            ("ikimaasuyone", "いきますよね"),
            ("kaisha.ikimaasune", "かいしゃ。いきますね"),
            ("ookii", "おおきい"),
            ("kiiro", "きいろ"),
            ("deesuke", "でえすけ"),
            ("aa", "ああ"),
        ] {
            let literal = romaji_to_hiragana(raw);
            assert_eq!(lex.correct_input(raw, &literal).kana, expected, "{raw}");
            assert_eq!(
                Lexicon::default().correct_input(raw, &literal).kana,
                literal
            );
        }
    }
}
