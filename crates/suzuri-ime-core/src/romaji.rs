//! Pure-Rust Japanese Romaji -> Hiragana / Katakana incremental converter.
//!
//! Handles standard Hepburn + Kunrei + SKK conventions:
//! - Geminate consonants (`tt` -> `っ` + pending `t`, `kk` -> `っ` + `k`, etc.)
//! - Syllabic `n` (`nn` -> `ん`, `n'` -> `ん`, `n` + consonant != y/n -> `ん` + consonant)
//! - Small vowels (`la/xa`, `li/xi`, `lu/xu`, `le/xe`, `lo/xo`, `ltu/xtu` -> `っ`)
//! - Compound yoon & foreign syllables (`kya`, `sha`, `cha`, `tsa`, `fa`, `va`, `wi`, `we`, `thi`, `dhi`, ...)
//! - Japanese punctuation (`,` -> `、`, `.` -> `。`, `-` -> `ー`, `[` -> `「`, `]` -> `」`, `/` -> `・`)

#[derive(Debug, Clone, Default)]
pub struct RomajiBuffer {
    pending: String,
}

impl RomajiBuffer {
    pub fn new() -> Self {
        Self {
            pending: String::new(),
        }
    }

    pub fn pending(&self) -> &str {
        &self.pending
    }

    pub fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }

    pub fn clear(&mut self) {
        self.pending.clear();
    }

    /// Pop the last character from pending romaji; returns true if anything was removed.
    pub fn pop_char(&mut self) -> bool {
        self.pending.pop().is_some()
    }

    /// Flush trailing single `n` as `ん` (called before Space conversion or Enter commit).
    pub fn flush_for_convert(&mut self) -> String {
        if self.pending == "n" {
            self.pending.clear();
            return "ん".to_string();
        }
        String::new()
    }

    /// Flush everything remaining (converts trailing `n` -> `ん`, drops/emits other raw ASCII).
    pub fn flush_all(&mut self) -> String {
        if self.pending.is_empty() {
            return String::new();
        }
        let mut out = String::new();
        if self.pending == "n" {
            out.push('ん');
        } else {
            out.push_str(&self.pending);
        }
        self.pending.clear();
        out
    }

    /// Feed one ASCII character (already lowercased for romaji) and return newly committed hiragana.
    pub fn push_char(&mut self, ch: char) -> String {
        let mut out = String::new();

        // Special case: pending "n" followed by non-vowel/non-y/non-n commits "ん" first.
        if self.pending == "n" {
            if ch == '\'' {
                self.pending.clear();
                out.push('ん');
                return out;
            }
            if ch == 'n' {
                self.pending.clear();
                out.push('ん');
                return out;
            }
            if !matches!(ch, 'a' | 'i' | 'u' | 'e' | 'o' | 'y') {
                self.pending.clear();
                out.push('ん');
            }
        }

        // Direct Japanese punctuation when pending is empty
        if self.pending.is_empty() {
            if let Some(p) = punct_match(ch) {
                out.push_str(p);
                return out;
            }
        }

        // Geminate consonant (っ): same consonant repeated (excluding 'n' handled above, vowels, symbols)
        if self.pending.len() == 1 {
            let prev = self.pending.chars().next().unwrap();
            if prev == ch && is_geminate_consonant(ch) {
                out.push('っ');
                // keep `self.pending` as single consonant `ch`
                return out;
            }
        }

        self.pending.push(ch);

        // Try exact match, then longest valid prefix, otherwise drop unmatchable prefix
        loop {
            if self.pending.is_empty() {
                break;
            }
            if let Some(kana) = exact_match(&self.pending) {
                out.push_str(kana);
                self.pending.clear();
                break;
            }
            if has_prefix(&self.pending) {
                break;
            }
            // No table entry starts with `self.pending`:
            // check if pending starts with `n` + something (e.g. "n," -> "ん、" handled above, or "xn" etc.)
            if self.pending.len() == 1 {
                // Single non-romaji char (like digit or symbol)
                if let Some(p) = punct_match(self.pending.chars().next().unwrap()) {
                    out.push_str(p);
                } else {
                    out.push_str(&self.pending);
                }
                self.pending.clear();
                break;
            }
            // Drop oldest char (emitting it if punctuation/passthrough), retry with suffix
            let first = self.pending.remove(0);
            if first == 'n' {
                out.push('ん');
            } else if !first.is_ascii_alphabetic() {
                if let Some(p) = punct_match(first) {
                    out.push_str(p);
                } else {
                    out.push(first);
                }
            }
            // Also re-check geminate after trimming
            if self.pending.len() == 2 {
                let mut cs = self.pending.chars();
                let a = cs.next().unwrap();
                let b = cs.next().unwrap();
                if a == b && is_geminate_consonant(a) {
                    out.push('っ');
                    self.pending.remove(0);
                }
            }
        }

        out
    }
}

