//! High-speed, zero-dependency English lexicon with:
//! 1. O(log N) exact lookup (`english_v1.tsv`, 50,000+ words + canonical tech/brand casings)
//! 2. O(log N) prefix completion (`Tab` completion ranked by real English corpus frequency)
//! 3. Sub-10μs Damerau-Levenshtein ≤ 1 typo correction (adjacent transpositions + SymSpell 1-delete index)

use std::fs::File;
use std::io::{self, BufRead, BufReader};
use std::path::Path;

use crate::dict::{Candidate, CandidateKind, CandidateSource};
use crate::features::fnv1a_64;

#[derive(Debug, Clone)]
pub struct EnglishEntry {
    /// Lowercase ASCII lookup key (strictly sorted in `EnglishLexicon::entries`)
    pub key: String,
    /// Preferred canonical surface (e.g. `GitHub`, `TypeScript`, `NixOS`, `AI`, or lowercase `hello`)
    pub canonical: String,
    /// Normalized English corpus frequency `[0.05, 0.99]`
    pub freq: f32,
    /// True if `canonical` is a brand/tech/acronym casing that should be preferred as #1
    pub is_canonical: bool,
}

#[derive(Debug, Clone, Default)]
pub struct EnglishLexicon {
    entries: Vec<EnglishEntry>,
    /// Sorted `(fnv1a_64(one_char_deleted_word), entry_idx)` index over top-frequency words
    /// (length >= 4) for O(log M) SymSpell 1-edit lookup (insertions, deletions, substitutions).
    delete_index: Vec<(u64, u32)>,
}

impl EnglishLexicon {
    pub fn empty() -> Self {
        Self::default()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Load `english_v1.tsv` (`lower_key\tcanonical\tfreq\tflags`) and build the 1-delete typo index.
    pub fn load_tsv(path: &Path) -> io::Result<Self> {
        let f = File::open(path)?;
        let reader = BufReader::with_capacity(256 * 1024, f);
        let mut entries = Vec::with_capacity(52_000);

        for line in reader.lines() {
            let line = line?;
            let s = line.trim();
            if s.is_empty() || s.starts_with('#') {
                continue;
            }
            let mut it = s.split('\t');
            let Some(k) = it.next() else { continue };
            let Some(canon) = it.next() else { continue };
            let freq: f32 = it
                .next()
                .and_then(|v| v.parse::<f32>().ok())
                .unwrap_or(0.25)
                .clamp(0.01, 1.0);
            let flags = it.next().unwrap_or("E");
            let is_canonical = flags.contains('C');
            entries.push(EnglishEntry {
                key: k.to_ascii_lowercase(),
                canonical: canon.to_string(),
                freq,
                is_canonical,
            });
        }

        // Ensure strict lexicographic sort by `key` for binary search & prefix scan
        entries.sort_by(|a, b| a.key.cmp(&b.key));
        entries.dedup_by(|a, b| a.key == b.key);

        let mut lex = Self {
            entries,
            delete_index: Vec::new(),
        };
        lex.build_delete_index();
        Ok(lex)
    }

    /// Build a compact SymSpell 1-delete index over canonical words + high-frequency English words
    /// (freq >= 0.24 or is_canonical, len 4..=20). Typically ~22k words -> ~150k pairs (~2.4 MB).
    fn build_delete_index(&mut self) {
        let mut pairs: Vec<(u64, u32)> = Vec::with_capacity(160_000);
        let mut buf = [0u8; 32];

        for (idx, e) in self.entries.iter().enumerate() {
            let bytes = e.key.as_bytes();
            let len = bytes.len();
            if !(4..=20).contains(&len) {
                continue;
            }
            if !e.is_canonical && e.freq < 0.24 {
                continue;
            }
            // Generate all `len` single-character deletions (skip duplicate adjacent chars)
            for skip in 0..len {
                if skip > 0 && bytes[skip] == bytes[skip - 1] {
                    continue;
                }
                let mut out_len = 0usize;
                for (i, &b) in bytes.iter().enumerate() {
                    if i != skip {
                        buf[out_len] = b;
                        out_len += 1;
                    }
                }
                let h = fnv1a_64(&buf[..out_len]);
                pairs.push((h, idx as u32));
            }
        }
        pairs.sort_unstable_by_key(|&(h, _)| h);
        self.delete_index = pairs;
    }

    /// O(log N) exact lookup by lowercase ASCII key.
    #[inline]
    pub fn exact(&self, lower: &str) -> Option<&EnglishEntry> {
        self.entries
            .binary_search_by(|e| e.key.as_str().cmp(lower))
            .ok()
            .map(|i| &self.entries[i])
    }

    /// O(log N) prefix completion ranked by descending corpus frequency (`Tab` completion).
    /// Excludes exact match if `exclude_exact` is true.
    pub fn prefix_completions(
        &self,
        prefix_lower: &str,
        max_results: usize,
        exclude_exact: bool,
    ) -> Vec<&EnglishEntry> {
        if self.entries.is_empty() || prefix_lower.len() < 2 || max_results == 0 {
            return Vec::new();
        }
        let start = self
            .entries
            .partition_point(|e| e.key.as_str() < prefix_lower);
        let mut hits: Vec<&EnglishEntry> = Vec::with_capacity(32);
        let scan_limit = 768usize;
        for e in self.entries[start..].iter().take(scan_limit) {
            if !e.key.starts_with(prefix_lower) {
                break;
            }
            if exclude_exact && e.key == prefix_lower {
                continue;
            }
            hits.push(e);
        }
        hits.sort_by(|a, b| {
            let sa = a.freq + if a.is_canonical { 0.12 } else { 0.0 };
            let sb = b.freq + if b.is_canonical { 0.12 } else { 0.0 };
            sb.partial_cmp(&sa)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.key.len().cmp(&b.key.len()))
        });
        hits.truncate(max_results);
        hits
    }

