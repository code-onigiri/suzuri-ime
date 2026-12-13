//! Pure-Rust Japanese Romaji -> Hiragana / Katakana / Halfwidth-Katakana incremental converter.
//!
//! Features:
//! - Standard Hepburn + Kunrei + SKK conventions (geminate `っ`, syllabic `ん`, small kana, yoon)
//! - `z`-prefix symbol input (`zh/zj/zk/zl` -> `←↓↑→`, `z.` -> `…`, `z,` -> `‥`, `z-` -> `〜`,
//!   `z/` -> `・`, `z[` -> `『`, `z]` -> `』`, `z ` -> `　`)
//! - Configurable punctuation style (`、。` / `，．` / `、．` / `，。`) + fullwidth `！？（）`
//! - Half-width katakana conversion (`hira_to_halfwidth_kata` for F8)
//! - Opt-in AZIK preset (`RomajiPreset::Azik`) and user custom romaji table (`~/.config/suzuri-ime/romaji.tsv`)

use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PunctStyle {
    /// `、` and `。` (default)
    #[default]
    Jp,
    /// `，` and `．`
    WideCommaPeriod,
    /// `、` and `．`
    JpCommaWidePeriod,
    /// `，` and `。`
    WideCommaJpPeriod,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RomajiPreset {
    #[default]
    Standard,
    /// Opt-in AZIK extended romaji chord preset
    Azik,
}

#[derive(Debug, Clone)]
pub struct RomajiRules {
    pub preset: RomajiPreset,
    pub punct: PunctStyle,
    pub enable_z_symbols: bool,
    /// Sorted custom `(romaji, output)` overrides loaded from `~/.config/suzuri-ime/romaji.tsv`.
    pub custom: Vec<(String, String)>,
}

impl Default for RomajiRules {
    fn default() -> Self {
        Self {
            preset: RomajiPreset::Standard,
            punct: PunctStyle::Jp,
            enable_z_symbols: true,
            custom: Vec::new(),
        }
    }
}

impl RomajiRules {
    pub fn load_custom_tsv(&mut self, path: &Path) -> usize {
        self.custom.clear();
        let Ok(text) = fs::read_to_string(path) else {
            return 0;
        };
        for line in text.lines() {
            let s = line.trim();
            if s.is_empty() || s.starts_with('#') {
                continue;
            }
            let parts: Vec<&str> = s.split('\t').collect();
            if parts.len() >= 2 {
                let k = parts[0].trim().to_ascii_lowercase();
                let v = parts[1].trim().to_string();
                if !k.is_empty() && !v.is_empty() {
                    self.custom.push((k, v));
                }
            }
        }
        self.custom.sort_by(|a, b| a.0.cmp(&b.0));
        self.custom.dedup_by(|a, b| a.0 == b.0);
        self.custom.len()
    }

    pub fn exact_match(&self, s: &str) -> Option<&str> {
        if !self.custom.is_empty() {
            if let Ok(idx) = self.custom.binary_search_by(|(k, _)| k.as_str().cmp(s)) {
                return Some(self.custom[idx].1.as_str());
            }
        }
        if self.preset == RomajiPreset::Azik {
            if let Ok(idx) = AZIK_TABLE.binary_search_by_key(&s, |&(k, _)| k) {
                return Some(AZIK_TABLE[idx].1);
            }
        }
        if let Ok(i) = ROMAJI_TABLE.binary_search_by_key(&s, |&(k, _)| k) {
            if !self.enable_z_symbols && is_z_symbol_key(s) {
                return None;
            }
            return Some(ROMAJI_TABLE[i].1);
        }
        None
    }

    pub fn has_prefix(&self, prefix: &str) -> bool {
        if !self.custom.is_empty() {
            let idx = self
                .custom
                .partition_point(|(k, _)| k.as_str() < prefix);
            if self
                .custom
                .get(idx)
                .map(|(k, _)| k.starts_with(prefix))
                .unwrap_or(false)
            {
                return true;
            }
        }
        if self.preset == RomajiPreset::Azik {
            let idx = AZIK_TABLE.partition_point(|&(k, _)| k < prefix);
            if AZIK_TABLE
                .get(idx)
                .map(|&(k, _)| k.starts_with(prefix))
                .unwrap_or(false)
            {
                return true;
            }
        }
        let idx = ROMAJI_TABLE.partition_point(|&(k, _)| k < prefix);
        for &(k, _) in ROMAJI_TABLE.iter().skip(idx) {
            if !k.starts_with(prefix) {
                break;
            }
            if !self.enable_z_symbols && is_z_symbol_key(k) {
                continue;
            }
            return true;
        }
        false
    }

    pub fn punct_match(&self, c: char) -> Option<&'static str> {
        match c {
            ',' => Some(match self.punct {
                PunctStyle::Jp | PunctStyle::JpCommaWidePeriod => "、",
                PunctStyle::WideCommaPeriod | PunctStyle::WideCommaJpPeriod => "，",
            }),
            '.' => Some(match self.punct {
                PunctStyle::Jp | PunctStyle::WideCommaJpPeriod => "。",
                PunctStyle::WideCommaPeriod | PunctStyle::JpCommaWidePeriod => "．",
            }),
            '-' => Some("ー"),
            '[' => Some("「"),
            ']' => Some("」"),
            '!' => Some("！"),
            '?' => Some("？"),
            '(' => Some("（"),
            ')' => Some("）"),
            '~' => Some("〜"),
            _ => None,
        }
    }
}

