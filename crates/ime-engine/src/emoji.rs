use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

const MOZC_EMOTICON_TSV: &str = include_str!("../../../data/emoticon.tsv");
const MOZC_EMOJI_TSV: &str = include_str!("../../../data/emoji_data.tsv");

struct EmojiKaomojiIndex {
    /// Reading (hiragana) -> ordered list of unique emojis & kaomojis
    by_reading: HashMap<String, Vec<String>>,
    /// Exact kaomoji strings from Mozc + built-ins for accurate `[顔]` badge detection
    kaomoji_set: HashSet<String>,
    /// Exact emoji strings from Mozc + built-ins for accurate `[絵]` badge detection
    emoji_set: HashSet<String>,
}

static INDEX: OnceLock<EmojiKaomojiIndex> = OnceLock::new();

fn curated_entries() -> &'static [(&'static str, &'static [&'static str])] {
    &[
        ("ごめん", &["🙇", "🙇‍♂️", "m(_ _)m", "🙏"]),
        ("ごめんなさい", &["🙇", "🙇‍♂️", "m(_ _)m", "🙏"]),
        ("すいません", &["🙇", "m(_ _)m", "🙏"]),
        ("すみません", &["🙇", "m(_ _)m", "🙏"]),
        ("どげざ", &["🙇", "🙇‍♂️", "m(_ _)m"]),
        ("きたー", &["ｷﾀ━(ﾟ∀ﾟ)━!", "🎉", "✨", "🙌"]),
        ("きた", &["ｷﾀ━(ﾟ∀ﾟ)━!", "🎉", "✨", "🙌"]),
        ("ありがとう", &["🙏", "(*ᴗˬᴗ)⁾⁾", "✨", "😊"]),
        ("あざす", &["🙏", "(*ᴗˬᴗ)⁾⁾", "✨"]),
        ("おつかれ", &["👏", "(´∀｀*)", "☕", "🙌"]),
        ("やった", &["＼(^o^)／", "🎉", "(∩´∀｀)∩", "😆"]),
        ("わーい", &["＼(^o^)／", "🎉", "(∩´∀｀)∩"]),
        ("わら", &["😂", "🤣", "(笑)", "(^o^)"]),
        ("くさ", &["😂", "🤣", "🌿"]),
        ("いいね", &["👍", "(｀・ω・´)ゞ", "👌"]),
        ("りょうかい", &["👍", "(｀・ω・´)ゞ", "👌", "🙆‍♂️"]),
        ("ぴえん", &["🥺", "😢", "😭", "(´；ω；｀)"]),
        ("しょぼん", &["(´・ω・｀)", "orz", "😞"]),
        ("びっくり", &["Σ(ﾟДﾟ)", "(ﾟдﾟ)！", "😲", "🤯"]),
        ("てれる", &["(*/ω＼*)", "😳", "☺️"]),
        ("おこる", &["(`Д´)", "😠", "💢"]),
        ("えいせい", &["🛰️", "🚀", "🌍"]),
        ("かっこ", &["（）", "「」", "『』", "【】", "()"]),
        ("やじるし", &["→", "←", "↑", "↓", "⇒"]),
    ]
}

