/// Fast, allocation-light Romaji -> Hiragana and Hiragana -> Katakana converter.
/// Used both as a hint to the LLM and as a 0ms fallback candidate.
pub fn romaji_to_hiragana(input: &str) -> String {
    if input
        .as_bytes()
        .windows(2)
        .any(|pair| pair.iter().all(u8::is_ascii_uppercase))
    {
        return convert_live_romaji(input, false);
    }
    let lower = input.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut out = String::with_capacity(input.len() * 2);
    let mut i = 0;

    while i < bytes.len() {
        // Sokuon (double consonant like "tt", "kk", "ss", except "nn")
        if i + 1 < bytes.len()
            && bytes[i] == bytes[i + 1]
            && is_consonant(bytes[i])
            && bytes[i] != b'n'
        {
            out.push('っ');
            i += 1;
            continue;
        }

        // Standard JIS / IME rule: "nn" always commits "ん" (consuming both 'n's),
        // so "nn" + vowel produces "んあ/んい/んう/んえ/んお" (e.g. "hannei" -> "はんえい")
        // and "ん" + na-row requires "nnn" + vowel (e.g. "konnnichiha" -> "こんにちは").
        if i + 1 < bytes.len() && bytes[i] == b'n' && bytes[i + 1] == b'n' {
            out.push('ん');
            i += 2;
            continue;
        }

        // Try 4, 3, 2, 1-char matches
        if let Some((kana, consumed)) = match_table(&lower[i..]) {
            out.push_str(kana);
            i += consumed;
            continue;
        }

        // Single 'n' followed by consonant (not 'y' or vowel) or end of string -> 'ん'
        if bytes[i] == b'n' {
            if i + 1 >= bytes.len() {
                out.push('ん');
                i += 1;
                continue;
            }
            let next = bytes[i + 1];
            if !matches!(next, b'a' | b'i' | b'u' | b'e' | b'o' | b'y' | b'n') {
                out.push('ん');
                i += 1;
                continue;
            }
        }

        // Fallback: keep character as-is
        let ch = lower[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }

    out
}

/// Live romaji-to-hiragana conversion while the user is still mid-word:
/// - Preserves uppercase ASCII letters (e.g. `IME`, `API`, `Rust`) inline without breaking
///   surrounding Japanese hiragana conversion!
/// - Keeps a trailing single 'n' unconverted so typing "na"/"ni"/"nu"/"ne"/"no" feels natural.
pub fn romaji_to_hiragana_live(input: &str) -> String {
    convert_live_romaji(input, true)
}

fn convert_live_romaji(input: &str, live: bool) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len() * 2);
    let mut i = 0;

    while i < bytes.len() {
        if let Some((len, term)) = inline_term(&input[i..], &input[..i]) {
            out.push_str(term);
            i += len;
            continue;
        }
        // Handle uppercase-initial English words embedded before Japanese:
        // e.g. "Macdemotaiou" -> "Mac" + "でもたいおう", "Rustde" -> "Rust" + "で", "IMEwo" -> "IME" + "を"
        if bytes[i].is_ascii_uppercase() {
            let end = i + bytes[i..]
                .iter()
                .take_while(|b| b.is_ascii_uppercase())
                .count();
            if end > i + 1 {
                out.push_str(&input[i..end]);
                i = end;
                continue;
            }
            // Look ahead up to 10 lowercase chars to see if there's a non-romaji English consonant
            // (like 'c' in "Mac", 's'/'t' in "Rust", 'w'/'s' in "Windows").
            if let Some(end) = english_particle_boundary(&input[i..]) {
                out.push_str(&input[i..i + end]);
                i += end;
                continue;
            }
            let mut j = i + 1;
            let mut last_eng_end = i;
            let limit = (i + 11).min(bytes.len());
            while j < limit && bytes[j].is_ascii_lowercase() {
                let b = bytes[j];
                let next = bytes.get(j + 1).copied();
                let is_non_romaji = match b {
                    b'c' => !matches!(next, Some(b'h' | b'y' | b'c')),
                    b'l' | b'x' => !matches!(next, Some(b'a' | b'i' | b'u' | b'e' | b'o' | b'y' | b't')),
                    b'q' | b'v' => !matches!(next, Some(b'a' | b'i' | b'u' | b'e' | b'o')),
                    _ if is_consonant(b) && b != b'n' => {
                        !matches!(next, Some(b'a' | b'i' | b'u' | b'e' | b'o' | b'y'))
                            && next != Some(b)
                            && !(b == b's' && next == Some(b'h'))
                            && !(b == b't' && next == Some(b's'))
                            && !(b == b't' && next == Some(b'h'))
                            && !(b == b'd' && next == Some(b'h'))
                    }
                    _ => false,
                };
                if is_non_romaji {
                    last_eng_end = j;
                }
                j += 1;
            }
            out.push_str(&input[i..=last_eng_end]);
            i = last_eng_end + 1;
            continue;
        }

        if i + 1 < bytes.len()
            && bytes[i] == bytes[i + 1]
            && is_consonant(bytes[i])
            && bytes[i] != b'n'
        {
            out.push('っ');
            i += 1;
            continue;
        }

        if i + 1 < bytes.len() && bytes[i] == b'n' && bytes[i + 1] == b'n' {
            out.push('ん');
            i += 2;
            continue;
        }

        if let Some((kana, consumed)) = match_table(&input[i..]) {
            out.push_str(kana);
            i += consumed;
            continue;
        }

        // Convert 'n' -> 'ん' only when followed by a non-vowel/non-y/non-n lowercase char
        // or an uppercase letter (e.g. "nihonIME" -> "にほんIME"), NOT at end of string while typing.
        if bytes[i] == b'n' && i + 1 == bytes.len() && !live {
            out.push('ん');
            break;
        }
        if bytes[i] == b'n' && i + 1 < bytes.len() {
            let next = bytes[i + 1];
            if !matches!(next, b'a' | b'i' | b'u' | b'e' | b'o' | b'y' | b'n') {
                out.push('ん');
                i += 1;
                continue;
            }
        }

        let ch = input[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }

    out
}