pub fn hira_to_kata(s: &str) -> String {
    s.chars()
        .map(|c| {
            let u = c as u32;
            if (0x3041..=0x3096).contains(&u) {
                char::from_u32(u + 0x60).unwrap_or(c)
            } else {
                c
            }
        })
        .collect()
}

pub fn kata_to_hira(s: &str) -> String {
    s.chars()
        .map(|c| {
            let u = c as u32;
            if (0x30A1..=0x30F6).contains(&u) {
                char::from_u32(u - 0x60).unwrap_or(c)
            } else {
                c
            }
        })
        .collect()
}

pub fn ascii_to_fullwidth(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            ' ' => '\u{3000}',
            '!'..='~' => char::from_u32((c as u32) + 0xFEE0).unwrap_or(c),
            _ => c,
        })
        .collect()
}

fn is_geminate_consonant(c: char) -> bool {
    matches!(
        c,
        'b' | 'c' | 'd' | 'f' | 'g' | 'h' | 'j' | 'k' | 'l' | 'm' | 'p' | 'q' | 'r' | 's' | 't'
            | 'v' | 'w' | 'x' | 'y' | 'z'
    )
}

fn punct_match(c: char) -> Option<&'static str> {
    match c {
        ',' => Some("、"),
        '.' => Some("。"),
        '-' => Some("ー"),
        '[' => Some("「"),
        ']' => Some("」"),
        _ => None,
    }
}

