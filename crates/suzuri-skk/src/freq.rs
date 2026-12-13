//! Pure-Rust 高速コーパス頻度テーブル（`SZNG0001` バイナリ & TSV 両対応）。
//!
//! `ngram_v7.szng`（32.2万 Unigram / 150万 Bigram）をオープンアドレスハッシュ表で O(1) 検索し、
//! 以下の 4 シグナルを `<50 ns`/候補で算出する:
//! 1. `surf_freq`: 表記完全一致の Unigram 頻度スコア `[0, 1]`（誤活用への高頻度リークを防止）
//! 2. `stem_freq`: 語幹の Unigram 頻度スコア `[0, 1]`
//! 3. `left_bigram_prior`: 左文脈末尾 1〜4 文字との Bigram 接続スコア `[0, 1]`
//! 4. `joined_unigram_prior`: `左文脈末尾 1〜4 文字 + 候補表記` の結合語 Unigram スコア `[0, 1]`
//!    （例: `請求`+`書`=`請求書`, `営業`+`部`=`営業部`, `発注`+`点`=`発注点`, `お`+`送り`=`お送り`）

use std::fs::File;
use std::io::{self, BufRead, BufReader, Read};
use std::path::Path;

const NGRAM_MAGIC: &[u8; 8] = b"SZNG0001";

#[inline]
pub fn hash_surface(s: &str) -> u64 {
    const FNV_OFFSET: u64 = 0xcbf29ce484222325;
    const FNV_PRIME: u64 = 0x100000001b3;
    let mut h = FNV_OFFSET;
    let mut buf = [0u8; 4];
    for ch in s.chars() {
        let u = ch as u32;
        let norm_ch = if (0xFF01..=0xFF5E).contains(&u) {
            char::from_u32(u - 0xFEE0).unwrap_or(ch)
        } else {
            ch
        };
        for &b in norm_ch.encode_utf8(&mut buf).as_bytes() {
            h ^= b as u64;
            h = h.wrapping_mul(FNV_PRIME);
        }
    }
    if h == 0 { 1 } else { h }
}

#[inline]
pub fn hash_surface_concat(a: &str, b: &str) -> u64 {
    const FNV_OFFSET: u64 = 0xcbf29ce484222325;
    const FNV_PRIME: u64 = 0x100000001b3;
    let mut h = FNV_OFFSET;
    let mut buf = [0u8; 4];
    for s in [a, b] {
        for ch in s.chars() {
            let u = ch as u32;
            let norm_ch = if (0xFF01..=0xFF5E).contains(&u) {
                char::from_u32(u - 0xFEE0).unwrap_or(ch)
            } else {
                ch
            };
            for &byte in norm_ch.encode_utf8(&mut buf).as_bytes() {
                h ^= byte as u64;
                h = h.wrapping_mul(FNV_PRIME);
            }
        }
    }
    if h == 0 { 1 } else { h }
}

#[inline]
pub fn hash_bigram(prev_h: u64, curr_h: u64) -> u64 {
    let mut x = prev_h.wrapping_mul(0x9e3779b97f4a7c15) ^ curr_h.rotate_left(27);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d049bb133111eb);
    x ^= x >> 31;
    if x == 0 { 1 } else { x }
}

#[derive(Debug, Clone, Default)]
struct FlatF32Map {
    keys: Vec<u64>,
    vals: Vec<f32>,
    mask: usize,
    len: usize,
}

impl FlatF32Map {
    fn from_pairs(pairs: &[(u64, f32)]) -> Self {
        if pairs.is_empty() {
            return Self::default();
        }
        let cap = ((pairs.len() * 10 / 6).max(16)).next_power_of_two();
        let mask = cap - 1;
        let mut keys = vec![0u64; cap];
        let mut vals = vec![0.0f32; cap];
        let mut len = 0usize;
        for &(k, v) in pairs {
            let key = if k == 0 { 1 } else { k };
            let mut idx = (key as usize) & mask;
            loop {
                if keys[idx] == 0 {
                    keys[idx] = key;
                    vals[idx] = v;
                    len += 1;
                    break;
                }
                if keys[idx] == key {
                    vals[idx] = v;
                    break;
                }
                idx = (idx + 1) & mask;
            }
        }
        Self {
            keys,
            vals,
            mask,
            len,
        }
    }