/// Canonical uppercase/mixed-case tech, research, and gaming acronyms that should NOT
/// be mangled into hiragana/katakana during live preview even when typed in lowercase.
pub fn canonical_acronym(raw: &str) -> Option<&'static str> {
    match raw.to_ascii_lowercase().as_str() {
        "ime" => Some("IME"),
        "api" => Some("API"),
        "gpu" => Some("GPU"),
        "cpu" => Some("CPU"),
        "vram" => Some("VRAM"),
        "ram" => Some("RAM"),
        "ssd" => Some("SSD"),
        "gis" => Some("GIS"),
        "sar" => Some("SAR"),
        "insar" => Some("InSAR"),
        "llm" => Some("LLM"),
        "slm" => Some("SLM"),
        "vlm" => Some("VLM"),
        "tsf" => Some("TSF"),
        "dll" => Some("DLL"),
        "exe" => Some("EXE"),
        "cli" => Some("CLI"),
        "gui" => Some("GUI"),
        "ui" => Some("UI"),
        "ux" => Some("UX"),
        "os" => Some("OS"),
        "pc" => Some("PC"),
        "ip" => Some("IP"),
        "lan" => Some("LAN"),
        "vpn" => Some("VPN"),
        "url" => Some("URL"),
        "http" => Some("HTTP"),
        "https" => Some("HTTPS"),
        "ssh" => Some("SSH"),
        "rdp" => Some("RDP"),
        "sql" => Some("SQL"),
        "json" => Some("JSON"),
        "yaml" => Some("YAML"),
        "toml" => Some("TOML"),
        "csv" => Some("CSV"),
        "tsv" => Some("TSV"),
        "pdf" => Some("PDF"),
        "png" => Some("PNG"),
        "jpg" => Some("JPG"),
        "tiff" => Some("TIFF"),
        "geotiff" => Some("GeoTIFF"),
        "ndvi" => Some("NDVI"),
        "dem" => Some("DEM"),
        "dsm" => Some("DSM"),
        "dtm" => Some("DTM"),
        "qgis" => Some("QGIS"),
        "gdal" => Some("GDAL"),
        "cuda" => Some("CUDA"),
        "wsl" => Some("WSL"),
        "sa1" => Some("SA1"),
        "sa2" => Some("SA2"),
        "sa3" => Some("SA3"),
        _ => None,
    }
}