// Sorted romaji -> hiragana table for O(log N) exact and prefix lookup.
const ROMAJI_TABLE: &[(&str, &str)] = &[
    ("a", "あ"),
    ("ba", "ば"),
    ("be", "べ"),
    ("bi", "び"),
    ("bo", "ぼ"),
    ("bu", "ぶ"),
    ("bya", "びゃ"),
    ("bye", "びぇ"),
    ("byi", "びぃ"),
    ("byo", "びょ"),
    ("byu", "びゅ"),
    ("ca", "か"),
    ("ce", "せ"),
    ("cha", "ちゃ"),
    ("che", "ちぇ"),
    ("chi", "ち"),
    ("cho", "ちょ"),
    ("chu", "ちゅ"),
    ("ci", "し"),
    ("co", "こ"),
    ("cu", "く"),
    ("cya", "ちゃ"),
    ("cye", "ちぇ"),
    ("cyi", "ちぃ"),
    ("cyo", "ちょ"),
    ("cyu", "ちゅ"),
    ("da", "だ"),
    ("de", "で"),
    ("dha", "でゃ"),
    ("dhe", "でぇ"),
    ("dhi", "でぃ"),
    ("dho", "でょ"),
    ("dhu", "でゅ"),
    ("di", "ぢ"),
    ("do", "ど"),
    ("du", "づ"),
    ("dwa", "どぁ"),
    ("dwe", "どぇ"),
    ("dwi", "どぃ"),
    ("dwo", "どぉ"),
    ("dwu", "どぅ"),
    ("dya", "ぢゃ"),
    ("dye", "ぢぇ"),
    ("dyi", "ぢぃ"),
    ("dyo", "ぢょ"),
    ("dyu", "ぢゅ"),
    ("e", "え"),
    ("fa", "ふぁ"),
    ("fe", "ふぇ"),
    ("fi", "ふぃ"),
    ("fo", "ふぉ"),
    ("fu", "ふ"),
    ("fwa", "ふぁ"),
    ("fwe", "ふぇ"),
    ("fwi", "ふぃ"),
    ("fwo", "ふぉ"),
    ("fwu", "ふぅ"),
    ("fya", "ふゃ"),
    ("fye", "ふぇ"),
    ("fyi", "ふぃ"),
    ("fyo", "ふょ"),
    ("fyu", "ふゅ"),
    ("ga", "が"),
    ("ge", "げ"),
    ("gi", "ぎ"),
    ("go", "ご"),
    ("gu", "ぐ"),
    ("gwa", "ぐぁ"),
    ("gwe", "ぐぇ"),
    ("gwi", "ぐぃ"),
    ("gwo", "ぐぉ"),
    ("gwu", "ぐぅ"),
    ("gya", "ぎゃ"),
    ("gye", "ぎぇ"),
    ("gyi", "ぎぃ"),
    ("gyo", "ぎょ"),
    ("gyu", "ぎゅ"),
    ("ha", "は"),
    ("he", "へ"),
    ("hi", "ひ"),
    ("ho", "ほ"),
    ("hu", "ふ"),
    ("hya", "ひゃ"),
    ("hye", "ひぇ"),
    ("hyi", "ひぃ"),
    ("hyo", "ひょ"),
    ("hyu", "ひゅ"),
    ("i", "い"),
    ("ja", "じゃ"),
    ("je", "じぇ"),
    ("ji", "じ"),
    ("jo", "じょ"),
    ("ju", "じゅ"),
    ("jya", "じゃ"),
    ("jye", "じぇ"),
    ("jyi", "じぃ"),
    ("jyo", "じょ"),
    ("jyu", "じゅ"),
    ("ka", "か"),
    ("ke", "け"),
    ("ki", "き"),
    ("ko", "こ"),
    ("ku", "く"),
    ("kwa", "くぁ"),
    ("kwe", "くぇ"),
    ("kwi", "くぃ"),
    ("kwo", "くぉ"),
    ("kwu", "くぅ"),
    ("kya", "きゃ"),
    ("kye", "きぇ"),
    ("kyi", "きぃ"),
    ("kyo", "きょ"),
    ("kyu", "きゅ"),
    ("la", "ぁ"),
    ("le", "ぇ"),
    ("li", "ぃ"),
    ("lka", "ヵ"),
    ("lke", "ヶ"),
    ("lo", "ぉ"),
    ("ltsu", "っ"),
    ("ltu", "っ"),
    ("lu", "ぅ"),
    ("lwa", "ゎ"),
    ("lya", "ゃ"),
    ("lye", "ぇ"),
    ("lyi", "ぃ"),
    ("lyo", "ょ"),
    ("lyu", "ゅ"),
    ("ma", "ま"),
    ("me", "め"),
    ("mi", "み"),
    ("mo", "も"),
    ("mu", "む"),
    ("mya", "みゃ"),
    ("mye", "みぇ"),
    ("myi", "みぃ"),
    ("myo", "みょ"),
    ("myu", "みゅ"),
    ("na", "な"),
    ("ne", "ね"),
    ("ni", "に"),
    ("nn", "ん"),
    ("no", "の"),
    ("nu", "ぬ"),
    ("nya", "にゃ"),
    ("nye", "にぇ"),
    ("nyi", "にぃ"),
    ("nyo", "にょ"),
    ("nyu", "にゅ"),
    ("o", "お"),
    ("pa", "ぱ"),
    ("pe", "ぺ"),
    ("pi", "ぴ"),
    ("po", "ぽ"),
    ("pu", "ぷ"),
    ("pya", "ぴゃ"),
    ("pye", "ぴぇ"),
    ("pyi", "ぴぃ"),
    ("pyo", "ぴょ"),
    ("pyu", "ぴゅ"),
    ("qa", "くぁ"),
    ("qe", "くぇ"),
    ("qi", "くぃ"),
    ("qo", "くぉ"),
    ("qu", "くぅ"),
    ("qwa", "くぁ"),
    ("qwe", "くぇ"),
    ("qwi", "くぃ"),
    ("qwo", "くぉ"),
    ("qwu", "くぅ"),
    ("qya", "くゃ"),
    ("qye", "くぇ"),
    ("qyi", "くぃ"),
    ("qyo", "くょ"),
    ("qyu", "くゅ"),
    ("ra", "ら"),
    ("re", "れ"),
    ("ri", "り"),
    ("ro", "ろ"),
    ("ru", "る"),
    ("rya", "りゃ"),
    ("rye", "りぇ"),
    ("ryi", "りぃ"),
    ("ryo", "りょ"),
    ("ryu", "りゅ"),
    ("sa", "さ"),
    ("se", "せ"),
    ("sha", "しゃ"),
    ("she", "しぇ"),
    ("shi", "し"),
    ("sho", "しょ"),
    ("shu", "しゅ"),
    ("si", "し"),
    ("so", "そ"),
    ("su", "す"),
    ("swa", "すぁ"),
    ("swe", "すぇ"),
    ("swi", "すぃ"),
    ("swo", "すぉ"),
    ("swu", "すぅ"),
    ("sya", "しゃ"),
    ("sye", "しぇ"),
    ("syi", "しぃ"),
    ("syo", "しょ"),
    ("syu", "しゅ"),
    ("ta", "た"),
    ("te", "て"),
    ("tha", "てゃ"),
    ("the", "てぇ"),
    ("thi", "てぃ"),
    ("tho", "てょ"),
    ("thu", "てゅ"),
    ("ti", "ち"),
    ("to", "と"),
    ("tsa", "つぁ"),
    ("tse", "つぇ"),
    ("tsi", "つぃ"),
    ("tso", "つぉ"),
    ("tsu", "つ"),
    ("tu", "つ"),
    ("twa", "とぁ"),
    ("twe", "とぇ"),
    ("twi", "とぃ"),
    ("two", "とぉ"),
    ("twu", "とぅ"),
    ("tya", "ちゃ"),
    ("tye", "ちぇ"),
    ("tyi", "ちぃ"),
    ("tyo", "ちょ"),
    ("tyu", "ちゅ"),
    ("u", "う"),
    ("va", "ヴぁ"),
    ("ve", "ヴぇ"),
    ("vi", "ヴぃ"),
    ("vo", "ヴぉ"),
    ("vu", "ヴ"),
    ("vya", "ヴゃ"),
    ("vye", "ヴぇ"),
    ("vyi", "ヴぃ"),
    ("vyo", "ヴょ"),
    ("vyu", "ヴゅ"),
    ("wa", "わ"),
    ("we", "うぇ"),
    ("wha", "うぁ"),
    ("whe", "うぇ"),
    ("whi", "うぃ"),
    ("who", "うぉ"),
    ("whu", "う"),
    ("wi", "うぃ"),
    ("wo", "を"),
    ("wu", "う"),
    ("wye", "ゑ"),
    ("wyi", "ゐ"),
    ("xa", "ぁ"),
    ("xe", "ぇ"),
    ("xi", "ぃ"),
    ("xka", "ヵ"),
    ("xke", "ヶ"),
    ("xo", "ぉ"),
    ("xtsu", "っ"),
    ("xtu", "っ"),
    ("xu", "ぅ"),
    ("xwa", "ゎ"),
    ("xya", "ゃ"),
    ("xye", "ぇ"),
    ("xyi", "ぃ"),
    ("xyo", "ょ"),
    ("xyu", "ゅ"),
    ("ya", "や"),
    ("ye", "いぇ"),
    ("yi", "い"),
    ("yo", "よ"),
    ("yu", "ゆ"),
    ("za", "ざ"),
    ("ze", "ぜ"),
    ("zi", "じ"),
    ("zo", "ぞ"),
    ("zu", "ず"),
    ("zya", "じゃ"),
    ("zye", "じぇ"),
    ("zyi", "じぃ"),
    ("zyo", "じょ"),
    ("zyu", "じゅ"),
];