    #[inline]
    fn get(&self, key: u64) -> Option<f32> {
        if self.len == 0 {
            return None;
        }
        let k = if key == 0 { 1 } else { key };
        let mut idx = (k as usize) & self.mask;
        loop {
            let slot = self.keys[idx];
            if slot == k {
                return Some(self.vals[idx]);
            }
            if slot == 0 {
                return None;
            }
            idx = (idx + 1) & self.mask;
        }
    }

    fn memory_bytes(&self) -> usize {
        self.keys.len() * 8 + self.vals.len() * 4
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct CandidateStats {
    pub surf_freq: f32,
    pub stem_freq: f32,
    pub left_bi: f32,
    pub joined_uni: f32,
}

/// クエリごとに1回だけ左文脈末尾 1〜4 文字のスライスとハッシュを事前計算するスタックキャッシュ。
#[derive(Debug, Clone, Copy)]
pub struct LeftTailCache<'a> {
    pub slices: [&'a str; 4],
    pub hashes: [u64; 4],
    pub len: usize,
}

impl<'a> LeftTailCache<'a> {
    #[inline]
    pub fn new(left_context: &'a str) -> Self {
        let mut slices = [""; 4];
        let mut hashes = [0u64; 4];
        let mut len = 0usize;
        if !left_context.is_empty() {
            for (byte_idx, _) in left_context.char_indices().rev().take(4) {
                let tail = &left_context[byte_idx..];
                slices[len] = tail;
                hashes[len] = hash_surface(tail);
                len += 1;
            }
        }
        Self { slices, hashes, len }
    }
}

#[derive(Debug, Clone, Default)]
pub struct FreqTable {
    pub total_words: u64,
    pub default_oov_cost: f32,
    unigrams: FlatF32Map,
    bigrams: FlatF32Map,
}

impl FreqTable {
    pub fn empty() -> Self {
        Self::default()
    }

    pub fn is_empty(&self) -> bool {
        self.unigrams.len == 0
    }

    pub fn num_unigrams(&self) -> usize {
        self.unigrams.len
    }

    pub fn num_bigrams(&self) -> usize {
        self.bigrams.len
    }

    pub fn memory_bytes(&self) -> usize {
        self.unigrams.memory_bytes() + self.bigrams.memory_bytes()
    }

    pub fn load_szng(path: &Path) -> io::Result<Self> {
        let f = File::open(path)?;
        let mut r = BufReader::new(f);
        let mut magic = [0u8; 8];
        r.read_exact(&mut magic)?;
        if &magic != NGRAM_MAGIC {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid SZNG0001 magic",
            ));
        }
        let mut b8 = [0u8; 8];
        let mut b4 = [0u8; 4];
        r.read_exact(&mut b8)?;
        let total_words = u64::from_le_bytes(b8);
        r.read_exact(&mut b4)?;
        let default_oov_cost = f32::from_le_bytes(b4);
        r.read_exact(&mut b4)?;
        let n_uni = u32::from_le_bytes(b4) as usize;
        r.read_exact(&mut b4)?;
        let n_bi = u32::from_le_bytes(b4) as usize;

        let mut uni_pairs = Vec::with_capacity(n_uni);
        for _ in 0..n_uni {
            r.read_exact(&mut b8)?;
            r.read_exact(&mut b4)?;
            uni_pairs.push((u64::from_le_bytes(b8), f32::from_le_bytes(b4)));
        }
        let mut bi_pairs = Vec::with_capacity(n_bi);
        for _ in 0..n_bi {
            r.read_exact(&mut b8)?;
            r.read_exact(&mut b4)?;
            bi_pairs.push((u64::from_le_bytes(b8), f32::from_le_bytes(b4)));
        }
        Ok(Self {
            total_words,
            default_oov_cost: default_oov_cost.max(1.0),
            unigrams: FlatF32Map::from_pairs(&uni_pairs),
            bigrams: FlatF32Map::from_pairs(&bi_pairs),
        })
    }