pub(crate) const PARTICLES: &[&str] = &["wo", "no", "ni", "de", "ha", "ga", "to", "mo", "kara", "made"];

pub(crate) fn starts_with_particle(suffix: &str) -> bool {
    PARTICLES
        .iter()
        .any(|particle| suffix.starts_with(particle))
}

// Preserve mixed-case names even when their internal letters form valid kana.
// Lowercase terms need a boundary on both sides to avoid splitting Japanese words.
pub(crate) fn inline_term<'a>(raw: &'a str, before: &str) -> Option<(usize, &'a str)> {
    let boundary = before.is_empty()
        || before.ends_with(['.', ',', '!', '?'])
        || ["ha", "ga", "wo", "ni", "no", "de", "to", "mo"].iter().any(|p| before.ends_with(p));
    let first = raw.as_bytes().first()?;
    if first.is_ascii_uppercase() || raw.starts_with("macOS") || raw.starts_with("iOS") {
        for term in [
            "JavaScript", "TypeScript", "OpenAI", "Google", "Python", "Windows",
            "WiFi", "USB-C", "macOS", "iOS",
        ] {
            if let Some(tail) = raw.strip_prefix(term) {
                if tail.is_empty()
                    || starts_with_particle(tail)
                    || tail.starts_with(['.', ',', '!', '?'])
                {
                    return Some((term.len(), term));
                }
            }
        }
    }
    if boundary && first.is_ascii_lowercase() {
        for term in ["www", "lol", "w"] {
            if let Some(tail) = raw.strip_prefix(term) {
                if tail.is_empty() || starts_with_particle(tail) {
                    return Some((term.len(), term));
                }
            }
        }
        for len in (2..=raw.len().min(6)).rev() {
            let Some(word) = raw.get(..len) else { continue };
            if starts_with_particle(&raw[len..]) {
                if let Some(term) = canonical_acronym(word) {
                    return Some((len, term));
                }
            }
        }
    }
    None
}

pub(crate) fn is_ascii_literal(raw: &str) -> bool {
    if !raw.is_ascii() {
        return false;
    }
    if raw.bytes().any(|b| b.is_ascii_digit())
        && raw.bytes().all(|b| b.is_ascii_digit() || matches!(b, b'.' | b',' | b'-' | b':' | b'/'))
    {
        return true;
    }
    if let Some((user, host)) = raw.split_once('@') {
        return !user.is_empty() && !host.is_empty() && !host.contains('@');
    }
    if let Some((stem, extension)) = raw.rsplit_once('.') {
        return !stem.is_empty()
            && stem.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
            && matches!(
                extension.to_ascii_lowercase().as_str(),
                "rs" | "md" | "json" | "js" | "ts" | "py" | "txt" | "toml" | "yaml"
                    | "csv" | "html" | "css" | "pdf" | "png" | "jpg" | "exe" | "dll"
            );
    }
    matches!(raw, "configuration" | "documentation" | "autocomplete")
}

// A doubled consonant in a capitalized word can otherwise become a small ?.
fn english_particle_boundary(input: &str) -> Option<usize> {
    let mut doubled = false;
    for (index, pair) in input.as_bytes().windows(2).enumerate() {
        if !pair[1].is_ascii_lowercase() {
            break;
        }
        doubled |= pair[0] == pair[1] && is_consonant(pair[0]);
        if doubled && starts_with_particle(&input[index + 1..]) {
            return Some(index + 1);
        }
    }
    None
}

