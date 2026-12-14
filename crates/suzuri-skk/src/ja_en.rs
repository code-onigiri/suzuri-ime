//! Japanese reading -> English translation lexicon (`dicts/ja_en_v1.tsv`).
//!
//! Pure-Rust, zero external crates, O(log N) binary search over a sorted Vec.
//! - Layer K (`katakana`): katakana loanwords (e.g. `てくのろじー` -> `["technology"]`),
//!   surfaced cleanly inside `▽` candidates behind Japanese.
//! - Layer M (`semantic`): semantic Ja->En equivalents (e.g. `ぎじゅつ` -> `["technology", "technique", ...]`),
//!   surfaced on demand via `Action::JaToEnConvert` (default `Ctrl+e`).

use std::fs::File;
use std::io::{self, BufRead, BufReader};
use std::path::Path;

#[derive(Debug, Clone)]
pub struct JaEnEntry {
    pub reading: String,
    pub katakana: Vec<String>,
    pub semantic: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct JaEnLexicon {
    entries: Vec<JaEnEntry>,
}

impl JaEnLexicon {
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
        let mut entries: Vec<JaEnEntry> = Vec::new();
        let mut already_sorted = true;
        for raw in text.lines() {
            let line = raw.trim_end_matches(&['\r', '\n'][..]);
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let mut parts = line.split('\t');
            let Some(reading) = parts.next() else {
                continue;
            };
            let reading = reading.trim();
            if reading.is_empty() {
                continue;
            }
            let k_col = parts.next().unwrap_or("").trim();
            let m_col = parts.next().unwrap_or("").trim();
            let katakana: Vec<String> = if k_col.is_empty() {
                Vec::new()
            } else {
                k_col
                    .split('|')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(String::from)
                    .collect()
            };
            let semantic: Vec<String> = if m_col.is_empty() {
                Vec::new()
            } else {
                m_col
                    .split('|')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(String::from)
                    .collect()
            };
            if katakana.is_empty() && semantic.is_empty() {
                continue;
            }
            if let Some(prev) = entries.last() {
                if prev.reading.as_str() >= reading {
                    already_sorted = false;
                }
            }
            entries.push(JaEnEntry {
                reading: reading.to_string(),
                katakana,
                semantic,
            });
        }
        if !already_sorted {
            entries.sort_by(|a, b| a.reading.cmp(&b.reading));
            entries.dedup_by(|a, b| a.reading == b.reading);
        }
        entries.shrink_to_fit();
        Self { entries }
    }

    #[inline]
    pub fn lookup(&self, reading: &str) -> Option<&JaEnEntry> {
        let idx = self
            .entries
            .binary_search_by(|e| e.reading.as_str().cmp(reading))
            .ok()?;
        self.entries.get(idx)
    }

    #[inline]
    pub fn lookup_katakana(&self, reading: &str) -> &[String] {
        self.lookup(reading)
            .map(|e| e.katakana.as_slice())
            .unwrap_or(&[])
    }

    /// Returns all English translations (katakana loanword first, then deduplicated semantic).
    pub fn lookup_all<'a>(&'a self, reading: &str) -> Vec<&'a str> {
        let Some(e) = self.lookup(reading) else {
            return Vec::new();
        };
        let mut out: Vec<&'a str> = Vec::with_capacity(e.katakana.len() + e.semantic.len());
        for w in &e.katakana {
            if !out.iter().any(|x| x.eq_ignore_ascii_case(w)) {
                out.push(w.as_str());
            }
        }
        for w in &e.semantic {
            if !out.iter().any(|x| x.eq_ignore_ascii_case(w)) {
                out.push(w.as_str());
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ja_en_lookup_katakana_and_semantic_works() {
        let tsv = "\
# test
ぎじゅつ\t\ttechnology|technique|engineering
てくのろじー\ttechnology\t
れい\tray\texample|zero
";
        let lex = JaEnLexicon::from_tsv_str(tsv);
        assert_eq!(lex.len(), 3);
        assert_eq!(lex.lookup_katakana("てくのろじー"), &["technology"]);
        assert!(lex.lookup_katakana("ぎじゅつ").is_empty());
        assert_eq!(
            lex.lookup_all("ぎじゅつ"),
            vec!["technology", "technique", "engineering"]
        );
        assert_eq!(lex.lookup_all("れい"), vec!["ray", "example", "zero"]);
    }
}