    /// Sub-10μs Damerau-Levenshtein ≤ 1 typo correction:
    /// - Adjacent transpositions (`recieve` -> `receive`, `pytohn` -> `Python`, `funciton` -> `function`)
    /// - Missing 1 char (`gihub` -> `GitHub`, `typscript` -> `TypeScript`, `gogle` -> `Google`)
    /// - Extra 1 char (`googgle` -> `Google`, `ruust` -> `Rust`)
    /// - Substituted 1 char (`pythan` -> `Python`, `dockar` -> `Docker`)
    ///
    /// Returns `(entry, edit_type)` where `edit_type`: 0=transposition, 1=insert/delete, 2=substitution.
    pub fn typo_candidates(&self, lower: &str, max_results: usize) -> Vec<(&EnglishEntry, u8)> {
        let bytes = lower.as_bytes();
        let len = bytes.len();
        if self.entries.is_empty() || !(3..=22).contains(&len) || max_results == 0 {
            return Vec::new();
        }
        if !bytes.iter().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()) {
            return Vec::new();
        }

        let mut scored: Vec<(u32, u8, f32)> = Vec::with_capacity(16);
        let mut push_cand = |idx: u32, kind: u8, entries: &[EnglishEntry]| {
            if let Some(pos) = scored.iter().position(|&(i, _, _)| i == idx) {
                if kind < scored[pos].1 {
                    scored[pos].1 = kind;
                }
                return;
            }
            let e = &entries[idx as usize];
            if e.key == lower {
                return;
            }
            // Verify true Damerau-Levenshtein == 1 (eliminates any FNV-1a collision or dist-2 noise!)
            if !is_damerau_levenshtein_1(bytes, e.key.as_bytes()) {
                return;
            }
            // Preference: transpositions > missing/extra char > substitution; boost canonical & high freq
            let kind_bonus = match kind {
                0 => 0.20,
                1 => 0.12,
                _ => 0.0,
            };
            let canon_bonus = if e.is_canonical { 0.15 } else { 0.0 };
            scored.push((idx, kind, e.freq + kind_bonus + canon_bonus));
        };

        // 1. Adjacent transpositions (very common human typo: `teh`, `recieve`, `pytohn`, `dockre`, `funciton`)
        let mut buf = [0u8; 32];
        buf[..len].copy_from_slice(bytes);
        for i in 0..len - 1 {
            if buf[i] == buf[i + 1] {
                continue;
            }
            buf.swap(i, i + 1);
            if let Ok(s) = std::str::from_utf8(&buf[..len]) {
                if let Ok(idx) = self.entries.binary_search_by(|e| e.key.as_str().cmp(s)) {
                    push_cand(idx as u32, 0, &self.entries);
                }
            }
            buf.swap(i, i + 1);
        }

        // 2. Missing 1 char in query (`lower` itself is a 1-delete of dictionary word: `gihub` -> `github`)
        if !self.delete_index.is_empty() {
            let h_self = fnv1a_64(bytes);
            self.for_each_delete_hit(h_self, |idx| {
                push_cand(idx, 1, &self.entries);
            });

            // 3. Single deletions of query:
            //    - Exact match in lexicon => extra 1 char typed (`googgle` -> `google`)
            //    - Hit in delete_index => 1 substitution (`pythan` -> `python`, `dockar` -> `docker`)
            if len >= 4 {
                let mut del_buf = [0u8; 32];
                for skip in 0..len {
                    if skip > 0 && bytes[skip] == bytes[skip - 1] {
                        continue;
                    }
                    let mut out_len = 0usize;
                    for (i, &b) in bytes.iter().enumerate() {
                        if i != skip {
                            del_buf[out_len] = b;
                            out_len += 1;
                        }
                    }
                    if let Ok(ds) = std::str::from_utf8(&del_buf[..out_len]) {
                        if let Ok(idx) = self.entries.binary_search_by(|e| e.key.as_str().cmp(ds)) {
                            push_cand(idx as u32, 1, &self.entries);
                        }
                    }
                    let hd = fnv1a_64(&del_buf[..out_len]);
                    self.for_each_delete_hit(hd, |idx| {
                        push_cand(idx, 2, &self.entries);
                    });
                }
            }
        }