fn build_index() -> EmojiKaomojiIndex {
    let mut by_reading: HashMap<String, Vec<String>> = HashMap::new();
    let mut kaomoji_set: HashSet<String> = HashSet::new();
    let mut emoji_set: HashSet<String> = HashSet::new();

    let mut add = |reading: &str, value: &str, is_emoji: bool, is_kaomoji: bool| {
        let reading = reading.trim();
        let value = value.trim();
        if reading.is_empty() || value.is_empty() {
            return;
        }
        if is_emoji {
            emoji_set.insert(value.to_string());
        }
        if is_kaomoji {
            kaomoji_set.insert(value.to_string());
        }
        let list = by_reading.entry(reading.to_string()).or_default();
        if !list.iter().any(|existing| existing == value) {
            list.push(value.to_string());
        }
    };

    // 1. Curated high-priority entries first
    for &(reading, values) in curated_entries() {
        for &v in values {
            let is_em = has_emoji_char(v);
            let is_kao = !is_em && !matches!(reading, "かっこ" | "やじるし");
            add(reading, v, is_em, is_kao);
        }
    }

    // 2. Official Mozc emoticon.tsv (366 Japanese kaomojis)
    // Format: <emoticon>\t<space-separated readings>\t<categories>
    for (idx, line) in MOZC_EMOTICON_TSV.lines().enumerate() {
        if idx == 0 || line.trim().is_empty() || line.starts_with('#') {
            continue;
        }
        let mut cols = line.split('\t');
        let Some(emoticon) = cols.next() else {
            continue;
        };
        let Some(readings) = cols.next() else {
            continue;
        };
        let emoticon = emoticon.trim();
        if emoticon.is_empty() {
            continue;
        }
        // Also index under generic "かおもじ"
        add("かおもじ", emoticon, false, true);
        for reading in readings.split_whitespace() {
            add(reading, emoticon, false, true);
        }
    }

    // 3. Official Mozc emoji_data.tsv (1,925 Unicode emojis with Japanese readings)
    // Format: <code>\t<utf8_emoji>\t<space-separated readings>\t...
    for line in MOZC_EMOJI_TSV.lines() {
        if line.trim().is_empty() || line.starts_with('#') {
            continue;
        }
        let mut cols = line.split('\t');
        let _code = cols.next();
        let Some(emoji) = cols.next() else {
            continue;
        };
        let Some(readings) = cols.next() else {
            continue;
        };
        let emoji = emoji.trim();
        if emoji.is_empty() {
            continue;
        }
        for reading in readings.split_whitespace() {
            add(reading, emoji, true, false);
        }
    }

    EmojiKaomojiIndex {
        by_reading,
        kaomoji_set,
        emoji_set,
    }
}

fn index() -> &'static EmojiKaomojiIndex {
    INDEX.get_or_init(build_index)
}

fn has_emoji_char(text: &str) -> bool {
    text.chars().any(|c| {
        let u = c as u32;
        (0x1F300..=0x1FAFF).contains(&u) || (0x2600..=0x27BF).contains(&u)
    })
}

/// Returns up to `max_results` emojis & kaomojis matching `hiragana` in 0ms.
pub fn lookup_emoji_and_kaomoji(hiragana: &str, max_results: usize) -> Vec<String> {
    index()
        .by_reading
        .get(hiragana)
        .map(|v| v.iter().take(max_results).cloned().collect())
        .unwrap_or_default()
}

/// Detects whether a candidate string is an emoji or kaomoji so the UI can display `[絵]` / `[顔]`.
pub fn detect_badge(text: &str) -> Option<&'static str> {
    let idx = index();
    if idx.emoji_set.contains(text) || has_emoji_char(text) {
        return Some("絵");
    }
    if idx.kaomoji_set.contains(text) {
        return Some("顔");
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_full_mozc_emoticon_and_emoji_dictionaries() {
        let idx = index();
        assert!(idx.kaomoji_set.len() >= 300, "expected 300+ kaomojis");
        assert!(idx.emoji_set.len() >= 1500, "expected 1500+ emojis");
    }

    #[test]
    fn looks_up_curated_and_mozc_readings() {
        let gomen = lookup_emoji_and_kaomoji("ごめん", 8);
        assert!(gomen.iter().any(|s| s == "🙇"));
        assert!(gomen.iter().any(|s| s == "m(_ _)m"));

        let kita = lookup_emoji_and_kaomoji("きたー", 8);
        assert!(kita.iter().any(|s| s == "ｷﾀ━(ﾟ∀ﾟ)━!"));

        let nikoniko = lookup_emoji_and_kaomoji("にこにこ", 8);
        assert!(!nikoniko.is_empty());

        let ase = lookup_emoji_and_kaomoji("あせ", 8);
        assert!(!ase.is_empty());

        let inu = lookup_emoji_and_kaomoji("いぬ", 8);
        assert!(inu.iter().any(|s| s.contains('🐶') || s.contains('🐕')));
    }

    #[test]
    fn detects_emoji_and_kaomoji_badges() {
        assert_eq!(detect_badge("🙇"), Some("絵"));
        assert_eq!(detect_badge("m(_ _)m"), Some("顔"));
        assert_eq!(detect_badge("(^o^)"), Some("顔"));
        assert_eq!(detect_badge("データ分析"), None);
    }
}