fn exact_match(s: &str) -> Option<&'static str> {
    ROMAJI_TABLE
        .binary_search_by_key(&s, |&(k, _)| k)
        .ok()
        .map(|i| ROMAJI_TABLE[i].1)
}

fn has_prefix(prefix: &str) -> bool {
    let idx = ROMAJI_TABLE.partition_point(|&(k, _)| k < prefix);
    ROMAJI_TABLE
        .get(idx)
        .map(|&(k, _)| k.starts_with(prefix))
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conv(input: &str) -> String {
        let mut r = RomajiBuffer::new();
        let mut out = String::new();
        for ch in input.chars() {
            out.push_str(&r.push_char(ch));
        }
        out.push_str(&r.flush_all());
        out
    }

    #[test]
    fn romaji_table_is_strictly_sorted() {
        for w in ROMAJI_TABLE.windows(2) {
            assert!(
                w[0].0 < w[1].0,
                "ROMAJI_TABLE not sorted: {:?} >= {:?}",
                w[0].0,
                w[1].0
            );
        }
    }

    #[test]
    fn standard_hepburn_kunrei_geminate_and_n() {
        assert_eq!(conv("konnnitiha"), "こんにちは");
        assert_eq!(conv("konnitiha"), "こんいちは");
        assert_eq!(conv("kantan"), "かんたん");
        assert_eq!(conv("shinkansen"), "しんかんせん");
        assert_eq!(conv("katta"), "かった");
        assert_eq!(conv("maccha"), "まっちゃ");
        assert_eq!(conv("hatsunemiku"), "はつねみく");
        assert_eq!(conv("botti"), "ぼっち");
        assert_eq!(conv("kan'i"), "かんい");
        assert_eq!(conv("fuxtu"), "ふっ");
        assert_eq!(conv("thi-syatu"), "てぃーしゃつ");
        assert_eq!(conv("nihongo,suge-."), "にほんご、すげー。");
    }
}