        scored.sort_by(|a, b| {
            b.2.partial_cmp(&a.2)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.1.cmp(&b.1))
        });
        scored
            .into_iter()
            .take(max_results)
            .map(|(idx, kind, _)| (&self.entries[idx as usize], kind))
            .collect()
    }

    #[inline]
    fn for_each_delete_hit<F: FnMut(u32)>(&self, hash: u64, mut f: F) {
        let start = self.delete_index.partition_point(|&(h, _)| h < hash);
        for &(h, idx) in &self.delete_index[start..] {
            if h != hash {
                break;
            }
            f(idx);
        }
    }

    /// Generate unified `Candidate` entries (`CandidateSource::EnglishDict`) for bilingual Shift (`▽`) conversion.
    /// Shared identically across training packer, held-out benchmark, and live `suzuri-ime` runtime!
    pub fn generate_candidates(
        &self,
        raw_ascii: &str,
        romaji_broken: bool,
        explicit_camelcase: bool,
        started_upper: bool,
        include_fallback: bool,
        enable_typo: bool,
    ) -> Vec<Candidate> {
        if raw_ascii.len() < 2
            || raw_ascii.len() > 32
            || !raw_ascii
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '+' | '#' | '/'))
            || !raw_ascii.chars().any(|c| c.is_ascii_alphabetic())
        {
            return Vec::new();
        }

        let lower = raw_ascii.to_ascii_lowercase();
        let title = capitalize_ascii(&lower);
        let upper = lower.to_ascii_uppercase();
        let kind = if romaji_broken {
            CandidateKind::EnglishBroken
        } else {
            CandidateKind::EnglishAmbig
        };

        let mut out: Vec<Candidate> = Vec::with_capacity(8);
        let mut push = |surf: String, ann: &str, prior: f32, cand_kind: CandidateKind| {
            if out.iter().any(|c| c.surface == surf) {
                return;
            }
            out.push(Candidate {
                stem: surf.clone(),
                surface: surf,
                okuri: None,
                reading: lower.clone(),
                annotation: Some(ann.to_string()),
                dict_prior: prior.clamp(0.05, 1.0),
                freq_prior: prior.clamp(0.0, 1.0),
                is_explicit_okuri: false,
                source: CandidateSource::EnglishDict,
                kind: cand_kind,
            });
        };

        // 1. Exact lexicon lookup (50,000+ English words + canonical tech/brand casings)
        let exact = self.exact(&lower);
        if let Some(entry) = exact {
            if entry.is_canonical {
                push(
                    entry.canonical.clone(),
                    "[英/技術]",
                    entry.freq.max(0.86),
                    kind,
                );
                let alt1 = if started_upper { title.clone() } else { lower.clone() };
                let alt2 = if started_upper { lower.clone() } else { title.clone() };
                push(alt1, "[英語]", (entry.freq - 0.14).max(0.32), kind);
                push(alt2, "[英語]", (entry.freq - 0.22).max(0.24), kind);
            } else {
                let p1 = if started_upper { title.clone() } else { lower.clone() };
                let p2 = if started_upper { lower.clone() } else { title.clone() };
                push(p1, "[英語]", entry.freq, kind);
                push(p2, "[英語]", (entry.freq - 0.08).max(0.18), kind);
            }
        }

        // 2. Explicit user CamelCase (e.g. `TypeScript`, `MyStruct`, `VS`)
        if explicit_camelcase {
            let exact_prior = if exact.is_some_and(|e| e.is_canonical) {
                0.78
            } else {
                0.96
            };
            push(raw_ascii.to_string(), "[英字]", exact_prior, kind);
            let pascal = capitalize_ascii(raw_ascii);
            push(pascal, "[英字]", (exact_prior - 0.06).max(0.40), kind);
        }

        // 3. Sub-10μs Damerau-Levenshtein ≤ 1 Typo Correction (only on exact-miss words)
        if enable_typo && exact.is_none() && !explicit_camelcase && (romaji_broken || lower.len() >= 5) {
            for (te, edit_kind) in self.typo_candidates(&lower, 3) {
                let surf = if te.is_canonical {
                    te.canonical.clone()
                } else if started_upper {
                    capitalize_ascii(&te.key)
                } else {
                    te.key.clone()
                };
                let edit_pen = match edit_kind {
                    0 => 0.0,
                    1 => 0.03,
                    _ => 0.08,
                };
                let prior = (te.freq - edit_pen).clamp(0.48, 0.94);
                push(surf, "[英/補正]", prior, CandidateKind::EnglishBroken);
            }
        }

        // 4. Raw typed fallback (always available for custom identifiers / broken romaji)
        if romaji_broken || exact.is_some() || explicit_camelcase {
            let p1 = if started_upper { title.clone() } else { lower.clone() };
            let p2 = if started_upper { lower.clone() } else { title.clone() };
            push(p1, "[英字]", 0.42, kind);
            push(p2, "[英字]", 0.34, kind);
            if lower.len() <= 4 {
                push(upper, "[英大文字]", 0.30, kind);
            }
        } else if include_fallback && lower.len() >= 3 {
            let p1 = if started_upper { title.clone() } else { lower.clone() };
            let p2 = if started_upper { lower.clone() } else { title };
            push(p1, "[英字]", 0.12, kind);
            push(p2, "[英字]", 0.08, kind);
        }

        out
    }
}