    pub fn load_tsv(path: &Path) -> io::Result<Self> {
        let f = File::open(path)?;
        let reader = BufReader::new(f);
        let mut pairs = Vec::new();
        for line in reader.lines() {
            let line = line?;
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some((surf, sc)) = line.split_once('\t')
                && let Ok(v) = sc.trim().parse::<f32>()
            {
                let cost = (20.0 * (1.0 - v.clamp(0.0, 1.0))).max(0.0);
                pairs.push((hash_surface(surf.trim()), cost));
            }
        }
        Ok(Self {
            total_words: pairs.len() as u64,
            default_oov_cost: 20.0,
            unigrams: FlatF32Map::from_pairs(&pairs),
            bigrams: FlatF32Map::default(),
        })
    }

    #[inline]
    pub fn exact_unigram(&self, s: &str) -> f32 {
        if self.unigrams.len == 0 || s.is_empty() {
            return 0.0;
        }
        let oov = self.default_oov_cost;
        if let Some(cost) = self.unigrams.get(hash_surface(s)) {
            ((oov - cost) / oov).clamp(0.0, 1.0)
        } else {
            0.0
        }
    }

    /// 候補枠切り前ソート用の頻度スコア（完全一致を最重視、語幹フォールバックは小さく抑え誤活用リークを防止）。
    #[inline]
    pub fn freq_prior(&self, surface: &str, stem: &str) -> f32 {
        let sf = self.exact_unigram(surface);
        if sf > 0.0 || stem == surface {
            return sf;
        }
        0.18 * self.exact_unigram(stem)
    }

    /// 事前計算済み `LeftTailCache` を使って統計特徴を一括算出する（ゼロアロケーション・高速版）。
    #[inline]
    pub fn candidate_stats_cached(
        &self,
        tails: &LeftTailCache<'_>,
        surface: &str,
        stem: &str,
    ) -> CandidateStats {
        if self.unigrams.len == 0 {
            return CandidateStats::default();
        }
        let curr_h = hash_surface(surface);
        let oov = self.default_oov_cost;
        let surf_freq = if let Some(cost) = self.unigrams.get(curr_h) {
            ((oov - cost) / oov).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let stem_freq = if stem != surface {
            self.exact_unigram(stem)
        } else {
            surf_freq
        };

        let mut left_bi = 0.0f32;
        let mut joined_uni = 0.0f32;

        if tails.len > 0 {
            // 送りあり活用形（「合った」「代わって」等）は MeCab/UniDic で末尾助動詞が分離されるため、
            // 末尾1文字を除いた形（「合っ」「代わっ」）の Bigram も補助照合する。
            let trim_h = if stem != surface && surface.chars().count() >= 3 {
                surface
                    .char_indices()
                    .next_back()
                    .map(|(idx, _)| hash_surface(&surface[..idx]))
            } else {
                None
            };

            for i in 0..tails.len {
                let tail = tails.slices[i];
                let th = tails.hashes[i];
                if self.bigrams.len > 0 {
                    if let Some(cost) = self.bigrams.get(hash_bigram(th, curr_h)) {
                        let s = ((oov - cost) / oov).clamp(0.0, 1.0);
                        if s > left_bi {
                            left_bi = s;
                        }
                    }
                    if let Some(alt_h) = trim_h
                        && let Some(cost) = self.bigrams.get(hash_bigram(th, alt_h))
                    {
                        let s = ((oov - cost) / oov).clamp(0.0, 1.0) * 0.90;
                        if s > left_bi {
                            left_bi = s;
                        }
                    }
                }
                if let Some(cost) = self.unigrams.get(hash_surface_concat(tail, surface)) {
                    let s = ((oov - cost) / oov).clamp(0.0, 1.0);
                    if s > joined_uni {
                        joined_uni = s;
                    }
                }
            }
        }

        CandidateStats {
            surf_freq,
            stem_freq,
            left_bi,
            joined_uni,
        }
    }

    /// 左文脈と候補の全統計特徴（`surf_freq`, `stem_freq`, `left_bi`, `joined_uni`）を一括算出する。
    pub fn candidate_stats(&self, left_context: &str, surface: &str, stem: &str) -> CandidateStats {
        let tails = LeftTailCache::new(left_context);
        self.candidate_stats_cached(&tails, surface, stem)
    }

    #[inline]
    pub fn left_bigram_prior(&self, left_context: &str, surface: &str) -> f32 {
        self.candidate_stats(left_context, surface, surface).left_bi
    }
}