/// 0ms real-time preview while typing:
/// - Recognizes common lowercase tech/research acronyms ("ime" -> "IME", "api" -> "API", "vram" -> "VRAM")
/// - Keeps pure English commands/paths ("docker compose", "git status", "docker") as raw ASCII
/// - Preserves inline uppercase English words inside Japanese ("kyouhaIMEwo" -> "きょうはIMEを")
/// - Never reverts an already-converted Japanese sentence back to raw romaji on a single typo!
pub fn smart_live_preview(raw: &str) -> String {
    if raw.is_empty() {
        return String::new();
    }
    if let Some(canon) = canonical_acronym(raw) {
        return canon.to_string();
    }
    if is_ascii_literal(raw) {
        return raw.to_owned();
    }
    if let Some((first, tail)) = raw.split_once(' ') {
        let prefix = smart_live_preview(first);
        if !prefix.is_ascii() && prefix.ends_with(|c: char| !c.is_ascii()) {
            return format!("{prefix} {tail}");
        }
    }
    // Commands, paths, identifiers with spaces/slashes/underscores/colons stay raw ASCII
    if raw
        .chars()
        .any(|c| c == ' ' || c == '_' || c == '/' || c == ':')
    {
        return raw.to_string();
    }
    let live_kana = romaji_to_hiragana_live(raw);
    if inline_term(raw, "").is_some() {
        return live_kana;
    }
    // Preserve short names unless the live conversion found an English stem and particle.
    if raw.len() <= 10
        && raw.chars().all(|c| c.is_ascii_alphabetic())
        && raw.starts_with(|c: char| c.is_ascii_uppercase())
    {
        let stem = live_kana.trim_end_matches(|c: char| !c.is_ascii());
        if stem.len() >= 2 && stem.is_ascii() && starts_with_particle(&raw[stem.len()..]) {
            return live_kana;
        }
        return raw.to_string();
    }

    // Only revert a SHORT single lowercase word to raw ASCII if it clearly looks like English
    // (e.g. "docker", "commit", "python") rather than a Japanese sentence with a stray typo.
    if raw.len() <= 12 && !raw.chars().any(|c| c.is_ascii_uppercase()) {
        let trimmed_tail = live_kana.trim_end_matches(|c: char| c.is_ascii_alphabetic());
        let leftover_ascii = trimmed_tail
            .chars()
            .filter(|c| c.is_ascii_alphabetic())
            .count();
        let kana_count = trimmed_tail
            .chars()
            .filter(|c| !c.is_ascii())
            .count();
        // An initial English consonant cluster (e.g. "cr", "pr", "br", "st") cannot start a
        // Japanese romaji syllable, even in longer words like "creative" or "profile".
        if leftover_ascii >= 1
            && (kana_count <= 3 || starts_with_english_consonant_cluster(raw))
        {
            return raw.to_string();
        }
    }

    live_kana
}

/// Deletes one logical display unit from `raw` on Backspace:
/// - If the displayed preview ends with a Japanese kana (e.g. "きょうは" from "kyouha"),
///   deletes the entire romaji sequence for that kana ("ha") in a single Backspace -> "きょう"!
/// - If the displayed preview ends with an ASCII letter (e.g. "きょうh" or "docker"),
///   deletes just that 1 ASCII character -> "きょう" or "docke".
pub fn pop_one_display_unit(raw: &mut String) {
    if raw.is_empty() {
        return;
    }
    let before = smart_live_preview(raw);
    let last_display_ch = before.chars().last();

    // Always pop at least 1 raw character
    raw.pop();

    // If the deleted visual character was an ASCII char (e.g. English or incomplete consonant 'h'), stop here.
    if last_display_ch.map(|c| c.is_ascii()).unwrap_or(true) {
        return;
    }

    // If we deleted a Japanese kana (e.g. 'は' from "kyouha" -> "kyouh" -> "きょうh"),
    // strip the orphaned trailing lowercase romaji consonant(s) that belonged to that kana.
    let target_prefix: String = before.chars().take(before.chars().count().saturating_sub(1)).collect();
    // A following consonant resolves a pending n or a doubled consonant.
    // Keep the resolved kana when deleting the syllable that triggered it.
    if let Some(stem) = target_prefix.strip_suffix('ん') {
        if let Some(index) = raw.rfind('n') {
            if smart_live_preview(&raw[..index]) == stem {
                raw.truncate(index + 1);
                raw.push('n');
                return;
            }
        }
    }
    if let Some(stem) = target_prefix.strip_suffix('っ') {
        if let Some(index) = raw.as_bytes().windows(2).rposition(|pair| {
            pair[0] == pair[1] && pair[0] != b'n' && is_consonant(pair[0])
        }) {
            if smart_live_preview(&raw[..index]) == stem {
                raw.truncate(index);
                raw.push_str("xtu");
                return;
            }
        }
    }
    while !raw.is_empty() {
        let cur = smart_live_preview(raw);
        if cur == target_prefix {
            break;
        }
        // Only keep popping while the last displayed char is a dangling lowercase ASCII consonant
        // (leftover from the kana we just deleted, e.g. 'h' from 'ha', 'ky' from 'kyo', 'sh' from 'sha').
        let ends_with_dangling_romaji = cur
            .chars()
            .last()
            .map(|c| c.is_ascii_lowercase())
            .unwrap_or(false);
        if ends_with_dangling_romaji && cur.chars().count() >= target_prefix.chars().count() {
            raw.pop();
        } else {
            break;
        }
    }
}