fn capitalize_ascii(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(first) => {
            let mut out = String::with_capacity(s.len());
            out.push(first.to_ascii_uppercase());
            out.push_str(chars.as_str());
            out
        }
        None => String::new(),
    }
}

/// Exact O(L) check whether ASCII byte slices `a` and `b` have Damerau-Levenshtein distance == 1.
#[inline]
pub fn is_damerau_levenshtein_1(a: &[u8], b: &[u8]) -> bool {
    let la = a.len();
    let lb = b.len();
    if la == lb {
        // Either 1 substitution or 1 adjacent transposition
        let mut diffs = [0usize; 3];
        let mut n_diff = 0usize;
        for i in 0..la {
            if a[i] != b[i] {
                if n_diff >= 2 {
                    return false;
                }
                diffs[n_diff] = i;
                n_diff += 1;
            }
        }
        match n_diff {
            1 => true,
            2 => diffs[1] == diffs[0] + 1 && a[diffs[0]] == b[diffs[1]] && a[diffs[1]] == b[diffs[0]],
            _ => false,
        }
    } else if la + 1 == lb {
        // `a` is missing 1 char compared to `b`
        is_one_delete(b, a)
    } else if lb + 1 == la {
        // `a` has 1 extra char compared to `b`
        is_one_delete(a, b)
    } else {
        false
    }
}

#[inline]
fn is_one_delete(longer: &[u8], shorter: &[u8]) -> bool {
    debug_assert_eq!(longer.len(), shorter.len() + 1);
    let mut i = 0usize;
    let mut j = 0usize;
    let mut skipped = false;
    while i < longer.len() && j < shorter.len() {
        if longer[i] == shorter[j] {
            i += 1;
            j += 1;
        } else if !skipped {
            skipped = true;
            i += 1;
        } else {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn damerau_levenshtein_and_symspell_work() {
        assert!(is_damerau_levenshtein_1(b"gihub", b"github"));
        assert!(is_damerau_levenshtein_1(b"pytohn", b"python"));
        assert!(is_damerau_levenshtein_1(b"googgle", b"google"));
        assert!(is_damerau_levenshtein_1(b"pythan", b"python"));
        assert!(!is_damerau_levenshtein_1(b"github", b"github"));
        assert!(!is_damerau_levenshtein_1(b"abc", b"xyz"));

        let mut lex = EnglishLexicon {
            entries: vec![
                EnglishEntry { key: "config".into(), canonical: "config".into(), freq: 0.70, is_canonical: false },
                EnglishEntry { key: "configuration".into(), canonical: "configuration".into(), freq: 0.65, is_canonical: false },
                EnglishEntry { key: "github".into(), canonical: "GitHub".into(), freq: 0.96, is_canonical: true },
                EnglishEntry { key: "python".into(), canonical: "Python".into(), freq: 0.96, is_canonical: true },
                EnglishEntry { key: "typescript".into(), canonical: "TypeScript".into(), freq: 0.96, is_canonical: true },
            ],
            delete_index: Vec::new(),
        };
        lex.build_delete_index();

        assert_eq!(lex.exact("github").unwrap().canonical, "GitHub");
        let pref = lex.prefix_completions("conf", 3, false);
        assert_eq!(pref[0].key, "config");
        assert_eq!(pref[1].key, "configuration");

        let t1 = lex.typo_candidates("gihub", 3);
        assert_eq!(t1[0].0.canonical, "GitHub");
        let t2 = lex.typo_candidates("pytohn", 3);
        assert_eq!(t2[0].0.canonical, "Python");
        let t3 = lex.typo_candidates("typscript", 3);
        assert_eq!(t3[0].0.canonical, "TypeScript");
    }
}
