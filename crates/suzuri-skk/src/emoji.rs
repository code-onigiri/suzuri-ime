//! Emoji & Kaomoji lexicon (`dicts/emoji_v1.tsv`, Unicode CLDR Unicode-3.0 + curated Japanese Kaomoji).
//!
//! Pure-Rust, zero external crates, O(log N) binary search over a sorted Vec.
//! Supports BOTH Japanese hiragana readings (`えがお`, `ねこ`, `かおもじ`, `ありがとう`)
//! and English shortcodes (`fire`, `rocket`, `smile`, `shrug`).

use std::fs::File;
use std::io::{self, BufRead, BufReader};
use std::path::Path;

#[derive(Debug, Clone)]
pub struct EmojiItem {
    pub symbol: String,
    pub name: String,
}

#[derive(Debug, Clone)]
pub struct EmojiEntry {
    pub key: String,
    pub emojis: Vec<EmojiItem>,
    pub kaomoji: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct EmojiLexicon {
    entries: Vec<EmojiEntry>,
}

impl EmojiLexicon {
    pub fn empty() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn load_tsv(path: &Path) -> io::Result<Self> {
        let f = File::open(path)?;
        let reader = BufReader::new(f);
        let mut text = String::new();
        for line in reader.lines() {
            let l = line?;
            text.push_str(&l);
            text.push('\n');
        }
        Ok(Self::from_tsv_str(&text))
    }

    pub fn from_tsv_str(text: &str) -> Self {
        let mut entries: Vec<EmojiEntry> = Vec::new();
        let mut already_sorted = true;
        for raw in text.lines() {
            let line = raw.trim_end_matches(&['\r', '\n'][..]);
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let mut parts = line.split('\t');
            let Some(key) = parts.next() else {
                continue;
            };
            let key = key.trim();
            if key.is_empty() {
                continue;
            }
            let em_col = parts.next().unwrap_or("").trim();
            let km_col = parts.next().unwrap_or("").trim();

            let mut emojis = Vec::new();
            if !em_col.is_empty() {
                for tok in em_col.split('|') {
                    let t = tok.trim();
                    if t.is_empty() {
                        continue;
                    }
                    let (sym, name) = match t.split_once(';') {
                        Some((s, n)) => (s.trim(), n.trim()),
                        None => (t, ""),
                    };
                    if !sym.is_empty() {
                        emojis.push(EmojiItem {
                            symbol: sym.to_string(),
                            name: name.to_string(),
                        });
                    }
                }
            }

            let mut kaomoji = Vec::new();
            if !km_col.is_empty() {
                for tok in km_col.split('|') {
                    let t = tok.trim();
                    if !t.is_empty() {
                        kaomoji.push(t.to_string());
                    }
                }
            }

            if emojis.is_empty() && kaomoji.is_empty() {
                continue;
            }
            if let Some(prev) = entries.last() {
                if prev.key.as_str() >= key {
                    already_sorted = false;
                }
            }
            entries.push(EmojiEntry {
                key: key.to_string(),
                emojis,
                kaomoji,
            });
        }
        if !already_sorted {
            entries.sort_by(|a, b| a.key.cmp(&b.key));
            entries.dedup_by(|a, b| a.key == b.key);
        }
        entries.shrink_to_fit();
        Self { entries }
    }

    #[inline]
    pub fn lookup(&self, key: &str) -> Option<&EmojiEntry> {
        let idx = self
            .entries
            .binary_search_by(|e| e.key.as_str().cmp(key))
            .ok()?;
        self.entries.get(idx)
    }

    /// Prefix lookup for interactive picker (`Ctrl+Shift+E`) when exact match has few results.
    pub fn lookup_prefix(&self, prefix: &str, max_entries: usize) -> Vec<&EmojiEntry> {
        if prefix.is_empty() || max_entries == 0 {
            return Vec::new();
        }
        let start = self
            .entries
            .partition_point(|e| e.key.as_str() < prefix);
        let mut out = Vec::new();
        for e in &self.entries[start..] {
            if !e.key.starts_with(prefix) {
                break;
            }
            out.push(e);
            if out.len() >= max_entries {
                break;
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emoji_and_kaomoji_lookup_and_prefix_work() {
        let tsv = "\
# test
fire\t🔥;fire\t
rocket\t🚀;rocket\t
shrug\t🤷;お手上げ\t¯\\_(ツ)_/¯
えがお\t😊;笑顔|😄;にっこり\t(´∀｀)|(^_^)
かおもじ\t\t(´∀｀)|(；ω；)
";
        let lex = EmojiLexicon::from_tsv_str(tsv);
        assert_eq!(lex.len(), 5);
        let e = lex.lookup("えがお").unwrap();
        assert_eq!(e.emojis[0].symbol, "😊");
        assert_eq!(e.kaomoji[0], "(´∀｀)");
        assert_eq!(lex.lookup("shrug").unwrap().kaomoji[0], "¯\\_(ツ)_/¯");
        let pref = lex.lookup_prefix("rock", 4);
        assert_eq!(pref.len(), 1);
        assert_eq!(pref[0].emojis[0].symbol, "🚀");
    }
}