pub fn hiragana_to_katakana(input: &str) -> String {
    input
        .chars()
        .map(|c| {
            let code = c as u32;
            if (0x3041..=0x3096).contains(&code) {
                char::from_u32(code + 0x60).unwrap_or(c)
            } else {
                c
            }
        })
        .collect()
}

fn is_consonant(b: u8) -> bool {
    b.is_ascii_lowercase() && !matches!(b, b'a' | b'i' | b'u' | b'e' | b'o')
}

/// Returns `true` when `raw` starts with a 2-letter English onset cluster that cannot start a
/// Japanese romaji syllable (e.g. `creative`, `profile`, `browser`, `status`, `branch`).
fn starts_with_english_consonant_cluster(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    bytes.len() >= 2
        && matches!(
            &bytes[..2],
            b"bl"
                | b"br"
                | b"cl"
                | b"cr"
                | b"dr"
                | b"fl"
                | b"fr"
                | b"gl"
                | b"gr"
                | b"pl"
                | b"pr"
                | b"sc"
                | b"sk"
                | b"sl"
                | b"sm"
                | b"sn"
                | b"sp"
                | b"st"
                | b"sw"
                | b"tr"
                | b"tw"
        )
}

fn match_table(s: &str) -> Option<(&'static str, usize)> {
    // 4-char sequences
    if let Some(prefix) = s.get(..4) {
        let m = match prefix {
            "ltsu" | "xtsu" => Some("っ"),
            _ => None,
        };
        if let Some(k) = m {
            return Some((k, 4));
        }
    }

    // 3-char sequences
    if let Some(prefix) = s.get(..3) {
        let m = match prefix {
            "kya" => Some("きゃ"), "kyi" => Some("きぃ"), "kyu" => Some("きゅ"), "kye" => Some("きぇ"), "kyo" => Some("きょ"),
            "gya" => Some("ぎゃ"), "gyi" => Some("ぎぃ"), "gyu" => Some("ぎゅ"), "gye" => Some("ぎぇ"), "gyo" => Some("ぎょ"),
            "sha" | "sya" => Some("しゃ"), "shi" => Some("し"), "syi" => Some("しぃ"), "shu" | "syu" => Some("しゅ"), "she" | "sye" => Some("しぇ"), "sho" | "syo" => Some("しょ"),
            "zya" | "jya" => Some("じゃ"), "zyi" | "jyi" => Some("じぃ"), "zyu" | "jyu" => Some("じゅ"), "zye" | "jye" => Some("じぇ"), "zyo" | "jyo" => Some("じょ"),
            "cha" | "tya" | "cya" => Some("ちゃ"), "chi" => Some("ち"), "tyi" | "cyi" => Some("ちぃ"), "chu" | "tyu" | "cyu" => Some("ちゅ"), "che" | "tye" | "cye" => Some("ちぇ"), "cho" | "tyo" | "cyo" => Some("ちょ"),
            "tsu" => Some("つ"),
            "dya" => Some("ぢゃ"), "dyi" => Some("ぢぃ"), "dyu" => Some("ぢゅ"), "dye" => Some("ぢぇ"), "dyo" => Some("ぢょ"),
            "nya" => Some("にゃ"), "nyi" => Some("にぃ"), "nyu" => Some("にゅ"), "nye" => Some("にぇ"), "nyo" => Some("にょ"),
            "hya" => Some("ひゃ"), "hyi" => Some("ひぃ"), "hyu" => Some("ひゅ"), "hye" => Some("ひぇ"), "hyo" => Some("ひょ"),
            "bya" => Some("びゃ"), "byi" => Some("びぃ"), "byu" => Some("びゅ"), "bye" => Some("びぇ"), "byo" => Some("びょ"),
            "pya" => Some("ぴゃ"), "pyi" => Some("ぴぃ"), "pyu" => Some("ぴゅ"), "pye" => Some("ぴぇ"), "pyo" => Some("ぴょ"),
            "mya" => Some("みゃ"), "myi" => Some("みぃ"), "myu" => Some("みゅ"), "mye" => Some("みぇ"), "myo" => Some("みょ"),
            "rya" => Some("りゃ"), "ryi" => Some("りぃ"), "ryu" => Some("りゅ"), "rye" => Some("りぇ"), "ryo" => Some("りょ"),
            "tha" => Some("てゃ"), "thi" => Some("てぃ"), "thu" => Some("てゅ"), "the" => Some("てぇ"), "tho" => Some("てょ"),
            "dha" => Some("でゃ"), "dhi" => Some("でぃ"), "dhu" => Some("でゅ"), "dhe" => Some("でぇ"), "dho" => Some("でょ"),
            "ltu" | "xtu" => Some("っ"),
            "lya" | "xya" => Some("ゃ"), "lyu" | "xyu" => Some("ゅ"), "lyo" | "xyo" => Some("ょ"),
            "lwa" | "xwa" => Some("ゎ"),
            _ => None,
        };
        if let Some(k) = m {
            return Some((k, 3));
        }
    }

    // 2-char sequences
    if let Some(prefix) = s.get(..2) {
        let m = match prefix {
            "ka" => Some("か"), "ki" => Some("き"), "ku" => Some("く"), "ke" => Some("け"), "ko" => Some("こ"),
            "ga" => Some("が"), "gi" => Some("ぎ"), "gu" => Some("ぐ"), "ge" => Some("げ"), "go" => Some("ご"),
            "sa" => Some("さ"), "si" => Some("し"), "su" => Some("す"), "se" => Some("せ"), "so" => Some("そ"),
            "za" => Some("ざ"), "zi" | "ji" => Some("じ"), "zu" => Some("ず"), "ze" => Some("ぜ"), "zo" => Some("ぞ"),
            "ja" => Some("じゃ"), "ju" => Some("じゅ"), "je" => Some("じぇ"), "jo" => Some("じょ"),
            "ta" => Some("た"), "ti" => Some("ち"), "tu" => Some("つ"), "te" => Some("て"), "to" => Some("と"),
            "da" => Some("だ"), "di" => Some("ぢ"), "du" => Some("づ"), "de" => Some("で"), "do" => Some("ど"),
            "na" => Some("な"), "ni" => Some("に"), "nu" => Some("ぬ"), "ne" => Some("ね"), "no" => Some("の"),
            "n'" | "xn" => Some("ん"),
            "ha" => Some("は"), "hi" => Some("ひ"), "hu" | "fu" => Some("ふ"), "he" => Some("へ"), "ho" => Some("ほ"),
            "fa" => Some("ふぁ"), "fi" => Some("ふぃ"), "fe" => Some("ふぇ"), "fo" => Some("ふぉ"),
            "ba" => Some("ば"), "bi" => Some("び"), "bu" => Some("ぶ"), "be" => Some("べ"), "bo" => Some("ぼ"),
            "pa" => Some("ぱ"), "pi" => Some("ぴ"), "pu" => Some("ぷ"), "pe" => Some("ぺ"), "po" => Some("ぽ"),
            "ma" => Some("ま"), "mi" => Some("み"), "mu" => Some("む"), "me" => Some("め"), "mo" => Some("も"),
            "ya" => Some("や"), "yu" => Some("ゆ"), "yo" => Some("よ"),
            "ra" => Some("ら"), "ri" => Some("り"), "ru" => Some("る"), "re" => Some("れ"), "ro" => Some("ろ"),
            "wa" => Some("わ"), "wi" => Some("うぃ"), "we" => Some("うぇ"), "wo" => Some("を"),
            "va" => Some("ゔぁ"), "vi" => Some("ゔぃ"), "vu" => Some("ゔ"), "ve" => Some("ゔぇ"), "vo" => Some("ゔぉ"),
            "la" | "xa" => Some("ぁ"), "li" | "xi" => Some("ぃ"), "lu" | "xu" => Some("ぅ"), "le" | "xe" => Some("ぇ"), "lo" | "xo" => Some("ぉ"),
            _ => None,
        };
        if let Some(k) = m {
            return Some((k, 2));
        }
    }

    // 1-char sequences (includes JIS Japanese punctuation & brackets)
    let m = match s.get(..1)? {
        "a" => Some("あ"),
        "i" => Some("い"),
        "u" => Some("う"),
        "e" => Some("え"),
        "o" => Some("お"),
        "-" => Some("ー"),
        "," => Some("、"),
        "." => Some("。"),
        "[" => Some("「"),
        "]" => Some("」"),
        "!" => Some("！"),
        "?" => Some("？"),
        "(" => Some("（"),
        ")" => Some("）"),
        _ => None,
    };
    m.map(|k| (k, 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixed_width_punctuation_respects_utf8_boundaries() {
        assert_eq!(romaji_to_hiragana("a！?"), "あ！？");
        assert_eq!(romaji_to_hiragana_live("ka？!"), "か？！");
    }

    #[test]
    fn converts_basic_romaji() {
        assert_eq!(
            romaji_to_hiragana("sonomoderuwougokasunoniPCnoriso-suwo"),
            "そのもでるをうごかすのにPCのりそーすを"
        );
        assert_eq!(romaji_to_hiragana("APItoIMEno"), "APIとIMEの");
        assert_eq!(romaji_to_hiragana("PCdekon"), "PCでこん");
        assert_eq!(romaji_to_hiragana("konnnichiha"), "こんにちは");
        assert_eq!(romaji_to_hiragana("nihongo"), "にほんご");
        assert_eq!(romaji_to_hiragana("gakkou"), "がっこう");
        assert_eq!(romaji_to_hiragana("shashin"), "しゃしん");
        assert_eq!(romaji_to_hiragana("chotto"), "ちょっと");
        assert_eq!(romaji_to_hiragana("ra-men"), "らーめん");
    }

    #[test]
    fn double_n_finishes_before_vowels_and_y_in_preview_and_conversion() {
        for (raw, expected) in [
            ("hannei", "はんえい"),
            ("hanneishiteru", "はんえいしてる"),
            ("tenninn", "てんいん"),
            ("genninn", "げんいん"),
            ("rennai", "れんあい"),
            ("konnnichiha", "こんにちは"),
            ("honnne", "ほんね"),
            ("hennkannyayuumeijinn", "へんかんやゆうめいじん"),
            ("konnnyaku", "こんにゃく"),
            ("konnyaku", "こんやく"),
            ("nnya", "んや"),
            ("nnyu", "んゆ"),
            ("nnyo", "んよ"),
            ("nya", "にゃ"),
            ("nyu", "にゅ"),
            ("nyo", "にょ"),
            ("n'ya", "んや"),
            ("n'e", "んえ"),
            ("kanji", "かんじ"),
        ] {
            assert_eq!(romaji_to_hiragana(raw), expected, "{raw}");
            assert_eq!(smart_live_preview(raw), expected, "{raw}");
        }
        assert_eq!(smart_live_preview("hennkanny"), "へんかんy");
        let mut raw = "hennkannya".to_string();
        pop_one_display_unit(&mut raw);
        assert_eq!(smart_live_preview(&raw), "へんかん");

        let mut raw_v = "hannei".to_string();
        pop_one_display_unit(&mut raw_v);
        assert_eq!(smart_live_preview(&raw_v), "はんえ");
        pop_one_display_unit(&mut raw_v);
        assert_eq!(smart_live_preview(&raw_v), "はん");
        pop_one_display_unit(&mut raw_v);
        assert_eq!(smart_live_preview(&raw_v), "は");
    }

    #[test]
    fn converts_hiragana_to_katakana() {
        assert_eq!(hiragana_to_katakana("らーめん"), "ラーメン");
        assert_eq!(hiragana_to_katakana("こんぴゅーた"), "コンピュータ");
    }

    #[test]
    fn smart_live_preview_distinguishes_japanese_and_english() {
        assert_eq!(smart_live_preview("kyouha"), "きょうは");
        assert_eq!(smart_live_preview("tameapaka"), "ためあぱか");
        assert_eq!(smart_live_preview("kon"), "こn");
        assert_eq!(smart_live_preview("konni"), "こんい");
        assert_eq!(smart_live_preview("konnni"), "こんに");
        assert_eq!(smart_live_preview("docker"), "docker");
        assert_eq!(smart_live_preview("creative"), "creative");
        assert_eq!(smart_live_preview("Rust"), "Rust");
        for (raw, expected) in [
            ("Issuewo", "Issueを"),
            ("Classno", "Classの"),
            ("Slackde", "Slackで"),
            ("Discordde", "Discordで"),
            ("PCno", "PCの"),
            ("Gmailni", "Gmailに"),
            ("Passwo", "Passを"),
            ("Applewodasu", "Appleをだす"),
        ] {
            assert_eq!(romaji_to_hiragana_live(raw), expected);
            assert_eq!(smart_live_preview(raw), expected);
        }
        assert_eq!(smart_live_preview("git status"), "git status");
        assert_eq!(smart_live_preview("ime"), "IME");
        assert_eq!(smart_live_preview("vram"), "VRAM");
        assert_eq!(smart_live_preview("[tesuto]"), "「てすと」");
        // Inline Shift uppercase does NOT wipe preceding or following hiragana!
        assert_eq!(smart_live_preview("kyouhaIMEwotsukuru"), "きょうはIMEをつくる");
        assert_eq!(smart_live_preview("Macdemotaiou"), "Macでもたいおう");
        assert_eq!(smart_live_preview("Kagami"), "Kagami");
        assert_eq!(smart_live_preview("RustdeIMEwotsukuru"), "RustでIMEをつくる");
        assert_eq!(smart_live_preview("Windowsdeugoku"), "Windowsでうごく");
        // Single typo in a Japanese sentence does NOT revert the whole sentence to romaji!
        assert_eq!(smart_live_preview("kyouhaiitenkidesukt"), "きょうはいいてんきですkt");
    }

    #[test]
    fn pop_one_display_unit_deletes_whole_kana_in_one_backspace() {
        let mut s = "kyouha".to_string(); // きょうは
        pop_one_display_unit(&mut s);
        assert_eq!(smart_live_preview(&s), "きょう"); // 1 BS deleted 'は' ("ha")!
        pop_one_display_unit(&mut s);
        assert_eq!(smart_live_preview(&s), "きょ"); // 1 BS deleted 'う' ("u")!

        let mut incomplete = "kyouh".to_string(); // きょうh
        pop_one_display_unit(&mut incomplete);
        assert_eq!(smart_live_preview(&incomplete), "きょう"); // 1 BS deleted stray 'h'!

        let mut eng = "docker".to_string();
        pop_one_display_unit(&mut eng);
        assert_eq!(smart_live_preview(&eng), "docke");
    }

    #[test]
    fn ci_regression_english_and_mixed_particle_matrix() {
        for (raw, expected) in [
            ("Classno", "Classの"),
            ("Slackde", "Slackで"),
            ("Discordde", "Discordで"),
            ("Gmailni", "Gmailに"),
            ("Issuewo", "Issueを"),
            ("Issuekara", "Issueから"),
            ("Issuemade", "Issueまで"),
            ("GitHubha", "GitHubは"),
            ("Rustga", "Rustが"),
            ("Dockerto", "Dockerと"),
            ("Rustmo", "Rustも"),
            ("PCno", "PCの"),
            ("APIwo", "APIを"),
            ("creative", "creative"),
            ("profile", "profile"),
            ("browser", "browser"),
            ("project", "project"),
            ("status", "status"),
            ("docker", "docker"),
            ("commit", "commit"),
            ("python", "python"),
            ("!", "！"),
            ("!!", "！！"),
            ("?", "？"),
            ("!?", "！？"),
            ("arigatou!", "ありがとう！"),
            ("sugoi!!", "すごい！！"),
        ] {
            assert_eq!(smart_live_preview(raw), expected, "smart_live_preview({raw})");
            // Deleting all display units via Backspace must always terminate cleanly without panicking.
            let mut buf = raw.to_string();
            for _ in 0..=raw.len() {
                if buf.is_empty() {
                    break;
                }
                let prev_len = buf.len();
                pop_one_display_unit(&mut buf);
                assert!(buf.len() < prev_len, "pop_one_display_unit stalled on {raw}");
            }
            assert!(buf.is_empty(), "pop_one_display_unit did not drain {raw}");
        }
    }
}