pub fn default_custom_romaji_path() -> PathBuf {
    if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
        if !xdg.is_empty() {
            return PathBuf::from(xdg).join("suzuri-ime").join("romaji.tsv");
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        if !home.is_empty() {
            return PathBuf::from(home).join(".config/suzuri-ime/romaji.tsv");
        }
    }
    PathBuf::from("romaji.tsv")
}

#[derive(Debug, Clone, Default)]
pub struct RomajiBuffer {
    pending: String,
    /// Set to true if any non-`n` ASCII alphabetic consonant was dropped as invalid Japanese romaji
    /// (used by Meltype-style bilingual `▽` mode to detect English words like `TypeScript`, `Google`, `Rust`).
    dropped_alpha: bool,
}

impl RomajiBuffer {
    pub fn new() -> Self {
        Self {
            pending: String::new(),
            dropped_alpha: false,
        }
    }

    pub fn had_dropped_alpha(&self) -> bool {
        self.dropped_alpha
    }

    pub fn pending(&self) -> &str {
        &self.pending
    }

    pub fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }

    pub fn clear(&mut self) {
        self.pending.clear();
        self.dropped_alpha = false;
    }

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

    /// Flush everything remaining (converts trailing `n` -> `ん`, emits other raw ASCII).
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

    /// Convenience push with default `RomajiRules`.
    pub fn push_char(&mut self, ch: char) -> String {
        self.push_char_with(&RomajiRules::default(), ch)
    }

    /// Feed one ASCII character (already lowercased for romaji) using `rules`.
    pub fn push_char_with(&mut self, rules: &RomajiRules, ch: char) -> String {
        let mut out = String::new();

        // Pending "n" followed by non-vowel/non-y/non-n commits "ん" first (unless AZIK/custom rule starts with "n" + ch)
        if self.pending == "n" {
            let probe = format!("n{ch}");
            if ch == '\'' || ch == 'n' {
                self.pending.clear();
                out.push('ん');
                return out;
            }
            if !matches!(ch, 'a' | 'i' | 'u' | 'e' | 'o' | 'y')
                && rules.exact_match(&probe).is_none()
                && !rules.has_prefix(&probe)
            {
                self.pending.clear();
                out.push('ん');
            }
        }

        // Direct Japanese punctuation when pending is empty
        if self.pending.is_empty() {
            if let Some(p) = rules.punct_match(ch) {
                out.push_str(p);
                return out;
            }
        }

        // Geminate consonant (っ): same consonant repeated (excluding 'n' and sequences explicitly matched in rules)
        if self.pending.len() == 1 {
            let prev = self.pending.chars().next().unwrap();
            if prev == ch && is_geminate_consonant(ch) {
                let probe = format!("{prev}{ch}");
                if rules.exact_match(&probe).is_none() && !rules.has_prefix(&probe) {
                    out.push('っ');
                    return out;
                }
            }
        }

        self.pending.push(ch);

        loop {
            if self.pending.is_empty() {
                break;
            }
            if let Some(kana) = rules.exact_match(&self.pending) {
                out.push_str(kana);
                self.pending.clear();
                break;
            }
            if rules.has_prefix(&self.pending) {
                break;
            }
            if self.pending.len() == 1 {
                let c0 = self.pending.chars().next().unwrap();
                if let Some(p) = rules.punct_match(c0) {
                    out.push_str(p);
                } else {
                    out.push(c0);
                }
                self.pending.clear();
                break;
            }
            let first = self.pending.remove(0);
            if first == 'n' {
                out.push('ん');
            } else if first.is_ascii_alphabetic() {
                self.dropped_alpha = true;
            } else {
                if let Some(p) = rules.punct_match(first) {
                    out.push_str(p);
                } else {
                    out.push(first);
                }
            }
            if self.pending.len() == 2 {
                let mut cs = self.pending.chars();
                let a = cs.next().unwrap();
                let b = cs.next().unwrap();
                if a == b && is_geminate_consonant(a) {
                    let probe = format!("{a}{b}");
                    if rules.exact_match(&probe).is_none() && !rules.has_prefix(&probe) {
                        out.push('っ');
                        self.pending.remove(0);
                    }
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

/// Convert Hiragana / fullwidth Katakana / Japanese punctuation to Halfwidth Katakana (for F8).
pub fn hira_to_halfwidth_kata(s: &str) -> String {
    let kata = hira_to_kata(s);
    let mut out = String::with_capacity(kata.len());
    for c in kata.chars() {
        let mapped = match c {
            'ァ' => "ｧ",
            'ィ' => "ｨ",
            'ゥ' => "ｩ",
            'ェ' => "ｪ",
            'ォ' => "ｫ",
            'ャ' => "ｬ",
            'ュ' => "ｭ",
            'ョ' => "ｮ",
            'ッ' => "ｯ",
            'ー' => "ｰ",
            'ア' => "ｱ",
            'イ' => "ｲ",
            'ウ' => "ｳ",
            'エ' => "ｴ",
            'オ' => "ｵ",
            'カ' => "ｶ",
            'キ' => "ｷ",
            'ク' => "ｸ",
            'ケ' => "ｹ",
            'コ' => "ｺ",
            'サ' => "ｻ",
            'シ' => "ｼ",
            'ス' => "ｽ",
            'セ' => "ｾ",
            'ソ' => "ｿ",
            'タ' => "ﾀ",
            'チ' => "ﾁ",
            'ツ' => "ﾂ",
            'テ' => "ﾃ",
            'ト' => "ﾄ",
            'ナ' => "ﾅ",
            'ニ' => "ﾆ",
            'ヌ' => "ﾇ",
            'ネ' => "ﾈ",
            'ノ' => "ﾉ",
            'ハ' => "ﾊ",
            'ヒ' => "ﾋ",
            'フ' => "ﾌ",
            'ヘ' => "ﾍ",
            'ホ' => "ﾎ",
            'マ' => "ﾏ",
            'ミ' => "ﾐ",
            'ム' => "ﾑ",
            'メ' => "ﾒ",
            'モ' => "ﾓ",
            'ヤ' => "ﾔ",
            'ユ' => "ﾕ",
            'ヨ' => "ﾖ",
            'ラ' => "ﾗ",
            'リ' => "ﾘ",
            'ル' => "ﾙ",
            'レ' => "ﾚ",
            'ロ' => "ﾛ",
            'ワ' => "ﾜ",
            'ヲ' => "ｦ",
            'ン' => "ﾝ",
            'ガ' => "ｶﾞ",
            'ギ' => "ｷﾞ",
            'グ' => "ｸﾞ",
            'ゲ' => "ｹﾞ",
            'ゴ' => "ｺﾞ",
            'ザ' => "ｻﾞ",
            'ジ' => "ｼﾞ",
            'ズ' => "ｽﾞ",
            'ゼ' => "ｾﾞ",
            'ゾ' => "ｿﾞ",
            'ダ' => "ﾀﾞ",
            'ヂ' => "ﾁﾞ",
            'ヅ' => "ﾂﾞ",
            'デ' => "ﾃﾞ",
            'ド' => "ﾄﾞ",
            'バ' => "ﾊﾞ",
            'ビ' => "ﾋﾞ",
            'ブ' => "ﾌﾞ",
            'ベ' => "ﾍﾞ",
            'ボ' => "ﾎﾞ",
            'パ' => "ﾊﾟ",
            'ピ' => "ﾋﾟ",
            'プ' => "ﾌﾟ",
            'ペ' => "ﾍﾟ",
            'ポ' => "ﾎﾟ",
            'ヴ' => "ｳﾞ",
            '。' => "｡",
            '「' => "｢",
            '」' => "｣",
            '、' => "､",
            '・' => "･",
            other => {
                out.push(other);
                continue;
            }
        };
        out.push_str(mapped);
    }
    out
}

fn is_z_symbol_key(s: &str) -> bool {
    matches!(
        s,
        "z " | "z," | "z-" | "z." | "z/" | "z[" | "z]" | "zh" | "zj" | "zk" | "zl"
    )
}

fn is_geminate_consonant(c: char) -> bool {
    matches!(
        c,
        'b' | 'c' | 'd' | 'f' | 'g' | 'h' | 'j' | 'k' | 'l' | 'm' | 'p' | 'q' | 'r' | 's' | 't'
            | 'v' | 'w' | 'x' | 'y' | 'z'
    )
}

// Opt-in AZIK chord table (sorted). Only active when `RomajiPreset::Azik` is selected.
const AZIK_TABLE: &[(&str, &str)] = &[
    ("bd", "べん"),
    ("bh", "ぶう"),
    ("bj", "ぶん"),
    ("bk", "びん"),
    ("bl", "ぼん"),
    ("bn", "ばん"),
    ("bp", "びょう"),
    ("bq", "ばい"),
    ("bz", "ばん"),
    ("dd", "でん"),
    ("dj", "づん"),
    ("dk", "ぢん"),
    ("dl", "どん"),
    ("dn", "だん"),
    ("dq", "だい"),
    ("dz", "だん"),
    ("gd", "げん"),
    ("gh", "ぐう"),
    ("gj", "ぐん"),
    ("gk", "ぎん"),
    ("gl", "ごん"),
    ("gn", "がん"),
    ("gp", "ぎょう"),
    ("gq", "がい"),
    ("gz", "がん"),
    ("hd", "へん"),
    ("hf", "ふ"),
    ("hh", "ふう"),
    ("hj", "ふん"),
    ("hk", "ひん"),
    ("hl", "ほん"),
    ("hn", "はん"),
    ("hp", "ひょう"),
    ("hq", "はい"),
    ("hz", "はん"),
    ("jd", "じぇん"),
    ("jj", "じゅん"),
    ("jk", "じん"),
    ("jl", "じょん"),
    ("jn", "じゃん"),
    ("jp", "じょう"),
    ("jq", "じゃい"),
    ("kd", "けん"),
    ("kf", "き"),
    ("kh", "くう"),
    ("kj", "くん"),
    ("kk", "きん"),
    ("kl", "こん"),
    ("kn", "かん"),
    ("kp", "きょう"),
    ("kq", "かい"),
    ("kz", "かん"),
    ("md", "めん"),
    ("mh", "むう"),
    ("mj", "むん"),
    ("mk", "みん"),
    ("ml", "もん"),
    ("mn", "まん"),
    ("mp", "みょう"),
    ("mq", "まい"),
    ("mz", "まん"),
    ("nd", "ねん"),
    ("nh", "ぬう"),
    ("nj", "ぬん"),
    ("nk", "にん"),
    ("nl", "のん"),
    ("np", "にょう"),
    ("nq", "ない"),
    ("nz", "なん"),
    ("pd", "ぺん"),
    ("ph", "ぷう"),
    ("pj", "ぷん"),
    ("pk", "ぴん"),
    ("pl", "ぽん"),
    ("pn", "ぱん"),
    ("pp", "ぴょう"),
    ("pq", "ぱい"),
    ("pz", "ぱん"),
    ("rd", "れん"),
    ("rh", "るう"),
    ("rj", "るん"),
    ("rk", "りん"),
    ("rl", "ろん"),
    ("rn", "らん"),
    ("rp", "りょう"),
    ("rq", "らい"),
    ("rz", "らん"),
    ("sd", "せん"),
    ("sh", "すう"),
    ("sj", "すん"),
    ("sk", "しん"),
    ("sl", "そん"),
    ("sn", "さん"),
    ("sp", "しょう"),
    ("sq", "さい"),
    ("sz", "さん"),
    ("td", "てん"),
    ("th", "つう"),
    ("tj", "つん"),
    ("tk", "ちん"),
    ("tl", "とん"),
    ("tn", "たん"),
    ("tp", "ちょう"),
    ("tq", "たい"),
    ("tz", "たん"),
    ("wd", "うぇん"),
    ("wj", "うん"),
    ("wk", "うぃん"),
    ("wl", "うぉん"),
    ("wn", "わん"),
    ("wq", "わい"),
    ("wz", "わん"),
    ("yd", "いぇん"),
    ("yj", "ゆん"),
    ("yl", "よん"),
    ("yn", "やん"),
    ("yp", "よう"),
    ("yq", "やい"),
    ("yz", "やん"),
    ("zd", "ぜん"),
    ("zn", "ざん"),
    ("zp", "ぞう"),
    ("zq", "ざい"),
];

// Sorted romaji + z-symbol table for O(log N) exact and prefix lookup.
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
    ("z ", "　"),
    ("z,", "‥"),
    ("z-", "〜"),
    ("z.", "…"),
    ("z/", "・"),
    ("z[", "『"),
    ("z]", "』"),
    ("za", "ざ"),
    ("ze", "ぜ"),
    ("zh", "←"),
    ("zi", "じ"),
    ("zj", "↓"),
    ("zk", "↑"),
    ("zl", "→"),
    ("zo", "ぞ"),
    ("zu", "ず"),
    ("zya", "じゃ"),
    ("zye", "じぇ"),
    ("zyi", "じぃ"),
    ("zyo", "じょ"),
    ("zyu", "じゅ"),
];

#[cfg(test)]
mod tests {
    use super::*;

    fn conv_with(rules: &RomajiRules, input: &str) -> String {
        let mut r = RomajiBuffer::new();
        let mut out = String::new();
        for ch in input.chars() {
            out.push_str(&r.push_char_with(rules, ch));
        }
        out.push_str(&r.flush_all());
        out
    }

    #[test]
    fn romaji_and_azik_tables_are_strictly_sorted() {
        for w in ROMAJI_TABLE.windows(2) {
            assert!(w[0].0 < w[1].0, "ROMAJI_TABLE not sorted: {:?} >= {:?}", w[0].0, w[1].0);
        }
        for w in AZIK_TABLE.windows(2) {
            assert!(w[0].0 < w[1].0, "AZIK_TABLE not sorted: {:?} >= {:?}", w[0].0, w[1].0);
        }
    }

    #[test]
    fn standard_z_symbols_punct_halfwidth_and_azik() {
        let std = RomajiRules::default();
        assert_eq!(conv_with(&std, "konnnitiha"), "こんにちは");
        assert_eq!(conv_with(&std, "zhzjzkzlz.z,z-z/z[z]"), "←↓↑→…‥〜・『』");
        assert_eq!(hira_to_halfwidth_kata("すずり・ぱぴぷ"), "ｽｽﾞﾘ･ﾊﾟﾋﾟﾌﾟ");

        let mut wide = RomajiRules::default();
        wide.punct = PunctStyle::WideCommaPeriod;
        assert_eq!(conv_with(&wide, "a,i."), "あ，い．");

        let mut azik = RomajiRules::default();
        azik.preset = RomajiPreset::Azik;
        assert_eq!(conv_with(&azik, "knkjkp"), "かんくんきょう");
    }
}
